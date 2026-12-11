//! Password hashes in the v2.8 format: `argon2$` followed by an argon2id PHC
//! string. Older rows hold a bare PHC string or a hex SHA-256; both verify, and
//! login rewrites them in the current format.

use anyhow::Result;
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};

const PREFIX: &str = "argon2$";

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

    #[test]
    fn verifies_a_hash_written_by_bun_password() {
        // Bun.password.hash("hunter22", { algorithm: "argon2id" }), as v2.8 stores it.
        let stored = "argon2$$argon2id$v=19$m=65536,t=2,p=1$OmwF8mRdtuAvpqIJWRGPZRpzJ8LTbGDdGsgyBGDDAyY$UmDSjxMaFSxuDRF/YHY7Qr0d2WWBcM/rpj/YdFEKMbw";
        assert!(verify_sync("hunter22", stored));
        assert!(!verify_sync("hunter23", stored));
        assert!(!is_current("$argon2id$v=19$m=65536,t=2,p=1$abc$def"));
    }

    #[test]
    fn verifies_legacy_sha256_hashes() {
        let stored = crate::db::sha256_hex("legacy-pass");
        assert!(verify_sync("legacy-pass", &stored));
        assert!(!verify_sync("legacy-pas", &stored));
    }

    #[tokio::test]
    async fn new_hashes_are_prefixed_and_verify() {
        let stored = hash("correct horse".into()).await.unwrap();
        assert!(is_current(&stored));
        assert!(verify("correct horse".into(), stored.clone()).await);
        assert!(!verify("wrong horse".into(), stored).await);
    }
}
