//! UniFFI bindings of `ripcord-client` for the iOS app.
//!
//! Swift signs in with [`Auth`], then calls [`Auth::connect`] with the tokens
//! and a [`ChangeListener`]. The [`Client`] it returns stays connected; Swift
//! reads [`Client::state`] and [`Client::status`] again whenever the listener
//! fires. Protocol types cross as records and enums with the same fields, and
//! every failure is a [`RipcordError`].
//!
//! `rust/ios/build-xcframework.sh` builds this crate as a static library and
//! generates the Swift bindings.

use std::sync::{Arc, Mutex, MutexGuard};

use ripcord_client::State;
use ripcord_client::protocol::{
    Category, Channel, ChannelAccess, ChannelKind, ChannelPermission, ErrorCode, FileRef, Me,
    Member, Permission, PresenceStatus, Role, ServerInfo, Tokens,
    http::{LoginRequest, LoginResponse, Verify2faRequest},
    methods::{ChangePassword, ChangePasswordParams},
};
use tokio::task::JoinHandle;

uniffi::setup_scaffolding!("ripcord");

/// Why a call failed.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum RipcordError {
    /// The server refused the request. `field` names the input at fault for
    /// `BadRequest`; `retry_after_ms` is set for `RateLimited`.
    #[error("{code:?}: {message}")]
    Api {
        code: ErrorCode,
        message: String,
        field: Option<String>,
        retry_after_ms: Option<u64>,
    },
    /// The connection closed. `code` is the WebSocket close code, such as
    /// 4000 (kicked), 4001 (banned), or 4003 (signed out: the access token
    /// and refresh token were refused), when the server sent one.
    #[error("connection closed ({code:?}): {reason}")]
    Closed { code: Option<u16>, reason: String },
    /// The server could not be reached, or the connection broke.
    #[error("network: {message}")]
    Network { message: String },
    /// The server sent something this client cannot decode.
    #[error("protocol: {message}")]
    Protocol { message: String },
}

impl From<ripcord_client::Error> for RipcordError {
    fn from(error: ripcord_client::Error) -> Self {
        use ripcord_client::Error;
        match error {
            Error::Api(body) => RipcordError::Api {
                code: body.code,
                message: body.message,
                field: body.field,
                retry_after_ms: body.retry_after_ms,
            },
            Error::Closed(info) => RipcordError::Closed {
                code: info.as_ref().map(|info| info.code),
                reason: info.map(|info| info.reason).unwrap_or_default(),
            },
            Error::Http(_) | Error::WebSocket(_) => RipcordError::Network {
                message: error.to_string(),
            },
            Error::Protocol(message) => RipcordError::Protocol { message },
        }
    }
}

/// The HTTP side of a server: server info, login, 2FA, and logout.
#[derive(uniffi::Object)]
pub struct Auth(ripcord_client::Auth);

#[uniffi::export(async_runtime = "tokio")]
impl Auth {
    /// `base_url` is the server's HTTP origin, such as `https://chat.example.com`.
    #[uniffi::constructor]
    pub fn new(base_url: String) -> Arc<Self> {
        Arc::new(Auth(ripcord_client::Auth::new(&base_url)))
    }

    pub fn base_url(&self) -> String {
        self.0.base_url().to_string()
    }

    pub async fn info(&self) -> Result<ServerInfo, RipcordError> {
        Ok(self.0.info().await?)
    }

    /// Signs in, registering the identity if it is new and the server allows
    /// it. Returns `TwoFactorRequired` when the account has 2FA: finish with
    /// [`Auth::verify_2fa`].
    pub async fn login(&self, request: LoginRequest) -> Result<LoginResponse, RipcordError> {
        Ok(self.0.login(&request).await?)
    }

    pub async fn verify_2fa(&self, request: Verify2faRequest) -> Result<Tokens, RipcordError> {
        Ok(self.0.verify_2fa(&request).await?)
    }

    /// Revokes the session that `refresh_token` belongs to.
    pub async fn logout(&self, refresh_token: String) -> Result<(), RipcordError> {
        Ok(self.0.logout(&refresh_token).await?)
    }

    /// Connects and waits for the first state. If the server refuses the
    /// access token, this refreshes the tokens first; refresh tokens work
    /// once, so save the tokens from the outcome whether it connected or not
    /// (`Client::tokens` when connected). `listener` hears once right after
    /// connecting, so it can save tokens this refreshed, then every change
    /// until the client closes or drops.
    pub async fn connect(
        &self,
        tokens: Tokens,
        listener: Box<dyn ChangeListener>,
    ) -> ConnectOutcome {
        let mut tokens = tokens;
        match ripcord_client::Client::connect(self.0.clone(), &mut tokens).await {
            Ok(client) => {
                let mut changes = client.subscribe();
                // The receiver starts out seen, which would hide a refresh
                // during connect from an app that saves tokens on change.
                changes.mark_changed();
                let notify = tokio::spawn(async move {
                    while changes.changed().await.is_ok() {
                        listener.changed();
                    }
                });
                ConnectOutcome::Connected {
                    client: Arc::new(Client {
                        session: Mutex::new(Session::Open(Arc::new(client))),
                        notify,
                    }),
                }
            }
            Err(error) => ConnectOutcome::Failed {
                error: error.into(),
                tokens,
            },
        }
    }
}

/// Hears that the client's state, status, or tokens changed. Changes that land
/// before Swift reads again coalesce into one call. Calls come from a
/// background thread, so hop to the main actor before touching the UI, and
/// return quickly: the call shares threads with the connection.
///
/// Rust holds the listener until the client closes or drops, so the listener
/// must not hold the `Client` strongly; that cycle would keep it connected
/// forever. Hold it weakly, or call `Client::close`.
#[uniffi::export(callback_interface)]
pub trait ChangeListener: Send + Sync {
    fn changed(&self);
}

#[derive(uniffi::Enum)]
pub enum ConnectOutcome {
    Connected {
        client: Arc<Client>,
    },
    /// `tokens` are the ones to save: they may have been refreshed before the
    /// failure.
    Failed {
        error: RipcordError,
        tokens: Tokens,
    },
}

/// A signed-in session that keeps itself connected and its state current.
/// Closing or dropping it closes the connection and stops the listener.
#[derive(uniffi::Object)]
pub struct Client {
    session: Mutex<Session>,
    notify: JoinHandle<()>,
}

/// The core client while open, and what it last held once closed. Requests
/// hold their own reference, so one in flight finishes before the socket
/// closes.
enum Session {
    Open(Arc<ripcord_client::Client>),
    Closed { state: Arc<State>, tokens: Tokens },
}

impl Client {
    fn session(&self) -> MutexGuard<'_, Session> {
        self.session.lock().expect("session lock")
    }

    fn snapshot(&self) -> Arc<State> {
        match &*self.session() {
            Session::Open(client) => client.state(),
            Session::Closed { state, .. } => state.clone(),
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.notify.abort();
    }
}

#[uniffi::export]
impl Client {
    /// Closes the connection and stops the listener. The client keeps its
    /// last state and tokens, and its status becomes `Stopped` with code 1000.
    pub fn close(&self) {
        self.notify.abort();
        let mut session = self.session();
        if let Session::Open(client) = &*session {
            // Replacing the core client drops it, which closes the socket.
            *session = Session::Closed {
                state: client.state(),
                tokens: client.tokens(),
            };
        }
    }

    /// A snapshot of the current state. Read it again after each change.
    pub fn state(&self) -> ClientState {
        let state = self.snapshot();
        let mut categories: Vec<Category> = state.categories.values().cloned().collect();
        categories.sort_by_key(|c| (c.position, c.id));
        ClientState {
            server: state.server.clone(),
            me: state.me.clone(),
            roles: state.roles.values().cloned().collect(),
            members: state.members.values().cloned().collect(),
            categories,
            channels: state.visible_channels().into_iter().cloned().collect(),
            channel_permissions: state.channel_permissions.clone(),
        }
    }

    pub fn status(&self) -> ConnectionStatus {
        let status = match &*self.session() {
            Session::Open(client) => client.status(),
            Session::Closed { .. } => {
                return ConnectionStatus::Stopped {
                    code: 1000,
                    reason: "closed".into(),
                };
            }
        };
        match status {
            ripcord_client::Status::Connected => ConnectionStatus::Connected,
            ripcord_client::Status::Reconnecting => ConnectionStatus::Reconnecting,
            ripcord_client::Status::Stopped(info) => ConnectionStatus::Stopped {
                code: info.code,
                reason: info.reason,
            },
        }
    }

    /// The current tokens. Refresh tokens work once, so save these after each
    /// change if the app persists the session.
    pub fn tokens(&self) -> Tokens {
        match &*self.session() {
            Session::Open(client) => client.tokens(),
            Session::Closed { tokens, .. } => tokens.clone(),
        }
    }

    pub fn is_owner(&self) -> bool {
        self.snapshot().is_owner()
    }

    /// A server-wide permission of the signed-in user.
    pub fn has_permission(&self, permission: Permission) -> bool {
        self.snapshot().has_permission(permission)
    }

    /// Whether the signed-in user has `permission` in a channel they can see,
    /// as the server checks it: the global permission, plus the matching
    /// channel permission in a private channel.
    pub fn has_channel_permission(&self, channel_id: i64, permission: Permission) -> bool {
        self.snapshot()
            .has_channel_permission(channel_id, permission)
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl Client {
    /// Changes the signed-in user's password, the only request allowed while
    /// `me.must_change_password` is set. The server renews the tokens; the
    /// client adopts them and the listener hears, so save `tokens()` then as
    /// after any change. After a forced change the client reconnects, and
    /// the next state is the full one.
    pub async fn change_password(&self, current: String, new: String) -> Result<(), RipcordError> {
        let client = match &*self.session() {
            Session::Open(client) => client.clone(),
            Session::Closed { .. } => {
                return Err(RipcordError::Closed {
                    code: Some(1000),
                    reason: "closed".into(),
                });
            }
        };
        let tokens = client
            .request::<ChangePassword>(ChangePasswordParams {
                current_password: current,
                new_password: new,
            })
            .await?;
        client.set_tokens(tokens);
        Ok(())
    }
}

/// What the client knows about the server.
#[derive(uniffi::Record)]
pub struct ClientState {
    pub server: ServerInfo,
    pub me: Me,
    /// By id.
    pub roles: Vec<Role>,
    /// Every user, including the signed-in one, with presence, by id.
    pub members: Vec<Member>,
    /// By position.
    pub categories: Vec<Category>,
    /// The channels the signed-in user can see, by position.
    pub channels: Vec<Channel>,
    /// The signed-in user's permissions in each private channel in
    /// `channels`. Public channels grant every channel permission.
    pub channel_permissions: Vec<ChannelAccess>,
}

/// Where the client's connection stands.
#[derive(Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ConnectionStatus {
    Connected,
    /// The connection dropped and the client is retrying. The state shows what
    /// it held before until it reconnects.
    Reconnecting,
    /// The client gave up: kicked (4000), banned (4001, `reason` holds the ban
    /// reason), or signed out because the refresh token was refused (4003);
    /// sign in again. Code 1000 means the app called `Client::close`.
    Stopped {
        code: u16,
        reason: String,
    },
}

// Protocol types, exposed with the fields `ripcord-protocol` defines.

#[uniffi::remote(Record)]
pub struct ServerInfo {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub version: String,
    pub has_password: bool,
    pub allow_new_users: bool,
    pub logo: Option<FileRef>,
}

#[uniffi::remote(Record)]
pub struct Me {
    pub id: i64,
    pub identity: String,
    pub must_change_password: bool,
    pub totp_enabled: bool,
}

#[uniffi::remote(Record)]
pub struct Member {
    pub id: i64,
    pub name: String,
    pub bio: Option<String>,
    pub banner_color: Option<String>,
    pub role_ids: Vec<i64>,
    pub banned: bool,
    pub status: PresenceStatus,
    pub created_at: i64,
    pub avatar: Option<FileRef>,
    pub banner: Option<FileRef>,
}

#[uniffi::remote(Record)]
pub struct FileRef {
    pub id: i64,
    pub name: String,
    pub original_name: String,
    pub mime_type: String,
    pub size: i64,
    pub access_token: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum PresenceStatus {
    Online,
    Away,
    Idle,
    Offline,
    Unknown,
}

#[uniffi::remote(Record)]
pub struct Role {
    pub id: i64,
    pub name: String,
    pub color: String,
    pub is_default: bool,
    pub is_persistent: bool,
    pub permissions: Vec<Permission>,
}

#[uniffi::remote(Enum)]
pub enum Permission {
    SendMessages,
    ReactToMessages,
    UploadFiles,
    JoinVoiceChannels,
    ShareScreen,
    EnableWebcam,
    ManageChannels,
    ManageChannelPermissions,
    ManageCategories,
    ManageRoles,
    ManageEmojis,
    ManageSettings,
    ManageUsers,
    ManageMessages,
    ManageStorage,
    ManageInvites,
    ManageUpdates,
    ManagePlugins,
    ExecutePluginCommands,
    Unknown,
}

#[uniffi::remote(Record)]
pub struct Category {
    pub id: i64,
    pub name: String,
    pub position: i64,
}

#[uniffi::remote(Record)]
pub struct Channel {
    pub id: i64,
    pub kind: ChannelKind,
    pub name: String,
    pub topic: Option<String>,
    pub private: bool,
    pub position: i64,
    pub category_id: Option<i64>,
    pub voice_bitrate: i64,
    pub voice_dtx: bool,
}

#[uniffi::remote(Enum)]
pub enum ChannelKind {
    Text,
    Voice,
    Unknown,
}

#[uniffi::remote(Record)]
pub struct ChannelAccess {
    pub channel_id: i64,
    pub permissions: Vec<ChannelPermission>,
}

#[uniffi::remote(Enum)]
pub enum ChannelPermission {
    ViewChannel,
    SendMessages,
    Join,
    Speak,
    ShareScreen,
    Webcam,
    Unknown,
}

#[uniffi::remote(Record)]
pub struct Tokens {
    pub token: String,
    pub refresh_token: String,
}

#[uniffi::remote(Enum)]
pub enum ErrorCode {
    BadRequest,
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    RateLimited,
    UnknownMethod,
    Internal,
    Unknown,
}

#[uniffi::remote(Record)]
pub struct LoginRequest {
    pub identity: String,
    pub password: String,
    #[uniffi(default)]
    pub invite: Option<String>,
    #[uniffi(default)]
    pub server_password: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum LoginResponse {
    Ok(Tokens),
    TwoFactorRequired { challenge_token: String },
}

#[uniffi::remote(Record)]
pub struct Verify2faRequest {
    pub challenge_token: String,
    pub code: String,
    #[uniffi(default)]
    pub is_recovery_code: bool,
}
