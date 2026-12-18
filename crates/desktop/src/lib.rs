//! The Ripcord desktop app: GPUI and gpui-component over `ripcord-client`.
//!
//! [`app::RipcordApp`] is the window's root view. It shows [`connect`] until
//! a session is signed in, then [`chat`]. The binary in `main.rs` opens it;
//! the headless tests in `tests/flows.rs` drive it against a real server.
//! [`voice`] runs voice channels over the LiveKit session in [`media`].

pub mod app;
pub mod chat;
pub mod composer;
pub mod connect;
pub mod media;
pub mod messages;
pub mod net;
pub mod settings;
mod sounds;
pub mod store;
pub mod voice;

use gpui::App;
use gpui_component::{Theme, ThemeMode};

/// A design pixel at 100% zoom. Root resolves rems before GPUI applies the display DPI.
pub(crate) const fn ui(value: f32) -> gpui::Rems {
    gpui::rems(value / 16.)
}

/// For component APIs and viewport geometry that require resolved logical pixels.
pub(crate) fn ui_px(value: f32, cx: &App) -> gpui::Pixels {
    ui(value).to_pixels(Theme::global(cx).font_size)
}

fn apply_zoom(percent: u16, cx: &mut App) {
    let scale = f32::from(percent) / 100.;
    Theme::update(cx, |theme| {
        theme.font_size = gpui::px(16. * scale);
        theme.mono_font_size = gpui::px(13. * scale);
    });
}

gpui_kit_assets::icon_assets!(
    ChatIcons,
    [
        Hash,
        Lock,
        Ban,
        Check,
        Settings,
        ArrowLeft,
        ChevronRight,
        ChevronDown,
        Ellipsis,
        AppWindow,
        Gauge,
        MessageSquare,
        Trash,
        UserRound,
        Server,
        Link2,
        FaceSlightlySmiling,
        Camera,
        Key,
        Image,
        Users,
        CalendarDays,
        Pencil,
        Shield,
        Plus,
        PanelRightClose,
        SendHorizontal,
        FileText,
        Volume2,
        Mic,
        MicOff,
        Headphones,
        HeadphoneOff,
        ScreenShare,
        MonitorStop,
        Monitor,
        Video,
        VideoOff,
        PhoneOff,
        Signal,
        AudioLines
    ]
);

/// Add the chat and call icons without embedding the full Lucide catalog.
pub struct Assets;

impl gpui::AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        match ChatIcons.load(path)? {
            Some(bytes) => Ok(Some(bytes)),
            None => gpui_kit_assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<gpui::SharedString>> {
        let mut paths = gpui_kit_assets::Assets.list(path)?;
        paths.extend(ChatIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// Sets up gpui-component, the theme, and the network runtime.
pub fn init(cx: &mut App) {
    gpui_component::init(cx);
    // Inter 4.1, under the OFL in assets/fonts/inter. Static faces, because
    // Linux picks the face whose stored weight is closest and draws at that
    // weight, so a variable file would render every weight the same.
    macro_rules! inter {
        ($($face:literal),*) => {
            vec![$(std::borrow::Cow::Borrowed(
                include_bytes!(concat!("../../../assets/fonts/inter/Inter-", $face, ".ttf"))
                    .as_slice(),
            )),*]
        };
    }
    cx.text_system()
        .add_fonts(inter!(
            "Regular",
            "Italic",
            "Medium",
            "MediumItalic",
            "SemiBold",
            "SemiBoldItalic",
            "Bold",
            "BoldItalic",
            "Black",
            "BlackItalic"
        ))
        .expect("the bundled fonts load");
    cx.bind_keys([
        gpui::KeyBinding::new("escape", gpui_component::input::Escape, Some("Settings")),
        // Let Enter activate the focused control instead of dismissing the entire dialog.
        gpui::KeyBinding::new(
            "enter",
            gpui::Unbind(<gpui_component::dialog::Confirm as gpui::Action>::name_for_type().into()),
            Some("PeopleDialog"),
        ),
    ]);
    Theme::change(ThemeMode::Dark, None, cx);
    // Match the sidebar, conversation and raised surfaces in iOS's RipcordTheme.
    Theme::update(cx, |theme| {
        theme.font_family = "Inter".into();
        let colors = &mut theme.colors;
        colors.title_bar = gpui::rgb(0x06060b).into();
        colors.sidebar = gpui::rgb(0x0e0d14).into();
        colors.sidebar_foreground = colors.muted_foreground.opacity(0.85);
        colors.sidebar_accent = gpui::rgb(0x2b2a35).into();
        colors.sidebar_border = gpui::rgba(0x74737c21).into();
        colors.background = gpui::rgb(0x16151d).into();
        colors.popover = gpui::rgb(0x1e1c25).into();
        colors.secondary = gpui::rgb(0x282531).into();
        colors.border = gpui::rgb(0x373342).into();
        colors.accent = gpui::rgb(0x393052).into();
        colors.primary = gpui::rgb(0xa684ff).into();
        colors.primary_hover = gpui::rgb(0xb69aff).into();
        colors.primary_active = gpui::rgb(0x9672f2).into();
        colors.primary_foreground = colors.sidebar;
        colors.button_primary = colors.primary;
        colors.button_primary_hover = colors.primary_hover;
        colors.button_primary_active = colors.primary_active;
        colors.button_primary_foreground = colors.primary_foreground;
        colors.switch = gpui::rgb(0x666174).into();
        colors.switch_thumb = colors.foreground;
        colors.success = gpui::rgb(0x49c290).into();
    });
    net::init(cx);
}

/// Parses `#rgb` or `#rrggbb`, as roles and banners store colours.
pub fn parse_color(color: &str) -> Option<gpui::Hsla> {
    let hex = color.strip_prefix('#')?;
    let hex = match hex.len() {
        3 => hex.chars().flat_map(|c| [c, c]).collect(),
        6 => hex.to_string(),
        _ => return None,
    };
    let rgb = u32::from_str_radix(&hex, 16).ok()?;
    Some(gpui::rgb(rgb).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_short_and_long_hex_colours() {
        assert_eq!(parse_color("#f80"), parse_color("#ff8800"));
        assert_ne!(parse_color("#f80"), parse_color("#f08"));
        assert_eq!(parse_color("ff8800"), None);
        assert_eq!(parse_color("#ff88"), None);
        assert_eq!(parse_color("#ggg"), None);
    }
}
