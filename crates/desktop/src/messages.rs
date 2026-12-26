//! The open channel's messages: history fetched with `messages.list` and kept
//! current from the client's events, rendered as Markdown with mentions,
//! custom emoji, attachments and reactions.
//!
//! Message content is Markdown with `<@id>` and `<:name:id>` tokens.
//! [`to_markdown`] turns the tokens into link and image syntax that the
//! plugins here render. Raw HTML is off, and the only images that load are
//! custom emoji, attachments and preview images from the server, all through
//! [`Thumbnails`].

use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    AppContext as _, Context, Entity, EntityId, FontWeight, ImageCache, ImageCacheError,
    InteractiveElement as _, IntoElement, ListAlignment, ObjectFit, ParentElement as _,
    RenderImage, Resource, SharedString, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, WeakEntity, Window, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Sizable as _, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    h_flex,
    message_scroller::{MessageScroller, MessageScrollerState},
    text::{
        MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin, TextView,
        markdown_ast,
    },
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit_assets::IconName;
use jiff::{Timestamp, civil, tz::TimeZone};
use ripcord_client::{
    Client, State,
    protocol::{
        ChannelKind, ErrorCode, Event, FileRef, LinkPreview, Message, Permission,
        methods::{
            DeleteAttachment, DeleteMessage, EditMessage, EditMessageParams, FileIdParams,
            ListMessages, ListMessagesParams, MessageIdParams, RemovePreview, RemoveReaction,
            ToggleReaction, ToggleReactionParams,
        },
    },
};

use crate::{
    chat::{DirectNames, call, member_avatar},
    composer::{Composer, Submit},
    net,
    theme::{Palette, Role, TypeStyle as _, palette, radius, size, space, ui, ui_px},
};

/// Messages per `messages.list` page.
const PAGE: u32 = 50;
/// How long "x is typing…" shows after each `message.typing`.
const TYPING_SHOWN: Duration = Duration::from_secs(8);
/// Reactions offered in the picker besides the server's custom emoji, and the
/// composer's quick emoji.
pub(crate) const QUICK_REACTIONS: &[&str] = &["👍", "❤️", "😂", "🎉", "😮", "😢", "🔥", "👀"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageError {
    Unavailable,
    Retryable(String),
}

impl MessageError {
    pub(crate) fn from_request(error: &ripcord_client::Error, direct: bool) -> Self {
        if direct
            && matches!(error, ripcord_client::Error::Api(body) if body.code == ErrorCode::Forbidden)
        {
            // A refusal may involve another member's private settings. Never echo its reason.
            Self::Unavailable
        } else {
            Self::Retryable(crate::connect::describe(error))
        }
    }
}

pub(crate) fn unavailable_notice(cx: &gpui::App) -> impl IntoElement {
    div()
        .id("direct-unavailable")
        .debug_selector(|| "direct-unavailable".into())
        .role(gpui::Role::Alert)
        .type_role(Role::Label)
        .text_color(palette(cx).secondary)
        .child(gpui::text!("This conversation is unavailable."))
}

/// A missing avatar continues the previous speaker's group. Chat supplies
/// Markdown and actions; a preview can supply plain text and a local avatar.
pub(crate) struct MessageRow {
    pub id: i64,
    pub author: String,
    pub time: String,
    pub avatar: Option<gpui::AnyElement>,
    pub ends_group: bool,
    pub edited: bool,
    pub mentioned: bool,
}

fn edited_mark(colors: &Palette) -> gpui::Div {
    div()
        .type_role(Role::Timestamp)
        .text_color(colors.secondary)
        .child("edited")
}

impl MessageRow {
    pub fn render(self, body: impl IntoElement, colors: &Palette) -> gpui::Stateful<gpui::Div> {
        let id = self.id;
        let continued = self.avatar.is_none();
        let header = (!continued).then(|| {
            h_flex()
                .items_baseline()
                .gap(space::SM)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .type_role(Role::Author)
                        .text_color(colors.heading)
                        .child(self.author),
                )
                .child(
                    div()
                        .flex_none()
                        .type_role(Role::Timestamp)
                        .text_color(colors.secondary)
                        .child(self.time),
                )
                .when(self.edited, |el| el.child(edited_mark(colors)))
        });
        h_flex()
            .id(("message", id as u64))
            .group("message-row")
            .role(gpui::Role::ListItem)
            .relative()
            .items_start()
            .gap(space::AVATAR_GAP)
            .px(space::MESSAGE_INSET)
            .pt(if continued { ui(2.) } else { space::SM })
            .pb(if !continued && self.ends_group {
                space::SM
            } else {
                ui(2.)
            })
            // Keep the group gap outside the compact follow-up's highlight.
            .when(continued && self.ends_group, |el| el.mb(ui(6.)))
            .type_role(Role::Message)
            .text_color(colors.body)
            .when(self.mentioned, |el| {
                el.mr(space::MD)
                    .pr(space::XS)
                    .rounded_r(radius::SM)
                    .bg(colors.mention.opacity(0.05))
                    .child(
                        div()
                            .debug_selector(move || format!("mention-{id}"))
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(ui(2.))
                            .bg(colors.mention.opacity(0.68)),
                    )
            })
            .when(!self.mentioned, |el| el.hover(|el| el.bg(colors.hover)))
            .child(
                div()
                    .w(size::AVATAR)
                    .flex_none()
                    .mt(ui(2.))
                    .children(self.avatar),
            )
            .child(v_flex().flex_1().min_w_0().children(header).child(body))
    }
}

fn remove_button(key: &'static str, id: i64, colors: &Palette) -> gpui::Stateful<gpui::Div> {
    h_flex()
        .id((key, id as u64))
        .debug_selector(move || format!("{key}-{id}"))
        .role(gpui::Role::Button)
        .tab_index(0)
        .absolute()
        .top(ui(-9.))
        .size(ui(22.))
        .justify_center()
        .rounded_full()
        .bg(colors.raised)
        .border_1()
        .border_color(colors.rule)
        .opacity(0.)
        .group_hover("message-row", |s| s.opacity(1.))
        .focus_visible(|s| s.opacity(1.).border_color(colors.focus))
        .hover(|s| s.bg(colors.selected))
        .cursor_pointer()
        .child("×")
}

pub(crate) fn reaction_chip(
    index: usize,
    emoji: &str,
    image: Option<String>,
    count: usize,
    reacted: bool,
    colors: &Palette,
) -> gpui::Stateful<gpui::Div> {
    let label = match image {
        Some(url) => img(url).size(ui(16.)).into_any_element(),
        None => div()
            .type_role(Role::Navigation)
            .child(emoji.trim_matches(['<', '>']).to_string())
            .into_any_element(),
    };
    h_flex()
        .id(("reaction", index))
        .role(gpui::Role::Button)
        .aria_label(SharedString::from(format!("{emoji}, {count}")))
        .aria_toggled(if reacted {
            gpui::Toggled::True
        } else {
            gpui::Toggled::False
        })
        .h(ui(25.))
        .gap(ui(6.))
        .px(ui(7.))
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(if reacted {
            colors.reaction.opacity(0.72)
        } else {
            gpui::transparent_black()
        })
        .bg(if reacted {
            colors.reaction.opacity(0.14)
        } else {
            colors.raised
        })
        .type_role(Role::Section)
        .text_color(colors.body)
        .child(label)
        .child(count.to_string())
}

pub struct MessageList {
    client: Arc<Client>,
    dir: PathBuf,
    playback: VecDeque<tempfile::TempDir>,
    media_closed: tokio::sync::watch::Sender<bool>,
    /// The server's HTTPS origin.
    origin: String,
    state: Arc<State>,
    pub channel_id: Option<i64>,
    pub(crate) show_avatars: bool,
    /// Oldest first.
    pub messages: Vec<Message>,
    pub next_cursor: Option<String>,
    pub loading: bool,
    /// The newest page has arrived since the channel opened.
    pub loaded: bool,
    /// Why the last page failed to load, and whether it was an older page
    /// rather than the newest, until a page loads.
    pub error: Option<(MessageError, bool)>,
    /// Bumped on every reload, so a page that arrives after a channel switch
    /// or a newer reload is dropped.
    generation: u64,
    pub(crate) scroller: Entity<MessageScrollerState>,
    editor: Option<(i64, WeakEntity<Composer>)>,
    markdown: MarkdownExtensions,
    names: Names,
    direct_names: DirectNames,
    /// The other person, even before the first send creates a history id.
    pair_peer: Option<i64>,
    /// The window's image cache; dialogs render outside it, so they set it.
    thumbnails: Entity<Thumbnails>,
    /// Members typing in the open channel, and when they last signalled.
    typing: HashMap<i64, Instant>,
}

impl MessageList {
    pub fn new(
        client: Arc<Client>,
        origin: String,
        thumbnails: Entity<Thumbnails>,
        dir: PathBuf,
        show_avatars: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = client.state();
        let scroller =
            cx.new(|cx| MessageScrollerState::new(0, cx).with_alignment(ListAlignment::Bottom));
        let names = Names::default();
        let markdown = MarkdownExtensions::default()
            .raw_html(false)
            .plugin(MentionPlugin {
                names: names.clone(),
            })
            .plugin(ImagePlugin {
                allowed: format!("{origin}/public/"),
            })
            .parser_revision(1);
        Self {
            client,
            dir,
            playback: VecDeque::new(),
            media_closed: tokio::sync::watch::Sender::new(false),
            origin,
            state,
            channel_id: None,
            show_avatars,
            messages: Vec::new(),
            next_cursor: None,
            loading: false,
            loaded: false,
            error: None,
            generation: 0,
            scroller,
            editor: None,
            markdown,
            names,
            direct_names: DirectNames::default(),
            pair_peer: None,
            thumbnails,
            typing: HashMap::new(),
        }
    }

    pub(crate) fn set_state(
        &mut self,
        state: Arc<State>,
        direct_names: DirectNames,
        pair_peer: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        self.direct_names = direct_names;
        self.pair_peer = pair_peer;
        if let Ok(mut names) = self.names.write() {
            *names = state
                .members
                .values()
                .map(|m| (m.id, self.direct_names.label(m).to_owned()))
                .collect();
        }
        if let Some((id, editor)) = &self.editor {
            let participants = state.directs.get(id).map(|d| d.member_ids.clone());
            editor
                .update(cx, |editor, cx| {
                    editor.set_state(state.clone(), participants, self.direct_names.clone(), cx)
                })
                .ok();
        }
        self.state = state;
        cx.notify();
    }

    /// Shows `channel_id`, loading its newest page.
    pub fn open(&mut self, channel_id: Option<i64>, cx: &mut Context<Self>) {
        if self.channel_id != channel_id {
            self.channel_id = channel_id;
            self.typing.clear();
            self.messages.clear();
            self.next_cursor = None;
            self.loaded = false;
            self.error = None;
            self.scroller.update(cx, |s, cx| s.reset(0, cx));
        }
        self.reload(cx);
    }

    /// Fetches the newest page again and replaces the history with it. The
    /// server does not replay missed events, so this runs after a reconnect
    /// and when the event stream lagged.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.loading = false;
        let Some(channel_id) = self.channel_id else {
            return;
        };
        // A disconnected DM may have lost its newest rows (or every row).
        // Only live events since this fetch can extend the snapshot.
        if channel_id < 0 {
            self.messages.clear();
            self.typing.clear();
            self.loaded = false;
            self.error = None;
            self.next_cursor = None;
            self.scroller.update(cx, |s, cx| s.reset(0, cx));
            cx.notify();
        }
        self.fetch(channel_id, None, cx);
    }

    /// Fetches the page before the oldest loaded message, if there is one.
    /// Scrolling to the top does not ask again after a failure; Retry does.
    pub fn load_older(&mut self, cx: &mut Context<Self>) {
        if self.error.is_none() {
            self.fetch_older(cx);
        }
    }

    fn fetch_older(&mut self, cx: &mut Context<Self>) {
        let (Some(channel_id), Some(before)) = (self.channel_id, self.next_cursor.clone()) else {
            return;
        };
        if !self.loading {
            self.fetch(channel_id, Some(before), cx);
        }
    }

    /// Asks again for the page that failed. The cursor only moves when a
    /// page loads, so an older page is the same one, and the rows already
    /// shown stay.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        match self.error {
            Some((_, true)) => self.fetch_older(cx),
            Some((_, false)) => self.reload(cx),
            None => {}
        }
    }

    fn fetch(&mut self, channel_id: i64, before: Option<String>, cx: &mut Context<Self>) {
        self.loading = true;
        let generation = self.generation;
        let client = self.client.clone();
        let older = before.is_some();
        let params = ListMessagesParams {
            channel_id,
            before,
            limit: Some(PAGE),
        };
        let page = net::spawn(
            cx,
            async move { client.request::<ListMessages>(params).await },
        );
        cx.spawn(async move |this, cx| {
            let page = page.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                let page = match page {
                    Ok(page) => page,
                    Err(error) => {
                        tracing::warn!(%error, "loading messages");
                        this.error =
                            Some((MessageError::from_request(&error, channel_id < 0), older));
                        cx.notify();
                        return;
                    }
                };
                this.error = None;
                this.loaded |= !older;
                let mut messages = page.messages;
                messages.reverse();
                if !older {
                    // Keep what arrived live while the page was in flight.
                    if let Some(newest) = messages.last().map(|m| m.id) {
                        messages.extend(this.messages.drain(..).filter(|m| m.id > newest));
                    } else if channel_id < 0 {
                        messages.append(&mut this.messages);
                    }
                } else {
                    // Rows the list already holds are not added twice.
                    messages.retain(|m| this.messages.iter().all(|held| held.id != m.id));
                }
                this.next_cursor = page.next_cursor;
                let count = messages.len();
                if older {
                    messages.append(&mut this.messages);
                    this.messages = messages;
                    this.scroller.update(cx, |s, cx| {
                        s.prepend(count, cx);
                    });
                } else {
                    this.messages = messages;
                    this.scroller.update(cx, |s, cx| {
                        s.reset(count, cx);
                        s.scroll_to_end(cx);
                    });
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Applies a `message.*` event to the open channel.
    pub fn apply(&mut self, event: &Event, cx: &mut Context<Self>) {
        let position = |this: &Self, id: i64| this.messages.iter().position(|m| m.id == id);
        match event {
            Event::MessageCreated(m) if Some(m.channel_id) == self.channel_id => {
                self.typing.remove(&m.user_id);
                if position(self, m.id).is_none() {
                    self.messages.push(m.clone());
                    let mine = m.user_id == self.state.me.id;
                    self.scroller.update(cx, |s, cx| {
                        s.append(1, cx);
                        // Sending shows your message even when scrolled up.
                        if mine {
                            s.scroll_to_end(cx);
                        }
                    });
                }
            }
            Event::MessageUpdated(m) if Some(m.channel_id) == self.channel_id => {
                if let Some(ix) = position(self, m.id) {
                    self.messages[ix] = m.clone();
                    self.scroller.update(cx, |s, cx| {
                        s.remeasure_items(ix..ix + 1, cx);
                    });
                }
            }
            Event::MessageDeleted(deleted) if Some(deleted.channel_id) == self.channel_id => {
                if let Some(ix) = position(self, deleted.id) {
                    self.messages.remove(ix);
                    self.scroller.update(cx, |s, cx| {
                        s.splice(ix..ix + 1, 0, cx);
                    });
                    if self.messages.is_empty() {
                        self.load_older(cx);
                    }
                }
            }
            Event::MessageTyping(t)
                if Some(t.channel_id) == self.channel_id && t.user_id != self.state.me.id =>
            {
                self.typing.insert(t.user_id, Instant::now());
                // Redraw once it has expired, so the line goes away.
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(TYPING_SHOWN).await;
                    this.update(cx, |_, cx| cx.notify()).ok();
                })
                .detach();
            }
            // Attachment links signed before the rotation stopped working.
            Event::ChannelFileAccess(f) if Some(f.channel_id) == self.channel_id => self.reload(cx),
            Event::DirectHistoryChanged(d) if Some(d.channel_id) == self.channel_id => {
                self.reload(cx)
            }
            _ => return,
        }
        cx.notify();
    }

    /// "alice is typing…" for the members who signalled in the last
    /// [`TYPING_SHOWN`], or `None`.
    pub fn typing_line(&self) -> Option<String> {
        let mut names: Vec<&str> = self
            .typing
            .iter()
            .filter(|(_, at)| at.elapsed() < TYPING_SHOWN)
            .filter_map(|(id, _)| {
                self.state
                    .members
                    .get(id)
                    .map(|m| self.direct_names.label(m))
            })
            .collect();
        names.sort_unstable();
        match names.as_slice() {
            [] => None,
            [one] => Some(format!("{one} is typing…")),
            [a, b] => Some(format!("{a} and {b} are typing…")),
            _ => Some("Several people are typing…".into()),
        }
    }

    fn url(&self, file: &FileRef) -> String {
        format!("{}{}", self.origin, file.path())
    }

    pub(crate) fn close_media(&mut self) {
        self.media_closed.send_replace(true);
        self.playback.clear();
    }

    fn open_media(
        &self,
        url: String,
        extension: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_component::notification::Notification;
        let mut closed = self.media_closed.subscribe();
        let download = download_media(self.client.clone(), url, self.dir.clone(), extension);
        let task = net::spawn(cx, async move {
            tokio::select! {
                _ = closed.wait_for(|closed| *closed) => None,
                result = download => Some(result),
            }
        });
        window.push_notification(Notification::info("Downloading for playback…"), cx);
        cx.spawn_in(window, async move |this, cx| {
            let Some(result) = task.await else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                if *this.media_closed.borrow() {
                    return;
                }
                let Ok((folder, path)) = result else {
                    window
                        .push_notification(Notification::error("Could not download the file."), cx);
                    return;
                };
                // Only completed copies enter the queue. Keep the last two so
                // overlapping handoffs have time to open their files.
                this.playback.push_back(folder);
                if this.playback.len() > 2 {
                    this.playback.pop_front();
                }
                open_in_player(path, window, cx);
            });
        })
        .detach();
    }

    pub fn change_reaction(
        &mut self,
        message_id: i64,
        emoji: String,
        remove_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let params = ToggleReactionParams { message_id, emoji };
        if remove_only {
            call::<RemoveReaction, _>(&self.client, params, window, cx, |_, _, _, _| {});
        } else {
            call::<ToggleReaction, _>(&self.client, params, window, cx, |_, _, _, _| {});
        }
    }

    pub fn delete(&mut self, message_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let params = MessageIdParams { message_id };
        call::<DeleteMessage, _>(&self.client, params, window, cx, |_, _, _, _| {});
    }

    fn open_reaction_picker(
        &mut self,
        message_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let list = cx.entity().downgrade();
        crate::app::open_dialog(window, cx, move |dialog, _, cx| {
            let Some(view) = list.upgrade() else {
                return dialog;
            };
            let this = view.read(cx);
            let colors = palette(cx);
            let mut choices: Vec<(String, gpui::AnyElement)> = QUICK_REACTIONS
                .iter()
                .map(|e| {
                    (
                        e.to_string(),
                        div().type_role(Role::Heading).child(*e).into_any_element(),
                    )
                })
                .collect();
            choices.extend(this.state.emojis.values().map(|e| {
                (
                    format!("<:{}:{}>", e.name, e.id),
                    img(this.url(&e.file)).size(ui(28.)).into_any_element(),
                )
            }));
            dialog.title("Add a reaction").w(ui_px(360., cx)).child(
                h_flex()
                    .flex_wrap()
                    .gap(space::XS)
                    .image_cache(this.thumbnails.clone())
                    .children(
                        choices
                            .into_iter()
                            .enumerate()
                            .map(|(ix, (emoji, element))| {
                                let list = list.clone();
                                h_flex()
                                    .id(("reaction-choice", ix))
                                    .role(gpui::Role::Button)
                                    .aria_label(SharedString::from(emoji.clone()))
                                    .tab_index(0)
                                    .size(ui(36.))
                                    .justify_center()
                                    .rounded(radius::CONTROL)
                                    .cursor_pointer()
                                    .hover(|el| el.bg(colors.selected))
                                    .focus_visible(|el| el.bg(colors.selected))
                                    .on_click(move |_, window, cx| {
                                        window.close_dialog(cx);
                                        list.update(cx, |this, cx| {
                                            this.change_reaction(
                                                message_id,
                                                emoji.clone(),
                                                false,
                                                window,
                                                cx,
                                            )
                                        })
                                        .ok();
                                    })
                                    .child(element)
                            }),
                    ),
            )
        });
    }

    fn open_editor(&mut self, message: &Message, window: &mut Window, cx: &mut Context<Self>) {
        let message_id = message.id;
        let state = self.state.clone();
        let content = crate::composer::from_wire(&message.content, &state, &self.direct_names);
        let origin = self.origin.clone();
        let editor = cx.new(|cx| Composer::new(state.clone(), origin, window, cx));
        self.editor = Some((message.channel_id, editor.downgrade()));
        let view = editor.clone();
        let dialog_id = crate::app::open_dialog(window, cx, move |dialog, _, cx| {
            dialog
                .title("Edit message")
                // Enter also confirms the dialog. Only the save reply can close it.
                .on_ok(|_, _, _| false)
                .w(ui_px(560., cx))
                .child(view.clone())
        });
        editor.update(cx, |editor, cx| {
            let participants = state
                .directs
                .get(&message.channel_id)
                .map(|d| d.member_ids.clone());
            editor.set_state(state, participants, self.direct_names.clone(), cx);
            editor.input.update(cx, |input, cx| {
                input.set_value(content, window, cx);
                input.focus(window, cx);
            })
        });
        cx.subscribe_in(
            &editor,
            window,
            move |this, editor, submit: &Submit, window, cx| {
                let content = submit.wire();
                if content.is_empty() {
                    return;
                }
                let params = EditMessageParams {
                    message_id,
                    content,
                };
                let input = editor.read(cx).input.clone();
                let submitted = submit.content.clone();
                call::<EditMessage, _>(
                    &this.client,
                    params,
                    window,
                    cx,
                    move |_, _, window, cx| {
                        if input.read(cx).content() == submitted {
                            window.close_dialog_by_id(dialog_id, cx);
                        }
                    },
                );
            },
        )
        .detach();
    }

    fn confirm_delete(&mut self, message_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let list = cx.entity().downgrade();
        crate::app::open_dialog(window, cx, move |dialog, _, cx| {
            let list = list.clone();
            dialog
                .title("Delete this message?")
                .w(ui_px(360., cx))
                .child(
                    h_flex()
                        .gap(space::SM)
                        .justify_end()
                        .child(
                            Button::new("cancel-delete")
                                .ghost()
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("confirm-delete")
                                .danger()
                                .label("Delete")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    list.update(cx, |this, cx| this.delete(message_id, window, cx))
                                        .ok();
                                }),
                        ),
                )
        });
    }

    fn confirm_remove_attachment(
        &self,
        file_id: i64,
        name: &str,
        deletes_message: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let detail = if deletes_message {
            format!("Removing “{name}” will also delete the message because it has no text.")
        } else {
            format!("“{name}” will be removed for everyone.")
        };
        let list = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |dialog, _, cx| {
            let list = list.clone();
            dialog
                .confirm()
                .centered()
                .width(ui_px(400., cx))
                .title("Remove attachment?")
                .description(detail.clone())
                .ok_text("Remove")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    list.update(cx, |this, cx| {
                        let params = FileIdParams { file_id };
                        call::<DeleteAttachment, _>(
                            &this.client,
                            params,
                            window,
                            cx,
                            |_, _, _, _| {},
                        );
                    })
                    .ok();
                    true
                })
        });
    }

    fn link_preview(
        &self,
        id: i64,
        preview: &LinkPreview,
        removable: bool,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let colors = palette(cx);
        let url = preview.url.clone();
        let image_url = preview
            .image
            .as_ref()
            .map(|path| format!("{}{path}", self.origin))
            .filter(|url| {
                self.thumbnails
                    .read(cx)
                    .entries
                    .get(url)
                    .and_then(|entry| entry.load.cached_error(Instant::now()))
                    .is_none()
            });
        let label = match &preview.site_name {
            Some(site) => format!("{}, {site}", preview.title),
            None => preview.title.clone(),
        };
        let text = v_flex()
            .flex_1()
            .min_w_0()
            .type_role(Role::Label)
            .when_some(preview.site_name.clone(), |el, site| {
                el.child(
                    div()
                        .mb(space::XS)
                        .type_role(Role::Timestamp)
                        .text_color(colors.secondary)
                        .truncate()
                        .child(site),
                )
            })
            .child(
                div()
                    .type_role(Role::Title)
                    .text_color(colors.heading)
                    .line_clamp(2)
                    .text_ellipsis()
                    .group_hover("preview", |s| s.underline())
                    .child(preview.title.clone()),
            )
            .when_some(preview.description.clone(), |el, description| {
                el.child(
                    div()
                        .mt(ui(2.))
                        .type_role(Role::Caption)
                        .line_clamp(if image_url.is_some() { 2 } else { 4 })
                        .text_ellipsis()
                        .text_color(colors.secondary)
                        .child(description),
                )
            });
        let card = h_flex()
            .id(("preview", id as u64))
            .debug_selector(move || format!("preview-{id}"))
            .group("preview")
            .role(gpui::Role::Link)
            .aria_label(SharedString::from(label))
            .tab_index(0)
            .focus_visible(|el| el.border_color(colors.focus))
            .cursor_pointer()
            .on_click(move |_, _, cx| cx.open_url(&url))
            .items_start()
            .gap(space::MD)
            .p(space::MD)
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(colors.rule)
            .bg(colors.raised)
            .child(text)
            .when_some(image_url, |el, url| {
                let image = img(url).rounded(radius::SM).object_fit(ObjectFit::Cover);
                if preview.video {
                    el.flex_col().items_stretch().gap(space::SM).child(
                        h_flex()
                            .relative()
                            .w_full()
                            .aspect_ratio(16. / 9.)
                            .justify_center()
                            .child(image.absolute().top_0().left_0().size_full())
                            .child(
                                h_flex()
                                    .justify_center()
                                    .w(ui(52.))
                                    .h(ui(37.))
                                    .rounded(radius::CONTROL)
                                    .bg(colors.navigation.opacity(0.9))
                                    .text_color(colors.heading)
                                    .child("▶"),
                            ),
                    )
                } else {
                    el.child(image.flex_none().size(ui(64.)))
                }
            });
        // Sibling controls so removing a preview never opens the link.
        div()
            .relative()
            .mt(space::SM)
            .w(ui(360.))
            .max_w_full()
            .child(card)
            .when(removable, |el| {
                el.child(
                    remove_button("remove-preview", id, colors)
                        .aria_label("Remove preview")
                        .right(ui(-9.))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let params = MessageIdParams { message_id: id };
                            call::<RemovePreview, _>(
                                &this.client,
                                params,
                                window,
                                cx,
                                |_, _, _, _| {},
                            );
                        })),
                )
            })
    }

    fn render_message(&self, ix: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(message) = self.messages.get(ix) else {
            return div().into_any_element();
        };
        let colors = palette(cx);
        let state = &self.state;
        let id = message.id;
        let author = state.members.get(&message.user_id);
        let name = author
            .map_or("Deleted user", |m| self.direct_names.label(m))
            .to_owned();
        let zone = TimeZone::system();
        let today = Timestamp::now().to_zoned_datetime(zone.clone()).date();
        let time = stamp(message.created_at, &zone, today);
        let prev = ix.checked_sub(1).and_then(|prev| self.messages.get(prev));
        // The oldest loaded row always names its day, so a page loaded above
        // it adds a divider only where the day changes.
        let day = local_day(message.created_at, &zone);
        let new_day = prev.is_none_or(|prev| local_day(prev.created_at, &zone) != day);
        let continued = !new_day && prev.is_some_and(|prev| continues(prev, message));
        let ends_group = self.messages.get(ix + 1).is_none_or(|next| {
            !continues(message, next) || local_day(next.created_at, &zone) != day
        });
        let edited = message.updated_at.is_some();
        let mine = message.user_id == state.me.id;
        let direct = message.channel_id < 0;
        let can_send = state.has_channel_permission(message.channel_id, Permission::SendMessages);
        let pair = state
            .directs
            .get(&message.channel_id)
            .is_some_and(|d| d.kind == ChannelKind::Direct);
        let can_react = (!pair || can_send)
            && state.has_channel_permission(message.channel_id, Permission::ReactToMessages);
        let can_edit = mine && message.editable && can_send;
        let can_delete = mine || (!direct && state.has_permission(Permission::ManageMessages));

        let image = author.filter(|_| self.show_avatars);
        let avatar =
            (!continued).then(|| member_avatar(image, &name, message.user_id, &self.origin, 40.));
        let has_image = image.is_some_and(|m| m.avatar.is_some());
        let (markdown, mentioned) =
            to_markdown(&message.content, state, &self.direct_names, &self.origin);
        let body = (!markdown.is_empty()).then(|| {
            message_markdown(("body", id as u64), markdown, colors)
                .markdown_extensions(self.markdown.clone())
        });
        let attachments = message.files.iter().filter(|_| !direct).map(|file| {
            let url = self.url(file);
            let file_id = file.id;
            // Keep the control clear of the message toolbar on narrow rows.
            let remove = mine.then(|| {
                let name = file.original_name.clone();
                let deletes_message = message.files.len() == 1 && message.content.trim().is_empty();
                remove_button("remove-attachment", file_id, colors)
                    .left(ui(-9.))
                    .aria_label(SharedString::from(format!("Remove {name}")))
                    .tooltip(|window, cx| Tooltip::new("Remove attachment").build(window, cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // The corner overlaps the file’s Save button.
                        cx.stop_propagation();
                        this.confirm_remove_attachment(file_id, &name, deletes_message, window, cx)
                    }))
            });
            if file.mime_type.starts_with("image/") {
                // Cap the width before applying the aspect ratio. On one box
                // GPUI measures the row at the uncapped height, shifting the
                // tail on resize. Reserve 360×240 until the cache decodes it.
                let ratio = self
                    .thumbnails
                    .read(cx)
                    .aspect_ratio(&url)
                    .unwrap_or(360. / 240.);
                div()
                    .relative()
                    .self_start()
                    .mt(space::SM)
                    .w_full()
                    .max_w(ui((240. * ratio).min(360.)))
                    .child(
                        div().relative().w_full().aspect_ratio(ratio).child(
                            img(format!("attachment:{url}"))
                                .id(SharedString::from(format!("file-{file_id}")))
                                .role(gpui::Role::Image)
                                .aria_label(SharedString::from(file.original_name.clone()))
                                .absolute()
                                .inset_0()
                                .size_full()
                                .debug_selector(move || format!("thumbnail-{file_id}"))
                                .rounded(radius::CONTROL)
                                .object_fit(ObjectFit::Contain),
                        ),
                    )
                    .children(remove)
                    .into_any_element()
            } else {
                let client = self.client.clone();
                let name = file.original_name.replace(['/', '\\', ':'], "_");
                let open = media_extension(&name, &file.mime_type).map(|extension| {
                    let url = url.clone();
                    Button::new(("open-media", file_id as u64))
                        .debug_selector(move || format!("open-media-{file_id}"))
                        .label("Open")
                        .small()
                        .tooltip("Download and open in your media player")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_media(url.clone(), extension.clone(), window, cx)
                        }))
                });
                let save = h_flex()
                    .id(SharedString::from(format!("file-{file_id}")))
                    .debug_selector(move || format!("download-{file_id}"))
                    .role(gpui::Role::Button)
                    .aria_label(SharedString::from(format!(
                        "Save {} as…",
                        file.original_name
                    )))
                    .px(space::MD)
                    .py(space::SM)
                    .gap(space::SM)
                    .flex_1()
                    .min_w_0()
                    .rounded(radius::CONTROL)
                    .type_role(Role::Label)
                    .border_1()
                    .border_color(colors.rule)
                    .bg(colors.raised)
                    .tab_index(0)
                    .focus_visible(|el| el.border_color(colors.focus))
                    .hover(|el| el.bg(colors.selected))
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        let path = cx.prompt_for_new_path(
                            &std::env::home_dir().unwrap_or_default(),
                            Some(&name),
                        );
                        let (client, url) = (client.clone(), url.clone());
                        window
                            .spawn(cx, async move |cx| {
                                use gpui_component::notification::Notification;
                                let saved = match path.await {
                                    Ok(Ok(None)) => return,
                                    Ok(Ok(Some(path))) => {
                                        let Ok(task) = cx.update(|_, cx| {
                                            net::spawn(cx, save_file(client, url, path))
                                        }) else {
                                            return;
                                        };
                                        task.await.is_ok()
                                    }
                                    _ => false,
                                };
                                let notice = if saved {
                                    Notification::success("File saved")
                                } else {
                                    Notification::error("Could not download the file.")
                                };
                                let _ =
                                    cx.update(|window, cx| window.push_notification(notice, cx));
                            })
                            .detach();
                    })
                    .child(gpui_kit_assets::IconName::FileText)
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
                            .type_role(Role::Timestamp)
                            .text_color(colors.secondary)
                            .child(human_size(file.size)),
                    );
                h_flex()
                    .relative()
                    .mt(space::SM)
                    .w(ui(360.))
                    .max_w_full()
                    .gap(space::SM)
                    .child(save)
                    .children(open)
                    .children(remove)
                    .into_any_element()
            }
        });
        let reactions = group_reactions(message, state.me.id);
        let reaction_chips =
            reactions
                .into_iter()
                .enumerate()
                .map(|(rx, (emoji, count, reacted))| {
                    let image = custom_emoji(&emoji)
                        .and_then(|(_, id)| state.emojis.get(&id))
                        .map(|e| self.url(&e.file));
                    // The other person's block is private. Always send a removal
                    // for a selected pair chip, even if we can still add locally.
                    let remove_only = pair && reacted;
                    let enabled = can_react
                        || (remove_only && state.can_retract_pair_reaction(message.channel_id));
                    reaction_chip(rx, &emoji, image, count, reacted, colors).when(enabled, |el| {
                        el.debug_selector(move || format!("react-{id}-{rx}"))
                            .cursor_pointer()
                            .tab_index(0)
                            .hover(|el| el.border_color(colors.reaction))
                            .focus_visible(|el| el.border_color(colors.focus))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.change_reaction(id, emoji.clone(), remove_only, window, cx)
                            }))
                    })
                });
        let action = |key: &'static str, label: &'static str, icon: IconName| {
            Button::new(SharedString::from(format!("{key}-{id}")))
                .debug_selector(move || format!("{key}-{id}"))
                .ghost()
                .cursor_pointer()
                .small()
                .icon(icon)
                .accessibility_label(label)
                .tooltip(label)
        };
        let toolbar = h_flex()
            .absolute()
            .right(if mentioned {
                space::XS
            } else {
                space::MESSAGE_INSET
            })
            .gap(ui(2.))
            .p(ui(2.))
            .top(space::XS)
            // A one-line follow-up has no author header to make room for actions.
            .when(continued, |el| el.py_0().top_0())
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(colors.rule)
            .bg(colors.raised)
            .text_color(colors.secondary)
            .shadow_sm()
            .opacity(0.)
            .group_hover("message-row", |s| s.opacity(1.))
            .when(can_react, |el| {
                el.child(
                    action("react", "Add reaction", IconName::FaceSlightlySmiling).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.open_reaction_picker(id, window, cx)
                        }),
                    ),
                )
            })
            .when(can_edit, |el| {
                el.child(
                    action("edit", "Edit", IconName::Pencil).on_click(cx.listener(
                        move |this, _, window, cx| {
                            if let Some(message) =
                                this.messages.iter().find(|m| m.id == id).cloned()
                            {
                                this.open_editor(&message, window, cx)
                            }
                        },
                    )),
                )
            })
            .when(can_delete, |el| {
                el.child(action("delete", "Delete", IconName::Trash).on_click(
                    cx.listener(move |this, _, window, cx| this.confirm_delete(id, window, cx)),
                ))
            });
        let mut preview: String = message.content.chars().take(200).collect();
        if direct && preview.contains("<@") {
            preview = crate::composer::from_wire(&preview, state, &self.direct_names)
                .text()
                .to_string();
        }
        let edited_label = if edited { ", edited" } else { "" };
        let label = SharedString::from(format!("{name}, {time}{edited_label}: {preview}"));
        let row = MessageRow {
            id,
            author: name,
            time,
            avatar,
            ends_group,
            edited,
            mentioned,
        }
        .render(
            v_flex()
                .children(body)
                .when(continued && edited, |el| el.child(edited_mark(colors)))
                .when_some(message.preview.as_ref(), |el, preview| {
                    el.child(self.link_preview(id, preview, can_delete, cx))
                })
                .children(attachments)
                .when(!message.reactions.is_empty(), |el| {
                    el.child(
                        h_flex()
                            .flex_wrap()
                            .gap(space::XS)
                            .mt(space::XS)
                            .children(reaction_chips),
                    )
                }),
            colors,
        )
        .aria_label(label)
        .when(!continued, |el| {
            el.debug_selector(move || {
                let kind = if has_image { "avatar" } else { "initial" };
                format!("message-{kind}-{id}")
            })
        })
        .when(can_react || can_edit || can_delete, |el| el.child(toolbar));
        let divider = new_day.then(|| {
            let line = || div().flex_1().h(px(1.)).bg(colors.rule);
            h_flex()
                .px(space::MESSAGE_INSET)
                .pb(space::XS)
                .gap(space::SM)
                .child(line())
                .child(
                    div()
                        .type_role(Role::Timestamp)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(colors.secondary)
                        .child(day.map(|day| day_label(day, today)).unwrap_or_default()),
                )
                .child(line())
        });
        if continued {
            return v_flex().child(row).into_any_element();
        }
        // Each group contributes 8px at either end, plus 4px between groups.
        v_flex()
            .pt(if ix == 0 {
                space::LG
            } else if new_day {
                ui(10.)
            } else {
                space::GROUP_GAP
            })
            .when(ix == 0 && self.loaded && self.next_cursor.is_none(), |el| {
                el.children(self.pair_start(colors))
            })
            .children(divider)
            .child(row)
            .into_any_element()
    }
}

impl gpui::Render for MessageList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = palette(cx);
        let this = cx.entity().downgrade();
        let empty = self.messages.is_empty();
        let channel = self
            .channel_id
            .and_then(|id| self.state.channels.get(&id))
            .map(|c| format!("#{}", c.name))
            .unwrap_or_else(|| "this conversation".into());
        div()
            .id("messages")
            .bg(colors.chat)
            .text_color(colors.body)
            .role(gpui::Role::List)
            .aria_label(SharedString::from(format!("Messages in {channel}")))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .when(empty, |el| {
                el.items_center()
                    .justify_center()
                    .child(self.render_empty(&channel, cx))
            })
            .when(!empty, |el| {
                el.children(self.render_error(cx)).child(
                    MessageScroller::new(
                        "message-scroller",
                        self.scroller.clone(),
                        move |ix, _, cx| {
                            let Some(view) = this.upgrade() else {
                                return div().into_any_element();
                            };
                            // Reaching the oldest loaded row fetches the page before it.
                            if ix == 0 {
                                let weak = this.clone();
                                cx.defer(move |cx| {
                                    weak.update(cx, |this, cx| this.load_older(cx)).ok();
                                });
                            }
                            view.update(cx, |this, cx| this.render_message(ix, cx))
                        },
                    )
                    // Rows carry their own spacing; the scroller's would put
                    // 32px under every message.
                    .with_row_style(gpui::StyleRefinement::default().p(px(0.)))
                    .flex_1(),
                )
            })
            .child(
                div()
                    .id("typing")
                    .role(gpui::Role::Status)
                    .h(space::LG)
                    .flex_none()
                    .px(space::MESSAGE_INSET)
                    .truncate()
                    .type_role(Role::Timestamp)
                    .text_color(colors.secondary)
                    .children(self.typing_line()),
            )
    }
}

impl MessageList {
    fn pair_start(&self, colors: &Palette) -> Option<gpui::Div> {
        let peer = self.state.members.get(&self.pair_peer?)?;
        let name = self.direct_names.label(peer);
        Some(
            v_flex()
                .debug_selector(|| "pair-start".into())
                .px(space::MESSAGE_INSET)
                .pt(space::LG)
                .pb(space::SM)
                .gap(space::XS)
                .child(member_avatar(Some(peer), name, peer.id, &self.origin, 56.))
                .child(
                    div()
                        .mt(space::XS)
                        .truncate()
                        .when(name != peer.name, |el| el.text_ellipsis_start())
                        .type_role(Role::Heading)
                        .text_color(colors.heading)
                        .child(name.to_owned()),
                )
                .child(
                    div()
                        .type_role(Role::Label)
                        .text_color(colors.secondary)
                        .child(gpui::text!("Your conversation starts here.")),
                ),
        )
    }

    /// An open channel with no rows: loading, failed or truly empty.
    fn render_empty(&self, channel: &str, cx: &mut Context<Self>) -> gpui::AnyElement {
        let colors = palette(cx);
        let muted = |text: String| {
            div()
                .type_role(Role::Label)
                .text_color(colors.secondary)
                .child(text)
        };
        if let Some((error, _)) = &self.error {
            let MessageError::Retryable(error) = error else {
                return unavailable_notice(cx).into_any_element();
            };
            return v_flex()
                .id("history-failed")
                .role(gpui::Role::Alert)
                .items_center()
                .px(space::MESSAGE_INSET)
                .gap(space::SM)
                .child(
                    div()
                        .type_role(Role::Heading)
                        .text_color(colors.danger)
                        .child(gpui_kit_assets::IconName::CircleAlert),
                )
                .child(
                    div()
                        .type_role(Role::Title)
                        .text_color(colors.heading)
                        .child("Couldn\u{2019}t load messages"),
                )
                .child(muted(error.clone()))
                .child(
                    Button::new("retry-history")
                        .debug_selector(|| "retry-history".into())
                        .outline()
                        .label("Try again")
                        .loading(self.loading)
                        .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                )
                .into_any_element();
        }
        if self.channel_id.is_some() && (!self.loaded || self.loading || self.next_cursor.is_some())
        {
            return div()
                .id("history-loading")
                .role(gpui::Role::Status)
                .child(muted("Loading messages\u{2026}".into()))
                .into_any_element();
        }
        if let Some(start) = self.pair_start(colors) {
            return v_flex()
                .flex_1()
                .w_full()
                .justify_end()
                .child(start)
                .into_any_element();
        }
        if let Some(room) = self.channel_id.and_then(|id| self.state.channels.get(&id)) {
            return v_flex()
                .debug_selector(|| "channel-welcome".into())
                .max_w_full()
                .px(space::MESSAGE_INSET)
                .items_center()
                .gap(space::SM)
                .child(
                    h_flex()
                        .size(ui(52.))
                        .rounded_full()
                        .bg(colors.raised)
                        .justify_center()
                        .type_role(Role::Heading)
                        .text_color(colors.accent)
                        .child(if room.private {
                            IconName::Lock
                        } else {
                            IconName::Hash
                        }),
                )
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .type_role(Role::Heading)
                        .text_color(colors.heading)
                        .child(format!("Welcome to {channel}")),
                )
                .child(muted("This is the start of the channel.".into()))
                .into_any_element();
        }
        if self
            .channel_id
            .and_then(|id| self.state.directs.get(&id))
            .is_some_and(|d| d.kind == ChannelKind::GroupDirect)
        {
            return v_flex()
                .px(space::MESSAGE_INSET)
                .gap(space::XS)
                .text_center()
                .child(
                    div()
                        .type_role(Role::Title)
                        .text_color(colors.heading)
                        .child(gpui::text!("This group starts fresh.")),
                )
                .child(
                    div()
                        .type_role(Role::Label)
                        .text_color(colors.secondary)
                        .child(gpui::text!(
                            "Messages from other conversations aren’t shared here."
                        )),
                )
                .into_any_element();
        }
        muted(format!("This is the start of {channel}.")).into_any_element()
    }

    /// A failed refresh or older page, above the rows already shown.
    fn render_error(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (error, _) = self.error.as_ref()?;
        let MessageError::Retryable(error) = error else {
            return Some(unavailable_notice(cx).into_any_element());
        };
        Some(history_error(
            error,
            self.loading,
            cx.listener(|this, _, _, cx| this.retry(cx)),
            cx,
        ))
    }
}

pub(crate) fn history_error(
    error: &str,
    loading: bool,
    retry: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    cx: &gpui::App,
) -> gpui::AnyElement {
    let colors = palette(cx);
    h_flex()
        .id("history-failed")
        .role(gpui::Role::Alert)
        .flex_none()
        .mx(space::MESSAGE_INSET)
        .mt(space::SM)
        .px(space::MD)
        .py(space::XS)
        .gap(space::SM)
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(colors.danger.opacity(0.5))
        .bg(colors.danger.opacity(0.08))
        .type_role(Role::Label)
        .child(
            div()
                .text_color(colors.danger)
                .child(gpui_kit_assets::IconName::CircleAlert),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(format!("Couldn\u{2019}t load messages: {error}")),
        )
        .child(
            Button::new("retry-history")
                .debug_selector(|| "retry-history".into())
                .outline()
                .label("Retry")
                .loading(loading)
                .on_click(retry),
        )
        .into_any_element()
}

/// Groups a message's reactions by emoji in the order each was first used:
/// the emoji, how many, and whether `me` is one of them.
fn group_reactions(message: &Message, me: i64) -> Vec<(String, usize, bool)> {
    let mut groups: Vec<(String, usize, bool)> = Vec::new();
    for reaction in &message.reactions {
        match groups.iter_mut().find(|g| g.0 == reaction.emoji) {
            Some(group) => {
                group.1 += 1;
                group.2 |= reaction.user_id == me;
            }
            None => groups.push((reaction.emoji.clone(), 1, reaction.user_id == me)),
        }
    }
    groups
}

/// The name and id of a `<:name:id>` token.
fn custom_emoji(token: &str) -> Option<(&str, i64)> {
    let inner = token.strip_prefix("<:")?.strip_suffix('>')?;
    let (name, id) = inner.rsplit_once(':')?;
    let valid = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    valid.then_some(())?;
    Some((name, id.parse().ok()?))
}

/// The wire content with each `<@id>` as `[@name](mention:id)` and each
/// `<:name:id>` as `![:name:](emoji:url)`, leaving code spans and blocks
/// alone. Unknown members read `@unknown`; deleted emoji read `:name:`.
/// The flag marks a mention of the signed-in user outside code.
fn to_markdown(content: &str, state: &State, names: &DirectNames, origin: &str) -> (String, bool) {
    let mut out = String::with_capacity(content.len());
    let mut mentioned = false;
    let mut rest = content;
    while let Some(at) = rest.find(['`', '<']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with('`') {
            // A code span or block runs to the next run of as many backticks.
            let ticks = rest.len() - rest.trim_start_matches('`').len();
            let fence = &rest[..ticks];
            let end = rest[ticks..]
                .match_indices(fence)
                .find(|(ix, _)| !rest[ticks + ix + ticks..].starts_with('`'))
                .map_or(rest.len(), |(ix, _)| ticks + ix + ticks);
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        }
        let token = rest.find('>').map(|end| &rest[..=end]);
        let mention =
            token.and_then(|t| t.strip_prefix("<@")?.strip_suffix('>')?.parse::<i64>().ok());
        if let (Some(token), Some(id)) = (token, mention) {
            mentioned |= id == state.me.id;
            let name = state.members.get(&id).map_or("unknown", |m| names.label(m));
            out.push_str(&format!("[@{}](mention:{id})", escape(name)));
            rest = &rest[token.len()..];
        } else if let Some((token, (name, id))) = token.and_then(|t| Some((t, custom_emoji(t)?))) {
            match state.emojis.get(&id) {
                Some(emoji) => out.push_str(&format!(
                    "![:{}:](emoji:{origin}{})",
                    escape(&emoji.name),
                    emoji.file.path()
                )),
                None => out.push_str(&format!(":{}:", escape(name))),
            }
            rest = &rest[token.len()..];
        } else {
            out.push('<');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    (out, mentioned)
}

/// Backslash-escapes ASCII punctuation so a name reads as plain text.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn plain_text(nodes: &[markdown_ast::Node]) -> String {
    nodes
        .iter()
        .map(|node| match node {
            markdown_ast::Node::Text(text) => text.value.clone(),
            other => other.children().map(|c| plain_text(c)).unwrap_or_default(),
        })
        .collect()
}

pub(crate) fn message_markdown(
    id: impl Into<gpui::ElementId>,
    text: impl Into<SharedString>,
    colors: &Palette,
) -> TextView {
    // GPUI measures implicit table padding at 12px but paints it in rems.
    // Keep whole cells together even when fractional scaling rounds down
    // the measured width, and let wide tables scroll inside the message.
    let mut table = gpui::StyleRefinement::default();
    table.overflow.x = Some(gpui::Overflow::Scroll);
    let mut cell = gpui::StyleRefinement::default().px(space::MD);
    cell.text.white_space = Some(gpui::WhiteSpace::Nowrap);
    TextView::markdown(id, text)
        .style(
            gpui_component::text::TextViewStyle::default()
                .table(table)
                .table_cell(cell),
        )
        .type_role(Role::Message)
        .text_color(colors.body)
}

pub(crate) fn mention_tag(name: &str, colors: &Palette) -> gpui::Div {
    div()
        .px(ui(3.))
        .rounded(radius::SM)
        .bg(colors.mention.opacity(0.14))
        .type_role(Role::Message)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(colors.mention)
        .child(format!("@{name}"))
}

/// Renders `[@name](mention:id)` as the member's current name. The link
/// text is ignored, so a sender who writes the link by hand cannot show one
/// member's name on another's mention.
struct MentionPlugin {
    names: Names,
}

/// Member names by id, shared with [`MentionPlugin`] and kept current by
/// [`MessageList::set_state`].
type Names = Arc<std::sync::RwLock<HashMap<i64, String>>>;

impl MarkdownPlugin for MentionPlugin {
    fn name(&self) -> &str {
        "mention"
    }

    fn parse(
        &self,
        node: &markdown_ast::Node,
        _: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let markdown_ast::Node::Link(link) = node else {
            return None;
        };
        let id: i64 = link.url.strip_prefix("mention:")?.parse().ok()?;
        // The plain text, for selection and copying, is still the name.
        Some(MarkdownNode::new("mention", id).text(plain_text(&link.children)))
    }

    fn render(&self, node: &MarkdownNode, _: &mut Window, cx: &mut gpui::App) -> impl IntoElement {
        let name = node
            .data::<i64>()
            .and_then(|id| self.names.read().ok()?.get(id).cloned())
            .unwrap_or_else(|| "unknown".into());
        mention_tag(&name, palette(cx))
    }
}

/// Renders every Markdown image. Only custom emoji from this server load;
/// any other image shows its alt text, so viewers never fetch a URL that a
/// sender chose.
struct ImagePlugin {
    /// The URL prefix of the server's files.
    allowed: String,
}

impl MarkdownPlugin for ImagePlugin {
    fn name(&self) -> &str {
        "image"
    }

    fn parse(
        &self,
        node: &markdown_ast::Node,
        _: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let (url, alt) = match node {
            markdown_ast::Node::Image(image) => (Some(image.url.as_str()), &image.alt),
            // `![x][r]` with `[r]: https://…` defined elsewhere: alt text only.
            markdown_ast::Node::ImageReference(image) => (None, &image.alt),
            _ => return None,
        };
        let emoji = url
            .and_then(|url| url.strip_prefix("emoji:"))
            .filter(|url| url.starts_with(&self.allowed))
            .map(str::to_string);
        Some(MarkdownNode::new("image", emoji).text(alt.clone()))
    }

    fn render(&self, node: &MarkdownNode, _: &mut Window, _: &mut gpui::App) -> impl IntoElement {
        match node.data::<Option<String>>().cloned().flatten() {
            Some(url) => img(url).size(ui(22.)).into_any_element(),
            None => div().child(node.as_text().to_string()).into_any_element(),
        }
    }
}

/// Messages from one author within five minutes share a header, unless a
/// new day starts between them.
fn continues(prev: &Message, message: &Message) -> bool {
    prev.user_id == message.user_id && message.created_at - prev.created_at < 300_000
}

/// The local day of `epoch_ms`.
fn local_day(epoch_ms: i64, zone: &TimeZone) -> Option<civil::Date> {
    let at = Timestamp::from_millisecond(epoch_ms).ok()?;
    Some(at.to_zoned_datetime(zone.clone()).date())
}

/// A message's time in its header: the time alone today, with the day
/// otherwise, and with the year in another year.
pub(crate) fn stamp(epoch_ms: i64, zone: &TimeZone, today: civil::Date) -> String {
    let Ok(at) = Timestamp::from_millisecond(epoch_ms) else {
        return String::new();
    };
    let at = at.to_zoned_datetime(zone.clone());
    let format = if at.date() == today {
        "%H:%M"
    } else if at.year() == today.year() {
        "%-d %b · %H:%M"
    } else {
        "%-d %b %Y · %H:%M"
    };
    at.strftime(format).to_string()
}

/// The label of the divider above a day's first message.
fn day_label(day: civil::Date, today: civil::Date) -> String {
    if day == today {
        "Today".into()
    } else if today.yesterday().ok() == Some(day) {
        "Yesterday".into()
    } else if day.year() == today.year() {
        day.strftime("%A %-d %B").to_string()
    } else {
        day.strftime("%-d %B %Y").to_string()
    }
}

pub fn human_size(bytes: i64) -> String {
    match bytes {
        b if b < 1024 => format!("{b} B"),
        b if b < 1024 * 1024 => format!("{:.1} KB", b as f64 / 1024.),
        b => format!("{:.1} MB", b as f64 / 1024. / 1024.),
    }
}

/// The OS can execute files by extension. Never pass it a server-supplied
/// path, even for a file claiming to be a movie.
fn media_extension(name: &str, mime: &str) -> Option<String> {
    let extension = name.rsplit_once('.')?.1.to_ascii_lowercase();
    #[cfg(target_os = "macos")]
    if !matches!(
        extension.as_str(),
        "mp4" | "m4v" | "mov" | "mp3" | "m4a" | "aac" | "wav"
    ) {
        return None;
    }
    matches!(
        (extension.as_str(), mime),
        ("mp4", "video/mp4")
            | ("m4v", "video/x-m4v" | "video/mp4")
            | ("mov", "video/quicktime")
            | ("webm", "video/webm")
            | ("mkv", "video/x-matroska")
            | ("mp3", "audio/mpeg")
            | ("m4a", "audio/mp4" | "audio/m4a" | "audio/x-m4a")
            | ("aac", "audio/aac")
            | ("wav", "audio/wav" | "audio/x-wav")
            | ("ogg" | "opus", "audio/ogg")
            | ("opus", "audio/opus")
            | ("flac", "audio/flac" | "audio/x-flac")
    )
    .then_some(extension)
}

#[cfg(not(target_os = "macos"))]
fn open_in_player(path: PathBuf, _: &mut Window, cx: &mut gpui::App) {
    cx.open_with_system(&path);
}

#[cfg(target_os = "macos")]
fn quicktime_command(path: &Path) -> std::process::Command {
    // The default audio handler may import the recording into Music. Never
    // fall back to it if QuickTime is unavailable or refuses this file.
    let mut command = std::process::Command::new("/usr/bin/open");
    command
        .args(["-a", "/System/Applications/QuickTime Player.app", "--"])
        .arg(path);
    command
}

#[cfg(target_os = "macos")]
fn open_in_player(path: PathBuf, window: &mut Window, cx: &mut gpui::App) {
    // GPUI's headless platform records the handoff without launching an app.
    if cx.is_test() {
        cx.open_with_system(&path);
        return;
    }
    let open = cx.background_executor().spawn(async move {
        quicktime_command(&path)
            .output()
            .is_ok_and(|output| output.status.success())
    });
    window
        .spawn(cx, async move |cx| {
            if !open.await {
                let _ = cx.update(|window, cx| {
                    use gpui_component::notification::Notification;
                    window.push_notification(
                        Notification::error("Could not open QuickTime Player."),
                        cx,
                    );
                });
            }
        })
        .detach();
}

/// Retry cleanup of copies left by a crash or held open by another player.
pub(crate) fn sweep_media(dir: &Path) {
    let root = dir.join("temporary-media");
    if root.is_symlink() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with("play-")
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

async fn download_media(
    client: Arc<Client>,
    url: String,
    dir: PathBuf,
    extension: String,
) -> anyhow::Result<(tempfile::TempDir, PathBuf)> {
    let root = dir.join("temporary-media");
    tokio::fs::create_dir_all(&root).await?;
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let folder = builder.prefix("play-").tempdir_in(root)?;
    let path = folder.path().join(format!("media.{extension}"));
    save_file(client, url, path.clone()).await?;
    Ok((folder, path))
}

/// Never replace an existing file on a failed transfer.
async fn save_file(client: Arc<Client>, url: String, path: PathBuf) -> anyhow::Result<()> {
    use ripcord_client::diagnostics::{Reason, Stage};
    let action = client.action("/public/{name}", None);
    let response = client.download_for(&url, &action).await?;
    let result = write_file(response, path).await;
    action.stage(
        Stage::Transfer,
        match &result {
            Ok(()) => Reason::Ok,
            Err(e) if e.is::<reqwest::Error>() => Reason::Interrupted,
            Err(_) => Reason::Storage,
        },
    );
    result
}

async fn write_file(mut response: reqwest::Response, path: PathBuf) -> anyhow::Result<()> {
    use tokio::io::AsyncWriteExt as _;
    let (file, temp) = tempfile::NamedTempFile::new_in(path.parent().unwrap())?.into_parts();
    let mut file = tokio::fs::File::from_std(file);
    while let Some(bytes) = response.chunk().await? {
        file.write_all(&bytes).await?;
    }
    file.flush().await?;
    drop(file);
    temp.persist(path)?;
    Ok(())
}

/// Decoded images, downscaled to display size and evicted least recently
/// used once they pass [`Thumbnails::BUDGET`] bytes. GPUI keeps every image
/// it loads without a cache like this.
pub struct Thumbnails {
    this: WeakEntity<Self>,
    client: Arc<Client>,
    /// Only stored files and proxied preview images on this server.
    allowed: [String; 2],
    http: ripcord_client::Auth,
    entries: HashMap<String, Thumbnail>,
    tick: u64,
}

struct Thumbnail {
    load: Load,
    used: u64,
}

enum Load {
    /// Views to notify once it loads.
    Pending(Vec<EntityId>),
    Ready(Arc<RenderImage>),
    Failed {
        error: ImageCacheError,
        retry_at: Option<Instant>,
    },
}

impl Load {
    fn failed(error: anyhow::Error, now: Instant) -> Self {
        // The image proxy can be busy. Let a later render retry without
        // starting another fetch on every frame while it is unavailable.
        let transient = error
            .chain()
            .find_map(|cause| cause.downcast_ref::<reqwest::Error>())
            .is_some_and(|e| {
                e.status().is_none_or(|status| {
                    status.is_server_error() || matches!(status.as_u16(), 408 | 429)
                })
            });
        Self::Failed {
            error: ImageCacheError::Other(Arc::new(error)),
            retry_at: transient.then(|| now + Duration::from_secs(10)),
        }
    }

    fn cached_error(&self, now: Instant) -> Option<&ImageCacheError> {
        match self {
            Self::Failed { error, retry_at } if retry_at.is_none_or(|at| now < at) => Some(error),
            _ => None,
        }
    }
}

impl Thumbnails {
    /// Decoded bytes kept before the least recently used are dropped.
    const BUDGET: usize = 32 << 20;
    /// The largest decoded size, in pixels: a 360×240 point box on a 2×
    /// display.
    const MAX: (u32, u32) = (720, 480);

    pub fn new(origin: &str, client: Arc<Client>, cx: &mut Context<Self>) -> Self {
        Self {
            this: cx.entity().downgrade(),
            client,
            allowed: [
                format!("{origin}/public/"),
                format!("{origin}/preview-image?"),
            ],
            http: ripcord_client::Auth::new(origin),
            entries: HashMap::new(),
            tick: 0,
        }
    }

    /// The URLs it has loaded or is loading, for tests.
    pub fn urls(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    fn aspect_ratio(&self, url: &str) -> Option<f32> {
        let Load::Ready(image) = &self.entries.get(url)?.load else {
            return None;
        };
        let size = image.size(0);
        Some(size.width.0 as f32 / size.height.0 as f32)
    }

    /// Drops failed loads, so they are fetched again, as after a reconnect.
    pub fn forget_failures(&mut self) {
        self.entries
            .retain(|_, e| !matches!(e.load, Load::Failed { .. }));
    }

    fn finish(&mut self, url: String, result: anyhow::Result<RenderImage>, cx: &mut Context<Self>) {
        let Some(entry) = self.entries.get_mut(&url) else {
            return;
        };
        let load = match result {
            Ok(image) => Load::Ready(Arc::new(image)),
            Err(error) => Load::failed(error, Instant::now()),
        };
        if let Load::Pending(views) = std::mem::replace(&mut entry.load, load) {
            for view in views {
                gpui::App::notify(cx, view);
            }
        }
        self.evict(cx);
    }

    fn evict(&mut self, cx: &mut gpui::App) {
        let size = |entry: &Thumbnail| match &entry.load {
            Load::Ready(image) => {
                let s = image.size(0);
                s.width.0 as usize * s.height.0 as usize * 4
            }
            _ => 0,
        };
        let mut total: usize = self.entries.values().map(size).sum();
        while total > Self::BUDGET {
            let Some(oldest) = self
                .entries
                .iter()
                .filter(|(_, e)| matches!(e.load, Load::Ready(_)))
                .min_by_key(|(_, e)| e.used)
                .map(|(url, _)| url.clone())
            else {
                break;
            };
            let entry = self.entries.remove(&oldest).expect("listed above");
            total -= size(&entry);
            if let Load::Ready(image) = entry.load {
                cx.drop_image(image, None);
            }
        }
    }
}

/// Fetches and decodes `url` at most [`Thumbnails::MAX`] pixels.
async fn fetch_thumbnail(
    http: ripcord_client::Auth,
    reader: Option<Arc<Client>>,
    url: String,
) -> anyhow::Result<RenderImage> {
    let response = match reader {
        Some(client) => client.download(&url).await?,
        None => http.download(&url).await?,
    };
    let bytes = response.bytes().await?;
    tokio::task::spawn_blocking(move || {
        let image = image::load_from_memory(&bytes)?;
        let (max_w, max_h) = Thumbnails::MAX;
        let image = if image.width() > max_w || image.height() > max_h {
            image.thumbnail(max_w, max_h)
        } else {
            image
        };
        Ok(render_image(image))
    })
    .await?
}

pub(crate) fn render_image(image: image::DynamicImage) -> RenderImage {
    let mut data = image.into_rgba8();
    // GPUI draws BGRA.
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    RenderImage::new([image::Frame::new(data)])
}

impl ImageCache for Thumbnails {
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        let Resource::Uri(uri) = resource else {
            return Some(Err(ImageCacheError::Other(Arc::new(anyhow::anyhow!(
                "only server images load"
            )))));
        };
        let (url, reader) = match uri.strip_prefix("attachment:") {
            Some(url) => (url.to_owned(), Some(self.client.clone())),
            None => (uri.to_string(), None),
        };
        if !self.allowed.iter().any(|prefix| url.starts_with(prefix)) {
            return Some(Err(ImageCacheError::Other(Arc::new(anyhow::anyhow!(
                "only server images load"
            )))));
        }
        self.tick += 1;
        if let Some(entry) = self.entries.get_mut(&url) {
            entry.used = self.tick;
            match &mut entry.load {
                Load::Ready(image) => return Some(Ok(image.clone())),
                Load::Failed { .. } => {
                    if let Some(error) = entry.load.cached_error(Instant::now()) {
                        return Some(Err(error.clone()));
                    }
                }
                Load::Pending(views) => {
                    views.push(window.current_view());
                    return None;
                }
            }
        }
        self.entries.insert(
            url.clone(),
            Thumbnail {
                load: Load::Pending(vec![window.current_view()]),
                used: self.tick,
            },
        );
        let fetch = net::spawn(cx, fetch_thumbnail(self.http.clone(), reader, url.clone()));
        let this = self.this.clone();
        cx.spawn(async move |cx| {
            let result = fetch.await;
            this.update(cx, |this, cx| this.finish(url, result, cx))
                .ok();
        })
        .detach();
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn recordings_bypass_the_default_music_library() {
        for name in ["media.mp3", "media.m4a", "media.wav", "media.mp4"] {
            let path = Path::new("/tmp/private recording").join(name);
            let command = quicktime_command(&path);
            assert_eq!(command.get_program(), "/usr/bin/open");
            assert!(command.get_args().eq([
                "-a",
                "/System/Applications/QuickTime Player.app",
                "--",
                path.to_str().unwrap()
            ]));
        }
        assert!(media_extension("recording.opus", "audio/opus").is_none());
    }

    #[test]
    fn system_open_needs_matching_media_type_and_extension() {
        assert_eq!(
            media_extension("clip.MP4", "video/mp4").as_deref(),
            Some("mp4")
        );
        for (name, mime) in [
            ("clip.mp4.exe", "video/mp4"),
            ("movie.lnk", "video/mp4"),
            ("clip.mp4", "audio/mpeg"),
            ("notes.mp3", "text/plain"),
            ("play.m3u", "audio/x-mpegurl"),
            ("movie.mp4 ", "video/mp4"),
        ] {
            assert!(media_extension(name, mime).is_none());
        }
    }

    #[test]
    fn temporary_thumbnail_failures_expire_but_missing_images_stay_hidden() {
        let now = Instant::now();
        let failure = |status: u16| {
            let response = gpui::http_client::Response::builder()
                .status(status)
                .body("")
                .unwrap();
            let error = reqwest::Response::from(response)
                .error_for_status()
                .unwrap_err();
            Load::failed(error.into(), now)
        };
        for status in [408, 429, 503] {
            let load = failure(status);
            assert!(load.cached_error(now).is_some());
            assert!(load.cached_error(now + Duration::from_secs(10)).is_none());
        }
        assert!(
            failure(404)
                .cached_error(now + Duration::from_secs(60))
                .is_some()
        );
    }

    fn state() -> State {
        let ready = serde_json::json!({
            "protocolVersion": ripcord_client::protocol::PROTOCOL_VERSION,
            "server": {"id": "s", "name": "s", "description": null, "version": "1", "hasPassword": false, "allowNewUsers": true},
            "me": {"id": 1, "identity": "me", "totpEnabled": false, "mustChangePassword": false},
            "roles": [],
            "members": [{"id": 12, "name": "al_[ice]", "bio": null, "bannerColor": null, "roleIds": [], "banned": false, "status": "online", "createdAt": 1}],
            "categories": [],
            "channels": [],
            "channelPermissions": [],
            "emojis": [{"id": 3, "name": "party", "file": {"id": 9, "name": "e.png", "originalName": "e.png", "mimeType": "image/png", "size": 3}, "userId": 12, "createdAt": 1}],
            "readStates": []
        });
        State::new(serde_json::from_value(ready).expect("a ready snapshot"))
    }

    #[test]
    fn tokens_become_markdown_outside_code() {
        let state = state();
        let parse = |s| to_markdown(s, &state, &DirectNames::default(), "http://h");
        assert!(parse("<@1> and <@12>").1);
        assert!(!parse("`<@1>` and <@12>").1);
        let md = |s| parse(s).0;
        assert_eq!(md("hi <@12>!"), "hi [@al\\_\\[ice\\]](mention:12)!");
        assert_eq!(md("<@99>"), "[@unknown](mention:99)");
        assert_eq!(md("<:party:3>"), "![:party:](emoji:http://h/public/e.png)");
        assert_eq!(md("<:gone:4>"), ":gone:");
        assert_eq!(md("`<@12>` <@12>"), "`<@12>` [@al\\_\\[ice\\]](mention:12)");
        assert_eq!(
            md("```\n<@12>\n```\n<@12>"),
            "```\n<@12>\n```\n[@al\\_\\[ice\\]](mention:12)"
        );
        assert_eq!(md("a < b <b> <@x> 日本"), "a < b <b> <@x> 日本");
        assert_eq!(md("``a ` <@12>`` <@12"), "``a ` <@12>`` <@12");
        assert_eq!(md("`open <@12>"), "`open <@12>");
    }

    #[test]
    fn reactions_group_by_emoji_in_first_use_order() {
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": 1, "channelId": 1, "userId": 2, "content": "", "editable": true, "createdAt": 1,
            "reactions": [
                {"userId": 2, "emoji": "👍", "createdAt": 1},
                {"userId": 1, "emoji": "<:party:3>", "createdAt": 2},
                {"userId": 1, "emoji": "👍", "createdAt": 3}
            ]
        }))
        .unwrap();
        assert_eq!(
            group_reactions(&message, 1),
            [
                ("👍".to_string(), 2, true),
                ("<:party:3>".to_string(), 1, true)
            ]
        );
        assert_eq!(custom_emoji("<:party:3>"), Some(("party", 3)));
        assert_eq!(custom_emoji("<:a b:3>"), None);
    }

    #[test]
    fn a_new_local_day_gets_a_divider_and_a_header() {
        // UTC+13, so 10:59 and 11:01 UTC fall either side of local midnight.
        let zone = jiff::tz::offset(13).to_time_zone();
        let at = |s: &str| s.parse::<Timestamp>().unwrap().as_millisecond();
        let message = |user_id: i64, created_at: i64| -> Message {
            serde_json::from_value(serde_json::json!({
                "id": 1, "channelId": 1, "userId": user_id, "content": "",
                "editable": true, "createdAt": created_at, "reactions": []
            }))
            .unwrap()
        };
        let before = message(2, at("2026-12-14T10:59:00Z"));
        let after = message(2, at("2026-12-14T11:01:00Z"));
        let later = message(2, at("2026-12-14T11:04:00Z"));
        let day = |m: &Message| local_day(m.created_at, &zone);
        // Two minutes apart from one author, but on two local days.
        assert!(continues(&before, &after));
        assert_ne!(day(&before), day(&after));
        assert_eq!(day(&after), day(&later));
        assert!(continues(&after, &later));
        assert!(!continues(&before, &message(2, at("2026-12-14T11:04:00Z"))));
        assert!(!continues(&after, &message(3, at("2026-12-14T11:02:00Z"))));

        let today = jiff::civil::date(2026, 12, 15);
        assert_eq!(day(&after), Some(today));
        assert_eq!(stamp(after.created_at, &zone, today), "00:01");
        assert_eq!(stamp(before.created_at, &zone, today), "14 Dec · 23:59");
        let last_year = at("2025-06-30T22:00:00Z");
        assert_eq!(stamp(last_year, &zone, today), "1 Jul 2025 · 11:00");
        assert_eq!(day_label(today, today), "Today");
        assert_eq!(
            day_label(jiff::civil::date(2026, 12, 14), today),
            "Yesterday"
        );
        assert_eq!(
            day_label(jiff::civil::date(2026, 12, 7), today),
            "Monday 7 December"
        );
        assert_eq!(
            day_label(jiff::civil::date(2025, 12, 14), today),
            "14 December 2025"
        );
    }
}
