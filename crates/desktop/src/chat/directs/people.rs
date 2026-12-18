//! Search the whole server, independently of the current conversation's member rail.

use gpui::{
    AppContext as _, Context, Entity, Focusable as _, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, ScrollHandle, StatefulInteractiveElement as _,
    Styled as _, Subscription, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    dialog::DialogId,
    h_flex,
    input::{Backspace, Enter, Input, InputEvent, InputState, MoveDown, MoveUp},
    live_region::LiveRegion,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit_assets::IconName;
use ripcord_client::protocol::{
    ChannelKind, Member, Permission, PresenceStatus,
    methods::{CreateGroup, CreateGroupParams},
};

use super::{
    ChatView, Destination, cancel, group_name, member_avatar, name_field, presence_color,
    presence_label,
};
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
                        .centered()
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
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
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
            .h(crate::ui(46.))
            .gap_2()
            .px_2()
            .child(identity)
            .when(chat.state.can_send_direct(id), |el| {
                el.child(
                    Button::new(("message", id as u64))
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
                Button::new(("block", id as u64))
                    .ghost()
                    .small()
                    .when(blocked, |el| {
                        el.label("Unblock")
                            .accessibility_label(format!("Unblock {name}"))
                    })
                    .when(!blocked, |el| {
                        el.icon(IconName::Ban)
                            .text_color(cx.theme().muted_foreground)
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
        let theme = cx.theme();
        let count = match ids.len() {
            0 | 1 if group && self.locked().is_empty() => "Choose 2 to 9 people".to_owned(),
            0 => "Choose up to 9 people".to_owned(),
            9 => "9 of 9 · Limit reached".to_owned(),
            n => format!("{n} of 9 selected"),
        };
        let chips = self.selected.iter().map(|&id| {
            let name = chat.direct_member_name(id);
            Button::new(("remove", id as u64))
                .small()
                .disabled(self.creating)
                .custom(
                    ButtonCustomVariant::new(cx)
                        .color(theme.primary)
                        .hover(theme.accent),
                )
                .debug_selector(move || format!("remove-{id}"))
                .accessibility_label(format!("Remove {name}"))
                .tooltip(format!("Remove {name}"))
                .child(
                    chat.direct_label(Destination::Peer(id), name)
                        .max_w(crate::ui(101.)),
                )
                .child(Icon::new(gpui_component::IconName::Close).size_3())
                .on_click(cx.listener(move |this, _, window, cx| this.toggle(id, window, cx)))
        });
        let confirm = Button::new("confirm-recipients")
            .primary()
            .label(if group { "Start new group" } else { "Message" })
            .loading(self.creating)
            .disabled(!eligible || self.selected.is_empty() || (group && ids.len() < 2))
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
            .gap_2()
            .border_t_1()
            .border_color(theme.border)
            .pt_3()
            .when(!self.selected.is_empty(), |el| {
                el.child(h_flex().flex_wrap().gap_1().children(chips))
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
                        .text_sm()
                        .text_color(theme.danger)
                        .child(gpui::text!(message)),
                )
            })
            .when(duplicate, |el| {
                el.child(
                    div()
                        .id("duplicate-group")
                        .debug_selector(|| "duplicate-group".into())
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(gpui::text!(
                            "Same people as another group. A name helps tell them apart."
                        )),
                )
            })
            .when(!eligible, |el| {
                el.child(div().text_sm().text_color(theme.danger).child(gpui::text!(
                    "Someone is unavailable. Choose different recipients."
                )))
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(theme.muted_foreground)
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
        let theme = cx.theme();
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
            let identity = h_flex()
                .flex_1()
                .min_w_0()
                .gap_3()
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .child(member_avatar(
                            Some(member),
                            &member.name,
                            id,
                            &chat.server_url,
                            30.,
                        ))
                        .child(
                            div()
                                .absolute()
                                .right_0()
                                .bottom_0()
                                .size(crate::ui(11.))
                                .rounded_full()
                                .border_2()
                                .border_color(theme.background)
                                .bg(presence_color(member.status, cx)),
                        ),
                )
                .child(
                    chat.direct_label(Destination::Peer(id), name.clone())
                        .flex_1()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(status),
                );
            if directory {
                return self
                    .directory_row(id, chat, identity, cx)
                    .into_any_element();
            }
            let checked = self.selected.contains(&id);
            let highlight = focused && self.active == Some(id);
            let button = Button::new(("recipient", id as u64))
                .custom(
                    ButtonCustomVariant::new(cx)
                        .hover(theme.secondary)
                        .active(theme.accent),
                )
                .tab_stop(false)
                .w_full()
                .h(crate::ui(42.))
                .px_2()
                .gap_3()
                .toggled(checked)
                .disabled(self.creating || (full && !checked))
                .accessibility_label(format!("{name}, {status}"))
                .debug_selector(move || format!("recipient-{id}"))
                .tooltip(name)
                .child(identity)
                .child(
                    div()
                        .w_4()
                        .text_color(theme.primary)
                        .when(checked, |el| el.child(IconName::Check)),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.toggle(id, window, cx)));
            div()
                .flex_none()
                .rounded_md()
                .border_1()
                .border_color(gpui::transparent_black())
                .when(checked, |el| el.bg(theme.accent))
                .when(highlight, |el| el.border_color(theme.primary))
                .when(highlight && !checked, |el| el.bg(theme.secondary))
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
            .gap_3()
            .id("people-body")
            .map(|el| {
                if caption == px(0.) {
                    return el.h((available - scaled(110.)).clamp(scaled(360.), scaled(490.)));
                }
                // Leave room inside the clip for the input focus ring.
                el.h((available - scaled(90.)).clamp(scaled(180.), scaled(490.)))
                    .p(crate::ui(4.))
                    .m(crate::ui(-4.))
                    .overflow_y_scroll()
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
                el.child(h_flex().flex_none().gap_1().children(tabs.into_iter().map(
                    |(id, label, blocked)| {
                        Button::new(id)
                            .small()
                            .ghost()
                            .selected(only_blocked == blocked)
                            .label(label)
                            .debug_selector(move || id.into())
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
                    },
                )))
                .when(!state.has_permission(Permission::SendMessages), |el| {
                    el.child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(gpui::text!("You don’t have permission to send messages.")),
                    )
                })
            })
            .when(matches!(self.purpose, Purpose::Fork(_)), |el| {
                el.child(div().text_base().child(gpui::text!(
                    "This starts a separate group. Previous messages stay here."
                )))
            })
            .when(!self.locked().is_empty(), |el| {
                el.child(
                    v_flex()
                        .gap_1()
                        .flex_none()
                        .child(
                            h_flex()
                                .gap_1()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(Icon::new(IconName::Lock).size_3())
                                .child(gpui::text!("Already in this conversation")),
                        )
                        .child(
                            h_flex()
                                .flex_wrap()
                                .gap_1()
                                .children(self.locked().iter().map(|&id| {
                                    let name = chat.direct_member_name(id);
                                    chat.direct_label(Destination::Peer(id), name.clone())
                                        .id(("locked", id as u64))
                                        .debug_selector(move || format!("locked-{id}"))
                                        .role(gpui::Role::Label)
                                        .aria_label(format!("{name}, already in this conversation"))
                                        .px_2()
                                        .py_1()
                                        .bg(theme.secondary)
                                        .rounded_md()
                                        .text_sm()
                                        .max_w(crate::ui(142.))
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(name.clone()).build(window, cx)
                                        })
                                })),
                        ),
                )
            })
            .child(self.search_field(&members, cx))
            .child(
                v_flex()
                    .id("people-results")
                    .flex_1()
                    .gap_0p5()
                    .min_h(crate::ui(48.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(rows)
                    .when(members.is_empty(), |el| {
                        el.child(
                            div()
                                .id("no-members")
                                .debug_selector(|| "no-members".into())
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .text_center()
                                .py_3()
                                .child(empty),
                        )
                    }),
            )
            .when(!directory, |el| el.child(self.selection(chat, cx)))
            .into_any_element()
    }
}
