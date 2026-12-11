//! Global push-to-talk on macOS: polls the keyboard's hardware state every
//! 8 ms, so the key works while another app has focus. Ported from the
//! sidecar's `apps/desktop/sidecar/src/platform/macos.rs`. Keybinds use
//! v2.8's format, `KeyboardEvent.code` names joined with `+`, such as
//! `Control+Space` or `F13`. Other platforms have no global key yet, so a
//! keybind fails to parse there.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Whether this platform has a global push-to-talk key.
pub const SUPPORTED: bool = cfg!(target_os = "macos");

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceKeyState(state_id: i32, keycode: u16) -> bool;
}

#[cfg(target_os = "macos")]
const HID_SYSTEM_STATE: i32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct Keybind {
    key: u16,
    ctrl: bool,
    alt: bool,
    shift: bool,
    meta: bool,
}

/// macOS virtual key codes by `KeyboardEvent.code` name.
fn key_code(name: &str) -> Option<u16> {
    const LETTERS: &[u8; 26] = b"\x00\x0B\x08\x02\x0E\x03\x05\x04\x22\x26\x28\x25\x2E\x2D\x1F\x23\x0C\x0F\x01\x11\x20\x09\x0D\x07\x10\x06";
    const DIGITS: [u16; 10] = [0x1D, 0x12, 0x13, 0x14, 0x15, 0x17, 0x16, 0x1A, 0x1C, 0x19];
    const FUNCTION: [u16; 20] = [
        0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F, 0x69, 0x6B, 0x71,
        0x6A, 0x40, 0x4F, 0x50, 0x5A,
    ];
    if let Some(letter) = name.strip_prefix("Key").filter(|l| l.len() == 1) {
        let c = letter.as_bytes()[0];
        return c
            .is_ascii_uppercase()
            .then(|| LETTERS[(c - b'A') as usize] as u16);
    }
    if let Some(digit) = name
        .strip_prefix("Digit")
        .and_then(|d| d.parse::<usize>().ok())
    {
        return DIGITS.get(digit).copied();
    }
    if let Some(n) = name.strip_prefix('F').and_then(|n| n.parse::<usize>().ok()) {
        return FUNCTION.get(n.checked_sub(1)?).copied();
    }
    Some(match name {
        "Space" => 0x31,
        "Enter" => 0x24,
        "Escape" => 0x35,
        "Backspace" => 0x33,
        "Tab" => 0x30,
        "CapsLock" => 0x39,
        "ArrowLeft" => 0x7B,
        "ArrowRight" => 0x7C,
        "ArrowDown" => 0x7D,
        "ArrowUp" => 0x7E,
        "Backquote" => 0x32,
        "Minus" => 0x1B,
        "Equal" => 0x18,
        "BracketLeft" => 0x21,
        "BracketRight" => 0x1E,
        "Backslash" => 0x2A,
        "Semicolon" => 0x29,
        "Quote" => 0x27,
        "Comma" => 0x2B,
        "Period" => 0x2F,
        "Slash" => 0x2C,
        _ => return None,
    })
}

impl Keybind {
    pub fn parse(keybind: &str) -> Result<Keybind, String> {
        if !SUPPORTED {
            return Err("Global push-to-talk works only on macOS for now.".into());
        }
        let mut bind = Keybind {
            key: 0,
            ctrl: false,
            alt: false,
            shift: false,
            meta: false,
        };
        let mut key = None;
        for token in keybind.split('+').map(str::trim).filter(|t| !t.is_empty()) {
            match token {
                "Control" | "Ctrl" => bind.ctrl = true,
                "Alt" | "Option" => bind.alt = true,
                "Shift" => bind.shift = true,
                "Meta" | "Command" => bind.meta = true,
                _ if key.is_some() => return Err("Use one key, with modifiers.".into()),
                _ => key = Some(token),
            }
        }
        let key = key.ok_or("Choose a key.")?;
        bind.key = key_code(key).ok_or_else(|| format!("{key} cannot be a global key."))?;
        Ok(bind)
    }

    #[cfg(not(target_os = "macos"))]
    fn held(&self) -> bool {
        false
    }

    #[cfg(target_os = "macos")]
    fn held(&self) -> bool {
        // SAFETY: a read-only query of the keyboard state.
        let down = |code| unsafe { CGEventSourceKeyState(HID_SYSTEM_STATE, code) };
        let either = |left, right| down(left) || down(right);
        down(self.key)
            && either(0x3B, 0x3E) == self.ctrl
            && either(0x3A, 0x3D) == self.alt
            && either(0x38, 0x3C) == self.shift
            && either(0x37, 0x36) == self.meta
    }
}

/// Watches a keybind until dropped, calling `on_change` from its own thread
/// each time the key goes down or up.
pub struct PushToTalk {
    stop: Arc<AtomicBool>,
}

impl PushToTalk {
    pub fn start(keybind: Keybind, on_change: impl Fn(bool) + Send + 'static) -> PushToTalk {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        std::thread::Builder::new()
            .name("ripcord-ptt".into())
            .spawn(move || {
                let mut held = false;
                while !thread_stop.load(Ordering::Relaxed) {
                    let now = keybind.held();
                    if now != held {
                        held = now;
                        on_change(held);
                    }
                    std::thread::sleep(Duration::from_millis(8));
                }
                if held {
                    on_change(false);
                }
            })
            .expect("starting the push-to-talk thread");
        PushToTalk { stop }
    }
}

impl Drop for PushToTalk {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn parses_v2_8_keybinds() {
        let bind = Keybind::parse("Control+Shift+KeyV").unwrap();
        assert_eq!(
            (bind.key, bind.ctrl, bind.shift, bind.alt),
            (0x09, true, true, false)
        );
        assert_eq!(Keybind::parse("F13").unwrap().key, 0x69);
        assert_eq!(Keybind::parse("Digit5").unwrap().key, 0x17);
        assert_eq!(Keybind::parse("KeyZ").unwrap().key, 0x06);
        assert!(Keybind::parse("Control").is_err());
        assert!(Keybind::parse("KeyA+KeyB").is_err());
        assert!(Keybind::parse("MediaPlayPause").is_err());
    }
}
