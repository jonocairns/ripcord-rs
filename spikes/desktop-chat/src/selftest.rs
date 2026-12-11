//! In-process checks that need no Screen Recording, Accessibility or
//! event-posting permission: screenshots through `screencapture -l` when
//! permitted and `Window::render_to_image` otherwise,
//! keystrokes as NSEvents sent to our own window (so they pass through the
//! selected input method like hardware keys), and a walk of the
//! NSAccessibility tree that VoiceOver reads.
//!
//! `RIPCORD_SELFTEST=<dir>` writes PNGs and `ax-tree.txt` there;
//! `RIPCORD_TIS=<path>` is the compiled `tools/tis.swift`.
//! `RIPCORD_SELFTEST_BENCH=1` instead scrolls the whole channel up and down,
//! forcing one frame per step through the view's `displayLayer:`, which works
//! while the window is occluded and GPUI's display link is stopped.
//!
//! The real-input-method part fails (exit 1) when Enter or Space while
//! composing sends the message instead of committing it, or when the composer
//! holds no CJK text after the commit. Behind a locked screen the input method
//! never engages, so that part fails there.

use std::{
    fmt::Write as _,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

use gpui::{
    AsyncWindowContext, Context, Focusable as _, PlatformInput, ScrollDelta, ScrollEvent,
    WeakEntity, Window, point, px,
};
use objc2::{MainThreadMarker, msg_send, rc::Retained, runtime::AnyObject, sel};
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSWindow};
use objc2_foundation::{NSArray, NSPoint, NSRange, NSRect, NSString};

use crate::ChatApp;

const JAPANESE: &str = "com.apple.inputmethod.Kotoeri.RomajiTyping.Japanese";
const PINYIN: &str = "com.apple.inputmethod.SCIM.ITABC";
/// A mode can only be selected once its parent input method is enabled.
const SOURCES: &[&str] = &[
    "com.apple.inputmethod.Kotoeri.RomajiTyping",
    JAPANESE,
    "com.apple.inputmethod.SCIM",
    PINYIN,
];

pub fn start(dir: PathBuf, window: &mut Window, cx: &mut Context<ChatApp>) {
    let tis = std::env::var("RIPCORD_TIS").expect("RIPCORD_TIS");
    cx.spawn_in(window, async move |this, cx| {
        let wait = async |cx: &mut AsyncWindowContext, ms| {
            cx.background_executor()
                .timer(Duration::from_millis(ms))
                .await
        };
        let tis = |args: &[&str]| {
            let out = Command::new(&tis).args(args).output().expect("run tis");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let initial_source = tis(&["current"]);
        let was_disabled: Vec<&str> = SOURCES
            .iter()
            .copied()
            .filter(|id| tis(&["enabled", id]) != "true")
            .collect();
        log(&format!(
            "initial input source {initial_source}, disabled {was_disabled:?}"
        ));
        for id in SOURCES {
            log(&format!("enable {id}: {}", tis(&["enable", id])));
        }

        wait(cx, 3000).await;
        {
            let mtm = MainThreadMarker::new().unwrap();
            let app = NSApplication::sharedApplication(mtm);
            log(&format!(
                "app active {} window key {}",
                app.isActive(),
                ns_window().isKeyWindow()
            ));
        }
        shot(cx, &dir, "general");
        let scroll_to = |cx: &mut AsyncWindowContext, ix: Option<usize>| {
            this.update(cx, |this, cx| {
                this.scroller.update(cx, |state, cx| match ix {
                    Some(ix) => {
                        state.scroll_to_item(ix, cx);
                    }
                    None => state.scroll_to_end(cx),
                })
            })
            .unwrap();
        };
        // Message 9991 carries an image attachment.
        scroll_to(cx, Some(9989));
        wait(cx, 300).await;
        force_frame();
        wait(cx, 1500).await;
        shot(cx, &dir, "attachment");
        scroll_to(cx, None);
        wait(cx, 300).await;
        focus_composer(&this, cx);
        wait(cx, 300).await;

        type_text("@ca");
        wait(cx, 800).await;
        shot(cx, &dir, "mention-completion");
        key(36, "\r", false);
        wait(cx, 300).await;
        type_text("see :pa");
        wait(cx, 800).await;
        shot(cx, &dir, "emoji-completion");
        key(36, "\r", false);
        wait(cx, 300).await;
        key(36, "\r", false);
        wait(cx, 800).await;
        shot(cx, &dir, "sent");

        let mut failures = Vec::new();
        log(&format!("select japanese: {}", tis(&["select", JAPANESE])));
        wait(cx, 800).await;
        let sent_before = message_count(&this, cx);
        type_text("nihongo");
        wait(cx, 800).await;
        shot(cx, &dir, "ime-ja-composing");
        key(49, " ", false);
        wait(cx, 1000).await;
        shot(cx, &dir, "ime-ja-converted");
        key(36, "\r", false);
        wait(cx, 800).await;
        let committed = log_composer(&this, cx, "after japanese commit");
        check_commit(
            "japanese",
            sent_before,
            &committed,
            &this,
            cx,
            &mut failures,
        );
        key(36, "\r", false);
        wait(cx, 800).await;

        log(&format!("select pinyin: {}", tis(&["select", PINYIN])));
        wait(cx, 800).await;
        let sent_before = message_count(&this, cx);
        type_text("zhongwen");
        wait(cx, 800).await;
        shot(cx, &dir, "ime-pinyin-composing");
        key(49, " ", false);
        wait(cx, 1000).await;
        let committed = log_composer(&this, cx, "after pinyin commit");
        check_commit("pinyin", sent_before, &committed, &this, cx, &mut failures);
        key(36, "\r", false);
        wait(cx, 800).await;
        shot(cx, &dir, "ime-sent");

        log(&format!(
            "restore {initial_source}: {}",
            tis(&["select", &initial_source])
        ));
        for id in was_disabled.iter().rev() {
            log(&format!("disable {id}: {}", tis(&["disable", id])));
        }

        // The calls an input method makes on the view, whatever its state:
        // marked text while composing, the candidate window's anchor, then
        // the committed text.
        let view = text_input_view();
        set_marked(&view, "にほんご");
        wait(cx, 200).await;
        log_composer(&this, cx, "ja marked にほんご");
        log(&format!(
            "ja marked range {:?}, candidate rect {:?}",
            marked_range(&view),
            first_rect(&view)
        ));
        set_marked(&view, "日本語");
        wait(cx, 200).await;
        shot(cx, &dir, "ime-protocol-marked");
        insert(&view, "日本語");
        wait(cx, 200).await;
        log_composer(&this, cx, "ja committed");
        log(&format!(
            "ja marked range after commit {:?}",
            marked_range(&view)
        ));
        set_marked(&view, "zhong wen");
        wait(cx, 200).await;
        log_composer(&this, cx, "pinyin marked zhong wen");
        insert(&view, "中文");
        wait(cx, 200).await;
        log_composer(&this, cx, "pinyin committed");
        key(36, "\r", false);
        wait(cx, 800).await;
        shot(cx, &dir, "ime-protocol-sent");

        // The first request activates AccessKit; GPUI sends the full tree
        // on the second frame after that, so draw twice before walking again.
        ax_dump();
        for _ in 0..2 {
            wait(cx, 300).await;
            cx.update(|window, _| window.refresh()).unwrap();
            force_frame();
        }
        wait(cx, 500).await;
        let (enabled, active, json) = cx
            .update(|window, _| {
                (
                    window.is_a11y_enabled(),
                    window.is_a11y_active(),
                    window.debug_a11y_tree_json(),
                )
            })
            .unwrap();
        log(&format!(
            "a11y enabled {enabled} active {active}, gpui tree json {} bytes",
            json.as_ref().map_or(0, String::len)
        ));
        if let Some(json) = json {
            std::fs::write(dir.join("ax-gpui-tree.json"), json).expect("write gpui tree");
        }
        std::fs::write(dir.join("ax-tree.txt"), ax_dump()).expect("write ax tree");
        cx.update(|window, cx| {
            this.update(cx, |this, cx| this.select_channel(1, window, cx))
                .unwrap()
        })
        .unwrap();
        wait(cx, 500).await;
        shot(cx, &dir, "random");
        for failure in &failures {
            log(&format!("FAIL {failure}"));
        }
        log("done");
        if !failures.is_empty() {
            std::process::exit(1);
        }
        cx.update(|_, cx| cx.quit()).ok();
    })
    .detach();
}

pub fn bench(window: &mut Window, cx: &mut Context<ChatApp>) {
    cx.spawn_in(window, async move |this, cx| {
        cx.background_executor()
            .timer(Duration::from_secs(10))
            .await;
        println!("BENCH idle mark");
        println!("BENCH memory idle: {}", memory());
        let stop_sampler = crate::sample_memory("forced scroll");
        for (label, dy) in [("up", 60.), ("down", -60.), ("up 2", 60.), ("down 2", -60.)] {
            let start = Instant::now();
            let mut samples = Vec::new();
            let (mut last, mut still) = (None, 0);
            while still < 10 {
                let step = Instant::now();
                cx.update(|window, cx| {
                    window.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position: point(px(700.), px(300.)),
                            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                            ..Default::default()
                        }),
                        cx,
                    );
                })
                .unwrap();
                force_frame();
                samples.push(step.elapsed().as_secs_f64() * 1000.);
                let top = this
                    .read_with(cx, |this, cx| this.scroller.read(cx).logical_scroll_top())
                    .unwrap();
                still = if last == Some(top) { still + 1 } else { 0 };
                last = Some(top);
                // Let queued work, such as image decodes, reach the main thread.
                cx.background_executor()
                    .timer(Duration::from_millis(1))
                    .await;
            }
            println!(
                "BENCH forced {label}: steps={} secs={:.1} frame {}",
                samples.len(),
                start.elapsed().as_secs_f64(),
                crate::stats(&samples)
            );
            println!("BENCH memory after {label}: {}", memory());
        }
        stop_sampler();
        println!("BENCH DONE");
    })
    .detach();
}

/// RSS from `ps` and the footprint Activity Monitor shows, with its largest categories.
fn memory() -> String {
    let pid = std::process::id().to_string();
    let run = |cmd: &str, args: &[&str]| {
        let out = Command::new(cmd).args(args).output().expect("run");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let rss_kb: u64 = run("ps", &["-o", "rss=", "-p", &pid])
        .trim()
        .parse()
        .unwrap_or(0);
    let footprint = run("footprint", &["-p", &pid]);
    let lines: Vec<&str> = footprint.lines().collect();
    let total = lines
        .iter()
        .find_map(|l| l.split("Footprint: ").nth(1))
        .unwrap_or("?");
    let top: Vec<String> = lines
        .iter()
        .skip(6)
        .take(5)
        .map(|l| l.split_whitespace().collect::<Vec<_>>())
        .map(|w| format!("{} {} {}", w[0], w[1], w[w.len() - 1]))
        .collect();
    format!(
        "rss={}MB footprint={total} [{}]",
        rss_kb / 1024,
        top.join(", ")
    )
}

fn log(message: &str) {
    eprintln!("SELFTEST {message}");
}

/// Draws a frame now through the view's `displayLayer:`. GPUI stops its
/// display link while the window is occluded (as behind a locked screen), so
/// without this nothing redraws until the next input event.
fn force_frame() {
    let view = text_input_view();
    unsafe {
        let layer: Retained<AnyObject> = msg_send![&*view, layer];
        let _: () = msg_send![&*view, displayLayer: &*layer];
    }
}

/// Captures the real window with `screencapture -l` when this process has
/// Screen Recording permission, and renders the scene in-process otherwise.
fn shot(cx: &mut AsyncWindowContext, dir: &std::path::Path, name: &str) {
    force_frame();
    let path = dir.join(format!("spike-chat-{name}.png"));
    let window_id = ns_window().windowNumber().to_string();
    let captured = Command::new("screencapture")
        .args(["-o", "-x", "-l", &window_id])
        .arg(&path)
        .status()
        .is_ok_and(|status| status.success());
    if !captured {
        let image = cx
            .update(|window, _| window.render_to_image())
            .unwrap()
            .expect("render to image");
        image.save(&path).expect("save screenshot");
    }
    let how = if captured {
        "screencapture"
    } else {
        "render_to_image"
    };
    log(&format!("shot ({how}) {}", path.display()));
}

fn focus_composer(this: &WeakEntity<ChatApp>, cx: &mut AsyncWindowContext) {
    cx.update(|window, cx| {
        let handle = this
            .read_with(cx, |this, cx| this.composer.read(cx).focus_handle(cx))
            .unwrap();
        window.focus(&handle, cx);
    })
    .unwrap();
}

fn log_composer(this: &WeakEntity<ChatApp>, cx: &mut AsyncWindowContext, label: &str) -> String {
    let value = cx
        .update(|_, cx| {
            this.read_with(cx, |this, cx| this.composer.read(cx).value())
                .unwrap()
        })
        .unwrap();
    log(&format!("{label}: composer = {:?}", value.as_str()));
    value.to_string()
}

fn message_count(this: &WeakEntity<ChatApp>, cx: &mut AsyncWindowContext) -> usize {
    this.read_with(cx, |this, _| this.channels[this.active].len())
        .unwrap()
}

/// A commit keeps the text in the composer; a send empties it into a message.
fn check_commit(
    name: &str,
    sent_before: usize,
    composer: &str,
    this: &WeakEntity<ChatApp>,
    cx: &mut AsyncWindowContext,
    failures: &mut Vec<String>,
) {
    if message_count(this, cx) != sent_before {
        failures.push(format!(
            "{name}: a key while composing sent the message before the commit"
        ));
    }
    if composer.is_ascii() {
        failures.push(format!(
            "{name}: no CJK text in the composer after the commit"
        ));
    }
}

fn ns_window() -> Retained<NSWindow> {
    let mtm = MainThreadMarker::new().unwrap();
    NSApplication::sharedApplication(mtm)
        .windows()
        .firstObject()
        .expect("window")
}

/// GPUI's NSView, the NSTextInputClient the input method talks to.
fn text_input_view() -> Retained<AnyObject> {
    fn find(view: Retained<AnyObject>) -> Option<Retained<AnyObject>> {
        let ok: bool = unsafe {
            msg_send![&*view, respondsToSelector: sel!(setMarkedText:selectedRange:replacementRange:)]
        };
        if ok {
            return Some(view);
        }
        let subviews: Retained<NSArray<AnyObject>> = unsafe { msg_send![&*view, subviews] };
        subviews.to_vec().into_iter().find_map(find)
    }
    find(unsafe { msg_send![&*ns_window(), contentView] }).expect("no NSTextInputClient view")
}

const NOT_FOUND: NSRange = NSRange::new(isize::MAX as usize, 0);

fn set_marked(view: &AnyObject, text: &str) {
    let text = NSString::from_str(text);
    let len = text.length();
    unsafe {
        let _: () = msg_send![view, setMarkedText: &*text, selectedRange: NSRange::new(len, 0), replacementRange: NOT_FOUND];
    }
}

fn insert(view: &AnyObject, text: &str) {
    let text = NSString::from_str(text);
    unsafe {
        let _: () = msg_send![view, insertText: &*text, replacementRange: NOT_FOUND];
    }
}

fn marked_range(view: &AnyObject) -> (usize, usize) {
    let range: NSRange = unsafe { msg_send![view, markedRange] };
    (range.location, range.length)
}

fn first_rect(view: &AnyObject) -> NSRect {
    unsafe {
        msg_send![view, firstRectForCharacterRange: NSRange::new(0, 1), actualRange: std::ptr::null_mut::<NSRange>()]
    }
}

/// US virtual key codes for the characters the test types.
fn key_code(c: char) -> (u16, bool) {
    match c {
        'a' => (0, false),
        's' => (1, false),
        'h' => (4, false),
        'g' => (5, false),
        'z' => (6, false),
        'c' => (8, false),
        'e' => (14, false),
        'w' => (13, false),
        'o' => (31, false),
        'i' => (34, false),
        'p' => (35, false),
        'n' => (45, false),
        ' ' => (49, false),
        '@' => (19, true),
        ':' => (41, true),
        _ => panic!("no key code for {c:?}"),
    }
}

fn type_text(text: &str) {
    for c in text.chars() {
        let (code, shift) = key_code(c);
        key(code, &c.to_string(), shift);
    }
}

/// Sends a key down and up to our window, as AppKit would deliver hardware keys.
fn key(code: u16, chars: &str, shift: bool) {
    let window = ns_window();
    let flags = if shift {
        NSEventModifierFlags::Shift
    } else {
        NSEventModifierFlags::empty()
    };
    let chars = NSString::from_str(chars);
    for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind,
            NSPoint::new(0., 0.),
            flags,
            0.,
            window.windowNumber(),
            None,
            &chars,
            &chars,
            false,
            code,
        )
        .expect("key event");
        window.sendEvent(&event);
    }
}

/// Walks the NSAccessibility tree from the window down, as VoiceOver sees it.
fn ax_dump() -> String {
    let mut out = String::new();
    let window = ns_window();
    walk(&window, 0, &mut out);
    out
}

fn walk(node: &AnyObject, depth: usize, out: &mut String) {
    let text = |name: &str| -> String {
        let selector = match name {
            "role" => sel!(accessibilityRole),
            "label" => sel!(accessibilityLabel),
            "title" => sel!(accessibilityTitle),
            _ => sel!(accessibilityValue),
        };
        // Some AppKit proxies implement only part of NSAccessibility.
        let responds: bool = unsafe { msg_send![node, respondsToSelector: selector] };
        if !responds {
            return String::new();
        }
        let value: Option<Retained<AnyObject>> =
            unsafe { msg_send![node, performSelector: selector] };
        value
            .map(|v| unsafe { msg_send![&*v, description] })
            .map(|d: Retained<NSString>| d.to_string())
            .unwrap_or_default()
    };
    let _ = writeln!(
        out,
        "{}{} ({}) label={:?} title={:?} value={:?}",
        "  ".repeat(depth),
        text("role"),
        node.class().name().to_string_lossy(),
        text("label"),
        text("title"),
        text("value"),
    );
    if depth > 40 {
        return;
    }
    let responds: bool =
        unsafe { msg_send![node, respondsToSelector: sel!(accessibilityChildren)] };
    if !responds {
        return;
    }
    let children: Option<Retained<NSArray<AnyObject>>> =
        unsafe { msg_send![node, accessibilityChildren] };
    for child in children.iter().flat_map(|c| c.to_vec()) {
        walk(&child, depth + 1, out);
    }
}
