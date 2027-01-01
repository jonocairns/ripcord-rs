//! HTTP routes: server info, health, and the auth endpoints described in
//! `ripcord_protocol::http`, matching `apps/server/src/http/login.ts`,
//! `verify-2fa.ts`, `refresh.ts`, and `logout.ts`.

use std::net::IpAddr;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, MatchedPath, Request, State, rejection::JsonRejection},
    http::StatusCode,
    middleware::{Next, from_fn},
    response::{IntoResponse, Response},
    routing::{any, get, post},
};
use ripcord_protocol::{
    Empty, ErrorCode, Event, OWNER_ROLE_ID, ServerInfo, Tokens,
    http::{
        LoginMode, LoginRequest, LoginResponse, RefreshRequest, Verify2faRequest,
        suggested_display_name,
    },
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;

use crate::{
    auth::{password, tokens, totp},
    client_ip::ClientIp,
    db::{activity, fold_identity, now_ms},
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
        .layer(from_fn(log_request))
        .with_state(state)
}

// MatchedPath is the route template, never a filename or query string.
async fn log_request(request: Request, next: Next) -> Response {
    use crate::diagnostics::CAUSE;
    use ripcord_protocol::diagnostics::{Reason, Stage, Trace};
    let operation = match request
        .extensions()
        .get::<MatchedPath>()
        .map(MatchedPath::as_str)
    {
        Some("/info") => "/info",
        Some("/healthz") => "/healthz",
        Some("/ws") => "/ws",
        Some("/login") => "/login",
        Some("/verify-2fa") => "/verify-2fa",
        Some("/refresh") => "/refresh",
        Some("/logout") => "/logout",
        Some("/upload") => "/upload",
        Some("/public/{name}") => "/public/{name}",
        Some("/preview-image") => "/preview-image",
        Some("/rtc" | "/rtc/{*rest}") => "/rtc",
        Some("/livekit/webhook") => "/livekit/webhook",
        _ => "unknown",
    };
    let parent = request
        .headers()
        .get("traceparent")
        .and_then(|v| v.to_str().ok());
    let trace = Trace::new(operation, None, parent);
    let (response, cause) = CAUSE
        .scope(Default::default(), async {
            (next.run(request).await, CAUSE.with(std::cell::Cell::get))
        })
        .await;
    let code = response.status().as_u16();
    let reason = cause.unwrap_or_else(|| Reason::http(code));
    if reason != Reason::Ok
        || !(operation == "/healthz" || (operation == "/public/{name}" && code == 206))
    {
        let stage = match operation {
            "/login" | "/verify-2fa" | "/refresh" => Stage::Authenticate,
            "/upload" => Stage::Transfer,
            "/public/{name}" if reason == Reason::Ok => Stage::Headers,
            _ if reason == Reason::Forbidden => Stage::Permission,
            _ => Stage::Handle,
        };
        trace.record(stage, reason, 0).write(true, None, Some(code));
    }
    response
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

#[derive(sqlx::FromRow)]
struct UserRow {
    id: i64,
    password: String,
    banned: bool,
    ban_reason: Option<String>,
    token_version: i64,
    totp_enabled: bool,
}

async fn user_by_identity(state: &AppState, req: &LoginRequest) -> ApiResult<Option<UserRow>> {
    // Check both spellings in one snapshot. An exact match always owns this
    // attempt, even if another spelling would accept the supplied password.
    let mut tx = state.db.read.begin().await?;
    let exact = sqlx::query_as(
        "SELECT id, password, banned, ban_reason, token_version, totp_secret IS NOT NULL AS totp_enabled
         FROM users WHERE identity = ?",
    )
    .bind(&req.identity)
    .fetch_optional(&mut *tx)
    .await?;
    if exact.is_some() {
        return Ok(exact);
    }
    let mut matches = sqlx::query_as(
        "SELECT id, password, banned, ban_reason, token_version, totp_secret IS NOT NULL AS totp_enabled
         FROM users WHERE identity_folded = ? LIMIT 2",
    )
    .bind(fold_identity(&req.identity))
    .fetch_all(&mut *tx)
    .await?;
    if matches.len() > 1 {
        return Err(if req.mode == Some(LoginMode::Register) {
            username_taken()
        } else {
            ApiError::field(
                ErrorCode::BadRequest,
                "identity",
                "Enter your username with the exact capitalisation you used when you registered.",
            )
        });
    }
    Ok(matches.pop())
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

/// Consume the credential, create the account and grant roles in one transaction.
async fn register(state: &AppState, req: &LoginRequest, owner_code: Option<&str>) -> ApiResult<()> {
    // Both explicit registration and a legacy login for an unknown name land here.
    password::validate_new("password", &req.password)?;
    let name = req
        .display_name
        .as_deref()
        .map(str::trim)
        .unwrap_or_else(|| suggested_display_name(&req.identity));
    if !(1..=24).contains(&name.chars().count())
        || name.contains(['@', '＠', '﹫'])
        || name.chars().any(char::is_control)
    {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "displayName",
            "Use a display name of 1 to 24 characters without an email address or line breaks.",
        ));
    }
    let hash = password::hash(req.password.clone()).await?;
    let mut tx = state.db.write.begin_with("BEGIN IMMEDIATE").await?;
    let now = now_ms();
    let used_invite = if let Some(code) = owner_code {
        if !crate::seed::consume_owner_code(&mut tx, code, now).await? {
            return Err(ApiError::field(
                ErrorCode::Forbidden,
                "invite",
                "Invalid or expired Owner code",
            ));
        }
        false
    } else {
        let open: bool = sqlx::query_scalar("SELECT allow_new_users FROM settings LIMIT 1")
            .fetch_one(&mut *tx)
            .await?;
        if !open {
            consume_invite(&mut tx, req.invite.as_deref()).await?;
        }
        !open
    };
    // Repeat the folded check under BEGIN IMMEDIATE. A competing registration
    // may have committed while we hashed the password. Roll back the invite too.
    let user_id: Option<i64> = sqlx::query_scalar(
        "INSERT INTO users (identity, identity_folded, name, password, last_login_at, created_at)
         SELECT ?1, ?2, ?3, ?4, ?5, ?5
         WHERE NOT EXISTS (SELECT 1 FROM users WHERE identity_folded = ?2)
         RETURNING id",
    )
    .bind(&req.identity)
    .bind(fold_identity(&req.identity))
    .bind(name)
    .bind(hash)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?;
    // Another login registered this identity first. Only legacy combined
    // login may fall through to checking that account's password.
    let Some(user_id) = user_id else {
        if req.mode == Some(LoginMode::Register) {
            return Err(username_taken());
        }
        return Ok(());
    };
    sqlx::query(
        "INSERT INTO user_roles (user_id, role_id, created_at)
         SELECT ?, id, ? FROM roles WHERE is_default = 1 OR id = ?",
    )
    .bind(user_id)
    .bind(now)
    .bind(owner_code.map(|_| OWNER_ROLE_ID))
    .execute(&mut *tx)
    .await?;
    activity(&mut tx, "USER_CREATED", Some(user_id), None).await?;
    if used_invite || owner_code.is_some() {
        activity(
            &mut tx,
            if used_invite {
                "USED_INVITE"
            } else {
                "USER_USED_SECRET_TOKEN"
            },
            Some(user_id),
            None,
        )
        .await?;
    }
    tx.commit().await?;
    if let Some(member) = store::member(state, user_id).await? {
        state.hub.broadcast(Event::UserCreated(member));
    }
    Ok(())
}

fn username_taken() -> ApiError {
    ApiError::field(
        ErrorCode::Conflict,
        "identity",
        "That username is taken. Sign in if it's yours, or choose another.",
    )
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
    // Existing accounts can still sign in with a four-character password.
    if req.mode != Some(LoginMode::Register) && !(4..=128).contains(&req.password.chars().count()) {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "password",
            "Password is required",
        ));
    }
    // Only explicit account creation can use the operator credential. It
    // also works if the locked-out Owner forgot the server password.
    let owner_code = req.invite.as_deref().filter(|code| {
        req.mode == Some(LoginMode::Register) && code.starts_with(crate::seed::OWNER_PREFIX)
    });
    let existing = if owner_code.is_some() {
        // Check the code before revealing whether this name is taken.
        None
    } else {
        check_join_password(&state, req.server_password.as_deref()).await?;
        user_by_identity(&state, &req).await?
    };

    let user = match (existing, req.mode) {
        (Some(_), Some(LoginMode::Register)) => return Err(username_taken()),
        (None, Some(LoginMode::SignIn)) => {
            return Err(ApiError::field(
                ErrorCode::NotFound,
                "identity",
                "No account has that username. Check the spelling, or create an account.",
            ));
        }
        (Some(user), _) => user,
        (None, _) => {
            register(&state, &req, owner_code).await?;
            user_by_identity(&state, &req)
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
                version: user.token_version,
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

/// Keep `version` distinct from an access token's `tokenVersion` claim.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChallengeClaims {
    user_id: i64,
    version: i64,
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
    if challenge.version != token_version {
        return Err(tokens::session_invalid());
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
            "UPDATE users SET totp_recovery_codes = ?, updated_at = ? WHERE id = ? AND totp_recovery_codes = ? AND token_version = ?",
        )
        .bind(&remaining)
        .bind(now_ms())
        .bind(challenge.user_id)
        .bind(recovery_codes)
        .bind(token_version)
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

#[tokio::test]
async fn only_new_accounts_need_eight_characters() -> anyhow::Result<()> {
    let config = crate::config::Config {
        data_dir: std::env::temp_dir().join(format!("rc-login-{}", uuid::Uuid::now_v7())),
        listen: "127.0.0.1:0".parse()?,
        login_attempts_per_minute: 10,
        idle_timeout: std::time::Duration::from_secs(60),
        preview_test_port: None,
        trusted_proxies: vec![],
    };
    std::fs::create_dir(&config.data_dir)?;
    let db = crate::db::Db::open(&config.db_path()).await?;
    crate::seed::seed_if_empty(&db).await?;
    sqlx::query("UPDATE settings SET password = ?")
        .bind(crate::db::sha256_hex("key"))
        .execute(&db.write)
        .await?;
    sqlx::query(
        "INSERT INTO invites (code, creator_id, max_uses, created_at) VALUES ('once', 1, 1, 1)",
    )
    .execute(&db.write)
    .await?;
    sqlx::query(
        "UPDATE users SET identity = 'old', identity_folded = 'old', password = ? WHERE id = 1",
    )
    .bind(crate::db::sha256_hex("four"))
    .execute(&db.write)
    .await?;
    let state = AppState::new(&config, db).await?;
    let request = |mode, identity: &str, password: &str| {
        login(
            State(state.clone()),
            ClientIp(std::net::Ipv4Addr::LOCALHOST.into()),
            Body(LoginRequest {
                mode,
                identity: identity.into(),
                password: password.into(),
                invite: Some("once".into()),
                server_password: Some("key".into()),
                ..Default::default()
            }),
        )
    };
    // The first sign-in upgrades both legacy hashes. Neither password changes.
    for mode in [Some(LoginMode::SignIn), None] {
        assert!(matches!(
            request(mode, "old", "four").await,
            Ok(Json(LoginResponse::Ok(_)))
        ));
    }
    for mode in [Some(LoginMode::Register), None] {
        let err = request(mode, "new", "abcdefé").await.unwrap_err().0;
        assert_eq!(err.code, ErrorCode::BadRequest);
        assert_eq!(err.field.as_deref(), Some("password"));
    }
    // Neither failed attempt spent the single-use invite.
    assert!(matches!(
        request(Some(LoginMode::Register), "new", "abcdefé8").await,
        Ok(Json(LoginResponse::Ok(_)))
    ));
    state.db.close().await;
    std::fs::remove_dir_all(config.data_dir)?;
    Ok(())
}
