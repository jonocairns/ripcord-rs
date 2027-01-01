//! Wire types shared by the Ripcord server and clients.
//!
//! One WebSocket at `/ws` carries three frame kinds after the client's `auth`
//! frame: requests, responses, and events (see [`frame`]). HTTP keeps login,
//! 2FA, refresh, and logout (see [`http`]).
//!
//! Changes here must stay additive: new request methods go in [`methods`], new
//! events in [`Event`], and new snapshot sections in [`Ready`] as
//! `#[serde(default)]` fields, so older clients keep decoding newer servers.

mod access;
pub mod close;
pub mod diagnostics;
mod error;
mod event;
pub mod frame;
pub mod http;
mod messaging;
mod method;
pub mod methods;
mod model;
mod permission;
pub mod voice;

pub use access::{MemberGrants, can_use_channel};
pub use error::{ErrorBody, ErrorCode};
pub use event::{ChannelPermissionsUpdate, Deleted, Event, PresenceUpdate};
pub use messaging::{
    Emoji, FileAccessChanged, FileRef, LinkPreview, Message, MessageDeleted, MessagePage, Reaction,
    ReadState, StorageOverflowAction, StorageSettings, TempFile, Typing, UnreadPreview,
};
pub use method::{Empty, Method};
pub use model::{
    Category, Channel, ChannelAccess, ChannelKind, ChannelOverride, DirectSummary, Invite, Me,
    Member, PresenceStatus, Ready, Role, ServerInfo, Tokens,
};
pub use permission::{ChannelPermission, Permission};
pub use voice::{VoiceLeft, VoiceMember, VoiceSource, VoiceState};

/// The Owner role. Its members hold every permission and see every channel,
/// whatever rows `role_permissions` and the channel overrides have for it.
/// Only Owners can act on Owners. Ownership grants no access to DMs.
pub const OWNER_ROLE_ID: i64 = 1;

/// Bumped only for a change that older clients cannot decode.
pub const PROTOCOL_VERSION: u32 = 1;
