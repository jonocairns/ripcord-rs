//! Spike 2 load generator. Joins synthetic participants through the stub, publishes
//! generated media with the `livekit` SDK, verifies every subscriber receives
//! every remote track, and measures memory, share revocation, and child restart.
//!
//! Environment (defaults in brackets):
//! - `STUB` [http://127.0.0.1:17800], `ROOM` [spike]
//! - `PARTICIPANTS` [8], `SHARERS` [2]
//! - `IDLE_SECS` [30], `STEADY_SECS` [150], `TRIALS` [5],
//!   `AFTER_CHURN_SECS` [0], `AFTER_RESTART_SECS` [30], `KILL` [1], `AFTER_LEAVE_SECS` [0]
//! - `CODEC` [h264] (h264, vp8, vp9, av1), `SIMULCAST` [1]
//! - `OUT` [.] directory for `rss.csv` and `summary.json`

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, bail};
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
        stats::RtcStats,
        video_source::native::NativeVideoSource,
        video_stream::native::NativeVideoStream,
    },
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const FPS: u64 = 30;
/// Ripcord's screen-share ceiling for 1080p30 (`video-bitrate-policy.ts`).
const SCREEN_MAX_BITRATE: u64 = 8_500_000;
const NOISE_W: usize = 192;
const NOISE_H: usize = 108;

fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// (subscriber, publisher, "audio" | "video")
type Key = (String, String, &'static str);

#[derive(Default, Clone)]
struct Recv {
    frames: u64,
    /// When the current subscription to this track began.
    subscribed_at: Option<Instant>,
    /// First frame received on the current subscription.
    first_frame: Option<Instant>,
    width: u32,
    height: u32,
    peak: i16,
}

struct Shared {
    stub: String,
    room: String,
    http: reqwest::Client,
    recv: Mutex<HashMap<Key, Recv>>,
    /// (subscriber, publisher, how, when) for each lost screen-share track.
    lost: mpsc::UnboundedSender<(String, String, &'static str, Instant)>,
    log: Mutex<Vec<String>>,
    t0: Instant,
    /// Set once the run ends, so peers stop rejoining.
    stopping: std::sync::atomic::AtomicBool,
}

impl Shared {
    fn note(&self, line: String) {
        let line = format!("{:>8.3}s {line}", self.t0.elapsed().as_secs_f64());
        eprintln!("{line}");
        self.log.lock().unwrap().push(line);
    }

    async fn post(&self, path: &str, body: Value) -> anyhow::Result<Value> {
        let response = self
            .http
            .post(format!("{}{path}", self.stub))
            .json(&body)
            .send()
            .await?;
        let status = response.status();
        let text = response.text().await?;
        if !status.is_success() {
            bail!("{path}: {status} {text}");
        }
        Ok(serde_json::from_str(&text)?)
    }

    async fn get(&self, path: &str) -> anyhow::Result<Value> {
        Ok(self
            .http
            .get(format!("{}{path}", self.stub))
            .send()
            .await?
            .json()
            .await?)
    }
}

enum Media {
    Video(NativeVideoSource),
    Audio(NativeAudioSource),
}

struct Peer {
    id: String,
    media: Media,
    room: Mutex<Option<Arc<Room>>>,
    joins: Mutex<u32>,
}

impl Peer {
    fn sharer(&self) -> bool {
        matches!(self.media, Media::Video(_))
    }

    fn room(&self) -> Option<Arc<Room>> {
        self.room.lock().unwrap().clone()
    }

    async fn publish(&self) -> anyhow::Result<()> {
        let room = self.room().context("not connected")?;
        let (track, options) = match &self.media {
            Media::Video(source) => (
                LocalTrack::Video(LocalVideoTrack::create_video_track(
                    "screen",
                    RtcVideoSource::Native(source.clone()),
                )),
                TrackPublishOptions {
                    source: TrackSource::Screenshare,
                    video_codec: codec(),
                    simulcast: env("SIMULCAST", 1u8) == 1,
                    video_encoding: Some(VideoEncoding {
                        max_bitrate: SCREEN_MAX_BITRATE,
                        max_framerate: FPS as f64,
                    }),
                    ..Default::default()
                },
            ),
            Media::Audio(source) => (
                LocalTrack::Audio(LocalAudioTrack::create_audio_track(
                    "mic",
                    RtcAudioSource::Native(source.clone()),
                )),
                TrackPublishOptions {
                    source: TrackSource::Microphone,
                    ..Default::default()
                },
            ),
        };
        room.local_participant()
            .publish_track(track, options)
            .await?;
        Ok(())
    }
}

fn codec() -> VideoCodec {
    match std::env::var("CODEC").as_deref() {
        Ok("vp8") => VideoCodec::VP8,
        Ok("vp9") => VideoCodec::VP9,
        Ok("av1") => VideoCodec::AV1,
        _ => VideoCodec::H264,
    }
}

/// Generates a 1080p "desktop": a static fine-grained pattern with a moving
/// 192x108 window of noise. The noise is incompressible, so the encoder sends
/// several Mbit/s at 30 fps; a larger window makes it drop frames at the cap.
fn spawn_video(source: NativeVideoSource, seed: u32) {
    std::thread::spawn(move || {
        let (w, h) = (WIDTH as usize, HEIGHT as usize);
        let base: Vec<u8> = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                (40 + ((x / 6 + y / 12) % 2) * 120 + (x * 60 / w)) as u8
            })
            .collect();
        let mut rng = seed | 1;
        let mut frame_no = 0usize;
        let period = Duration::from_micros(1_000_000 / FPS);
        let mut next = Instant::now();
        loop {
            let mut buffer = I420Buffer::new(WIDTH, HEIGHT);
            let (y, u, v) = buffer.data_mut();
            y[..w * h].copy_from_slice(&base);
            u.fill(128);
            v.fill(128);
            let left = (frame_no * 8) % (w - NOISE_W);
            for row in 486..486 + NOISE_H {
                for chunk in y[row * w + left..row * w + left + NOISE_W].chunks_mut(4) {
                    rng ^= rng << 13;
                    rng ^= rng >> 17;
                    rng ^= rng << 5;
                    for (byte, value) in chunk.iter_mut().zip(rng.to_le_bytes()) {
                        *byte = value;
                    }
                }
            }
            source.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, buffer));
            frame_no += 1;
            next += period;
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    });
}

/// Feeds a 48 kHz mono sine wave in 10 ms frames; the source paces the loop.
fn spawn_audio(source: NativeAudioSource, freq: f64) {
    tokio::spawn(async move {
        let mut phase = 0u64;
        loop {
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

/// Keeps one participant in the room: joins, publishes, records received media,
/// and rejoins with a fresh token if the SDK gives up reconnecting.
async fn run_peer(peer: Arc<Peer>, shared: Arc<Shared>) {
    while !shared.stopping.load(std::sync::atomic::Ordering::SeqCst) {
        if let Err(error) = join_and_listen(&peer, &shared).await {
            shared.note(format!("{} join failed: {error:#}", peer.id));
        }
        *peer.room.lock().unwrap() = None;
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn join_and_listen(peer: &Arc<Peer>, shared: &Arc<Shared>) -> anyhow::Result<()> {
    let sources = if peer.sharer() {
        ["screen_share"]
    } else {
        ["microphone"]
    };
    let grant = shared
        .post(
            "/token",
            json!({ "room": shared.room, "identity": peer.id, "sources": sources }),
        )
        .await?;
    let mut options = RoomOptions::default();
    // Single peer connection (the SDK default) fails against livekit-server 1.14.0 on
    // hosts with several interfaces: the client's offers grow past the server's
    // 256-candidate limit and are rejected. Dual peer connections stay well under it.
    options.single_peer_connection = env("SINGLE_PC", 0u8) == 1;
    let (room, mut events) = Room::connect(
        grant["url"].as_str().context("url")?,
        grant["token"].as_str().context("token")?,
        options,
    )
    .await?;
    *peer.room.lock().unwrap() = Some(Arc::new(room));
    let joins = {
        let mut joins = peer.joins.lock().unwrap();
        *joins += 1;
        *joins
    };
    if joins > 1 {
        shared.note(format!("{} rejoined (join {joins})", peer.id));
    }
    peer.publish().await?;
    while let Some(event) = events.recv().await {
        match event {
            RoomEvent::TrackSubscribed {
                track, participant, ..
            } => {
                let publisher = participant.identity().as_str().to_owned();
                spawn_reader(shared.clone(), peer.id.clone(), publisher, track);
            }
            RoomEvent::TrackUnsubscribed {
                publication,
                participant,
                ..
            } if publication.source() == TrackSource::Screenshare => {
                let publisher = participant.identity().as_str().to_owned();
                shared
                    .lost
                    .send((peer.id.clone(), publisher, "unsubscribed", Instant::now()))
                    .ok();
            }
            RoomEvent::TrackUnpublished {
                publication,
                participant,
            } if publication.source() == TrackSource::Screenshare => {
                let publisher = participant.identity().as_str().to_owned();
                shared
                    .lost
                    .send((peer.id.clone(), publisher, "unpublished", Instant::now()))
                    .ok();
            }
            RoomEvent::ParticipantPermissionChanged {
                participant: Participant::Local(local),
                permission,
            } => {
                // LiveKit stops forwarding a revoked source, but the SDK keeps the
                // publication and republishes it on its next full reconnect. Drop it here,
                // as a real client must.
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
                        local.unpublish_track(&sid).await.ok();
                    }
                }
            }
            RoomEvent::LocalTrackUnpublished { publication, .. } => {
                shared.note(format!(
                    "{} lost its {:?} track",
                    peer.id,
                    publication.source()
                ));
            }
            RoomEvent::Reconnecting => shared.note(format!("{} reconnecting", peer.id)),
            RoomEvent::Reconnected => shared.note(format!("{} reconnected", peer.id)),
            RoomEvent::Disconnected { reason } => {
                shared.note(format!("{} disconnected: {reason:?}", peer.id));
                return Ok(());
            }
            _ => {}
        }
    }
    Ok(())
}

fn spawn_reader(shared: Arc<Shared>, subscriber: String, publisher: String, track: RemoteTrack) {
    let kind = match track {
        RemoteTrack::Audio(_) => "audio",
        RemoteTrack::Video(_) => "video",
    };
    let key: Key = (subscriber, publisher, kind);
    {
        let mut recv = shared.recv.lock().unwrap();
        let entry = recv.entry(key.clone()).or_default();
        entry.subscribed_at = Some(Instant::now());
        entry.first_frame = None;
    }
    tokio::spawn(async move {
        let record = |width: u32, height: u32, peak: i16| {
            let mut recv = shared.recv.lock().unwrap();
            let entry = recv.entry(key.clone()).or_default();
            entry.frames += 1;
            entry.first_frame.get_or_insert_with(Instant::now);
            entry.width = width;
            entry.height = height;
            entry.peak = entry.peak.max(peak);
        };
        match track {
            RemoteTrack::Video(track) => {
                let mut stream = NativeVideoStream::new(track.rtc_track());
                while let Some(frame) = stream.next().await {
                    record(frame.buffer.width(), frame.buffer.height(), 0);
                }
            }
            RemoteTrack::Audio(track) => {
                let mut stream = NativeAudioStream::new(track.rtc_track(), 48_000, 1);
                while let Some(frame) = stream.next().await {
                    let peak = frame
                        .data
                        .iter()
                        .map(|s| s.saturating_abs())
                        .max()
                        .unwrap_or(0);
                    record(0, 0, peak);
                }
            }
        }
    });
}

#[derive(Clone)]
struct Sample {
    secs: f64,
    phase: String,
    stub_kb: u64,
    livekit_kb: u64,
    stub_cpu: f64,
    livekit_cpu: f64,
}

/// Samples RSS and CPU of the stub and its current child once a second.
fn spawn_sampler(shared: Arc<Shared>, phase: Arc<Mutex<String>>, out: Arc<Mutex<Vec<Sample>>>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            let Ok(status) = shared.get("/status").await else {
                continue;
            };
            let stub = status["stub_pid"].as_u64().unwrap_or(0);
            let child = status["livekit_pid"].as_u64().unwrap_or(0);
            let (stub_kb, stub_cpu) = ps(stub);
            let (livekit_kb, livekit_cpu) = ps(child);
            out.lock().unwrap().push(Sample {
                secs: shared.t0.elapsed().as_secs_f64(),
                phase: phase.lock().unwrap().clone(),
                stub_kb,
                livekit_kb,
                stub_cpu,
                livekit_cpu,
            });
        }
    });
}

fn ps(pid: u64) -> (u64, f64) {
    if pid == 0 {
        return (0, 0.0);
    }
    let Ok(output) = std::process::Command::new("ps")
        .args(["-o", "rss=,%cpu=", "-p", &pid.to_string()])
        .output()
    else {
        return (0, 0.0);
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut fields = text.split_whitespace();
    let rss = fields.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let cpu = fields.next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
    (rss, cpu)
}

fn summarize(samples: &[Sample], phase: &str) -> Value {
    let rows: Vec<&Sample> = samples.iter().filter(|s| s.phase == phase).collect();
    if rows.is_empty() {
        return Value::Null;
    }
    let stats = |mut values: Vec<f64>| {
        values.sort_by(f64::total_cmp);
        let mean = values.iter().sum::<f64>() / values.len() as f64;
        json!({
            "min": values[0],
            "median": values[values.len() / 2],
            "mean": (mean * 10.0).round() / 10.0,
            "max": values[values.len() - 1],
        })
    };
    let mb = |kb: u64| (kb as f64 / 1024.0 * 10.0).round() / 10.0;
    json!({
        "samples": rows.len(),
        "seconds": rows.last().unwrap().secs - rows[0].secs,
        "combined_rss_mb": stats(rows.iter().map(|s| mb(s.stub_kb + s.livekit_kb)).collect()),
        "stub_rss_mb": stats(rows.iter().map(|s| mb(s.stub_kb)).collect()),
        "livekit_rss_mb": stats(rows.iter().map(|s| mb(s.livekit_kb)).collect()),
        "livekit_cpu_pct": stats(rows.iter().map(|s| s.livekit_cpu).collect()),
        "stub_cpu_pct": stats(rows.iter().map(|s| s.stub_cpu).collect()),
    })
}

fn expected_keys(peers: &[Arc<Peer>]) -> Vec<Key> {
    let mut keys = Vec::new();
    for subscriber in peers {
        for publisher in peers.iter().filter(|p| p.id != subscriber.id) {
            let kind = if publisher.sharer() { "video" } else { "audio" };
            keys.push((subscriber.id.clone(), publisher.id.clone(), kind));
        }
    }
    keys
}

/// Waits until each key has a frame on a subscription that began after `since`.
async fn wait_media(
    shared: &Shared,
    keys: &[Key],
    since: Instant,
    limit: Duration,
) -> Result<Duration, Vec<Key>> {
    let deadline = since + limit;
    loop {
        let missing: Vec<Key> = {
            let recv = shared.recv.lock().unwrap();
            keys.iter()
                .filter(|key| {
                    !recv.get(*key).is_some_and(|r| {
                        r.subscribed_at.is_some_and(|t| t >= since) && r.first_frame.is_some()
                    })
                })
                .cloned()
                .collect()
        };
        if missing.is_empty() {
            let recv = shared.recv.lock().unwrap();
            let last = keys
                .iter()
                .filter_map(|k| recv[k].first_frame)
                .max()
                .unwrap();
            return Ok(last - since);
        }
        if Instant::now() > deadline {
            return Err(missing);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn outbound(peer: &Peer) -> (u64, Vec<Value>) {
    let Some(room) = peer.room() else {
        return (0, vec![]);
    };
    let mut bytes = 0;
    let mut layers = Vec::new();
    for publication in room.local_participant().track_publications().values() {
        let Some(track) = publication.track() else {
            continue;
        };
        for stat in track.get_stats().await.unwrap_or_default() {
            if let RtcStats::OutboundRtp(out) = stat {
                bytes += out.sent.bytes_sent;
                layers.push(json!({
                    "rid": out.outbound.rid,
                    "width": out.outbound.frame_width,
                    "height": out.outbound.frame_height,
                    "fps": out.outbound.frames_per_second,
                    "encoder": out.outbound.encoder_implementation,
                }));
            }
        }
    }
    (bytes, layers)
}

type LostRx = mpsc::UnboundedReceiver<(String, String, &'static str, Instant)>;

/// Revokes the sharer's SHARE_SCREEN source and times, per subscriber, how long
/// after the revoke call started it lost the screen-share track.
async fn revoke(
    shared: &Shared,
    lost_rx: &mut LostRx,
    sharer: &Peer,
    subscribers: usize,
) -> anyhow::Result<Value> {
    while lost_rx.try_recv().is_ok() {}
    let body = json!({ "room": shared.room, "identity": sharer.id, "source": "screen_share" });
    let started = Instant::now();
    shared.post("/revoke", body).await?;
    let call_ms = ms(started.elapsed());
    let mut first: HashMap<String, (f64, &str)> = HashMap::new();
    let collect = async {
        while first.len() < subscribers {
            let Some((subscriber, publisher, how, at)) = lost_rx.recv().await else {
                break;
            };
            if publisher == sharer.id {
                first.entry(subscriber).or_insert((ms(at - started), how));
            }
        }
    };
    let complete = tokio::time::timeout(Duration::from_secs(10), collect)
        .await
        .is_ok();
    let mut latencies: Vec<f64> = first.values().map(|v| v.0).collect();
    latencies.sort_by(f64::total_cmp);
    Ok(json!({
        "sharer": sharer.id,
        "revoke_call_ms": call_ms,
        "subscribers_lost_track": first.len(),
        "complete": complete,
        "max_ms": latencies.last(),
        "median_ms": latencies.get(latencies.len() / 2),
        "how": first.values().map(|v| v.1).collect::<Vec<_>>(),
    }))
}

/// Grants SHARE_SCREEN back and republishes, rejoining if the SDK's publish
/// does not complete. Returns how the share came back.
async fn restore_share(
    shared: &Shared,
    sharer: &Peer,
    keys: &[Key],
) -> anyhow::Result<&'static str> {
    let body = json!({ "room": shared.room, "identity": sharer.id, "source": "screen_share" });
    shared.post("/grant", body).await?;
    let regranted = Instant::now();
    let how = match tokio::time::timeout(Duration::from_secs(10), sharer.publish()).await {
        Ok(Ok(())) => "republished",
        outcome => {
            shared.note(format!(
                "{} republish failed ({outcome:?}); rejoining",
                sharer.id
            ));
            if let Some(room) = sharer.room() {
                tokio::time::timeout(Duration::from_secs(5), room.close())
                    .await
                    .ok();
            }
            "rejoin after publish failed"
        }
    };
    let sharer_keys: Vec<Key> = keys.iter().filter(|k| k.1 == sharer.id).cloned().collect();
    if let Err(missing) = wait_media(shared, &sharer_keys, regranted, Duration::from_secs(30)).await
    {
        bail!("share did not resume after regrant: {missing:?}");
    }
    Ok(how)
}

/// Writes `rss.csv` and `summary.json`; called after each phase that produces results.
fn write_outputs(
    out_dir: &std::path::Path,
    summary: &serde_json::Map<String, Value>,
    samples: &[Sample],
    shared: &Shared,
) -> anyhow::Result<String> {
    let mut summary = summary.clone();
    for name in [
        "idle",
        "steady",
        "after-churn",
        "after-restart",
        "after-leave",
    ] {
        summary.insert(format!("rss_{name}"), summarize(samples, name));
    }
    summary.insert("log".into(), json!(*shared.log.lock().unwrap()));
    let mut csv = "secs,phase,stub_kb,livekit_kb,stub_cpu,livekit_cpu\n".to_string();
    for s in samples {
        csv += &format!(
            "{:.1},{},{},{},{},{}\n",
            s.secs, s.phase, s.stub_kb, s.livekit_kb, s.stub_cpu, s.livekit_cpu
        );
    }
    std::fs::write(out_dir.join("rss.csv"), csv)?;
    let summary = serde_json::to_string_pretty(&Value::Object(summary))?;
    std::fs::write(out_dir.join("summary.json"), &summary)?;
    Ok(summary)
}

fn ms(d: Duration) -> f64 {
    (d.as_secs_f64() * 10_000.0).round() / 10.0
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let participants: usize = env("PARTICIPANTS", 8);
    let sharers: usize = env("SHARERS", 2);
    let idle_secs: u64 = env("IDLE_SECS", 30);
    let steady_secs: u64 = env("STEADY_SECS", 150);
    let trials: usize = env("TRIALS", 5);
    let out_dir = std::path::PathBuf::from(env("OUT", ".".to_string()));
    std::fs::create_dir_all(&out_dir)?;

    let (lost_tx, mut lost_rx) = mpsc::unbounded_channel();
    let shared = Arc::new(Shared {
        stub: env("STUB", "http://127.0.0.1:17800".to_string()),
        room: env("ROOM", "spike".to_string()),
        http: reqwest::Client::new(),
        recv: Mutex::default(),
        lost: lost_tx,
        log: Mutex::default(),
        t0: Instant::now(),
        stopping: Default::default(),
    });
    let phase = Arc::new(Mutex::new("idle".to_string()));
    let samples = Arc::new(Mutex::new(Vec::new()));
    spawn_sampler(shared.clone(), phase.clone(), samples.clone());
    let set_phase = |name: &str| {
        *phase.lock().unwrap() = name.to_owned();
        shared.note(format!("phase {name}"));
    };
    let mut summary = serde_json::Map::new();

    // Idle: stub and child running, nobody connected.
    set_phase("idle");
    tokio::time::sleep(Duration::from_secs(idle_secs)).await;

    // Join everyone.
    set_phase("join");
    let peers: Vec<Arc<Peer>> = (0..participants)
        .map(|i| {
            let media = if i < sharers {
                let source = NativeVideoSource::new(
                    VideoResolution {
                        width: WIDTH,
                        height: HEIGHT,
                    },
                    true,
                );
                spawn_video(source.clone(), 0x9e37_79b9 ^ i as u32);
                Media::Video(source)
            } else {
                let source = NativeAudioSource::new(AudioSourceOptions::default(), 48_000, 1, 1000);
                spawn_audio(source.clone(), 220.0 + 55.0 * i as f64);
                Media::Audio(source)
            };
            let id = if i < sharers {
                format!("sharer-{i}")
            } else {
                format!("voice-{i}")
            };
            Arc::new(Peer {
                id,
                media,
                room: Mutex::default(),
                joins: Mutex::default(),
            })
        })
        .collect();
    let keys = expected_keys(&peers);
    let join_started = Instant::now();
    for peer in &peers {
        tokio::spawn(run_peer(peer.clone(), shared.clone()));
    }
    match wait_media(&shared, &keys, join_started, Duration::from_secs(60)).await {
        Ok(took) => {
            shared.note(format!(
                "all {} tracks flowing {} ms after join",
                keys.len(),
                ms(took)
            ));
            summary.insert("join_to_all_media_ms".into(), json!(ms(took)));
        }
        Err(missing) => bail!("media never flowed for {missing:?}"),
    }
    summary.insert(
        "room_members_from_webhooks".into(),
        shared.get("/rooms").await?,
    );

    // Steady state.
    set_phase("warmup");
    tokio::time::sleep(Duration::from_secs(15)).await;
    let frames_before: HashMap<Key, u64> = shared
        .recv
        .lock()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.frames))
        .collect();
    let mut bytes_before = Vec::new();
    for peer in peers.iter().filter(|p| p.sharer()) {
        bytes_before.push(outbound(peer).await.0);
    }
    set_phase("steady");
    let steady_started = Instant::now();
    tokio::time::sleep(Duration::from_secs(steady_secs)).await;
    let steady_secs_actual = steady_started.elapsed().as_secs_f64();
    set_phase("after-steady");
    // Every socket both server processes hold while the call is live.
    let status = shared.get("/status").await?;
    let pids = format!("{},{}", status["stub_pid"], status["livekit_pid"]);
    let lsof = std::process::Command::new("lsof")
        .args(["-nP", "-a", "-p", &pids, "-i"])
        .output()?;
    std::fs::write(out_dir.join("ports-in-call.txt"), &lsof.stdout)?;
    {
        let recv = shared.recv.lock().unwrap();
        let mut video_fps = Vec::new();
        let mut audio_fps = Vec::new();
        let mut sizes = std::collections::BTreeMap::<String, u32>::new();
        let mut silent = 0;
        for key in &keys {
            let rate = (recv[key].frames - frames_before.get(key).copied().unwrap_or(0)) as f64
                / steady_secs_actual;
            if key.2 == "video" {
                video_fps.push(rate);
                *sizes
                    .entry(format!("{}x{}", recv[key].width, recv[key].height))
                    .or_default() += 1;
            } else {
                audio_fps.push(rate);
                if recv[key].peak < 1000 {
                    silent += 1;
                }
            }
        }
        video_fps.sort_by(f64::total_cmp);
        audio_fps.sort_by(f64::total_cmp);
        summary.insert(
            "steady_received".into(),
            json!({
                "video_pairs": video_fps.len(),
                "video_fps_min": video_fps.first(),
                "video_fps_median": video_fps.get(video_fps.len() / 2),
                "video_sizes": sizes,
                "audio_pairs": audio_fps.len(),
                "audio_frames_per_sec_min": audio_fps.first(),
                "audio_pairs_silent": silent,
            }),
        );
    }
    let mut sends = Vec::new();
    for (peer, before) in peers.iter().filter(|p| p.sharer()).zip(bytes_before) {
        let (after, layers) = outbound(peer).await;
        let mbps = (after.saturating_sub(before)) as f64 * 8.0 / steady_secs_actual / 1e6;
        sends.push(
            json!({ "peer": peer.id, "mbps": (mbps * 100.0).round() / 100.0, "layers": layers }),
        );
    }
    summary.insert("screen_send".into(), json!(sends));
    write_outputs(&out_dir, &summary, &samples.lock().unwrap(), &shared)?;

    // Revoke SHARE_SCREEN from a sharer and time how long subscribers keep the track.
    set_phase("revoke");
    let mut revokes = Vec::new();
    for trial in 0..trials {
        let sharer = peers
            .iter()
            .filter(|p| p.sharer())
            .nth(trial % sharers)
            .unwrap();
        let record = revoke(&shared, &mut lost_rx, sharer, participants - 1).await?;
        shared.note(format!("revoke {trial} {}: {record}", sharer.id));
        revokes.push(record);
        let restored = restore_share(&shared, sharer, &keys).await?;
        if restored != "republished" {
            shared.note(format!("revoke {trial}: share restored by {restored}"));
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    summary.insert("revoke_trials".into(), json!(revokes));

    // A revoked participant tries to publish the source again, then gets it back.
    set_phase("republish-probe");
    let sharer = &peers[0];
    revoke(&shared, &mut lost_rx, sharer, participants - 1).await?;
    let attempt = match tokio::time::timeout(Duration::from_secs(5), sharer.publish()).await {
        Ok(Ok(())) => "ALLOWED".to_string(),
        Ok(Err(e)) => format!("rejected: {e}"),
        Err(_) => "no answer in 5 s".to_string(),
    };
    let restored = restore_share(&shared, sharer, &keys).await?;
    shared.note(format!(
        "republish while revoked: {attempt}; after regrant: {restored}"
    ));
    summary.insert(
        "republish_probe".into(),
        json!({ "while_revoked": attempt, "after_regrant": restored }),
    );
    write_outputs(&out_dir, &summary, &samples.lock().unwrap(), &shared)?;
    tokio::time::sleep(Duration::from_secs(2)).await;

    // Optionally hold the call after the share churn, to see whether memory comes back.
    set_phase("after-churn");
    tokio::time::sleep(Duration::from_secs(env("AFTER_CHURN_SECS", 0))).await;

    // Kill the child and time until every subscriber receives every track again.
    // KILL=0 skips the restart so the after-leave phase sees memory left by churn.
    if env("KILL", 1u8) == 1 {
        set_phase("kill");
        let before = shared.get("/status").await?;
        let pid = before["livekit_pid"].as_u64().context("livekit pid")? as i32;
        let killed = Instant::now();
        // SAFETY: plain kill(2) on the child pid reported by the stub.
        unsafe { libc::kill(pid, libc::SIGKILL) };
        shared.note(format!("killed livekit-server pid {pid}"));
        let mut restarted_ms = None;
        while killed.elapsed() < Duration::from_secs(10) {
            let status = shared.get("/status").await?;
            let new_pid = status["livekit_pid"].as_u64().unwrap_or(0);
            if new_pid != 0 && new_pid as i32 != pid {
                restarted_ms = Some(ms(killed.elapsed()));
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let recovery = wait_media(&shared, &keys, killed, Duration::from_secs(30)).await;
        let rejoins: Vec<Value> = peers
        .iter()
        .map(|p| {
            let published = p.room().map_or(0, |r| r.local_participant().track_publications().len());
            json!({ "peer": p.id, "joins": *p.joins.lock().unwrap(), "local_publications": published })
        })
        .collect();
        summary.insert(
            "kill".into(),
            json!({
                "child_restarted_ms": restarted_ms,
                "all_media_restored_ms": recovery.as_ref().ok().map(|d| ms(*d)),
                "missing_after_30s": recovery.err().map(|m| m.len()),
                "joins_per_peer": rejoins,
            }),
        );
        tokio::time::sleep(Duration::from_secs(3)).await;
        summary.insert(
            "room_members_after_restart".into(),
            shared.get("/rooms").await?,
        );

        set_phase("after-restart");
        tokio::time::sleep(Duration::from_secs(env("AFTER_RESTART_SECS", 30))).await;
    }

    set_phase("done");
    shared
        .stopping
        .store(true, std::sync::atomic::Ordering::SeqCst);
    for peer in &peers {
        if let Some(room) = peer.room() {
            room.close().await.ok();
        }
    }
    // Everyone has left: does livekit-server give back what the call used?
    set_phase("after-leave");
    tokio::time::sleep(Duration::from_secs(env("AFTER_LEAVE_SECS", 0))).await;
    let samples = samples.lock().unwrap().clone();
    println!("{}", write_outputs(&out_dir, &summary, &samples, &shared)?);
    std::process::exit(0);
}
