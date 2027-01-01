use std::{
    collections::HashSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ripcord_protocol::{
    ErrorCode, Event, Method, Ready, Tokens, close,
    methods::{TotpConfirm, TotpDisable},
};
use tokio::{
    sync::{broadcast, watch},
    task::JoinHandle,
    time::Instant,
};

use crate::diagnostics::{Action, Outbox, Reason, Stage};
use crate::{Auth, CloseInfo, Connection, Error, Events, Sound, State};

mod files;

const FIRST_RETRY: Duration = Duration::from_millis(500);
const MAX_RETRY: Duration = Duration::from_secs(30);
/// A connection that lasted this long resets the backoff.
const STABLE: Duration = Duration::from_secs(30);

/// Where the client's connection stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Connected,
    /// The connection ended; the client is retrying with backoff. The state
    /// still shows what it held before, until a fresh `ready` replaces it.
    Reconnecting,
    /// The client gave up and will not reconnect: the user was kicked
    /// (`close::KICKED`), banned (`close::BANNED`), or signed out because the
    /// refresh token was refused (`close::UNAUTHORIZED`). Sign in again.
    Stopped(CloseInfo),
}

/// A signed-in session that keeps itself connected and keeps a [`State`]
/// current.
///
/// It applies events in order, reconnects with backoff after the socket ends,
/// and replaces the state with each fresh `ready`, since the server does not
/// replay missed events. It refreshes the access token when the server
/// refuses it. Dropping the client closes the connection.
///
/// Read with [`Client::state`] and [`Client::status`], and call
/// [`Client::subscribe`] to hear when either changes.
pub struct Client {
    shared: Arc<Shared>,
    task: JoinHandle<()>,
}

struct Shared {
    auth: Auth,
    outbox: Outbox,
    /// Sent on every connect, so a reconnect can take back this client's
    /// voice seat while the server still holds the dropped socket open.
    instance_id: String,
    tokens: Mutex<Tokens>,
    /// Readers take a snapshot; events apply through `Arc::make_mut`.
    state: Mutex<Arc<State>>,
    status: Mutex<Status>,
    /// `None` while reconnecting or stopped.
    connection: Mutex<Option<Connection>>,
    changed: watch::Sender<()>,
    events: broadcast::Sender<Event>,
    sounds: Mutex<Vec<(Option<i64>, Sound)>>,
    /// Held while spending a refresh token, which works once, so
    /// [`Client::refresh_tokens`] and the reconnect loop never spend the
    /// same one.
    refreshing: Arc<tokio::sync::Mutex<()>>,
    /// Counts the `ready` snapshots the state was built from.
    generation: AtomicU64,
}

impl Client {
    /// Connects and waits for the first `ready`. If the server refuses the
    /// access token, this refreshes `tokens` in place before retrying, so
    /// save them afterwards even when it fails: the old refresh token no
    /// longer works. Call it inside a tokio runtime; the client runs its
    /// connection there.
    pub async fn connect(auth: Auth, tokens: &mut Tokens) -> Result<Client, Error> {
        let instance_id = new_instance_id();
        let outbox = Outbox::default();
        let action = Action::new(&outbox, "connect", None);
        let (connection, ready, events) =
            open(&auth, &instance_id, tokens.clone(), &action, |fresh| {
                *tokens = fresh
            })
            .await?;
        let shared = Self::shared(
            auth,
            outbox,
            instance_id,
            tokens.clone(),
            ready,
            Some(connection),
        );
        let task = tokio::spawn(run(shared.clone(), events));
        Ok(Client { shared, task })
    }

    /// Render a fixed signed-in view. RPCs fail with Closed; there is no
    /// connection, reconnect loop or endpoint for HTTP requests.
    #[cfg(feature = "test-snapshot")]
    pub fn for_snapshot(ready: Ready) -> Self {
        let shared = Self::shared(
            Auth::new(""),
            Outbox::default(),
            String::new(),
            Tokens {
                token: String::new(),
                refresh_token: String::new(),
            },
            ready,
            None,
        );
        Self {
            shared,
            task: tokio::spawn(async {}),
        }
    }

    fn shared(
        auth: Auth,
        outbox: Outbox,
        instance_id: String,
        tokens: Tokens,
        ready: Ready,
        connection: Option<Connection>,
    ) -> Arc<Shared> {
        Arc::new(Shared {
            auth,
            outbox,
            instance_id,
            tokens: Mutex::new(tokens),
            state: Mutex::new(Arc::new(State::new(ready))),
            status: Mutex::new(Status::Connected),
            connection: Mutex::new(connection),
            changed: watch::Sender::new(()),
            events: broadcast::Sender::new(256),
            sounds: Mutex::default(),
            refreshing: Arc::default(),
            generation: AtomicU64::new(1),
        })
    }

    /// A snapshot of the current state. It does not change once taken; read
    /// again after a change notification.
    pub fn state(&self) -> Arc<State> {
        self.shared.state.lock().expect("state lock").clone()
    }

    pub fn status(&self) -> Status {
        self.shared.status.lock().expect("status lock").clone()
    }

    /// The current tokens. Refresh tokens work once, so save these after
    /// every change notification if the app persists the session.
    pub fn tokens(&self) -> Tokens {
        self.shared.tokens.lock().expect("tokens lock").clone()
    }

    /// Starts at 1 and goes up by one each time a reconnect replaces the
    /// state with a fresh `ready`. Change wakes coalesce, so an app can miss
    /// [`Status::Reconnecting`]; compare this instead to know when to refetch
    /// what it keeps outside the state, such as the open channel's history.
    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::Acquire)
    }

    /// Wakes on every change to the state, the status, or the tokens.
    /// Changes that land between two reads coalesce into one wake.
    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.shared.changed.subscribe()
    }

    /// Every event the server sends, after it is applied to the state, so a
    /// receiver that reads [`Client::state`] already sees its effect. Use it
    /// for what `State` does not keep, such as `message.*` events.
    ///
    /// The server does not replay missed events, so refetch what you hold
    /// outside the state, such as the open channel's history, when
    /// [`Client::generation`] changes and when the receiver lags
    /// (`RecvError::Lagged`).
    pub fn events(&self) -> broadcast::Receiver<Event> {
        self.shared.events.subscribe()
    }

    /// Drain once per change wake. A voice seat may belong to another
    /// device on the account, so only play cues for this device's call.
    pub fn take_sounds(&self, channel: Option<i64>) -> Vec<Sound> {
        self.shared
            .sounds
            .lock()
            .unwrap()
            .drain(..)
            .filter_map(|(target, sound)| (target.is_none() || target == channel).then_some(sound))
            .collect()
    }

    /// Spends the refresh token for a new pair, for HTTP routes such as
    /// `POST /upload` once the access token has expired. Stores the pair and
    /// wakes [`Client::subscribe`], so save the tokens as after any change.
    /// A refused refresh token fails with [`Error::Api`] (`Unauthorized`).
    pub async fn refresh_tokens(&self) -> Result<Tokens, Error> {
        self.refresh_if_current(&self.tokens()).await
    }

    /// Retry a rejected request with the pair another read, upload or
    /// reconnect already obtained while this one was waiting for the lock.
    pub async fn refresh_if_current(&self, used: &Tokens) -> Result<Tokens, Error> {
        self.refresh_for(used, &self.action("/refresh", None)).await
    }

    async fn refresh_for(&self, used: &Tokens, action: &Action) -> Result<Tokens, Error> {
        let guard = self.shared.refreshing.clone().lock_owned().await;
        let current = self.tokens();
        if current != *used {
            return Ok(current);
        }
        // The server may spend the token before the response arrives. If the
        // transfer is cancelled, finish this rotation under the same lock.
        let shared = self.shared.clone();
        let action = action.clone();
        tokio::spawn(async move {
            let _refreshing = guard;
            let fresh = shared
                .auth
                .refresh_for(&current.refresh_token, &action)
                .await?;
            shared.save_refreshed(&current, fresh);
            Ok::<_, Error>(())
        })
        .await
        .expect("session refresh task panicked")?;
        Ok(self.tokens())
    }

    /// Sends a request on the current connection. Fails with
    /// [`Error::Closed`] while reconnecting or stopped.
    pub async fn request<M: Method>(&self, params: M::Params) -> Result<M::Output, Error> {
        let params = serde_json::to_value(params).map_err(|e| Error::Protocol(e.to_string()))?;
        use ripcord_protocol::diagnostics::{channel, rpc_name};
        let action = self.action(rpc_name(M::NAME), channel(M::NAME, &params));
        self.send::<M>(params, &action).await
    }

    pub fn action(&self, operation: &'static str, channel: Option<i64>) -> Action {
        Action::new(&self.shared.outbox, operation, channel)
    }

    pub fn stop_diagnostics(&self) {
        self.shared.outbox.close();
    }

    pub async fn request_with<M: Method>(
        &self,
        params: M::Params,
        action: &Action,
    ) -> Result<M::Output, Error> {
        let params = serde_json::to_value(params).map_err(|e| Error::Protocol(e.to_string()))?;
        self.send::<M>(params, action).await
    }

    async fn send<M: Method>(
        &self,
        params: serde_json::Value,
        action: &Action,
    ) -> Result<M::Output, Error> {
        let connection = self
            .shared
            .connection
            .lock()
            .expect("connection lock")
            .clone();
        match connection {
            Some(connection) => connection.request_with::<M>(params, action).await,
            None => {
                action.stage(Stage::Request, Reason::Closed);
                Err(Error::Closed(None))
            }
        }
    }

    /// Keep credential rotation and reconnect in order: a password change
    /// closes the socket as soon as the server sends the replacement pair.
    pub async fn request_renewing<M: Method<Output = Tokens>>(
        &self,
        params: M::Params,
    ) -> Result<(), Error> {
        let _refreshing = self.shared.refreshing.lock().await;
        let tokens = self.request::<M>(params).await?;
        if matches!(M::NAME, TotpConfirm::NAME | TotpDisable::NAME) {
            let mut state = self.shared.state.lock().expect("state lock");
            Arc::make_mut(&mut state).me.totp_enabled = M::NAME == TotpConfirm::NAME;
        }
        self.set_tokens(tokens);
        Ok(())
    }

    /// Adopts tokens returned by a request that renews them, such as
    /// `auth.changePassword`. Password changes reconnect with the new pair.
    /// Also drop a restricted connection locally for older servers that kept
    /// it open with the empty `ready`.
    pub fn set_tokens(&self, tokens: Tokens) {
        *self.shared.tokens.lock().expect("tokens lock") = tokens;
        if self.state().me.must_change_password {
            // Dropping the connection closes the socket once in-flight
            // requests finish, which starts a reconnect.
            self.shared
                .connection
                .lock()
                .expect("connection lock")
                .take();
        }
        self.shared.changed.send_replace(());
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stop_diagnostics();
        self.task.abort();
    }
}

impl Shared {
    fn queue_sound(&self, cue: (Option<i64>, Sound)) {
        let mut sounds = self.sounds.lock().unwrap();
        // A suspended UI or a headless client may never drain the queue.
        if sounds.len() == 8 {
            sounds.remove(0);
        }
        sounds.push(cue);
    }

    fn set_status(&self, status: Status) {
        if matches!(status, Status::Stopped(_)) {
            self.outbox.close();
        }
        *self.status.lock().expect("status lock") = status;
        self.changed.send_replace(());
    }

    /// Stores tokens refreshed from `used`, unless the app replaced `used`
    /// meanwhile.
    fn save_refreshed(&self, used: &Tokens, fresh: Tokens) {
        let mut stored = self.tokens.lock().expect("tokens lock");
        if *stored == *used {
            *stored = fresh;
            drop(stored);
            self.changed.send_replace(());
        }
    }
}

/// Connects with `tokens`, refreshing them first if the server refuses the
/// access token. `save` gets the new pair as soon as the refresh succeeds,
/// since the old refresh token is spent even if connecting then fails. A
/// refused refresh becomes `close::UNAUTHORIZED`.
/// A random id for one [`Client`], from the OS-seeded hasher keys std uses.
fn new_instance_id() -> String {
    use std::hash::{BuildHasher, RandomState};
    let half = || RandomState::new().hash_one(0u8);
    format!("{:016x}{:016x}", half(), half())
}

async fn open(
    auth: &Auth,
    instance_id: &str,
    tokens: Tokens,
    action: &Action,
    save: impl FnOnce(Tokens),
) -> Result<(Connection, Ready, Events), Error> {
    let connect =
        |token| crate::connection::connect(auth.base_url(), token, Some(instance_id), action);
    match connect(&tokens.token).await {
        Err(Error::Closed(Some(info))) if info.code == close::UNAUTHORIZED => {}
        other => return other,
    }
    let fresh = match auth.refresh_for(&tokens.refresh_token, action).await {
        Err(Error::Api(body))
            if matches!(body.code, ErrorCode::Unauthorized | ErrorCode::Forbidden) =>
        {
            return Err(Error::Closed(Some(CloseInfo {
                code: close::UNAUTHORIZED,
                reason: body.message,
            })));
        }
        other => other?,
    };
    let token = fresh.token.clone();
    save(fresh);
    action.retry();
    connect(&token).await
}

// Never include the URL, peer-supplied close reason or protocol payload.
fn diagnostic_code(error: &Error) -> String {
    match error {
        Error::Api(body) => format!("{:?}", body.code),
        Error::Http(e) if e.is_timeout() => "http_timeout".into(),
        Error::Http(e) if e.is_connect() => "http_connect".into(),
        Error::Http(_) => "http".into(),
        Error::WebSocket(_) => "websocket".into(),
        Error::Closed(Some(info)) => info.code.to_string(),
        Error::Closed(None) => "closed".into(),
        Error::Protocol(_) => "protocol".into(),
    }
}

/// The close that ends the session, given the codes that do.
fn stopping(error: Option<Error>, codes: &[u16]) -> Option<CloseInfo> {
    match error {
        Some(Error::Closed(Some(info))) if codes.contains(&info.code) => Some(info),
        _ => None,
    }
}

/// `delay` give or take 20%, so clients dropped together do not retry
/// together.
fn jittered(delay: Duration) -> Duration {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();
    delay.mul_f64(0.8 + f64::from(nanos % 1000) / 2500.0)
}

/// Applies events until the connection ends, then reconnects, until the
/// session stops.
async fn run(shared: Arc<Shared>, mut events: Events) {
    let mut delay = FIRST_RETRY;
    let mut connected_at = Instant::now();
    let mut returning = HashSet::new();
    loop {
        while let Some(frame) = events.next().await {
            let changed = {
                let mut state = shared.state.lock().expect("state lock");
                // v2.8 gives prior peers ten seconds to retake their seats
                // and republish after a restart. New arrivals still cue.
                if !returning.is_empty() && connected_at.elapsed() >= Duration::from_secs(10) {
                    returning.clear();
                }
                let recovering = match &frame.event {
                    Event::VoiceJoined(s) | Event::VoiceStateUpdated(s) => {
                        returning.contains(&(s.channel_id, s.user_id))
                    }
                    Event::VoiceLeft(s) => returning.contains(&(s.channel_id, s.user_id)),
                    _ => false,
                };
                let cue = if recovering {
                    None
                } else {
                    state.sound(&frame.event)
                };
                if let Some(cue) = cue {
                    shared.queue_sound(cue);
                }
                Arc::make_mut(&mut state).apply(frame.event.clone()) || cue.is_some()
            };
            shared.events.send(frame.event).ok();
            if changed {
                shared.changed.send_replace(());
            }
        }
        shared.connection.lock().expect("connection lock").take();
        shared.queue_sound((None, Sound::Disconnect));
        // An expired token on a live connection is worth a refresh, so only
        // kicks and bans stop here.
        let ended = events.ended();
        let action = Action::new(&shared.outbox, "reconnect", None);
        action.stage(
            Stage::Disconnect,
            ended
                .as_ref()
                .map_or(Reason::Closed, crate::diagnostics::reason),
        );
        let code = ended.as_ref().map(diagnostic_code);
        tracing::info!(code, "connection ended");
        if let Some(info) = stopping(ended, &[close::KICKED, close::BANNED]) {
            return shared.set_status(Status::Stopped(info));
        }
        shared.set_status(Status::Reconnecting);
        if connected_at.elapsed() >= STABLE {
            delay = FIRST_RETRY;
        }

        let (connection, ready, next) = loop {
            action.retry();
            tokio::time::sleep(jittered(delay)).await;
            delay = (delay * 2).min(MAX_RETRY);
            let result = {
                let _refreshing = shared.refreshing.lock().await;
                let used = shared.tokens.lock().expect("tokens lock").clone();
                open(
                    &shared.auth,
                    &shared.instance_id,
                    used.clone(),
                    &action,
                    |fresh| shared.save_refreshed(&used, fresh),
                )
                .await
            };
            match result {
                Ok(opened) => break opened,
                Err(error) => {
                    let codes = [close::KICKED, close::BANNED, close::UNAUTHORIZED];
                    if let Some(info) = stopping(Some(error), &codes) {
                        return shared.set_status(Status::Stopped(info));
                    }
                }
            }
        };
        {
            let mut state = shared.state.lock().expect("state lock");
            returning.clear();
            if let Some(me) = state.my_voice() {
                returning.extend(
                    state
                        .voice
                        .values()
                        .filter(|s| s.channel_id == me.channel_id && s.user_id != me.user_id)
                        .map(|s| (s.channel_id, s.user_id)),
                );
            }
            *state = Arc::new(State::new(ready));
        }
        shared.generation.fetch_add(1, Ordering::AcqRel);
        *shared.connection.lock().expect("connection lock") = Some(connection);
        shared.set_status(Status::Connected);
        connected_at = Instant::now();
        events = next;
    }
}
