//! Settings components shared by the live pages and the local component library.
use super::*;

pub(crate) fn page_focus<T: 'static>(
    window: &mut Window,
    cx: &mut Context<T>,
) -> gpui::FocusHandle {
    let focus = cx.focus_handle();
    focus.focus(window, cx);
    // Save and Cancel disappear with the draft. Only restore focus if this
    // page is the closest surviving ancestor of the button that went away.
    let page = focus.clone();
    cx.on_focus_lost(window, move |_, window, cx| {
        if window.focus_lost_restore_target(cx).as_ref() == Some(&page) {
            page.focus(window, cx);
            window.defer(cx, |window, _| window.refresh());
        }
    })
    .detach();
    focus
}

pub(crate) fn choice(
    id: &'static str,
    icon: Option<IconName>,
    title: &'static str,
    detail: &'static str,
    selected: bool,
    cx: &gpui::App,
) -> Button {
    let colors = palette(cx);
    widgets::button(id)
        .custom(
            ButtonCustomVariant::new(cx)
                .hover(colors.hover)
                .active(colors.selected),
        )
        .debug_selector(move || id.into())
        .accessibility_label(format!("{title}. {detail}"))
        .toggled(selected)
        .flex_1()
        .flex_basis(ui(270.))
        .min_w_0()
        .h_auto()
        .p(space::LG)
        .rounded(crate::theme::resolve(radius::CONTROL, cx))
        .border_1()
        .border_color(if selected {
            colors.accent
        } else {
            colors.control_border
        })
        .when(selected, |b| b.bg(colors.accent.opacity(0.06)))
        .child(
            h_flex()
                .w_full()
                .items_start()
                .gap(space::MD)
                .when_some(icon, |el, icon| {
                    el.child(div().text_color(colors.accent).child(icon))
                })
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(space::XS)
                        .whitespace_normal()
                        .child(
                            div()
                                .type_role(Type::Navigation)
                                .text_color(colors.heading)
                                .child(title),
                        )
                        .child(
                            div()
                                .type_role(Type::Caption)
                                .text_color(colors.secondary)
                                .child(detail),
                        ),
                )
                .child(
                    div()
                        .mt(ui(2.))
                        .size(ui(16.))
                        .flex_none()
                        .rounded_full()
                        .border_1()
                        .border_color(colors.secondary)
                        .when(selected, |dot| {
                            dot.border(ui(5.)).border_color(colors.accent)
                        }),
                ),
        )
}

pub(crate) fn save_bar(cancel: Button, save: Button, cx: &gpui::App) -> gpui::Div {
    let colors = palette(cx);
    h_flex()
        .flex_none()
        .flex_wrap()
        .justify_end()
        .gap(space::SM)
        .p(space::MD)
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(colors.control_border)
        .bg(colors.navigation)
        .child(
            h_flex()
                .flex_1()
                .min_w(ui(88.))
                .gap(space::SM)
                .type_role(Type::Label)
                .text_color(colors.body)
                .child(
                    div()
                        .flex_none()
                        .size(ui(7.))
                        .rounded_full()
                        .bg(colors.accent),
                )
                .child("Unsaved changes"),
        )
        .child(
            h_flex()
                .gap(space::SM)
                .child(cancel.ghost())
                .child(save.primary()),
        )
}

pub(crate) fn role_icon(color: gpui::Hsla) -> gpui::Div {
    h_flex()
        .flex_none()
        .size(ui(34.))
        .justify_center()
        .rounded(radius::CONTROL)
        .bg(color.opacity(0.12))
        .text_color(color)
        .child(IconName::Shield)
}

pub(crate) enum RowAction {
    Expand(bool),
    Open,
    Disabled,
}

pub(crate) fn summary_row(
    id: (&'static str, u64),
    leading: impl IntoElement,
    name: &str,
    summary: &str,
    action: RowAction,
    trailing: impl IntoElement,
    cx: &gpui::App,
) -> Button {
    let colors = palette(cx);
    let open = matches!(action, RowAction::Expand(true));
    let content = h_flex()
        .gap(space::MD)
        .text_color(if open {
            colors.accent
        } else {
            colors.secondary
        })
        .child(leading)
        .child(
            v_flex()
                .min_w_0()
                .flex_1()
                .gap(ui(2.))
                .child(
                    div()
                        .truncate()
                        .type_role(Type::Navigation)
                        .text_color(if open { colors.accent } else { colors.heading })
                        .child(name.to_owned()),
                )
                .when(!summary.is_empty(), |el| {
                    el.child(
                        div()
                            .truncate()
                            .type_role(Type::Caption)
                            .text_color(colors.secondary)
                            .child(summary.to_owned()),
                    )
                }),
        )
        .child(trailing)
        .child(widgets::chevron(open));
    widgets::row_button(id, content, !matches!(action, RowAction::Disabled), cx)
        .h(ui(64.))
        .debug_selector(move || format!("{}-{}", id.0, id.1))
        .accessibility_label(format!("{name}, {summary}"))
        .when(matches!(action, RowAction::Expand(_)), |b| {
            b.aria_expanded(open)
        })
}

pub(crate) fn rail(cx: &gpui::App) -> gpui::Div {
    v_flex()
        .gap(space::MD)
        .ml(space::LG)
        .pl(space::LG)
        .pr(space::SM)
        .mb(space::LG)
        .border_l_2()
        .border_color(palette(cx).accent.opacity(0.6))
}
