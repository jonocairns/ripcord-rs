//! FCM HTTP v1. The server key is never sent; only the signed assertion goes
//! to Google's fixed token endpoint. Do not log provider bodies or errors.
use std::{env, time::Duration};

use jsonwebtoken::{Algorithm, EncodingKey, Header};
use reqwest::{Client, StatusCode, redirect::Policy};
use rustls_pki_types::{PrivatePkcs8KeyDer, pem::PemObject};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::db::now_ms;

const OAUTH: &str = "https://oauth2.googleapis.com/token";

#[derive(Deserialize)]
struct Account {
    project_id: String,
    client_email: String,
    private_key: String,
    private_key_id: String,
}

struct Provider {
    email: String,
    header: Header,
    key: EncodingKey,
    cached: Mutex<(i64, Option<String>)>,
}

impl Provider {
    fn assertion(&self, now: i64) -> Option<String> {
        let claims = json!({
            "iss": self.email, "iat": now, "exp": now + 3600, "aud": OAUTH,
            "scope": "https://www.googleapis.com/auth/firebase.messaging",
        });
        jsonwebtoken::encode(&self.header, &claims, &self.key).ok()
    }
}

pub(super) struct Fcm {
    client: Client,
    endpoint: String,
    provider: Option<Provider>,
}

impl Fcm {
    pub fn load(loopback: bool) -> Option<Self> {
        if let Ok(port) = env::var("RIPCORD_E2E_FCM_PORT") {
            if !cfg!(debug_assertions) || !loopback {
                return None;
            }
            let port = port.parse::<u16>().ok()?;
            return Self::new(
                format!("http://127.0.0.1:{port}/v1/projects/test/messages:send"),
                None,
            );
        }
        if cfg!(test) {
            return None;
        }
        let path = env::var_os("RIPCORD_FCM_KEY_PATH")?;
        let sender = std::fs::File::open(path)
            .ok()
            .and_then(|file| serde_json::from_reader(file).ok())
            .and_then(Self::configured);
        if sender.is_none() {
            tracing::warn!("Android notifications disabled: check the FCM service account file");
        }
        sender
    }

    fn configured(account: Account) -> Option<Self> {
        let project = account.project_id;
        if project.is_empty()
            || !project
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            || account.client_email.is_empty()
            || account.private_key_id.is_empty()
        {
            return None;
        }
        let der = PrivatePkcs8KeyDer::from_pem_slice(account.private_key.as_bytes()).ok()?;
        let info = pkcs8::PrivateKeyInfoRef::try_from(der.secret_pkcs8_der()).ok()?;
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some(account.private_key_id);
        let provider = Provider {
            email: account.client_email,
            header,
            key: EncodingKey::from_rsa_der(info.private_key.as_bytes()),
            cached: Mutex::default(),
        };
        provider.assertion(now_ms() / 1000)?;
        Self::new(
            format!("https://fcm.googleapis.com/v1/projects/{project}/messages:send"),
            Some(provider),
        )
    }

    fn new(endpoint: String, provider: Option<Provider>) -> Option<Self> {
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .ok()?;
        Some(Self {
            client,
            endpoint,
            provider,
        })
    }

    // Refresh before taking the visibility lock. One exchange per batch even
    // during an outage, rather than a five-second timeout per device.
    pub async fn bearer(&self) -> Option<String> {
        #[derive(Deserialize)]
        struct Token {
            access_token: String,
            expires_in: i64,
        }

        let Some(provider) = &self.provider else {
            return Some("synthetic".into());
        };
        let mut cached = provider.cached.lock().await;
        let now = now_ms() / 1000;
        if cached.0 > now {
            return cached.1.clone();
        }
        *cached = (now + 30, None);
        let assertion = provider.assertion(now)?;
        let result = self
            .client
            .post(OAUTH)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", &assertion),
            ])
            .send()
            .await;
        let token = match result.and_then(|r| r.error_for_status()) {
            Ok(response) => response.json::<Token>().await.ok(),
            Err(_) => None,
        };
        let Some(token) = token else {
            tracing::warn!("FCM authorization failed");
            return None;
        };
        *cached = (now + token.expires_in - 60, Some(token.access_token));
        cached.1.clone()
    }

    pub async fn send(
        &self,
        bearer: &str,
        device: &str,
        data: Value,
        expiry: i64,
    ) -> Option<StatusCode> {
        let ttl = expiry - now_ms() / 1000;
        if ttl <= 0 {
            return None;
        }
        let response = self
            .client
            .post(&self.endpoint)
            .bearer_auth(bearer)
            .json(&json!({"message": {
                "token": device, "data": data,
                "android": {"priority": "HIGH", "ttl": format!("{ttl}s")},
            }}))
            .send()
            .await
            .ok()?;
        let status = response.status();
        // A missing project or a bad payload is not a stale registration.
        if status == StatusCode::NOT_FOUND {
            let body = response.json::<Value>().await.ok()?;
            if body["error"]["details"].as_array()?.iter().any(|d| {
                d["@type"] == "type.googleapis.com/google.firebase.fcm.v1.FcmError"
                    && d["errorCode"] == "UNREGISTERED"
            }) {
                return Some(StatusCode::GONE);
            }
        }
        Some(status)
    }
}
