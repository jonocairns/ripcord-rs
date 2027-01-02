//! The voice session's media against a real livekit-server, without a
//! Ripcord server: the desktop's `Session` and a second LiveKit participant
//! in one room, with dev tokens. `scripts/e2e.sh` runs it; it is ignored
//! otherwise. It starts its own livekit-server on free ports, from
//! `RIPCORD_LIVEKIT_BIN` or the copy e2e.sh pins.
//!
//! The mic is a tone (`RIPCORD_FAKE_AUDIO=1`) and the share is the synthetic
//! source, so it runs headless and with the screen locked.

use std::{
    collections::HashMap,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    process::{Child, Command},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures_util::StreamExt;
use livekit::{
    options::{TrackPublishOptions, VideoCodec, VideoEncoding},
    prelude::*,
    webrtc::{
        audio_stream::native::NativeAudioStream,
        prelude::{I420Buffer, RtcVideoSource, VideoFrame, VideoResolution, VideoRotation},
        video_source::native::NativeVideoSource,
        video_stream::native::NativeVideoStream,
    },
};
use livekit_api::{
    access_token::{AccessToken, VideoGrants},
    services::room::{RoomClient, UpdateParticipantOptions},
};
use livekit_protocol::ParticipantPermission;
use ripcord_desktop::media::{
    Allowed, Cmd, Frame, Join, P1080_60, P1080_120, P1440_30, Preset, Session, ShareSound,
    ShareSource, audio::Devices,
};
use socket2::{Domain, Socket, Type};

const ROOM: &str = "media-test";
const WAIT: Duration = Duration::from_secs(20);
/// livekit-server wants at least 32 characters.
const SECRET: &str = "media-test-secret-0123456789abcdef";

/// A livekit-server on free loopback ports, killed on drop.
struct LiveKit {
    child: Child,
    port: u16,
}

impl Drop for LiveKit {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// Match LiveKit's dual-stack RTC sockets. An IPv4-only probe can miss
// IPv6 connections still in TIME_WAIT after the preceding call.
fn bind_media(kind: Type, port: u16) -> std::io::Result<Socket> {
    if let Ok(socket) = Socket::new(Domain::IPV6, kind, None) {
        socket.set_only_v6(false)?;
        socket.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)).into())?;
        return Ok(socket);
    }
    let socket = Socket::new(Domain::IPV4, kind, None)?;
    socket.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
    Ok(socket)
}

fn free_port(exclude: u16) -> u16 {
    for _ in 0..50 {
        let tcp = bind_media(Type::STREAM, 0).unwrap();
        let port = tcp.local_addr().unwrap().as_socket().unwrap().port();
        if port == exclude {
            continue;
        }
        match bind_media(Type::DGRAM, port) {
            Ok(_) => return port,
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err(e) => panic!("probing LiveKit UDP port: {e}"),
        }
    }
    panic!("no free LiveKit port")
}

fn start_livekit(port: u16) -> LiveKit {
    let bin = std::env::var("RIPCORD_LIVEKIT_BIN").unwrap_or_else(|_| {
        format!(
            "{}/.cache/rc-livekit/livekit-server-1.14.0",
            std::env::var("HOME").unwrap()
        )
    });
    let rtc = free_port(port);
    let config = format!(
        "port: {port}\nbind_addresses: [\"127.0.0.1\"]\nrtc:\n  tcp_port: {rtc}\n  udp_port: {rtc}\n  use_external_ip: false\n  node_ip: 127.0.0.1\nkeys:\n  devkey: {SECRET}\nlogging:\n  level: warn\n"
    );
    let child = Command::new(&bin)
        .env("LIVEKIT_CONFIG", config)
        .spawn()
        .unwrap_or_else(|e| panic!("starting {bin}: {e}"));
    let livekit = LiveKit { child, port };
    let start = Instant::now();
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(start.elapsed() < WAIT, "livekit-server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    livekit
}

fn token(identity: &str) -> String {
    AccessToken::with_api_key("devkey", SECRET)
        .with_identity(identity)
        .with_grants(VideoGrants {
            room_join: true,
            room: ROOM.into(),
            can_publish: Some(true),
            can_subscribe: Some(true),
            ..Default::default()
        })
        .to_jwt()
        .unwrap()
}

/// What the viewer decoded from one publication.
#[derive(Default, Clone, Copy, Debug)]
struct Received {
    frames: u64,
    width: u32,
    height: u32,
    /// Audio frames with a sample above -30 dBFS.
    loud: u64,
}

type Counts = Arc<Mutex<HashMap<TrackSid, Received>>>;

/// The other participant: subscribes to everything, counts what it decodes,
/// and publishes a tone and a small screen share for the desktop.
struct Viewer {
    room: Arc<Room>,
    counts: Counts,
}

impl Viewer {
    async fn join(url: &str, video_codec: VideoCodec, audio: TrackSource) -> Viewer {
        let mut options = RoomOptions::default();
        options.single_peer_connection = false;
        let (room, mut events) = Room::connect(url, &token("viewer"), options).await.unwrap();
        let counts = Counts::default();
        let listen_counts = counts.clone();
        tokio::spawn(async move {
            let mut readers = HashMap::new();
            while let Some(event) = events.recv().await {
                match event {
                    RoomEvent::TrackSubscribed { track, .. } => {
                        let sid = track.sid();
                        let task = spawn_counter(listen_counts.clone(), sid.clone(), track);
                        if let Some(previous) = readers.insert(sid, task) {
                            previous.abort();
                        }
                    }
                    RoomEvent::TrackUnsubscribed { track, .. } => {
                        if let Some(reader) = readers.remove(&track.sid()) {
                            reader.abort();
                        }
                    }
                    _ => {}
                }
            }
            for reader in readers.into_values() {
                reader.abort();
            }
        });
        let room = Arc::new(room);
        let (tone, tx) = ripcord_desktop::media::audio::pcm_track("viewer-tone");
        room.local_participant()
            .publish_track(
                LocalTrack::Audio(tone),
                TrackPublishOptions {
                    source: audio,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        tokio::spawn(async move {
            let mut phase = 0f64;
            let mut tick = tokio::time::interval(Duration::from_millis(10));
            loop {
                tick.tick().await;
                let chunk = (0..480)
                    .map(|_| {
                        phase += std::f64::consts::TAU * 330.0 / 48_000.0;
                        (phase.sin() * 10_000.0) as i16
                    })
                    .collect();
                if tx.send(chunk).is_err() {
                    return;
                }
            }
        });
        const WIDTH: u32 = 320;
        const HEIGHT: u32 = 180;
        let source = NativeVideoSource::new(
            VideoResolution {
                width: WIDTH,
                height: HEIGHT,
            },
            true,
        );
        let screen = LocalVideoTrack::create_video_track(
            "viewer-screen",
            RtcVideoSource::Native(source.clone()),
        );
        room.local_participant()
            .publish_track(
                LocalTrack::Video(screen),
                TrackPublishOptions {
                    source: TrackSource::Screenshare,
                    video_codec,
                    simulcast: false,
                    // The SDK's default for a small screen share is about
                    // 5 fps, below what the watch check expects.
                    video_encoding: Some(VideoEncoding {
                        max_bitrate: 1_000_000,
                        max_framerate: 30.0,
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        tokio::spawn(async move {
            // Move a bright stripe over grey. Bulk fills keep even a debug
            // build on a small CI runner ahead of the 30 fps encoder.
            let mut tick = tokio::time::interval(Duration::from_millis(33));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut row = 0;
            loop {
                tick.tick().await;
                let mut buffer = I420Buffer::new(WIDTH, HEIGHT);
                let (y, u, v) = buffer.data_mut();
                y.fill(64);
                y[row * WIDTH as usize..(row + 16) * WIDTH as usize].fill(220);
                row = (row + 3) % (HEIGHT as usize - 16);
                u.fill(128);
                v.fill(128);
                frame_pool(|| {
                    source.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, buffer))
                });
            }
        });
        Viewer { room, counts }
    }

    fn received(&self, source: TrackSource) -> Received {
        self.publication(source)
            .and_then(|(sid, _)| self.counts.lock().unwrap().get(&sid).copied())
            .unwrap_or_default()
    }

    /// The desktop's publication of `source`: its sid and whether it is muted.
    fn publication(&self, source: TrackSource) -> Option<(TrackSid, bool)> {
        let participants = self.room.remote_participants();
        let desktop = participants.get(&ParticipantIdentity("desktop".into()))?;
        desktop
            .track_publications()
            .values()
            .find(|p| p.source() == source)
            .map(|p| (p.sid(), p.is_muted()))
    }

    fn own_screen_sid(&self) -> TrackSid {
        self.room
            .local_participant()
            .track_publications()
            .values()
            .find(|p| p.source() == TrackSource::Screenshare)
            .unwrap()
            .sid()
    }
}

fn frame_pool<R>(f: impl FnOnce() -> R) -> R {
    #[cfg(target_os = "macos")]
    {
        objc2::rc::autoreleasepool(|_| f())
    }
    #[cfg(not(target_os = "macos"))]
    f()
}

fn spawn_counter(counts: Counts, key: TrackSid, track: RemoteTrack) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        match track {
            RemoteTrack::Audio(track) => {
                let mut stream = NativeAudioStream::new(track.rtc_track(), 48_000, 1);
                while let Some(frame) = stream.next().await {
                    let peak = frame.data.iter().map(|s| s.saturating_abs()).max();
                    let mut counts = counts.lock().unwrap();
                    let r = counts.entry(key.clone()).or_default();
                    r.frames += 1;
                    r.loud += u64::from(peak.unwrap_or(0) > 1000);
                }
            }
            RemoteTrack::Video(track) => {
                let mut stream = NativeVideoStream::new(track.rtc_track());
                while let Some(frame) = stream.next().await {
                    let (width, height) = (frame.buffer.width(), frame.buffer.height());
                    frame_pool(|| drop(frame));
                    if width <= 2 {
                        continue;
                    }
                    let mut counts = counts.lock().unwrap();
                    let r = counts.entry(key.clone()).or_default();
                    r.frames += 1;
                    r.width = width;
                    r.height = height;
                }
            }
        }
    })
}

async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < WAIT, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Waits for at least `more` frames of `source` beyond what has arrived.
async fn wait_frames(viewer: &Viewer, source: TrackSource, more: u64, what: &str) {
    let start = viewer.received(source).frames;
    wait_until(what, || viewer.received(source).frames >= start + more).await;
}

/// Measure both tracks after the subscriber has decoded the new preset.
/// Compare share audio to the independently clocked mic in the same room:
/// a slow video producer must not starve the co-located audio worker.
async fn sample_share(viewer: &Viewer, width: u32, height: u32, previous: Option<&TrackSid>) {
    // Preset changes replace both publications, but the viewer may briefly see
    // both audio tracks. Measure one set of SIDs for the entire interval.
    let mut tracks = None;
    wait_until("the requested resolution and share audio", || {
        let Some((video, false)) = viewer.publication(TrackSource::Screenshare) else {
            return false;
        };
        let Some((audio, false)) = viewer.publication(TrackSource::ScreenshareAudio) else {
            return false;
        };
        let counts = viewer.counts.lock().unwrap();
        if Some(&audio) == previous
            || !counts.get(&audio).is_some_and(|r| r.loud >= 30)
            || !counts
                .get(&video)
                .is_some_and(|r| (r.width, r.height) == (width, height))
        {
            return false;
        }
        tracks = Some((video, audio));
        true
    })
    .await;
    let (video, audio) = tracks.unwrap();
    let (mic, _) = viewer.publication(TrackSource::Microphone).unwrap();
    let sample = || {
        let counts = viewer.counts.lock().unwrap();
        (counts[&video], counts[&audio].loud, counts[&mic].loud)
    };
    let (v0, a0, m0) = sample();
    let start = Instant::now();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let (r, a1, m1) = sample();
    let frames = r.frames - v0.frames;
    let fps = frames as f64 / start.elapsed().as_secs_f64();
    let (a, m) = (a1 - a0, m1 - m0);
    eprintln!("{width}x{height}: {fps:.1} decoded fps, loud chunks: share={a}, mic={m}");
    assert_eq!((r.width, r.height), (width, height));
    assert!(frames > 1, "share stalled");
    assert!(m > 0 && a * 2 >= m, "share audio starved: {a} vs {m}");
}

/// Loud audio frames from the desktop's mic over one second.
async fn loud_in_a_second(viewer: &Viewer) -> u64 {
    // Lets anything already in flight drain first.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let before = viewer.received(TrackSource::Microphone).loud;
    tokio::time::sleep(Duration::from_secs(1)).await;
    viewer.received(TrackSource::Microphone).loud - before
}

async fn call(codec: VideoCodec, audio: TrackSource) -> (LiveKit, Viewer, Session) {
    assert_eq!(std::env::var("RIPCORD_FAKE_AUDIO").as_deref(), Ok("1"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();
    let livekit = start_livekit(free_port(0));
    let url = format!("ws://127.0.0.1:{}", livekit.port);
    let viewer = Viewer::join(&url, codec, audio).await;
    let join = Join {
        allowed: Allowed::ALL,
        mic_settings: Box::new(|| Some((96_000, false))),
        transmitting: true,
        deafened: false,
        devices: Devices::default(),
        mix: Default::default(),
    };
    let session = Session::connect(&url, &token("desktop"), join)
        .await
        .unwrap();
    (livekit, viewer, session)
}

fn watch_viewer(watching: bool) -> Cmd {
    Cmd::Watch {
        identity: "viewer".into(),
        source: TrackSource::Screenshare,
        watching,
    }
}

async fn watch(session: &Session, viewer: &Viewer) {
    let theirs = viewer.own_screen_sid();
    wait_until("the viewer's share to be listed", || {
        session.read(|s| s.videos.iter().any(|v| v.sid == theirs))
    })
    .await;
    session.send(watch_viewer(true));
    watched_frames(session, viewer).await;
}

async fn watched_frames(session: &Session, viewer: &Viewer) {
    let sid = viewer.own_screen_sid();
    let mut frames = session.subscribe_frames();
    tokio::time::timeout(WAIT, async {
        for _ in 0..15 {
            frames.changed().await.unwrap();
            assert!(session.read(|s| {
                s.watching[&sid]
                    .frame
                    .as_ref()
                    .is_some_and(|f| frame_width(f) == 320)
            }));
        }
    })
    .await
    .expect("fresh decoded frames on the desktop");
}

fn frame_width(frame: &Frame) -> usize {
    #[cfg(target_os = "macos")]
    {
        objc2_core_video::CVPixelBufferGetWidth(&frame.0)
    }
    #[cfg(not(target_os = "macos"))]
    frame.0.size(0).width.into()
}

#[cfg(not(target_os = "macos"))]
fn orange_corners(frame: &Frame) -> [bool; 2] {
    let pixels = frame.0.as_bytes(0).unwrap();
    [0, frame_width(frame) - 1].map(|x| {
        let bgra = &pixels[4 * x..][..4];
        bgra[0] < 40 && bgra[1] > 150 && bgra[2] > 230
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
#[ignore = "needs livekit-server; run by scripts/e2e.sh"]
async fn a_quick_mic_toggle_keeps_the_last_state() {
    let (livekit, viewer, session) = call(VideoCodec::H264, TrackSource::Microphone).await;
    let rooms = RoomClient::with_api_key(
        &format!("http://127.0.0.1:{}", livekit.port),
        "devkey",
        SECRET,
    );
    wait_until("audible remote tone", || session.fake_playback().loud > 50).await;
    let mic = viewer
        .room
        .local_participant()
        .track_publications()
        .into_values()
        .find(|p| p.source() == TrackSource::Microphone)
        .unwrap()
        .track()
        .unwrap();
    for muted in [false, true] {
        // Toggle without yielding. A single Tokio worker can run the last
        // spawned send first, with no other worker to steal it.
        let track = mic.clone();
        tokio::spawn(async move {
            track.mute();
            track.unmute();
            if muted {
                track.mute();
            }
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        let before = session.fake_playback().loud;
        tokio::time::sleep(Duration::from_secs(1)).await;
        let loud = session.fake_playback().loud - before;
        let viewer = rooms.get_participant(ROOM, "viewer").await.unwrap();
        let published = viewer
            .tracks
            .iter()
            .find(|t| t.sid == mic.sid().as_str())
            .unwrap();
        assert_eq!(published.muted, muted);
        if muted {
            assert_eq!(loud, 0);
        } else {
            assert!(loud > 50, "stale mute");
        }
    }
    session.leave().await;
    viewer.room.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs livekit-server; run by scripts/e2e.sh"]
async fn audio_controls_cut_off_live_audio_while_the_media_worker_is_stalled() {
    for source in [TrackSource::Microphone, TrackSource::ScreenshareAudio] {
        let (_livekit, viewer, session) = call(VideoCodec::H264, source).await;
        if source == TrackSource::ScreenshareAudio {
            watch(&session, &viewer).await;
        }
        let meter = session.fake_playback_meter();
        wait_until("audio in both directions", || {
            meter().loud > 50 && viewer.received(TrackSource::Microphone).loud > 50
        })
        .await;
        assert!(meter().mic_sent > 0);
        let changes = session.subscribe();
        // Stop-share always notifies the UI. Hold that notification so the
        // worker cannot take the next command, but both audio paths run.
        let stall_worker = || {
            let stall = changes.borrow();
            session.send(Cmd::Share(None));
            stall
        };
        let mic_live = async || {
            assert!(loud_in_a_second(&viewer).await > 50);
            assert!(matches!(
                viewer.publication(TrackSource::Microphone),
                Some((_, false))
            ));
        };
        // Count new sends immediately. Allow one local audio buffer to
        // drain, and measure playback while the peer checks the mic.
        let cutoff = async |control: &str, stop_playback: bool| {
            let sent = meter().mic_sent;
            let (loud, before) = tokio::join!(loud_in_a_second(&viewer), async {
                tokio::time::sleep(Duration::from_millis(30)).await;
                meter()
            });
            let after = meter();
            let fresh = after.mic_sent - sent;
            let played = after.nonzero - before.nonzero;
            eprintln!(
                "{source:?} {control}: newly sent={fresh}, loud at peer after drain={loud}, played={played}"
            );
            assert_eq!((fresh, loud), (0, 0), "{control}: mic cutoff");
            assert!(after.chunks - before.chunks > 50);
            if stop_playback {
                assert_eq!(played, 0, "{control}: local playback");
            } else {
                assert!(
                    after.loud - before.loud > 50,
                    "{control}: lost the remote tone"
                );
            }
            after
        };
        if source == TrackSource::Microphone {
            for (name, resume) in [
                ("mute", Cmd::PushToTalk(0)),
                ("PTT release", Cmd::Transmit(true)),
            ] {
                let stall = stall_worker();
                mic_live().await;
                session.send(Cmd::Transmit(false));
                cutoff(name, false).await;
                assert!(matches!(
                    viewer.publication(TrackSource::Microphone),
                    Some((_, false))
                ));
                drop(stall);
                // Once the worker resumes, the next stall's live sample
                // proves the peer hears this press before we stop it again.
                let sent = meter().mic_sent;
                session.send(resume);
                wait_until("mic resumed", || meter().mic_sent > sent).await;
            }
        }
        let stall = stall_worker();
        // A stale undeafen, then a device reopen, must not restore playback
        // while the worker catches up to the latest command.
        session.send(Cmd::Deafen(false));
        session.send(Cmd::Devices(Devices::default()));
        mic_live().await;
        session.send(Cmd::Deafen(true));
        let during = cutoff("deafen", true).await;
        assert!(matches!(
            viewer.publication(TrackSource::Microphone),
            Some((_, false))
        ));
        drop(stall);
        // The stale command can mute the publication early. A reply on
        // the same queue proves the worker also finished reopening devices.
        tokio::time::timeout(WAIT, session.subscribe_room())
            .await
            .expect("worker did not finish reopening devices")
            .unwrap();
        wait_until("queued deafen applied", || {
            matches!(viewer.publication(TrackSource::Microphone), Some((_, true)))
        })
        .await;
        tokio::time::sleep(Duration::from_millis(250)).await;
        let after = meter();
        assert_eq!(
            after.nonzero, during.nonzero,
            "playback resumed during device reopen"
        );
        assert_eq!(
            after.mic_sent, during.mic_sent,
            "mic resumed during device reopen"
        );
        session.send(Cmd::Deafen(false));
        wait_until("both directions after undeafen", || {
            meter().loud > after.loud + 30 && meter().mic_sent > after.mic_sent
        })
        .await;

        let stall = stall_worker();
        let playing = meter();
        mic_live().await;
        assert!(meter().loud > playing.loud + 30);
        let left = tokio::spawn(session.leave());
        cutoff("leave", true).await;
        assert!(!left.is_finished());
        drop(stall);
        left.await.unwrap();
        viewer.room.close().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs livekit-server; run by scripts/e2e.sh"]
async fn a_replacement_cannot_undo_recorded_removal() {
    removal_during_restore(false).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs livekit-server; run by scripts/e2e.sh"]
async fn a_replacement_cannot_undo_queued_removal() {
    removal_during_restore(true).await;
}

async fn removal_during_restore(queued: bool) {
    let (livekit, viewer, session) = call(VideoCodec::H264, TrackSource::Microphone).await;
    wait_until("published mic", || {
        viewer.publication(TrackSource::Microphone).is_some()
    })
    .await;
    let restore = || {
        session.restore(
            format!("ws://127.0.0.1:{}", livekit.port),
            token("desktop"),
            Allowed {
                mic: false,
                ..Allowed::ALL
            },
            false,
            ripcord_client::diagnostics::Action::local("voice.restoreOrJoin"),
        )
    };
    let events = if queued {
        Some(
            tokio::time::timeout(WAIT, session.subscribe_room())
                .await
                .unwrap()
                .unwrap(),
        )
    } else {
        None
    };
    let changes = session.subscribe();
    // Block the worker at its snapshot notification, after it has chosen
    // to replace the room but before it can close it or read more events.
    let stall = queued.then(|| changes.borrow());
    let pending = queued.then(restore);
    if queued {
        wait_until("replacement started", || !session.read(|s| s.allowed.mic)).await;
    }
    let rooms = RoomClient::with_api_key(
        &format!("http://127.0.0.1:{}", livekit.port),
        "devkey",
        SECRET,
    );
    rooms.remove_participant(ROOM, "desktop").await.unwrap();
    wait_until("desktop removed", || {
        viewer.publication(TrackSource::Microphone).is_none()
    })
    .await;
    let removed =
        || session.read(|s| s.ended == Some(livekit::DisconnectReason::ParticipantRemoved));
    if let Some(mut events) = events {
        // The viewer can lose the mic before the desktop even gets the kick.
        // LiveKit dispatches to the worker's queue before this later subscriber.
        tokio::time::timeout(WAIT, async {
            loop {
                if let RoomEvent::Disconnected { reason } = events
                    .recv()
                    .await
                    .expect("room closed without a disconnect")
                {
                    assert_eq!(reason, livekit::DisconnectReason::ParticipantRemoved);
                    break;
                }
            }
        })
        .await
        .expect("desktop SDK did not queue removal");
        assert!(!removed(), "worker already recorded removal");
    } else {
        wait_until("worker recorded removal", removed).await;
    }
    drop(stall);
    let result = pending.unwrap_or_else(restore).await.unwrap();
    assert!(
        removed(),
        "lost removal (queued: {queued}, result: {result:?})"
    );
    assert!(result.is_err());
    session.leave().await;
    viewer.room.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs livekit-server; run by scripts/e2e.sh"]
async fn a_late_mic_grant_cannot_revive_a_previous_talk_press() {
    let (livekit, viewer, session) = call(VideoCodec::H264, TrackSource::Microphone).await;
    session.send(Cmd::Transmit(false));
    session.send(Cmd::PushToTalk(0));
    wait_until("talk press", || {
        viewer.received(TrackSource::Microphone).loud > 50
    })
    .await;
    let rooms = RoomClient::with_api_key(
        &format!("http://127.0.0.1:{}", livekit.port),
        "devkey",
        SECRET,
    );
    let grant = |can_publish| {
        rooms.update_participant(
            ROOM,
            "desktop",
            UpdateParticipantOptions {
                permission: Some(ParticipantPermission {
                    can_subscribe: true,
                    can_publish,
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
    };
    grant(false).await.unwrap();
    wait_until("mic revoke", || {
        !session.read(|s| s.allowed.mic) && viewer.publication(TrackSource::Microphone).is_none()
    })
    .await;
    // The seat restore can confirm SPEAK before LiveKit grants it.
    session
        .restore(
            format!("ws://127.0.0.1:{}", livekit.port),
            token("desktop"),
            Allowed::ALL,
            true,
            ripcord_client::diagnostics::Action::local("voice.restoreOrJoin"),
        )
        .await
        .unwrap()
        .unwrap();
    assert!(session.read(|s| s.allowed.mic));
    assert!(viewer.publication(TrackSource::Microphone).is_none());
    grant(true).await.unwrap();
    wait_until("muted replacement mic", || {
        matches!(viewer.publication(TrackSource::Microphone), Some((_, true)))
    })
    .await;
    session.send(Cmd::PushToTalk(0));
    assert_eq!(loud_in_a_second(&viewer).await, 0);
    session.send(Cmd::Transmit(true));
    assert!(loud_in_a_second(&viewer).await > 50);
    session.leave().await;
    viewer.room.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs livekit-server; run by scripts/e2e.sh"]
async fn advanced_noise_suppression_switches_on_the_live_mic() {
    let (_livekit, viewer, session) = call(VideoCodec::H264, TrackSource::Microphone).await;
    wait_until("the desktop's mic to sound at the viewer", || {
        viewer.received(TrackSource::Microphone).loud > 50
    })
    .await;
    let mic = viewer.publication(TrackSource::Microphone).unwrap();
    let before = viewer.received(TrackSource::Microphone).frames;
    let mut devices = Devices {
        advanced_noise_suppression: true,
        ..Default::default()
    };
    session.send(Cmd::Devices(devices.clone()));
    assert!(
        loud_in_a_second(&viewer).await < 10,
        "steady tone suppressed"
    );
    assert!(
        viewer.received(TrackSource::Microphone).frames - before > 50,
        "the viewer still receives filtered frames"
    );
    assert_eq!(
        viewer.publication(TrackSource::Microphone),
        Some(mic.clone())
    );
    assert!(session.take_problem().is_none());
    session.send(Cmd::Transmit(false));
    devices.processing.noise_suppression = false;
    session.send(Cmd::Devices(devices));
    assert_eq!(loud_in_a_second(&viewer).await, 0, "reopening stays muted");
    session.send(Cmd::Transmit(true));
    assert!(loud_in_a_second(&viewer).await > 50, "the mic is back");
    assert_eq!(viewer.publication(TrackSource::Microphone), Some(mic));
    session.leave().await;
    viewer.room.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs livekit-server; run by scripts/e2e.sh"]
async fn mic_mute_deafen_share_watch_and_revoke() {
    let (livekit, viewer, session) = call(VideoCodec::H264, TrackSource::Microphone).await;

    // Both tones are continuous. A change to one speaker must not hide the other.
    wait_until("the desktop's mic to sound at the viewer", || {
        viewer.received(TrackSource::Microphone).loud > 50
    })
    .await;
    let both_speaking =
        || session.read(|s| s.speaking.contains("viewer") && s.speaking.contains("desktop"));
    wait_until("both participants speaking", both_speaking).await;

    // Mute and deafen both silence the mic and mute its publication.
    for (mute, unmute, deafen) in [
        (Cmd::Transmit(false), Cmd::Transmit(true), false),
        (Cmd::Deafen(true), Cmd::Deafen(false), true),
        (Cmd::Deafen(true), Cmd::Deafen(false), true),
    ] {
        session.send(mute);
        wait_until("the mic to show muted", || {
            viewer
                .publication(TrackSource::Microphone)
                .is_some_and(|(_, muted)| muted)
        })
        .await;
        let before = session.fake_playback();
        assert_eq!(loud_in_a_second(&viewer).await, 0, "the mic is silent");
        wait_until("only the viewer speaking", || {
            session.read(|s| s.speaking.contains("viewer") && !s.speaking.contains("desktop"))
        })
        .await;
        let after = session.fake_playback();
        assert!(after.chunks - before.chunks > 100);
        if deafen {
            assert_eq!(
                after.nonzero, before.nonzero,
                "silent speakers while deafened"
            );
        } else {
            assert!(
                after.loud - before.loud > 50,
                "muting still plays the viewer"
            );
        }
        session.send(unmute);
        wait_until("the mic to show unmuted", || {
            viewer
                .publication(TrackSource::Microphone)
                .is_some_and(|(_, muted)| !muted)
        })
        .await;
        assert!(loud_in_a_second(&viewer).await > 50, "the mic is back");
        let played = session.fake_playback().loud - after.loud;
        eprintln!(
            "deafen={deafen}: {} of {} speaker chunks nonzero while muted, {played} loud after",
            after.nonzero - before.nonzero,
            after.chunks - before.chunks
        );
        assert!(
            played > 50,
            "only {played} loud chunks after unmute/undeafen"
        );
        wait_until("both participants speaking again", both_speaking).await;
    }

    // Changing devices reopens them without republishing the mic, which
    // would leave a transceiver behind each time.
    let (mic_sid, _) = viewer.publication(TrackSource::Microphone).unwrap();
    session.send(Cmd::Devices(Devices::default()));
    assert!(loud_in_a_second(&viewer).await > 50, "the mic is back");
    assert_eq!(
        viewer.publication(TrackSource::Microphone).unwrap().0,
        mic_sid,
        "the mic stays one published track"
    );

    // A share reaches the viewer; stopping mutes it and starting again
    // reuses the same published track.
    session.send(Cmd::Share(Some((
        ShareSource::Synthetic,
        ShareSound::System,
        P1080_60,
    ))));
    wait_frames(&viewer, TrackSource::Screenshare, 60, "the share's frames").await;
    sample_share(&viewer, 1920, 1080, None).await;
    let (sid, muted) = viewer.publication(TrackSource::Screenshare).unwrap();
    assert!(!muted);
    assert!(session.read(|s| s.sharing.is_some()));
    session.send(Cmd::Share(None));
    wait_until("the share to show stopped", || {
        viewer
            .publication(TrackSource::Screenshare)
            .is_some_and(|(_, muted)| muted)
    })
    .await;
    assert!(session.read(|s| s.sharing.is_none()));
    session.send(Cmd::Share(Some((
        ShareSource::Synthetic,
        ShareSound::System,
        P1080_60,
    ))));
    wait_until("the share to show started", || {
        viewer
            .publication(TrackSource::Screenshare)
            .is_some_and(|(_, muted)| !muted)
    })
    .await;
    wait_frames(
        &viewer,
        TrackSource::Screenshare,
        30,
        "frames after a restart",
    )
    .await;
    assert_eq!(
        viewer.publication(TrackSource::Screenshare).unwrap().0,
        sid,
        "the share stays one published track"
    );

    // A rate-only change also needs a fresh encoding. Measure delivery, not
    // a hardware-dependent minimum FPS on shared CI machines.
    let presets = [P1080_120, P1440_30].into_iter();
    #[cfg(windows)]
    let presets = {
        use ripcord_desktop::media::{P720_30, P1440_60, SCREEN_PRESETS};
        // Cover every size and rate plus the highest bitrate on PRs. The
        // full Windows regression also measures every intermediate pairing.
        let sample = std::env::var("RIPCORD_SAMPLE_PRESETS").as_deref() == Ok("1");
        presets.chain(SCREEN_PRESETS.into_iter().filter(move |p| {
            ![P1080_60, P1080_120, P1440_30].contains(p)
                && (!sample || [P720_30, P1440_60].contains(p))
        }))
    };
    for preset in presets {
        let (old_audio, _) = viewer.publication(TrackSource::ScreenshareAudio).unwrap();
        session.send(Cmd::Share(Some((
            ShareSource::Synthetic,
            ShareSound::System,
            preset,
        ))));
        eprintln!("target {}", preset.name);
        sample_share(&viewer, preset.width, preset.height, Some(&old_audio)).await;
        assert_eq!(session.read(|s| s.sharing.unwrap().1), preset);
    }

    // Revoking video unpublishes both sources and clears the preview.
    session.send(Cmd::Camera(Some("ripcord:synthetic".into())));
    wait_until("both local previews", || {
        session.read(|s| s.preview().is_some() && s.screen_preview().is_some())
    })
    .await;
    let rooms = RoomClient::with_api_key(
        &format!("http://127.0.0.1:{}", livekit.port),
        "devkey",
        SECRET,
    );
    rooms
        .update_participant(
            ROOM,
            "desktop",
            UpdateParticipantOptions {
                permission: Some(ParticipantPermission {
                    can_subscribe: true,
                    can_publish: true,
                    can_publish_sources: vec![2], // microphone only
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    wait_until("the revoked share to be unpublished", || {
        viewer.publication(TrackSource::Screenshare).is_none()
            && viewer.publication(TrackSource::ScreenshareAudio).is_none()
            && viewer.publication(TrackSource::Camera).is_none()
            && session.read(|s| {
                !s.allowed.screen
                    && s.sharing.is_none()
                    && s.screen_preview().is_none()
                    && s.camera.is_none()
                    && s.preview().is_none()
            })
    })
    .await;
    assert!(viewer.publication(TrackSource::Microphone).is_some());

    // Measure decode separately from the 1080p60 encoder on slow CI VMs.
    // The restart test also watches while publishing both video sources.
    watch(&session, &viewer).await;
    wait_until("decoded frames of the watched share", || {
        session.read(|s| {
            s.watching
                .values()
                .any(|v| v.frame.is_some() && v.fps > 10.0)
        })
    })
    .await;
    session.send(watch_viewer(false));
    wait_until("the watched frame to clear", || {
        session.read(|s| s.watching.is_empty())
    })
    .await;

    // A regrant must not start capture. A subsequent explicit start works.
    rooms
        .update_participant(
            ROOM,
            "desktop",
            UpdateParticipantOptions {
                permission: Some(ParticipantPermission {
                    can_subscribe: true,
                    can_publish: true,
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    wait_until("video regranted", || {
        session.read(|s| s.allowed == Allowed::ALL)
    })
    .await;
    assert!(session.read(|s| s.sharing.is_none() && s.camera.is_none()));
    assert!(viewer.publication(TrackSource::Screenshare).is_none());
    video(&session, true);
    live_video(&viewer).await;
    session.leave().await;
    wait_until("the desktop to leave", || {
        viewer.room.remote_participants().is_empty()
    })
    .await;
    viewer.room.close().await.ok();
}

const SMALL: Preset = Preset {
    width: 320,
    height: 180,
    fps: 30,
    name: "180p30",
};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs livekit-server; run by scripts/e2e.sh"]
async fn share_audio_is_opt_in_on_each_start_and_requires_its_own_grant() {
    let (livekit, viewer, session) = call(VideoCodec::H264, TrackSource::Microphone).await;
    let share = |sound| session.send(Cmd::Share(Some((ShareSource::Synthetic, sound, SMALL))));
    let audio = TrackSource::ScreenshareAudio;
    let picture = TrackSource::Screenshare;
    share(ShareSound::Off);
    wait_frames(&viewer, picture, 12, "silent picture").await;
    let (sid, _) = viewer.publication(picture).unwrap();
    assert!(viewer.publication(audio).is_none());

    let mut events = viewer.room.subscribe();
    share(ShareSound::App(17));
    wait_until("app tone", || viewer.received(audio).loud > 30).await;
    share(ShareSound::Off);
    wait_until("previous audio muted", || {
        viewer.publication(audio).is_some_and(|(_, muted)| muted)
    })
    .await;
    wait_frames(&viewer, picture, 15, "silent restart").await;
    let before = viewer.received(audio).loud;
    assert!(
        loud_in_a_second(&viewer).await > 50,
        "the mic is independent"
    );
    assert_eq!(viewer.received(audio).loud, before);
    // A transient mute ends the watch even if we unmute the same SID again.
    while let Ok(event) = events.try_recv() {
        if let RoomEvent::TrackMuted { publication, .. } = event {
            assert_ne!(publication.sid(), sid, "switching ended the watch");
        }
    }
    assert_eq!(viewer.publication(picture), Some((sid, false)));
    share(ShareSound::System);
    wait_until("system tone", || viewer.received(audio).loud > before + 30).await;

    RoomClient::with_api_key(
        &format!("http://127.0.0.1:{}", livekit.port),
        "devkey",
        SECRET,
    )
    .update_participant(
        ROOM,
        "desktop",
        UpdateParticipantOptions {
            permission: Some(ParticipantPermission {
                can_subscribe: true,
                can_publish: true,
                can_publish_sources: vec![2, 3], // mic and screen, no share audio
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    wait_until("audio revoked and capture stopped", || {
        session.read(|s| s.allowed.screen && !s.allowed.screen_audio && s.sharing.is_none())
            && viewer.publication(audio).is_none()
            && viewer.publication(picture).is_none()
    })
    .await;
    share(ShareSound::App(17));
    wait_until("audio request refused", || {
        session
            .take_problem()
            .is_some_and(|p| p.contains("may not share audio"))
    })
    .await;
    share(ShareSound::Off);
    wait_frames(&viewer, picture, 15, "video-only permission").await;
    assert!(viewer.publication(audio).is_none());
    session.leave().await;
    viewer.room.close().await.unwrap();
}

fn video(session: &Session, on: bool) {
    session.send(Cmd::Share(on.then_some((
        ShareSource::Synthetic,
        ShareSound::System,
        SMALL,
    ))));
    session.send(Cmd::Camera(on.then(|| "ripcord:synthetic".into())));
}

async fn live_video(viewer: &Viewer) {
    for (source, width) in [(TrackSource::Camera, 1280), (TrackSource::Screenshare, 320)] {
        wait_frames(viewer, source, 12, &format!("fresh {source:?} frames")).await;
        assert_eq!(viewer.received(source).width, width);
    }
    let before = viewer.received(TrackSource::ScreenshareAudio).loud;
    wait_until("fresh screen audio", || {
        viewer.received(TrackSource::ScreenshareAudio).loud > before + 30
    })
    .await;
}

async fn stopped(viewer: &Viewer) {
    for source in [
        TrackSource::Camera,
        TrackSource::Screenshare,
        TrackSource::ScreenshareAudio,
    ] {
        wait_until(&format!("muted {source:?}"), || {
            viewer.publication(source).is_some_and(|(_, muted)| muted)
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs livekit-server; run by scripts/e2e.sh"]
async fn connection_stats_follow_live_tracks() {
    let (livekit, viewer, session) = call(VideoCodec::H264, TrackSource::Microphone).await;
    video(&session, true);
    live_video(&viewer).await;
    watch(&session, &viewer).await;
    // GPUI subscribes from outside the Tokio runtime.
    let mut samples =
        std::thread::scope(|scope| scope.spawn(|| session.connection_stats()).join().unwrap());
    tokio::time::timeout(WAIT, samples.changed())
        .await
        .unwrap()
        .unwrap();
    assert!(
        samples
            .borrow()
            .tracks
            .iter()
            .all(|s| s.bitrate_bps.is_empty())
    );
    wait_until("quality, feedback and rates for all six tracks", || {
        let sample = samples.borrow();
        session.read(|s| s.quality.is_some())
            && sample.rtt_ms.is_some()
            && sample.tracks.len() == 6
            && sample.tracks.iter().all(|s| {
                s.bitrate_bps.len() >= 2
                    && s.bitrate_bps.last().is_some_and(|&bps| bps > 0.0)
                    && s.codec.is_some()
                    && s.jitter_ms.is_some()
                    && s.loss_percent.is_some()
            })
    })
    .await;
    let sample = samples.borrow().clone();
    eprintln!("{:?}: {sample:?}", session.read(|s| s.quality));
    for (identity, source, resolution) in [
        (None, TrackSource::Camera, Some((1280, 720))),
        (None, TrackSource::Screenshare, Some((320, 180))),
        (None, TrackSource::ScreenshareAudio, None),
        (None, TrackSource::Microphone, None),
        (Some("viewer"), TrackSource::Microphone, None),
        (Some("viewer"), TrackSource::Screenshare, Some((320, 180))),
    ] {
        let stream = sample
            .tracks
            .iter()
            .find(|s| s.identity.as_deref() == identity && s.source == source)
            .unwrap();
        assert_eq!(stream.resolution, resolution);
        if resolution.is_some() {
            assert!(stream.fps.is_some_and(|fps| (1.0..100.0).contains(&fps)));
        } else {
            assert!(stream.fps.is_none());
            assert!((1_000.0..500_000.0).contains(stream.bitrate_bps.last().unwrap()));
        }
    }
    video(&session, false);
    session.send(watch_viewer(false));
    wait_until("only microphones remain", || {
        let sample = samples.borrow();
        sample.tracks.len() == 2
            && sample
                .tracks
                .iter()
                .all(|s| s.source == TrackSource::Microphone)
    })
    .await;
    // Keep the same receiver while replacing the room as a listener.
    session
        .restore(
            format!("ws://127.0.0.1:{}", livekit.port),
            token("desktop"),
            Allowed {
                mic: false,
                ..Allowed::ALL
            },
            false,
            ripcord_client::diagnostics::Action::local("voice.restoreOrJoin"),
        )
        .await
        .unwrap()
        .unwrap();
    wait_until("fresh audio in the replacement room", || {
        let sample = samples.borrow();
        matches!(&sample.tracks[..], [s] if s.identity.as_deref() == Some("viewer")
            && s.source == TrackSource::Microphone && s.bitrate_bps.last().is_some_and(|&bps| bps > 0.0))
    })
    .await;
    session.leave().await;
    wait_until("subscription closed", || samples.has_changed().is_err()).await;
    viewer.room.close().await.unwrap();
}

// Also run against the fault-injected encoder: a change of implementation
// must not republish a track, strand its subscriber, or stop either tone.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs livekit-server; run by Windows CI"]
async fn windows_share_keeps_viewer_audio_and_camera() {
    let (_livekit, viewer, session) = call(VideoCodec::H264, TrackSource::Microphone).await;
    session.send(Cmd::Camera(Some("ripcord:synthetic".into())));
    session.send(Cmd::Share(Some((
        ShareSource::Synthetic,
        ShareSound::System,
        P1080_60,
    ))));
    let sources = [
        TrackSource::Screenshare,
        TrackSource::ScreenshareAudio,
        TrackSource::Camera,
        TrackSource::Microphone,
    ];
    let publications = || sources.map(|source| viewer.publication(source).unwrap());
    for source in sources {
        wait_frames(&viewer, source, 5, "initial media").await;
    }
    let before = publications();
    eprintln!("initial publications: {before:?}");
    sample_share(&viewer, 1920, 1080, None).await;
    for source in sources {
        wait_frames(
            &viewer,
            source,
            15,
            "continued decode on the original publications",
        )
        .await;
    }
    assert_eq!(viewer.received(TrackSource::Camera).width, 1280);
    assert_eq!(viewer.received(TrackSource::Screenshare).width, 1920);
    assert_eq!(publications(), before);
    session.leave().await;
    viewer.room.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs livekit-server; run by scripts/e2e.sh"]
async fn camera_preview_and_remote_decode_are_independent_of_watching() {
    let (_livekit, viewer, session) = call(VideoCodec::H264, TrackSource::Microphone).await;
    session.send(Cmd::Camera(Some("ripcord:synthetic".into())));
    wait_until("preview without watching", || {
        session.read(|s| s.preview().is_some())
    })
    .await;
    assert!(session.read(|s| s.watching.is_empty()));
    watch(&session, &viewer).await;
    wait_until("first camera decode on the peer", || {
        viewer.received(TrackSource::Camera).frames > 0
    })
    .await;
    let preview_matches = |mirrored: bool| {
        let frame = session.read(|s| s.preview()).unwrap();
        // macOS uses a native surface and a different moving test pattern.
        #[cfg(target_os = "macos")]
        {
            frame_width(&frame) == if mirrored { 320 } else { 1280 }
        }
        #[cfg(not(target_os = "macos"))]
        {
            orange_corners(&frame) == [!mirrored, mirrored]
        }
    };
    assert!(preview_matches(false));
    session.set_mirror_preview(true);
    wait_until("mirrored preview", || preview_matches(true)).await;
    let mut previews = session.subscribe_preview();
    let before = viewer.received(TrackSource::Camera).frames;
    let start = Instant::now();
    tokio::time::timeout(WAIT, async {
        for _ in 0..15 {
            previews.changed().await.unwrap();
            let preview = session.read(|s| s.preview()).unwrap();
            assert_eq!(frame_width(&preview), 320);
        }
    })
    .await
    .expect("fresh preview while watching");
    let remote = viewer.received(TrackSource::Camera);
    eprintln!(
        "Camera: 15 preview frames in {:?}, {} remote frames at {}x{}",
        start.elapsed(),
        remote.frames - before,
        remote.width,
        remote.height
    );
    assert_eq!((remote.width, remote.height), (1280, 720));
    assert!(remote.frames > before + 1);
    session.set_mirror_preview(false);
    wait_until("original preview", || preview_matches(false)).await;
    session.send(Cmd::Camera(None));
    assert!(session.read(|s| s.preview().is_none()));
    wait_until("camera stopped", || session.read(|s| s.camera.is_none())).await;
    watched_frames(&session, &viewer).await;
    assert!(session.read(|s| s.preview().is_none()));
    session.leave().await;
    viewer.room.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs livekit-server; run by scripts/e2e.sh"]
async fn switching_active_sources_and_stopping_on_failure() {
    let (_livekit, viewer, session) = call(VideoCodec::H264, TrackSource::Microphone).await;
    session.set_mirror_preview(true);
    video(&session, true);
    live_video(&viewer).await;
    session.set_screen_preview_hidden(true);
    live_video(&viewer).await;
    assert!(session.read(|s| s.preview().is_some() && s.screen_preview().is_none()));
    session.set_screen_preview_hidden(false);
    wait_until("both previews restored", || {
        session.read(|s| s.preview().is_some() && s.screen_preview().is_some())
    })
    .await;
    // The synthetic orange corner moves only on the local camera.
    #[cfg(not(target_os = "macos"))]
    session.read(|s| {
        assert_eq!(orange_corners(&s.preview().unwrap()), [false, true]);
        assert_eq!(orange_corners(&s.screen_preview().unwrap()), [true, false]);
    });
    session.send(Cmd::SwitchCamera("ripcord:synthetic".into()));
    wait_frames(
        &viewer,
        TrackSource::Camera,
        30,
        "camera frames after switching",
    )
    .await;
    assert!(session.read(|s| s.camera.as_deref() == Some("ripcord:synthetic")));
    assert!(session.read(|s| s.preview().is_some()));
    assert_eq!(session.take_problem(), None);
    session.send(Cmd::SwitchCamera("\0".into()));
    wait_until("failed camera switch", || session.take_problem().is_some()).await;
    assert!(
        session
            .read(|s| s.camera.is_none() && s.preview().is_none() && s.screen_preview().is_some())
    );
    // A camera operation can wait for OS permission. Block the worker on
    // its camera-state notification while the screen keeps changing.
    let changes = session.subscribe();
    let stall = changes.borrow();
    session.send(Cmd::Camera(None));
    let mut updates = session.subscribe_preview();
    tokio::time::timeout(Duration::from_secs(4), async {
        for _ in 0..3 {
            updates.changed().await.unwrap();
            assert!(session.read(|s| s.screen_preview().is_some()));
        }
    })
    .await
    .expect("fresh screen previews during a slow camera operation");
    // A preference change after failure is not permission to start again.
    session.send(Cmd::SwitchCamera("ripcord:synthetic".into()));
    session.send(Cmd::Share(Some((
        ShareSource::Window(0),
        ShareSound::Off,
        SMALL,
    ))));
    // Confirmation revokes the previous capture even before the worker can switch.
    assert!(session.read(|s| s.screen_preview().is_none()));
    drop(stall);
    wait_until("failed screen switch", || session.take_problem().is_some()).await;
    assert!(
        session.read(|s| s.camera.is_none() && s.sharing.is_none() && s.screen_preview().is_none())
    );
    stopped(&viewer).await;
    video(&session, true);
    live_video(&viewer).await;
    session.send(Cmd::Share(None));
    assert!(session.read(|s| s.screen_preview().is_none() && s.preview().is_some()));
    wait_frames(
        &viewer,
        TrackSource::Camera,
        10,
        "camera after stopping share",
    )
    .await;
    session.send(Cmd::Camera(None));
    session.send(Cmd::SwitchCamera("ripcord:synthetic".into()));
    wait_until("both stops to finish", || {
        session.read(|s| s.camera.is_none() && s.sharing.is_none())
    })
    .await;
    assert!(session.read(|s| s.camera.is_none()));
    stopped(&viewer).await;
    session.leave().await;
    viewer.room.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs livekit-server; run by scripts/e2e.sh"]
async fn livekit_restart_preserves_media_and_controls() {
    // Software frames are possible after renegotiation even when both
    // publishers initially requested H.264. The viewer sends only screen
    // audio, so a live microphone can't mask a lost watch subscription.
    let (mut livekit, viewer, session) = call(VideoCodec::VP8, TrackSource::ScreenshareAudio).await;
    video(&session, true);
    live_video(&viewer).await;
    assert_eq!(session.fake_playback().loud, 0);
    watch(&session, &viewer).await;
    for active in [true, false] {
        let old = viewer.publication(TrackSource::Microphone).unwrap().0;
        let port = livekit.port;
        drop(livekit);
        livekit = start_livekit(port);
        wait_until("republished microphone", || {
            viewer
                .publication(TrackSource::Microphone)
                .is_some_and(|(sid, muted)| sid != old && muted != active)
        })
        .await;
        // The channel disables DTX, unlike the SDK default.
        let mic = viewer.publication(TrackSource::Microphone).unwrap().0;
        let desktop = &viewer.room.remote_participants()[&ParticipantIdentity("desktop".into())];
        assert!(
            desktop.track_publications()[&mic]
                .audio_features()
                .contains(&livekit_protocol::AudioTrackFeature::TfNoDtx)
        );
        if !active {
            stopped(&viewer).await;
            assert_eq!(loud_in_a_second(&viewer).await, 0);
            session.send(Cmd::Transmit(true));
            video(&session, true);
        }
        live_video(&viewer).await;
        let before = session.fake_playback().loud;
        assert!(loud_in_a_second(&viewer).await > 50);
        assert!(session.fake_playback().loud - before > 50);
        session.send(Cmd::Transmit(false));
        video(&session, false);
        stopped(&viewer).await;
        watched_frames(&session, &viewer).await;
    }
    session.send(watch_viewer(false));
    tokio::time::sleep(Duration::from_millis(500)).await;
    let before = session.fake_playback();
    wait_until("another half second of playback", || {
        session.fake_playback().chunks >= before.chunks + 50
    })
    .await;
    assert_eq!(session.fake_playback().loud, before.loud);
    session.leave().await;
    viewer.room.close().await.unwrap();
}
