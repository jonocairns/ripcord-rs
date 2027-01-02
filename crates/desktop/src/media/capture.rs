//! Native screen, window and camera capture. macOS passes retained pixel
//! buffers from `capture.swift`; Windows workers deliver I420 frames.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{list_cameras, list_sources};

#[cfg(target_os = "macos")]
use std::ffi::{CStr, CString, c_char, c_void};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

#[cfg(not(windows))]
use anyhow::{Result, anyhow};
use futures_util::FutureExt;
#[cfg(not(target_os = "macos"))]
use livekit::webrtc::video_frame::I420Buffer as CaptureBuffer;
#[cfg(target_os = "macos")]
use livekit::webrtc::video_frame::native::NativeBuffer as CaptureBuffer;
use livekit::webrtc::{
    audio_frame::AudioFrame,
    audio_source::native::NativeAudioSource,
    video_frame::{VideoFrame, VideoRotation},
    video_source::native::NativeVideoSource,
};
use tokio::sync::watch;

use super::audio::{CHUNK, RATE};
use super::{Frame, Preset, ShareSound, ShareSource};

/// Whether this platform can share a screen or window or send a camera.
pub const SUPPORTED: bool = cfg!(any(target_os = "macos", windows));

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn rc_list_sources(
        ctx: *mut c_void,
        on_source: extern "C" fn(*mut c_void, i32, u32, *const c_char, u32),
    ) -> bool;
    fn rc_list_cameras(
        ctx: *mut c_void,
        on_camera: extern "C" fn(*mut c_void, *const c_char, *const c_char),
    );
    #[allow(clippy::too_many_arguments)]
    fn rc_capture_start(
        kind: i32,
        id: u32,
        width: i32,
        height: i32,
        fps: i32,
        audio_kind: i32,
        app: u32,
        ctx: *mut c_void,
        on_video: extern "C" fn(*mut c_void, *mut c_void),
        video_paused: extern "C" fn(*mut c_void) -> bool,
        on_audio: extern "C" fn(*mut c_void, *const f32, usize),
        on_ended: extern "C" fn(*mut c_void),
        error: *mut c_char,
        error_len: usize,
    ) -> *mut c_void;
    #[allow(clippy::too_many_arguments)]
    fn rc_camera_start(
        unique_id: *const c_char,
        width: i32,
        height: i32,
        fps: i32,
        ctx: *mut c_void,
        on_video: extern "C" fn(*mut c_void, *mut c_void),
        on_ended: extern "C" fn(*mut c_void),
        error: *mut c_char,
        error_len: usize,
    ) -> *mut c_void;
    fn rc_capture_stop(handle: *mut c_void);
}

/// Something that can be shared, as the picker lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub source: ShareSource,
    pub name: String,
    /// Eligible audio app token from this listing, never a name or a PID.
    pub owner: Option<u32>,
}

#[derive(Default)]
pub struct Sources {
    pub pictures: Vec<Source>,
    /// Picker token and local label, never sent to LiveKit or diagnostics.
    pub apps: Vec<(u32, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Camera {
    pub id: String,
    pub name: String,
}

/// The displays, then the windows, that can be shared. `None` means
/// ScreenCaptureKit refused, usually for want of Screen Recording permission.
/// Blocks, so call it off the main thread.
#[cfg(target_os = "macos")]
pub fn list_sources() -> Option<Sources> {
    extern "C" fn on_source(ctx: *mut c_void, kind: i32, id: u32, name: *const c_char, owner: u32) {
        // SAFETY: ctx is the listing below, alive for the call; name is a C string.
        let sources = unsafe { &mut *(ctx as *mut Sources) };
        let name = unsafe { CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned();
        let source = match kind {
            0 => ShareSource::Display(id),
            1 => ShareSource::Window(id),
            _ => return sources.apps.push((id, name)),
        };
        sources.pictures.push(Source {
            source,
            name,
            owner: (owner != 0).then_some(owner),
        });
    }
    let mut sources = Sources::default();
    // SAFETY: the callback only runs during the call.
    let ok = unsafe { rc_list_sources(&mut sources as *mut _ as *mut c_void, on_source) };
    ok.then_some(sources)
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn list_sources() -> Option<Sources> {
    None
}

#[cfg(target_os = "macos")]
pub fn list_cameras() -> Vec<Camera> {
    extern "C" fn on_camera(ctx: *mut c_void, id: *const c_char, name: *const c_char) {
        // SAFETY: as in list_sources.
        let cameras = unsafe { &mut *(ctx as *mut Vec<Camera>) };
        let text = |s| unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned();
        cameras.push(Camera {
            id: text(id),
            name: text(name),
        });
    }
    let mut cameras = Vec::new();
    // SAFETY: the callback only runs during the call.
    unsafe { rc_list_cameras(&mut cameras as *mut _ as *mut c_void, on_camera) };
    cameras
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn list_cameras() -> Vec<Camera> {
    Vec::new()
}

/// SystemTime includes laptop sleep. Native callbacks can run before the
/// worker sees a disconnect on wake, so check here as well as on recovery.
/// Only an explicit new capture gets a new window after expiry.
struct CaptureWindow(Option<SystemTime>);

#[cfg(debug_assertions)]
impl super::Snapshot {
    /// Simulate sleep in the headless call without changing the system clock
    /// or bypassing the normal expiry checks on callbacks and recovery.
    pub fn age_captures_for_test(&self, elapsed: Duration) {
        for sink in [&self.camera_sink, &self.screen_sink] {
            let sink = sink.upgrade().expect("expected a running capture");
            let mut window = sink.window.lock().unwrap();
            *window.0.as_mut().expect("capture already expired") -= elapsed;
        }
    }
}

impl CaptureWindow {
    fn check(&mut self, now: SystemTime, connected: bool) -> bool {
        const LIMIT: Duration = Duration::from_secs(120);
        if !self
            .0
            .is_some_and(|last| now.duration_since(last).is_ok_and(|gap| gap < LIMIT))
        {
            self.0 = None;
            return false;
        }
        if connected {
            self.0 = Some(now);
        }
        true
    }
}

/// Hold the last picture on the receiver without signalling a track mute.
/// A dismissed picker must never resume a later capture.
pub(crate) struct PickerPause(std::sync::Weak<Sink>);

impl Drop for PickerPause {
    fn drop(&mut self) {
        if let Some(sink) = self.0.upgrade() {
            // Let the window compositor dismiss the menu and drain queued frames.
            let mut pause = sink.pickers.lock().unwrap();
            pause.0 -= 1;
            pause.1 = Instant::now() + Duration::from_millis(500);
        }
    }
}

// The video source may already be published when a switch starts. Keep only
// the newest startup frame: a static window might never send another one.
enum Delivery {
    Starting(Option<CaptureBuffer>),
    Live,
}

/// Where a capture's output goes.
pub struct Sink {
    pub video: NativeVideoSource,
    /// Screen-share audio, as 10 ms chunks of 48 kHz mono.
    pub audio: Option<NativeAudioSource>,
    /// Frames delivered after pacing, for the stats log and the no-frames check.
    pub frames: AtomicU64,
    /// Frames libwebrtc's adapter refused.
    pub dropped: AtomicU64,
    /// A late driver can only write to its own slot, never to its replacement.
    pub(super) preview: Option<Arc<super::LocalPreview>>,
    // Number of source pickers covering this display and earliest resume time.
    pickers: Mutex<(usize, Instant)>,
    delivery: Mutex<Delivery>,
    latest: Mutex<Option<Frame>>,
    /// Screens can run at 120 fps or stop updating entirely. Move just
    /// the newest buffer to the sampler, including the last change before idle.
    pub(super) pending_screen: Option<Mutex<Option<CaptureBuffer>>>,
    /// Called once if capture stops on its own: a closed window, an unplugged
    /// camera, or revoked permission. Runs on a capture thread.
    on_end: Box<dyn Fn() + Send + Sync>,
    pub(super) ended: AtomicBool,
    stop: watch::Receiver<()>,
    #[cfg(target_os = "macos")]
    pending: Mutex<Vec<i16>>,
    window: Mutex<CaptureWindow>,
}

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
impl Sink {
    pub fn new(
        video: NativeVideoSource,
        audio: Option<NativeAudioSource>,
        stop: watch::Receiver<()>,
        ended: impl Fn() + Send + Sync + 'static,
    ) -> Sink {
        Sink {
            video,
            audio,
            frames: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            preview: None,
            pickers: Mutex::new((0, Instant::now())),
            delivery: Mutex::new(Delivery::Live),
            latest: Mutex::default(),
            pending_screen: None,
            on_end: Box::new(ended),
            ended: AtomicBool::new(false),
            stop,
            #[cfg(target_os = "macos")]
            pending: Mutex::default(),
            window: Mutex::new(CaptureWindow(Some(SystemTime::now()))),
        }
    }

    pub(super) fn current(&self, connected: bool) -> bool {
        self.window
            .lock()
            .unwrap()
            .check(SystemTime::now(), connected)
    }

    pub(super) fn active(&self) -> bool {
        !self.ended.load(Ordering::Acquire)
            && !self.stop.has_changed().unwrap_or(true)
            && self.current(false)
    }

    fn end(&self) {
        if !self.ended.swap(true, Ordering::AcqRel) {
            if let Some(preview) = &self.preview {
                preview.frames.send_replace(());
            }
            (self.on_end)();
        }
    }

    pub(super) fn pause_video(self: &Arc<Self>) -> PickerPause {
        self.pickers.lock().unwrap().0 += 1;
        PickerPause(Arc::downgrade(self))
    }

    pub(super) fn preview(&self) -> Option<Frame> {
        let preview = self.preview.as_ref()?;
        if !self.active()
            || self.pending_screen.is_some() && preview.screen_hidden.load(Ordering::Relaxed)
        {
            return None;
        }
        self.latest.lock().unwrap().clone()
    }

    /// A camera permission prompt can block the session worker while the
    /// screen is still live. Sample independently, without keeping it alive.
    pub(super) fn sample_screen(self: &Arc<Self>, period: Duration) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut sample = tokio::time::interval(period);
            sample.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                sample.tick().await;
                let Some(sink) = weak.upgrade().filter(|s| s.active()) else {
                    break;
                };
                let (Some(preview), Some(pending)) = (&sink.preview, &sink.pending_screen) else {
                    break;
                };
                if preview.screen_hidden.load(Ordering::Relaxed) {
                    continue;
                }
                let Some(buffer) = pending.lock().unwrap().take() else {
                    continue;
                };
                let thumbnail = Frame::thumbnail(buffer.as_ref(), false, 960);
                *sink.latest.lock().unwrap() = thumbnail;
                preview.frames.send_replace(());
            }
        });
    }

    fn video_paused(&self) -> bool {
        let (open, resume) = *self.pickers.lock().unwrap();
        open > 0 || Instant::now() < resume
    }

    pub(super) fn hold_until_ready(&mut self) {
        *self.delivery.get_mut().unwrap() = Delivery::Starting(None);
    }

    pub(super) fn start_delivery(&self) {
        let mut delivery = self.delivery.lock().unwrap();
        if let Delivery::Starting(Some(buffer)) = std::mem::replace(&mut *delivery, Delivery::Live)
        {
            // Serialize the initial frame with the driver so it cannot arrive out of order.
            self.deliver_video(buffer);
        }
    }

    fn video(&self, buffer: CaptureBuffer) {
        if let Delivery::Starting(pending) = &mut *self.delivery.lock().unwrap() {
            *pending = Some(buffer);
            return;
        }
        self.deliver_video(buffer);
    }

    fn deliver_video(&self, buffer: CaptureBuffer) {
        if !self.active() || self.preview.is_none() && self.video_paused() {
            return;
        }
        let index = self.frames.fetch_add(1, Ordering::Relaxed);
        let frame = VideoFrame::new(VideoRotation::VideoRotation0, buffer);
        if !self.video.capture_frame(&frame) {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        if let Some(pending) = &self.pending_screen {
            *pending.lock().unwrap() = Some(frame.buffer);
        } else if let Some(preview) = &self.preview
            && index.is_multiple_of(2)
            && self.active()
        {
            let mirror = preview.mirror.load(Ordering::Relaxed);
            let thumbnail = Frame::thumbnail(frame.buffer.as_ref(), mirror, 320);
            *self.latest.lock().unwrap() = thumbnail;
            preview.frames.send_replace(());
        }
    }

    fn audio(&self, samples: &[i16]) {
        if let Some(audio) = &self.audio
            && self.active()
            && matches!(*self.delivery.lock().unwrap(), Delivery::Live)
        {
            // With a zero-length queue libwebrtc takes each 10 ms chunk
            // synchronously. Nothing can drain into a later share.
            let frame = AudioFrame {
                data: samples.into(),
                sample_rate: RATE,
                num_channels: 1,
                samples_per_channel: CHUNK as u32,
            };
            let _ = audio.capture_frame(&frame).now_or_never();
        }
    }
}

#[cfg(target_os = "macos")]
extern "C" fn video_paused(ctx: *mut c_void) -> bool {
    // SAFETY: same lifetime as on_video; the capture drains its video queue on stop.
    unsafe { &*(ctx as *const Sink) }.video_paused()
}

#[cfg(target_os = "macos")]
extern "C" fn on_video(ctx: *mut c_void, pixel_buffer: *mut c_void) {
    // SAFETY: ctx is the Sink a Capture keeps alive until capture stops, and
    // Swift passed a +1 retained CVPixelBuffer, which from_cv_pixel_buffer
    // takes over. Swift wraps this call in an autorelease pool.
    let sink = unsafe { &*(ctx as *const Sink) };
    let buffer = unsafe { CaptureBuffer::from_cv_pixel_buffer(pixel_buffer) };
    sink.video(buffer);
}

#[cfg(target_os = "macos")]
extern "C" fn on_audio(ctx: *mut c_void, samples: *const f32, len: usize) {
    // SAFETY: as in on_video; Swift passes `len` valid mono float samples.
    let sink = unsafe { &*(ctx as *const Sink) };
    if !sink.active() {
        return;
    }
    let samples = unsafe { std::slice::from_raw_parts(samples, len) };
    let mut pending = sink.pending.lock().unwrap();
    pending.extend(
        samples
            .iter()
            .map(|s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16),
    );
    while pending.len() >= CHUNK {
        sink.audio(&pending[..CHUNK]);
        pending.drain(..CHUNK);
    }
}

#[cfg(target_os = "macos")]
extern "C" fn on_ended(ctx: *mut c_void) {
    // SAFETY: as in on_video.
    let sink = unsafe { &*(ctx as *const Sink) };
    sink.end();
}

/// A running capture. Drop cancels it; use [`Capture::stop`] to wait for
/// the native resources to close off the async runtime's threads.
pub struct Capture {
    #[cfg(target_os = "macos")]
    handle: *mut c_void,
    #[cfg(windows)]
    workers: Vec<tokio::sync::oneshot::Receiver<()>>,
    pub sink: Arc<Sink>,
}

/// The picker owns the receiver. Closing it or choosing another source stops
/// this capture, including while waiting for the first frame. No track is
/// created and the session's camera mirror setting never enters this path.
pub(crate) async fn preview(source: ShareSource, frames: tokio::sync::mpsc::Sender<Frame>) {
    let preset = Preset {
        name: "preview",
        width: 320,
        height: 180,
        fps: 10,
    };
    let (stop, stopped) = watch::channel(());
    let mut sink = Sink::new(NativeVideoSource::default(), None, stopped, || {});
    let preview = Arc::new(super::LocalPreview::default());
    let mut changes = preview.frames.subscribe();
    sink.preview = Some(preview);
    sink.pending_screen = Some(Mutex::default());
    let capture = tokio::select! {
        biased;
        _ = frames.closed() => return,
        result = Capture::screen(source, preset, ShareSound::Off, sink) => match result {
            Ok(capture) => capture,
            Err(_) => return,
        },
    };
    capture.sink.sample_screen(Duration::from_millis(100));
    let mut check = tokio::time::interval(Duration::from_secs(5));
    check.tick().await;
    loop {
        tokio::select! {
            _ = frames.closed() => break,
            _ = changes.changed() => {
                let Some(frame) = capture.sink.preview() else { break };
                if frames.send(frame).await.is_err() { break; }
            }
            // A static screen can go indefinitely without a second frame.
            _ = check.tick() => {
                if !capture.sink.current(true) || capture.sink.preview().is_none() { break; }
            }
        }
    }
    drop(frames);
    drop(stop);
    capture.stop().await;
}

// SAFETY: the Swift capture object may be stopped from any thread, and the
// handle is only used by Drop, which has the capture to itself. The sink is
// made of atomics, locks, and thread-safe libwebrtc handles.
#[cfg(target_os = "macos")]
unsafe impl Send for Capture {}
#[cfg(target_os = "macos")]
unsafe impl Sync for Capture {}

#[cfg(target_os = "macos")]
const ERROR_LEN: usize = 512;

#[cfg(target_os = "macos")]
impl Capture {
    /// Starts sharing `source`, scaled to fit the preset.
    pub async fn screen(
        source: ShareSource,
        preset: Preset,
        sound: ShareSound,
        sink: Sink,
    ) -> Result<Capture> {
        let (kind, id) = match source {
            ShareSource::Display(0) => return Err(anyhow!("Invalid display id")),
            ShareSource::Window(0) => return Err(anyhow!("Invalid window id")),
            ShareSource::Display(id) => (0, id),
            ShareSource::Window(id) => (1, id),
            ShareSource::Synthetic => (2, 0),
        };
        let (audio_kind, app) = match sound {
            ShareSound::Off => (0, 0),
            ShareSound::System => (1, 0),
            ShareSound::App(token) => (2, token),
        };
        Self::start(sink, move |ctx, error| unsafe {
            // SAFETY: ctx outlives the capture (see Capture::drop).
            rc_capture_start(
                kind,
                id,
                preset.width as i32,
                preset.height as i32,
                preset.fps as i32,
                audio_kind,
                app,
                ctx,
                on_video,
                video_paused,
                on_audio,
                on_ended,
                error,
                ERROR_LEN,
            )
        })
        .await
    }

    /// Starts the camera `id` (empty for the system default).
    pub async fn camera(id: String, preset: Preset, sink: Sink) -> Result<Capture> {
        if id == "ripcord:synthetic" {
            return Self::screen(ShareSource::Synthetic, preset, ShareSound::Off, sink).await;
        }
        let id = CString::new(id)?;
        Self::start(sink, move |ctx, error| unsafe {
            // SAFETY: as in Capture::screen.
            rc_camera_start(
                id.as_ptr(),
                preset.width as i32,
                preset.height as i32,
                preset.fps as i32,
                ctx,
                on_video,
                on_ended,
                error,
                ERROR_LEN,
            )
        })
        .await
    }

    async fn start(
        sink: Sink,
        start: impl FnOnce(*mut c_void, *mut c_char) -> *mut c_void + Send + 'static,
    ) -> Result<Capture> {
        tokio::task::spawn_blocking(move || {
            let sink = Arc::new(sink);
            let mut error = vec![0 as c_char; ERROR_LEN];
            let handle = start(Arc::as_ptr(&sink) as *mut c_void, error.as_mut_ptr());
            if handle.is_null() {
                let message = unsafe { CStr::from_ptr(error.as_ptr()) }
                    .to_string_lossy()
                    .into_owned();
                return Err(anyhow!(message));
            }
            Ok(Capture { handle, sink })
        })
        .await?
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
impl Capture {
    pub async fn screen(
        source: ShareSource,
        preset: Preset,
        _: ShareSound,
        sink: Sink,
    ) -> Result<Capture> {
        if source != ShareSource::Synthetic {
            return Err(anyhow!("Screen sharing is unavailable on this platform."));
        }
        let sink = Arc::new(sink);
        let worker = sink.clone();
        tokio::task::spawn_blocking(move || synthetic(&worker, preset));
        Ok(Capture { sink })
    }

    pub async fn camera(id: String, preset: Preset, sink: Sink) -> Result<Capture> {
        if id == "ripcord:synthetic" {
            return Self::screen(ShareSource::Synthetic, preset, ShareSound::Off, sink).await;
        }
        Err(anyhow!("Camera capture is unavailable on this platform."))
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
impl Drop for Capture {
    fn drop(&mut self) {
        self.sink.ended.store(true, Ordering::Release);
    }
}

// Exercise the same LiveKit and stop paths without opening any real device.
#[cfg(not(target_os = "macos"))]
fn synthetic(sink: &Sink, preset: Preset) {
    use livekit::webrtc::video_frame::I420Buffer;
    use std::time::Instant;
    let tone: Vec<i16> = (0..CHUNK)
        .map(|i| ((i as f32 * std::f32::consts::PI / 40.).sin() * 10_000.) as i16)
        .collect();
    let period = Duration::from_secs_f64(1. / f64::from(preset.fps));
    let mut video_due = Instant::now();
    let mut audio_due = video_due;
    let mut row = 0;
    while sink.active() {
        let now = Instant::now();
        if sink.audio.is_some() && now >= audio_due {
            sink.audio(&tone);
            audio_due = audio_due.max(now - Duration::from_millis(10)) + Duration::from_millis(10);
        }
        if now >= video_due {
            let mut buffer = I420Buffer::new(preset.width, preset.height);
            let stride = buffer.strides().0 as usize;
            let (y, u, v) = buffer.data_mut();
            y.fill(64);
            y[row * stride..(row + 1) * stride].fill(220);
            row = (row + 3) % preset.height as usize;
            u.fill(128);
            v.fill(128);
            // An orange top-left corner makes preview orientation visible.
            if sink.preview.is_some() {
                for (plane, width, value) in
                    [(y, stride, 170), (u, stride / 2, 48), (v, stride / 2, 178)]
                {
                    let rows = plane.len() / width / 3;
                    for line in plane.chunks_exact_mut(width).take(rows) {
                        line[..width / 4].fill(value);
                    }
                }
            }
            sink.video(buffer);
            video_due = video_due.max(now - period) + period;
        }
        let next = if sink.audio.is_some() {
            audio_due.min(video_due)
        } else {
            video_due
        };
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
}

#[cfg(not(windows))]
impl Capture {
    /// Stops capture off the async runtime's threads.
    pub async fn stop(self) {
        let _ = tokio::task::spawn_blocking(move || drop(self)).await;
    }
}

#[cfg(target_os = "macos")]
impl Drop for Capture {
    fn drop(&mut self) {
        // SAFETY: the handle came from a start function and is stopped once;
        // the sink is freed only after this returns.
        unsafe { rc_capture_stop(self.handle) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_expires_at_two_minutes_even_if_wake_looks_connected() {
        let start = SystemTime::UNIX_EPOCH;
        let mut capture = CaptureWindow(Some(start));
        assert!(capture.check(start + Duration::from_secs(65), false));
        assert!(capture.check(start + Duration::from_millis(119_999), false));
        assert!(!capture.check(start + Duration::from_secs(120), true));
        assert!(!capture.check(start + Duration::from_secs(121), true));

        let mut live = CaptureWindow(Some(start));
        assert!(live.check(start + Duration::from_secs(65), true));
        assert!(live.check(start + Duration::from_secs(130), true));
        assert!(!live.check(start + Duration::from_secs(3600), false));
    }
}
