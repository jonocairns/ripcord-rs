//! The footer meter follows LiveKit's local quality event. Only an open
//! popover subscribes to the more expensive per-track WebRTC reports.
use gpui::{
    Anchor, Animation, AnimationExt as _, App, Bounds, Context, Div, Entity,
    InteractiveElement as _, ParentElement as _, PathBuilder, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, Task, Window, canvas, div, img, linear_color_stop,
    linear_gradient, point, prelude::FluentBuilder as _, size,
};
use gpui_component::{
    Icon, Sizable as _, ThemeStyled as _, button::ButtonVariants as _, h_flex, popover::Popover,
    scroll::ScrollableElement as _, v_flex,
};
use gpui_kit_assets::IconName;
use livekit::prelude::{ConnectionQuality, TrackSource};
use std::time::Duration;

use super::{ChatView, call::account_control};
use crate::{
    media::stats::{ConnectionStats, StreamStats},
    theme::{Role, TypeStyle as _, palette, space, ui, ui_px},
    voice::user_id_of,
    widgets,
};

struct Details {
    source: TrackSource,
    participant: Option<String>,
    sample: ConnectionStats,
    _updates: Task<()>,
}

const SOURCES: [(TrackSource, &str, IconName); 3] = [
    (TrackSource::Screenshare, "Screen", IconName::Monitor),
    (TrackSource::Camera, "Camera", IconName::Video),
    (TrackSource::Microphone, "Voice", IconName::Mic),
];

impl ChatView {
    pub(super) fn connection_details(&self, chat: &Entity<Self>, cx: &App) -> Popover {
        use ConnectionQuality::*;
        let colors = palette(cx);
        let voice = self.voice.read(cx);
        let quality = if self.reconnecting_voice(cx) {
            Some(Lost)
        } else {
            voice.read(|s| s.quality).flatten()
        };
        let (label, count, color) = match quality {
            Some(Excellent) => ("Excellent", 4, colors.online),
            Some(Good) => ("Good", 3, colors.online),
            Some(Poor) => ("Poor", 1, colors.away),
            Some(Lost) => ("Lost", 0, colors.silenced),
            None => ("Unknown", 0, colors.secondary),
        };
        let lost = quality == Some(Lost);
        let meter = move |scale: f32| {
            if lost {
                return h_flex()
                    .text_color(color)
                    .child(Icon::new(IconName::WifiOff).size(ui(16. * scale)));
            }
            h_flex()
                .h(ui(14. * scale))
                .items_end()
                .gap(ui(2. * scale))
                .children((0..4).map(|i| {
                    div()
                        .w(ui(2. * scale))
                        .h(ui((4. + 3. * i as f32) * scale))
                        .rounded(ui(1.))
                        .bg(if i < count {
                            color
                        } else {
                            colors.secondary.opacity(0.38)
                        })
                }))
        };
        let title = format!("Connection details: {label}");
        let trigger = account_control(widgets::button("signal"), cx)
            .p_0()
            .debug_selector(|| "connection-details".into())
            .accessibility_label(title.clone())
            .tooltip(title)
            // Advertise Click to AccessKit. GPUI sends a pointer press for it,
            // so the parent popover already toggles on mouse-down.
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(meter(1.));
        let chat = chat.downgrade();
        Popover::new(("connection", voice.call_id))
            .anchor(Anchor::BottomCenter)
            .trigger(trigger)
            .appearance(false)
            .content(move |_, window, cx| {
                let panel = v_flex()
                    .popover_style(cx)
                    .rounded(ui(16.))
                    .w(ui(338.))
                    .type_role(Role::Caption)
                    .text_color(colors.secondary);
                let Some(chat) = chat.upgrade() else {
                    return div();
                };
                let voice = chat.read(cx).voice.clone();
                if voice.read(cx).session.is_none() {
                    return panel.p(space::LG).child("Connecting…");
                }
                let state = window.use_keyed_state(
                    ("connection-stats", voice.read(cx).call_id),
                    cx,
                    |_, cx: &mut Context<Details>| {
                        let session = voice.read(cx).session.as_ref().unwrap();
                        let mut samples = session.connection_stats();
                        let source = session.read(|s| {
                            if s.sharing.is_some() {
                                TrackSource::Screenshare
                            } else if s.camera.is_some() {
                                TrackSource::Camera
                            } else {
                                TrackSource::Microphone
                            }
                        });
                        Details {
                            source,
                            participant: None,
                            sample: ConnectionStats::default(),
                            _updates: cx.spawn(async move |state, cx| {
                                while samples.changed().await.is_ok() {
                                    let sample = samples.borrow_and_update().clone();
                                    if state
                                        .update(cx, |this, cx| {
                                            this.sample = sample;
                                            cx.notify();
                                        })
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                            }),
                        }
                    },
                );
                let data = state.read(cx);
                let rtt = if lost {
                    "Waiting for a signal…".into()
                } else {
                    data.sample.rtt_ms.map_or_else(
                        || "No round-trip reading".into(),
                        |ms| {
                            if ms < 1. {
                                "<1 ms round trip".into()
                            } else {
                                format!("{ms:.0} ms round trip")
                            }
                        },
                    )
                };
                let height = window.viewport_size().height;
                let compact = height < ui_px(400., cx);
                let banner = if compact { 64. } else { 100. };
                let rates_height = if compact { 94. } else { 112. };
                let star = |el: Div, t: f32| {
                    if t >= 1. {
                        return el;
                    }
                    el.child(
                        canvas(
                            |_, _, _| (),
                            move |b, _, window, cx| {
                                // Use the same pixel grid for the head and fading trail.
                                let pixel = b.size.width / 170.;
                                for k in 0..22 {
                                    let p = 1.35 * t - k as f32 / 75.;
                                    if !(0.0..=1.0).contains(&p) {
                                        continue;
                                    }
                                    let alpha =
                                        (1. - k as f32 / 22.) * (p * 6.).min((1. - p) * 8.).min(1.);
                                    let pos = point(
                                        b.left() + pixel * (153. - 64. * p).round(),
                                        b.top() + pixel * (3. + 21. * p).round(),
                                    );
                                    let ink = palette(cx).media_ink.opacity(alpha);
                                    window.paint_quad(gpui::fill(
                                        Bounds::new(pos, size(pixel * 2., pixel)),
                                        ink,
                                    ));
                                    if k == 0 {
                                        window.paint_quad(gpui::fill(
                                            Bounds::new(
                                                point(pos.x, pos.y - pixel),
                                                size(pixel, pixel * 3.),
                                            ),
                                            ink,
                                        ));
                                    }
                                }
                            },
                        )
                        .size_full(),
                    )
                };
                let header = v_flex()
                    .relative()
                    .flex_none()
                    .h(ui(banner))
                    .rounded_t(ui(16.))
                    .bg(colors.dusk_shade)
                    .child(
                        img(super::DUSK.clone())
                            .absolute()
                            .inset_0()
                            .size_full()
                            .rounded_t(ui(16.))
                            .object_fit(gpui::ObjectFit::Cover)
                            .grayscale(lost),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .rounded_t(ui(16.))
                            .bg(linear_gradient(
                                90.,
                                linear_color_stop(colors.dusk_shade.opacity(0.97), 0.22),
                                linear_color_stop(
                                    colors.dusk_shade.opacity(if lost { 0.45 } else { 0. }),
                                    0.68,
                                ),
                            )),
                    )
                    .when(!lost, |el| {
                        el.child(div().absolute().inset_0().with_animation(
                            "shooting-star",
                            Animation::new(Duration::from_millis(610)),
                            star,
                        ))
                    })
                    .child(
                        v_flex()
                            .absolute()
                            .left(space::LG)
                            .top(ui((banner - 54.) * 0.42))
                            .gap(space::XS)
                            .text_color(colors.media_ink)
                            .child(
                                h_flex()
                                    .gap(ui(9.))
                                    .type_role(Role::Heading)
                                    .text_size(ui(22.))
                                    .line_height(ui(28.))
                                    .child(meter(1.5))
                                    .child(if lost { "Reconnecting" } else { label }),
                            )
                            .child(rtt),
                    )
                    .child(
                        div().absolute().right(space::SM).top(space::SM).child(
                            widgets::icon_button(
                                "close-connection",
                                gpui_component::IconName::Close,
                                "Close details",
                            )
                            .rounded_full()
                            .bg(colors.dusk_shade.opacity(0.72))
                            .text_color(colors.media_ink)
                            .debug_selector(|| "close-connection".into())
                            .on_click(
                                cx.listener(|state, _, window, cx| state.dismiss(window, cx)),
                            ),
                        ),
                    );
                let mut tabs = h_flex()
                    .id("stream-type")
                    .role(gpui::Role::Group)
                    .aria_label("Stream type")
                    .flex_none()
                    .px(ui(10.))
                    .gap(space::SM)
                    .border_b_1()
                    .border_color(colors.rule);
                for (source, name, icon) in SOURCES {
                    let selected = source == data.source;
                    tabs = tabs.child(
                        div()
                            .flex_1()
                            .border_b_2()
                            .border_color(if selected {
                                colors.accent
                            } else {
                                colors.raised
                            })
                            .child(
                                widgets::segment(format!("stats-{name}"), name, selected, cx)
                                    .w_full()
                                    .icon(icon)
                                    .px_0()
                                    .h(ui(38.))
                                    .when(selected, |b| {
                                        b.bg(colors.raised).text_color(colors.mention)
                                    })
                                    .on_click(window.listener_for(
                                        &state,
                                        move |this, _, _, cx| {
                                            this.source = source;
                                            cx.notify();
                                        },
                                    )),
                            ),
                    );
                }
                let table = data.table(chat.read(cx), quality, rates_height, &state, window, cx);
                // Keep the tabs fixed and both graphs visible above the call controls.
                let readings = v_flex()
                    .id("stream-readings")
                    .h(ui(rates_height + 136. + 37.))
                    .max_h((height - ui_px(banner + 166., cx)).max(ui_px(94., cx)))
                    .overflow_y_scrollbar()
                    .child(table);
                div().child(
                    panel
                        .child(header)
                        .child(tabs)
                        .child(readings)
                        .with_animation(
                            "connection-open",
                            Animation::new(Duration::from_millis(190))
                                .with_easing(gpui_component::animation::ease_out_cubic),
                            |el, t| el.top(ui(6. * (1. - t))).opacity(t),
                        ),
                )
            })
    }
}

impl Details {
    fn table(
        &self,
        chat: &ChatView,
        quality: Option<ConnectionQuality>,
        rates_height: f32,
        state: &Entity<Self>,
        window: &Window,
        cx: &App,
    ) -> gpui::Stateful<Div> {
        let colors = palette(cx);
        let name = SOURCES
            .iter()
            .find(|(source, ..)| *source == self.source)
            .unwrap()
            .1;
        let table = v_flex()
            .id("stream-table")
            .flex_none()
            .role(gpui::Role::Group)
            .aria_label(format!("{name} stream statistics"));
        let footer = h_flex()
            .h(ui(37.))
            .px(space::LG)
            .gap(space::SM)
            .rounded_b(ui(16.))
            .bg(colors.chat);
        if quality == Some(ConnectionQuality::Lost) {
            return table
                .h_full()
                .child(
                    v_flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap(space::XS)
                        .child(
                            div()
                                .text_color(colors.heading)
                                .type_role(Role::Label)
                                .child("Connection interrupted"),
                        )
                        .child("Readings will resume when you reconnect."),
                )
                .child(footer.child("Signal lost"));
        }
        let tracks = self
            .sample
            .tracks
            .iter()
            .filter(|t| t.source == self.source);
        let sending = tracks.clone().find(|t| t.identity.is_none());
        let incoming: Vec<_> = tracks.filter(|t| t.identity.is_some()).collect();
        let index = incoming
            .iter()
            .position(|t| t.identity == self.participant)
            .unwrap_or(0);
        let receiving = incoming.get(index).copied();
        let rates = h_flex()
            .h(ui(rates_height))
            .px(space::LG)
            .gap(ui(20.))
            .child(rate(sending, false, cx))
            .child(rate(receiving, true, cx));
        let row = |name: &'static str,
                   read: fn(&StreamStats) -> Option<String>,
                   warn: fn(&StreamStats) -> bool| {
            let cell = |track: Option<&StreamStats>| {
                let warning = quality == Some(ConnectionQuality::Poor) && track.is_some_and(warn);
                div()
                    .flex_1()
                    .text_color(if warning { colors.away } else { colors.body })
                    .child(track.and_then(read).unwrap_or_else(|| "–".into()))
            };
            h_flex()
                .flex_1()
                .child(cell(sending))
                .child(div().flex_1().text_center().child(name))
                .child(cell(receiving).text_right())
        };
        let metrics = v_flex()
            .mx(space::LG)
            .border_t_1()
            .border_color(colors.rule)
            .py(ui(7.))
            .h(ui(136.))
            .child(row(
                "Jitter",
                |t| t.jitter_ms.map(|n| format!("{n:.1} ms")),
                |t| t.jitter_ms.unwrap_or_default() >= 0.05,
            ))
            .child(row(
                "Packet loss",
                |t| t.loss_percent.map(|n| format!("{n:.1}%")),
                |t| t.loss_percent.unwrap_or_default() >= 0.05,
            ))
            .when(self.source != TrackSource::Microphone, |el| {
                el.child(row(
                    "Resolution",
                    |t| t.resolution.map(|(w, h)| format!("{w}×{h}")),
                    |_| false,
                ))
                .child(row(
                    "Frame rate",
                    |t| t.fps.map(|fps| format!("{fps:.0} fps")),
                    |_| false,
                ))
            })
            .child(row("Codec", |t| t.codec.clone(), |_| false));
        let voice = chat.voice.read(cx);
        let local = match self.source {
            TrackSource::Screenshare => voice
                .read(|s| s.sharing)
                .flatten()
                .map(|(source, _)| format!("Sharing {}", voice.screen_name(source))),
            TrackSource::Camera => Some("Your camera".into()),
            TrackSource::Microphone => Some("Your microphone".into()),
            _ => None,
        };
        let mut footer = footer.child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .child(local.unwrap_or_else(|| "No screen selected".into())),
        );
        if let Some(identity) = receiving.and_then(|t| t.identity.as_deref()) {
            let id = user_id_of(identity);
            let name = id.map_or_else(|| identity.to_owned(), |id| chat.member_name(id));
            footer = footer
                .when_some(id, |el, id| {
                    el.child(super::member_avatar(
                        chat.state.members.get(&id),
                        &name,
                        id,
                        &chat.server_url,
                        18.,
                    ))
                })
                .child(div().max_w(ui(106.)).truncate().child(name));
            if incoming.len() > 1 {
                let next = incoming[(index + 1) % incoming.len()].identity.clone();
                footer = footer.child(
                    widgets::button("next-stream")
                        .ghost()
                        .compact()
                        .small()
                        .accessibility_label("Next participant")
                        .tooltip("Next participant")
                        .label(format!("{} / {}", index + 1, incoming.len()))
                        .icon(gpui_kit_assets::IconName::ChevronRight)
                        .on_click(window.listener_for(state, move |this, _, _, cx| {
                            this.participant = next.clone();
                            cx.notify();
                        })),
                );
            }
        } else {
            footer = footer.child("No incoming readings");
        }
        table.child(rates).child(metrics).child(footer)
    }
}

fn rate(track: Option<&StreamStats>, incoming: bool, cx: &App) -> Div {
    let colors = palette(cx);
    let (label, ink) = if incoming {
        ("↓ Receiving", colors.receiving)
    } else {
        ("↑ Sending", colors.accent)
    };
    let samples = track.map(|t| t.bitrate_bps.clone()).unwrap_or_default();
    let (number, unit) = match samples.last() {
        Some(&n) if n >= 1_000_000. => (format!("{:.1}", n / 1_000_000.), "Mbps"),
        Some(&n) => (format!("{:.0}", n / 1000.), "kbps"),
        None => ("–".into(), ""),
    };
    v_flex()
        .flex_1()
        .gap(space::XS)
        .when(incoming, |el| el.items_end())
        .child(div().type_role(Role::Section).text_color(ink).child(label))
        .child(
            h_flex()
                .items_baseline()
                .gap(space::XS)
                .child(
                    div()
                        .type_role(Role::Heading)
                        .text_color(colors.heading)
                        .child(number),
                )
                .child(unit),
        )
        .child(
            canvas(
                |_, _, _| (),
                move |b, _, window, cx| {
                    if samples.is_empty() {
                        return;
                    }
                    let stroke = ui_px(1.6, cx);
                    let peak = samples.iter().copied().fold(1., f64::max);
                    let mut line = PathBuilder::stroke(stroke);
                    let mut fill = PathBuilder::fill();
                    fill.move_to(b.bottom_left());
                    for (i, value) in samples.iter().enumerate() {
                        let x = b.left()
                            + b.size.width * (i as f32 / (samples.len() - 1).max(1) as f32);
                        let y = b.bottom()
                            - stroke
                            - (b.size.height - stroke * 2.) * (value / peak) as f32;
                        if samples.len() == 1 {
                            window.paint_quad(gpui::fill(
                                Bounds::new(point(x, y), size(stroke, stroke)),
                                ink,
                            ));
                            return;
                        }
                        if i == 0 {
                            line.move_to(point(x, y));
                        } else {
                            line.line_to(point(x, y));
                        }
                        fill.line_to(point(x, y));
                    }
                    fill.line_to(b.bottom_right());
                    fill.close();
                    if let Ok(path) = fill.build() {
                        window.paint_path(path, ink.opacity(0.11));
                    }
                    if let Ok(path) = line.build() {
                        window.paint_path(path, ink);
                    }
                },
            )
            .w_full()
            .h(ui(25.)),
        )
}
