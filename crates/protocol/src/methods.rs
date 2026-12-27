//! Request methods, one type per wire name. Later chunks add theirs here.

use serde::{Deserialize, Serialize};

use crate::{
    Category, Channel, ChannelKind, ChannelOverride, ChannelPermission, Empty, Invite, Member,
    Method, Permission, PresenceStatus, Role, ServerInfo, Tokens,
};

macro_rules! method {
    ($(#[$doc:meta])* $ty:ident, $name:literal, $params:ty => $output:ty) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy)]
        pub struct $ty;

        impl Method for $ty {
            const NAME: &'static str = $name;
            type Params = $params;
            type Output = $output;
        }
    };
}

method!(
    /// Changes the caller's password. Every earlier token stops working, so
    /// store the returned tokens: this connection closes after the response.
    /// Reconnect with the new access token for a fresh `ready` and use
    /// the new refresh token from now on. The caller's other connections close
    /// with `KICKED`. This is the only method allowed while
    /// `Me::must_change_password` is set.
    ChangePassword, "auth.changePassword", ChangePasswordParams => Tokens
);
method!(SignOutEverywhere, "auth.signOutEverywhere", Empty => Empty);
method!(GetVoiceAlerts, "voiceAlerts.get", VoiceAlertDevice => VoiceAlertSettings);
method!(SetVoiceAlerts, "voiceAlerts.set", SetVoiceAlertsParams => Empty);
method!(GetPushSettings, "push.get", VoiceAlertDevice => PushSettings);
method!(SetPushSettings, "push.set", SetPushSettingsParams => Empty);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TextAlertMode {
    All,
    Mentions,
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextAlertOverride {
    pub channel_id: i64,
    pub mode: TextAlertMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushPreferences {
    pub direct_messages: bool,
    pub default_text: TextAlertMode,
    pub text_overrides: Vec<TextAlertOverride>,
    pub voice_channel_ids: Vec<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushSettings {
    /// Server capability, independent of this installation's opt-in.
    pub enabled: bool,
    pub eligible_voice_channel_ids: Vec<i64>,
    pub eligible_text_channel_ids: Vec<i64>,
    pub preferences: Option<PushPreferences>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetPushSettingsParams {
    pub device_id: String,
    /// Null opts out of all alerts and removes the saved preferences.
    pub registration: Option<PushRegistration>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushRegistration {
    pub preferences: PushPreferences,
    pub device_token: String,
    pub refresh_token: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceAlertDevice {
    pub device_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceAlertSettings {
    pub enabled: bool,
    pub eligible_channel_ids: Vec<i64>,
    pub channel_ids: Vec<i64>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetVoiceAlertsParams {
    pub device_id: String,
    /// Null removes this account's preferences even when delivery is disabled.
    pub registration: Option<VoiceAlertRegistration>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceAlertRegistration {
    pub channel_ids: Vec<i64>,
    pub device_token: String,
    pub refresh_token: String,
}

method!(TotpStatus, "auth.totp.status", Empty => TotpStatusOutput);
method!(
    /// Starts 2FA enrolment. Nothing changes until `auth.totp.confirm`.
    TotpSetup, "auth.totp.setup", PasswordParams => TotpSetupOutput
);
method!(
    /// Enables 2FA. The caller gets fresh tokens to reconnect with, as for
    /// `auth.changePassword`, and its other connections close with `KICKED`.
    TotpConfirm, "auth.totp.confirm", TotpConfirmParams => Tokens
);
method!(
    /// Disables 2FA, with the same token renewal as `auth.totp.confirm`.
    TotpDisable, "auth.totp.disable", PasswordAndCodeParams => Tokens
);
method!(
    TotpRegenerateRecoveryCodes, "auth.totp.regenerateRecoveryCodes", PasswordAndCodeParams => RecoveryCodesOutput
);
method!(
    /// Legacy request. Servers now refuse it; use an Owner code at registration.
    ClaimOwnership, "server.claimOwnership", ClaimOwnershipParams => Empty
);
method!(
    /// Needs `MANAGE_SETTINGS`. Absent fields stay unchanged.
    UpdateServerSettings, "server.updateSettings", UpdateServerSettingsParams => ServerInfo
);
method!(
    /// Needs `MANAGE_INVITES`.
    CreateInvite, "invites.create", CreateInviteParams => Invite
);
method!(
    /// Needs `MANAGE_INVITES`. Every invite, oldest first.
    ListInvites, "invites.list", Empty => Vec<Invite>
);
method!(
    /// Needs `MANAGE_INVITES`.
    DeleteInvite, "invites.delete", InviteIdParams => Empty
);

method!(
    /// Needs `MANAGE_ROLES`. Creates "New Role" with no permissions.
    CreateRole, "roles.create", Empty => Role
);
method!(
    /// Needs `MANAGE_ROLES`, and the caller must hold every permission the
    /// update adds. `permissions` replaces the role's list; the Owner role
    /// keeps every permission whatever is sent.
    UpdateRole, "roles.update", UpdateRoleParams => Role
);
method!(
    /// Needs `MANAGE_ROLES`. Persistent roles and the default role cannot be
    /// deleted. Members fall back to the default role.
    DeleteRole, "roles.delete", RoleIdParams => Empty
);
method!(
    /// Needs `MANAGE_ROLES`, plus what `users.addRole` needs for the role,
    /// since every new account gets it.
    SetDefaultRole, "roles.setDefault", RoleIdParams => Empty
);
method!(
    /// Needs `MANAGE_USERS`, and the caller must hold every permission of the
    /// role. A role with channel overrides also needs
    /// `MANAGE_CHANNEL_PERMISSIONS`, and only Owners grant the Owner role or
    /// change an Owner's roles.
    AddUserRole, "users.addRole", UserRoleParams => Empty
);
method!(
    /// Needs `MANAGE_USERS`. Only Owners remove the Owner role or change an
    /// Owner's roles.
    RemoveUserRole, "users.removeRole", UserRoleParams => Empty
);

method!(
    /// Needs `MANAGE_CATEGORIES`. The category goes last.
    CreateCategory, "categories.create", CreateCategoryParams => Category
);
method!(
    /// Needs `MANAGE_CATEGORIES`.
    UpdateCategory, "categories.update", UpdateCategoryParams => Category
);
method!(
    /// Needs `MANAGE_CATEGORIES`. Deletes the category's channels too, which
    /// also needs `MANAGE_CHANNELS` and access to each private one.
    DeleteCategory, "categories.delete", CategoryIdParams => Empty
);
method!(
    /// Needs `MANAGE_CATEGORIES`. Positions follow the list order.
    ReorderCategories, "categories.reorder", ReorderCategoriesParams => Empty
);

method!(
    /// Needs `MANAGE_CHANNELS`. The channel goes last in its category and
    /// starts public.
    CreateChannel, "channels.create", CreateChannelParams => Channel
);
method!(
    /// Needs `MANAGE_CHANNELS`, and `VIEW_CHANNEL` on a private channel.
    /// Absent fields stay unchanged.
    UpdateChannel, "channels.update", UpdateChannelParams => Channel
);
method!(
    /// Needs `MANAGE_CHANNELS`, and `VIEW_CHANNEL` on a private channel.
    DeleteChannel, "channels.delete", ChannelIdParams => Empty
);
method!(
    /// Needs `MANAGE_CHANNELS`. Orders the channels of one category that the
    /// caller can see; hidden channels keep their slots, unknown ids are
    /// ignored, and visible channels left out go after the listed ones.
    ReorderChannels, "channels.reorder", ReorderChannelsParams => Empty
);
method!(
    /// Needs `MANAGE_CHANNEL_PERMISSIONS`, and `VIEW_CHANNEL` on a private
    /// channel.
    GetChannelOverrides, "channels.getOverrides", ChannelIdParams => Vec<ChannelOverride>
);
method!(
    /// Needs `MANAGE_CHANNEL_PERMISSIONS`, and `VIEW_CHANNEL` on a private
    /// channel. Replaces the role's or user's override: it allows
    /// `permissions` and denies the rest.
    SetChannelOverride, "channels.setOverride", SetChannelOverrideParams => Empty
);
method!(
    /// Same permissions as `channels.setOverride`. Removes the override.
    DeleteChannelOverride, "channels.deleteOverride", ChannelOverrideSubject => Empty
);

method!(
    /// The caller's own profile. Absent fields stay unchanged; an empty bio
    /// clears it.
    UpdateProfile, "users.updateProfile", UpdateProfileParams => Member
);
method!(
    /// Sets the caller's presence. Returns their resulting status.
    SetStatus, "users.setStatus", SetStatusParams => SetStatusOutput
);
method!(
    /// Needs `MANAGE_USERS`. Clears the ban.
    UnbanUser, "users.unban", UserIdParams => Empty
);
method!(
    /// Owners only, not on themselves. Closes the user's connections with
    /// `KICKED` and deletes the account with its messages.
    DeleteUser, "users.delete", UserIdParams => Empty
);
method!(
    /// Owners only, not on themselves. Sets a new password the user must
    /// change at next sign-in, revokes their tokens, and closes their
    /// connections with `KICKED`.
    ResetUserPassword, "users.resetPassword", ResetPasswordParams => Empty
);
method!(
    /// Owners only, not on themselves. Turns off the user's 2FA, revokes their
    /// tokens, and closes their connections with `KICKED`.
    ResetUserTotp, "users.resetTotp", OwnerResetParams => Empty
);

method!(
    /// Needs `MANAGE_USERS`, and only Owners act on Owners. Closes the user's
    /// connections with `KICKED`; fails with `not_found` if none are open.
    KickUser, "users.kick", ModerateUserParams => Empty
);
method!(
    /// Like `users.kick`, but sets the ban and closes with `BANNED`; the
    /// reason becomes the close reason.
    BanUser, "users.ban", ModerateUserParams => Empty
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModerateUserParams {
    pub user_id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangePasswordParams {
    pub current_password: String,
    pub new_password: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TotpStatusOutput {
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasswordParams {
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TotpSetupOutput {
    /// Pass back to `auth.totp.confirm` within 10 minutes.
    pub setup_token: String,
    /// The base32 secret, for manual entry.
    pub secret: String,
    /// The `otpauth://` URI to show as a QR code.
    pub uri: String,
    /// Shown once. Each code signs in once in place of a TOTP code.
    pub recovery_codes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TotpConfirmParams {
    pub setup_token: String,
    pub code: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasswordAndCodeParams {
    pub password: String,
    pub code: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryCodesOutput {
    pub recovery_codes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimOwnershipParams {
    pub token: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateServerSettingsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The join password asked for at login. It gates new sign-ins only:
    /// existing sessions and refresh tokens keep working when it is set or
    /// changed. An empty string removes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_new_users: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateInviteParams {
    /// A random code when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// 0 to 100; defaults to one use. Zero means unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_uses: Option<i64>,
    /// Epoch milliseconds; defaults to seven days. Zero means no expiry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserIdParams {
    pub user_id: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleIdParams {
    pub role_id: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserRoleParams {
    pub user_id: i64,
    pub role_id: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteIdParams {
    pub invite_id: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryIdParams {
    pub category_id: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelIdParams {
    pub channel_id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRoleParams {
    pub role_id: i64,
    /// 1 to 26 characters.
    pub name: String,
    /// `#rgb` or `#rrggbb`.
    pub color: String,
    pub permissions: Vec<Permission>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateCategoryParams {
    /// 1 to 32 characters.
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCategoryParams {
    pub category_id: i64,
    /// 1 to 32 characters.
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReorderCategoriesParams {
    pub category_ids: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateChannelParams {
    pub kind: ChannelKind,
    /// 1 to 27 characters.
    pub name: String,
    pub category_id: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateChannelParams {
    pub channel_id: i64,
    /// 2 to 27 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Up to 128 characters; an empty topic clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private: Option<bool>,
    /// 64000, 96000, or 128000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_bitrate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_dtx: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReorderChannelsParams {
    pub category_id: i64,
    pub channel_ids: Vec<i64>,
}

/// A channel and the role or user whose override to change. Exactly one of
/// `role_id` and `user_id` is set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelOverrideSubject {
    pub channel_id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetChannelOverrideParams {
    #[serde(flatten)]
    pub subject: ChannelOverrideSubject,
    /// The permissions to allow; the rest are denied.
    pub permissions: Vec<ChannelPermission>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProfileParams {
    /// 1 to 24 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Up to 160 characters; empty clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bio: Option<String>,
    /// `#rgb` or `#rrggbb`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner_color: Option<String>,
}

/// `online` or `away`.
///
/// Without `auto`, it is the user's own choice: it is stored and applies to
/// every connection. With `auto`, the client reports activity on this
/// connection: `away` means idle and `online` means active again. The user
/// shows as `idle` once every connection is idle, and an `away` they chose
/// themselves wins over both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetStatusParams {
    pub status: PresenceStatus,
    #[serde(default)]
    pub auto: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetStatusOutput {
    pub status: PresenceStatus,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetPasswordParams {
    #[serde(flatten)]
    pub target: OwnerResetParams,
    /// 8 to 128 characters.
    pub new_password: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerResetParams {
    pub user_id: i64,
    pub owner_password: String,
    #[serde(default)]
    pub owner_code: String,
}

// Messages, files, emoji, and read state, kept in their own file so the
// admin methods above can grow without conflicts.
mod messaging;
pub use messaging::*;
