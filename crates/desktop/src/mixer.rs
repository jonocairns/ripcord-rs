//! Listener-only controls. Their lifetime is the signed-in account, not the
//! room or a particular set of devices. The component library uses no file.
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use gpui::{
    Anchor, App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
};
use gpui_component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    popover::Popover,
    slider::{Slider, SliderEvent, SliderState},
    v_flex,
};
use gpui_kit_assets::IconName;

use crate::{
    media::audio::{Channel, Level, Mix},
    theme::{Role, TypeStyle as _, palette, radius, space, ui, ui_px},
    voice::identity,
};

#[derive(Default)]
pub(crate) struct Output {
    pub mix: Arc<Mutex<Mix>>,
    path: Option<PathBuf>,
}

impl Output {
    pub fn load(dir: &Path, state: &ripcord_client::State) -> Self {
        // Server IDs come from the network. Encode them before using them
        // in a filename, including on servers upgraded from v2.
        let server: String = state
            .server
            .id
            .bytes()
            .map(|b| format!("{b:02x}"))
            .collect();
        let path = dir.join(format!("mix-{server}-{}.json", state.me.id));
        let mix = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            mix: Arc::new(Mutex::new(mix)),
            path: Some(path),
        }
    }

    fn level(&self, channel: &Channel) -> Level {
        self.mix.lock().unwrap().level(channel)
    }

    pub fn master_muted(&self) -> bool {
        self.level(&Channel::Master).gain() == 0
    }

    pub fn voice_muted(&self, user: i64) -> bool {
        self.level(&Channel::Voice(identity(user))).gain() == 0
    }

    pub fn stream_muted(&self, user: i64) -> bool {
        self.level(&Channel::Stream(identity(user))).gain() == 0
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let mix = self.mix.lock().unwrap().clone();
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(path.parent().unwrap())?;
            let tmp = path.with_extension("tmp");
            std::fs::write(&tmp, serde_json::to_vec(&mix)?)?;
            std::fs::rename(tmp, path)
        };
        if let Err(error) = write() {
            tracing::warn!(%error, "saving output levels");
        }
    }
}

#[derive(IntoElement)]
pub(crate) struct Volume {
    output: Entity<Output>,
    channel: Channel,
    label: String,
}

impl Volume {
    pub fn master(output: &Entity<Output>) -> Self {
        Self {
            output: output.clone(),
            channel: Channel::Master,
            label: "Master output".into(),
        }
    }
}

impl RenderOnce for Volume {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            output,
            channel,
            label,
        } = self;
        let id = match &channel {
            Channel::Master => "master".into(),
            Channel::Voice(id) => format!("voice-{id}"),
            Channel::Stream(id) => format!("stream-{id}"),
        };
        let level = output.read(cx).level(&channel);
        let slider = window.use_keyed_state(SharedString::from(id.clone()), cx, |window, cx| {
            let key = channel.clone();
            cx.observe_in(
                &output,
                window,
                move |slider: &mut SliderState, output, window, cx| {
                    let value = f32::from(output.read(cx).level(&key).gain());
                    if slider.value().end() != value {
                        slider.set_value(value, window, cx);
                    }
                },
            )
            .detach();
            let output = output.clone();
            let key = channel.clone();
            cx.subscribe_self(move |_, event, cx| {
                output.update(cx, |output, cx| match event {
                    SliderEvent::Change(value) => {
                        let percent = value.end() as u8;
                        let next = if percent == 0 {
                            Level {
                                muted: true,
                                ..output.level(&key)
                            }
                        } else {
                            Level {
                                muted: false,
                                percent,
                            }
                        };
                        output.mix.lock().unwrap().set(&key, next);
                        cx.notify();
                    }
                    SliderEvent::Release(_) => output.save(),
                });
            })
            .detach();
            SliderState::new()
                .min(0.)
                .max(f32::from(channel.max()))
                .step(1.)
                .default_value(f32::from(level.gain()))
        });
        let colors = palette(cx);
        let action = if level.muted {
            format!("Unmute {label} at {}%", level.percent)
        } else {
            format!("Mute {label}")
        };
        let toggle_id = format!("mute-{id}");
        h_flex()
            .gap(space::SM)
            .child(
                Button::new(SharedString::from(toggle_id.clone()))
                    .debug_selector(move || toggle_id.clone())
                    .ghost()
                    .small()
                    .cursor_pointer()
                    .icon(if level.muted {
                        IconName::VolumeX
                    } else {
                        IconName::Volume2
                    })
                    .text_color(if level.muted {
                        colors.silenced
                    } else {
                        colors.body
                    })
                    .accessibility_label(action.clone())
                    .tooltip(action)
                    .on_click(move |_, _, cx| {
                        output.update(cx, |output, cx| {
                            let mut level = output.level(&channel);
                            level.muted = !level.muted;
                            output.mix.lock().unwrap().set(&channel, level);
                            output.save();
                            cx.notify();
                        });
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .debug_selector(move || format!("volume-{id}"))
                    .child(
                        Slider::new(&slider)
                            .bg(colors.accent)
                            .text_color(colors.accent)
                            .accessibility_label(format!("{label} volume in percent")),
                    ),
            )
            .child(
                div()
                    .w(ui(46.))
                    .flex_none()
                    .text_right()
                    .type_role(Role::Label)
                    .text_color(if level.muted {
                        colors.silenced
                    } else {
                        colors.body
                    })
                    .child(format!("{}%", level.gain())),
            )
    }
}

pub(crate) fn popover(
    trigger: Button,
    output: Entity<Output>,
    members: Vec<(i64, String, bool)>,
) -> Popover {
    Popover::new("audio-mixer")
        .anchor(Anchor::BottomCenter)
        .trigger(trigger)
        .rounded(radius::PANEL)
        .content(move |_, window, cx| {
            let colors = palette(cx);
            let row = |label: String, volume: Volume| {
                v_flex()
                    .flex_none()
                    .gap(space::XS)
                    .child(
                        div()
                            .type_role(Role::Label)
                            .text_color(colors.heading)
                            .truncate()
                            .child(label),
                    )
                    .child(volume)
            };
            let mut rows = v_flex()
                .id("mix-levels")
                .overflow_y_scroll()
                .gap(space::SM)
                .w(ui(272.))
                .max_h((window.viewport_size().height * 0.56).min(ui_px(440., cx)))
                .child(
                    div()
                        .type_role(Role::Section)
                        .text_color(colors.secondary)
                        .child("Only you hear these changes"),
                )
                .child(row("Master output".into(), Volume::master(&output)));
            for (user, name, sharing) in &members {
                if *sharing {
                    rows = rows.child(row(
                        format!("Stream · {name}"),
                        Volume {
                            output: output.clone(),
                            channel: Channel::Stream(identity(*user)),
                            label: format!("{name}’s stream"),
                        },
                    ));
                }
            }
            for (user, name, _) in &members {
                rows = rows.child(row(
                    format!("Voice · {name}"),
                    Volume {
                        output: output.clone(),
                        channel: Channel::Voice(identity(*user)),
                        label: format!("{name}’s voice"),
                    },
                ));
            }
            rows
        })
}
