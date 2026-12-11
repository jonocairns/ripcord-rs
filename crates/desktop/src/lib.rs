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
pub mod store;
pub mod voice;

use gpui::App;
use gpui_component::{Theme, ThemeMode};

/// Sets up gpui-component, the theme, and the network runtime.
pub fn init(cx: &mut App) {
    gpui_component::init(cx);
    Theme::change(ThemeMode::Dark, None, cx);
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
