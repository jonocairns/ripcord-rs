//! Voice and video: one LiveKit session for the voice channel the user is in.
//!
//! [`Session::connect`] joins the room with a token from `voice.join` and
//! runs a worker on the tokio runtime that owns the room, the audio devices,
//! and the published tracks. The UI sends [`Cmd`]s and reads a [`Snapshot`],
//! waking on [`Session::subscribe`].
//!
//! The rules come from docs/spike-desktop-media.md:
//! - Dual peer connections: the SDK's single one can exceed livekit-server's
//!   256 ICE candidate limit.
//! - Each video track (screen and camera) is published once per session
//!   without simulcast. Stopping mutes it and stops capture; switching the
//!   window or camera feeds the same source. It is unpublished only when the
//!   server revokes its source or the preset changes, since the SDK cannot
//!   change encodings in place and leaks a transceiver per unpublish.
//! - Fixed presets hold frame rate and resolution
//!   (`MaintainFramerateAndResolution`), and ceilings follow v2.8's tables.
//! - Every per-frame CVPixelBuffer call runs in an autorelease pool.
//! - Enable only selected videos and their matching share audio.
//!
//! Capture runs on macOS and Windows. On macOS a watched video is drawn
//! with GPUI's `surface`; elsewhere each frame
//! is converted to BGRA and drawn as an image. See
//! docs/c4-desktop-packaging.md for what Windows and Linux still lack.

pub mod audio;
pub mod capture;
mod diagnostics;
pub mod ptt;
pub mod stats;

pub(crate) use diagnostics::RetryableConnect;
use diagnostics::{Probe, result};
use ripcord_client::diagnostics::{Action, Reason, Stage};

#[cfg(target_os = "macos")]
use std::ptr::NonNull;
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context as _, Result};
use futures_util::StreamExt;
use livekit::{
    options::{
        AudioEncoding, DegradationPreference, TrackPublishOptions, VideoCodec, VideoEncoding,
    },
    prelude::*,
    webrtc::{
        audio_source::{AudioSourceOptions, RtcAudioSource, native::NativeAudioSource},
        stats::RtcStats,
        video_frame::VideoBuffer,
        video_source::{RtcVideoSource, VideoResolution, native::NativeVideoSource},
        video_stream::native::NativeVideoStream,
    },
};
#[cfg(target_os = "macos")]
use objc2::rc::autoreleasepool;
#[cfg(target_os = "macos")]
use objc2_core_foundation::CFRetained;
#[cfg(target_os = "macos")]
use objc2_core_video::CVPixelBuffer;
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet},
};

use audio::{Audio, Devices, PcmSender};
use capture::{Capture, Sink};

/// A fixed capture size and rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preset {
    pub name: &'static str,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

pub const P720_30: Preset = Preset {
    name: "720p30",
    width: 1280,
    height: 720,
    fps: 30,
};
pub const P720_60: Preset = Preset {
    name: "720p60",
    fps: 60,
    ..P720_30
};
pub const P720_120: Preset = Preset {
    name: "720p120",
    fps: 120,
    ..P720_30
};
pub const P1080_30: Preset = Preset {
    name: "1080p30",
    fps: 30,
    ..P1080_60
};
pub const P1080_60: Preset = Preset {
    name: "1080p60",
    width: 1920,
    height: 1080,
    fps: 60,
};
pub const P1080_120: Preset = Preset {
    name: "1080p120",
    fps: 120,
    ..P1080_60
};
pub const P1440_30: Preset = Preset {
    name: "1440p30",
    width: 2560,
    height: 1440,
    fps: 30,
};
pub const P1440_60: Preset = Preset {
    name: "1440p60",
    fps: 60,
    ..P1440_30
};
/// Picker order, grouped by resolution and then ascending frame rate.
pub const SCREEN_PRESETS: [Preset; 8] = [
    P720_30, P720_60, P720_120, P1080_30, P1080_60, P1080_120, P1440_30, P1440_60,
];
/// v2.8's default camera size and rate.
pub const CAMERA: Preset = P720_30;

impl Preset {
    pub fn screen(name: &str) -> Option<Self> {
        SCREEN_PRESETS.into_iter().find(|p| p.name == name)
    }
}

impl serde::Serialize for Preset {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name)
    }
}

impl<'de> serde::Deserialize<'de> for Preset {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Ok(Self::screen(&name).unwrap_or(P1080_60))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    Camera,
    Screen,
}

/// v2.8's start cap for screen shares, in kbps.
const SCREEN_START_KBPS_CAP: u32 = 4_000;

/// Rows of (max pixels, [(max fps, start kbps, max kbps)]), copied from v2.8's
/// apps/client/src/components/voice-provider/video/video-bitrate-policy.ts.
type Table = [(u32, [(u32, u32, u32); 4])];

const CAMERA_TABLE: &Table = &[
    (
        640 * 360,
        [
            (15, 600, 900),
            (30, 900, 1400),
            (60, 1400, 2200),
            (120, 2200, 3500),
        ],
    ),
    (
        1280 * 720,
        [
            (15, 900, 1600),
            (30, 1400, 2500),
            (60, 2200, 4000),
            (120, 3500, 6500),
        ],
    ),
    (
        1920 * 1080,
        [
            (15, 1400, 2600),
            (30, 2200, 4500),
            (60, 3500, 7000),
            (120, 5200, 10000),
        ],
    ),
    (
        2560 * 1440,
        [
            (15, 2200, 4500),
            (30, 3200, 7000),
            (60, 5000, 10000),
            (120, 7500, 15000),
        ],
    ),
];

const SCREEN_TABLE: &Table = &[
    (
        1280 * 720,
        [
            (15, 800, 2500),
            (30, 1500, 4000),
            (60, 2500, 7000),
            (120, 4000, 11000),
        ],
    ),
    (
        1920 * 1080,
        [
            (15, 1200, 4000),
            (30, 2800, 8500),
            (60, 4500, 14000),
            (120, 7000, 22000),
        ],
    ),
    (
        2560 * 1440,
        [
            (15, 2000, 6500),
            (30, 4500, 14000),
            (60, 7000, 24000),
            (120, 11000, 34000),
        ],
    ),
    (
        3440 * 1440,
        [
            (15, 2800, 8500),
            (30, 5500, 17000),
            (60, 8500, 26000),
            (120, 13000, 40000),
        ],
    ),
    (
        3840 * 2160,
        [
            (15, 3500, 11000),
            (30, 7000, 28000),
            (60, 9000, 35000),
            (120, 16000, 52000),
        ],
    ),
];

/// v2.8's (start, max) bitrate in kbps for H.264.
///
/// livekit 0.13 does not let the app set the start: it seeds a screen share
/// at 90% of the max (`compute_start_bitrate_kbps` in its peer_transport.rs),
/// so the 4 Mbps start cap is logged but not applied. See the spike doc.
pub fn bitrate_kbps(profile: Profile, preset: Preset) -> (u32, u32) {
    let (table, start_cap) = match profile {
        Profile::Camera => (CAMERA_TABLE, u32::MAX),
        Profile::Screen => (SCREEN_TABLE, SCREEN_START_KBPS_CAP),
    };
    let pixels = preset.width.clamp(160, 7680) * preset.height.clamp(120, 4320);
    let fps = preset.fps.clamp(5, 120);
    let (_, tiers) = table
        .iter()
        .find(|(max_pixels, _)| pixels <= *max_pixels)
        .unwrap_or(&table[table.len() - 1]);
    let (_, start, max) = tiers
        .iter()
        .find(|(max_fps, _, _)| fps <= *max_fps)
        .unwrap_or(&tiers[3]);
    (*start.min(&start_cap), *max)
}

/// The picture in a screen share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareSource {
    Display(u32),
    Window(u32),
    /// A generated test pattern, for tests and machines without capture.
    Synthetic,
}

/// App tokens belong to one picker listing. Neither names nor process IDs
/// are sufficient to identify a previously selected running application.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareSound {
    Off,
    System,
    App(u32),
}

/// The sources the server lets this session publish.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Allowed {
    pub mic: bool,
    pub screen: bool,
    pub screen_audio: bool,
    pub camera: bool,
}

impl Allowed {
    pub const ALL: Allowed = Allowed {
        mic: true,
        screen: true,
        screen_audio: true,
        camera: true,
    };
}

/// A video frame for GPUI's `surface` element.
#[cfg(target_os = "macos")]
#[derive(Clone)]
pub struct Frame(pub CFRetained<CVPixelBuffer>);
// SAFETY: a CVPixelBuffer is a reference-counted CoreFoundation object that
// is safe to pass between threads; decoded ones are never written again.
#[cfg(target_os = "macos")]
unsafe impl Send for Frame {}

/// A video frame as a BGRA image. Each one takes a slot in the
/// window's sprite atlas until [`crate::voice::Stage`] drops it.
#[cfg(not(target_os = "macos"))]
#[derive(Clone)]
pub struct Frame(pub Arc<gpui::RenderImage>);

impl Frame {
    /// Keep the native macOS surface unless we need a private copy to flip.
    fn thumbnail(buffer: &dyn VideoBuffer, mirror: bool, max_width: u32) -> Option<Frame> {
        if !mirror && (cfg!(target_os = "macos") || buffer.width() <= max_width) {
            return Self::new(buffer);
        }
        let mut preview = buffer.to_i420();
        if buffer.width() > max_width {
            let height = (buffer.height() * max_width / buffer.width()).max(1);
            preview = preview.scale(max_width as i32, height as i32);
        }
        if mirror {
            // Reverse the visible samples of each row, excluding stride padding.
            let width = preview.width() as usize;
            let chroma = preview.chroma_width() as usize;
            let (sy, su, sv) = preview.strides();
            let (y, u, v) = preview.data_mut();
            for (plane, stride, samples) in [(y, sy, width), (u, su, chroma), (v, sv, chroma)] {
                for row in plane.chunks_exact_mut(stride as usize) {
                    row[..samples].reverse();
                }
            }
        }
        Self::new(&preview)
    }

    /// VideoToolbox decodes straight into a CVPixelBuffer. After a reconnect
    /// the negotiated codec can change to VP8 and deliver software frames.
    #[cfg(target_os = "macos")]
    fn new(buffer: &dyn VideoBuffer) -> Option<Frame> {
        // get_cv_pixel_buffer goes through libwebrtc's Objective-C bridge,
        // which autoreleases; without a pool on this thread every decoded
        // frame leaks as an IOSurface charged to VTDecoderXPCService.
        autoreleasepool(|_| {
            buffer
                .as_native()
                .map(|b| b.get_cv_pixel_buffer())
                .and_then(|p| NonNull::new(p as *mut CVPixelBuffer))
                // SAFETY: a valid CVPixelBuffer owned by the frame; retain
                // takes our own reference.
                .map(|ptr| Frame(unsafe { CFRetained::retain(ptr) }))
                .or_else(|| Self::software(buffer))
        })
    }

    /// GPUI's Metal surface requires full-range NV12 backed by an IOSurface.
    #[cfg(target_os = "macos")]
    fn software(buffer: &dyn VideoBuffer) -> Option<Frame> {
        use livekit::webrtc::native::yuv_helper::i420_to_nv12;
        use objc2_core_foundation::{CFDictionary, CFType};
        use objc2_core_video::*;

        let (width, height) = (buffer.width(), buffer.height());
        let i420 = buffer.to_i420();
        let (y, u, v) = i420.data();
        let (sy, su, sv) = i420.strides();
        // SAFETY: CoreVideo creates a retained, exclusively owned buffer.
        // The two disjoint planes are writable only while locked, with their
        // respective strides and heights supplied by CoreVideo.
        unsafe {
            let attributes = CFDictionary::from_slices(
                &[kCVPixelBufferIOSurfacePropertiesKey],
                &[&*CFDictionary::<CFType, CFType>::empty()],
            );
            let mut raw = std::ptr::null_mut();
            if CVPixelBufferCreate(
                None,
                width as usize,
                height as usize,
                kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
                Some(attributes.as_opaque()),
                NonNull::from(&mut raw),
            ) != kCVReturnSuccess
            {
                return None;
            }
            let image = CFRetained::from_raw(NonNull::new(raw)?);
            let flags = CVPixelBufferLockFlags::empty();
            if CVPixelBufferLockBaseAddress(&image, flags) != kCVReturnSuccess {
                return None;
            }
            let plane = |i| {
                let ptr = CVPixelBufferGetBaseAddressOfPlane(&image, i).cast::<u8>();
                let stride = CVPixelBufferGetBytesPerRowOfPlane(&image, i);
                let len = stride * CVPixelBufferGetHeightOfPlane(&image, i);
                (std::slice::from_raw_parts_mut(ptr, len), stride as u32)
            };
            let (luma, sl) = plane(0);
            let (chroma, sc) = plane(1);
            i420_to_nv12(
                y,
                sy,
                u,
                su,
                v,
                sv,
                luma,
                sl,
                chroma,
                sc,
                width as i32,
                height as i32,
            );
            CVPixelBufferUnlockBaseAddress(&image, flags);
            Some(Frame(image))
        }
    }

    /// Converts a decoded buffer to BGRA, the byte order GPUI's images use.
    #[cfg(not(target_os = "macos"))]
    fn new(buffer: &dyn VideoBuffer) -> Option<Frame> {
        use livekit::webrtc::video_frame::VideoFormatType;
        let (width, height) = (buffer.width(), buffer.height());
        let mut bgra = vec![0; width as usize * height as usize * 4];
        buffer.to_argb(
            // libyuv names the 32-bit word. ARGB is BGRA in memory on LE.
            VideoFormatType::ARGB,
            &mut bgra,
            width * 4,
            width as i32,
            height as i32,
        );
        let image = image::RgbaImage::from_raw(width, height, bgra)?;
        Some(Frame(Arc::new(gpui::RenderImage::new([
            image::Frame::new(image),
        ]))))
    }
}

/// A remote screen share or camera that is published and unmuted.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteVideo {
    pub sid: TrackSid,
    pub identity: String,
    pub source: TrackSource,
}

#[derive(Default)]
pub struct WatchedVideo {
    pub frame: Option<Frame>,
    /// Decoded frames per second over the last two seconds.
    pub fps: f64,
    /// A different tile's frames must not satisfy this track's diagnostics.
    frames: watch::Sender<()>,
}

/// What the UI shows, kept current by the worker.
#[derive(Default)]
pub struct Snapshot {
    /// Identities speaking now, from LiveKit's active speakers.
    pub speaking: HashSet<String>,
    /// LiveKit defaults to Excellent before the server has sent a rating.
    pub quality: Option<ConnectionQuality>,
    pub videos: Vec<RemoteVideo>,
    /// A mute of the current publication ends a watch. An absent publication
    /// may just be waiting for LiveKit to republish it after a restart.
    pub(crate) muted_videos: HashSet<TrackSid>,
    pub watching: HashMap<TrackSid, WatchedVideo>,
    pub sharing: Option<(ShareSource, Preset)>,
    pending_shares: usize,
    /// The camera's device id while on (empty for the default camera).
    pub camera: Option<String>,
    camera_sink: std::sync::Weak<Sink>,
    screen_sink: std::sync::Weak<Sink>,
    pub allowed: Allowed,
    /// A voice key held before an interruption cannot open a new mic.
    pub(crate) mic_epoch: u64,
    pub(crate) reconnecting: bool,
    /// The last thing that went wrong, for a notification.
    pub problem: Option<String>,
    /// Set once LiveKit ends the session for good.
    pub ended: Option<livekit::DisconnectReason>,
    /// Scheduled time of the last completed capture tick, for headless tests.
    #[cfg(debug_assertions)]
    pub capture_tick: Option<std::time::Instant>,
}

impl Snapshot {
    /// Offer Stop instead of a private picker as soon as the user confirms,
    /// even while the worker is still opening a device or publishing.
    pub(crate) fn sharing_or_starting(&self) -> bool {
        self.share_pending() || self.sharing.is_some()
    }

    pub(crate) fn share_pending(&self) -> bool {
        self.pending_shares != 0
    }

    /// Latest local camera frame, independent of any remote subscription.
    pub fn preview(&self) -> Option<Frame> {
        self.camera_sink.upgrade()?.preview()
    }

    pub fn screen_preview(&self) -> Option<Frame> {
        self.screen_sink.upgrade()?.preview()
    }

    pub(crate) fn pause_display(&self) -> Option<capture::PickerPause> {
        if matches!(self.sharing, Some((ShareSource::Display(_), _))) {
            return Some(self.screen_sink.upgrade()?.pause_video());
        }
        None
    }
}

/// These end the call, not just this room. In particular, our own
/// ClientInitiated close during replacement is not a removal.
pub(crate) fn terminal_disconnect(reason: livekit::DisconnectReason) -> Option<&'static str> {
    match reason {
        livekit::DisconnectReason::ParticipantRemoved => Some("You were removed from voice."),
        livekit::DisconnectReason::DuplicateIdentity => Some("Voice moved to another device."),
        _ => None,
    }
}

pub enum Cmd {
    /// Sets the mic state, cancelling any previous temporary talk override.
    Transmit(bool),
    /// Report only committed settings, not temporary key overrides.
    CommitMute(bool),
    /// Opens a muted mic only for the uninterrupted session that saw the press.
    PushToTalk(u64),
    Deafen(bool),
    /// Starts or switches a screen share, or stops it with `None`.
    Share(Option<(ShareSource, ShareSound, Preset)>),
    /// Turns the camera on with a device id (empty for the default), or off.
    Camera(Option<String>),
    /// A settings change can switch a running camera but never turn it on.
    SwitchCamera(String),
    Watch {
        identity: String,
        source: TrackSource,
        watching: bool,
    },
    Devices(Devices),
}

enum Request {
    Control(Cmd, Option<watch::Receiver<()>>),
    SubscribeRoom(oneshot::Sender<mpsc::UnboundedReceiver<RoomEvent>>),
    SubscribeStats(watch::Sender<stats::ConnectionStats>),
    SignallingLost,
    Restore {
        url: String,
        token: String,
        allowed: Allowed,
        restored: bool,
        action: Action,
        done: oneshot::Sender<Result<()>>,
    },
    Resume,
}

#[derive(Default)]
struct LocalPreview {
    frames: watch::Sender<()>,
    mirror: AtomicBool,
    screen_hidden: AtomicBool,
}

struct Shared {
    snapshot: Mutex<Snapshot>,
    playback: Arc<Mutex<audio::Playback>>,
    /// Only the session handle writes this, so queued commands and
    /// replacement devices cannot undo a newer deafen or leave.
    deafened: Arc<AtomicBool>,
    effects: audio::Effects,
    changed: watch::Sender<()>,
    /// Wakes on each new frame of any watched video, apart from `changed`,
    /// so the UI redraws only the video.
    frames: watch::Sender<()>,
    preview: Arc<LocalPreview>,
}

impl Shared {
    fn update<T>(&self, f: impl FnOnce(&mut Snapshot) -> T) -> T {
        let out = f(&mut self.snapshot.lock().unwrap());
        self.changed.send_replace(());
        out
    }
}

/// Read the channel's (bitrate in bits/s, DTX) at publication time, including
/// after a room replacement or a late grant to speak.
pub type MicSettings = Box<dyn Fn() -> Option<(i64, bool)> + Send + Sync>;

/// The session's settings at join.
pub struct Join {
    pub allowed: Allowed,
    pub mic_settings: MicSettings,
    pub transmitting: bool,
    pub deafened: bool,
    pub devices: Devices,
    pub mix: Arc<Mutex<audio::Mix>>,
}

/// A connected voice session. Dropping it leaves the room.
pub struct Session {
    cmds: mpsc::UnboundedSender<Request>,
    stop_mic: watch::Sender<()>,
    stop_camera: watch::Sender<()>,
    stop_share: watch::Sender<()>,
    shared: Arc<Shared>,
    task: JoinHandle<()>,
    pub identity: String,
}

/// Room options for every connection; see the module docs.
fn room_options() -> RoomOptions {
    let mut options = RoomOptions::default();
    options.join_retries = 0;
    options.single_peer_connection = false;
    options.auto_subscribe = false;
    options
}

/// The LiveKit URL for a Ripcord server's origin, which proxies signalling.
pub fn livekit_url(origin: &str) -> String {
    ripcord_client::signal_origin(origin).unwrap_or_default()
}

fn check_signalling(url: &str) -> Result<()> {
    let origin = url
        .strip_prefix("ws")
        .context("Expected a WebSocket address")?;
    anyhow::ensure!(
        livekit_url(&format!("http{origin}")) == url,
        "Invalid call signalling address"
    );
    Ok(())
}

impl Session {
    /// Joins the room and opens the audio devices. Call inside the tokio
    /// runtime.
    pub async fn connect(url: &str, token: &str, join: Join) -> Result<Session> {
        Self::connect_traced(url, token, join, Action::local("voice.join")).await
    }

    pub async fn connect_traced(
        url: &str,
        token: &str,
        join: Join,
        action: Action,
    ) -> Result<Session> {
        check_signalling(url)
            .inspect_err(|_| action.stage(Stage::MediaConnect, Reason::Protocol))?;
        ripcord_client::init_tls();
        let (room, events) =
            diagnostics::connect(url, token, &action, RoomOptions::default().join_retries)
                .await
                .context("connecting to the voice server")?;
        let room = Arc::new(room);
        let identity = room.local_participant().identity().to_string();
        let shared = Arc::new(Shared {
            playback: Arc::default(),
            deafened: Arc::new(AtomicBool::new(join.deafened)),
            effects: audio::Effects::default(),
            snapshot: Mutex::new(Snapshot {
                allowed: join.allowed,
                ..Default::default()
            }),
            changed: watch::Sender::new(()),
            frames: watch::Sender::new(()),
            preview: Arc::default(),
        });
        let (ended_tx, ended_rx) = mpsc::unbounded_channel();
        let (stop_mic, mic_permit) = watch::channel(());
        let mut worker = Worker {
            hearing: Probe::new(action, None),
            stream_audio: HashMap::new(),
            viewing: HashMap::new(),
            device_retry: None,
            stats_room: watch::Sender::new(Some(room.clone())),
            room,
            audio: None,
            mix: join.mix,
            mic_settings: join.mic_settings,
            mic: None,
            screen: None,
            camera: None,
            allowed: join.allowed,
            paused: false,
            signalling_lost: false,
            transmit: join.transmitting,
            mic_permit,
            talk_epoch: None,
            deafened: join.deafened,
            devices: join.devices,
            filter_overloaded: false,
            watch: Vec::new(),
            subscribed: HashMap::new(),
            last_frames: HashMap::new(),
            lost: Arc::default(),
            audio_failed: false,
            tasks: HashMap::new(),
            ended_tx,
            shared: shared.clone(),
        };
        if let Err(error) = worker.open_audio().await {
            worker.room.close().await.ok();
            return Err(error);
        }
        worker.sync_remote(false);
        let (cmds, cmd_rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(worker.run(events, cmd_rx, ended_rx));
        Ok(Session {
            cmds,
            stop_mic,
            stop_camera: watch::Sender::new(()),
            stop_share: watch::Sender::new(()),
            shared,
            task,
            identity,
        })
    }

    pub fn send(&self, cmd: Cmd) {
        // Stop delivery immediately even when the worker is awaiting a
        // driver or a publish. Only starts requested after Stop get a new
        // subscription. Dropping the session invalidates all subscriptions.
        let stop = match cmd {
            Cmd::Transmit(_) | Cmd::Deafen(_) | Cmd::PushToTalk(_) => {
                if matches!(cmd, Cmd::Transmit(false) | Cmd::Deafen(true)) {
                    self.stop_mic.send_replace(());
                }
                if let Cmd::Deafen(on) = cmd {
                    self.shared.deafened.store(on, Ordering::Relaxed);
                }
                Some(self.stop_mic.subscribe())
            }
            Cmd::Camera(Some(_)) | Cmd::SwitchCamera(_) => Some(self.stop_camera.subscribe()),
            Cmd::Share(Some(_)) => {
                // Confirming a replacement revokes both old producers immediately,
                // even if the worker is still waiting on another device.
                self.stop_share.send_replace(());
                self.shared.snapshot.lock().unwrap().pending_shares += 1;
                Some(self.stop_share.subscribe())
            }
            Cmd::Camera(None) => {
                self.stop_camera.send_replace(());
                self.shared.preview.frames.send_replace(());
                None
            }
            Cmd::Share(None) => {
                self.stop_share.send_replace(());
                self.shared.preview.frames.send_replace(());
                None
            }
            _ => None,
        };
        let _ = self.cmds.send(Request::Control(cmd, stop));
    }

    pub(crate) fn signalling_lost(&self) {
        let _ = self.cmds.send(Request::SignallingLost);
    }

    /// Keeps the worker (including capture and watch selection) for the
    /// same call. Only the room may need replacing after a seat restore.
    pub fn restore(
        &self,
        url: String,
        token: String,
        allowed: Allowed,
        restored: bool,
        action: Action,
    ) -> oneshot::Receiver<Result<()>> {
        let (done, rx) = oneshot::channel();
        if let Err(error) = check_signalling(&url) {
            action.stage(Stage::MediaConnect, Reason::Protocol);
            let _ = done.send(Err(error));
            return rx;
        }
        let _ = self.cmds.send(Request::Restore {
            url,
            token,
            allowed,
            restored,
            action,
            done,
        });
        rx
    }

    pub(crate) fn resume(&self) {
        let _ = self.cmds.send(Request::Resume);
    }

    pub fn read<T>(&self, f: impl FnOnce(&Snapshot) -> T) -> T {
        f(&self.shared.snapshot.lock().unwrap())
    }

    pub(crate) fn effects(&self) -> audio::Effects {
        self.shared.effects.clone()
    }

    pub fn fake_playback(&self) -> audio::Playback {
        *self.shared.playback.lock().unwrap()
    }

    /// Observe the fake speakers after leave consumes the session.
    pub fn fake_playback_meter(&self) -> impl Fn() -> audio::Playback + use<> {
        let meter = self.shared.playback.clone();
        move || *meter.lock().unwrap()
    }

    /// Clears the problem the UI has shown.
    pub fn take_problem(&self) -> Option<String> {
        self.shared.snapshot.lock().unwrap().problem.take()
    }

    /// Wakes on every change to the snapshot.
    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.shared.changed.subscribe()
    }

    /// Observe SDK events independently of the worker, for this room only.
    pub fn subscribe_room(&self) -> oneshot::Receiver<mpsc::UnboundedReceiver<RoomEvent>> {
        let (tx, rx) = oneshot::channel();
        let _ = self.cmds.send(Request::SubscribeRoom(tx));
        rx
    }

    /// Sample while the popover is open. The worker starts the task on its
    /// own runtime, so the caller need not be on a Tokio thread.
    pub fn connection_stats(&self) -> watch::Receiver<stats::ConnectionStats> {
        let (tx, rx) = watch::channel(stats::ConnectionStats::default());
        let _ = self.cmds.send(Request::SubscribeStats(tx));
        rx
    }

    /// Wakes on every new frame of any watched video.
    pub fn subscribe_frames(&self) -> watch::Receiver<()> {
        self.shared.frames.subscribe()
    }

    /// Wakes when either local preview arrives or is cleared.
    pub fn subscribe_preview(&self) -> watch::Receiver<()> {
        self.shared.preview.frames.subscribe()
    }

    pub fn screen_preview_hidden(&self) -> bool {
        self.shared.preview.screen_hidden.load(Ordering::Relaxed)
    }

    pub fn set_screen_preview_hidden(&self, hidden: bool) {
        self.shared
            .preview
            .screen_hidden
            .store(hidden, Ordering::Relaxed);
        self.shared.preview.frames.send_replace(());
    }

    pub fn set_mirror_preview(&self, mirror: bool) {
        self.shared.preview.mirror.store(mirror, Ordering::Relaxed);
    }

    /// Stop delivery on the caller's thread, before scheduling teardown.
    pub fn leave(self) -> impl Future<Output = ()> {
        self.shared.deafened.store(true, Ordering::Relaxed);
        self.stop_mic.send_replace(());
        let task = self.task;
        async move {
            let _ = task.await;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Screen,
    Camera,
}

struct ShareAudio {
    track: LocalAudioTrack,
    publication: LocalTrackPublication,
    source: NativeAudioSource,
}

/// A published video track and, for a screen, its audio track.
struct Video {
    preset: Preset,
    source: NativeVideoSource,
    track: LocalVideoTrack,
    publication: LocalTrackPublication,
    audio: Option<ShareAudio>,
    capture: Option<Capture>,
}

impl Video {
    fn active(&self) -> bool {
        self.capture.as_ref().is_some_and(|c| c.sink.active())
    }

    fn mute(&self) {
        // The SDK may have detached the publication to republish it.
        self.track.mute();
        if let Some(audio) = &self.audio {
            audio.track.mute();
        }
    }

    /// Never reopen a window, display or default device by id on recovery:
    /// it may now refer to something else. Keep the running sources, but
    /// give the new connection its own tracks and WebRTC IDs.
    async fn republish(&mut self, participant: &LocalParticipant) -> Result<()> {
        self.track =
            LocalVideoTrack::create_video_track(&self.track.name(), self.track.rtc_source());
        self.track.mute();
        self.publication = participant
            .publish_track(
                LocalTrack::Video(self.track.clone()),
                self.publication.publish_options(),
            )
            .await?;
        if let Some(audio) = &mut self.audio {
            audio.track =
                LocalAudioTrack::create_audio_track(&audio.track.name(), audio.track.rtc_source());
            audio.track.mute();
            audio.publication = participant
                .publish_track(
                    LocalTrack::Audio(audio.track.clone()),
                    audio.publication.publish_options(),
                )
                .await?;
        }
        Ok(())
    }

    fn resume(&self) {
        if let Some(capture) = self.capture.as_ref().filter(|c| c.sink.active()) {
            self.publication.unmute();
            if let Some(audio) = &self.audio
                && capture.sink.audio.is_some()
            {
                audio.publication.unmute();
            }
        }
    }
}

struct Worker {
    hearing: Probe,
    stream_audio: HashMap<TrackSid, Probe>,
    viewing: HashMap<TrackSid, Probe>,
    device_retry: Option<Action>,
    room: Arc<Room>,
    stats_room: watch::Sender<Option<Arc<Room>>>,
    audio: Option<Audio>,
    mix: Arc<Mutex<audio::Mix>>,
    mic_settings: MicSettings,
    /// The mic publication and its sender, kept across device changes:
    /// each republish leaves a transceiver behind in livekit 0.13.
    mic: Option<(LocalTrackPublication, PcmSender)>,
    screen: Option<Video>,
    camera: Option<Video>,
    allowed: Allowed,
    /// Replacement tracks stay muted until Voice confirms the seat.
    paused: bool,
    /// Ripcord signalling may go away while LiveKit stays connected.
    signalling_lost: bool,
    /// What the UI wants: sending the mic, and deafened.
    transmit: bool,
    /// Invalidated at the next stop, including during a device reopen.
    mic_permit: watch::Receiver<()>,
    talk_epoch: Option<u64>,
    deafened: bool,
    devices: Devices,
    filter_overloaded: bool,
    /// Watch the same participant and source even if LiveKit replaces its SID.
    watch: Vec<(String, TrackSource)>,
    /// TrackUnsubscribed fires before publication.track() is cleared. Only
    /// subscription events can tell us which receiver to start for a reused SID.
    subscribed: HashMap<TrackSid, Receiver>,
    /// Counter readings per track sid at the last stats tick.
    last_frames: HashMap<TrackSid, (u64, u64, u64)>,
    /// Signalled by the audio streams when a device fails or goes away.
    lost: Arc<tokio::sync::Notify>,
    /// The last reopen failed, and its problem has been shown.
    audio_failed: bool,
    /// The play or render task of each subscribed track, stopped when the
    /// track is unsubscribed.
    tasks: HashMap<TrackSid, tokio::task::AbortHandle>,
    ended_tx: mpsc::UnboundedSender<(Kind, ShareSound)>,
    shared: Arc<Shared>,
}

struct Receiver {
    track: RemoteTrack,
    enabled: bool,
}

impl Receiver {
    fn set_enabled(&mut self, publication: &RemoteTrackPublication, wanted: bool) {
        if self.enabled == wanted {
            return;
        }
        self.enabled = wanted;
        // LiveKit 0.13's publication.set_enabled unwraps a second track lookup
        // that can race unpublish. Toggle our owned receiver instead, then send
        // the same SFU track settings (including enabled) at unchanged dimensions.
        if wanted {
            self.track.enable();
        } else {
            self.track.disable();
        }
        publication.update_video_dimensions(publication.dimension());
    }
}

/// Process memory in MB: (RSS, footprint). Footprint is what macOS charges
/// the app, and what the budgets in plan.md measure.
#[cfg(target_os = "macos")]
pub fn memory_mb() -> (f64, f64) {
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: proc_pid_rusage writes a rusage_info_v2 into the buffer.
    unsafe {
        libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V2,
            &mut info as *mut _ as *mut libc::rusage_info_t,
        )
    };
    let mb = |b: u64| b as f64 / 1_048_576.0;
    (mb(info.ri_resident_size), mb(info.ri_phys_footprint))
}

impl Worker {
    async fn run(
        mut self,
        events: mpsc::UnboundedReceiver<RoomEvent>,
        mut cmds: mpsc::UnboundedReceiver<Request>,
        mut ended: mpsc::UnboundedReceiver<(Kind, ShareSound)>,
    ) {
        let mut events = Some(events);
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        let mut progress = tokio::time::interval(Duration::from_millis(400));
        progress.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut replacement = JoinSet::new();
        loop {
            tokio::select! {
                cmd = cmds.recv() => match cmd {
                    _ if cmds.is_closed() => break,
                    Some(Request::Control(cmd, stop)) => {
                        let starting = matches!(cmd, Cmd::Share(Some(_)));
                        self.command(cmd, stop).await;
                        if starting {
                            self.shared.update(|s| s.pending_shares -= 1);
                        }
                    }
                    Some(Request::SubscribeRoom(tx)) => {
                        let _ = tx.send(self.room.subscribe());
                    }
                    Some(Request::SubscribeStats(tx)) => {
                        tokio::spawn(stats::sample(self.stats_room.subscribe(), tx));
                    }
                    Some(Request::SignallingLost) => {
                        self.signalling_lost = true;
                        self.stats_room.send_replace(None);
                        self.shared.update(|s| s.quality = None);
                    }
                    Some(Request::Restore { url, token, allowed, restored, action, done }) => {
                        let ended = self.shared.snapshot.lock().unwrap().ended;
                        if let Some(message) = ended.and_then(terminal_disconnect) {
                            let _ = done.send(Err(anyhow::anyhow!(message)));
                            continue;
                        }
                        self.hearing = Probe::new(action.clone(), None);
                        self.stream_audio.clear();
                        self.check_captures().await;
                        if restored && ended.is_none() && self.room.connection_state() != ConnectionState::Disconnected {
                            if self.room.connection_state() == ConnectionState::Connected {
                                self.media_restored();
                                self.sync_remote(false);
                            }
                            if allowed != self.allowed {
                                self.permissions_changed(allowed).await;
                            }
                            let _ = done.send(Ok(()));
                        } else {
                            self.prepare_replacement(allowed).await;
                            // Keep processing stops and capture-end callbacks
                            // while the new connection is in flight.
                            let old = self.room.clone();
                            let mut old_events = events.take();
                            let shared = self.shared.clone();
                            replacement.spawn(async move {
                                let _ = old.close().await;
                                // LiveKit queues one final reason before close completes.
                                // Check it before connecting as the same identity, which
                                // could otherwise displace the user's other device.
                                if let Some(events) = &mut old_events {
                                    while let Ok(event) = events.try_recv() {
                                        if let RoomEvent::Disconnected { reason } = event
                                            && let Some(message) = terminal_disconnect(reason)
                                        {
                                            shared.update(|s| s.ended = Some(reason));
                                            return (Err(anyhow::anyhow!(message)), done);
                                        }
                                    }
                                }
                                // Voice checks seat ownership again before each retry.
                                let connected = diagnostics::connect(&url, &token, &action, 0)
                                    .await.map_err(diagnostics::replacement_error);
                                (connected, done)
                            });
                        }
                    }
                    Some(Request::Resume) => {
                        self.signalling_lost = false;
                        self.resume_stats();
                        self.check_captures().await;
                        if !self.paused {
                            continue;
                        }
                        self.paused = false;
                        self.apply_audio();
                        for video in [&self.camera, &self.screen].into_iter().flatten() {
                            video.resume();
                        }
                    }
                    None => break,
                },
                Some(result) = replacement.join_next() => {
                    let (connected, done) = result.expect("connecting to voice");
                    let result = match connected {
                        Ok((room, new_events)) => {
                            events = Some(new_events);
                            self.replace_room(room).await
                        }
                        Err(error) => Err(error),
                    };
                    let _ = done.send(result);
                }
                Some(event) = async { events.as_mut()?.recv().await } => self.event(event).await,
                Some((kind, sound)) = ended.recv() => {
                    // A previous capture can finish during a switch. Its
                    // queued notification must not stop the replacement.
                    if !self.slot(kind).as_ref().and_then(|v| v.capture.as_ref())
                        .is_some_and(|c| c.sink.ended.load(Ordering::Acquire)) {
                        continue;
                    }
                    self.stop_video(kind).await;
                    let what = match (kind, sound) {
                        (Kind::Screen, ShareSound::App(_)) => "Screen sharing stopped. Closing the shared window or quitting the audio app ends the share.",
                        (Kind::Screen, _) => "The screen share stopped: the window closed or capture ended.",
                        (Kind::Camera, _) => "The camera stopped.",
                    };
                    self.problem(what.into());
                }
                _ = progress.tick(), if self.hearing.waiting() || self.viewing.values().any(Probe::waiting)
                    || self.stream_audio.values().any(Probe::waiting) => {
                    if let Some(audio) = &self.audio {
                        let streams = self.stream_audio.iter_mut().map(|(sid, probe)| probe.audio(&self.room, audio, Some(sid)));
                        tokio::join!(self.hearing.audio(&self.room, audio, None), futures_util::future::join_all(streams));
                    }
                    for viewing in self.viewing.values_mut() {
                        viewing.check((false, false));
                    }
                }
                _ = self.lost.notified() => {
                    let (operation, stage, reason) = if self.audio.as_ref().is_some_and(Audio::input_lost) {
                        ("voice.input", Stage::Input, Reason::InputUnavailable)
                    } else {
                        ("voice.output", Stage::Output, Reason::OutputUnavailable)
                    };
                    let action = self.hearing.action.fresh(operation);
                    action.stage(stage, reason);
                    action.retry();
                    self.device_retry = Some(action);
                    self.reopen_devices(operation).await;
                },
                _tick = tick.tick() => {
                    self.check_captures().await;
                    #[cfg(debug_assertions)]
                    {
                        self.shared.snapshot.lock().unwrap().capture_tick = Some(_tick.into_std());
                    }
                    self.stats().await;
                    if self.audio.as_ref().is_some_and(Audio::filter_overloaded) {
                        // Fall back for this call without changing the saved preference.
                        self.filter_overloaded = true;
                        self.devices.advanced_noise_suppression = false;
                        self.problem("Advanced noise suppression couldn't keep up. Switched to standard noise suppression for this call.".into());
                        self.hearing.action.fresh("voice.input").stage(Stage::Apply, Reason::DeviceFallback);
                        self.reopen_devices("voice.input").await;
                    } else if self.audio.as_ref().is_some_and(|a| a.default_changed(&self.devices)) {
                        self.reopen_devices("voice.output").await;
                    }
                }
            }
        }
        for kind in [Kind::Screen, Kind::Camera] {
            if let Some(capture) = self.slot(kind).as_mut().and_then(|v| v.capture.take()) {
                capture.stop().await;
            }
        }
        for task in self.tasks.values() {
            task.abort();
        }
        self.audio = None;
        let _ = self.room.close().await;
    }

    /// Renew only during a healthy call, never from a capture callback.
    /// Drop expired sources altogether so a later start has no queued media.
    async fn check_captures(&mut self) {
        let connected = !self.signalling_lost
            && !self.paused
            && self.room.connection_state() == ConnectionState::Connected;
        let mut expired = false;
        for kind in [Kind::Camera, Kind::Screen] {
            if let Some(capture) = self.slot(kind).as_ref().and_then(|v| v.capture.as_ref())
                && !capture.sink.current(connected)
            {
                self.unpublish(kind).await;
                expired = true;
            }
        }
        if expired {
            self.problem("Video stopped after two minutes offline. Start your camera or screen share again to resume.".into());
        }
    }

    async fn prepare_replacement(&mut self, allowed: Allowed) {
        self.paused = true;
        self.stats_room.send_replace(None);
        self.apply_audio();
        // Silence the old senders locally. A signalled mute tells iOS
        // watchers the user intentionally ended the share.
        for video in [&self.camera, &self.screen].into_iter().flatten() {
            video.track.disable();
            if let Some(audio) = &video.audio {
                audio.track.disable();
            }
        }
        self.stop_revoked_video(allowed).await;
        self.allowed = allowed;
        self.audio = None;
        self.mic = None;
        self.subscribed.clear();
        self.viewing.clear();
        self.last_frames.clear();
        for (_, task) in self.tasks.drain() {
            task.abort();
        }
        self.shared.update(|s| {
            s.allowed = allowed;
            s.quality = None;
            s.speaking.clear();
            s.videos.clear();
            s.muted_videos.clear();
            s.watching.clear();
        });
    }

    async fn replace_room(&mut self, room: Room) -> Result<()> {
        let participant = room.local_participant();
        if room.name() != self.room.name()
            || participant.identity() != self.room.local_participant().identity()
        {
            let _ = room.close().await;
            anyhow::bail!("the voice channel or caller changed");
        }
        self.room = Arc::new(room);
        self.shared.update(|s| {
            s.ended = None;
            s.reconnecting = false;
            s.mic_epoch += 1;
        });
        // Publish muted. Voice confirms the call is still current and sends
        // the latest controls after any stops queued during publication.
        if let Err(error) = self.open_audio().await {
            // A newer Ripcord connection may retry. It must not reuse a
            // connected room that never finished setting up its audio.
            let _ = self.room.close().await;
            return Err(error);
        }
        self.sync_remote(false);
        self.check_captures().await;
        for kind in [Kind::Screen, Kind::Camera] {
            let Some(video) = self.slot(kind) else {
                continue;
            };
            if !video.active() {
                self.stop_video(kind).await;
                *self.slot(kind) = None;
            } else if let Err(error) = video.republish(&participant).await {
                self.unpublish(kind).await;
                self.problem(format!("Could not resume {kind:?}: {error:#}"));
            }
        }
        self.resume_stats();
        Ok(())
    }

    fn resume_stats(&self) {
        if !self.signalling_lost && self.room.connection_state() == ConnectionState::Connected {
            self.stats_room.send_replace(Some(self.room.clone()));
        }
    }

    /// Keeps `task` as the one task for track `sid`.
    fn track_task(&mut self, sid: TrackSid, task: tokio::task::AbortHandle) {
        if let Some(old) = self.tasks.insert(sid, task) {
            old.abort();
        }
    }

    fn media_restored(&mut self) {
        self.hearing.action.stage(Stage::MediaConnect, Reason::Ok);
        self.stream_audio.clear();
        self.viewing.clear();
    }

    fn play(
        &mut self,
        participant: &RemoteParticipant,
        publication: &RemoteTrackPublication,
        track: RemoteAudioTrack,
    ) {
        if let Some(audio) = &self.audio {
            let channel =
                audio::Channel::remote(participant.identity().to_string(), publication.source());
            if publication.source() == TrackSource::Microphone {
                self.hearing.subscribed();
            }
            let sid = track.sid();
            self.track_task(sid, audio.play(track, channel));
        }
    }

    fn slot(&mut self, kind: Kind) -> &mut Option<Video> {
        match kind {
            Kind::Screen => &mut self.screen,
            Kind::Camera => &mut self.camera,
        }
    }

    fn problem(&self, message: String) {
        tracing::warn!(code = "media_error", "voice");
        self.shared.update(|s| s.problem = Some(message));
    }

    /// Opens the devices with a new mixer, and publishes the mic when
    /// allowed and not yet published.
    async fn open_audio(&mut self) -> Result<()> {
        let action = &self.hearing.action;
        if self.allowed.mic && self.mic.is_none() {
            let (track, tx) = audio::pcm_track("microphone");
            if !self.transmitting() {
                track.mute();
            }
            // The limit is for Opus. LiveKit's redundant audio adds RTP payload.
            let (bitrate, dtx) = (self.mic_settings)().unwrap_or((96_000, false));
            let max_bitrate = match bitrate {
                64_000 | 96_000 | 128_000 => bitrate as u64,
                _ => 96_000,
            };
            let publication = self
                .room
                .local_participant()
                .publish_track(
                    LocalTrack::Audio(track),
                    TrackPublishOptions {
                        source: TrackSource::Microphone,
                        audio_encoding: Some(AudioEncoding { max_bitrate }),
                        dtx,
                        ..Default::default()
                    },
                )
                .await
                .inspect_err(|_| action.stage(Stage::Publish, Reason::PublishFailed))?;
            action.stage(Stage::Publish, Reason::Ok);
            self.mic = Some((publication, tx));
        }
        // Keep playback running if publishing the microphone fails.
        self.audio = None;
        let mic = self
            .mic
            .as_ref()
            .map(|(_, tx)| audio::MicTarget::Call(tx.clone()));
        let (devices, lost) = (self.devices.clone(), self.lost.clone());
        let playback = self.shared.playback.clone();
        let effects = self.shared.effects.clone();
        let deafened = self.shared.deafened.clone();
        let mix = self.mix.clone();
        let opened = tokio::task::spawn_blocking(move || {
            Audio::start(mic, &devices, lost, playback, effects, mix, deafened)
        })
        .await?
        .inspect_err(|error| {
            let (stage, reason) = audio::failure(error);
            action.stage(stage, reason);
        })?;
        if self.mic.is_some() {
            action.stage(Stage::Capture, opened.device_result(&self.devices, true));
        }
        action.stage(Stage::Output, opened.device_result(&self.devices, false));
        self.attach_audio(opened);
        // Tracks subscribed before a reopen play through the new mixer.
        for participant in self.room.remote_participants().values() {
            for publication in participant.track_publications().values() {
                if let Some(Receiver {
                    track: RemoteTrack::Audio(track),
                    enabled: true,
                }) = self.subscribed.get(&publication.sid())
                {
                    self.play(participant, publication, track.clone());
                }
            }
        }
        Ok(())
    }

    fn attach_audio(&mut self, audio: Audio) {
        if audio.filter_failed {
            self.problem("Advanced noise suppression couldn't start. Using standard noise suppression instead.".into());
        }
        self.audio = Some(audio);
        self.apply_audio();
    }

    /// Reopens the devices in place after a change of choice, a lost device,
    /// or a new system default. The mixer, the tracks playing into it, and
    /// the mic publication stay.
    async fn reopen_devices(&mut self, operation: &'static str) {
        let Some(mut audio) = self.audio.take() else {
            return;
        };
        let action = self
            .device_retry
            .take()
            .unwrap_or_else(|| self.hearing.action.fresh(operation));
        let devices = self.devices.clone();
        let (audio, reopened) = tokio::task::spawn_blocking(move || {
            let reopened = audio.set_devices(&devices);
            (audio, reopened)
        })
        .await
        .expect("reopening the audio devices");
        match &reopened {
            Ok(()) => action.stage(
                Stage::Apply,
                audio.device_result(&self.devices, operation == "voice.input"),
            ),
            Err(e) => {
                if !self.audio_failed {
                    let (stage, reason) = audio::failure(e);
                    action.stage(stage, reason);
                }
                action.retry();
                self.device_retry = Some(action);
            }
        }
        self.attach_audio(audio);
        // The 2 s tick retries a failed default device, so the problem shows
        // once until a reopen works.
        match reopened {
            Ok(()) => self.audio_failed = false,
            Err(error) if !self.audio_failed => {
                self.audio_failed = true;
                self.problem(format!("Could not open the audio device: {error:#}"));
            }
            Err(_) => {}
        }
    }

    // A regrant can reopen audio before the UI has observed the revoke.
    // Check the press here too, including commands already in the queue.
    fn transmitting(&self) -> bool {
        !self.paused
            && !self.deafened
            && self.allowed.mic
            && self.transmit
            && !self.mic_permit.has_changed().unwrap_or(true)
            && self
                .talk_epoch
                .is_none_or(|epoch| self.shared.snapshot.lock().unwrap().mic_epoch == epoch)
    }

    /// Applies mute and deafen to the devices and the mic publication.
    fn apply_audio(&self) {
        let transmitting = self.transmitting();
        if let Some(audio) = &self.audio {
            audio.set_transmitting(
                (transmitting && self.mic.is_some()).then(|| self.mic_permit.clone()),
            );
        }
        if let Some((mic, _)) = &self.mic {
            match (transmitting, mic.is_muted()) {
                (true, true) => mic.unmute(),
                (false, false) => mic.mute(),
                _ => {}
            }
        }
    }

    async fn command(&mut self, cmd: Cmd, stop: Option<watch::Receiver<()>>) {
        // Always apply both parts of audio intent in order. Only the most
        // recent stop generation can open the gate, even on a later retry.
        if matches!(cmd, Cmd::Transmit(_) | Cmd::PushToTalk(_) | Cmd::Deafen(_)) {
            self.mic_permit = stop.as_ref().unwrap().clone();
        } else if stop
            .as_ref()
            .is_some_and(|s| s.has_changed().unwrap_or(true))
        {
            return;
        }
        match cmd {
            Cmd::CommitMute(muted) => {
                let reason = if muted {
                    Reason::Muted
                } else if self.mic.is_none() || self.audio_failed {
                    Reason::InputUnavailable
                } else {
                    Reason::Ok
                };
                self.hearing
                    .action
                    .fresh("voice.mute")
                    .stage(Stage::Apply, reason);
            }
            Cmd::Transmit(on) => {
                self.transmit = on;
                self.talk_epoch = None;
                self.apply_audio();
            }
            Cmd::PushToTalk(epoch) => {
                self.transmit = true;
                self.talk_epoch = Some(epoch);
                self.apply_audio();
            }
            Cmd::Deafen(on) => {
                let changed = self.deafened != on;
                self.deafened = on;
                self.apply_audio();
                if changed {
                    let reason = if on {
                        Reason::Muted
                    } else if self.audio_failed || self.audio.is_none() {
                        Reason::OutputUnavailable
                    } else {
                        Reason::Ok
                    };
                    self.hearing
                        .action
                        .fresh("voice.deafen")
                        .stage(Stage::Apply, reason);
                }
            }
            Cmd::Share(Some((source, sound, preset))) => {
                let stop = stop.unwrap();
                if let Err(error) = self.start_share(source, sound, preset, stop.clone()).await {
                    self.stop_video(Kind::Screen).await;
                    if !stop.has_changed().unwrap_or(true) {
                        self.problem(format!("Could not share: {error:#}"));
                    }
                }
            }
            Cmd::Share(None) => self.stop_video(Kind::Screen).await,
            Cmd::SwitchCamera(_) if !self.camera.as_ref().is_some_and(Video::active) => {}
            Cmd::Camera(Some(id)) | Cmd::SwitchCamera(id) => {
                let stop = stop.unwrap();
                if let Err(error) = self.start_camera(id, stop.clone()).await
                    && !stop.has_changed().unwrap_or(true)
                {
                    self.problem(format!("Could not start the camera: {error:#}"));
                }
            }
            Cmd::Camera(None) => self.stop_video(Kind::Camera).await,
            Cmd::Watch {
                identity,
                source,
                watching,
            } => {
                let target = (identity, source);
                if watching && !self.watch.contains(&target) {
                    self.watch.push(target);
                } else if !watching {
                    self.watch.retain(|t| *t != target);
                }
                self.sync_remote(false);
            }
            Cmd::Devices(devices) => {
                let operation = if devices.output != self.devices.output {
                    "voice.output"
                } else {
                    "voice.input"
                };
                self.device_retry = None;
                self.audio_failed = false;
                self.devices = devices.with_fallback(&mut self.filter_overloaded);
                self.reopen_devices(operation).await;
            }
        }
    }

    /// Publishes the video track for `kind` at `preset` unless it already
    /// is. A different preset republishes, since encodings are fixed.
    async fn ensure_video(&mut self, kind: Kind, preset: Preset) -> Result<()> {
        if self.slot(kind).as_ref().is_some_and(|v| v.preset != preset) {
            self.unpublish(kind).await;
        }
        if self.slot(kind).is_some() {
            return Ok(());
        }
        let (profile, source_kind, name) = match kind {
            Kind::Screen => (Profile::Screen, TrackSource::Screenshare, "screen"),
            Kind::Camera => (Profile::Camera, TrackSource::Camera, "camera"),
        };
        let resolution = VideoResolution {
            width: preset.width,
            height: preset.height,
        };
        let source = NativeVideoSource::new(resolution, kind == Kind::Screen);
        let track =
            LocalVideoTrack::create_video_track(name, RtcVideoSource::Native(source.clone()));
        let (start_kbps, max_kbps) = bitrate_kbps(profile, preset);
        tracing::info!(
            name,
            preset = preset.name,
            start_kbps,
            max_kbps,
            "publishing video"
        );
        let participant = self.room.local_participant();
        track.mute();
        let publication = participant
            .publish_track(
                LocalTrack::Video(track.clone()),
                TrackPublishOptions {
                    source: source_kind,
                    video_codec: VideoCodec::H264,
                    #[cfg(windows)]
                    video_encoder: match kind {
                        Kind::Screen => livekit::options::VideoEncoderBackend::Hardware,
                        Kind::Camera => livekit::options::VideoEncoderBackend::Auto,
                    },
                    simulcast: false,
                    video_encoding: Some(VideoEncoding {
                        max_bitrate: max_kbps as u64 * 1000,
                        max_framerate: preset.fps as f64,
                    }),
                    // The SDK's screen-share default, MaintainResolution, lets
                    // libwebrtc's CPU overuse detector halve the frame rate.
                    degradation_preference: Some(
                        DegradationPreference::MaintainFramerateAndResolution,
                    ),
                    ..Default::default()
                },
            )
            .await?;
        *self.slot(kind) = Some(Video {
            preset,
            source,
            track,
            publication,
            audio: None,
            capture: None,
        });
        Ok(())
    }

    // Publish audio only on first use, independently of the video preset.
    // A subsequent silent share leaves that publication muted and unfed.
    async fn ensure_share(&mut self, preset: Preset, sound: ShareSound) -> Result<()> {
        self.ensure_video(Kind::Screen, preset).await?;
        let video = self.screen.as_mut().expect("published above");
        if sound != ShareSound::Off && video.audio.is_none() {
            let source = NativeAudioSource::new(AudioSourceOptions::default(), audio::RATE, 1, 0);
            let track = LocalAudioTrack::create_audio_track(
                "screen-audio",
                RtcAudioSource::Native(source.clone()),
            );
            track.mute();
            let publication = self
                .room
                .local_participant()
                .publish_track(
                    LocalTrack::Audio(track.clone()),
                    TrackPublishOptions {
                        source: TrackSource::ScreenshareAudio,
                        ..Default::default()
                    },
                )
                .await?;
            video.audio = Some(ShareAudio {
                track,
                publication,
                source,
            });
        }
        Ok(())
    }

    fn sink(
        &self,
        kind: Kind,
        sound: ShareSound,
        video: &Video,
        stop: watch::Receiver<()>,
    ) -> Sink {
        let ended_tx = self.ended_tx.clone();
        let mut sink = Sink::new(
            video.source.clone(),
            video
                .audio
                .as_ref()
                .filter(|_| sound != ShareSound::Off)
                .map(|audio| audio.source.clone()),
            stop,
            move || {
                let _ = ended_tx.send((kind, sound));
            },
        );
        sink.preview = Some(self.shared.preview.clone());
        if kind == Kind::Screen {
            sink.pending_screen = Some(Mutex::default());
        }
        sink
    }

    async fn start_share(
        &mut self,
        source: ShareSource,
        sound: ShareSound,
        preset: Preset,
        stop: watch::Receiver<()>,
    ) -> Result<()> {
        let action = self.hearing.action.fresh("voice.screen");
        let audio_allowed = sound == ShareSound::Off || self.allowed.screen_audio;
        action.stage(
            Stage::Permission,
            if self.allowed.screen && audio_allowed {
                Reason::Ok
            } else {
                Reason::Forbidden
            },
        );
        anyhow::ensure!(self.allowed.screen, "you may not share your screen here");
        anyhow::ensure!(
            audio_allowed,
            "you may not share audio here. Choose No audio."
        );
        // A signalled video mute ends the watch on other clients. Replace
        // the producer on the live track, silencing the old audio immediately.
        if let Some(video) = &mut self.screen
            && let Some(capture) = video.capture.take()
        {
            if let Some(audio) = &video.audio {
                audio.track.mute();
            }
            capture.stop().await;
            self.shared.preview.frames.send_replace(());
        }
        if self.paused {
            action.stage(Stage::Publish, Reason::Interrupted);
        }
        anyhow::ensure!(!self.paused, "voice is reconnecting, please try again");
        result(
            &action,
            Stage::Publish,
            Reason::PublishFailed,
            self.ensure_share(preset, sound).await,
        )?;
        let video = self.screen.as_ref().expect("published above");
        let mut sink = self.sink(Kind::Screen, sound, video, stop);
        sink.hold_until_ready();
        // A full display can contain Ripcord itself. Never sample it for the stage.
        if matches!(source, ShareSource::Display(_)) {
            sink.preview = None;
            sink.pending_screen = None;
            // Wait for the source list to close before opening the new display.
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        if !sink.active() {
            action.stage(Stage::Capture, Reason::Cancelled);
            return Ok(());
        }
        let capture = result(
            &action,
            Stage::Capture,
            Reason::CaptureFailed,
            Capture::screen(source, preset, sound, sink).await,
        )?;
        if !capture.sink.active() {
            capture.stop().await;
            anyhow::bail!("The share stopped during startup.");
        }
        let sink = capture.sink.clone();
        let video = self.screen.as_mut().expect("published above");
        video.capture = Some(capture);
        self.shared.update(|s| {
            s.sharing = Some((source, preset));
            s.screen_sink = Arc::downgrade(&sink);
        });
        video.resume();
        sink.start_delivery();
        sink.sample_screen(Duration::from_millis(200));
        self.shared.preview.frames.send_replace(());
        Ok(())
    }

    async fn start_camera(&mut self, id: String, stop: watch::Receiver<()>) -> Result<()> {
        let action = self.hearing.action.fresh("voice.camera");
        action.stage(
            Stage::Permission,
            if self.allowed.camera {
                Reason::Ok
            } else {
                Reason::Forbidden
            },
        );
        anyhow::ensure!(self.allowed.camera, "you may not use your camera here");
        self.stop_video(Kind::Camera).await;
        if self.paused {
            action.stage(Stage::Publish, Reason::Interrupted);
        }
        anyhow::ensure!(!self.paused, "voice is reconnecting, please try again");
        result(
            &action,
            Stage::Publish,
            Reason::PublishFailed,
            self.ensure_video(Kind::Camera, CAMERA).await,
        )?;
        let video = self.camera.as_ref().expect("published above");
        let sink = self.sink(Kind::Camera, ShareSound::Off, video, stop);
        if !sink.active() {
            action.stage(Stage::Capture, Reason::Cancelled);
            return Ok(());
        }
        let capture = result(
            &action,
            Stage::Capture,
            Reason::CaptureFailed,
            Capture::camera(id.clone(), CAMERA, sink).await,
        )?;
        if !capture.sink.active() {
            capture.stop().await;
            anyhow::bail!("The camera stopped during startup.");
        }
        let camera_sink = Arc::downgrade(&capture.sink);
        let video = self.camera.as_mut().expect("published above");
        video.capture = Some(capture);
        video.resume();
        self.shared.update(|s| {
            s.camera = Some(id);
            s.camera_sink = camera_sink;
        });
        self.shared.preview.frames.send_replace(());
        Ok(())
    }

    async fn stop_video(&mut self, kind: Kind) {
        self.shared.update(|s| match kind {
            Kind::Screen => {
                s.screen_sink = Default::default();
                s.sharing = None;
            }
            Kind::Camera => {
                s.camera_sink = Default::default();
                s.camera = None;
            }
        });
        self.shared.preview.frames.send_replace(());
        if let Some(video) = self.slot(kind) {
            video.mute();
            if let Some(capture) = video.capture.take() {
                capture.stop().await;
            }
        }
    }

    /// Stops capture and unpublishes, for a revoke or a preset change.
    async fn unpublish(&mut self, kind: Kind) {
        self.stop_video(kind).await;
        let Some(video) = self.slot(kind).take() else {
            return;
        };
        let participant = self.room.local_participant();
        let _ = participant.unpublish_track(&video.publication.sid()).await;
        if let Some(audio) = &video.audio {
            let _ = participant.unpublish_track(&audio.publication.sid()).await;
        }
        self.last_frames.remove(&video.track.sid());
    }

    async fn event(&mut self, event: RoomEvent) {
        let reconnected = matches!(event, RoomEvent::Reconnected);
        match event {
            RoomEvent::ConnectionQualityChanged {
                participant: Participant::Local(_),
                quality,
            } if self.stats_room.borrow().is_some() => {
                self.shared.update(|s| s.quality = Some(quality));
            }
            RoomEvent::Reconnecting => {
                self.stats_room.send_replace(None);
                let action = self.hearing.action.fresh("voice.reconnect");
                action.stage(Stage::Disconnect, Reason::Interrupted);
                action.retry();
                self.hearing = Probe::new(action, None);
                self.stream_audio.clear();
                self.viewing.clear();
                self.shared.update(|s| {
                    s.reconnecting = true;
                    s.quality = None;
                    s.mic_epoch += 1;
                });
                self.apply_audio();
            }
            RoomEvent::Reconnected => {
                self.media_restored();
                self.resume_stats();
                self.shared.update(|s| {
                    s.reconnecting = false;
                    s.mic_epoch += 1;
                });
                self.apply_audio();
                self.check_captures().await;
                self.reconcile_publications().await;
            }
            RoomEvent::LocalTrackRepublished {
                previous_sid,
                publication,
                ..
            } => {
                self.check_captures().await;
                self.last_frames.remove(&previous_sid);
                let transmitting = self.transmitting();
                let slot = match publication.source() {
                    TrackSource::Microphone => self.mic.as_mut().map(|(p, _)| (p, transmitting)),
                    TrackSource::Camera | TrackSource::Screenshare => {
                        let video = if publication.source() == TrackSource::Camera {
                            &mut self.camera
                        } else {
                            &mut self.screen
                        };
                        video.as_mut().map(|v| {
                            let active = v.active();
                            (&mut v.publication, active)
                        })
                    }
                    TrackSource::ScreenshareAudio => self.screen.as_mut().and_then(|v| {
                        let active = v
                            .capture
                            .as_ref()
                            .is_some_and(|c| c.sink.active() && c.sink.audio.is_some());
                        v.audio.as_mut().map(|a| (&mut a.publication, active))
                    }),
                    TrackSource::Unknown => None,
                };
                if let Some((old, active)) = slot.filter(|(p, _)| p.sid() == previous_sid) {
                    *old = publication;
                    // A stop or mute during the SDK's unpublish/publish gap
                    // couldn't reach the detached publication.
                    if active && !self.paused {
                        old.unmute()
                    } else {
                        old.mute()
                    }
                } else {
                    // A revoke or preset change raced the republish.
                    publication.mute();
                    let _ = self
                        .room
                        .local_participant()
                        .unpublish_track(&publication.sid())
                        .await;
                }
            }
            RoomEvent::TrackSubscriptionFailed { track_sid, .. } => {
                if let Some(probe) = self
                    .viewing
                    .get_mut(&track_sid)
                    .or_else(|| self.stream_audio.get_mut(&track_sid))
                {
                    probe.failed();
                } else {
                    self.hearing.failed();
                }
            }
            RoomEvent::TrackSubscribed { track, .. } => {
                self.subscribed.insert(
                    track.sid(),
                    Receiver {
                        track,
                        enabled: true,
                    },
                );
            }
            RoomEvent::TrackUnsubscribed { track, .. } => {
                let sid = track.sid();
                self.subscribed.remove(&sid);
                self.stop_remote(&sid);
                if matches!(track, RemoteTrack::Video(_)) {
                    self.shared.update(|s| {
                        if let Some(video) = s.watching.get_mut(&sid) {
                            video.frame = None;
                            video.fps = 0.0;
                        }
                    });
                }
            }
            RoomEvent::ParticipantPermissionChanged {
                participant: Participant::Local(_),
                permission: Some(permission),
            } => {
                // An empty list allows every source when publishing is allowed.
                let can = |source: i32| {
                    permission.can_publish
                        && (permission.can_publish_sources.is_empty()
                            || permission.can_publish_sources.contains(&source))
                };
                let allowed = Allowed {
                    camera: can(1),
                    mic: can(2),
                    screen: can(3),
                    screen_audio: can(4),
                };
                self.permissions_changed(allowed).await;
            }
            RoomEvent::Disconnected { reason } => {
                use livekit::DisconnectReason as D;
                let action = if self.shared.snapshot.lock().unwrap().reconnecting {
                    self.hearing.action.clone()
                } else {
                    self.hearing.action.fresh("voice.reconnect")
                };
                action.stage(
                    Stage::Disconnect,
                    match reason {
                        D::ConnectionTimeout => Reason::Timeout,
                        D::ParticipantRemoved => Reason::Kicked,
                        D::DuplicateIdentity => Reason::Conflict,
                        D::ServerShutdown => Reason::Shutdown,
                        D::JoinFailure | D::MediaFailure => Reason::ConnectionFailed,
                        D::SignalClose => Reason::Interrupted,
                        _ => Reason::Closed,
                    },
                );
                self.stats_room.send_replace(None);
                self.shared.update(|s| {
                    s.quality = None;
                    s.ended = Some(reason);
                });
            }
            _ => {}
        }
        self.sync_remote(reconnected);
    }

    /// LiveKit finishes all republish attempts before Reconnected, but
    /// emits LocalTrackRepublished only for successes. Retire detached
    /// handles, including stopped tracks the next start would otherwise reuse.
    async fn reconcile_publications(&mut self) {
        let published = self.room.local_participant().track_publications();
        let missing = |p: &LocalTrackPublication| !published.contains_key(&p.sid());
        for kind in [Kind::Screen, Kind::Camera] {
            if let Some(video) = self.slot(kind)
                && (missing(&video.publication)
                    || video
                        .audio
                        .as_ref()
                        .is_some_and(|a| missing(&a.publication)))
            {
                let active = video.capture.is_some();
                self.unpublish(kind).await;
                if active {
                    self.problem(format!(
                        "Could not resume {kind:?}. Start it again to retry."
                    ));
                }
            }
        }
        if self.mic.as_ref().is_some_and(|(p, _)| missing(p)) {
            self.mic = None;
            self.apply_audio();
            if let Err(error) = self.open_audio().await {
                self.problem(format!("Could not restore the microphone: {error:#}"));
            }
        }
    }

    async fn stop_revoked_video(&mut self, allowed: Allowed) {
        if !allowed.screen
            || (!allowed.screen_audio && self.screen.as_ref().is_some_and(|v| v.audio.is_some()))
        {
            self.unpublish(Kind::Screen).await;
        }
        if !allowed.camera {
            self.unpublish(Kind::Camera).await;
        }
    }

    /// Unpublishes revoked sources: LiveKit stops forwarding them, but the
    /// SDK would republish them on its next full reconnect. A regranted mic
    /// publishes again; regranted video publishes on its next use.
    async fn permissions_changed(&mut self, allowed: Allowed) {
        let before = std::mem::replace(&mut self.allowed, allowed);
        tracing::info!(?before, ?allowed, "publish permissions changed");
        if !allowed.mic {
            self.apply_audio();
            if let Some((mic, _)) = self.mic.take() {
                let _ = self
                    .room
                    .local_participant()
                    .unpublish_track(&mic.sid())
                    .await;
            }
        }
        self.stop_revoked_video(allowed).await;
        // The seat restore can announce SPEAK before LiveKit accepts the
        // publish. Retry a missing track when the grant actually arrives.
        if allowed.mic
            && self.mic.is_none()
            && let Err(error) = self.open_audio().await
        {
            self.problem(format!("Could not open the microphone: {error:#}"));
        }
        self.shared.update(|s| {
            if s.allowed.mic != allowed.mic {
                s.mic_epoch += 1;
            }
            s.allowed = allowed;
        });
    }

    fn stop_remote(&mut self, sid: &TrackSid) {
        self.last_frames.remove(sid);
        if let Some(task) = self.tasks.remove(sid) {
            task.abort();
        }
        if let Some(audio) = &self.audio {
            audio.forget(sid);
        }
    }

    /// Deafen drains audio through the silent mixer. Stopping a watch disables
    /// delivery at the SFU and drops the local decoder and queued audio. Keep
    /// the negotiated receiver: LiveKit can lose it on resubscribe to the same SID.
    fn sync_remote(&mut self, reconnected: bool) {
        let mut expect_audio = false;
        let mut stream_audio = HashSet::new();
        let mut start = Vec::new();
        let mut videos = Vec::new();
        let mut muted_videos = HashSet::new();
        // LiveKit reports changes, not the whole set of speakers. Read the
        // current participants so a second speaker doesn't erase the first.
        let mut speaking = HashSet::new();
        let local = self.room.local_participant();
        if local.is_speaking() {
            speaking.insert(local.identity().to_string());
        }
        let participants = self.room.remote_participants();
        for participant in participants.values() {
            if participant.is_speaking() {
                speaking.insert(participant.identity().to_string());
            }
            for publication in participant.track_publications().values() {
                if publication.kind() != TrackKind::Video {
                    continue;
                }
                if publication.is_muted() {
                    muted_videos.insert(publication.sid());
                } else {
                    videos.push(RemoteVideo {
                        sid: publication.sid(),
                        identity: participant.identity().to_string(),
                        source: publication.source(),
                    });
                }
            }
        }
        videos.sort_by(|a, b| (&a.identity, a.sid.as_str()).cmp(&(&b.identity, b.sid.as_str())));
        let watching: Vec<_> = self
            .watch
            .iter()
            .filter_map(|(who, source)| {
                videos
                    .iter()
                    .find(|v| v.identity == *who && v.source == *source)
            })
            .collect();
        let selected = |sid: &TrackSid| watching.iter().any(|v| v.sid == *sid);
        for participant in participants.values() {
            let watched_screen = watching.iter().any(|v| {
                v.identity == participant.identity().as_str()
                    && v.source == TrackSource::Screenshare
            });
            for publication in participant.track_publications().into_values() {
                let wanted = match publication.source() {
                    TrackSource::Microphone => {
                        expect_audio |= !publication.is_muted();
                        true
                    }
                    TrackSource::ScreenshareAudio => {
                        if watched_screen {
                            stream_audio.insert(publication.sid());
                            self.stream_audio
                                .entry(publication.sid())
                                .or_insert_with(|| {
                                    Probe::new(self.hearing.action.fresh("voice.streamAudio"), None)
                                })
                                .expect_audio(!publication.is_muted());
                        }
                        watched_screen
                    }
                    _ => selected(&publication.sid()),
                };
                // Desired survives a reconnect even when the SFU lost the
                // subscription. Reassert it once, not on every room event.
                if wanted && (!publication.is_desired() || reconnected) {
                    publication.set_subscribed(true);
                }
                let sid = publication.sid();
                let Some(receiver) = self.subscribed.get_mut(&sid) else {
                    continue;
                };
                receiver.set_enabled(&publication, wanted);
                if !wanted && self.tasks.contains_key(&sid) {
                    self.stop_remote(&sid);
                } else if wanted && !self.tasks.contains_key(&sid) {
                    start.push((participant, publication, receiver.track.clone()));
                }
            }
        }
        self.hearing.expect_audio(expect_audio);
        self.stream_audio
            .retain(|sid, _| stream_audio.contains(sid));
        self.viewing.retain(|sid, _| selected(sid));
        // Keep other decoders, frames and stats intact when one tile changes.
        let mut snapshot = self.shared.snapshot.lock().unwrap();
        let count = snapshot.watching.len();
        snapshot.watching.retain(|sid, _| selected(sid));
        let changed = snapshot.speaking != speaking
            || snapshot.videos != videos
            || snapshot.muted_videos != muted_videos
            || count != snapshot.watching.len()
            || count != watching.len();
        for video in watching {
            let tile = snapshot.watching.entry(video.sid.clone()).or_default();
            self.viewing.entry(video.sid.clone()).or_insert_with(|| {
                let name = if video.source == TrackSource::Camera {
                    "voice.watchCamera"
                } else {
                    "voice.watchScreen"
                };
                let action = self.hearing.action.fresh(name);
                action.stage(Stage::Request, Reason::Ok);
                let mut probe = Probe::new(action, Some(tile.frames.subscribe()));
                if self.subscribed.contains_key(&video.sid) {
                    probe.subscribed();
                }
                probe
            });
        }
        snapshot.speaking = speaking;
        snapshot.videos = videos;
        snapshot.muted_videos = muted_videos;
        drop(snapshot);
        for (participant, publication, track) in start {
            match track {
                RemoteTrack::Audio(track) => self.play(participant, &publication, track),
                RemoteTrack::Video(track) => {
                    let sid = track.sid();
                    if let Some(probe) = self.viewing.get_mut(&sid) {
                        probe.subscribed();
                    }
                    self.track_task(sid, render(track, self.shared.clone()));
                }
            }
        }
        if changed {
            self.shared.changed.send_replace(());
        }
    }

    /// Every 2 s, at debug level: logs receiver fps for each watched video,
    /// source against encoded frames for our own, and memory.
    async fn stats(&mut self) {
        for sid in self.viewing.keys() {
            let Some(Receiver {
                track: RemoteTrack::Video(track),
                ..
            }) = self.subscribed.get(sid)
            else {
                continue;
            };
            for stat in track.get_stats().await.unwrap_or_default() {
                let RtcStats::InboundRtp(s) = stat else {
                    continue;
                };
                if s.stream.kind != "video" {
                    continue;
                }
                let decoded = s.inbound.frames_decoded as u64;
                let before = self.last_frames.insert(sid.clone(), (decoded, 0, 0));
                let fps = before.map_or(0.0, |(f, _, _)| decoded.saturating_sub(f) as f64 / 2.0);
                tracing::debug!(
                    target: "ripcord_desktop::stats",
                    sid = sid.as_str(),
                    fps,
                    width = s.inbound.frame_width,
                    height = s.inbound.frame_height,
                    decoder = %s.inbound.decoder_implementation,
                    freezes = s.inbound.freeze_count,
                    lost = s.received.packets_lost,
                    "receiving"
                );
                self.shared.update(|s| {
                    if let Some(video) = s.watching.get_mut(sid) {
                        video.fps = fps;
                    }
                });
            }
        }
        for video in [&self.screen, &self.camera].into_iter().flatten() {
            let Some(capture) = &video.capture else {
                continue;
            };
            let sid = video.track.sid();
            let source = capture.sink.frames.load(Ordering::Relaxed);
            let dropped = capture.sink.dropped.swap(0, Ordering::Relaxed);
            for stat in video.track.get_stats().await.unwrap_or_default() {
                let RtcStats::OutboundRtp(s) = stat else {
                    continue;
                };
                let now = (
                    source,
                    s.outbound.frames_encoded as u64,
                    s.outbound.frames_sent as u64,
                );
                let before = self.last_frames.insert(sid.clone(), now).unwrap_or(now);
                // The encoder's frame dropper shows as encoded < source with
                // limit=None.
                tracing::debug!(
                    target: "ripcord_desktop::stats",
                    sid = sid.as_str(),
                    preset = video.preset.name,
                    source = now.0.saturating_sub(before.0) as f64 / 2.0,
                    encoded = now.1.saturating_sub(before.1) as f64 / 2.0,
                    sent = now.2.saturating_sub(before.2) as f64 / 2.0,
                    adapter_drops = dropped,
                    encoder = %s.outbound.encoder_implementation,
                    limit = ?s.outbound.quality_limitation_reason,
                    target_kbps = s.outbound.target_bitrate / 1000.0,
                    "sending fps"
                );
            }
        }
        #[cfg(target_os = "macos")]
        {
            let (rss, footprint) = memory_mb();
            tracing::debug!(
                target: "ripcord_desktop::stats",
                rss_mb = rss,
                footprint_mb = footprint,
                participants = self.room.remote_participants().len() + 1,
                "memory"
            );
        }
    }
}

/// Decode only into this publication's slot, until it ends or is deselected.
fn render(track: RemoteVideoTrack, shared: Arc<Shared>) -> tokio::task::AbortHandle {
    tokio::spawn(async move {
        let sid = track.sid();
        let mut stream = NativeVideoStream::new(track.rtc_track());
        while let Some(frame) = stream.next().await {
            if frame.buffer.width() > 2
                && let Some(frame) = Frame::new(&*frame.buffer)
            {
                let mut snapshot = shared.snapshot.lock().unwrap();
                let Some(video) = snapshot.watching.get_mut(&sid) else {
                    break;
                };
                video.frame = Some(frame);
                video.frames.send_replace(());
                shared.frames.send_replace(());
            }
        }
        shared.update(|s| {
            if let Some(video) = s.watching.get_mut(&sid) {
                video.frame = None;
            }
        });
    })
    .abort_handle()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn video_frames_are_opaque_bgra_for_gpui() {
        let mut buffer = livekit::webrtc::video_frame::I420Buffer::new(16, 16);
        let (y, u, v) = buffer.data_mut();
        // BT.601 limited-range red.
        y.fill(81);
        u.fill(90);
        v.fill(240);
        let frame = Frame::new(&buffer).unwrap();
        let pixel = &frame.0.as_bytes(0).unwrap()[..4];
        assert!(
            pixel[0] < 3 && pixel[1] < 3 && pixel[2] > 252 && pixel[3] == 255,
            "{pixel:?}"
        );
    }

    #[test]
    fn bitrates_follow_v2_8s_tables() {
        // Resolve the saved picker choice, not just the bitrate constants.
        for (name, size, rate, kbps) in [
            ("720p30", (1280, 720), 30, (1500, 4000)),
            ("720p60", (1280, 720), 60, (2500, 7000)),
            ("720p120", (1280, 720), 120, (4000, 11000)),
            ("1080p30", (1920, 1080), 30, (2800, 8500)),
            ("1080p60", (1920, 1080), 60, (4000, 14000)),
            ("1080p120", (1920, 1080), 120, (4000, 22000)),
            ("1440p30", (2560, 1440), 30, (4000, 14000)),
            ("1440p60", (2560, 1440), 60, (4000, 24000)),
        ] {
            let preset = Preset::screen(name).unwrap();
            assert_eq!((preset.width, preset.height), size, "{name}");
            assert_eq!(preset.fps, rate, "{name}");
            assert_eq!(bitrate_kbps(Profile::Screen, preset), kbps, "{name}");
        }
        assert_eq!(bitrate_kbps(Profile::Camera, CAMERA), (1400, 2500));
        // Start caps apply to screens only; tiers round up on both axes, and
        // anything bigger than the table uses its last row.
        let preset = |width, height, fps| Preset {
            name: "",
            width,
            height,
            fps,
        };
        assert_eq!(
            bitrate_kbps(Profile::Screen, preset(1280, 720, 15)),
            (800, 2500)
        );
        assert_eq!(
            bitrate_kbps(Profile::Screen, preset(1281, 720, 16)),
            (2800, 8500)
        );
        assert_eq!(
            bitrate_kbps(Profile::Camera, preset(2560, 1440, 120)),
            (7500, 15000)
        );
        assert_eq!(
            bitrate_kbps(Profile::Screen, preset(7680, 4320, 240)),
            (4000, 52000)
        );
    }
}
