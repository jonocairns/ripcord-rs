//! Dusk Quiet. Components choose their own state, e.g. a selected channel
//! uses `COLORS.selected` for the row and `COLORS.accent` for the icon.
//! Pass rems directly to GPUI. Only pixel-only APIs need [`resolve`].

use std::sync::LazyLock;

use gpui::{App, FontWeight, Hsla, Pixels, Rems, Styled, px, rems, rgb, rgba};
use gpui_component::{Colorize as _, Theme, ThemeMode};

const BASE: f32 = 16.;

/// Logical pixels at 100%. Root sets the rem size before GPUI applies display DPI.
pub(crate) const fn ui(value: f32) -> Rems {
    rems(value / BASE)
}

pub fn resolve(value: Rems, cx: &App) -> Pixels {
    value.to_pixels(Theme::global(cx).font_size)
}

pub(crate) fn ui_px(value: f32, cx: &App) -> Pixels {
    resolve(ui(value), cx)
}

pub mod size {
    use super::{Rems, ui};

    // The native window controls stay at the OS scale, independent of app zoom.
    pub use crate::app::CAPTION_HEIGHT as TITLE_BAR;
    pub const HEADER: Rems = ui(48.);
    pub const CHANNELS: Rems = ui(248.);
    pub const MEMBERS: Rems = ui(224.);
    pub const CHANNEL_ROW: Rems = ui(32.);
    pub const MEMBER_ROW: Rems = ui(38.);
    pub const COMPOSER: Rems = ui(52.);
    pub const AVATAR: Rems = ui(40.);
}

pub mod space {
    use super::{Rems, ui};

    pub const XS: Rems = ui(4.);
    pub const SM: Rems = ui(8.);
    pub const MD: Rems = ui(12.);
    pub const LG: Rems = ui(16.);
    pub const XL: Rems = ui(24.);
    pub const MESSAGE_INSET: Rems = LG;
    pub const AVATAR_GAP: Rems = LG;
    pub const GROUP_GAP: Rems = LG;
}

pub mod radius {
    use super::{Rems, ui};

    pub const SM: Rems = ui(4.);
    pub const CONTROL: Rems = ui(8.);
    pub const PANEL: Rems = ui(12.);
}

#[derive(Clone, Copy)]
pub enum Role {
    Heading,
    Title,
    Message,
    Author,
    Navigation,
    Section,
    Timestamp,
    Input,
    Label,
    Caption,
}

/// Set the type scale without overriding the component's inherited or state colour.
pub trait TypeStyle: Styled {
    fn type_role(self, role: Role) -> Self {
        let (size, line, weight) = match role {
            Role::Heading => (20., 26., FontWeight::SEMIBOLD),
            Role::Title | Role::Author => (16., 20., FontWeight::SEMIBOLD),
            Role::Message | Role::Input => (16., 22., FontWeight::NORMAL),
            Role::Navigation => (15., 20., FontWeight::MEDIUM),
            Role::Section => (13., 18., FontWeight::SEMIBOLD),
            Role::Timestamp => (12., 16., FontWeight::NORMAL),
            Role::Label => (14., 20., FontWeight::MEDIUM),
            Role::Caption => (13., 18., FontWeight::NORMAL),
        };
        self.text_size(ui(size))
            .line_height(ui(line))
            .font_weight(weight)
    }
}

impl<T: Styled> TypeStyle for T {}

pub struct Palette {
    pub navigation: Hsla,
    pub chat: Hsla,
    pub raised: Hsla,
    pub body: Hsla,
    pub secondary: Hsla,
    pub heading: Hsla,
    pub accent: Hsla,
    pub online: Hsla,
    pub rule: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub control_border: Hsla,
    pub control_highlight: Hsla,
    switch_off: Hsla,
    pub badge: Hsla,
    pub danger: Hsla,
    danger_fill: Hsla,
    pub silenced: Hsla,
    pub mention: Hsla,
    pub mention_tag: Hsla,
    pub focus: Hsla,
}

pub static COLORS: LazyLock<Palette> = LazyLock::new(|| {
    let accent: Hsla = rgb(0xbaabff).into();
    Palette {
        navigation: rgb(0x1d1e25).into(),
        chat: rgb(0x25262e).into(),
        raised: rgb(0x30313b).into(),
        body: rgb(0xe1e1ea).into(),
        secondary: rgb(0xb0b1c0).into(),
        heading: rgb(0xf4f4f7).into(),
        accent,
        online: rgb(0x50ca92).into(),
        rule: rgba(0xffffff12).into(),
        hover: rgba(0xffffff0b).into(),
        selected: rgb(0x373841).into(),
        control_border: rgba(0xffffff20).into(),
        control_highlight: rgb(0x484954).into(),
        switch_off: rgb(0x686976).into(),
        badge: rgb(0xc4324e).into(),
        danger: rgb(0xfa6376).into(),
        danger_fill: rgb(0xcc364c).into(),
        silenced: rgb(0xff8b91).into(),
        mention: accent.opacity(0.05),
        mention_tag: accent.opacity(0.14),
        focus: accent,
    }
});

// gpui-component stores radii as pixels. Recompute from the design sizes on
// every zoom change, never from the previously resolved values.
fn set_zoom(theme: &mut Theme, percent: u16) {
    theme.font_size = px(BASE * f32::from(percent) / 100.);
    theme.mono_font_size = ui(13.).to_pixels(theme.font_size);
    theme.radius = radius::CONTROL.to_pixels(theme.font_size);
    theme.radius_lg = radius::PANEL.to_pixels(theme.font_size);
}

pub(crate) fn apply_zoom(percent: u16, cx: &mut App) {
    Theme::update(cx, |theme| set_zoom(theme, percent));
}

pub(crate) fn init(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.font_family = "Figtree".into();
        set_zoom(theme, 100);

        let c = &mut theme.colors;
        c.title_bar = COLORS.navigation;
        c.title_bar_border = COLORS.rule;
        c.sidebar = COLORS.navigation;
        c.sidebar_foreground = COLORS.secondary;
        c.sidebar_accent = COLORS.selected;
        c.sidebar_accent_foreground = COLORS.heading;
        c.sidebar_border = COLORS.rule;
        c.background = COLORS.chat;
        c.foreground = COLORS.body;
        c.popover = COLORS.raised;
        c.popover_foreground = COLORS.body;
        c.muted = COLORS.raised;
        c.muted_foreground = COLORS.secondary;
        c.border = COLORS.rule;
        c.input = COLORS.control_border;
        c.ring = COLORS.focus;
        c.caret = COLORS.body;
        c.selection = COLORS.accent.opacity(0.25);

        // gpui-component calls the selected fill 'accent' and the action colour 'primary'.
        c.accent = COLORS.control_highlight;
        c.accent_foreground = COLORS.heading;
        c.primary = COLORS.accent;
        c.primary_hover = c.primary.lighten(0.1);
        c.primary_active = c.primary.darken(0.1);
        c.primary_foreground = COLORS.navigation;
        c.link = c.primary;
        c.link_hover = c.primary_hover;
        c.link_active = c.primary_active;
        c.secondary = COLORS.raised;
        c.secondary_hover = COLORS.selected;
        c.secondary_active = COLORS.selected.lighten(0.1);
        c.secondary_foreground = COLORS.body;
        c.button_primary = c.primary;
        c.button_primary_hover = c.primary_hover;
        c.button_primary_active = c.primary_active;
        c.button_primary_foreground = c.primary_foreground;
        c.button_secondary = c.secondary;
        c.button_secondary_hover = c.secondary_hover;
        c.button_secondary_active = c.secondary_active;
        c.button_secondary_foreground = c.secondary_foreground;
        c.button = c.secondary;
        c.button_hover = c.secondary_hover;
        c.button_active = c.secondary_active;
        c.button_foreground = c.secondary_foreground;
        c.switch = COLORS.switch_off;
        c.switch_thumb = COLORS.navigation;
        c.list = COLORS.raised;
        c.list_hover = COLORS.selected;
        c.list_active = COLORS.control_highlight;
        c.list_active_border = COLORS.focus;
        c.success = COLORS.online;
        c.danger = COLORS.danger;
        c.button_danger = COLORS.danger_fill;
        c.button_danger_hover = c.button_danger.darken(0.08);
        c.button_danger_active = c.button_danger.darken(0.16);
        c.button_danger_foreground = gpui::white();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn zoom_keeps_component_and_view_measurements_in_step(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            let mut message = gpui::div().type_role(Role::Message);
            let text = message.text_style();
            let size = text.font_size.unwrap();
            let line = text.line_height.unwrap();

            for (zoom, rem, height, width) in [(125, 20., 27.5, 310.), (100, 16., 22., 248.)] {
                apply_zoom(zoom, cx);
                let theme = Theme::global(cx);
                assert_eq!(size.to_pixels(theme.font_size), px(rem));
                assert_eq!(line.to_pixels(size, theme.font_size), px(height));
                assert_eq!(resolve(size::CHANNELS, cx), px(width));
                assert_eq!(theme.radius, resolve(radius::CONTROL, cx));
                assert_eq!(size::TITLE_BAR, px(32.));
                assert_eq!(theme.tokens.button_primary.color, COLORS.accent);
                assert_eq!(theme.tokens.sidebar_accent.color, COLORS.selected);
            }
        });
    }
}
