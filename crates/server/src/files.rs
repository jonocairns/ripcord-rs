//! Stored files, laid out as v2.8 lays them out so either server can serve
//! them: `public/<name>` with a `files` row each, `uploads/` for uploads in
//! flight, and `tmp/` for temporary files waiting to be used. Matches
//! `apps/server/src/utils/file-manager.ts`, `helpers/files-crypto.ts`, and
//! `crons/cleanup-files.ts`.
//!
//! An upload becomes a temporary file held in memory for [`TEMP_TTL`]. Using
//! it (as an attachment, emoji, avatar, banner, or logo) promotes it: the
//! storage quotas are checked, it moves to `public/`, and it gets a `files`
//! row. A file no row refers to is an orphan; [`cleanup_loop`] deletes them.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use hmac::{Hmac, KeyInit, Mac};
use ripcord_protocol::{ErrorCode, FileRef, StorageOverflowAction, StorageSettings, TempFile};
use sha2::Sha256;
use sqlx::SqlitePool;
use unicode_normalization::UnicodeNormalization;

use crate::{
    db::now_ms,
    error::{ApiError, ApiResult},
    state::AppState,
};

/// How long an unused temporary file lives. v2.8 kept them a minute; this
/// leaves time to type a message after attaching a file.
pub const TEMP_TTL: Duration = Duration::from_secs(5 * 60);
const TEMP_MAX_FILES_PER_USER: usize = 256;
const TEMP_MAX_FILES: usize = 2048;
/// Temporary bytes allowed, as multiples of the largest upload.
const TEMP_USER_BYTES_FACTOR: i64 = 1;
const TEMP_TOTAL_BYTES_FACTOR: i64 = 4;
pub const MAX_CONCURRENT_UPLOADS: usize = 4;
const ORPHAN_SWEEP_EVERY: Duration = Duration::from_secs(15 * 60);
/// Orphans younger than this are left alone, so a file promoted a moment
/// ago is not taken before the row that uses it is written.
const ORPHAN_MIN_AGE_MS: i64 = 10 * 60 * 1000;

struct Temp {
    file: TempFile,
    user_id: i64,
    path: PathBuf,
    expires: Instant,
}

pub struct FileStore {
    pub public_dir: PathBuf,
    tmp_dir: PathBuf,
    uploads_dir: PathBuf,
    temps: Mutex<HashMap<String, Temp>>,
    /// Uploads in flight per user.
    uploading: Mutex<HashMap<i64, usize>>,
    /// Held while checking quotas and inserting the rows they guard.
    promoting: tokio::sync::Mutex<()>,
}

/// One upload slot; dropping it frees the slot.
pub struct UploadSlot<'a> {
    store: &'a FileStore,
    user_id: i64,
}

impl Drop for UploadSlot<'_> {
    fn drop(&mut self) {
        let mut uploading = self.store.uploading.lock().expect("uploads lock");
        if let Some(count) = uploading.get_mut(&self.user_id) {
            *count -= 1;
            if *count == 0 {
                uploading.remove(&self.user_id);
            }
        }
    }
}

impl FileStore {
    /// Creates the directories, and empties `uploads/` and `tmp/`: nothing
    /// is in flight at start.
    pub fn open(data_dir: &Path) -> Result<FileStore> {
        let store = FileStore {
            public_dir: data_dir.join("public"),
            tmp_dir: data_dir.join("tmp"),
            uploads_dir: data_dir.join("uploads"),
            temps: Mutex::default(),
            uploading: Mutex::default(),
            promoting: tokio::sync::Mutex::new(()),
        };
        for dir in [&store.public_dir, &store.tmp_dir, &store.uploads_dir] {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        for dir in [&store.tmp_dir, &store.uploads_dir] {
            for entry in std::fs::read_dir(dir)?.flatten() {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        Ok(store)
    }

    pub fn begin_upload(&self, user_id: i64) -> Option<UploadSlot<'_>> {
        let mut uploading = self.uploading.lock().expect("uploads lock");
        let count = uploading.entry(user_id).or_default();
        if *count >= MAX_CONCURRENT_UPLOADS {
            return None;
        }
        *count += 1;
        Some(UploadSlot {
            store: self,
            user_id,
        })
    }

    /// Where to stream an upload before it becomes a temporary file.
    pub fn staging_path(&self, original_name: &str) -> PathBuf {
        let ext = extension_of(&sanitize_original_name(original_name));
        self.uploads_dir
            .join(format!("{}{ext}", uuid::Uuid::now_v7()))
    }

    /// Turns a finished upload into a temporary file, or fails with
    /// `rate_limited` when the user or the server holds too many.
    pub async fn add_temp(
        &self,
        staged: &Path,
        original_name: &str,
        size: i64,
        md5: String,
        user_id: i64,
        max_file_size: i64,
    ) -> ApiResult<TempFile> {
        self.prune_temps().await;
        let original_name = sanitize_original_name(original_name);
        let extension = extension_of(&original_name);
        let id = uuid::Uuid::now_v7().to_string();
        let path = self.tmp_dir.join(format!("{id}{extension}"));
        {
            let mut temps = self.temps.lock().expect("temps lock");
            let mine = temps.values().filter(|t| t.user_id == user_id);
            let (my_count, my_bytes) = mine.fold((0, 0), |(n, b), t| (n + 1, b + t.file.size));
            let total_bytes: i64 = temps.values().map(|t| t.file.size).sum();
            let max = max_file_size.max(1);
            if temps.len() >= TEMP_MAX_FILES || my_count >= TEMP_MAX_FILES_PER_USER {
                return Err(ApiError::rate_limited(
                    "Too many temporary uploads in progress",
                    1000,
                ));
            }
            if my_bytes + size > max * TEMP_USER_BYTES_FACTOR
                || total_bytes + size > max * TEMP_TOTAL_BYTES_FACTOR
            {
                return Err(ApiError::rate_limited(
                    "Temporary upload storage limit exceeded",
                    1000,
                ));
            }
            let file = TempFile {
                id: id.clone(),
                original_name,
                size,
                md5,
                extension,
            };
            temps.insert(
                id.clone(),
                Temp {
                    file,
                    user_id,
                    path: path.clone(),
                    expires: Instant::now() + TEMP_TTL,
                },
            );
        }
        if let Err(error) = tokio::fs::rename(staged, &path).await {
            self.temps.lock().expect("temps lock").remove(&id);
            return Err(ApiError::internal(error));
        }
        Ok(self.temps.lock().expect("temps lock")[&id].file.clone())
    }

    /// Deletes one of the user's temporary files.
    pub async fn delete_temp(&self, user_id: i64, id: &str) -> ApiResult<()> {
        let temp = self.take_temps(user_id, &[id.to_string()])?.pop();
        if let Some(temp) = temp {
            let _ = tokio::fs::remove_file(&temp.path).await;
        }
        Ok(())
    }

    /// The user's temporary file's size, checking that it exists.
    pub fn temp_size(&self, user_id: i64, id: &str) -> ApiResult<i64> {
        let temps = self.temps.lock().expect("temps lock");
        match temps.get(id) {
            Some(temp) if temp.user_id == user_id => Ok(temp.file.size),
            Some(_) => Err(ApiError::forbidden(
                "You do not have permission to use this temporary file",
            )),
            None => Err(temp_not_found()),
        }
    }

    /// Removes the user's temporary files from the index, all or none.
    fn take_temps(&self, user_id: i64, ids: &[String]) -> ApiResult<Vec<Temp>> {
        let mut temps = self.temps.lock().expect("temps lock");
        for id in ids {
            match temps.get(id) {
                Some(temp) if temp.user_id == user_id => {}
                Some(_) => {
                    return Err(ApiError::forbidden(
                        "You do not have permission to use this temporary file",
                    ));
                }
                None => return Err(temp_not_found()),
            }
        }
        Ok(ids.iter().filter_map(|id| temps.remove(id)).collect())
    }

    async fn prune_temps(&self) {
        let now = Instant::now();
        let expired: Vec<PathBuf> = {
            let mut temps = self.temps.lock().expect("temps lock");
            let ids: Vec<String> = temps
                .iter()
                .filter(|(_, t)| t.expires <= now)
                .map(|(id, _)| id.clone())
                .collect();
            ids.iter()
                .filter_map(|id| temps.remove(id))
                .map(|t| t.path)
                .collect()
        };
        for path in expired {
            let _ = tokio::fs::remove_file(path).await;
        }
    }
}

fn temp_not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Temporary file not found")
}

/// Promotes the user's temporary files to stored files, checking the quotas
/// for all of them together. Returns their `files` ids in order. Fails
/// without promoting any when a file is missing or a quota is exceeded.
pub async fn promote(state: &AppState, user_id: i64, temp_ids: &[String]) -> ApiResult<Vec<i64>> {
    let store = &state.files;
    let _guard = store.promoting.lock().await;
    let mut unique: Vec<String> = Vec::new();
    for id in temp_ids {
        if !unique.contains(id) {
            unique.push(id.clone());
        }
    }
    let total: i64 = unique
        .iter()
        .map(|id| store.temp_size(user_id, id))
        .sum::<ApiResult<i64>>()?;
    make_room(state, user_id, total).await?;
    let temps = store.take_temps(user_id, &unique)?;
    let mut ids = Vec::with_capacity(temps.len());
    for temp in temps {
        let base = sanitize_base_name(stem_of(&temp.file.original_name));
        let name = format!("{}-{base}{}", uuid::Uuid::now_v7(), temp.file.extension);
        let destination = store.public_dir.join(&name);
        tokio::fs::rename(&temp.path, &destination)
            .await
            .map_err(ApiError::internal)?;
        let mime_type = mime_guess::from_path(&destination)
            .first_raw()
            .unwrap_or("application/octet-stream");
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO files (name, original_name, md5, user_id, size, mime_type, extension, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
        )
        .bind(&name)
        .bind(&temp.file.original_name)
        .bind(&temp.file.md5)
        .bind(user_id)
        .bind(temp.file.size)
        .bind(mime_type)
        .bind(&temp.file.extension)
        .bind(now_ms())
        .fetch_one(&state.db.write)
        .await?;
        ids.push(id);
    }
    Ok(ids)
}

/// Checks the per-user and server quotas for `size` more bytes, deleting the
/// oldest attachments when the server is set to.
async fn make_room(state: &AppState, user_id: i64, size: i64) -> ApiResult<()> {
    let settings = storage_settings(&state.db.read).await?;
    let used: (i64, i64) = sqlx::query_as(
        "SELECT COALESCE(SUM(size), 0), COALESCE(SUM(CASE WHEN user_id = ? THEN size END), 0) FROM files",
    )
    .bind(user_id)
    .fetch_one(&state.db.read)
    .await?;
    let (server_used, user_used) = used;
    let full = |message: &str| ApiError::field(ErrorCode::Forbidden, "files", message);
    if settings.quota_per_user > 0 && user_used + size > settings.quota_per_user {
        return Err(full("User storage limit exceeded"));
    }
    let over = server_used + size - settings.quota;
    if settings.quota <= 0 || over <= 0 {
        return Ok(());
    }
    if settings.overflow_action != StorageOverflowAction::DeleteOldFiles || size > settings.quota {
        return Err(full("Server storage limit exceeded"));
    }
    let oldest: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT id, size FROM files WHERE id IN (SELECT file_id FROM message_files)
         ORDER BY created_at, id",
    )
    .fetch_all(&state.db.read)
    .await?;
    let mut freed = 0;
    let mut doomed = Vec::new();
    for (id, file_size) in oldest {
        if freed >= over {
            break;
        }
        freed += file_size;
        doomed.push(id);
    }
    // Only attachments can go. If all of them are not enough, delete none.
    if freed < over {
        return Err(full("Server storage limit exceeded"));
    }
    for id in doomed {
        remove_file(state, id).await?;
    }
    Ok(())
}

/// Deletes a stored file's row, its attachment links, and its bytes. Rows
/// that point at it (emoji, avatars) are cleared by the foreign keys.
pub async fn remove_file(state: &AppState, file_id: i64) -> sqlx::Result<()> {
    let mut tx = state.db.write.begin().await?;
    sqlx::query("DELETE FROM message_files WHERE file_id = ?")
        .bind(file_id)
        .execute(&mut *tx)
        .await?;
    let name: Option<String> = sqlx::query_scalar("DELETE FROM files WHERE id = ? RETURNING name")
        .bind(file_id)
        .fetch_optional(&mut *tx)
        .await?;
    tx.commit().await?;
    if let Some(name) = name
        && let Err(error) = tokio::fs::remove_file(state.files.public_dir.join(&name)).await
    {
        tracing::warn!(%error, file = %name, "deleting a stored file");
    }
    Ok(())
}

pub async fn storage_settings(pool: &SqlitePool) -> sqlx::Result<StorageSettings> {
    let (uploads_enabled, max_file_size, quota, quota_per_user, action): (
        bool,
        i64,
        i64,
        i64,
        String,
    ) = sqlx::query_as(
        "SELECT storage_uploads_enabled, storage_upload_max_file_size, storage_quota,
            storage_space_quota_by_user, storage_overflow_action FROM settings LIMIT 1",
    )
    .fetch_one(pool)
    .await?;
    Ok(StorageSettings {
        uploads_enabled,
        max_file_size,
        quota,
        quota_per_user,
        overflow_action: overflow_action_from_db(&action),
    })
}

pub fn overflow_action_from_db(value: &str) -> StorageOverflowAction {
    match value {
        "delete" => StorageOverflowAction::DeleteOldFiles,
        _ => StorageOverflowAction::Prevent,
    }
}

pub fn overflow_action_to_db(action: StorageOverflowAction) -> &'static str {
    match action {
        StorageOverflowAction::DeleteOldFiles => "delete",
        StorageOverflowAction::Prevent | StorageOverflowAction::Unknown => "prevent",
    }
}

/// Stored files by id, unsigned.
pub async fn file_refs(pool: &SqlitePool, ids: &[i64]) -> sqlx::Result<HashMap<i64, FileRef>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(i64, String, String, String, i64)> = sqlx::query_as(
        "SELECT id, name, original_name, mime_type, size FROM files
         WHERE id IN (SELECT value FROM json_each(?))",
    )
    .bind(serde_json::to_string(ids).expect("ids serialize"))
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, original_name, mime_type, size)| {
            (
                id,
                FileRef {
                    id,
                    name,
                    original_name,
                    mime_type,
                    size,
                    access_token: None,
                },
            )
        })
        .collect())
}

pub async fn file_ref(pool: &SqlitePool, id: Option<i64>) -> sqlx::Result<Option<FileRef>> {
    let Some(id) = id else { return Ok(None) };
    Ok(file_refs(pool, &[id]).await?.remove(&id))
}

/// The attachment token v2.8 issues: HMAC-SHA256, keyed by the server's
/// auth secret, over `<fileId>:<channel fileAccessToken>`, as hex.
pub fn access_token(secret: &str, file_id: i64, channel_token: &str) -> String {
    hex::encode(
        token_mac(secret, file_id, channel_token)
            .finalize()
            .into_bytes(),
    )
}

pub fn verify_access_token(secret: &str, file_id: i64, channel_token: &str, given: &str) -> bool {
    hex::decode(given).is_ok_and(|bytes| {
        token_mac(secret, file_id, channel_token)
            .verify_slice(&bytes)
            .is_ok()
    })
}

fn token_mac(secret: &str, file_id: i64, channel_token: &str) -> Hmac<Sha256> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes any key length");
    mac.update(format!("{file_id}:{channel_token}").as_bytes());
    mac
}

/// Prunes expired temporary files every minute and deletes orphaned files at
/// start and every 15 minutes.
pub async fn cleanup_loop(state: std::sync::Arc<AppState>) {
    let mut tick = tokio::time::interval(Duration::from_secs(60));
    let mut last_sweep: Option<Instant> = None;
    loop {
        tick.tick().await;
        state.files.prune_temps().await;
        if last_sweep.is_none_or(|at| at.elapsed() >= ORPHAN_SWEEP_EVERY) {
            last_sweep = Some(Instant::now());
            match remove_orphans(&state).await {
                Ok(0) => {}
                Ok(count) => tracing::info!(count, "deleted orphaned files"),
                Err(error) => tracing::error!(%error, "deleting orphaned files"),
            }
        }
    }
}

/// Deletes stored files nothing refers to. Returns how many.
pub async fn remove_orphans(state: &AppState) -> sqlx::Result<usize> {
    let ids: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT f.id FROM files f WHERE {} AND f.created_at < ?",
        orphan_condition("f.id")
    )))
    .bind(now_ms() - ORPHAN_MIN_AGE_MS)
    .fetch_all(&state.db.read)
    .await?;
    for id in &ids {
        remove_file(state, *id).await?;
    }
    Ok(ids.len())
}

/// SQL that is true when nothing refers to the file `id`, as v2.8 decides.
/// `id` must be qualified, such as `f.id`: the subqueries' tables have `id`
/// columns of their own.
pub fn orphan_condition(id: &str) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM message_files WHERE file_id = {id})
         AND NOT EXISTS (SELECT 1 FROM users WHERE avatar_id = {id} OR banner_id = {id})
         AND NOT EXISTS (SELECT 1 FROM emojis WHERE file_id = {id})
         AND NOT EXISTS (SELECT 1 FROM message_reactions WHERE file_id = {id})
         AND NOT EXISTS (SELECT 1 FROM settings WHERE logo_id = {id})"
    )
}

const MAX_EXTENSION_CHARS: usize = 16;
const MAX_BASE_NAME_CHARS: usize = 120;

fn strip_controls(value: &str) -> String {
    value
        .chars()
        .filter(|c| *c as u32 >= 32 && *c as u32 != 127)
        .collect()
}

/// The part after the last `/` or `\`, NFKC-normalized, with a safe base
/// name and a lowercase alphanumeric extension.
pub fn sanitize_original_name(name: &str) -> String {
    let normalized = strip_controls(&name.nfkc().collect::<String>());
    let normalized = normalized.trim().replace('\\', "/");
    let base = normalized.rsplit('/').next().unwrap_or_default();
    let (stem, raw_ext) = split_extension(base);
    let ext = sanitize_extension(raw_ext);
    format!("{}{ext}", sanitize_base_name(stem))
}

/// Node's `path.extname` split: a leading dot does not start an extension.
fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(0) | None => (name, ""),
        Some(dot) => name.split_at(dot),
    }
}

fn extension_of(sanitized: &str) -> String {
    sanitize_extension(split_extension(sanitized).1)
}

fn stem_of(sanitized: &str) -> &str {
    split_extension(sanitized).0
}

fn sanitize_extension(ext: &str) -> String {
    let lowered: String = strip_controls(&ext.nfkc().collect::<String>())
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '.')
        .take(MAX_EXTENSION_CHARS)
        .collect();
    let valid = lowered.len() > 1
        && lowered.starts_with('.')
        && lowered[1..].chars().all(|c| c.is_ascii_alphanumeric());
    if valid { lowered } else { String::new() }
}

fn sanitize_base_name(stem: &str) -> String {
    let replaced: String = strip_controls(&stem.nfkc().collect::<String>())
        .chars()
        .map(|c| if "<>:\"/\\|?*".contains(c) { ' ' } else { c })
        .collect();
    let collapsed = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_end_matches(['.', ' ']);
    let trimmed = if trimmed.chars().all(|c| c == '.') {
        ""
    } else {
        trimmed
    };
    let cut: String = trimmed.chars().take(MAX_BASE_NAME_CHARS).collect();
    let name = if cut.is_empty() {
        "file".to_string()
    } else {
        cut
    };
    let lower = name.to_lowercase();
    let reserved = ["con", "prn", "aux", "nul"].contains(&lower.as_str())
        || (lower.len() == 4
            && (lower.starts_with("com") || lower.starts_with("lpt"))
            && matches!(lower.as_bytes()[3], b'1'..=b'9'));
    if reserved {
        format!("{name}-file")
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only old files that nothing refers to are deleted, row and bytes.
    #[tokio::test]
    async fn the_cleanup_job_deletes_only_old_orphans() {
        let dir = std::env::temp_dir().join(format!("rc-orphans-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir.join("db.sqlite")).await.unwrap();
        crate::seed::seed_if_empty(&db).await.unwrap();
        let config = crate::config::Config {
            data_dir: dir.clone(),
            listen: "127.0.0.1:0".parse().unwrap(),
            login_attempts_per_minute: 5,
            idle_timeout: Duration::from_secs(60),
            preview_test_port: None,
            trusted_proxies: Vec::new(),
        };
        let state = AppState::new(&config, db.clone()).await.unwrap();
        let old = now_ms() - ORPHAN_MIN_AGE_MS - 1000;
        let mut ids = HashMap::new();
        for (name, created_at) in [
            ("orphan", old),
            ("young", now_ms()),
            ("avatar", old),
            ("attachment", old),
            ("emoji", old),
            ("logo", old),
        ] {
            std::fs::write(state.files.public_dir.join(name), name).unwrap();
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO files (name, original_name, md5, user_id, size, mime_type, extension, created_at)
                 VALUES (?1, ?1, '', 1, 1, 'text/plain', '', ?2) RETURNING id",
            )
            .bind(name)
            .bind(created_at)
            .fetch_one(&db.write)
            .await
            .unwrap();
            ids.insert(name, id);
        }
        // Ids that collide with other tables' ids, as they do in practice:
        // user 1, message 1, and emoji 1 exist.
        for (sql, id) in [
            ("UPDATE users SET avatar_id = ? WHERE id = 1", ids["avatar"]),
            (
                "INSERT INTO message_files (message_id, file_id, created_at) VALUES (1, ?, 0)",
                ids["attachment"],
            ),
            (
                "INSERT INTO emojis (name, file_id, user_id, created_at) VALUES ('e', ?, 1, 0)",
                ids["emoji"],
            ),
            ("UPDATE settings SET logo_id = ?", ids["logo"]),
        ] {
            sqlx::query(sql).bind(id).execute(&db.write).await.unwrap();
        }

        assert_eq!(remove_orphans(&state).await.unwrap(), 1);
        let left: Vec<String> = sqlx::query_scalar("SELECT name FROM files ORDER BY id")
            .fetch_all(&db.read)
            .await
            .unwrap();
        assert_eq!(left, ["young", "avatar", "attachment", "emoji", "logo"]);
        assert!(!state.files.public_dir.join("orphan").exists());
        assert!(state.files.public_dir.join("young").exists());

        db.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_are_sanitized_as_v28_does() {
        assert_eq!(sanitize_original_name("../../etc/passwd"), "passwd");
        assert_eq!(
            sanitize_original_name("C:\\Users\\me\\Report.PDF"),
            "Report.pdf"
        );
        assert_eq!(sanitize_original_name("a<b>:c?.png"), "a b c.png");
        assert_eq!(sanitize_original_name(".bashrc"), ".bashrc");
        assert_eq!(sanitize_original_name("con.txt"), "con-file.txt");
        assert_eq!(sanitize_original_name("photo.tar.gz"), "photo.tar.gz");
        assert_eq!(sanitize_original_name("weird.ex e"), "weird.exe");
        assert_eq!(sanitize_original_name("..."), "file");
        assert_eq!(extension_of(&sanitize_original_name("x.JPG")), ".jpg");
        assert_eq!(extension_of(&sanitize_original_name("noext")), "");
    }

    #[test]
    fn access_tokens_match_v28() {
        // v2.8: createHmac('sha256', 'secret').update('7:chan').digest('hex'),
        // computed independently with Python's hmac module.
        let token = access_token("secret", 7, "chan");
        assert_eq!(
            token,
            "486f79b32b0ed42769eedde87d9f966f96ca2d8c73ade326dbb0f08331432e96"
        );
        assert!(verify_access_token("secret", 7, "chan", &token));
        assert!(!verify_access_token("secret", 7, "other", &token));
        assert!(!verify_access_token("secret", 8, "chan", &token));
        assert!(!verify_access_token("secret", 7, "chan", "zz"));
        assert!(!verify_access_token("secret", 7, "chan", ""));
    }
}
