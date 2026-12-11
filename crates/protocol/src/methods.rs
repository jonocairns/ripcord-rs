//! Request methods, one type per wire name. Later chunks add theirs here.

use serde::{Deserialize, Serialize};

use crate::{Empty, Invite, Method, ServerInfo, Tokens};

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
    /// store the returned tokens: this connection stays open, but the client
    /// must reconnect with the new access token for a fresh `ready` and use
    /// the new refresh token from now on. The caller's other connections close
    /// with `KICKED`. This is the only method allowed while
    /// `Me::must_change_password` is set.
    ChangePassword, "auth.changePassword", ChangePasswordParams => Tokens
);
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
    /// Grants the caller the Owner role with the secret token printed at the
    /// server's first start.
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
    /// Needs `MANAGE_USERS`, and only Owners act on Owners. Closes the user's
    /// connections with `KICKED`; fails with `not_found` if none are open.
    KickUser, "users.kick", ModerateUserParams => Empty
);
method!(
    /// Like `users.kick`, but sets the ban and closes with `BANNED`; the
    /// reason becomes the close reason. Unban arrives in s1.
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
    /// 0 to 100; 0 or absent means unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_uses: Option<i64>,
    /// Epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}
