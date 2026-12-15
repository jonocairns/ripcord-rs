//! Direct conversations share the channel timeline and composer, but not
//! the channel directory, roles, file delivery or voice navigation.

mod people;

use std::{collections::HashMap, sync::Arc};

use gpui::{
    AppContext as _, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::InputState,
    menu::{ContextMenuExt as _, PopupMenuItem},
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit_assets::IconName;
use jiff::{Timestamp, ZonedDateTime};
use ripcord_client::protocol::{
    ChannelKind, DirectSummary, Member, Permission, PresenceStatus,
    methods::{
        CreateGroup, CreateGroupParams, LeaveGroup, LeaveGroupParams, RenameGroup,
        RenameGroupParams,
    },
};

use super::{
    ChatView, Destination, call, member_avatar, presence_color, presence_label, unread_badge,
};
use people::Purpose;

const RECENT: usize = 6;

/// Only collisions need an override. Channels use the empty default.
#[derive(Clone, Default)]
pub(crate) struct DirectNames(Arc<HashMap<i64, String>>);

impl DirectNames {
    // Resolve before filtering so search, blocking and group membership never
    // change which suffix identifies a person.
    pub(crate) fn new(state: &ripcord_client::State) -> Self {
        let mut seen = HashMap::new();
        let mut labels = HashMap::new();
        for member in state.members.values() {
            if let Some(other) = seen.insert(member.name.to_lowercase(), member) {
                for m in [other, member] {
                    labels
                        .entry(m.id)
                        .or_insert_with(|| format!("{} #{}", m.name, m.id));
                }
            }
        }
        Self(Arc::new(labels))
    }

    pub(crate) fn label<'a>(&'a self, member: &'a Member) -> &'a str {
        self.0.get(&member.id).map_or(&member.name, String::as_str)
    }
}

impl ChatView {
    pub(super) fn direct_member_name(&self, id: i64) -> String {
        self.state.members.get(&id).map_or_else(
            || format!("User {id}"),
            |m| self.direct_names.label(m).to_owned(),
        )
    }

    pub(super) fn direct_label(&self, target: Destination, name: String) -> gpui::Div {
        let keep_suffix =
            matches!(target, Destination::Peer(id) if self.direct_names.0.contains_key(&id));
        div()
            .min_w_0()
            .truncate()
            .when(keep_suffix, |el| el.text_ellipsis_start())
            .child(name)
    }

    pub(super) fn destination_for(&self, id: i64) -> Destination {
        self.state
            .directs
            .get(&id)
            .filter(|d| d.kind == ChannelKind::Direct)
            .and_then(|d| d.member_ids.iter().find(|&&user| user != self.state.me.id))
            .map_or(Destination::Room(id), |&peer| Destination::Peer(peer))
    }

    pub(super) fn pair_id(&self, peer: i64) -> Option<i64> {
        self.state
            .directs
            .values()
            .find(|d| d.kind == ChannelKind::Direct && d.member_ids.contains(&peer))
            .map(|d| d.id)
    }

    pub fn message_peer(&mut self, peer: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.can_send_direct(peer) {
            self.switch(
                Some(Destination::Peer(peer)),
                self.pair_id(peer),
                window,
                cx,
            );
        }
    }

    pub(super) fn can_send(&self) -> bool {
        match (self.selected, self.destination) {
            (Some(id), _) => self
                .state
                .has_channel_permission(id, Permission::SendMessages),
            (None, Some(Destination::Peer(id))) => self.state.can_send_direct(id),
            _ => false,
        }
    }

    pub(super) fn can_upload(&self) -> bool {
        self.selected.is_some_and(|id| {
            self.state.channels.contains_key(&id)
                && self
                    .state
                    .has_channel_permission(id, Permission::UploadFiles)
        }) && self.can_send()
    }

    pub(super) fn participants(&self, target: Destination) -> Option<Vec<i64>> {
        match target {
            Destination::Peer(id) => Some(vec![self.state.me.id, id]),
            Destination::Room(id) => self.state.directs.get(&id).map(|d| d.member_ids.clone()),
        }
    }

    pub(super) fn direct_restriction(&self, cx: &Context<Self>) -> Option<gpui::AnyElement> {
        let target = self.destination?;
        let (reason, unblock) = match target {
            Destination::Room(id) if self.state.directs.get(&id)?.member_ids.len() == 1 => {
                ("Everyone else has left this group.".into(), None)
            }
            Destination::Peer(id) if self.state.blocked_user_ids.contains(&id) => (
                format!("You blocked {}.", self.direct_member_name(id)),
                Some(id),
            ),
            Destination::Peer(id) if self.state.members.get(&id)?.banned => (
                format!(
                    "{} is banned from this server.",
                    self.direct_member_name(id)
                ),
                None,
            ),
            _ if !self.state.has_permission(Permission::SendMessages) => (
                "You don’t have permission to send messages on this server.".into(),
                None,
            ),
            _ => return None,
        };
        Some(
            h_flex()
                .id("direct-restriction")
                .debug_selector(|| "direct-restriction".into())
                .role(gpui::Role::Status)
                .aria_label(reason.clone())
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .gap_2()
                .child(IconName::Lock)
                .child(div().min_w_0().child(gpui::text!(reason)))
                .when_some(unblock, |el, id| {
                    el.child(
                        Button::new("direct-unblock")
                            .small()
                            .outline()
                            .label("Unblock")
                            .accessibility_label(format!("Unblock {}", self.direct_member_name(id)))
                            .debug_selector(|| "direct-unblock".into())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.change_block(id, false, window, cx)
                            })),
                    )
                })
                .into_any_element(),
        )
    }

    fn direct_name(&self, direct: &DirectSummary) -> String {
        if direct.kind == ChannelKind::GroupDirect
            && let Some(name) = &direct.name
        {
            return name.clone();
        }
        let names = direct
            .member_ids
            .iter()
            .filter(|&&id| id != self.state.me.id)
            .map(|&id| self.direct_member_name(id))
            .collect::<Vec<_>>()
            .join(", ");
        if names.is_empty() {
            "Only you".into()
        } else {
            names
        }
    }

    pub(super) fn direct_title(&self, target: Destination) -> String {
        match target {
            Destination::Peer(id) => self.direct_member_name(id),
            Destination::Room(id) => self.direct_name(&self.state.directs[&id]),
        }
    }

    fn direct_identity(
        &self,
        target: Destination,
        surface: gpui::Hsla,
        cx: &Context<Self>,
    ) -> (gpui::Div, String) {
        let avatar = |id, size| {
            member_avatar(
                self.state.members.get(&id),
                &self.member_name(id),
                id,
                &self.server_url,
                size,
            )
        };
        let face = div().relative().flex_none().size(px(32.));
        match target {
            Destination::Peer(id) => {
                let member = self.state.members.get(&id);
                let status = member.map_or(PresenceStatus::Offline, |m| m.status);
                let restriction = if self.state.blocked_user_ids.contains(&id) {
                    Some("Blocked")
                } else if member.is_some_and(|m| m.banned) {
                    Some("Banned")
                } else {
                    None
                };
                let face = face
                    .child(avatar(id, 30.))
                    .when(restriction.is_none(), |el| {
                        el.child(
                            div()
                                .absolute()
                                .right_0()
                                .bottom_0()
                                .size(px(11.))
                                .rounded_full()
                                .border_2()
                                .border_color(surface)
                                .bg(presence_color(status, cx)),
                        )
                    });
                (
                    face,
                    restriction.unwrap_or_else(|| presence_label(status)).into(),
                )
            }
            Destination::Room(id) => {
                let ids = &self.state.directs[&id].member_ids;
                let me = self.state.me.id;
                let mut others = ids.iter().copied().filter(|&id| id != me);
                let Some(first) = others.next() else {
                    return (face.child(avatar(me, 30.)), "1 member".into());
                };
                let second = others.next().unwrap_or(me);
                let face = face.text_xs().child(avatar(first, 21.)).child(
                    div()
                        .absolute()
                        .right_0()
                        .bottom_0()
                        .rounded_full()
                        .border_1()
                        .border_color(surface)
                        .child(avatar(second, 21.)),
                );
                (face, format!("{} members", ids.len()))
            }
        }
    }

    pub(super) fn render_inbox(&self, cx: &Context<Self>) -> Vec<gpui::AnyElement> {
        let theme = cx.theme();
        let unread = |id: &i64| self.state.read_states.get(id).map_or(0, |r| r.unread_count);
        let total: i64 = self.state.directs.keys().map(unread).sum();
        let open = self.inbox_open;
        let back = self.destination.is_some()
            && !self
                .state
                .channels
                .values()
                .any(|c| c.kind == ChannelKind::Text);
        let mut rows = vec![
            h_flex()
                .flex_none()
                .when(back, |el| {
                    el.child(
                        Button::new("back-to-server")
                            .ghost()
                            .small()
                            .icon(IconName::ArrowLeft)
                            .tooltip("Back to server members")
                            .accessibility_label("Back to server members")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.select(None, window, cx)),
                            ),
                    )
                })
                .child(
                    Button::new("inbox-toggle")
                        .ghost()
                        .small()
                        .flex_1()
                        .icon(if open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .aria_expanded(open)
                        .accessibility_label(format!("Direct Messages, {total} unread"))
                        .debug_selector(|| "inbox-toggle".into())
                        .child(
                            div()
                                .flex_1()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Direct Messages"),
                        )
                        .when(!open && total > 0, |el| el.child(unread_badge(total, cx)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.inbox_open = !this.inbox_open;
                            cx.notify();
                        })),
                )
                .into_any_element(),
            h_flex()
                .flex_none()
                .pb_1()
                .justify_between()
                .child(
                    self.new_message_button("new-message", cx)
                        .ghost()
                        .small()
                        .icon(IconName::Plus),
                )
                .child(
                    Button::new("server-members")
                        .ghost()
                        .small()
                        .icon(IconName::Users)
                        .label("Members")
                        .tooltip("Find server members and manage blocked people")
                        .debug_selector(|| "server-members".into())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_people(Purpose::Members, window, cx)
                        })),
                )
                .into_any_element(),
        ];
        if open && self.state.directs.is_empty() {
            let cue = if self.state.has_permission(Permission::SendMessages) {
                "No conversations yet. Choose New message to start one."
            } else {
                "No conversations yet. You don’t have permission to send messages."
            };
            rows.push(
                div()
                    .flex_none()
                    .px_2()
                    .py_1()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(gpui::text!(cue))
                    .into_any_element(),
            );
        }
        let now = ZonedDateTime::now();
        let mut recent = 0;
        let mut has_more = false;
        let directs = if open {
            self.state.visible_directs()
        } else {
            Vec::new()
        };
        for direct in directs {
            let id = direct.id;
            let selected = self.selected == Some(id);
            let unread = unread(&id);
            if unread == 0 {
                recent += 1;
                if recent > RECENT && !selected {
                    has_more = true;
                    if !self.show_all_directs {
                        continue;
                    }
                }
            }
            let name = self.direct_name(direct);
            let target = self.destination_for(id);
            let (face, detail) = self.direct_identity(
                target,
                if selected {
                    theme.accent
                } else {
                    theme.sidebar
                },
                cx,
            );
            let epoch = direct.last_message_at.unwrap_or(direct.created_at);
            let full = crate::messages::stamp(epoch, now.time_zone(), now.date());
            let time = Timestamp::from_millisecond(epoch)
                .map(|t| {
                    let at = t.to_zoned_datetime(now.time_zone().clone());
                    at.strftime(if at.date() == now.date() {
                        "%H:%M"
                    } else if at.year() == now.year() {
                        "%-d %b"
                    } else {
                        "%d/%m/%y"
                    })
                    .to_string()
                })
                .unwrap_or_default();
            let label = format!("{name}, {detail}, {unread} unread, last activity {full}");
            let chat = cx.entity().downgrade();
            rows.push(
                h_flex()
                    .id(("direct", id as u64))
                    .role(gpui::Role::ListItem)
                    .aria_label(label.clone())
                    .aria_selected(selected)
                    .tab_index(0)
                    .debug_selector(move || format!("direct-{id}"))
                    .flex_none()
                    .h(px(46.))
                    .gap_2()
                    .px_2()
                    .rounded_md()
                    .cursor_pointer()
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .focus_visible(|el| el.border_color(theme.primary))
                    .when(selected, |el| el.bg(theme.accent))
                    .when(!selected, |el| el.hover(|el| el.bg(theme.secondary)))
                    .child(face)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                self.direct_label(target, name)
                                    .text_sm()
                                    .when(unread > 0 || selected, |el| {
                                        el.font_weight(FontWeight::BOLD)
                                    }),
                            )
                            .child(
                                h_flex()
                                    .justify_between()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(detail)
                                    .child(time),
                            ),
                    )
                    .when(unread > 0, |el| el.child(unread_badge(unread, cx)))
                    .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.select(Some(id), window, cx)),
                    )
                    .context_menu(move |menu, _, _| {
                        let chat = chat.clone();
                        menu.item(PopupMenuItem::new("Conversation details").on_click(
                            move |_, window, cx| {
                                chat.update(cx, |this, cx| this.open_details(target, window, cx))
                                    .ok();
                            },
                        ))
                    })
                    .into_any_element(),
            );
        }
        if has_more {
            rows.push(
                Button::new("show-all-directs")
                    .ghost()
                    .small()
                    .flex_none()
                    .label(if self.show_all_directs {
                        "Show less".into()
                    } else {
                        format!("Show all ({})", self.state.directs.len())
                    })
                    .aria_expanded(self.show_all_directs)
                    .debug_selector(|| "show-all-directs".into())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_all_directs = !this.show_all_directs;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        rows.push(
            div()
                .flex_none()
                .my_1()
                .h(px(1.))
                .bg(theme.border)
                .into_any_element(),
        );
        rows
    }

    pub(super) fn new_message_button(&self, id: &'static str, cx: &Context<Self>) -> Button {
        Button::new(id)
            .label("New message")
            .debug_selector(move || id.into())
            .disabled(!self.state.has_permission(Permission::SendMessages))
            .on_click(
                cx.listener(|this, _, window, cx| this.open_people(Purpose::Message, window, cx)),
            )
    }

    pub(super) fn direct_header(&self, target: Destination, cx: &Context<Self>) -> Button {
        let name = self.direct_title(target);
        let (face, detail) = self.direct_identity(target, cx.theme().background, cx);
        Button::new("direct-details")
            .ghost()
            .flex_shrink_1()
            .min_w_0()
            .h(px(42.))
            .px_1()
            .accessibility_label(format!("Conversation details for {name}, {detail}"))
            .tooltip(format!("{name} · Conversation details"))
            .debug_selector(|| "direct-details".into())
            .child(face)
            .child(
                self.direct_label(target, name)
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(detail),
            )
            .child(IconName::ChevronDown)
            .on_click(cx.listener(move |this, _, window, cx| this.open_details(target, window, cx)))
    }

    fn open_details(&self, target: Destination, window: &mut Window, cx: &mut Context<Self>) {
        // Opening details from the context menu must not select or read the conversation.
        let chat = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, window, cx| {
            let content = chat
                .update(cx, |this, cx| this.render_details(target, window, cx))
                .ok();
            dialog
                .centered()
                .title("Conversation details")
                .w(px(460.))
                .children(content)
        });
    }

    fn render_details(
        &self,
        target: Destination,
        window: &Window,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let Some(mut participants) = self
            .participants(target)
            .filter(|_| target.available(&self.state))
        else {
            return div().child("This conversation is unavailable.");
        };
        let theme = cx.theme();
        let name = match target {
            Destination::Room(id)
                if self.state.directs[&id].name.is_none() && participants.len() > 1 =>
            {
                format!("{} members", participants.len())
            }
            _ => self.direct_title(target),
        };
        let members = v_flex()
            .id("direct-participants")
            .role(gpui::Role::List)
            .aria_label("Conversation members")
            .max_h((window.viewport_size().height - px(260.)).clamp(px(84.), px(340.)))
            .overflow_y_scroll()
            .children(participants.iter().map(|&id| {
                let member = self.state.members.get(&id);
                let name = self.direct_member_name(id);
                let detail = if id == self.state.me.id {
                    "You"
                } else if member.is_some_and(|m| m.banned) {
                    "Banned"
                } else if self.state.blocked_user_ids.contains(&id) {
                    "Blocked"
                } else {
                    member.map_or("Unavailable", |m| presence_label(m.status))
                };
                h_flex()
                    .id(("participant", id as u64))
                    .debug_selector(move || format!("participant-{id}"))
                    .role(gpui::Role::ListItem)
                    .aria_label(format!("{name}, {detail}"))
                    .flex_none()
                    .h(px(42.))
                    .gap_3()
                    .text_sm()
                    .child(member_avatar(member, &name, id, &self.server_url, 30.))
                    .child(
                        self.direct_label(Destination::Peer(id), name.clone())
                            .flex_1(),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(detail),
                    )
                    .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
            }));
        participants.retain(|&id| id != self.state.me.id);
        let unavailable = participants
            .iter()
            .any(|&id| !self.state.can_send_direct(id));
        let denied = !self.state.has_permission(Permission::SendMessages);
        let actions = h_flex()
            .flex_none()
            .gap_2()
            .border_t_1()
            .border_color(theme.border)
            .pt_3()
            .child(
                Button::new("start-new-group")
                    .secondary()
                    .small()
                    .icon(IconName::Plus)
                    .label("Start new group")
                    .tooltip(if denied {
                        "You don’t have permission to send messages."
                    } else if unavailable {
                        "Someone in this conversation is unavailable for a new group"
                    } else if participants.len() >= 9 {
                        "Groups can have up to 10 members"
                    } else {
                        "Start a separate group without sharing previous messages"
                    })
                    .debug_selector(|| "start-new-group".into())
                    .disabled(unavailable || participants.len() >= 9 || denied)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.close_dialog(cx);
                        this.open_people(Purpose::Fork(participants.clone()), window, cx)
                    })),
            );
        let actions = match target {
            Destination::Peer(id) => {
                let blocked = self.state.blocked_user_ids.contains(&id);
                actions.child(
                    Button::new("details-block")
                        .ghost()
                        .small()
                        .ml_auto()
                        .label(if blocked { "Unblock" } else { "Block" })
                        .accessibility_label(if blocked {
                            format!("Unblock {name}")
                        } else {
                            format!("Block {name}")
                        })
                        .debug_selector(|| "details-block".into())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            window.close_dialog(cx);
                            this.change_block(id, !blocked, window, cx);
                        })),
                )
            }
            Destination::Room(id) => actions
                .child(
                    Button::new("rename-group")
                        .ghost()
                        .small()
                        .icon(IconName::Pencil)
                        .label("Rename")
                        .accessibility_label("Rename group")
                        .debug_selector(|| "rename-group".into())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            window.close_dialog(cx);
                            this.rename_group(id, window, cx)
                        })),
                )
                .child(
                    Button::new("leave-group")
                        .ghost()
                        .small()
                        .ml_auto()
                        .text_color(theme.danger)
                        .label("Leave group")
                        .debug_selector(|| "leave-group".into())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            window.close_dialog(cx);
                            this.confirm_leave(id, window, cx)
                        })),
                ),
        };
        v_flex()
            .key_context("PeopleDialog")
            .image_cache(self.thumbnails.clone())
            .gap_3()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(gpui::text!(name)),
            )
            .child(members)
            .child(actions)
    }

    pub(super) fn change_block(
        &self,
        id: i64,
        block: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !block {
            self.set_block(id, false, window, cx);
            return;
        }
        let chat = cx.entity().downgrade();
        let name = self.direct_member_name(id);
        window.open_dialog(cx, move |dialog, _, _| {
            let chat = chat.clone();
            let consequences = format!(
                "You and {name} won’t be able to message each other directly or start new groups together. Existing groups won’t change."
            );
            let confirm = Button::new("confirm-block")
                .danger()
                .label("Block member")
                .debug_selector(|| "confirm-block".into())
                .on_click(move |_, window, cx| {
                    window.close_dialog(cx);
                    chat.update(cx, |this, cx| this.set_block(id, true, window, cx))
                        .ok();
                });
            dialog
                .centered()
                .title(format!("Block {name}?"))
                .w(px(410.))
                .child(
                    v_flex()
                        .key_context("PeopleDialog")
                        .gap_4()
                        .child(div().text_sm().child(gpui::text!(consequences)))
                        .child(h_flex().gap_2().justify_end().child(cancel()).child(confirm)),
                )
        });
    }

    fn create_group(
        &mut self,
        user_ids: Vec<i64>,
        name: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !(2..=9).contains(&user_ids.len())
            || !user_ids.iter().all(|&id| self.state.can_send_direct(id))
        {
            return;
        }
        let navigation = self.navigation;
        let params = CreateGroupParams { user_ids, name };
        call::<CreateGroup, _>(
            &self.client,
            params,
            window,
            cx,
            move |this, group, window, cx| {
                if this.navigation == navigation {
                    this.created_group = Some(group.id);
                    this.open_created_group(window, cx);
                }
            },
        );
    }

    // The membership event and create reply can arrive in either order.
    pub(super) fn open_created_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.created_group
            && self.state.directs.contains_key(&id)
        {
            self.select(Some(id), window, cx);
        }
    }

    fn rename_group(&self, channel_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(group) = self.state.directs.get(&channel_id) else {
            return;
        };
        let name = name_field(group.name.clone(), window, cx);
        let chat = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let chat = chat.clone();
            let name = name.clone();
            let label = "Up to 64 characters. Leave blank to use members’ names.";
            dialog.centered().title("Rename group").w(px(420.)).child(
                v_flex()
                    .gap_4()
                    .child(div().text_sm().child(label))
                    .child(
                        div()
                            .id("rename-input")
                            .debug_selector(|| "rename-input".into())
                            .child(
                                gpui_component::input::Input::new(&name).aria_label("Group name"),
                            ),
                    )
                    .child(
                        h_flex().justify_end().gap_2().child(cancel()).child(
                            Button::new("save-group-name")
                                .primary()
                                .label("Save")
                                .debug_selector(|| "save-group-name".into())
                                .on_click(move |_, window, cx| {
                                    let params = RenameGroupParams {
                                        channel_id,
                                        name: group_name(&name, cx),
                                    };
                                    window.close_dialog(cx);
                                    chat.update(cx, |this, cx| {
                                        call::<RenameGroup, _>(
                                            &this.client,
                                            params,
                                            window,
                                            cx,
                                            |_, _, _, _| {},
                                        )
                                    })
                                    .ok();
                                }),
                        ),
                    ),
            )
        });
    }

    fn confirm_leave(&self, channel_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let chat = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let chat = chat.clone();
            let warning =
                "You’ll lose access to this conversation and its history on every device.";
            dialog
                .centered()
                .title("Leave this group?")
                .w(px(400.))
                .child(
                    v_flex().gap_4().child(warning).child(
                        h_flex().justify_end().gap_2().child(cancel()).child(
                            Button::new("confirm-leave")
                                .danger()
                                .label("Leave group")
                                .debug_selector(|| "confirm-leave".into())
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    chat.update(cx, |this, cx| {
                                        call::<LeaveGroup, _>(
                                            &this.client,
                                            LeaveGroupParams { channel_id },
                                            window,
                                            cx,
                                            |_, _, _, _| {},
                                        )
                                    })
                                    .ok();
                                }),
                        ),
                    ),
                )
        });
    }
}

fn cancel() -> Button {
    Button::new("cancel-direct")
        .ghost()
        .label("Cancel")
        .debug_selector(|| "cancel-direct".into())
        .on_click(|_, window, cx| window.close_dialog(cx))
}

fn name_field(
    name: Option<String>,
    window: &mut Window,
    cx: &mut Context<ChatView>,
) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(name.unwrap_or_default())
            .placeholder("Group name (optional, up to 64 characters)")
            .validate(|text, _| text.chars().count() <= 64)
    })
}

fn group_name(field: &Entity<InputState>, cx: &gpui::App) -> Option<String> {
    let name = field.read(cx).value().trim().to_owned();
    (!name.is_empty()).then_some(name)
}
