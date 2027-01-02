//! Dusk Quiet. Components choose their own state, e.g. a selected channel
//! uses `palette(cx).selected` for the row and `palette(cx).accent` for the icon.
//! Pass rems directly to GPUI. Only pixel-only APIs need [`resolve`].

use std::{
    sync::LazyLock,
    time::{Duration, Instant},
};

use gpui::{
    App, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Rems,
    StatefulInteractiveElement as _, Styled, Window, div, px, rems, rgb, rgba,
};
use gpui_component::{
    Colorize as _, Theme, ThemeMode,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    scroll::ScrollbarMode,
};

const BASE: f32 = 16.;

/// Logical pixels at 100%. Root sets the rem size before GPUI applies display DPI.
pub(crate) const fn ui(value: f32) -> Rems {
    rems(value / BASE)
}

/// Sidebar preferences and splitter values are stored at 100% zoom.
pub(crate) fn logical(value: Rems) -> Pixels {
    value.to_pixels(px(BASE))
}

pub fn resolve(value: Rems, cx: &App) -> Pixels {
    value.to_pixels(Theme::global(cx).font_size)
}

pub(crate) fn ui_px(value: f32, cx: &App) -> Pixels {
    resolve(ui(value), cx)
}

/// Start only on navigation, never on first paint or a data refresh.
pub(crate) fn entrance(start: &mut Option<Instant>, ms: u64, window: &Window, cx: &App) -> f32 {
    let Some(at) = *start else { return 1. };
    let progress = cx
        .background_executor()
        .now()
        .duration_since(at)
        .as_secs_f32()
        / Duration::from_millis(ms).as_secs_f32();
    if cx.reduce_motion() || progress >= 1. {
        *start = None;
        return 1.;
    }
    window.request_animation_frame();
    gpui_component::animation::ease_out_cubic(progress)
}

/// Keep the button's native focus, tooltip and click handling. Only its fill fades.
#[derive(IntoElement)]
pub(crate) struct HoverButton(pub &'static str, pub Button);

impl gpui::RenderOnce for HoverButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let hovered = window.use_keyed_state(self.0, cx, |_, _| false);
        let amount = gpui_base::transition(
            self.0,
            if *hovered.read(cx) { 1_f32 } else { 0. },
            gpui_base::Transition::new(Duration::from_millis(80)),
            window,
            cx,
        );
        let colors = palette(cx);
        let fill = colors.hover.opacity(amount);
        let button = self
            .1
            .custom(
                ButtonCustomVariant::new(cx)
                    .hover(fill)
                    .active(colors.selected),
            )
            .bg(fill);
        // Managed tooltips own the button's single hover listener.
        div()
            .id(self.0)
            .flex_none()
            .block_mouse_except_scroll()
            .child(button)
            .on_hover(move |over, _, cx| {
                hovered.update(cx, |value, cx| {
                    *value = *over;
                    cx.notify();
                })
            })
    }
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
    pub const GROUP_GAP: Rems = XS;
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

struct ActivePalette(&'static Palette);

impl gpui::Global for ActivePalette {}

pub fn palette(cx: &App) -> &'static Palette {
    cx.global::<ActivePalette>().0
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub navigation: Hsla,
    pub chat: Hsla,
    pub raised: Hsla,
    pub stage: Hsla,
    // Only for video letterboxing and text over unpredictable media.
    pub media_backdrop: Hsla,
    pub media_ink: Hsla,
    pub body: Hsla,
    pub secondary: Hsla,
    pub heading: Hsla,
    pub accent: Hsla,
    pub receiving: Hsla,
    pub watching: Hsla,
    pub watching_hover: Hsla,
    pub dusk_shade: Hsla,
    /// Same user ID slots as RipcordTheme.avatarColors on iOS, in Quiet shades.
    pub avatars: [Hsla; 8],
    pub online: Hsla,
    pub away: Hsla,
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
    pub reaction: Hsla,
    pub selection: Hsla,
    pub focus: Hsla,
}

static QUIET: LazyLock<Palette> = LazyLock::new(|| {
    let accent: Hsla = rgb(0xbaabff).into();
    Palette {
        navigation: rgb(0x1d1e25).into(),
        chat: rgb(0x25262e).into(),
        raised: rgb(0x30313b).into(),
        stage: rgb(0x0c0c10).into(),
        media_backdrop: gpui::black(),
        media_ink: gpui::white(),
        body: rgb(0xe1e1ea).into(),
        secondary: rgb(0xb0b1c0).into(),
        heading: rgb(0xf4f4f7).into(),
        accent,
        receiving: rgb(0x7bdccc).into(),
        watching: rgb(0x555967).into(),
        watching_hover: rgb(0x676d7d).into(),
        dusk_shade: rgb(0x19172e).into(),
        avatars: [
            0x804459, 0x8c4939, 0x306a60, 0x295181, 0x67508d, 0x883967, 0x50519a, 0x24616b,
        ]
        .map(|color| rgb(color).into()),
        online: rgb(0x50ca92).into(),
        away: rgb(0xf3c474).into(),
        rule: rgba(0xffffff12).into(),
        hover: rgba(0xffffff0b).into(),
        selected: rgb(0x373841).into(),
        control_border: rgba(0xffffff20).into(),
        control_highlight: rgb(0x43444e).into(),
        switch_off: rgb(0x787a8b).into(),
        badge: rgb(0xc4324e).into(),
        danger: rgb(0xffa0ae).into(),
        danger_fill: rgb(0xcc364c).into(),
        silenced: rgb(0xff8b91).into(),
        mention: rgb(0xd4caff).into(),
        reaction: accent,
        selection: accent.opacity(0.25),
        focus: accent,
    }
});

pub(crate) fn zoom_size(percent: u16) -> Pixels {
    px(BASE * f32::from(percent) / 100.)
}

// gpui-component stores these sizes as pixels. Recompute from the design sizes on
// every zoom change, never from the previously resolved values.
fn set_zoom(theme: &mut Theme, percent: u16) {
    theme.font_size = zoom_size(percent);
    theme.sheet.margin_top = size::HEADER.to_pixels(theme.font_size);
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
        theme.scrollbar_mode = ScrollbarMode::Always;
        set_zoom(theme, 100);
    });
    apply_palette(&QUIET, cx);
}

// Theme::update reconciles the toolkit tokens and invalidates cached views.
fn apply_palette(colors: &'static Palette, cx: &mut App) {
    cx.set_global(ActivePalette(colors));
    Theme::update(cx, |theme| {
        let c = &mut theme.colors;
        c.title_bar = colors.navigation;
        c.title_bar_border = colors.rule;
        c.sidebar = colors.navigation;
        c.sidebar_foreground = colors.secondary;
        c.sidebar_accent = colors.selected;
        c.sidebar_accent_foreground = colors.heading;
        c.sidebar_border = colors.rule;
        c.background = colors.chat;
        c.foreground = colors.body;
        c.popover = colors.raised;
        c.popover_foreground = colors.body;
        c.muted = colors.raised;
        c.muted_foreground = colors.secondary;
        c.border = colors.rule;
        c.input = colors.control_border;
        c.ring = colors.focus;
        c.caret = colors.body;
        c.selection = colors.selection;
        c.drag_border = colors.focus;
        c.drop_target = colors.selection;
        c.overlay = colors.stage.opacity(0.2);
        // GPUI overlays the track on the right edge of the content.
        c.scrollbar = gpui::transparent_black();
        c.scrollbar_thumb = colors.secondary.opacity(0.7);
        c.scrollbar_thumb_hover = colors.secondary;

        // The markdown renderer takes these from the toolkit's table defaults.
        c.table_head = colors.selected;
        c.table_head_foreground = colors.secondary;
        c.table_hover = colors.hover;
        c.table_row_border = colors.rule;

        // gpui-component calls the selected fill 'accent' and the action colour 'primary'.
        c.accent = colors.control_highlight;
        c.accent_foreground = colors.heading;
        c.primary = colors.accent;
        c.primary_hover = c.primary.lighten(0.1);
        c.primary_active = c.primary.darken(0.1);
        c.primary_foreground = colors.navigation;
        c.link = c.primary;
        c.link_hover = c.primary_hover;
        c.link_active = c.primary_active;
        c.secondary = colors.raised;
        c.secondary_hover = colors.selected;
        c.secondary_active = colors.selected.lighten(0.1);
        c.secondary_foreground = colors.body;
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
        c.switch = colors.switch_off;
        c.switch_thumb = colors.navigation;
        c.list = colors.raised;
        c.list_head = colors.raised;
        c.list_even = colors.raised;
        c.list_highlight_foreground = colors.mention;
        c.list_hover = colors.control_highlight;
        c.list_active = colors.control_highlight;
        c.list_active_border = colors.focus;
        c.info = colors.accent;
        c.info_foreground = colors.navigation;
        c.success = colors.online;
        c.success_foreground = colors.navigation;
        c.warning = colors.away;
        c.warning_foreground = colors.navigation;
        c.danger = colors.danger;
        c.danger_foreground = colors.navigation;
        c.danger_hover = c.danger.darken(0.08);
        c.danger_active = c.danger.darken(0.16);
        c.button_danger = colors.danger_fill;
        c.button_danger_hover = c.button_danger.darken(0.08);
        c.button_danger_active = c.button_danger.darken(0.16);
        c.button_danger_foreground = gpui::white();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(foreground: Hsla, background: Hsla, minimum: f32) {
        let luminance = |color: Hsla| {
            let gpui::Rgba { r, g, b, .. } = color.into();
            let linear = |c: f32| {
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
        };
        let a = luminance(background.blend(foreground));
        let b = luminance(background);
        let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
        assert!(
            ratio >= minimum,
            "{foreground:?} on {background:?}: {ratio:.2}:1, need {minimum}:1"
        );
    }

    #[gpui::test]
    fn quiet_text_and_controls_contrast_on_their_rendered_surfaces(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            let p = palette(cx);
            let t = Theme::global(cx);
            for ink in [p.accent, p.receiving, p.away] {
                contrast(ink, p.raised, 4.5);
            }
            for surface in [
                p.navigation,
                p.chat,
                p.raised,
                p.selected,
                p.control_highlight,
            ] {
                for ink in [p.body, p.heading, p.secondary, p.danger] {
                    contrast(ink, surface, 4.5);
                }
                contrast(t.ring, surface, 3.);
            }
            for fill in [
                t.button_primary,
                t.button_primary_hover,
                t.button_primary_active,
            ] {
                contrast(t.button_primary_foreground, fill, 4.5);
            }
            for fill in [p.watching, p.watching_hover, p.control_highlight] {
                contrast(p.media_ink, fill, 4.5);
            }
            for fill in [
                t.button_danger,
                t.button_danger_hover,
                t.button_danger_active,
                p.badge,
            ] {
                contrast(t.button_danger_foreground, fill, 4.5);
            }
            for fill in p.avatars {
                contrast(p.heading, fill, 4.5);
            }
            contrast(t.info_foreground, t.info, 4.5);
            contrast(t.danger_foreground, t.danger, 4.5);
            contrast(t.warning_foreground, t.warning, 4.5);
            contrast(t.success_foreground, t.success, 4.5);
            contrast(t.table_head_foreground, t.table_head, 4.5);
            for surface in [p.navigation, p.chat, p.raised] {
                contrast(t.scrollbar_thumb, surface, 3.);
                contrast(t.scrollbar_thumb_hover, surface, 3.);
            }
            contrast(p.online, p.navigation, 4.5);
            contrast(p.accent, p.selected, 4.5);
            contrast(p.silenced, p.chat.blend(p.danger.opacity(0.08)), 4.5);
            for ink in [p.heading, p.body, p.secondary] {
                contrast(ink, p.stage, 4.5);
            }
            for opacity in [0.2, 0.28, 0.36] {
                contrast(p.silenced, p.stage.blend(p.silenced.opacity(opacity)), 3.);
            }
            contrast(t.switch_thumb, t.switch, 3.);
            contrast(t.switch_thumb, t.primary, 3.);
            contrast(t.switch, p.raised, 3.);
            contrast(p.focus.opacity(0.7), p.raised, 3.);
            let error = p.raised.blend(p.danger.opacity(0.16));
            contrast(p.body, error, 4.5);
            contrast(p.danger, error, 3.);
            contrast(p.danger, p.chat.blend(p.danger.opacity(0.08)), 4.5);
            let row = p.chat.blend(p.mention.opacity(0.05));
            contrast(p.mention, row.blend(p.mention.opacity(0.14)), 4.5);
            contrast(p.mention, p.raised.blend(p.mention.opacity(0.14)), 4.5);
            contrast(p.mention, p.raised.blend(t.selection), 4.5);
            let chip = row.blend(p.reaction.opacity(0.14));
            contrast(p.body, chip, 4.5);
            contrast(p.reaction.opacity(0.72), chip, 3.);
        });
    }

    #[gpui::test]
    fn switching_palettes_repaints_cached_views_and_controls(cx: &mut gpui::TestAppContext) {
        use crate::connect::ConnectView;
        use gpui::{
            AppContext as _, Context, Entity, IntoElement, Render, StyleRefinement, Window,
        };

        struct CachedSignIn(Entity<ConnectView>);
        impl Render for CachedSignIn {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.0
                    .clone()
                    .cached(StyleRefinement::default().size_full())
            }
        }

        static OTHER: LazyLock<Palette> = LazyLock::new(|| Palette {
            navigation: rgb(0x003324).into(),
            chat: rgb(0x144335).into(),
            raised: rgb(0x005641).into(),
            secondary: rgb(0xbde6d2).into(),
            stage: rgb(0x001610).into(),
            hover: rgba(0x69ffd01a).into(),
            accent: rgb(0xffcd42).into(),
            selected: rgb(0x11685b).into(),
            selection: rgba(0x8ceffe66).into(),
            reaction: rgb(0xff9555).into(),
            mention: rgb(0xd8ff82).into(),
            focus: rgb(0x77faff).into(),
            online: rgb(0x55ff80).into(),
            away: rgb(0xee8888).into(),
            ..*QUIET
        });
        cx.update(|cx| {
            crate::init(cx);
            // Sample opaque dialog fills rather than the first frame of its fade-in.
            cx.set_reduce_motion(true);
            apply_zoom(125, cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| ConnectView::new(None, None, window, cx));
            let cached = cx.new(|_| CachedSignIn(view));
            gpui_component::Root::new(cached, window, cx)
        });
        let swaps = [(&*QUIET, &*OTHER), (&*OTHER, &*QUIET), (&*QUIET, &*OTHER)];
        for (active, inactive) in swaps {
            cx.update(|_, cx| apply_palette(active, cx));
            cx.run_until_parked();
            cx.update(|window, cx| {
                let theme = Theme::global(cx);
                assert_eq!(theme.font_size, px(20.));
                assert_eq!(theme.ring, active.focus);
                assert_eq!(theme.selection, active.selection);
                assert_eq!(theme.success, active.online);
                assert_eq!(theme.warning, active.away);
                assert_eq!(theme.table_head, active.selected);
                assert_eq!(theme.table_head_foreground, active.secondary);
                assert_eq!(theme.table_hover, active.hover);
                assert_eq!(theme.drag_border, active.focus);
                assert_eq!(theme.drop_target, active.selection);
                assert_eq!(theme.overlay, active.stage.opacity(0.2));
                assert_eq!(theme.scrollbar, gpui::transparent_black());
                assert_eq!(
                    theme.tokens.scrollbar_thumb.color,
                    active.secondary.opacity(0.7)
                );
                assert_eq!(theme.tokens.scrollbar_thumb_hover.color, active.secondary);
                assert_eq!(theme.list_highlight_foreground, active.mention);
                let quads = window.painted_quads();
                let painted = |color| quads.iter().any(|q| q.background.as_solid() == Some(color));
                assert!(painted(active.navigation.opacity(0.4)));
                assert!(painted(active.accent));
                assert!(!painted(inactive.navigation.opacity(0.4)));
                assert!(!painted(inactive.accent));
            });
        }
        #[cfg(debug_assertions)]
        {
            cx.simulate_resize(gpui::size(px(1280.), px(920.)));
            cx.run_until_parked();
            let at = cx.debug_bounds("component-library").unwrap().center();
            cx.simulate_click(at, Default::default());
            cx.run_until_parked();
            // Keep the same dialog, composer, message and reaction examples mounted.
            for (active, inactive) in swaps {
                cx.update(|_, cx| apply_palette(active, cx));
                cx.run_until_parked();
                cx.update(|window, cx| {
                    assert_eq!(Theme::global(cx).font_size, px(20.));
                    let quads = window.painted_quads();
                    let fills = |p: &Palette| {
                        [
                            p.navigation,
                            p.chat,
                            p.raised,
                            p.mention.opacity(0.05),
                            p.mention.opacity(0.14),
                            p.reaction.opacity(0.14),
                        ]
                    };
                    for (now, old) in fills(active).into_iter().zip(fills(inactive)) {
                        let painted =
                            |color| quads.iter().any(|q| q.background.as_solid() == Some(color));
                        assert!(painted(now), "missing gallery fill {now:?}");
                        assert!(!painted(old), "stale gallery fill {old:?}");
                    }
                });
            }
        }
    }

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
                assert_eq!(theme.tokens.button_primary.color, palette(cx).accent);
                assert_eq!(theme.tokens.sidebar_accent.color, palette(cx).selected);
            }
        });
    }
}
