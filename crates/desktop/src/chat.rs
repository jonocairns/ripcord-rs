//! The signed-in window: the channel list with who is in each voice channel,
//! the open channel with its composer, the voice panel and the watched video,
//! the member list with presence, and profiles. Settings and administration
//! open in place of the channel.

use std::{path::PathBuf, sync::Arc};

use gpui::{
    AppContext as _, Context, Entity, EventEmitter, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Subscription, Task, WeakEntity,
    Window, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputState},
    notification::Notification,
    tag::Tag,
    v_flex,
};
use gpui_kit_assets::IconName;
use livekit::prelude::TrackSource;
use ripcord_client::{
    Auth, Client, Status,
    protocol::{
        ChannelKind, ErrorCode, Member, Method, OWNER_ROLE_ID, Permission, PresenceStatus,
        TempFile, Tokens,
        methods::{
            AddUserRole, BanUser, ChangePassword, ChangePasswordParams, DeleteUser, KickUser,
            MarkChannelRead, MarkReadParams, ModerateUserParams, RemoveUserRole,
            ResetPasswordParams, ResetUserPassword, ResetUserTotp, SendMessage, SendMessageParams,
            SignalTyping, TypingParams, UnbanUser, UserIdParams, UserRoleParams,
        },
    },
};
use tokio::sync::broadcast::error::RecvError;

use crate::{
    composer::{Composer, Submit, Typed},
    connect::{Connected, describe},
    media::capture,
    messages::{MessageList, Thumbnails},
    net, parse_color,
    settings::SettingsView,
    store,
    voice::{Problem, Voice},
};

/// The session ended. Carries the reason to show, or `None` after the user
/// signed out.
pub struct SignedOut(pub Option<String>);

pub struct ChatView {
    pub client: Arc<Client>,
    server_url: String,
    dir: PathBuf,
    pub state: Arc<ripcord_client::State>,
    status: Status,
    /// The client's generation the open channel's history was loaded at.
    generation: u64,
    saved_tokens: Tokens,
    pub selected: Option<i64>,
    pub composer: Entity<Composer>,
    pub messages: Entity<MessageList>,
    pub thumbnails: Entity<Thumbnails>,
    /// Uploaded files waiting to be sent with the next message.
    pub pending: Vec<TempFile>,
    pub uploading: usize,
    marking_read: bool,
    /// A `messages.send` is in flight; Enter again does nothing.
    sending: bool,
    /// When `messages.typing` last went out for the open channel.
    typed_at: Option<std::time::Instant>,
    pub settings: Option<Entity<SettingsView>>,
    pub voice: Entity<Voice>,
    current_password: Entity<InputState>,
    new_password: Entity<InputState>,
    _watch: Task<()>,
    _events: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SignedOut> for ChatView {}

/// Sends `M` on the client and runs `then` with the result, or shows the
/// error as a notification.
pub fn call<M, V>(
    client: &Arc<Client>,
    params: M::Params,
    window: &mut Window,
    cx: &mut Context<V>,
    then: impl FnOnce(&mut V, M::Output, &mut Window, &mut Context<V>) + 'static,
) where
    M: Method + 'static,
    M::Params: Send + 'static,
    M::Output: Send + 'static,
    V: 'static,
{
    let client = client.clone();
    let response = net::spawn(cx, async move { client.request::<M>(params).await });
    finish(response, window, cx, then);
}

/// Like [`call`] for methods that renew the tokens and revoke the old
/// refresh token. The client adopts the new pair on the network thread, so
/// `ChatView` saves it even if this view closes before the reply.
pub fn call_renewing<M, V>(
    client: &Arc<Client>,
    params: M::Params,
    window: &mut Window,
    cx: &mut Context<V>,
    then: impl FnOnce(&mut V, &mut Window, &mut Context<V>) + 'static,
) where
    M: Method<Output = Tokens> + 'static,
    M::Params: Send + 'static,
    V: 'static,
{
    let client = client.clone();
    let response = net::spawn(cx, async move {
        let tokens = client.request::<M>(params).await?;
        client.set_tokens(tokens);
        Ok(())
    });
    finish(response, window, cx, |this, (), window, cx| {
        then(this, window, cx)
    });
}

fn finish<T: 'static, V: 'static>(
    response: impl std::future::Future<Output = Result<T, ripcord_client::Error>> + 'static,
    window: &mut Window,
    cx: &mut Context<V>,
    then: impl FnOnce(&mut V, T, &mut Window, &mut Context<V>) + 'static,
) {
    cx.spawn_in(window, async move |this, cx| {
        let response = response.await;
        this.update_in(cx, |this, window, cx| match response {
            Ok(output) => then(this, output, window, cx),
            Err(error) => window.push_notification(Notification::error(describe(&error)), cx),
        })
        .ok();
    })
    .detach();
}

pub fn presence_color(status: PresenceStatus, cx: &gpui::App) -> Hsla {
    match status {
        PresenceStatus::Online => cx.theme().success,
        PresenceStatus::Away | PresenceStatus::Idle => cx.theme().warning,
        _ => cx.theme().muted_foreground,
    }
}

fn presence_label(status: PresenceStatus) -> &'static str {
    match status {
        PresenceStatus::Online => "online",
        PresenceStatus::Away => "away",
        PresenceStatus::Idle => "idle",
        _ => "offline",
    }
}

/// Reads `path` and uploads it as a temporary file. An access token the
/// server refuses as expired is refreshed once and the upload retried.
pub async fn upload_file(client: &Client, origin: &str, path: PathBuf) -> Result<TempFile, String> {
    let name = path
        .file_name()
        .map_or("file".into(), |n| n.to_string_lossy().into_owned());
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|error| format!("Could not read {name}: {error}"))?;
    let auth = Auth::new(origin);
    let result = match auth
        .upload(&client.tokens().token, &name, bytes.clone())
        .await
    {
        Err(ripcord_client::Error::Api(body)) if body.code == ErrorCode::Unauthorized => {
            client.refresh_tokens().await.map_err(|e| describe(&e))?;
            auth.upload(&client.tokens().token, &name, bytes).await
        }
        other => other,
    };
    result.map_err(|e| describe(&e))
}

/// A member's avatar image, or their initial on their colour.
pub fn member_avatar(
    member: Option<&Member>,
    name: &str,
    id: i64,
    origin: &str,
    size: f32,
) -> gpui::AnyElement {
    match member.and_then(|m| m.avatar.as_ref()) {
        Some(file) => gpui::img(format!("{origin}{}", file.path()))
            .flex_none()
            .size(px(size))
            .rounded_full()
            .object_fit(gpui::ObjectFit::Cover)
            .into_any_element(),
        None => avatar(name, id, size).into_any_element(),
    }
}

/// A stable colour per user for names and avatars.
pub fn user_color(id: i64) -> Hsla {
    gpui::hsla((id.unsigned_abs() as f32 * 0.618_034) % 1.0, 0.55, 0.6, 1.)
}

pub fn avatar(name: &str, id: i64, size: f32) -> impl IntoElement {
    div()
        .flex_none()
        .size(px(size))
        .rounded_full()
        .bg(user_color(id))
        .flex()
        .items_center()
        .justify_center()
        .text_color(gpui::white())
        .font_weight(FontWeight::BOLD)
        .child(
            name.chars()
                .next()
                .unwrap_or('?')
                .to_uppercase()
                .to_string(),
        )
}

/// `epoch_ms` as a local date.
pub fn local_date(epoch_ms: i64) -> String {
    jiff::Timestamp::from_millisecond(epoch_ms)
        .map(|t| {
            t.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%-d %b %Y")
                .to_string()
        })
        .unwrap_or_default()
}

impl ChatView {
    pub fn new(
        connected: Connected,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let Connected { client, server_url } = connected;
        let state = client.state();
        let composer = cx.new(|cx| Composer::new(state.clone(), server_url.clone(), window, cx));
        let mut changes = client.subscribe();
        // `watch` works on any executor; the tokio side only wakes this task.
        let _watch = cx.spawn_in(window, async move |this, cx| {
            while changes.changed().await.is_ok() {
                if this
                    .update_in(cx, |this, window, cx| this.refresh(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        // Messages are not kept in the state, so they come from the event
        // stream. A lagged stream may have dropped some: reload instead.
        let mut events = client.events();
        let _events = cx.spawn_in(window, async move |this, cx| {
            loop {
                let event = events.recv().await;
                let updated = this.update(cx, |this, cx| match event {
                    Ok(event) => this
                        .messages
                        .update(cx, |messages, cx| messages.apply(&event, cx)),
                    Err(RecvError::Lagged(_)) => {
                        this.messages.update(cx, |messages, cx| messages.reload(cx))
                    }
                    Err(RecvError::Closed) => {}
                });
                if updated.is_err() {
                    break;
                }
            }
        });
        let thumbnails = cx.new(|cx| Thumbnails::new(&server_url, cx));
        let messages = cx
            .new(|cx| MessageList::new(client.clone(), server_url.clone(), thumbnails.clone(), cx));
        let voice = cx.new(|cx| Voice::new(client.clone(), server_url.clone(), dir.clone(), cx));
        let _subscriptions = vec![
            cx.subscribe_in(&voice, window, |_, _, problem: &Problem, window, cx| {
                window.push_notification(Notification::error(problem.0.clone()), cx)
            }),
            cx.observe(&voice, |_, _, cx| cx.notify()),
            cx.subscribe_in(&composer, window, |this, _, submit: &Submit, window, cx| {
                this.typed_at = None;
                this.send(submit.0.clone(), window, cx)
            }),
            cx.subscribe(&composer, |this, _, _: &Typed, cx| this.signal_typing(cx)),
            cx.observe_window_activation(window, |this, window, cx| this.mark_read(window, cx)),
        ];
        let password = |placeholder: &str, window: &mut Window, cx: &mut Context<Self>| {
            let placeholder = placeholder.to_string();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .masked(true)
            })
        };
        let mut this = Self {
            saved_tokens: client.tokens(),
            status: client.status(),
            generation: client.generation(),
            client,
            server_url,
            dir,
            state,
            selected: None,
            composer,
            messages,
            thumbnails,
            pending: Vec::new(),
            uploading: 0,
            marking_read: false,
            sending: false,
            typed_at: None,
            settings: None,
            voice,
            current_password: password("Current password", window, cx),
            new_password: password("New password", window, cx),
            _watch,
            _events,
            _subscriptions,
        };
        // Tokens refreshed before `subscribe()` would never wake `refresh`.
        store::save(&this.dir, &this.saved(Some(this.saved_tokens.clone())));
        this.refresh(window, cx);
        this
    }

    /// Reads the client after a change: saves new tokens, follows the
    /// status, and keeps the selection on a channel that still exists.
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Read before the state, so a reconnect landing in between is seen
        // on the next wake rather than missed.
        let generation = self.client.generation();
        let reconnected = std::mem::replace(&mut self.generation, generation) != generation;
        self.state = self.client.state();
        self.status = self.client.status();
        let tokens = self.client.tokens();
        if let Status::Stopped(close) = &self.status {
            store::save(&self.dir, &self.saved(None));
            let reason = describe(&ripcord_client::Error::Closed(Some(close.clone())));
            cx.emit(SignedOut(Some(reason)));
            return;
        }
        if tokens != self.saved_tokens {
            store::save(&self.dir, &self.saved(Some(tokens.clone())));
            self.saved_tokens = tokens;
        }
        let text_channel = |id: &i64| {
            self.state
                .channels
                .get(id)
                .is_some_and(|c| c.kind == ChannelKind::Text)
        };
        if !self.selected.as_ref().is_some_and(text_channel) {
            let first = self
                .ordered_channels()
                .into_iter()
                .find(|c| c.kind == ChannelKind::Text)
                .map(|c| c.id);
            self.select(first, window, cx);
        }
        let state = self.state.clone();
        self.composer
            .update(cx, |composer, _| composer.set_state(state.clone()));
        if reconnected {
            self.thumbnails.update(cx, |t, _| t.forget_failures());
        }
        self.voice.update(cx, |voice, cx| {
            if reconnected {
                voice.reconnected(window, cx)
            } else {
                voice.state_changed(&state, cx)
            }
        });
        self.messages.update(cx, |messages, cx| {
            messages.set_state(state, cx);
            // The server does not replay what was sent while disconnected.
            if reconnected {
                messages.reload(cx);
            }
        });
        self.mark_read(window, cx);
        self.update_composer(window, cx);
        if let Some(settings) = &self.settings {
            settings.update(cx, |settings, cx| settings.refresh(self.state.clone(), cx));
        }
        cx.notify();
    }

    fn saved(&self, tokens: Option<Tokens>) -> store::Saved {
        store::Saved {
            server_url: Some(self.server_url.clone()),
            tokens,
        }
    }

    /// Visible channels in sidebar order: uncategorised ones first, then each
    /// category by position.
    pub fn ordered_channels(&self) -> Vec<&ripcord_client::protocol::Channel> {
        let mut categories: Vec<_> = self.state.categories.values().collect();
        categories.sort_by_key(|c| (c.position, c.id));
        let rank = |category_id: Option<i64>| {
            category_id
                .and_then(|id| categories.iter().position(|c| c.id == id))
                .map_or(0, |ix| ix + 1)
        };
        let mut channels = self.state.visible_channels();
        channels.sort_by_key(|c| (rank(c.category_id), c.position, c.id));
        channels
    }

    pub fn select(&mut self, channel_id: Option<i64>, window: &mut Window, cx: &mut Context<Self>) {
        let changed = self.selected != channel_id;
        self.selected = channel_id;
        self.settings = None;
        if changed {
            self.pending.clear();
            self.typed_at = None;
            self.messages
                .update(cx, |messages, cx| messages.open(channel_id, cx));
        }
        self.update_composer(window, cx);
        self.mark_read(window, cx);
        cx.notify();
    }

    /// Marks the open channel read while someone can see it: the window is
    /// active and the channel, not settings, is showing.
    fn mark_read(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(channel_id) = self.selected else {
            return;
        };
        let unread = self
            .state
            .read_states
            .get(&channel_id)
            .is_some_and(|r| r.unread_count > 0);
        if !unread || self.marking_read || self.settings.is_some() || !window.is_window_active() {
            return;
        }
        self.marking_read = true;
        let params = MarkReadParams { channel_id };
        let client = self.client.clone();
        let done = net::spawn(cx, async move {
            client.request::<MarkChannelRead>(params).await
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Err(error) = done.await {
                tracing::warn!(%error, "marking a channel read");
            }
            // Messages that arrived while it was in flight count again.
            this.update_in(cx, |this, window, cx| {
                this.marking_read = false;
                this.mark_read(window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn update_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(channel) = self.selected.and_then(|id| self.state.channels.get(&id)) else {
            return;
        };
        let can_send = self
            .state
            .has_channel_permission(channel.id, Permission::SendMessages);
        let placeholder = if can_send {
            format!("Message #{}", channel.name)
        } else {
            "You cannot send messages in this channel".into()
        };
        self.composer.update(cx, |composer, cx| {
            composer.set_placeholder(placeholder, window, cx);
            composer.set_disabled(!can_send, cx);
        });
    }

    pub fn send(&mut self, content: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(channel_id) = self.selected else {
            return;
        };
        if content.is_empty() && self.pending.is_empty() {
            return;
        }
        // Every early return keeps the draft and the attachments.
        if self.sending {
            return;
        }
        if self.uploading > 0 {
            window.push_notification(Notification::info("Wait for the uploads to finish."), cx);
            return;
        }
        if self.status != Status::Connected {
            window.push_notification(
                Notification::info("Not connected. Your message is kept; send it again soon."),
                cx,
            );
            return;
        }
        self.sending = true;
        let files: Vec<String> = self.pending.iter().map(|f| f.id.clone()).collect();
        let params = SendMessageParams {
            channel_id,
            content: content.clone(),
            files: files.clone(),
        };
        let client = self.client.clone();
        let sent = net::spawn(
            cx,
            async move { client.request::<SendMessage>(params).await },
        );
        cx.spawn_in(window, async move |this, cx| {
            let sent = sent.await;
            this.update_in(cx, |this, window, cx| {
                this.sending = false;
                match sent {
                    Ok(_) => {
                        this.pending.retain(|f| !files.contains(&f.id));
                        // Leave anything typed while the send was in flight.
                        if this.composer.read(cx).wire(cx) == content {
                            this.composer.update(cx, |c, cx| c.clear(window, cx));
                        }
                    }
                    Err(error) => {
                        window.push_notification(Notification::error(describe(&error)), cx)
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Tells the channel the user is typing, at most every 3 seconds.
    fn signal_typing(&mut self, cx: &mut Context<Self>) {
        let Some(channel_id) = self.selected else {
            return;
        };
        if self
            .typed_at
            .is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(3))
        {
            return;
        }
        self.typed_at = Some(std::time::Instant::now());
        let client = self.client.clone();
        let params = TypingParams { channel_id };
        // Fire and forget: dropping the handle leaves the request running.
        drop(net::spawn(cx, async move {
            if let Err(error) = client.request::<SignalTyping>(params).await {
                tracing::debug!(%error, "signalling typing");
            }
        }));
    }

    /// Asks for files to attach to the next message.
    fn pick_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| this.attach_paths(paths, window, cx))
                .ok();
        })
        .detach();
    }

    pub fn attach_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for path in paths {
            self.attach(path, window, cx);
        }
    }

    /// Uploads the file at `path` as a temporary file for the next message.
    pub fn attach(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.uploading += 1;
        let client = self.client.clone();
        let origin = self.server_url.clone();
        let upload = net::spawn(cx, async move { upload_file(&client, &origin, path).await });
        cx.spawn_in(window, async move |this, cx| {
            let upload = upload.await;
            this.update_in(cx, |this, window, cx| {
                this.uploading -= 1;
                match upload {
                    Ok(file) => this.pending.push(file),
                    Err(message) => window.push_notification(Notification::error(message), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let state = self.state.clone();
        let origin = self.server_url.clone();
        let chat = cx.entity().downgrade();
        self.settings =
            Some(cx.new(|cx| SettingsView::new(client, origin, state, chat, window, cx)));
        cx.notify();
    }

    pub fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
        self.mark_read(window, cx);
        cx.notify();
    }

    /// Revokes the refresh token and forgets the session.
    pub fn sign_out(&mut self, cx: &mut Context<Self>) {
        let refresh_token = self.client.tokens().refresh_token;
        let auth = Auth::new(&self.server_url);
        // Leaves voice first: logout could close the socket before
        // voice.leave reaches the server, leaving a ghost seat for 60 s.
        let left = self.voice.update(cx, |voice, cx| voice.leave(cx));
        drop(net::spawn(cx, async move {
            left.await;
            auth.logout(&refresh_token).await
        }));
        store::save(&self.dir, &self.saved(None));
        cx.emit(SignedOut(None));
    }

    fn change_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let params = ChangePasswordParams {
            current_password: self.current_password.read(cx).value().to_string(),
            new_password: self.new_password.read(cx).value().to_string(),
        };
        call_renewing::<ChangePassword, _>(&self.client, params, window, cx, |_, _, _| {});
    }

    /// Opens a member's profile, with the moderation actions the caller may
    /// take on them.
    pub fn open_profile(&mut self, user_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let chat = cx.entity().downgrade();
        let thumbnails = self.thumbnails.clone();
        let reason = cx.new(|cx| InputState::new(window, cx).placeholder("Reason (optional)"));
        let new_password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("New password for them")
                .masked(true)
        });
        window.open_dialog(cx, move |dialog, _, cx| {
            let content = chat.upgrade().map(|view| {
                view.read(cx)
                    .render_profile(user_id, &chat, &reason, &new_password, cx)
            });
            dialog.w(px(440.)).children(content.map(|content| {
                // Dialogs render outside the window's image cache.
                div().image_cache(thumbnails.clone()).child(content)
            }))
        });
    }

    fn render_profile(
        &self,
        user_id: i64,
        chat: &WeakEntity<Self>,
        reason: &Entity<InputState>,
        new_password: &Entity<InputState>,
        cx: &gpui::App,
    ) -> gpui::AnyElement {
        let Some(member) = self.state.members.get(&user_id) else {
            return div()
                .child("This user no longer exists.")
                .into_any_element();
        };
        let theme = cx.theme();
        let state = &self.state;
        let mut roles: Vec<_> = state.roles.values().collect();
        roles.sort_by_key(|r| r.id);
        let target_is_owner = member.role_ids.contains(&OWNER_ROLE_ID);
        let is_me = member.id == state.me.id;
        let can_moderate = state.has_permission(Permission::ManageUsers)
            && !is_me
            && (!target_is_owner || state.is_owner());
        let owner_only = state.is_owner() && !is_me;

        let action = |id: &'static str, label: &'static str, danger: bool, run: Action| {
            let chat = chat.clone();
            let reason = reason.clone();
            let new_password = new_password.clone();
            Button::new(id)
                .label(label)
                .when(danger, |b| b.danger())
                .when(!danger, |b| b.outline())
                .on_click(move |_, window, cx| {
                    let reason =
                        Some(reason.read(cx).value().trim().to_string()).filter(|r| !r.is_empty());
                    let password = new_password.read(cx).value().to_string();
                    chat.update(cx, |this, cx| match run {
                        Action::Delete | Action::ResetTotp => {
                            this.confirm_moderation(user_id, run, window, cx)
                        }
                        _ => this.moderate(user_id, run, reason, password, window, cx),
                    })
                    .ok();
                })
        };

        v_flex()
            .gap_3()
            .child(
                div()
                    .h(px(96.))
                    .rounded_md()
                    .overflow_hidden()
                    .bg(member
                        .banner_color
                        .as_deref()
                        .and_then(parse_color)
                        .unwrap_or(theme.accent))
                    .when_some(member.banner.as_ref(), |el, banner| {
                        el.child(
                            img(format!("{}{}", self.server_url, banner.path()))
                                .size_full()
                                .object_fit(gpui::ObjectFit::Cover),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap_3()
                    .child(member_avatar(
                        Some(member),
                        &member.name,
                        member.id,
                        &self.server_url,
                        48.,
                    ))
                    .child(
                        v_flex()
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::BOLD)
                                    .child(member.name.clone()),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child(
                                        div()
                                            .size(px(8.))
                                            .rounded_full()
                                            .bg(presence_color(member.status, cx)),
                                    )
                                    .child(presence_label(member.status))
                                    .when(member.banned, |el| el.child("· banned")),
                            ),
                    ),
            )
            .when_some(member.bio.clone(), |el, bio| {
                el.child(div().text_sm().child(bio))
            })
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("Member since {}", local_date(member.created_at))),
            )
            .child(
                h_flex().flex_wrap().gap_1().children(
                    roles
                        .iter()
                        .filter(|r| member.role_ids.contains(&r.id))
                        .map(|r| role_tag(&r.name, &r.color)),
                ),
            )
            .when(can_moderate, |el| {
                el.child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Roles"),
                )
                .child(
                    h_flex().flex_wrap().gap_3().children(
                        roles
                            .iter()
                            .filter(|r| member.role_ids.contains(&r.id) || can_grant(state, r))
                            .map(|role| {
                                let has = member.role_ids.contains(&role.id);
                                let chat = chat.clone();
                                let role_id = role.id;
                                Checkbox::new(("role", role.id as u64))
                                    .label(role.name.clone())
                                    .checked(has)
                                    .on_click(move |checked, window, cx| {
                                        chat.update(cx, |this, cx| {
                                            this.set_role(user_id, role_id, *checked, window, cx)
                                        })
                                        .ok();
                                    })
                            }),
                    ),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Moderation"),
                )
                .child(Input::new(reason).aria_label("Reason"))
                .child(
                    h_flex()
                        .gap_2()
                        .when(member.status != PresenceStatus::Offline, |el| {
                            el.child(action("kick", "Kick", false, Action::Kick))
                        })
                        .child(if member.banned {
                            action("unban", "Unban", false, Action::Unban)
                        } else {
                            action("ban", "Ban", true, Action::Ban)
                        }),
                )
            })
            .when(owner_only, |el| {
                el.child(Input::new(new_password).aria_label("New password"))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(action(
                                "reset-password",
                                "Reset password",
                                false,
                                Action::ResetPassword,
                            ))
                            .child(action("reset-2fa", "Reset 2FA", false, Action::ResetTotp))
                            .child(action("delete", "Delete user", true, Action::Delete)),
                    )
            })
            .into_any_element()
    }

    /// Asks before deleting a user or turning off their 2FA. The question
    /// opens over the profile; a deletion closes both once it succeeds.
    pub fn confirm_moderation(
        &mut self,
        user_id: i64,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self
            .state
            .members
            .get(&user_id)
            .map_or_else(|| "this user".to_string(), |m| m.name.clone());
        let (title, detail, confirm) = match action {
            Action::Delete => (
                format!("Delete {name}?"),
                "This removes the account and all its messages.",
                "Delete",
            ),
            _ => (
                format!("Reset 2FA for {name}?"),
                "They can sign in with their password alone until they set it up again.",
                "Reset 2FA",
            ),
        };
        let chat = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let chat = chat.clone();
            dialog.centered().title(title.clone()).w(px(400.)).child(
                v_flex()
                    .gap_4()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(detail),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .justify_end()
                            .child(
                                Button::new("cancel-moderation")
                                    .ghost()
                                    .label("Cancel")
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(
                                Button::new("confirm-moderation")
                                    .danger()
                                    .label(confirm)
                                    .on_click(move |_, window, cx| {
                                        window.close_dialog(cx);
                                        chat.update(cx, |this, cx| {
                                            this.moderate(
                                                user_id,
                                                action,
                                                None,
                                                String::new(),
                                                window,
                                                cx,
                                            )
                                        })
                                        .ok();
                                    }),
                            ),
                    ),
            )
        });
    }

    fn set_role(
        &mut self,
        user_id: i64,
        role_id: i64,
        add: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let params = UserRoleParams { user_id, role_id };
        if add {
            call::<AddUserRole, _>(&self.client, params, window, cx, |_, _, _, _| {});
        } else {
            call::<RemoveUserRole, _>(&self.client, params, window, cx, |_, _, _, _| {});
        }
    }

    pub fn moderate(
        &mut self,
        user_id: i64,
        action: Action,
        reason: Option<String>,
        new_password: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let done = |message: &'static str| {
            move |_: &mut Self, _, window: &mut Window, cx: &mut Context<Self>| {
                window.push_notification(Notification::success(message), cx)
            }
        };
        let moderate = ModerateUserParams { user_id, reason };
        let user = UserIdParams { user_id };
        let client = self.client.clone();
        match action {
            Action::Kick => call::<KickUser, _>(&client, moderate, window, cx, done("Kicked")),
            Action::Ban => call::<BanUser, _>(&client, moderate, window, cx, done("Banned")),
            Action::Unban => call::<UnbanUser, _>(&client, user, window, cx, done("Unbanned")),
            Action::ResetPassword => call::<ResetUserPassword, _>(
                &client,
                ResetPasswordParams {
                    user_id,
                    new_password,
                },
                window,
                cx,
                done("Password reset. They must change it at next sign-in."),
            ),
            Action::ResetTotp => {
                call::<ResetUserTotp, _>(&client, user, window, cx, done("2FA turned off"))
            }
            Action::Delete => {
                call::<DeleteUser, _>(&client, user, window, cx, |_, _, window, cx| {
                    window.close_dialog(cx);
                    window.push_notification(Notification::success("User deleted"), cx)
                })
            }
        }
    }

    fn render_channels(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        let mut category = None;
        for channel in self.ordered_channels() {
            if channel.category_id != category {
                category = channel.category_id;
                if let Some(c) = category.and_then(|id| self.state.categories.get(&id)) {
                    rows.push(
                        div()
                            .id(("category", c.id as u64))
                            .role(gpui::Role::Heading)
                            .aria_label(SharedString::from(c.name.clone()))
                            .pt_3()
                            .px_2()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(c.name.to_uppercase())
                            .into_any_element(),
                    );
                }
            }
            let id = channel.id;
            let selected = self.selected == Some(id);
            let text = channel.kind == ChannelKind::Text;
            let sigil = if text { "#" } else { "Voice channel, " };
            let unread = self
                .state
                .read_states
                .get(&id)
                .map_or(0, |r| r.unread_count);
            let label = format!(
                "{sigil}{}{}{}",
                channel.name,
                if channel.private { ", private" } else { "" },
                if unread > 0 {
                    format!(", {unread} unread")
                } else {
                    String::new()
                }
            );
            rows.push(
                h_flex()
                    .id(("channel", id as u64))
                    .role(gpui::Role::ListItem)
                    .aria_label(SharedString::from(label))
                    .aria_selected(selected)
                    .tab_index(0)
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .text_color(if selected {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .when(selected, |el| el.bg(theme.accent))
                    .cursor_pointer()
                    .hover(|el| el.bg(theme.accent.opacity(0.5)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_channel(id, text, window, cx)
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            this.open_channel(id, text, window, cx)
                        }
                    }))
                    .child(div().w(px(22.)).flex_none().child(if text {
                        IconName::Hash
                    } else {
                        IconName::Volume2
                    }))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .when(unread > 0, |el| {
                                el.font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                            })
                            .child(channel.name.clone()),
                    )
                    .when(channel.private, |el| el.child(div().text_xs().child("🔒")))
                    .when(unread > 0, |el| {
                        el.child(
                            div()
                                .px_1p5()
                                .rounded_full()
                                .bg(theme.danger)
                                .text_color(gpui::white())
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .child(if unread > 99 {
                                    "99+".to_string()
                                } else {
                                    unread.to_string()
                                }),
                        )
                    })
                    .into_any_element(),
            );
            if !text {
                let mut seats = self.state.voice_members(id);
                seats.sort_by_key(|seat| self.member_name(seat.user_id).to_lowercase());
                rows.extend(
                    seats
                        .into_iter()
                        .map(|seat| self.render_voice_member(seat, cx).into_any_element()),
                );
            }
        }
        v_flex()
            .id("channels")
            .role(gpui::Role::List)
            .aria_label("Channels")
            .flex_1()
            .overflow_y_scroll()
            .gap_0p5()
            .children(rows)
    }

    /// A text channel opens; a voice channel joins.
    fn open_channel(&mut self, id: i64, text: bool, window: &mut Window, cx: &mut Context<Self>) {
        if text {
            self.select(Some(id), window, cx)
        } else {
            self.voice
                .update(cx, |voice, cx| voice.join(id, window, cx))
        }
    }

    fn member_name(&self, user_id: i64) -> String {
        self.state
            .members
            .get(&user_id)
            .map_or_else(|| format!("User {user_id}"), |m| m.name.clone())
    }

    /// Someone in a voice channel, with their state. A live share or camera
    /// in the caller's own call opens on the stage when clicked.
    fn render_voice_member(
        &self,
        seat: &ripcord_client::protocol::voice::VoiceMember,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let user_id = seat.user_id;
        let name = self.member_name(user_id);
        let voice = self.voice.read(cx);
        let speaking = voice.speaking(user_id);
        let state = seat.state;
        let mut flags = Vec::new();
        if speaking {
            flags.push("speaking");
        }
        if state.mic_muted {
            flags.push("muted");
        }
        if state.sound_muted {
            flags.push("deafened");
        }
        if state.sharing_screen {
            flags.push("sharing their screen");
        }
        if state.webcam_enabled {
            flags.push("camera on");
        }
        let label = std::iter::once(name.as_str())
            .chain(flags)
            .collect::<Vec<_>>()
            .join(", ");
        let watch_tag = |id: &'static str, text: &'static str, source: TrackSource| {
            let sid = voice.video_of(user_id, source);
            let watching = sid.is_some() && sid == voice.watching();
            Button::new((id, user_id as u64))
                .compact()
                .xsmall()
                .label(text)
                .when(watching, |b| b.primary())
                .when(!watching, |b| b.danger())
                .disabled(sid.is_none())
                .tooltip("Watch")
                .on_click(cx.listener(move |this, _, _, cx| {
                    let sid = sid.clone();
                    this.voice.update(cx, |voice, cx| voice.watch(sid, cx))
                }))
        };
        let member = self.state.members.get(&user_id);
        h_flex()
            .id(("voice-member", user_id as u64))
            .role(gpui::Role::ListItem)
            .aria_label(SharedString::from(label))
            .pl(px(28.))
            .pr_1()
            .py_0p5()
            .gap_2()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(
                div()
                    .flex_none()
                    .rounded_full()
                    .border_2()
                    .border_color(if speaking {
                        theme.success
                    } else {
                        gpui::transparent_black()
                    })
                    .child(member_avatar(member, &name, user_id, &self.server_url, 20.)),
            )
            .child(div().flex_1().truncate().child(name))
            .when(state.mic_muted, |el| el.child(div().text_xs().child("🔇")))
            .when(state.sound_muted, |el| {
                el.child(div().text_xs().child("🎧"))
            })
            .when(state.webcam_enabled, |el| {
                el.child(watch_tag("watch-camera", "CAM", TrackSource::Camera))
            })
            .when(state.sharing_screen, |el| {
                el.child(watch_tag("watch-screen", "LIVE", TrackSource::Screenshare))
            })
    }

    /// The call controls above the user bar while in voice.
    fn render_voice_panel(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let theme = cx.theme();
        let voice = self.voice.read(cx);
        let channel_id = voice.channel_id?;
        let channel = self
            .state
            .channels
            .get(&channel_id)
            .map_or_else(String::new, |c| c.name.clone());
        let connected = voice.session.is_some();
        let allowed = voice.read(|s| s.allowed).unwrap_or_default();
        let sharing = voice.read(|s| s.sharing.is_some()).unwrap_or(false);
        let camera = voice.read(|s| s.camera.is_some()).unwrap_or(false);
        let (muted, deafened) = (voice.mic_muted, voice.deafened);
        let toggle = |id: &'static str, label: &'static str, icon: IconName, on: bool| {
            Button::new(id)
                .icon(icon)
                .accessibility_label(label)
                .tooltip(label)
                .when(on, |b| b.primary())
        };
        Some(
            v_flex()
                .id("voice-panel")
                .role(gpui::Role::Group)
                .aria_label("Voice")
                .p_3()
                .bg(theme.background)
                .gap_1()
                .border_t_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if connected {
                            theme.success
                        } else {
                            theme.warning
                        })
                        .child(if connected {
                            "Voice connected"
                        } else {
                            "Connecting…"
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .truncate()
                        .text_color(theme.muted_foreground)
                        .child(channel),
                )
                .child(
                    h_flex()
                        .mt_1()
                        .justify_between()
                        .child(
                            toggle(
                                "voice-mute",
                                if muted { "Unmute" } else { "Mute" },
                                if muted {
                                    IconName::MicOff
                                } else {
                                    IconName::Mic
                                },
                                muted,
                            )
                            .disabled(!allowed.mic)
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.voice
                                        .update(cx, |voice, cx| voice.set_muted(!muted, cx))
                                },
                            )),
                        )
                        .child(
                            toggle(
                                "voice-deafen",
                                if deafened { "Undeafen" } else { "Deafen" },
                                if deafened {
                                    IconName::HeadphoneOff
                                } else {
                                    IconName::Headphones
                                },
                                deafened,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.voice
                                        .update(cx, |voice, cx| voice.set_deafened(!deafened, cx))
                                },
                            )),
                        )
                        .child(
                            toggle(
                                "voice-share",
                                if sharing { "Stop share" } else { "Share" },
                                IconName::ScreenShare,
                                sharing,
                            )
                            .disabled(!connected || !allowed.screen || !capture::SUPPORTED)
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.voice.update(cx, |voice, cx| {
                                        if sharing {
                                            voice.stop_sharing(cx)
                                        } else {
                                            voice.open_share_picker(window, cx)
                                        }
                                    })
                                },
                            )),
                        )
                        .child(
                            toggle(
                                "voice-camera",
                                if camera { "Camera off" } else { "Camera" },
                                if camera {
                                    IconName::Video
                                } else {
                                    IconName::VideoOff
                                },
                                camera,
                            )
                            .disabled(!connected || !allowed.camera || !capture::SUPPORTED)
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.voice
                                        .update(cx, |voice, cx| voice.set_camera(!camera, cx))
                                },
                            )),
                        )
                        .child(
                            Button::new("voice-leave")
                                .danger()
                                .icon(IconName::PhoneOff)
                                .accessibility_label("Leave")
                                .tooltip("Leave voice")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.voice.update(cx, |voice, cx| drop(voice.leave(cx)))
                                })),
                        ),
                ),
        )
    }

    /// The watched share or camera above the messages, while watching.
    fn render_stage(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let voice = self.voice.read(cx);
        if !voice.stage.read(cx).watching {
            return None;
        }
        let theme = cx.theme();
        let who = voice
            .read(|s| {
                let sid = s.watching.clone()?;
                let video = s.videos.iter().find(|v| v.sid == sid)?;
                let user_id = crate::voice::user_id_of(&video.identity)?;
                let what = match video.source {
                    TrackSource::Camera => "camera",
                    _ => "screen",
                };
                Some(format!("{}'s {what}", self.member_name(user_id)))
            })
            .flatten()
            .unwrap_or_else(|| "A share that stopped".into());
        Some(
            v_flex()
                .id("stage")
                .role(gpui::Role::Group)
                .aria_label("Watching")
                .flex_1()
                .flex_grow(1.6)
                .min_h(px(200.))
                .border_b_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .px_4()
                        .py_1()
                        .gap_2()
                        .text_sm()
                        .child(div().flex_1().truncate().child(format!("Watching {who}")))
                        .child(
                            Button::new("stop-watching")
                                .ghost()
                                .compact()
                                .small()
                                .label("Stop watching")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.voice.update(cx, |voice, cx| voice.watch(None, cx))
                                })),
                        ),
                )
                .child(div().flex_1().min_h_0().child(voice.stage.clone())),
        )
    }

    fn render_members(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mut members: Vec<&Member> = self.state.members.values().collect();
        members.sort_by_key(|m| m.name.to_lowercase());
        // Only moderators see banned members, so they can open them to unban.
        let (banned, members): (Vec<&Member>, Vec<&Member>) =
            members.into_iter().partition(|m| m.banned);
        let banned = if self.state.has_permission(Permission::ManageUsers) {
            banned
        } else {
            Vec::new()
        };
        let (online, offline): (Vec<&Member>, Vec<&Member>) = members
            .into_iter()
            .partition(|m| !matches!(m.status, PresenceStatus::Offline | PresenceStatus::Unknown));
        let row = |member: &Member, cx: &Context<Self>| {
            let id = member.id;
            h_flex()
                .id(("member", id as u64))
                .role(gpui::Role::ListItem)
                .aria_label(SharedString::from(format!(
                    "{}, {}",
                    member.name,
                    presence_label(member.status)
                )))
                .tab_index(0)
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .hover(|el| el.bg(cx.theme().accent.opacity(0.5)))
                .when(member.status == PresenceStatus::Offline, |el| {
                    el.opacity(0.5)
                })
                .on_click(cx.listener(move |this, _, window, cx| this.open_profile(id, window, cx)))
                .child(
                    div()
                        .relative()
                        .child(member_avatar(
                            Some(member),
                            &member.name,
                            member.id,
                            &self.server_url,
                            28.,
                        ))
                        .child(
                            div()
                                .absolute()
                                .bottom_0()
                                .right_0()
                                .size(px(10.))
                                .rounded_full()
                                .border_2()
                                .border_color(cx.theme().sidebar)
                                .bg(presence_color(member.status, cx)),
                        ),
                )
                .child(div().truncate().child(member.name.clone()))
        };
        let heading = |text: String| {
            div()
                .pt_3()
                .px_2()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let online_heading = heading(format!("ONLINE — {}", online.len()));
        let offline_heading = heading(format!("OFFLINE — {}", offline.len()));
        let online: Vec<_> = online.into_iter().map(|m| row(m, cx)).collect();
        let offline: Vec<_> = offline.into_iter().map(|m| row(m, cx)).collect();
        let banned_heading =
            (!banned.is_empty()).then(|| heading(format!("BANNED — {}", banned.len())));
        let banned: Vec<_> = banned.into_iter().map(|m| row(m, cx)).collect();
        v_flex()
            .id("members")
            .role(gpui::Role::List)
            .aria_label("Members")
            .w(px(220.))
            .h_full()
            .p_2()
            .overflow_y_scroll()
            .bg(cx.theme().sidebar)
            .border_l_1()
            .border_color(cx.theme().border)
            .child(online_heading)
            .children(online)
            .child(offline_heading)
            .children(offline)
            .children(banned_heading)
            .children(banned)
    }

    fn render_main(&self, cx: &Context<Self>) -> gpui::AnyElement {
        if let Some(settings) = &self.settings {
            return settings.clone().into_any_element();
        }
        let theme = cx.theme();
        let channel = self.selected.and_then(|id| self.state.channels.get(&id));
        v_flex()
            .flex_1()
            .h_full()
            .min_w_0()
            .child(
                h_flex()
                    .h(px(48.))
                    .px_4()
                    .gap_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(channel.map_or_else(String::new, |c| format!("# {}", c.name))),
                    )
                    .when_some(channel.and_then(|c| c.topic.clone()), |el, topic| {
                        el.child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(topic),
                        )
                    })
                    .when(self.status == Status::Reconnecting, |el| {
                        el.child(Tag::warning().child("Reconnecting…"))
                    }),
            )
            .children(self.render_stage(cx))
            .child(match channel {
                Some(_) => div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.messages.clone())
                    .into_any_element(),
                None => div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(theme.muted_foreground)
                    .child("No text channels you can see.")
                    .into_any_element(),
            })
            .when(channel.is_some(), |el| el.child(self.render_composer(cx)))
            .into_any_element()
    }

    fn render_composer(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let can_upload = self.selected.is_some_and(|id| {
            self.state
                .has_channel_permission(id, Permission::UploadFiles)
        }) && self.state.has_permission(Permission::UploadFiles);
        let chips = self.pending.iter().enumerate().map(|(ix, file)| {
            h_flex()
                .id(("pending", ix))
                .gap_1()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(theme.secondary)
                .text_sm()
                .child(file.original_name.clone())
                .child(
                    Button::new(("remove-pending", ix))
                        .ghost()
                        .compact()
                        .label("×")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if ix < this.pending.len() {
                                this.pending.remove(ix);
                            }
                            cx.notify();
                        })),
                )
        });
        v_flex()
            .px_4()
            .pb_4()
            .gap_2()
            .when(!self.pending.is_empty() || self.uploading > 0, |el| {
                el.child(h_flex().flex_wrap().gap_2().children(chips).when(
                    self.uploading > 0,
                    |el| {
                        el.child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(format!("Uploading {}…", self.uploading)),
                        )
                    },
                ))
            })
            .child(
                h_flex()
                    .items_end()
                    .gap_2()
                    .when(can_upload, |el| {
                        el.child(
                            Button::new("attach")
                                .outline()
                                .label("+")
                                .tooltip("Attach files")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.pick_files(window, cx)),
                                ),
                        )
                    })
                    .child(div().flex_1().child(self.composer.clone())),
            )
    }

    fn render_must_change_password(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.background)
            .child(
                v_flex()
                    .w(px(380.))
                    .p_6()
                    .gap_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.sidebar)
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .child("Choose a new password"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("An owner reset your password. Set your own to continue."),
                    )
                    .child(Input::new(&self.current_password).aria_label("Current password"))
                    .child(Input::new(&self.new_password).aria_label("New password"))
                    .child(
                        Button::new("change-password")
                            .primary()
                            .label("Change password")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.change_password(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("sign-out")
                            .ghost()
                            .label("Sign out")
                            .on_click(cx.listener(|this, _, _, cx| this.sign_out(cx))),
                    ),
            )
    }
}

#[derive(Clone, Copy)]
pub enum Action {
    Kick,
    Ban,
    Unban,
    ResetPassword,
    ResetTotp,
    Delete,
}

/// Whether the caller may give `role` to someone: only Owners grant Owner,
/// and nobody grants a permission they lack.
pub fn can_grant(state: &ripcord_client::State, role: &ripcord_client::protocol::Role) -> bool {
    (role.id != OWNER_ROLE_ID || state.is_owner())
        && role.permissions.iter().all(|p| state.has_permission(*p))
}

pub fn role_tag(name: &str, color: &str) -> impl IntoElement {
    let color = parse_color(color).unwrap_or(gpui::white());
    Tag::custom(color.opacity(0.15), color, color.opacity(0.5))
        .rounded_full()
        .child(name.to_string())
}

impl Render for ChatView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.state.me.must_change_password {
            return self.render_must_change_password(cx).into_any_element();
        }
        let theme = cx.theme();
        let me = self.state.my_member();
        let my_name = me.map_or(self.state.me.identity.clone(), |m| m.name.clone());
        let my_status = me.map_or(PresenceStatus::Online, |m| m.status);
        let sidebar = v_flex()
            .w(px(240.))
            .flex_none()
            .h_full()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .h(px(48.))
                    .px_4()
                    .border_b_1()
                    .border_color(theme.border)
                    .font_weight(FontWeight::BOLD)
                    .gap_2()
                    .when_some(self.state.server.logo.as_ref(), |el, logo| {
                        el.child(
                            img(format!("{}{}", self.server_url, logo.path()))
                                .flex_none()
                                .size(px(24.))
                                .rounded_md()
                                .object_fit(gpui::ObjectFit::Cover),
                        )
                    })
                    .child(div().truncate().child(self.state.server.name.clone())),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p_2()
                    .flex()
                    .child(self.render_channels(cx)),
            )
            .children(self.render_voice_panel(cx))
            .child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(member_avatar(
                        me,
                        &my_name,
                        self.state.me.id,
                        &self.server_url,
                        32.,
                    ))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(my_name),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(presence_color(my_status, cx))
                                    .child(presence_label(my_status)),
                            ),
                    )
                    .child(
                        Button::new("open-settings")
                            .ghost()
                            .label("Settings")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_settings(window, cx)),
                            ),
                    ),
            );

        h_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            // Every image in the window loads through the thumbnail cache.
            .image_cache(self.thumbnails.clone())
            .child(sidebar)
            .child(self.render_main(cx))
            .when(self.settings.is_none(), |el| {
                el.child(self.render_members(cx))
            })
            .into_any_element()
    }
}
