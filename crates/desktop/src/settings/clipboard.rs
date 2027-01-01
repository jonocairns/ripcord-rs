//! Only 2FA copies expire. Keep an ownership marker, never the secret, in the timer.
use std::time::Duration;

use gpui::{App, ClipboardItem, Window};

pub(super) fn copy(text: &str, _window: &Window, cx: &mut App) -> bool {
    // The headless platform has its own clipboard. Never touch the host's in tests.
    #[cfg(windows)]
    if !cx.is_test() {
        let Ok(sequence) = crate::windows_clipboard::copy_credential(_window, text) else {
            return false;
        };
        expire(cx, move |_| {
            crate::windows_clipboard::clear_if_current(sequence)
        });
        return true;
    }

    #[cfg(target_os = "macos")]
    if !cx.is_test() {
        use objc2_app_kit::{NSPasteboard, NSPasteboardContentsOptions, NSPasteboardTypeString};
        use objc2_foundation::NSString;

        let board = NSPasteboard::generalPasteboard();
        let count =
            board.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
        // Ask clipboard managers that honour this convention to skip the item too.
        let concealed = NSString::from_str("org.nspasteboard.ConcealedType");
        if !board.setString_forType(&NSString::from_str(""), &concealed)
            || !board
                .setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString })
        {
            return false;
        }
        expire(cx, move |_| {
            if board.changeCount() == count {
                board.clearContents();
            }
            true
        });
        return true;
    }

    let marker = uuid::Uuid::new_v4().to_string();
    cx.write_to_clipboard(ClipboardItem::new_string_with_metadata(
        text.to_owned(),
        marker.clone(),
    ));
    expire(cx, move |cx| {
        // Wayland requires focus to change the selection. Recheck ownership on return.
        if cx.compositor_name() == "Wayland" && cx.active_window().is_none() {
            return false;
        }
        if cx
            .read_from_clipboard()
            .is_some_and(|item| item.metadata() == Some(&marker))
        {
            cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
        }
        true
    });
    // GPUI doesn't report failed writes. Still schedule cleanup if readback failed.
    cx.read_from_clipboard()
        .and_then(|item| item.text())
        .as_deref()
        == Some(text)
}

fn expire(cx: &mut App, clear: impl Fn(&mut App) -> bool + Clone + 'static) {
    let on_quit = clear.clone();
    let quit = cx.on_app_quit(move |cx| {
        on_quit(cx);
        std::future::ready(())
    });
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_secs(60))
            .await;
        while !cx.update(&clear) {
            cx.background_executor().timer(Duration::from_secs(1)).await;
        }
        drop(quit);
    })
    .detach();
}
