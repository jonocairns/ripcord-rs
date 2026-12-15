//! Direct conversations share the channel timeline and composer, but not
//! the channel directory, roles, file delivery or voice navigation.

use gpui::{
    AppContext as _, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::InputState,
    v_flex,
};
use gpui_kit_assets::IconName;
use ripcord_client::protocol::{
    ChannelKind, DirectSummary, Permission, PresenceStatus,
    methods::{
        CreateGroup, CreateGroupParams, LeaveGroup, LeaveGroupParams, RenameGroup,
        RenameGroupParams,
    },
};

use super::{ChatView, Destination, call, member_avatar, presence_color, presence_label};

impl ChatView {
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

    pub(super) fn participants(&self) -> Option<Vec<i64>> {
        match self.destination? {
            Destination::Peer(id) => Some(vec![self.state.me.id, id]),
            Destination::Room(id) => self.state.directs.get(&id).map(|d| d.member_ids.clone()),
        }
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
            .map(|&id| self.member_name(id))
            .collect::<Vec<_>>()
            .join(", ");
        if names.is_empty() {
            "Just you".into()
        } else {
            names
        }
    }

    pub(super) fn chat_title(&self) -> String {
        match self.destination {
            Some(Destination::Peer(id)) => self.member_name(id),
            Some(Destination::Room(id)) => {
                if let Some(group) = self.state.directs.get(&id) {
                    format!("{} · {}", self.direct_name(group), group.member_ids.len())
                } else {
                    self.state
                        .channels
                        .get(&id)
                        .map(|c| format!("# {}", c.name))
                        .unwrap_or_default()
                }
            }
            None => String::new(),
        }
    }

    pub(super) fn render_inbox(&self, cx: &Context<Self>) -> Vec<gpui::AnyElement> {
        let theme = cx.theme();
        // Without a text channel there is otherwise no way back to server
        // profiles (including Unblock) from the participant-only rail.
        let back = self.destination.is_some()
            && !self
                .state
                .channels
                .values()
                .any(|c| c.kind == ChannelKind::Text);
        let mut rows = vec![
            h_flex()
                .px_2()
                .py_1()
                .flex_none()
                .justify_between()
                .when(back, |el| {
                    el.child(
                        Button::new("server-members")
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
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Direct Messages"),
                )
                .child(
                    Button::new("new-message")
                        .ghost()
                        .small()
                        .icon(IconName::Plus)
                        .accessibility_label("New message")
                        .tooltip("New message")
                        .debug_selector(|| "new-message".into())
                        .disabled(!self.state.has_permission(Permission::SendMessages))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_picker(false, window, cx)),
                        ),
                )
                .into_any_element(),
        ];
        let avatar = |id, size| {
            member_avatar(
                self.state.members.get(&id),
                &self.member_name(id),
                id,
                &self.server_url,
                size,
            )
        };
        for direct in self.state.visible_directs() {
            let id = direct.id;
            let name = self.direct_name(direct);
            let selected = self.selected == Some(id);
            let unread = self
                .state
                .read_states
                .get(&id)
                .map_or(0, |r| r.unread_count);
            let mut others = direct
                .member_ids
                .iter()
                .copied()
                .filter(|&id| id != self.state.me.id);
            let first = others.next().unwrap_or(self.state.me.id);
            let face = div().relative().flex_none().size(px(30.));
            let (face, detail) = if direct.kind == ChannelKind::Direct {
                let status = self
                    .state
                    .members
                    .get(&first)
                    .map_or(PresenceStatus::Offline, |m| m.status);
                (
                    face.child(avatar(first, 28.)).child(
                        div()
                            .absolute()
                            .right_0()
                            .bottom_0()
                            .size(px(11.))
                            .rounded_full()
                            .border_2()
                            .border_color(theme.sidebar)
                            .bg(presence_color(status, cx)),
                    ),
                    presence_label(status).to_owned(),
                )
            } else {
                let second = others.next().unwrap_or(self.state.me.id);
                (
                    face.text_xs().child(avatar(first, 19.)).child(
                        div()
                            .absolute()
                            .right_0()
                            .bottom_0()
                            .child(avatar(second, 19.)),
                    ),
                    format!("{} members", direct.member_ids.len()),
                )
            };
            let label = format!("{name}, {detail}, {unread} unread");
            rows.push(
                h_flex()
                    .id(("direct", id as u64))
                    .role(gpui::Role::ListItem)
                    .aria_label(SharedString::from(label))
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
                                div()
                                    .truncate()
                                    .text_sm()
                                    .when(unread > 0 || selected, |el| {
                                        el.font_weight(FontWeight::BOLD)
                                    })
                                    .child(name),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(detail),
                            ),
                    )
                    .when(unread > 0, |el| {
                        el.child(
                            div()
                                .rounded_full()
                                .bg(theme.primary)
                                .text_color(theme.primary_foreground)
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .px_1p5()
                                .child(unread.to_string()),
                        )
                    })
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.select(Some(id), window, cx)),
                    )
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

    pub(super) fn direct_controls(&self, cx: &Context<Self>) -> Option<gpui::Div> {
        let participants = self.participants()?;
        let unavailable = participants
            .iter()
            .any(|&id| id != self.state.me.id && !self.state.can_send_direct(id));
        let group = self
            .selected
            .and_then(|id| self.state.directs.get(&id))
            .filter(|d| d.kind == ChannelKind::GroupDirect);
        Some(
            h_flex()
                .flex_none()
                .gap_1()
                .child(
                    Button::new("add-people")
                        .ghost()
                        .small()
                        .icon(IconName::Plus)
                        .accessibility_label("Add people")
                        .tooltip(if unavailable {
                            "Someone in this conversation is unavailable for a new group"
                        } else {
                            "Add people in a new group"
                        })
                        .debug_selector(|| "add-people".into())
                        .disabled(unavailable || participants.len() >= 10 || !self.can_send())
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_picker(true, window, cx)),
                        ),
                )
                .when_some(group, |el, group| {
                    let id = group.id;
                    el.child(
                        Button::new("rename-group")
                            .ghost()
                            .small()
                            .icon(IconName::Pencil)
                            .accessibility_label("Rename group")
                            .tooltip("Rename group")
                            .debug_selector(|| "rename-group".into())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.rename_group(id, window, cx)
                            })),
                    )
                    .child(
                        Button::new("leave-group")
                            .ghost()
                            .small()
                            .label("Leave")
                            .debug_selector(|| "leave-group".into())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.confirm_leave(id, window, cx)
                            })),
                    )
                }),
        )
    }

    fn open_picker(&mut self, adding: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.navigation += 1;
        self.created_group = None;
        let chat = cx.entity().downgrade();
        let mut initial = if adding {
            self.participants().unwrap_or_default()
        } else {
            vec![]
        };
        initial.retain(|&id| id != self.state.me.id);
        let selected = cx.new(|_| initial.clone());
        let name = name_field(None, window, cx);
        window.open_dialog(cx, move |dialog, window, cx| {
            let Some(view) = chat.upgrade() else {
                return dialog;
            };
            let this = view.read(cx);
            let ids = selected.read(cx).clone();
            let group = adding || ids.len() > 1;
            let eligible = ids.iter().all(|&id| this.state.can_send_direct(id));
            let valid = !ids.is_empty()
                && ids.len() <= 9
                && eligible
                && (!adding || (ids.len() >= 2 && ids.iter().any(|id| !initial.contains(id))));
            let mut members: Vec<_> = this
                .state
                .members
                .values()
                .filter(|m| this.state.can_send_direct(m.id))
                .collect();
            members.sort_by_key(|m| m.name.to_lowercase());
            let picks = members.into_iter().map(|member| {
                let id = member.id;
                let selected = selected.clone();
                let checked = ids.contains(&id);
                Checkbox::new(("recipient", id as u64))
                    .checked(checked)
                    .debug_selector(move || format!("recipient-{id}"))
                    .label(format!(
                        "{} · {}",
                        member.name,
                        presence_label(member.status)
                    ))
                    .disabled((ids.len() >= 9 && !checked) || initial.contains(&id))
                    .on_click(move |checked, window, cx| {
                        selected.update(cx, |ids, cx| {
                            ids.retain(|&member| member != id);
                            if *checked && ids.len() < 9 {
                                ids.push(id);
                            }
                            cx.notify();
                        });
                        window.refresh();
                    })
            });
            let recipients = ids
                .iter()
                .map(|&id| this.member_name(id))
                .collect::<Vec<_>>()
                .join(", ");
            let title = if adding {
                "Start new group"
            } else {
                "New message"
            };
            let footer = if group { "Start new group" } else { "Message" };
            let chat = chat.clone();
            let name = name.clone();
            let to = if ids.is_empty() {
                "Choose up to 9 people".into()
            } else {
                format!("To: {recipients}")
            };
            let explanation = "You’ll start a separate group with no previous messages or files.";
            let unavailable =
                "Someone is unavailable. Start a new message with different recipients.";
            let content = v_flex()
                .gap_3()
                .child(div().text_sm().child(to))
                .child(
                    v_flex()
                        .id("recipients")
                        .max_h((window.viewport_size().height * 0.35).min(px(300.)))
                        .overflow_y_scroll()
                        .gap_2()
                        .children(picks),
                )
                .when(group, |el| {
                    el.child(crate::connect::field(
                        "Group name (optional, up to 64 characters)",
                        &name,
                    ))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(explanation),
                    )
                })
                .when(!eligible, |el| {
                    el.child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().danger)
                            .child(unavailable),
                    )
                });
            let confirm = Button::new("confirm-recipients")
                .primary()
                .label(footer)
                .disabled(!valid)
                .debug_selector(|| "confirm-recipients".into())
                .on_click(move |_, window, cx| {
                    let name = group_name(&name, cx);
                    window.close_dialog(cx);
                    chat.update(cx, |this, cx| {
                        if group {
                            this.create_group(ids.clone(), name, window, cx);
                        } else if let Some(&peer) = ids.first() {
                            this.message_peer(peer, window, cx);
                        }
                    })
                    .ok();
                });
            let actions = h_flex()
                .justify_end()
                .gap_2()
                .child(cancel())
                .child(confirm);
            dialog
                .centered()
                .title(title)
                .w(px(444.))
                .child(content.child(actions))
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
            .placeholder("Group name")
            .validate(|text, _| text.chars().count() <= 64)
    })
}

fn group_name(field: &Entity<InputState>, cx: &gpui::App) -> Option<String> {
    let name = field.read(cx).value().trim().to_owned();
    (!name.is_empty()).then_some(name)
}
