use reqwest::{Response, StatusCode, header};
use ripcord_protocol::FileRef;

use super::{Client, Error};

impl Client {
    /// Stream an attachment from this session's server. Each request, including
    /// every seek, uses current credentials. A permission denial isn't expiry.
    pub async fn download(&self, url: &str) -> Result<Response, Error> {
        self.fetch(url, None).await
    }

    async fn fetch(&self, url: &str, range: Option<&str>) -> Result<Response, Error> {
        let request = |token: &str| {
            let mut request = self.shared.auth.attachment(url, token)?;
            if let Some(range) = range {
                request = request.header(header::RANGE, range);
            }
            Ok::<_, Error>(request)
        };
        let used = self.tokens();
        let mut response = request(&used.token)?.send().await?;
        if response.status() == StatusCode::UNAUTHORIZED {
            let current = self.refresh_if_current(&used).await?;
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
        let response = self
            .fetch(&url, Some(&format!("bytes={offset}-{end}")))
            .await?;
        let expected = format!("bytes {offset}-{end}/{}", file.size);
        if response.content_length() != Some(u64::from(count))
            || response
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                != Some(&expected)
        {
            return Err(Error::Protocol("Unexpected attachment range".into()));
        }
        Ok(response.bytes().await?.to_vec())
    }
}
