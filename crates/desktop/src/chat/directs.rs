//! Direct conversations share the channel timeline and composer, but not
//! the channel directory, roles, file delivery or voice navigation.

mod people;

use std::{collections::HashMap, sync::Arc};

use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _,
};
use gpui_component::{
    Disableable as _, Icon, Sizable as _, WindowExt as _,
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
    methods::{LeaveGroup, LeaveGroupParams, RenameGroup, RenameGroupParams},
};

use super::{
    ChatView, Destination, call, member_avatar, navigation_heading, presence_avatar,
    presence_label, sidebar_row, unread_badge,
};
use crate::theme::{HoverButton, Role, TypeStyle as _, palette, size, space};
use people::Purpose;

const RECENT: usize = 6;

/// Only collisions need an override. Channels use the empty default.
#[derive(Clone, Default)]
pub(crate) struct DirectNames(Arc<HashMap<i64, String>>);

impl DirectNames {
    // Resolve before filtering so search, blocking and group membership never
    // change which suffix identifies a person.
    pub(crate) fn new(state: &ripcord_client::State) -> Self {
        Self::from_names(state.members.values().map(|m| (m.id, m.name.as_str())))
    }

    pub(crate) fn from_names<'a>(names: impl Iterator<Item = (i64, &'a str)>) -> Self {
        let mut seen = HashMap::new();
        let mut labels = HashMap::new();
        for (id, name) in names {
            if let Some(other) = seen.insert(name.to_lowercase(), (id, name)) {
                for (id, name) in [other, (id, name)] {
                    labels.entry(id).or_insert_with(|| format!("{name} #{id}"));
                }
            }
        }
        Self(Arc::new(labels))
    }

    pub(crate) fn resolve<'a>(&'a self, id: i64, name: &'a str) -> &'a str {
        self.0.get(&id).map_or(name, String::as_str)
    }

    pub(crate) fn label<'a>(&'a self, member: &'a Member) -> &'a str {
        self.resolve(member.id, &member.name)
    }
}

impl ChatView {
    pub(crate) fn direct_member_name(&self, id: i64) -> String {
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
            self.stage_open = false;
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
                .type_role(Role::Label)
                .text_color(palette(cx).secondary)
                .gap(space::SM)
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
        compact: bool,
        surface: gpui::Hsla,
        cx: &Context<Self>,
    ) -> (gpui::Div, String, bool) {
        let (size, small) = if compact { (24., 16.) } else { (32., 21.) };
        let avatar = |id, size| {
            member_avatar(
                self.state.members.get(&id),
                &self.member_name(id),
                id,
                &self.server_url,
                size,
            )
        };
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
                let face = presence_avatar(
                    avatar(id, size),
                    status,
                    restriction.is_none().then_some(surface),
                    cx,
                )
                .size(crate::ui(size));
                (
                    face,
                    restriction.unwrap_or_else(|| presence_label(status)).into(),
                    restriction.is_some(),
                )
            }
            Destination::Room(id) => {
                let face = div().relative().flex_none().size(crate::ui(size));
                let ids = &self.state.directs[&id].member_ids;
                let me = self.state.me.id;
                let mut others = ids.iter().copied().filter(|&id| id != me);
                let Some(first) = others.next() else {
                    return (face.child(avatar(me, size)), "1 member".into(), true);
                };
                let second = others.next().unwrap_or(me);
                let face = face.child(avatar(first, small)).child(
                    div()
                        .absolute()
                        .right_0()
                        .bottom_0()
                        .rounded_full()
                        .border_1()
                        .border_color(surface)
                        .child(avatar(second, small)),
                );
                (face, format!("{} members", ids.len()), false)
            }
        }
    }

    pub(super) fn render_inbox(&self, cx: &Context<Self>) -> Vec<gpui::AnyElement> {
        let colors = palette(cx);
        let unread = |id: &i64| self.state.read_states.get(id).map_or(0, |r| r.unread_count);
        let total: i64 = self.state.directs.keys().map(unread).sum();
        let open = self.inbox_open;
        let can_send = self.state.has_permission(Permission::SendMessages);
        let back = self.destination.is_some()
            && !self
                .state
                .channels
                .values()
                .any(|c| c.kind == ChannelKind::Text);
        let mut rows = vec![
            h_flex()
                .flex_none()
                .pt(space::XS)
                .when(back, |el| {
                    el.child(
                        Button::new("back-to-server")
                            .cursor_pointer()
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
                        .cursor_pointer()
                        .ghost()
                        .small()
                        .text_color(colors.secondary)
                        .min_w_0()
                        .flex_1()
                        .aria_expanded(open)
                        .accessibility_label(format!("Direct Messages, {total} unread"))
                        .debug_selector(|| "inbox-toggle".into())
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(space::XS)
                                .child(navigation_heading(cx).child("Direct Messages"))
                                .child(
                                    Icon::new(if open {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .size_3p5(),
                                ),
                        )
                        .when(!open && total > 0, |el| el.child(unread_badge(total, cx)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.inbox_open = !this.inbox_open;
                            cx.notify();
                        })),
                )
                .child({
                    let new_message = self
                        .new_message_button("new-message", cx)
                        .ghost()
                        .small()
                        .tooltip("New message")
                        .when(can_send, |button| {
                            button.cursor_pointer().text_color(colors.secondary)
                        })
                        .icon(IconName::Plus);
                    if can_send {
                        HoverButton("compose-direct", new_message).into_any_element()
                    } else {
                        new_message.into_any_element()
                    }
                })
                .child(HoverButton(
                    "people",
                    Button::new("server-members")
                        .cursor_pointer()
                        .ghost()
                        .small()
                        .text_color(colors.secondary)
                        .icon(IconName::Users)
                        .accessibility_label("Server members")
                        .tooltip("Find server members and manage blocked people")
                        .debug_selector(|| "server-members".into())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_people(Purpose::Members, window, cx)
                        })),
                ))
                .into_any_element(),
        ];
        if open && self.state.directs.is_empty() {
            let cue = if can_send {
                "No conversations yet. Choose New message to start one."
            } else {
                "No conversations yet. You don’t have permission to send messages."
            };
            rows.push(
                div()
                    .flex_none()
                    .px(space::SM)
                    .py(space::XS)
                    .type_role(Role::Caption)
                    .text_color(colors.secondary)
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
            let selected = !self.stage_open && self.selected == Some(id);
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
            let (face, detail, restricted) = self.direct_identity(
                target,
                true,
                if selected {
                    colors.selected
                } else {
                    colors.navigation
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
                sidebar_row(("direct", id as u64), selected, unread, cx)
                    .aria_label(label.clone())
                    .debug_selector(move || format!("direct-{id}"))
                    .child(face)
                    .child(self.direct_label(target, name).flex_1())
                    .when(restricted || unread == 0, |el| {
                        el.child(
                            div()
                                .when(!restricted, |el| {
                                    el.debug_selector(|| format!("direct-time-{id}"))
                                })
                                .flex_none()
                                .type_role(Role::Timestamp)
                                .text_color(colors.secondary)
                                .child(if restricted { detail } else { time }),
                        )
                    })
                    .when(unread > 0, |el| {
                        el.child(
                            unread_badge(unread, cx)
                                .debug_selector(|| format!("direct-unread-{id}")),
                        )
                    })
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
                    .text_color(colors.secondary)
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
        rows
    }

    pub(super) fn new_message_button(&self, id: &'static str, cx: &Context<Self>) -> Button {
        Button::new(id)
            .accessibility_label("New message")
            .debug_selector(move || id.into())
            .disabled(!self.state.has_permission(Permission::SendMessages))
            .on_click(
                cx.listener(|this, _, window, cx| this.open_people(Purpose::Message, window, cx)),
            )
    }

    pub(super) fn direct_header(
        &self,
        target: Destination,
        compact: bool,
        cx: &Context<Self>,
    ) -> Button {
        let name = self.direct_title(target);
        let colors = palette(cx);
        let (face, detail, _) = self.direct_identity(target, false, colors.chat, cx);
        Button::new("direct-details")
            .cursor_pointer()
            .ghost()
            .flex_shrink_1()
            .min_w_0()
            .h(crate::ui(42.))
            .px(space::XS)
            .accessibility_label(format!("Conversation details for {name}, {detail}"))
            .tooltip(format!("{name} · Conversation details"))
            .debug_selector(|| "direct-details".into())
            .child(face)
            .child(
                self.direct_label(target, name)
                    .type_role(Role::Title)
                    .text_color(colors.heading),
            )
            .when(!compact, |button| {
                button.child(
                    div()
                        .flex_none()
                        .type_role(Role::Caption)
                        .text_color(colors.secondary)
                        .child(detail),
                )
            })
            .child(IconName::ChevronDown)
            .on_click(cx.listener(move |this, _, window, cx| this.open_details(target, window, cx)))
    }

    fn open_details(&self, target: Destination, window: &mut Window, cx: &mut Context<Self>) {
        // Opening details from the context menu must not select or read the conversation.
        let chat = cx.entity().downgrade();
        crate::app::open_dialog(window, cx, move |dialog, window, cx| {
            let content = chat
                .update(cx, |this, cx| this.render_details(target, window, cx))
                .ok();
            dialog
                .centered()
                .title("Conversation details")
                .w(crate::ui_px(460., cx))
                .children(content)
        });
    }

    fn render_details(
        &self,
        target: Destination,
        window: &Window,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let colors = palette(cx);
        let Some(mut participants) = self
            .participants(target)
            .filter(|_| target.available(&self.state))
        else {
            return div()
                .type_role(Role::Label)
                .text_color(colors.secondary)
                .child("This conversation is unavailable.");
        };
        let name = match target {
            Destination::Room(id)
                if self.state.directs[&id].name.is_none() && participants.len() > 1 =>
            {
                format!("{} members", participants.len())
            }
            _ => self.direct_title(target),
        };
        let scaled = |value| crate::ui_px(value, cx);
        let members = v_flex()
            .id("direct-participants")
            .role(gpui::Role::List)
            .aria_label("Conversation members")
            .gap(crate::ui(2.))
            .max_h((window.viewport_size().height - scaled(260.)).clamp(scaled(84.), scaled(340.)))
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
                    .h(size::MEMBER_ROW)
                    .gap(space::MD)
                    .type_role(Role::Navigation)
                    .text_color(colors.body)
                    .child(member_avatar(member, &name, id, &self.server_url, 32.))
                    .child(
                        self.direct_label(Destination::Peer(id), name.clone())
                            .flex_1(),
                    )
                    .child(
                        div()
                            .type_role(Role::Caption)
                            .text_color(colors.secondary)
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
            .gap(space::SM)
            .border_t_1()
            .border_color(colors.rule)
            .pt(space::MD)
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
                        .text_color(colors.danger)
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
            .gap(space::MD)
            .child(
                div()
                    .type_role(Role::Title)
                    .text_color(colors.heading)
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
        crate::app::open_dialog(window, cx, move |dialog, _, cx| {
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
                .w(crate::ui_px(410., cx))
                .child(
                    v_flex()
                        .key_context("PeopleDialog")
                        .gap(space::LG)
                        .child(
                            div()
                                .type_role(Role::Label)
                                .text_color(palette(cx).body)
                                .child(gpui::text!(consequences)),
                        )
                        .child(
                            h_flex()
                                .gap(space::SM)
                                .justify_end()
                                .child(cancel())
                                .child(confirm),
                        ),
                )
        });
    }

    // The membership event and create reply can arrive in either order.
    pub(super) fn open_created_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.created_group {
            if window.has_active_dialog(cx) {
                self.created_group = None;
            } else if self.state.directs.contains_key(&id) {
                self.select(Some(id), window, cx);
            }
        }
    }

    fn rename_group(&self, channel_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(group) = self.state.directs.get(&channel_id) else {
            return;
        };
        let name = name_field(group.name.clone(), window, cx);
        let chat = cx.entity().downgrade();
        crate::app::open_dialog(window, cx, move |dialog, _, cx| {
            let chat = chat.clone();
            let name = name.clone();
            let label = "Up to 64 characters. Leave blank to use members’ names.";
            dialog
                .centered()
                .title("Rename group")
                .w(crate::ui_px(420., cx))
                .child(
                    v_flex()
                        .gap(space::LG)
                        .child(
                            div()
                                .type_role(Role::Caption)
                                .text_color(palette(cx).secondary)
                                .child(label),
                        )
                        .child(
                            div()
                                .id("rename-input")
                                .debug_selector(|| "rename-input".into())
                                .child(
                                    gpui_component::input::Input::new(&name)
                                        .aria_label("Group name"),
                                ),
                        )
                        .child(
                            h_flex().justify_end().gap(space::SM).child(cancel()).child(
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
        crate::app::open_dialog(window, cx, move |dialog, _, cx| {
            let chat = chat.clone();
            let warning =
                "You’ll lose access to this conversation and its history on every device.";
            dialog
                .centered()
                .title("Leave this group?")
                .w(crate::ui_px(400., cx))
                .child(
                    v_flex()
                        .gap(space::LG)
                        .child(
                            div()
                                .type_role(Role::Label)
                                .text_color(palette(cx).body)
                                .child(warning),
                        )
                        .child(
                            h_flex().justify_end().gap(space::SM).child(cancel()).child(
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
