//! Fault only the disposable server's HTTP admin client. Signalling, webhooks
//! and media still go directly to and from the supervised LiveKit process.

use super::*;
use axum::{
    Router,
    body::Bytes,
    http::{HeaderMap, StatusCode, Uri},
    routing::post,
};
use ripcord_client::protocol::methods::{SendMessage, SendMessageParams};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use tokio::time::timeout;

type Intercept = (String, oneshot::Sender<bool>);

#[derive(Default)]
struct Proxy {
    next: Arc<Mutex<Option<oneshot::Sender<Intercept>>>>,
    server: tokio::task::JoinSet<()>,
}

impl Proxy {
    /// Pause the next write until the test chooses to forward it or send 503.
    fn stall(&self, expected: &'static str) -> impl Future<Output = Result<oneshot::Sender<bool>>> {
        let (tx, rx) = oneshot::channel();
        *self.next.lock().unwrap() = Some(tx);
        async move {
            let (method, release) = timeout(Duration::from_secs(8), rx)
                .await
                .with_context(|| format!("no {expected} call"))??;
            ensure(method == expected, format!("unexpected {method}"))?;
            Ok(release)
        }
    }

    async fn listen(&mut self) -> Result<String> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let next = self.next.clone();
        let http = reqwest::Client::builder().no_proxy().build()?;
        let router = Router::new().route(
            "/twirp/livekit.RoomService/{method}",
            post(move |uri: Uri, headers: HeaderMap, body: Bytes| {
                let next = next.clone();
                let http = http.clone();
                async move {
                    if uri.host() != Some("127.0.0.1") {
                        return Err(StatusCode::FORBIDDEN);
                    }
                    let method = uri.path().rsplit('/').next().unwrap();
                    if matches!(method, "UpdateParticipant" | "RemoveParticipant") {
                        let stall = next.lock().unwrap().take();
                        if let Some(tx) = stall {
                            let (release, rx) = oneshot::channel();
                            let _ = tx.send((method.to_owned(), release));
                            if !rx.await.unwrap_or(false) {
                                return Err(StatusCode::SERVICE_UNAVAILABLE);
                            }
                        }
                    }
                    let response = http
                        .post(uri.to_string())
                        .headers(headers)
                        .body(body)
                        .send()
                        .await
                        .map_err(|_| StatusCode::BAD_GATEWAY)?;
                    Ok((
                        response.status(),
                        response
                            .bytes()
                            .await
                            .map_err(|_| StatusCode::BAD_GATEWAY)?,
                    ))
                }
            }),
        );
        self.server
            .spawn(async move { axum::serve(listener, router).await.unwrap() });
        Ok(format!("http://{addr}"))
    }
}

pub async fn run(env: &Env) -> Result<()> {
    let data = env.work_dir.join("voice-admin");
    let log = env.work_dir.join("voice-admin.log");
    std::fs::create_dir_all(&data)?;
    let mut proxy = Proxy::default();
    let addr = proxy.listen().await?;
    let port = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let server = start_server(
        &env.server_bin,
        &data,
        port,
        &log,
        &[("HTTP_PROXY", &addr), ("NO_PROXY", ""), ("no_proxy", "")],
    )
    .await?;
    let url = format!("http://127.0.0.1:{port}");
    let auth = Auth::new(&url);
    let tokens = ripcord_e2e::setup::local(&auth, &data, "owner", "owner-password").await?;
    wait_livekit_ready(&log).await?;
    let (owner, ready, _) = auth.connect(&tokens.token).await?;
    let (alice, a, mut events) = user(&auth, "venforce-alice").await?;
    let (bob, b, _) = user(&auth, "venforce-bob").await?;
    let text = ready
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Text)
        .context("text channel")?
        .id;
    let all = [ViewChannel, Join, Speak, ShareScreen, Webcam];
    let id = a.me.id;
    let channel = voice_channel(
        &owner,
        &ready,
        "admin-test",
        Some(&[(id, &all), (b.me.id, &all)]),
    )
    .await?
    .id;
    let (speaker, _) = Peer::join(
        &alice,
        &url,
        channel,
        Media {
            screen: Some((640, 360)),
            camera: Some((320, 180)),
            ..TONE
        },
    )
    .await?;
    speaker.publish_screen_audio(660.0).await?;
    let (listener, _) = Peer::join(&bob, &url, channel, TONE).await?;
    let mic = TrackSource::Microphone;
    let sources = [
        mic,
        TrackSource::Camera,
        TrackSource::Screenshare,
        TrackSource::ScreenshareAudio,
    ];
    for source in sources {
        listener
            .wait_more_frames(id, source, 10, MEDIA_WAIT)
            .await?;
    }
    speaker.keep_revoked_tracks();
    let within = Duration::from_secs(3);
    for (method, permissions) in [
        ("UpdateParticipant", &[ViewChannel, Join][..]),
        ("RemoveParticipant", &[ViewChannel][..]),
    ] {
        let stalled = proxy.stall(method);
        let change = set_override(&owner, channel, id, permissions);
        let exercise = async {
            let release = stalled.await?;
            if method == "UpdateParticipant" {
                voice_state(&mut events, id, |m| m.state.mic_muted).await?;
            } else {
                left(&mut events, channel, id).await?;
            }
            let start = Instant::now();
            timeout(Duration::from_secs(1), async {
                let m = bob
                    .request::<SendMessage>(SendMessageParams {
                        channel_id: text,
                        content: method.into(),
                        files: vec![],
                    })
                    .await?;
                wait_for(&mut events, |e| {
                    matches!(e, Event::MessageCreated(got) if got.id == m.id).then_some(())
                })
                .await
            })
            .await
            .with_context(|| format!("chat blocked by {method}"))??;
            println!(
                "      {method} stalled: chat delivered in {:?}",
                start.elapsed()
            );
            speaker.wait_more_frames(b.me.id, mic, 25, within).await?;
            release
                .send(false)
                .map_err(|_| anyhow::anyhow!("admin call ended before injection"))?;
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(change, exercise)?;
        let start = Instant::now();
        if method == "UpdateParticipant" {
            for source in sources {
                listener
                    .wait_received(id, source, within, "revoked track to stop", |r| !r.live)
                    .await?;
            }
            println!(
                "      after 503: four tracks stopped in {:?}",
                start.elapsed()
            );
            speaker.wait_more_frames(b.me.id, mic, 30, within).await?;
        } else {
            speaker.wait_disconnected(within).await?;
            println!("      after 503: disconnected in {:?}", start.elapsed());
        }
    }
    speaker.close().await;

    // A seat that never connected returns not_found. It must not hold the
    // next connection behind an endless series of removals.
    set_override(&owner, channel, id, &all).await?;
    join(&alice, channel).await?;
    alice.request::<VoiceLeave>(Empty {}).await?;
    let (old, _) = Peer::join(&alice, &url, channel, TONE).await?;
    listener.wait_more_frames(id, mic, 30, MEDIA_WAIT).await?;

    // Escalate a failed grant change to a removal, then hold the removal
    // past the SDK timeout and its retry across a new seat for this identity.
    let offset = std::fs::metadata(&log)?.len() as usize;
    let update = proxy.stall("UpdateParticipant");
    set_override(&owner, channel, id, &[ViewChannel, Join]).await?;
    let fail = update.await?;
    let first = proxy.stall("RemoveParticipant");
    set_override(&owner, channel, id, &[ViewChannel]).await?;
    ensure(fail.send(false).is_ok(), "update timed out")?;
    let unanswered = first.await?;
    let release = proxy.stall("RemoveParticipant").await?;
    drop(unanswered);
    let warnings: Vec<_> = std::fs::read_to_string(&log)?[offset..]
        .lines()
        .filter(|line| line.contains("retrying LiveKit voice enforcement"))
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter_map(|event| event["fields"]["removing"].as_bool())
        .collect();
    ensure(
        warnings == [false, true],
        "expected grant then removal warnings",
    )?;
    set_override(&owner, channel, id, &all).await?;
    let joined = alice
        .request::<VoiceJoin>(VoiceJoinParams {
            channel_id: channel,
            ..Default::default()
        })
        .await?;
    let (replacement, ()) = tokio::try_join!(Peer::connect(&url, &joined, TONE), async {
        old.wait_more_frames(b.me.id, mic, 40, within).await?;
        ensure(release.send(true).is_ok(), "removal timed out")?;
        old.wait_disconnected(within).await?;
        Ok(())
    })?;
    listener.wait_more_frames(id, mic, 60, MEDIA_WAIT).await?;
    replacement
        .wait_more_frames(b.me.id, mic, 30, within)
        .await?;
    println!("      replacement exchanged fresh audio after the delayed removal");

    // Let a delayed revoke succeed *after* the owner regranted publishing.
    // Hold the next write until the peer has observed the older revoke.
    let revoke = proxy.stall("UpdateParticipant");
    set_override(&owner, channel, id, &[ViewChannel, Join]).await?;
    let release = revoke.await?;
    set_override(&owner, channel, id, &all).await?;
    let regrant = proxy.stall("UpdateParticipant");
    ensure(release.send(true).is_ok(), "revoke timed out")?;
    let release = regrant.await?;
    listener
        .wait_received(id, mic, within, "delayed revoke", |r| !r.live)
        .await?;
    replacement
        .wait_publish_permission(TrackSource::ScreenshareAudio, false, within)
        .await?;
    ensure(release.send(true).is_ok(), "regrant timed out")?;
    replacement
        .wait_publish_permission(TrackSource::ScreenshareAudio, true, within)
        .await?;
    replacement.publish_screen_audio(880.0).await?;
    listener
        .wait_more_frames(id, TrackSource::ScreenshareAudio, 60, MEDIA_WAIT)
        .await?;
    println!("      regranted share audio decoded after the delayed revoke");
    stop_server(server).await
}
