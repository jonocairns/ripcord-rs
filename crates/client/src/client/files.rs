use crate::{
    Auth,
    diagnostics::{Action, Reason, Stage},
};
use reqwest::{Response, StatusCode, header};
use ripcord_protocol::{ErrorCode, FileRef, TempFile};

use super::{Client, Error};

impl Client {
    /// Use a fresh pool on retry: a refused upload can leave an unread body.
    pub async fn upload(&self, name: &str, bytes: Vec<u8>) -> Result<TempFile, Error> {
        let action = self.action("/upload", None);
        let used = self.tokens();
        let auth = || Auth::new(self.shared.auth.base_url());
        match auth()
            .upload_for(&used.token, name, bytes.clone(), &action)
            .await
        {
            Err(Error::Api(body)) if body.code == ErrorCode::Unauthorized => {
                let current = self.refresh_for(&used, &action).await?;
                action.retry();
                auth()
                    .upload_for(&current.token, name, bytes, &action)
                    .await
            }
            other => other,
        }
    }

    /// Stream an attachment from this session's server. Each request, including
    /// every seek, uses current credentials. A permission denial isn't expiry.
    pub async fn download(&self, url: &str) -> Result<Response, Error> {
        self.download_for(url, &self.action("/public/{name}", None))
            .await
    }

    pub async fn download_for(&self, url: &str, action: &Action) -> Result<Response, Error> {
        let response = self.fetch(url, None, action).await;
        action.result(Stage::Headers, &response);
        response
    }

    async fn fetch(
        &self,
        url: &str,
        range: Option<&str>,
        action: &Action,
    ) -> Result<Response, Error> {
        let request = |token: &str| {
            let mut request = self
                .shared
                .auth
                .attachment(url, token)?
                .header("traceparent", action.traceparent());
            if let Some(range) = range {
                request = request.header(header::RANGE, range);
            }
            Ok::<_, Error>(request)
        };
        let used = self.tokens();
        let mut response = request(&used.token)?.send().await?;
        if response.status() == StatusCode::UNAUTHORIZED {
            action.stage(Stage::Headers, Reason::Unauthorized);
            let current = self.refresh_for(&used, action).await?;
            action.retry();
            response = request(&current.token)?.send().await?;
        }
        let response = response.error_for_status()?;
        let expected = if range.is_some() {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        };
        if response.status() != expected {
            return Err(Error::Protocol("Unexpected attachment response".into()));
        }
        Ok(response)
    }

    /// A media decoder must never receive the start of the file in place of
    /// a seek, or buffer an entire video when a proxy ignores Range.
    pub async fn read_attachment_range(
        &self,
        file: &FileRef,
        offset: i64,
        count: u32,
    ) -> Result<Vec<u8>, Error> {
        if offset < 0 || offset >= file.size || count == 0 || i64::from(count) > file.size - offset
        {
            return Err(Error::Protocol("Invalid attachment range".into()));
        }
        let end = offset + i64::from(count) - 1;
        let url = self.shared.auth.file_url(file);
        let action = self.action("/public/{name}", None);
        let response = self
            .fetch(&url, Some(&format!("bytes={offset}-{end}")), &action)
            .await;
        if response.is_err() {
            action.result(Stage::Headers, &response);
        }
        let response = response?;
        let expected = format!("bytes {offset}-{end}/{}", file.size);
        if response.content_length() != Some(u64::from(count))
            || response
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                != Some(&expected)
        {
            action.stage(Stage::Transfer, Reason::Protocol);
            return Err(Error::Protocol("Unexpected attachment range".into()));
        }
        let result = response.bytes().await.map_err(Error::from);
        // AVFoundation can request thousands of ranges. The loader reports
        // the first successful read once, regardless of concurrent seeks.
        if result.is_err() {
            action.result(Stage::Transfer, &result);
        }
        Ok(result?.to_vec())
    }
}
