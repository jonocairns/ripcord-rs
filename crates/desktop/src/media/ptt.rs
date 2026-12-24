//! Global voice keys. As in the v2.8 sidecar, poll hardware state rather
//! than registering shortcuts that take the keys away from a game.

use std::time::{Duration, Instant};

pub const SUPPORTED: bool = cfg!(any(windows, target_os = "macos"));
pub const MAX_DELAY_MS: u64 = 2000;

/// A test app can supply physical key codes without touching the OS keyboard.
#[derive(Clone)]
pub struct FakeKeys(pub tokio::sync::watch::Receiver<Vec<u16>>);

impl gpui::Global for FakeKeys {}

fn keyboard(fake: Option<&FakeKeys>) -> impl Fn(u16) -> bool {
    let pressed = fake.map(|keys| keys.0.borrow());
    move |code| match &pressed {
        Some(keys) => keys.contains(&code),
        None => down(code),
    }
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceKeyState(state_id: i32, keycode: u16) -> bool;
}

fn down(code: u16) -> bool {
    // SAFETY: both APIs only query keyboard state. On Windows the high
    // bit means down; the low bit can also be set after a release.
    #[cfg(windows)]
    unsafe {
        windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(code.into()) < 0
    }
    #[cfg(target_os = "macos")]
    unsafe {
        const HID_SYSTEM_STATE: i32 = 1;
        CGEventSourceKeyState(HID_SYSTEM_STATE, code)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = code;
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keybind {
    key: u16,
    // Control, Alt, Shift, Meta. Both sides of a modifier count.
    modifiers: [bool; 4],
}

/// CoreGraphics keycode and Windows virtual key, respectively.
fn code(mac: u16, win: u16) -> u16 {
    if cfg!(windows) { win } else { mac }
}

fn key_code(name: &str) -> Option<u16> {
    const LETTERS: &[u8; 26] = b"\x00\x0B\x08\x02\x0E\x03\x05\x04\x22\x26\x28\x25\x2E\x2D\x1F\x23\x0C\x0F\x01\x11\x20\x09\x0D\x07\x10\x06";
    const DIGITS: [u16; 10] = [0x1D, 0x12, 0x13, 0x14, 0x15, 0x17, 0x16, 0x1A, 0x1C, 0x19];
    const FUNCTION: [u16; 20] = [
        0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F, 0x69, 0x6B, 0x71,
        0x6A, 0x40, 0x4F, 0x50, 0x5A,
    ];
    const NUMPAD: [u16; 10] = [0x52, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5B, 0x5C];
    if let Some([c]) = name.strip_prefix("Key").map(str::as_bytes) {
        let c = c.to_ascii_uppercase();
        return c
            .is_ascii_uppercase()
            .then(|| code(LETTERS[(c - b'A') as usize] as u16, c.into()));
    }
    for (prefix, keys, base) in [("Digit", DIGITS, 0x30), ("Numpad", NUMPAD, 0x60)] {
        if let Some([c]) = name.strip_prefix(prefix).map(str::as_bytes)
            && c.is_ascii_digit()
        {
            let i = c - b'0';
            return Some(code(keys[i as usize], base + i as u16));
        }
    }
    if let Some(n) = name.strip_prefix('F').and_then(|n| n.parse::<u16>().ok()) {
        return if cfg!(windows) {
            (1..=24).contains(&n).then(|| 0x6F + n)
        } else {
            FUNCTION.get(n.checked_sub(1)? as usize).copied()
        };
    }
    Some(match name {
        "Space" => code(0x31, 0x20),
        "Enter" => code(0x24, 0x0D),
        "Escape" => code(0x35, 0x1B),
        "Backspace" => code(0x33, 0x08),
        "Tab" => code(0x30, 0x09),
        "CapsLock" => code(0x39, 0x14),
        "ArrowLeft" => code(0x7B, 0x25),
        "ArrowRight" => code(0x7C, 0x27),
        "ArrowDown" => code(0x7D, 0x28),
        "ArrowUp" => code(0x7E, 0x26),
        "Backquote" => code(0x32, 0xC0),
        "Minus" => code(0x1B, 0xBD),
        "Equal" => code(0x18, 0xBB),
        "BracketLeft" => code(0x21, 0xDB),
        "BracketRight" => code(0x1E, 0xDD),
        "Backslash" => code(0x2A, 0xDC),
        "Semicolon" => code(0x29, 0xBA),
        "Quote" => code(0x27, 0xDE),
        "Comma" => code(0x2B, 0xBC),
        "Period" => code(0x2F, 0xBE),
        "Slash" => code(0x2C, 0xBF),
        "Delete" => code(0x75, 0x2E),
        "Home" => code(0x73, 0x24),
        "End" => code(0x77, 0x23),
        "PageUp" => code(0x74, 0x21),
        "PageDown" => code(0x79, 0x22),
        "NumpadMultiply" => code(0x43, 0x6A),
        "NumpadAdd" => code(0x45, 0x6B),
        "NumpadSubtract" => code(0x4E, 0x6D),
        "NumpadDecimal" => code(0x41, 0x6E),
        "NumpadDivide" => code(0x4B, 0x6F),
        "NumpadEnter" => code(0x4C, 0x0D),
        "NumLock" if cfg!(windows) => 0x90,
        "ScrollLock" if cfg!(windows) => 0x91,
        "Insert" if cfg!(windows) => 0x2D,
        _ => return None,
    })
}

/// GPUI reports the key label. Keep v2.8's physical-key names on disk.
pub fn record(stroke: &gpui::Keystroke) -> Option<String> {
    let m = stroke.modifiers;
    let mut parts = Vec::new();
    for (held, name) in [
        (m.control, "Control"),
        (m.alt, "Alt"),
        (m.shift, "Shift"),
        (m.platform, "Meta"),
    ] {
        if held {
            parts.push(name);
        }
    }
    let key = stroke.key.as_str();
    let primary = match key.as_bytes() {
        [c] if c.is_ascii_alphabetic() => format!("Key{}", key.to_ascii_uppercase()),
        [c] if c.is_ascii_digit() => {
            let pad = format!("Numpad{key}");
            if key_code(&pad).is_some_and(down) {
                pad
            } else {
                format!("Digit{key}")
            }
        }
        [b'f', ..] => key.to_ascii_uppercase(),
        _ => match key {
            "space" => "Space",
            "enter" => "Enter",
            "tab" => "Tab",
            "backspace" => "Backspace",
            "left" => "ArrowLeft",
            "right" => "ArrowRight",
            "up" => "ArrowUp",
            "down" => "ArrowDown",
            "delete" => "Delete",
            "insert" => "Insert",
            "home" => "Home",
            "end" => "End",
            "pageup" => "PageUp",
            "pagedown" => "PageDown",
            "`" | "~" => "Backquote",
            "-" | "_" => "Minus",
            "=" | "+" => "Equal",
            "[" | "{" => "BracketLeft",
            "]" | "}" => "BracketRight",
            "\\" | "|" => "Backslash",
            ";" | ":" => "Semicolon",
            "'" | "\"" => "Quote",
            "," | "<" => "Comma",
            "." | ">" => "Period",
            "/" | "?" => "Slash",
            _ => return None,
        }
        .to_owned(),
    };
    key_code(&primary)?;
    parts.push(&primary);
    Some(parts.join("+"))
}

pub fn label(part: &str) -> &str {
    match part.trim() {
        "Meta" if cfg!(target_os = "macos") => "Command",
        "Meta" if cfg!(windows) => "Win",
        "Alt" if cfg!(target_os = "macos") => "Option",
        name => name
            .strip_prefix("Key")
            .or_else(|| name.strip_prefix("Digit"))
            .unwrap_or(name),
    }
}

impl Keybind {
    pub fn parse(keybind: &str) -> Result<Keybind, String> {
        let mut modifiers = [false; 4];
        let mut key = None;
        for token in keybind.split('+').map(str::trim) {
            match token {
                "Control" | "Ctrl" => modifiers[0] = true,
                "Alt" | "Option" => modifiers[1] = true,
                "Shift" => modifiers[2] = true,
                "Meta" | "Command" => modifiers[3] = true,
                "" => return Err("Choose a key.".into()),
                _ if key.is_some() => return Err("Use one key, with modifiers.".into()),
                _ => key = Some(token),
            }
        }
        let key = key.ok_or("Choose a key.")?;
        let key = key_code(key).ok_or_else(|| format!("{key} cannot be a global key."))?;
        Ok(Self { key, modifiers })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub talk: bool,
    pub mute: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct Controls {
    pub delay: Duration,
    pub talk_epoch: u64,
}

#[derive(Default)]
struct Hold {
    armed: bool,
    pressed: bool,
    release: Option<Instant>,
}

impl Hold {
    fn update(
        &mut self,
        down: bool,
        matches: bool,
        keep: bool,
        now: Instant,
        delay: Duration,
    ) -> bool {
        // Modifier changes alone cannot turn mute into talk on a shared key.
        if self.armed && down && matches {
            self.pressed = true;
            self.release = None;
        } else if self.pressed && (!down || !keep) {
            self.pressed = false;
            self.release = Some(now + delay);
        }
        self.armed = !down;
        self.pressed || self.release.is_some_and(|deadline| now < deadline)
    }
}

pub struct Keys {
    talk: Option<Keybind>,
    mute: Option<Keybind>,
    talking: Hold,
    muting: Hold,
    talk_epoch: u64,
}

impl Keys {
    /// A bad stored binding must not disable the other key. v2.8 keeps
    /// talk on a collision; the settings editor rejects it before saving.
    pub fn new(
        talk: Option<&str>,
        mute: Option<&str>,
        mut warn: impl FnMut(String),
    ) -> Option<Self> {
        let mut parse = |label: &str, value: Option<&str>| {
            Keybind::parse(value?)
                .inspect_err(|e| warn(format!("{label}: {e}")))
                .ok()
        };
        let talk = parse("Push to talk", talk);
        let mut mute = parse("Push to mute", mute);
        if talk.is_some() && talk == mute {
            warn("Push to mute matches push to talk and was ignored.".into());
            mute = None;
        }
        (talk.is_some() || mute.is_some()).then(|| Self {
            talk,
            mute,
            talking: Hold::default(),
            muting: Hold::default(),
            talk_epoch: 0,
        })
    }

    /// Reconcile mute synchronously, before applying audio. A previously
    /// latched mute can have lost its modifier while the primary stayed down.
    /// Talk always starts disarmed and needs a fresh primary press.
    pub(crate) fn initial(&mut self, muted: bool, fake: Option<&FakeKeys>) -> Held {
        self.start(muted, keyboard(fake))
    }

    fn start(&mut self, muted: bool, down: impl Fn(u16) -> bool) -> Held {
        self.muting.armed = true;
        self.muting.pressed = muted;
        self.sample(down, Instant::now(), Duration::ZERO)
    }

    fn sample(&mut self, down: impl Fn(u16) -> bool, now: Instant, delay: Duration) -> Held {
        let either = |left, right| down(left) || down(right);
        let modifiers = [
            either(code(0x3B, 0xA2), code(0x3E, 0xA3)),
            either(code(0x3A, 0xA4), code(0x3D, 0xA5)),
            either(code(0x38, 0xA0), code(0x3C, 0xA1)),
            either(code(0x37, 0x5B), code(0x36, 0x5C)),
        ];
        // Shift to sprint must not cut speech or unmute. Only talk needs
        // its required modifiers to stay down after activation.
        let includes = |b: Keybind| {
            b.modifiers
                .iter()
                .zip(modifiers)
                .all(|(&required, pressed)| !required || pressed)
        };
        let talk_down = self.talk.is_some_and(|b| down(b.key));
        Held {
            talk: self.talk.is_some_and(|b| {
                self.talking
                    .update(talk_down, modifiers == b.modifiers, includes(b), now, delay)
            }),
            mute: self.mute.is_some_and(|b| {
                let shared = self.talk.is_some_and(|talk| talk.key == b.key);
                let pressed = if shared { talk_down } else { down(b.key) };
                let matches = if shared {
                    modifiers == b.modifiers
                } else {
                    includes(b)
                };
                self.muting.update(pressed, matches, true, now, delay)
            }),
        }
    }

    /// Disarm only talk after an interruption. Mute keeps its primary latch
    /// and its original release deadline even if the connection changed.
    fn poll(&mut self, down: impl Fn(u16) -> bool, now: Instant, controls: Controls) -> Held {
        if self.talk_epoch != controls.talk_epoch {
            self.talk_epoch = controls.talk_epoch;
            self.talking = Hold::default();
        }
        self.sample(down, now, controls.delay)
    }

    /// Publish one snapshot for the pair so simultaneous transitions never
    /// briefly open the mic. Dropping the UI receiver retires this watcher.
    pub(crate) async fn watch(
        mut self,
        fake: Option<FakeKeys>,
        controls: tokio::sync::watch::Receiver<Controls>,
        tx: tokio::sync::watch::Sender<(u64, Held)>,
    ) {
        let mut tick = tokio::time::interval(Duration::from_millis(8));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        while !tx.is_closed() {
            tick.tick().await;
            let current = *controls.borrow();
            let held = self.poll(keyboard(fake.as_ref()), Instant::now(), current);
            let sample = (self.talk_epoch, held);
            tx.send_if_modified(|last| std::mem::replace(last, sample).1 != held);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_v2_8_keybinds() {
        let bind = Keybind::parse("Control+Shift+KeyV").unwrap();
        assert_eq!(bind.modifiers, [true, false, true, false]);
        assert_eq!(bind.key, code(0x09, 0x56));
        assert_eq!(Keybind::parse("F13").unwrap().key, code(0x69, 0x7C));
        assert_eq!(Keybind::parse("Digit5").unwrap().key, code(0x17, 0x35));
        assert_eq!(Keybind::parse("KeyZ").unwrap().key, code(0x06, 0x5A));
        assert_eq!(Keybind::parse("Numpad9").unwrap().key, code(0x5C, 0x69));
        assert_eq!(Keybind::parse("F24").is_ok(), cfg!(windows));
        assert!(Keybind::parse("F25").is_err());
        assert!(Keybind::parse("Control").is_err());
        assert!(Keybind::parse("KeyA+KeyB").is_err());
        assert!(Keybind::parse("MediaPlayPause").is_err());
    }

    #[test]
    fn stored_duplicates_keep_talk_and_invalid_keys_are_independent() {
        let mut warnings = vec![];
        let mut warn = |e| warnings.push(e);
        let keys = Keys::new(
            Some("Ctrl+Shift+KeyT"),
            Some("Shift + Control + KeyT"),
            &mut warn,
        )
        .unwrap();
        assert!(keys.talk.is_some() && keys.mute.is_none());
        let keys = Keys::new(Some("Ctrl"), Some("F6"), &mut warn).unwrap();
        assert!(keys.talk.is_none() && keys.mute.is_some());
        assert_eq!(warnings.len(), 2);
    }

    #[test]
    fn fresh_primary_press_and_exact_modifiers_on_either_side() {
        let mut keys = Keys::new(Some("Control+Space"), None, |_| unreachable!()).unwrap();
        let mut talk = |pressed: &[u16]| {
            keys.sample(|c| pressed.contains(&c), Instant::now(), Duration::ZERO)
                .talk
        };
        let space = code(0x31, 0x20);
        let left = code(0x3B, 0xA2);
        let right = code(0x3E, 0xA3);
        assert!(!talk(&[space, left]));
        assert!(!talk(&[space]));
        assert!(!talk(&[space, right]));
        assert!(!talk(&[right]));
        let shift = code(0x38, 0xA0);
        assert!(!talk(&[space, right, shift]));
        assert!(!talk(&[]));
        assert!(talk(&[space, right]));
        assert!(talk(&[space, right, shift]));
        assert!(!talk(&[space, shift]));
        assert!(!talk(&[space, left]));
        assert!(!talk(&[]));
        assert!(talk(&[space, left]));
        assert!(!talk(&[]));
    }

    #[test]
    fn sprint_before_mute_and_paste_before_talk() {
        let shift = code(0x38, 0xA0);
        let ctrl = code(0x3B, 0xA2);
        let v = code(0x09, 0x56);
        let m = code(0x2E, 0x4D);
        let mut keys = Keys::new(Some("KeyV"), Some("KeyM"), |_| unreachable!()).unwrap();
        let mut sample =
            |pressed: &[u16]| keys.sample(|c| pressed.contains(&c), Instant::now(), Duration::ZERO);
        assert_eq!(sample(&[shift]), Held::default());
        assert!(sample(&[shift, m]).mute);
        assert_eq!(sample(&[ctrl]), Held::default());
        assert!(!sample(&[ctrl, v]).talk);
        assert!(!sample(&[v]).talk);
        let mut shared = Keys::new(Some("Ctrl+KeyV"), Some("KeyV"), |_| unreachable!()).unwrap();
        shared.start(false, |_| false);
        assert_eq!(
            shared.sample(|c| [ctrl, v].contains(&c), Instant::now(), Duration::ZERO),
            Held {
                talk: true,
                mute: false
            }
        );
    }

    #[test]
    fn restart_resamples_mute_without_rearming_talk() {
        let space = code(0x31, 0x20);
        let ctrl = code(0x3B, 0xA2);
        let new = || Keys::new(Some("Space"), Some("Ctrl+Space"), |_| unreachable!()).unwrap();
        let muted = Held {
            talk: false,
            mute: true,
        };
        assert_eq!(new().start(false, |c| [space, ctrl].contains(&c)), muted);
        assert_eq!(new().start(false, |c| c == space), Held::default());
        assert_eq!(new().start(true, |_| false), Held::default());
        let mut keys = new();
        assert_eq!(keys.start(true, |c| c == space), muted);
        let mut sample =
            |pressed| keys.sample(|c| pressed && c == space, Instant::now(), Duration::ZERO);
        assert_eq!(sample(true), muted);
        assert_eq!(sample(false), Held::default());
        assert!(sample(true).talk);
    }

    #[test]
    fn mute_latches_until_primary_release_even_when_modifiers_change() {
        let mut keys = Keys::new(Some("Space"), Some("Ctrl+Space"), |_| unreachable!()).unwrap();
        let mut sample =
            |pressed: &[u16]| keys.sample(|c| pressed.contains(&c), Instant::now(), Duration::ZERO);
        let space = code(0x31, 0x20);
        let ctrl = code(0x3B, 0xA2);
        let shift = code(0x38, 0xA0);
        let muted = Held {
            talk: false,
            mute: true,
        };
        assert_eq!(sample(&[ctrl]), Held::default());
        assert_eq!(sample(&[ctrl, space]), muted);
        assert_eq!(sample(&[ctrl, space, shift]), muted);
        assert_eq!(sample(&[space]), muted);
        assert_eq!(sample(&[]), Held::default());
        assert!(sample(&[space]).talk);
    }

    #[test]
    fn reconnect_disarms_held_talk_but_keeps_the_mute_deadline() {
        let mut keys = Keys::new(Some("KeyT"), Some("KeyM"), |_| unreachable!()).unwrap();
        let t = code(0x11, 0x54);
        let m = code(0x2E, 0x4D);
        let start = Instant::now();
        let mut poll = |ms, talk_epoch, pressed: &[u16]| {
            let held = keys.poll(
                |c| pressed.contains(&c),
                start + Duration::from_millis(ms),
                Controls {
                    delay: Duration::from_millis(125),
                    talk_epoch,
                },
            );
            (held.talk, held.mute)
        };
        assert_eq!(poll(0, 0, &[]), (false, false));
        assert_eq!(poll(10, 0, &[t]), (true, false));
        assert_eq!(poll(20, 1, &[t, m]), (false, true));
        assert_eq!(poll(30, 1, &[t]), (false, true));
        assert_eq!(poll(154, 2, &[t]), (false, true));
        assert_eq!(poll(155, 2, &[t]), (false, false));
        assert_eq!(poll(160, 2, &[]), (false, false));
        assert_eq!(poll(170, 2, &[t]), (true, false));
    }

    #[test]
    fn releasing_or_repressing_one_key_never_changes_the_other_deadline() {
        let start = Instant::now();
        let t = code(0x11, 0x54);
        let m = code(0x2E, 0x4D);
        for first in [t, m] {
            let mut keys = Keys::new(Some("KeyT"), Some("KeyM"), |_| unreachable!()).unwrap();
            let mut sample = |ms, pressed: &[u16]| {
                let h = keys.sample(
                    |c| pressed.contains(&c),
                    start + Duration::from_millis(ms),
                    Duration::from_millis(100),
                );
                (h.talk, h.mute)
            };
            let other = if first == t { m } else { t };
            assert_eq!(sample(0, &[]), (false, false));
            assert_eq!(sample(10, &[t, m]), (true, true));
            assert_eq!(sample(20, &[other]), (true, true));
            assert_eq!(sample(45, &[]), (true, true));
            assert_eq!(sample(119, &[]), (true, true));
            assert_eq!(sample(120, &[]), (other == t, other == m));
            assert_eq!(sample(130, &[other]), (other == t, other == m));
            assert_eq!(sample(150, &[]), (other == t, other == m));
            assert_eq!(sample(250, &[]), (false, false));
        }
    }
}
