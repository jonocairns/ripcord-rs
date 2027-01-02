//! Keep the voice controls reachable when the chat window is minimised.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use gpui::{App, Context, Subscription, Task, WeakEntity, Window};
use gpui_component::WindowExt as _;
#[cfg(target_os = "macos")]
use macos::Tray;
#[cfg(windows)]
use windows::Tray;

use super::{ShareSound, ShareSource, Sources, Voice, source_kind};

enum Event {
    Open,
    Choose(Action),
}

#[derive(Clone)]
enum Action {
    Show,
    Mute(bool),
    Leave,
    StopCamera,
    StopSharing,
    List,
    Share {
        call: (u64, u64, Option<ShareSource>),
        source: ShareSource,
        name: String,
    },
}

struct Entry {
    label: String,
    action: Option<Action>,
}

impl Entry {
    fn new(label: impl Into<String>, action: Option<Action>) -> Self {
        Self {
            label: label.into(),
            action,
        }
    }
}

pub(super) struct Menu {
    tray: Tray,
    _events: Task<()>,
    _changes: Subscription,
}

impl Menu {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Voice>) -> Option<Self> {
        // GPUI's headless platform has no system tray or AppKit main thread.
        if cx.is_test() {
            return None;
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut tray = Tray::new(tx)?;
        tray.update(false, "Ripcord · In voice");
        let mut last = (false, false);
        let changes = cx.observe_self(move |voice, _| {
            let state = voice
                .read(|s| (s.sharing_or_starting(), s.camera.is_some()))
                .unwrap_or_default();
            if state != last
                && let Some(menu) = &mut voice.tray
            {
                let tip = match state {
                    (true, true) => "Ripcord · Sharing screen and camera",
                    (true, false) => "Ripcord · Sharing screen",
                    (false, true) => "Ripcord · Camera on",
                    (false, false) => "Ripcord · In voice",
                };
                menu.tray.update(state.0 || state.1, tip);
                last = state;
            }
        });
        let events = cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = rx.recv().await {
                if this
                    .update_in(cx, |voice, window, cx| match event {
                        Event::Open => voice.show_menu(window, cx),
                        Event::Choose(Action::Show) => {
                            cx.activate(true);
                            window.activate_window();
                        }
                        Event::Choose(Action::Mute(muted)) => voice.set_muted(muted, cx),
                        Event::Choose(Action::Leave) => drop(voice.leave(cx)),
                        Event::Choose(Action::StopCamera) => voice.set_camera(false, cx),
                        Event::Choose(Action::StopSharing) => voice.stop_sharing(cx),
                        Event::Choose(Action::List) => voice.list_sources(window, cx, show_sources),
                        Event::Choose(Action::Share { call, source, name }) => {
                            if voice.picker_call() == Some(call) && !window.has_active_dialog(cx) {
                                voice.share_name = Some((source, name));
                                voice.share(source, ShareSound::Off, cx);
                            }
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Some(Self {
            tray,
            _events: events,
            _changes: changes,
        })
    }
}

impl Voice {
    fn show_menu(&mut self, window: &mut Window, cx: &mut App) {
        let Some((screen, sharing, camera, mic)) = self.read(|s| {
            (
                s.sharing,
                s.sharing_or_starting(),
                s.camera.is_some(),
                s.allowed.mic,
            )
        }) else {
            return;
        };
        let mut entries = vec![];
        if sharing {
            let name = screen.map_or("Starting…", |(src, _)| self.screen_name(src));
            entries.push(Entry::new(format!("LIVE · {name}"), None));
            entries.push(Entry::new("Stop sharing", Some(Action::StopSharing)));
        }
        if self.can_pick_source() && !window.has_active_dialog(cx) {
            entries.push(Entry::new(
                if sharing {
                    "Switch source…"
                } else {
                    "Share screen…"
                },
                Some(Action::List),
            ));
        }
        if camera {
            entries.push(Entry::new("CAM · Camera", None));
            entries.push(Entry::new("Stop camera", Some(Action::StopCamera)));
        }
        if !entries.is_empty() {
            entries.push(Entry::new("", None));
        }
        if mic {
            entries.push(Entry::new(
                self.mic_action(),
                Some(Action::Mute(!self.mic_muted && !self.deafened)),
            ));
        }
        entries.push(Entry::new("Open Ripcord", Some(Action::Show)));
        entries.push(Entry::new("Leave voice", Some(Action::Leave)));
        if let Some(menu) = &mut self.tray {
            menu.tray.show(&entries, None);
        }
    }
}

fn show_sources(voice: WeakEntity<Voice>, sources: Sources, _: &mut Window, cx: &mut App) {
    voice
        .update(cx, |voice, _| {
            let Some(call) = voice.picker_call() else {
                return;
            };
            let pause = voice.read(|s| s.pause_display()).flatten();
            if matches!(call.2, Some(ShareSource::Display(_))) && pause.is_none() {
                return;
            }
            let mut entries = vec![Entry::new("Share without audio · Mic unchanged", None)];
            for (i, picture) in sources.pictures.into_iter().enumerate() {
                let source = picture.source;
                let name = picture.name;
                let label = format!("{} · {} · {name}", i + 1, source_kind(source));
                entries.push(Entry::new(
                    label,
                    Some(Action::Share { call, source, name }),
                ));
            }
            if let Some(menu) = &mut voice.tray {
                menu.tray.show(&entries, pause);
            }
        })
        .ok();
}
