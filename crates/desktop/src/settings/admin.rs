//! Inline channel and role editors. Only the expanded row owns the inputs;
//! collapsed rows keep their unsaved values until settings closes.
use super::*;
use gpui_component::{
    menu::{DropdownMenu, PopupMenuItem},
    switch::Switch,
};
use ripcord_client::protocol::{Channel, Role};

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
    let detail = detail.into();
    confirm_with_detail(
        view,
        title,
        move |_, _| detail.clone(),
        action,
        window,
        cx,
        apply,
    );
}

pub(super) fn confirm_with_detail(
    view: &WeakEntity<SettingsView>,
    title: String,
    detail: impl Fn(&SettingsView, &gpui::App) -> SharedString + 'static,
    action: &'static str,
    window: &mut Window,
    cx: &mut gpui::App,
    apply: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + Copy + 'static,
) {
    let view = view.clone();
    let approval = cx.focus_handle();
    window.open_alert_dialog(cx, move |dialog, window, cx| {
        let Some(settings) = view.upgrade() else {
            return dialog;
        };
        let approval = approval.clone();
        let click = view.clone();
        let key = view.clone();
        dialog
            .centered()
            .width(crate::ui_px(420., cx).min(window.viewport_size().width - crate::ui_px(24., cx)))
            .title(title.clone())
            .description(detail(settings.read(cx), cx))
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
    valid: bool,
    cx: &Context<SettingsView>,
    cancel: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
    save: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
) -> gpui::Div {
    controls::save_bar(
        Button::new("cancel-edit")
            .label("Cancel")
            .debug_selector(|| "cancel-edit".into())
            .on_click(cx.listener(move |this, _, w, cx| cancel(this, w, cx))),
        Button::new("save-edit")
            .label(label)
            .disabled(!valid)
            .debug_selector(|| "save-edit".into())
            .on_click(cx.listener(move |this, _, w, cx| save(this, w, cx))),
        cx,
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
    fn channel_error(&self, cx: &gpui::App) -> Option<&'static str> {
        if !(2..=27).contains(&value(&self.inputs.channel_name, cx).chars().count()) {
            Some("Use 2 to 27 characters for the channel name.")
        } else if value(&self.inputs.channel_topic, cx).chars().count() > 128 {
            Some("Use up to 128 characters for the topic.")
        } else {
            None
        }
    }

    fn role_error(&self, cx: &gpui::App) -> Option<&'static str> {
        if !(1..=26).contains(&value(&self.inputs.role_name, cx).chars().count()) {
            Some("Use 1 to 26 characters for the role name.")
        } else if crate::parse_color(&value(&self.inputs.role_color, cx)).is_none() {
            Some("Use a hex colour like #5865f2.")
        } else {
            None
        }
    }

    pub(super) fn admin_actions(&self, cx: &Context<Self>) -> Option<gpui::Div> {
        match self.page {
            Page::Channels
                if !self.channel_access
                    && self.state.has_permission(Permission::ManageChannels) =>
            {
                let id = self.channel?;
                self.channel_dirty(self.state.channels.get(&id)?, cx)
                    .then(|| {
                        editor_actions(
                            "Save channel",
                            self.channel_error(cx).is_none(),
                            cx,
                            move |this, w, cx| this.edit_channel(id, w, cx),
                            move |this, w, cx| this.save_channel(id, w, cx),
                        )
                    })
            }
            Page::Roles => {
                let id = self.role?;
                self.role_dirty(self.state.roles.get(&id)?, cx).then(|| {
                    editor_actions(
                        "Save role",
                        self.role_error(cx).is_none(),
                        cx,
                        move |this, w, cx| this.edit_role(id, w, cx),
                        Self::save_role,
                    )
                })
            }
            _ => None,
        }
    }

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
        if self.saving_override() {
            window.push_notification(
                Notification::info("Wait for the permission change to finish."),
                cx,
            );
            return;
        }
        if self.override_view.dirty() {
            confirm(
                &cx.weak_entity(),
                "Discard permission changes?".into(),
                "The channel will keep its saved overrides.",
                "Discard",
                window,
                cx,
                move |this, w, cx| {
                    this.override_view = Default::default();
                    this.toggle_channel(id, w, cx);
                },
            );
            return;
        }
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
            .label("New channel")
            .text_color(palette(cx).accent)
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
                .child(page_title(
                    Page::Channels,
                    "Organise conversations and manage who can join each channel.",
                    cx,
                ))
                .when(categories, |el| {
                    el.child(
                        Button::new("new-category")
                            .cursor_pointer()
                            .primary()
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
                        .mt(space::LG)
                        .gap(space::XS)
                        .type_role(Type::Section)
                        .text_color(colors.secondary)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(format!("{name}  {}", ids.len())),
                        )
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
                        controls::summary_row(
                            ("admin-channel", id as u64),
                            icon,
                            &c.name,
                            summary,
                            open,
                            h_flex()
                                .gap(space::SM)
                                .type_role(Type::Caption)
                                .when(unsaved, |el| el.child(unsaved_marker("channel", id, cx)))
                                .when(c.private, |el| {
                                    el.child(IconName::Lock)
                                        .when(!compact, |el| el.child("Private"))
                                }),
                            cx,
                        )
                        .flex_1()
                        .disabled(!editable)
                        .when(unsaved, |b| {
                            b.accessibility_label(format!("{}, unsaved changes", c.name))
                        })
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
                                        menu.item(delete_item(
                                            &view,
                                            "Delete channel",
                                            format!("Delete {name}?"),
                                            move |this, w, cx| this.delete_channel(id, w, cx),
                                        ))
                                    },
                                ),
                        )
                    });
                if open && self.reveal_editor {
                    if compact || self.channel_access {
                        self.channel_scroll.scroll_to_top_of_item(rows.len());
                    } else {
                        self.channel_scroll.scroll_to_item(rows.len());
                    }
                }
                rows.push(
                    v_flex()
                        .flex_none()
                        .border_t_1()
                        .border_color(colors.rule)
                        .child(header)
                        .when(open, |el| {
                            el.child(self.channel_editor(c, compact, up, down, cx))
                        })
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

    fn channel_editor(
        &self,
        c: &Channel,
        compact: bool,
        up: bool,
        down: bool,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let channel_id = c.id;
        let s = &self.state;
        let colors = palette(cx);
        let manage = s.has_permission(Permission::ManageChannels);
        let overrides = s.has_permission(Permission::ManageChannelPermissions);
        let tab = |id: &'static str, label: &'static str, access: bool| {
            segment(id, label, self.channel_access == access, cx)
                .small()
                .disabled(!access && (self.override_view.dirty() || self.saving_override()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.focus.focus(window, cx);
                    this.channel_access = access;
                    cx.notify();
                }))
        };
        let access = !manage || self.channel_access;
        controls::rail(cx)
            .when(manage, |el| {
                el.child(
                    segment_group("channel-view", "Channel view", cx)
                        .self_start()
                        .child(tab("channel-details", "Details", false))
                        .child(tab("channel-access", "Access", true)),
                )
            })
            .when(!access, |el| {
                el.child(field("Channel name", &self.inputs.channel_name))
                    .child(field("Description", &self.inputs.channel_topic))
                    .when_some(self.channel_error(cx), |el, error| {
                        el.child(validation_hint(error, cx))
                    })
                    .when(up || down, |el| {
                        el.child(
                            setting_row(
                                "Channel order",
                                "Within this category. Moves apply immediately.",
                                cx,
                            )
                            .border_t_1()
                            .border_color(colors.rule)
                            .pt(space::MD)
                            .child(
                                h_flex()
                                    .gap(space::XS)
                                    .child(
                                        Button::new("channel-up")
                                            .outline()
                                            .label("Up")
                                            .disabled(!up)
                                            .on_click(cx.listener(move |this, _, w, cx| {
                                                this.move_channel(channel_id, -1, w, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new("channel-down")
                                            .outline()
                                            .label("Down")
                                            .disabled(!down)
                                            .on_click(cx.listener(move |this, _, w, cx| {
                                                this.move_channel(channel_id, 1, w, cx)
                                            })),
                                    ),
                            ),
                        )
                    })
                    .child(
                        setting_row(
                            "Private channel",
                            "Changes who can see this channel immediately.",
                            cx,
                        )
                        .border_t_1()
                        .border_color(colors.rule)
                        .pt(space::MD)
                        .child(
                            Button::new("change-privacy")
                                .outline()
                                .label(if c.private {
                                    "Make public"
                                } else {
                                    "Make private"
                                })
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    if let Some(channel) = this.state.channels.get(&channel_id) {
                                        this.confirm_privacy(channel_id, !channel.private, w, cx);
                                    }
                                })),
                        ),
                    )
            })
            .when(access, |el| {
                let visibility = if c.private {
                    "Only owners and members granted View can see this channel."
                } else {
                    "Everyone can see this channel. Overrides only apply when private."
                };
                let title = if manage || c.private {
                    "Private channel"
                } else {
                    "Public channel"
                };
                el.child(setting_row(title, visibility, cx).when(manage, |row| {
                    row.child(
                        div().debug_selector(|| "channel-private".into()).child(
                            Switch::new("channel-private")
                                .checked(c.private)
                                .disabled(self.override_view.dirty() || self.saving_override())
                                .color(colors.accent)
                                .accessibility_label("Private channel")
                                .on_change(cx.listener(move |this, checked: &bool, w, cx| {
                                    this.confirm_privacy(channel_id, *checked, w, cx)
                                })),
                        ),
                    )
                }))
            })
            .when(access && overrides, |el| {
                el.child(self.render_overrides(c, compact, cx))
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

    pub(super) fn render_roles(&self, compact: bool, cx: &Context<Self>) -> gpui::AnyElement {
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
            let permissions = if owner { "All permissions".into() } else if count == 1 {
                "1 permission".into()
            } else {
                format!("{count} permissions")
            };
            let members = self.state.members.values().filter(|m| !m.banned && m.role_ids.contains(&id)).count();
            let mut summary = format!("{members} member{}", if members == 1 {""} else {"s"});
            if compact {summary.push_str(&format!(" · {permissions}"));}
            let deletable = !role.is_persistent && !role.is_default;
            let view = cx.entity().downgrade();
            let header = h_flex()
                .gap(space::SM)
                .child(
                    controls::summary_row(("admin-role", id as u64),
                        controls::role_icon(crate::parse_color(&role.color).unwrap_or(colors.secondary)),
                        &role.name, &summary, open,
                        h_flex().gap(space::SM).type_role(Type::Caption)
                            .when(unsaved, |el| el.child(unsaved_marker("role", id, cx)))
                            .when(role.is_default, |el| el.child(badge("Default")))
                            .when(owner, |el| el.child(IconName::Lock).when(!compact, |el| el.child(badge("Permissions locked"))))
                            .when(!compact, |el| el.child(permissions)), cx)
                    .flex_1()
                    .when(unsaved, |b| b.accessibility_label(format!("{}, unsaved changes", role.name)))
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
            v_flex().flex_none().border_t_1().border_color(colors.rule)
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
                    .child(page_title(
                        Page::Roles,
                        "New members get the default role. Expand a role to edit its permissions.",
                        cx,
                    ))
                    .child(
                        Button::new("create-role")
                            .debug_selector(|| "create-role".into())
                            .cursor_pointer()
                            .primary()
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
        let owner = role.id == OWNER_ROLE_ID;
        let error = self.role_error(cx);
        let name = value(&self.inputs.role_name, cx);
        let hex = value(&self.inputs.role_color, cx);
        let color = crate::parse_color(&hex);
        let enabled = if owner {
            Permission::ALL.len()
        } else {
            self.role_permissions.len()
        };
        controls::rail(cx)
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
