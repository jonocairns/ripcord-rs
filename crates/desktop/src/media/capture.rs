//! Screen, window and camera capture on macOS, from `capture.swift` over its
//! C ABI. Captured frames go straight into a [`NativeVideoSource`] with no
//! copy; screen-share audio goes to an audio track's sender as 10 ms chunks.
//!
//! Other platforms have no capture yet: [`SUPPORTED`] is false, nothing is
//! listed, and starting a capture fails. See docs/c4-desktop-packaging.md.

#[cfg(target_os = "macos")]
use std::{
    ffi::{CStr, CString, c_char, c_void},
    sync::atomic::Ordering,
};
use std::{
    sync::{Mutex, atomic::AtomicU64},
    time::{Duration, SystemTime},
};

use anyhow::{Result, anyhow};
#[cfg(target_os = "macos")]
use livekit::webrtc::video_frame::{VideoFrame, VideoRotation, native::NativeBuffer};
use livekit::webrtc::video_source::native::NativeVideoSource;

#[cfg(target_os = "macos")]
use super::audio::CHUNK;
use super::audio::PcmSender;
use super::{Preset, ShareSource};

/// Whether this platform can share a screen or window or send a camera.
pub const SUPPORTED: bool = cfg!(target_os = "macos");

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn rc_list_sources(
        ctx: *mut c_void,
        on_source: extern "C" fn(*mut c_void, i32, u32, *const c_char),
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
        audio: bool,
        ctx: *mut c_void,
        on_video: extern "C" fn(*mut c_void, *mut c_void),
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
pub fn list_sources() -> Option<Vec<Source>> {
    extern "C" fn on_source(ctx: *mut c_void, kind: i32, id: u32, name: *const c_char) {
        // SAFETY: ctx is the Vec below, alive for the call; name is a C string.
        let sources = unsafe { &mut *(ctx as *mut Vec<Source>) };
        let name = unsafe { CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned();
        let source = match kind {
            0 => ShareSource::Display(id),
            _ => ShareSource::Window(id),
        };
        sources.push(Source { source, name });
    }
    let mut sources = Vec::new();
    // SAFETY: the callback only runs during the call.
    let ok = unsafe { rc_list_sources(&mut sources as *mut _ as *mut c_void, on_source) };
    ok.then_some(sources)
}

#[cfg(not(target_os = "macos"))]
pub fn list_sources() -> Option<Vec<Source>> {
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

#[cfg(not(target_os = "macos"))]
pub fn list_cameras() -> Vec<Camera> {
    Vec::new()
}

/// SystemTime includes laptop sleep. Native callbacks can run before the
/// worker sees a disconnect on wake, so check here as well as on recovery.
/// Only an explicit new capture gets a new window after expiry.
struct CaptureWindow(Option<SystemTime>);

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

/// Where a capture's output goes.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct Sink {
    pub video: NativeVideoSource,
    /// Screen-share audio, as 10 ms chunks of 48 kHz mono.
    pub audio: Option<PcmSender>,
    /// Frames delivered after pacing, for the stats log and the no-frames check.
    pub frames: AtomicU64,
    /// Frames libwebrtc's adapter refused.
    pub dropped: AtomicU64,
    /// Called once if capture stops on its own: a closed window, an unplugged
    /// camera, or revoked permission. Runs on a capture thread.
    pub ended: Box<dyn Fn() + Send + Sync>,
    pending: Mutex<Vec<i16>>,
    window: Mutex<CaptureWindow>,
}

impl Sink {
    pub fn new(
        video: NativeVideoSource,
        audio: Option<PcmSender>,
        ended: impl Fn() + Send + Sync + 'static,
    ) -> Sink {
        Sink {
            video,
            audio,
            frames: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            ended: Box::new(ended),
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
}

#[cfg(target_os = "macos")]
extern "C" fn on_video(ctx: *mut c_void, pixel_buffer: *mut c_void) {
    // SAFETY: ctx is the Sink a Capture keeps alive until capture stops, and
    // Swift passed a +1 retained CVPixelBuffer, which from_cv_pixel_buffer
    // takes over. Swift wraps this call in an autorelease pool.
    let sink = unsafe { &*(ctx as *const Sink) };
    let buffer = unsafe { NativeBuffer::from_cv_pixel_buffer(pixel_buffer) };
    if !sink.current(false) {
        return;
    }
    sink.frames.fetch_add(1, Ordering::Relaxed);
    if !sink
        .video
        .capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, buffer))
    {
        sink.dropped.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(target_os = "macos")]
extern "C" fn on_audio(ctx: *mut c_void, samples: *const f32, len: usize) {
    // SAFETY: as in on_video; Swift passes `len` valid mono float samples.
    let sink = unsafe { &*(ctx as *const Sink) };
    let Some(audio) = &sink.audio else { return };
    if !sink.current(false) {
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
        let _ = audio.send(pending.drain(..CHUNK).collect());
    }
}

#[cfg(target_os = "macos")]
extern "C" fn on_ended(ctx: *mut c_void) {
    // SAFETY: as in on_video.
    let sink = unsafe { &*(ctx as *const Sink) };
    (sink.ended)();
}

/// A running capture. Dropping it stops capture, blocking until no callback
/// can run, so drop it with [`Capture::stop`] in async code.
pub struct Capture {
    #[cfg(target_os = "macos")]
    handle: *mut c_void,
    pub sink: Box<Sink>,
}

// SAFETY: the Swift capture object may be stopped from any thread, and the
// handle is only used by Drop, which has the capture to itself. The sink is
// made of atomics, locks, and thread-safe libwebrtc handles.
unsafe impl Send for Capture {}
unsafe impl Sync for Capture {}

#[cfg(target_os = "macos")]
const ERROR_LEN: usize = 512;

#[cfg(target_os = "macos")]
impl Capture {
    /// Starts sharing `source`, scaled to fit the preset.
    pub async fn screen(
        source: ShareSource,
        preset: Preset,
        with_audio: bool,
        sink: Sink,
    ) -> Result<Capture> {
        let (kind, id) = match source {
            ShareSource::Window(0) => return Err(anyhow!("Invalid window id")),
            ShareSource::Display(id) => (0, id),
            ShareSource::Window(id) => (1, id),
            ShareSource::Synthetic => (2, 0),
        };
        Self::start(sink, move |ctx, error| unsafe {
            // SAFETY: ctx outlives the capture (see Capture::drop).
            rc_capture_start(
                kind,
                id,
                preset.width as i32,
                preset.height as i32,
                preset.fps as i32,
                with_audio,
                ctx,
                on_video,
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
            return Self::screen(ShareSource::Synthetic, preset, false, sink).await;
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
        let sink = Box::new(sink);
        let ctx = SendPtr(&*sink as *const Sink as *mut c_void);
        let (handle, error) = tokio::task::spawn_blocking(move || {
            let ctx = ctx;
            let mut error = vec![0 as c_char; ERROR_LEN];
            let handle = start(ctx.0, error.as_mut_ptr());
            let message = unsafe { CStr::from_ptr(error.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            (SendPtr(handle), message)
        })
        .await?;
        if handle.0.is_null() {
            return Err(anyhow!(error));
        }
        Ok(Capture {
            handle: handle.0,
            sink,
        })
    }
}

#[cfg(not(target_os = "macos"))]
impl Capture {
    pub async fn screen(_: ShareSource, _: Preset, _: bool, _: Sink) -> Result<Capture> {
        Err(anyhow!("Screen sharing works only on macOS for now."))
    }

    pub async fn camera(_: String, _: Preset, _: Sink) -> Result<Capture> {
        Err(anyhow!("The camera works only on macOS for now."))
    }
}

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

#[cfg(target_os = "macos")]
struct SendPtr(*mut c_void);
// SAFETY: only moved to the blocking thread that uses it.
#[cfg(target_os = "macos")]
unsafe impl Send for SendPtr {}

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
