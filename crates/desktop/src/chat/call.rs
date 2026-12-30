//! The account strip and the stage operate the same call.

use gpui::{
    AnyElement, App, Context, Div, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _,
    relative,
};
use gpui_component::{
    Disableable as _, Icon, Sizable as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    h_flex,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit_assets::IconName;
use livekit::prelude::TrackSource;
use ripcord_client::{
    Status,
    protocol::voice::{VoiceMember, VoiceState},
};

use super::{ChatView, member_avatar};
use crate::{
    media::capture,
    theme::{Role, TypeStyle as _, logical, palette, radius, space, ui, ui_px},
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
        .cursor_pointer()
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

pub(crate) fn account_control(button: Button, cx: &App) -> Button {
    button
        .ghost()
        .with_size(ui_px(24., cx))
        .size(ui(28.))
        .rounded(ui_px(8., cx))
        .text_color(palette(cx).secondary)
        .cursor_pointer()
}

pub(crate) fn mixer_control(id: &'static str, muted: bool, compact: bool, cx: &App) -> Button {
    let (label, icon, tone) = if muted {
        (
            "Audio mixer, output muted",
            IconName::VolumeX,
            CallTone::Silenced,
        )
    } else {
        ("Audio mixer", IconName::SlidersHorizontal, CallTone::Normal)
    };
    call_control(id, label, icon, tone, cx).when(compact, |button| {
        account_control(button, cx).when(muted, |b| b.text_color(palette(cx).silenced))
    })
}

pub(super) struct CallButtons {
    pub mic: Button,
    pub sound: Button,
    pub camera: Button,
    pub share: Button,
    pub leave: Button,
}

// Keep the six controls on one line when wrapping would cost a row of video.
fn narrow_stage(width: Pixels) -> bool {
    width < logical(ui(328.))
}

pub(crate) fn voice_tile(
    name: &str,
    user_id: i64,
    avatar: AnyElement,
    state: VoiceState,
    speaking: bool,
    muted_for_you: bool,
    cx: &App,
) -> Div {
    let colors = palette(cx);
    let tint = colors.avatars[user_id.unsigned_abs() as usize % colors.avatars.len()];
    let status = if state.sound_muted {
        Some(" · Deafened")
    } else if state.mic_muted {
        Some(" · Muted")
    } else {
        None
    };
    div()
        .debug_selector(move || format!("voice-tile-{user_id}"))
        .relative()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius::CONTROL)
        .bg(colors.stage.blend(tint.opacity(0.7)))
        .when(speaking && status.is_none(), |el| {
            el.border(ui(2.)).border_color(colors.online)
        })
        .child(avatar)
        .child(
            v_flex()
                .absolute()
                .bottom(space::SM)
                .left(space::SM)
                .max_w(relative(0.92))
                .rounded(radius::SM)
                .px(space::XS)
                .py(ui(2.))
                .bg(colors.media_backdrop.opacity(0.56))
                .text_color(colors.media_ink)
                .type_role(Role::Section)
                .child(
                    h_flex()
                        .child(div().min_w_0().truncate().child(name.to_owned()))
                        .when_some(status, |el, status| {
                            el.child(div().flex_none().child(status))
                        }),
                )
                .when(muted_for_you, |el| {
                    el.child(
                        h_flex()
                            .id(("tile-muted", user_id as u64))
                            .role(gpui::Role::Status)
                            .aria_label(format!("{name}, Muted for you"))
                            .gap(space::XS)
                            .text_color(colors.silenced)
                            .child(Icon::new(IconName::VolumeX).size(ui(14.)))
                            .child("Muted for you"),
                    )
                }),
        )
}

impl ChatView {
    /// Local video belongs to the call, independent of the grid of people
    /// being watched. Keep the controls even before the first frame arrives.
    pub(super) fn self_view(
        &self,
        width: Pixels,
        call: &str,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let voice = self.voice.read(cx);
        let session = voice.session.as_ref()?;
        let (camera, share) = session.read(|s| (s.camera.is_some(), s.sharing));
        if !camera && share.is_none() {
            return None;
        }
        let colors = palette(cx);
        let collapsed = session.previews_collapsed();
        let toggle = if collapsed {
            "Show your previews"
        } else {
            "Hide your previews"
        };
        let dual = camera && share.is_some();
        let compact = width < logical(ui(if dual { 640. } else { 360. }));
        let tiny = width < logical(ui(360.));
        let mut strip = h_flex()
            .id("self-view")
            .debug_selector(|| "self-view".into())
            .role(gpui::Role::Group)
            .aria_label(format!("Live in {call}"))
            .flex_none()
            .p(if tiny { space::XS } else { space::SM })
            .gap(if tiny { space::XS } else { space::MD })
            .border_b_1()
            .border_color(colors.rule)
            .bg(colors.raised)
            .child(
                h_flex()
                    .flex_none()
                    .when(tiny, |el| el.flex_col_reverse())
                    .child(
                        Button::new("toggle-previews")
                            .debug_selector(|| "toggle-previews".into())
                            .ghost()
                            .small()
                            .cursor_pointer()
                            .icon(if collapsed {
                                IconName::ChevronRight
                            } else {
                                IconName::ChevronDown
                            })
                            .accessibility_label(toggle)
                            .tooltip(toggle)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(session) = &this.voice.read(cx).session {
                                    session.set_previews_collapsed(!collapsed);
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        div()
                            .type_role(Role::Section)
                            .text_color(colors.silenced)
                            .child("LIVE"),
                    ),
            );
        let screen = share.map(|(source, preset)| {
            let name = voice
                .share_name
                .as_deref()
                .unwrap_or_else(|| crate::voice::source_kind(source));
            format!("{name} · {}", preset.name)
        });
        for (is_camera, detail) in [(true, camera.then_some(call)), (false, screen.as_deref())] {
            let Some(detail) = detail else { continue };
            let (label, stage, id) = if is_camera {
                ("Camera", &voice.preview, "camera-preview")
            } else {
                ("Screen", &voice.screen_preview, "screen-preview")
            };
            let (stop_id, stop_label, icon) = if is_camera {
                ("stop-camera", "Stop camera", IconName::VideoOff)
            } else {
                ("stop-sharing", "Stop sharing", IconName::MonitorStop)
            };
            let title = format!("{label} live: {detail}");
            let controls = h_flex()
                .min_w_0()
                .when(compact, |el| el.w_full())
                .when(!compact, |el| el.flex_1().gap(space::SM))
                .child(
                    v_flex()
                        .id(("live-source", is_camera as usize))
                        .role(gpui::Role::Status)
                        .aria_label(title.clone())
                        .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .type_role(Role::Section)
                                .text_color(colors.heading)
                                .child(label),
                        )
                        .when(!tiny, |el| {
                            el.child(
                                div()
                                    .truncate()
                                    .type_role(Role::Timestamp)
                                    .text_color(colors.secondary)
                                    .child(detail.to_owned()),
                            )
                        }),
                )
                .child(
                    Button::new(stop_id)
                        .debug_selector(move || stop_id.into())
                        .danger()
                        .small()
                        .cursor_pointer()
                        .icon(icon)
                        .when(!tiny, |b| b.label("Stop"))
                        .accessibility_label(stop_label)
                        .tooltip(stop_label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.voice.update(cx, |voice, cx| {
                                if is_camera {
                                    voice.set_camera(false, cx)
                                } else {
                                    voice.stop_sharing(cx)
                                }
                            });
                        })),
                );
            strip = strip.child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(if compact { space::XS } else { space::SM })
                    .when(compact, |el| el.flex_col())
                    .when(!collapsed && stage.read(cx).frame.is_some(), |el| {
                        el.child(
                            div()
                                .id(id)
                                .debug_selector(move || id.into())
                                .role(gpui::Role::Image)
                                .aria_label(format!("Your {} preview", label.to_lowercase()))
                                .flex_none()
                                .rounded(radius::SM)
                                .overflow_hidden()
                                .w(ui(128.))
                                .max_w_full()
                                .h(if tiny { ui(40.) } else { ui(72.) })
                                .child(stage.clone()),
                        )
                    })
                    .child(controls),
            );
        }
        Some(strip.into_any_element())
    }

    pub(super) fn render_call(
        &self,
        id: i64,
        width: Pixels,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let colors = palette(cx);
        let voice = self.voice.read(cx);
        let buttons = self.call_buttons(Some(width), window, cx);
        let compact = width < logical(ui(320.))
            || (width < super::CHAT_WIDTH && crate::app::windows_frame(window, cx));
        let channel = self.state.channels.get(&id).map_or("Voice", |c| &c.name);
        let mut seats = self.state.voice_members(id);
        seats.sort_by_cached_key(|seat| self.member_name(seat.user_id).to_lowercase());
        let status = if self.reconnecting_voice(cx) {
            "Reconnecting…".to_owned()
        } else if voice.joining {
            "Connecting…".to_owned()
        } else {
            format!("{} connected", seats.len())
        };
        // Keep both watch actions visible; let a crowded call scroll vertically.
        let available = width - logical(space::XL) * 2.;
        let columns = ((seats.len() as f32).sqrt().ceil() as usize)
            .min((available / logical(ui(192.))) as usize)
            .max(1);
        let rows = seats.chunks(columns).map(|row| {
            h_flex()
                .w_full()
                .flex_1()
                .min_h(ui(168.))
                .max_h(ui(226.))
                .justify_center()
                .children(row.iter().map(|seat| {
                    let user = seat.user_id;
                    let name = self.member_name(user);
                    let avatar = member_avatar(
                        self.state.members.get(&user),
                        &name,
                        user,
                        &self.server_url,
                        88.,
                    );
                    let tile = voice_tile(
                        &name,
                        user,
                        avatar,
                        seat.state,
                        voice.speaking(user),
                        voice.output.read(cx).voice_muted(user),
                        cx,
                    );
                    div()
                        .w(relative(1. / columns as f32))
                        .min_w_0()
                        .h_full()
                        .p(ui(3.))
                        .child(tile.children(self.watch_actions(seat, true, cx)))
                }))
        });
        v_flex()
            .id("voice-stage")
            .debug_selector(|| "voice-stage".into())
            .role(gpui::Role::Group)
            .aria_label(format!("{channel}, {status}"))
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(colors.stage)
            .child(
                crate::app::main_header(window, cx)
                    .gap(space::SM)
                    .bg(colors.chat)
                    .text_color(colors.secondary)
                    .child(Icon::new(IconName::Volume2).size(ui(20.)))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .type_role(Role::Title)
                            .text_color(colors.heading)
                            .child(channel.to_owned()),
                    )
                    .when(!compact, |el| {
                        el.child(div().flex_none().type_role(Role::Timestamp).child(status))
                    })
                    .child(
                        Button::new("back-to-chat")
                            .occlude()
                            .cursor_pointer()
                            .debug_selector(|| "back-to-chat".into())
                            .ml_auto()
                            .ghost()
                            .small()
                            .icon(IconName::MessageSquare)
                            .when(!compact, |b| b.label("Chat"))
                            .when(compact, |b| b.tooltip("Back to chat"))
                            .accessibility_label("Back to chat")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.stage_open = false;
                                this.mark_read(window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .children(self.render_media(width, cx))
            .when(self.inline_watches(cx).next().is_none(), |el| {
                el.child(
                    v_flex()
                        .id("voice-tiles")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(space::XL)
                        .py(space::MD)
                        .child(div().mt_auto())
                        .children(rows)
                        .child(div().mb_auto()),
                )
            })
            .child(
                h_flex()
                    .flex_none()
                    .flex_wrap()
                    .justify_center()
                    .gap(space::SM)
                    .pb(space::LG)
                    .pt(space::SM)
                    .when(narrow_stage(width), |el| el.gap(space::XS).pb(space::SM))
                    .child(buttons.camera)
                    .child(buttons.mic)
                    .child(buttons.sound)
                    .child(self.audio_mixer(id, Some(width), cx))
                    .child(buttons.share)
                    .child(buttons.leave),
            )
    }

    pub(super) fn audio_mixer(
        &self,
        room: i64,
        stage_width: Option<Pixels>,
        cx: &App,
    ) -> impl IntoElement {
        let compact = stage_width.is_none();
        let mut members: Vec<_> = self
            .state
            .voice_members(room)
            .into_iter()
            .filter(|seat| seat.user_id != self.state.me.id)
            .map(|seat| {
                (
                    seat.user_id,
                    self.member_name(seat.user_id),
                    seat.state.sharing_screen,
                )
            })
            .collect();
        members.sort_by_cached_key(|(_, name, _)| name.to_lowercase());
        let output = self.voice.read(cx).output.clone();
        let id = if compact { "mixer" } else { "stage-mixer" };
        let trigger = mixer_control(id, output.read(cx).master_muted(), compact, cx)
            .when(stage_width.is_some_and(narrow_stage), |b| b.size(ui(30.)))
            .debug_selector(move || id.into());
        crate::mixer::popover(trigger, output, members)
    }

    pub(super) fn watch_actions(
        &self,
        seat: &VoiceMember,
        tile: bool,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let state = seat.state;
        if !state.webcam_enabled && !state.sharing_screen {
            return None;
        }
        Some(
            h_flex()
                .flex_none()
                .gap(space::XS)
                .when(tile, |el| {
                    el.absolute()
                        .top(space::SM)
                        .left(space::SM)
                        .right(space::SM)
                        .flex_wrap()
                        .justify_end()
                })
                .when(state.webcam_enabled, |el| {
                    el.child(self.watch_button(seat.user_id, TrackSource::Camera, tile, cx))
                })
                .when(state.sharing_screen, |el| {
                    el.child(self.watch_button(seat.user_id, TrackSource::Screenshare, tile, cx))
                }),
        )
    }

    fn watch_button(
        &self,
        user: i64,
        source: TrackSource,
        tile: bool,
        cx: &Context<Self>,
    ) -> Button {
        let voice = self.voice.read(cx);
        let sid = voice.video_of(user, source);
        let watching = voice
            .watches
            .iter()
            .any(|w| w.user == user && w.source == source);
        let (id, what, badge) = if source == TrackSource::Camera {
            ("watch-camera", "camera", "CAM")
        } else {
            ("watch-screen", "screen", "LIVE")
        };
        let action = if watching {
            "Stop watching"
        } else if sid.is_some() {
            "Watch"
        } else {
            "Live"
        };
        let name = self.member_name(user);
        let (caption, label) = if tile && (watching || sid.is_some()) {
            let caption = format!("{action} {what}");
            let label = format!("{caption}: {name}");
            (caption, label)
        } else {
            (badge.to_owned(), format!("{action}: {name}’s {what}"))
        };
        Button::new((id, user as u64))
            .debug_selector(move || {
                if tile {
                    format!("tile-{id}-{user}")
                } else {
                    format!("{id}-{user}")
                }
            })
            .compact()
            .xsmall()
            .label(caption)
            .accessibility_label(label.clone())
            .toggled(watching)
            .when(watching, |b| b.primary())
            .when(!watching, |b| b.danger())
            // Outside the call, the badge still reports who's streaming.
            .when(sid.is_none() && !watching, |b| {
                let colors = palette(cx);
                b.disabled(true).bg(colors.raised).text_color(colors.danger)
            })
            .tooltip(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.voice
                    .update(cx, |voice, cx| voice.watch(user, source, !watching, cx))
            }))
    }

    pub(super) fn reconnecting_voice(&self, cx: &App) -> bool {
        let voice = self.voice.read(cx);
        self.status == Status::Reconnecting || (voice.joining && voice.session.is_some())
    }

    pub(super) fn call_buttons(
        &self,
        stage_width: Option<Pixels>,
        window: &Window,
        cx: &App,
    ) -> CallButtons {
        use CallTone::*;
        let compact = stage_width.is_none();
        let colors = palette(cx);
        let voice = self.voice.read(cx);
        let (allowed, sharing, camera) = voice
            .read(|s| (s.allowed, s.sharing_or_starting(), s.camera.is_some()))
            .unwrap_or_default();
        let can_start = capture::SUPPORTED && !self.reconnecting_voice(cx);
        let deafened = voice.deafened;
        let muted = voice.mic_muted || deafened;
        // Before joining, the toggles choose the state sent with voice.join.
        let listen_only = voice.channel_id.is_some() && !allowed.mic;
        let held = muted && voice.transmitting();
        let held_mute = !muted && allowed.mic && !voice.transmitting();
        let control = |id: &'static str, label, icon, tone| {
            call_control(id, label, icon, tone, cx)
                .when(stage_width.is_some_and(narrow_stage), |b| b.size(ui(30.)))
                .debug_selector(move || {
                    if compact {
                        id.into()
                    } else {
                        format!("stage-{id}")
                    }
                })
                .when(compact, |b| {
                    account_control(b, cx).text_color(match tone {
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
            } else if held_mute {
                "Mute and stay muted after key release"
            } else if muted {
                "Unmute"
            } else {
                "Mute"
            },
            if muted || held_mute || listen_only {
                IconName::MicOff
            } else {
                IconName::Mic
            },
            if held {
                Active
            } else if muted || held_mute {
                Silenced
            } else {
                Normal
            },
        )
        .when(listen_only, |b| b.disabled(true).cursor_default())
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
        .when(!(sharing || allowed.screen && can_start), |b| {
            b.disabled(true).cursor_default()
        })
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
        .when(!(camera || allowed.camera && can_start), |b| {
            b.disabled(true).cursor_default()
        })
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
