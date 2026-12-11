//! TOTP 2FA, compatible with `apps/server/src/helpers/totp.ts`: SHA-1, six
//! digits, 30 s steps with one step of skew, the base32 secret stored
//! AES-256-GCM encrypted as `iv:tag:ciphertext` (base64) under
//! sha256(authTokenSecret), and recovery codes stored as a JSON array of
//! sha256 hex digests.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit},
};
use anyhow::{Context, Result, anyhow};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use totp_rs::{Secret, Totp};

use crate::db::sha256_hex;

const RECOVERY_CODE_COUNT: usize = 8;
const RECOVERY_CODE_ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
/// A code is valid for three steps (one of skew either side), so remember a
/// used code that long.
const REPLAY_WINDOW: Duration = Duration::from_secs(90);

fn totp(secret_base32: &str, issuer: Option<&str>, account: &str) -> Result<Totp> {
    let secret =
        Secret::try_from_base32(secret_base32).map_err(|e| anyhow!("bad TOTP secret: {e:?}"))?;
    totp_rs::Builder::new()
        .with_secret(secret)
        .with_account_name(if account.is_empty() {
            "ripcord"
        } else {
            account
        })
        .with_issuer(issuer)
        .build()
        .map_err(|e| anyhow!("building TOTP: {e:?}"))
}

/// A new 20-byte secret in base32 and its `otpauth://` URI.
pub fn new_secret(issuer: &str, account: &str) -> Result<(String, String)> {
    let secret = Secret::from(rand::random::<[u8; 20]>()).to_base32();
    let uri = totp(&secret, Some(issuer), account)?
        .to_url()
        .map_err(|e| anyhow!("building otpauth URI: {e:?}"))?;
    Ok((secret, uri))
}

/// The current code for a base32 secret.
#[cfg(test)]
pub fn current_code(secret_base32: &str) -> Result<String> {
    Ok(totp(secret_base32, None, "")?
        .generate_current()
        .to_string())
}

fn cipher(auth_secret: &str) -> Aes256Gcm {
    let key = Sha256::digest(auth_secret.as_bytes());
    Aes256Gcm::new_from_slice(&key).expect("a sha256 digest is a valid AES-256 key")
}

pub fn encrypt_secret(auth_secret: &str, secret_base32: &str) -> Result<String> {
    let iv: [u8; 12] = rand::random();
    let sealed = cipher(auth_secret)
        .encrypt(&Nonce::from(iv), secret_base32.as_bytes())
        .map_err(|_| anyhow!("encrypting TOTP secret"))?;
    let (ciphertext, tag) = sealed.split_at(sealed.len() - 16);
    Ok(format!(
        "{}:{}:{}",
        STANDARD.encode(iv),
        STANDARD.encode(tag),
        STANDARD.encode(ciphertext)
    ))
}

pub fn decrypt_secret(auth_secret: &str, stored: &str) -> Result<String> {
    let mut parts = stored.split(':').map(|part| STANDARD.decode(part));
    let (Some(iv), Some(tag), Some(ciphertext), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(anyhow!("malformed TOTP secret"));
    };
    let (iv, tag, mut sealed) = (iv?, tag?, ciphertext?);
    sealed.extend_from_slice(&tag);
    let nonce: [u8; 12] = iv.try_into().map_err(|_| anyhow!("bad TOTP IV"))?;
    let plain = cipher(auth_secret)
        .decrypt(&Nonce::from(nonce), sealed.as_slice())
        .map_err(|_| anyhow!("decrypting TOTP secret"))?;
    String::from_utf8(plain).context("TOTP secret is not UTF-8")
}

/// Eight new recovery codes and their stored form.
pub fn new_recovery_codes() -> (Vec<String>, String) {
    let codes: Vec<String> = (0..RECOVERY_CODE_COUNT)
        .map(|_| {
            rand::random::<[u8; 8]>()
                .iter()
                .map(|b| RECOVERY_CODE_ALPHABET[*b as usize % RECOVERY_CODE_ALPHABET.len()] as char)
                .collect()
        })
        .collect();
    let hashes: Vec<String> = codes.iter().map(|c| sha256_hex(c)).collect();
    (
        codes,
        serde_json::to_string(&hashes).expect("strings serialize"),
    )
}

/// If `input` matches a stored recovery code, the stored list without it.
pub fn use_recovery_code(stored: &str, input: &str) -> Option<String> {
    let mut hashes: Vec<String> = serde_json::from_str(stored).ok()?;
    let wanted = sha256_hex(&input.trim().to_lowercase());
    let index = hashes.iter().position(|h| *h == wanted)?;
    hashes.remove(index);
    Some(serde_json::to_string(&hashes).expect("strings serialize"))
}

/// Remembers accepted codes so each one signs in once.
#[derive(Default)]
pub struct ReplayGuard(Mutex<HashMap<(i64, String), Instant>>);

impl ReplayGuard {
    /// Checks `code` against the secret and consumes it.
    pub fn check(&self, user_id: i64, secret_base32: &str, code: &str) -> bool {
        let key = (user_id, code.to_string());
        let mut used = self.0.lock().expect("replay guard lock");
        let now = Instant::now();
        used.retain(|_, expiry| *expiry > now);
        if used.contains_key(&key) {
            return false;
        }
        let valid =
            totp(secret_base32, None, "").is_ok_and(|totp| totp.check_current(code).is_some());
        if valid {
            used.insert(key, now + REPLAY_WINDOW);
        }
        valid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decrypts_a_secret_encrypted_by_the_bun_server() {
        // encryptTotpSecret("JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP") with authTokenSecret "test-secret".
        let stored = "6OnIBGLb/B2MbjkD:74zHGjldDCf9Ubyo+DZ7WA==:wdO2MYuN59mNmShXeCPMTiDVs0J3sf68KIW2+zbcp00=";
        assert_eq!(
            decrypt_secret("test-secret", stored).unwrap(),
            "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP"
        );
    }

    #[test]
    fn encryption_round_trips_and_needs_the_right_key() {
        let stored = encrypt_secret("a", "JBSWY3DPEHPK3PXP").unwrap();
        assert_eq!(decrypt_secret("a", &stored).unwrap(), "JBSWY3DPEHPK3PXP");
        assert!(decrypt_secret("b", &stored).is_err());
    }

    #[test]
    fn a_code_is_accepted_once() {
        let (secret, uri) = new_secret("Ripcord", "alice").unwrap();
        assert!(uri.starts_with("otpauth://totp/"));
        let guard = ReplayGuard::default();
        let code = current_code(&secret).unwrap();
        assert!(guard.check(1, &secret, &code));
        assert!(!guard.check(1, &secret, &code));
        assert!(!guard.check(1, &secret, "000000") || code == "000000");
    }

    #[test]
    fn recovery_codes_are_single_use_and_case_insensitive() {
        let (codes, stored) = new_recovery_codes();
        assert_eq!(codes.len(), 8);
        let remaining =
            use_recovery_code(&stored, &format!(" {} ", codes[3].to_uppercase())).unwrap();
        assert!(use_recovery_code(&remaining, &codes[3]).is_none());
        assert!(use_recovery_code(&remaining, &codes[0]).is_some());
    }
}
