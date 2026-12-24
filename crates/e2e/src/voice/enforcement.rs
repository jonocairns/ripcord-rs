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

#[derive(Clone, Default)]
struct Proxy {
    next: Arc<Mutex<Option<oneshot::Sender<(String, oneshot::Sender<bool>)>>>>,
}

impl Proxy {
    fn stall(&self) -> oneshot::Receiver<(String, oneshot::Sender<bool>)> {
        let (tx, rx) = oneshot::channel();
        *self.next.lock().unwrap() = Some(tx);
        rx
    }

    async fn listen(&self) -> Result<String> {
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
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Ok(format!("http://{addr}"))
    }
}

pub async fn run(env: &Env) -> Result<()> {
    let data = env.work_dir.join("voice-admin");
    std::fs::create_dir_all(&data)?;
    let port = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let proxy = Proxy::default();
    let addr = proxy.listen().await?;
    let server = start_server(
        &env.server_bin,
        &data,
        port,
        &env.work_dir.join("voice-admin.log"),
        &[("HTTP_PROXY", &addr), ("NO_PROXY", ""), ("no_proxy", "")],
    )
    .await?;
    let url = format!("http://127.0.0.1:{port}");
    let auth = Auth::new(&url);
    let tokens = ripcord_e2e::setup::local(&auth, &data, "owner", "owner-password").await?;
    let (owner, ready, _) = auth.connect(&tokens.token).await?;
    let (alice, a, mut events) = user(&auth, "venforce-alice").await?;
    let (bob, b, _) = user(&auth, "venforce-bob").await?;
    let text = ready
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Text)
        .context("text channel")?
        .id;
    let all = [ViewChannel, Join, Speak];
    let id = a.me.id;
    let channel = voice_channel(
        &owner,
        &ready,
        "admin-test",
        Some(&[(id, &all), (b.me.id, &all)]),
    )
    .await?
    .id;
    let (speaker, _) = Peer::join(&alice, &url, channel, TONE).await?;
    let (listener, _) = Peer::join(&bob, &url, channel, TONE).await?;
    let mic = TrackSource::Microphone;
    listener.wait_more_frames(id, mic, 30, MEDIA_WAIT).await?;
    speaker.keep_revoked_tracks();
    let mut passed = true;
    for (method, permissions) in [
        ("UpdateParticipant", &[ViewChannel, Join][..]),
        ("RemoveParticipant", &[ViewChannel][..]),
    ] {
        let stalled = proxy.stall();
        let change = set_override(&owner, channel, id, permissions);
        let exercise = async {
            let (actual, release) = timeout(Duration::from_secs(4), stalled)
                .await
                .context("no admin call")??;
            ensure(actual == method, format!("unexpected {actual}"))?;
            let start = Instant::now();
            let chat = timeout(Duration::from_secs(1), async {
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
            .await;
            println!(
                "      {method} stalled: chat delivered={} in {:?}",
                chat.is_ok(),
                start.elapsed()
            );
            match chat {
                Ok(r) => r?,
                Err(_) => passed = false,
            }
            speaker
                .wait_more_frames(b.me.id, mic, 25, Duration::from_secs(2))
                .await?;
            release
                .send(false)
                .map_err(|_| anyhow::anyhow!("admin call ended before injection"))?;
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(change, exercise)?;
        let start = Instant::now();
        let within = Duration::from_secs(3);
        if method == "UpdateParticipant" {
            let stopped = listener
                .wait_received(id, mic, within, "revoked mic", |r| !r.live)
                .await
                .is_ok();
            println!(
                "      after 503: mic stopped={stopped} in {:?}",
                start.elapsed()
            );
            passed &= stopped;
            if !stopped {
                listener.wait_more_frames(id, mic, 30, within).await?;
            }
            speaker.wait_more_frames(b.me.id, mic, 30, within).await?;
        } else {
            let gone = speaker.wait_disconnected(within).await.is_ok();
            println!(
                "      after 503: disconnected={gone} in {:?}",
                start.elapsed()
            );
            passed &= gone;
            if !gone {
                speaker.wait_more_frames(b.me.id, mic, 30, within).await?;
            }
        }
    }
    stop_server(server).await?;
    ensure(
        passed,
        "chat stalled or LiveKit failed to enforce the change after recovery",
    )
}
