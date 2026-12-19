//! The signed-in window: the channel list with who is in each voice channel,
//! the open channel with its composer, the voice panel and the watched video,
//! the member list with presence, and profiles. Settings and administration
//! open in place of the channel.

mod directs;

pub(crate) use directs::DirectNames;
use std::{collections::HashMap, path::PathBuf, sync::Arc};

use gpui::{
    AppContext as _, Context, Entity, EventEmitter, Focusable as _, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Subscription, Task, WeakEntity,
    Window, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputContent, InputState},
    notification::Notification,
    popover::Popover,
    resizable::HandleEdge,
    resize_handle,
    tag::Tag,
    tooltip::Tooltip,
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
            MarkChannelRead, MarkDirectRead, MarkDirectReadParams, MarkReadParams,
            ModerateUserParams, RemoveUserRole, ResetPasswordParams, ResetUserPassword,
            ResetUserTotp, SendDirect, SendDirectParams, SendMessage, SendMessageParams,
            SetDirectBlock, SetDirectBlockParams, SignalTyping, TypingParams, UnbanUser,
            UserIdParams, UserRoleParams,
        },
    },
};
use tokio::sync::broadcast::error::RecvError;

use crate::{
    composer::{Composer, Submit, Typed},
    connect::{Connected, describe},
    media::capture,
    messages::{MessageError, MessageList, Thumbnails},
    net, parse_color,
    settings::SettingsView,
    store,
    voice::{Problem, Voice},
};

/// The session ended. Carries the reason to show, or `None` after the user
/// signed out.
pub struct SignedOut(pub Option<String>);

const MIN_SIDEBAR: u32 = 240;
const MAX_SIDEBAR: u32 = 420;
const MEMBERS_WIDTH: gpui::Pixels = px(240.);
const CHAT_WIDTH: gpui::Pixels = px(440.);
const HEADER_HEIGHT: gpui::Rems = crate::ui(48.);

struct ResizeSidebar;

/// A pair keeps the same key before and after either person first sends.
/// A group always has its own key, even with just two members left.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Destination {
    Room(i64),
    Peer(i64),
}

impl Destination {
    fn available(self, state: &ripcord_client::State) -> bool {
        match self {
            Self::Peer(id) => state.supports_directs && state.members.contains_key(&id),
            Self::Room(id) => {
                state.directs.contains_key(&id)
                    || state
                        .channels
                        .get(&id)
                        .is_some_and(|c| c.kind == ChannelKind::Text)
            }
        }
    }
}

#[derive(Default)]
pub struct Draft {
    /// The active draft lives in the composer; parked drafts retain inline tokens.
    text: Option<InputContent>,
    pub pending: Vec<TempFile>,
    pub uploading: usize,
    pub failed: Vec<(PathBuf, String)>,
    sending: bool,
    pub send_error: Option<MessageError>,
    serial: u64,
}

pub struct ChatView {
    pub client: Arc<Client>,
    server_url: String,
    pub(crate) dir: PathBuf,
    pub state: Arc<ripcord_client::State>,
    direct_names: DirectNames,
    status: Status,
    /// The client's generation the open channel's history was loaded at.
    generation: u64,
    saved_tokens: Tokens,
    /// History id. None for a new one-to-one draft or no selection.
    pub selected: Option<i64>,
    destination: Option<Destination>,
    navigation: u64,
    created_group: Option<i64>,
    pub composer: Entity<Composer>,
    pub messages: Entity<MessageList>,
    pub thumbnails: Entity<Thumbnails>,
    pub draft: Draft,
    parked: HashMap<Destination, Draft>,
    marking_read: bool,
    last_direct_mark: Option<(i64, i64)>,
    /// When `messages.typing` last went out for the open channel.
    typed_at: Option<std::time::Instant>,
    pub settings: Option<Entity<SettingsView>>,
    inbox_open: bool,
    show_all_directs: bool,
    sidebar_width: u32,
    /// Whether wide channels and groups show the member rail.
    pub members_open: bool,
    /// Whether the member list shows its offline rows.
    pub offline_open: bool,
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
        PresenceStatus::Online => "Online",
        PresenceStatus::Away => "Away",
        PresenceStatus::Idle => "Idle",
        _ => "Offline",
    }
}

fn is_offline(status: PresenceStatus) -> bool {
    matches!(status, PresenceStatus::Offline | PresenceStatus::Unknown)
}

fn presence_avatar(
    avatar: gpui::AnyElement,
    status: PresenceStatus,
    surface: Option<Hsla>,
    cx: &gpui::App,
) -> gpui::Div {
    div()
        .relative()
        .flex_none()
        .size(crate::ui(32.))
        .child(
            div()
                .when(is_offline(status), |el| el.opacity(0.6))
                .child(avatar),
        )
        .when_some(surface, |el, surface| {
            el.child(
                div()
                    .absolute()
                    .bottom_0()
                    .right_0()
                    .size(crate::ui(11.))
                    .rounded_full()
                    .border_2()
                    .border_color(surface)
                    .bg(presence_color(status, cx)),
            )
        })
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
            .size(crate::ui(size))
            .rounded_full()
            .object_fit(gpui::ObjectFit::Cover)
            .into_any_element(),
        None => avatar(name, id, size).into_any_element(),
    }
}

/// The default banner art, behind profiles and the channel list.
static DUSK: std::sync::LazyLock<Arc<gpui::Image>> = std::sync::LazyLock::new(|| {
    Arc::new(gpui::Image::from_bytes(
        gpui::ImageFormat::Png,
        include_bytes!("dusk.png").to_vec(),
    ))
});

pub(crate) fn profile_cover(member: &Member, origin: &str, cx: &gpui::App) -> gpui::Div {
    let theme = cx.theme();
    let color = member.banner_color.as_deref().and_then(parse_color);
    let image = match &member.banner {
        Some(file) => Some(img(format!("{origin}{}", file.path()))),
        None if color.is_none() => Some(img(DUSK.clone())),
        None => None,
    };
    let banner = div()
        .flex_none()
        .h(crate::ui(84.))
        .overflow_hidden()
        .rounded_t_xl()
        .bg(color.unwrap_or(theme.accent))
        .when_some(image, |el, image| {
            el.child(
                image
                    .w_full()
                    .h(crate::ui(84.))
                    .rounded_t_xl()
                    .object_fit(gpui::ObjectFit::Cover),
            )
        });
    let avatar = div()
        .relative()
        .mt(crate::ui(-34.))
        .ml(crate::ui(12.))
        .p_1()
        .self_start()
        .bg(theme.popover)
        .rounded_full()
        .text_2xl()
        .child(member_avatar(
            Some(member),
            &member.name,
            member.id,
            origin,
            66.,
        ))
        .child(
            div()
                .absolute()
                .right_1()
                .bottom_1()
                .size(crate::ui(21.))
                .rounded_full()
                .border_color(theme.popover)
                .border(crate::ui(3.))
                .bg(presence_color(member.status, cx)),
        );
    v_flex()
        .flex_none()
        .rounded_xl()
        .overflow_hidden()
        .bg(theme.popover)
        .text_color(theme.foreground)
        .child(banner)
        .child(avatar)
}

/// Shared by the member popover and the live preview in My account.
pub(crate) fn profile_card(
    member: &Member,
    state: &ripcord_client::State,
    origin: &str,
    cx: &gpui::App,
) -> gpui::Div {
    let theme = cx.theme();
    let roles = member.role_ids.iter().filter_map(|id| state.roles.get(id));
    profile_cover(member, origin, cx).w(crate::ui(324.)).child(
        v_flex()
            .gap_3()
            .px_4()
            .pt_1p5()
            .pb_4()
            .child(
                v_flex()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .child(member.name.clone()),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(presence_label(member.status))
                            .when(member.banned, |el| {
                                el.child(div().text_color(theme.danger).child("Banned"))
                            }),
                    ),
            )
            .when_some(
                member.bio.as_ref().filter(|bio| !bio.trim().is_empty()),
                |el, bio| el.child(div().text_sm().child(bio.clone())),
            )
            .when(!member.role_ids.is_empty(), |el| {
                el.child(h_flex().flex_wrap().gap_1p5().children(roles.map(|role| {
                    h_flex()
                        .max_w_full()
                        .gap_1p5()
                        .rounded_md()
                        .bg(theme.secondary)
                        .px_2()
                        .py_0p5()
                        .child(
                            div()
                                .size(crate::ui(7.))
                                .flex_none()
                                .rounded_full()
                                .bg(parse_color(&role.color).unwrap_or(theme.muted_foreground)),
                        )
                        .child(div().text_xs().truncate().child(role.name.clone()))
                })))
            })
            .child(
                h_flex()
                    .gap_1p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(gpui_component::Icon::new(IconName::CalendarDays).size_3p5())
                    .child(format!("Member since {}", local_date(member.created_at))),
            ),
    )
}

fn profile_header(member: &Member, origin: &str, cx: &gpui::App) -> gpui::Div {
    let theme = cx.theme();
    h_flex()
        .min_w_0()
        .gap_3()
        .child(member_avatar(
            Some(member),
            &member.name,
            member.id,
            origin,
            52.,
        ))
        .child(
            v_flex()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_xl()
                        .font_weight(FontWeight::BOLD)
                        .child(member.name.clone()),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_1p5()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(
                            div()
                                .size(crate::ui(8.))
                                .rounded_full()
                                .bg(presence_color(member.status, cx)),
                        )
                        .child(presence_label(member.status))
                        .when(member.banned, |el| {
                            el.child(div().text_color(theme.danger).child("Banned"))
                        })
                        .child("·")
                        .child(format!("Member since {}", local_date(member.created_at))),
                ),
        )
}

pub fn avatar(name: &str, id: i64, size: f32) -> impl IntoElement {
    // Keep the same user ID slots as iOS's RipcordTheme.avatarColors.
    const DUSK_COLORS: [u32; 8] = [
        0xa53e53, 0x994c2e, 0x246b51, 0x2f639c, 0x7649a9, 0x9b3e75, 0x5155b9, 0x206970,
    ];
    let tint = gpui::rgb(DUSK_COLORS[id.unsigned_abs() as usize % DUSK_COLORS.len()]);
    div()
        .flex_none()
        .size(crate::ui(size))
        .rounded_full()
        .bg(gpui::linear_gradient(
            145.,
            gpui::linear_color_stop(tint, 0.),
            gpui::linear_color_stop(tint.blend(gpui::rgba(0x21154866)), 1.),
        ))
        .flex()
        .items_center()
        .justify_center()
        .text_size(crate::ui((size * 0.48).round().max(11.)))
        .line_height(crate::ui(size))
        .text_color(gpui::white())
        .font_weight(FontWeight::SEMIBOLD)
        .child(
            name.chars()
                .next()
                .unwrap_or('?')
                .to_uppercase()
                .to_string(),
        )
}

pub(crate) const CONVERSATION_RULE: Hsla = gpui::hsla(0.685, 0.04, 0.47, 0.22);

fn sidebar_heading(cx: &gpui::App) -> gpui::Div {
    div()
        .text_size(crate::ui(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground.opacity(0.82))
}

fn navigation_heading(cx: &gpui::App) -> gpui::Div {
    div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .truncate()
}

fn sidebar_selection(cx: &gpui::App) -> Hsla {
    let theme = cx.theme();
    theme.sidebar.blend(theme.primary.opacity(0.16))
}

fn sidebar_row(
    id: (&'static str, u64),
    selected: bool,
    unread: i64,
    cx: &gpui::App,
) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .role(gpui::Role::ListItem)
        .aria_selected(selected)
        .tab_index(0)
        .relative()
        .flex_none()
        .h(crate::ui(36.))
        .text_sm()
        .gap_2()
        .px_2()
        .rounded_md()
        .cursor_pointer()
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(|el| el.border_color(theme.primary))
        .text_color(if selected || unread > 0 {
            theme.foreground
        } else {
            theme.muted_foreground
        })
        .font_weight(if selected {
            FontWeight::SEMIBOLD
        } else if unread > 0 {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .when(!selected, |el| {
            el.hover(|el| {
                el.bg(theme.sidebar_accent.opacity(0.6))
                    .text_color(theme.foreground)
            })
        })
        .when(selected, |el| {
            el.bg(sidebar_selection(cx)).child(
                div()
                    .absolute()
                    .left_0()
                    .top_1()
                    .bottom_1()
                    .w(crate::ui(3.))
                    .rounded_full()
                    .bg(theme.primary),
            )
        })
}

fn unread_badge(unread: i64, cx: &gpui::App) -> gpui::Div {
    h_flex()
        .flex_none()
        .min_w(crate::ui(20.))
        .h(crate::ui(20.))
        .px_1p5()
        .justify_center()
        .rounded_full()
        .bg(cx.theme().primary)
        .text_color(cx.theme().primary_foreground)
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .child(if unread > 99 {
            "99+".into()
        } else {
            unread.to_string()
        })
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
        let composer =
            cx.new(|cx| Composer::new(state.clone(), server_url.clone(), window, cx).inline());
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
        let scroller = messages.read(cx).scroller.clone();
        let root = window
            .root::<gpui_component::Root>()
            .flatten()
            .expect("Ripcord window root");
        let voice = cx.new(|cx| Voice::new(client.clone(), server_url.clone(), dir.clone(), cx));
        let _subscriptions = vec![
            cx.subscribe_in(&voice, window, |_, _, problem: &Problem, window, cx| {
                window.push_notification(Notification::error(problem.0.clone()), cx)
            }),
            cx.observe(&voice, |_, _, cx| cx.notify()),
            cx.observe(&composer, |_, _, cx| cx.notify()),
            cx.subscribe_in(&composer, window, |this, _, submit: &Submit, window, cx| {
                if submit.serial != this.draft.serial {
                    return;
                }
                this.typed_at = None;
                this.send(submit.wire(), window, cx)
            }),
            cx.subscribe(&composer, |this, _, _: &Typed, cx| this.signal_typing(cx)),
            // The history page, the state watch and a scroll back to the
            // latest message can each be the last thing needed to mark a DM.
            cx.observe_in(&scroller, window, |this, _, window, cx| {
                this.mark_read(window, cx)
            }),
            // Dismissing a sheet or dialog notifies Root, including Escape
            // and clicking outside. Recheck whether the DM is visible.
            cx.observe_in(&root, window, |this, _, window, cx| {
                if this.selected.is_some_and(|id| id < 0) {
                    this.mark_read(window, cx);
                }
            }),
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
            sidebar_width: store::sidebar_width(&dir)
                .unwrap_or(256)
                .clamp(MIN_SIDEBAR, MAX_SIDEBAR),
            dir,
            direct_names: DirectNames::new(&state),
            state,
            selected: None,
            destination: None,
            navigation: 0,
            created_group: None,
            composer,
            messages,
            thumbnails,
            draft: Draft::default(),
            parked: HashMap::new(),
            marking_read: false,
            last_direct_mark: None,
            typed_at: None,
            settings: None,
            inbox_open: true,
            show_all_directs: false,
            members_open: true,
            offline_open: true,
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
        let state = self.client.state();
        fn identity(m: &Member) -> (i64, &str) {
            (m.id, &m.name)
        }
        if state
            .members
            .values()
            .map(identity)
            .ne(self.state.members.values().map(identity))
        {
            self.direct_names = DirectNames::new(&state);
        }
        self.state = state;
        self.status = self.client.status();
        self.voice.update(cx, |voice, cx| voice.play_pending(cx));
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
        let state = self.state.clone();
        self.parked.retain(|target, _| target.available(&state));
        let previous = self.selected;
        if !self.destination.is_some_and(|d| d.available(&state))
            || self
                .selected
                .is_some_and(|id| id < 0 && !state.directs.contains_key(&id))
        {
            if previous.is_some_and(|id| id < 0)
                && self.settings.is_none()
                && window.has_active_dialog(cx)
            {
                // A message editor or group dialog may still contain private text.
                window.close_all_dialogs(cx);
            }
            let first = self
                .ordered_channels()
                .into_iter()
                .find(|c| c.kind == ChannelKind::Text)
                .map(|c| c.id);
            if self.destination.is_some() || first.is_some() {
                self.switch(first.map(Destination::Room), first, window, cx);
            }
        } else if let Some(Destination::Peer(peer)) = self.destination
            && self.selected.is_none()
            && let Some(id) = self.pair_id(peer)
        {
            // Either side (or another device) may have created the pair.
            self.selected = Some(id);
            self.messages.update(cx, |list, cx| list.open(Some(id), cx));
        }
        self.open_created_group(window, cx);
        if reconnected {
            self.last_direct_mark = None;
            self.thumbnails.update(cx, |t, _| t.forget_failures());
        }
        self.voice.update(cx, |voice, cx| {
            if reconnected {
                voice.reconnected(window, cx)
            } else {
                voice.state_changed(&state, cx)
            }
        });
        self.update_conversation(window, cx);
        // The server does not replay what was sent while disconnected.
        if reconnected && self.selected == previous {
            self.messages.update(cx, |messages, cx| messages.reload(cx));
        }
        self.mark_read(window, cx);
        if let Some(settings) = &self.settings {
            settings.update(cx, |settings, cx| {
                settings.refresh(self.state.clone(), window, cx)
            });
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
        let destination = channel_id.map(|id| self.destination_for(id));
        self.settings = None;
        self.switch(destination, channel_id, window, cx);
    }

    fn switch(
        &mut self,
        destination: Option<Destination>,
        channel_id: Option<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigation += 1;
        self.created_group = None;
        if self.destination != destination {
            let mut old = std::mem::take(&mut self.draft);
            if let Some(key) = self.destination.filter(|d| d.available(&self.state)) {
                let content = self.composer.read(cx).input.read(cx).content();
                if !content.text().is_empty()
                    || old.sending
                    || old.uploading > 0
                    || !old.pending.is_empty()
                    || !old.failed.is_empty()
                {
                    old.text = Some(content);
                    self.parked.insert(key, old);
                }
            }
            self.destination = destination;
            self.draft = destination
                .and_then(|d| self.parked.remove(&d))
                .unwrap_or_else(|| Draft {
                    serial: self.navigation,
                    ..Default::default()
                });
            let text = self
                .draft
                .text
                .take()
                .unwrap_or_else(|| InputContent::new(""));
            self.composer
                .update(cx, |c, cx| c.restore(self.draft.serial, text, window, cx));
            self.typed_at = None;
            self.last_direct_mark = None;
        }
        if self.selected != channel_id {
            self.selected = channel_id;
            self.messages
                .update(cx, |messages, cx| messages.open(channel_id, cx));
        }
        self.update_conversation(window, cx);
        self.mark_read(window, cx);
        cx.notify();
    }

    fn draft_mut(&mut self, destination: Destination, serial: u64) -> Option<&mut Draft> {
        let draft = if self.destination == Some(destination) {
            &mut self.draft
        } else {
            self.parked.get_mut(&destination)?
        };
        (draft.serial == serial).then_some(draft)
    }

    /// Marks the open channel read while someone can see it: the window is
    /// active and the channel, not settings, is showing.
    fn mark_read(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(channel_id) = self.selected else {
            return;
        };
        let Some(read) = self.state.read_states.get(&channel_id) else {
            return;
        };
        if read.unread_count == 0
            || self.marking_read
            || self.settings.is_some()
            || !window.is_window_active()
            || self.status != Status::Connected
        {
            return;
        }
        let through = if channel_id < 0 {
            if window.has_active_dialog(cx) || window.has_active_sheet(cx) {
                return;
            }
            let list = self.messages.read(cx);
            let Some(message) = list.messages.last() else {
                return;
            };
            if !list.loaded
                || message.channel_id != channel_id
                || list.scroller.read(cx).is_scrolled_up()
                || read.last_read_message_id >= Some(message.id)
                || self.last_direct_mark == Some((channel_id, message.id))
            {
                return;
            }
            self.last_direct_mark = Some((channel_id, message.id));
            Some(message.id)
        } else {
            None
        };
        self.marking_read = true;
        let client = self.client.clone();
        let done = net::spawn(cx, async move {
            match through {
                Some(message_id) => {
                    client
                        .request::<MarkDirectRead>(MarkDirectReadParams {
                            channel_id,
                            message_id,
                        })
                        .await
                }
                None => {
                    client
                        .request::<MarkChannelRead>(MarkReadParams { channel_id })
                        .await
                }
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = done.await;
            // Messages that arrived while it was in flight count again.
            this.update_in(cx, |this, window, cx| {
                this.marking_read = false;
                if let Err(error) = result {
                    tracing::warn!(%error, "marking a channel read");
                    this.last_direct_mark = None;
                    if this.selected == Some(channel_id) {
                        return;
                    }
                }
                this.mark_read(window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn pair_peer(&self) -> Option<i64> {
        match self.destination {
            Some(Destination::Peer(id)) => Some(id),
            _ => None,
        }
    }

    fn update_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let can_send = self.can_send();
        let participants = self.destination.and_then(|d| self.participants(d));
        let names = if participants.is_some() {
            self.direct_names.clone()
        } else {
            DirectNames::default()
        };
        self.messages.update(cx, |messages, cx| {
            messages.set_state(self.state.clone(), names.clone(), self.pair_peer(), cx);
        });
        let placeholder = if let Some(target) = self.destination.filter(|_| participants.is_some())
        {
            let name = self.direct_title(target);
            if matches!(target, Destination::Room(_)) && name.chars().count() > 32 {
                "Message this group".into()
            } else {
                format!("Message {name}")
            }
        } else if can_send
            && let Some(room) = self.selected.and_then(|id| self.state.channels.get(&id))
        {
            format!("Message #{}", room.name)
        } else {
            "You cannot send messages in this channel".into()
        };
        self.composer.update(cx, |composer, cx| {
            composer.set_state(self.state.clone(), participants, names, cx);
            composer.set_placeholder(placeholder, window, cx);
            composer.set_disabled(!can_send, cx);
        });
    }

    pub fn send(&mut self, content: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(destination) = self.destination else {
            return;
        };
        if !self.can_send() || (content.is_empty() && self.draft.pending.is_empty()) {
            return;
        }
        // Every early return keeps the draft and the attachments.
        if self.draft.sending {
            return;
        }
        if self.draft.uploading > 0 {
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
        self.draft.sending = true;
        self.draft.send_error = None;
        let serial = self.draft.serial;
        cx.notify();
        let files: Vec<String> = self.draft.pending.iter().map(|f| f.id.clone()).collect();
        let sent_files = files.clone();
        let channel = self.selected;
        let body = content.clone();
        let client = self.client.clone();
        let sent = net::spawn(cx, async move {
            if let (None, Destination::Peer(peer_id)) = (channel, destination) {
                client
                    .request::<SendDirect>(SendDirectParams {
                        peer_id,
                        content: body,
                        files: vec![],
                    })
                    .await
            } else {
                let channel_id = channel.expect("an existing room has an id");
                client
                    .request::<SendMessage>(SendMessageParams {
                        channel_id,
                        content: body,
                        files: sent_files,
                    })
                    .await
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let sent = sent.await;
            this.update_in(cx, |this, window, cx| {
                let active = this.destination == Some(destination);
                let Some(draft) = this.draft_mut(destination, serial) else {
                    return;
                };
                draft.sending = false;
                match sent {
                    Ok(_) => {
                        draft.pending.retain(|f| !files.contains(&f.id));
                        // Leave anything typed while the send was in flight.
                        if draft
                            .text
                            .as_ref()
                            .is_some_and(|text| crate::composer::to_wire(text).trim() == content)
                        {
                            draft.text = None;
                        }
                        if active && this.composer.read(cx).wire(cx) == content {
                            this.composer.update(cx, |c, cx| c.clear(window, cx));
                        }
                    }
                    Err(error) => {
                        draft.send_error = Some(MessageError::from_request(
                            &error,
                            channel.is_none_or(|id| id < 0),
                        ));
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
        if !self.can_send()
            || self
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
        let serial = self.draft.serial;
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
            this.update_in(cx, |this, window, cx| {
                if serial == this.draft.serial {
                    this.attach_paths(paths, window, cx);
                }
            })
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
        let Some(destination) = self.destination.filter(|_| self.can_upload()) else {
            return;
        };
        let serial = self.draft.serial;
        self.draft.uploading += 1;
        let client = self.client.clone();
        let origin = self.server_url.clone();
        let file = path.clone();
        let upload = net::spawn(cx, async move { upload_file(&client, &origin, file).await });
        cx.spawn_in(window, async move |this, cx| {
            let upload = upload.await;
            this.update(cx, |this, cx| {
                let Some(draft) = this.draft_mut(destination, serial) else {
                    return;
                };
                draft.uploading -= 1;
                match upload {
                    Ok(file) => draft.pending.push(file),
                    Err(message) => draft.failed.push((path, message)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.navigation += 1;
        self.created_group = None;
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

    fn can_manage(&self, member: &Member) -> bool {
        member.id != self.state.me.id
            && self.state.has_permission(Permission::ManageUsers)
            && (!member.role_ids.contains(&OWNER_ROLE_ID) || self.state.is_owner())
    }

    fn profile_popover(
        &self,
        id: i64,
        trigger: Button,
        client: gpui::Bounds<gpui::Pixels>,
        cx: &Context<Self>,
    ) -> Popover {
        let chat = cx.entity().downgrade();
        Popover::new(("profile", id as u64))
            .anchor(gpui::Anchor::RightCenter)
            .boundary(client)
            .offset(crate::ui_px(18., cx))
            .trigger(trigger)
            .p_0()
            .rounded_xl()
            .content(move |_, _, cx| {
                let Some(view) = chat.upgrade() else {
                    return div();
                };
                let this = view.read(cx);
                let Some(member) = this.state.members.get(&id) else {
                    return div();
                };
                let is_me = id == this.state.me.id;
                let chat = chat.clone();
                let card = profile_card(member, &this.state, &this.server_url, cx)
                    .relative()
                    .child(
                        Button::new("close-profile")
                            .ghost()
                            .small()
                            .rounded(crate::ui_px(14., cx))
                            .size(crate::ui(28.))
                            .absolute()
                            .top_2()
                            .right_2()
                            .bg(cx.theme().sidebar.opacity(0.8))
                            .icon(gpui_component::IconName::Close)
                            .debug_selector(|| "close-profile".into())
                            .accessibility_label("Close profile")
                            .on_click(
                                cx.listener(|state, _, window, cx| state.dismiss(window, cx)),
                            ),
                    )
                    .when(!is_me && this.state.supports_directs, |el| {
                        let message = chat.clone();
                        let block = chat.clone();
                        let blocked = this.state.blocked_user_ids.contains(&id);
                        let message = Button::new("profile-message")
                            .primary()
                            .flex_1()
                            .debug_selector(|| "profile-message".into())
                            .icon(IconName::MessageSquare)
                            .label("Message")
                            .disabled(!this.state.can_send_direct(id))
                            .on_click(cx.listener(move |state, _, window, cx| {
                                state.dismiss(window, cx);
                                if window.has_active_sheet(cx) {
                                    window.close_sheet(cx);
                                }
                                message
                                    .update(cx, |this, cx| this.message_peer(id, window, cx))
                                    .ok();
                            }));
                        let help = if blocked {
                            "Allow direct messages again"
                        } else {
                            "Stop direct messages and new groups together."
                        };
                        let toggle = Button::new("profile-block")
                            .ghost()
                            .debug_selector(|| "profile-block".into())
                            .label(if blocked { "Unblock" } else { "Block" })
                            .tooltip(help)
                            .on_click(cx.listener(move |state, _, window, cx| {
                                state.dismiss(window, cx);
                                block
                                    .update(cx, |this, cx| {
                                        this.change_block(id, !blocked, window, cx);
                                    })
                                    .ok();
                            }));
                        el.child(h_flex().px_4().pb_4().gap_2().child(message).child(toggle))
                    })
                    .when(is_me || this.can_manage(member), |el| {
                        el.child(
                            Button::new("profile-action")
                                .small()
                                .outline()
                                .h(crate::ui(30.))
                                .absolute()
                                .top(crate::ui(94.))
                                .right_4()
                                .debug_selector(|| "profile-action".into())
                                .icon(if is_me {
                                    IconName::Pencil
                                } else {
                                    IconName::Shield
                                })
                                .label(if is_me {
                                    "Edit profile"
                                } else {
                                    "Manage member"
                                })
                                .on_click(cx.listener(move |state, _, window, cx| {
                                    state.dismiss(window, cx);
                                    chat.update(cx, |this, cx| {
                                        if is_me {
                                            if window.has_active_sheet(cx) {
                                                window.close_sheet(cx);
                                            }
                                            this.open_settings(window, cx);
                                        } else {
                                            this.open_management(id, window, cx);
                                        }
                                    })
                                    .ok();
                                })),
                        )
                    });
                div().image_cache(this.thumbnails.clone()).child(
                    div()
                        .id("profile-scroll")
                        .max_h(client.size.height - crate::ui_px(32., cx))
                        .overflow_y_scroll()
                        .child(card),
                )
            })
    }

    fn set_block(&self, user_id: i64, blocked: bool, window: &mut Window, cx: &mut Context<Self>) {
        let params = SetDirectBlockParams { user_id, blocked };
        call::<SetDirectBlock, _>(&self.client, params, window, cx, move |_, _, window, cx| {
            let notice = if blocked {
                "Member blocked. Existing groups are unchanged."
            } else {
                "Member unblocked"
            };
            window.push_notification(
                Notification::success(notice).placement(gpui::Anchor::BottomRight),
                cx,
            );
        });
    }

    pub fn open_management(&mut self, user_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let chat = cx.entity().downgrade();
        let thumbnails = self.thumbnails.clone();
        let reason = cx.new(|cx| InputState::new(window, cx).placeholder("Reason (optional)"));
        // Whether the owner-only account actions are showing.
        let owner_actions = cx.new(|_| false);
        let new_password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("New password for them")
                .masked(true)
        });
        crate::app::open_dialog(window, cx, move |dialog, _, cx| {
            let content = chat.upgrade().map(|view| {
                view.read(cx).render_management(
                    user_id,
                    &chat,
                    &reason,
                    &new_password,
                    &owner_actions,
                    cx,
                )
            });
            dialog
                .centered()
                .w(crate::ui_px(440., cx))
                .children(content.map(|content| {
                    // Dialogs render outside the window's image cache.
                    div().image_cache(thumbnails.clone()).child(content)
                }))
        });
    }

    fn render_management(
        &self,
        user_id: i64,
        chat: &WeakEntity<Self>,
        reason: &Entity<InputState>,
        new_password: &Entity<InputState>,
        owner_actions: &Entity<bool>,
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
        if !self.can_manage(member) {
            return div()
                .child("You can no longer manage this member.")
                .into_any_element();
        }

        let action = |id: &'static str, label: &'static str, danger: bool, run: Action| {
            let chat = chat.clone();
            let reason = reason.clone();
            let new_password = new_password.clone();
            Button::new(id)
                .label(label)
                .debug_selector(move || format!("moderate-{id}"))
                .when(danger, |b| b.danger())
                .when(!danger, |b| b.outline())
                .on_click(move |_, window, cx| {
                    let reason =
                        Some(reason.read(cx).value().trim().to_string()).filter(|r| !r.is_empty());
                    let password = new_password.read(cx).value().to_string();
                    chat.update(cx, |this, cx| match run {
                        Action::Kick | Action::Unban => {
                            this.moderate(user_id, run, reason, password, window, cx)
                        }
                        _ => this.confirm_moderation(user_id, run, reason, password, window, cx),
                    })
                    .ok();
                })
        };

        let section = |title: &'static str| {
            div()
                .border_t_1()
                .border_color(theme.border)
                .pt_3()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title)
        };
        v_flex()
            .gap_3()
            .child(profile_header(member, &self.server_url, cx).pr_6())
            .child(
                h_flex()
                    .justify_between()
                    .border_t_1()
                    .border_color(theme.border)
                    .pt_3()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Roles"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Applies immediately"),
                    ),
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
                                .debug_selector(move || format!("member-role-{role_id}"))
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
            .child(section("Moderation"))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(reason).aria_label("Reason")),
                    )
                    .when(member.status != PresenceStatus::Offline, |el| {
                        el.child(action("kick", "Kick", false, Action::Kick))
                    })
                    .child(if member.banned {
                        action("unban", "Unban", false, Action::Unban)
                    } else {
                        action("ban", "Ban", true, Action::Ban)
                    }),
            )
            .when(state.is_owner(), |el| {
                let open = *owner_actions.read(cx);
                let owner_actions = owner_actions.clone();
                el.child(
                    div().border_t_1().border_color(theme.border).pt_1().child(
                        Button::new("owner-actions")
                            .ghost()
                            .w_full()
                            .debug_selector(|| "owner-actions".into())
                            .accessibility_label("Account access")
                            .child(
                                h_flex()
                                    .w_full()
                                    .gap_2()
                                    .text_sm()
                                    .child(
                                        div().text_color(theme.primary_hover).child(IconName::Lock),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child("Account access"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child("Owner only"),
                                    )
                                    .child(if open {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    }),
                            )
                            .on_click(move |_, window, cx| {
                                owner_actions.update(cx, |open, cx| {
                                    *open = !*open;
                                    cx.notify();
                                });
                                window.refresh();
                            }),
                    ),
                )
                .when(open, |el| {
                    el.child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(new_password).aria_label("New password")),
                            )
                            .child(action(
                                "reset-password",
                                "Reset password",
                                false,
                                Action::ResetPassword,
                            )),
                    )
                    .child(
                        h_flex()
                            .justify_between()
                            .child(action("reset-2fa", "Reset 2FA", false, Action::ResetTotp))
                            .child(action("delete", "Delete user", true, Action::Delete)),
                    )
                })
            })
            .into_any_element()
    }

    /// Asks before a ban, a password or 2FA reset, or a deletion, naming
    /// the person and what happens to them. The question opens over the
    /// profile; a deletion closes both once it succeeds.
    pub fn confirm_moderation(
        &mut self,
        user_id: i64,
        action: Action,
        reason: Option<String>,
        new_password: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self
            .state
            .members
            .get(&user_id)
            .map_or_else(|| "this user".to_string(), |m| m.name.clone());
        let (title, mut detail, confirm) = match action {
            Action::Ban => (
                format!("Ban {name}?"),
                format!("{name} will be signed out and can’t return until you unban them."),
                "Ban",
            ),
            Action::ResetPassword => (
                format!("Reset {name}’s password?"),
                format!("{name} will be signed out and must change the password at next sign-in."),
                "Reset password",
            ),
            Action::Delete => (
                format!("Delete {name}?"),
                "This removes the account and all its messages. Ban instead to keep the conversation history."
                    .to_string(),
                "Delete",
            ),
            _ => (
                format!("Reset 2FA for {name}?"),
                format!("{name} can sign in with their password alone until they set it up again."),
                "Reset 2FA",
            ),
        };
        if let (Action::Ban, Some(reason)) = (action, &reason) {
            detail = format!("{detail} Reason: {reason}");
        }
        let chat = cx.entity().downgrade();
        crate::app::open_dialog(window, cx, move |dialog, _, cx| {
            let chat = chat.clone();
            dialog
                .centered()
                .title(title.clone())
                .w(crate::ui_px(400., cx))
                .child(
                    v_flex()
                        .gap_4()
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(detail.clone()),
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
                                        .debug_selector(|| "confirm-moderation".into())
                                        .on_click({
                                            let reason = reason.clone();
                                            let new_password = new_password.clone();
                                            move |_, window, cx| {
                                                window.close_dialog(cx);
                                                chat.update(cx, |this, cx| {
                                                    this.moderate(
                                                        user_id,
                                                        action,
                                                        reason.clone(),
                                                        new_password.clone(),
                                                        window,
                                                        cx,
                                                    )
                                                })
                                                .ok();
                                            }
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
        let name = self
            .state
            .members
            .get(&user_id)
            .map_or_else(|| "them".to_string(), |m| m.name.clone());
        let role = self
            .state
            .roles
            .get(&role_id)
            .map_or_else(String::new, |r| r.name.clone());
        let message = if add {
            format!("{name} now has {role}")
        } else {
            format!("Removed {role} from {name}")
        };
        let done = move |_: &mut Self, _, window: &mut Window, cx: &mut Context<Self>| {
            window.push_notification(Notification::success(message), cx)
        };
        if add {
            call::<AddUserRole, _>(&self.client, params, window, cx, done);
        } else {
            call::<RemoveUserRole, _>(&self.client, params, window, cx, done);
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
        let channels = self.ordered_channels();
        if self.state.supports_directs {
            rows.extend(self.render_inbox(cx));
            // Uncategorised channels have no heading to separate them from the inbox.
            if channels.first().is_some_and(|c| c.category_id.is_none()) {
                rows.push(
                    div()
                        .flex_none()
                        .my_1()
                        .h(px(1.))
                        .bg(theme.sidebar_border)
                        .into_any_element(),
                );
            }
        }
        let mut category = None;
        for channel in channels {
            if channel.category_id != category {
                category = channel.category_id;
                if let Some(c) = category.and_then(|id| self.state.categories.get(&id)) {
                    rows.push(
                        navigation_heading(cx)
                            .id(("category", c.id as u64))
                            .flex_none()
                            .role(gpui::Role::Heading)
                            .aria_label(SharedString::from(c.name.clone()))
                            .pt_3()
                            .pb_1()
                            .px_2()
                            .child(c.name.clone())
                            .into_any_element(),
                    );
                }
            }
            let id = channel.id;
            let selected = self.selected == Some(id);
            let text = channel.kind == ChannelKind::Text;
            let in_room = !text && self.voice.read(cx).channel_id == Some(id);
            let seats = if text {
                Vec::new()
            } else {
                self.state.voice_members(id)
            };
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
                sidebar_row(("channel", id as u64), selected, unread, cx)
                    .text_base()
                    .aria_label(label.clone())
                    .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_channel(id, text, window, cx)
                    }))
                    .child(
                        h_flex()
                            .flex_none()
                            .w(crate::ui(24.))
                            .justify_center()
                            .text_color(if selected {
                                theme.primary
                            } else {
                                theme.sidebar_foreground
                            })
                            .child(
                                Icon::new(if text {
                                    IconName::Hash
                                } else {
                                    IconName::Volume2
                                })
                                .size_5(),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(in_room, |el| {
                                el.text_color(theme.success)
                                    .font_weight(FontWeight::SEMIBOLD)
                            })
                            .child(channel.name.clone()),
                    )
                    .when(channel.private, |el| {
                        el.child(
                            div()
                                .text_color(theme.muted_foreground)
                                .child(IconName::Lock),
                        )
                    })
                    .when(unread > 0, |el| el.child(unread_badge(unread, cx)))
                    .when(!seats.is_empty(), |el| {
                        el.child(
                            div()
                                .text_xs()
                                .when(in_room, |el| el.text_color(theme.success))
                                .child(seats.len().to_string()),
                        )
                    })
                    .into_any_element(),
            );
            if !text {
                let mut seats = seats;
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
            .min_w_0()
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
        let state = seat.state;
        // A muted seat wins over a speaking level that has not decayed yet.
        let speaking = !state.mic_muted && voice.speaking(user_id);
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
            .pl(crate::ui(28.))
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
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .when(speaking, |el| el.text_color(theme.success))
                    .child(name),
            )
            .when(speaking, |el| {
                el.child(div().text_color(theme.success).child(IconName::AudioLines))
            })
            .when(state.mic_muted, |el| el.child(IconName::MicOff))
            .when(state.sound_muted, |el| el.child(IconName::HeadphoneOff))
            .when(state.webcam_enabled, |el| {
                el.child(watch_tag("watch-camera", "CAM", TrackSource::Camera))
            })
            .when(state.sharing_screen, |el| {
                el.child(watch_tag("watch-screen", "LIVE", TrackSource::Screenshare))
            })
    }

    /// Media controls belong to the call, audio controls to the local user.
    pub(crate) fn render_voice_panel(&self, window: &Window, cx: &gpui::App) -> impl IntoElement {
        let theme = cx.theme();
        let voice = self.voice.read(cx);
        let me = self.state.my_member();
        let name = me.map_or(&self.state.me.identity, |m| &m.name);
        let connected = voice.session.is_some();
        let allowed = voice.read(|s| s.allowed).unwrap_or_default();
        let sharing = voice.read(|s| s.sharing.is_some()).unwrap_or(false);
        let camera = voice.read(|s| s.camera.is_some()).unwrap_or(false);
        let deafened = voice.deafened;
        let muted = voice.mic_muted || deafened;
        // Push-to-talk temporarily opens the mic without changing the toggle.
        let talking_on_hold = muted && voice.transmitting();
        let (status, color) = if !connected {
            let presence = me.map_or(PresenceStatus::Online, |m| m.status);
            (presence_label(presence), presence_color(presence, cx))
        } else if deafened {
            ("Deafened", theme.danger)
        } else if !allowed.mic {
            ("Listen only", theme.muted_foreground)
        } else if talking_on_hold {
            ("Live · key held", theme.success)
        } else if muted {
            ("Muted", theme.danger)
        } else {
            ("Live mic", theme.success)
        };
        let row = || {
            h_flex()
                .h(crate::ui(53.))
                .flex_none()
                .px_2p5()
                .gap_1p5()
                .border_t_1()
                .border_color(theme.sidebar_border)
        };
        let caption = |name: &str, status: &'static str, color| {
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_sm()
                        .truncate()
                        .font_weight(FontWeight::BOLD)
                        .child(name.to_owned()),
                )
                .child(div().text_xs().text_color(color).child(status))
        };
        let control = |id: &'static str, label: &'static str, icon: IconName| {
            Button::new(id)
                .icon(icon)
                .with_size(crate::ui_px(24., cx))
                .size(crate::ui(34.))
                .rounded(crate::ui_px(17., cx))
                .accessibility_label(label)
                .tooltip(label)
                .ghost()
                .bg(theme.secondary)
        };
        // Media buttons carry a visible label, so they read without hovering.
        let media = |id: &'static str, label: &'static str, text: &'static str, icon: IconName| {
            Button::new(id)
                .flex_1()
                .small()
                .icon(icon)
                .label(text)
                .accessibility_label(label)
                .tooltip(label)
                .ghost()
                .bg(theme.secondary)
        };
        v_flex()
            .flex_none()
            .when_some(voice.channel_id, |panel, id| {
                let channel = self.state.channels.get(&id).map_or("Voice", |c| &c.name);
                let (state, state_color) = if connected {
                    ("Connected", theme.success)
                } else {
                    ("Connecting…", theme.warning)
                };
                panel.child(
                    v_flex()
                        .id("voice-panel")
                        .role(gpui::Role::Group)
                        .aria_label("Voice")
                        .m_2()
                        .mb_0()
                        .p_2()
                        .gap_2()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(state_color)
                                        .child(IconName::Signal),
                                )
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(state_color)
                                                .child(state),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .truncate()
                                                .text_color(theme.muted_foreground)
                                                .child(channel.to_owned()),
                                        ),
                                )
                                .child(
                                    control("voice-leave", "Leave voice", IconName::PhoneOff)
                                        .danger()
                                        .bg(theme.danger.opacity(0.2))
                                        .text_color(theme.danger)
                                        .on_click(
                                            window.listener_for(&self.voice, |voice, _, _, cx| {
                                                drop(voice.leave(cx))
                                            }),
                                        ),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    media(
                                        "voice-share",
                                        if sharing {
                                            "Stop sharing"
                                        } else {
                                            "Share screen"
                                        },
                                        if sharing { "Stop" } else { "Share" },
                                        if sharing {
                                            IconName::MonitorStop
                                        } else {
                                            IconName::ScreenShare
                                        },
                                    )
                                    .when(sharing, |b| b.primary().bg(theme.primary))
                                    .disabled(!connected || !allowed.screen || !capture::SUPPORTED)
                                    .on_click(
                                        window.listener_for(
                                            &self.voice,
                                            move |voice, _, window, cx| {
                                                if sharing {
                                                    voice.stop_sharing(cx)
                                                } else {
                                                    voice.open_share_picker(window, cx)
                                                }
                                            },
                                        ),
                                    ),
                                )
                                .child(
                                    media(
                                        "voice-camera",
                                        if camera {
                                            "Turn camera off"
                                        } else {
                                            "Turn camera on"
                                        },
                                        "Camera",
                                        if camera {
                                            IconName::Video
                                        } else {
                                            IconName::VideoOff
                                        },
                                    )
                                    .when(camera, |b| b.primary().bg(theme.primary))
                                    .disabled(!connected || !allowed.camera || !capture::SUPPORTED)
                                    .on_click(
                                        window.listener_for(&self.voice, move |voice, _, _, cx| {
                                            voice.set_camera(!camera, cx)
                                        }),
                                    ),
                                ),
                        ),
                )
            })
            .child(
                row()
                    .h(crate::ui(56.))
                    .pl_4()
                    .gap_2()
                    .bg(theme.background)
                    .child(member_avatar(
                        me,
                        name,
                        self.state.me.id,
                        &self.server_url,
                        36.,
                    ))
                    .child(caption(name, status, color))
                    .when(voice.channel_id.is_some(), |row| {
                        row.child(
                            control(
                                "voice-mute",
                                if !allowed.mic {
                                    "Microphone unavailable"
                                } else if deafened {
                                    "Unmute and undeafen"
                                } else if talking_on_hold {
                                    "Unmute and stay live after key release"
                                } else if muted {
                                    "Unmute"
                                } else {
                                    "Mute"
                                },
                                if muted || !allowed.mic {
                                    IconName::MicOff
                                } else {
                                    IconName::Mic
                                },
                            )
                            .when(muted, |b| b.danger().bg(theme.danger.opacity(0.2)))
                            .disabled(!allowed.mic)
                            .on_click(
                                window.listener_for(&self.voice, move |voice, _, _, cx| {
                                    voice.set_muted(!muted, cx)
                                }),
                            ),
                        )
                        .child(
                            control(
                                "voice-deafen",
                                if deafened { "Undeafen" } else { "Deafen" },
                                if deafened {
                                    IconName::HeadphoneOff
                                } else {
                                    IconName::Headphones
                                },
                            )
                            .when(deafened, |b| b.danger().bg(theme.danger.opacity(0.2)))
                            .on_click(
                                window.listener_for(&self.voice, move |voice, _, _, cx| {
                                    voice.set_deafened(!deafened, cx)
                                }),
                            ),
                        )
                    }),
            )
    }

    /// Above the messages: what the user is sharing, with Stop sharing, and
    /// the share or camera they are watching.
    fn render_stage(&self, cx: &Context<Self>) -> Vec<gpui::AnyElement> {
        let voice = self.voice.read(cx);
        let theme = cx.theme();
        let call = voice
            .channel_id
            .and_then(|id| self.state.channels.get(&id))
            .map_or_else(|| "the call".to_owned(), |c| c.name.clone());
        let mut parts = Vec::new();
        if let Some((source, preset)) = voice.read(|s| s.sharing).flatten() {
            let name = voice
                .share_name
                .clone()
                .unwrap_or_else(|| crate::voice::source_kind(source).to_owned());
            parts.push(
                h_flex()
                    .id("sharing")
                    .role(gpui::Role::Status)
                    .aria_label(SharedString::from(format!("Sharing {name} live")))
                    .flex_none()
                    .px_4()
                    .py_2()
                    .gap_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(theme.danger.opacity(0.08))
                    .child(Tag::danger().child("LIVE"))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .truncate()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("Sharing in {call} · {}", preset.name)),
                            ),
                    )
                    .child(
                        Button::new("stop-sharing")
                            .debug_selector(|| "stop-sharing".into())
                            .danger()
                            .small()
                            .icon(IconName::MonitorStop)
                            .label("Stop sharing")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.voice.update(cx, |voice, cx| voice.stop_sharing(cx))
                            })),
                    )
                    .into_any_element(),
            );
        }
        let stage = voice.stage.read(cx);
        if !stage.watching {
            return parts;
        }
        let show_fps = stage.show_fps;
        let watched = voice
            .read(|s| {
                let sid = s.watching.clone()?;
                let video = s.videos.iter().find(|v| v.sid == sid)?;
                let user_id = crate::voice::user_id_of(&video.identity)?;
                Some((user_id, video.source))
            })
            .flatten();
        let title = watched.map_or_else(
            || "A share that stopped".to_owned(),
            |(user_id, source)| {
                let what = match source {
                    TrackSource::Camera => "camera",
                    _ => "screen",
                };
                format!("{}'s {what}", self.member_name(user_id))
            },
        );
        parts.push(
            v_flex()
                .id("stage")
                .role(gpui::Role::Group)
                .aria_label(SharedString::from(format!("Watching {title}")))
                .flex_1()
                .flex_grow(1.6)
                .min_h(crate::ui(200.))
                .border_b_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .px_4()
                        .py_1p5()
                        .gap_2()
                        .children(watched.map(|(user_id, _)| {
                            let member = self.state.members.get(&user_id);
                            let name = self.member_name(user_id);
                            member_avatar(member, &name, user_id, &self.server_url, 24.)
                        }))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_sm()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .truncate()
                                        .text_color(theme.muted_foreground)
                                        .child(call),
                                ),
                        )
                        .child(
                            Button::new("stage-fps")
                                .debug_selector(|| "stage-fps".into())
                                .small()
                                .icon(IconName::Gauge)
                                .when(show_fps, |b| b.primary())
                                .when(!show_fps, |b| b.ghost())
                                .toggled(show_fps)
                                .accessibility_label("Frame rate")
                                .tooltip(if show_fps {
                                    "Hide frame rate"
                                } else {
                                    "Show frame rate"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let stage = this.voice.read(cx).stage.clone();
                                    stage.update(cx, |stage, cx| {
                                        stage.show_fps = !stage.show_fps;
                                        cx.notify();
                                    });
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("stop-watching")
                                .outline()
                                .small()
                                .label("Stop watching")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.voice.update(cx, |voice, cx| voice.watch(None, cx))
                                })),
                        ),
                )
                .child(div().flex_1().min_h_0().child(voice.stage.clone()))
                .into_any_element(),
        );
        parts
    }

    fn render_members(&self, window: &Window, cx: &Context<Self>) -> (gpui::Div, impl IntoElement) {
        let theme = cx.theme();
        let client = gpui::Bounds::from_corners(
            gpui::point(px(0.), crate::app::caption_height(window, cx)),
            window.viewport_size().into(),
        );
        let participants = self.destination.and_then(|d| self.participants(d));
        let mut members: Vec<&Member> = self
            .state
            .members
            .values()
            .filter(|m| participants.as_ref().is_none_or(|ids| ids.contains(&m.id)))
            .collect();
        members.sort_by_key(|m| m.name.to_lowercase());
        // Keep all participants visible, including banned group members.
        let (banned, members): (Vec<&Member>, Vec<&Member>) =
            members.into_iter().partition(|m| m.banned);
        let banned = if participants.is_some() || self.state.has_permission(Permission::ManageUsers)
        {
            banned
        } else {
            Vec::new()
        };
        let (online, offline): (Vec<&Member>, Vec<&Member>) =
            members.into_iter().partition(|m| !is_offline(m.status));
        let count = online.len() + offline.len() + banned.len();
        let title = h_flex()
            .gap_2()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .child("Members")
            .child(
                div()
                    .rounded_full()
                    .px_2()
                    .py_0p5()
                    .bg(theme.secondary)
                    .text_color(theme.muted_foreground)
                    .text_size(crate::ui(11.))
                    .child(count.to_string()),
            );
        let row = |member: &Member, cx: &Context<Self>| {
            let id = member.id;
            let avatar = member_avatar(Some(member), &member.name, id, &self.server_url, 32.);
            let name = if participants.is_some() {
                self.direct_member_name(id)
            } else {
                member.name.clone()
            };
            let trigger = Button::new(("member", id as u64))
                .custom(
                    ButtonCustomVariant::new(cx)
                        .hover(theme.sidebar_accent.opacity(0.65))
                        .active(theme.sidebar_accent),
                )
                .w_full()
                .flex_none()
                .h(crate::ui(44.))
                .debug_selector({
                    let mine = id == self.state.me.id;
                    move || {
                        if mine {
                            "my-member-row".into()
                        } else {
                            format!("member-{id}")
                        }
                    }
                })
                .accessibility_label(SharedString::from(format!(
                    "{}, {}",
                    name,
                    presence_label(member.status)
                )))
                .px_2()
                .cursor_pointer()
                .child(presence_avatar(avatar, member.status, Some(theme.sidebar), cx).mr_1())
                .child(
                    div()
                        .truncate()
                        .when(name != member.name, |el| el.text_ellipsis_start())
                        .child(name)
                        .flex_1()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .when(is_offline(member.status), |el| {
                            el.text_color(theme.sidebar_foreground)
                        }),
                );
            self.profile_popover(id, trigger, client, cx)
        };
        let heading = |text: String| sidebar_heading(cx).flex_none().px_2().child(text);
        let online_heading = heading(format!("ONLINE · {}", online.len()));
        let offline_open = self.offline_open;
        let has_offline = !offline.is_empty();
        let offline_heading = Button::new("offline-toggle")
            .ghost()
            .xsmall()
            .w_full()
            .flex_none()
            .mt_3()
            .px_2()
            .text_color(theme.muted_foreground)
            .debug_selector(|| "offline-toggle".into())
            .accessibility_label(format!("Offline, {}", offline.len()))
            .aria_expanded(offline_open)
            .icon(if offline_open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .child(
                sidebar_heading(cx)
                    .flex_1()
                    .child(format!("OFFLINE · {}", offline.len())),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.offline_open = !this.offline_open;
                cx.notify();
            }));
        let online: Vec<_> = online.into_iter().map(|m| row(m, cx)).collect();
        let offline: Vec<_> = if offline_open {
            offline.into_iter().map(|m| row(m, cx)).collect()
        } else {
            Vec::new()
        };
        let banned_heading =
            (!banned.is_empty()).then(|| heading(format!("BANNED · {}", banned.len())).mt_3());
        let banned: Vec<_> = banned.into_iter().map(|m| row(m, cx)).collect();
        let list = v_flex()
            .id("members")
            .role(gpui::Role::List)
            .aria_label(format!("Members, {count}"))
            .p_2()
            .gap_1()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(online_heading)
            .children(online)
            .when(has_offline, |el| el.child(offline_heading))
            .children(offline)
            .children(banned_heading)
            .children(banned);
        (title, list)
    }

    fn render_main(&self, use_rail: bool, window: &Window, cx: &Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let channel = self.selected.and_then(|id| self.state.channels.get(&id));
        v_flex()
            .debug_selector(|| "chat-pane".into())
            .flex_1()
            .h_full()
            .min_w_0()
            .child(
                h_flex()
                    .h(HEADER_HEIGHT)
                    .flex_none()
                    .px_4()
                    .gap_3()
                    .border_b_1()
                    .border_color(CONVERSATION_RULE)
                    .when_some(self.destination, |el, target| {
                        if let Some(channel) = channel {
                            el.child(
                                Icon::new(IconName::Hash)
                                    .size_5()
                                    .text_color(theme.muted_foreground),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(channel.name.clone()),
                            )
                        } else {
                            el.child(self.direct_header(target, cx))
                        }
                    })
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
                    })
                    .child({
                        let button = Button::new("show-members")
                            .ml_auto()
                            .ghost()
                            .icon(IconName::Users)
                            .debug_selector(|| "members-button".into())
                            .accessibility_label("Members");
                        if use_rail {
                            let open = self.members_open;
                            button
                                .selected(open)
                                .toggled(open)
                                .tooltip(if open { "Hide members" } else { "Show members" })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.members_open = !this.members_open;
                                    cx.notify();
                                }))
                        } else {
                            button.tooltip("Show members").on_click(cx.listener(
                                |_, _, window, cx| {
                                    let chat = cx.entity().downgrade();
                                    window.open_sheet(cx, move |sheet, window, cx| {
                                        let Some(view) = chat.upgrade() else {
                                            return sheet;
                                        };
                                        view.update(cx, |chat, cx| {
                                            let (title, list) = chat.render_members(window, cx);
                                            sheet
                                                .title(title)
                                                .size(crate::ui(256.))
                                                .p_0()
                                                .bg(cx.theme().sidebar)
                                                .child(
                                                    v_flex()
                                                        .h_full()
                                                        .image_cache(chat.thumbnails.clone())
                                                        .child(list),
                                                )
                                        })
                                    });
                                },
                            ))
                        }
                    }),
            )
            .children(self.render_stage(cx))
            .child(match self.destination {
                Some(_) => div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.messages.clone())
                    .into_any_element(),
                None => v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(
                        div()
                            .text_2xl()
                            .text_color(theme.muted_foreground)
                            .child(IconName::Lock),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("No text channels you can see"),
                    )
                    .child({
                        if self.state.supports_directs
                            && self.state.has_permission(Permission::SendMessages)
                        {
                            self.new_message_button("empty-new-message", cx)
                                .label("New message")
                                .primary()
                                .icon(IconName::MessageSquare)
                                .into_any_element()
                        } else {
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("Ask a server admin for access to a text channel.")
                                .into_any_element()
                        }
                    })
                    .into_any_element(),
            })
            .when(self.destination.is_some(), |el| {
                el.children(self.render_feedback(cx))
                    .child(self.render_composer(window, cx))
            })
            .into_any_element()
    }

    /// Above the composer: failed uploads with Retry and Dismiss, and a note
    /// that the draft waits while the app reconnects.
    fn render_feedback(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let theme = cx.theme();
        let reconnecting = self.status == Status::Reconnecting;
        let restriction = self.direct_restriction(cx);
        let error = self
            .draft
            .send_error
            .as_ref()
            .filter(|_| restriction.is_none());
        if self.draft.failed.is_empty() && error.is_none() && !reconnecting && restriction.is_none()
        {
            return None;
        }
        let failures = self
            .draft
            .failed
            .iter()
            .enumerate()
            .map(|(ix, (path, why))| {
                let name = path.file_name().map_or_else(
                    || path.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                h_flex()
                    .id(("upload-failed", ix))
                    .role(gpui::Role::Alert)
                    .gap_3()
                    .pl_3()
                    .pr_1()
                    .py_1()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.danger.opacity(0.5))
                    .bg(theme.danger.opacity(0.08))
                    .child(div().text_color(theme.danger).child(IconName::FileText))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().truncate().child(name.clone()))
                            .child(
                                div()
                                    .text_xs()
                                    .truncate()
                                    .text_color(theme.danger)
                                    .child(format!("Upload failed · {why}")),
                            ),
                    )
                    .child(
                        Button::new(("retry-upload", ix))
                            .debug_selector(move || format!("retry-upload-{ix}"))
                            .outline()
                            .small()
                            .label("Retry")
                            .accessibility_label(format!("Retry uploading {name}"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if ix < this.draft.failed.len() {
                                    let (path, _) = this.draft.failed.remove(ix);
                                    this.attach(path, window, cx);
                                }
                            })),
                    )
                    .child(
                        Button::new(("dismiss-upload", ix))
                            .debug_selector(move || format!("dismiss-upload-{ix}"))
                            .ghost()
                            .small()
                            .icon(gpui_component::IconName::Close)
                            .accessibility_label(format!("Dismiss {name}"))
                            .tooltip("Dismiss")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if ix < this.draft.failed.len() {
                                    this.draft.failed.remove(ix);
                                }
                                cx.notify();
                            })),
                    )
            });
        Some(
            v_flex()
                .mx_4()
                .mb_2()
                .gap_1()
                .children(failures)
                .children(restriction)
                .when_some(error, |el, error| {
                    let MessageError::Retryable(error) = error else {
                        return el.child(crate::messages::unavailable_notice(cx));
                    };
                    let reason = div().flex_1().text_sm().text_color(theme.danger)
                        .child(gpui::text!(format!("Send failed · {error}")));
                    let retry = Button::new("retry-send").small().outline().label("Retry")
                        .debug_selector(|| "retry-send".into())
                        .disabled(reconnecting || !self.can_send())
                        .on_click(cx.listener(|this, _, window, cx| {
                            let content = this.composer.read(cx).wire(cx);
                            this.send(content, window, cx);
                        }));
                    el.child(h_flex().gap_2().child(reason).child(retry))
                })
                .when(reconnecting, |el| {
                    el.child(
                        div()
                            .id("reconnecting-draft")
                            .role(gpui::Role::Status)
                            .px_3()
                            .text_xs()
                            .text_color(theme.warning)
                            .child("Reconnecting\u{2026} Keep typing; send when you\u{2019}re back online."),
                    )
                }),
        )
    }

    fn render_composer(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let input = self.composer.read(cx).input.read(cx);
        let focused = input.focus_handle(cx).is_focused(window);
        let ready = input.is_editable()
            && !self.draft.sending
            && self.draft.uploading == 0
            && self.status == Status::Connected
            && (!self.draft.pending.is_empty() || !input.value().trim().is_empty());
        let can_upload = self.can_upload();
        let files = self.draft.pending.iter().enumerate().map(|(ix, file)| {
            h_flex()
                .id(("pending", ix))
                .w_full()
                .h(crate::ui(40.))
                .gap_3()
                .pl_3()
                .pr_1()
                .rounded_lg()
                .bg(theme.secondary)
                .text_sm()
                .child(IconName::FileText)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(file.original_name.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(crate::messages::human_size(file.size)),
                )
                .child(
                    Button::new(("remove-pending", ix))
                        .ghost()
                        .size(crate::ui(32.))
                        .icon(gpui_component::IconName::Close)
                        .accessibility_label(format!("Remove {}", file.original_name))
                        .tooltip("Remove attachment")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if ix < this.draft.pending.len() {
                                this.draft.pending.remove(ix);
                            }
                            cx.notify();
                        })),
                )
        });
        let composer = self.composer.clone();
        let emoji =
            Popover::new("quick-emoji")
                .anchor(gpui::Anchor::BottomRight)
                .trigger(
                    Button::new("emoji")
                        .ghost()
                        .size(crate::ui(32.))
                        .text_color(theme.muted_foreground)
                        .icon(IconName::FaceSlightlySmiling)
                        .accessibility_label("Emoji")
                        .tooltip("Emoji")
                        .disabled(!input.is_editable())
                        .debug_selector(|| "emoji".into()),
                )
                .content(move |_, _, cx| {
                    v_flex()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("Quick emoji"),
                        )
                        .child(h_flex().gap_0p5().children(
                            crate::messages::QUICK_REACTIONS.iter().enumerate().map(
                                |(ix, &emoji)| {
                                    let composer = composer.clone();
                                    // A Button truncates a wide glyph to "…".
                                    h_flex()
                                        .id(("quick-emoji", ix))
                                        .role(gpui::Role::Button)
                                        .aria_label(SharedString::from(emoji))
                                        .tab_index(0)
                                        .size(crate::ui(36.))
                                        .justify_center()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .text_xl()
                                        .hover(|el| el.bg(cx.theme().accent))
                                        .focus_visible(|el| el.bg(cx.theme().accent))
                                        .child(emoji)
                                        .debug_selector(move || format!("quick-emoji-{ix}"))
                                        .on_click(cx.listener(move |state, _, window, cx| {
                                            state.dismiss(window, cx);
                                            composer
                                                .update(cx, |c, cx| c.insert(emoji, window, cx));
                                        }))
                                },
                            ),
                        ))
                });
        v_flex()
            .mx_4()
            .mb_4()
            .gap_2()
            .when(
                !self.draft.pending.is_empty() || self.draft.uploading > 0,
                |el| {
                    el.child(
                        v_flex()
                            .id("uploads")
                            .max_h(crate::ui(136.))
                            .overflow_y_scroll()
                            .gap_1()
                            .children(files)
                            .when(self.draft.uploading > 0, |el| {
                                el.child(
                                    div()
                                        .px_3()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child(format!("Uploading {}…", self.draft.uploading)),
                                )
                            }),
                    )
                },
            )
            .child(
                h_flex()
                    .items_end()
                    .gap_1()
                    .p_1p5()
                    .rounded(crate::ui(14.))
                    .border_1()
                    .border_color(if focused {
                        theme.primary
                    } else {
                        CONVERSATION_RULE
                    })
                    .bg(gpui::rgba(0x20202899))
                    .when(can_upload, |el| {
                        el.child(
                            Button::new("attach")
                                .ghost()
                                .size(crate::ui(32.))
                                .text_color(theme.muted_foreground)
                                .icon(IconName::Plus)
                                .accessibility_label("Attach files")
                                .tooltip("Attach files")
                                .disabled(!input.is_editable())
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.pick_files(window, cx)),
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .py(crate::ui(5.))
                            .child(self.composer.clone()),
                    )
                    .child(emoji)
                    .child(
                        Button::new("send-message")
                            .size(crate::ui(32.))
                            .icon(IconName::SendHorizontal)
                            .accessibility_label("Send message")
                            .tooltip("Send message (Enter)")
                            .ghost()
                            .when(ready, |el| el.primary())
                            .disabled(!ready)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.composer.update(cx, |composer, cx| {
                                    composer
                                        .input
                                        .update(cx, |input, cx| input.focus(window, cx));
                                    composer.submit(window, cx);
                                });
                            })),
                    ),
            )
    }

    fn render_must_change_password(&self, cx: &Context<Self>) -> impl IntoElement {
        use crate::theme::space;

        let body = v_flex()
            .gap(space::LG)
            .child(crate::connect::field(
                "Current password",
                &self.current_password,
            ))
            .child(crate::connect::field("New password", &self.new_password))
            .child(
                v_flex()
                    .gap(space::SM)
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
            );
        crate::connect::auth_screen(
            "Choose a new password".into(),
            Some("An owner reset your password. Set your own to continue.".into()),
            body,
            cx,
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

impl ChatView {
    fn sidebar_handle(
        sidebar_width: gpui::Pixels,
        limit: gpui::Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let zoom = cx.theme().font_size / px(16.);
        let step = px(8.);
        let clamp = move |x: gpui::Pixels| x.clamp(px(MIN_SIDEBAR as f32), limit).round();
        let adjust = cx.listener(move |this, delta: &gpui::Pixels, _, cx| {
            let x = clamp(sidebar_width + *delta);
            if x != sidebar_width {
                this.sidebar_width = f32::from(x) as u32;
                store::save_sidebar_width(&this.dir, this.sidebar_width);
                cx.notify();
            }
        });
        let adjust = std::rc::Rc::new(adjust);
        let chat = cx.weak_entity();
        resize_handle("resize-sidebar", gpui::Axis::Horizontal)
            .inside(HandleEdge::Trailing)
            .role(gpui::Role::Splitter)
            .aria_label("Resize channel sidebar")
            .aria_description("Use the left and right arrow keys to adjust the width")
            .aria_orientation(gpui::Orientation::Vertical)
            .aria_numeric_value(f32::from(sidebar_width) as f64)
            .aria_min_numeric_value(MIN_SIDEBAR as f64)
            .aria_max_numeric_value(f32::from(limit) as f64)
            .aria_numeric_value_step(f32::from(step) as f64)
            .tab_index(0)
            .focus_visible(|el| el.bg(cx.theme().primary))
            .on_a11y_action(gpui::AccessibleAction::Increment, {
                let adjust = adjust.clone();
                move |_, window, cx| adjust(&step, window, cx)
            })
            .on_a11y_action(gpui::AccessibleAction::Decrement, {
                let adjust = adjust.clone();
                move |_, window, cx| adjust(&-step, window, cx)
            })
            .on_key_down(move |event, window, cx| {
                let delta = match event.keystroke.key.as_str() {
                    "left" => -step,
                    "right" => step,
                    _ => return,
                };
                adjust(&delta, window, cx);
                cx.stop_propagation();
            })
            .on_drag(ResizeSidebar, move |_, _, _, cx| {
                let drag = cx.new(|_| gpui::Empty);
                let chat = chat.clone();
                // Save once on release, including drops outside the handle.
                cx.observe_release(&drag, move |_, cx| {
                    if let Some(view) = chat.upgrade() {
                        let chat = view.read(cx);
                        store::save_sidebar_width(&chat.dir, chat.sidebar_width);
                    }
                })
                .detach();
                drag
            })
            .on_drag_move(cx.listener(
                move |this, event: &gpui::DragMoveEvent<ResizeSidebar>, _, cx| {
                    this.sidebar_width = f32::from(clamp(event.event.position.x / zoom)) as u32;
                    cx.notify();
                },
            ))
    }
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.state.me.must_change_password {
            return self.render_must_change_password(cx).into_any_element();
        }
        let theme = cx.theme();
        let layout = h_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .image_cache(self.thumbnails.clone());
        if let Some(settings) = &self.settings {
            return layout.child(settings.clone()).into_any_element();
        }
        // Give the chat room for its gutters and a full preview before using
        // the saved width. Narrowing the window never changes the preference.
        // Compare and save widths in 100% units, including while dragging.
        let zoom = theme.font_size / px(16.);
        let width = window.viewport_size().width / zoom;
        let limit = (width - CHAT_WIDTH).clamp(px(MIN_SIDEBAR as f32), px(MAX_SIDEBAR as f32));
        let sidebar_width = px(self.sidebar_width as f32).min(limit).min(width * 0.48);
        let use_rail =
            self.pair_peer().is_none() && width >= sidebar_width + MEMBERS_WIDTH + CHAT_WIDTH;
        let server = &self.state.server;
        static MARK: std::sync::LazyLock<Arc<gpui::Image>> = std::sync::LazyLock::new(|| {
            Arc::new(gpui::Image::from_bytes(
                gpui::ImageFormat::Png,
                include_bytes!("mark.png").to_vec(),
            ))
        });
        let sidebar = v_flex()
            .relative()
            .w(sidebar_width * zoom)
            .flex_none()
            .h_full()
            .bg(theme.sidebar)
            .child(
                h_flex()
                    .relative()
                    .h(HEADER_HEIGHT)
                    .flex_none()
                    .pl_4()
                    .pr_2()
                    .border_b_1()
                    .border_color(theme.sidebar_border)
                    .gap_2()
                    .child(
                        img(DUSK.clone())
                            .absolute()
                            .inset_0()
                            .size_full()
                            .object_fit(gpui::ObjectFit::Cover)
                            .opacity(0.4),
                    )
                    .child(
                        match &server.logo {
                            Some(logo) => img(format!("{}{}", self.server_url, logo.path()))
                                .size(crate::ui(28.))
                                .rounded_md()
                                .object_fit(gpui::ObjectFit::Cover),
                            None => img(MARK.clone()).w(crate::ui(28.)).h(crate::ui(21.)),
                        }
                        .flex_none(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_base()
                            .font_weight(FontWeight::BOLD)
                            .child(server.name.clone()),
                    )
                    .child(
                        Button::new("open-settings")
                            .ghost()
                            .icon(IconName::Settings)
                            .accessibility_label("Settings")
                            .tooltip("Settings")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_settings(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p_2()
                    .flex()
                    .child(self.render_channels(cx)),
            )
            .child(self.render_voice_panel(window, cx))
            .when(limit > px(MIN_SIDEBAR as f32), |el| {
                el.child(Self::sidebar_handle(sidebar_width, limit, cx))
            });

        layout
            .child(sidebar)
            .child(self.render_main(use_rail, window, cx))
            .when(use_rail && self.members_open, |el| {
                let (title, list) = self.render_members(window, cx);
                el.child(
                    v_flex()
                        .w(MEMBERS_WIDTH * zoom)
                        .flex_none()
                        .h_full()
                        .bg(theme.sidebar)
                        .child(
                            h_flex()
                                .h(HEADER_HEIGHT)
                                .flex_none()
                                .px_3()
                                .justify_between()
                                .border_b_1()
                                .border_color(theme.sidebar_border)
                                .child(title)
                                .child(
                                    Button::new("collapse-members")
                                        .ghost()
                                        .icon(IconName::PanelRightClose)
                                        .debug_selector(|| "collapse-members".into())
                                        .accessibility_label("Hide members")
                                        .tooltip("Hide members")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.members_open = false;
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(list),
                )
            })
            .into_any_element()
    }
}
