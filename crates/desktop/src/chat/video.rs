//! Move a stage between the grid and a native window without changing the watch.
use gpui::{
    App, AppContext as _, Bounds, Context, Entity, EntityId, FocusHandle, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _, Subscription, Window, WindowBounds,
    WindowOptions, div, prelude::FluentBuilder as _, px, size,
};
use gpui_component::{
    Root, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    notification::Notification,
    v_flex,
};
use gpui_kit_assets::IconName;
use livekit::prelude::TrackSource;

use super::ChatView;
use crate::{
    mixer::{Output, Volume},
    theme::{palette, space, ui, ui_px},
    voice::{Stage, Voice, Watch},
};

impl ChatView {
    pub(super) fn inline_watches<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = &'a Watch> {
        self.voice
            .read(cx)
            .watches
            .iter()
            .filter(|watch| !self.video_windows.contains(&watch.stage.entity_id()))
    }

    pub(super) fn open_video(
        id: EntityId,
        fullscreen: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let display_id = window.display(cx).map(|d| d.id());
        let bounds = Bounds::centered(display_id, size(px(800.), px(500.)), cx);
        let options = WindowOptions {
            display_id,
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(420.), px(240.))),
            ..Default::default()
        };
        let chat = cx.weak_entity();
        let opened = cx.open_window(options, move |window, cx| {
            // Opening is asynchronous. A stop and rewatch of the same publication
            // is a new stage, and must not inherit a pending window.
            if let Ok(Some(video)) =
                chat.update(cx, |chat, cx| chat.detach_video(id, fullscreen, window, cx))
            {
                cx.new(|cx| Root::new(video, window, cx))
            } else {
                window.defer(cx, |window, _| window.remove_window());
                let empty = cx.new(|_| gpui::Empty);
                cx.new(|cx| Root::new(empty, window, cx))
            }
        });
        cx.spawn_in(window, async move |chat, cx| {
            if opened.await.is_err() {
                chat.update_in(cx, |_, window, cx| {
                    window.push_notification(
                        Notification::error("Could not open the video window."),
                        cx,
                    );
                })
                .ok();
            }
        })
        .detach();
    }

    fn detach_video(
        &mut self,
        id: EntityId,
        fullscreen: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<VideoWindow>> {
        let watch = self
            .inline_watches(cx)
            .find(|w| w.stage.entity_id() == id)?;
        let stage = watch.stage.clone();
        let user = watch.user;
        let source = watch.source;
        let name = self.member_name(user);
        let what = if source == TrackSource::Camera {
            "camera"
        } else {
            "screen"
        };
        let title = format!("{name}’s {what}");
        window.set_window_title(&title);
        if fullscreen {
            // X11 can discard fullscreen requests before the window is mapped.
            window.on_next_frame(|window, _| {
                if cfg!(target_os = "macos") {
                    // AppKit changes the style mask before its Space transition
                    // finishes. Use borderless fullscreen for this temporary
                    // window so a resize never closes it mid-transition.
                    window.toggle_simple_fullscreen();
                } else {
                    window.toggle_fullscreen();
                }
            });
        }
        self.video_windows.insert(id);
        stage.update(cx, |stage, _| stage.detached = true);
        cx.notify();
        let owner = cx.entity();
        Some(cx.new(|cx: &mut Context<VideoWindow>| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            let ended = cx.observe_in(&self.voice, window, move |_, voice, window, cx| {
                if !voice
                    .read(cx)
                    .watches
                    .iter()
                    .any(|w| w.stage.entity_id() == id)
                {
                    window.remove_window();
                }
            });
            let signed_out =
                cx.observe_release_in(&owner, window, |_, _, window, _| window.remove_window());
            let owner = owner.downgrade();
            let chat = owner.clone();
            cx.on_release(move |video, cx| {
                video.stage.update(cx, |stage, _| stage.detached = false);
                owner
                    .update(cx, |chat, cx| {
                        chat.video_windows.remove(&id);
                        cx.notify();
                    })
                    .ok();
            })
            .detach();
            cx.observe_window_bounds(window, |this, window, cx| {
                let fullscreen = window.is_fullscreen();
                if !cfg!(target_os = "macos")
                    && this.from_grid_fullscreen
                    && this.was_fullscreen
                    && !fullscreen
                {
                    window.remove_window();
                }
                // GPUI preserves the Windows stacking order through fullscreen.
                // Suspend the pin so switching apps can cover the fullscreen video.
                #[cfg(windows)]
                if this.stay_on_top && fullscreen != this.was_fullscreen {
                    let applied = set_topmost(window, !fullscreen, cx);
                    if !fullscreen && !applied {
                        this.stay_on_top = false;
                    }
                }
                this.was_fullscreen = fullscreen;
                cx.notify();
            })
            .detach();
            VideoWindow {
                chat,
                voice: self.voice.clone(),
                // Reading Voice during render would route its update_in frame loop
                // to this window. Closing it would then freeze every stream.
                output: self.voice.read(cx).output.clone(),
                user,
                source,
                name,
                stage,
                title,
                focus,
                from_grid_fullscreen: fullscreen,
                was_fullscreen: false,
                #[cfg(windows)]
                stay_on_top: false,
                _subscriptions: [ended, signed_out],
            }
        }))
    }
}

pub(super) fn stop_button(
    voice: &Entity<Voice>,
    user: i64,
    source: TrackSource,
    title: &str,
) -> Button {
    let voice = voice.clone();
    let stop = format!("Stop watching {title}");
    Button::new("stop-watching")
        .small()
        .accessibility_label(stop.clone())
        .tooltip(stop)
        .on_click(move |_, _, cx| {
            voice.update(cx, |voice, cx| voice.watch(user, source, false, cx))
        })
}

pub(super) fn fps_button(stage: &Entity<Stage>, title: &str, cx: &App) -> Button {
    let show = stage.read(cx).show_fps;
    let stage = stage.clone();
    Button::new("stage-fps")
        .cursor_pointer()
        .small()
        .icon(IconName::Gauge)
        .when(show, |b| b.primary())
        .when(!show, |b| b.ghost())
        .toggled(show)
        .accessibility_label(format!("Frame rate for {title}"))
        .tooltip(if show {
            "Hide frame rate"
        } else {
            "Show frame rate"
        })
        .on_click(move |_, _, cx| {
            stage.update(cx, |stage, cx| {
                stage.show_fps = !stage.show_fps;
                cx.notify();
            });
        })
}

struct VideoWindow {
    chat: gpui::WeakEntity<ChatView>,
    voice: Entity<Voice>,
    output: Entity<Output>,
    user: i64,
    source: TrackSource,
    name: String,
    stage: Entity<Stage>,
    title: String,
    focus: FocusHandle,
    from_grid_fullscreen: bool,
    was_fullscreen: bool,
    #[cfg(windows)]
    stay_on_top: bool,
    _subscriptions: [Subscription; 2],
}

#[cfg(windows)]
fn set_topmost(window: &mut Window, on: bool, cx: &mut App) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
    };

    let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    if let Some(hwnd) = crate::app::hwnd(window) {
        // SAFETY: this is the live pop-out's HWND, used only on its UI thread.
        match unsafe { SetWindowPos(hwnd, Some(after), 0, 0, 0, 0, flags) } {
            Ok(()) => return true,
            Err(error) => tracing::warn!(%error, "could not change video window stacking"),
        }
    }
    window.push_notification(Notification::error("Could not change Stay on top."), cx);
    false
}

impl VideoWindow {
    fn return_to_call(&self, window: &Window, cx: &mut Context<Self>) {
        let chat = self.chat.clone();
        let video = window.window_handle();
        #[cfg(windows)]
        let pinned = self.stay_on_top && !window.is_fullscreen();
        // Let the click finish before closing its window. If Settings needs
        // confirmation, keep the video detached until the user agrees.
        cx.defer(move |cx| {
            let Some(owner) = chat.upgrade() else { return };
            cx.with_window(owner.entity_id(), |main, cx| {
                main.activate_window();
                let leave = move |main: &mut Window, cx: &mut App| {
                    if video.update(cx, |_, w, _| w.remove_window()).is_err() {
                        return; // The stream ended while the dialog was open.
                    }
                    chat.update(cx, |chat, cx| {
                        chat.show_call(main, cx);
                        if chat.settings.is_some() {
                            chat.close_settings(main, cx);
                        }
                    })
                    .ok();
                };
                if !main.has_active_dialog(cx) {
                    if let Some(settings) = owner.read(cx).settings.clone() {
                        settings.update(cx, |settings, cx| {
                            settings.confirm_close("the call", main, cx, leave)
                        });
                    } else {
                        leave(main, cx);
                    }
                }
                // Activating the main window cannot raise its dialog above a pinned video.
                #[cfg(windows)]
                if pinned && main.has_active_dialog(cx) {
                    let _ = video.update(cx, |_, w, _| w.minimize_window());
                }
            });
        });
    }
}

impl Render for VideoWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fullscreen = self.from_grid_fullscreen || window.is_fullscreen();
        let direct = self.from_grid_fullscreen;
        let compact = window.viewport_size().width < ui_px(560., cx);
        let toggle = if fullscreen {
            "Exit fullscreen"
        } else {
            "Fullscreen"
        };
        let controls = h_flex()
            .id("video-controls")
            .w_full()
            .flex_none()
            .p(space::SM)
            .gap(if compact { space::XS } else { space::SM })
            .bg(palette(cx).chat)
            .when(fullscreen, |el| {
                el.absolute()
                    .bottom_0()
                    .left_0()
                    .when(!window.last_input_was_keyboard(), |el| el.opacity(0.))
                    .hover(|s| s.opacity(1.))
            })
            .child(
                Button::new("return-video")
                    .debug_selector(|| "return-video".into())
                    .small()
                    .outline()
                    .icon(IconName::CornerDownLeft)
                    .when(!compact, |b| b.label("Return to call"))
                    .accessibility_label("Return video to call")
                    .tooltip("Return video to call")
                    .on_click(cx.listener(|this, _, window, cx| this.return_to_call(window, cx))),
            )
            .child(
                stop_button(&self.voice, self.user, self.source, &self.title)
                    .debug_selector(|| "window-stop".into())
                    .ghost()
                    .icon(IconName::CircleStop)
                    .when(!compact, |b| b.label("Stop watching")),
            )
            .child(div().flex_1().min_w_0())
            .when(self.source == TrackSource::Screenshare, |el| {
                el.child(div().w(ui(220.)).min_w_0().child(Volume::stream(
                    &self.output,
                    self.user,
                    &self.name,
                )))
            })
            .child(fps_button(&self.stage, &self.title, cx).debug_selector(|| "window-fps".into()));
        #[cfg(windows)]
        let controls = controls.when(!fullscreen, |el| {
            let pinned = self.stay_on_top;
            el.child(
                Button::new("window-stay-on-top")
                    .debug_selector(|| "window-stay-on-top".into())
                    .small()
                    .when(pinned, |b| b.primary().icon(IconName::PinOff))
                    .when(!pinned, |b| b.ghost().icon(IconName::Pin))
                    .toggled(pinned)
                    .accessibility_label("Stay on top")
                    .tooltip(if pinned {
                        "Turn off Stay on top"
                    } else {
                        "Stay on top"
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        if set_topmost(window, !this.stay_on_top, cx) {
                            this.stay_on_top = !this.stay_on_top;
                            cx.notify();
                        }
                    })),
            )
        });
        let controls = controls.child(
            Button::new("window-fullscreen")
                .debug_selector(|| "window-fullscreen".into())
                .small()
                .ghost()
                .icon(if fullscreen {
                    IconName::Minimize
                } else {
                    IconName::Maximize
                })
                .accessibility_label(toggle)
                .tooltip(toggle)
                .on_click(move |_, window, _| {
                    if direct {
                        window.remove_window();
                    } else {
                        window.toggle_fullscreen();
                    }
                }),
        );
        v_flex()
            .id("video-window")
            .track_focus(&self.focus)
            .capture_key_down(move |event, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    if direct {
                        window.remove_window();
                    } else if !event.is_held && window.is_fullscreen() {
                        window.toggle_fullscreen();
                    }
                }
            })
            .relative()
            .size_full()
            .bg(palette(cx).stage)
            .child(
                div()
                    .debug_selector(|| "window-video".into())
                    .flex_1()
                    .min_h_0()
                    .child(self.stage.clone()),
            )
            .child(controls)
    }
}
