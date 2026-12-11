use serde::{Deserialize, Serialize};

use crate::Permission;

/// The starting snapshot sent as the `ready` event.
///
/// s0 fills the server, the caller, roles, members with presence, categories,
/// and the channels everyone can see (all of them for Owners). Later chunks
/// add emojis, voice states, and read states as new `#[serde(default)]`
/// fields, and s1 adds private channels the caller can see.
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
}

/// The caller's private account details.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Me {
    pub id: i64,
    pub identity: String,
    pub must_change_password: bool,
    pub totp_enabled: bool,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PresenceStatus {
    Online,
    Away,
    Offline,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChannelKind {
    Text,
    Voice,
    #[serde(other)]
    Unknown,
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
