//! HTTP auth endpoints. Every endpoint takes and returns JSON; failures return
//! a 4xx or 5xx status with an [`ErrorBody`](crate::ErrorBody).
//!
//! | Route | Body | Reply |
//! | --- | --- | --- |
//! | `GET /info` | | [`ServerInfo`](crate::ServerInfo) |
//! | `GET /healthz` | | `{"status":"ok"}` or 503 |
//! | `POST /login` | [`LoginRequest`] | [`LoginResponse`] |
//! | `POST /verify-2fa` | [`Verify2faRequest`] | [`Tokens`](crate::Tokens) |
//! | `POST /refresh` | [`RefreshRequest`] | [`Tokens`](crate::Tokens) |
//! | `POST /logout` | [`RefreshRequest`] | `{}` |
//! | `POST /upload` | the raw file | [`TempFile`](crate::TempFile) |
//! | `GET`, `HEAD /public/<name>` | | the file |
//!
//! `POST /upload` takes the access token in `x-token`, the file name in
//! `x-file-name` (percent-encoded if not ASCII), and `content-length`. It
//! needs `UPLOAD_FILES`, uploads enabled, and the size within the server's
//! limit (413 otherwise); a user may upload 60 files a minute, 4 at a time.
//!
//! `GET /public/<name>` serves a [`FileRef`](crate::FileRef) with `ETag`,
//! `If-None-Match`, and single `Range` requests. Every attachment request,
//! including HEAD, needs `x-token` and current `VIEW_CHANNEL` access.

use serde::{Deserialize, Serialize};

use crate::Tokens;

/// Require a letter so numeric logins, including phone numbers, stay private.
pub fn suggested_display_name(identity: &str) -> &str {
    if identity.chars().count() <= 24
        && identity.chars().any(char::is_alphabetic)
        && identity
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
    {
        identity
    } else {
        "RipcordUser"
    }
}

/// Signs in. Without `mode`, an unknown identity registers when the server
/// allows new users or `invite` is valid.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginRequest {
    pub identity: String,
    pub password: String,
    /// A member invite or, only with `Register`, an operator-issued Owner code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite: Option<String>,
    /// Required when `ServerInfo::has_password` is set, except with an Owner code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_password: Option<String>,
    /// Only signs in or only registers. Send it only to servers that set
    /// `ServerInfo::separate_registration`; older servers ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<LoginMode>,
    /// Public name for a new account only, on servers advertising `registrationName`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LoginMode {
    /// An unknown identity fails with `not_found` on `identity`.
    SignIn,
    /// A taken identity fails with `conflict` on `identity`.
    Register,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum LoginResponse {
    Ok(Tokens),
    /// Send a TOTP or recovery code to `/verify-2fa` within 5 minutes.
    #[serde(rename_all = "camelCase")]
    TwoFactorRequired {
        challenge_token: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Verify2faRequest {
    pub challenge_token: String,
    pub code: String,
    #[serde(default)]
    pub is_recovery_code: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshRequest {
    pub refresh_token: String,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn suggests_only_short_usernames_for_public_profiles() {
        for name in ["Māia_9", "24-characters-exactly-xx"] {
            assert_eq!(suggested_display_name(name), name);
        }
        for private in [
            "me@example.org",
            "me＠example.org",
            "021-555-0199",
            "0215550199",
            "not a handle",
            "site.org",
            "---",
            "24-characters-exactly-xxx",
        ] {
            assert_eq!(suggested_display_name(private), "RipcordUser");
        }
    }

    #[test]
    fn login_response_is_tagged_by_status() {
        let ok = LoginResponse::Ok(Tokens {
            token: "a".into(),
            refresh_token: "b".into(),
        });
        assert_eq!(
            serde_json::to_value(&ok).unwrap(),
            json!({"status": "ok", "token": "a", "refreshToken": "b"})
        );
        let challenge: LoginResponse =
            serde_json::from_value(json!({"status": "twoFactorRequired", "challengeToken": "c"}))
                .unwrap();
        assert_eq!(
            challenge,
            LoginResponse::TwoFactorRequired {
                challenge_token: "c".into()
            }
        );
    }
}
