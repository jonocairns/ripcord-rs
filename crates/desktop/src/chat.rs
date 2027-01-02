//! The signed-in window: the channel list with who is in each voice channel,
//! the open channel with its composer, the voice panel and the watched video,
//! the member list with presence, and profiles. Settings and administration
//! open in place of the channel.

pub(crate) mod call;
mod connection;
mod directs;
mod video;

pub(crate) use directs::DirectNames;
use std::{cell::Cell, collections::HashMap, path::PathBuf, sync::Arc};

use gpui::{
    AppContext as _, Context, Entity, EventEmitter, Focusable as _, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Subscription, Task, WeakEntity,
    Window, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    ActiveTheme as _, Icon, Sizable as _, WindowExt as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    h_flex,
    input::{Input, InputContent, InputState},
    notification::Notification,
    popover::Popover,
    resizable::HandleEdge,
    resize_handle,
    scroll::{ScrollableElement as _, Scrollbar, ScrollbarPlacement},
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit_assets::IconName;
use livekit::prelude::TrackSource;
use ripcord_client::{
    Auth, Client, Status,
    protocol::{
        Channel, ChannelKind, Member, Method, OWNER_ROLE_ID, Permission, PresenceStatus, TempFile,
        Tokens,
        methods::{
            AddUserRole, BanUser, ChangePassword, ChangePasswordParams, DeleteUser, KickUser,
            MarkChannelRead, MarkDirectRead, MarkDirectReadParams, MarkReadParams,
            ModerateUserParams, OwnerResetParams, RemoveUserRole, ResetPasswordParams,
            ResetUserPassword, ResetUserTotp, SendDirect, SendDirectParams, SendMessage,
            SendMessageParams, SetDirectBlock, SetDirectBlockParams, SignalTyping, TypingParams,
            UnbanUser, UserIdParams, UserRoleParams,
        },
    },
};
use tokio::sync::broadcast::error::RecvError;

use crate::{
    composer::{Composer, Submit, Typed},
    connect::{Connected, describe},
    messages::{MessageError, MessageList, Thumbnails},
    net, parse_color,
    settings::SettingsView,
    store,
    theme::{HoverButton, Role, TypeStyle as _, logical, palette, radius, size, space, ui},
    voice::{Problem, Voice},
    widgets,
};

/// The session ended. Carries the reason to show, or `None` after the user
/// signed out.
pub struct SignedOut(pub Option<String>);

const CHAT_WIDTH: gpui::Pixels = px(440.);
const MIN_HISTORY: gpui::Rems = ui(64.);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Panel {
    Channels,
    Members,
    Settings,
}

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
    upload_scroll: gpui::ScrollHandle,
    sending: bool,
    pub send_error: Option<MessageError>,
    serial: u64,
}

impl Draft {
    fn has_uploads(&self) -> bool {
        self.uploading > 0 || !self.pending.is_empty() || !self.failed.is_empty()
    }
}

#[derive(Clone, Copy)]
struct ActiveMember {
    id: i64,
    index: usize,
    height: gpui::Pixels,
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
    session: store::Session,
    saved_tokens: Tokens,
    saving: Option<Task<()>>,
    save_failed: bool,
    signing_out: bool,
    /// History id. None for a new one-to-one draft or no selection.
    pub selected: Option<i64>,
    destination: Option<Destination>,
    navigation: u64,
    created_group: Option<i64>,
    pub composer: Entity<Composer>,
    composer_rows: usize,
    compact_composer: bool,
    pub messages: Entity<MessageList>,
    pub thumbnails: Entity<Thumbnails>,
    pub draft: Draft,
    parked: HashMap<Destination, Draft>,
    marking_read: bool,
    last_direct_mark: Option<(i64, i64)>,
    /// When `messages.typing` last went out for the open channel.
    typed_at: Option<std::time::Instant>,
    pub settings: Option<Entity<SettingsView>>,
    pub(crate) avatar_source: Option<crate::settings::avatar::Original>,
    inbox_open: bool,
    show_all_directs: bool,
    sidebar_width: gpui::Pixels,
    members_width: gpui::Pixels,
    pub(crate) settings_width: gpui::Pixels,
    screen_changed: Option<std::time::Instant>,
    /// Whether wide channels and groups show the member rail.
    pub members_open: bool,
    /// Whether the member list shows its offline rows.
    pub offline_open: bool,
    pub voice: Entity<Voice>,
    /// Placement belongs to the view. The call still owns every watch and decoder.
    video_windows: std::collections::HashSet<gpui::EntityId>,
    pinned_video: Option<gpui::EntityId>,
    reveal_video: Cell<Option<gpui::EntityId>>,
    grid_scroll: gpui::ScrollHandle,
    thumbnail_scroll: gpui::ScrollHandle,
    stage_scroll: gpui::ScrollHandle,
    /// The button moves between different element paths in the grid and stage.
    pin_focus: HashMap<gpui::EntityId, gpui::FocusHandle>,
    /// The conversation stays loaded behind the stage, including its draft.
    stage_open: bool,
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
    let response = net::spawn(
        cx,
        async move { client.request_renewing::<M>(params).await },
    );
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
        PresenceStatus::Online => palette(cx).online,
        PresenceStatus::Away | PresenceStatus::Idle => cx.theme().warning,
        _ => palette(cx).secondary,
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
        .when_some(surface.filter(|_| !is_offline(status)), |el, surface| {
            el.child(
                div()
                    .absolute()
                    .bottom(ui(-2.))
                    .right(ui(-2.))
                    .size(gpui::relative(0.48))
                    .rounded_full()
                    .border(ui(2.))
                    .border_color(surface)
                    .bg(presence_color(status, cx)),
            )
        })
}

/// Reads `path` and uploads it as a temporary file.
pub async fn upload_file(client: &Client, path: PathBuf) -> Result<TempFile, String> {
    let name = path
        .file_name()
        .map_or("file".into(), |n| n.to_string_lossy().into_owned());
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|error| format!("Could not read {name}: {error}"))?;
    client.upload(&name, bytes).await.map_err(|e| describe(&e))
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
        Some(file) => {
            AvatarImage(img(format!("{origin}{}", file.path())).size(ui(size))).into_any_element()
        }
        None => avatar(name, id, size).into_any_element(),
    }
}

#[derive(IntoElement)]
pub(crate) struct AvatarImage(pub gpui::Img);

impl gpui::RenderOnce for AvatarImage {
    fn render(self, _: &mut Window, cx: &mut gpui::App) -> impl IntoElement {
        let colors = palette(cx);
        self.0
            .flex_none()
            .rounded_full()
            .object_fit(gpui::ObjectFit::Cover)
            .bg(colors.raised)
            .border_1()
            .border_color(colors.media_ink.opacity(0.1))
    }
}

/// The default profile banner art.
pub(crate) static DUSK: std::sync::LazyLock<Arc<gpui::Image>> = std::sync::LazyLock::new(|| {
    Arc::new(gpui::Image::from_bytes(
        gpui::ImageFormat::Png,
        include_bytes!("dusk.png").to_vec(),
    ))
});

pub(crate) fn profile_cover(member: &Member, origin: &str, cx: &gpui::App) -> gpui::Div {
    let colors = palette(cx);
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
        .rounded_t(radius::PANEL)
        .bg(color.unwrap_or(colors.selected))
        .when_some(image, |el, image| {
            el.child(
                image
                    .w_full()
                    .h(crate::ui(84.))
                    .rounded_t(radius::PANEL)
                    .object_fit(gpui::ObjectFit::Cover),
            )
        });
    let avatar = div()
        .relative()
        .mt(crate::ui(-34.))
        .ml(space::MD)
        .p(space::XS)
        .self_start()
        .bg(colors.raised)
        .rounded_full()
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
                .right(space::XS)
                .bottom(space::XS)
                .size(crate::ui(21.))
                .rounded_full()
                .border_color(colors.raised)
                .border(crate::ui(3.))
                .bg(presence_color(member.status, cx)),
        );
    v_flex()
        .flex_none()
        .rounded(radius::PANEL)
        .overflow_hidden()
        .bg(colors.raised)
        .text_color(colors.body)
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
    let colors = palette(cx);
    let roles = member.role_ids.iter().filter_map(|id| state.roles.get(id));
    profile_cover(member, origin, cx).w(crate::ui(324.)).child(
        v_flex()
            .gap(space::MD)
            .px(space::LG)
            .pt(space::SM)
            .pb(space::LG)
            .child(
                v_flex()
                    .child(
                        div()
                            .type_role(Role::Heading)
                            .text_color(colors.heading)
                            .child(member.name.clone()),
                    )
                    .child(
                        h_flex()
                            .gap(space::SM)
                            .type_role(Role::Caption)
                            .text_color(colors.secondary)
                            .child(presence_label(member.status))
                            .when(member.banned, |el| {
                                el.child(div().text_color(colors.danger).child("Banned"))
                            }),
                    ),
            )
            .when_some(
                member.bio.as_ref().filter(|bio| !bio.trim().is_empty()),
                |el, bio| el.child(div().type_role(Role::Message).child(bio.clone())),
            )
            .when(!member.role_ids.is_empty(), |el| {
                el.child(
                    h_flex()
                        .flex_wrap()
                        .gap(space::XS)
                        .children(roles.map(|role| {
                            h_flex()
                                .max_w_full()
                                .gap(space::XS)
                                .rounded(radius::SM)
                                .bg(colors.chat)
                                .px(space::SM)
                                .py(ui(2.))
                                .child(
                                    div()
                                        .size(crate::ui(7.))
                                        .flex_none()
                                        .rounded_full()
                                        .bg(parse_color(&role.color).unwrap_or(colors.secondary)),
                                )
                                .child(
                                    div()
                                        .type_role(Role::Caption)
                                        .truncate()
                                        .child(role.name.clone()),
                                )
                        })),
                )
            })
            .child(
                h_flex()
                    .gap(space::XS)
                    .type_role(Role::Timestamp)
                    .text_color(colors.secondary)
                    .child(gpui_component::Icon::new(IconName::CalendarDays).size_3p5())
                    .child(format!("Member since {}", local_date(member.created_at))),
            ),
    )
}

fn profile_header(member: &Member, origin: &str, cx: &gpui::App) -> gpui::Div {
    let colors = palette(cx);
    h_flex()
        .min_w_0()
        .gap(space::MD)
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
                        .type_role(Role::Heading)
                        .text_color(colors.heading)
                        .child(member.name.clone()),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap(space::XS)
                        .type_role(Role::Caption)
                        .text_color(colors.secondary)
                        .child(
                            div()
                                .size(crate::ui(8.))
                                .rounded_full()
                                .bg(presence_color(member.status, cx)),
                        )
                        .child(presence_label(member.status))
                        .when(member.banned, |el| {
                            el.child(div().text_color(colors.danger).child("Banned"))
                        })
                        .child("·")
                        .child(format!("Member since {}", local_date(member.created_at))),
                ),
        )
}

pub fn avatar(name: &str, id: i64, size: f32) -> impl IntoElement {
    Initial {
        initial: name.chars().next().unwrap_or('?'),
        id,
        size,
    }
}

#[derive(IntoElement)]
struct Initial {
    initial: char,
    id: i64,
    size: f32,
}

impl gpui::RenderOnce for Initial {
    fn render(self, _: &mut Window, cx: &mut gpui::App) -> impl IntoElement {
        let colors = palette(cx);
        let size = self.size;
        div()
            .flex_none()
            .size(crate::ui(size))
            .rounded_full()
            .bg(colors.avatars[self.id.unsigned_abs() as usize % colors.avatars.len()])
            .text_center()
            .whitespace_nowrap()
            .type_role(Role::Title)
            .text_size(ui((size * 0.48).round().max(10.)))
            .line_height(ui(size))
            .text_color(colors.heading)
            .child(self.initial.to_uppercase().to_string())
    }
}

fn navigation_heading(cx: &gpui::App) -> gpui::Div {
    div()
        .type_role(Role::Section)
        .text_color(palette(cx).secondary)
        .truncate()
}

fn sidebar_row(
    id: (&'static str, u64),
    selected: bool,
    unread: i64,
    cx: &gpui::App,
) -> gpui::Stateful<gpui::Div> {
    let colors = palette(cx);
    h_flex()
        .id(id)
        .role(gpui::Role::ListItem)
        .aria_selected(selected)
        .tab_index(0)
        .flex_none()
        .h(size::CHANNEL_ROW)
        .type_role(Role::Navigation)
        .gap(space::SM)
        .px(space::SM)
        .rounded(radius::CONTROL)
        .cursor_pointer()
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(|el| el.border_color(colors.focus))
        .text_color(if selected || unread > 0 {
            colors.heading
        } else {
            colors.secondary
        })
        .when(selected || unread > 0, |el| {
            el.font_weight(FontWeight::SEMIBOLD)
        })
        .when(!selected, |el| {
            el.hover(|el| el.bg(colors.hover).text_color(colors.heading))
        })
        .when(selected, |el| el.bg(colors.selected))
}

fn unread_badge(unread: i64, cx: &gpui::App) -> gpui::Div {
    h_flex()
        .flex_none()
        .min_w(ui(18.))
        .h(ui(18.))
        .px(space::XS)
        .justify_center()
        .rounded_full()
        .bg(palette(cx).badge)
        .text_color(cx.theme().button_danger_foreground)
        .type_role(Role::Timestamp)
        .font_weight(FontWeight::BOLD)
        .child(if unread > 99 {
            "99+".into()
        } else {
            unread.to_string()
        })
}

pub(crate) fn channel_row(
    channel: &Channel,
    selected: bool,
    unread: i64,
    in_room: bool,
    cx: &gpui::App,
) -> gpui::Stateful<gpui::Div> {
    let colors = palette(cx);
    let id = channel.id;
    let text = channel.kind == ChannelKind::Text;
    let sigil = if text { "#" } else { "Voice channel, " };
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
    sidebar_row(("channel", id as u64), selected, unread, cx)
        .debug_selector(move || format!("channel-{id}"))
        .aria_label(label.clone())
        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
        .child(
            Icon::new(if text {
                IconName::Hash
            } else {
                IconName::Volume2
            })
            .size_5()
            .when(selected, |el| el.text_color(colors.accent)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(in_room && !selected, |el| {
                    el.text_color(colors.online)
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .child(channel.name.clone()),
        )
        .when(channel.private, |el| {
            el.child(div().text_color(colors.secondary).child(IconName::Lock))
        })
        .when(unread > 0, |el| el.child(unread_badge(unread, cx)))
}

pub(crate) fn member_row(member: &Member, name: String, origin: &str, cx: &gpui::App) -> Button {
    let colors = palette(cx);
    let avatar = member_avatar(Some(member), &member.name, member.id, origin, 32.);
    widgets::button(("member", member.id as u64))
        .custom(
            ButtonCustomVariant::new(cx)
                .hover(colors.hover)
                .active(colors.selected),
        )
        .w_full()
        .flex_none()
        .h(size::MEMBER_ROW)
        .accessibility_label(format!("{name}, {}", presence_label(member.status)))
        .px(space::SM)
        .child(presence_avatar(avatar, member.status, Some(colors.chat), cx).mr(space::XS))
        .child(
            div()
                .min_w_0()
                .truncate()
                .when(name != member.name, |el| el.text_ellipsis_start())
                .child(name)
                .flex_1()
                .type_role(Role::Navigation)
                .text_color(if is_offline(member.status) {
                    colors.secondary
                } else {
                    colors.body
                }),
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
        let Connected {
            client,
            session,
            saved_tokens,
        } = connected;
        let server_url =
            ripcord_client::server_origin(&session.server_url).expect("connected origin");
        let state = client.state();
        if !state.me.must_change_password {
            for notice in &state.me.reset_notices {
                window.push_notification(Notification::info(notice.clone()), cx);
            }
        }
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
        let thumbnails = cx.new(|cx| Thumbnails::new(&server_url, client.clone(), cx));
        let messages = cx.new(|cx| {
            MessageList::new(
                client.clone(),
                server_url.clone(),
                thumbnails.clone(),
                dir.clone(),
                store::show_avatars(&dir),
                cx,
            )
        });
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
            cx.observe_in(&voice, window, |this, voice, window, cx| {
                let voice = voice.read(cx);
                // Keep the pin while detached, but never carry it into a new watch.
                this.pin_focus
                    .retain(|&id, _| voice.watches.iter().any(|w| w.stage.entity_id() == id));
                this.pinned_video = this
                    .pinned_video
                    .filter(|id| this.pin_focus.contains_key(id));
                for watch in &voice.watches {
                    this.pin_focus
                        .entry(watch.stage.entity_id())
                        .or_insert_with(|| cx.focus_handle());
                }
                if this.stage_open && voice.channel_id.is_none() {
                    this.stage_open = false;
                    this.mark_read(window, cx);
                }
                cx.notify();
            }),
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
            session,
            saved_tokens,
            saving: None,
            save_failed: false,
            signing_out: false,
            status: client.status(),
            generation: client.generation(),
            client,
            server_url,
            sidebar_width: Panel::Channels.load(&dir),
            members_width: Panel::Members.load(&dir),
            settings_width: Panel::Settings.load(&dir),
            screen_changed: None,
            dir,
            direct_names: DirectNames::new(&state),
            state,
            selected: None,
            destination: None,
            navigation: 0,
            created_group: None,
            composer,
            composer_rows: Composer::MAX_ROWS,
            compact_composer: false,
            messages,
            thumbnails,
            draft: Draft::default(),
            parked: HashMap::new(),
            marking_read: false,
            last_direct_mark: None,
            typed_at: None,
            settings: None,
            avatar_source: None,
            inbox_open: true,
            show_all_directs: false,
            members_open: true,
            offline_open: true,
            voice,
            video_windows: Default::default(),
            pinned_video: None,
            reveal_video: Cell::new(None),
            grid_scroll: gpui::ScrollHandle::new(),
            thumbnail_scroll: gpui::ScrollHandle::new(),
            stage_scroll: gpui::ScrollHandle::new(),
            pin_focus: HashMap::new(),
            stage_open: false,
            current_password: password("Current password", window, cx),
            new_password: password("New password", window, cx),
            _watch,
            _events,
            _subscriptions,
        };
        // Also catch rotations between the first connection and subscribe().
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
        if let Some(original) = &self.avatar_source
            && !original.matches(&state)
        {
            self.avatar_source = None;
        }
        self.state = state;
        self.status = self.client.status();
        self.voice.update(cx, |voice, cx| voice.play_pending(cx));
        if let Status::Stopped(close) = &self.status {
            let reason = describe(&ripcord_client::Error::Closed(Some(close.clone())));
            self.end_session(Some(reason), cx);
            return;
        }
        self.save_rotation(cx);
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

    fn save_rotation(&mut self, cx: &mut Context<Self>) {
        if self.signing_out || self.save_failed || self.saving.is_some() {
            return;
        }
        let tokens = self.client.tokens();
        if tokens == self.saved_tokens {
            return;
        }
        let session = self.session.clone();
        let task = cx
            .background_executor()
            .spawn(async move { session.rotate(&tokens).map(|_| tokens) });
        self.saving = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.saving = None;
                match result {
                    Ok(tokens) => {
                        this.saved_tokens = tokens;
                        // A later rotation may have arrived while the vault was open.
                        this.save_rotation(cx);
                    }
                    Err(_) => this.save_failed = true,
                }
                cx.notify();
            });
        }));
    }

    fn end_session(&mut self, reason: Option<String>, cx: &mut Context<Self>) {
        if self.signing_out {
            return;
        }
        self.signing_out = true;
        self.dismiss_settings(cx);
        self.client.stop_diagnostics();
        self.messages
            .update(cx, |messages, _| messages.close_media());
        if let Some(saving) = self.saving.take() {
            // An in-flight write must not resurrect a session after deletion.
            cx.spawn(async move |this, cx| {
                saving.await;
                let _ = this.update(cx, |_, cx| cx.emit(SignedOut(reason)));
            })
            .detach();
        } else {
            cx.emit(SignedOut(reason));
        }
    }

    /// Readable text and joinable voice channels, uncategorised first, then
    /// each category by position. Settings still uses all visible channels.
    pub fn ordered_channels(&self) -> Vec<&ripcord_client::protocol::Channel> {
        let mut categories: Vec<_> = self.state.categories.values().collect();
        categories.sort_by_key(|c| (c.position, c.id));
        let rank = |category_id: Option<i64>| {
            category_id
                .and_then(|id| categories.iter().position(|c| c.id == id))
                .map_or(0, |ix| ix + 1)
        };
        let mut channels: Vec<_> = self
            .state
            .channels
            .values()
            .filter(|c| {
                c.kind == ChannelKind::Text
                    || (c.kind == ChannelKind::Voice
                        && self
                            .state
                            .has_channel_permission(c.id, Permission::JoinVoiceChannels))
            })
            .collect();
        channels.sort_by_key(|c| (rank(c.category_id), c.position, c.id));
        channels
    }

    pub fn select(&mut self, channel_id: Option<i64>, window: &mut Window, cx: &mut Context<Self>) {
        let destination = channel_id.map(|id| self.destination_for(id));
        self.dismiss_settings(cx);
        self.stage_open = false;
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
            if destination.is_some() {
                use ripcord_client::diagnostics::{Reason, Stage};
                let op = if channel_id.is_some_and(|id| id > 0) {
                    "channel.open"
                } else {
                    "direct.open"
                };
                self.client
                    .action(op, channel_id)
                    .stage(Stage::Apply, Reason::Ok);
            }
            let mut old = std::mem::take(&mut self.draft);
            if let Some(key) = self.destination.filter(|d| d.available(&self.state)) {
                let content = self.composer.read(cx).input.read(cx).content();
                if !content.text().is_empty() || old.sending || old.has_uploads() {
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
    /// active and neither settings nor the stage covers the conversation.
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
            || self.stage_open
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
        let placeholder = self.composer_placeholder(can_send, participants.is_some());
        self.composer.update(cx, |composer, cx| {
            composer.set_state(self.state.clone(), participants, names, cx);
            composer.set_placeholder(placeholder, window, cx);
            composer.set_disabled(!can_send, cx);
        });
    }

    fn composer_placeholder(&self, can_send: bool, is_direct: bool) -> String {
        if self.compact_composer && can_send {
            "Message".into()
        } else if let Some(target) = self.destination.filter(|_| is_direct) {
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
        }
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
        let file = path.clone();
        let upload = net::spawn(cx, async move { upload_file(&client, file).await });
        cx.spawn_in(window, async move |this, cx| {
            let upload = upload.await;
            this.update(cx, |this, cx| {
                let Some(draft) = this.draft_mut(destination, serial) else {
                    return;
                };
                draft.uploading -= 1;
                match upload {
                    Ok(file) => draft.pending.push(file),
                    Err(message) => {
                        // Failures precede the pending files, even if the user
                        // has scrolled to the bottom of the attachment list.
                        draft.upload_scroll.scroll_to_item(draft.failed.len());
                        draft.failed.push((path, message));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_settings(cx);
        self.navigation += 1;
        self.created_group = None;
        let client = self.client.clone();
        let state = self.state.clone();
        let origin = self.server_url.clone();
        let chat = cx.entity().downgrade();
        self.settings =
            Some(cx.new(|cx| SettingsView::new(client, origin, state, chat, window, cx)));
        self.screen_changed = Some(cx.background_executor().now());
        cx.notify();
    }

    fn dismiss_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings.take().is_some() {
            self.voice.update(cx, |v, cx| v.set_mic_test(false, cx));
        }
    }

    pub fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_settings(cx);
        self.screen_changed = Some(cx.background_executor().now());
        self.mark_read(window, cx);
        cx.notify();
    }

    /// Revokes the refresh token and forgets the session.
    pub fn sign_out(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let auth = Auth::new(&self.server_url);
        // Leaves voice first: logout could close the socket before
        // voice.leave reaches the server, leaving a ghost seat for 60 s.
        let left = self.voice.update(cx, |voice, cx| voice.leave(cx));
        drop(net::spawn(cx, async move {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(1), left).await;
            let refresh_token = client.tokens().refresh_token;
            drop(client);
            auth.logout(&refresh_token).await
        }));
        self.end_session(None, cx);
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
        row: ActiveMember,
        active: Entity<Cell<Option<ActiveMember>>>,
        trigger: Button,
        client: gpui::Bounds<gpui::Pixels>,
        cx: &Context<Self>,
    ) -> Popover {
        let id = row.id;
        let chat = cx.entity().downgrade();
        Popover::new(("profile", id as u64))
            .anchor(gpui::Anchor::RightCenter)
            .boundary(client)
            .offset(crate::ui_px(18., cx))
            .trigger(trigger)
            .p_0()
            .rounded(radius::PANEL)
            .content(move |_, _, cx| {
                active.read(cx).set(Some(row));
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
                        widgets::button("close-profile")
                            .ghost()
                            .small()
                            .rounded(crate::ui_px(14., cx))
                            .size(crate::ui(28.))
                            .absolute()
                            .top(space::SM)
                            .right(space::SM)
                            .bg(palette(cx).navigation.opacity(0.8))
                            .text_color(palette(cx).heading)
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
                        let message = widgets::button("profile-message")
                            .primary()
                            .flex_1()
                            .debug_selector(|| "profile-message".into())
                            .icon(IconName::MessageSquare)
                            .label("Message")
                            .when(!this.state.can_send_direct(id), widgets::disable)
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
                        let toggle = widgets::button("profile-block")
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
                        el.child(
                            h_flex()
                                .px(space::LG)
                                .pb(space::LG)
                                .gap(space::SM)
                                .child(message)
                                .child(toggle),
                        )
                    })
                    .when(is_me || this.can_manage(member), |el| {
                        el.child(
                            widgets::button("profile-action")
                                .small()
                                .outline()
                                .h(crate::ui(30.))
                                .absolute()
                                .top(crate::ui(94.))
                                .right(space::LG)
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
                        .h_auto()
                        .overflow_y_scrollbar()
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
                .placeholder("Temporary password (8–128 characters)")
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
        let colors = palette(cx);
        let Some(member) = self.state.members.get(&user_id) else {
            return div()
                .type_role(Role::Label)
                .text_color(colors.secondary)
                .child("This user no longer exists.")
                .into_any_element();
        };
        let state = &self.state;
        let mut roles: Vec<_> = state.roles.values().collect();
        roles.sort_by_key(|r| r.id);
        if !self.can_manage(member) {
            return div()
                .type_role(Role::Label)
                .text_color(colors.secondary)
                .child("You can no longer manage this member.")
                .into_any_element();
        }

        let action = |id: &'static str, label: &'static str, danger: bool, run: Action| {
            let chat = chat.clone();
            let reason = reason.clone();
            let new_password = new_password.clone();
            widgets::button(id)
                .label(label)
                .debug_selector(move || format!("moderate-{id}"))
                .when(danger, |b| b.danger())
                .when(!danger, |b| b.outline())
                .on_click(move |_, window, cx| {
                    let reason =
                        Some(reason.read(cx).value().trim().to_string()).filter(|r| !r.is_empty());
                    let password = new_password.read(cx).value().to_string();
                    if matches!(run, Action::ResetPassword) {
                        new_password.update(cx, |i, cx| i.set_value("", window, cx));
                    }
                    chat.update(cx, |this, cx| match run {
                        Action::Kick | Action::Unban => {
                            this.moderate(user_id, run, reason, Default::default(), window, cx)
                        }
                        _ => this.confirm_moderation(user_id, run, reason, password, window, cx),
                    })
                    .ok();
                })
        };

        let section = |title: &'static str| {
            div()
                .border_t_1()
                .border_color(colors.rule)
                .pt(space::MD)
                .type_role(Role::Section)
                .text_color(colors.heading)
                .child(title)
        };
        v_flex()
            .gap(space::MD)
            .child(profile_header(member, &self.server_url, cx).pr(space::XL))
            .child(
                h_flex()
                    .justify_between()
                    .border_t_1()
                    .border_color(colors.rule)
                    .pt(space::MD)
                    .child(
                        div()
                            .type_role(Role::Section)
                            .text_color(colors.heading)
                            .child("Roles"),
                    )
                    .child(
                        div()
                            .type_role(Role::Caption)
                            .text_color(colors.secondary)
                            .child("Applies immediately"),
                    ),
            )
            .child(
                h_flex().flex_wrap().gap(space::MD).children(
                    roles
                        .iter()
                        .filter(|r| member.role_ids.contains(&r.id) || can_grant(state, r))
                        .map(|role| {
                            let has = member.role_ids.contains(&role.id);
                            let chat = chat.clone();
                            let role_id = role.id;
                            widgets::checkbox(("role", role.id as u64))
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
                    .gap(space::SM)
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
                    div()
                        .border_t_1()
                        .border_color(colors.rule)
                        .pt(space::XS)
                        .child(
                            widgets::button("owner-actions")
                                .ghost()
                                .w_full()
                                .aria_expanded(open)
                                .debug_selector(|| "owner-actions".into())
                                .accessibility_label("Account access")
                                .child(
                                    h_flex()
                                        .w_full()
                                        .gap(space::SM)
                                        .type_role(Role::Section)
                                        .text_color(colors.heading)
                                        .child(
                                            div().text_color(colors.accent).child(IconName::Lock),
                                        )
                                        .child(div().flex_1().child("Account access"))
                                        .child(
                                            div()
                                                .type_role(Role::Caption)
                                                .text_color(colors.secondary)
                                                .child("Owner only"),
                                        )
                                        .child(widgets::chevron(open)),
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
                            .gap(space::SM)
                            .child(
                                div()
                                    .debug_selector(|| "temporary-password".into())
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
        let (title, detail, confirm) = match action {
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
        let ban_reason = reason
            .as_ref()
            .filter(|_| matches!(action, Action::Ban))
            .map(|text| format!("Reason: {text}"));
        let reset = matches!(action, Action::ResetPassword | Action::ResetTotp);
        let owner_password = cx.new(|cx| InputState::new(window, cx).masked(true));
        let owner_code = cx.new(|cx| InputState::new(window, cx).masked(true));
        let chat = cx.entity().downgrade();
        let password = owner_password.clone();
        let code = owner_code.clone();
        crate::app::confirm(
            window,
            cx,
            "confirm-moderation",
            confirm,
            "Cancel",
            move |dialog, cx| {
                dialog
                    .title(title.clone())
                    .description(detail.clone())
                    .when_some(ban_reason.as_ref(), |body, reason| {
                        body.child(
                            div()
                                .type_role(Role::Label)
                                .text_color(palette(cx).body)
                                .child(reason.clone()),
                        )
                    })
                    .when(reset, |body| {
                        body.child(
                            widgets::field("Your password", &owner_password)
                                .key_context("ConfirmBody"),
                        )
                        .child(
                            widgets::field(
                                "Your authenticator or recovery code (if 2FA is on)",
                                &owner_code,
                            )
                            .key_context("ConfirmBody"),
                        )
                    })
            },
            move |window, cx| {
                chat.update(cx, |this, cx| {
                    this.moderate(
                        user_id,
                        action,
                        reason.clone(),
                        ResetCredentials {
                            new_password: new_password.clone(),
                            owner_password: password.read(cx).value().to_string(),
                            owner_code: code.read(cx).value().trim().into(),
                        },
                        window,
                        cx,
                    )
                })
                .ok();
            },
        );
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
        credentials: ResetCredentials,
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
        let target = OwnerResetParams {
            user_id,
            owner_password: credentials.owner_password,
            owner_code: credentials.owner_code,
        };
        let client = self.client.clone();
        match action {
            Action::Kick => call::<KickUser, _>(&client, moderate, window, cx, done("Kicked")),
            Action::Ban => call::<BanUser, _>(&client, moderate, window, cx, done("Banned")),
            Action::Unban => call::<UnbanUser, _>(&client, user, window, cx, done("Unbanned")),
            Action::ResetPassword => call::<ResetUserPassword, _>(
                &client,
                ResetPasswordParams {
                    target,
                    new_password: credentials.new_password,
                },
                window,
                cx,
                done("Password reset. They must change it at next sign-in."),
            ),
            Action::ResetTotp => {
                call::<ResetUserTotp, _>(&client, target, window, cx, done("2FA turned off"))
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
        let colors = palette(cx);
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        let channels = self.ordered_channels();
        if self.state.supports_directs {
            rows.extend(self.render_inbox(cx));
            // Uncategorised channels have no heading to separate them from the inbox.
            if channels.first().is_some_and(|c| c.category_id.is_none()) {
                rows.push(
                    div()
                        .flex_none()
                        .my(space::XS)
                        .h(px(1.))
                        .bg(colors.rule)
                        .into_any_element(),
                );
            }
        }
        if channels.is_empty() {
            rows.push(
                div()
                    .flex_none()
                    .px(space::SM)
                    .py(space::MD)
                    .type_role(Role::Caption)
                    .text_color(colors.secondary)
                    .child(gpui::text!(
                        "No channels available. Ask a server admin for access."
                    ))
                    .into_any_element(),
            );
        }
        let mut category = None;
        for channel in channels {
            if channel.category_id != category {
                category = channel.category_id;
                if let Some(c) = category.and_then(|id| self.state.categories.get(&id)) {
                    let id = c.id;
                    rows.push(
                        navigation_heading(cx)
                            .id(("category", id as u64))
                            .debug_selector(move || format!("category-{id}"))
                            .flex_none()
                            .role(gpui::Role::Heading)
                            .aria_label(SharedString::from(c.name.clone()))
                            .pt(space::LG)
                            .pb(space::XS)
                            .px(space::SM)
                            .child(c.name.clone())
                            .into_any_element(),
                    );
                }
            }
            let id = channel.id;
            let text = channel.kind == ChannelKind::Text;
            let in_room = !text && self.voice.read(cx).channel_id == Some(id);
            let selected = if self.stage_open {
                in_room
            } else {
                self.selected == Some(id)
            };
            let seats = if text {
                Vec::new()
            } else {
                self.state.voice_members(id)
            };
            let unread = self
                .state
                .read_states
                .get(&id)
                .map_or(0, |r| r.unread_count);
            rows.push(
                channel_row(channel, selected, unread, in_room, cx)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_channel(id, text, window, cx)
                    }))
                    .when(!seats.is_empty() && !selected, |el| {
                        el.child(
                            div()
                                .type_role(Role::Timestamp)
                                .when(in_room, |el| el.text_color(colors.online))
                                .child(seats.len().to_string()),
                        )
                    })
                    .into_any_element(),
            );
            if !seats.is_empty() {
                let mut seats = seats;
                seats.sort_by_key(|seat| self.member_name(seat.user_id).to_lowercase());
                rows.push(
                    v_flex()
                        .flex_none()
                        .py(space::XS)
                        .gap(ui(6.))
                        .children(
                            seats
                                .into_iter()
                                .map(|seat| self.render_voice_member(seat, cx)),
                        )
                        .into_any_element(),
                );
            }
        }
        v_flex()
            .id("channels")
            .role(gpui::Role::List)
            .aria_label("Channels")
            .flex_1()
            .min_w_0()
            .overflow_y_scrollbar()
            .p(space::SM)
            .pr(space::LG)
            .gap(ui(2.))
            .children(rows)
    }

    /// Returning to the current call opens its stage without rejoining.
    fn open_channel(&mut self, id: i64, text: bool, window: &mut Window, cx: &mut Context<Self>) {
        if text {
            self.select(Some(id), window, cx)
        } else {
            self.voice
                .update(cx, |voice, cx| voice.join(id, window, cx));
            if self.voice.read(cx).channel_id == Some(id) {
                self.show_call(window, cx);
            }
        }
    }

    fn show_call(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stage_open = true;
        window.blur(cx);
        cx.notify();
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
        let colors = palette(cx);
        let user_id = seat.user_id;
        let name = self.member_name(user_id);
        let voice = self.voice.read(cx);
        let state = seat.state;
        let muted_for_you = voice.output.read(cx).voice_muted(user_id);
        // A muted seat wins over a speaking level that has not decayed yet.
        let speaking = !state.mic_muted && !state.sound_muted && voice.speaking(user_id);
        let mut flags = Vec::new();
        if muted_for_you {
            flags.push("Muted for you");
        }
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
        let member = self.state.members.get(&user_id);
        h_flex()
            .id(("voice-member", user_id as u64))
            .debug_selector(move || format!("voice-member-{user_id}"))
            .role(gpui::Role::ListItem)
            .aria_label(SharedString::from(label))
            .flex_none()
            .h(ui(26.))
            .pl(ui(32.))
            .pr(space::SM)
            .gap(ui(6.))
            .type_role(Role::Label)
            .text_color(colors.secondary)
            .child(
                div()
                    .flex_none()
                    .rounded_full()
                    .p(ui(1.))
                    .border(ui(2.))
                    .border_color(if speaking {
                        colors.online
                    } else {
                        colors.navigation
                    })
                    .child(member_avatar(member, &name, user_id, &self.server_url, 20.)),
            )
            .child(
                div()
                    .ml(ui(2.))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(speaking, |el| {
                        el.text_color(colors.heading)
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .child(name),
            )
            .when(state.sound_muted || state.mic_muted, |el| {
                el.child(
                    Icon::new(if state.sound_muted {
                        IconName::HeadphoneOff
                    } else {
                        IconName::MicOff
                    })
                    .size(ui(14.)),
                )
            })
            .when(muted_for_you, |el| {
                el.child(
                    div()
                        .id("local-mute")
                        .flex_none()
                        .tooltip(|window, cx| Tooltip::new("Muted for you").build(window, cx))
                        .child(
                            Icon::new(IconName::VolumeX)
                                .size(ui(14.))
                                .text_color(colors.silenced),
                        ),
                )
            })
            .children(self.watch_actions(seat, false, cx))
    }

    fn mic_status(&self, cx: &gpui::App) -> Option<(&'static str, Hsla)> {
        let colors = palette(cx);
        let voice = self.voice.read(cx);
        if voice.deafened {
            Some(("Deafened", colors.silenced))
        } else if !voice.read(|s| s.allowed.mic).unwrap_or_default() {
            Some(("Listen only", colors.secondary))
        } else if voice.mic_muted && voice.transmitting() {
            Some(("Live · key held", colors.online))
        } else if !voice.mic_muted && !voice.transmitting() {
            Some(("Muted · key held", colors.silenced))
        } else {
            None
        }
    }

    pub(crate) fn voice_status(&self, id: i64, compact: bool, cx: &gpui::App) -> gpui::Div {
        let colors = palette(cx);
        let channel = self.state.channels.get(&id).map_or("Voice", |c| &c.name);
        let (state, state_color) = if self.reconnecting_voice(cx) {
            ("Reconnecting…", colors.accent)
        } else if self.voice.read(cx).session.is_none() {
            ("Connecting…", colors.secondary)
        } else if compact && let Some(status) = self.mic_status(cx) {
            status
        } else {
            ("Connected", colors.online)
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .type_role(Role::Label)
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(state_color)
                    .child(state),
            )
            .child(
                div()
                    .type_role(Role::Timestamp)
                    .truncate()
                    .text_color(colors.secondary)
                    .child(channel.to_owned()),
            )
    }

    /// Settings shares the call and account controls without a link to itself.
    pub(crate) fn account_panel(
        &self,
        chat: &Entity<Self>,
        settings: Option<Button>,
        window: &Window,
        cx: &gpui::App,
    ) -> impl IntoElement {
        let colors = palette(cx);
        let buttons = self.call_buttons(None, window, cx);
        let voice = self.voice.read(cx);
        let me = self.state.my_member();
        let name = me.map_or(&self.state.me.identity, |m| &m.name);
        let presence = me.map_or(PresenceStatus::Online, |m| m.status);
        let (status, color) = if voice.session.is_none() {
            (presence_label(presence), colors.secondary)
        } else {
            self.mic_status(cx)
                .unwrap_or(("In voice", colors.secondary))
        };
        v_flex()
            .flex_none()
            .m(space::SM)
            .mb(space::MD)
            .rounded(radius::CONTROL)
            .bg(colors.raised)
            .when_some(voice.channel_id, |panel, id| {
                let status = self.voice_status(id, false, cx);
                let status =
                    if settings.is_some() && !self.stage_open {
                        widgets::button("open-call")
                            .ghost()
                            .p_0()
                            .flex_1()
                            .min_w_0()
                            .h(ui(36.))
                            .debug_selector(|| "open-call".into())
                            .accessibility_label("Open call")
                            .tooltip("Open call")
                            .child(status)
                            .on_click(window.listener_for(chat, |this, _, window, cx| {
                                this.show_call(window, cx)
                            }))
                            .into_any_element()
                    } else {
                        status.into_any_element()
                    };
                panel.child(
                    v_flex()
                        .id("voice-panel")
                        .debug_selector(|| "voice-panel".into())
                        .role(gpui::Role::Group)
                        .aria_label("Voice")
                        .p(ui(10.))
                        .gap(ui(10.))
                        .border_b_1()
                        .border_color(colors.rule)
                        .child(
                            h_flex()
                                .gap(ui(6.))
                                .child(buttons.share)
                                .child(buttons.camera),
                        )
                        .child(
                            h_flex()
                                .child(status)
                                .child(self.connection_details(chat, cx))
                                .child(self.audio_mixer(id, None, cx))
                                .child(HoverButton("leave", buttons.leave)),
                        ),
                )
            })
            .child(
                h_flex()
                    .debug_selector(|| "account-panel".into())
                    .flex_none()
                    .h(size::COMPOSER)
                    .px(space::SM)
                    .child(presence_avatar(
                        member_avatar(me, name, self.state.me.id, &self.server_url, 32.),
                        presence,
                        Some(colors.raised),
                        cx,
                    ))
                    .child(
                        v_flex()
                            .ml(space::SM)
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .type_role(Role::Label)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(colors.heading)
                                    .truncate()
                                    .child(name.to_owned()),
                            )
                            .child(
                                div()
                                    .type_role(Role::Timestamp)
                                    .truncate()
                                    .text_color(color)
                                    .child(status),
                            ),
                    )
                    .child(HoverButton("mic", buttons.mic))
                    .child(HoverButton("sound", buttons.sound))
                    .when_some(settings, |row, button| {
                        let row = row.child(HoverButton("settings", button));
                        #[cfg(any(windows, test))]
                        let row = row.children(crate::app::updates::icon(Some(&self.voice), cx));
                        row
                    }),
            )
    }

    /// Watched videos follow you to chat. The larger self-views stay on the stage.
    fn render_media(&self, width: gpui::Pixels, cx: &Context<Self>) -> Vec<gpui::AnyElement> {
        let voice = self.voice.read(cx);
        let colors = palette(cx);
        let call = voice
            .channel_id
            .and_then(|id| self.state.channels.get(&id))
            .map_or_else(|| "the call".to_owned(), |c| c.name.clone());
        let mut parts = Vec::new();
        let mut watches: Vec<_> = self.inline_watches(cx).collect();
        if watches.is_empty() {
            return parts;
        }
        if self.stage_open
            && let Some(view) = self.outgoing_thumbnails(width, cx)
        {
            parts.push(view.into_any_element());
        }
        let pinned = watches
            .iter()
            .position(|w| Some(w.stage.entity_id()) == self.pinned_video)
            .filter(|_| watches.len() > 1)
            .map(|i| watches.remove(i));
        // Stack the other videos when a side column would crowd the pin.
        let rail = pinned.is_some() && width >= logical(ui(768.));
        let stacked = pinned.is_some() && !rail;
        let has_self_view = !parts.is_empty();
        let scroll_stack = stacked && (!self.stage_open || has_self_view);
        let fixed_pin = stacked && !scroll_stack;
        let tile_width = if stacked { ui(216.) } else { ui(264.) };
        let grid_width = if rail { logical(tile_width) } else { width };
        let columns = ((watches.len() as f32).sqrt().ceil() as usize)
            .min((grid_width / logical(tile_width)) as usize)
            .max(1);
        let rows = watches.len().div_ceil(columns);
        let compact = grid_width / (columns as f32) < logical(ui(440.));
        let scroll = if pinned.is_some() {
            &self.thumbnail_scroll
        } else {
            // The grid can change column count while a video is pinned.
            if let Some(id) = self.reveal_video.take()
                && let Some(index) = watches.iter().position(|w| w.stage.entity_id() == id)
            {
                self.grid_scroll.scroll_to_item(index / columns);
            }
            &self.grid_scroll
        };
        let grid = v_flex()
            .id(if pinned.is_some() {
                "other-videos"
            } else {
                "video-grid"
            })
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(scroll)
            .gap(space::XS)
            .when(pinned.is_none(), |el| el.flex_1())
            .when(rail, |el| el.flex_none().w(tile_width))
            .when(stacked, |el| {
                el.flex_shrink(1.)
                    .h(ui(144. * rows as f32))
                    .max_h(gpui::relative(if rows == 1 { 0.38 } else { 0.58 }))
            })
            .when(scroll_stack, |el| el.min_h(ui(96.)))
            .children(watches.chunks(columns).map(|row| {
                h_flex()
                    .w_full()
                    .flex_1()
                    .min_h(if fixed_pin && rows == 1 {
                        ui(0.)
                    } else if pinned.is_some() {
                        ui(96.)
                    } else {
                        ui(120.)
                    })
                    .when(rail, |el| el.max_h(ui(240.)))
                    .gap(space::XS)
                    .children(
                        row.iter()
                            .map(|watch| self.video_tile(watch, compact, &call, cx)),
                    )
            }));
        parts.push(
            v_flex()
                .id("stage")
                .debug_selector(|| "watched-video".into())
                .role(gpui::Role::Group)
                .aria_label(format!("Videos in {call}"))
                .flex_1()
                // In chat, make room for a second thumbnail row above the messages.
                .flex_grow(if stacked && rows > 1 { 3.5 } else { 1.6 })
                // A self-view and a pinned video must not push the call
                // controls or chat composer out of a short, zoomed window.
                .min_h(if has_self_view {
                    ui(0.)
                } else if stacked && self.stage_open {
                    ui(176.)
                } else {
                    ui(120.)
                })
                .when(scroll_stack, |el| {
                    el.overflow_y_scroll().track_scroll(&self.stage_scroll)
                })
                .bg(colors.stage)
                .gap(space::XS)
                .border_b_1()
                .border_color(colors.rule)
                .when(rail, |el| el.flex_row())
                .when_some(pinned, |el, watch| {
                    el.child(
                        self.video_tile(watch, width < logical(ui(440.)), &call, cx)
                            // Split the available stage after the caption and controls.
                            .when(fixed_pin, |tile| tile.min_h(gpui::relative(0.5)))
                            .when(scroll_stack, |tile| tile.min_h(ui(120.))),
                    )
                })
                .child(grid)
                .child(Scrollbar::vertical(scroll))
                .into_any_element(),
        );
        if scroll_stack {
            // Leave the right edge exclusively for the thumbnail grid.
            parts.push(
                Scrollbar::vertical(&self.stage_scroll)
                    .placement(ScrollbarPlacement::BottomLeft)
                    .into_any_element(),
            );
        }
        parts
    }

    fn video_tile(
        &self,
        watch: &crate::voice::Watch,
        compact: bool,
        call: &str,
        cx: &Context<Self>,
    ) -> impl IntoElement + gpui::Styled {
        let colors = palette(cx);
        let user = watch.user;
        let source = watch.source;
        let stage_id = watch.stage.entity_id();
        let camera = source == TrackSource::Camera;
        let what = if camera { "camera" } else { "screen" };
        let pinned = self.pinned_video == Some(stage_id);
        let pin = if pinned { "Unpin" } else { "Pin" };
        let name = self.member_name(user);
        let title = format!("{name}’s {what}");
        let subtitle = match (compact, camera) {
            (true, true) => "Camera",
            (true, false) => "Screen",
            _ => call,
        };
        let stream_muted = !camera && self.voice.read(cx).output.read(cx).stream_muted(user);
        v_flex()
            .id((what, user as u64))
            .debug_selector(move || format!("video-{what}-{user}"))
            .role(gpui::Role::Group)
            .aria_label(format!("Watching {title}"))
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .overflow_hidden()
            .child(
                h_flex()
                    .flex_none()
                    .px(space::SM)
                    .py(space::SM)
                    .gap(space::XS)
                    .bg(colors.chat)
                    .when(!compact, |el| {
                        el.child(
                            Icon::new(if camera {
                                IconName::Video
                            } else {
                                IconName::Monitor
                            })
                            .size(ui(18.))
                            .mr(space::SM)
                            .text_color(colors.secondary),
                        )
                    })
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .type_role(Role::Label)
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(if compact { name } else { title.clone() }),
                            )
                            .when(stream_muted, |el| {
                                el.child(
                                    h_flex()
                                        .id("stream-muted")
                                        .role(gpui::Role::Status)
                                        .aria_label("Stream muted for you")
                                        .tooltip(|window, cx| {
                                            Tooltip::new("Stream muted for you").build(window, cx)
                                        })
                                        .type_role(Role::Timestamp)
                                        .gap(space::XS)
                                        .text_color(colors.silenced)
                                        .child(Icon::new(IconName::VolumeX).size(ui(14.)))
                                        .child(div().truncate().child(if compact {
                                            "Muted"
                                        } else {
                                            "Stream muted for you"
                                        })),
                                )
                            })
                            .when(!stream_muted, |el| {
                                el.child(
                                    div()
                                        .type_role(Role::Timestamp)
                                        .truncate()
                                        .text_color(colors.secondary)
                                        .child(subtitle.to_owned()),
                                )
                            }),
                    )
                    .child(
                        video::fps_button(&watch.stage, &title, cx)
                            .debug_selector(move || format!("stage-fps-{what}-{user}")),
                    )
                    .child(
                        widgets::pin_button("pin-video", format!("{pin} {title}"), pinned)
                            .debug_selector(move || format!("pin-{what}-{user}"))
                            .when_some(self.pin_focus.get(&stage_id), |b, focus| {
                                b.track_focus(focus)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.pinned_video = (!pinned).then_some(stage_id);
                                this.reveal_video.set(pinned.then_some(stage_id));
                                this.stage_scroll.set_offset(Default::default());
                                cx.notify();
                            })),
                    )
                    .child(
                        widgets::icon_button(
                            "pop-out",
                            IconName::PictureInPicture2,
                            format!("Pop out {title}"),
                        )
                        .debug_selector(move || format!("pop-out-{what}-{user}"))
                        .tooltip("Pop out")
                        .on_click(cx.listener(move |_, _, window, cx| {
                            Self::open_video(stage_id, false, window, cx)
                        })),
                    )
                    .child(
                        widgets::icon_button(
                            "fullscreen",
                            IconName::Maximize,
                            format!("Fullscreen {title}"),
                        )
                        .debug_selector(move || format!("fullscreen-{what}-{user}"))
                        .tooltip("Fullscreen")
                        .on_click(cx.listener(move |_, _, window, cx| {
                            Self::open_video(stage_id, true, window, cx)
                        })),
                    )
                    .child(
                        video::stop_button(&self.voice, user, source, &title)
                            .debug_selector(move || format!("stop-watching-{what}-{user}"))
                            .outline()
                            .when(compact, |b| b.icon(gpui_component::IconName::Close))
                            .when(!compact, |b| b.label("Stop watching")),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(watch.stage.clone()),
            )
    }

    fn render_members(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (gpui::Div, gpui::Stateful<gpui::Div>) {
        enum Row {
            Heading(&'static str, usize),
            Offline(usize),
            Member(i64),
        }

        let colors = palette(cx);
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
        members.sort_by_cached_key(|m| m.name.to_lowercase());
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
            .type_role(Role::Title)
            .text_color(colors.heading)
            .child(format!("Members · {count}"));
        // Keep only IDs here. Building a button, avatar and popover for every
        // offline member on every video frame crowds out input on large servers.
        let direct = participants.is_some();
        let mut rows = Vec::with_capacity(count + 3);
        let row = |m: &Member| Row::Member(m.id);
        rows.push(Row::Heading("Online", online.len()));
        rows.extend(online.into_iter().map(row));
        if !offline.is_empty() {
            rows.push(Row::Offline(offline.len()));
            if self.offline_open {
                rows.extend(offline.into_iter().map(row));
            }
        }
        if !banned.is_empty() {
            rows.push(Row::Heading("Banned", banned.len()));
            rows.extend(banned.into_iter().map(row));
        }

        let scroll = window
            .use_keyed_state("members-scroll", cx, |_, _| {
                gpui::UniformListScrollHandle::new()
            })
            .read(cx)
            .clone();
        // Keep the focused row or open profile mounted through reorders and
        // resizes. Ordinary wheel scrolling must still be free to move away.
        let active = window.use_keyed_state("active-member", cx, |_, _| {
            Cell::<Option<ActiveMember>>::default()
        });
        let height = crate::app::chat_height(window, cx);
        if let Some(previous) = active.read(cx).take()
            && let Some(index) = rows
                .iter()
                .position(|row| matches!(row, Row::Member(id) if *id == previous.id))
            && (index != previous.index || height < previous.height)
        {
            scroll.scroll_to_item(index, gpui::ScrollStrategy::Nearest);
        }
        let reveal = scroll.clone();
        let items = gpui::uniform_list(
            "member-rows",
            rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                // Tab only sees mounted controls. When keyboard focus reaches
                // an edge, reveal a neighbour and allow for the Banned heading.
                let mut row_focus = |key: gpui::ElementId, ix: usize, cx: &mut gpui::App| {
                    let state = window
                        .use_keyed_state(key, cx, |_, cx| (cx.focus_handle(), Cell::new(false)));
                    let (focus, was_focused) = state.read(cx);
                    let focused = focus.is_focused(window);
                    if !was_focused.replace(focused) && focused && window.last_input_was_keyboard()
                    {
                        let target = if ix - range.start < 2 {
                            ix.saturating_sub(2)
                        } else {
                            (ix + 2).min(rows.len() - 1)
                        };
                        reveal.scroll_to_item(target, gpui::ScrollStrategy::Nearest);
                        window.request_animation_frame();
                    }
                    (focus.clone(), focused)
                };
                range
                    .clone()
                    .map(|ix| {
                        let slot = v_flex().w_full().h(size::MEMBER_ROW + ui(2.)).justify_end();
                        match rows[ix] {
                            Row::Heading(label, n) => slot.child(
                                navigation_heading(cx)
                                    .px(space::SM)
                                    .py(space::XS)
                                    .child(format!("{label} · {n}")),
                            ),
                            Row::Offline(n) => slot.child(
                                widgets::section_toggle(
                                    "offline-toggle",
                                    format!("Offline · {n}"),
                                    this.offline_open,
                                    cx,
                                )
                                .track_focus(&row_focus("offline-focus".into(), ix, cx).0)
                                .xsmall()
                                .w_full()
                                .px(space::SM)
                                .accessibility_label(format!("Offline, {n}"))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.offline_open = !this.offline_open;
                                        cx.notify();
                                    },
                                )),
                            ),
                            Row::Member(id) => {
                                let member = &this.state.members[&id];
                                let name = if direct {
                                    this.direct_member_name(id)
                                } else {
                                    member.name.clone()
                                };
                                let mine = id == this.state.me.id;
                                let row = ActiveMember {
                                    id,
                                    index: ix,
                                    height,
                                };
                                let (focus, focused) =
                                    row_focus(("member-focus", id as u64).into(), ix, cx);
                                if focused {
                                    active.read(cx).set(Some(row));
                                }
                                let trigger = member_row(member, name, &this.server_url, cx)
                                    .track_focus(&focus)
                                    .debug_selector(move || {
                                        if mine {
                                            "my-member-row".into()
                                        } else {
                                            format!("member-{id}")
                                        }
                                    });
                                slot.child(this.profile_popover(
                                    row,
                                    active.clone(),
                                    trigger,
                                    client,
                                    cx,
                                ))
                            }
                        }
                    })
                    .collect()
            }),
        )
        .size_full()
        .pl(space::SM)
        .pr(space::LG)
        .track_scroll(&scroll);
        let list = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .image_cache(self.thumbnails.clone())
            .id("members")
            .role(gpui::Role::List)
            .aria_label(format!("Members, {count}"))
            .child(items)
            .child(Scrollbar::vertical(&scroll));
        (title, list)
    }

    fn render_main(
        &self,
        width: gpui::Pixels,
        use_rail: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let limit = Panel::Members.limit(width - CHAT_WIDTH);
        let members_width = self.members_width.min(limit);
        let rail_width = members_width * (cx.theme().font_size / px(16.));
        let slide = gpui_base::transition(
            "members-slide",
            if self.members_open { 1_f32 } else { 0. },
            gpui_base::Transition::new(std::time::Duration::from_millis(180)),
            window,
            cx,
        );
        let narrow = crate::app::split_chat_caption(window, cx);
        let compact = width < CHAT_WIDTH && crate::app::windows_frame(window, cx);
        let colors = palette(cx);
        let channel = self.selected.and_then(|id| self.state.channels.get(&id));
        let topic = channel.and_then(|c| {
            c.topic
                .as_deref()
                .map(str::trim)
                .filter(|topic| !topic.is_empty() && !topic.eq_ignore_ascii_case(c.name.trim()))
        });
        v_flex()
            .debug_selector(|| "conversation".into())
            .flex_1()
            .h_full()
            .min_w_0()
            .bg(colors.chat)
            .child(
                crate::app::main_header(window, cx)
                    .gap(space::MD)
                    .when(narrow, |el| el.px(space::SM).gap(space::XS))
                    .when_some(self.destination, |el, target| {
                        if let Some(channel) = channel {
                            el.child(
                                Icon::new(IconName::Hash)
                                    .size_5()
                                    .text_color(colors.secondary),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "channel-title".into())
                                    .min_w_0()
                                    .truncate()
                                    .type_role(Role::Title)
                                    .text_color(colors.heading)
                                    .child(channel.name.clone()),
                            )
                        } else {
                            el.child(self.direct_header(target, compact, narrow, cx).occlude())
                        }
                    })
                    .when_some(topic.filter(|_| !compact), |el, topic| {
                        el.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .type_role(Role::Label)
                                .text_color(colors.secondary)
                                .child(topic.to_owned()),
                        )
                    })
                    .when(self.status == Status::Reconnecting, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .type_role(Role::Section)
                                .text_color(colors.accent)
                                .child("Reconnecting…"),
                        )
                    })
                    .child(div().ml_auto().flex_none().occlude().child(HoverButton(
                        "members-toggle",
                        {
                            let button = widgets::button("show-members")
                                .flex_none()
                                .ghost()
                                .icon(IconName::Users)
                                .debug_selector(|| "members-button".into())
                                .text_color(colors.secondary);
                            if use_rail {
                                let open = self.members_open;
                                let label = if open { "Hide members" } else { "Show members" };
                                button
                                    .accessibility_label(label)
                                    .toggled(open)
                                    .when(open, |b| b.text_color(colors.heading))
                                    .tooltip(label)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.members_open = !this.members_open;
                                        cx.notify();
                                    }))
                            } else {
                                button
                                    .accessibility_label("Show members")
                                    .tooltip("Show members")
                                    .on_click(cx.listener(|_, _, window, cx| {
                                        let chat = cx.entity().downgrade();
                                        window.open_sheet(cx, move |sheet, window, cx| {
                                            let Some(view) = chat.upgrade() else {
                                                return sheet;
                                            };
                                            view.update(cx, |chat, cx| {
                                                let (title, list) = chat.render_members(window, cx);
                                                sheet
                                                    .when(
                                                        crate::app::split_chat_caption(window, cx),
                                                        |sheet| {
                                                            sheet.mt(crate::app::CAPTION_HEIGHT)
                                                        },
                                                    )
                                                    .title(title)
                                                    .size(ui(f32::from(chat.members_width)))
                                                    .p_0()
                                                    .bg(palette(cx).chat)
                                                    .child(list)
                                            })
                                        });
                                    }))
                            }
                        },
                    ))),
            )
            .child(
                h_flex()
                    .relative()
                    .overflow_hidden()
                    .flex_1()
                    .min_h_0()
                    // Reserve the final space once. Only the rail moves, so long
                    // messages and previews don't re-wrap on every frame.
                    .when(use_rail && self.members_open, |el| el.pr(rail_width))
                    .child(self.render_conversation(
                        if use_rail && self.members_open {
                            width - members_width
                        } else {
                            width
                        },
                        window,
                        cx,
                    ))
                    .when(use_rail && (self.members_open || slide > 0.), |el| {
                        let (_, list) = self.render_members(window, cx);
                        el.child(
                            v_flex()
                                .absolute()
                                .top_0()
                                .right(rail_width * (slide - 1.))
                                .occlude()
                                .bg(colors.chat)
                                .debug_selector(|| "members-rail".into())
                                .w(rail_width)
                                .h_full()
                                .border_l_1()
                                .border_color(colors.rule)
                                .child(list)
                                .when(self.members_open && limit > Panel::Members.min(), |el| {
                                    el.child(Panel::Members.handle(
                                        members_width,
                                        limit,
                                        cx.weak_entity(),
                                        cx,
                                    ))
                                }),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_conversation(
        &self,
        width: gpui::Pixels,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let colors = palette(cx);
        let media = self.render_media(width, cx);
        // Let a batch of attachments scroll before it hides the last message.
        let history = if media.is_empty() {
            MIN_HISTORY
        } else {
            ui(0.)
        };
        v_flex()
            .debug_selector(|| "chat-pane".into())
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .children(media)
            .child(match self.destination {
                Some(_) => div()
                    .flex_1()
                    .min_h(history)
                    .debug_selector(|| "chat-history".into())
                    .flex()
                    .child(self.messages.clone())
                    .into_any_element(),
                None => v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap(space::SM)
                    .child(
                        div()
                            .type_role(Role::Heading)
                            .text_color(colors.secondary)
                            .child(IconName::Lock),
                    )
                    .child(
                        div()
                            .type_role(Role::Title)
                            .text_color(colors.heading)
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
                                .type_role(Role::Label)
                                .text_color(colors.secondary)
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
    }

    fn failed_uploads(&self, cx: &Context<Self>) -> impl Iterator<Item = impl IntoElement> {
        let colors = palette(cx);
        self.draft
            .failed
            .iter()
            .enumerate()
            .map(move |(ix, (path, why))| {
                let name = path.file_name().map_or_else(
                    || path.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                h_flex()
                    .id(("upload-failed", ix))
                    .role(gpui::Role::Alert)
                    .flex_none()
                    .text_color(colors.body)
                    .gap(space::MD)
                    .pl(space::MD)
                    .pr(space::XS)
                    .py(space::XS)
                    .rounded(radius::CONTROL)
                    .border_1()
                    .border_color(colors.danger.opacity(0.5))
                    .bg(colors.danger.opacity(0.08))
                    .child(div().text_color(colors.danger).child(IconName::FileText))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().type_role(Role::Label).truncate().child(name.clone()))
                            .child(
                                div()
                                    .type_role(Role::Caption)
                                    .truncate()
                                    .text_color(colors.danger)
                                    .child(format!("Upload failed · {why}")),
                            ),
                    )
                    .child(
                        widgets::button(("retry-upload", ix))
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
                        widgets::icon_button(
                            ("dismiss-upload", ix),
                            gpui_component::IconName::Close,
                            format!("Dismiss {name}"),
                        )
                        .debug_selector(move || format!("dismiss-upload-{ix}"))
                        .tooltip("Dismiss")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if ix < this.draft.failed.len() {
                                this.draft.failed.remove(ix);
                            }
                            cx.notify();
                        })),
                    )
            })
    }

    fn render_feedback(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let colors = palette(cx);
        let reconnecting = self.status == Status::Reconnecting;
        let restriction = self.direct_restriction(cx);
        let error = self
            .draft
            .send_error
            .as_ref()
            .filter(|_| restriction.is_none());
        if error.is_none() && !reconnecting && restriction.is_none() {
            return None;
        }
        Some(
            v_flex()
                .mx(space::MD)
                .mb(space::SM)
                .gap(space::XS)
                .text_color(colors.body)
                .children(restriction)
                .when_some(error, |el, error| {
                    let MessageError::Retryable(error) = error else {
                        return el.child(crate::messages::unavailable_notice(cx));
                    };
                    let reason = div()
                        .flex_1()
                        .min_w_0()
                        .type_role(Role::Label)
                        .text_color(colors.danger)
                        .child(gpui::text!(format!("Send failed · {error}")));
                    let retry = widgets::button("retry-send")
                        .small()
                        .outline()
                        .label("Retry")
                        .debug_selector(|| "retry-send".into())
                        .when(reconnecting || !self.can_send(), widgets::disable)
                        .on_click(cx.listener(|this, _, window, cx| {
                            let content = this.composer.read(cx).wire(cx);
                            this.send(content, window, cx);
                        }));
                    el.child(
                        h_flex()
                            .id("send-failed")
                            .role(gpui::Role::Alert)
                            .gap(space::SM)
                            .child(reason)
                            .child(retry),
                    )
                })
                .when(reconnecting, |el| {
                    el.child(
                        div()
                            .id("reconnecting-draft")
                            .role(gpui::Role::Status)
                            .px(space::XS)
                            .type_role(Role::Caption)
                            .text_color(colors.secondary)
                            .child("Reconnecting\u{2026} Keep typing; send when you\u{2019}re back online."),
                    )
                }),
        )
    }

    fn render_composer(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let colors = palette(cx);
        let input = self.composer.read(cx).input.read(cx);
        let bar = crate::composer::ComposerBar {
            focused: input.focus_handle(cx).is_focused(window),
            has_attachments: !self.draft.pending.is_empty(),
            ready: !self.draft.sending
                && self.draft.uploading == 0
                && self.status == Status::Connected,
        };
        let attach = self
            .can_upload()
            .then(|| cx.listener(|this, _, window, cx| this.pick_files(window, cx)));
        let files = self.draft.pending.iter().enumerate().map(|(ix, file)| {
            h_flex()
                .id(("pending", ix))
                .w_full()
                .flex_none()
                .h(ui(40.))
                .gap(space::MD)
                .pl(space::MD)
                .pr(space::XS)
                .rounded(radius::CONTROL)
                .bg(colors.raised)
                .type_role(Role::Label)
                .text_color(colors.body)
                .child(widgets::file_details(
                    file.original_name.clone(),
                    file.size,
                    cx,
                ))
                .child(
                    widgets::icon_button(
                        ("remove-pending", ix),
                        gpui_component::IconName::Close,
                        format!("Remove {}", file.original_name),
                    )
                    .debug_selector(move || format!("remove-pending-{ix}"))
                    .size(ui(32.))
                    .tooltip("Remove attachment")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if ix < this.draft.pending.len() {
                            this.draft.pending.remove(ix);
                        }
                        cx.notify();
                    })),
                )
        });
        v_flex()
            // Uploads and their errors share the space above the input so
            // even a batch of failures can't push Send out of the window.
            .min_h_0()
            .mx(space::MD)
            .mb(space::MD)
            .gap(space::SM)
            .when(self.draft.has_uploads(), |el| {
                el.child(
                    v_flex()
                        .id("uploads")
                        .max_h(ui(136.))
                        .h_auto()
                        .overflow_y_scroll()
                        .track_scroll(&self.draft.upload_scroll)
                        // The overlay track takes 16 logical pixels even at 80% app zoom.
                        .when(self.draft.upload_scroll.max_offset().y > px(0.), |list| {
                            list.pr(px(16.))
                        })
                        .gap(space::XS)
                        .children(self.failed_uploads(cx))
                        .children(files)
                        .when(self.draft.uploading > 0, |el| {
                            el.child(
                                div()
                                    .id("upload-progress")
                                    .role(gpui::Role::Status)
                                    .px(space::MD)
                                    .type_role(Role::Caption)
                                    .text_color(colors.secondary)
                                    .child(format!("Uploading {}…", self.draft.uploading)),
                            )
                        }),
                )
                .child(Scrollbar::vertical(&self.draft.upload_scroll))
            })
            .child(bar.render(&self.composer, attach, cx))
    }

    fn render_must_change_password(&self, cx: &Context<Self>) -> impl IntoElement {
        let body = v_flex()
            .gap(space::LG)
            .children(reset_notices(&self.state.me.reset_notices, cx))
            .child(widgets::field("Current password", &self.current_password))
            .child(widgets::field(
                "New password (8–128 characters)",
                &self.new_password,
            ))
            .child(
                v_flex()
                    .gap(space::SM)
                    .child(
                        widgets::button("change-password")
                            .primary()
                            .label("Change password")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.change_password(window, cx)),
                            ),
                    )
                    .child(
                        widgets::button("sign-out")
                            .ghost()
                            .label("Sign out")
                            .on_click(cx.listener(|this, _, _, cx| this.sign_out(cx))),
                    ),
            );
        crate::connect::auth_screen(
            "Choose a new password".into(),
            Some("Replace your temporary password to continue.".into()),
            body,
            cx,
        )
    }
}

pub(crate) fn reset_notices(
    notices: &[String],
    cx: &gpui::App,
) -> impl Iterator<Item = impl IntoElement> {
    let color = palette(cx).body;
    notices.iter().enumerate().map(move |(index, notice)| {
        let notice = SharedString::from(notice.clone());
        div()
            .id(("reset-notice", index))
            .role(gpui::Role::Label)
            .aria_label(notice.clone())
            .type_role(Role::Label)
            .text_color(color)
            .child(notice)
    })
}

#[derive(Default)]
pub struct ResetCredentials {
    new_password: String,
    owner_password: String,
    owner_code: String,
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

impl Panel {
    pub(crate) fn min(self) -> gpui::Pixels {
        match self {
            Self::Channels | Self::Settings => px(220.),
            Self::Members => px(180.),
        }
    }

    pub(crate) fn limit(self, available: gpui::Pixels) -> gpui::Pixels {
        let max = match self {
            Self::Channels => px(420.),
            Self::Members | Self::Settings => px(360.),
        };
        available.floor().clamp(self.min(), max)
    }

    fn default_width(self) -> gpui::Pixels {
        logical(match self {
            Self::Channels | Self::Settings => size::CHANNELS,
            Self::Members => size::MEMBERS,
        })
    }

    fn file(self) -> &'static str {
        match self {
            Self::Channels => "sidebar-width",
            Self::Members => "members-width",
            Self::Settings => "settings-width",
        }
    }

    fn load(self, dir: &std::path::Path) -> gpui::Pixels {
        store::panel_width(dir, self.file())
            .map(|w| self.limit(px(w as f32)))
            .unwrap_or_else(|| self.default_width())
    }

    fn width(self, chat: &mut ChatView) -> &mut gpui::Pixels {
        match self {
            Self::Channels => &mut chat.sidebar_width,
            Self::Members => &mut chat.members_width,
            Self::Settings => &mut chat.settings_width,
        }
    }

    pub(crate) fn handle(
        self,
        width: gpui::Pixels,
        limit: gpui::Pixels,
        chat: WeakEntity<ChatView>,
        cx: &gpui::App,
    ) -> impl IntoElement {
        let label = match self {
            Self::Channels => "Resize channel sidebar",
            Self::Members => "Resize members",
            Self::Settings => "Resize settings sidebar",
        };
        let right = self == Self::Members;
        let zoom = cx.theme().font_size / px(16.);
        let step = logical(space::SM);
        let clamp = move |x: gpui::Pixels| x.clamp(self.min(), limit).round();
        let view = chat.clone();
        let adjust = move |delta: Option<gpui::Pixels>, cx: &mut gpui::App| {
            let x = delta.map_or_else(|| self.default_width(), |d| clamp(width + d));
            if delta.is_some() && x == width {
                return;
            }
            _ = view.update(cx, |this, cx| {
                *self.width(this) = x;
                store::save_panel_width(&this.dir, self.file(), f32::from(x) as u32);
                cx.notify();
            });
        };
        let adjust = std::rc::Rc::new(adjust);
        let drag_view = chat.clone();
        resize_handle(self.file(), gpui::Axis::Horizontal)
            .inside(if right {
                HandleEdge::Leading
            } else {
                HandleEdge::Trailing
            })
            .with_appearance(std::rc::Rc::new(|handle, _, cx| {
                let active = handle.state() != gpui_base::ResizeHandleState::Idle;
                Some(
                    div()
                        .flex_none()
                        .h_full()
                        .w(px(1.))
                        .when(active, |el| el.bg(palette(cx).accent))
                        .into_any_element(),
                )
            }))
            .role(gpui::Role::Splitter)
            .aria_label(label)
            .aria_description(
                "Use the left and right arrow keys to adjust the width, or double-click to reset",
            )
            .aria_orientation(gpui::Orientation::Vertical)
            .aria_numeric_value(f32::from(width) as f64)
            .aria_min_numeric_value(f32::from(self.min()) as f64)
            .aria_max_numeric_value(f32::from(limit) as f64)
            .aria_numeric_value_step(f32::from(step) as f64)
            .tab_index(0)
            .focus_visible(|el| el.bg(palette(cx).focus))
            .on_a11y_action(gpui::AccessibleAction::Increment, {
                let adjust = adjust.clone();
                move |_, _, cx| adjust(Some(step), cx)
            })
            .on_a11y_action(gpui::AccessibleAction::Decrement, {
                let adjust = adjust.clone();
                move |_, _, cx| adjust(Some(-step), cx)
            })
            .on_click({
                let adjust = adjust.clone();
                move |event, _, cx| {
                    if event.click_count() == 2 {
                        adjust(None, cx);
                    }
                }
            })
            .on_key_down(move |event, _, cx| {
                let delta = match event.keystroke.key.as_str() {
                    "left" => -step,
                    "right" => step,
                    _ => return,
                };
                adjust(Some(if right { -delta } else { delta }), cx);
                cx.stop_propagation();
            })
            .on_drag(self, move |_, _, _, cx| {
                let drag = cx.new(|_| gpui::Empty);
                let chat = chat.clone();
                // Save once on release, including drops outside the handle.
                cx.observe_release(&drag, move |_, cx| {
                    _ = chat.update(cx, |this, _| {
                        let width = *self.width(this);
                        store::save_panel_width(&this.dir, self.file(), f32::from(width) as u32);
                    });
                })
                .detach();
                drag
            })
            .on_drag_move(move |event: &gpui::DragMoveEvent<Self>, window, cx| {
                if *event.drag(cx) != self {
                    return;
                }
                let x = event.event.position.x;
                let distance = if right {
                    window.viewport_size().width - x
                } else {
                    x
                };
                _ = drag_view.update(cx, |this, cx| {
                    *self.width(this) = clamp(distance / zoom);
                    cx.notify();
                });
            })
    }
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.save_failed && !self.signing_out {
            return crate::connect::storage_prompt(
                "Ripcord couldn’t save your renewed sign-in. Unlock your device’s credential store and try again, or sign in again next time.",
                cx.listener(|this, _, _, cx| {
                    this.save_failed = false;
                    this.save_rotation(cx);
                    cx.notify();
                }),
                Some(cx.listener(|this, _, _, cx| {
                    this.session = store::Session::new(None, this.server_url.clone());
                    this.save_failed = false;
                    cx.notify();
                })),
                cx,
            )
            .into_any_element();
        }
        if self.state.me.must_change_password {
            return self.render_must_change_password(cx).into_any_element();
        }
        let progress = crate::theme::entrance(&mut self.screen_changed, 150, window, cx);
        let direction = if self.settings.is_some() { 1. } else { -1. };
        let theme = cx.theme();
        let layout = h_flex()
            .size_full()
            .relative()
            .left(ui(6. * direction * (1. - progress)))
            .opacity(0.5 + 0.5 * progress)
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
        let voice = self.voice.read(cx);
        let stage = voice.channel_id.filter(|_| self.stage_open);
        // Scroll long drafts inside the field, not behind Send. The split
        // Windows caption takes a physical row above the zoomed chat layout.
        let height = crate::app::chat_height(window, cx) / zoom;
        let uploads = self.draft.has_uploads();
        let reserve = if self.inline_watches(cx).next().is_some() {
            // Reserve space for video and, when present, attachments.
            if uploads { px(260.) } else { px(200.) }
        } else {
            // Include the bar's padding and margin, plus one file and its gap.
            let file = if uploads { ui(40.) + space::SM } else { ui(0.) };
            logical(size::HEADER + MIN_HISTORY + ui(32.) + file)
        };
        let rows = (((height - reserve) / px(22.)) as usize).clamp(1, Composer::MAX_ROWS);
        if self.composer_rows != rows {
            self.composer_rows = rows;
            let input = self.composer.read(cx).input.clone();
            input.update(cx, |input, cx| input.set_auto_grow(1, rows, cx));
        }
        let use_rail = stage.is_none()
            && self.pair_peer().is_none()
            && width >= Panel::Channels.min() + CHAT_WIDTH + Panel::Members.min();
        let reserve = if use_rail && self.members_open {
            Panel::Members.min()
        } else {
            px(0.)
        };
        let limit = Panel::Channels.limit(width - CHAT_WIDTH - reserve);
        let sidebar_width = self.sidebar_width.min(limit);
        let compact_composer = width - sidebar_width < px(300.);
        if self.compact_composer != compact_composer {
            self.compact_composer = compact_composer;
            let direct = self
                .destination
                .is_some_and(|d| self.participants(d).is_some());
            let placeholder = self.composer_placeholder(self.can_send(), direct);
            self.composer.update(cx, |composer, cx| {
                composer.set_placeholder(placeholder, window, cx)
            });
        }
        let server = &self.state.server;
        let logo = server.logo.as_ref().map(|logo| {
            img(format!("{}{}", self.server_url, logo.path()))
                .size(ui(28.))
                .flex_none()
                .rounded(radius::CONTROL)
                .object_fit(gpui::ObjectFit::Cover)
        });
        let colors = palette(cx);
        let settings = call::account_control(widgets::button("open-settings"), cx)
            .debug_selector(|| "open-settings".into())
            .icon(IconName::Settings)
            .accessibility_label("Settings")
            .tooltip("Settings")
            .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx)));
        let sidebar = v_flex()
            .relative()
            .w(sidebar_width * zoom)
            .flex_none()
            .h_full()
            .bg(colors.navigation)
            .border_r_1()
            .border_color(colors.rule)
            .child(
                h_flex()
                    .debug_selector(|| "server-header".into())
                    .when(crate::app::windows_frame(window, cx), |el| {
                        el.window_control_area(gpui::WindowControlArea::Drag)
                    })
                    .h(size::HEADER)
                    .flex_none()
                    .px(space::LG)
                    .border_b_1()
                    .border_color(colors.rule)
                    .child(crate::app::brand(&server.name, logo, cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.render_channels(cx)),
            )
            .child(self.account_panel(&cx.entity(), Some(settings), window, cx))
            .when(limit > Panel::Channels.min(), |el| {
                el.child(Panel::Channels.handle(sidebar_width, limit, cx.weak_entity(), cx))
            });

        layout
            .bg(colors.navigation)
            .child(sidebar)
            .child(if let Some(id) = stage {
                self.render_call(id, width - sidebar_width, window, cx)
                    .into_any_element()
            } else {
                self.render_main(width - sidebar_width, use_rail, window, cx)
            })
            .into_any_element()
    }
}
