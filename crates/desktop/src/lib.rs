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
pub mod idle;
#[cfg(debug_assertions)]
mod library;
pub mod media;
pub mod messages;
mod mixer;
pub mod net;
pub mod settings;
mod sounds;
pub mod store;
#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod support;
pub mod theme;
#[cfg(any(windows, test))]
mod updates;
pub mod voice;
mod widgets;
#[cfg(windows)]
mod windows_clipboard;

#[cfg(test)]
use crate as desktop;
use gpui::App;
pub(crate) use theme::{apply_zoom, ui, ui_px};

gpui_kit_assets::icon_assets!(
    ChatIcons,
    [
        Hash,
        Lock,
        Ban,
        Check,
        Settings,
        Download,
        RefreshCw,
        RotateCw,
        ArrowLeft,
        ChevronRight,
        ChevronDown,
        Eye,
        EyeOff,
        Ellipsis,
        AppWindow,
        Pin,
        PinOff,
        PictureInPicture2,
        CornerDownLeft,
        CircleStop,
        Maximize,
        Minimize,
        Gauge,
        MessageSquare,
        Trash,
        UserRound,
        Server,
        HardDrive,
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
        VolumeX,
        SlidersHorizontal,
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
        WifiOff,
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
    // ClearType leaves coloured edges on small text against dark surfaces.
    #[cfg(windows)]
    cx.set_text_rendering_mode(gpui::TextRenderingMode::Grayscale);
    // Figtree, under the OFL in assets/fonts/figtree. Static faces, because
    // Linux picks the face whose stored weight is closest and draws at that
    // weight, so a variable file would render every weight the same.
    macro_rules! figtree {
        ($($face:literal),*) => {
            vec![$(std::borrow::Cow::Borrowed(
                include_bytes!(concat!("../../../assets/fonts/figtree/Figtree-", $face, ".ttf"))
                    .as_slice(),
            )),*]
        };
    }
    cx.text_system()
        .add_fonts(figtree!(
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
        gpui::KeyBinding::new(
            "escape",
            gpui_component::input::Escape,
            Some("Settings || ComponentLibrary"),
        ),
        // Let Enter activate the focused control instead of dismissing the entire dialog.
        gpui::KeyBinding::new(
            "enter",
            gpui::Unbind(<gpui_component::dialog::Confirm as gpui::Action>::name_for_type().into()),
            Some("PeopleDialog || SharePicker || DesktopUpdates || ConfirmBody"),
        ),
    ]);
    theme::init(cx);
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
