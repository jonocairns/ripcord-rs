//! Channel overrides are whole grants, not independent switches. Only Apply
//! writes the draft; the checker and the editor use the same permission policy.
use super::*;
use crate::chat::{DirectNames, member_avatar};
use Grant::{Join, SendMessages, ShareScreen, Speak, ViewChannel, Webcam};
use gpui_component::scroll::ScrollableElement as _;
use ripcord_client::protocol::{Channel, ChannelPermission as Grant, MemberGrants};

pub(super) enum OverrideRequest {
    Load,
    Set(SetChannelOverrideParams),
    Remove(ChannelOverrideSubject),
}

#[derive(Default)]
pub(super) struct OverrideView {
    draft: Option<SetChannelOverrideParams>,
    saved: Option<Vec<Grant>>,
}

impl OverrideView {
    pub(super) fn dirty(&self) -> bool {
        self.draft
            .as_ref()
            .is_some_and(|d| self.saved.as_ref() != Some(&d.permissions))
    }
}

fn permissions(kind: ChannelKind) -> &'static [Grant] {
    if kind == ChannelKind::Voice {
        &Grant::ALL
    } else {
        &[ViewChannel, SendMessages]
    }
}

fn saved(
    rows: &[ChannelOverride],
    subject: ChannelOverrideSubject,
    kind: ChannelKind,
) -> Option<Vec<Grant>> {
    // Old text overrides can contain voice grants. Never write those back.
    rows.iter()
        .find(|o| o.role_id == subject.role_id && o.user_id == subject.user_id)
        .map(|o| {
            permissions(kind)
                .iter()
                .copied()
                .filter(|p| o.permissions.contains(p))
                .collect()
        })
}

fn server_allows(member: &MemberGrants, p: Grant) -> bool {
    match p {
        SendMessages => member.has(Permission::SendMessages),
        Join | Speak => member.has(Permission::JoinVoiceChannels),
        ShareScreen => member.has_all([Permission::JoinVoiceChannels, Permission::ShareScreen]),
        Webcam => member.has_all([Permission::JoinVoiceChannels, Permission::EnableWebcam]),
        _ => !member.banned,
    }
}

struct Target {
    subject: ChannelOverrideSubject,
    name: String,
    detail: String,
    member: Option<MemberGrants>,
}

impl Target {
    fn key(&self) -> u64 {
        self.subject.role_id.map_or_else(
            || self.subject.user_id.unwrap() as u64 * 2,
            |id| id as u64 * 2 + 1,
        )
    }

    fn icon(&self, view: &SettingsView, cx: &gpui::App) -> gpui::AnyElement {
        if let Some(id) = self.subject.role_id {
            let color =
                crate::parse_color(&view.state.roles[&id].color).unwrap_or(palette(cx).secondary);
            controls::role_icon(color).into_any_element()
        } else {
            let id = self.subject.user_id.unwrap();
            member_avatar(
                view.state.members.get(&id),
                &self.name,
                id,
                &view.origin,
                34.,
            )
        }
    }

    fn identity(&self, view: &SettingsView, cx: &gpui::App) -> gpui::Div {
        let colors = palette(cx);
        h_flex()
            .gap(space::MD)
            .child(self.icon(view, cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .type_role(Type::Title)
                            .text_color(colors.heading)
                            .child(self.name.clone()),
                    )
                    .child(note(self.detail.clone(), cx)),
            )
            .child(
                note(
                    if self.member.is_some() {
                        "Person"
                    } else {
                        "Role"
                    },
                    cx,
                )
                .bg(colors.hover)
                .rounded(radius::SM)
                .px(space::SM)
                .py(space::XS),
            )
    }

    fn inherited(&self, c: &Channel, rows: &[ChannelOverride]) -> Vec<Grant> {
        let Some(member) = &self.member else {
            return vec![];
        };
        let roles: Vec<_> = rows
            .iter()
            .filter(|o| o.role_id.is_some_and(|id| member.role_ids.contains(&id)))
            .cloned()
            .collect();
        permissions(c.kind)
            .iter()
            .copied()
            .filter(|p| member.resolve(&roles, *p))
            .collect()
    }

    // A role row describes grants, not what every holder can do. A person's
    // result also accounts for owner, ban, server and voice prerequisites.
    fn effective(&self, c: &Channel, private: bool, grants: &[Grant]) -> Vec<Grant> {
        let Some(member) = &self.member else {
            return grants.to_vec();
        };
        let rows = [ChannelOverride {
            role_id: None,
            user_id: Some(member.user_id),
            permissions: grants.to_vec(),
        }];
        let can = |p| server_allows(member, p) && member.has_channel(private, &rows, p);
        permissions(c.kind)
            .iter()
            .copied()
            .filter(|p| can(*p) && (!matches!(p, Speak | ShareScreen | Webcam) || can(Join)))
            .collect()
    }
}

fn note(text: impl Into<SharedString>, cx: &gpui::App) -> gpui::Div {
    div()
        .type_role(Type::Caption)
        .text_color(palette(cx).secondary)
        .child(text.into())
}

fn outcome(grants: &[Grant]) -> &'static str {
    if grants.is_empty() {
        "No access"
    } else if !grants.contains(&ViewChannel) {
        "Needs View"
    } else if grants.len() == Grant::ALL.len() {
        "Full access"
    } else if grants.contains(&Join) {
        if grants.contains(&Speak) {
            "Join & speak"
        } else {
            "Listen only"
        }
    } else if grants.contains(&SendMessages) {
        "Read & send"
    } else {
        "Read only"
    }
}

fn status(grants: &[Grant], compact: bool, cx: &gpui::App) -> gpui::Div {
    let colors = palette(cx);
    let (icon, color) = if !grants.contains(&ViewChannel) {
        (IconName::Lock, colors.danger)
    } else if grants.contains(&Join) && !grants.contains(&Speak) {
        (IconName::Volume2, colors.accent)
    } else if !grants.contains(&Join) && !grants.contains(&SendMessages) {
        (IconName::Hash, colors.accent)
    } else {
        (IconName::Check, colors.online)
    };
    h_flex()
        .flex_none()
        .gap(space::XS)
        .type_role(Type::Section)
        .text_color(color)
        .when(!compact, |el| el.child(icon))
        .child(outcome(grants))
}

fn explain(c: &Channel, grants: &[Grant]) -> String {
    if !grants.contains(&ViewChannel) {
        return "Can’t see this channel or its history.".into();
    }
    let mut text = if grants.contains(&SendMessages) {
        "Can read and send messages."
    } else {
        "Can read messages but can’t send them."
    }
    .to_owned();
    if c.kind == ChannelKind::Voice {
        if !grants.contains(&Join) {
            text.push_str(" Can’t join voice.");
        } else {
            text.push_str(if grants.contains(&Speak) {
                " Can join and speak."
            } else {
                " Can listen but can’t speak."
            });
            text.push_str(if grants.contains(&ShareScreen) {
                " Can share their screen."
            } else {
                " Can’t share their screen."
            });
            text.push_str(if grants.contains(&Webcam) {
                " Can use their camera."
            } else {
                " Can’t use their camera."
            });
        }
    }
    text
}

fn line(title: &'static str, value: impl IntoElement, cx: &gpui::App) -> gpui::Div {
    h_flex()
        .flex_wrap()
        .justify_between()
        .gap(space::SM)
        .text_color(palette(cx).heading)
        .child(div().type_role(Type::Navigation).child(title))
        .child(value)
}

#[derive(Clone, Copy)]
enum Picker {
    Add,
    Check,
    Member(i64),
}

impl SettingsView {
    fn override_channel(&self, id: i64) -> Option<&Channel> {
        if self.channel != Some(id)
            || !self
                .state
                .has_permission(Permission::ManageChannelPermissions)
        {
            return None;
        }
        self.state.channels.get(&id)
    }

    fn role_names(&self) -> DirectNames {
        DirectNames::from_names(self.state.roles.values().map(|r| (r.id, r.name.as_str())))
    }

    fn target(
        &self,
        subject: ChannelOverrideSubject,
        names: &DirectNames,
        cx: &gpui::App,
    ) -> Option<Target> {
        let s = &self.state;
        let role_name = |id: &i64| {
            s.roles
                .get(id)
                .map(|r| names.resolve(*id, &r.name).to_owned())
        };
        if let Some(id) = subject.role_id {
            let count = s
                .members
                .values()
                .filter(|m| m.role_ids.contains(&id))
                .count();
            let detail = if count == 1 {
                "1 member".into()
            } else {
                format!("{count} members")
            };
            return Some(Target {
                subject,
                name: role_name(&id)?,
                detail,
                member: None,
            });
        }
        let m = s.members.get(&subject.user_id?)?;
        let roles: Vec<_> = m
            .role_ids
            .iter()
            .filter_map(|id| s.roles.get(id).cloned())
            .collect();
        let detail = m
            .role_ids
            .iter()
            .filter_map(role_name)
            .collect::<Vec<_>>()
            .join(" · ");
        Some(Target {
            subject,
            name: self.chat.upgrade()?.read(cx).direct_member_name(m.id),
            detail: if detail.is_empty() {
                "No roles".into()
            } else {
                detail
            },
            member: Some(MemberGrants::new(m.id, &m.role_ids, m.banned, &roles)),
        })
    }

    pub(super) fn saving_override(&self) -> bool {
        self.override_view.draft.is_some() && self.override_request.is_some()
    }

    pub(super) fn request_overrides(
        &mut self,
        request: OverrideRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(channel_id) = self.channel else {
            return;
        };
        if self.override_channel(channel_id).is_none() {
            return;
        }
        let subject = match &request {
            OverrideRequest::Load => None,
            OverrideRequest::Set(change) => Some(change.subject),
            OverrideRequest::Remove(subject) => Some(*subject),
        };
        if let Some(subject) = subject
            && (self.override_request.is_some()
                || self.override_view.draft.as_ref().map(|d| d.subject) != Some(subject)
                || subject.channel_id != channel_id
                || self.target(subject, &self.role_names(), cx).is_none())
        {
            return;
        }

        // Override changes aren't pushed to other admins. Check the snapshot
        // before replacing a whole rule, including an explicit empty grant.
        enum Reply {
            Loaded(Vec<ChannelOverride>),
            Changed,
            SavedButUnreadable(String),
        }
        let expected = subject.map(|_| self.overrides.clone());
        let client = self.client.clone();
        let response = net::spawn(cx, async move {
            let load = || client.request::<GetChannelOverrides>(ChannelIdParams { channel_id });
            let rows = load().await?;
            if expected.is_some_and(|snapshot| snapshot != rows) {
                return Ok(Reply::Changed);
            }
            match request {
                OverrideRequest::Load => return Ok(Reply::Loaded(rows)),
                OverrideRequest::Set(change) => {
                    client.request::<SetChannelOverride>(change).await?;
                }
                OverrideRequest::Remove(subject) => {
                    client.request::<DeleteChannelOverride>(subject).await?;
                }
            }
            Ok(match load().await {
                Ok(rows) => Reply::Loaded(rows),
                Err(error) => Reply::SavedButUnreadable(crate::connect::describe(&error)),
            })
        });
        self.override_error = None;
        self.override_request = Some(cx.spawn_in(window, async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                this.override_request = None;
                if this.override_channel(channel_id).is_none() { return }
                match result {
                    Ok(Reply::Loaded(rows)) => {
                        this.overrides = rows;
                        if subject.is_some() { this.override_view = OverrideView::default(); }
                    }
                    Ok(Reply::Changed) => {
                        // A stale whole grant must never become eligible for a blind retry.
                        this.override_view = OverrideView::default();
                        this.override_error = Some("Overrides changed elsewhere. Nothing was saved. Reload and reapply your changes.".into());
                    }
                    Ok(Reply::SavedButUnreadable(error)) => {
                        this.override_view = OverrideView::default();
                        this.override_error = Some(format!("Saved, but couldn’t reload overrides. {error}"));
                    }
                    Err(error) => this.override_error = Some(crate::connect::describe(&error)),
                }
                cx.notify();
            }).ok();
        }));
        cx.notify();
    }

    fn edit_override(&mut self, subject: ChannelOverrideSubject, cx: &mut Context<Self>) {
        let Some(c) = self.override_channel(subject.channel_id) else {
            return;
        };
        if self.override_view.draft.is_some()
            || self.override_request.is_some()
            || self.override_error.is_some()
        {
            return;
        }
        let Some(target) = self.target(subject, &self.role_names(), cx) else {
            return;
        };
        let saved = saved(&self.overrides, subject, c.kind);
        let permissions = saved
            .clone()
            .unwrap_or_else(|| target.inherited(c, &self.overrides));
        self.override_view = OverrideView {
            draft: Some(SetChannelOverrideParams {
                subject,
                permissions,
            }),
            saved,
        };
        self.reveal_editor = true;
        cx.notify();
    }

    pub(super) fn render_overrides(
        &self,
        c: &Channel,
        compact: bool,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let channel_id = c.id;
        let colors = palette(cx);
        let root = v_flex()
            .flex_none()
            .border_t_1()
            .border_color(colors.rule)
            .pt(space::LG)
            .gap(space::LG);
        if self.override_channel(channel_id).is_none() {
            return root;
        }
        if let Some(draft) = &self.override_view.draft {
            return root.child(self.override_editor(c, draft, compact, cx));
        }
        let busy = self.override_request.is_some();
        let action = if busy {
            note("Loading…", cx).into_any_element()
        } else if self.override_error.is_some() {
            widgets::button("reload-overrides")
                .outline()
                .label("Reload")
                .debug_selector(|| "reload-overrides".into())
                .on_click(cx.listener(|this, _, w, cx| {
                    this.request_overrides(OverrideRequest::Load, w, cx)
                }))
                .into_any_element()
        } else {
            widgets::button("add-override")
                .primary()
                .icon(IconName::Plus)
                .label("Add override")
                .debug_selector(|| "add-override".into())
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.override_dialog(channel_id, Picker::Add, w, cx)
                }))
                .into_any_element()
        };
        let mut root = root.child(line("Permission overrides", action, cx));
        if busy {
            return root;
        }
        if let Some(error) = &self.override_error {
            return root.child(note(error.clone(), cx).text_color(colors.danger));
        }
        let names = self.role_names();
        for (role, title, hint) in [
            (
                true,
                "Roles",
                "Members get the combined permissions of their roles.",
            ),
            (
                false,
                "People",
                "A personal override replaces all role grants for this channel.",
            ),
        ] {
            let rows: Vec<_> = self
                .overrides
                .iter()
                .filter(|o| o.role_id.is_some() == role)
                .filter_map(|o| {
                    let subject = ChannelOverrideSubject {
                        channel_id,
                        role_id: o.role_id,
                        user_id: o.user_id,
                    };
                    let t = self.target(subject, &names, cx)?;
                    let grants: Vec<_> = o
                        .permissions
                        .iter()
                        .copied()
                        .filter(|p| permissions(c.kind).contains(p))
                        .collect();
                    let access = t.effective(c, true, &grants);
                    let trailing = if c.private {
                        status(&access, compact, cx)
                    } else {
                        note("Inactive", cx)
                    };
                    let summary = if c.private {
                        outcome(&access)
                    } else {
                        "Inactive"
                    };
                    Some(
                        controls::summary_row(
                            ("override", t.key()),
                            t.icon(self, cx),
                            &t.name,
                            &t.detail,
                            controls::RowAction::Open,
                            trailing,
                            cx,
                        )
                        .accessibility_label(format!("{}, {}, {summary}", t.name, t.detail))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.edit_override(subject, cx)),
                        ),
                    )
                })
                .collect();
            root = root.child(
                v_flex()
                    .gap(space::XS)
                    .child(
                        h_flex()
                            .gap(space::XS)
                            .type_role(Type::Navigation)
                            .text_color(colors.heading)
                            .child(title)
                            .child(note(rows.len().to_string(), cx)),
                    )
                    .child(note(hint, cx))
                    .child(
                        v_flex()
                            .mt(space::XS)
                            .border_b_1()
                            .border_color(colors.rule)
                            .when(rows.is_empty(), |el| {
                                el.child(note("No overrides yet.", cx).py(space::MD))
                            })
                            .children(
                                rows.into_iter()
                                    .enumerate()
                                    .map(|(index, row)| widgets::list_item(index, cx).child(row)),
                            ),
                    ),
            );
        }
        root.child(v_flex().gap(space::XS)
            .child(line("Check member access", widgets::button("check-access").ghost().icon(IconName::Users)
                .label("Choose person").text_color(colors.accent).debug_selector(|| "check-access".into())
                .on_click(cx.listener(move |this, _, w, cx| this.override_dialog(channel_id, Picker::Check, w, cx))), cx))
            .child(note("See what someone can do after server permissions and channel overrides combine.", cx)))
    }

    fn override_dialog(
        &mut self,
        channel_id: i64,
        picker: Picker,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(c) = self.override_channel(channel_id) else {
            return;
        };
        let title = match picker {
            Picker::Add => "Add override".into(),
            Picker::Check => "Check member access".into(),
            Picker::Member(_) if c.kind == ChannelKind::Text => format!("Access to #{}", c.name),
            Picker::Member(_) => format!("Access to {}", c.name),
        };
        if !matches!(picker, Picker::Member(_)) {
            self.request_overrides(OverrideRequest::Load, window, cx);
        }
        let view = cx.weak_entity();
        crate::app::open_dialog(window, cx, move |dialog, window, cx| {
            let content = view
                .update(cx, |this, cx| {
                    let c = this.override_channel(channel_id)?;
                    if this.override_request.is_some() {
                        return Some(note("Loading…", cx));
                    }
                    if let Some(error) = &this.override_error {
                        return Some(note(error.clone(), cx).text_color(palette(cx).danger));
                    }
                    match picker {
                        Picker::Member(id) => this.member_access(c, id, cx),
                        _ => Some(this.override_picker(c, matches!(picker, Picker::Check), cx)),
                    }
                })
                .ok()
                .flatten()
                .unwrap_or_else(|| note("Access information is no longer available.", cx));
            let viewport = window.viewport_size();
            dialog
                .w(crate::ui_px(462., cx).min(viewport.width - crate::ui_px(24., cx)))
                .title(title.clone())
                .child(
                    div()
                        .id("override-choices")
                        .max_h(viewport.height * 0.6)
                        .h_auto()
                        .overflow_y_scrollbar()
                        .child(content),
                )
        });
    }

    fn override_picker(&self, c: &Channel, check: bool, cx: &Context<Self>) -> gpui::Div {
        let channel_id = c.id;
        let names = self.role_names();
        let roles = self
            .state
            .roles
            .keys()
            .filter(|&&id| !check && id != OWNER_ROLE_ID)
            .map(|&id| ChannelOverrideSubject {
                channel_id,
                role_id: Some(id),
                user_id: None,
            });
        let people = self
            .state
            .members
            .values()
            .filter(|m| check || (!m.banned && !m.role_ids.contains(&OWNER_ROLE_ID)))
            .map(|m| ChannelOverrideSubject {
                channel_id,
                role_id: None,
                user_id: Some(m.id),
            });
        let mut choices: Vec<_> = roles
            .chain(people)
            .filter(|s| check || saved(&self.overrides, *s, c.kind).is_none())
            .filter_map(|s| self.target(s, &names, cx))
            .collect();
        choices.sort_by_cached_key(|t| (t.member.is_some(), t.name.to_lowercase()));
        let hint = if check {
            "Choose someone to see their access to this channel."
        } else if choices.is_empty() {
            "Every eligible role and person already has an override."
        } else {
            "Choose a role or person, then select permissions before applying."
        };
        v_flex()
            .gap(space::XS)
            .child(note(hint, cx))
            .children(choices.into_iter().map(|t| {
                let subject = t.subject;
                controls::summary_row(
                    (
                        if check {
                            "check-member"
                        } else {
                            "pick-override"
                        },
                        t.key(),
                    ),
                    t.icon(self, cx),
                    &t.name,
                    &t.detail,
                    controls::RowAction::Open,
                    div(),
                    cx,
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    w.close_dialog(cx);
                    if let Some(id) = subject.user_id
                        && check
                    {
                        this.override_dialog(channel_id, Picker::Member(id), w, cx);
                    } else {
                        this.edit_override(subject, cx);
                    }
                }))
            }))
    }

    fn member_access(&self, c: &Channel, id: i64, cx: &Context<Self>) -> Option<gpui::Div> {
        let subject = ChannelOverrideSubject {
            channel_id: c.id,
            role_id: None,
            user_id: Some(id),
        };
        let t = self.target(subject, &self.role_names(), cx)?;
        let member = t.member.as_ref()?;
        let personal = saved(&self.overrides, subject, c.kind);
        let roles = t.inherited(c, &self.overrides);
        let access = t.effective(c, c.private, personal.as_deref().unwrap_or(&roles));
        let result = outcome(&access);
        let blocked: Vec<_> = permissions(c.kind)
            .iter()
            .copied()
            .filter(|p| {
                *p != Speak
                    && !server_allows(member, *p)
                    && (!c.private || member.has_channel(true, &self.overrides, *p))
            })
            .map(|p| permission_text(p).0)
            .collect();
        let explanation = if member.banned {
            Some("Banned members can’t access the server.")
        } else if member.is_owner {
            Some("Owners have full access regardless of overrides.")
        } else if !c.private {
            Some("Public channel. Overrides are inactive.")
        } else {
            None
        };
        let colors = palette(cx);
        Some(
            v_flex()
                .gap(space::LG)
                .child(t.identity(self, cx))
                .when_some(explanation, |el, why| el.child(note(why, cx)))
                .when(explanation.is_none(), |el| {
                    el.child(line(
                        "Combined roles",
                        status(&t.effective(c, true, &roles), false, cx),
                        cx,
                    ))
                    .child(line(
                        "Personal override",
                        if personal.is_some() {
                            status(&access, false, cx)
                        } else {
                            note("None", cx)
                        },
                        cx,
                    ))
                })
                .child(
                    v_flex()
                        .gap(space::XS)
                        .bg(colors.raised)
                        .p(space::LG)
                        .rounded(radius::CONTROL)
                        .child(
                            status(&access, false, cx)
                                .debug_selector(move || format!("access-{result}")),
                        )
                        .child(note(explain(c, &access), cx))
                        .when(!member.banned && !blocked.is_empty(), |el| {
                            el.child(
                                note(
                                    format!(
                                        "Blocked by server permissions: {}.",
                                        blocked.join(", ")
                                    ),
                                    cx,
                                )
                                .text_color(colors.away),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .justify_end()
                        .flex_wrap()
                        .gap(space::SM)
                        .child(
                            widgets::button("close-access")
                                .ghost()
                                .label("Close")
                                .on_click(|_, w, cx| w.close_dialog(cx)),
                        )
                        .when(!member.is_owner && !member.banned, |el| {
                            el.child(
                                widgets::button("edit-override")
                                    .primary()
                                    .label(if personal.is_some() {
                                        "Edit override"
                                    } else {
                                        "Add override"
                                    })
                                    .debug_selector(|| "edit-override".into())
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        w.close_dialog(cx);
                                        this.edit_override(subject, cx);
                                    })),
                            )
                        }),
                ),
        )
    }

    /// Current access and the access a removal would restore. Both the
    /// editor and its confirmation read the latest server role permissions.
    fn removal_access(&self, c: &Channel, t: &Target) -> (Vec<Grant>, Vec<Grant>) {
        let inherited = t.inherited(c, &self.overrides);
        let current = self.override_view.saved.as_deref().unwrap_or(&inherited);
        (
            t.effective(c, true, current),
            t.effective(c, true, &inherited),
        )
    }

    fn override_editor(
        &self,
        c: &Channel,
        draft: &SetChannelOverrideParams,
        compact: bool,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let colors = palette(cx);
        let busy = self.override_request.is_some();
        let dirty = self.override_view.dirty();
        let saved = self.override_view.saved.as_deref();
        let subject = draft.subject;
        let cancel = widgets::button("override-cancel")
            .ghost()
            .label("Cancel")
            .when(busy, widgets::disable)
            .debug_selector(|| "override-cancel".into())
            .on_click(cx.listener(|this, _, _, cx| {
                this.override_view = OverrideView::default();
                this.override_error = None;
                cx.notify();
            }));
        let Some(t) = self.target(subject, &self.role_names(), cx) else {
            return v_flex()
                .child(note("This role or person no longer exists.", cx))
                .child(cancel);
        };
        let key = t.key();
        let (before, without) = self.removal_access(c, &t);
        let after = t.effective(c, true, &draft.permissions);
        let person = t.member.is_some();
        let why = if let Some(member) = &t.member {
            if member.is_owner {
                "Owners always have full access. This override has no effect.".into()
            } else if member.banned {
                "Banned members can’t access the server.".into()
            } else {
                format!(
                    "Without this override: {} from combined roles{}. This replaces those grants.",
                    outcome(&without).to_lowercase(),
                    if c.private { "" } else { " when private" }
                )
            }
        } else {
            "These grants combine with other roles. Personal overrides take precedence.".into()
        };
        let consequence = move |this: &Self, cx: &gpui::App| {
            let (Some(c), Some(t)) = (
                this.override_channel(subject.channel_id),
                this.target(subject, &this.role_names(), cx),
            ) else {
                return SharedString::from("Access information is no longer available.");
            };
            if !c.private {
                format!(
                    "{} is public. The rule will be gone if you make it private.",
                    c.name
                )
            } else if t.member.is_some() {
                let (before, without) = this.removal_access(c, &t);
                format!(
                    "{} will use their roles again in {}.\nNow: {}.\nAfter removal: {}. {}",
                    t.name,
                    c.name,
                    outcome(&before),
                    outcome(&without),
                    explain(c, &without)
                )
            } else {
                format!(
                    "This role will stop granting access to {}. Other roles and personal overrides still apply.",
                    c.name
                )
            }.into()
        };
        let title = format!("Remove {}’s override?", t.name);
        let c_kind = c.kind;
        let grid = permissions(c_kind)
            .chunks(if compact || c_kind != ChannelKind::Voice {
                1
            } else {
                2
            })
            .enumerate()
            .map(|(index, row)| {
                h_flex()
                    .gap(space::XL)
                    .children(row.iter().copied().map(|p| {
                        let (label, help) = permission_text(p);
                        let applied = &draft.permissions;
                        let warning = if p != ViewChannel && !applied.contains(&ViewChannel) {
                            Some("Requires View channel")
                        } else if matches!(p, Speak | ShareScreen | Webcam)
                            && !applied.contains(&Join)
                        {
                            Some("Requires Join voice")
                        } else if t.member.as_ref().is_some_and(|m| !server_allows(m, p)) {
                            Some("Blocked by server permissions")
                        } else {
                            None
                        };
                        widgets::checkbox(SharedString::from(format!("override-{key}-{p:?}")))
                            .debug_selector(move || format!("override-{key}-{p:?}"))
                            .flex_1()
                            .min_w_0()
                            .flex_row_reverse()
                            .items_center()
                            .p(space::SM)
                            .rounded(radius::CONTROL)
                            .when(!busy, |el| el.hover(|s| s.bg(colors.hover)))
                            .accessibility_label(format!("{label}, {}", warning.unwrap_or(help)))
                            .child(
                                div()
                                    .type_role(Type::Label)
                                    .text_color(colors.heading)
                                    .child(label),
                            )
                            .child(
                                note(warning.unwrap_or(help), cx)
                                    .when(warning.is_some(), |el| el.text_color(colors.away)),
                            )
                            .checked(applied.contains(&p))
                            .when(busy, widgets::disable)
                            .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                                let Some(draft) = &mut this.override_view.draft else {
                                    return;
                                };
                                if draft.subject != subject || this.override_request.is_some() {
                                    return;
                                }
                                draft.permissions = permissions(c_kind)
                                    .iter()
                                    .copied()
                                    .filter(|grant| {
                                        if *grant == p {
                                            *checked
                                        } else {
                                            draft.permissions.contains(grant)
                                        }
                                    })
                                    .collect();
                                cx.notify();
                            }))
                    }))
                    .map(|row| widgets::list_item(index, cx).child(row.my(space::XS)))
            });
        let apply = if busy {
            "Updating…"
        } else if saved.is_some() {
            "Apply changes"
        } else {
            "Add override"
        };
        let summary = if !c.private {
            "When private"
        } else if dirty {
            "After applying"
        } else if person {
            "Current access"
        } else {
            "Channel grants"
        };
        v_flex().gap(space::MD).child(t.identity(self, cx))
            .child(controls::rail(cx).ml_0().mb_0().gap(space::XS)
                .child(div().type_role(Type::Section).text_color(colors.accent).child(if person {"Personal override"} else {"Role override"}))
                .child(note(why, cx).text_color(colors.body)))
            .child(line("Channel permissions", note(if c.kind == ChannelKind::Voice {"Voice & chat"} else {"Text chat"}, cx), cx))
            .child(v_flex().children(grid).border_b_1().border_color(colors.rule))
            .child(v_flex().gap(space::XS)
                .when(dirty, |el| el.child(line(if c.private {"Now"} else {"Before, if private"}, status(&before, compact, cx), cx)))
                .child(line(summary, status(&after, compact, cx), cx))
                .child(note(if person {explain(c, &after)} else {"Server permissions still apply. Other roles can grant additional access.".into()}, cx))
                .when(!c.private, |el| el.child(note("Overrides are inactive while this channel is public.", cx).text_color(colors.away))))
            .when_some(self.override_error.clone(), |el, error| el.child(note(error, cx).text_color(colors.danger).debug_selector(|| "override-error".into())))
            .child(h_flex().flex_wrap().justify_end().gap(space::SM)
                .when(saved.is_some(), |el| el.child(widgets::button(("override-delete", key)).ghost().label("Remove override")
                    .debug_selector(move || format!("override-delete-{key}")).text_color(colors.danger).when(busy, widgets::disable).mr_auto()
                    .on_click(cx.listener(move |_, _, w, cx| {
                        admin::confirm_with_detail(&cx.weak_entity(), title.clone(), consequence, "Remove override", w, cx,
                            move |this, w, cx| this.request_overrides(OverrideRequest::Remove(subject), w, cx));
                    }))))
                .child(cancel)
                .child(widgets::button("override-apply").primary().label(apply).when(busy || !dirty, widgets::disable)
                    .debug_selector(|| "override-apply".into())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        if let Some(draft) = this.override_view.draft.clone() && draft.subject == subject {
                            this.request_overrides(OverrideRequest::Set(draft), w, cx);
                        }
                    }))))
    }
}

fn permission_text(p: Grant) -> (&'static str, &'static str) {
    match p {
        ViewChannel => ("View channel", "See the channel and its history."),
        SendMessages => ("Send messages", "Post in channel chat."),
        Join => ("Join voice", "Connect and listen."),
        Speak => ("Speak", "Use a microphone."),
        ShareScreen => ("Share screen", "Share a window or display."),
        Webcam => ("Use camera", "Publish camera video."),
        Grant::Unknown => ("Unknown", ""),
    }
}
