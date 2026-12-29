use serde::{Deserialize, Serialize};

use crate::{ChannelPermission, Emoji, FileRef, Permission, ReadState, VoiceMember};

/// The starting snapshot sent as the `ready` event.
///
/// It holds the server, the caller, roles, members with presence, categories,
/// and the channels the caller can see: every public channel, plus the
/// private channels a role or user override opens to them (all of them for
/// Owners), custom emoji, read states, and the voice seats in those
/// channels. New sections are `#[serde(default)]` fields.
///
/// While `me.must_change_password` is set, every list is empty and only
/// `auth.changePassword` is allowed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ready {
    pub protocol_version: u32,
    pub server: ServerInfo,
    pub me: Me,
    #[serde(default)]
    pub roles: Vec<Role>,
    /// Every user, including the caller.
    #[serde(default)]
    pub members: Vec<Member>,
    #[serde(default)]
    pub categories: Vec<Category>,
    #[serde(default)]
    pub channels: Vec<Channel>,
    /// Only the caller's conversations, never included in `channels`.
    /// Absent on servers without DMs; an empty list means an empty inbox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directs: Option<Vec<DirectSummary>>,
    /// Only the caller's outgoing DM blocks, never who blocked them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_user_ids: Vec<i64>,
    /// The caller's permissions in each private channel in `channels`.
    /// Public channels grant every channel permission, so they are left out.
    #[serde(default)]
    pub channel_permissions: Vec<ChannelAccess>,
    /// The server's custom emoji.
    #[serde(default)]
    pub emojis: Vec<Emoji>,
    /// The caller's read state in `channels` and `directs`.
    #[serde(default)]
    pub read_states: Vec<ReadState>,
    /// Everyone in the voice channels in `channels`.
    #[serde(default)]
    pub voice: Vec<VoiceMember>,
}

/// Public server details, also served by `GET /info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub version: String,
    /// Login needs the join password (`serverPassword`).
    pub has_password: bool,
    /// Unknown identities register at login without an invite.
    pub allow_new_users: bool,
    #[serde(default)]
    pub logo: Option<FileRef>,
    /// Login takes `LoginRequest::mode`. Older servers leave it unset and
    /// register unknown identities at any login.
    #[serde(default)]
    pub separate_registration: bool,
    /// Create account accepts a public display name.
    #[serde(default)]
    pub registration_name: bool,
}

/// The caller's private account details.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Me {
    pub id: i64,
    pub identity: String,
    pub must_change_password: bool,
    pub totp_enabled: bool,
    /// The last Owner reset of each kind, visible only to this account.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reset_notices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub bio: Option<String>,
    #[serde(default)]
    pub banner_color: Option<String>,
    pub role_ids: Vec<i64>,
    pub banned: bool,
    pub status: PresenceStatus,
    pub created_at: i64,
    #[serde(default)]
    pub avatar: Option<FileRef>,
    #[serde(default)]
    pub banner: Option<FileRef>,
}

/// `Away` is the user's own choice and survives reconnects. `Idle` means
/// every open connection reported inactivity (`users.setStatus` with `auto`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PresenceStatus {
    Online,
    Away,
    Idle,
    Offline,
    /// A status this client version does not know.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Role {
    pub id: i64,
    pub name: String,
    pub color: String,
    /// New users get this role.
    pub is_default: bool,
    /// The role cannot be deleted.
    pub is_persistent: bool,
    pub permissions: Vec<Permission>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Category {
    pub id: i64,
    pub name: String,
    pub position: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
    pub id: i64,
    pub kind: ChannelKind,
    pub name: String,
    #[serde(default)]
    pub topic: Option<String>,
    pub private: bool,
    pub position: i64,
    #[serde(default)]
    pub category_id: Option<i64>,
    /// Voice channels' Opus bitrate: 64000, 96000, or 128000.
    #[serde(default = "default_voice_bitrate")]
    pub voice_bitrate: i64,
    /// Opus discontinuous transmission for voice channels.
    #[serde(default)]
    pub voice_dtx: bool,
}

fn default_voice_bitrate() -> i64 {
    96_000
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChannelKind {
    Text,
    Voice,
    Direct,
    GroupDirect,
    #[serde(other)]
    Unknown,
}

impl ChannelKind {
    pub fn is_direct(self) -> bool {
        matches!(self, Self::Direct | Self::GroupDirect)
    }
}

/// A membership-only chat, separate from channel administration and voice.
/// Conversation and DM message ids are negative and increase with creation
/// order. Use `None`, not a sentinel id, for an unset read cursor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectSummary {
    pub id: i64,
    /// `Direct` or `GroupDirect`. A shrinking group stays a group.
    pub kind: ChannelKind,
    /// Optional group name. One-to-one chats use the peer's profile.
    #[serde(default)]
    pub name: Option<String>,
    /// Current participants, including the caller.
    pub member_ids: Vec<i64>,
    /// Epoch milliseconds, absent for an empty conversation.
    #[serde(default)]
    pub last_message_at: Option<i64>,
    pub created_at: i64,
}

/// The channel permissions a user holds in one channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelAccess {
    pub channel_id: i64,
    pub permissions: Vec<ChannelPermission>,
}

/// One role's or one user's override on a channel: the channel permissions
/// it allows. It denies the rest. Exactly one of `role_id` and `user_id` is
/// set.
///
/// On private channels a user override decides each permission for that
/// user; otherwise any of their roles' overrides allowing it grants it.
/// Public channels ignore overrides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<i64>,
    pub permissions: Vec<ChannelPermission>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Invite {
    pub id: i64,
    pub code: String,
    pub creator_id: i64,
    #[serde(default)]
    pub max_uses: Option<i64>,
    pub uses: i64,
    #[serde(default)]
    pub expires_at: Option<i64>,
    pub created_at: i64,
}

/// A fresh access token (HS256 JWT, one day) and refresh token (opaque, 30
/// days, single use).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tokens {
    pub token: String,
    pub refresh_token: String,
}
