//! The Ripcord client core.
//!
//! [`Auth`] covers the HTTP endpoints (login, 2FA, refresh, logout) and opens
//! connections. [`Auth::connect`] returns a [`Connection`] for typed requests,
//! the `ready` snapshot, and [`Events`], the connection's ordered event
//! stream.
//!
//! ```no_run
//! # async fn demo() -> Result<(), ripcord_client::Error> {
//! use ripcord_client::{Auth, protocol::{http::{LoginRequest, LoginResponse}, methods::TotpStatus, Empty}};
//!
//! let auth = Auth::new("http://127.0.0.1:4991");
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
mod connection;

pub use auth::Auth;
pub use connection::{CloseInfo, Connection, Events};
pub use ripcord_protocol as protocol;
use ripcord_protocol::{ErrorBody, ErrorCode};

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
