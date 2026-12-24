//! A synthetic voice participant: joins a Ripcord voice channel's LiveKit
//! room with the `livekit` SDK, publishes a generated microphone tone and
//! screen share, and decodes every track it subscribes to, so a test can tell
//! that media flowed rather than only that a subscription exists.
//!
//! It carries the two client fixes the LiveKit spike found against
//! livekit-server 1.14.0 (`spikes/livekit/RESULTS.md`): dual peer
//! connections, since a single one fails on hosts with several interfaces,
//! and unpublishing a source on `ParticipantPermissionChanged` once the
//! server revokes it, so a later reconnect does not republish it.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use futures_util::StreamExt;
use livekit::{
    options::{TrackPublishOptions, VideoCodec, VideoEncoding},
    prelude::*,
    webrtc::{
        audio_source::native::NativeAudioSource,
        audio_stream::native::NativeAudioStream,
        prelude::{
            AudioFrame, AudioSourceOptions, I420Buffer, RtcAudioSource, RtcVideoSource, VideoFrame,
            VideoResolution, VideoRotation,
        },
        video_source::native::NativeVideoSource,
        video_stream::native::NativeVideoStream,
    },
};
use ripcord_client::{Connection, protocol::voice::VoiceJoinOutput};
use tokio::sync::watch;

/// Ripcord's screen-share ceiling for 1080p30.
const SCREEN_MAX_BITRATE: u64 = 8_500_000;
const CAMERA_MAX_BITRATE: u64 = 2_500_000;
const FPS: u64 = 30;

/// What a peer publishes once it joins.
#[derive(Debug, Clone, Copy)]
pub struct Media {
    /// A sine tone at this pitch, in Hz.
    pub mic: Option<f64>,
    /// A generated screen share at this size.
    pub screen: Option<(u32, u32)>,
    /// A generated camera at this size.
    pub camera: Option<(u32, u32)>,
    /// The video tracks' codec. H.264 encodes in VideoToolbox on macOS, as
    /// the desktop app does; VP8 encodes in software.
    pub codec: VideoCodec,
    /// Publish video in simulcast layers. Off, as the clients publish it:
    /// livekit-server 1.14.0 keeps every unpublished simulcast layer's
    /// receive buffer until the publisher leaves, so each stop and start of
    /// a simulcast track costs about 1.4 MB.
    pub simulcast: bool,
}

impl Default for Media {
    /// Publishes nothing; H.264 without simulcast once video is set.
    fn default() -> Media {
        Media {
            mic: None,
            screen: None,
            camera: None,
            codec: VideoCodec::H264,
            simulcast: false,
        }
    }
}

/// What one subscriber decoded during the latest subscription to a source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Received {
    pub sid: Option<TrackSid>,
    /// A reconnect can subscribe to the same publication again.
    pub subscription: u64,
    pub frames: u64,
    /// LiveKit sends tiny blank video frames to flush the decoder on close.
    blank_frames: u64,
    pub width: u32,
    pub height: u32,
    /// The loudest audio sample so far.
    pub peak: i16,
    /// Audio frames with a peak above 1000 in this subscription.
    pub loud: u64,
    /// The track is currently subscribed.
    pub live: bool,
}

impl Received {
    fn record(&mut self, width: u32, height: u32, peak: i16) {
        if !self.live {
            return;
        }
        self.frames += 1;
        if (width, height) == (2, 2) {
            self.blank_frames += 1;
        }
        self.width = width;
        self.height = height;
        self.peak = self.peak.max(peak);
        self.loud += u64::from(peak > 1000);
    }

    /// Frames decoded on this subscription since `start`, excluding flush frames.
    pub fn frames_since(&self, start: &Self) -> u64 {
        let frames = self.frames - self.blank_frames;
        if self.subscription == start.subscription {
            frames - (start.frames - start.blank_frames)
        } else {
            frames
        }
    }

    pub fn loud_since(&self, start: &Self) -> u64 {
        if self.subscription == start.subscription {
            self.loud - start.loud
        } else {
            self.loud
        }
    }
}

/// A native stream may keep delivering frames when WebRTC reuses its
/// receiver. Give each task its own counters even while cancellation races
/// with the last frame of a previous subscription.
struct Reader {
    received: Arc<Mutex<Received>>,
    task: tokio::task::JoinHandle<()>,
}

impl Reader {
    fn snapshot(&self) -> Received {
        self.received.lock().unwrap().clone()
    }

    fn unsubscribe(&self, sid: &TrackSid) {
        let mut received = self.received.lock().unwrap();
        if received.sid.as_ref() == Some(sid) {
            received.live = false;
            self.task.abort();
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A publisher's user id and the source of their track, as LiveKit numbers
/// it (`TrackSource` is not hashable).
type Key = (i64, i32);

fn code(source: TrackSource) -> i32 {
    match source {
        TrackSource::Unknown => 0,
        TrackSource::Camera => 1,
        TrackSource::Microphone => 2,
        TrackSource::Screenshare => 3,
        TrackSource::ScreenshareAudio => 4,
    }
}

fn source_of(code: i32) -> TrackSource {
    match code {
        1 => TrackSource::Camera,
        2 => TrackSource::Microphone,
        3 => TrackSource::Screenshare,
        4 => TrackSource::ScreenshareAudio,
        _ => TrackSource::Unknown,
    }
}

#[derive(Default)]
struct Shared {
    readers: Mutex<HashMap<Key, Reader>>,
    log: Mutex<Vec<String>>,
    /// Keep a revoked source's publication instead of unpublishing it, as a
    /// misbehaving client would, so a test can check the server alone.
    keep_revoked: AtomicBool,
}

/// Runs `f` in an autorelease pool. libwebrtc's Objective-C bridge on macOS
/// autoreleases per frame and tokio's threads have no pool, so without one
/// every frame leaks an IOSurface, charged to VTEncoderXPCService or
/// VTDecoderXPCService rather than to this process.
#[cfg(target_os = "macos")]
fn pool<R>(f: impl FnOnce() -> R) -> R {
    objc2::rc::autoreleasepool(|_| f())
}

#[cfg(not(target_os = "macos"))]
fn pool<R>(f: impl FnOnce() -> R) -> R {
    f()
}

pub struct Peer {
    pub user_id: i64,
    room: Arc<Room>,
    shared: Arc<Shared>,
    listener: tokio::task::JoinHandle<()>,
    /// Mute between uses, but after unpublish make a fresh track on the
    /// same generator. Reusing the track makes WebRTC rewrite its ID in
    /// SDP. With two pending videos LiveKit can then attach both to one SID
    /// and reject the second as a duplicate layer.
    screen: Option<NativeVideoSource>,
    camera: Option<NativeVideoSource>,
    /// Set while the screen or camera is muted: its generator stops making
    /// frames, as a client stops capture.
    screen_paused: Arc<AtomicBool>,
    camera_paused: Arc<AtomicBool>,
    codec: VideoCodec,
    simulcast: AtomicBool,
    /// The disconnect reason once LiveKit ends the session.
    disconnected: watch::Receiver<Option<String>>,
    stop: Arc<AtomicBool>,
}

/// The LiveKit identity's user id.
pub fn user_id_of(identity: &str) -> Option<i64> {
    identity.strip_prefix("user-")?.parse().ok()
}

/// The LiveKit URL for a Ripcord server's HTTP origin: the same origin, since
/// the server proxies signalling at `/rtc`.
pub fn livekit_url(base_url: &str) -> String {
    base_url
        .replacen("https://", "wss://", 1)
        .replacen("http://", "ws://", 1)
}

impl Peer {
    /// Calls `voice.join` on `conn` and joins the room with `media`.
    pub async fn join(
        conn: &Connection,
        base_url: &str,
        channel_id: i64,
        media: Media,
    ) -> Result<(Peer, VoiceJoinOutput)> {
        use ripcord_client::protocol::voice::{VoiceJoin, VoiceJoinParams};
        let joined = conn
            .request::<VoiceJoin>(VoiceJoinParams {
                channel_id,
                ..Default::default()
            })
            .await?;
        let peer = Peer::connect(base_url, &joined, media).await?;
        Ok((peer, joined))
    }

    /// Joins the LiveKit room a `voice.join` result names and publishes
    /// `media`.
    pub async fn connect(base_url: &str, joined: &VoiceJoinOutput, media: Media) -> Result<Peer> {
        let mut options = RoomOptions::default();
        // The SDK default of one peer connection fails against 1.14.0 on a
        // host with several interfaces: offers exceed the server's
        // 256-candidate limit.
        options.single_peer_connection = false;
        let (room, events) = Room::connect(&livekit_url(base_url), &joined.token, options)
            .await
            .context("connecting to LiveKit")?;
        let stop = Arc::new(AtomicBool::new(false));
        let mic = media.mic.map(|freq| {
            let source = NativeAudioSource::new(AudioSourceOptions::default(), 48_000, 1, 1000);
            spawn_tone(source.clone(), freq, stop.clone());
            LocalAudioTrack::create_audio_track("mic", RtcAudioSource::Native(source))
        });
        let (screen_paused, camera_paused): (Arc<AtomicBool>, Arc<AtomicBool>) = Default::default();
        let video = |(width, height): (u32, u32), paused: &Arc<AtomicBool>| {
            let source = NativeVideoSource::new(VideoResolution { width, height }, true);
            spawn_video(source.clone(), width, height, stop.clone(), paused.clone());
            source
        };
        let screen = media.screen.map(|size| video(size, &screen_paused));
        let camera = media.camera.map(|size| video(size, &camera_paused));
        let (disconnected_tx, disconnected) = watch::channel(None);
        let shared = Arc::new(Shared::default());
        let listener = tokio::spawn(listen(events, shared.clone(), disconnected_tx));
        let peer = Peer {
            user_id: user_id_of(&joined.identity).context("identity")?,
            room: Arc::new(room),
            shared,
            listener,
            screen,
            camera,
            screen_paused,
            camera_paused,
            codec: media.codec,
            simulcast: AtomicBool::new(media.simulcast),
            disconnected,
            stop,
        };
        if let Some(track) = mic {
            publish_mic(&peer.room.local_participant(), track).await?;
        }
        if peer.screen.is_some() {
            peer.publish_screen().await?;
        }
        if peer.camera.is_some() {
            peer.publish_camera().await?;
        }
        Ok(peer)
    }

    pub async fn publish_screen(&self) -> Result<()> {
        let source = self.screen.clone().context("this peer has no screen")?;
        let track = LocalVideoTrack::create_video_track("screen", RtcVideoSource::Native(source));
        let options = TrackPublishOptions {
            source: TrackSource::Screenshare,
            video_codec: self.codec,
            simulcast: self.simulcast.load(Ordering::SeqCst),
            video_encoding: Some(VideoEncoding {
                max_bitrate: SCREEN_MAX_BITRATE,
                max_framerate: FPS as f64,
            }),
            ..Default::default()
        };
        publish(
            &self.room.local_participant(),
            LocalTrack::Video(track),
            options,
        )
        .await
    }

    /// A second tone from the same publisher, independent of their mic.
    pub async fn publish_screen_audio(&self, hz: f64) -> Result<()> {
        let source = NativeAudioSource::new(AudioSourceOptions::default(), 48_000, 1, 1000);
        spawn_tone(source.clone(), hz, self.stop.clone());
        let track =
            LocalAudioTrack::create_audio_track("screen-audio", RtcAudioSource::Native(source));
        publish(
            &self.room.local_participant(),
            LocalTrack::Audio(track),
            TrackPublishOptions {
                source: TrackSource::ScreenshareAudio,
                ..Default::default()
            },
        )
        .await
    }

    pub async fn publish_camera(&self) -> Result<()> {
        let source = self.camera.clone().context("this peer has no camera")?;
        let track = LocalVideoTrack::create_video_track("camera", RtcVideoSource::Native(source));
        let options = TrackPublishOptions {
            source: TrackSource::Camera,
            video_codec: self.codec,
            simulcast: self.simulcast.load(Ordering::SeqCst),
            video_encoding: Some(VideoEncoding {
                max_bitrate: CAMERA_MAX_BITRATE,
                max_framerate: FPS as f64,
            }),
            ..Default::default()
        };
        publish(
            &self.room.local_participant(),
            LocalTrack::Video(track),
            options,
        )
        .await
    }

    /// Stops publishing every track of `source`.
    pub async fn unpublish(&self, source: TrackSource) -> Result<()> {
        let local = self.room.local_participant();
        for (sid, publication) in local.track_publications() {
            if publication.source() == source {
                local.unpublish_track(&sid).await?;
            }
        }
        Ok(())
    }

    /// Whether later screen-share publishes use simulcast.
    pub fn set_simulcast(&self, on: bool) {
        self.simulcast.store(on, Ordering::SeqCst);
    }

    /// Mutes or unmutes every published track of `source`, keeping it
    /// published. Muting video also stops its generator, as a client stops
    /// capture.
    pub fn set_muted(&self, source: TrackSource, muted: bool) {
        match source {
            TrackSource::Screenshare => self.screen_paused.store(muted, Ordering::SeqCst),
            TrackSource::Camera => self.camera_paused.store(muted, Ordering::SeqCst),
            _ => {}
        }
        for publication in self.room.local_participant().track_publications().values() {
            if publication.source() == source {
                if muted {
                    publication.mute();
                } else {
                    publication.unmute();
                }
            }
        }
    }

    /// From now on, keep publications whose source the server revokes, so a
    /// test sees what the server does with a client that ignores revocation.
    pub fn keep_revoked_tracks(&self) {
        self.shared.keep_revoked.store(true, Ordering::SeqCst);
    }

    /// Wait for LiveKit's own permission update, independently of Ripcord.
    pub async fn wait_publish_permission(
        &self,
        source: TrackSource,
        allowed: bool,
        within: Duration,
    ) -> Result<()> {
        let deadline = Instant::now() + within;
        while !self.room.local_participant().permission().is_some_and(|p| {
            (p.can_publish && p.can_publish_sources.contains(&code(source))) == allowed
        }) {
            if Instant::now() >= deadline {
                bail!("LiveKit did not set {source:?} permission to {allowed} within {within:?}");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(())
    }

    pub fn published_track(&self, source: TrackSource) -> Result<LocalTrack> {
        self.room
            .local_participant()
            .track_publications()
            .into_values()
            .find(|p| p.source() == source)
            .and_then(|p| p.track())
            .with_context(|| format!("user {} has no published {source:?}", self.user_id))
    }

    /// The publication SID and the WebRTC ID sent in the publish request.
    pub fn video_ids(&self, source: TrackSource) -> Result<(TrackSid, String)> {
        let track = self.published_track(source)?;
        Ok((track.sid(), track.rtc_track().id()))
    }

    /// The sources this peer is publishing.
    pub fn publishing(&self) -> Vec<TrackSource> {
        self.room
            .local_participant()
            .track_publications()
            .values()
            .map(|p| p.source())
            .collect()
    }

    /// What this peer decoded from `publisher`'s `source` track.
    pub fn received(&self, publisher: i64, source: TrackSource) -> Received {
        self.shared
            .readers
            .lock()
            .unwrap()
            .get(&(publisher, code(source)))
            .map(Reader::snapshot)
            .unwrap_or_default()
    }

    /// The latest subscription by publisher and source.
    pub fn all_received(&self) -> Vec<(i64, TrackSource, Received)> {
        let mut all: Vec<_> = self
            .shared
            .readers
            .lock()
            .unwrap()
            .iter()
            .map(|(&(user, source), r)| (user, source, r.snapshot()))
            .collect();
        all.sort_by_key(|(user, source, _)| (*user, *source));
        all.into_iter()
            .map(|(user, source, r)| (user, source_of(source), r))
            .collect()
    }

    /// Waits until `check` accepts what this peer decoded from `publisher`'s
    /// `source`, and returns it.
    pub async fn wait_received(
        &self,
        publisher: i64,
        source: TrackSource,
        within: Duration,
        what: &str,
        mut check: impl FnMut(&Received) -> bool,
    ) -> Result<Received> {
        let deadline = Instant::now() + within;
        loop {
            let received = self.received(publisher, source);
            if check(&received) {
                return Ok(received);
            }
            if Instant::now() > deadline {
                let remote: Vec<_> = self
                    .room
                    .remote_participants()
                    .into_values()
                    .filter(|p| user_id_of(p.identity().as_str()) == Some(publisher))
                    .flat_map(|p| p.track_publications().into_values())
                    .filter(|p| p.source() == source)
                    .map(|p| {
                        format!(
                            "{} desired={} subscribed={} muted={}",
                            p.sid(),
                            p.is_desired(),
                            p.is_subscribed(),
                            p.is_muted()
                        )
                    })
                    .collect();
                let log = self.shared.log.lock().unwrap();
                bail!(
                    "user {} waited {within:?} for {what} from user {publisher}'s {source:?}; has {received:?}; remote publications {remote:?}; recent events {:?}",
                    self.user_id,
                    &log[log.len().saturating_sub(8)..]
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Waits for `count` more frames than now from `publisher`'s `source`.
    pub async fn wait_more_frames(
        &self,
        publisher: i64,
        source: TrackSource,
        count: u64,
        within: Duration,
    ) -> Result<Received> {
        let start = self.received(publisher, source);
        self.wait_received(
            publisher,
            source,
            within,
            &format!("{count} more frames"),
            |r| r.live && r.frames_since(&start) >= count,
        )
        .await
    }

    /// The disconnect reason once LiveKit ended the session.
    pub fn disconnected(&self) -> Option<String> {
        self.disconnected.borrow().clone()
    }

    pub async fn wait_disconnected(&self, within: Duration) -> Result<String> {
        let mut rx = self.disconnected.clone();
        tokio::time::timeout(within, rx.wait_for(Option::is_some))
            .await
            .map_err(|_| anyhow!("user {} still in LiveKit after {within:?}", self.user_id))??
            .clone()
            .context("disconnected")
    }

    /// Notable room events, oldest first.
    pub fn log(&self) -> Vec<String> {
        self.shared.log.lock().unwrap().clone()
    }

    pub async fn close(self) {
        self.stop.store(true, Ordering::SeqCst);
        self.room.close().await.ok();
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.listener.abort();
    }
}

async fn publish(
    local: &LocalParticipant,
    track: LocalTrack,
    options: TrackPublishOptions,
) -> Result<()> {
    let source = options.source;
    tokio::time::timeout(Duration::from_secs(10), local.publish_track(track, options))
        .await
        .map_err(|_| anyhow!("publishing {source:?} timed out"))??;
    Ok(())
}

async fn publish_mic(local: &LocalParticipant, track: LocalAudioTrack) -> Result<()> {
    let options = TrackPublishOptions {
        source: TrackSource::Microphone,
        ..Default::default()
    };
    publish(local, LocalTrack::Audio(track), options).await
}

async fn listen(
    mut events: tokio::sync::mpsc::UnboundedReceiver<RoomEvent>,
    shared: Arc<Shared>,
    disconnected: watch::Sender<Option<String>>,
) {
    let note = |line: String| shared.log.lock().unwrap().push(line);
    let mut subscription = 0;
    let mut mic = None;
    let reason = loop {
        let Some(event) = events.recv().await else {
            break "event stream ended".into();
        };
        match event {
            RoomEvent::LocalTrackPublished {
                participant,
                track: LocalTrack::Audio(track),
                ..
            } if track.source() == TrackSource::Microphone => {
                mic = Some((participant, track));
            }
            RoomEvent::LocalTrackUnpublished { publication, .. }
                if publication.source() == TrackSource::Microphone
                    && !publication.was_unpublished_for_republish() =>
            {
                mic = None;
            }
            RoomEvent::LocalTrackRepublished {
                previous_sid,
                publication,
                ..
            } => {
                note(format!(
                    "republished {:?} {previous_sid} -> {}",
                    publication.source(),
                    publication.sid()
                ));
            }
            RoomEvent::TrackPublished { publication, .. } => {
                note(format!(
                    "remote published {:?} {}",
                    publication.source(),
                    publication.sid()
                ));
            }
            RoomEvent::TrackSubscriptionFailed {
                track_sid, error, ..
            } => {
                note(format!("subscription failed {track_sid}: {error:?}"));
            }
            RoomEvent::TrackSubscribed {
                track,
                publication,
                participant,
            } => {
                let Some(publisher) = user_id_of(participant.identity().as_str()) else {
                    continue;
                };
                let key = (publisher, code(publication.source()));
                note(format!("subscribed {key:?} {}", publication.sid()));
                subscription += 1;
                let reader = spawn_reader(track, subscription);
                shared.readers.lock().unwrap().insert(key, reader);
            }
            RoomEvent::TrackUnsubscribed {
                publication,
                participant,
                ..
            } => {
                if let Some(publisher) = user_id_of(participant.identity().as_str()) {
                    let key = (publisher, code(publication.source()));
                    if let Some(reader) = shared.readers.lock().unwrap().get(&key) {
                        reader.unsubscribe(&publication.sid());
                    }
                    note(format!("unsubscribed {key:?}"));
                }
            }
            RoomEvent::ParticipantPermissionChanged {
                participant: Participant::Local(local),
                permission,
            } => {
                // LiveKit stops forwarding a revoked source but the SDK keeps
                // the publication and republishes it on its next full
                // reconnect, so drop it here.
                if shared.keep_revoked.load(Ordering::SeqCst) {
                    note("kept revoked tracks".into());
                    continue;
                }
                let allowed = permission
                    .map(|p| p.can_publish_sources)
                    .unwrap_or_default();
                for (sid, publication) in local.track_publications() {
                    let source = publication.source();
                    if !allowed.contains(&code(source)) {
                        local.unpublish_track(&sid).await.ok();
                        note(format!("unpublished revoked {source:?}"));
                    }
                }
            }
            RoomEvent::Reconnecting => note("reconnecting".into()),
            RoomEvent::Reconnected => {
                note("reconnected".into());
                // LiveKit 0.13 emits Reconnected even when automatic republish
                // lost a track. As on desktop, restore only a missing, still
                // permitted mic, without disturbing a successful republish.
                if let Some((local, track)) = &mic
                    && local.permission().is_some_and(|p| {
                        p.can_publish
                            && p.can_publish_sources
                                .contains(&code(TrackSource::Microphone))
                    })
                    && !local
                        .track_publications()
                        .values()
                        .any(|p| p.source() == TrackSource::Microphone)
                {
                    let fresh = LocalAudioTrack::create_audio_track("mic", track.rtc_source());
                    if track.is_muted() {
                        fresh.mute();
                    }
                    let result = publish_mic(local, fresh).await;
                    let line = format!(
                        "{} restoring missing microphone {}: {result:?}",
                        local.identity(),
                        track.sid()
                    );
                    eprintln!("{line}");
                    note(line);
                }
            }
            RoomEvent::Disconnected { reason } => {
                note(format!("disconnected: {reason:?}"));
                break format!("{reason:?}");
            }
            _ => {}
        }
    };
    shared.readers.lock().unwrap().clear();
    disconnected.send_replace(Some(reason));
}

fn spawn_reader(track: RemoteTrack, subscription: u64) -> Reader {
    let received = Arc::new(Mutex::new(Received {
        sid: Some(track.sid()),
        subscription,
        live: true,
        ..Default::default()
    }));
    let counters = received.clone();
    let task = tokio::spawn(async move {
        let record = |width: u32, height: u32, peak: i16| {
            counters.lock().unwrap().record(width, height, peak);
        };
        match track {
            RemoteTrack::Video(track) => {
                let mut stream = NativeVideoStream::new(track.rtc_track());
                while let Some(frame) = stream.next().await {
                    pool(|| record(frame.buffer.width(), frame.buffer.height(), 0));
                }
            }
            RemoteTrack::Audio(track) => {
                let mut stream = NativeAudioStream::new(track.rtc_track(), 48_000, 1);
                while let Some(frame) = stream.next().await {
                    let peak = pool(|| {
                        frame
                            .data
                            .iter()
                            .map(|s| s.saturating_abs())
                            .max()
                            .unwrap_or(0)
                    });
                    record(0, 0, peak);
                }
            }
        }
    });
    Reader { received, task }
}

/// Feeds a 48 kHz mono sine wave in 10 ms frames; the source paces the loop.
fn spawn_tone(source: NativeAudioSource, freq: f64, stop: Arc<AtomicBool>) {
    tokio::spawn(async move {
        let mut phase = 0u64;
        while !stop.load(Ordering::SeqCst) {
            let samples: Vec<i16> = (0..480)
                .map(|_| {
                    phase += 1;
                    (0.3 * 32767.0 * (std::f64::consts::TAU * freq * phase as f64 / 48_000.0).sin())
                        as i16
                })
                .collect();
            let frame = AudioFrame {
                data: samples.into(),
                sample_rate: 48_000,
                num_channels: 1,
                samples_per_channel: 480,
            };
            if source.capture_frame(&frame).await.is_err() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    });
}

/// Generates a "desktop": a static fine pattern with a moving block of noise,
/// so the encoder has work on every frame. Makes no frames while `paused`.
fn spawn_video(
    source: NativeVideoSource,
    width: u32,
    height: u32,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let (w, h) = (width as usize, height as usize);
        let (noise_w, noise_h) = (w / 10, h / 10);
        let base: Vec<u8> = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                (40 + ((x / 6 + y / 12) % 2) * 120 + (x * 60 / w)) as u8
            })
            .collect();
        let mut rng = 0x9e37_79b9u32 ^ width;
        let mut frame_no = 0usize;
        let period = Duration::from_micros(1_000_000 / FPS);
        let mut next = Instant::now();
        while !stop.load(Ordering::SeqCst) {
            if paused.load(Ordering::SeqCst) {
                std::thread::sleep(period);
                next = Instant::now();
                continue;
            }
            let mut buffer = I420Buffer::new(width, height);
            let (y, u, v) = buffer.data_mut();
            y[..w * h].copy_from_slice(&base);
            u.fill(128);
            v.fill(128);
            // Solid corner targets right up to the edges make cropping and
            // mirroring visible even in a small preview. BT.601 limited range.
            let side = w.min(h) / 20;
            for (x, y0, luma, cb, cr) in [
                (0, 0, 82, 90, 240),                        // red
                (w / 2 - side, 0, 145, 54, 34),             // green
                (0, h / 2 - side, 41, 240, 110),            // blue
                (w / 2 - side, h / 2 - side, 210, 16, 146), // yellow
            ] {
                for row in y0..y0 + side {
                    let start = row * w.div_ceil(2) + x;
                    u[start..start + side].fill(cb);
                    v[start..start + side].fill(cr);
                    for line in [row * 2, row * 2 + 1] {
                        let start = line * w + x * 2;
                        y[start..start + side * 2].fill(luma);
                    }
                }
            }
            let left = (frame_no * 8) % (w - noise_w);
            let top = (h - noise_h) / 2;
            for row in top..top + noise_h {
                for byte in &mut y[row * w + left..row * w + left + noise_w] {
                    rng ^= rng << 13;
                    rng ^= rng >> 17;
                    rng ^= rng << 5;
                    *byte = rng as u8;
                }
            }
            pool(|| source.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, buffer)));
            frame_no += 1;
            next += period;
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_the_current_unsubscribe_stops_the_reader() {
        let sid: TrackSid = "TR_current".to_string().try_into().unwrap();
        let mut reader = Reader {
            received: Arc::new(Mutex::new(Received {
                sid: Some(sid.clone()),
                live: true,
                ..Default::default()
            })),
            task: tokio::spawn(std::future::pending()),
        };
        reader.unsubscribe(&"TR_old".to_string().try_into().unwrap());
        reader.received.lock().unwrap().record(640, 360, 0);
        assert!(reader.snapshot().live);
        assert_eq!(reader.snapshot().frames, 1);

        reader.unsubscribe(&sid);
        reader.received.lock().unwrap().record(2, 2, 0);
        assert!(!reader.snapshot().live);
        assert_eq!(reader.snapshot().frames, 1);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), &mut reader.task)
                .await
                .unwrap()
                .unwrap_err()
                .is_cancelled()
        );
    }

    #[test]
    fn loud_counts_new_audio_above_the_threshold_not_the_running_peak() {
        let mut r = Received {
            live: true,
            subscription: 1,
            ..Default::default()
        };
        r.record(0, 0, 7000);
        let start = r.clone();
        for peak in [0, 1000, 1001] {
            r.record(0, 0, peak);
        }
        assert_eq!(r.frames, 4);
        assert_eq!(r.peak, 7000);
        assert_eq!(r.loud, 2);
        assert_eq!(r.loud_since(&start), 1);
        let mut next = Received {
            live: true,
            subscription: 2,
            ..Default::default()
        };
        next.record(0, 0, 0);
        assert_eq!(next.loud_since(&r), 0);
        next.record(0, 0, 7000);
        assert_eq!(next.loud_since(&r), 1);
    }

    #[test]
    fn fresh_frames_restart_at_zero_on_resubscribe_and_exclude_flush_frames() {
        let mut r = Received {
            live: true,
            subscription: 1,
            frames: 100,
            ..Default::default()
        };
        let start = r.clone();
        r.record(2, 2, 0);
        assert_eq!(r.frames_since(&start), 0);
        r.record(320, 240, 0);
        assert_eq!(r.frames_since(&start), 1);

        let mut next = Received {
            live: true,
            subscription: 2,
            ..Default::default()
        };
        assert_eq!(next.frames_since(&start), 0);
        next.record(320, 240, 0);
        assert_eq!(next.frames_since(&start), 1);
    }
}
