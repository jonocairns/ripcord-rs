use std::time::Duration;

use reqwest::{StatusCode, header::HeaderValue};
use ripcord_protocol::{
    Empty, ErrorBody, ErrorCode, FileRef, Ready, ServerInfo, TempFile, Tokens,
    http::{LoginRequest, LoginResponse, RefreshRequest, Verify2faRequest},
};
use serde::{Serialize, de::DeserializeOwned};

use crate::diagnostics::{Action, Stage};
use crate::{Connection, Error, Events, connection};

/// How long to wait for a server to accept a connection.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a small JSON request may take in total. Uploads have no total
/// limit, so a large file on a slow link still finishes.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The HTTP side of a server: login, 2FA, token refresh, and logout.
#[derive(Debug, Clone)]
pub struct Auth {
    http: reqwest::Client,
    base_url: String,
}

impl Auth {
    /// Invalid origins produce no URLs and every request fails locally. Keep
    /// this constructor infallible for existing clients and UniFFI.
    pub fn new(base_url: &str) -> Auth {
        crate::init_tls();
        Auth {
            http: reqwest::Client::builder()
                .connect_timeout(CONNECT_TIMEOUT)
                .https_only(!cfg!(feature = "test-loopback"))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("building the Ripcord HTTP client"),
            base_url: crate::server_origin(base_url).unwrap_or_default(),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub async fn info(&self) -> Result<ServerInfo, Error> {
        let request = self.http.get(self.url("/info")).timeout(REQUEST_TIMEOUT);
        execute(request, &Action::local("/info"), Stage::Request).await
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
        self.refresh_for(refresh_token, &Action::local("/refresh"))
            .await
    }

    pub(crate) async fn refresh_for(&self, token: &str, action: &Action) -> Result<Tokens, Error> {
        let request = self
            .http
            .post(self.url("/refresh"))
            .json(&refresh_body(token))
            .timeout(REQUEST_TIMEOUT);
        execute(request, action, Stage::Refresh).await
    }

    pub async fn logout(&self, refresh_token: &str) -> Result<(), Error> {
        let _: Empty = self.post("/logout", &refresh_body(refresh_token)).await?;
        Ok(())
    }

    /// Uploads a file as a temporary file, to attach with `messages.send` or
    /// use as an emoji, avatar, banner, or logo within 5 minutes.
    pub async fn upload(
        &self,
        access_token: &str,
        file_name: &str,
        bytes: Vec<u8>,
    ) -> Result<TempFile, Error> {
        self.upload_for(access_token, file_name, bytes, &Action::local("/upload"))
            .await
    }

    pub(crate) async fn upload_for(
        &self,
        access_token: &str,
        file_name: &str,
        bytes: Vec<u8>,
        action: &Action,
    ) -> Result<TempFile, Error> {
        let name: String = file_name
            .bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || b"-_.~ ".contains(&b) {
                    (b as char).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect();
        let request = self
            .http
            .post(self.url("/upload"))
            .header("x-token", sensitive_token(access_token)?)
            .header("x-file-name", name)
            .body(bytes);
        execute(request, action, Stage::Transfer).await
    }

    /// The full URL of a stored file, without credentials.
    pub fn file_url(&self, file: &FileRef) -> String {
        self.url(&file.path())
    }

    /// Stream only this server's files, never a redirect or its response body.
    pub async fn download(&self, url: &str) -> Result<reqwest::Response, Error> {
        if self.base_url.is_empty()
            || !url
                .strip_prefix(&self.base_url)
                .is_some_and(|path| path.starts_with('/'))
        {
            return Err(Error::Protocol("Invalid file origin".into()));
        }
        let response = self.http.get(url).send().await?.error_for_status()?;
        if !response.status().is_success() {
            return Err(Error::Protocol("Unexpected file response".into()));
        }
        Ok(response)
    }

    pub(crate) fn attachment(
        &self,
        url: &str,
        token: &str,
    ) -> Result<reqwest::RequestBuilder, Error> {
        let parsed = reqwest::Url::parse(url)
            .map_err(|_| Error::Protocol("Invalid attachment URL".into()))?;
        if parsed.origin().ascii_serialization() != self.base_url
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
            || !parsed
                .path()
                .strip_prefix("/public/")
                .is_some_and(|name| !name.is_empty() && !name.contains('/'))
        {
            return Err(Error::Protocol("Invalid attachment URL".into()));
        }
        Ok(self
            .http
            .get(parsed)
            .header("x-token", sensitive_token(token)?))
    }

    /// Opens the WebSocket and waits for the `ready` snapshot. Fails with
    /// [`Error::Closed`] when the server refuses the token or the account.
    pub async fn connect(&self, access_token: &str) -> Result<(Connection, Ready, Events), Error> {
        connection::connect(
            &self.base_url,
            access_token,
            None,
            &Action::local("connect"),
        )
        .await
    }

    /// [`Auth::connect`] as one client instance. Every connection with the
    /// same `instance_id` may take back the voice seat an earlier one holds,
    /// even while that socket has not closed yet. [`crate::Client`] uses one
    /// id for all its reconnects.
    pub async fn connect_as(
        &self,
        access_token: &str,
        instance_id: &str,
    ) -> Result<(Connection, Ready, Events), Error> {
        connection::connect(
            &self.base_url,
            access_token,
            Some(instance_id),
            &Action::local("connect"),
        )
        .await
    }

    fn url(&self, path: &str) -> String {
        if self.base_url.is_empty() {
            return String::new();
        }
        format!("{}{path}", self.base_url)
    }

    async fn post<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &'static str,
        body: &B,
    ) -> Result<T, Error> {
        let request = self.http.post(self.url(path)).json(body);
        execute(
            request.timeout(REQUEST_TIMEOUT),
            &Action::local(path),
            Stage::Authenticate,
        )
        .await
    }
}

async fn execute<T: DeserializeOwned>(
    request: reqwest::RequestBuilder,
    action: &Action,
    stage: Stage,
) -> Result<T, Error> {
    let result = async {
        let response = request
            .header("traceparent", action.traceparent())
            .send()
            .await?;
        decode(response).await
    }
    .await;
    action.result(stage, &result);
    result
}

fn sensitive_token(token: &str) -> Result<HeaderValue, Error> {
    let mut header =
        HeaderValue::from_str(token).map_err(|_| Error::Protocol("Invalid token".into()))?;
    header.set_sensitive(true);
    Ok(header)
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
    if status.is_redirection() {
        return Err(Error::Protocol(
            "Use the final HTTPS server address instead of a redirect.".into(),
        ));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_same_origin_files_receive_a_redacted_header() {
        let auth = Auth::new("https://chat.example");
        for url in [
            "https://chat.example.other/public/movie.mp4",
            "https://chat.example@other.example/public/movie.mp4",
            "https://chat.example:8443/public/movie.mp4",
            "http://chat.example/public/movie.mp4",
            "https://chat.example/public/%2e%2e/login",
            "https://chat.example/public/movie.mp4?accessToken=old",
        ] {
            assert!(auth.attachment(url, "secret").is_err());
        }
        let url = "https://chat.example/public/movie%201.mp4";
        let request = auth.attachment(url, "secret").unwrap().build().unwrap();
        assert_eq!(request.url().as_str(), url);
        assert_eq!(request.headers()["x-token"], "secret");
        assert!(!format!("{request:?}").contains("secret"));
    }
}
