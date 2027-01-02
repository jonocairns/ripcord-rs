//! Voice in the chat window. [`Voice`] takes a seat with `voice.join`,
//! connects the media [`Session`] with the token it returns, and keeps mute,
//! deafen and global voice keys in step with the server. It starts and stops the
//! screen share and camera, picks what to watch, takes the seat back with
//! `voice.restoreOrJoin` after a reconnect, and leaves when the server
//! removes the seat. Each watched video has its own [`Stage`].

#[cfg(any(windows, target_os = "macos"))]
mod tray;
mod zoom;

use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    AppContext as _, Context, Entity, EventEmitter, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Task,
    Window, div, prelude::FluentBuilder as _,
};
use gpui_component::{
    Icon, WindowExt as _,
    button::ButtonVariants as _,
    h_flex,
    menu::{DropdownMenu as _, PopupMenuItem},
    scroll::ScrollableElement as _,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit_assets::IconName;
use livekit::prelude::{TrackSid, TrackSource};
use ripcord_client::{
    Client, Error, Sound, Status,
    diagnostics::Action,
    protocol::{
        Empty, ErrorCode,
        voice::{
            VoiceJoin, VoiceJoinOutput, VoiceJoinParams, VoiceLeave, VoiceRestoreOrJoin,
            VoiceSource, VoiceUpdateState, VoiceUpdateStateParams, VoiceWatchTrack,
            VoiceWatchTrackParams,
        },
    },
};
use serde::{Deserialize, Serialize};

use crate::{
    connect::describe,
    media::{
        self, Allowed, Cmd, Frame, Join, Preset, Session, ShareSound, ShareSource,
        audio::{self, Devices, Processing},
        capture::{self, Sources},
        ptt,
    },
    net,
    theme::{Role, TypeStyle as _, palette, radius, space, ui},
    widgets,
};

/// Voice settings, kept per computer in `voice.json` next to the session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Prefs {
    pub input: Option<String>,
    pub output: Option<String>,
    #[serde(flatten)]
    pub processing: Processing,
    pub advanced_noise_suppression: bool,
    pub camera: Option<String>,
    pub mirror_camera_preview: bool,
    pub share_preset: Preset,
    /// v2.8's keybind format, such as `Control+Space`.
    pub push_to_talk: Option<String>,
    pub push_to_mute: Option<String>,
    pub push_release_delay_ms: u64,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            input: None,
            output: None,
            processing: Processing::default(),
            advanced_noise_suppression: false,
            camera: None,
            mirror_camera_preview: false,
            share_preset: media::P1080_60,
            push_to_talk: None,
            push_to_mute: None,
            push_release_delay_ms: 20,
        }
    }
}

impl Prefs {
    pub fn load(dir: &std::path::Path) -> Prefs {
        let mut prefs: Self = std::fs::read(dir.join("voice.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        prefs.push_release_delay_ms = prefs.push_release_delay_ms.min(ptt::MAX_DELAY_MS);
        prefs
    }

    fn save(&self, dir: &std::path::Path) {
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(dir)?;
            std::fs::write(dir.join("voice.json"), serde_json::to_vec_pretty(self)?)
        };
        if let Err(error) = write() {
            tracing::error!(%error, "saving voice settings");
        }
    }

    fn devices(&self) -> Devices {
        Devices {
            input: self.input.clone(),
            output: self.output.clone(),
            processing: self.processing,
            advanced_noise_suppression: self.advanced_noise_suppression,
        }
    }
}

/// The LiveKit identity of a user, as the server mints it.
pub fn identity(user_id: i64) -> String {
    format!("user-{user_id}")
}

pub fn user_id_of(identity: &str) -> Option<i64> {
    identity.strip_prefix("user-")?.parse().ok()
}

fn allowed(sources: &[VoiceSource]) -> Allowed {
    Allowed {
        mic: sources.contains(&VoiceSource::Microphone),
        screen: sources.contains(&VoiceSource::ScreenShare),
        screen_audio: sources.contains(&VoiceSource::ScreenShareAudio),
        camera: sources.contains(&VoiceSource::Camera),
    }
}

/// Something went wrong that the user should hear about.
pub struct Problem(pub String);

/// Ordered by selection, independent of LiveKit's publication order and SIDs.
pub struct Watch {
    pub user: i64,
    pub source: TrackSource,
    pub stage: Entity<Stage>,
    sid: Option<TrackSid>,
    seated: bool,
    missing: Option<Task<()>>,
    live: bool,
    reported: bool,
}

impl Watch {
    fn report(&self, watching: bool) -> VoiceWatchTrackParams {
        VoiceWatchTrackParams {
            publisher_id: self.user,
            source: if self.source == TrackSource::Camera {
                VoiceSource::Camera
            } else {
                VoiceSource::ScreenShare
            },
            watching,
            automatic: false,
        }
    }
}

struct MicTest {
    devices: tokio::sync::watch::Sender<Devices>,
    playback: Arc<std::sync::Mutex<audio::Playback>>,
    _events: Task<()>,
}

pub struct Voice {
    client: Arc<Client>,
    origin: String,
    dir: PathBuf,
    pub prefs: Prefs,
    pub(crate) output: Entity<crate::mixer::Output>,
    mic_test: Option<MicTest>,
    /// The channel the user is in or joining.
    pub channel_id: Option<i64>,
    pub session: Option<Session>,
    pub joining: bool,
    pub mic_muted: bool,
    pub deafened: bool,
    /// Last confirmed screen and camera states, independent of button intent.
    publishing: [bool; 2],
    watch_reports: Option<tokio::sync::mpsc::UnboundedSender<VoiceWatchTrackParams>>,
    held: ptt::Held,
    /// The server has listed the seat in `channel_id` since the last join or
    /// reconnect, so its disappearance means the user was removed.
    seated: bool,
    /// The mute and deafen the server last heard, so it hears each change
    /// once.
    sent: Option<(bool, bool)>,
    /// Changes even if a fast revoke/regrant coalesces into one notification.
    mic_epoch: u64,
    /// The Ripcord connection on which we requested the seat.
    generation: u64,
    /// A leave and rejoin of the same channel is a different call.
    pub(crate) call_id: u64,
    seat_request_done: Option<tokio::sync::oneshot::Receiver<()>>,
    listing_sources: bool,
    /// The picker's name for what is shared, while the share lasts.
    pub share_name: Option<(ShareSource, String)>,
    share_epoch: u64,
    pub watches: Vec<Watch>,
    pub preview: Entity<Stage>,
    pub screen_preview: Entity<Stage>,
    recording_key: bool,
    push_keys: Option<(Task<()>, tokio::sync::watch::Sender<ptt::Controls>)>,
    _session_events: Option<Task<()>>,
    #[cfg(any(windows, target_os = "macos"))]
    tray: Option<tray::Menu>,
    _quit: gpui::Subscription,
}

impl EventEmitter<Problem> for Voice {}
impl EventEmitter<Sound> for Voice {}

impl Voice {
    pub fn new(client: Arc<Client>, origin: String, dir: PathBuf, cx: &mut Context<Self>) -> Self {
        Self {
            prefs: Prefs::load(&dir),
            output: cx.new(|_| crate::mixer::Output::load(&dir, &client)),
            mic_test: None,
            client,
            origin,
            dir,
            channel_id: None,
            session: None,
            joining: false,
            mic_muted: false,
            deafened: false,
            publishing: [false; 2],
            watch_reports: None,
            held: ptt::Held::default(),
            seated: false,
            sent: None,
            mic_epoch: 0,
            generation: 0,
            call_id: 0,
            seat_request_done: None,
            listing_sources: false,
            share_name: None,
            share_epoch: 0,
            watches: Vec::new(),
            preview: cx.new(|_| Stage::default()),
            screen_preview: cx.new(|_| Stage::default()),
            recording_key: false,
            push_keys: None,
            _session_events: None,
            #[cfg(any(windows, target_os = "macos"))]
            tray: None,
            // Others would see a ghost seat for the 60 s grace period.
            _quit: cx.on_app_quit(Self::leave_on_quit),
        }
    }

    /// Leaves the server's seat and the LiveKit room together, within
    /// GPUI's 200 ms shutdown budget.
    fn leave_on_quit(
        &mut self,
        cx: &mut Context<Self>,
    ) -> impl std::future::Future<Output = ()> + use<> {
        self.mic_test = None;
        let leaving = self.session.take().map(Session::leave);
        let client = self.client.clone();
        let seated = self.channel_id.take().is_some();
        net::spawn(cx, async move {
            let server = async {
                if seated {
                    client.request::<VoiceLeave>(Empty {}).await.ok();
                }
            };
            let media = async {
                if let Some(leaving) = leaving {
                    leaving.await;
                }
            };
            tokio::join!(server, media);
        })
    }

    fn play(&self, sound: Sound, cx: &mut Context<Self>) {
        if std::env::var_os("RIPCORD_FAKE_AUDIO").is_some_and(|v| v == "1") {
            cx.emit(sound);
        } else {
            crate::sounds::play(
                sound,
                self.prefs.output.clone(),
                self.session.as_ref().map(Session::effects),
                self.output.read(cx).mix.clone(),
            );
        }
    }

    pub(crate) fn play_pending(&self, cx: &mut Context<Self>) {
        let channel = self.session.as_ref().and(self.channel_id);
        for sound in self.client.take_sounds(channel) {
            self.play(sound, cx);
        }
    }

    fn problem(&self, message: impl Into<String>, cx: &mut Context<Self>) {
        cx.emit(Problem(message.into()));
    }

    /// Temporary overrides never change the user's mute toggle.
    pub fn transmitting(&self) -> bool {
        !self.deafened
            && !self.held.mute
            && self.read(|s| {
                s.allowed.mic
                    && (!self.mic_muted || (self.held.talk && s.mic_epoch == self.mic_epoch))
            }) == Some(true)
    }

    pub(crate) fn mic_action(&self) -> &'static str {
        if self.deafened {
            "Unmute and undeafen"
        } else if self.mic_muted && self.transmitting() {
            "Unmute and stay live after key release"
        } else if !self.mic_muted
            && self.read(|s| s.allowed.mic) == Some(true)
            && !self.transmitting()
        {
            "Mute and stay muted after key release"
        } else if self.mic_muted {
            "Unmute"
        } else {
            "Mute"
        }
    }

    /// Reads the media session's snapshot, while connected.
    pub fn read<T>(&self, f: impl FnOnce(&media::Snapshot) -> T) -> Option<T> {
        self.session.as_ref().map(|s| s.read(f))
    }

    pub fn speaking(&self, user_id: i64) -> bool {
        self.read(|s| s.speaking.contains(&identity(user_id)))
            .unwrap_or(false)
    }

    /// The remote video of `source` that `user_id` is sending now.
    pub fn video_of(&self, user_id: i64, source: TrackSource) -> Option<TrackSid> {
        self.read(|s| {
            s.videos
                .iter()
                .find(|v| v.identity == identity(user_id) && v.source == source)
                .map(|v| v.sid.clone())
        })
        .flatten()
    }

    // Tokio may start tasks out of order. A leave must follow an in-flight
    // restore and precede the next join: it has no call ID on the wire.
    fn seat_request<T: Send + 'static, F: Future<Output = T> + Send + 'static>(
        &mut self,
        cx: &Context<Self>,
        request: F,
    ) -> impl Future<Output = T> + Send + use<T, F> {
        let (done, next) = tokio::sync::oneshot::channel();
        let previous = self.seat_request_done.replace(next);
        net::spawn(cx, async move {
            if let Some(previous) = previous {
                previous.await.ok();
            }
            let result = request.await;
            done.send(()).ok();
            result
        })
    }

    pub fn join(&mut self, channel_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.joining || (self.channel_id == Some(channel_id) && self.session.is_some()) {
            return;
        }
        self.mic_test = None;
        // The server moves the seat; only the old media needs to go.
        self.drop_session(true, cx);
        let call_id = self.call_id;
        self.channel_id = Some(channel_id);
        self.joining = true;
        self.seated = false;
        // Answer the click now; `joining` shows the connection is still under way.
        self.play(Sound::Join, cx);
        let params = VoiceJoinParams {
            channel_id,
            mic_muted: self.mic_muted,
            sound_muted: self.deafened,
        };
        let client = self.client.clone();
        let action = client.action("voice.join", Some(channel_id));
        let request = action.clone();
        self.generation = client.generation();
        let joined = self.seat_request(cx, async move {
            client
                .request_with::<VoiceJoin>(params, &request)
                .await
                .map_err(|e| describe(&e))
        });
        cx.spawn_in(window, async move |this, cx| {
            let joined = joined.await;
            this.update_in(cx, |this, window, cx| {
                if this.call_id != call_id {
                    return;
                }
                match joined {
                    Ok(output) => this.connect_media(output, action, window, cx),
                    Err(message) => {
                        this.joining = false;
                        this.channel_id = None;
                        this.problem(format!("Could not join voice: {message}"), cx);
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Connects LiveKit with the first `voice.join` result.
    fn connect_media(
        &mut self,
        output: VoiceJoinOutput,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let call_id = self.call_id;
        let client = Arc::downgrade(&self.client);
        let channel_id = output.channel_id;
        let join = Join {
            allowed: allowed(&output.sources),
            mic_settings: Box::new(move || {
                let state = client.upgrade()?.state();
                let channel = state.channels.get(&channel_id)?;
                Some((channel.voice_bitrate, channel.voice_dtx))
            }),
            transmitting: false,
            deafened: self.deafened,
            devices: self.prefs.devices(),
            mix: self.output.read(cx).mix.clone(),
        };
        let initial_devices = join.devices.clone();
        let url = media::livekit_url(&self.origin);
        let connected = net::spawn(cx, async move {
            Session::connect_traced(&url, &output.token, join, action).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let connected = connected.await;
            this.update_in(cx, |this, window, cx| {
                if this.call_id != call_id {
                    return;
                }
                this.joining = false;
                match connected {
                    Ok(session) => {
                        // Settings remain editable while LiveKit connects.
                        let current = this.prefs.devices();
                        if current != initial_devices {
                            session.send(Cmd::Devices(current));
                        }
                        this.attach(session, window, cx);
                    }
                    Err(message) => {
                        drop(this.leave(cx));
                        this.problem(format!("Could not connect to voice: {message:#}"), cx);
                    }
                }
                this.reconnected(window, cx);
                let state = this.client.state();
                this.state_changed(&state, cx);
                // The room may have ended before attach subscribed.
                this.session_changed(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn attach(&mut self, session: Session, window: &mut Window, cx: &mut Context<Self>) {
        let mut changes = session.subscribe();
        let mut frames = session.subscribe_frames();
        let mut previews = session.subscribe_preview();
        session.set_mirror_preview(self.prefs.mirror_camera_preview);
        self.mic_epoch = session.read(|s| s.mic_epoch);
        self.session = Some(session);
        #[cfg(any(windows, target_os = "macos"))]
        {
            self.tray = tray::Menu::new(window, cx);
        }
        self.reset_push_keys(cx);
        self.apply_audio(cx);
        // Keep quick stop/start cues in click order, including across tiles.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        self.watch_reports = Some(tx);
        let client = self.client.clone();
        drop(net::spawn(cx, async move {
            while let Some(report) = rx.recv().await {
                if rx.is_closed() {
                    break;
                }
                client.request::<VoiceWatchTrack>(report).await.ok();
            }
        }));
        enum Event {
            Session,
            Watched,
            Preview,
        }
        self._session_events = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                let event = tokio::select! {
                    result = changes.changed() => result.map(|_| Event::Session),
                    result = frames.changed() => result.map(|_| Event::Watched),
                    result = previews.changed() => result.map(|_| Event::Preview),
                };
                let Ok(event) = event else { break };
                let alive = this.update_in(cx, |this, window, cx| match event {
                    Event::Session => this.session_changed(window, cx),
                    Event::Watched => this.update_videos(cx),
                    Event::Preview => {
                        let (camera, screen) = this
                            .read(|s| (s.preview(), s.screen_preview()))
                            .unwrap_or_default();
                        for (stage, frame) in
                            [(&this.preview, camera), (&this.screen_preview, screen)]
                        {
                            let current = stage.read(cx);
                            if !current.same_frame(&frame) {
                                if frame.is_some() != current.frame.is_some() {
                                    cx.notify();
                                }
                                stage.update(cx, |stage, cx| stage.set_frame(frame, cx));
                            }
                        }
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn end_if_removed(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(reason) = self.read(|s| s.ended).flatten() else {
            return false;
        };
        let Some(message) = media::terminal_disconnect(reason) else {
            return false;
        };
        // A restore can take a fresh seat before the old room's removal
        // arrives. Never leave on behalf of another device or while offline.
        if reason == livekit::DisconnectReason::ParticipantRemoved
            && self.joining
            && self.client.status() == Status::Connected
        {
            drop(self.leave(cx));
        } else {
            self.drop_session(false, cx);
            self.channel_id = None;
            self.joining = false;
            cx.notify();
        }
        self.problem(message, cx);
        true
    }

    fn session_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // While connected, let the restore's reply distinguish a new seat
        // from a conflict with another device before deciding whether to leave.
        if (!self.joining || self.client.status() != Status::Connected) && self.end_if_removed(cx) {
            return;
        }
        let Some(session) = &self.session else {
            return;
        };
        if let Some(problem) = session.take_problem() {
            self.problem(problem, cx);
        }
        // If Ripcord also disconnected, its reconnect already owns recovery.
        if let Some(reason) = session.read(|s| s.ended)
            && !self.joining
            && self.client.status() == Status::Connected
            && self.client.generation() == self.generation
        {
            // A fresh token also recovers from a grant change during a LiveKit outage.
            if self
                .client
                .state()
                .my_voice()
                .is_some_and(|seat| Some(seat.channel_id) == self.channel_id)
            {
                self.restore(window, cx);
            } else {
                self.problem(format!("Voice disconnected ({reason:?})."), cx);
                drop(self.leave(cx));
            }
            return;
        }
        let publishing = session.read(|s| [s.sharing.is_some(), s.camera.is_some()]);
        for (old, on) in self.publishing.into_iter().zip(publishing) {
            if old != on {
                self.play(
                    if on {
                        Sound::StreamStarted
                    } else {
                        Sound::StreamEnded
                    },
                    cx,
                );
            }
        }
        self.publishing = publishing;
        let epoch = session.read(|s| s.mic_epoch);
        self.sync_watches(&self.client.state(), cx);
        self.update_videos(cx);
        if self.mic_epoch != epoch {
            self.mic_epoch = epoch;
            self.disarm_talk();
            self.apply_audio(cx);
        }
        cx.notify();
    }

    /// Sends mute and deafen to the media session and the server.
    fn apply_audio(&mut self, cx: &mut Context<Self>) {
        let transmitting = self.transmitting();
        let Some(session) = &self.session else {
            return;
        };
        session.send(if transmitting && self.mic_muted {
            Cmd::PushToTalk(self.mic_epoch)
        } else {
            Cmd::Transmit(transmitting)
        });
        session.send(Cmd::Deafen(self.deafened));
        let state = (!transmitting, self.deafened);
        if self.sent.replace(state) == Some(state) {
            return;
        }
        let params = VoiceUpdateStateParams {
            mic_muted: Some(state.0),
            sound_muted: Some(state.1),
        };
        let client = self.client.clone();
        drop(net::spawn(cx, async move {
            if let Err(error) = client.request::<VoiceUpdateState>(params).await {
                tracing::debug!(%error, "updating the voice state");
            }
        }));
    }

    pub fn set_muted(&mut self, muted: bool, cx: &mut Context<Self>) {
        let changed = self.mic_muted != muted || (!muted && self.deafened);
        if changed {
            self.play(if muted { Sound::Mute } else { Sound::Unmute }, cx);
        }
        self.mic_muted = muted;
        // Unmuting while deafened undeafens too, as in v2.8.
        if !muted && self.deafened {
            self.deafened = false;
            self.disarm_talk();
        }
        self.apply_audio(cx);
        if changed && let Some(session) = &self.session {
            session.send(Cmd::CommitMute(muted));
        }
        cx.notify();
    }

    pub fn set_deafened(&mut self, deafened: bool, cx: &mut Context<Self>) {
        if self.deafened != deafened {
            self.play(
                if deafened {
                    Sound::Deafen
                } else {
                    Sound::Undeafen
                },
                cx,
            );
            self.deafened = deafened;
            self.disarm_talk();
        }
        self.apply_audio(cx);
        cx.notify();
    }

    pub(crate) fn set_recording_key(&mut self, recording: bool, cx: &mut Context<Self>) {
        self.recording_key = recording;
        self.reset_push_keys(cx);
        self.apply_audio(cx);
        cx.notify();
    }

    fn can_push_to_talk(&self) -> bool {
        !self.recording_key
            && !self.deafened
            && !self.joining
            && self.client.status() == Status::Connected
            && self.generation == self.client.generation()
            && self.read(|s| {
                s.allowed.mic
                    && !s.reconnecting
                    && s.ended.is_none()
                    && self.mic_epoch == s.mic_epoch
            }) == Some(true)
    }

    pub fn set_push_held(&mut self, held: ptt::Held, cx: &mut Context<Self>) {
        // LiveKit can still carry speech while Ripcord is offline. Only
        // opening a muted mic needs a current seat and a fresh talk press.
        self.held.talk = held.talk && self.can_push_to_talk();
        if !self.recording_key {
            self.held.mute = held.mute;
        }
        self.apply_audio(cx);
        cx.notify();
    }

    fn disarm_talk(&mut self) {
        self.held.talk = false;
        if let Some((_, controls)) = &self.push_keys {
            controls.send_modify(|state| state.talk_epoch += 1);
        }
    }

    /// Only replace the watcher when the bindings or recorder change.
    /// Keep an active mute while the recorder owns the keyboard.
    fn reset_push_keys(&mut self, cx: &mut Context<Self>) {
        self.push_keys = None;
        self.held.talk = false;
        let fake = cx.try_global::<ptt::FakeKeys>().cloned();
        if !ptt::SUPPORTED && fake.is_none() {
            self.held.mute = false;
            return;
        }
        if self.recording_key || self.session.is_none() {
            return;
        }
        let Some(mut keys) = ptt::Keys::new(
            self.prefs.push_to_talk.as_deref(),
            self.prefs.push_to_mute.as_deref(),
            |message| self.problem(message, cx),
        ) else {
            self.held.mute = false;
            return;
        };
        self.held = keys.initial(self.held.mute, fake.as_ref());
        let (controls, changes) = tokio::sync::watch::channel(ptt::Controls {
            delay: Duration::from_millis(self.prefs.push_release_delay_ms),
            talk_epoch: 0,
        });
        let (tx, mut rx) = tokio::sync::watch::channel((0, self.held));
        drop(net::spawn(cx, keys.watch(fake, changes, tx)));
        let task = cx.spawn(async move |this, cx| {
            while rx.changed().await.is_ok() {
                let (epoch, mut held) = *rx.borrow_and_update();
                if this
                    .update(cx, |this, cx| {
                        let Some((_, controls)) = &this.push_keys else {
                            return;
                        };
                        held.talk &= controls.borrow().talk_epoch == epoch;
                        this.set_push_held(held, cx);
                    })
                    .is_err()
                {
                    return;
                }
            }
            // If the poller exits unexpectedly there is no reliable key-up.
            this.update(cx, |this, cx| {
                this.held.talk = false;
                this.held.mute |= this.prefs.push_to_mute.is_some();
                this.apply_audio(cx);
                this.problem("Voice shortcuts stopped. Rejoin voice to restart them.", cx);
                cx.notify();
            })
            .ok();
        });
        self.push_keys = Some((task, controls));
    }

    /// Leaves voice on the server and locally.
    /// The returned future resolves once the server has answered; the
    /// request goes out whether or not it is awaited.
    pub fn leave(
        &mut self,
        cx: &mut Context<Self>,
    ) -> impl std::future::Future<Output = ()> + Send + use<> {
        self.mic_test = None;
        let left = self.channel_id.is_some().then(|| {
            self.drop_session(false, cx);
            self.channel_id = None;
            self.joining = false;
            cx.notify();
            let client = self.client.clone();
            self.seat_request(cx, async move {
                client.request::<VoiceLeave>(Empty {}).await.ok();
            })
        });
        async move {
            if let Some(left) = left {
                left.await;
            }
        }
    }

    /// Stops the media session without telling the server.
    fn drop_session(&mut self, switching: bool, cx: &mut Context<Self>) {
        self.watch_reports = None;
        self.publishing = [false; 2];
        self.call_id += 1;
        self.push_keys = None;
        self.held = ptt::Held::default();
        self._session_events = None;
        #[cfg(any(windows, target_os = "macos"))]
        {
            self.tray = None;
        }
        self.seated = false;
        self.sent = None;
        self.share_name = None;
        for stage in [&self.preview, &self.screen_preview] {
            stage.update(cx, |stage, cx| stage.set_frame(None, cx));
        }
        for watch in self.watches.drain(..) {
            watch
                .stage
                .update(cx, |stage, cx| stage.set_frame(None, cx));
        }
        // Leaving while still connecting ends the call the Join cue started.
        let in_call = self.session.is_some() || self.joining;
        if let Some(session) = self.session.take() {
            drop(net::spawn(cx, session.leave()));
        }
        if in_call && !switching {
            self.play(Sound::Leave, cx);
        }
    }

    /// Follows the server's view of the seat: removal by a kick, a lost
    /// permission, or another device ends the session here.
    pub fn state_changed(&mut self, state: &ripcord_client::State, cx: &mut Context<Self>) {
        let Some(channel_id) = self.channel_id else {
            return;
        };
        if self.client.status() != Status::Connected
            && let Some(session) = &self.session
        {
            for watch in &mut self.watches {
                watch.missing = None;
            }
            session.signalling_lost();
            if self.held.talk {
                self.disarm_talk();
                self.apply_audio(cx);
                cx.notify();
            }
        }
        if self.joining
            || self.client.status() != Status::Connected
            || self.generation != self.client.generation()
        {
            return;
        }
        if state.my_voice().map(|v| v.channel_id) == Some(channel_id) {
            self.seated = true;
            self.sync_watches(state, cx);
        } else if self.seated {
            self.drop_session(false, cx);
            self.channel_id = None;
            self.problem("You were removed from the voice channel.", cx);
            cx.notify();
        }
    }

    /// A join or restore may already have caught up before ChatView wakes.
    pub fn reconnected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.generation != self.client.generation() {
            self.restore(window, cx);
        }
    }

    /// Restore the seat or renew the token for a lost LiveKit room.
    fn restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Allow for LiveKit's 30 s install retry and 10 s startup wait.
        let deadline = cx.background_executor().now() + Duration::from_secs(45);
        self.restore_until(deadline, Duration::from_secs(1), window, cx);
    }

    fn restore_until(
        &mut self,
        deadline: Instant,
        delay: Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(channel_id), false) = (self.channel_id, self.joining) else {
            return;
        };
        if self.end_if_removed(cx) || self.client.status() != Status::Connected {
            return;
        }
        let call_id = self.call_id;
        let generation = self.client.generation();
        self.joining = true;
        self.seated = false;
        self.disarm_talk();
        self.apply_audio(cx);
        let params = VoiceJoinParams {
            channel_id,
            mic_muted: !self.transmitting(),
            sound_muted: self.deafened,
        };
        let client = self.client.clone();
        let action = client.action("voice.restoreOrJoin", Some(channel_id));
        let request = action.clone();
        let restored = self.seat_request(cx, async move {
            client
                .request_with::<VoiceRestoreOrJoin>(params, &request)
                .await
        });
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let restored = restored.await;
            let Ok(Some(media)) = this.update_in(cx, |this, window, cx| {
                if this.call_id != call_id {
                    return None;
                }
                if let Err(Error::Api(body)) = &restored
                    && body.code == ErrorCode::Conflict
                {
                    this.joining = false;
                    this.drop_session(false, cx);
                    this.channel_id = None;
                    this.problem("Voice moved to another device.", cx);
                    cx.notify();
                    return None;
                }
                if this.end_if_removed(cx) {
                    return None;
                }
                if generation != this.client.generation()
                    || this.client.status() != Status::Connected
                {
                    this.joining = false;
                    this.reconnected(window, cx);
                    return None;
                }
                match restored {
                    Ok(output) => {
                        let session = this.session.as_ref()?;
                        if !output.restored {
                            // After a server restart peers can reclaim their seats later than us.
                            for watch in &mut this.watches {
                                watch.seated = false;
                                watch.sid = None;
                                watch.live = false;
                            }
                        }
                        return Some(session.restore(
                            media::livekit_url(&this.origin),
                            output.token,
                            allowed(&output.sources),
                            output.restored,
                            action,
                        ));
                    }
                    Err(error) => {
                        // A media-only restore can fail while we still hold the seat.
                        drop(this.leave(cx));
                        this.problem(format!("Could not rejoin voice: {}", describe(&error)), cx);
                    }
                }
                cx.notify();
                None
            }) else {
                return;
            };
            let result = media.await.unwrap_or_else(|e| Err(e.into()));
            // Chat can return several seconds before LiveKit. Keep joining
            // true so another wake cannot start a parallel restore.
            let retry = result
                .as_ref()
                .is_err_and(|e| e.is::<media::RetryableConnect>());
            if retry {
                let remaining = deadline.saturating_duration_since(executor.now());
                executor.timer(delay.min(remaining)).await;
            }
            this.update_in(cx, |this, window, cx| {
                if this.call_id != call_id || this.end_if_removed(cx) {
                    return;
                }
                this.joining = false;
                if generation != this.client.generation() {
                    this.reconnected(window, cx);
                    return;
                }
                if this.client.status() != Status::Connected {
                    return;
                }
                if retry && executor.now() < deadline {
                    // The previous grant confirmed a seat. Its disappearance
                    // now means removal. A same-channel transfer looks identical
                    // locally, so request a fresh grant rather than reuse a token.
                    this.generation = generation;
                    this.seated = true;
                    this.state_changed(&this.client.state(), cx);
                    this.restore_until(
                        deadline,
                        (delay * 2).min(Duration::from_secs(7)),
                        window,
                        cx,
                    );
                    return;
                }
                if let Err(error) = result {
                    this.problem(format!("Could not reconnect to voice: {error:#}"), cx);
                    drop(this.leave(cx));
                    return;
                }
                this.generation = generation;
                this.seated = true;
                this.state_changed(&this.client.state(), cx);
                this.sent = None;
                this.disarm_talk();
                this.apply_audio(cx);
                if let Some(session) = &this.session {
                    session.resume();
                }
                this.session_changed(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn share(&mut self, source: ShareSource, sound: ShareSound, cx: &mut Context<Self>) {
        self.share_epoch += 1;
        if let Some(session) = &self.session {
            // Changing encodings would republish the track and end existing watches.
            let preset = session.read(|s| s.sharing.map_or(self.prefs.share_preset, |(_, p)| p));
            session.send(Cmd::Share(Some((source, sound, preset))));
        }
        cx.notify();
    }

    pub fn stop_sharing(&mut self, cx: &mut Context<Self>) {
        self.share_epoch += 1;
        self.share_name = None;
        if let Some(session) = &self.session {
            session.send(Cmd::Share(None));
        }
        cx.notify();
    }

    pub fn set_camera(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            let camera = on.then(|| self.prefs.camera.clone().unwrap_or_default());
            session.send(Cmd::Camera(camera));
        }
        cx.notify();
    }

    fn update_videos(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        for watch in &mut self.watches {
            let (frame, fps) = session.read(|s| {
                watch
                    .sid
                    .as_ref()
                    .and_then(|sid| s.watching.get(sid))
                    .map(|v| (v.frame.clone(), v.fps))
                    .unwrap_or_default()
            });
            let stage = watch.stage.read(cx);
            // One decoder waking the UI shouldn't repaint all the other tiles.
            if stage.fps == fps && stage.same_frame(&frame) {
                continue;
            }
            watch.stage.update(cx, |stage, cx| {
                stage.fps = fps;
                stage.set_frame(frame, cx);
            });
        }
        self.confirm_watches(cx);
    }

    // The first decoded frame and the server's video poll can arrive in either order.
    fn confirm_watches(&mut self, cx: &Context<Self>) {
        let Some(reports) = &self.watch_reports else {
            return;
        };
        for watch in &mut self.watches {
            if watch.live && !watch.reported && watch.stage.read(cx).frame.is_some() {
                watch.reported = true;
                reports.send(watch.report(true)).ok();
            }
        }
    }

    fn sync_watches(&mut self, state: &ripcord_client::State, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        if self.joining
            || self.client.status() != Status::Connected
            || self.client.generation() != self.generation
        {
            return;
        }
        self.watches.retain_mut(|watch| {
            let seat = state
                .voice
                .get(&watch.user)
                .filter(|seat| Some(seat.channel_id) == self.channel_id);
            let (sid, muted, reconnecting) = session.read(|s| {
                let sid = s
                    .videos
                    .iter()
                    .find(|v| {
                        user_id_of(&v.identity) == Some(watch.user) && v.source == watch.source
                    })
                    .map(|v| v.sid.clone());
                let muted = watch
                    .sid
                    .as_ref()
                    .is_some_and(|old| s.muted_videos.contains(old));
                (sid, muted, s.reconnecting)
            });
            let ended = (watch.seated && seat.is_none()) || (muted && sid.is_none());
            let live = !ended
                && seat.is_some_and(|seat| match watch.source {
                    TrackSource::Camera => seat.state.webcam_enabled,
                    _ => seat.state.sharing_screen,
                });
            // A quick mute can fall between server polls; a restart can
            // replace the broadcast generation. Keep the audience in sync
            // without making either sound like an explicit click.
            if watch.reported
                && watch.live != live
                && let Some(reports) = &self.watch_reports
            {
                reports
                    .send(VoiceWatchTrackParams {
                        automatic: true,
                        ..watch.report(live)
                    })
                    .ok();
            }
            if ended {
                // Publisher stopped or left. No explicit viewer-leave cue.
                session.send(Cmd::Watch {
                    identity: identity(watch.user),
                    source: watch.source,
                    watching: false,
                });
                watch
                    .stage
                    .update(cx, |stage, cx| stage.set_frame(None, cx));
                cx.notify();
                return false;
            }
            watch.seated = seat.is_some();
            watch.live = live;
            watch.sid = sid;
            // The server clears both flags before LiveKit republishes. Like iOS,
            // allow 36s of desktop backoff plus republish time while connected.
            if reconnecting || watch.sid.is_some() {
                watch.missing = None;
            } else if watch.missing.is_none() {
                let (user, source) = (watch.user, watch.source);
                let deadline = cx.background_executor().timer(Duration::from_secs(45));
                watch.missing = Some(cx.spawn(async move |this, cx| {
                    deadline.await;
                    this.update(cx, |this, cx| this.watch(user, source, false, cx))
                        .ok();
                }));
            }
            true
        });
        self.confirm_watches(cx);
    }

    pub fn watch(
        &mut self,
        user: i64,
        source: TrackSource,
        watching: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = &self.session else { return };
        let index = self
            .watches
            .iter()
            .position(|w| w.user == user && w.source == source);
        match (watching, index) {
            (true, None) => self.watches.push(Watch {
                user,
                source,
                stage: cx.new(|cx| Stage {
                    watching: true,
                    zoom: (source == TrackSource::Screenshare).then(|| zoom::Zoom::new(cx)),
                    ..Default::default()
                }),
                sid: None,
                seated: false,
                missing: None,
                live: false,
                reported: false,
            }),
            (false, Some(index)) => {
                let watch = self.watches.remove(index);
                watch
                    .stage
                    .update(cx, |stage, cx| stage.set_frame(None, cx));
                if watch.reported
                    && let Some(reports) = &self.watch_reports
                {
                    reports.send(watch.report(false)).ok();
                }
            }
            _ => return,
        }
        session.send(Cmd::Watch {
            identity: identity(user),
            source,
            watching,
        });
        if watching {
            self.sync_watches(&self.client.state(), cx);
        }
        cx.notify();
    }

    pub fn testing_mic(&self) -> bool {
        self.mic_test.is_some()
    }

    /// Meter from the synthetic speakers, including silence after processing.
    pub fn fake_test_playback(&self) -> Option<Arc<std::sync::Mutex<audio::Playback>>> {
        self.mic_test.as_ref().map(|test| test.playback.clone())
    }

    pub(crate) fn set_mic_test(&mut self, on: bool, cx: &mut Context<Self>) {
        if !on {
            if self.mic_test.take().is_some() {
                cx.notify();
            }
            return;
        }
        if self.testing_mic() || self.channel_id.is_some() || self.joining || self.session.is_some()
        {
            return;
        }
        let (devices, settings) = tokio::sync::watch::channel(self.prefs.devices());
        let (problems, mut events) = tokio::sync::mpsc::channel(1);
        let levels = self.output.read(cx).mix.clone();
        let playback = Arc::default();
        let meter = Arc::clone(&playback);
        let running = net::spawn(cx, async move {
            audio::monitor(settings, levels, meter, &problems).await
        });
        let task = cx.spawn(async move |this, cx| {
            while let Some(message) = events.recv().await {
                this.update(cx, |this, cx| this.problem(message, cx)).ok();
            }
            if let Err(error) = running.await {
                this.update(cx, |this, cx| {
                    this.mic_test = None;
                    this.problem(format!("Microphone test stopped: {error:#}"), cx);
                    cx.notify();
                })
                .ok();
            }
        });
        self.mic_test = Some(MicTest {
            devices,
            playback,
            _events: task,
        });
        cx.notify();
    }

    pub fn set_prefs(&mut self, prefs: Prefs, cx: &mut Context<Self>) {
        let devices_changed = prefs.devices() != self.prefs.devices();
        let camera_changed = prefs.camera != self.prefs.camera;
        let keys_changed = prefs.push_to_talk != self.prefs.push_to_talk
            || prefs.push_to_mute != self.prefs.push_to_mute;
        self.prefs = prefs;
        self.prefs.save(&self.dir);
        if devices_changed && let Some(test) = &self.mic_test {
            test.devices.send_replace(self.prefs.devices());
        }
        if let Some(session) = &self.session {
            session.set_mirror_preview(self.prefs.mirror_camera_preview);
            if devices_changed {
                session.send(Cmd::Devices(self.prefs.devices()));
            }
            if camera_changed {
                session.send(Cmd::SwitchCamera(
                    self.prefs.camera.clone().unwrap_or_default(),
                ));
            }
            if keys_changed {
                self.reset_push_keys(cx);
                self.apply_audio(cx);
            } else if let Some((_, controls)) = &self.push_keys {
                controls.send_modify(|state| {
                    state.delay = Duration::from_millis(self.prefs.push_release_delay_ms)
                });
            }
        }
        cx.notify();
    }

    pub(crate) fn screen_name(&self, source: ShareSource) -> &str {
        self.share_name
            .as_ref()
            .filter(|(id, _)| *id == source)
            .map_or_else(|| source_kind(source), |(_, name)| name.as_str())
    }

    pub(crate) fn can_pick_source(&self) -> bool {
        !self.listing_sources && self.picker_call().is_some()
    }

    // Stop invalidates an open picker immediately, even before the worker
    // has acknowledged the stop or if the same source is started again.
    fn picker_call(&self) -> Option<(u64, u64, Option<ShareSource>)> {
        if self.joining || self.client.status() != Status::Connected {
            return None;
        }
        self.read(|s| {
            (s.allowed.screen && !s.share_pending() && !s.reconnecting && s.ended.is_none())
                .then_some((
                    self.call_id,
                    self.share_epoch,
                    s.sharing.map(|(src, _)| src),
                ))
        })?
    }

    /// Lists what can be shared and opens the picker.
    pub fn open_share_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.list_sources(window, cx, open_picker);
    }

    fn list_sources(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        present: fn(gpui::WeakEntity<Voice>, Sources, &mut Window, &mut gpui::App),
    ) {
        if !self.can_pick_source() || window.has_active_dialog(cx) {
            return;
        }
        // A fresh listing invalidates the previous window tokens on Windows.
        self.share_epoch += 1;
        let Some(call) = self.picker_call() else {
            return;
        };
        self.listing_sources = true;
        cx.notify();
        let sources = net::spawn(cx, async {
            tokio::task::spawn_blocking(capture::list_sources)
                .await
                .ok()
                .flatten()
        });
        let voice = cx.entity().downgrade();
        cx.spawn_in(window, async move |_, cx| {
            let sources = sources.await;
            cx.update(|window, cx| {
                let current = voice.update(cx, |v, cx| {
                    v.listing_sources = false;
                    cx.notify();
                    v.picker_call()
                });
                if current.ok().flatten() != Some(call) || window.has_active_dialog(cx) {
                    return;
                }
                let message = match sources {
                    None if cfg!(target_os = "macos") => {
                        "Allow Ripcord in System Settings → Privacy & Security → Screen & System Audio Recording, then try again."
                    }
                    None if cfg!(windows) => {
                        "Check screen capture access in Windows Settings, then try again."
                    }
                    None => "Check that Ripcord has permission to capture your screen, then try again.",
                    Some(sources) if sources.pictures.is_empty() => {
                        "No screens or windows are available. Open a window and try again."
                    }
                    Some(sources) => return present(voice, sources, window, cx),
                };
                cx.activate(true);
                window.activate_window();
                crate::app::open_dialog(window, cx, move |dialog, _, cx| {
                    dialog
                        .title("Screen sharing unavailable")
                        .child(
                            div()
                                .type_role(Role::Label)
                                .text_color(palette(cx).body)
                                .child(message),
                        )
                        .footer(
                            h_flex().justify_end().child(
                                widgets::button("share-close")
                                    .label("Close")
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            ),
                        )
                });
            })
            .ok();
        })
        .detach();
    }
}

/// What the picker calls a source.
pub(crate) fn source_kind(source: ShareSource) -> &'static str {
    match source {
        ShareSource::Display(_) => "Entire screen",
        ShareSource::Window(_) => "Window",
        ShareSource::Synthetic => "Test pattern",
    }
}

struct SharePicker {
    selected: Option<usize>,
    stage: Entity<Stage>,
    preview: Option<Task<()>>,
    unavailable: bool,
    _pause: Option<capture::PickerPause>,
}

impl SharePicker {
    fn clear(&mut self, cx: &mut gpui::App) {
        self.preview = None;
        self.stage.update(cx, |stage, cx| stage.set_frame(None, cx));
    }

    fn select(
        &mut self,
        ix: usize,
        source: ShareSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = Some(ix);
        self.unavailable = false;
        self.stage.update(cx, |stage, cx| stage.set_frame(None, cx));
        let (tx, mut frames) = tokio::sync::mpsc::channel(1);
        let running = net::spawn(cx, capture::preview(source, tx));
        // Replacing the task drops the old receiver. A late frame cannot
        // update the next selection, even if both windows have the same name.
        self.preview = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                let frame = frames.recv().await;
                let ended = frame.is_none();
                let Ok(refresh) = this.update(cx, |picker, cx| {
                    picker.unavailable = ended;
                    let refresh = ended || picker.stage.read(cx).frame.is_none();
                    picker
                        .stage
                        .update(cx, |stage, cx| stage.set_frame(frame, cx));
                    refresh
                }) else {
                    return;
                };
                if refresh {
                    cx.update(|window, _| window.refresh()).ok();
                }
                if ended {
                    break;
                }
            }
            running.await;
        }));
        window.refresh();
    }
}

/// Opening the picker doesn't capture anything. Select a picture for local
/// preview, then confirm to start a separate share with the chosen audio.
pub fn open_picker(
    voice: gpui::WeakEntity<Voice>,
    Sources {
        mut pictures,
        mut apps,
    }: Sources,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let Some(owner) = voice.upgrade() else { return };
    let Some(call_id) = owner.read(cx).picker_call() else {
        return;
    };
    let sharing_display = matches!(call_id.2, Some(ShareSource::Display(_)));
    if window.has_active_dialog(cx) {
        return;
    }
    let pause = owner.read(cx).read(|s| s.pause_display()).flatten();
    if sharing_display && pause.is_none() {
        return;
    }
    let picker = cx.new(|cx: &mut Context<SharePicker>| {
        cx.on_release(SharePicker::clear).detach();
        SharePicker {
            selected: None,
            stage: cx.new(|_| Stage::default()),
            preview: None,
            unavailable: false,
            _pause: pause,
        }
    });
    // Put a distinguishing number first, where truncation can't hide it.
    let mut counts = std::collections::HashMap::new();
    for picture in &pictures {
        *counts.entry(picture.name.clone()).or_insert(0) += 1;
    }
    for (ix, picture) in pictures.iter_mut().enumerate() {
        if counts[&picture.name] > 1 {
            picture.name = format!("#{} · {}", ix + 1, picture.name);
        }
    }
    // Never carry consent for audio over from a previous share.
    let heard = Rc::new(Cell::new(0));
    apps.sort_by_cached_key(|(_, name)| name.to_lowercase());
    let mut choices = vec![
        (ShareSound::Off, "No audio".to_owned()),
        (ShareSound::System, "System audio".to_owned()),
    ];
    choices.extend(
        apps.into_iter()
            .map(|(token, name)| (ShareSound::App(token), format!("App: {name}"))),
    );
    let choices = Rc::new(choices);
    let observer = picker.clone();
    let dialog = crate::app::open_dialog(window, cx, move |dialog, window, cx| {
        let colors = palette(cx);
        let current = voice.upgrade();
        let call = current.as_ref().map(|v| v.read(cx));
        let preset = call.map_or(media::P1080_60, |v| {
            v.read(|s| s.sharing)
                .flatten()
                .map_or(v.prefs.share_preset, |(_, p)| p)
        });
        let allowed = call
            .filter(|v| !v.joining && v.client.status() == Status::Connected)
            .and_then(|v| v.read(|s| s.allowed))
            .unwrap_or_default();
        let state = picker.read(cx);
        let selected = state.selected;
        let source = selected.map(|ix| &pictures[ix]);
        let ready = state.stage.read(cx).frame.is_some();
        let viewport = window.viewport_size();
        let narrow = viewport.width < crate::ui_px(540., cx);
        let compact = viewport.height < crate::ui_px(500., cx);
        let tooltip_width = viewport.width * 0.8;
        if !allowed.screen_audio {
            heard.set(0);
        }
        let audio_index = heard.get();
        let (sound, label) = choices[audio_index].clone();
        let suggested = source
            .filter(|_| ready)
            .and_then(|s| s.owner)
            .and_then(|token| {
                choices
                    .iter()
                    .position(|(choice, _)| *choice == ShareSound::App(token))
            });
        let summary = format!("{}p · {} fps · {label}", preset.height, preset.fps);
        let menu_choices = choices.clone();
        let menu_heard = heard.clone();
        let audio = widgets::dropdown("share-audio", "Share audio", label, cx, move |mut menu| {
            for (ix, (_, name)) in menu_choices.iter().enumerate() {
                if ix == 2 {
                    menu = menu.item(PopupMenuItem::separator());
                }
                let heard = menu_heard.clone();
                let name = if Some(ix) == suggested {
                    format!("Suggested: {name}")
                } else {
                    name.clone()
                };
                menu = menu.item(widgets::dropdown_option(name, ix == audio_index).on_click(
                    move |_, window, _| {
                        heard.set(ix);
                        window.refresh();
                    },
                ));
            }
            if menu_choices.len() == 2 {
                menu = menu.item(PopupMenuItem::label("No apps available"));
            }
            menu
        });
        let detail = match sound {
            _ if !allowed.screen_audio => "You can’t share audio in this call.",
            ShareSound::Off if suggested.is_some() => {
                "App audio may include other windows and tabs."
            }
            ShareSound::Off => "Only the picture is shared. Your mic stays as it is.",
            ShareSound::System => {
                "All sounds except Ripcord, including notifications and other calls."
            }
            ShareSound::App(_) if cfg!(windows) => {
                "Includes other windows, tabs and child processes. Quitting the audio app ends the share."
            }
            ShareSound::App(_) => {
                "Includes other windows and tabs. Quitting the audio app ends the share."
            }
        };
        let selector = |id: &'static str,
                        title: &'static str,
                        label: fn(Preset) -> String,
                        options: Vec<Preset>| {
            let choose = voice.clone();
            h_flex()
                .gap(space::SM)
                .child(
                    div()
                        .type_role(Role::Section)
                        .text_color(colors.heading)
                        .child(title),
                )
                .child(
                    widgets::button(id)
                        .debug_selector(move || id.into())
                        .outline()
                        .dropdown_caret(true)
                        .accessibility_label(format!("{title}: {}", label(preset)))
                        .label(label(preset))
                        .dropdown_menu(move |mut menu, _, cx| {
                            menu = menu.min_w(crate::ui_px(110., cx));
                            for &p in &options {
                                let voice = choose.clone();
                                menu = menu.item(
                                    widgets::dropdown_option(label(p), p == preset).on_click(
                                        move |_, _, cx| {
                                            voice
                                                .update(cx, |voice, cx| {
                                                    voice.prefs.share_preset = p;
                                                    voice.prefs.save(&voice.dir);
                                                    cx.notify();
                                                })
                                                .ok();
                                        },
                                    ),
                                );
                            }
                            menu
                        }),
                )
        };
        // Keep the current rate where possible, otherwise take the closest
        // supported one (120 → 60 when switching to 1440p).
        let resolutions = media::SCREEN_PRESETS
            .chunk_by(|a, b| a.height == b.height)
            .filter_map(|rates| {
                rates
                    .iter()
                    .min_by_key(|p| p.fps.abs_diff(preset.fps))
                    .copied()
            })
            .collect();
        let rates = media::SCREEN_PRESETS
            .into_iter()
            .filter(|p| p.height == preset.height)
            .collect();
        let presets = h_flex()
            .justify_between()
            .flex_wrap()
            .gap(space::MD)
            .child(selector(
                "share-resolution",
                "Resolution",
                |p| format!("{}p", p.height),
                resolutions,
            ))
            .child(selector("share-fps", "FPS", |p| p.fps.to_string(), rates));
        let rows = pictures.iter().enumerate().map(|(ix, source)| {
            let chosen = Some(ix) == selected;
            let picker = picker.clone();
            let target = source.source;
            let kind = source_kind(source.source);
            let label = format!("{}, {kind}", source.name);
            h_flex()
                .id(("share-source", ix))
                .debug_selector(move || format!("share-source-{ix}"))
                .role(gpui::Role::ListBoxOption)
                .aria_label(label.clone())
                .aria_selected(chosen)
                .tooltip(move |window, cx| {
                    Tooltip::new(label.clone())
                        .max_w(tooltip_width)
                        .build(window, cx)
                })
                .tab_index(0)
                .flex_none()
                .px(if narrow { space::SM } else { space::MD })
                .py(if compact { space::XS } else { space::SM })
                .gap(if narrow { space::XS } else { space::MD })
                .rounded(radius::CONTROL)
                .border_1()
                .border_color(colors.rule)
                .when(chosen, |el| {
                    el.bg(colors.selected).border_color(colors.accent)
                })
                .when(!chosen, |el| el.hover(|el| el.bg(colors.hover)))
                .focus_visible(|el| el.border_color(colors.focus).bg(colors.control_highlight))
                .cursor_pointer()
                .child(
                    Icon::new(match source.source {
                        ShareSource::Window(_) => IconName::AppWindow,
                        _ => IconName::Monitor,
                    })
                    .size(ui(20.))
                    .text_color(if chosen {
                        colors.accent
                    } else {
                        colors.secondary
                    }),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .type_role(Role::Navigation)
                                .text_color(colors.heading)
                                .truncate()
                                .child(source.name.clone()),
                        )
                        .child(
                            div()
                                .type_role(Role::Timestamp)
                                .text_color(colors.secondary)
                                .child(kind),
                        ),
                )
                .when(chosen, |el| {
                    el.child(
                        Icon::new(IconName::Check)
                            .size(ui(18.))
                            .text_color(colors.accent),
                    )
                })
                .on_click(move |_, window, cx| {
                    if allowed.screen {
                        picker.update(cx, |picker, cx| {
                            if sharing_display {
                                picker.selected = Some(ix);
                                cx.notify();
                                window.refresh();
                            } else {
                                picker.select(ix, target, window, cx);
                            }
                        });
                    }
                })
        });
        let start = {
            let voice = voice.clone();
            let source = source.cloned();
            let picker = picker.clone();
            widgets::button("share-start")
                .debug_selector(|| "share-start".into())
                .primary()
                .when(
                    !allowed.screen || source.is_none() || (!sharing_display && !ready),
                    widgets::disable,
                )
                .icon(IconName::ScreenShare)
                .label(match source.as_ref().map(|s| s.source) {
                    Some(ShareSource::Window(_)) => "Share window",
                    Some(ShareSource::Display(_)) => "Share entire screen",
                    Some(ShareSource::Synthetic) => "Share test pattern",
                    None => "Start sharing",
                })
                .on_click(move |_, window, cx| {
                    let Some(source) = &source else { return };
                    let state = picker.read(cx);
                    if state.selected != selected
                        || (!sharing_display && state.stage.read(cx).frame.is_none())
                    {
                        return;
                    }
                    if voice.upgrade().and_then(|v| v.read(cx).picker_call()) != Some(call_id) {
                        return;
                    }
                    picker.update(cx, |picker, cx| picker.clear(cx));
                    window.close_dialog(cx);
                    voice
                        .update(cx, |voice, cx| {
                            voice.share_name = Some((source.source, source.name.clone()));
                            voice.share(source.source, sound, cx)
                        })
                        .ok();
                })
        };
        let height = (viewport.height - crate::ui_px(316., cx))
            .clamp(crate::ui_px(96., cx), crate::ui_px(180., cx));
        let preview = div()
            .id("share-local-preview")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius::CONTROL)
            .overflow_hidden()
            .bg(colors.stage)
            .when(ready, |el| {
                el.debug_selector(|| "share-preview".into())
                    .child(state.stage.clone())
            })
            .when(!ready, |el| {
                let unavailable = state.unavailable;
                let message = if sharing_display {
                    "Previews are off while you share an entire screen."
                } else if unavailable {
                    "Source unavailable. Check capture access or choose another source."
                } else if selected.is_some() {
                    "Starting preview…"
                } else {
                    "Choose a screen or window to preview it here."
                };
                el.role(gpui::Role::Status)
                    .aria_label(message)
                    .when(unavailable, |el| {
                        el.debug_selector(|| "share-unavailable".into())
                    })
                    .child(
                        div()
                            .w_full()
                            .px(space::SM)
                            .text_center()
                            .type_role(Role::Caption)
                            .text_color(if unavailable {
                                colors.danger
                            } else {
                                colors.secondary
                            })
                            .child(message),
                    )
            });
        let suggestion = suggested.filter(|_| allowed.screen_audio && sound == ShareSound::Off);
        let audio_row = h_flex()
            .gap(space::SM)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(allowed.screen_audio, |row| row.child(audio))
                    .when(!allowed.screen_audio, |row| {
                        row.child(
                            widgets::button("share-audio-off")
                                .outline()
                                .w_full()
                                .label("No audio")
                                .map(widgets::disable),
                        )
                    }),
            )
            .when_some(suggestion, |row, ix| {
                let heard = heard.clone();
                let app = choices[ix].1.trim_start_matches("App: ");
                let action = format!("Include {app} audio");
                row.child(
                    widgets::button("share-suggested")
                        .debug_selector(|| "share-suggested".into())
                        .outline()
                        .max_w(gpui::relative(0.63))
                        .icon(IconName::Volume2)
                        .accessibility_label(action.clone())
                        .tooltip(action.clone())
                        .child(div().min_w_0().truncate().child(action))
                        .on_click(move |_, window, _| {
                            heard.set(ix);
                            window.refresh();
                        }),
                )
            });
        let actions = h_flex()
            .justify_end()
            .gap(space::SM)
            .flex_wrap()
            .child(
                widgets::button("share-cancel")
                    .debug_selector(|| "share-cancel".into())
                    .ghost()
                    .label("Cancel")
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            )
            .child(start);
        let footer = div()
            .flex()
            .key_context("SharePicker")
            .gap(space::SM)
            .when(narrow, |el| el.flex_col())
            .when(!narrow, |el| el.items_center())
            .child(
                v_flex()
                    .min_w_0()
                    .when(!narrow, |el| el.flex_1())
                    .when_some(source, |row, s| {
                        let name = format!("{}: {}", source_kind(s.source), s.name);
                        row.child(
                            div()
                                .id("share-selection")
                                .type_role(Role::Navigation)
                                .text_color(colors.heading)
                                .line_clamp(if compact { 1 } else { 2 })
                                .text_ellipsis()
                                .child(name.clone())
                                .tooltip(move |window, cx| {
                                    Tooltip::new(name.clone())
                                        .max_w(tooltip_width)
                                        .build(window, cx)
                                }),
                        )
                    })
                    .child(
                        div()
                            .id("share-summary")
                            .type_role(Role::Caption)
                            .text_color(colors.secondary)
                            .truncate()
                            .child(summary.clone())
                            .tooltip(move |window, cx| {
                                Tooltip::new(summary.clone())
                                    .max_w(tooltip_width)
                                    .build(window, cx)
                            }),
                    ),
            )
            .child(actions);
        dialog
            .title(if call_id.2.is_some() {
                "Switch source"
            } else {
                "Share your screen"
            })
            .on_ok(|_, _, _| false)
            .w(crate::ui_px(684., cx))
            .footer(footer)
            .child(
                v_flex()
                    .key_context("SharePicker")
                    .flex_none()
                    .gap(if compact { space::SM } else { space::MD })
                    .child(
                        div()
                            .type_role(Role::Section)
                            .text_color(if allowed.screen {
                                colors.heading
                            } else {
                                colors.danger
                            })
                            .child(if sharing_display {
                                "Your picture is frozen while you choose. Audio continues."
                            } else if allowed.screen {
                                "Choose a source · Only you can see the preview"
                            } else {
                                "Screen sharing is unavailable in this call."
                            }),
                    )
                    .child(
                        h_flex()
                            .h(height)
                            .gap(space::MD)
                            .child(
                                v_flex()
                                    .id("share-sources")
                                    .role(gpui::Role::ListBox)
                                    .aria_label("Screens and windows")
                                    .gap(space::XS)
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .overflow_y_scrollbar()
                                    .children(rows),
                            )
                            .child(preview),
                    )
                    .when(call_id.2.is_none(), |el| el.child(presets))
                    .child(
                        v_flex()
                            .gap(space::XS)
                            .when(!compact, |row| {
                                row.child(
                                    div()
                                        .type_role(Role::Section)
                                        .text_color(colors.heading)
                                        .child("What people hear"),
                                )
                            })
                            .child(audio_row)
                            .child(
                                div()
                                    .type_role(Role::Caption)
                                    .text_color(colors.secondary)
                                    .child(detail),
                            ),
                    ),
            )
    });
    observer.update(cx, |_, cx| {
        cx.observe_in(&owner, window, move |picker, voice, window, cx| {
            if voice.read(cx).picker_call() != Some(call_id) {
                picker.clear(cx);
                window.close_dialog_by_id(dialog, cx);
            }
        })
        .detach();
    });
}

/// A watched video or local preview, drawn at its own aspect ratio.
#[derive(Default)]
pub struct Stage {
    pub frame: Option<Frame>,
    pub fps: f64,
    pub watching: bool,
    /// Whether the frame rate shows over the video.
    pub show_fps: bool,
    pub(crate) detached: bool,
    zoom: Option<zoom::Zoom>,
    /// The image drawn last, dropped from the sprite atlas once a newer frame
    /// replaces it on screen. Frames are images outside macOS.
    #[cfg(not(target_os = "macos"))]
    drawn: Option<Frame>,
}

impl Stage {
    fn same_frame(&self, frame: &Option<Frame>) -> bool {
        match (&self.frame, frame) {
            (Some(old), Some(new)) => std::ptr::eq(&*old.0, &*new.0),
            (None, None) => true,
            _ => false,
        }
    }

    fn set_frame(&mut self, frame: Option<Frame>, cx: &mut Context<Self>) {
        // The last image won't get another render when the panel disappears.
        #[cfg(not(target_os = "macos"))]
        if frame.is_none()
            && let Some(drawn) = self.drawn.take()
        {
            cx.drop_image(drawn.0, None);
        }
        self.frame = frame;
        cx.notify();
    }
}

impl Render for Stage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(not(target_os = "macos"))]
        {
            let current = self.frame.as_ref().map(|f| f.0.id);
            if let Some(drawn) = self.drawn.take()
                && Some(drawn.0.id) != current
            {
                cx.drop_image(drawn.0, Some(window));
            }
            self.drawn = self.frame.clone();
        }
        let colors = palette(cx);
        let content = match &self.frame {
            Some(frame) if let Some(zoom) = &self.zoom => {
                zoom.render(frame, window, cx).into_any_element()
            }
            #[cfg(target_os = "macos")]
            Some(frame) => gpui::surface(frame.0.clone())
                .size_full()
                .into_any_element(),
            #[cfg(not(target_os = "macos"))]
            Some(frame) => gpui::img(frame.0.clone()).size_full().into_any_element(),
            None if self.watching => v_flex()
                .m_auto()
                .items_center()
                .gap(space::SM)
                .text_color(colors.body)
                .child(IconName::Monitor)
                .child(div().type_role(Role::Title).child("Waiting for video…"))
                .into_any_element(),
            None => div()
                .m_auto()
                .type_role(Role::Label)
                .text_color(colors.secondary)
                .child("Nothing to watch")
                .into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .bg(colors.media_backdrop)
            .child(content)
            .when(self.show_fps, |el| {
                el.child(
                    div()
                        .absolute()
                        .top(space::SM)
                        .right(space::SM)
                        .px(space::SM)
                        .rounded(radius::SM)
                        .bg(colors.media_backdrop.opacity(0.7))
                        .type_role(Role::Timestamp)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(colors.media_ink)
                        .child(format!("{:.0} fps", self.fps)),
                )
            })
            .relative()
    }
}
