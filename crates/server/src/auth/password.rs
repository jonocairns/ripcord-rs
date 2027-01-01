//! Password hashes in the v2.8 format: `argon2$` followed by an argon2id PHC
//! string. Older rows hold a bare PHC string or a hex SHA-256; both verify, and
//! login rewrites them in the current format.

use anyhow::Result;
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use ripcord_protocol::ErrorCode;

use crate::error::{ApiError, ApiResult};

const PREFIX: &str = "argon2$";

/// Only when choosing an account password, never for sign-in, hash upgrades
/// or the shared server password.
pub fn validate_new(field: &str, password: &str) -> ApiResult<()> {
    if !(8..=128).contains(&password.chars().count()) {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            field,
            "Use an account password of 8 to 128 characters.",
        ));
    }
    Ok(())
}

/// Hashes with argon2id at the crate's default (OWASP) cost. The old server
/// verifies these, since the PHC string carries its own parameters.
pub async fn hash(password: String) -> Result<String> {
    tokio::task::spawn_blocking(move || {
        let phc = Argon2::default()
            .hash_password(password.as_bytes())
            .map_err(|e| anyhow::anyhow!("hashing password: {e}"))?;
        Ok(format!("{PREFIX}{phc}"))
    })
    .await?
}

pub async fn verify(password: String, stored: String) -> bool {
    tokio::task::spawn_blocking(move || verify_sync(&password, &stored))
        .await
        .unwrap_or(false)
}

fn verify_sync(password: &str, stored: &str) -> bool {
    let phc = stored.strip_prefix(PREFIX).unwrap_or(stored);
    if phc.starts_with("$argon2") {
        return PasswordHash::new(phc).is_ok_and(|parsed| {
            Argon2::default()
                .verify_password(password.as_bytes(), &parsed)
                .is_ok()
        });
    }
    // Legacy unsalted SHA-256 hex.
    let candidate = crate::db::sha256_hex(password);
    candidate.len() == stored.len()
        && candidate
            .bytes()
            .zip(stored.bytes())
            .fold(0u8, |diff, (a, b)| diff | (a ^ b))
            == 0
}

/// Whether a stored hash is in the current format.
pub fn is_current(stored: &str) -> bool {
    stored.starts_with(PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn verifies_bun_and_legacy_password_hashes() -> Result<()> {
        use sqlx::{ConnectOptions, sqlite::SqliteConnectOptions};

        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../e2e/fixtures/v2.8/fixture.json"))?;
        let user = &fixture["users"][0];
        let password = user["password"].as_str().unwrap();
        let mut db = SqliteConnectOptions::new()
            .filename("../e2e/fixtures/v2.8/db.sqlite")
            .immutable(true)
            .connect()
            .await?;
        let stored: String = sqlx::query_scalar("SELECT password FROM users WHERE identity = ?")
            .bind(user["identity"].as_str().unwrap())
            .fetch_one(&mut db)
            .await?;
        assert!(verify_sync(password, &stored));
        assert!(!verify_sync(&format!("{password}!"), &stored));
        let bare = stored.strip_prefix(PREFIX).unwrap();
        assert!(!is_current(bare));
        assert!(verify_sync(password, bare));

        // SHA-256 of Alice's fixture password, computed independently of the verifier.
        let legacy = "87fa5379541d3f2c49575bc9d6946889a3da58d9594d2cd5e66a81224420e14e";
        assert!(verify_sync(password, legacy));
        assert!(!verify_sync(&format!("{password}!"), legacy));
        Ok(())
    }

    #[tokio::test]
    async fn new_hashes_are_prefixed_and_verify() {
        let password = hex::encode(rand::random::<[u8; 16]>());
        let stored = hash(password.clone()).await.unwrap();
        assert!(is_current(&stored));
        assert!(verify(password.clone(), stored.clone()).await);
        assert!(!verify(password[1..].into(), stored).await);
    }
}
