//! Inline channel and role editors. Only the expanded row owns the inputs;
//! collapsed rows keep their unsaved values until settings closes.
use super::*;
use crate::chat::DirectNames;
use gpui_component::{
    menu::{DropdownMenu, PopupMenuItem},
    switch::Switch,
};
use ripcord_client::protocol::{Channel, Role};

pub(super) enum OverrideRequest {
    Load,
    Set(SetChannelOverrideParams),
    Remove(ChannelOverrideSubject),
}

fn item(
    view: &WeakEntity<SettingsView>,
    label: impl Into<SharedString>,
    run: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
) -> PopupMenuItem {
    let view = view.clone();
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        view.update(cx, |this, cx| run(this, window, cx)).ok();
    })
}

fn more(id: (&'static str, u64), label: &'static str) -> Button {
    Button::new(id)
        .cursor_pointer()
        .small()
        .ghost()
        .icon(IconName::Ellipsis)
        .tooltip(label)
        .accessibility_label(label)
}

/// The stock alert treats Enter as approval even with Cancel focused.
pub(super) fn confirm(
    view: &WeakEntity<SettingsView>,
    title: String,
    detail: impl Into<SharedString>,
    action: &'static str,
    window: &mut Window,
    cx: &mut gpui::App,
    apply: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + Copy + 'static,
) {
    let view = view.clone();
    let detail = detail.into();
    let approval = cx.focus_handle();
    window.open_alert_dialog(cx, move |dialog, window, cx| {
        let approval = approval.clone();
        let click = view.clone();
        let key = view.clone();
        dialog
            .centered()
            .width(crate::ui_px(420., cx).min(window.viewport_size().width - crate::ui_px(24., cx)))
            .title(title.clone())
            .description(detail.clone())
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("cancel-admin")
                            .label("Cancel")
                            .on_click(|_, w, cx| w.close_dialog(cx)),
                    )
                    .child(
                        Button::new("confirm-admin")
                            .label(action)
                            .debug_selector(|| "confirm-admin".into())
                            .danger()
                            .track_focus(&approval)
                            .on_click(move |_, w, cx| {
                                w.close_dialog(cx);
                                click.update(cx, |this, cx| apply(this, w, cx)).ok();
                            }),
                    ),
            )
            .on_ok(move |_, window, cx| {
                if approval.is_focused(window) {
                    key.update(cx, |this, cx| apply(this, window, cx)).ok();
                }
                true
            })
    });
}

fn delete_item(
    view: &WeakEntity<SettingsView>,
    label: &'static str,
    title: String,
    delete: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + Copy + 'static,
) -> PopupMenuItem {
    let view = view.clone();
    PopupMenuItem::new(label)
        .icon(IconName::Trash)
        .danger()
        .on_click(move |_, window, cx| {
            confirm(
                &view,
                title.clone(),
                "This can’t be undone.",
                "Delete",
                window,
                cx,
                delete,
            );
        })
}

fn chevron(open: bool) -> IconName {
    if open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    }
}

fn editor_row(open: bool, cx: &gpui::App) -> gpui::Div {
    v_flex().flex_none().when(open, |el| {
        el.rounded(radius::PANEL)
            .bg(palette(cx).raised)
            .px(space::LG)
            .pt(space::XS)
            .pb(space::LG)
            .gap(space::XS)
    })
}

fn row_header(
    id: (&'static str, u64),
    name: &str,
    summary: &str,
    open: bool,
    unsaved: bool,
    cx: &gpui::App,
) -> Button {
    let mut label = if open || summary.is_empty() {
        name.to_owned()
    } else {
        format!("{name}, {summary}")
    };
    if unsaved {
        label.push_str(", Unsaved");
    }
    let colors = palette(cx);
    Button::new(id)
        .custom(
            ButtonCustomVariant::new(cx)
                .hover(colors.hover)
                .active(colors.selected),
        )
        .flex_1()
        .min_w_0()
        .px_0()
        .h(ui(if open {
            44.
        } else if summary.is_empty() {
            38.
        } else {
            50.
        }))
        .debug_selector(move || format!("{}-{}", id.0, id.1))
        .accessibility_label(label)
        .toggled(open)
}

fn row_text(
    leading: impl IntoElement,
    name: &str,
    summary: &str,
    open: bool,
    cx: &gpui::App,
) -> gpui::Div {
    let colors = palette(cx);
    v_flex()
        .flex_1()
        .min_w_0()
        .child(
            h_flex().gap(space::SM).child(leading).child(
                div()
                    .min_w_0()
                    .truncate()
                    .type_role(if open { Type::Title } else { Type::Label })
                    .text_color(if open { colors.heading } else { colors.body })
                    .child(name.to_owned()),
            ),
        )
        .when(!open && !summary.is_empty(), |el| {
            el.child(
                div()
                    .truncate()
                    .type_role(Type::Caption)
                    .text_color(colors.secondary)
                    .child(summary.to_owned()),
            )
        })
}

fn unsaved_marker(kind: &'static str, id: i64, cx: &gpui::App) -> gpui::Div {
    div()
        .flex_none()
        .debug_selector(move || format!("draft-{kind}-{id}"))
        .type_role(Type::Caption)
        .text_color(palette(cx).accent)
        .child("Unsaved")
}

pub(super) fn validation_hint(error: &'static str, cx: &gpui::App) -> gpui::Div {
    div()
        .type_role(Type::Caption)
        .text_color(palette(cx).danger)
        .child(error)
}

fn editor_actions(
    label: &'static str,
    dirty: bool,
    valid: bool,
    cx: &Context<SettingsView>,
    cancel: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
    save: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
) -> gpui::Div {
    h_flex()
        .gap(space::SM)
        .flex_wrap()
        .justify_end()
        .child(
            Button::new("cancel-edit")
                .ghost()
                .label("Cancel")
                .debug_selector(|| "cancel-edit".into())
                .disabled(!dirty)
                .on_click(cx.listener(move |this, _, w, cx| cancel(this, w, cx))),
        )
        .child(
            Button::new("save-edit")
                .primary()
                .label(label)
                .disabled(!dirty || !valid)
                .debug_selector(|| "save-edit".into())
                .on_click(cx.listener(move |this, _, w, cx| save(this, w, cx))),
        )
}

// Compare both live inputs and collapsed drafts to the latest server state.
// A save can arrive after the user has already closed the row.
pub(super) fn channel_changed(c: &Channel, name: &str, topic: &str) -> bool {
    name != c.name.trim() || topic != c.topic.as_deref().unwrap_or_default().trim()
}

pub(super) fn role_changed(
    role: &Role,
    name: &str,
    color: &str,
    permissions: &[Permission],
) -> bool {
    name != role.name.trim()
        || color != role.color.trim()
        || permissions.len() != role.permissions.len()
        || permissions.iter().any(|p| !role.permissions.contains(p))
}

impl SettingsView {
    fn prompt_name(
        &self,
        title: &'static str,
        initial: &str,
        max: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
        submit: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + Copy + 'static,
    ) {
        let input = self.inputs.new_name.clone();
        input.update(cx, |i, cx| i.set_value(initial.to_owned(), window, cx));
        let action = if initial.is_empty() {
            "Create"
        } else {
            "Rename"
        };
        let view = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |dialog, window, cx| {
            let view = view.clone();
            let length = value(&input, cx).chars().count();
            dialog
                .confirm()
                .centered()
                .width(
                    crate::ui_px(420., cx)
                        .min(window.viewport_size().width - crate::ui_px(24., cx)),
                )
                .title(title)
                .child(field("Name", &input))
                .child(
                    div()
                        .type_role(Type::Caption)
                        .text_color(if length > max {
                            palette(cx).danger
                        } else {
                            palette(cx).secondary
                        })
                        .child(format!("Use 1 to {max} characters.")),
                )
                .ok_text(action)
                .on_ok(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        if !(1..=max).contains(&value(&this.inputs.new_name, cx).chars().count()) {
                            this.inputs.new_name.update(cx, |i, cx| i.focus(window, cx));
                            return false;
                        }
                        submit(this, window, cx);
                        true
                    })
                    .unwrap_or(true)
                })
        });
        let input = self.inputs.new_name.clone();
        window.on_next_frame(move |window, cx| input.update(cx, |i, cx| i.focus(window, cx)));
    }

    pub(super) fn channel_dirty(&self, c: &Channel, cx: &gpui::App) -> bool {
        channel_changed(
            c,
            &value(&self.inputs.channel_name, cx),
            &value(&self.inputs.channel_topic, cx),
        )
    }

    pub(super) fn toggle_channel(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        if let Some(old) = self.channel.take() {
            if self
                .state
                .channels
                .get(&old)
                .is_some_and(|c| self.channel_dirty(c, cx))
            {
                self.channel_drafts.insert(
                    old,
                    (
                        value(&self.inputs.channel_name, cx),
                        value(&self.inputs.channel_topic, cx),
                    ),
                );
            }
            if old == id {
                cx.notify();
                return;
            }
        }
        self.edit_channel(id, window, cx);
        self.reveal_editor = true;
    }

    fn new_channel_menu(&self, id: i64, cx: &Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        Button::new(("new-channel", id as u64))
            .cursor_pointer()
            .ghost()
            .small()
            .icon(IconName::Plus)
            .accessibility_label("New channel")
            .tooltip("New channel")
            .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |mut menu, _, _| {
                for (kind, label, title, icon) in [
                    (
                        ChannelKind::Text,
                        "Text channel",
                        "New text channel",
                        IconName::Hash,
                    ),
                    (
                        ChannelKind::Voice,
                        "Voice channel",
                        "New voice channel",
                        IconName::Volume2,
                    ),
                ] {
                    menu = menu.item(
                        item(&view, label, move |this, w, cx| {
                            this.prompt_name(title, "", 27, w, cx, move |this, w, cx| {
                                this.create_channel(id, kind, w, cx)
                            });
                        })
                        .icon(icon),
                    );
                }
                menu
            })
    }

    fn category_menu(&self, id: i64, up: bool, down: bool, cx: &Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        let name = self.state.categories[&id].name.clone();
        let can_delete = self.state.has_permission(Permission::ManageChannels)
            || !self
                .state
                .channels
                .values()
                .any(|c| c.category_id == Some(id));
        more(("category-actions", id as u64), "Category actions").dropdown_menu_with_anchor(
            gpui::Anchor::TopRight,
            move |menu, _, _| {
                let rename = item(&view, "Rename category", move |this, w, cx| {
                    if let Some(c) = this.state.categories.get(&id) {
                        this.prompt_name(
                            "Rename category",
                            &c.name,
                            32,
                            w,
                            cx,
                            move |this, w, cx| this.rename_category(id, w, cx),
                        );
                    }
                });
                menu.item(rename)
                    .item(
                        item(&view, "Move up", move |this, w, cx| {
                            this.move_category(id, -1, w, cx)
                        })
                        .disabled(!up),
                    )
                    .item(
                        item(&view, "Move down", move |this, w, cx| {
                            this.move_category(id, 1, w, cx)
                        })
                        .disabled(!down),
                    )
                    .separator()
                    .item(
                        delete_item(
                            &view,
                            "Delete category",
                            format!("Delete {name} and all its channels?"),
                            move |this, w, cx| this.delete_category(id, w, cx),
                        )
                        .disabled(!can_delete),
                    )
            },
        )
    }

    pub(super) fn render_channels(&self, compact: bool, cx: &Context<Self>) -> gpui::AnyElement {
        let colors = palette(cx);
        let s = &self.state;
        let categories = s.has_permission(Permission::ManageCategories);
        let channels = s.has_permission(Permission::ManageChannels);
        let editable = channels || s.has_permission(Permission::ManageChannelPermissions);
        let mut rows = vec![
            h_flex()
                .flex_none()
                .flex_wrap()
                .gap(space::SM)
                .justify_between()
                .text_color(colors.heading)
                .child(heading("Channel list"))
                .when(categories, |el| {
                    el.child(
                        Button::new("new-category")
                            .cursor_pointer()
                            .outline()
                            .icon(IconName::Plus)
                            .label("New category")
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.prompt_name(
                                    "New category",
                                    "",
                                    32,
                                    w,
                                    cx,
                                    Self::create_category,
                                )
                            })),
                    )
                })
                .into_any_element(),
        ];
        let tree = self.channel_tree();
        if tree.is_empty() {
            rows.push(div().type_role(Type::Label).text_color(colors.secondary).child(if categories {
                "No channels yet. Create a category first."
            } else {
                "No channels available. Ask a server owner to add a category or grant access."
            }).into_any_element());
        }
        for (index, (category, ids)) in tree.iter().enumerate() {
            if let Some(id) = *category {
                let name = s.categories[&id].name.clone();
                let up = index > 0 && tree[index - 1].0.is_some();
                let down = index + 1 < tree.len();
                rows.push(
                    h_flex()
                        .flex_none()
                        .mt(space::MD)
                        .gap(space::XS)
                        .type_role(Type::Section)
                        .text_color(colors.secondary)
                        .child(div().flex_1().min_w_0().truncate().child(name))
                        .when(channels, |el| el.child(self.new_channel_menu(id, cx)))
                        .when(categories, |el| {
                            el.child(self.category_menu(id, up, down, cx))
                        })
                        .into_any_element(),
                );
                if ids.is_empty() {
                    let hint = if channels {
                        "No channels here. Use + to add one."
                    } else {
                        "No visible channels."
                    };
                    rows.push(
                        div()
                            .type_role(Type::Caption)
                            .text_color(colors.secondary)
                            .child(hint)
                            .into_any_element(),
                    );
                }
            }
            for (pos, &id) in ids.iter().enumerate() {
                let c = &s.channels[&id];
                let open = self.channel == Some(id) && editable;
                let summary = c.topic.as_deref().unwrap_or_default();
                let unsaved = self.channel_drafts.contains_key(&id)
                    || (open && channels && self.channel_access && self.channel_dirty(c, cx));
                let up = category.is_some() && pos > 0;
                let down = category.is_some() && pos + 1 < ids.len();
                let view = cx.entity().downgrade();
                let icon = div()
                    .flex_none()
                    .when(open, |el| el.text_color(colors.accent))
                    .child(if c.kind == ChannelKind::Text {
                        IconName::Hash
                    } else {
                        IconName::Volume2
                    });
                let header = h_flex()
                    .gap(space::SM)
                    .child(
                        row_header(
                            ("admin-channel", id as u64),
                            &c.name,
                            summary,
                            open,
                            unsaved,
                            cx,
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .gap(space::SM)
                                .text_color(colors.secondary)
                                .child(row_text(icon, &c.name, summary, open, cx))
                                .when(unsaved, |el| el.child(unsaved_marker("channel", id, cx)))
                                .when(c.private, |el| el.child(IconName::Lock))
                                .when(editable, |el| el.child(chevron(open))),
                        )
                        .when(editable, |b| {
                            b.cursor_pointer().on_click(
                                cx.listener(move |this, _, w, cx| this.toggle_channel(id, w, cx)),
                            )
                        }),
                    )
                    .when(open && channels, |el| {
                        let name = c.name.clone();
                        el.child(
                            more(("channel-actions", id as u64), "Channel actions")
                                .dropdown_menu_with_anchor(
                                    gpui::Anchor::TopRight,
                                    move |menu, _, _| {
                                        menu.when(up || down, |m| {
                                            m.item(
                                                item(&view, "Move up", move |this, w, cx| {
                                                    this.move_channel(id, -1, w, cx)
                                                })
                                                .disabled(!up),
                                            )
                                            .item(
                                                item(&view, "Move down", move |this, w, cx| {
                                                    this.move_channel(id, 1, w, cx)
                                                })
                                                .disabled(!down),
                                            )
                                            .separator()
                                        })
                                        .item(
                                            delete_item(
                                                &view,
                                                "Delete channel",
                                                format!("Delete {name}?"),
                                                move |this, w, cx| this.delete_channel(id, w, cx),
                                            ),
                                        )
                                    },
                                ),
                        )
                    });
                if open && self.reveal_editor {
                    self.channel_scroll.scroll_to_item(rows.len());
                }
                rows.push(
                    editor_row(open, cx)
                        .child(header)
                        .when(open, |el| el.child(self.channel_editor(c, compact, cx)))
                        .into_any_element(),
                );
            }
        }
        v_flex()
            .gap(space::XS)
            .id("admin-channels")
            .role(gpui::Role::List)
            .aria_label("Channels")
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&self.channel_scroll)
            .children(rows)
            .into_any_element()
    }

    // A checkbox sends the whole permission set. Wait for its readback before
    // enabling the next edit, so quick clicks cannot overwrite each other.
    pub(super) fn request_overrides(
        &mut self,
        request: OverrideRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(channel_id) = self.channel else {
            return;
        };
        if !self
            .state
            .has_permission(Permission::ManageChannelPermissions)
        {
            return;
        }
        let client = self.client.clone();
        let response = net::spawn(cx, async move {
            match request {
                OverrideRequest::Load => (),
                OverrideRequest::Set(params) => {
                    client.request::<SetChannelOverride>(params).await?;
                }
                OverrideRequest::Remove(subject) => {
                    client.request::<DeleteChannelOverride>(subject).await?;
                }
            }
            client
                .request::<GetChannelOverrides>(ChannelIdParams { channel_id })
                .await
        });
        self.override_error = None;
        self.override_request = Some(cx.spawn_in(window, async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                this.override_request = None;
                if this.channel == Some(channel_id) {
                    match result {
                        Ok(rows) => this.overrides = rows,
                        Err(error) => this.override_error = Some(crate::connect::describe(&error)),
                    }
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    fn channel_editor(&self, c: &Channel, compact: bool, cx: &Context<Self>) -> gpui::Div {
        let channel_id = c.id;
        let s = &self.state;
        let colors = palette(cx);
        let manage = s.has_permission(Permission::ManageChannels);
        let overrides = s.has_permission(Permission::ManageChannelPermissions);
        let busy = self.override_request.is_some();
        let ready = !busy && self.override_error.is_none();
        let permissions: &'static [ChannelPermission] = if c.kind == ChannelKind::Voice {
            &ChannelPermission::ALL
        } else {
            &[
                ChannelPermission::ViewChannel,
                ChannelPermission::SendMessages,
            ]
        };
        let chat = self.chat.upgrade().unwrap();
        let role_names = DirectNames::from_names(s.roles.values().map(|r| (r.id, r.name.as_str())));
        let override_rows = self.overrides.iter().map(|o| {
            let subject = ChannelOverrideSubject {
                channel_id,
                role_id: o.role_id,
                user_id: o.user_id,
            };
            let name = match (o.role_id, o.user_id) {
                (Some(id), _) => s.roles.get(&id).map_or_else(
                    || format!("Role #{id}"),
                    |r| format!("Role: {}", role_names.resolve(id, &r.name)),
                ),
                (_, Some(id)) => format!("User: {}", chat.read(cx).direct_member_name(id)),
                _ => "Unknown".into(),
            };
            let key = o.role_id.map_or(o.user_id.unwrap_or(0) * 2, |r| r * 2 + 1);
            // Older text overrides can contain invisible voice grants. Drop them on edit.
            let allowed: Vec<_> = o.permissions.iter().copied().filter(|p| permissions.contains(p)).collect();
            let title = format!("Remove override for {name}?");
            let consequence = if subject.user_id.is_some() {
                format!("Their roles will decide access to {} again. They may gain or lose access when it’s private.", c.name)
            } else {
                format!("This role will no longer grant access to {} when it’s private. Other overrides still apply.", c.name)
            };
            v_flex()
                .gap(space::XS)
                .child(
                    h_flex()
                        .gap(space::SM)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_ellipsis_start()
                                .type_role(Type::Label)
                                .text_color(colors.heading)
                                .child(name),
                        )
                        .child(
                            Button::new(("override-delete", key as u64))
                                .ghost()
                                .compact()
                                .label("Remove")
                                .disabled(!ready)
                                .debug_selector(move || format!("override-delete-{key}"))
                                .text_color(colors.danger)
                                .on_click(cx.listener(move |_, _, window, cx| {
                                    confirm(
                                        &cx.weak_entity(), title.clone(), consequence.clone(),
                                        "Remove", window, cx,
                                        move |this, w, cx| this.request_overrides(OverrideRequest::Remove(subject), w, cx),
                                    )
                                })),
                        ),
                )
                .child(h_flex().flex_wrap().gap(space::MD).children(
                    permissions.iter().copied().map(|p| {
                        let on = allowed.contains(&p);
                        let allowed = allowed.clone();
                        Checkbox::new(SharedString::from(format!("override-{key}-{p:?}")))
                            .label(channel_permission_label(p))
                            .debug_selector(move || format!("override-{key}-{p:?}"))
                            .checked(on)
                            .disabled(!ready)
                            .on_click(cx.listener(move |this, checked: &bool, window, cx| {
                                let mut next: Vec<_> =
                                    allowed.iter().copied().filter(|x| *x != p).collect();
                                if *checked {
                                    next.push(p);
                                }
                                let change = SetChannelOverrideParams { subject, permissions: next };
                                this.request_overrides(OverrideRequest::Set(change), window, cx)
                            }))
                    }),
                ))
        });
        let tab = |id: &'static str, label: &'static str, access: bool| {
            segment(id, label, self.channel_access == access, cx)
                .small()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.focus.focus(window, cx);
                    this.channel_access = access;
                    cx.notify();
                }))
        };
        let access = !manage || self.channel_access;
        v_flex()
            .gap(space::MD)
            .when(manage, |el| {
                el.child(
                    segment_group("channel-view", "Channel view", cx)
                        .self_start()
                        .child(tab("channel-details", "Details", false))
                        .child(tab("channel-access", "Access", true)),
                )
            })
            .when(!access, |el| {
                let name = value(&self.inputs.channel_name, cx);
                let topic = value(&self.inputs.channel_topic, cx);
                let changed = channel_changed(c, &name, &topic);
                let error = if !changed {
                    None
                } else if !(2..=27).contains(&name.chars().count()) {
                    Some("Use 2 to 27 characters for the channel name.")
                } else if topic.chars().count() > 128 {
                    Some("Use up to 128 characters for the topic.")
                } else {
                    None
                };
                el.child(
                    h_flex()
                        .gap(space::MD)
                        .when(compact, |el| el.flex_col().items_stretch())
                        .child(if compact {
                            field("Name", &self.inputs.channel_name).into_any_element()
                        } else {
                            inline_field("Name", &self.inputs.channel_name).into_any_element()
                        })
                        .child(if compact {
                            field("Topic", &self.inputs.channel_topic).into_any_element()
                        } else {
                            inline_field("Topic", &self.inputs.channel_topic).into_any_element()
                        }),
                )
                .when_some(error, |el, error| el.child(validation_hint(error, cx)))
                .child(editor_actions(
                    "Save channel",
                    changed,
                    error.is_none(),
                    cx,
                    move |this, w, cx| this.edit_channel(channel_id, w, cx),
                    move |this, w, cx| this.save_channel(channel_id, w, cx),
                ))
            })
            .when(access, |el| {
                let visibility = if c.private {
                    "Only owners and members granted View can see this channel. Access changes apply immediately."
                } else {
                    "Everyone can see this channel. Changes save immediately, but overrides only apply when private."
                };
                let title = if manage || c.private { "Private channel" } else { "Public channel" };
                el.child(setting_row(title, visibility, cx).when(manage, |row| {
                        row.child(
                            div().debug_selector(|| "channel-private".into()).child(
                                Switch::new("channel-private")
                                    .checked(c.private)
                                    .color(colors.accent)
                                    .accessibility_label("Private channel")
                                    .on_change(cx.listener(
                                        move |this, checked: &bool, w, cx| {
                                            this.confirm_privacy(channel_id, *checked, w, cx)
                                        },
                                    )),
                            ),
                        )
                }))
            })
            .when(access && overrides, |el| {
                let note = |text: &'static str| div().type_role(Type::Caption).text_color(colors.secondary).child(text);
                el.child(
                    h_flex()
                        .border_t_1().border_color(colors.rule).pt(space::MD)
                        .justify_between()
                        .flex_wrap()
                        .text_color(colors.heading)
                        .child(heading("Permission overrides"))
                        .when(ready, |el| el.child(self.override_picker(c, permissions, role_names.clone(), cx)))
                        .when(busy, |el| el.child(note("Updating…")))
                        .when(self.override_error.is_some(), |el| {
                            el.child(Button::new("reload-overrides").outline().small().label("Reload")
                                .on_click(cx.listener(|this, _, w, cx| this.request_overrides(OverrideRequest::Load, w, cx))))
                        }),
                )
                .child(note("Role grants combine. A person’s override replaces all their role overrides. Server permissions still apply."))
                .when(c.kind == ChannelKind::Voice, |el| el.child(note("Joining voice requires View, Join and the server’s Join voice channels permission.")))
                .when_some(self.override_error.clone(), |el, error| {
                    el.child(div().text_color(colors.danger).child(error))
                })
                .when(ready && self.overrides.is_empty(), |el| {
                    el.child(div().type_role(Type::Label).child("No overrides. Add a role or person to grant access."))
                })
                .children(override_rows)
            })
    }

    /// Asks before changing who can see a channel, saying who gains or loses
    /// it. Overrides are left as they are either way.
    fn confirm_privacy(
        &mut self,
        channel_id: i64,
        private: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(c) = self.state.channels.get(&channel_id) else {
            return;
        };
        let name = if c.kind == ChannelKind::Text {
            format!("#{}", c.name)
        } else {
            c.name.clone()
        };
        let what = if c.kind == ChannelKind::Text {
            "see this channel and its message history"
        } else {
            "see this channel. Joining also requires voice permissions"
        };
        let (title, detail, ok) = if private {
            (
                format!("Make {name} private?"),
                format!(
                    "Only owners and people granted View will {what}. Existing overrides stay as they are."
                ),
                "Make private",
            )
        } else {
            (
                format!("Make {name} public?"),
                format!(
                    "Everyone on {} will be able to {what}. Its overrides stay and apply again if you make it private.",
                    self.state.server.name
                ),
                "Make public",
            )
        };
        confirm(
            &cx.weak_entity(),
            title,
            detail,
            ok,
            window,
            cx,
            move |this, window, cx| {
                this.update_channel(
                    UpdateChannelParams {
                        channel_id,
                        private: Some(private),
                        ..Default::default()
                    },
                    window,
                    cx,
                )
            },
        );
    }

    fn override_picker(
        &self,
        channel: &Channel,
        permissions: &'static [ChannelPermission],
        role_names: DirectNames,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let channel_id = channel.id;
        let grants = if channel.kind == ChannelKind::Voice {
            "All voice channel permissions"
        } else {
            "View and Send messages"
        };
        let detail = format!(
            "{grants} start enabled for {}. They apply immediately when private. Server permissions still apply.",
            channel.name
        );
        let view = cx.entity().downgrade();
        Button::new(("add-override", channel_id as u64))
            .debug_selector(|| "add-override".into())
            .ghost()
            .small()
            .icon(IconName::Plus)
            .label("Add override")
            .text_color(palette(cx).accent)
            .accessibility_label("Add permission override")
            .tooltip("Choose a role or person")
            .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |mut menu, window, cx| {
                let Some(entity) = view.upgrade() else {
                    return menu;
                };
                let this = entity.read(cx);
                let Some(chat) = this.chat.upgrade() else {
                    return menu;
                };
                let mut roles: Vec<_> = this
                    .state
                    .roles
                    .values()
                    .filter(|r| r.id != OWNER_ROLE_ID)
                    .map(|r| (role_names.resolve(r.id, &r.name).to_owned(), r.id))
                    .collect();
                let mut members: Vec<_> = this
                    .state
                    .members
                    .values()
                    .filter(|m| !m.role_ids.contains(&OWNER_ROLE_ID))
                    .map(|m| (chat.read(cx).direct_member_name(m.id), m.id))
                    .collect();
                roles.sort();
                members.sort();
                for (section, choices, is_role) in
                    [("Roles", roles, true), ("People", members, false)]
                {
                    menu = menu.label(section);
                    for (name, id) in choices {
                        let subject = ChannelOverrideSubject {
                            channel_id,
                            role_id: is_role.then_some(id),
                            user_id: (!is_role).then_some(id),
                        };
                        let present = this
                            .overrides
                            .iter()
                            .any(|o| o.user_id == subject.user_id && o.role_id == subject.role_id);
                        let title = if is_role {
                            format!("Grant the {name} role access?")
                        } else {
                            format!("Grant {name} access?")
                        };
                        let detail = detail.clone();
                        let view = view.clone();
                        let label = name.clone();
                        menu = menu.item(
                            PopupMenuItem::element(move |_, _| {
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_ellipsis_start()
                                    .child(label.clone())
                            })
                            .accessibility_label(name)
                            .on_click(move |_, w, cx| {
                                confirm(
                                    &view,
                                    title.clone(),
                                    detail.clone(),
                                    "Add override",
                                    w,
                                    cx,
                                    move |this, w, cx| {
                                        let change = SetChannelOverrideParams {
                                            subject,
                                            permissions: permissions.to_vec(),
                                        };
                                        this.request_overrides(OverrideRequest::Set(change), w, cx)
                                    },
                                )
                            })
                            .disabled(present),
                        );
                    }
                }
                let viewport = window.viewport_size();
                menu.scrollable(true)
                    .max_h(crate::ui_px(280., cx).min(viewport.height * 0.7))
                    .max_w(crate::ui_px(360., cx).min(viewport.width - crate::ui_px(24., cx)))
            })
    }

    pub(super) fn role_changes(&self, role_id: i64, cx: &gpui::App) -> UpdateRoleParams {
        UpdateRoleParams {
            role_id,
            name: value(&self.inputs.role_name, cx),
            color: value(&self.inputs.role_color, cx),
            permissions: self.role_permissions.clone(),
        }
    }

    pub(super) fn role_dirty(&self, role: &Role, cx: &gpui::App) -> bool {
        role_changed(
            role,
            &value(&self.inputs.role_name, cx),
            &value(&self.inputs.role_color, cx),
            &self.role_permissions,
        )
    }

    pub(super) fn toggle_role(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        if let Some(old) = self.role.take() {
            if self
                .state
                .roles
                .get(&old)
                .is_some_and(|r| self.role_dirty(r, cx))
            {
                self.role_drafts.insert(old, self.role_changes(old, cx));
            }
            if old == id {
                cx.notify();
                return;
            }
        }
        self.edit_role(id, window, cx);
        self.reveal_editor = true;
    }

    pub(super) fn render_roles(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let colors = palette(cx);
        let mut roles: Vec<_> = self.state.roles.values().collect();
        roles.sort_by_key(|r| r.id);
        let badge = |label: &'static str| {
            div()
                .flex_none()
                .rounded(radius::SM)
                .bg(colors.navigation)
                .text_color(colors.body)
                .px_1p5()
                .py_0p5()
                .type_role(Type::Caption)
                .child(label)
        };
        let rows = roles.into_iter().enumerate().map(|(index, role)| {
            let id = role.id;
            let open = self.role == Some(id);
            let unsaved = !open && self.role_drafts.contains_key(&id);
            if open && self.reveal_editor {
                self.role_scroll.scroll_to_item(index + 1);
            }
            let owner = id == OWNER_ROLE_ID;
            let count = if owner {
                Permission::ALL.len()
            } else {
                role.permissions.len()
            };
            let summary = if count == 1 {
                "1 permission".into()
            } else {
                format!("{count} permissions")
            };
            let deletable = !role.is_persistent && !role.is_default;
            let view = cx.entity().downgrade();
            let dot = div()
                .size(ui(10.))
                .flex_none()
                .rounded_full()
                .bg(crate::parse_color(&role.color).unwrap_or(colors.secondary));
            let header = h_flex()
                .gap(space::SM)
                .child(
                    row_header(
                        ("admin-role", id as u64),
                        &role.name,
                        &summary,
                        open,
                        unsaved,
                        cx,
                    )
                    .cursor_pointer()
                    .child(
                        h_flex()
                            .w_full()
                            .gap(space::SM)
                            .text_color(colors.secondary)
                            .child(row_text(dot, &role.name, &summary, open, cx))
                            .when(unsaved, |el| el.child(unsaved_marker("role", id, cx)))
                            .when(role.is_default, |el| el.child(badge("Default")))
                            .when(owner, |el| el.child(badge("Permissions locked")))
                            .child(chevron(open)),
                    )
                    .on_click(cx.listener(move |this, _, w, cx| this.toggle_role(id, w, cx))),
                )
                .when(open && !role.is_default && !owner, |el| {
                    let name = role.name.clone();
                    let can_grant = role.permissions.iter().all(|p| self.state.has_permission(*p));
                    el.child(
                        more(("role-actions", id as u64), "Role actions")
                            .dropdown_menu_with_anchor(
                                gpui::Anchor::TopRight,
                                move |menu, _, _| {
                                    let title = format!("Make {name} the default role?");
                                    menu.item(item(&view, "Make default", move |_, w, cx| {
                                        confirm(
                                            &cx.weak_entity(), title.clone(),
                                            "New members get this role’s saved permissions immediately. Existing members keep their roles.",
                                            "Make default", w, cx,
                                            move |this, w, cx| this.set_default_role(id, w, cx),
                                        )
                                    }).disabled(!can_grant))
                                    .when(
                                        deletable,
                                        |menu| {
                                            menu.separator().item(delete_item(
                                                &view,
                                                "Delete role",
                                                format!("Delete {name}?"),
                                                move |this, w, cx| this.delete_role(id, w, cx),
                                            ))
                                        },
                                    )
                                },
                            ),
                    )
                });
            editor_row(open, cx)
                .child(header)
                .when(open, |el| el.child(self.role_editor(role, cx)))
        });
        v_flex()
            .gap(space::XS)
            .id("admin-roles")
            .role(gpui::Role::List)
            .aria_label("Roles")
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&self.role_scroll)
            .child(
                h_flex()
                    .flex_none()
                    .flex_wrap()
                    .gap(space::SM)
                    .justify_between()
                    .text_color(colors.heading)
                    .mb(space::XS)
                    .child(section_title("Server roles", "New members get the default role. New roles appear immediately. Edits apply to all role members when you save.", cx).flex_1().min_w(ui(168.)).mb_0())
                    .child(
                        Button::new("create-role")
                            .debug_selector(|| "create-role".into())
                            .cursor_pointer()
                            .outline()
                            .label("New role")
                            .icon(IconName::Plus)
                            .on_click(cx.listener(|this, _, w, cx| this.create_role(w, cx))),
                    ),
            )
            .children(rows)
            .into_any_element()
    }

    fn role_editor(&self, role: &Role, cx: &Context<Self>) -> gpui::Div {
        let colors = palette(cx);
        let id = role.id;
        let owner = id == OWNER_ROLE_ID;
        let name = value(&self.inputs.role_name, cx);
        let hex = value(&self.inputs.role_color, cx);
        let color = crate::parse_color(&hex);
        let error = if !(1..=26).contains(&name.chars().count()) {
            Some("Use 1 to 26 characters for the role name.")
        } else if color.is_none() {
            Some("Use a hex colour like #5865f2.")
        } else {
            None
        };
        let dirty = role_changed(role, &name, &hex, &self.role_permissions);
        let enabled = if owner {
            Permission::ALL.len()
        } else {
            self.role_permissions.len()
        };
        v_flex()
            .gap(space::MD)
            .child(
                h_flex()
                    .gap(space::MD)
                    .flex_wrap()
                    .child(
                        div()
                            .flex_1()
                            .flex_basis(ui(140.))
                            .min_w_0()
                            .child(field("Name", &self.inputs.role_name)),
                    )
                    .child(
                        div()
                            .w(ui(140.))
                            .max_w_full()
                            .flex_none()
                            .child(labelled_input(
                                "Colour",
                                Input::new(&self.inputs.role_color)
                                    .aria_label("Colour")
                                    .when_some(color, |input, color| {
                                        input.suffix(
                                            div()
                                                .size(ui(15.))
                                                .rounded(radius::SM)
                                                .bg(color)
                                                .border_1()
                                                .border_color(colors.rule),
                                        )
                                    }),
                            )),
                    ),
            )
            .child(
                h_flex()
                    .gap(space::SM)
                    .flex_wrap()
                    .children(SWATCHES.iter().map(|&hex| {
                        let swatch = crate::parse_color(hex);
                        let picked = color == swatch;
                        Button::new(hex)
                            .ghost()
                            .toggled(picked)
                            .accessibility_label(format!("Colour {hex}"))
                            .tooltip(hex)
                            .debug_selector(move || format!("swatch-{hex}"))
                            .size(ui(24.))
                            .p_0()
                            .rounded(crate::ui_px(12., cx))
                            .child(
                                div()
                                    .size(ui(22.))
                                    .rounded_full()
                                    .bg(swatch.unwrap_or(colors.secondary))
                                    .border_2()
                                    .border_color(if picked {
                                        colors.heading
                                    } else {
                                        colors.raised
                                    })
                                    .when(!picked, |el| {
                                        el.hover(|el| el.border_color(colors.secondary))
                                    }),
                            )
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.inputs
                                    .role_color
                                    .update(cx, |i, cx| i.set_value(hex, w, cx));
                            }))
                    }))
                    .child(div().flex_1())
                    // The role as members see it on profiles.
                    .child(
                        h_flex()
                            .min_w_0()
                            .max_w_full()
                            .gap(space::SM)
                            .rounded(radius::CONTROL)
                            .bg(colors.chat)
                            .px(space::SM)
                            .py_0p5()
                            .debug_selector(|| "role-badge-preview".into())
                            .child(
                                div()
                                    .size(ui(7.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(color.unwrap_or(colors.secondary)),
                            )
                            .child(div().type_role(Type::Caption).truncate().child(
                                if name.is_empty() {
                                    role.name.clone()
                                } else {
                                    name
                                },
                            )),
                    ),
            )
            .when_some(error, |el, error| el.child(validation_hint(error, cx)))
            .child(
                h_flex()
                    .justify_between()
                    .flex_wrap()
                    .text_color(colors.heading)
                    .child(heading("Permissions"))
                    .child(
                        div()
                            .type_role(Type::Caption)
                            .text_color(colors.secondary)
                            .child(if owner {
                                "All permissions locked".into()
                            } else {
                                format!("{enabled} of {} enabled", Permission::ALL.len())
                            }),
                    ),
            )
            .child(
                v_flex().children(GROUPS.iter().enumerate().map(
                    |(index, (title, permissions))| {
                        let open = self.permission_groups[index];
                        let count = permissions
                            .iter()
                            .filter(|p| owner || self.role_permissions.contains(p))
                            .count();
                        v_flex()
                            .when(index > 0, |el| el.border_t_1().border_color(colors.rule))
                            .child(
                                Button::new(("permission-group", index))
                                    .cursor_pointer()
                                    .px_0()
                                    .h(ui(42.))
                                    .ghost()
                                    .toggled(open)
                                    .accessibility_label(*title)
                                    .debug_selector(move || format!("group-{title}"))
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .gap(space::SM)
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .type_role(Type::Label)
                                                    .child(*title),
                                            )
                                            .child(
                                                div()
                                                    .type_role(Type::Caption)
                                                    .text_color(colors.secondary)
                                                    .child(format!(
                                                        "{count} / {}",
                                                        permissions.len()
                                                    )),
                                            )
                                            .child(chevron(open)),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.permission_groups[index] = !open;
                                        cx.notify();
                                    })),
                            )
                            .when(open, |el| {
                                el.child(
                                    h_flex()
                                        .flex_wrap()
                                        .pb(space::MD)
                                        .gap_y(space::SM)
                                        .children(permissions.iter().copied().map(|p| {
                                            div()
                                                .debug_selector(move || {
                                                    format!("perm-{}", p.as_str())
                                                })
                                                .flex_1()
                                                .flex_basis(ui(214.))
                                                .min_w_0()
                                                .child(
                                                    Checkbox::new(SharedString::from(format!(
                                                        "perm-{}",
                                                        p.as_str()
                                                    )))
                                                    .label(permission_label(p.as_str()))
                                                    .checked(
                                                        owner || self.role_permissions.contains(&p),
                                                    )
                                                    .disabled(
                                                        owner || !self.state.has_permission(p),
                                                    )
                                                    .on_click(cx.listener(
                                                        move |this, checked: &bool, _, cx| {
                                                            this.toggle_role_permission(
                                                                p, *checked, cx,
                                                            )
                                                        },
                                                    )),
                                                )
                                        })),
                                )
                            })
                    },
                )),
            )
            .child(editor_actions(
                "Save role",
                dirty,
                error.is_none(),
                cx,
                move |this, w, cx| this.edit_role(id, w, cx),
                Self::save_role,
            ))
    }
}

/// Quick picks beside the hex field.
const SWATCHES: [&str; 8] = [
    "#ff93a8", "#ffbb80", "#ebd582", "#70d7aa", "#66c8df", "#7eadff", "#b49bff", "#e498ea",
];

use Permission::*;
const GROUPS: [(&str, &[Permission]); 4] = [
    (
        "Messages",
        &[SendMessages, ReactToMessages, UploadFiles, ManageMessages],
    ),
    (
        "Voice & video",
        &[JoinVoiceChannels, ShareScreen, EnableWebcam],
    ),
    ("Moderation", &[ManageUsers, ManageInvites, ManageRoles]),
    (
        "Server",
        &[
            ManageChannels,
            ManageChannelPermissions,
            ManageCategories,
            ManageEmojis,
            ManageSettings,
            ManageStorage,
            ManageUpdates,
            ManagePlugins,
            ExecutePluginCommands,
        ],
    ),
];
