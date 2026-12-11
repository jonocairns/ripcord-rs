//! Spike 2 stub: an axum server that supervises a pinned `livekit-server`,
//! proxies its signalling, mints source-scoped tokens, tracks room membership
//! from LiveKit webhooks, and revokes publish sources on demand.
//!
//! Environment:
//! - `SPIKE_DIR`: data directory for the binary and generated config (default `.spike`)
//! - `SPIKE_HTTP`: public HTTP address (default `0.0.0.0:17800`)
//! - `SPIKE_NODE_IP`: address to advertise for media (default: this host's LAN IPv4)

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, bail};
use axum::{
    Json, Router,
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{any, get, post},
};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::{TokioExecutor, TokioIo},
};
use livekit_api::{
    access_token::{AccessToken, TokenVerifier, VideoGrants},
    services::room::{RoomClient, UpdateParticipantOptions},
    webhooks::WebhookReceiver,
};
use livekit_protocol::TrackSource;
use rand::{Rng, distributions::Alphanumeric};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

// livekit/livekit v1.14.0 publishes no macOS asset (its checksums.txt lists Linux and
// Windows only), so the macOS arm64 build is Homebrew's bottle of the same tag.
const BOTTLE_URL: &str = "https://ghcr.io/v2/homebrew/core/livekit/blobs/sha256:a1fc2842ea39d6999ad14bb7ff6f46d0d925d3ee2cc82c486761ae66a7ce3c8d";
const BOTTLE_SHA256: &str = "a1fc2842ea39d6999ad14bb7ff6f46d0d925d3ee2cc82c486761ae66a7ce3c8d";
const BINARY_SHA256: &str = "8fb2a146bd275a080089f67aa517c78f14af915ba898348ca6bfe5a309bd8e43";
const BINARY_IN_BOTTLE: &str = "livekit/1.14.0/bin/livekit-server";

// LiveKit's HTTP (signalling and admin API) stays on loopback. Media uses one TCP
// and one UDP port; TURN stays off.
const LK_HTTP_PORT: u16 = 17880;
const LK_TCP_PORT: u16 = 17881;
const LK_UDP_PORT: u16 = 17882;

struct AppState {
    api_key: String,
    api_secret: String,
    public_url: String,
    rooms: RoomClient,
    webhooks: WebhookReceiver,
    proxy: Client<HttpConnector, Body>,
    /// Room name to participant identities, from LiveKit webhooks.
    members: Mutex<BTreeMap<String, BTreeSet<String>>>,
    child_pid: AtomicU32,
    restarts: AtomicU32,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let dir = PathBuf::from(std::env::var("SPIKE_DIR").unwrap_or_else(|_| ".spike".into()));
    let http_addr = std::env::var("SPIKE_HTTP").unwrap_or_else(|_| "0.0.0.0:17800".into());
    let http_port = http_addr.rsplit(':').next().unwrap_or("17800").to_owned();
    std::fs::create_dir_all(&dir)?;

    let binary = ensure_binary(&dir).await?;
    let api_key = format!("API{}", random(12));
    let api_secret = random(40);
    let config = dir.join("livekit.yaml");
    std::fs::write(&config, livekit_config(&api_key, &api_secret, &http_port)?)?;

    let lk_url = format!("http://127.0.0.1:{LK_HTTP_PORT}");
    let state = Arc::new(AppState {
        rooms: RoomClient::with_api_key(&lk_url, &api_key, &api_secret),
        webhooks: WebhookReceiver::new(TokenVerifier::with_api_key(&api_key, &api_secret)),
        api_key,
        api_secret,
        public_url: format!("ws://127.0.0.1:{http_port}"),
        proxy: Client::builder(TokioExecutor::new()).build_http(),
        members: Mutex::default(),
        child_pid: AtomicU32::new(0),
        restarts: AtomicU32::new(0),
    });

    let (stop, stopped) = tokio::sync::watch::channel(false);
    let supervisor = tokio::spawn(supervise(state.clone(), binary, config, stopped));

    let app = Router::new()
        .route("/rtc", any(proxy))
        .route("/rtc/{*rest}", any(proxy))
        .route("/token", post(mint_token))
        .route("/revoke", post(revoke))
        .route("/grant", post(grant))
        .route("/rooms", get(rooms))
        .route("/status", get(status))
        .route("/livekit/webhook", post(webhook))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(&http_addr).await?;
    eprintln!("stub listening on {http_addr}");
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        result = axum::serve(listener, app) => result?,
        _ = tokio::signal::ctrl_c() => {}
        _ = sigterm.recv() => {}
    }
    // Take the child down with us instead of orphaning it.
    stop.send(true).ok();
    supervisor.await.ok();
    Ok(())
}

fn random(len: usize) -> String {
    rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(len)
        .map(char::from)
        .collect()
}

/// The address other hosts reach this one on. Connecting a UDP socket sends nothing.
fn node_ip() -> anyhow::Result<std::net::IpAddr> {
    if let Ok(ip) = std::env::var("SPIKE_NODE_IP") {
        return Ok(ip.parse()?);
    }
    let socket = std::net::UdpSocket::bind("0.0.0.0:0")?;
    socket.connect("192.0.2.1:9")?;
    Ok(socket.local_addr()?.ip())
}

fn livekit_config(key: &str, secret: &str, stub_port: &str) -> anyhow::Result<String> {
    // An explicit node_ip matters: without it LiveKit hands every server-side peer
    // connection public STUN servers, and pion opens an extra ephemeral UDP socket
    // per server per connection.
    let node_ip = node_ip()?;
    Ok(format!(
        r#"port: {LK_HTTP_PORT}
bind_addresses: ["127.0.0.1"]
rtc:
  tcp_port: {LK_TCP_PORT}
  udp_port: {LK_UDP_PORT}
  use_external_ip: false
  node_ip: {node_ip}
keys:
  {key}: {secret}
webhook:
  api_key: {key}
  urls: ["http://127.0.0.1:{stub_port}/livekit/webhook"]
logging:
  level: info
"#
    ))
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Streams the file through the hash so the 58 MB binary never sits in memory.
fn file_sha256(path: &Path) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    std::io::copy(&mut std::fs::File::open(path)?, &mut hasher)?;
    Ok(hex::encode(hasher.finalize()))
}

/// Downloads the pinned bottle once, checks both the archive and the binary
/// against their pinned hashes, and returns the binary's path.
async fn ensure_binary(dir: &Path) -> anyhow::Result<PathBuf> {
    let binary = dir.join("bin/livekit-server");
    if file_sha256(&binary).is_ok_and(|hash| hash == BINARY_SHA256) {
        return Ok(binary);
    }
    eprintln!("downloading livekit-server 1.14.0");
    let archive = reqwest::Client::new()
        .get(BOTTLE_URL)
        // ghcr serves public Homebrew blobs to this anonymous token.
        .bearer_auth("QQ==")
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    if sha256_hex(&archive) != BOTTLE_SHA256 {
        bail!("livekit bottle checksum mismatch");
    }
    let unpack = dir.join("unpack");
    std::fs::create_dir_all(&unpack)?;
    std::fs::write(dir.join("bottle.tar.gz"), &archive)?;
    let status = std::process::Command::new("tar")
        .arg("-xzf")
        .arg(dir.join("bottle.tar.gz"))
        .arg("-C")
        .arg(&unpack)
        .arg(BINARY_IN_BOTTLE)
        .status()?;
    if !status.success() {
        bail!("tar failed: {status}");
    }
    let extracted = unpack.join(BINARY_IN_BOTTLE);
    if file_sha256(&extracted)? != BINARY_SHA256 {
        bail!("livekit-server binary checksum mismatch");
    }
    std::fs::create_dir_all(binary.parent().context("bin dir")?)?;
    std::fs::rename(&extracted, &binary)?;
    std::fs::remove_dir_all(&unpack).ok();
    std::fs::remove_file(dir.join("bottle.tar.gz")).ok();
    Ok(binary)
}

/// Runs `livekit-server` and restarts it whenever it exits.
async fn supervise(
    state: Arc<AppState>,
    binary: PathBuf,
    config: PathBuf,
    mut stopped: tokio::sync::watch::Receiver<bool>,
) {
    while !*stopped.borrow() {
        let started = Instant::now();
        let mut child = match tokio::process::Command::new(&binary)
            .arg("--config")
            .arg(&config)
            .kill_on_drop(true)
            .spawn()
        {
            Ok(child) => child,
            Err(error) => {
                eprintln!("supervisor: spawn failed: {error}");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        state
            .child_pid
            .store(child.id().unwrap_or(0), Ordering::SeqCst);
        // A restarted SFU has no rooms; participants rejoin and fire new webhooks.
        state.members.lock().unwrap().clear();
        wait_ready().await;
        eprintln!(
            "supervisor: livekit-server pid {} ready in {} ms",
            child.id().unwrap_or(0),
            started.elapsed().as_millis()
        );
        let exit = tokio::select! {
            exit = child.wait() => exit,
            _ = stopped.changed() => {
                child.kill().await.ok();
                return;
            }
        };
        state.child_pid.store(0, Ordering::SeqCst);
        state.restarts.fetch_add(1, Ordering::SeqCst);
        eprintln!("supervisor: livekit-server exited ({exit:?}); restarting");
        if started.elapsed() < Duration::from_secs(5) {
            // Crash loop guard; a normal crash restarts at once.
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}

async fn wait_ready() {
    for _ in 0..200 {
        if let Ok(stream) = tokio::net::TcpStream::connect(("127.0.0.1", LK_HTTP_PORT)).await {
            drop(stream);
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Forwards signalling (`/rtc`, `/rtc/v1`, `/rtc/validate`) to LiveKit,
/// including the WebSocket upgrade.
async fn proxy(State(state): State<Arc<AppState>>, mut req: Request) -> Response {
    let path = req
        .uri()
        .path_and_query()
        .map_or("/", |p| p.as_str())
        .to_owned();
    let client_upgrade = hyper::upgrade::on(&mut req);
    let (mut parts, body) = req.into_parts();
    parts.uri = match format!("http://127.0.0.1:{LK_HTTP_PORT}{path}").parse() {
        Ok(uri) => uri,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let mut upstream = match state.proxy.request(Request::from_parts(parts, body)).await {
        Ok(response) => response,
        Err(_) => return StatusCode::BAD_GATEWAY.into_response(),
    };
    if upstream.status() == StatusCode::SWITCHING_PROTOCOLS {
        let upstream_upgrade = hyper::upgrade::on(&mut upstream);
        tokio::spawn(async move {
            let (Ok(client), Ok(server)) = (client_upgrade.await, upstream_upgrade.await) else {
                return;
            };
            let (mut client, mut server) = (TokioIo::new(client), TokioIo::new(server));
            tokio::io::copy_bidirectional(&mut client, &mut server)
                .await
                .ok();
        });
    }
    upstream.map(Body::new)
}

fn parse_source(name: &str) -> Option<TrackSource> {
    match name {
        "camera" => Some(TrackSource::Camera),
        "microphone" => Some(TrackSource::Microphone),
        "screen_share" => Some(TrackSource::ScreenShare),
        "screen_share_audio" => Some(TrackSource::ScreenShareAudio),
        _ => None,
    }
}

#[derive(Deserialize)]
struct TokenRequest {
    room: String,
    identity: String,
    /// Sources this participant may publish; empty means listen-only.
    sources: Vec<String>,
}

async fn mint_token(
    State(state): State<Arc<AppState>>,
    Json(req): Json<TokenRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    if req.sources.iter().any(|s| parse_source(s).is_none()) {
        return Err((StatusCode::BAD_REQUEST, "unknown source".into()));
    }
    let token = AccessToken::with_api_key(&state.api_key, &state.api_secret)
        .with_identity(&req.identity)
        .with_ttl(Duration::from_secs(6 * 3600))
        .with_grants(VideoGrants {
            room_join: true,
            room: req.room,
            can_publish: Some(!req.sources.is_empty()),
            can_subscribe: Some(true),
            can_publish_data: Some(false),
            can_publish_sources: req.sources,
            can_update_own_metadata: Some(false),
            ..Default::default()
        })
        .to_jwt()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "url": state.public_url, "token": token })))
}

#[derive(Deserialize)]
struct SourceChange {
    room: String,
    identity: String,
    source: String,
}

/// Removes one publish source from a live participant. LiveKit unpublishes any
/// track of that source as part of the same call.
async fn revoke(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SourceChange>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    change_source(&state, req, false).await
}

async fn grant(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SourceChange>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    change_source(&state, req, true).await
}

async fn change_source(
    state: &AppState,
    req: SourceChange,
    allow: bool,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let bad = |e: String| (StatusCode::BAD_GATEWAY, e);
    let source =
        parse_source(&req.source).ok_or((StatusCode::BAD_REQUEST, "unknown source".into()))? as i32;
    let info = state
        .rooms
        .get_participant(&req.room, &req.identity)
        .await
        .map_err(|e| bad(e.to_string()))?;
    let mut permission = info.permission.unwrap_or_default();
    permission.can_publish_sources.retain(|s| *s != source);
    if allow {
        permission.can_publish_sources.push(source);
    }
    permission.can_publish = !permission.can_publish_sources.is_empty();
    let sources = permission.can_publish_sources.clone();
    state
        .rooms
        .update_participant(
            &req.room,
            &req.identity,
            UpdateParticipantOptions {
                permission: Some(permission),
                ..Default::default()
            },
        )
        .await
        .map_err(|e| bad(e.to_string()))?;
    Ok(Json(json!({ "sources": sources })))
}

async fn rooms(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(json!(*state.members.lock().unwrap()))
}

async fn status(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(json!({
        "stub_pid": std::process::id(),
        "livekit_pid": state.child_pid.load(Ordering::SeqCst),
        "restarts": state.restarts.load(Ordering::SeqCst),
    }))
}

async fn webhook(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: String,
) -> StatusCode {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let Ok(event) = state.webhooks.receive(&body, auth) else {
        return StatusCode::UNAUTHORIZED;
    };
    let room = event.room.map(|r| r.name).unwrap_or_default();
    let identity = event.participant.map(|p| p.identity).unwrap_or_default();
    let mut members = state.members.lock().unwrap();
    match event.event.as_str() {
        "participant_joined" => {
            members.entry(room).or_default().insert(identity);
        }
        "participant_left" => {
            if let Some(set) = members.get_mut(&room) {
                set.remove(&identity);
                if set.is_empty() {
                    members.remove(&room);
                }
            }
        }
        "room_finished" => {
            members.remove(&room);
        }
        _ => {}
    }
    StatusCode::OK
}
