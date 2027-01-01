//! The `livekit-server` child process: a pinned binary checked by sha256, a
//! generated config passed in the environment, a restart loop, signalling
//! proxied through our own HTTP port, and the admin calls voice makes.
//!
//! Settings, read once at start:
//!
//! - `RIPCORD_LIVEKIT_BIN`: where the binary lives (default
//!   `<data dir>/livekit-server-1.14.0`). A missing or wrong file is replaced
//!   by the pinned release download, checked against its sha256 pins.
//! - `RIPCORD_RTC_PORT`, else `SHARKORD_WEBRTC_PORT` (default 40000): the one
//!   TCP and one UDP port media uses. 0 picks a port free for both.
//! - `RIPCORD_RTC_IP`, else `SHARKORD_WEBRTC_IPV4_ANNOUNCED_ADDRESS` or
//!   `SHARKORD_WEBRTC_ANNOUNCED_ADDRESS`: the address clients reach media on,
//!   or a hostname resolved at start. Defaults to this host's LAN address;
//!   behind NAT or in a container, set the public one.
//! - `RIPCORD_LIVEKIT_DEBUG_PORT`: LiveKit's pprof handler on loopback, for
//!   diagnosing its memory; 0 picks a free port, logged at start. Off by
//!   default, so production listens only on our HTTP port and the media
//!   port. The e2e suite turns it on for its memory check.
//!
//! LiveKit's own HTTP (signalling and the admin API) listens on a loopback
//! port picked at start. Clients reach signalling through `/rtc` on our port.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicU32, Ordering},
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use axum::{
    body::Body,
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::{TokioExecutor, TokioIo},
};
use livekit_api::{
    access_token::{AccessToken, Claims, TokenVerifier, VideoGrants},
    services::room::{RemoveParticipantOptions, RoomClient, UpdateParticipantOptions},
    services::{ServerError, ServiceError, ServiceResult},
    webhooks::WebhookReceiver,
};
use livekit_protocol::{ParticipantInfo, ParticipantPermission, TrackSource};
use ripcord_protocol::VoiceSource;
use sha2::{Digest, Sha256};
use socket2::{Domain, Socket, Type};
use tokio::sync::{Notify, watch};

use crate::{
    config::Setting,
    state::{AppState, SharedState},
};

pub const VERSION: &str = "1.14.0";

/// A pinned download: the archive's sha256, the binary's path inside it, and
/// the binary's sha256.
struct Pin {
    url: &'static str,
    archive_sha256: &'static str,
    path_in_archive: &'static str,
    binary_sha256: &'static str,
}

/// v1.14.0 publishes no macOS asset, so macOS arm64 uses Homebrew's bottle of
/// the same tag. The Linux pins match the release's `checksums.txt`; s4's
/// Docker image uses them.
const PINS: &[(&str, &str, Pin)] = &[
    (
        "macos",
        "aarch64",
        Pin {
            url: "https://ghcr.io/v2/homebrew/core/livekit/blobs/sha256:a1fc2842ea39d6999ad14bb7ff6f46d0d925d3ee2cc82c486761ae66a7ce3c8d",
            archive_sha256: "a1fc2842ea39d6999ad14bb7ff6f46d0d925d3ee2cc82c486761ae66a7ce3c8d",
            path_in_archive: "livekit/1.14.0/bin/livekit-server",
            binary_sha256: "8fb2a146bd275a080089f67aa517c78f14af915ba898348ca6bfe5a309bd8e43",
        },
    ),
    (
        "linux",
        "x86_64",
        Pin {
            url: "https://github.com/livekit/livekit/releases/download/v1.14.0/livekit_1.14.0_linux_amd64.tar.gz",
            archive_sha256: "9e1e8fccab70d0b5c0c9a507e94d0935fa8aead7aeef9bb4140a1127a1af793b",
            path_in_archive: "livekit-server",
            binary_sha256: "5d8ed93ce31a93b8bb27c9f84a299844c59f85ec47bed3b685332943c6b6eed9",
        },
    ),
    (
        "linux",
        "aarch64",
        Pin {
            url: "https://github.com/livekit/livekit/releases/download/v1.14.0/livekit_1.14.0_linux_arm64.tar.gz",
            archive_sha256: "30938fd4ffbee4d9e828e5c411342d7d3c9babe4dc0313b6046400ef7c4908c5",
            path_in_archive: "livekit-server",
            binary_sha256: "5b70ab01aeaf14692662a36339e1a5a570622e6be369a05ac894bc9563395035",
        },
    ),
];

fn pin() -> Option<&'static Pin> {
    PINS.iter()
        .find(|(os, arch, _)| *os == std::env::consts::OS && *arch == std::env::consts::ARCH)
        .map(|(_, _, pin)| pin)
}

/// A restart is only free while nobody is in a call. Past this RSS with no
/// seats, the child is restarted to hand back what screen-share churn kept.
const IDLE_RESTART_RSS_KB: u64 = 80 * 1024;
const TOKEN_TTL: Duration = Duration::from_secs(6 * 3600);

type Participant = (i64, i64); // channel, user
type Grant = Option<Vec<VoiceSource>>; // None removes; Some([]) listens only.

// Allow a full admin timeout and a retry before interrupting the affected call.
const REVOKE_GRACE: Duration = Duration::from_secs(8);

/// One entry per admitted media identity, not per seat request or retry.
/// Until a write is confirmed, either the old or new sources might be live.
#[derive(Default)]
struct MediaSession {
    // The seat that actually opened signalling, not a later reservation.
    admitted: Option<(Weak<AppState>, u64)>,
    possible: Vec<VoiceSource>,
    pending: Option<watch::Sender<Grant>>,
    revoke_by: Option<Instant>,
    displacing: bool,
    cutoff_failed: bool,
}

impl MediaSession {
    fn decide(&mut self, grant: &Grant) {
        if grant
            .as_ref()
            .is_none_or(|allowed| self.possible.iter().any(|s| !allowed.contains(s)))
        {
            // Repeated restores and partial regrants cannot postpone a cutoff.
            self.revoke_by
                .get_or_insert_with(|| Instant::now() + REVOKE_GRACE);
        } else {
            self.revoke_by = None;
            self.cutoff_failed = false;
        }
    }

    fn blocked(&self) -> bool {
        self.revoke_by.is_some() || self.displacing
    }
}

pub struct LiveKit {
    api_key: String,
    api_secret: String,
    http_port: u16,
    rtc_port: u16,
    node_ip: IpAddr,
    debug_port: Option<u16>,
    reservations: Mutex<Option<PortReservations>>,
    binary: PathBuf,
    pid_file: PathBuf,
    rooms: RoomClient,
    sessions: Mutex<HashMap<Participant, MediaSession>>,
    pub webhooks: WebhookReceiver,
    proxy: Client<HttpConnector, Body>,
    child_pid: AtomicU32,
    restart: Notify,
}

fn env_var(names: &[&'static str]) -> Option<(Setting, String)> {
    names.iter().find_map(|&name| {
        let value = std::env::var(name).ok()?;
        (!value.is_empty()).then_some((Setting(name), value))
    })
}

fn random(len: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    (0..len)
        .map(|_| ALPHABET[rand::random::<u8>() as usize % ALPHABET.len()] as char)
        .collect()
}

/// The address other hosts reach this one on. Connecting a UDP socket sends
/// nothing.
fn lan_ip() -> Result<IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0")?;
    socket.connect("192.0.2.1:9")?;
    Ok(socket.local_addr()?.ip())
}

/// A private-range, link-local or unique-local address, which only hosts on
/// the same network reach.
fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

/// An address, or a hostname resolved once at start (v2.8 accepted either),
/// preferring IPv4.
fn announced_ip(value: &str) -> Result<IpAddr> {
    if let Ok(ip) = value.parse() {
        return Ok(ip);
    }
    let ips: Vec<IpAddr> = std::net::ToSocketAddrs::to_socket_addrs(&(value, 0))?
        .map(|a| a.ip())
        .collect();
    ips.iter()
        .find(|ip| ip.is_ipv4())
        .or(ips.first())
        .copied()
        .context("no address found")
}

/// Keep ephemeral ports bound (without listening) while selecting the other
/// ports and verifying the binary. Fixed ports may still belong to an orphan.
#[derive(Default)]
struct PortReservations(Vec<Socket>);

impl PortReservations {
    fn reserve(&mut self, media: bool, fixed: [u16; 2]) -> Result<u16> {
        for _ in 0..50 {
            // LiveKit binds RTC on both families. An IPv4-only probe misses
            // occupied IPv6 ports, including connections still in TIME_WAIT.
            let tcp = if media {
                bind_media(Type::STREAM, 0)?
            } else {
                let socket = Socket::new(Domain::IPV4, Type::STREAM, None)?;
                socket.bind(&SocketAddr::from((Ipv4Addr::LOCALHOST, 0)).into())?;
                socket
            };
            let port = tcp.local_addr()?.as_socket().unwrap().port();
            if fixed.contains(&port) {
                continue;
            }
            if media {
                match bind_media(Type::DGRAM, port) {
                    Ok(udp) => self.0.push(udp),
                    Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
                    Err(e) => return Err(e.into()),
                }
            }
            self.0.push(tcp);
            return Ok(port);
        }
        bail!("no free LiveKit port")
    }
}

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

impl LiveKit {
    pub fn new(data_dir: &Path) -> Result<LiveKit> {
        let rtc_port = match env_var(&["RIPCORD_RTC_PORT", "SHARKORD_WEBRTC_PORT"]) {
            Some((setting, port)) => port.parse().context(setting)?,
            None => 40000,
        };
        let node_ip = match env_var(&[
            "RIPCORD_RTC_IP",
            "SHARKORD_WEBRTC_IPV4_ANNOUNCED_ADDRESS",
            "SHARKORD_WEBRTC_ANNOUNCED_ADDRESS",
        ]) {
            Some((setting, ip)) => announced_ip(&ip).context(setting)?,
            None => {
                let ip = lan_ip().context(Setting("RIPCORD_RTC_IP"))?;
                if is_private(ip) {
                    // v2.8 looked up its public address at start; we do not,
                    // so an upgrade that only swaps the image lands here.
                    tracing::warn!(
                        "RIPCORD_RTC_IP is not set, so voice announces this host's private \
                         address; clients outside its network (or outside the \
                         container) cannot reach it. Set RIPCORD_RTC_IP to the address \
                         clients reach this server on"
                    );
                }
                ip
            }
        };
        let debug_port = match env_var(&["RIPCORD_LIVEKIT_DEBUG_PORT"]) {
            Some((setting, port)) => Some(port.parse().context(setting)?),
            None => None,
        };
        let fixed = [rtc_port, debug_port.unwrap_or_default()];
        let mut reservations = PortReservations::default();
        let rtc_port = match rtc_port {
            0 => reservations
                .reserve(true, fixed)
                .context(Setting("RIPCORD_RTC_PORT"))?,
            port => port,
        };
        let debug_port = match debug_port {
            Some(0) => Some(reservations.reserve(false, fixed)?),
            port => port,
        };
        let http_port = reservations.reserve(false, fixed)?;
        let binary = env_var(&["RIPCORD_LIVEKIT_BIN"])
            .map(|(_, path)| PathBuf::from(path))
            .unwrap_or_else(|| data_dir.join(format!("livekit-server-{VERSION}")));
        let api_key = format!("API{}", random(12));
        let api_secret = random(40);
        let rooms = RoomClient::with_api_key(
            &format!("http://127.0.0.1:{http_port}"),
            &api_key,
            &api_secret,
        )
        .with_request_timeout(Duration::from_secs(5));
        Ok(LiveKit {
            webhooks: WebhookReceiver::new(TokenVerifier::with_api_key(&api_key, &api_secret)),
            rooms,
            sessions: Mutex::default(),
            reservations: Mutex::new(Some(reservations)),
            api_key,
            api_secret,
            http_port,
            rtc_port,
            node_ip,
            debug_port,
            binary,
            pid_file: data_dir.join("livekit-server.pid"),
            proxy: Client::builder(TokioExecutor::new()).build_http(),
            child_pid: AtomicU32::new(0),
            restart: Notify::new(),
        })
    }

    /// The running child's pid, or 0.
    pub fn pid(&self) -> u32 {
        self.child_pid.load(Ordering::SeqCst)
    }

    fn config(&self, webhook_url: &str) -> String {
        // An explicit node_ip matters: without it LiveKit gives every
        // server-side peer connection public STUN servers, and each opens an
        // extra ephemeral UDP socket.
        let mut config = format!(
            r#"port: {http}
bind_addresses: ["127.0.0.1"]
rtc:
  tcp_port: {rtc}
  udp_port: {rtc}
  use_external_ip: false
  node_ip: {ip}
keys:
  {key}: {secret}
webhook:
  api_key: {key}
  urls: ["{webhook_url}"]
logging:
  level: info
"#,
            http = self.http_port,
            rtc = self.rtc_port,
            ip = self.node_ip,
            key = self.api_key,
            secret = self.api_secret,
        );
        if let Some(port) = self.debug_port {
            config += &format!("debug_handler:\n  port: {port}\n");
        }
        config
    }

    /// A token for one room that allows publishing only `sources`.
    pub fn token(
        &self,
        identity: &str,
        room: &str,
        sources: &[VoiceSource],
        incarnation: u64,
    ) -> Result<String> {
        Ok(AccessToken::with_api_key(&self.api_key, &self.api_secret)
            .with_identity(identity)
            .with_metadata(&incarnation.to_string())
            .with_ttl(TOKEN_TTL)
            .with_grants(VideoGrants {
                room_join: true,
                room: room.to_string(),
                can_publish: Some(!sources.is_empty()),
                can_subscribe: Some(true),
                can_publish_data: Some(false),
                can_publish_sources: sources.iter().map(|s| source_name(*s).into()).collect(),
                can_update_own_metadata: Some(false),
                ..Default::default()
            })
            .to_jwt()?)
    }

    /// A signed arrival can race an earlier not_found or removal. Account for
    /// it even if the proxy's session record has already been retired.
    pub(super) fn joined(&self, channel: i64, user: i64, granted: &[i32]) {
        let mut sessions = self.sessions.lock().unwrap();
        let session = sessions.entry((channel, user)).or_default();
        for source in [
            VoiceSource::Microphone,
            VoiceSource::Camera,
            VoiceSource::ScreenShare,
            VoiceSource::ScreenShareAudio,
        ] {
            if granted.contains(&(track_source(source) as i32))
                && !session.possible.contains(&source)
            {
                session.possible.push(source);
            }
        }
    }

    /// Called under the seat lock, in decision order. One worker per LiveKit
    /// identity in a room serializes writes and retains only the newest grant.
    /// A removal outlives the seat: the proxy holds back replacement media
    /// until it completes, so there is nothing to update in the meantime.
    pub(super) fn enforce(self: &Arc<Self>, channel: i64, user: i64, grant: Grant) {
        let key = (channel, user);
        let mut sessions = self.sessions.lock().unwrap();
        // A token alone cannot carry media. The proxy checks again at upgrade.
        let Some(session) = sessions.get_mut(&key) else {
            return;
        };
        if grant.is_some()
            && session
                .pending
                .as_ref()
                .is_some_and(|tx| tx.borrow().is_none())
        {
            return;
        }
        session.decide(&grant);
        if let Some(tx) = &session.pending {
            tx.send_replace(grant);
            return;
        }
        let (tx, rx) = watch::channel(grant);
        session.pending = Some(tx);
        tokio::spawn(self.clone().reconcile(key, rx));
    }

    async fn reconcile(self: Arc<Self>, key: Participant, mut rx: watch::Receiver<Grant>) {
        let (channel_id, user_id) = key;
        let room = super::room(channel_id);
        let identity = super::identity(user_id);
        // Correlate concurrent cutoffs in one channel without logging participant IDs.
        let enforcement_id = uuid::Uuid::now_v7();
        let mut retries = 0u32;
        let mut last_failure = None;
        let mut alerted = false;
        loop {
            // Serialize the final decision with regrants and proxy upgrades.
            let (grant, cutoff) = {
                let mut sessions = self.sessions.lock().unwrap();
                let grant = rx.borrow_and_update().clone();
                let session = sessions.get_mut(&key).unwrap();
                // A failed RPC can have reached the child. Count sources only
                // when we actually attempt the write, not when it is queued.
                if let Some(sources) = &grant {
                    for source in sources {
                        if !session.possible.contains(source) {
                            session.possible.push(*source);
                        }
                    }
                }
                let cutoff = session.revoke_by.filter(|by| Instant::now() >= *by);
                session.displacing = cutoff.is_some();
                (grant, cutoff)
            };
            let removing = grant.is_none();
            if let Some(deadline) = cutoff {
                let result =
                    tokio::time::timeout(Duration::from_secs(2), self.displace(&room, &identity))
                        .await;
                if matches!(result, Ok(Ok(()))) {
                    // Keep replacement signalling gated until the seat and
                    // its departure event agree. No lock spans the network.
                    let admitted = self.sessions.lock().unwrap()[&key].admitted.clone();
                    if let Some((state, incarnation)) = admitted
                        && let Some(state) = state.upgrade()
                    {
                        super::displaced(&state, channel_id, user_id, incarnation).await;
                    }
                    self.sessions.lock().unwrap().remove(&key);
                    tracing::warn!(
                        channel_id,
                        %enforcement_id,
                        removing,
                        retries,
                        "LiveKit voice session displaced"
                    );
                    return;
                }
                let mut sessions = self.sessions.lock().unwrap();
                let session = sessions.get_mut(&key).unwrap();
                session.displacing = false;
                // A full regrant followed by another revocation starts a new grace period.
                if session.revoke_by == Some(deadline) && !session.cutoff_failed {
                    tracing::error!(
                        channel_id,
                        %enforcement_id,
                        removing,
                        retries,
                        code = "livekit_cutoff_unconfirmed",
                        "LiveKit voice cutoff unconfirmed; media may still flow"
                    );
                    session.cutoff_failed = true;
                    alerted = true;
                }
                if rx.has_changed().unwrap() {
                    continue;
                }
            }
            let result = match &grant {
                Some(sources) => self.set_sources(&room, &identity, sources).await,
                None => self.remove(&room, &identity).await,
            };
            // An absent participant needs no write. A later arrival is
            // checked by the signed proxy and participant_joined webhook.
            if result.is_ok()
                || matches!(result, Err(ServiceError::Twirp(ServerError::Twirp(e))) if e.code == "not_found")
            {
                let mut sessions = self.sessions.lock().unwrap();
                if rx.has_changed().unwrap() {
                    continue;
                }
                if let Some(sources) = grant {
                    let session = sessions.get_mut(&key).unwrap();
                    session.possible = sources;
                    session.revoke_by = None;
                    session.cutoff_failed = false;
                    session.pending = None;
                } else {
                    sessions.remove(&key);
                }
                if retries > 0 || alerted {
                    tracing::info!(
                        channel_id,
                        %enforcement_id,
                        removing,
                        retries,
                        "LiveKit voice enforcement recovered"
                    );
                }
                return;
            }
            if last_failure != Some(removing) {
                last_failure = Some(removing);
                tracing::warn!(
                    channel_id,
                    %enforcement_id,
                    removing,
                    code = "livekit_error",
                    "retrying LiveKit voice enforcement"
                );
            }
            let mut delay = Duration::from_millis(250 << retries.min(4));
            if cutoff.is_none()
                && let Some(by) = self.sessions.lock().unwrap()[&key].revoke_by
            {
                delay = delay.min(by.saturating_duration_since(Instant::now()));
            }
            retries = retries.saturating_add(1);
            tokio::select! {
                _ = tokio::time::sleep(delay) => {},
                _ = rx.changed() => {},
            }
        }
    }

    /// LiveKit accepts only one participant per room and identity. Its join
    /// response confirms the previous session was displaced. Use a direct
    /// loopback WebSocket, independent of the admin API and its HTTP proxy.
    /// Never negotiate WebRTC, publish or subscribe on this connection.
    async fn displace(&self, room: &str, identity: &str) -> Result<()> {
        use futures_util::{SinkExt, StreamExt};
        use livekit_protocol::{SignalRequest, SignalResponse, signal_request, signal_response};
        use prost::Message;
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let token = AccessToken::with_api_key(&self.api_key, &self.api_secret)
            .with_identity(identity)
            .with_metadata("cutoff")
            .with_ttl(Duration::from_secs(10))
            .with_grants(VideoGrants {
                room_join: true,
                room: room.to_string(),
                can_publish: Some(false),
                can_subscribe: Some(false),
                can_publish_data: Some(false),
                ..Default::default()
            })
            .to_jwt()?;
        let mut req = format!(
            "ws://127.0.0.1:{}/rtc?protocol=15&auto_subscribe=0",
            self.http_port
        )
        .into_client_request()?;
        req.headers_mut()
            .insert("authorization", format!("Bearer {token}").parse()?);
        let (mut ws, _) = tokio_tungstenite::connect_async(req).await?;
        let frame = ws.next().await.context("signal closed before join")??;
        let response = SignalResponse::decode(frame.into_data())?;
        if !matches!(response.message, Some(signal_response::Message::Join(_))) {
            bail!("LiveKit did not confirm join");
        }
        let leave = SignalRequest {
            message: Some(signal_request::Message::Leave(Default::default())),
        };
        let _ = ws.send(leave.encode_to_vec().into()).await;
        Ok(())
    }

    /// Replaces a live participant's publish sources. LiveKit unpublishes
    /// any track of a removed source in the same call, muted or not, so a
    /// muted share cannot be unmuted after its source is revoked.
    async fn set_sources(
        &self,
        room: &str,
        identity: &str,
        sources: &[VoiceSource],
    ) -> ServiceResult<()> {
        let permission = ParticipantPermission {
            can_subscribe: true,
            can_publish: !sources.is_empty(),
            can_publish_data: false,
            can_publish_sources: sources.iter().map(|s| track_source(*s) as i32).collect(),
            ..Default::default()
        };
        let options = UpdateParticipantOptions {
            permission: Some(permission),
            ..Default::default()
        };
        self.rooms
            .update_participant(room, identity, options)
            .await
            .map(|_| ())
    }

    /// Removes a participant. A rejoin with a token issued earlier is not
    /// refused by LiveKit: 1.14.0 does not enforce `revoke_token_ts`. The
    /// signalling proxy checks the signed seat before forwarding a join.
    async fn remove(&self, room: &str, identity: &str) -> ServiceResult<()> {
        // livekit-server 1.14.0 takes Unix seconds here, though the crate's
        // docs say milliseconds; it refuses times more than 60 s off.
        let options = RemoveParticipantOptions {
            revoke_token_ts: crate::db::now_ms() / 1000,
        };
        self.rooms
            .remove_participant_with_options(room, identity, options)
            .await
    }

    /// A room's participants with their tracks, or `None` if LiveKit could
    /// not say, such as while it restarts or before anyone connected.
    pub async fn participants(&self, room: &str) -> Option<Vec<ParticipantInfo>> {
        self.rooms
            .list_participants(room)
            .await
            .inspect_err(|_| tracing::debug!(code = "livekit_error", "listing participants"))
            .ok()
    }

    /// Asks the supervisor to restart the child now.
    pub fn request_restart(&self) {
        self.restart.notify_one();
    }
}

pub fn source_name(source: VoiceSource) -> &'static str {
    match source {
        VoiceSource::Microphone => "microphone",
        VoiceSource::Camera => "camera",
        VoiceSource::ScreenShare => "screen_share",
        VoiceSource::ScreenShareAudio => "screen_share_audio",
        VoiceSource::Unknown => "unknown",
    }
}

pub fn track_source(source: VoiceSource) -> TrackSource {
    match source {
        VoiceSource::Microphone => TrackSource::Microphone,
        VoiceSource::Camera => TrackSource::Camera,
        VoiceSource::ScreenShare => TrackSource::ScreenShare,
        VoiceSource::ScreenShareAudio => TrackSource::ScreenShareAudio,
        VoiceSource::Unknown => TrackSource::Unknown,
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Streams the file through the hash so the 60 MB binary never sits in
/// memory.
fn file_sha256(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(hex::encode(hasher.finalize())),
            n => hasher.update(&buffer[..n]),
        }
    }
}

/// Downloads the pinned archive unless `binary` already matches its pin,
/// checks the archive and the binary, and installs the binary at `binary`.
async fn ensure_binary(binary: &Path) -> Result<()> {
    let pin = pin().with_context(|| {
        format!(
            "no pinned livekit-server for {} {}",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;
    if file_sha256(binary).is_ok_and(|hash| hash == pin.binary_sha256) {
        return Ok(());
    }
    tracing::info!("downloading livekit-server {VERSION}");
    let archive = reqwest::Client::new()
        .get(pin.url)
        // ghcr serves public Homebrew blobs to this anonymous token; GitHub
        // release downloads ignore it.
        .bearer_auth("QQ==")
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    if sha256_hex(&archive) != pin.archive_sha256 {
        bail!("the livekit-server archive does not match its pinned sha256");
    }
    let dir = binary.parent().context("binary path has no parent")?;
    std::fs::create_dir_all(dir)?;
    let unpack = dir.join(format!(".livekit-unpack-{}", std::process::id()));
    std::fs::create_dir_all(&unpack)?;
    let archive_path = unpack.join("archive.tar.gz");
    std::fs::write(&archive_path, &archive)?;
    let status = tokio::process::Command::new("tar")
        .arg("-xzf")
        .arg(&archive_path)
        .arg("-C")
        .arg(&unpack)
        .arg(pin.path_in_archive)
        .status()
        .await?;
    let extracted = unpack.join(pin.path_in_archive);
    let result = if !status.success() {
        Err(anyhow::anyhow!("tar failed: {status}"))
    } else if file_sha256(&extracted)? != pin.binary_sha256 {
        Err(anyhow::anyhow!(
            "the livekit-server binary does not match its pinned sha256"
        ))
    } else {
        std::fs::rename(&extracted, binary).map_err(Into::into)
    };
    std::fs::remove_dir_all(&unpack).ok();
    result
}

/// Kills a child an earlier run of this server left behind, if it still
/// holds our ports.
fn kill_orphan(pid_file: &Path) {
    let Some(pid) = std::fs::read_to_string(pid_file)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
    else {
        return;
    };
    let comm = std::process::Command::new("ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .output();
    if comm.is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains("livekit-server")) {
        tracing::warn!(pid, "killing a livekit-server left by an earlier run");
        let _ = std::process::Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status();
    }
    std::fs::remove_file(pid_file).ok();
}

/// Resident memory of a process in KiB.
pub fn rss_kb(pid: u32) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    if let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) {
        return status
            .lines()
            .find_map(|l| l.strip_prefix("VmRSS:"))
            .and_then(|v| v.split_whitespace().next()?.parse().ok());
    }
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

/// Runs `livekit-server` until `stop` turns true, restarting it whenever it
/// exits or a restart is requested. `listen` is our own HTTP address, for
/// LiveKit's webhooks.
pub async fn supervise(state: SharedState, listen: SocketAddr, mut stop: watch::Receiver<bool>) {
    use ripcord_protocol::diagnostics::{Reason, Stage, Trace};
    let mut trace = Trace::new("livekit.start", None, None);
    let mut retries = 0u16;
    let lk = &state.voice.livekit;
    let host = match listen.ip() {
        ip if ip.is_unspecified() => "127.0.0.1".to_string(),
        IpAddr::V6(ip) => format!("[{ip}]"),
        ip => ip.to_string(),
    };
    let config = lk.config(&format!("http://{host}:{}/livekit/webhook", listen.port()));
    loop {
        match ensure_binary(&lk.binary).await {
            Ok(()) => break,
            Err(_) => {
                trace
                    .record(Stage::Start, Reason::InstallFailed, retries)
                    .write(true, None, None);
                retries = retries.saturating_add(1);
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                    _ = stop.changed() => return,
                }
            }
        }
    }
    kill_orphan(&lk.pid_file);
    tracing::info!(
        rtc_port = lk.rtc_port,
        http_port = lk.http_port,
        debug_port = lk.debug_port,
        "starting livekit-server {VERSION}"
    );
    // LiveKit binds its own sockets, so release ours just before spawn.
    lk.reservations.lock().unwrap().take();
    while !*stop.borrow() {
        let started = Instant::now();
        let spawned = tokio::process::Command::new(&lk.binary)
            // The config holds the API secret, so it never touches disk.
            .env("LIVEKIT_CONFIG", &config)
            .stdin(Stdio::null())
            // Even info-level child logs contain peer addresses and URLs.
            // Report readiness, exits and restarts from the supervisor only.
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(_) => {
                if retries == 0 || retries.is_power_of_two() {
                    trace
                        .record(Stage::Start, Reason::SpawnFailed, retries)
                        .write(true, None, None);
                }
                retries = retries.saturating_add(1);
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        let pid = child.id().unwrap_or(0);
        std::fs::write(&lk.pid_file, pid.to_string()).ok();
        // A bad config makes the child exit at once; never report it ready.
        let ready = tokio::select! {
            ready = wait_ready(lk.http_port) => if ready { Reason::Ok } else { Reason::Timeout },
            _ = child.wait() => Reason::Exited,
            _ = stop.changed() => Reason::Shutdown,
        };
        let exit = if ready != Reason::Ok {
            child.kill().await.ok();
            ready
        } else {
            lk.child_pid.store(pid, Ordering::SeqCst);
            trace
                .record(Stage::Ready, Reason::Ok, retries)
                .write(true, None, None);
            retries = 0;
            tracing::info!(
                pid,
                ms = started.elapsed().as_millis() as u64,
                "livekit-server ready"
            );
            tokio::select! {
                _ = child.wait() => Reason::Exited,
                _ = lk.restart.notified() => {
                    child.kill().await.ok();
                    Reason::RestartRequested
                }
                _ = stop.changed() => {
                    child.kill().await.ok();
                    Reason::Shutdown
                }
            }
        };
        if *stop.borrow() {
            lk.child_pid.store(0, Ordering::SeqCst);
            std::fs::remove_file(&lk.pid_file).ok();
            return;
        }
        lk.child_pid.store(0, Ordering::SeqCst);
        if ready == Reason::Ok {
            trace = Trace::new("livekit.restart", None, None);
        }
        if retries == 0 || retries.is_power_of_two() {
            let stage = if ready == Reason::Ok {
                Stage::Disconnect
            } else {
                Stage::Start
            };
            trace.record(stage, exit, retries).write(true, None, None);
        }
        retries = retries.saturating_add(1);
        // A restarted SFU starts empty; participants reconnect and
        // republish, and the webhooks set their track state again.
        super::livekit_restarted(&state).await;
        if started.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}

/// Restarts the child once nobody has been in voice for two minutes and it holds
/// more than [`IDLE_RESTART_RSS_KB`]. A safety net: on macOS, Go's freed heap
/// stays in livekit-server's RSS after a call, and a client that republishes
/// simulcast video leaks about 1.4 MB a cycle until it leaves. A restart
/// costs nothing while no one is in a call.
pub async fn idle_restarts(state: SharedState, mut stop: watch::Receiver<bool>) {
    // Sample often enough that a short call between two samples still
    // resets the count; a minute apart, a 50 s call went unseen.
    let mut tick = tokio::time::interval(Duration::from_secs(10));
    let mut empty_ticks = 0;
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = stop.changed() => return,
        }
        if !state.voice.is_empty() {
            empty_ticks = 0;
            continue;
        }
        empty_ticks += 1;
        let pid = state.voice.livekit.pid();
        if empty_ticks >= 12
            && let Some(rss) = rss_kb(pid)
            && rss > IDLE_RESTART_RSS_KB
        {
            tracing::info!(
                pid,
                rss_kb = rss,
                "restarting idle livekit-server to return memory"
            );
            state.voice.livekit.request_restart();
            empty_ticks = 0;
        }
    }
}

/// Waits up to 10 s for LiveKit's HTTP port to accept connections.
async fn wait_ready(port: u16) -> bool {
    for _ in 0..400 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    false
}

fn signed_join(lk: &LiveKit, req: &Request) -> Option<Claims> {
    let mut tokens = req
        .headers()
        .get_all("authorization")
        .iter()
        .map(|h| {
            std::borrow::Cow::Borrowed(
                h.to_str()
                    .ok()
                    .and_then(|s| s.strip_prefix("Bearer "))
                    .unwrap_or_default(),
            )
        })
        .chain(
            url::form_urlencoded::parse(req.uri().query().unwrap_or_default().as_bytes())
                .filter_map(|(k, v)| (k == "access_token").then_some(v)),
        );
    let (Some(token), None) = (tokens.next(), tokens.next()) else {
        return None;
    };
    TokenVerifier::with_api_key(&lk.api_key, &lk.api_secret)
        .verify(&token)
        .ok()
}

/// LiveKit keeps metadata in refreshed reconnect tokens. Also reject an old
/// token for the *same* seat if it could republish a revoked source.
fn current_seat(state: &SharedState, claims: &Claims, upgraded: bool) -> Option<Participant> {
    let user_id = super::parse_id(&claims.sub, "user-")?;
    let seats = state.voice.seats();
    let seat = seats.get(&user_id)?;
    let video = &claims.video;
    if !video.room_join
        || video.room != super::room(seat.channel_id)
        || claims.metadata != seat.incarnation.to_string()
        || (video.can_publish() && video.can_publish_sources.is_empty())
        || video
            .can_publish_sources
            .iter()
            .any(|name| !seat.sources.iter().any(|s| source_name(*s) == name))
    {
        return None;
    }
    let key = (seat.channel_id, user_id);
    if upgraded {
        // Register before handing off the socket, under the same lock as
        // revalidation. A denied or never-used token creates no retry state.
        let mut sessions = state.voice.livekit.sessions.lock().unwrap();
        let session = sessions.entry(key).or_default();
        if session.blocked() {
            return None;
        }
        session.admitted = Some((Arc::downgrade(state), seat.incarnation));
        session.possible.clone_from(&seat.sources);
    }
    Some(key)
}

/// Forwards signalling (`/rtc`, `/rtc/v1`, `/rtc/validate`) to LiveKit,
/// including the WebSocket upgrade.
pub async fn proxy(State(state): State<SharedState>, mut req: Request) -> Response {
    let lk = &state.voice.livekit;
    let Some(claims) = signed_join(lk, &req).filter(|_| req.method() == axum::http::Method::GET)
    else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    // Both removal and displacement address an identity, not an incarnation.
    // Only this room and user wait. A regrant can cancel a pending cutoff.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let Some(key) = current_seat(&state, &claims, false) else {
            return StatusCode::UNAUTHORIZED.into_response();
        };
        let blocked = {
            let sessions = lk.sessions.lock().unwrap();
            // When *both* control paths fail, moving through rooms must not
            // accumulate abandoned sessions. Limit only the affected account.
            if sessions
                .iter()
                .any(|(other, s)| other.1 == key.1 && *other != key && s.cutoff_failed)
            {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            sessions
                .get(&key)
                .filter(|session| session.blocked())
                .and_then(|session| session.pending.as_ref().map(watch::Sender::subscribe))
        };
        let Some(mut pending) = blocked else { break };
        if tokio::time::timeout_at(deadline, pending.changed())
            .await
            .is_err()
        {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
    }
    let path = req
        .uri()
        .path_and_query()
        .map_or("/", |p| p.as_str())
        .to_owned();
    let client_upgrade = hyper::upgrade::on(&mut req);
    let (mut parts, body) = req.into_parts();
    parts.uri = match format!("http://127.0.0.1:{}{path}", lk.http_port).parse() {
        Ok(uri) => uri,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let mut upstream = match lk.proxy.request(Request::from_parts(parts, body)).await {
        Ok(response) => response,
        Err(_) => return StatusCode::BAD_GATEWAY.into_response(),
    };
    if upstream.status() == StatusCode::SWITCHING_PROTOCOLS {
        if current_seat(&state, &claims, true).is_none() {
            return StatusCode::UNAUTHORIZED.into_response();
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_outstanding_revocations_can_displace_admitted_media() {
        use VoiceSource::{Camera, Microphone};
        let lk = Arc::new(LiveKit::new(Path::new(".")).unwrap());
        let key = (1, 2);
        lk.enforce(1, 2, None);
        assert!(lk.sessions.lock().unwrap().is_empty());

        lk.joined(
            1,
            2,
            &[track_source(Microphone) as i32, track_source(Camera) as i32],
        );
        lk.enforce(1, 2, Some(vec![]));
        let deadline = lk.sessions.lock().unwrap()[&key].revoke_by.unwrap();
        lk.enforce(1, 2, Some(vec![Microphone]));
        lk.enforce(1, 2, Some(vec![Microphone]));
        assert_eq!(lk.sessions.lock().unwrap()[&key].revoke_by, Some(deadline));

        lk.enforce(1, 2, Some(vec![Microphone, Camera]));
        assert!(!lk.sessions.lock().unwrap()[&key].blocked());
        // Restoring a new seat must not cancel removal of the previous one.
        lk.enforce(1, 2, None);
        lk.enforce(1, 2, Some(vec![Microphone, Camera]));
        let sessions = lk.sessions.lock().unwrap();
        assert!(sessions[&key].blocked());
        assert!(sessions[&key].pending.as_ref().unwrap().borrow().is_none());
    }

    #[test]
    fn admin_port_is_reserved_until_spawn() {
        let lk = LiveKit::new(Path::new(".")).unwrap();
        let addr = ("127.0.0.1", lk.http_port);
        assert_eq!(
            std::net::TcpListener::bind(addr).unwrap_err().kind(),
            std::io::ErrorKind::AddrInUse
        );
    }

    #[test]
    fn media_port_is_reserved_on_both_ip_families() {
        let mut reservations = PortReservations::default();
        let port = reservations.reserve(true, [0, 0]).unwrap();
        for ip in [
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
        ] {
            if std::net::TcpListener::bind((ip, 0)).is_err() {
                continue;
            }
            // TcpListener sets SO_REUSEADDR on Unix, which lets macOS bind
            // a specific address over a wildcard reservation.
            let addr = SocketAddr::new(ip, port);
            let tcp = Socket::new(Domain::for_address(addr), Type::STREAM, None).unwrap();
            assert_eq!(
                tcp.bind(&addr.into()).unwrap_err().kind(),
                std::io::ErrorKind::AddrInUse
            );
            assert_eq!(
                std::net::UdpSocket::bind((ip, port)).unwrap_err().kind(),
                std::io::ErrorKind::AddrInUse
            );
        }
    }

    #[test]
    fn every_supported_platform_has_complete_pins() {
        for (_, _, pin) in PINS {
            assert_eq!(pin.archive_sha256.len(), 64);
            assert_eq!(pin.binary_sha256.len(), 64);
            assert!(pin.url.contains(VERSION) || pin.url.contains(pin.archive_sha256));
        }
        assert!(pin().is_some(), "this platform has no livekit-server pin");
    }

    /// The image installs livekit-server itself; if its pins drifted from
    /// these, the server would reject that binary and download one at start.
    #[test]
    fn the_docker_image_pins_the_same_livekit_server() {
        let dockerfile = include_str!("../../../../Dockerfile");
        for (_, _, pin) in PINS.iter().filter(|(os, _, _)| *os == "linux") {
            assert!(dockerfile.contains(pin.archive_sha256), "{}", pin.url);
            assert!(dockerfile.contains(pin.binary_sha256), "{}", pin.url);
        }
        assert!(dockerfile.contains(&format!("/v{VERSION}/livekit_{VERSION}_linux_")));
    }

    #[test]
    fn source_names_match_livekit() {
        for source in [
            VoiceSource::Microphone,
            VoiceSource::Camera,
            VoiceSource::ScreenShare,
            VoiceSource::ScreenShareAudio,
        ] {
            assert_eq!(
                track_source(source).as_str_name().to_lowercase(),
                source_name(source)
            );
        }
    }
}
