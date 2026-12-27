//! Desktop updates live across sign-in, sign-out and closing the last window.

use gpui::{
    App, InteractiveElement as _, ParentElement as _, Styled as _, div, prelude::FluentBuilder as _,
};
use gpui_component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
    dialog::Dialog,
    h_flex,
    progress::Progress,
    v_flex,
};
use gpui_kit_assets::IconName;

use crate::{
    messages::human_size,
    theme::{Role, TypeStyle as _, palette, space},
    ui_px,
    updates::{Status, Updater},
};

impl gpui::Global for Updater {}

/// Only the real desktop app starts an updater, never the voice benchmark.
pub fn start_updates(cx: &mut App) {
    let Some(updater) = crate::updates::start(cx) else {
        return;
    };
    let mut status = updater.status.clone();
    cx.set_global(updater);
    cx.spawn(async move |cx| {
        while status.changed().await.is_ok() {
            cx.refresh();
        }
    })
    .detach();

    // WM_CLOSE releases WindowsFrame before GPUI quits. An app observer
    // survives that and ignores closing a video pop-out.
    cx.on_app_quit(|cx| {
        if let Some(updater) = take_ready(cx) {
            updater.install(false);
        }
        std::future::ready(())
    })
    .detach();
}

fn take_ready(cx: &mut App) -> Option<Updater> {
    let ready = matches!(
        *cx.try_global::<Updater>()?.status.borrow(),
        Status::Ready(_)
    );
    ready.then(|| cx.remove_global::<Updater>())
}

fn restart(cx: &mut App) {
    // CreateProcess can pump Windows messages. Release the GPUI borrow before
    // spawning, and take the installer so neither a second click nor the quit
    // observer can launch it twice.
    cx.spawn(async |cx| {
        let Some(updater) = cx.update(take_ready) else {
            return;
        };
        if updater.install(true) {
            cx.update(|cx| cx.quit());
        } else {
            // Quit isn't cancellable. Keep the session and show the failure.
            cx.update(|cx| {
                cx.set_global(updater);
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

pub(crate) enum Location {
    Caption,
    Chat,
    Settings,
}

fn percent(bytes: u64, total: Option<u64>) -> Option<u64> {
    total
        .filter(|&n| n > 0)
        .map(|n| (100 * u128::from(bytes.min(n)) / u128::from(n)) as u64)
}

pub(crate) fn button(location: Location, cx: &App) -> Option<Button> {
    let updater = cx.try_global::<Updater>()?;
    let button = Button::new("desktop-updates")
        .debug_selector(|| "desktop-updates".into())
        .ghost()
        .flex_none()
        .on_click(|_, window, cx| {
            super::open_dialog(window, cx, |dialog, _, cx| {
                let Some(updater) = cx.try_global::<Updater>() else {
                    return dialog;
                };
                details(dialog, &updater.status.borrow(), cx)
            });
        });
    if matches!(location, Location::Settings) {
        return Some(button.accessibility_label("Desktop updates"));
    }
    let status = updater.status.borrow();
    let colors = palette(cx);
    let (label, icon, color) = match &*status {
        Status::Checking | Status::Current | Status::Failed(None)
            if matches!(location, Location::Chat) =>
        {
            return None;
        }
        Status::Checking => ("Checking…".into(), IconName::RefreshCw, colors.secondary),
        Status::Current => ("Updates".into(), IconName::RefreshCw, colors.secondary),
        Status::Downloading { bytes, total, .. } => (
            match percent(*bytes, *total) {
                Some(p) => format!("Downloading · {p}%"),
                None => format!("Downloading · {}", human_size(*bytes as i64)),
            },
            IconName::Download,
            colors.accent,
        ),
        Status::Ready(_) => ("Update ready".into(), IconName::RefreshCw, colors.accent),
        Status::Failed(Some(_)) => ("Update available".into(), IconName::Download, colors.accent),
        Status::Failed(None) => ("Check failed".into(), IconName::RefreshCw, colors.secondary),
        Status::Untrusted => ("Update blocked".into(), IconName::Shield, colors.danger),
    };
    let button = button
        .icon(icon)
        .text_color(color)
        .accessibility_label(format!("Ripcord updates: {label}"))
        .label(label);
    Some(if matches!(location, Location::Caption) {
        button.xsmall().mr(space::SM)
    } else {
        button.small().mx(space::SM).bg(colors.raised)
    })
}

fn details(dialog: Dialog, status: &Status, cx: &App) -> Dialog {
    let colors = palette(cx);
    let (title, description, release) = match status {
        Status::Checking => (
            "Checking for updates…",
            format!("You’re using Ripcord {}.", env!("CARGO_PKG_VERSION")),
            None,
        ),
        Status::Current => (
            "Ripcord is up to date",
            format!("You’re using Ripcord {}.", env!("CARGO_PKG_VERSION")),
            None,
        ),
        Status::Downloading {
            release,
            bytes,
            total,
        } => {
            let size = human_size(*bytes as i64);
            let progress = match total.filter(|&n| n > 0) {
                Some(n) => format!("{size} of {}", human_size(n as i64)),
                None => size,
            };
            (
                "Downloading update",
                format!("Version {} · {progress}", release.version),
                Some(release),
            )
        }
        Status::Ready(release) => (
            "Update ready",
            format!(
                "Version {} installs when you restart or close Ripcord.",
                release.version
            ),
            Some(release),
        ),
        Status::Failed(Some(release)) => (
            "Update available",
            format!(
                "Ripcord couldn’t update automatically. You can download the installer for version {}.",
                release.version
            ),
            Some(release),
        ),
        Status::Failed(None) => (
            "Update check failed",
            "Ripcord couldn’t check for updates. Try again later.".into(),
            None,
        ),
        Status::Untrusted => (
            "Update blocked",
            "Ripcord couldn’t verify this update, so it wasn’t installed.".into(),
            None,
        ),
    };
    let mut body = v_flex()
        .key_context("DesktopUpdates")
        .gap(space::MD)
        .type_role(Role::Label)
        .text_color(colors.secondary)
        .child(gpui::text!(description));
    if let Status::Downloading { bytes, total, .. } = status {
        let progress = percent(*bytes, *total);
        body = body.child(
            h_flex()
                .gap(space::SM)
                .child(
                    div().flex_1().child(
                        Progress::new("update-progress")
                            .small()
                            .accessibility_label("Update download")
                            .loading(progress.is_none())
                            .value(progress.unwrap_or_default() as f32),
                    ),
                )
                .children(progress.map(|p| format!("{p}%"))),
        );
    }
    if let Some(notes) = release.map(|r| r.notes.trim()).filter(|s| !s.is_empty()) {
        // Plain text only: release notes never become links or remote images.
        body = body.child(
            v_flex()
                .gap(space::XS)
                .text_color(colors.body)
                .child(
                    div()
                        .type_role(Role::Title)
                        .text_color(colors.heading)
                        .child(gpui::text!("What’s new")),
                )
                .child(gpui::text!(notes.to_owned())),
        );
    }
    let dialog = dialog
        .centered()
        .w(ui_px(460., cx))
        .title(title)
        .child(body);
    if matches!(status, Status::Checking | Status::Downloading { .. }) {
        return dialog;
    }
    let actions = h_flex()
        .key_context("DesktopUpdates")
        .justify_end()
        .gap(space::SM);
    let actions = if matches!(status, Status::Ready(_)) {
        actions.child(
            Button::new("restart-update")
                .debug_selector(|| "restart-update".into())
                .primary()
                .label("Restart to update")
                .on_click(|_, _, cx| restart(cx)),
        )
    } else {
        let manual = matches!(status, Status::Failed(Some(_)));
        actions
            .child(
                Button::new("check-update")
                    .debug_selector(|| "check-update".into())
                    .when(manual, |b| b.ghost())
                    .when(!manual, |b| b.outline())
                    .label(if matches!(status, Status::Current) {
                        "Check for updates"
                    } else {
                        "Try again"
                    })
                    .on_click(|_, _, cx| {
                        if let Some(updater) = cx.try_global::<Updater>() {
                            updater.check();
                        }
                    }),
            )
            .when(manual, |actions| {
                actions.child(
                    Button::new("download-update")
                        .debug_selector(|| "download-update".into())
                        .primary()
                        .label("Download installer")
                        .on_click(|_, _, cx| {
                            // A retry may have changed trust since this frame was painted.
                            if let Some(updater) = cx.try_global::<Updater>()
                                && let Status::Failed(Some(release)) = &*updater.status.borrow()
                            {
                                cx.open_url(&release.url);
                            }
                        }),
                )
            })
    };
    dialog.footer(actions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updates::Release;
    use gpui::{AppContext as _, px, size};

    #[gpui::test]
    fn open_dialog_drops_notes_and_installer_when_trust_changes(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            cx.set_reduce_motion(true);
            crate::apply_zoom(150, cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| gpui::Empty);
            gpui_component::Root::new(view, window, cx)
        });
        cx.simulate_resize(size(px(640.), px(480.)));
        cx.simulate_accessibility_activation();
        let release = Release {
            version: "1.2.3".into(),
            notes: "Fixed voice chat.\n".repeat(30),
            url: "https://example.invalid/update.exe".into(),
        };
        let (tx, rx) = tokio::sync::watch::channel(Status::Ready(release.clone()));
        cx.update(|window, cx| {
            crate::app::open_dialog(window, cx, move |dialog, _, cx| {
                details(dialog, &rx.borrow(), cx)
            });
        });
        for (status, notes, download, restart) in [
            (Status::Ready(release.clone()), true, false, true),
            (Status::Failed(Some(release)), true, true, false),
            (Status::Untrusted, false, false, false),
            (Status::Failed(None), false, false, false),
        ] {
            tx.send_replace(status);
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            let tree = cx.update(|window, _| window.debug_a11y_tree_json().unwrap());
            assert_eq!(tree.contains("Fixed voice chat."), notes);
            assert_eq!(tree.contains("Download installer"), download);
            assert_eq!(tree.contains("Restart to update"), restart);
        }
    }
}
