//! `POST /upload` and `GET`/`HEAD /public/<name>`, matching
//! `apps/server/src/http/upload.ts` and `public.ts`. Stored messages link to
//! `/public`, so its names, the `accessToken` parameter, and its caching stay
//! as v2.8 has them.

use std::{collections::HashMap, io::SeekFrom, time::Duration};

use axum::{
    Json, Router,
    body::{Body, BodyDataStream},
    extract::{Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures_util::StreamExt;
use md5::{Digest, Md5};
use ripcord_protocol::{ErrorBody, ErrorCode, Permission, TempFile};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use crate::{
    access,
    auth::tokens,
    error::{ApiError, ApiResult},
    files,
    state::SharedState,
};

pub fn routes() -> Router<SharedState> {
    Router::new()
        .route("/upload", post(upload))
        .route("/public/{name}", get(public))
}

/// Types the browser may show inline; everything else downloads.
const INLINE_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/avif",
    "video/mp4",
    "video/webm",
    "video/quicktime",
    "video/x-matroska",
    "video/x-msvideo",
    "video/x-ms-wmv",
    "video/x-flv",
    "video/mpeg",
    "video/3gpp",
    "audio/mpeg",
    "audio/mp4",
    "audio/wav",
    "audio/x-wav",
    "audio/ogg",
    "audio/flac",
    "audio/x-flac",
    "audio/aac",
    "audio/x-m4a",
    "audio/x-ms-wma",
];

/// Attachments stay out of shared caches, since a channel can turn private
/// or rotate its token after an edge cached a link.
const ATTACHMENT_CACHE_CONTROL: &str = "private, max-age=172800, immutable";
/// Avatars, banners, emoji and the logo are public everywhere.
const PUBLIC_CACHE_CONTROL: &str = "public, max-age=31536000, immutable";

fn too_large(name: &str) -> Response {
    (
        StatusCode::PAYLOAD_TOO_LARGE,
        Json(ErrorBody::new(
            ErrorCode::BadRequest,
            format!("File {name} exceeds the maximum allowed size"),
        )),
    )
        .into_response()
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// The `x-file-name` header, percent-decoded when it is encoded.
fn file_name(headers: &HeaderMap) -> String {
    let raw = headers
        .get("x-file-name")
        .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
        .unwrap_or_default();
    percent_decode(&raw).unwrap_or(raw)
}

fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = value.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// How long a refused upload's body is read and discarded, as v2.8's
/// `req.resume()` does, so the client gets the refusal instead of a reset.
const DRAIN_LIMIT: Duration = Duration::from_secs(10);

/// A refused upload reads the rest of its body for up to [`DRAIN_LIMIT`] and
/// then closes the connection, saying so, since the body may be unread: a
/// client that pooled it would send its next request, such as the token
/// refresh, into a dead socket.
async fn upload(State(state): State<SharedState>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let mut body = body.into_data_stream();
    let mut response = match upload_inner(&state, &parts.headers, &mut body).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    };
    if !response.status().is_success() {
        let drain = async { while let Some(Ok(_)) = body.next().await {} };
        let _ = tokio::time::timeout(DRAIN_LIMIT, drain).await;
        response
            .headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
    }
    response
}

async fn upload_inner(
    state: &SharedState,
    headers: &HeaderMap,
    body: &mut BodyDataStream,
) -> ApiResult<Response> {
    let unauthorized = || ApiError::new(ErrorCode::Unauthorized, "Unauthorized");
    let claims = header_str(headers, "x-token")
        .and_then(|token| tokens::verify_access(state, token))
        .ok_or_else(unauthorized)?;
    let account: Option<(bool, i64)> =
        sqlx::query_as("SELECT banned, token_version FROM users WHERE id = ?")
            .bind(claims.user_id)
            .fetch_optional(&state.db.read)
            .await?;
    match account {
        Some((_, version)) if version != claims.token_version => return Err(unauthorized()),
        None => return Err(unauthorized()),
        Some((true, _)) => return Err(ApiError::forbidden("User is banned")),
        Some(_) => {}
    }
    let user_id = claims.user_id;
    state.limits.upload.check(
        &format!("user:{user_id}"),
        "Too many uploads. Please try again shortly.",
    )?;
    access::require(&state.db.read, user_id, Permission::UploadFiles)
        .await
        .map_err(|_| ApiError::forbidden("You do not have permission to upload files"))?;
    let name = file_name(headers);
    let declared: i64 = header_str(headers, "content-length")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| {
            ApiError::field(
                ErrorCode::BadRequest,
                "content-length",
                "content-length is required",
            )
        })?;
    let settings = files::storage_settings(&state.db.read).await?;
    if declared > settings.max_file_size {
        return Ok(too_large(&name));
    }
    if !settings.uploads_enabled {
        return Err(ApiError::forbidden(
            "File uploads are disabled on this server",
        ));
    }
    let Some(_slot) = state.files.begin_upload(user_id) else {
        return Err(ApiError::rate_limited(
            "Too many uploads in progress. Please try again shortly.",
            1000,
        ));
    };

    let staged = state.files.staging_path(&name);
    let written = stream_to(&staged, body, settings.max_file_size).await;
    let (size, md5) = match written {
        Ok(Some(done)) => done,
        Ok(None) => {
            let _ = tokio::fs::remove_file(&staged).await;
            return Ok(too_large(&name));
        }
        Err(error) => {
            let _ = tokio::fs::remove_file(&staged).await;
            return Err(error);
        }
    };
    if size != declared {
        tracing::warn!(declared, size, "upload size differs from content-length");
    }
    let temp: TempFile = match state
        .files
        .add_temp(&staged, &name, size, md5, user_id, settings.max_file_size)
        .await
    {
        Ok(temp) => temp,
        Err(error) => {
            let _ = tokio::fs::remove_file(&staged).await;
            return Err(error);
        }
    };
    Ok(Json(temp).into_response())
}

/// Writes the body to `path`, returning its size and MD5, or `None` once it
/// passes `max` bytes.
async fn stream_to(
    path: &std::path::Path,
    body: &mut BodyDataStream,
    max: i64,
) -> ApiResult<Option<(i64, String)>> {
    let mut file = tokio::fs::File::create(path)
        .await
        .map_err(ApiError::internal)?;
    let mut hash = Md5::new();
    let mut size: i64 = 0;
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|e| ApiError::new(ErrorCode::BadRequest, e.to_string()))?;
        size += chunk.len() as i64;
        if size > max {
            return Ok(None);
        }
        hash.update(&chunk);
        file.write_all(&chunk).await.map_err(ApiError::internal)?;
    }
    file.flush().await.map_err(ApiError::internal)?;
    Ok(Some((size, hex::encode(hash.finalize()))))
}

/// A byte range, inclusive, or why it cannot be served.
#[derive(Debug, PartialEq, Eq)]
enum Range {
    Bytes(u64, u64),
    Unsatisfiable,
    /// Ignored, so the whole file is served.
    Invalid,
}

/// Parses a single `bytes=a-b`, `bytes=a-`, or `bytes=-n` range.
fn parse_range(value: &str, total: u64) -> Range {
    let Some((start, end)) = value
        .trim()
        .strip_prefix("bytes=")
        .and_then(|r| r.split_once('-'))
    else {
        return Range::Invalid;
    };
    let digits = |s: &str| s.is_empty() || s.bytes().all(|b| b.is_ascii_digit());
    if !digits(start) || !digits(end) || (start.is_empty() && end.is_empty()) {
        return Range::Invalid;
    }
    if start.is_empty() {
        let Ok(suffix) = end.parse::<u64>() else {
            return Range::Invalid;
        };
        if suffix == 0 {
            return Range::Invalid;
        }
        if total == 0 {
            return Range::Unsatisfiable;
        }
        return Range::Bytes(total.saturating_sub(suffix), total - 1);
    }
    let Ok(start) = start.parse::<u64>() else {
        return Range::Invalid;
    };
    let end = if end.is_empty() {
        total.saturating_sub(1)
    } else {
        match end.parse::<u64>() {
            Ok(end) => end,
            Err(_) => return Range::Invalid,
        }
    };
    if start > end || start >= total {
        return Range::Unsatisfiable;
    }
    Range::Bytes(start, end.min(total - 1))
}

struct StoredFile {
    id: i64,
    original_name: String,
    md5: String,
    size: i64,
    mime_type: String,
}

async fn public(
    State(state): State<SharedState>,
    method: Method,
    Path(name): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    match serve(&state, &method, &name, &query, &headers).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}

async fn serve(
    state: &SharedState,
    method: &Method,
    name: &str,
    query: &HashMap<String, String>,
    headers: &HeaderMap,
) -> ApiResult<Response> {
    let not_found = || ApiError::new(ErrorCode::NotFound, "File not found");
    let orphan = files::orphan_condition("f.id");
    let row: Option<(i64, String, String, i64, String, bool)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT f.id, f.original_name, f.md5, f.size, f.mime_type, {orphan} FROM files f WHERE f.name = ?"
        )))
        .bind(name)
        .fetch_optional(&state.db.read)
        .await?;
    let Some((id, original_name, md5, size, mime_type, orphaned)) = row else {
        return Err(not_found());
    };
    if orphaned {
        return Err(not_found());
    }
    let file = StoredFile {
        id,
        original_name,
        md5,
        size,
        mime_type,
    };
    // A file is a message attachment, or else an avatar, banner, emoji, or
    // logo; only attachments are tied to a channel.
    let channel: Option<(bool, String)> = sqlx::query_as(
        "SELECT c.private, c.file_access_token FROM message_files mf
         JOIN messages m ON m.id = mf.message_id JOIN channels c ON c.id = m.channel_id
         WHERE mf.file_id = ? LIMIT 1",
    )
    .bind(file.id)
    .fetch_optional(&state.db.read)
    .await?;
    if let Some((true, channel_token)) = &channel {
        let given = query.get("accessToken").map_or("", String::as_str);
        if !files::verify_access_token(&state.auth_secret, file.id, channel_token, given) {
            return Err(ApiError::forbidden("Forbidden"));
        }
    }
    let cache_control = if channel.is_some() {
        ATTACHMENT_CACHE_CONTROL
    } else {
        PUBLIC_CACHE_CONTROL
    };

    let path = state.files.public_dir.join(name);
    let Ok(mut disk) = tokio::fs::File::open(&path).await else {
        return Err(ApiError::new(ErrorCode::NotFound, "File not found on disk"));
    };
    let disposition = if INLINE_TYPES.contains(&file.mime_type.as_str()) {
        "inline"
    } else {
        "attachment"
    };
    let ascii_name: String = file
        .original_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "_. -".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    // `encodeURIComponent`, as v2.8 writes `filename*`.
    let encoded_name: String = file
        .original_name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    let disposition =
        format!("{disposition}; filename=\"{ascii_name}\"; filename*=UTF-8''{encoded_name}");
    let etag = format!("\"{}\"", file.md5);
    let total = file.size.max(0) as u64;

    let mut builder = Response::builder()
        .header(header::CACHE_CONTROL, cache_control)
        .header(header::ETAG, &etag);
    let range = header_str(headers, "range").map(|r| parse_range(r, total));
    let (status, start, len) = match range {
        Some(Range::Unsatisfiable) => {
            return Ok((
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{total}"))],
                Json(ErrorBody::new(
                    ErrorCode::BadRequest,
                    "Range Not Satisfiable",
                )),
            )
                .into_response());
        }
        Some(Range::Bytes(start, end)) => {
            builder = builder.header(
                header::CONTENT_RANGE,
                format!("bytes {start}-{end}/{total}"),
            );
            (StatusCode::PARTIAL_CONTENT, start, end - start + 1)
        }
        // Range requests want bytes, so only full requests get a 304.
        Some(Range::Invalid) | None => {
            if headers
                .get(header::IF_NONE_MATCH)
                .map(HeaderValue::as_bytes)
                == Some(etag.as_bytes())
            {
                return Ok(builder
                    .status(StatusCode::NOT_MODIFIED)
                    .body(Body::empty())
                    .expect("valid response"));
            }
            (StatusCode::OK, 0, total)
        }
    };
    let builder = builder
        .status(status)
        .header(header::CONTENT_TYPE, &file.mime_type)
        .header(header::CONTENT_LENGTH, len)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_DISPOSITION, disposition);
    let body = if *method == Method::HEAD {
        Body::empty()
    } else {
        disk.seek(SeekFrom::Start(start))
            .await
            .map_err(ApiError::internal)?;
        Body::from_stream(tokio_util::io::ReaderStream::new(disk.take(len)))
    };
    builder
        .body(body)
        .map_err(|e| ApiError::internal(format!("building the file response: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_parse_as_v28_does() {
        assert_eq!(parse_range("bytes=0-9", 100), Range::Bytes(0, 9));
        assert_eq!(parse_range("bytes=90-", 100), Range::Bytes(90, 99));
        assert_eq!(parse_range("bytes=-10", 100), Range::Bytes(90, 99));
        assert_eq!(parse_range("bytes=-500", 100), Range::Bytes(0, 99));
        assert_eq!(parse_range("bytes=50-500", 100), Range::Bytes(50, 99));
        assert_eq!(parse_range("bytes=100-", 100), Range::Unsatisfiable);
        assert_eq!(parse_range("bytes=9-3", 100), Range::Unsatisfiable);
        assert_eq!(parse_range("bytes=-5", 0), Range::Unsatisfiable);
        assert_eq!(parse_range("bytes=-0", 100), Range::Invalid);
        assert_eq!(parse_range("bytes=-", 100), Range::Invalid);
        assert_eq!(parse_range("bytes=0-1,5-9", 100), Range::Invalid);
        assert_eq!(parse_range("items=0-9", 100), Range::Invalid);
    }

    #[test]
    fn file_names_decode_when_percent_encoded() {
        assert_eq!(percent_decode("caf%C3%A9.png").as_deref(), Some("café.png"));
        assert_eq!(percent_decode("plain.txt").as_deref(), Some("plain.txt"));
        assert_eq!(percent_decode("100%.txt"), None);
    }
}
