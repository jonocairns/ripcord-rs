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
use objc2::rc::autoreleasepool;
use ripcord_desktop::media::{Allowed, Cmd, Join, P1080_60, Session, ShareSource, audio::Devices};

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

fn free_port() -> u16 {
    loop {
        let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = tcp.local_addr().unwrap().port();
        if std::net::UdpSocket::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

fn start_livekit() -> LiveKit {
    let bin = std::env::var("RIPCORD_LIVEKIT_BIN").unwrap_or_else(|_| {
        format!(
            "{}/.cache/rc-livekit/livekit-server-1.14.0",
            std::env::var("HOME").unwrap()
        )
    });
    let (port, rtc) = (free_port(), free_port());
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

/// What the viewer decoded, by publisher identity and source.
#[derive(Default, Clone, Copy, Debug)]
struct Received {
    frames: u64,
    /// Audio frames with a sample above -30 dBFS.
    loud: u64,
}

/// Keyed by `identity/source`, since `TrackSource` is not `Hash`.
type Counts = Arc<Mutex<HashMap<String, Received>>>;

fn key(identity: &str, source: TrackSource) -> String {
    format!("{identity}/{source:?}")
}

/// The other participant: subscribes to everything, counts what it decodes,
/// and publishes a tone and a small screen share for the desktop.
struct Viewer {
    room: Arc<Room>,
    counts: Counts,
}

impl Viewer {
    async fn join(url: &str) -> Viewer {
        let mut options = RoomOptions::default();
        options.single_peer_connection = false;
        let (room, mut events) = Room::connect(url, &token("viewer"), options).await.unwrap();
        let counts = Counts::default();
        let listen_counts = counts.clone();
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                if let RoomEvent::TrackSubscribed {
                    track,
                    publication,
                    participant,
                } = event
                {
                    let key = key(participant.identity().as_str(), publication.source());
                    spawn_counter(listen_counts.clone(), key, track);
                }
            }
        });
        let room = Arc::new(room);
        let (tone, tx) = ripcord_desktop::media::audio::pcm_track("viewer-mic");
        room.local_participant()
            .publish_track(
                LocalTrack::Audio(tone),
                TrackPublishOptions {
                    source: TrackSource::Microphone,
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
        let source = NativeVideoSource::new(
            VideoResolution {
                width: 640,
                height: 360,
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
                    video_codec: VideoCodec::H264,
                    simulcast: false,
                    // The SDK's default for a 360p screen share is about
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
        std::thread::spawn(move || {
            let mut n = 0u32;
            loop {
                n = n.wrapping_add(1);
                let mut buffer = I420Buffer::new(640, 360);
                let (y, u, v) = buffer.data_mut();
                for (i, p) in y.iter_mut().enumerate() {
                    *p = ((i as u32 + n * 7) % 220) as u8 + 16;
                }
                u.fill(128);
                v.fill(128);
                autoreleasepool(|_| {
                    source.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, buffer))
                });
                std::thread::sleep(Duration::from_millis(33));
            }
        });
        Viewer { room, counts }
    }

    fn received(&self, source: TrackSource) -> Received {
        self.counts
            .lock()
            .unwrap()
            .get(&key("desktop", source))
            .copied()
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

fn spawn_counter(counts: Counts, key: String, track: RemoteTrack) {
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
                    autoreleasepool(|_| drop(frame));
                    counts
                        .lock()
                        .unwrap()
                        .entry(key.clone())
                        .or_default()
                        .frames += 1;
                }
            }
        }
    });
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

/// Loud audio frames from the desktop's mic over one second.
async fn loud_in_a_second(viewer: &Viewer) -> u64 {
    // Lets anything already in flight drain first.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let before = viewer.received(TrackSource::Microphone).loud;
    tokio::time::sleep(Duration::from_secs(1)).await;
    viewer.received(TrackSource::Microphone).loud - before
}

#[test]
#[ignore = "needs livekit-server; run by scripts/e2e.sh"]
fn mic_mute_deafen_share_watch_and_revoke() {
    // SAFETY: set before any thread of this test reads the environment.
    unsafe { std::env::set_var("RIPCORD_FAKE_AUDIO", "1") };
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let livekit = start_livekit();
    let url = format!("ws://127.0.0.1:{}", livekit.port);
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let viewer = Viewer::join(&url).await;
        let join = Join {
            allowed: Allowed::ALL,
            transmitting: true,
            deafened: false,
            devices: Devices::default(),
        };
        let session = Session::connect(&url, &token("desktop"), join)
            .await
            .unwrap();

        // The mic reaches the other participant, and their speech shows as
        // speaking.
        wait_until("the desktop's mic to sound at the viewer", || {
            viewer.received(TrackSource::Microphone).loud > 50
        })
        .await;
        wait_until("the viewer to show as speaking", || {
            session.read(|s| s.speaking.contains("viewer"))
        })
        .await;

        // Mute and deafen both silence the mic and mute its publication.
        for (mute, unmute) in [
            (Cmd::Transmit(false), Cmd::Transmit(true)),
            (Cmd::Deafen(true), Cmd::Deafen(false)),
        ] {
            session.send(mute);
            wait_until("the mic to show muted", || {
                viewer
                    .publication(TrackSource::Microphone)
                    .is_some_and(|(_, muted)| muted)
            })
            .await;
            assert_eq!(loud_in_a_second(&viewer).await, 0, "the mic is silent");
            session.send(unmute);
            wait_until("the mic to show unmuted", || {
                viewer
                    .publication(TrackSource::Microphone)
                    .is_some_and(|(_, muted)| !muted)
            })
            .await;
            assert!(loud_in_a_second(&viewer).await > 50, "the mic is back");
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
        session.send(Cmd::Share(Some((ShareSource::Synthetic, P1080_60))));
        wait_frames(&viewer, TrackSource::Screenshare, 60, "the share's frames").await;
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
        session.send(Cmd::Share(Some((ShareSource::Synthetic, P1080_60))));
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

        // Watching the viewer's share decodes it into frames for the UI.
        let theirs = viewer.own_screen_sid();
        wait_until("the viewer's share to be listed", || {
            session.read(|s| s.videos.iter().any(|v| v.sid == theirs))
        })
        .await;
        session.send(Cmd::Watch(Some(theirs)));
        wait_until("decoded frames of the watched share", || {
            session.read(|s| s.frame.is_some() && s.watched_fps > 10.0)
        })
        .await;
        session.send(Cmd::Watch(None));
        wait_until("the watched frame to clear", || {
            session.read(|s| s.frame.is_none())
        })
        .await;

        // Revoking screen sharing unpublishes the share and its audio.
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
        })
        .await;
        assert!(session.read(|s| !s.allowed.screen && s.sharing.is_none()));
        assert!(viewer.publication(TrackSource::Microphone).is_some());

        session.leave().await;
        wait_until("the desktop to leave", || {
            viewer.room.remote_participants().is_empty()
        })
        .await;
        viewer.room.close().await.ok();
    });
}
