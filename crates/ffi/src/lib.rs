//! UniFFI bindings of `ripcord-client` for iOS and Android.
//!
//! The app signs in with [`Auth`], then calls [`Auth::connect`] with the tokens
//! and a [`ChangeListener`]. The [`Client`] it returns stays connected; the app
//! reads [`Client::state`] and [`Client::status`] again whenever the listener
//! fires. Message history is not part of the state: the app loads it with
//! [`Client::list_messages`] and applies the [`MessageEvent`]s the listener
//! hears. Each request is its own typed method; there is no generic request.
//! Voice seats are part of the state (`ClientState::voice`); the media goes
//! through the platform's LiveKit SDK with the token [`Client::voice_join`]
//! returns. Attachments go up over HTTP with [`Client::upload`], and the
//! temporary files it returns ride along with [`Client::send_message`].
//! Protocol types cross as records and enums with the same fields, and every
//! failure is a [`RipcordError`].
//!
//! `ios/build-xcframework.sh` builds this crate as a static library and
//! generates the Swift bindings. `android/build-native.sh` builds a shared
//! library and generates the Kotlin bindings.

#[cfg(target_os = "android")]
mod android;
mod diagnostics;
mod files;

pub use diagnostics::{VoiceOperation, VoiceStep, VoiceTrace};

use std::sync::{Arc, Mutex, MutexGuard};

use ripcord_client::protocol::{
    Category, Channel, ChannelAccess, ChannelKind, ChannelPermission, DirectSummary, Emoji, Empty,
    ErrorCode, Event, FileRef, LinkPreview, Me, Member, Message, MessagePage, Method, Permission,
    PresenceStatus, Reaction, ReadState, Role, ServerInfo, TempFile, Tokens, UnreadPreview,
    VoiceMember, VoiceSource, VoiceState,
    http::{LoginMode, LoginRequest, LoginResponse, Verify2faRequest},
    methods::{
        ChangePassword, ChangePasswordParams, CreateGroup, CreateGroupParams, DeleteMessage,
        DeleteTempFile, EditMessage, EditMessageParams, GetPushSettings, GetVoiceAlerts,
        LeaveGroup, LeaveGroupParams, ListMessages, ListMessagesParams, MarkChannelRead,
        MarkDirectRead, MarkDirectReadParams, MarkReadParams, MessageIdParams, OwnerResetParams,
        PasswordAndCodeParams, PasswordParams, PushPreferences, PushRegistration, PushSettings,
        RemovePreview, RemoveReaction, RenameGroup, RenameGroupParams, ResetPasswordParams,
        ResetUserPassword, ResetUserTotp, SendDirect, SendDirectParams, SendMessage,
        SendMessageParams, SetDirectBlock, SetDirectBlockParams, SetPushSettings,
        SetPushSettingsParams, SetVoiceAlerts, SetVoiceAlertsParams, SignOutEverywhere,
        SignalTyping, TempFileIdParams, TextAlertMode, TextAlertOverride, ToggleReaction,
        ToggleReactionParams, TotpConfirm, TotpConfirmParams, TotpDisable,
        TotpRegenerateRecoveryCodes, TotpSetup, TotpSetupOutput, TypingParams, VoiceAlertDevice,
        VoiceAlertRegistration, VoiceAlertSettings,
    },
    voice::{
        VoiceJoin, VoiceJoinOutput, VoiceJoinParams, VoiceLeave, VoiceRestoreOrJoin,
        VoiceUpdateState, VoiceUpdateStateParams, VoiceWatch, VoiceWatchParams,
    },
};
use ripcord_client::{Sound, State};
use tokio::{sync::broadcast::error::RecvError, task::JoinHandle};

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

#[uniffi::export]
pub fn server_origin(address: String) -> Option<String> {
    ripcord_client::server_origin(&address)
}

#[uniffi::export]
pub fn signal_origin(address: String) -> Option<String> {
    ripcord_client::signal_origin(&address)
}

#[uniffi::export]
pub fn trust_notice() -> String {
    ripcord_client::TRUST_NOTICE.to_owned()
}

#[uniffi::export]
pub fn suggested_display_name(identity: String) -> String {
    ripcord_client::protocol::http::suggested_display_name(identity.trim()).to_owned()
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
    /// and message event until the client closes or drops.
    pub async fn connect(
        &self,
        tokens: Tokens,
        listener: Box<dyn ChangeListener>,
    ) -> ConnectOutcome {
        let mut tokens = tokens;
        match ripcord_client::Client::connect(self.0.clone(), &mut tokens).await {
            Ok(client) => {
                let listener: Arc<dyn ChangeListener> = listener.into();
                let mut changes = client.subscribe();
                // The receiver starts out seen, which would hide a refresh
                // during connect from an app that saves tokens on change.
                changes.mark_changed();
                let notify = tokio::spawn({
                    let listener = listener.clone();
                    async move {
                        while changes.changed().await.is_ok() {
                            listener.changed();
                        }
                    }
                });
                let mut events = client.events();
                let messages = tokio::spawn(async move {
                    loop {
                        let event = match events.recv().await {
                            Ok(Event::MessageCreated(message)) => MessageEvent::Created { message },
                            Ok(Event::MessageUpdated(message)) => MessageEvent::Updated { message },
                            Ok(Event::MessageDeleted(deleted)) => MessageEvent::Deleted {
                                id: deleted.id,
                                channel_id: deleted.channel_id,
                            },
                            Ok(Event::MessageTyping(typing)) => MessageEvent::Typing {
                                channel_id: typing.channel_id,
                                user_id: typing.user_id,
                            },
                            Ok(Event::DirectHistoryChanged(changed)) => {
                                MessageEvent::HistoryInvalidated {
                                    channel_id: changed.channel_id,
                                }
                            }
                            Ok(Event::ChannelFileAccess(changed)) => {
                                MessageEvent::HistoryInvalidated {
                                    channel_id: changed.channel_id,
                                }
                            }
                            Ok(_) => continue,
                            Err(RecvError::Lagged(_)) => MessageEvent::Lagged,
                            Err(RecvError::Closed) => break,
                        };
                        listener.message(event);
                    }
                });
                ConnectOutcome::Connected {
                    client: Arc::new(Client {
                        base_url: self.0.base_url().to_string(),
                        session: Mutex::new(Session::Open(Arc::new(client))),
                        tasks: [notify, messages],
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

/// Hears that the client's state, status, or tokens changed, and every
/// message event. Changes that land before Swift reads again coalesce into one
/// `changed` call; message events arrive one by one, in order. Calls come from
/// background threads, so hop to the main actor before touching the UI, and
/// return quickly: the calls share threads with the connection. `changed` and
/// `message` come from different threads, so they are not ordered against
/// each other.
///
/// Rust holds the listener until the client closes or drops, so the listener
/// must not hold the `Client` strongly; that cycle would keep it connected
/// forever. Hold it weakly, or call `Client::close`.
#[uniffi::export(callback_interface)]
pub trait ChangeListener: Send + Sync {
    fn changed(&self);
    fn message(&self, event: MessageEvent);
}

/// A change to message history, which the client does not keep, or news
/// about a channel's messages. The server does not replay events, so reload
/// the history you hold after `Lagged`, and when `Client::generation`
/// changes.
#[derive(Debug, uniffi::Enum)]
pub enum MessageEvent {
    Created {
        message: Message,
    },
    /// The content was edited, or reactions or attachments changed.
    Updated {
        message: Message,
    },
    Deleted {
        id: i64,
        channel_id: i64,
    },
    /// A member is typing, the signed-in user included. Show it for a few
    /// seconds unless another arrives; their next message ends it.
    Typing {
        channel_id: i64,
        user_id: i64,
    },
    /// Account deletion or attachment token rotation invalidated loaded pages.
    HistoryInvalidated {
        channel_id: i64,
    },
    /// The app read events too slowly and missed some.
    Lagged,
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
    /// The server's HTTP origin, for uploads.
    base_url: String,
    session: Mutex<Session>,
    /// Forward changes and message events to the listener.
    tasks: [JoinHandle<()>; 2],
}

/// The core client while open, and what it last held once closed. Requests
/// hold their own reference, so one in flight finishes before the socket
/// closes.
enum Session {
    Open(Arc<ripcord_client::Client>),
    Closed {
        state: Arc<State>,
        tokens: Tokens,
        generation: u64,
    },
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

    fn stop_tasks(&self) {
        for task in &self.tasks {
            task.abort();
        }
    }

    /// The core client, unless closed.
    fn open(&self) -> Result<Arc<ripcord_client::Client>, RipcordError> {
        match &*self.session() {
            Session::Open(client) => Ok(client.clone()),
            Session::Closed { .. } => Err(RipcordError::Closed {
                code: Some(1000),
                reason: "closed".into(),
            }),
        }
    }

    /// Sends a request on the open connection.
    async fn request<M: Method>(&self, params: M::Params) -> Result<M::Output, RipcordError> {
        Ok(self.open()?.request::<M>(params).await?)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stop_tasks();
    }
}

#[uniffi::export]
impl Client {
    /// Closes the connection and stops the listener. The client keeps its
    /// last state and tokens, and its status becomes `Stopped` with code 1000.
    pub fn close(&self) {
        self.stop_tasks();
        let mut session = self.session();
        if let Session::Open(client) = &*session {
            client.stop_diagnostics();
            // Replacing the core client drops it, which closes the socket.
            *session = Session::Closed {
                state: client.state(),
                tokens: client.tokens(),
                generation: client.generation(),
            };
        }
    }

    pub fn take_sounds(&self, channel: Option<i64>) -> Vec<Sound> {
        self.open()
            .map(|c| c.take_sounds(channel))
            .unwrap_or_default()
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
            supports_directs: state.supports_directs,
            directs: state.visible_directs().into_iter().cloned().collect(),
            blocked_user_ids: state.blocked_user_ids.iter().copied().collect(),
            channel_permissions: state.channel_permissions.clone(),
            emojis: state.emojis.values().cloned().collect(),
            read_states: state.read_states.values().cloned().collect(),
            voice: state.voice.values().copied().collect(),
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

    /// Starts at 1 and goes up by one each time a reconnect replaces the
    /// state with a fresh one. Change notifications coalesce, so a
    /// reconnect can pass without Swift seeing `Reconnecting`; compare this
    /// instead to know when to reload what it keeps outside the state, such
    /// as the open channel's history.
    pub fn generation(&self) -> u64 {
        match &*self.session() {
            Session::Open(client) => client.generation(),
            Session::Closed { generation, .. } => *generation,
        }
    }

    /// For tests: swaps the access token for one the server refuses, as
    /// after it expires, so the next upload or reconnect refreshes the
    /// tokens. The app calls it only in DEBUG builds; it grants nothing an
    /// expired token would not.
    pub fn expire_access_token_for_testing(&self) {
        if let Session::Open(client) = &*self.session() {
            client.set_tokens(Tokens {
                token: "expired-for-testing".into(),
                ..client.tokens()
            });
        }
    }

    pub fn is_owner(&self) -> bool {
        self.snapshot().is_owner()
    }

    /// A server-wide permission of the signed-in user.
    pub fn has_permission(&self, permission: Permission) -> bool {
        self.snapshot().has_permission(permission)
    }

    pub fn can_send_direct(&self, peer_id: i64) -> bool {
        self.snapshot().can_send_direct(peer_id)
    }

    pub fn can_retract_pair_reaction(&self, channel_id: i64) -> bool {
        self.snapshot().can_retract_pair_reaction(channel_id)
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
        self.open()?
            .request_renewing::<ChangePassword>(ChangePasswordParams {
                current_password: current,
                new_password: new,
            })
            .await?;
        Ok(())
    }

    pub async fn sign_out_everywhere(&self) -> Result<(), RipcordError> {
        self.request::<SignOutEverywhere>(Empty {}).await?;
        Ok(())
    }

    pub async fn reset_user_password(
        &self,
        user_id: i64,
        owner_password: String,
        owner_code: String,
        new_password: String,
    ) -> Result<(), RipcordError> {
        self.request::<ResetUserPassword>(ResetPasswordParams {
            target: OwnerResetParams {
                user_id,
                owner_password,
                owner_code,
            },
            new_password,
        })
        .await?;
        Ok(())
    }

    pub async fn reset_user_totp(
        &self,
        user_id: i64,
        owner_password: String,
        owner_code: String,
    ) -> Result<(), RipcordError> {
        self.request::<ResetUserTotp>(OwnerResetParams {
            user_id,
            owner_password,
            owner_code,
        })
        .await?;
        Ok(())
    }

    pub async fn setup_totp(&self, password: String) -> Result<TotpSetupOutput, RipcordError> {
        self.request::<TotpSetup>(PasswordParams { password }).await
    }

    pub async fn confirm_totp(
        &self,
        setup_token: String,
        code: String,
    ) -> Result<(), RipcordError> {
        self.open()?
            .request_renewing::<TotpConfirm>(TotpConfirmParams { setup_token, code })
            .await?;
        Ok(())
    }

    pub async fn regenerate_recovery_codes(
        &self,
        password: String,
        code: String,
    ) -> Result<Vec<String>, RipcordError> {
        Ok(self
            .request::<TotpRegenerateRecoveryCodes>(PasswordAndCodeParams { password, code })
            .await?
            .recovery_codes)
    }

    pub async fn disable_totp(&self, password: String, code: String) -> Result<(), RipcordError> {
        self.open()?
            .request_renewing::<TotpDisable>(PasswordAndCodeParams { password, code })
            .await?;
        Ok(())
    }

    /// A page of a channel's history, newest first. Pass the previous page's
    /// `next_cursor` as `before` for the next, older page. `limit` is 1 to
    /// 100, by default 100.
    pub async fn list_messages(
        &self,
        channel_id: i64,
        before: Option<String>,
        limit: Option<u32>,
    ) -> Result<MessagePage, RipcordError> {
        self.request::<ListMessages>(ListMessagesParams {
            channel_id,
            before,
            limit,
        })
        .await
    }

    /// Sends Markdown `content` to a text channel, with `files` (the ids of
    /// [`Client::upload`]'s temporary files) as attachments. `content` may be
    /// empty when `files` is not. Needs `SendMessages` in the channel
    /// (`has_channel_permission`). The `Created` event follows.
    pub async fn send_message(
        &self,
        channel_id: i64,
        content: String,
        files: Vec<String>,
    ) -> Result<Message, RipcordError> {
        self.request::<SendMessage>(SendMessageParams {
            channel_id,
            content,
            files,
        })
        .await
    }

    /// First send to a peer. Subsequent sends use `send_message` with no files.
    pub async fn send_direct(
        &self,
        peer_id: i64,
        content: String,
    ) -> Result<Message, RipcordError> {
        self.request::<SendDirect>(SendDirectParams {
            peer_id,
            content,
            files: Vec::new(),
        })
        .await
    }

    pub async fn set_direct_block(&self, user_id: i64, blocked: bool) -> Result<(), RipcordError> {
        self.request::<SetDirectBlock>(SetDirectBlockParams { user_id, blocked })
            .await?;
        Ok(())
    }

    pub async fn create_group(
        &self,
        user_ids: Vec<i64>,
        name: Option<String>,
    ) -> Result<DirectSummary, RipcordError> {
        self.request::<CreateGroup>(CreateGroupParams { user_ids, name })
            .await
    }

    pub async fn rename_group(
        &self,
        channel_id: i64,
        name: Option<String>,
    ) -> Result<DirectSummary, RipcordError> {
        self.request::<RenameGroup>(RenameGroupParams { channel_id, name })
            .await
    }

    pub async fn leave_group(&self, channel_id: i64) -> Result<(), RipcordError> {
        self.request::<LeaveGroup>(LeaveGroupParams { channel_id })
            .await?;
        Ok(())
    }

    /// Only advance a DM through a message the user actually saw.
    pub async fn mark_direct_read(
        &self,
        channel_id: i64,
        message_id: i64,
    ) -> Result<ReadState, RipcordError> {
        self.request::<MarkDirectRead>(MarkDirectReadParams {
            channel_id,
            message_id,
        })
        .await
    }

    /// Adds the signed-in user's reaction, or removes it if present.
    /// `emoji` is a Unicode emoji or `<:name:emojiId>` for a custom one.
    /// Needs `ReactToMessages` in the channel. The `Updated` event follows.
    pub async fn toggle_reaction(
        &self,
        message_id: i64,
        emoji: String,
    ) -> Result<Message, RipcordError> {
        self.request::<ToggleReaction>(ToggleReactionParams { message_id, emoji })
            .await
    }

    /// Withdraws the caller's reaction without toggling it back on if stale.
    pub async fn remove_reaction(
        &self,
        message_id: i64,
        emoji: String,
    ) -> Result<Message, RipcordError> {
        self.request::<RemoveReaction>(ToggleReactionParams { message_id, emoji })
            .await
    }

    /// Tells the channel the user is typing. Send it again about every 3
    /// seconds while they keep typing.
    pub async fn signal_typing(&self, channel_id: i64) -> Result<(), RipcordError> {
        self.request::<SignalTyping>(TypingParams { channel_id })
            .await?;
        Ok(())
    }

    /// Uploads a file over HTTP as a temporary file, which the server
    /// deletes unless a message uses it within 5 minutes. Needs
    /// `UploadFiles`. When the server refuses the access token, which
    /// lasts 24 hours, this refreshes the tokens once and retries; save
    /// the tokens when the listener hears, as after any change.
    pub async fn upload(
        &self,
        file_name: String,
        bytes: Vec<u8>,
    ) -> Result<TempFile, RipcordError> {
        Ok(self.open()?.upload(&file_name, bytes).await?)
    }

    /// Deletes one of the signed-in user's temporary uploads, such as one
    /// removed from the composer.
    pub async fn delete_temp_file(&self, file_id: String) -> Result<(), RipcordError> {
        self.request::<DeleteTempFile>(TempFileIdParams { file_id })
            .await?;
        Ok(())
    }

    /// Replaces the content of the caller's own message. The `Updated` event
    /// follows.
    pub async fn edit_message(
        &self,
        message_id: i64,
        content: String,
    ) -> Result<Message, RipcordError> {
        self.request::<EditMessage>(EditMessageParams {
            message_id,
            content,
        })
        .await
    }

    /// Deletes the caller's own message, or anyone's with `ManageMessages`.
    /// The `Deleted` event follows.
    pub async fn delete_message(&self, message_id: i64) -> Result<(), RipcordError> {
        self.request::<DeleteMessage>(MessageIdParams { message_id })
            .await?;
        Ok(())
    }

    /// Removes the link preview from the caller's own message, or anyone's
    /// with `ManageMessages`. The `Updated` event follows.
    pub async fn remove_preview(&self, message_id: i64) -> Result<(), RipcordError> {
        self.request::<RemovePreview>(MessageIdParams { message_id })
            .await?;
        Ok(())
    }

    /// Marks a channel read up to its newest message. The state's read
    /// states update when the server confirms it to every connection.
    pub async fn mark_read(&self, channel_id: i64) -> Result<ReadState, RipcordError> {
        self.request::<MarkChannelRead>(MarkReadParams { channel_id })
            .await
    }

    pub async fn push_settings(&self, device_id: String) -> Result<PushSettings, RipcordError> {
        self.request::<GetPushSettings>(VoiceAlertDevice { device_id })
            .await
    }

    pub async fn set_push_settings(
        &self,
        device_id: String,
        preferences: Option<PushPreferences>,
        device_token: String,
    ) -> Result<(), RipcordError> {
        let registration = preferences.map(|preferences| PushRegistration {
            preferences,
            device_token,
            refresh_token: self.tokens().refresh_token,
        });
        self.request::<SetPushSettings>(SetPushSettingsParams {
            device_id,
            registration,
        })
        .await?;
        Ok(())
    }

    pub async fn voice_alerts(
        &self,
        device_id: String,
    ) -> Result<VoiceAlertSettings, RipcordError> {
        self.request::<GetVoiceAlerts>(VoiceAlertDevice { device_id })
            .await
    }

    /// Read the current refresh token here, after the iOS permission prompt.
    /// Removing the registration does not need an APNs token.
    pub async fn set_voice_alerts(
        &self,
        device_id: String,
        channel_ids: Vec<i64>,
        device_token: String,
    ) -> Result<(), RipcordError> {
        let registration = (!channel_ids.is_empty()).then(|| VoiceAlertRegistration {
            channel_ids,
            device_token,
            refresh_token: self.tokens().refresh_token,
        });
        self.request::<SetVoiceAlerts>(SetVoiceAlertsParams {
            device_id,
            registration,
        })
        .await?;
        Ok(())
    }

    /// Takes a seat in a voice channel, leaving any other first. Needs
    /// `JoinVoiceChannels` and the channel's `Join`. Connect the LiveKit SDK
    /// to the server's own origin, with `ws` or `wss` in place of `http` or
    /// `https`, using the returned token. It may publish only the returned
    /// `sources`; without the microphone the user listens only, and the
    /// server keeps the mic muted. Joins are rate limited to 60 a minute.
    pub async fn voice_join(
        &self,
        channel_id: i64,
        mic_muted: bool,
        sound_muted: bool,
        trace: Option<Arc<VoiceTrace>>,
    ) -> Result<VoiceJoinOutput, RipcordError> {
        self.voice_request::<VoiceJoin>(
            VoiceJoinParams {
                channel_id,
                mic_muted,
                sound_muted,
            },
            trace,
        )
        .await
    }

    /// After a reconnect (`generation` changed) while in voice: takes back
    /// the seat the dropped connection held, or joins as `voice_join` does.
    /// LiveKit media keeps flowing meanwhile, so keep the LiveKit room
    /// unless it disconnected. Fails with `Conflict` when the seat is in
    /// another channel or held by another open connection, and with
    /// `Forbidden` for 60 s after a kick.
    pub async fn voice_restore_or_join(
        &self,
        channel_id: i64,
        mic_muted: bool,
        sound_muted: bool,
        trace: Option<Arc<VoiceTrace>>,
    ) -> Result<VoiceJoinOutput, RipcordError> {
        self.voice_request::<VoiceRestoreOrJoin>(
            VoiceJoinParams {
                channel_id,
                mic_muted,
                sound_muted,
            },
            trace,
        )
        .await
    }

    /// Leaves voice; the server removes the user from the LiveKit room.
    pub async fn voice_leave(&self) -> Result<(), RipcordError> {
        self.request::<VoiceLeave>(Empty {}).await?;
        Ok(())
    }

    pub async fn voice_watch(
        &self,
        publisher_id: Option<i64>,
        trace: Option<Arc<VoiceTrace>>,
    ) -> Result<(), RipcordError> {
        self.voice_request::<VoiceWatch>(
            VoiceWatchParams {
                publisher_id,
                source: VoiceSource::ScreenShare,
            },
            trace,
        )
        .await?;
        Ok(())
    }

    pub async fn voice_watch_camera(
        &self,
        publisher_id: i64,
        trace: Option<Arc<VoiceTrace>>,
    ) -> Result<(), RipcordError> {
        self.voice_request::<VoiceWatch>(
            VoiceWatchParams {
                publisher_id: Some(publisher_id),
                source: VoiceSource::Camera,
            },
            trace,
        )
        .await?;
        Ok(())
    }

    /// Reports mute and deafen. A `None` stays unchanged, and unmuting
    /// without the microphone source is ignored. Returns the resulting state.
    pub async fn voice_update_state(
        &self,
        mic_muted: Option<bool>,
        sound_muted: Option<bool>,
        trace: Option<Arc<VoiceTrace>>,
    ) -> Result<VoiceState, RipcordError> {
        self.voice_request::<VoiceUpdateState>(
            VoiceUpdateStateParams {
                mic_muted,
                sound_muted,
            },
            trace,
        )
        .await
    }
}

/// The URL path of a stored file, such as an avatar or a custom emoji image,
/// relative to the server's HTTP origin.
#[uniffi::export]
pub fn file_path(file: FileRef) -> String {
    file.path()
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
    /// False on servers that predate DMs, distinct from an empty inbox.
    pub supports_directs: bool,
    /// Membership-only conversations, most recent first.
    pub directs: Vec<DirectSummary>,
    pub blocked_user_ids: Vec<i64>,
    /// The signed-in user's permissions in each private channel in
    /// `channels`. Public channels grant every channel permission.
    pub channel_permissions: Vec<ChannelAccess>,
    /// The server's custom emoji, by id.
    pub emojis: Vec<Emoji>,
    /// The signed-in user's read state in channels with history, by channel
    /// id. A channel without an entry has nothing unread.
    pub read_states: Vec<ReadState>,
    /// The voice seats in `channels`, by user id. A user holds at most one;
    /// the signed-in user's is the one with `me.id`.
    pub voice: Vec<VoiceMember>,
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
    #[uniffi(default)]
    pub separate_registration: bool,
    #[uniffi(default)]
    pub registration_name: bool,
}

#[uniffi::remote(Record)]
pub struct Me {
    pub id: i64,
    pub identity: String,
    pub must_change_password: bool,
    pub totp_enabled: bool,
    #[uniffi(default = [])]
    pub reset_notices: Vec<String>,
}

#[uniffi::remote(Record)]
pub struct TotpSetupOutput {
    pub setup_token: String,
    pub secret: String,
    pub uri: String,
    pub recovery_codes: Vec<String>,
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

#[uniffi::remote(Record)]
pub struct Message {
    pub id: i64,
    pub channel_id: i64,
    pub user_id: i64,
    pub content: String,
    pub editable: bool,
    pub created_at: i64,
    pub updated_at: Option<i64>,
    pub files: Vec<FileRef>,
    pub reactions: Vec<Reaction>,
    pub preview: Option<LinkPreview>,
}

#[uniffi::remote(Record)]
pub struct LinkPreview {
    pub url: String,
    pub title: String,
    pub site_name: Option<String>,
    pub description: Option<String>,
    pub image: Option<String>,
    pub video: bool,
}

#[uniffi::remote(Record)]
pub struct Reaction {
    pub user_id: i64,
    pub emoji: String,
    pub created_at: i64,
}

#[uniffi::remote(Record)]
pub struct TempFile {
    pub id: String,
    pub original_name: String,
    pub size: i64,
    pub md5: String,
    pub extension: String,
}

#[uniffi::remote(Record)]
pub struct MessagePage {
    pub messages: Vec<Message>,
    pub next_cursor: Option<String>,
}

#[uniffi::remote(Record)]
pub struct Emoji {
    pub id: i64,
    pub name: String,
    pub file: FileRef,
    pub user_id: i64,
    pub created_at: i64,
}

#[uniffi::remote(Record)]
pub struct ReadState {
    pub channel_id: i64,
    pub last_read_message_id: Option<i64>,
    pub unread_count: i64,
    #[uniffi(default)]
    pub preview: Option<UnreadPreview>,
}

#[uniffi::remote(Record)]
pub struct UnreadPreview {
    pub message_id: i64,
    pub user_id: i64,
    pub content: String,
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

#[uniffi::remote(Record)]
pub struct DirectSummary {
    pub id: i64,
    pub kind: ChannelKind,
    pub name: Option<String>,
    pub member_ids: Vec<i64>,
    pub last_message_at: Option<i64>,
    pub created_at: i64,
}

#[uniffi::remote(Enum)]
pub enum ChannelKind {
    Text,
    Voice,
    Direct,
    GroupDirect,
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
pub struct VoiceState {
    pub mic_muted: bool,
    pub sound_muted: bool,
    pub webcam_enabled: bool,
    pub sharing_screen: bool,
}

#[uniffi::remote(Record)]
pub struct VoiceMember {
    pub channel_id: i64,
    pub user_id: i64,
    pub state: VoiceState,
}

#[uniffi::export]
pub fn sound_data(sound: Sound) -> Vec<u8> {
    sound.mp3().to_vec()
}

#[uniffi::remote(Enum)]
pub enum Sound {
    Message,
    Disconnect,
    Join,
    Leave,
    Mute,
    Unmute,
    Deafen,
    Undeafen,
    StreamStarted,
    StreamEnded,
    ViewerJoined,
    ViewerLeft,
}

#[uniffi::remote(Enum)]
pub enum VoiceSource {
    Microphone,
    Camera,
    ScreenShare,
    ScreenShareAudio,
    Unknown,
}

#[uniffi::remote(Record)]
pub struct VoiceAlertSettings {
    pub enabled: bool,
    pub eligible_channel_ids: Vec<i64>,
    pub channel_ids: Vec<i64>,
}

#[uniffi::remote(Enum)]
pub enum TextAlertMode {
    All,
    Mentions,
    Off,
}

#[uniffi::remote(Record)]
pub struct TextAlertOverride {
    pub channel_id: i64,
    pub mode: TextAlertMode,
}

#[uniffi::remote(Record)]
pub struct PushPreferences {
    pub direct_messages: bool,
    pub default_text: TextAlertMode,
    pub text_overrides: Vec<TextAlertOverride>,
    pub voice_channel_ids: Vec<i64>,
}

#[uniffi::remote(Record)]
pub struct PushSettings {
    pub enabled: bool,
    pub eligible_voice_channel_ids: Vec<i64>,
    pub eligible_text_channel_ids: Vec<i64>,
    pub preferences: Option<PushPreferences>,
}

#[uniffi::remote(Record)]
pub struct VoiceJoinOutput {
    pub channel_id: i64,
    pub token: String,
    pub identity: String,
    pub room: String,
    pub sources: Vec<VoiceSource>,
    pub members: Vec<VoiceMember>,
    pub restored: bool,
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
    #[uniffi(default)]
    pub mode: Option<LoginMode>,
    #[uniffi(default)]
    pub display_name: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum LoginMode {
    SignIn,
    Register,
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
