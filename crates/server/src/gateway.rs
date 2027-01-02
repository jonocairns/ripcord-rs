//! The WebSocket gateway at `/ws` and the hub that fans events out to every
//! open connection. See `ripcord_protocol::frame` for the wire format.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Mutex,
        atomic::{AtomicI64, AtomicU64, Ordering},
    },
    time::Duration,
};

use axum::{
    extract::{
        State, WebSocketUpgrade,
        ws::{CloseFrame, Message, WebSocket},
    },
    response::Response,
};
use ripcord_protocol::{
    Event, Me, Method, PROTOCOL_VERSION, PresenceStatus, PresenceUpdate, Ready, close,
    diagnostics::{Reason, Stage, Trace, channel, rpc_name},
    frame::{ClientFrame, EventFrame, Outcome, Response as ResponseFrame, ServerFrame},
    methods::ChangePassword,
};
use tokio::sync::{mpsc, watch};

use crate::{
    access::Access,
    auth::tokens,
    db::now_ms,
    diagnostics::{self, CAUSE},
    error::ApiError,
    rpc,
    state::{AppState, SharedState},
    store,
};

const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
/// A client that has not taken a frame for this long is closed with
/// `TOO_SLOW`, so a stalled socket cannot hold up its connection task.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// The largest frame a client may send, before or after auth.
const MAX_MESSAGE_BYTES: usize = 1 << 20;
/// Events a connection may have queued before it is closed with `TOO_SLOW`.
const EVENT_BUFFER: usize = 512;
/// WebSocket close reasons are limited to 123 bytes.
const MAX_CLOSE_REASON_BYTES: usize = 123;

pub type ConnId = u64;
type CloseSignal = Option<(u16, String)>;

struct Conn {
    user_id: i64,
    /// The client reported inactivity (`users.setStatus` with `auto`).
    idle: bool,
    events: mpsc::Sender<Event>,
    close: watch::Sender<CloseSignal>,
}

/// Every authenticated connection.
#[derive(Default)]
pub struct Hub {
    next_id: AtomicU64,
    conns: Mutex<HashMap<ConnId, Conn>>,
}

struct Registration {
    id: ConnId,
    events: mpsc::Receiver<Event>,
    close: watch::Receiver<CloseSignal>,
    /// The user's presence changed: this is their first connection, or the
    /// others were all idle.
    presence_changed: bool,
}

fn presence_of(conns: &HashMap<ConnId, Conn>, user_id: i64) -> Option<bool> {
    let mut idle = None;
    for conn in conns.values().filter(|c| c.user_id == user_id) {
        idle = Some(idle.unwrap_or(true) && conn.idle);
    }
    idle
}

impl Hub {
    fn register(&self, user_id: i64) -> Registration {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (events_tx, events) = mpsc::channel(EVENT_BUFFER);
        let (close_tx, close) = watch::channel(None);
        let mut conns = self.conns.lock().expect("hub lock");
        let before = presence_of(&conns, user_id);
        conns.insert(
            id,
            Conn {
                user_id,
                idle: false,
                events: events_tx,
                close: close_tx,
            },
        );
        Registration {
            id,
            events,
            close,
            presence_changed: before != Some(false),
        }
    }

    /// Removes a connection; true if the user's presence changed.
    fn unregister(&self, id: ConnId, user_id: i64) -> bool {
        let mut conns = self.conns.lock().expect("hub lock");
        let before = presence_of(&conns, user_id);
        conns.remove(&id);
        before != presence_of(&conns, user_id)
    }

    /// Queues an event on every connection. A connection whose queue is full
    /// is closed with `TOO_SLOW` and resyncs from a fresh `ready`.
    pub fn broadcast(&self, event: Event) {
        self.send_where(|_| true, event);
    }

    /// Queues an event on the connections of the users `to` accepts.
    pub fn send_where(&self, mut to: impl FnMut(i64) -> bool, event: Event) {
        self.send_each(|user| to(user).then(|| event.clone()));
    }

    /// Queue a personalized event on each matching connection in one pass.
    pub fn send_each(&self, mut event_for: impl FnMut(i64) -> Option<Event>) {
        let conns = self.conns.lock().expect("hub lock");
        for conn in conns.values() {
            let Some(event) = event_for(conn.user_id) else {
                continue;
            };
            if conn.events.try_send(event).is_err() {
                conn.close
                    .send_replace(Some((close::TOO_SLOW, "Event queue overflowed".into())));
            }
        }
    }

    pub fn send_to_user(&self, user_id: i64, event: Event) {
        self.send_where(|id| id == user_id, event);
    }

    /// `None` when the user has no connection, otherwise whether every one of
    /// them is idle.
    pub fn presence(&self, user_id: i64) -> Option<bool> {
        presence_of(&self.conns.lock().expect("hub lock"), user_id)
    }

    /// [`Hub::presence`] for every connected user.
    pub fn presences(&self) -> HashMap<i64, bool> {
        let conns = self.conns.lock().expect("hub lock");
        let mut presences: HashMap<i64, bool> = HashMap::new();
        for conn in conns.values() {
            let idle = presences.entry(conn.user_id).or_insert(true);
            *idle = *idle && conn.idle;
        }
        presences
    }

    /// Marks one connection idle or active.
    pub fn set_idle(&self, id: ConnId, idle: bool) {
        if let Some(conn) = self.conns.lock().expect("hub lock").get_mut(&id) {
            conn.idle = idle;
        }
    }

    /// Marks every connection of the user active.
    pub fn set_user_active(&self, user_id: i64) {
        let mut conns = self.conns.lock().expect("hub lock");
        for conn in conns.values_mut().filter(|c| c.user_id == user_id) {
            conn.idle = false;
        }
    }

    /// Closes the user's connections with `code`, except `keep`. Returns how
    /// many were closed.
    pub fn close_user(&self, user_id: i64, code: u16, reason: &str, keep: Option<ConnId>) -> usize {
        let reason = truncate_reason(reason);
        let conns = self.conns.lock().expect("hub lock");
        let mut closed = 0;
        for (id, conn) in conns.iter() {
            if conn.user_id == user_id && Some(*id) != keep && conn.close.borrow().is_none() {
                conn.close.send_replace(Some((code, reason.clone())));
                closed += 1;
            }
        }
        closed
    }

    pub fn close_all(&self, code: u16, reason: &str) {
        let conns = self.conns.lock().expect("hub lock");
        for conn in conns.values() {
            conn.close.send_replace(Some((code, reason.to_string())));
        }
    }

    pub fn online_users(&self) -> HashSet<i64> {
        let conns = self.conns.lock().expect("hub lock");
        conns.values().map(|c| c.user_id).collect()
    }
}

fn truncate_reason(reason: &str) -> String {
    let mut end = reason.len().min(MAX_CLOSE_REASON_BYTES);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    reason[..end].to_string()
}

/// One authenticated connection, as request handlers see it.
pub struct Session {
    pub conn_id: ConnId,
    pub user_id: i64,
    username: Option<String>,
    /// The access token version this connection is valid for. Credential
    /// changes made on this connection move it forward.
    pub token_version: AtomicI64,
    /// The `clientInstanceId` the client sent, if any.
    pub client_instance_id: Option<String>,
}

pub async fn upgrade(
    State(state): State<SharedState>,
    headers: axum::http::HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let trace = Trace::new(
        "connect",
        None,
        headers.get("traceparent").and_then(|h| h.to_str().ok()),
    );
    ws.max_message_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| run(state, socket, trace))
}

async fn run(state: SharedState, mut socket: WebSocket, trace: Trace) {
    let session = match authenticate(&state, &mut socket).await {
        Ok(session) => session,
        Err((code, reason)) => {
            let cause = end_reason(code, &reason);
            trace
                .record(Stage::Authenticate, cause, 0)
                .write(true, None, Some(code));
            send_close(&mut socket, code, &reason).await;
            return;
        }
    };
    trace
        .record(Stage::Authenticate, Reason::Ok, 0)
        .write(true, None, None);
    let user_id = session.user_id;
    // Register and snapshot on the same side of a DM fan-out. Otherwise
    // a send could count both in the initial unread total and as an event.
    let snapshot = state.visibility.read().await;
    let mut registration = state.hub.register(user_id);
    let mut session = Session {
        conn_id: registration.id,
        ..session
    };
    if registration.presence_changed {
        broadcast_presence(&state, user_id).await;
    }

    let result = serve(
        &state,
        &mut session,
        &mut socket,
        &mut registration,
        snapshot,
        trace,
    )
    .await;
    let (cause, close_code) = match result {
        Ok(reason) => (reason, None),
        Err((code, reason)) => {
            let cause = end_reason(code, &reason);
            if cause != Reason::Interrupted {
                send_close(&mut socket, code, &reason).await;
            }
            (cause, (cause != Reason::Interrupted).then_some(code))
        }
    };
    Trace::new("disconnect", None, None)
        .record(Stage::Disconnect, cause, 0)
        .write(true, session.username.as_deref(), close_code);
    crate::voice::disconnected(&state, session.conn_id, user_id, close_code).await;

    if state.hub.unregister(session.conn_id, user_id) {
        broadcast_presence(&state, user_id).await;
    }
}

fn end_reason(code: u16, reason: &str) -> Reason {
    match (code, reason) {
        (close::UNAUTHORIZED, "Authentication timed out")
        | (close::SERVER_SHUTDOWN, "Idle timeout") => Reason::Timeout,
        (close::SERVER_SHUTDOWN, "Internal server error") => Reason::Storage,
        (close::SERVER_SHUTDOWN, "Socket write failed") => Reason::Interrupted,
        _ => Reason::close(code),
    }
}

/// Tells everyone the user's current status.
pub async fn broadcast_presence(state: &AppState, user_id: i64) {
    let status = match store::member(state, user_id).await {
        Ok(Some(member)) => member.status,
        Ok(None) => PresenceStatus::Offline,
        Err(e) => {
            crate::error::report("reading presence", e);
            return;
        }
    };
    state
        .hub
        .broadcast(Event::UserPresence(PresenceUpdate { user_id, status }));
}

/// Waits for the `auth` frame and checks the token and the account.
async fn authenticate(state: &AppState, socket: &mut WebSocket) -> Result<Session, (u16, String)> {
    let unauthorized = |reason: &str| (close::UNAUTHORIZED, reason.to_string());
    let frame = match tokio::time::timeout(AUTH_TIMEOUT, socket.recv()).await {
        Ok(Some(Ok(Message::Text(text)))) => serde_json::from_str::<ClientFrame>(&text).ok(),
        Ok(_) => None,
        Err(_) => return Err(unauthorized("Authentication timed out")),
    };
    let Some(ClientFrame::Auth {
        token,
        client_instance_id,
    }) = frame
    else {
        return Err(unauthorized("The first frame must be auth"));
    };
    let Some(claims) = tokens::verify_access(state, &token) else {
        return Err(unauthorized("Invalid or expired access token"));
    };
    check_account(state, claims.user_id, claims.token_version).await?;
    // Mirrors v2.8's joinServer, which counted a join as a sign-in.
    let _ = sqlx::query("UPDATE users SET last_login_at = ? WHERE id = ?")
        .bind(now_ms())
        .bind(claims.user_id)
        .execute(&state.db.write)
        .await;
    Ok(Session {
        conn_id: 0,
        username: None,
        user_id: claims.user_id,
        token_version: AtomicI64::new(claims.token_version),
        client_instance_id,
    })
}

/// Fails with the close code for a deleted or banned account or a revoked
/// token. Returns whether the user must change their password.
pub(crate) async fn check_account(
    state: &AppState,
    user_id: i64,
    token_version: i64,
) -> Result<bool, (u16, String)> {
    let row: Option<(bool, Option<String>, i64, bool)> = sqlx::query_as(
        "SELECT banned, ban_reason, token_version, must_change_password FROM users WHERE id = ?",
    )
    .bind(user_id)
    .fetch_optional(&state.db.read)
    .await
    .map_err(|e| {
        crate::error::report("checking account", e);
        (close::SERVER_SHUTDOWN, "Internal server error".into())
    })?;
    match row {
        None => Err((close::UNAUTHORIZED, "Account not found".into())),
        Some((true, reason, ..)) => Err((close::BANNED, reason.unwrap_or_default())),
        Some((_, _, version, _)) if version != token_version => Err((
            close::UNAUTHORIZED,
            "Your session is no longer valid. Please sign in again.".into(),
        )),
        Some((.., must_change_password)) => Ok(must_change_password),
    }
}

async fn serve(
    state: &AppState,
    session: &mut Session,
    socket: &mut WebSocket,
    registration: &mut Registration,
    snapshot: tokio::sync::RwLockReadGuard<'_, ()>,
    trace: Trace,
) -> Result<Reason, (u16, String)> {
    let internal = |e: sqlx::Error| {
        trace
            .record(Stage::InitialState, Reason::Storage, 0)
            .write(true, None, None);
        crate::error::report("building ready", e);
        (close::SERVER_SHUTDOWN, "Internal server error".to_string())
    };
    let restricted = check_account(
        state,
        session.user_id,
        session.token_version.load(Ordering::SeqCst),
    )
    .await?;
    let ready = build_ready(state, session.user_id)
        .await
        .map_err(internal)?;
    session.username = Some(diagnostics::username(&ready.me.identity).to_owned());
    let username = session.username.as_deref();
    let mut drops = diagnostics::Drops::new(username);
    let mut summary = tokio::time::interval(Duration::from_secs(10));
    drop(snapshot);
    let mut seq = 1;
    send(
        socket,
        &ServerFrame::Ev(EventFrame {
            seq,
            event: Event::Ready(Box::new(ready)),
        }),
    )
    .await
    .inspect_err(|(code, reason)| {
        trace
            .record(Stage::InitialState, end_reason(*code, reason), 0)
            .write(true, username, Some(*code))
    })?;
    trace
        .record(Stage::InitialState, Reason::Ok, 0)
        .write(true, username, None);

    // Only frames from the client count as activity; events sent to it do
    // not, so a client that stopped reading and pinging is still closed.
    let idle = tokio::time::sleep(state.idle_timeout);
    tokio::pin!(idle);
    loop {
        tokio::select! {
            biased;
            () = &mut idle => return Err((close::SERVER_SHUTDOWN, "Idle timeout".into())),
            _ = summary.tick() => drops.flush(),
            changed = registration.close.changed() => {
                let signal = registration.close.borrow_and_update().clone();
                return match (changed, signal) {
                    (Ok(()), Some(close)) => Err(close),
                    _ => Ok(Reason::Shutdown),
                };
            }
            event = registration.events.recv() => {
                let Some(event) = event else { return Ok(Reason::Shutdown) };
                if restricted { continue; }
                seq += 1;
                send(socket, &ServerFrame::Ev(EventFrame { seq, event })).await?;
            }
            message = socket.recv() => {
                let message = match message {
                    None | Some(Err(_)) => return Ok(Reason::Interrupted),
                    Some(Ok(Message::Close(_))) => return Ok(Reason::Closed),
                    Some(Ok(message)) => message,
                };
                idle.as_mut().reset(tokio::time::Instant::now() + state.idle_timeout);
                let Message::Text(text) = message else { continue };
                match serde_json::from_str::<ClientFrame>(&text) {
                    Ok(ClientFrame::Ping) => send(socket, &ServerFrame::Pong).await?,
                    Ok(ClientFrame::Req { id, m, p, traceparent }) => {
                        let trace = Trace::new(rpc_name(&m), channel(&m, &p), traceparent.as_deref());
                        let version = session.token_version.load(Ordering::SeqCst);
                        let must_change_password =
                            check_account(state, session.user_id, version).await.inspect_err(|(code, reason)| {
                                trace.record(Stage::Authenticate, end_reason(*code, reason), 0).write(true, username, Some(*code));
                            })?;
                        let (result, cause) = CAUSE.scope(Default::default(), async {
                            (rpc::dispatch(state, session, must_change_password, &m, p).await, CAUSE.with(std::cell::Cell::get))
                        }).await;
                        let reason = cause.unwrap_or_else(|| result.as_ref().err().map_or(Reason::Ok, |e| e.0.code.into()));
                        if !matches!(m.as_str(), "messages.typing" | "voice.updateState") || reason != Reason::Ok {
                            let stage = if reason == Reason::Forbidden || (reason == Reason::Ok && matches!(m.as_str(), "voice.join" | "voice.restoreOrJoin")) {
                                Stage::Permission
                            } else { Stage::Handle };
                            trace.record(stage, reason, 0).write(true, username, None);
                        }
                        let outcome = match result {
                            Ok(value) => Outcome::Ok(value),
                            Err(ApiError(body)) => Outcome::Err(body),
                        };
                        let changed = m == ChangePassword::NAME && matches!(outcome, Outcome::Ok(_));
                        send(socket, &ServerFrame::Res(ResponseFrame { id, outcome })).await.inspect_err(|(code, reason)| {
                            trace.record(Stage::Acknowledge, end_reason(*code, reason), 0).write(true, username, Some(*code));
                        })?;
                        if changed { return Ok(Reason::Closed); }
                    }
                    // Batches have no request id, reply or interaction log.
                    Err(_) => diagnostics::receive(state, session, &mut drops, &text).await?,
                    Ok(ClientFrame::Auth { .. }) => tracing::debug!("ignored repeated auth"),
                }
            }
        }
    }
}

async fn build_ready(state: &AppState, user_id: i64) -> sqlx::Result<Ready> {
    let pool = &state.db.read;
    let (identity, must_change_password, totp_secret): (String, bool, Option<String>) =
        sqlx::query_as(
            "SELECT identity, must_change_password, totp_secret FROM users WHERE id = ?",
        )
        .bind(user_id)
        .fetch_one(pool)
        .await?;
    let me = Me {
        id: user_id,
        identity,
        must_change_password,
        totp_enabled: totp_secret.is_some(),
        reset_notices: sqlx::query_scalar(
            "SELECT notice FROM reset_notices WHERE user_id = ? ORDER BY created_at DESC",
        )
        .bind(user_id)
        .fetch_all(pool)
        .await?,
    };
    let server = store::server_info(pool).await?;
    if must_change_password {
        return Ok(Ready {
            protocol_version: PROTOCOL_VERSION,
            server,
            me,
            roles: vec![],
            members: vec![],
            categories: vec![],
            channels: vec![],
            directs: None,
            blocked_user_ids: vec![],
            channel_permissions: vec![],
            emojis: vec![],
            read_states: vec![],
            voice: vec![],
        });
    }
    let access = Access::load(pool).await?;
    let channels = access.visible_channels(user_id);
    let channel_ids: Vec<i64> = channels.iter().map(|c| c.id).collect();
    let mut read_states = crate::chat::read_states(pool, user_id, &channel_ids).await?;
    let directs = rpc::directs::inbox(pool, user_id, &mut read_states).await?;
    let voice = state
        .voice
        .members(|id| channels.iter().any(|c| c.id == id));
    Ok(Ready {
        protocol_version: PROTOCOL_VERSION,
        server,
        me,
        roles: store::roles(pool).await?,
        members: store::members(state).await?,
        categories: store::categories(pool).await?,
        channels,
        directs: Some(directs),
        blocked_user_ids: sqlx::query_scalar(
            "SELECT blocked_id FROM direct_blocks WHERE user_id = ?",
        )
        .bind(user_id)
        .fetch_all(pool)
        .await?,
        channel_permissions: access.channel_permissions(user_id),
        emojis: crate::chat::emojis(pool, None).await?,
        read_states,
        voice,
    })
}

async fn send(socket: &mut WebSocket, frame: &ServerFrame) -> Result<(), (u16, String)> {
    let text = serde_json::to_string(frame).expect("frames serialize");
    match tokio::time::timeout(SEND_TIMEOUT, socket.send(Message::Text(text.into()))).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err((close::SERVER_SHUTDOWN, "Socket write failed".into())),
        Err(_) => Err((close::TOO_SLOW, "Send timed out".into())),
    }
}

async fn send_close(socket: &mut WebSocket, code: u16, reason: &str) {
    let frame = CloseFrame {
        code,
        reason: truncate_reason(reason).into(),
    };
    let _ = tokio::time::timeout(SEND_TIMEOUT, socket.send(Message::Close(Some(frame)))).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn failed_unread_refresh_still_announces_account_deletion() -> anyhow::Result<()> {
        let config = crate::config::Config {
            data_dir: std::env::temp_dir().join(format!("rc-delete-{}", uuid::Uuid::now_v7())),
            listen: "127.0.0.1:0".parse()?,
            login_attempts_per_minute: 5,
            idle_timeout: Duration::from_secs(60),
            preview_test_port: None,
            trusted_proxies: vec![],
        };
        std::fs::create_dir(&config.data_dir)?;
        let db = crate::db::Db::open(&config.db_path()).await?;
        crate::seed::seed_if_empty(&db).await?;
        // Break the post-commit unread query without breaking the account cascade.
        sqlx::raw_sql(
            "INSERT INTO users (id, identity, password, name, last_login_at, created_at)
             VALUES (2, 'u2', 'x', 'u2', 0, 0);
             INSERT INTO messages (user_id, channel_id, created_at) VALUES (2, 1, 1);
             INSERT INTO direct_channels (created_at) VALUES (1);
             INSERT INTO channel_members (channel_id, user_id)
             SELECT d.id, u.id FROM direct_channels d CROSS JOIN users u;
             ALTER TABLE channel_read_states RENAME TO unavailable_reads;",
        )
        .execute(&db.write)
        .await?;
        let state = AppState::new(&config, db).await?;
        let mut owner = state.hub.register(1);
        let session = Session {
            conn_id: owner.id,
            user_id: 1,
            username: None,
            token_version: AtomicI64::new(0),
            client_instance_id: None,
        };
        let result = rpc::dispatch(
            &state,
            &session,
            false,
            "users.delete",
            serde_json::json!({"userId": 2}),
        )
        .await;
        let events: Vec<_> = std::iter::from_fn(|| owner.events.try_recv().ok()).collect();
        state.db.close().await;
        std::fs::remove_dir_all(config.data_dir)?;
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::UserDeleted(d) if d.id == 2))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::DirectHistoryChanged(_)))
        );
        result.unwrap();
        Ok(())
    }

    #[test]
    fn close_reasons_are_cut_on_a_char_boundary() {
        let reason = "é".repeat(100);
        let cut = truncate_reason(&reason);
        assert!(cut.len() <= MAX_CLOSE_REASON_BYTES);
        assert!(reason.starts_with(&cut));
    }
}
