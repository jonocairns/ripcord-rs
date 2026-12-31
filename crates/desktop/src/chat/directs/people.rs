//! Search the whole server, independently of the current conversation's member rail.

use gpui::{
    AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, ScrollHandle, StatefulInteractiveElement as _, Styled as _,
    Subscription, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Icon, Sizable as _, WindowExt as _,
    button::{ButtonCustomVariant, ButtonVariants as _},
    dialog::DialogId,
    h_flex,
    input::{Backspace, Enter, Input, InputEvent, InputState, MoveDown, MoveUp},
    live_region::LiveRegion,
    scroll::Scrollbar,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit_assets::IconName;
use ripcord_client::protocol::{
    ChannelKind, Member, Permission, PresenceStatus,
    methods::{CreateGroup, CreateGroupParams},
};

use super::{
    ChatView, Destination, cancel, group_name, member_avatar, name_field, presence_avatar,
    presence_label,
};
use crate::theme::{Role, TypeStyle as _, palette, radius, size, space};
use crate::widgets;
use crate::{messages::MessageError, net};

pub(super) enum Purpose {
    Members,
    Blocked,
    Message,
    Fork(Vec<i64>),
}

struct People {
    chat: WeakEntity<ChatView>,
    dialog: DialogId,
    purpose: Purpose,
    search: Entity<InputState>,
    name: Entity<InputState>,
    selected: Vec<i64>,
    creating: bool,
    error: Option<String>,
    active: Option<i64>,
    active_row: usize,
    scroll: ScrollHandle,
    body_scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl ChatView {
    pub(super) fn open_people(
        &mut self,
        purpose: Purpose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigation += 1;
        self.created_group = None;
        let title = match purpose {
            Purpose::Members | Purpose::Blocked => "Server members",
            Purpose::Message => "New message",
            Purpose::Fork(_) => "Start new group",
        };
        let chat = cx.entity();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search members"));
        let name = name_field(None, window, cx);
        cx.new(|cx: &mut Context<People>| People {
            chat: chat.downgrade(),
            dialog: {
                let people = cx.entity();
                crate::app::open_dialog(window, cx, move |dialog, _, cx| {
                    dialog
                        .title(title)
                        .on_ok(|_, _, _| false)
                        .w(crate::ui_px(480., cx))
                        .child(people.clone())
                })
            },
            purpose,
            search: search.clone(),
            name,
            selected: Vec::new(),
            creating: false,
            error: None,
            active: None,
            active_row: 0,
            scroll: ScrollHandle::new(),
            body_scroll: ScrollHandle::new(),
            _subscriptions: vec![
                cx.observe(&chat, |_, _, cx| cx.notify()),
                cx.subscribe(&search, |this, _, event, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.active = None;
                        this.scroll.scroll_to_item(0);
                    }
                    cx.notify();
                }),
            ],
        });
        search.update(cx, |input, cx| input.focus(window, cx));
    }
}

impl People {
    fn locked(&self) -> &[i64] {
        match &self.purpose {
            Purpose::Fork(ids) => ids,
            _ => &[],
        }
    }

    fn toggle(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.creating {
            return;
        }
        if self.selected.contains(&id) {
            self.selected.retain(|&other| other != id);
        } else if self.selected.len() + self.locked().len() < 9 {
            self.selected.push(id);
        } else {
            return;
        }
        self.error = None;
        self.active = Some(id);
        self.search.update(cx, |input, cx| {
            if !input.value().is_empty() {
                input.set_value("", window, cx);
            }
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn create_group(&mut self, user_ids: Vec<i64>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.chat.upgrade() else {
            return;
        };
        let chat = chat.read(cx);
        if self.creating || !user_ids.iter().all(|&id| chat.state.can_send_direct(id)) {
            return;
        }
        let navigation = chat.navigation;
        let client = chat.client.clone();
        let params = CreateGroupParams {
            user_ids,
            name: group_name(&self.name, cx),
        };
        self.creating = true;
        self.error = None;
        cx.notify();
        let done = net::spawn(
            cx,
            async move { client.request::<CreateGroup>(params).await },
        );
        cx.spawn_in(window, async move |this, cx| {
            let result = done.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(group) => {
                    // A dismissed picker can still be alive during its exit animation.
                    if !window.has_active_dialog(cx) {
                        return;
                    }
                    window.close_dialog_by_id(this.dialog, cx);
                    this.chat
                        .update(cx, |chat, cx| {
                            if chat.navigation == navigation {
                                chat.created_group = Some(group.id);
                                chat.open_created_group(window, cx);
                            }
                        })
                        .ok();
                }
                Err(error) => {
                    this.creating = false;
                    this.error = Some(match MessageError::from_request(&error, true) {
                        MessageError::Unavailable => {
                            "Can’t start this group. Try different recipients.".into()
                        }
                        MessageError::Retryable(message) => message,
                    });
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn search_field(&self, results: &[&Member], cx: &Context<Self>) -> impl IntoElement {
        let count = results.len();
        let previous = results.get(self.active_row.saturating_sub(1)).map(|m| m.id);
        let next = results.get(self.active_row + 1).map(|m| m.id);
        let picking = matches!(self.purpose, Purpose::Message | Purpose::Fork(_));
        div()
            .flex_none()
            .when(picking, |el| {
                el.capture_action(cx.listener(move |this, _: &MoveUp, _, cx| {
                    this.active = previous;
                    cx.stop_propagation();
                    cx.notify();
                }))
                .capture_action(cx.listener(move |this, _: &MoveDown, _, cx| {
                    this.active = next.or(this.active);
                    cx.stop_propagation();
                    cx.notify();
                }))
                .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                    if let Some(id) = this.active {
                        this.toggle(id, window, cx);
                    }
                    cx.stop_propagation();
                }))
                .capture_action(cx.listener(
                    |this, _: &Backspace, window, cx| {
                        if this.search.read(cx).value().is_empty()
                            && let Some(&id) = this.selected.last()
                        {
                            this.toggle(id, window, cx);
                            cx.stop_propagation();
                        }
                    },
                ))
            })
            .child(
                Input::new(&self.search)
                    .disabled(self.creating)
                    .aria_label("Search members")
                    .prefix(Icon::new(gpui_component::IconName::Search).small())
                    .when(
                        picking && count > 0 && self.search.read(cx).value().is_empty(),
                        |field| {
                            field.suffix(
                                div()
                                    .type_role(Role::Timestamp)
                                    .text_color(palette(cx).secondary)
                                    .child("↑↓ Move    ↵ Select"),
                            )
                        },
                    )
                    .cleanable(true),
            )
    }

    fn directory_row(
        &self,
        id: i64,
        chat: &ChatView,
        identity: gpui::Div,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let blocked = chat.state.blocked_user_ids.contains(&id);
        let name = chat.direct_member_name(id);
        h_flex()
            .flex_none()
            .h(size::MEMBER_ROW)
            .gap(space::SM)
            .px(space::SM)
            .child(identity)
            .when(chat.state.can_send_direct(id), |el| {
                el.child(
                    widgets::button(("message", id as u64))
                        .small()
                        .secondary()
                        .label("Message")
                        .accessibility_label(format!("Message {name}"))
                        .debug_selector(move || format!("message-{id}"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            window.close_dialog(cx);
                            this.chat
                                .update(cx, |chat, cx| chat.message_peer(id, window, cx))
                                .ok();
                        })),
                )
            })
            .child(
                widgets::button(("block", id as u64))
                    .ghost()
                    .small()
                    .when(blocked, |el| {
                        el.label("Unblock")
                            .accessibility_label(format!("Unblock {name}"))
                    })
                    .when(!blocked, |el| {
                        el.icon(IconName::Ban)
                            .text_color(palette(cx).secondary)
                            .tooltip(format!("Block {name}"))
                            .accessibility_label(format!("Block {name}"))
                    })
                    .debug_selector(move || format!("block-{id}"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.chat
                            .update(cx, |chat, cx| chat.change_block(id, !blocked, window, cx))
                            .ok();
                    })),
            )
    }

    fn selection(&self, chat: &ChatView, cx: &Context<Self>) -> gpui::Div {
        let ids: Vec<_> = self
            .locked()
            .iter()
            .chain(&self.selected)
            .copied()
            .collect();
        let group = ids.len() > 1 || matches!(self.purpose, Purpose::Fork(_));
        let duplicate = group
            && !self.selected.is_empty()
            && chat.state.directs.values().any(|d| {
                d.kind == ChannelKind::GroupDirect
                    && d.member_ids.len() == ids.len() + 1
                    && ids.iter().all(|id| d.member_ids.contains(id))
            });
        let eligible = ids.iter().all(|&id| chat.state.can_send_direct(id));
        let colors = palette(cx);
        let count = match ids.len() {
            0 | 1 if group && self.locked().is_empty() => "Choose 2 to 9 people".to_owned(),
            0 => "Choose up to 9 people".to_owned(),
            9 => "9 of 9 · Limit reached".to_owned(),
            n => format!("{n} of 9 selected"),
        };
        let chips = self.selected.iter().map(|&id| {
            let name = chat.direct_member_name(id);
            widgets::button(("remove", id as u64))
                .small()
                .when(self.creating, widgets::disable)
                .custom(
                    ButtonCustomVariant::new(cx)
                        .color(colors.accent)
                        .foreground(colors.heading)
                        .hover(colors.selected),
                )
                .debug_selector(move || format!("remove-{id}"))
                .accessibility_label(format!("Remove {name}"))
                .tooltip(format!("Remove {name}"))
                .child(
                    chat.direct_label(Destination::Peer(id), name)
                        .type_role(Role::Section)
                        .max_w(crate::ui(101.)),
                )
                .child(Icon::new(gpui_component::IconName::Close).size_3())
                .on_click(cx.listener(move |this, _, window, cx| this.toggle(id, window, cx)))
        });
        let confirm = widgets::button("confirm-recipients")
            .primary()
            .label(if group { "Start new group" } else { "Message" })
            .when(self.creating, widgets::loading)
            .when(
                !eligible || self.selected.is_empty() || (group && ids.len() < 2),
                widgets::disable,
            )
            .debug_selector(|| "confirm-recipients".into())
            .on_click(cx.listener(move |this, _, window, cx| {
                if group {
                    this.create_group(ids.clone(), window, cx);
                } else if let Some(&peer) = ids.first() {
                    window.close_dialog(cx);
                    this.chat
                        .update(cx, |chat, cx| chat.message_peer(peer, window, cx))
                        .ok();
                }
            }));
        v_flex()
            .flex_none()
            .gap(space::SM)
            .border_t_1()
            .border_color(colors.rule)
            .pt(space::MD)
            .when(!self.selected.is_empty(), |el| {
                el.child(h_flex().flex_wrap().gap(space::XS).children(chips))
            })
            .when(group, |el| {
                el.child(
                    Input::new(&self.name)
                        .disabled(self.creating)
                        .aria_label("Group name (optional)"),
                )
            })
            .when_some(self.error.clone(), |el, message| {
                el.child(
                    div()
                        .id("create-group-error")
                        .debug_selector(|| "create-group-error".into())
                        .role(gpui::Role::Alert)
                        .type_role(Role::Label)
                        .text_color(colors.danger)
                        .child(gpui::text!(message)),
                )
            })
            .when(duplicate, |el| {
                el.child(
                    div()
                        .id("duplicate-group")
                        .debug_selector(|| "duplicate-group".into())
                        .type_role(Role::Caption)
                        .text_color(colors.secondary)
                        .child(gpui::text!(
                            "Same people as another group. A name helps tell them apart."
                        )),
                )
            })
            .when(!eligible, |el| {
                el.child(
                    div()
                        .type_role(Role::Label)
                        .text_color(colors.danger)
                        .child(gpui::text!(
                            "Someone is unavailable. Choose different recipients."
                        )),
                )
            })
            .child(
                h_flex()
                    .gap(space::SM)
                    .child(
                        div()
                            .flex_1()
                            .type_role(Role::Caption)
                            .text_color(colors.secondary)
                            .child(gpui::text!(count)),
                    )
                    .child(cancel())
                    .child(confirm),
            )
    }
}

impl Render for People {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(view) = self.chat.upgrade() else {
            return div().into_any_element();
        };
        let chat = view.read(cx);
        let state = &chat.state;
        let colors = palette(cx);
        let directory = matches!(self.purpose, Purpose::Members | Purpose::Blocked);
        let only_blocked = matches!(self.purpose, Purpose::Blocked);
        let query = self.search.read(cx).value().trim().to_lowercase();
        let mut members: Vec<_> = state
            .members
            .values()
            .filter(|m| {
                chat.direct_member_name(m.id)
                    .to_lowercase()
                    .contains(&query)
                    && match self.purpose {
                        Purpose::Blocked => state.blocked_user_ids.contains(&m.id),
                        Purpose::Members => {
                            m.id != state.me.id
                                && (!m.banned || state.blocked_user_ids.contains(&m.id))
                        }
                        _ => !self.locked().contains(&m.id) && state.can_send_direct(m.id),
                    }
            })
            .collect();
        members.sort_by_cached_key(|m| {
            (
                match m.status {
                    PresenceStatus::Online => 0,
                    PresenceStatus::Idle | PresenceStatus::Away => 1,
                    _ => 2,
                },
                m.name.to_lowercase(),
                m.id,
            )
        });
        // Presence and names can reorder the results between an arrow press and Enter.
        if !directory {
            let row = self
                .active
                .and_then(|id| members.iter().position(|m| m.id == id))
                .unwrap_or(0);
            if row != self.active_row {
                self.scroll.scroll_to_item(row);
                self.active_row = row;
            }
            self.active = members.get(row).map(|m| m.id);
        }
        let focused = self.search.focus_handle(cx).is_focused(window);
        let count = self.selected.len() + self.locked().len();
        let full = count == 9;
        let rows = members.iter().map(|member| {
            let id = member.id;
            let name = chat.direct_member_name(id);
            let status = presence_label(member.status);
            let checked = self.selected.contains(&id);
            let disabled = self.creating || (full && !checked);
            let highlight = focused && self.active == Some(id);
            let surface = if checked {
                colors.selected
            } else if highlight {
                colors.raised
            } else {
                colors.chat
            };
            let identity = h_flex()
                .flex_1()
                .min_w_0()
                .gap(space::MD)
                .when(disabled, |el| el.opacity(0.6))
                .child(presence_avatar(
                    member_avatar(Some(member), &member.name, id, &chat.server_url, 32.),
                    member.status,
                    Some(surface),
                    cx,
                ))
                .child(
                    chat.direct_label(Destination::Peer(id), name.clone())
                        .flex_1()
                        .type_role(Role::Navigation)
                        .text_color(if disabled {
                            colors.secondary
                        } else {
                            colors.body
                        }),
                )
                .child(
                    div()
                        .type_role(Role::Caption)
                        .text_color(colors.secondary)
                        .child(status),
                );
            if directory {
                return self
                    .directory_row(id, chat, identity, cx)
                    .into_any_element();
            }
            let button = widgets::button(("recipient", id as u64))
                .custom(
                    ButtonCustomVariant::new(cx)
                        .hover(colors.hover)
                        .active(colors.selected),
                )
                .tab_stop(false)
                .w_full()
                .h(size::MEMBER_ROW)
                .px(space::SM)
                .toggled(checked)
                .when(disabled, widgets::disable)
                .accessibility_label(format!("{name}, {status}"))
                .debug_selector(move || format!("recipient-{id}"))
                .tooltip(name)
                .child(identity)
                .child(
                    div()
                        .w(space::LG)
                        .text_color(colors.accent)
                        .when(checked, |el| el.child(IconName::Check)),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.toggle(id, window, cx)));
            div()
                .flex_none()
                .rounded(radius::CONTROL)
                .border_1()
                .border_color(gpui::transparent_black())
                .bg(surface)
                .when(highlight, |el| el.border_color(colors.focus))
                .child(button)
                .into_any_element()
        });
        let empty = if !query.is_empty() {
            "No matches. Try a shorter name or clear the search."
        } else if only_blocked {
            "You haven’t blocked anyone."
        } else if directory {
            "There are no other members yet."
        } else {
            "No other members are available to message."
        };
        let announcement = if !focused {
            String::new()
        } else if members.is_empty() {
            empty.to_owned()
        } else if directory {
            match members.len() {
                1 => "1 result".to_owned(),
                n => format!("{n} results"),
            }
        } else {
            let member = members[self.active_row];
            let selection = if self.selected.contains(&member.id) {
                "selected"
            } else {
                "not selected"
            };
            let limit = if full { " Limit reached." } else { "" };
            format!(
                "{}, {}, {selection}. Result {} of {}. {count} of 9 selected.{limit}",
                chat.direct_member_name(member.id),
                presence_label(member.status),
                self.active_row + 1,
                members.len()
            )
        };
        // Let the whole picker scroll if one result and the group controls
        // together need more than the available height.
        let caption = crate::app::caption_height(window, cx);
        let available = window.viewport_size().height - caption;
        let scaled = |value| crate::ui_px(value, cx);
        v_flex()
            .key_context("PeopleDialog")
            .image_cache(chat.thumbnails.clone())
            .gap(space::MD)
            .id("people-body")
            .map(|el| {
                if caption == px(0.) {
                    return el.h((available - scaled(110.)).clamp(scaled(360.), scaled(490.)));
                }
                // Leave room inside the clip for the input focus ring.
                el.h((available - scaled(90.)).clamp(scaled(180.), scaled(490.)))
                    .p(space::XS)
                    .m(-space::XS)
                    .overflow_y_scroll()
                    .track_scroll(&self.body_scroll)
                    .when(self.body_scroll.max_offset().y > px(0.), |el| {
                        el.pr(px(16.))
                    })
            })
            .child(
                LiveRegion::new("people-status", announcement)
                    .absolute()
                    .size_0()
                    .overflow_hidden(),
            )
            .when(directory, |el| {
                let tabs = [
                    ("all-members", "All members".to_owned(), false),
                    (
                        "blocked-members",
                        format!("Blocked ({})", state.blocked_user_ids.len()),
                        true,
                    ),
                ];
                el.child(
                    widgets::segment_group("member-filter", "Member filter", cx)
                        .flex_none()
                        .self_start()
                        .max_w_full()
                        .flex_wrap()
                        .children(tabs.into_iter().map(|(id, label, blocked)| {
                            widgets::segment(id, label, only_blocked == blocked, cx)
                                .small()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.purpose = if blocked {
                                        Purpose::Blocked
                                    } else {
                                        Purpose::Members
                                    };
                                    this.search.update(cx, |input, cx| {
                                        input.set_value("", window, cx);
                                        input.focus(window, cx);
                                    });
                                    this.scroll.scroll_to_item(0);
                                    cx.notify();
                                }))
                        })),
                )
                .when(!state.has_permission(Permission::SendMessages), |el| {
                    el.child(
                        div()
                            .type_role(Role::Caption)
                            .text_color(colors.secondary)
                            .child(gpui::text!("You don’t have permission to send messages.")),
                    )
                })
            })
            .when(matches!(self.purpose, Purpose::Fork(_)), |el| {
                el.child(
                    div()
                        .type_role(Role::Label)
                        .text_color(colors.body)
                        .child(gpui::text!(
                            "This starts a separate group. Previous messages stay here."
                        )),
                )
            })
            .when(!self.locked().is_empty(), |el| {
                el.child(
                    v_flex()
                        .gap(space::XS)
                        .flex_none()
                        .child(
                            h_flex()
                                .gap(space::XS)
                                .type_role(Role::Section)
                                .text_color(colors.secondary)
                                .child(Icon::new(IconName::Lock).size_3())
                                .child(gpui::text!("Already in this conversation")),
                        )
                        .child(h_flex().flex_wrap().gap(space::XS).children(
                            self.locked().iter().map(|&id| {
                                let name = chat.direct_member_name(id);
                                chat.direct_label(Destination::Peer(id), name.clone())
                                    .id(("locked", id as u64))
                                    .debug_selector(move || format!("locked-{id}"))
                                    .role(gpui::Role::Label)
                                    .aria_label(format!("{name}, already in this conversation"))
                                    .px(space::SM)
                                    .py(space::XS)
                                    .bg(colors.raised)
                                    .rounded(radius::CONTROL)
                                    .type_role(Role::Caption)
                                    .text_color(colors.secondary)
                                    .max_w(crate::ui(142.))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(name.clone()).build(window, cx)
                                    })
                            }),
                        )),
                )
            })
            .child(self.search_field(&members, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(crate::ui(48.))
                    .child(
                        v_flex()
                            .id("people-results")
                            .h_full()
                            .gap(crate::ui(2.))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .when(self.scroll.max_offset().y > px(0.), |el| el.pr(px(16.)))
                            .children(rows)
                            .when(members.is_empty(), |el| {
                                el.child(
                                    div()
                                        .id("no-members")
                                        .debug_selector(|| "no-members".into())
                                        .type_role(Role::Label)
                                        .text_color(colors.secondary)
                                        .text_center()
                                        .py(space::MD)
                                        .child(empty),
                                )
                            }),
                    )
                    .child(Scrollbar::vertical(&self.scroll)),
            )
            .when(!directory, |el| el.child(self.selection(chat, cx)))
            .map(|body| {
                if caption == px(0.) {
                    body.into_any_element()
                } else {
                    div()
                        .child(body)
                        .child(Scrollbar::vertical(&self.body_scroll))
                        .into_any_element()
                }
            })
    }
}
