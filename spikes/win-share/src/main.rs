//! Windows screen-share encode spike. See docs/spike-win-share.md.
//!
//! Captures the screen or a window through libwebrtc's DesktopCapturer (which
//! uses Windows.Graphics.Capture), converts each frame to I420 on the CPU, and
//! publishes it as one H.264 layer. The encoder is the Media Foundation
//! hardware encoder from livekit/rust-sdks#1282, or libwebrtc's software one
//! with LK_DISABLE_MF=1. A viewer subscribes and reports what arrives.
//!
//!   win-share list
//!   win-share share [--preset 1080p60|1440p30] [--display N | --window TEXT]
//!                   [--duration S] [--bitrate BPS] [--cycles N]
//!                   [--encoder auto|hardware|software]
//!   win-share view  [--duration S]
//!   common flags:   [--url ws://127.0.0.1:7880] [--room spike]
//!
//! It needs `livekit-server --dev` (key `devkey`, secret `secret`).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use futures::StreamExt;
use livekit::options::{
    DegradationPreference, TrackPublishOptions, VideoCodec, VideoEncoderBackend, VideoEncoding,
};
use livekit::prelude::*;
use livekit::webrtc::desktop_capturer::{
    CaptureSource, DesktopCaptureSourceType, DesktopCapturer, DesktopCapturerOptions, DesktopFrame,
};
use livekit::webrtc::native::yuv_helper;
use livekit::webrtc::stats::RtcStats;
use livekit::webrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_source::{RtcVideoSource, VideoResolution};
use livekit::webrtc::video_stream::native::NativeVideoStream;
use livekit_api::access_token::{AccessToken, VideoGrants};

#[derive(Clone, Copy)]
struct Preset {
    name: &'static str,
    width: u32,
    height: u32,
    fps: u32,
}

const PRESETS: [Preset; 2] = [
    Preset {
        name: "1080p60",
        width: 1920,
        height: 1080,
        fps: 60,
    },
    Preset {
        name: "1440p30",
        width: 2560,
        height: 1440,
        fps: 30,
    },
];

/// v2.8's ceiling for both share presets.
const DEFAULT_BITRATE: u64 = 14_000_000;

#[derive(Clone)]
struct Args {
    mode: String,
    url: String,
    room: String,
    preset: Preset,
    display: usize,
    window: Option<String>,
    duration: u64,
    bitrate: u64,
    cycles: u32,
    encoder: VideoEncoderBackend,
}

fn parse_args() -> Result<Args> {
    let mut it = std::env::args().skip(1);
    let mode = it.next().unwrap_or_default();
    let mut args = Args {
        mode,
        url: "ws://127.0.0.1:7880".into(),
        room: "spike".into(),
        preset: PRESETS[0],
        display: 0,
        window: None,
        duration: 600,
        bitrate: DEFAULT_BITRATE,
        cycles: 0,
        encoder: VideoEncoderBackend::Auto,
    };
    while let Some(flag) = it.next() {
        let mut value = || it.next().ok_or_else(|| anyhow!("{flag} needs a value"));
        match flag.as_str() {
            "--url" => args.url = value()?,
            "--room" => args.room = value()?,
            "--preset" => {
                let name = value()?;
                args.preset = *PRESETS
                    .iter()
                    .find(|p| p.name == name)
                    .ok_or_else(|| anyhow!("unknown preset {name}"))?;
            }
            "--display" => args.display = value()?.parse()?,
            "--window" => args.window = Some(value()?),
            "--duration" => args.duration = value()?.parse()?,
            "--bitrate" => args.bitrate = value()?.parse()?,
            "--cycles" => args.cycles = value()?.parse()?,
            "--encoder" => {
                args.encoder = match value()?.as_str() {
                    "auto" => VideoEncoderBackend::Auto,
                    "hardware" => VideoEncoderBackend::Hardware,
                    "software" => VideoEncoderBackend::Software,
                    other => bail!("unknown encoder {other}"),
                }
            }
            other => bail!("unknown flag {other}"),
        }
    }
    Ok(args)
}

fn token(identity: &str, room: &str) -> String {
    AccessToken::with_api_key("devkey", "secret")
        .with_identity(identity)
        .with_grants(VideoGrants {
            room_join: true,
            room: room.into(),
            can_publish: Some(true),
            can_subscribe: Some(true),
            ..Default::default()
        })
        .to_jwt()
        .expect("token")
}

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::init();
    let args = parse_args()?;
    let mf = if std::env::var_os("LK_DISABLE_MF").is_some_and(|v| !v.is_empty() && v != "0") {
        "off (LK_DISABLE_MF)"
    } else {
        "on"
    };
    let available: Vec<_> = VideoEncoderBackend::list_available().into_iter().collect();
    println!(
        "CONFIG mode={} media_foundation={mf} encoder={:?} available={available:?}",
        args.mode, args.encoder
    );
    match args.mode.as_str() {
        "list" => list(),
        "share" => share(args).await,
        "view" => view(args).await,
        _ => bail!("usage: win-share list | share [flags] | view [flags]"),
    }
}

fn list() -> Result<()> {
    for (kind, source_type) in [
        ("display", DesktopCaptureSourceType::Screen),
        ("window", DesktopCaptureSourceType::Window),
    ] {
        let capturer = DesktopCapturer::new(DesktopCapturerOptions::new(source_type))
            .ok_or_else(|| anyhow!("no {kind} capturer"))?;
        for (i, source) in capturer.get_source_list().iter().enumerate() {
            println!("{kind} {i}: id={} {:?}", source.id(), source.title());
        }
    }
    Ok(())
}

// ---- Sharing ----

/// Frame counts and the time spent converting, shared with the stats loop.
#[derive(Default)]
struct CaptureCounters {
    frames: AtomicU64,
    convert_us: AtomicU64,
    errors: AtomicU64,
    size: Mutex<(i32, i32)>,
}

/// Runs DesktopCapturer on its own thread, pulling a frame every 1/fps.
struct Capture {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Capture {
    fn start(
        args: &Args,
        source: NativeVideoSource,
        counters: Arc<CaptureCounters>,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<String>>();
        let (preset, display, window) = (args.preset, args.display, args.window.clone());
        let thread_stop = stop.clone();
        let thread = std::thread::spawn(move || {
            let source_type = if window.is_some() {
                DesktopCaptureSourceType::Window
            } else {
                DesktopCaptureSourceType::Screen
            };
            let Some(mut capturer) = DesktopCapturer::new(DesktopCapturerOptions::new(source_type))
            else {
                let _ = ready_tx.send(Err(anyhow!("DesktopCapturer::new failed")));
                return;
            };
            let sources = capturer.get_source_list();
            let chosen: Option<CaptureSource> = match &window {
                Some(text) => sources
                    .into_iter()
                    .find(|s| s.title().to_lowercase().contains(&text.to_lowercase())),
                None => sources.into_iter().nth(display),
            };
            let Some(chosen) = chosen else {
                let _ = ready_tx.send(Err(anyhow!("no matching capture source; try `list`")));
                return;
            };
            let _ = ready_tx.send(Ok(format!("{:?} (id {})", chosen.title(), chosen.id())));

            let started = Instant::now();
            capturer.start_capture(Some(chosen), move |result| match result {
                Ok(frame) => {
                    let t = Instant::now();
                    let buffer = to_i420(&frame, preset);
                    counters
                        .convert_us
                        .fetch_add(t.elapsed().as_micros() as u64, Ordering::Relaxed);
                    counters.frames.fetch_add(1, Ordering::Relaxed);
                    *counters.size.lock().unwrap() = (frame.width(), frame.height());
                    source.capture_frame(&VideoFrame {
                        rotation: VideoRotation::VideoRotation0,
                        timestamp_us: started.elapsed().as_micros() as i64,
                        frame_metadata: None,
                        buffer,
                    });
                }
                Err(_) => {
                    counters.errors.fetch_add(1, Ordering::Relaxed);
                }
            });

            // Pull frames on a fixed cadence, catching up rather than drifting.
            let interval = Duration::from_secs_f64(1.0 / preset.fps as f64);
            let mut next = Instant::now();
            while !thread_stop.load(Ordering::Relaxed) {
                capturer.capture_frame();
                next += interval;
                let now = Instant::now();
                if next > now {
                    std::thread::sleep(next - now);
                } else {
                    next = now;
                }
            }
        });
        let picked = ready_rx.recv().context("capture thread exited")??;
        println!("CAPTURE source={picked}");
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// BGRA (libyuv's "ARGB") to I420, scaled down to fit the preset with the
/// source's aspect ratio. Never scales up.
fn to_i420(frame: &DesktopFrame, preset: Preset) -> I420Buffer {
    let (w, h) = (frame.width(), frame.height());
    let mut full = I420Buffer::new(w as u32, h as u32);
    let (sy, su, sv) = full.strides();
    let (y, u, v) = full.data_mut();
    yuv_helper::argb_to_i420(frame.data(), frame.stride(), y, sy, u, su, v, sv, w, h);
    let scale = f64::min(
        preset.width as f64 / w as f64,
        preset.height as f64 / h as f64,
    );
    if scale >= 1.0 {
        return full;
    }
    let even = |x: f64| ((x as i32) & !1).max(2);
    full.scale(even(w as f64 * scale), even(h as f64 * scale))
}

async fn share(args: Args) -> Result<()> {
    let (room, mut events) = Room::connect(
        &args.url,
        &token("sharer", &args.room),
        RoomOptions::default(),
    )
    .await
    .context("connect to livekit-server --dev")?;
    let room = Arc::new(room);
    tokio::spawn(async move { while events.recv().await.is_some() {} });
    let counters = Arc::new(CaptureCounters::default());

    if args.cycles > 0 {
        return share_cycles(&room, &args, counters).await;
    }

    let (track, _capture) = start_share(&room, &args, counters.clone()).await?;
    send_stats_loop(track, counters, Duration::from_secs(args.duration)).await;
    room.close().await?;
    Ok(())
}

async fn start_share(
    room: &Room,
    args: &Args,
    counters: Arc<CaptureCounters>,
) -> Result<(LocalVideoTrack, Capture)> {
    let preset = args.preset;
    let source = NativeVideoSource::new(
        VideoResolution {
            width: preset.width,
            height: preset.height,
        },
        true,
    );
    let capture = Capture::start(args, source.clone(), counters)?;
    let track = publish(room, args, source).await?;
    Ok((track, capture))
}

async fn publish(room: &Room, args: &Args, source: NativeVideoSource) -> Result<LocalVideoTrack> {
    let preset = args.preset;
    let track = LocalVideoTrack::create_video_track("screen", RtcVideoSource::Native(source));
    room.local_participant()
        .publish_track(
            LocalTrack::Video(track.clone()),
            TrackPublishOptions {
                source: TrackSource::Screenshare,
                video_codec: VideoCodec::H264,
                simulcast: false,
                video_encoding: Some(VideoEncoding {
                    max_bitrate: args.bitrate,
                    max_framerate: preset.fps as f64,
                }),
                video_encoder: args.encoder,
                degradation_preference: Some(DegradationPreference::MaintainFramerateAndResolution),
                ..Default::default()
            },
        )
        .await?;
    println!(
        "SHARE preset={} bitrate={} published",
        preset.name, args.bitrate
    );
    Ok(track)
}

/// Feeds black I420 frames at the preset's size and rate, for cycling the
/// publish path without the capturer.
struct Synthetic {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Synthetic {
    fn start(preset: Preset, source: NativeVideoSource) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let thread = std::thread::spawn(move || {
            let started = Instant::now();
            let interval = Duration::from_secs_f64(1.0 / preset.fps as f64);
            while !thread_stop.load(Ordering::Relaxed) {
                source.capture_frame(&VideoFrame {
                    rotation: VideoRotation::VideoRotation0,
                    timestamp_us: started.elapsed().as_micros() as i64,
                    frame_metadata: None,
                    buffer: I420Buffer::new(preset.width, preset.height),
                });
                std::thread::sleep(interval);
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Synthetic {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Share for 5 s, stop and unpublish, wait 2 s; report memory each cycle.
/// SPIKE_CYCLE=capture cycles only the capturer (nothing published),
/// SPIKE_CYCLE=publish only the published track (synthetic frames), and
/// SPIKE_CYCLE=mute publishes once and mutes between shares, as Ripcord does.
async fn share_cycles(room: &Room, args: &Args, counters: Arc<CaptureCounters>) -> Result<()> {
    let mode = std::env::var("SPIKE_CYCLE").unwrap_or_default();
    println!(
        "CYCLES mode={}",
        if mode.is_empty() { "both" } else { &mode }
    );
    let first = private_mb();
    let preset = args.preset;
    let resolution = || VideoResolution {
        width: preset.width,
        height: preset.height,
    };
    let muted = if mode == "mute" {
        let source = NativeVideoSource::new(resolution(), true);
        let track = publish(room, args, source.clone()).await?;
        track.mute();
        Some((track, source))
    } else {
        None
    };
    for cycle in 1..=args.cycles {
        match mode.as_str() {
            "mute" => {
                let (track, source) = muted.as_ref().expect("published");
                let capture = Capture::start(args, source.clone(), counters.clone())?;
                track.unmute();
                tokio::time::sleep(Duration::from_secs(5)).await;
                track.mute();
                drop(capture);
            }
            "capture" => {
                let source = NativeVideoSource::new(resolution(), true);
                let capture = Capture::start(args, source, counters.clone())?;
                tokio::time::sleep(Duration::from_secs(5)).await;
                drop(capture);
            }
            "publish" => {
                let source = NativeVideoSource::new(resolution(), true);
                let feeder = Synthetic::start(preset, source.clone());
                let track = publish(room, args, source).await?;
                tokio::time::sleep(Duration::from_secs(5)).await;
                drop(feeder);
                room.local_participant()
                    .unpublish_track(&track.sid())
                    .await?;
            }
            _ => {
                let (track, capture) = start_share(room, args, counters.clone()).await?;
                tokio::time::sleep(Duration::from_secs(5)).await;
                drop(capture);
                room.local_participant()
                    .unpublish_track(&track.sid())
                    .await?;
                drop(track);
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        println!(
            "CYCLE {cycle} private_mb={:.1} growth_mb={:+.1}",
            private_mb(),
            private_mb() - first
        );
    }
    Ok(())
}

/// Every 2 s for `duration`: capture, encoder and CPU figures, then a SUMMARY.
async fn send_stats_loop(
    track: LocalVideoTrack,
    counters: Arc<CaptureCounters>,
    duration: Duration,
) {
    let started = Instant::now();
    let mut cpu = CpuMeter::new();
    let mut last = (0u64, 0u64, 0u32, 0u32, 0f64);
    let mut fps_samples = Vec::new();
    let mut encoder = String::new();
    let mut cpu_samples = Vec::new();
    while started.elapsed() < duration {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let Ok(stats) = track.get_stats().await else {
            break;
        };
        let frames = counters.frames.load(Ordering::Relaxed);
        let convert_us = counters.convert_us.load(Ordering::Relaxed);
        let (proc_pct, sys_pct) = cpu.sample();
        let Some(out) = stats.iter().find_map(|s| match s {
            RtcStats::OutboundRtp(o) if o.stream.kind == "video" => Some(o.clone()),
            _ => None,
        }) else {
            continue;
        };
        let encoded = out.outbound.frames_encoded;
        let sent = out.outbound.frames_sent;
        let encode_time = out.outbound.total_encode_time;
        let d_frames = frames - last.0;
        let d_encoded = encoded.saturating_sub(last.2);
        let encode_ms = if d_encoded > 0 {
            (encode_time - last.4) * 1000.0 / d_encoded as f64
        } else {
            0.0
        };
        let convert_ms = if d_frames > 0 {
            (convert_us - last.1) as f64 / 1000.0 / d_frames as f64
        } else {
            0.0
        };
        let send_fps = sent.saturating_sub(last.3) as f64 / 2.0;
        let (cw, ch) = *counters.size.lock().unwrap();
        println!(
            "STATS send t={:.0}s capture_fps={:.1} send_fps={send_fps:.1} out={}x{} src={cw}x{ch} encoder={} hw={} limit={:?} target_kbps={:.0} convert_ms={convert_ms:.2} encode_ms={encode_ms:.2} cpu_proc={proc_pct:.1}% cpu_sys={sys_pct:.1}% private_mb={:.0} capture_errors={}",
            started.elapsed().as_secs_f64(),
            d_frames as f64 / 2.0,
            out.outbound.frame_width,
            out.outbound.frame_height,
            out.outbound.encoder_implementation,
            out.outbound.power_efficient_encoder,
            out.outbound.quality_limitation_reason,
            out.outbound.target_bitrate / 1000.0,
            private_mb(),
            counters.errors.load(Ordering::Relaxed),
        );
        // Skip the first 10 s of ramp-up in the summary.
        if started.elapsed() > Duration::from_secs(10) {
            fps_samples.push(send_fps);
            cpu_samples.push((proc_pct, sys_pct));
        }
        encoder = out.outbound.encoder_implementation.clone();
        last = (frames, convert_us, encoded, sent, encode_time);
        if !fps_samples.is_empty() && fps_samples.len() % 30 == 0 {
            summary_send(&encoder, &fps_samples, &cpu_samples);
        }
    }
    summary_send(&encoder, &fps_samples, &cpu_samples);
}

fn summary_send(encoder: &str, fps: &[f64], cpu: &[(f64, f64)]) {
    if fps.is_empty() {
        return;
    }
    let mean = |xs: &mut dyn Iterator<Item = f64>, n: usize| xs.sum::<f64>() / n as f64;
    println!(
        "SUMMARY send samples={} encoder={encoder} mean_send_fps={:.1} min_send_fps={:.1} mean_cpu_proc={:.1}% mean_cpu_sys={:.1}%",
        fps.len(),
        mean(&mut fps.iter().copied(), fps.len()),
        fps.iter().copied().fold(f64::MAX, f64::min),
        mean(&mut cpu.iter().map(|c| c.0), cpu.len()),
        mean(&mut cpu.iter().map(|c| c.1), cpu.len()),
    );
}

// ---- Viewing ----

async fn view(args: Args) -> Result<()> {
    let (room, mut events) = Room::connect(
        &args.url,
        &token("viewer", &args.room),
        RoomOptions::default(),
    )
    .await
    .context("connect to livekit-server --dev")?;
    let room = Arc::new(room);
    println!("VIEW waiting for a share in room {}", args.room);
    let until = Instant::now() + Duration::from_secs(args.duration);
    let deadline = tokio::time::sleep_until(until.into());
    tokio::pin!(deadline);
    let mut watcher: Option<tokio::task::JoinHandle<()>> = None;
    loop {
        tokio::select! {
            _ = &mut deadline => break,
            event = events.recv() => {
                let Some(event) = event else { break };
                if let RoomEvent::TrackSubscribed { track: RemoteTrack::Video(track), .. } = event {
                    println!("VIEW subscribed to {}", track.sid());
                    if let Some(old) = watcher.take() {
                        old.abort();
                    }
                    watcher = Some(tokio::spawn(watch(track, until)));
                }
            }
        }
    }
    if let Some(w) = watcher {
        let _ = w.await;
    }
    room.close().await?;
    Ok(())
}

/// Counts decoded frames from a sink and reports fps, gaps and decoder stats.
async fn watch(track: RemoteVideoTrack, until: Instant) {
    let frames = Arc::new(AtomicU64::new(0));
    let gaps = Arc::new(Mutex::new(Gaps::default()));
    let (f, g) = (frames.clone(), gaps.clone());
    let mut stream = NativeVideoStream::new(track.rtc_track());
    tokio::spawn(async move {
        let mut last: Option<Instant> = None;
        while let Some(_frame) = stream.next().await {
            let now = Instant::now();
            if let Some(prev) = last {
                g.lock().unwrap().record(now - prev);
            }
            last = Some(now);
            f.fetch_add(1, Ordering::Relaxed);
        }
    });

    let started = Instant::now();
    let mut last_count = 0;
    let mut window: VecDeque<f64> = VecDeque::new();
    let mut samples = Vec::new();
    let mut worst_10s = f64::MAX;
    let mut cpu = CpuMeter::new();
    let mut last_gaps = Gaps::default();
    let mut decoder_name = String::new();
    while Instant::now() < until {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let count = frames.load(Ordering::Relaxed);
        let fps = (count - last_count) as f64 / 2.0;
        last_count = count;
        let (proc_pct, _) = cpu.sample();
        let inbound = track.get_stats().await.ok().and_then(|stats| {
            stats.into_iter().find_map(|s| match s {
                RtcStats::InboundRtp(i) if i.stream.kind == "video" => Some(i),
                _ => None,
            })
        });
        let (decoder, res, freezes, lost) = inbound
            .map(|i| {
                (
                    i.inbound.decoder_implementation.clone(),
                    format!("{}x{}", i.inbound.frame_width, i.inbound.frame_height),
                    i.inbound.freeze_count,
                    i.received.packets_lost,
                )
            })
            .unwrap_or_default();
        let g = gaps.lock().unwrap().clone();
        println!(
            "STATS recv t={:.0}s fps={fps:.1} {res} decoder={decoder} webrtc_freezes={freezes} gaps_over_1s={} max_gap_ms={} lost={lost} cpu_proc={proc_pct:.1}%",
            started.elapsed().as_secs_f64(),
            g.over_1s,
            g.max.as_millis(),
        );
        if started.elapsed() > Duration::from_secs(10) {
            samples.push(fps);
            window.push_back(fps);
            if window.len() > 5 {
                window.pop_front();
            }
            if window.len() == 5 {
                worst_10s = worst_10s.min(window.iter().sum::<f64>() / 5.0);
            }
            if samples.len() % 30 == 0 {
                summary_recv(&samples, worst_10s, &g, &decoder);
            }
        }
        last_gaps = g;
        decoder_name = decoder;
    }
    if !samples.is_empty() {
        summary_recv(&samples, worst_10s, &last_gaps, &decoder_name);
    }
}

#[derive(Clone, Default)]
struct Gaps {
    max: Duration,
    over_1s: u32,
}

impl Gaps {
    fn record(&mut self, gap: Duration) {
        self.max = self.max.max(gap);
        if gap > Duration::from_secs(1) {
            self.over_1s += 1;
        }
    }
}

fn summary_recv(samples: &[f64], worst_10s: f64, gaps: &Gaps, decoder: &str) {
    println!(
        "SUMMARY recv samples={} mean_fps={:.1} worst_10s_fps={:.1} gaps_over_1s={} max_gap_ms={} decoder={decoder}",
        samples.len(),
        samples.iter().sum::<f64>() / samples.len() as f64,
        worst_10s,
        gaps.over_1s,
        gaps.max.as_millis(),
    );
}

// ---- Windows process figures ----

/// This process's CPU and the whole machine's, as a percent of all cores.
struct CpuMeter {
    at: Instant,
    proc_100ns: u64,
    sys: (u64, u64),
}

impl CpuMeter {
    fn new() -> Self {
        Self {
            at: Instant::now(),
            proc_100ns: proc_time(),
            sys: sys_times(),
        }
    }

    fn sample(&mut self) -> (f64, f64) {
        let (now, proc_100ns, sys) = (Instant::now(), proc_time(), sys_times());
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        let wall_100ns = now.duration_since(self.at).as_nanos() as f64 / 100.0;
        let proc_pct = (proc_100ns - self.proc_100ns) as f64 / (wall_100ns * cores) * 100.0;
        let (idle, total) = (sys.0 - self.sys.0, sys.1 - self.sys.1);
        let sys_pct = if total > 0 {
            (1.0 - idle as f64 / total as f64) * 100.0
        } else {
            0.0
        };
        *self = Self {
            at: now,
            proc_100ns,
            sys,
        };
        (proc_pct, sys_pct)
    }
}

fn ft(t: windows_sys::Win32::Foundation::FILETIME) -> u64 {
    (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64
}

fn proc_time() -> u64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let z = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut c, mut e, mut k, mut u) = (z, z, z, z);
    // SAFETY: valid out-pointers to FILETIMEs on this stack frame.
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
    ft(k) + ft(u)
}

/// (idle, kernel + user) for the whole machine; kernel time includes idle.
fn sys_times() -> (u64, u64) {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetSystemTimes;
    let z = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut i, mut k, mut u) = (z, z, z);
    // SAFETY: valid out-pointers to FILETIMEs on this stack frame.
    unsafe { GetSystemTimes(&mut i, &mut k, &mut u) };
    (ft(i), ft(k) + ft(u))
}

fn private_mb() -> f64 {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: the struct is plain data and its size is passed in.
    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters as *mut _ as *mut _,
            counters.cb,
        );
        counters.PrivateUsage as f64 / 1_048_576.0
    }
}
