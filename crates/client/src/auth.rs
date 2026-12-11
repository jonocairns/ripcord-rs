use reqwest::StatusCode;
use ripcord_protocol::{
    Empty, ErrorBody, ErrorCode, Ready, ServerInfo, Tokens,
    http::{LoginRequest, LoginResponse, RefreshRequest, Verify2faRequest},
};
use serde::{Serialize, de::DeserializeOwned};

use crate::{Connection, Error, Events, connection};

/// The HTTP side of a server: login, 2FA, token refresh, and logout.
#[derive(Debug, Clone)]
pub struct Auth {
    http: reqwest::Client,
    base_url: String,
}

impl Auth {
    /// `base_url` is the server's HTTP origin, such as `https://chat.example.com`.
    pub fn new(base_url: &str) -> Auth {
        Auth {
            http: reqwest::Client::new(),
            base_url: base_url.trim_end_matches('/').to_string(),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub async fn info(&self) -> Result<ServerInfo, Error> {
        decode(self.http.get(self.url("/info")).send().await?).await
    }

    /// Signs in, registering the identity if it is new and the server allows it.
    pub async fn login(&self, request: &LoginRequest) -> Result<LoginResponse, Error> {
        self.post("/login", request).await
    }

    pub async fn verify_2fa(&self, request: &Verify2faRequest) -> Result<Tokens, Error> {
        self.post("/verify-2fa", request).await
    }

    /// Trades a refresh token for a new pair. Each refresh token works once.
    pub async fn refresh(&self, refresh_token: &str) -> Result<Tokens, Error> {
        self.post("/refresh", &refresh_body(refresh_token)).await
    }

    pub async fn logout(&self, refresh_token: &str) -> Result<(), Error> {
        let _: Empty = self.post("/logout", &refresh_body(refresh_token)).await?;
        Ok(())
    }

    /// Opens the WebSocket and waits for the `ready` snapshot. Fails with
    /// [`Error::Closed`] when the server refuses the token or the account.
    pub async fn connect(&self, access_token: &str) -> Result<(Connection, Ready, Events), Error> {
        connection::connect(&self.base_url, access_token).await
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    async fn post<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, Error> {
        decode(self.http.post(self.url(path)).json(body).send().await?).await
    }
}

fn refresh_body(refresh_token: &str) -> RefreshRequest {
    RefreshRequest {
        refresh_token: refresh_token.to_string(),
    }
}

async fn decode<T: DeserializeOwned>(response: reqwest::Response) -> Result<T, Error> {
    let status = response.status();
    if status.is_success() {
        return Ok(response.json().await?);
    }
    let text = response.text().await?;
    Err(Error::Api(serde_json::from_str(&text).unwrap_or_else(
        |_| {
            let code = match status {
                StatusCode::BAD_REQUEST | StatusCode::PAYLOAD_TOO_LARGE => ErrorCode::BadRequest,
                StatusCode::UNAUTHORIZED => ErrorCode::Unauthorized,
                StatusCode::FORBIDDEN => ErrorCode::Forbidden,
                StatusCode::NOT_FOUND => ErrorCode::NotFound,
                StatusCode::TOO_MANY_REQUESTS => ErrorCode::RateLimited,
                _ => ErrorCode::Internal,
            };
            ErrorBody::new(code, format!("HTTP {status}: {text}"))
        },
    )))
}
