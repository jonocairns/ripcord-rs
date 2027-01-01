//! Access tokens, refresh tokens, and the short-lived JWTs for the 2FA steps,
//! matching `apps/server/src/http/auth-tokens.ts` and `refresh.ts`.

use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use ripcord_protocol::{ErrorBody, ErrorCode, Tokens};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    db::{now_ms, sha256_hex},
    error::{ApiError, ApiResult},
    state::AppState,
};

const ACCESS_TOKEN_TTL_SECS: i64 = 24 * 60 * 60;
pub const REFRESH_TOKEN_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// Replaying a token revoked this recently is a benign race (a retry after a
/// lost response, two tabs), so it never revokes the token's family.
const REFRESH_REUSE_GRACE_MS: i64 = 10_000;

/// The v2.8 access token payload, so tokens survive a switch in either
/// direction.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessClaims {
    pub user_id: i64,
    pub token_version: i64,
    exp: i64,
}

pub fn sign<T: Serialize>(state: &AppState, claims: &T) -> ApiResult<String> {
    let key = EncodingKey::from_secret(state.auth_secret.as_bytes())
        .map_err(|_| ApiError::internal("loading token signing key"))?;
    jsonwebtoken::encode(&Header::new(Algorithm::HS256), claims, &key)
        .map_err(|_| ApiError::internal("signing token"))
}

/// Verifies the signature and expiry. `None` for any invalid token.
pub fn verify<T: DeserializeOwned>(state: &AppState, token: &str) -> Option<T> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.leeway = 0;
    let key = DecodingKey::from_secret(state.auth_secret.as_bytes()).ok()?;
    jsonwebtoken::decode::<T>(token, &key, &validation)
        .ok()
        .map(|data| data.claims)
}

pub fn expires_in(secs: i64) -> i64 {
    now_ms() / 1000 + secs
}

pub fn verify_access(state: &AppState, token: &str) -> Option<AccessClaims> {
    verify(state, token)
}

fn new_refresh_token() -> String {
    format!("{}.{}", uuid::Uuid::now_v7(), uuid::Uuid::now_v7())
}

/// Issues a token pair, refusing if the user was banned or their credentials
/// rotated since `token_version` was read.
pub async fn issue(state: &AppState, user_id: i64, token_version: i64) -> ApiResult<Tokens> {
    let token = sign(
        state,
        &AccessClaims {
            user_id,
            token_version,
            exp: expires_in(ACCESS_TOKEN_TTL_SECS),
        },
    )?;
    let refresh_token = new_refresh_token();
    let now = now_ms();

    let mut tx = state.db.write.begin().await?;
    let current: Option<(bool, i64)> =
        sqlx::query_as("SELECT banned, token_version FROM users WHERE id = ?")
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?;
    if current != Some((false, token_version)) {
        return Err(session_invalid());
    }
    sqlx::query(
        "INSERT INTO refresh_tokens (user_id, token_hash, expires_at, created_at, updated_at) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(user_id)
    .bind(sha256_hex(&refresh_token))
    .bind(now + REFRESH_TOKEN_TTL_MS)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    Ok(Tokens {
        token,
        refresh_token,
    })
}

pub fn session_invalid() -> ApiError {
    ApiError(ErrorBody::new(
        ErrorCode::Unauthorized,
        "Your session is no longer valid. Please sign in again.",
    ))
}

/// Rotates a refresh token. Replaying a token that was rotated more than the
/// grace window ago revokes every descendant in its chain.
///
/// Inside the grace window, a replay whose replacement was never used is a
/// retry after a lost response: the unused replacement is superseded and a
/// fresh pair is chained from it, so the chain keeps exactly one live token.
/// A superseded token gets `expires_at = now`, so presenting it is refused
/// rather than treated as another retry. A replay whose replacement was
/// already used is refused without revoking anything.
pub async fn refresh(state: &AppState, refresh_token: &str) -> ApiResult<Tokens> {
    let hash = sha256_hex(refresh_token);
    let new_token = new_refresh_token();
    let new_hash = sha256_hex(&new_token);
    let now = now_ms();

    let mut tx = state.db.write.begin().await?;
    let mut live: Option<(i64, i64)> = sqlx::query_as(
        "UPDATE refresh_tokens SET revoked_at = ?, updated_at = ?
         WHERE token_hash = ? AND revoked_at IS NULL AND expires_at > ?
         RETURNING id, user_id",
    )
    .bind(now)
    .bind(now)
    .bind(&hash)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?;

    if live.is_none() {
        let revoked: Option<(Option<i64>, i64, Option<String>)> = sqlx::query_as(
            "SELECT revoked_at, expires_at, replaced_by_token_hash FROM refresh_tokens WHERE token_hash = ?",
        )
        .bind(&hash)
        .fetch_optional(&mut *tx)
        .await?;
        match revoked {
            Some((Some(revoked_at), _, _)) if now - revoked_at > REFRESH_REUSE_GRACE_MS => {
                tracing::warn!("refresh token reuse detected; revoking its family");
                revoke_family(&mut tx, &hash, now).await?;
                tx.commit().await?;
                return Err(ApiError(ErrorBody::new(
                    ErrorCode::Unauthorized,
                    "Invalid refresh token",
                )));
            }
            // A retry after a lost response: supersede the unused replacement.
            Some((Some(_), expires_at, Some(replacement))) if expires_at > now => {
                live = sqlx::query_as(
                    "UPDATE refresh_tokens SET revoked_at = ?, expires_at = ?, updated_at = ?
                     WHERE token_hash = ? AND revoked_at IS NULL AND expires_at > ?
                     RETURNING id, user_id",
                )
                .bind(now)
                .bind(now)
                .bind(now)
                .bind(&replacement)
                .bind(now)
                .fetch_optional(&mut *tx)
                .await?;
            }
            _ => {}
        }
    }

    let Some((session_id, user_id)) = live else {
        return Err(ApiError(ErrorBody::new(
            ErrorCode::Unauthorized,
            "Invalid refresh token",
        )));
    };

    let user: Option<(bool, i64)> =
        sqlx::query_as("SELECT banned, token_version FROM users WHERE id = ?")
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((false, token_version)) = user else {
        return Err(ApiError(ErrorBody::new(
            ErrorCode::Unauthorized,
            "Unauthorized",
        )));
    };
    sqlx::query(
        "INSERT INTO refresh_tokens (user_id, token_hash, expires_at, created_at, updated_at) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(user_id)
    .bind(&new_hash)
    .bind(now + REFRESH_TOKEN_TTL_MS)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE refresh_tokens SET replaced_by_token_hash = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&new_hash)
    .bind(now)
    .bind(session_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    Ok(Tokens {
        token: sign(
            state,
            &AccessClaims {
                user_id,
                token_version,
                exp: expires_in(ACCESS_TOKEN_TTL_SECS),
            },
        )?,
        refresh_token: new_token,
    })
}

pub async fn logout(state: &AppState, refresh_token: &str) -> ApiResult<()> {
    // A refresh may have finished on the server while the device was closing.
    let mut conn = state.db.write.acquire().await?;
    revoke_family(&mut conn, &sha256_hex(refresh_token), now_ms()).await
}

/// Follow only that device's rotation chain, never another login's.
async fn revoke_family(conn: &mut sqlx::SqliteConnection, hash: &str, now: i64) -> ApiResult<()> {
    sqlx::query(
        "WITH RECURSIVE family(hash) AS (
            VALUES (?) UNION SELECT replaced_by_token_hash FROM refresh_tokens
            JOIN family ON token_hash = hash WHERE replaced_by_token_hash IS NOT NULL
         ) UPDATE refresh_tokens SET revoked_at = ?, updated_at = ?
           WHERE token_hash IN (SELECT hash FROM family) AND revoked_at IS NULL",
    )
    .bind(hash)
    .bind(now)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}

/// Bumps the user's token version and revokes their refresh tokens inside
/// `tx`, so every access and refresh token issued before is dead. Returns the
/// new version.
pub async fn rotate_credentials(
    tx: &mut sqlx::SqliteConnection,
    user_id: i64,
) -> sqlx::Result<i64> {
    let now = now_ms();
    let version: i64 = sqlx::query_scalar(
        "UPDATE users SET token_version = token_version + 1, updated_at = ? WHERE id = ? RETURNING token_version",
    )
    .bind(now)
    .bind(user_id)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("UPDATE refresh_tokens SET revoked_at = ?, updated_at = ? WHERE user_id = ? AND revoked_at IS NULL")
        .bind(now)
        .bind(now)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    Ok(version)
}

#[tokio::test]
async fn replay_after_grace_revokes_only_the_retried_family() -> anyhow::Result<()> {
    let config = crate::config::Config {
        data_dir: std::env::temp_dir().join(format!("rc-refresh-{}", uuid::Uuid::now_v7())),
        listen: "127.0.0.1:0".parse()?,
        login_attempts_per_minute: 10,
        idle_timeout: std::time::Duration::from_secs(60),
        preview_test_port: None,
        trusted_proxies: vec![],
    };
    std::fs::create_dir(&config.data_dir)?;
    let db = crate::db::Db::open(&config.db_path()).await?;
    crate::seed::seed_if_empty(&db).await?;
    let state = AppState::new(&config, db).await?;
    let first = issue(&state, 1, 0).await.unwrap();
    let other_device = issue(&state, 1, 0).await.unwrap();
    let lost = refresh(&state, &first.refresh_token).await.unwrap();
    let retried = refresh(&state, &first.refresh_token).await.unwrap();
    assert!(lost.refresh_token != retried.refresh_token);
    let refused = async |token: &str| {
        assert!(
            matches!(refresh(&state, token).await, Err(ApiError(body)) if body.code == ErrorCode::Unauthorized)
        );
    };
    refused(&lost.refresh_token).await;
    let next = refresh(&state, &retried.refresh_token).await.unwrap();
    let tip = refresh(&state, &next.refresh_token).await.unwrap();
    refused(&retried.refresh_token).await;

    // Age only the original rotation. Revocation must walk through the
    // superseded response and every subsequent rotation to reach the tip.
    let age = async |ms: i64| {
        sqlx::query("UPDATE refresh_tokens SET revoked_at = ? WHERE token_hash = ?")
            .bind(now_ms() - ms)
            .bind(sha256_hex(&first.refresh_token))
            .execute(&state.db.write)
            .await
    };
    age(9_000).await?;
    refused(&first.refresh_token).await;
    let tip = refresh(&state, &tip.refresh_token).await.unwrap();
    age(11_000).await?;
    refused(&first.refresh_token).await;
    refused(&tip.refresh_token).await;
    refresh(&state, &other_device.refresh_token).await.unwrap();
    state.db.close().await;
    std::fs::remove_dir_all(config.data_dir)?;
    Ok(())
}
