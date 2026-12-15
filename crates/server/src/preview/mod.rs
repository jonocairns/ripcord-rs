//! Best-effort cards. A full queue or a failed fetch leaves the link alone.

mod fetch;
mod parse;

use std::sync::Weak;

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
                && let Err(error) = update(&state, job).await
            {
                tracing::warn!(%error, "updating link preview");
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

fn image_mac(secret: &str, url: &str) -> Hmac<Sha256> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes any key length");
    mac.update(b"preview-image:");
    mac.update(url.as_bytes());
    mac
}

fn image_path(secret: &str, url: &str) -> String {
    let sig = hex::encode(image_mac(secret, url).finalize().into_bytes());
    let encoded: String = form_urlencoded::byte_serialize(url.as_bytes()).collect();
    format!("/preview-image?url={encoded}&sig={sig}")
}

#[derive(Deserialize)]
pub struct ImageQuery {
    url: String,
    sig: String,
}

pub async fn image(
    State(state): State<SharedState>,
    Query(q): Query<ImageQuery>,
) -> Result<impl IntoResponse, StatusCode> {
    let sig = hex::decode(q.sig).map_err(|_| StatusCode::FORBIDDEN)?;
    image_mac(&state.auth_secret, &q.url)
        .verify_slice(&sig)
        .map_err(|_| StatusCode::FORBIDDEN)?;
    let url = Url::parse(&q.url).map_err(|_| StatusCode::BAD_REQUEST)?;
    let _permit = state
        .previews
        .images
        .try_acquire()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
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
        return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    Ok((
        [
            (header::CONTENT_TYPE, resource.mime),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
            (header::CACHE_CONTROL, "public, max-age=604800".into()),
        ],
        bytes,
    ))
}
