//! The Ripcord client core.
//!
//! [`Auth`] covers the HTTP endpoints (login, 2FA, refresh, logout). Apps sign
//! in with it, then hand the tokens to [`Client::connect`], which stays
//! connected and keeps a [`State`] current for the UI to read:
//!
//! ```no_run
//! # async fn demo(auth: ripcord_client::Auth, mut tokens: ripcord_client::protocol::Tokens) -> Result<(), ripcord_client::Error> {
//! use ripcord_client::{Client, Status, protocol::Permission};
//!
//! let client = Client::connect(auth, &mut tokens).await?;
//! let mut changes = client.subscribe();
//! while changes.changed().await.is_ok() {
//!     let state = client.state();
//!     let writable = state
//!         .visible_channels()
//!         .into_iter()
//!         .filter(|c| state.has_channel_permission(c.id, Permission::SendMessages))
//!         .count();
//!     println!("{} on {}, {writable} writable channels", state.me.identity, state.server.name);
//!     if let Status::Stopped(close) = client.status() {
//!         println!("signed out: {}", close.reason);
//!         break;
//!     }
//! }
//! # Ok(()) }
//! ```
//!
//! Underneath, [`Auth::connect`] opens one connection: a [`Connection`] for
//! typed requests, the `ready` snapshot, and [`Events`], the connection's
//! ordered event stream.
//!
//! ```no_run
//! # async fn demo() -> Result<(), ripcord_client::Error> {
//! use ripcord_client::{Auth, protocol::{http::{LoginRequest, LoginResponse}, methods::TotpStatus, Empty}};
//!
//! let auth = Auth::new("https://chat.example.com");
//! let LoginResponse::Ok(tokens) = auth
//!     .login(&LoginRequest { identity: "alice".into(), password: "hunter22".into(), ..Default::default() })
//!     .await?
//! else { unreachable!("2FA is not enabled") };
//! let (conn, ready, mut events) = auth.connect(&tokens.token).await?;
//! println!("signed in to {} as {}", ready.server.name, ready.me.identity);
//! let status = conn.request::<TotpStatus>(Empty {}).await?;
//! while let Some(frame) = events.next().await {
//!     println!("#{} {:?}", frame.seq, frame.event);
//! }
//! println!("ended: {:?}", events.ended());
//! # Ok(()) }
//! ```

mod auth;
mod client;
mod connection;
pub mod diagnostics;
mod origin;
mod sound;
mod state;

pub use auth::Auth;
pub use client::{Client, Status};
pub use connection::{CloseInfo, Connection, Events};
pub use origin::{TRUST_NOTICE, server_origin, signal_origin};
pub use ripcord_protocol as protocol;
use ripcord_protocol::{ErrorBody, ErrorCode};
pub use sound::Sound;
pub use state::State;

/// LiveKit links ring and reqwest links AWS-LC. With both enabled, Rustls
/// panics on the first WSS handshake unless the process picks a provider.
pub fn init_tls() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The server refused the request, over HTTP or the WebSocket.
    #[error("{0}")]
    Api(ErrorBody),
    #[error("http: {0}")]
    Http(#[from] reqwest::Error),
    #[error("websocket: {0}")]
    WebSocket(#[from] tokio_tungstenite::tungstenite::Error),
    /// The connection closed. The close code is in `protocol::close`.
    #[error("connection closed: {0:?}")]
    Closed(Option<CloseInfo>),
    /// The server sent something this client cannot decode. The connection
    /// is closed, since skipping a frame could leave a gap in the events.
    #[error("protocol: {0}")]
    Protocol(String),
}

impl Error {
    /// The server's error code, for [`Error::Api`].
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Error::Api(body) => Some(body.code),
            _ => None,
        }
    }
}
