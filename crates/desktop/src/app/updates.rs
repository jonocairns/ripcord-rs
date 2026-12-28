//! Desktop updates live across sign-in, sign-out and closing the last window.

use std::{f32::consts::TAU, time::Duration};

use gpui::{
    Anchor, Animation, AnimationExt as _, App, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, PathBuilder, Styled as _, Window, canvas, div, point,
    prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Icon, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::Dialog,
    h_flex,
    progress::Progress,
    v_flex,
};
use gpui_kit_assets::IconName;

use crate::{
    chat::call::account_control,
    messages::human_size,
    theme::{HoverButton, Role, TypeStyle as _, palette, radius, resolve, space},
    ui, ui_px,
    updates::{Status, Updater},
    voice::Voice,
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

fn percent(bytes: u64, total: Option<u64>) -> Option<u64> {
    total
        .filter(|&n| n > 0)
        .map(|n| (100 * u128::from(bytes.min(n)) / u128::from(n)) as u64)
}

fn button(voice: Option<Entity<Voice>>, compact: bool) -> Button {
    let voice = voice.map(|v| v.downgrade());
    Button::new("desktop-updates")
        .debug_selector(|| "desktop-updates".into())
        .ghost()
        .flex_none()
        .on_click(move |_, window, cx| {
            let voice = voice.clone();
            super::open_dialog(window, cx, move |dialog, _, cx| {
                let Some(updater) = cx.try_global::<Updater>() else {
                    return dialog;
                };
                let in_call = voice
                    .as_ref()
                    .and_then(|v| v.upgrade())
                    .is_some_and(|v| v.read(cx).channel_id.is_some());
                details(dialog, &updater.status.borrow(), compact, in_call, cx)
            });
        })
}

pub(crate) fn settings_button(voice: Option<Entity<Voice>>, cx: &App) -> Option<Button> {
    cx.try_global::<Updater>()?;
    Some(button(voice, false).accessibility_label("Desktop updates"))
}

#[derive(IntoElement)]
pub(crate) struct UpdateIcon {
    voice: Option<Entity<Voice>>,
    status: Status,
}

pub(crate) fn icon(voice: Option<&Entity<Voice>>, cx: &App) -> Option<UpdateIcon> {
    let status = cx.try_global::<Updater>()?.status.borrow();
    match &*status {
        Status::Checking | Status::Current | Status::Failed(None) => None,
        _ => Some(UpdateIcon {
            voice: voice.cloned(),
            status: status.clone(),
        }),
    }
}

impl gpui::RenderOnce for UpdateIcon {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = palette(cx);
        let caption = self.voice.is_none();
        let ready = matches!(self.status, Status::Ready(_));
        let mut progress = None;
        let (label, description, icon) = match &self.status {
            Status::Downloading {
                release,
                bytes,
                total,
            } => {
                progress = percent(*bytes, *total);
                let label = progress.map_or_else(
                    || "Downloading update".into(),
                    |p| format!("Downloading update · {p}%"),
                );
                (
                    label,
                    download_size(&release.version, *bytes, *total),
                    IconName::Download,
                )
            }
            Status::Ready(release) => (
                "Update ready to install".into(),
                format!("Ripcord {}", release.version),
                IconName::RotateCw,
            ),
            Status::Failed(Some(release)) => (
                "Update available".into(),
                format!("Retry or download Ripcord {} manually.", release.version),
                IconName::Download,
            ),
            Status::Untrusted => (
                "Update blocked".into(),
                "Ripcord couldn’t verify this update.".into(),
                IconName::Shield,
            ),
            _ => unreachable!(),
        };
        let focus = window.use_state(cx, |_, cx| cx.focus_handle());
        let hovered = window.use_state(cx, |_, _| false);
        let keyboard_focus = window.last_input_was_keyboard() && focus.read(cx).is_focused(window);
        let show = (*hovered.read(cx) || keyboard_focus)
            && !window.has_active_dialog(cx)
            && !window.has_active_sheet(cx);
        let button = button(self.voice, true)
            .map(|b| {
                if caption {
                    // The native caption stays at the OS scale, even at 150% app zoom.
                    b.with_size(px(20.)).size(px(28.)).cursor_pointer()
                } else {
                    account_control(b, cx)
                }
            })
            .track_focus(focus.read(cx))
            .icon(icon)
            .text_color(if matches!(self.status, Status::Untrusted) {
                colors.danger
            } else {
                colors.accent
            })
            .accessibility_label(format!("{label}: {description}"))
            .on_hover(move |over, _, cx| {
                hovered.update(cx, |value, cx| {
                    *value = *over;
                    cx.notify();
                })
            });
        let scale = |n| if caption { px(n) } else { ui_px(n, cx) };
        let mut trigger = div().relative().child(HoverButton("update-action", button));
        if matches!(self.status, Status::Downloading { .. }) {
            let stroke = scale(1.5);
            let corner = resolve(radius::CONTROL, cx);
            let track = if progress.is_some() { 0.2 } else { 0.7 };
            let outline = gpui_base::Progress::new("update-outline")
                .absolute()
                .inset_0()
                .accessibility_label("Update download")
                .indeterminate(progress.is_none())
                .value(progress.unwrap_or_default() as f32)
                .rounded(corner)
                .border(stroke)
                .border_color(colors.accent.opacity(track));
            let outline = if progress.is_none() && !cx.reduce_motion() {
                outline
                    .with_animation(
                        "update-pulse",
                        Animation::new(Duration::from_millis(1500)).repeat(),
                        |outline, t| outline.opacity(0.7 - 0.3 * (TAU * t).cos()),
                    )
                    .into_any_element()
            } else {
                outline.into_any_element()
            };
            trigger = trigger.child(outline);
            if let Some(p) = progress.filter(|&p| p > 0) {
                trigger = trigger.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            // One dash traces the requested fraction of the stroke's centre line.
                            let b = bounds.inset(stroke / 2.);
                            let r = corner - stroke / 2.;
                            let radii = point(r, r);
                            let length = (b.size.width + b.size.height - r * 4.) * 2. + r * TAU;
                            let mut path = PathBuilder::stroke(stroke);
                            if p < 100 {
                                path = path.dash_array(&[length * (p as f32 / 100.), length]);
                            }
                            path.move_to(b.top_center());
                            let (x, y, right, bottom) = (b.left(), b.top(), b.right(), b.bottom());
                            for (start, end) in [
                                (point(right - r, y), point(right, y + r)),
                                (point(right, bottom - r), point(right - r, bottom)),
                                (point(x + r, bottom), point(x, bottom - r)),
                                (point(x, y + r), point(x + r, y)),
                            ] {
                                path.line_to(start);
                                path.arc_to(radii, px(0.), false, true, end);
                            }
                            path.close();
                            if let Ok(path) = path.build() {
                                window.paint_path(path, colors.accent);
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                );
            }
        }
        if ready {
            trigger = trigger.child(
                h_flex()
                    .absolute()
                    .bottom_0()
                    .right_0()
                    .justify_center()
                    .size(scale(11.))
                    .rounded_full()
                    .bg(colors.accent)
                    .border_1()
                    .border_color(if caption {
                        colors.navigation
                    } else {
                        colors.raised
                    })
                    .child(
                        Icon::new(IconName::Check)
                            .with_size(scale(9.))
                            .text_color(colors.navigation),
                    ),
            );
        }
        gpui_base::Popup::new("update-preview", trigger)
            .flex_none()
            .anchor(if caption {
                Anchor::TopRight
            } else {
                Anchor::BottomRight
            })
            .offset(if caption { px(8.) } else { ui_px(18., cx) })
            .when(show, |popup| {
                let mut card = v_flex()
                    .debug_selector(|| "update-notes".into())
                    .w(ui(256.))
                    .p(space::LG)
                    .gap(space::XS)
                    .shadow_lg()
                    .rounded(radius::PANEL)
                    .bg(colors.raised)
                    .type_role(Role::Timestamp)
                    .text_color(colors.secondary)
                    .child(
                        div()
                            .type_role(Role::Title)
                            .text_color(colors.heading)
                            .child(label),
                    )
                    .child(description);
                if let Status::Ready(release) = self.status {
                    // GPUI clamps each paragraph separately. Keep the preview to
                    // one paragraph; Settings preserves the original line breaks.
                    let notes = release
                        .notes
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    if !notes.is_empty() {
                        card = card.child(
                            div()
                                .mt(space::SM)
                                .type_role(Role::Label)
                                .text_color(colors.body)
                                .line_clamp(5)
                                .text_ellipsis()
                                .child(gpui::text!(notes)),
                        );
                    }
                    card = card.child(
                        div()
                            .mt(space::SM)
                            .border_t_1()
                            .border_color(colors.rule)
                            .pt(space::SM)
                            .text_color(colors.accent)
                            .child("Click to restart or install on quit"),
                    );
                }
                popup.content(card)
            })
    }
}

fn download_size(version: &str, bytes: u64, total: Option<u64>) -> String {
    let size = human_size(bytes as i64);
    match total.filter(|&n| n > 0) {
        Some(n) => format!("Ripcord {version} · {size} of {}", human_size(n as i64)),
        None => format!("Ripcord {version} · {size}"),
    }
}

fn details(dialog: Dialog, status: &Status, compact: bool, in_call: bool, cx: &App) -> Dialog {
    let colors = palette(cx);
    let (title, description, release) = match status {
        Status::Checking => (
            "Checking for updates…".into(),
            format!("You’re using Ripcord {}.", env!("CARGO_PKG_VERSION")),
            None,
        ),
        Status::Current => (
            "Ripcord is up to date".into(),
            format!("You’re using Ripcord {}.", env!("CARGO_PKG_VERSION")),
            None,
        ),
        Status::Downloading {
            release,
            bytes,
            total,
        } => (
            "Downloading update".into(),
            download_size(&release.version, *bytes, *total),
            Some(release),
        ),
        Status::Ready(release) => (
            format!("Restart Ripcord to install {}?", release.version),
            if in_call {
                "Restarting will disconnect you from voice. If you wait, Ripcord will install the update when you quit."
            } else {
                "If you wait, Ripcord will install the update when you quit."
            }.into(),
            (!compact).then_some(release),
        ),
        Status::Failed(Some(release)) => (
            "Update available".into(),
            format!(
                "Ripcord couldn’t update automatically. You can download the installer for version {}.",
                release.version
            ),
            Some(release),
        ),
        Status::Failed(None) => (
            "Update check failed".into(),
            "Ripcord couldn’t check for updates. Try again later.".into(),
            None,
        ),
        Status::Untrusted => (
            "Update blocked".into(),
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
        .w(ui_px(
            if compact && matches!(status, Status::Ready(_)) {
                400.
            } else {
                460.
            },
            cx,
        ))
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
        actions
            .child(
                Button::new("later-update")
                    .outline()
                    .label("Later")
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            )
            .child(
                Button::new("restart-update")
                    .debug_selector(|| "restart-update".into())
                    .primary()
                    .label("Restart now")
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
    fn keyboard_preview_fits_below_the_caption_button(cx: &mut gpui::TestAppContext) {
        struct Caption;
        impl gpui::Render for Caption {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                h_flex().justify_end().child(UpdateIcon {
                    voice: None,
                    status: Status::Ready(Release {
                        version: "1.2.3".into(),
                        notes: "• Fixed voice chat.\n".repeat(40),
                        url: String::new(),
                    }),
                })
            }
        }
        cx.update(|cx| {
            crate::init(cx);
            crate::apply_zoom(150, cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| Caption);
            gpui_component::Root::new(view, window, cx)
        });
        cx.simulate_resize(size(px(640.), px(480.)));
        cx.simulate_accessibility_activation();
        let notes_visible = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, _| {
                window
                    .debug_a11y_tree_json()
                    .unwrap()
                    .contains("Fixed voice chat.")
            })
        };
        cx.run_until_parked();
        assert!(!notes_visible(cx));
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        assert!(notes_visible(cx));
        // GPUI only records selector bounds in debug builds.
        #[cfg(debug_assertions)]
        {
            let button = cx.debug_bounds("desktop-updates").unwrap();
            let notes = cx.debug_bounds("update-notes").unwrap();
            assert!(notes.top() >= button.bottom() && notes.bottom() <= px(480.));
        }
        cx.simulate_mouse_move(gpui::point(px(30.), px(440.)), None, Default::default());
        cx.run_until_parked();
        assert!(!notes_visible(cx));
    }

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
                details(dialog, &rx.borrow(), false, false, cx)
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
            assert_eq!(tree.contains("Restart now"), restart);
        }
    }
}
