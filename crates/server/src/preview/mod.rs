//! Best-effort cards. A full queue or a failed fetch leaves the link alone.

mod fetch;
mod parse;

use std::{sync::Weak, time::Duration};

use axum::{
    extract::{Query, State},
    http::{StatusCode, header},
    response::IntoResponse,
};
use futures_util::{StreamExt, stream};
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use sha2::Sha256;
use tokio::sync::{Semaphore, mpsc};
use url::{Url, form_urlencoded};

use crate::{
    chat,
    client_ip::ClientIp,
    error::ApiError,
    state::{AppState, SharedState},
};
pub use parse::{first_link, from_metadata};

fn web_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && url.as_str().len() <= 4096
}

pub struct Job {
    id: i64,
    url: String,
}

pub struct Previews {
    jobs: mpsc::Sender<Job>,
    fetcher: fetch::Fetcher,
    images: Semaphore,
}

impl Previews {
    pub fn new(test_port: Option<u16>) -> reqwest::Result<(Self, mpsc::Receiver<Job>)> {
        let (jobs, rx) = mpsc::channel(32);
        Ok((
            Self {
                jobs,
                fetcher: fetch::Fetcher::new(test_port)?,
                images: Semaphore::new(16),
            },
            rx,
        ))
    }

    pub fn enqueue(&self, id: i64, url: String) {
        let _ = self.jobs.try_send(Job { id, url });
    }
}

pub async fn run(state: Weak<AppState>, jobs: mpsc::Receiver<Job>) {
    stream::unfold(jobs, |mut rx| async { Some((rx.recv().await?, rx)) })
        .for_each_concurrent(4, |job| async {
            if let Some(state) = state.upgrade()
                && update(&state, job).await.is_err()
            {
                tracing::warn!(code = "preview_failed", "updating link preview");
            }
        })
        .await;
}

async fn update(state: &AppState, job: Job) -> sqlx::Result<()> {
    let url = Url::parse(&job.url).expect("first_link parsed the URL");
    let Some(page) = state.previews.fetcher.get(url, false).await else {
        return Ok(());
    };
    let Some(metadata) = parse::metadata(&job.url, &page.url, &page.body) else {
        return Ok(());
    };

    // Compare links rather than timestamps: a text-only edit while fetching
    // must still get its card. Never hold the lock over a network request.
    let _guard = state.message_updates.lock().await;
    let Some(row) = chat::message_row(&state.db.read, job.id).await? else {
        return Ok(());
    };
    if row.preview_removed
        || row.metadata.is_some()
        || row.content.as_deref().and_then(first_link).as_ref() != Some(&job.url)
    {
        return Ok(());
    }
    sqlx::query("UPDATE messages SET metadata = ? WHERE id = ?")
        .bind(metadata)
        .bind(job.id)
        .execute(&state.db.write)
        .await?;
    chat::publish_update(state, job.id).await?;
    Ok(())
}

fn image_mac(secret: &str, message_id: i64, url: &str) -> Hmac<Sha256> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes any key length");
    mac.update(b"preview-image:");
    mac.update(&message_id.to_be_bytes());
    mac.update(url.as_bytes());
    mac
}

fn image_path(secret: &str, message_id: i64, url: &str) -> String {
    let sig = hex::encode(image_mac(secret, message_id, url).finalize().into_bytes());
    let encoded: String = form_urlencoded::byte_serialize(url.as_bytes()).collect();
    format!("/preview-image?url={encoded}&messageId={message_id}&sig={sig}")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageQuery {
    url: String,
    message_id: i64,
    sig: String,
}

pub async fn image(
    State(state): State<SharedState>,
    ClientIp(ip): ClientIp,
    Query(q): Query<ImageQuery>,
) -> axum::response::Result<impl IntoResponse> {
    state.limits.preview_image_ip.check(
        &format!("ip:{ip}"),
        "Too many preview image requests. Please try again shortly.",
    )?;
    let sig = hex::decode(q.sig).map_err(|_| StatusCode::FORBIDDEN)?;
    image_mac(&state.auth_secret, q.message_id, &q.url)
        .verify_slice(&sig)
        .map_err(|_| StatusCode::FORBIDDEN)?;
    let url = Url::parse(&q.url).map_err(|_| StatusCode::BAD_REQUEST)?;
    let _permit = tokio::time::timeout(Duration::from_secs(10), state.previews.images.acquire())
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .expect("image semaphore is never closed");
    // A queued request may outlive the card that signed it.
    let active: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM messages WHERE id = ? AND metadata IS NOT NULL AND preview_removed = 0)",
    )
    .bind(q.message_id)
    .fetch_one(&state.db.read)
    .await
    .map_err(ApiError::from)?;
    if !active {
        return Err(StatusCode::NOT_FOUND.into());
    }
    let resource = state
        .previews
        .fetcher
        .get(url, true)
        .await
        .ok_or(StatusCode::BAD_GATEWAY)?;
    let bytes = resource.body;
    let valid = match resource.mime.as_str() {
        "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => bytes.starts_with(b"\xff\xd8\xff"),
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "image/webp" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
        _ => false,
    };
    if !valid {
        return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE.into());
    }
    Ok((
        [
            (header::CONTENT_TYPE, resource.mime),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
            (header::CACHE_CONTROL, "private, max-age=604800".into()),
        ],
        bytes,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, db::Db, seed};
    use futures_util::FutureExt;

    #[tokio::test]
    async fn image_queue_checks_removal_and_limits_each_ip() -> anyhow::Result<()> {
        let config = Config {
            data_dir: std::env::temp_dir().join(format!("rc-preview-{}", uuid::Uuid::now_v7())),
            listen: "127.0.0.1:0".parse()?,
            login_attempts_per_minute: 5,
            idle_timeout: Duration::from_secs(60),
            preview_test_port: None,
            trusted_proxies: vec![],
        };
        std::fs::create_dir(&config.data_dir)?;
        let db = Db::open(&config.db_path()).await?;
        seed::seed_if_empty(&db).await?;
        let state = AppState::new(&config, db).await?;
        sqlx::query("UPDATE messages SET metadata = '[{}]' WHERE id = 1")
            .execute(&state.db.write)
            .await?;
        let path = image_path(&state.auth_secret, 1, "http://127.0.0.1/image");
        let uri = path.parse()?;
        let request = |ip, uri| {
            image(
                State(state.clone()),
                ClientIp(ip),
                Query::try_from_uri(uri).unwrap(),
            )
        };
        let ip = "192.0.2.1".parse()?;
        let other = "192.0.2.2".parse()?;
        let changed = path.replace("messageId=1", "messageId=2").parse()?;
        assert_eq!(
            request(ip, &changed).await.into_response().status(),
            StatusCode::FORBIDDEN
        );

        let all = state.previews.images.acquire_many(16).await?;
        tokio::time::pause();
        let mut timed = std::pin::pin!(request(ip, &uri));
        assert!(timed.as_mut().now_or_never().is_none());
        tokio::time::advance(Duration::from_secs(9)).await;
        assert!(timed.as_mut().now_or_never().is_none());
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(
            timed.await.into_response().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        tokio::time::resume();

        let mut queued = std::pin::pin!(request(ip, &uri));
        assert!(queued.as_mut().now_or_never().is_none());
        sqlx::query("UPDATE messages SET preview_removed = 1 WHERE id = 1")
            .execute(&state.db.write)
            .await?;
        drop(all);
        assert_eq!(queued.await.into_response().status(), StatusCode::NOT_FOUND);

        for _ in 0..120 {
            assert_eq!(
                request(other, &uri).await.into_response().status(),
                StatusCode::NOT_FOUND
            );
        }
        let limited = request(other, &uri).await.into_response();
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(limited.headers().contains_key(header::RETRY_AFTER));
        assert_eq!(
            request(ip, &uri).await.into_response().status(),
            StatusCode::NOT_FOUND
        );
        state.db.close().await;
        std::fs::remove_dir_all(config.data_dir)?;
        Ok(())
    }
}
