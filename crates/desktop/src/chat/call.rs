//! The account strip and the stage operate the same call.

use gpui::{App, InteractiveElement as _, Styled as _, Window, prelude::FluentBuilder as _};
use gpui_component::{
    Disableable as _, Sizable as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
};
use gpui_kit_assets::IconName;
use ripcord_client::Status;

use super::ChatView;
use crate::{
    media::capture,
    theme::{palette, ui, ui_px},
};

#[derive(Clone, Copy)]
pub(crate) enum CallTone {
    Normal,
    Silenced,
    Active,
    Leave,
}

pub(crate) fn call_control(
    id: &'static str,
    label: &'static str,
    icon: IconName,
    tone: CallTone,
    cx: &App,
) -> Button {
    let colors = palette(cx);
    let button = Button::new(id)
        .icon(icon)
        .with_size(ui_px(24., cx))
        .flex_none()
        .w(ui(48.))
        .h(ui(42.))
        .rounded(ui_px(21., cx))
        .accessibility_label(label)
        .tooltip(label);
    match tone {
        CallTone::Normal => button.custom(
            ButtonCustomVariant::new(cx)
                .color(colors.raised)
                .foreground(colors.heading)
                .hover(colors.control_highlight)
                .active(colors.selected),
        ),
        CallTone::Silenced => button.custom(
            ButtonCustomVariant::new(cx)
                .color(colors.silenced.opacity(0.28))
                .foreground(colors.silenced)
                .hover(colors.silenced.opacity(0.36))
                .active(colors.silenced.opacity(0.2)),
        ),
        CallTone::Active => button.primary(),
        CallTone::Leave => button.danger(),
    }
}

pub(super) struct CallButtons {
    pub mic: Button,
    pub sound: Button,
    pub camera: Button,
    pub share: Button,
    pub leave: Button,
}

impl ChatView {
    pub(super) fn reconnecting_voice(&self, cx: &App) -> bool {
        let voice = self.voice.read(cx);
        self.status == Status::Reconnecting || (voice.joining && voice.session.is_some())
    }

    pub(super) fn call_buttons(&self, compact: bool, window: &Window, cx: &App) -> CallButtons {
        use CallTone::*;
        let colors = palette(cx);
        let voice = self.voice.read(cx);
        let (allowed, sharing, camera) = voice
            .read(|s| (s.allowed, s.sharing.is_some(), s.camera.is_some()))
            .unwrap_or_default();
        let can_start = capture::SUPPORTED && !self.reconnecting_voice(cx);
        let deafened = voice.deafened;
        let muted = voice.mic_muted || deafened;
        // Before joining, the toggles choose the state sent with voice.join.
        let listen_only = voice.channel_id.is_some() && !allowed.mic;
        let held = muted && voice.transmitting();
        let control = |id: &'static str, label, icon, tone| {
            call_control(id, label, icon, tone, cx)
                .debug_selector(move || {
                    if compact {
                        id.into()
                    } else {
                        format!("stage-{id}")
                    }
                })
                .when(compact, |b| {
                    b.ghost()
                        .size(ui(28.))
                        .rounded(ui_px(8., cx))
                        .text_color(match tone {
                            Normal => colors.secondary,
                            Silenced | Leave => colors.silenced,
                            Active => colors.accent,
                        })
                })
        };
        let mic = control(
            "voice-mute",
            if listen_only {
                "Microphone unavailable"
            } else if deafened {
                "Unmute and undeafen"
            } else if held {
                "Unmute and stay live after key release"
            } else if muted {
                "Unmute"
            } else {
                "Mute"
            },
            if muted || listen_only {
                IconName::MicOff
            } else {
                IconName::Mic
            },
            if held {
                Active
            } else if muted {
                Silenced
            } else {
                Normal
            },
        )
        .disabled(listen_only)
        .toggled(muted)
        .on_click(window.listener_for(&self.voice, move |voice, _, _, cx| {
            voice.set_muted(!muted, cx)
        }));
        let sound = control(
            "voice-deafen",
            if deafened { "Undeafen" } else { "Deafen" },
            if deafened {
                IconName::HeadphoneOff
            } else {
                IconName::Headphones
            },
            if deafened { Silenced } else { Normal },
        )
        .toggled(deafened)
        .on_click(window.listener_for(&self.voice, move |voice, _, _, cx| {
            voice.set_deafened(!deafened, cx)
        }));
        let share = control(
            "voice-share",
            if sharing {
                "Stop sharing"
            } else {
                "Share screen"
            },
            if sharing {
                IconName::MonitorStop
            } else {
                IconName::ScreenShare
            },
            if sharing { Active } else { Normal },
        )
        .when(compact, |b| {
            b.flex_1().label(if sharing { "Stop" } else { "Share" })
        })
        .disabled(!(sharing || allowed.screen && can_start))
        .toggled(sharing)
        .on_click(
            window.listener_for(&self.voice, move |voice, _, window, cx| {
                if sharing {
                    voice.stop_sharing(cx)
                } else {
                    voice.open_share_picker(window, cx)
                }
            }),
        );
        let camera = control(
            "voice-camera",
            if camera {
                "Turn camera off"
            } else {
                "Turn camera on"
            },
            if camera {
                IconName::Video
            } else {
                IconName::VideoOff
            },
            if camera { Active } else { Silenced },
        )
        .when(compact, |b| b.flex_1().label("Camera"))
        .disabled(!(camera || allowed.camera && can_start))
        .toggled(camera)
        .on_click(window.listener_for(&self.voice, move |voice, _, _, cx| {
            voice.set_camera(!camera, cx)
        }));
        let leave = control("voice-leave", "Leave voice", IconName::PhoneOff, Leave)
            .on_click(window.listener_for(&self.voice, |voice, _, _, cx| drop(voice.leave(cx))));
        CallButtons {
            mic,
            sound,
            share,
            camera,
            leave,
        }
    }
}
