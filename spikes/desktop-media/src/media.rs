//! Joins the room, publishes the mic and the screen share, renders remote shares,
//! and logs the numbers the spike measures (receiver fps, encoder fps, RSS).

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use futures::StreamExt;
use livekit::options::{DegradationPreference, VideoCodec, VideoEncoding};
use livekit::prelude::*;
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use livekit::webrtc::stats::RtcStats;
use livekit::webrtc::video_frame::native::NativeBuffer;
use livekit::webrtc::video_frame::{VideoFrame, VideoRotation};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_source::{RtcVideoSource, VideoResolution};
use livekit::webrtc::video_stream::native::NativeVideoStream;
use objc2::rc::autoreleasepool;
use objc2_core_foundation::CFRetained;
use objc2_core_video::CVPixelBuffer;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::audio::{self, Audio};
use crate::{Args, room_options, token};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preset {
    pub name: &'static str,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u64,
}

pub const P1440_30: Preset = Preset {
    name: "1440p30",
    width: 2560,
    height: 1440,
    fps: 30,
    bitrate: 8_000_000,
};
pub const P1080_60: Preset = Preset {
    name: "1080p60",
    width: 1920,
    height: 1080,
    fps: 60,
    bitrate: 8_000_000,
};

pub enum Cmd {
    Share(Preset),
    Stop,
}

/// A decoded remote frame, ready for GPUI's surface element.
pub struct Frame(pub CFRetained<CVPixelBuffer>);
// SAFETY: CVPixelBuffer is a reference-counted CoreFoundation object that is safe to
// hand between threads; this one is never written after decode.
unsafe impl Send for Frame {}

#[derive(Default)]
pub struct UiState {
    pub frame: Option<Frame>,
    pub status: Vec<String>,
    pub sharing: Option<Preset>,
}

pub struct Ui {
    pub state: Mutex<UiState>,
    pub dirty: AtomicBool,
}

impl Ui {
    fn update(&self, f: impl FnOnce(&mut UiState)) {
        f(&mut self.state.lock().unwrap());
        self.dirty.store(true, Ordering::Release);
    }
}

pub fn rss_mb() -> (f64, f64) {
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: proc_pid_rusage writes a rusage_info_v2 into the buffer we pass.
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

unsafe extern "C" {
    fn rc_capture_start(
        width: i32,
        height: i32,
        fps: i32,
        synthetic: bool,
        ctx: *mut c_void,
        on_video: extern "C" fn(*mut c_void, *mut c_void),
        on_audio: extern "C" fn(*mut c_void, *const f32, usize),
    ) -> *mut c_void;
    fn rc_capture_stop(handle: *mut c_void);
}

struct ShareCtx {
    video: NativeVideoSource,
    audio_tx: audio::PcmSender,
    pending: Mutex<Vec<i16>>,
}

extern "C" fn on_video(ctx: *mut c_void, pixel_buffer: *mut c_void) {
    // SAFETY: ctx is the ShareCtx that outlives the capture, and Swift passed us a +1
    // retained CVPixelBuffer, which from_cv_pixel_buffer takes over.
    let ctx = unsafe { &*(ctx as *const ShareCtx) };
    let buffer = unsafe { NativeBuffer::from_cv_pixel_buffer(pixel_buffer) };
    ctx.video
        .capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, buffer));
}

extern "C" fn on_audio(ctx: *mut c_void, samples: *const f32, len: usize) {
    // SAFETY: as above; Swift passes `len` valid mono float samples.
    let ctx = unsafe { &*(ctx as *const ShareCtx) };
    let samples = unsafe { std::slice::from_raw_parts(samples, len) };
    let mut pending = ctx.pending.lock().unwrap();
    pending.extend(
        samples
            .iter()
            .map(|s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16),
    );
    while pending.len() >= audio::CHUNK {
        let _ = ctx.audio_tx.send(pending.drain(..audio::CHUNK).collect());
    }
}

struct Handle(*mut c_void);
// SAFETY: the Swift capture object is only started and stopped, from any thread.
unsafe impl Send for Handle {}

/// A published screen share: display video plus the screen-share-audio track.
struct Share {
    handle: Handle,
    ctx: Box<ShareCtx>,
    video: LocalVideoTrack,
    audio_sid: TrackSid,
}

impl Share {
    async fn start(room: &Room, preset: Preset, synthetic: bool) -> Result<Self> {
        let video = NativeVideoSource::new(
            VideoResolution {
                width: preset.width,
                height: preset.height,
            },
            true,
        );
        let (audio_tx, audio_sid) =
            audio::publish_pcm(room, "screen-audio", TrackSource::ScreenshareAudio).await?;
        let ctx = Box::new(ShareCtx {
            video: video.clone(),
            audio_tx,
            pending: Mutex::default(),
        });
        let ctx_ptr = Handle(&*ctx as *const ShareCtx as *mut c_void);
        let handle = tokio::task::spawn_blocking(move || {
            let ctx_ptr = ctx_ptr;
            // SAFETY: ctx stays alive until rc_capture_stop returns (see Share::stop).
            Handle(unsafe {
                rc_capture_start(
                    preset.width as i32,
                    preset.height as i32,
                    preset.fps as i32,
                    synthetic,
                    ctx_ptr.0,
                    on_video,
                    on_audio,
                )
            })
        })
        .await?;
        if handle.0.is_null() {
            return Err(anyhow!(
                "screen capture failed to start (see [rccapture] on stderr)"
            ));
        }

        let participant = room.local_participant();
        let video_track =
            LocalVideoTrack::create_video_track("screen", RtcVideoSource::Native(video));
        participant
            .publish_track(
                LocalTrack::Video(video_track.clone()),
                TrackPublishOptions {
                    source: TrackSource::Screenshare,
                    video_codec: VideoCodec::H264,
                    simulcast: false,
                    video_encoding: Some(VideoEncoding {
                        max_bitrate: preset.bitrate,
                        max_framerate: preset.fps as f64,
                    }),
                    // The default for screen shares (MaintainResolution) lets libwebrtc's
                    // CPU overuse detector halve the frame rate under system load, even
                    // with VideoToolbox doing the encode. Fixed presets should hold both.
                    degradation_preference: Some(
                        DegradationPreference::MaintainFramerateAndResolution,
                    ),
                    ..Default::default()
                },
            )
            .await?;
        Ok(Self {
            handle,
            ctx,
            video: video_track,
            audio_sid,
        })
    }

    /// Stops capture first, then unpublishes both tracks.
    async fn stop(self, room: &Room) -> Result<()> {
        let handle = self.handle;
        // SAFETY: the handle came from rc_capture_start and is stopped once.
        tokio::task::spawn_blocking(move || {
            let handle = handle;
            unsafe { rc_capture_stop(handle.0) }
        })
        .await?;
        drop(self.ctx);
        let participant = room.local_participant();
        // Either track may already be gone if the server revoked screen sharing.
        let _ = participant.unpublish_track(&self.video.sid()).await;
        let _ = participant.unpublish_track(&self.audio_sid).await;
        Ok(())
    }
}

pub async fn run(args: Args, ui: Arc<Ui>, mut cmds: UnboundedReceiver<Cmd>) -> Result<()> {
    let (room, mut events) = Room::connect(
        &args.url,
        &token(&args.identity, &args.room),
        room_options(),
    )
    .await?;
    let room = Arc::new(room);
    println!("JOINED room={} identity={}", args.room, args.identity);

    let audio = if args.mic {
        Some(Arc::new(Audio::start(&room, &args).await?))
    } else {
        None
    };
    let watched: Arc<Mutex<Vec<RemoteVideoTrack>>> = Arc::default();

    // Room events: play remote audio, render remote screen shares.
    let (ev_watched, ev_ui, ev_audio) = (watched.clone(), ui.clone(), audio.clone());
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            match event {
                RoomEvent::TrackSubscribed {
                    track: RemoteTrack::Audio(track),
                    publication,
                    ..
                } => {
                    if publication.source() == TrackSource::ScreenshareAudio {
                        meter_share_audio(track.clone());
                    }
                    if let Some(audio) = &ev_audio {
                        audio.play(track);
                    }
                }
                RoomEvent::TrackSubscribed {
                    track: RemoteTrack::Video(track),
                    publication,
                    participant,
                } => {
                    println!(
                        "SUBSCRIBED video from {} ({:?})",
                        participant.identity(),
                        publication.source()
                    );
                    ev_watched.lock().unwrap().push(track.clone());
                    render_video(track, ev_ui.clone());
                }
                RoomEvent::ParticipantPermissionChanged {
                    participant: Participant::Local(local),
                    permission,
                } => {
                    // LiveKit stops forwarding a revoked source, but the SDK keeps the
                    // publication and republishes it on its next full reconnect.
                    let allowed = permission
                        .map(|p| p.can_publish_sources)
                        .unwrap_or_default();
                    for (sid, publication) in local.track_publications() {
                        let source = match publication.source() {
                            TrackSource::Camera => 1,
                            TrackSource::Microphone => 2,
                            TrackSource::Screenshare => 3,
                            TrackSource::ScreenshareAudio => 4,
                            TrackSource::Unknown => 0,
                        };
                        if !allowed.contains(&source) {
                            println!("REVOKED {:?}; unpublishing", publication.source());
                            let _ = local.unpublish_track(&sid).await;
                        }
                    }
                }
                RoomEvent::TrackUnsubscribed {
                    track: RemoteTrack::Video(track),
                    ..
                } => {
                    ev_watched
                        .lock()
                        .unwrap()
                        .retain(|t| t.sid() != track.sid());
                }
                _ => {}
            }
        }
    });

    tokio::spawn(stats_loop(room.clone(), watched, ui.clone()));

    let mut share: Option<Share> = None;
    if args.cycles > 0 {
        let preset = args.share.unwrap_or(P1080_60);
        tokio::time::sleep(Duration::from_secs(5)).await;
        let (rss0, fp0) = rss_mb();
        println!("CYCLE 0 rss_mb={rss0:.1} footprint_mb={fp0:.1}");
        for cycle in 1..=args.cycles {
            let started = Share::start(&room, preset, args.synthetic).await?;
            ui.update(|s| s.sharing = Some(preset));
            tokio::time::sleep(Duration::from_secs(5)).await;
            started.stop(&room).await?;
            ui.update(|s| s.sharing = None);
            tokio::time::sleep(Duration::from_secs(2)).await;
            let (rss, fp) = rss_mb();
            println!(
                "CYCLE {cycle} rss_mb={rss:.1} delta_mb={:+.1} footprint_mb={fp:.1} footprint_delta_mb={:+.1}",
                rss - rss0,
                fp - fp0
            );
        }
    } else if let Some(preset) = args.share {
        share = Some(Share::start(&room, preset, args.synthetic).await?);
        ui.update(|s| s.sharing = Some(preset));
    }

    while let Some(cmd) = cmds.recv().await {
        if let Some(current) = share.take() {
            current.stop(&room).await?;
            ui.update(|s| s.sharing = None);
        }
        if let Cmd::Share(preset) = cmd {
            match Share::start(&room, preset, args.synthetic).await {
                Ok(started) => {
                    share = Some(started);
                    ui.update(|s| s.sharing = Some(preset));
                }
                Err(error) => eprintln!("share failed: {error:#}"),
            }
        }
    }
    Ok(())
}

/// Logs the level of a received screen-share-audio track every 2 s, to show app or
/// system audio arriving.
fn meter_share_audio(track: RemoteAudioTrack) {
    tokio::spawn(async move {
        let mut stream = NativeAudioStream::new(track.rtc_track(), audio::RATE as i32, 1);
        let (mut count, mut sum, mut peak) = (0usize, 0f64, 0f64);
        while let Some(frame) = stream.next().await {
            for &sample in frame.data.iter() {
                let x = sample as f64 / i16::MAX as f64;
                sum += x * x;
                peak = peak.max(x.abs());
                count += 1;
            }
            if count >= audio::RATE as usize * 2 {
                let rms = 10.0 * (sum / count as f64).max(1e-10).log10();
                let peak_db = 20.0 * peak.max(1e-5).log10();
                println!("SHAREAUDIO rms_dbfs={rms:.1} peak_dbfs={peak_db:.1}");
                (count, sum, peak) = (0, 0.0, 0.0);
            }
        }
    });
}

fn render_video(track: RemoteVideoTrack, ui: Arc<Ui>) {
    tokio::spawn(async move {
        let mut stream = NativeVideoStream::new(track.rtc_track());
        let mut warned = false;
        while let Some(frame) = stream.next().await {
            // get_cv_pixel_buffer goes through libwebrtc's Objective-C bridge, which
            // autoreleases; without a pool on this thread every decoded frame leaks
            // (as IOSurfaces charged to VTDecoderXPCService, not to this process).
            let retained = autoreleasepool(|_| {
                let pixel_buffer = frame.buffer.as_native().map(|b| b.get_cv_pixel_buffer());
                pixel_buffer
                    .and_then(|p| NonNull::new(p as *mut CVPixelBuffer))
                    // SAFETY: a valid CVPixelBuffer owned by the frame; retain takes our own reference.
                    .map(|ptr| unsafe { CFRetained::retain(ptr) })
            });
            match retained {
                Some(buffer) => ui.update(|s| s.frame = Some(Frame(buffer))),
                None if !warned => {
                    warned = true;
                    eprintln!(
                        "decoded frame is not a CVPixelBuffer ({:?})",
                        frame.buffer.buffer_type()
                    );
                }
                None => {}
            }
        }
        ui.update(|s| s.frame = None);
    });
}

/// Every 2 s: receiver fps for watched shares, encoder fps for our own, and RSS.
async fn stats_loop(room: Arc<Room>, watched: Arc<Mutex<Vec<RemoteVideoTrack>>>, ui: Arc<Ui>) {
    let mut last: Option<(Instant, u32)> = None;
    let started = Instant::now();
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let mut lines = Vec::new();
        let tracks = watched.lock().unwrap().clone();
        for track in tracks {
            let Ok(stats) = track.get_stats().await else {
                continue;
            };
            for stat in stats {
                let RtcStats::InboundRtp(s) = stat else {
                    continue;
                };
                if s.stream.kind != "video" {
                    continue;
                }
                let now = Instant::now();
                let decoded = s.inbound.frames_decoded;
                let fps = last
                    .map(|(t, f)| {
                        decoded.saturating_sub(f) as f64 / now.duration_since(t).as_secs_f64()
                    })
                    .unwrap_or(0.0);
                last = Some((now, decoded));
                lines.push(format!(
                    "STATS recv t={:.0}s fps={fps:.1} stats_fps={:.1} {}x{} decoder={} freezes={} dropped={} lost={}",
                    started.elapsed().as_secs_f64(),
                    s.inbound.frames_per_second,
                    s.inbound.frame_width,
                    s.inbound.frame_height,
                    s.inbound.decoder_implementation,
                    s.inbound.freeze_count,
                    s.inbound.frames_dropped,
                    s.received.packets_lost,
                ));
            }
        }
        for publication in room.local_participant().track_publications().values() {
            let Some(LocalTrack::Video(track)) = publication.track() else {
                continue;
            };
            let Ok(stats) = track.get_stats().await else {
                continue;
            };
            for stat in stats {
                let RtcStats::OutboundRtp(s) = stat else {
                    continue;
                };
                lines.push(format!(
                    "STATS send fps={:.1} {}x{} encoder={} limit={:?} kbps_target={:.0}",
                    s.outbound.frames_per_second,
                    s.outbound.frame_width,
                    s.outbound.frame_height,
                    s.outbound.encoder_implementation,
                    s.outbound.quality_limitation_reason,
                    s.outbound.target_bitrate / 1000.0,
                ));
            }
        }
        let (rss, footprint) = rss_mb();
        lines.push(format!(
            "RSS t={:.0}s rss_mb={rss:.1} footprint_mb={footprint:.1} participants={}",
            started.elapsed().as_secs_f64(),
            room.remote_participants().len() + 1
        ));
        for line in &lines {
            println!("{line}");
        }
        ui.update(|s| s.status = lines);
    }
}
