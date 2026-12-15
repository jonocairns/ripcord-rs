//! HTTP routes: server info, health, and the auth endpoints described in
//! `ripcord_protocol::http`, matching `apps/server/src/http/login.ts`,
//! `verify-2fa.ts`, `refresh.ts`, and `logout.ts`.

use std::net::IpAddr;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State, rejection::JsonRejection},
    http::StatusCode,
    response::IntoResponse,
    routing::{any, get, post},
};
use ripcord_protocol::{
    Empty, ErrorCode, Event, ServerInfo, Tokens,
    http::{LoginMode, LoginRequest, LoginResponse, RefreshRequest, Verify2faRequest},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;

use crate::{
    auth::{password, tokens, totp},
    client_ip::ClientIp,
    db::{activity, now_ms},
    error::{ApiError, ApiResult},
    gateway,
    state::{AppState, SharedState},
    store, voice,
};

const AUTH_BODY_LIMIT: usize = 8 * 1024;
const CHALLENGE_TTL_SECS: i64 = 5 * 60;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/info", get(info))
        .route("/healthz", get(healthz))
        .route("/login", post(login))
        .route("/verify-2fa", post(verify_2fa))
        .route("/refresh", post(refresh))
        .route("/logout", post(logout))
        .layer(DefaultBodyLimit::max(AUTH_BODY_LIMIT))
        .route("/ws", get(gateway::upgrade))
        .route("/preview-image", get(crate::preview::image))
        .merge(crate::file_routes::routes())
        .route("/rtc", any(voice::livekit::proxy))
        .route("/rtc/{*rest}", any(voice::livekit::proxy))
        .route("/livekit/webhook", post(voice::webhook))
        .with_state(state)
}

/// JSON bodies whose rejections become protocol errors.
struct Body<T>(T);

impl<S: Send + Sync, T: DeserializeOwned> axum::extract::FromRequest<S> for Body<T> {
    type Rejection = ApiError;

    async fn from_request(req: axum::extract::Request, state: &S) -> Result<Self, ApiError> {
        Json::<T>::from_request(req, state)
            .await
            .map(|Json(value)| Body(value))
            .map_err(|e: JsonRejection| ApiError::new(ErrorCode::BadRequest, e.body_text()))
    }
}

async fn info(State(state): State<SharedState>) -> ApiResult<Json<ServerInfo>> {
    Ok(Json(store::server_info(&state.db.read).await?))
}

async fn healthz(State(state): State<SharedState>) -> impl IntoResponse {
    let db_ok = sqlx::query("SELECT 1")
        .execute(&state.db.read)
        .await
        .is_ok();
    let status = if db_ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    let body =
        json!({ "status": if db_ok { "ok" } else { "unavailable" }, "checks": { "db": db_ok } });
    (status, Json(body))
}

fn ip_key(ip: IpAddr) -> String {
    format!("ip:{ip}")
}

struct UserRow {
    id: i64,
    password: String,
    banned: bool,
    ban_reason: Option<String>,
    token_version: i64,
    totp_enabled: bool,
}

async fn user_by_identity(state: &AppState, identity: &str) -> sqlx::Result<Option<UserRow>> {
    let row: Option<(i64, String, bool, Option<String>, i64, bool)> = sqlx::query_as(
        "SELECT id, password, banned, ban_reason, token_version, totp_secret IS NOT NULL
         FROM users WHERE identity = ?",
    )
    .bind(identity)
    .fetch_optional(&state.db.write)
    .await?;
    Ok(row.map(
        |(id, password, banned, ban_reason, token_version, totp_enabled)| UserRow {
            id,
            password,
            banned,
            ban_reason,
            token_version,
            totp_enabled,
        },
    ))
}

fn banned(reason: Option<String>) -> ApiError {
    ApiError::field(
        ErrorCode::Forbidden,
        "identity",
        format!(
            "Identity banned: {}",
            reason.unwrap_or_else(|| "No reason provided".into())
        ),
    )
}

/// Checks the server's join password. v2.8 asked for it when joining the
/// server; the WebSocket has no password step, so login asks instead.
async fn check_join_password(state: &AppState, given: Option<&str>) -> ApiResult<()> {
    let stored: Option<String> = sqlx::query_scalar("SELECT password FROM settings LIMIT 1")
        .fetch_one(&state.db.read)
        .await?;
    let Some(stored) = stored.filter(|p| !p.is_empty()) else {
        return Ok(());
    };
    let given = given.unwrap_or_default().to_string();
    if !password::verify(given.clone(), stored.clone()).await {
        return Err(ApiError::field(
            ErrorCode::Forbidden,
            "serverPassword",
            "Invalid server password",
        ));
    }
    if !password::is_current(&stored) {
        let upgraded = password::hash(given).await?;
        sqlx::query("UPDATE settings SET password = ?")
            .bind(upgraded)
            .execute(&state.db.write)
            .await?;
    }
    Ok(())
}

/// Spends one use of an invite; the error says why it cannot be used.
async fn consume_invite(conn: &mut sqlx::SqliteConnection, code: Option<&str>) -> ApiResult<()> {
    let invalid = |message: &str| ApiError::field(ErrorCode::Forbidden, "invite", message);
    let Some(code) = code.filter(|c| !c.is_empty()) else {
        return Err(invalid("Registration is closed. An invite is required."));
    };
    let now = now_ms();
    let consumed = sqlx::query(
        "UPDATE invites SET uses = uses + 1 WHERE code = ?
         AND (expires_at IS NULL OR expires_at > ?) AND (max_uses IS NULL OR uses < max_uses)",
    )
    .bind(code)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    if consumed.rows_affected() == 1 {
        return Ok(());
    }
    let invite: Option<(Option<i64>, i64, Option<i64>)> =
        sqlx::query_as("SELECT expires_at, uses, max_uses FROM invites WHERE code = ?")
            .bind(code)
            .fetch_optional(&mut *conn)
            .await?;
    Err(match invite {
        None => invalid("Invite code not found"),
        Some((Some(expires_at), ..)) if expires_at <= now => invalid("Invite code has expired"),
        Some(_) => invalid("Invite code has reached maximum uses"),
    })
}

/// Registers `identity` with the default role, spending an invite when the
/// server does not allow open registration.
async fn register(state: &AppState, req: &LoginRequest, ip: &str) -> ApiResult<()> {
    let hash = password::hash(req.password.clone()).await?;
    let now = now_ms();
    let mut tx = state.db.write.begin().await?;
    let allow_new_users: bool = sqlx::query_scalar("SELECT allow_new_users FROM settings LIMIT 1")
        .fetch_one(&mut *tx)
        .await?;
    let used_invite = if allow_new_users {
        None
    } else {
        consume_invite(&mut tx, req.invite.as_deref()).await?;
        req.invite.clone()
    };
    let user_id: Option<i64> = sqlx::query_scalar(
        "INSERT OR IGNORE INTO users (identity, name, password, last_login_at, created_at)
         VALUES (?, 'RipcordUser', ?, ?, ?) RETURNING id",
    )
    .bind(&req.identity)
    .bind(hash)
    .bind(now)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?;
    // Another login registered this identity first; sign in against it.
    let Some(user_id) = user_id else {
        return Ok(());
    };
    sqlx::query(
        "INSERT INTO user_roles (user_id, role_id, created_at)
         SELECT ?, id, ? FROM roles WHERE is_default = 1",
    )
    .bind(user_id)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    activity(
        &mut tx,
        "USER_CREATED",
        Some(user_id),
        Some(json!({ "inviteCode": used_invite, "username": req.identity })),
        Some(ip),
    )
    .await?;
    if let Some(code) = &used_invite {
        activity(
            &mut tx,
            "USED_INVITE",
            Some(user_id),
            Some(json!({ "code": code })),
            Some(ip),
        )
        .await?;
    }
    tx.commit().await?;
    if let Some(member) = store::member(state, user_id).await? {
        state.hub.broadcast(Event::UserCreated(member));
    }
    Ok(())
}

async fn login(
    State(state): State<SharedState>,
    ClientIp(ip): ClientIp,
    Body(req): Body<LoginRequest>,
) -> ApiResult<Json<LoginResponse>> {
    state.limits.login_ip.check(
        &ip_key(ip),
        "Too many login attempts. Please try again shortly.",
    )?;
    let identity_len = req.identity.chars().count();
    if !(1..=255).contains(&identity_len) {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "identity",
            "Identity is required",
        ));
    }
    if !(4..=128).contains(&req.password.chars().count()) {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "password",
            "Password is required",
        ));
    }
    check_join_password(&state, req.server_password.as_deref()).await?;

    let ip = ip.to_string();
    let user = match (user_by_identity(&state, &req.identity).await?, req.mode) {
        (Some(_), Some(LoginMode::Register)) => {
            return Err(ApiError::field(
                ErrorCode::Conflict,
                "identity",
                "That username is taken. Sign in if it's yours, or choose another.",
            ));
        }
        (None, Some(LoginMode::SignIn)) => {
            return Err(ApiError::field(
                ErrorCode::NotFound,
                "identity",
                "No account has that username. Check the spelling, or create an account.",
            ));
        }
        (Some(user), _) => user,
        (None, _) => {
            register(&state, &req, &ip).await?;
            user_by_identity(&state, &req.identity)
                .await?
                .ok_or_else(|| ApiError::internal("registered user vanished"))?
        }
    };

    state.limits.login_account.check(
        &format!("user:{}", user.id),
        "Too many login attempts for this account. Please try again later.",
    )?;
    if !password::verify(req.password.clone(), user.password.clone()).await {
        return Err(ApiError::field(
            ErrorCode::Unauthorized,
            "password",
            "Invalid password",
        ));
    }
    if user.banned {
        return Err(banned(user.ban_reason));
    }
    if !password::is_current(&user.password) {
        let upgraded = password::hash(req.password).await?;
        sqlx::query("UPDATE users SET password = ? WHERE id = ? AND password = ?")
            .bind(upgraded)
            .bind(user.id)
            .bind(&user.password)
            .execute(&state.db.write)
            .await?;
    }

    if user.totp_enabled {
        let challenge_token = tokens::sign(
            &state,
            &ChallengeClaims {
                user_id: user.id,
                purpose: CHALLENGE_PURPOSE.into(),
                exp: tokens::expires_in(CHALLENGE_TTL_SECS),
            },
        )?;
        return Ok(Json(LoginResponse::TwoFactorRequired { challenge_token }));
    }
    Ok(Json(LoginResponse::Ok(
        tokens::issue(&state, user.id, user.token_version).await?,
    )))
}

const CHALLENGE_PURPOSE: &str = "2fa-challenge";

/// The v2.8 challenge token payload.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChallengeClaims {
    user_id: i64,
    purpose: String,
    exp: i64,
}

#[derive(sqlx::FromRow)]
struct TwoFactorRow {
    banned: bool,
    ban_reason: Option<String>,
    token_version: i64,
    totp_secret: Option<String>,
    totp_recovery_codes: Option<String>,
}

async fn verify_2fa(
    State(state): State<SharedState>,
    ClientIp(ip): ClientIp,
    Body(req): Body<Verify2faRequest>,
) -> ApiResult<Json<Tokens>> {
    state.limits.login_ip.check(
        &ip_key(ip),
        "Too many verification attempts. Please try again shortly.",
    )?;
    let challenge = tokens::verify::<ChallengeClaims>(&state, &req.challenge_token)
        .filter(|c| c.purpose == CHALLENGE_PURPOSE)
        .ok_or_else(|| {
            ApiError::field(
                ErrorCode::Unauthorized,
                "challengeToken",
                "Invalid or expired challenge token. Please log in again.",
            )
        })?;
    let user: Option<TwoFactorRow> = sqlx::query_as(
        "SELECT banned, ban_reason, token_version, totp_secret, totp_recovery_codes FROM users WHERE id = ?",
    )
    .bind(challenge.user_id)
    .fetch_optional(&state.db.write)
    .await?;
    let Some(TwoFactorRow {
        banned: is_banned,
        ban_reason,
        token_version,
        totp_secret: secret,
        totp_recovery_codes: recovery_codes,
    }) = user
    else {
        return Err(ApiError::field(
            ErrorCode::Unauthorized,
            "challengeToken",
            "User not found",
        ));
    };
    state.limits.two_factor_account.check(
        &format!("user:{}", challenge.user_id),
        "Too many verification attempts for this account. Please try again later.",
    )?;
    if is_banned {
        return Err(banned(ban_reason));
    }
    let Some(secret) = secret else {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "code",
            "Two-factor authentication is not enabled for this account",
        ));
    };

    if req.is_recovery_code {
        let remaining = recovery_codes
            .as_deref()
            .and_then(|stored| totp::use_recovery_code(stored, &req.code))
            .ok_or_else(|| {
                ApiError::field(ErrorCode::Unauthorized, "code", "Invalid recovery code")
            })?;
        let remaining_count =
            serde_json::from_str::<Vec<String>>(&remaining).map_or(0, |c| c.len());
        let mut tx = state.db.write.begin().await?;
        // Compare-and-set, so two logins cannot spend the same code.
        let spent = sqlx::query(
            "UPDATE users SET totp_recovery_codes = ?, updated_at = ? WHERE id = ? AND totp_recovery_codes = ?",
        )
        .bind(&remaining)
        .bind(now_ms())
        .bind(challenge.user_id)
        .bind(recovery_codes)
        .execute(&mut *tx)
        .await?;
        if spent.rows_affected() == 0 {
            return Err(ApiError::field(
                ErrorCode::Unauthorized,
                "code",
                "Invalid recovery code",
            ));
        }
        activity(
            &mut tx,
            "USER_USED_RECOVERY_CODE",
            Some(challenge.user_id),
            Some(json!({ "remainingCodes": remaining_count })),
            Some(&ip.to_string()),
        )
        .await?;
        tx.commit().await?;
    } else {
        let secret = totp::decrypt_secret(&state.auth_secret, &secret)?;
        if !state
            .totp_replay
            .check(challenge.user_id, &secret, &req.code)
        {
            return Err(ApiError::field(
                ErrorCode::Unauthorized,
                "code",
                "Invalid authentication code",
            ));
        }
    }
    Ok(Json(
        tokens::issue(&state, challenge.user_id, token_version).await?,
    ))
}

async fn refresh(
    State(state): State<SharedState>,
    ClientIp(ip): ClientIp,
    Body(req): Body<RefreshRequest>,
) -> ApiResult<Json<Tokens>> {
    state.limits.refresh_ip.check(
        &ip_key(ip),
        "Too many refresh attempts. Please try again shortly.",
    )?;
    Ok(Json(tokens::refresh(&state, &req.refresh_token).await?))
}

async fn logout(
    State(state): State<SharedState>,
    ClientIp(ip): ClientIp,
    Body(req): Body<RefreshRequest>,
) -> ApiResult<Json<Empty>> {
    state.limits.logout_ip.check(
        &ip_key(ip),
        "Too many logout attempts. Please try again shortly.",
    )?;
    tokens::logout(&state, &req.refresh_token).await?;
    Ok(Json(Empty {}))
}
