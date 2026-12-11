//! The caller's own credentials: password and TOTP 2FA, matching
//! `apps/server/src/routers/users/totp.ts` and `update-password.ts`. Every
//! change that alters what a sign-in needs bumps the token version: the
//! caller gets fresh tokens and its other connections close with `KICKED`.

use std::sync::atomic::Ordering;

use ripcord_protocol::{ErrorCode, Tokens, close, methods::*};
use serde::{Deserialize, Serialize};

use super::Ctx;
use crate::{
    auth::{password, tokens, totp},
    db::{activity, now_ms},
    error::{ApiError, ApiResult},
    store,
};

const SETUP_TOKEN_TTL_SECS: i64 = 10 * 60;

/// Checks the caller's current password against the shared per-user budget.
async fn check_password((state, session): Ctx<'_>, given: &str, message: &str) -> ApiResult<()> {
    state.limits.password_check.check(
        &format!("user:{}", session.user_id),
        "Too many requests. Please try again shortly.",
    )?;
    let stored: String = sqlx::query_scalar("SELECT password FROM users WHERE id = ?")
        .bind(session.user_id)
        .fetch_one(&state.db.read)
        .await?;
    if password::verify(given.to_string(), stored).await {
        Ok(())
    } else {
        Err(ApiError::field(ErrorCode::BadRequest, "password", message))
    }
}

/// After a credential rotation inside the caller's transaction: moves this
/// connection to the new version, closes the user's other connections, and
/// issues the caller fresh tokens.
async fn renew((state, session): Ctx<'_>, version: i64, reason: &str) -> ApiResult<Tokens> {
    session.token_version.store(version, Ordering::SeqCst);
    state.hub.close_user(
        session.user_id,
        close::KICKED,
        reason,
        Some(session.conn_id),
    );
    tokens::issue(state, session.user_id, version).await
}

pub async fn change_password(ctx: Ctx<'_>, p: ChangePasswordParams) -> ApiResult<Tokens> {
    let (state, session) = ctx;
    check_password(ctx, &p.current_password, "Current password is incorrect").await?;
    if !(4..=128).contains(&p.new_password.chars().count()) {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "newPassword",
            "Password must be 4 to 128 characters",
        ));
    }
    let hash = password::hash(p.new_password).await?;
    let mut tx = state.db.write.begin().await?;
    sqlx::query("UPDATE users SET password = ?, must_change_password = 0 WHERE id = ?")
        .bind(hash)
        .bind(session.user_id)
        .execute(&mut *tx)
        .await?;
    let version = tokens::rotate_credentials(&mut tx, session.user_id).await?;
    activity(
        &mut tx,
        "USER_UPDATED_PASSWORD",
        Some(session.user_id),
        None,
        None,
    )
    .await?;
    tx.commit().await?;
    renew(
        ctx,
        version,
        "Your password was changed. Please sign in again.",
    )
    .await
}

pub async fn totp_status((state, session): Ctx<'_>) -> ApiResult<TotpStatusOutput> {
    let secret: Option<String> = sqlx::query_scalar("SELECT totp_secret FROM users WHERE id = ?")
        .bind(session.user_id)
        .fetch_one(&state.db.read)
        .await?;
    Ok(TotpStatusOutput {
        enabled: secret.is_some(),
    })
}

/// The pending enrolment, carried by the client between setup and confirm.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetupClaims {
    user_id: i64,
    secret: String,
    hashed_codes: String,
    purpose: String,
    exp: i64,
}

pub async fn totp_setup(ctx: Ctx<'_>, p: PasswordParams) -> ApiResult<TotpSetupOutput> {
    let (state, session) = ctx;
    check_password(ctx, &p.password, "Password is incorrect").await?;
    let identity: String = sqlx::query_scalar("SELECT identity FROM users WHERE id = ?")
        .bind(session.user_id)
        .fetch_one(&state.db.read)
        .await?;
    let server = store::server_info(&state.db.read).await?;
    let (secret, uri) = totp::new_secret(&server.name, &identity)?;
    let (recovery_codes, hashed_codes) = totp::new_recovery_codes();
    let setup_token = tokens::sign(
        state,
        &SetupClaims {
            user_id: session.user_id,
            secret: secret.clone(),
            hashed_codes,
            purpose: "totp-setup".into(),
            exp: tokens::expires_in(SETUP_TOKEN_TTL_SECS),
        },
    )?;
    Ok(TotpSetupOutput {
        setup_token,
        secret,
        uri,
        recovery_codes,
    })
}

pub async fn totp_confirm(ctx: Ctx<'_>, p: TotpConfirmParams) -> ApiResult<Tokens> {
    let (state, session) = ctx;
    let setup = tokens::verify::<SetupClaims>(state, &p.setup_token)
        .filter(|c| c.purpose == "totp-setup" && c.user_id == session.user_id)
        .ok_or_else(|| {
            ApiError::field(
                ErrorCode::BadRequest,
                "setupToken",
                "Setup session expired. Please start again.",
            )
        })?;
    if !state
        .totp_replay
        .check(session.user_id, &setup.secret, &p.code)
    {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "code",
            "Invalid code. Make sure your authenticator app is synced and try again.",
        ));
    }
    let encrypted = totp::encrypt_secret(&state.auth_secret, &setup.secret)?;
    let version = set_totp(
        ctx,
        Some(encrypted),
        Some(setup.hashed_codes),
        "USER_ENABLED_2FA",
    )
    .await?;
    renew(
        ctx,
        version,
        "Two-factor authentication was enabled on your account. Please sign in again.",
    )
    .await
}

pub async fn totp_disable(ctx: Ctx<'_>, p: PasswordAndCodeParams) -> ApiResult<Tokens> {
    check_password(ctx, &p.password, "Password is incorrect").await?;
    check_code(ctx, &p.code).await?;
    let version = set_totp(ctx, None, None, "USER_DISABLED_2FA").await?;
    renew(
        ctx,
        version,
        "Two-factor authentication was disabled on your account. Please sign in again.",
    )
    .await
}

pub async fn totp_regenerate(
    ctx: Ctx<'_>,
    p: PasswordAndCodeParams,
) -> ApiResult<RecoveryCodesOutput> {
    let (state, session) = ctx;
    check_password(ctx, &p.password, "Password is incorrect").await?;
    check_code(ctx, &p.code).await?;
    let (recovery_codes, hashed) = totp::new_recovery_codes();
    let mut tx = state.db.write.begin().await?;
    sqlx::query("UPDATE users SET totp_recovery_codes = ?, updated_at = ? WHERE id = ?")
        .bind(hashed)
        .bind(now_ms())
        .bind(session.user_id)
        .execute(&mut *tx)
        .await?;
    activity(
        &mut tx,
        "USER_REGENERATED_RECOVERY_CODES",
        Some(session.user_id),
        None,
        None,
    )
    .await?;
    tx.commit().await?;
    Ok(RecoveryCodesOutput { recovery_codes })
}

/// Checks a TOTP code against the caller's enabled 2FA.
async fn check_code((state, session): Ctx<'_>, code: &str) -> ApiResult<()> {
    let stored: Option<String> = sqlx::query_scalar("SELECT totp_secret FROM users WHERE id = ?")
        .bind(session.user_id)
        .fetch_one(&state.db.read)
        .await?;
    let Some(stored) = stored else {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "code",
            "Two-factor authentication is not enabled",
        ));
    };
    let secret = totp::decrypt_secret(&state.auth_secret, &stored)?;
    if state.totp_replay.check(session.user_id, &secret, code) {
        Ok(())
    } else {
        Err(ApiError::field(
            ErrorCode::BadRequest,
            "code",
            "Invalid authentication code",
        ))
    }
}

async fn set_totp(
    (state, session): Ctx<'_>,
    secret: Option<String>,
    recovery_codes: Option<String>,
    activity_kind: &str,
) -> ApiResult<i64> {
    let mut tx = state.db.write.begin().await?;
    sqlx::query("UPDATE users SET totp_secret = ?, totp_recovery_codes = ? WHERE id = ?")
        .bind(secret)
        .bind(recovery_codes)
        .bind(session.user_id)
        .execute(&mut *tx)
        .await?;
    let version = tokens::rotate_credentials(&mut tx, session.user_id).await?;
    activity(&mut tx, activity_kind, Some(session.user_id), None, None).await?;
    tx.commit().await?;
    Ok(version)
}
