use std::{
    sync::{Arc, Mutex, RwLock, RwLockReadGuard},
    time::Duration,
};

use ripcord_protocol::{ErrorCode, Method, Ready, Tokens, close};
use tokio::{sync::watch, task::JoinHandle};

use crate::{Auth, CloseInfo, Connection, Error, Events, State};

const FIRST_RETRY: Duration = Duration::from_millis(500);
const MAX_RETRY: Duration = Duration::from_secs(30);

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
    tokens: Mutex<Tokens>,
    state: RwLock<State>,
    status: Mutex<Status>,
    /// `None` while reconnecting or stopped.
    connection: Mutex<Option<Connection>>,
    changed: watch::Sender<()>,
}

impl Client {
    /// Connects and waits for the first `ready`, refreshing the access token
    /// if the server refuses it, so read [`Client::tokens`] afterwards. Call
    /// it inside a tokio runtime; the client runs its connection there.
    pub async fn connect(auth: Auth, tokens: Tokens) -> Result<Client, Error> {
        let mut tokens = tokens;
        let (connection, ready, events) = open(&auth, &mut tokens).await?;
        let shared = Arc::new(Shared {
            auth,
            tokens: Mutex::new(tokens),
            state: RwLock::new(State::new(ready)),
            status: Mutex::new(Status::Connected),
            connection: Mutex::new(Some(connection)),
            changed: watch::Sender::new(()),
        });
        let task = tokio::spawn(run(shared.clone(), events));
        Ok(Client { shared, task })
    }

    /// The current state. Hold the guard briefly: events wait for it.
    pub fn state(&self) -> RwLockReadGuard<'_, State> {
        self.shared.state.read().expect("state lock")
    }

    pub fn status(&self) -> Status {
        self.shared.status.lock().expect("status lock").clone()
    }

    /// The current tokens. Refresh tokens work once, so save these after
    /// every change notification if the app persists the session.
    pub fn tokens(&self) -> Tokens {
        self.shared.tokens.lock().expect("tokens lock").clone()
    }

    /// Wakes on every change to the state, the status, or the tokens.
    /// Changes that land between two reads coalesce into one wake.
    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.shared.changed.subscribe()
    }

    /// Sends a request on the current connection. Fails with
    /// [`Error::Closed`] while reconnecting or stopped.
    pub async fn request<M: Method>(&self, params: M::Params) -> Result<M::Output, Error> {
        let connection = self
            .shared
            .connection
            .lock()
            .expect("connection lock")
            .clone();
        match connection {
            Some(connection) => connection.request::<M>(params).await,
            None => Err(Error::Closed(None)),
        }
    }

    /// Adopts tokens returned by a request that renews them, such as
    /// `auth.changePassword`, and reconnects with them for a fresh `ready`.
    pub fn set_tokens(&self, tokens: Tokens) {
        *self.shared.tokens.lock().expect("tokens lock") = tokens;
        // Dropping the connection closes the socket once in-flight requests
        // finish, which starts a reconnect.
        self.shared
            .connection
            .lock()
            .expect("connection lock")
            .take();
        self.shared.changed.send_replace(());
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Shared {
    fn set_status(&self, status: Status) {
        *self.status.lock().expect("status lock") = status;
        self.changed.send_replace(());
    }
}

/// Connects with `tokens`, refreshing them first if the server refuses the
/// access token. A refused refresh becomes `close::UNAUTHORIZED`.
async fn open(auth: &Auth, tokens: &mut Tokens) -> Result<(Connection, Ready, Events), Error> {
    match auth.connect(&tokens.token).await {
        Err(Error::Closed(Some(info))) if info.code == close::UNAUTHORIZED => {}
        other => return other,
    }
    *tokens = match auth.refresh(&tokens.refresh_token).await {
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
    auth.connect(&tokens.token).await
}

/// The close that ends the session, given the codes that do.
fn stopping(error: Option<Error>, codes: &[u16]) -> Option<CloseInfo> {
    match error {
        Some(Error::Closed(Some(info))) if codes.contains(&info.code) => Some(info),
        _ => None,
    }
}

/// Applies events until the connection ends, then reconnects, until the
/// session stops.
async fn run(shared: Arc<Shared>, mut events: Events) {
    loop {
        while let Some(frame) = events.next().await {
            let changed = shared.state.write().expect("state lock").apply(frame.event);
            if changed {
                shared.changed.send_replace(());
            }
        }
        shared.connection.lock().expect("connection lock").take();
        // An expired token on a live connection is worth a refresh, so only
        // kicks and bans stop here.
        let ended = events.ended();
        tracing::info!(?ended, "connection ended");
        if let Some(info) = stopping(ended, &[close::KICKED, close::BANNED]) {
            return shared.set_status(Status::Stopped(info));
        }
        shared.set_status(Status::Reconnecting);

        let mut delay = FIRST_RETRY;
        let (connection, ready, next) = loop {
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(MAX_RETRY);
            let used = shared.tokens.lock().expect("tokens lock").clone();
            let mut tokens = used.clone();
            let result = open(&shared.auth, &mut tokens).await;
            if tokens != used {
                *shared.tokens.lock().expect("tokens lock") = tokens;
                shared.changed.send_replace(());
            }
            match result {
                Ok(opened) => break opened,
                Err(error) => {
                    tracing::info!(%error, ?delay, "reconnect failed");
                    let codes = [close::KICKED, close::BANNED, close::UNAUTHORIZED];
                    if let Some(info) = stopping(Some(error), &codes) {
                        return shared.set_status(Status::Stopped(info));
                    }
                }
            }
        };
        *shared.state.write().expect("state lock") = State::new(ready);
        *shared.connection.lock().expect("connection lock") = Some(connection);
        shared.set_status(Status::Connected);
        events = next;
    }
}
