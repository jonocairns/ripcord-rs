//! Direct conversations share the channel timeline and composer, but not
//! the channel directory, roles, file delivery or voice navigation.

use gpui::{
    Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit_assets::IconName;
use ripcord_client::protocol::{ChannelKind, DirectSummary, Permission, PresenceStatus};

use super::{ChatView, Destination, member_avatar, presence_color, presence_label};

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
}
