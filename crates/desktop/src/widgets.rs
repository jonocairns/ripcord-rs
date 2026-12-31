//! Ripcord's defaults for GPUI controls. Keep the toolkit's hit targets, focus
//! rings, keyboard handling and theme variants on the control itself.
use crate::theme::{Role, TypeStyle as _, palette, radius, space, ui, ui_px};
use gpui::{
    App, ElementId, Entity, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
};
use gpui_component::{
    Disableable, Icon, Selectable as _, Sizable as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputState},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    slider::{Slider, SliderState},
    switch::Switch,
    v_flex,
};
use gpui_kit_assets::IconName;

pub(crate) fn button(id: impl Into<ElementId>) -> Button {
    Button::new(id).cursor_pointer()
}

/// The first line separates sections. Subsequent lines align with the row content.
pub(crate) fn list_item(index: usize, cx: &App) -> gpui::Div {
    v_flex().flex_none().child(
        div()
            .flex_none()
            .h(gpui::px(1.))
            .bg(palette(cx).rule)
            .when(index > 0, |line| line.mx(space::SM)),
    )
}

/// Keep the entire row clickable, including the gap between the fill and the rule.
pub(crate) fn row_button(
    id: impl Into<ElementId>,
    content: gpui::Div,
    enabled: bool,
    cx: &App,
) -> Button {
    let colors = palette(cx);
    button(id)
        .custom(ButtonCustomVariant::new(cx))
        .group("list-row")
        .when(!enabled, disable)
        .w_full()
        .min_w_0()
        .px_0()
        .py(space::XS)
        .child(
            content
                .id("row-fill")
                .size_full()
                .px(space::SM)
                .rounded(radius::CONTROL)
                .when(enabled, |row| {
                    row.group_hover("list-row", |s| s.bg(colors.hover))
                        .group_active("list-row", |s| s.bg(colors.selected))
                }),
        )
}

pub(crate) fn switch(id: impl Into<ElementId>) -> Switch {
    Switch::new(id).cursor_pointer()
}

pub(crate) fn checkbox(id: impl Into<ElementId>) -> Checkbox {
    Checkbox::new(id).cursor_pointer()
}

// GPUI replays explicit styles over disabled and loading styles. Clear the
// pointing hand in the same step that makes the control inert.
pub(crate) fn disable<T: Disableable + gpui::Styled>(control: T) -> T {
    control.disabled(true).cursor_default()
}

pub(crate) fn loading(button: Button) -> Button {
    button.loading(true).cursor_default()
}

pub(crate) fn icon_button(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    label: impl Into<SharedString>,
) -> Button {
    let label = label.into();
    button(id)
        .ghost()
        .small()
        .icon(icon.into())
        .accessibility_label(label.clone())
        .tooltip(label)
}

pub(crate) fn pin_button(id: &'static str, label: impl Into<SharedString>, pinned: bool) -> Button {
    let icon = if pinned {
        IconName::PinOff
    } else {
        IconName::Pin
    };
    icon_button(id, icon, label)
        .when(pinned, |b| b.primary())
        .toggled(pinned)
}

pub(crate) fn segment_group(
    id: &'static str,
    label: &'static str,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    h_flex()
        .id(id)
        .role(gpui::Role::Group)
        .aria_label(label)
        .rounded(radius::PANEL)
        .p(space::XS)
        .gap(space::XS)
        .bg(palette(cx).navigation)
}

pub(crate) fn segment(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    selected: bool,
    cx: &App,
) -> Button {
    let colors = palette(cx);
    let id = id.into();
    button(id.clone())
        .custom(
            ButtonCustomVariant::new(cx)
                .foreground(colors.secondary)
                .hover_foreground(colors.heading)
                .hover(colors.hover)
                .active(colors.selected),
        )
        .selected(selected)
        .toggled(selected)
        .label(label)
        .debug_selector(move || id.to_string())
        .when(selected, |b| {
            b.bg(colors.control_highlight).text_color(colors.heading)
        })
}

pub(crate) fn labelled_input(label: &'static str, input: impl IntoElement) -> gpui::Div {
    v_flex()
        .gap(space::XS)
        .child(div().type_role(Role::Label).child(label))
        .child(input)
}

pub(crate) fn field(label: &'static str, input: &Entity<InputState>) -> gpui::Div {
    labelled_input(label, Input::new(input).aria_label(label))
}

pub(crate) fn colour_field(
    label: &'static str,
    input: &Entity<InputState>,
    colour: Option<gpui::Hsla>,
    invalid: bool,
    cx: &App,
) -> gpui::Div {
    let colors = palette(cx);
    labelled_input(
        label,
        Input::new(input)
            .aria_label(label)
            .when_some(colour, |input, color| {
                input.suffix(
                    div()
                        .size(ui(18.))
                        .rounded(radius::SM)
                        .bg(color)
                        .border_1()
                        .border_color(colors.rule),
                )
            }),
    )
    .when(invalid, |el| {
        el.child(
            div()
                .type_role(Role::Caption)
                .text_color(colors.danger)
                .child("Use a hex colour like #5865f2."),
        )
    })
}

pub(crate) fn slider(
    state: &Entity<SliderState>,
    label: impl Into<SharedString>,
    cx: &App,
) -> Slider {
    let accent = palette(cx).accent;
    Slider::new(state)
        .cursor_pointer()
        .bg(accent)
        .text_color(accent)
        .accessibility_label(label)
}

// GPUI owns activation and keyboard selection. Its default menu rows do not
// expose cursor styling, so fill the padding and optional checkmark column.
fn menu_row(text: &str, checked_column: bool) -> gpui::Div {
    h_flex()
        .flex_1()
        .min_w_0()
        .self_stretch()
        .mx_neg_2()
        .px_2()
        .when(checked_column, |row| row.ml_neg_6().pl_6())
        .cursor_pointer()
        .debug_selector(|| format!("dropdown-option-{text}"))
}

pub(crate) fn dropdown_option(label: impl Into<SharedString>, checked: bool) -> PopupMenuItem {
    let label = label.into();
    let text = label.clone();
    PopupMenuItem::element(move |_, _| {
        menu_row(&text, true).child(div().flex_1().min_w_0().truncate().child(text.clone()))
    })
    .accessibility_label(label)
    // Keep the column even if the selected device is disconnected.
    .when(!checked, |item| item.icon(Icon::empty()))
    .checked(checked)
}

pub(crate) enum MenuAction {
    Plain,
    Icon(IconName),
    Delete,
}

pub(crate) fn menu_action(label: &'static str, action: MenuAction, enabled: bool) -> PopupMenuItem {
    PopupMenuItem::element(move |_, cx| {
        let row = menu_row(label, false)
            .gap_1()
            .when(!enabled, |row| row.cursor_default());
        match action {
            MenuAction::Plain => row.child(Icon::empty().xsmall()),
            MenuAction::Icon(icon) => row.child(Icon::new(icon).xsmall()),
            MenuAction::Delete => row
                .when(enabled, |row| {
                    let colors = palette(cx);
                    row.text_color(colors.danger)
                        .rounded(radius::CONTROL)
                        .hover(|row| row.bg(colors.raised.blend(colors.danger.opacity(0.12))))
                })
                .child(Icon::new(IconName::Trash).xsmall()),
        }
        .child(label)
    })
    .accessibility_label(label)
    .disabled(!enabled)
}

/// Device and application names can be much wider than their form.
pub(crate) fn dropdown<F: Fn(PopupMenu) -> PopupMenu + 'static>(
    id: &'static str,
    label: &'static str,
    value: String,
    cx: &App,
    items: F,
) -> impl IntoElement + use<F> {
    button(id)
        .outline()
        .w_full()
        .bg(palette(cx).raised)
        .rounded(crate::theme::resolve(radius::CONTROL, cx))
        .tooltip(value.clone())
        .dropdown_caret(true)
        .accessibility_label(format!("{label}: {value}"))
        .debug_selector(move || id.into())
        .child(div().flex_1().min_w_0().truncate().child(value))
        .dropdown_menu(move |menu, window, cx| {
            let viewport = window.viewport_size();
            let available = viewport.width - ui_px(24., cx);
            items(
                menu.min_w(ui_px(260., cx).min(available))
                    .max_w(ui_px(440., cx).min(available))
                    .max_h(ui_px(320., cx).min(viewport.height * 0.7))
                    .scrollable(true),
            )
        })
}

// A toolkit Button truncates wide emoji glyphs to an ellipsis.
pub(crate) fn emoji_button(
    id: (&'static str, usize),
    label: impl Into<SharedString>,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let colors = palette(cx);
    h_flex()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label.into())
        .tab_index(0)
        .size(ui(36.))
        .justify_center()
        .rounded(radius::CONTROL)
        .cursor_pointer()
        .type_role(Role::Heading)
        .hover(|el| el.bg(colors.selected))
        .focus_visible(|el| el.bg(colors.control_highlight))
}

pub(crate) fn chevron(open: bool) -> IconName {
    if open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    }
}

pub(crate) fn section_toggle(
    id: &'static str,
    title: impl Into<SharedString>,
    open: bool,
    cx: &App,
) -> Button {
    let title = title.into();
    button(id)
        .ghost()
        .small()
        .text_color(palette(cx).secondary)
        .min_w_0()
        .aria_expanded(open)
        .accessibility_label(title.clone())
        .debug_selector(move || id.into())
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap(space::XS)
                .child(div().type_role(Role::Section).truncate().child(title))
                .child(Icon::new(chevron(open)).size_3p5()),
        )
}

pub(crate) fn file_details(name: String, bytes: i64, cx: &App) -> gpui::Div {
    h_flex()
        .flex_1()
        .min_w_0()
        .gap(space::SM)
        .type_role(Role::Label)
        .child(IconName::FileText)
        .child(div().flex_1().min_w_0().truncate().child(name))
        .child(
            div()
                .flex_none()
                .type_role(Role::Timestamp)
                .text_color(palette(cx).secondary)
                .child(crate::messages::human_size(bytes)),
        )
}
