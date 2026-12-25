//! Token-authenticated APNs. Neither request URLs nor transport errors are safe to log.

use std::{env, sync::Mutex, time::Duration};

use jsonwebtoken::{Algorithm, EncodingKey, Header};
use reqwest::{Client, StatusCode, redirect::Policy};
use rustls_pki_types::{PrivatePkcs8KeyDer, pem::PemObject};
use serde_json::{Value, json};

use crate::db::now_ms;

struct Provider {
    team: String,
    header: Header,
    key: EncodingKey,
    cached: Mutex<(i64, String)>,
}

impl Provider {
    fn token(&self) -> Option<String> {
        let now = now_ms() / 1000;
        let mut cached = self.cached.lock().expect("APNs token lock");
        if now >= cached.0 {
            let claims = json!({"iss": self.team, "iat": now});
            *cached = (
                now + 45 * 60,
                jsonwebtoken::encode(&self.header, &claims, &self.key).ok()?,
            );
        }
        Some(cached.1.clone())
    }
}

pub(super) struct Apns {
    client: Client,
    origin: String,
    topic: String,
    provider: Option<Provider>,
}

impl Apns {
    pub fn load(loopback: bool) -> Option<Self> {
        // The simulator uses port zero (discard). The server suite owns an
        // HTTP/2 receiver on loopback. Never pass credentials to either.
        if let Ok(port) = env::var("RIPCORD_E2E_APNS_PORT") {
            return if cfg!(debug_assertions) && loopback {
                let port = port.parse::<u16>().ok()?;
                Self::new(
                    format!("http://127.0.0.1:{port}"),
                    "test.ripcord".into(),
                    None,
                )
            } else {
                None
            };
        }
        if cfg!(test)
            || [
                "RIPCORD_APNS_KEY_PATH",
                "RIPCORD_APNS_TEAM_ID",
                "RIPCORD_APNS_KEY_ID",
            ]
            .iter()
            .all(|key| env::var_os(key).is_none())
        {
            return None;
        }
        let sender = Self::configured();
        if sender.is_none() {
            tracing::warn!(
                "Voice alerts disabled: check APNs signing key, key ID, team ID and topic"
            );
        }
        sender
    }

    fn configured() -> Option<Self> {
        let team = env::var("RIPCORD_APNS_TEAM_ID").ok()?;
        let key_id = env::var("RIPCORD_APNS_KEY_ID").ok()?;
        let topic = env::var("RIPCORD_APNS_TOPIC").unwrap_or_else(|_| "nz.ripcord.Ripcord".into());
        if team.trim().is_empty() || key_id.trim().is_empty() || topic.trim().is_empty() {
            return None;
        }
        let key = PrivatePkcs8KeyDer::from_pem_file(env::var_os("RIPCORD_APNS_KEY_PATH")?).ok()?;
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(key_id);
        let provider = Provider {
            team,
            header,
            key: EncodingKey::from_ec_der(key.secret_pkcs8_der()),
            cached: Mutex::default(),
        };
        provider.token()?; // Validate the P-256 key before advertising support.
        let origin = if env::var("RIPCORD_APNS_SANDBOX").as_deref() == Ok("1") {
            "https://api.sandbox.push.apple.com"
        } else {
            "https://api.push.apple.com"
        };
        Self::new(origin.into(), topic, Some(provider))
    }

    fn new(origin: String, topic: String, provider: Option<Provider>) -> Option<Self> {
        let client = Client::builder()
            .http2_prior_knowledge()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .ok()?;
        Some(Self {
            client,
            origin,
            topic,
            provider,
        })
    }

    pub async fn send(&self, device: &str, body: Value, expiry: i64) -> Option<StatusCode> {
        let bearer = match &self.provider {
            Some(provider) => provider.token()?,
            None if self.origin.ends_with(":0") => return Some(StatusCode::OK),
            None => "synthetic".into(),
        };
        let response = self
            .client
            .post(format!("{}/3/device/{device}", self.origin))
            .bearer_auth(bearer)
            .header("apns-topic", &self.topic)
            .header("apns-push-type", "alert")
            .header("apns-expiration", expiry.to_string())
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .ok()?;
        Some(response.status())
    }
}
