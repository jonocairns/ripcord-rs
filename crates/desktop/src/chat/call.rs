//! The account strip and the stage operate the same call.

use gpui::{
    AnyElement, App, Context, Div, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _,
    relative,
};
use gpui_component::{
    Icon, Sizable as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    h_flex,
    scroll::ScrollableElement as _,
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
    media::{ShareSource, capture},
    theme::{Role, TypeStyle as _, logical, palette, radius, space, ui, ui_px},
    widgets,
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
    let button = widgets::button(id)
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
    pub camera: AnyElement,
    pub share: AnyElement,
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
        .overflow_hidden()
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

pub(crate) fn live_badge(label: &'static str, cx: &App) -> Div {
    let colors = palette(cx);
    div()
        .flex_none()
        .rounded(radius::SM)
        .px(space::XS)
        .py(ui(1.))
        .bg(colors.badge)
        .text_color(colors.media_ink)
        .type_role(Role::Timestamp)
        .font_weight(gpui::FontWeight::BOLD)
        .child(label)
}

fn participant_badge<T: Styled>(badge: T) -> T {
    badge
        .h(ui(20.))
        .px(ui(5.))
        .rounded(ui(6.))
        .type_role(Role::Timestamp)
        .font_weight(gpui::FontWeight::SEMIBOLD)
}

impl ChatView {
    /// Share and camera use the same picture and caption heights, even when
    /// just one is live. The whole inactive tile starts its feed.
    fn live_tile(&self, screen: bool, stop: Button, window: &Window, cx: &App) -> Div {
        let voice = self.voice.read(cx);
        let colors = palette(cx);
        let source = voice
            .read(|s| s.sharing)
            .flatten()
            .map(|(source, _)| source);
        let preview = if screen {
            &voice.screen_preview
        } else {
            &voice.preview
        };
        let hidden = screen
            && voice
                .session
                .as_ref()
                .is_some_and(|s| s.screen_preview_hidden());
        let display = screen && matches!(source, Some(ShareSource::Display(_)));
        let ready = !hidden && !display && preview.read(cx).frame.is_some();
        let picture = h_flex()
            .relative()
            .w_full()
            .h(ui(58.))
            .flex_none()
            .overflow_hidden()
            .rounded_t(ui(10.))
            .bg(colors.media_backdrop)
            .when(ready, |el| {
                el.child(div().absolute().inset_0().child(preview.clone()))
            })
            .when(!ready, |el| {
                el.child(
                    div()
                        .absolute()
                        .bottom(space::XS)
                        .w_full()
                        .text_center()
                        .type_role(Role::Timestamp)
                        .text_color(colors.secondary)
                        .child(if hidden {
                            "Hidden"
                        } else if display {
                            "No preview"
                        } else {
                            "Starting…"
                        }),
                )
            })
            .child(
                h_flex()
                    .absolute()
                    .top(space::XS)
                    .left(space::XS)
                    .right(space::XS)
                    .justify_between()
                    .child(live_badge(if screen { "LIVE" } else { "CAM" }, cx))
                    .child(stop),
            );
        let caption = h_flex()
            .h(ui(32.))
            .justify_center()
            .p(ui(3.))
            .type_role(Role::Caption);
        let caption = if screen {
            let name = source
                .map(|source| voice.screen_name(source))
                .unwrap_or("Starting…");
            let label = format!("Sharing {name}. Switch source");
            caption.child(
                widgets::button("switch-source")
                    .debug_selector(|| "switch-source".into())
                    .custom(
                        ButtonCustomVariant::new(cx)
                            .color(colors.control_border)
                            .foreground(colors.heading)
                            .hover(colors.selected),
                    )
                    .size_full()
                    .px(space::XS)
                    .py_0()
                    .min_w_0()
                    .accessibility_label(label.clone())
                    .tooltip(label)
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .pl(ui(13.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_center()
                                    .truncate()
                                    .type_role(Role::Caption)
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(name.to_owned()),
                            )
                            .child(
                                Icon::new(IconName::ChevronsUpDown)
                                    .size(ui(13.))
                                    .flex_none(),
                            ),
                    )
                    .when(!voice.can_pick_source(), widgets::disable)
                    .on_click(window.listener_for(&self.voice, |v, _, window, cx| {
                        v.open_share_picker(window, cx)
                    })),
            )
        } else {
            caption.text_color(colors.secondary).child("Camera")
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .rounded(ui(10.))
            .bg(colors.hover)
            .child(picture)
            .child(caption)
    }

    fn preview_toggle(&self, hidden: bool, cx: &Context<Self>) -> Button {
        let (icon, label) = if hidden {
            (IconName::Eye, "Show preview")
        } else {
            (IconName::EyeOff, "Hide preview")
        };
        widgets::icon_button("toggle-previews", icon, label)
            .debug_selector(|| "toggle-previews".into())
            .aria_expanded(!hidden)
            .compact()
            .label(if hidden { label } else { "Hide" })
            .when(hidden, |b| {
                b.bg(palette(cx).raised).text_color(palette(cx).heading)
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(session) = &this.voice.read(cx).session {
                    session.set_screen_preview_hidden(!hidden);
                    cx.notify();
                }
            }))
    }

    fn screen_card(&self, width: Pixels, cx: &Context<Self>) -> Option<Div> {
        let voice = self.voice.read(cx);
        let session = voice.session.as_ref()?;
        let (source, preset) = session.read(|s| s.sharing)?;
        if session.screen_preview_hidden() {
            return None;
        }
        let colors = palette(cx);
        let name = voice.screen_name(source);
        let tiny = width < logical(ui(180.));
        let caption = h_flex()
            .flex_none()
            .gap(space::SM)
            .px(space::SM)
            .h(ui(36.))
            .bg(colors.raised)
            .when(!tiny, |el| el.child(live_badge("LIVE", cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .type_role(Role::Section)
                    .text_color(colors.heading)
                    .child(name.to_owned()),
            )
            .when(width >= logical(ui(340.)), |el| {
                el.child(
                    div()
                        .type_role(Role::Timestamp)
                        .text_color(colors.secondary)
                        .child(preset.name),
                )
            })
            .child(self.preview_toggle(false, cx));
        let display = matches!(source, ShareSource::Display(_));
        let ready = !display && voice.screen_preview.read(cx).frame.is_some();
        let picture = div()
            .relative()
            .overflow_hidden()
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(colors.media_backdrop)
            .when(!ready, |el| el.child(
                v_flex().items_center().gap(space::XS).px(space::SM)
                    .text_center().type_role(Role::Section).text_color(colors.media_ink)
                    .when(display && !tiny, |el| el.child(Icon::new(IconName::Monitor).size(ui(24.))))
                    .child(if display { "Preview paused" } else { "Starting preview…" })
                    .when(display && width >= logical(ui(340.)), |el| el.child(
                        div().type_role(Role::Caption).text_color(colors.media_ink.opacity(0.74))
                            .child("Your screen is live. The preview would show Ripcord inside itself.")
                    ))
            ))
            .when(ready, |el| el.child(div().absolute().inset_0().child(voice.screen_preview.clone())));
        Some(
            v_flex()
                .size_full()
                .overflow_hidden()
                .rounded(radius::CONTROL)
                .child(
                    div()
                        .id("screen-preview")
                        .debug_selector(|| "screen-preview".into())
                        .role(gpui::Role::Group)
                        .aria_label(format!("Your screen: {name}, {}", preset.name))
                        .size_full()
                        .flex()
                        .flex_col()
                        .child(caption)
                        .child(picture),
                ),
        )
    }

    fn camera_preview(&self, cx: &App) -> Option<Div> {
        let voice = self.voice.read(cx);
        voice.read(|s| s.camera.is_some())?.then(|| {
            div()
                .debug_selector(|| "camera-preview".into())
                .size_full()
                .relative()
                .bg(palette(cx).media_backdrop)
                .when(voice.preview.read(cx).frame.is_some(), |el| {
                    el.child(div().absolute().inset_0().child(voice.preview.clone()))
                })
        })
    }

    fn show_preview(&self, cx: &Context<Self>) -> Option<Div> {
        let session = self.voice.read(cx).session.as_ref()?;
        (session.screen_preview_hidden() && session.read(|s| s.sharing.is_some())).then(|| {
            h_flex()
                .gap(space::XS)
                .child(live_badge("LIVE", cx))
                .child(self.preview_toggle(true, cx))
        })
    }

    // Watching replaces the participant grid. Keep the same previews, but
    // cap their height so the watched video and dock remain usable.
    pub(super) fn outgoing_thumbnails(&self, width: Pixels, cx: &Context<Self>) -> Option<Div> {
        let camera = self.camera_preview(cx);
        let screen = self.screen_card(width - logical(ui(100.)), cx);
        let show = self.show_preview(cx);
        if camera.is_none() && screen.is_none() && show.is_none() {
            return None;
        }
        let height = if screen.is_some() {
            108.
        } else if camera.is_some() {
            76.
        } else {
            40.
        };
        Some(
            h_flex()
                .justify_center()
                .h(ui(height))
                .max_h(relative(0.24))
                .flex_none()
                .gap(space::XS)
                .p(space::XS)
                .when_some(screen, |row, card| {
                    row.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .max_w(ui(400.))
                            .h_full()
                            .child(card),
                    )
                })
                .children(show)
                .when_some(camera, |row, cam| {
                    row.child(cam.w(ui(96.)).rounded(radius::CONTROL).overflow_hidden())
                }),
        )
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
        let screen = self.screen_card(width, cx);
        let presenting = screen.is_some();
        let available = width - logical(space::XL) * 2.;
        let columns = ((seats.len() as f32).sqrt().ceil() as usize)
            .min((available / logical(ui(192.))) as usize)
            .max(1);
        let rows = seats.chunks(columns).map(|row| {
            h_flex()
                .w_full()
                .flex_1()
                .min_h(if presenting { ui(112.) } else { ui(168.) })
                .max_h(if presenting { ui(156.) } else { ui(262.) })
                .justify_center()
                .children(row.iter().map(|seat| {
                    let user = seat.user_id;
                    let name = self.member_name(user);
                    let local = user == self.state.me.id;
                    let avatar = if local && let Some(camera) = self.camera_preview(cx) {
                        camera.into_any_element()
                    } else {
                        member_avatar(
                            self.state.members.get(&user),
                            &name,
                            user,
                            &self.server_url,
                            if presenting { 56. } else { 88. },
                        )
                    };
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
                        .max_w(if presenting { ui(282.) } else { ui(466.) })
                        .min_w_0()
                        .h_full()
                        .p(ui(3.))
                        .child(tile.children(if local {
                            self.show_preview(cx)
                                .map(|row| row.absolute().top(space::SM).left(space::SM))
                        } else {
                            self.watch_actions(seat, true, cx)
                        }))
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
                    .when(crate::app::split_chat_caption(window, cx), |el| {
                        el.px(space::SM)
                    })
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
                        widgets::button("back-to-chat")
                            .occlude()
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
                        .overflow_y_scrollbar()
                        .px(space::XL)
                        .py(space::MD)
                        .when_some(screen, |el, card| {
                            el.child(
                                div()
                                    .flex_1()
                                    .min_h(ui(138.))
                                    .max_h(ui(620.))
                                    .w_full()
                                    .max_w(ui(1080.))
                                    .mx_auto()
                                    .mb(space::SM)
                                    .child(card),
                            )
                        })
                        .when(!presenting, |el| el.child(div().mt_auto()))
                        .children(rows)
                        .when(!presenting, |el| el.child(div().mb_auto())),
                )
            })
            .child(
                self.call_controls(id, width, window, cx)
                    .pb(space::LG)
                    .pt(space::SM)
                    .when(narrow_stage(width), |el| el.pb(space::SM)),
            )
    }

    pub(crate) fn call_controls(&self, id: i64, width: Pixels, window: &Window, cx: &App) -> Div {
        let buttons = self.call_buttons(Some(width), window, cx);
        h_flex()
            .flex_none()
            .flex_wrap()
            .justify_center()
            .gap(if narrow_stage(width) {
                space::XS
            } else {
                space::SM
            })
            .child(buttons.camera)
            .child(buttons.mic)
            .child(buttons.sound)
            .child(self.audio_mixer(id, Some(width), cx))
            .child(buttons.share)
            .child(buttons.leave)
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
        let row = h_flex()
            .flex_none()
            .gap(if tile { space::XS } else { ui(6.) });
        if seat.user_id == self.state.me.id {
            let colors = palette(cx);
            let badge = |label: &'static str| {
                participant_badge(h_flex())
                    .bg(colors.badge)
                    .text_color(colors.media_ink)
                    .child(label)
            };
            return Some(
                row.when(state.webcam_enabled, |row| row.child(badge("CAM")))
                    .when(state.sharing_screen, |row| row.child(badge("LIVE"))),
            );
        }
        Some(
            row.when(tile, |el| {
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
        widgets::button((id, user as u64))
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
            .when(!tile, participant_badge)
            .when(watching && tile, |b| b.primary())
            .when(watching && !tile, |b| {
                let colors = palette(cx);
                b.custom(
                    ButtonCustomVariant::new(cx)
                        .foreground(colors.media_ink)
                        .hover(colors.watching_hover)
                        .active(colors.control_highlight),
                )
                // Custom variants otherwise blend the resting fill with transparency.
                .bg(colors.watching)
            })
            .when(!watching, |b| b.danger())
            // Outside the call, the badge still reports who's streaming.
            .when(sid.is_none() && !watching, |b| {
                let colors = palette(cx);
                b.map(widgets::disable)
                    .bg(colors.raised)
                    .text_color(colors.danger)
            })
            .tooltip(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.voice
                    .update(cx, |voice, cx| voice.watch(user, source, !watching, cx))
            }))
    }

    pub(super) fn reconnecting_voice(&self, cx: &App) -> bool {
        let voice = self.voice.read(cx);
        self.status == Status::Reconnecting
            || (voice.joining && voice.session.is_some())
            || voice.read(|s| s.reconnecting).unwrap_or(false)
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
            } else {
                voice.mic_action()
            },
            if (muted && !held) || held_mute || listen_only {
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
        .when(listen_only, widgets::disable)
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
        let media =
            |screen: bool, label: &'static str, icon, tone, live: bool| {
                let id = if screen {
                    "voice-share"
                } else {
                    "voice-camera"
                };
                if !compact {
                    return control(id, label, icon, tone);
                }
                if live {
                    let (id, label) = if screen {
                        ("stop-sharing", "Stop sharing")
                    } else {
                        ("stop-camera", "Stop camera")
                    };
                    return widgets::button(id)
                        .debug_selector(move || id.into())
                        .custom(
                            ButtonCustomVariant::new(cx)
                                .color(colors.media_backdrop.opacity(0.8))
                                .foreground(colors.media_ink)
                                .hover(colors.media_backdrop),
                        )
                        .small()
                        .compact()
                        .flex_none()
                        .px(ui(6.))
                        .h(ui(24.))
                        .accessibility_label(label)
                        .tooltip(label)
                        .child(
                            div()
                                .type_role(Role::Timestamp)
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child("Stop"),
                        );
                }
                let mixed = sharing || camera;
                widgets::button(id)
                    .debug_selector(move || id.into())
                    .custom(
                        ButtonCustomVariant::new(cx)
                            .color(colors.hover)
                            .foreground(colors.body)
                            .hover(colors.control_highlight)
                            .active(colors.selected),
                    )
                    .accessibility_label(label)
                    .tooltip(label)
                    .flex_1()
                    .min_w_0()
                    .h(ui(if mixed { 90. } else { 58. }))
                    .p_0()
                    .rounded(ui_px(10., cx))
                    .child(
                        v_flex()
                            .size_full()
                            .items_center()
                            .justify_center()
                            .child(
                                h_flex()
                                    .justify_center()
                                    .when(mixed, |el| el.h(ui(58.)))
                                    .child(
                                        Icon::new(if screen {
                                            IconName::ScreenShare
                                        } else {
                                            IconName::Video
                                        })
                                        .size(ui(if mixed { 22. } else { 18. })),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .w_full()
                                    .justify_center()
                                    .type_role(Role::Caption)
                                    .when(mixed, |el| {
                                        el.h(ui(32.)).rounded_b(ui(10.)).bg(colors.rule)
                                    })
                                    .when(!mixed, |el| el.mt(ui(3.)))
                                    .child(if screen { "Share" } else { "Camera" }),
                            ),
                    )
            };
        let share = media(
            true,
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
            sharing,
        )
        .when(!(sharing || allowed.screen && can_start), widgets::disable)
        .when(!compact, |b| b.toggled(sharing))
        .on_click(
            window.listener_for(&self.voice, move |voice, _, window, cx| {
                if sharing {
                    voice.stop_sharing(cx)
                } else {
                    voice.open_share_picker(window, cx)
                }
            }),
        );
        let camera_button = media(
            false,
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
            camera,
        )
        .when(!(camera || allowed.camera && can_start), widgets::disable)
        .when(!compact, |b| b.toggled(camera))
        .on_click(window.listener_for(&self.voice, move |voice, _, _, cx| {
            voice.set_camera(!camera, cx)
        }));
        let leave = control("voice-leave", "Leave voice", IconName::PhoneOff, Leave)
            .on_click(window.listener_for(&self.voice, |voice, _, _, cx| drop(voice.leave(cx))));
        let tile = |screen, live: bool, button: Button| {
            if compact && live {
                self.live_tile(screen, button, window, cx)
                    .into_any_element()
            } else {
                button.into_any_element()
            }
        };
        CallButtons {
            mic,
            sound,
            share: tile(true, sharing, share),
            camera: tile(false, camera, camera_button),
            leave,
        }
    }
}
