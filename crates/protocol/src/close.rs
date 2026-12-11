//! WebSocket close codes the server sends.
//!
//! 4000 to 4002 keep their v2.8 meanings. `ripcord-client` reconnects after
//! any code except [`KICKED`] and [`BANNED`], which it shows the user, and
//! refreshes its access token first after [`UNAUTHORIZED`].

/// A moderator kicked the user, or the user's credentials changed on another
/// connection (password change, 2FA enrolment). Reconnecting is allowed.
pub const KICKED: u16 = 4000;
/// The user is banned. The close reason holds the ban reason.
pub const BANNED: u16 = 4001;
/// The server is shutting down.
pub const SERVER_SHUTDOWN: u16 = 4002;
/// The access token is missing, invalid, expired, or revoked.
pub const UNAUTHORIZED: u16 = 4003;
/// The connection fell too far behind the event stream. Reconnect for a fresh
/// `ready` snapshot.
pub const TOO_SLOW: u16 = 4004;
