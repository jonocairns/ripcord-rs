//! Custom emoji, avatars, banners, the server logo, and storage settings:
//! everything that stores an image, matching v2.8's `emojis` router,
//! `users.changeAvatar`/`changeBanner`, and `others.changeLogo`.

use ripcord_protocol::{
    Deleted, Emoji, Empty, ErrorCode, Event, Member, Permission, ServerInfo, StorageOverflowAction,
    StorageSettings, methods::*,
};
use serde_json::json;

use super::Ctx;
use crate::{
    access, chat,
    db::{activity, now_ms},
    error::{ApiError, ApiResult},
    files,
    state::AppState,
    store,
};

/// The largest avatar or banner, as in v2.8.
const MAX_PROFILE_IMAGE_BYTES: i64 = 20 * 1024 * 1024;

fn check_emoji_name(name: &str) -> ApiResult<()> {
    let valid = (2..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if valid {
        Ok(())
    } else {
        Err(ApiError::field(
            ErrorCode::BadRequest,
            "name",
            "Emoji names are 2 to 32 lowercase letters, numbers, and underscores.",
        ))
    }
}

async fn name_taken(state: &AppState, name: &str) -> ApiResult<()> {
    let taken: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM emojis WHERE name = ?)")
        .bind(name)
        .fetch_one(&state.db.read)
        .await?;
    if taken {
        Err(ApiError::field(
            ErrorCode::Conflict,
            "name",
            format!("An emoji named :{name}: already exists."),
        ))
    } else {
        Ok(())
    }
}

async fn emoji(state: &AppState, id: i64) -> ApiResult<Emoji> {
    chat::emojis(&state.db.read, Some(id))
        .await?
        .pop()
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Emoji not found"))
}

pub async fn create_emoji((state, session): Ctx<'_>, p: CreateEmojiParams) -> ApiResult<Emoji> {
    access::require(&state.db.read, session.user_id, Permission::ManageEmojis).await?;
    check_emoji_name(&p.name)?;
    name_taken(state, &p.name).await?;
    let [file_id] = files::promote(state, session.user_id, &[p.file_id])
        .await?
        .try_into()
        .map_err(|_| ApiError::internal("promoted the wrong number of files"))?;
    let mut tx = state.db.write.begin().await?;
    let id: Option<i64> = sqlx::query_scalar(
        "INSERT OR IGNORE INTO emojis (name, file_id, user_id, created_at) VALUES (?, ?, ?, ?)
         RETURNING id",
    )
    .bind(&p.name)
    .bind(file_id)
    .bind(session.user_id)
    .bind(now_ms())
    .fetch_optional(&mut *tx)
    .await?;
    // Another request took the name meanwhile; the file is now an orphan.
    let Some(id) = id else {
        return Err(name_taken(state, &p.name).await.err().unwrap_or_else(|| {
            ApiError::new(
                ErrorCode::Conflict,
                "An emoji with this name already exists",
            )
        }));
    };
    activity(
        &mut tx,
        "CREATED_EMOJI",
        Some(session.user_id),
        Some(json!({ "name": p.name })),
        None,
    )
    .await?;
    tx.commit().await?;
    let emoji = emoji(state, id).await?;
    state.hub.broadcast(Event::EmojiCreated(emoji.clone()));
    Ok(emoji)
}

pub async fn rename_emoji((state, session): Ctx<'_>, p: RenameEmojiParams) -> ApiResult<Emoji> {
    access::require(&state.db.read, session.user_id, Permission::ManageEmojis).await?;
    check_emoji_name(&p.name)?;
    let before = emoji(state, p.emoji_id).await?;
    if before.name == p.name {
        return Ok(before);
    }
    name_taken(state, &p.name).await?;
    let mut tx = state.db.write.begin().await?;
    let renamed = sqlx::query("UPDATE OR IGNORE emojis SET name = ?, updated_at = ? WHERE id = ?")
        .bind(&p.name)
        .bind(now_ms())
        .bind(p.emoji_id)
        .execute(&mut *tx)
        .await?;
    if renamed.rows_affected() == 0 {
        return Err(ApiError::field(
            ErrorCode::Conflict,
            "name",
            "An emoji with this name already exists.",
        ));
    }
    activity(
        &mut tx,
        "UPDATED_EMOJI",
        Some(session.user_id),
        Some(json!({ "fromName": before.name, "toName": p.name })),
        None,
    )
    .await?;
    tx.commit().await?;
    let emoji = emoji(state, p.emoji_id).await?;
    state.hub.broadcast(Event::EmojiUpdated(emoji.clone()));
    Ok(emoji)
}

pub async fn delete_emoji((state, session): Ctx<'_>, p: EmojiIdParams) -> ApiResult<Empty> {
    access::require(&state.db.read, session.user_id, Permission::ManageEmojis).await?;
    let mut tx = state.db.write.begin().await?;
    let removed: Option<(String, i64)> =
        sqlx::query_as("DELETE FROM emojis WHERE id = ? RETURNING name, file_id")
            .bind(p.emoji_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((name, file_id)) = removed else {
        return Err(ApiError::new(ErrorCode::NotFound, "Emoji not found"));
    };
    activity(
        &mut tx,
        "DELETED_EMOJI",
        Some(session.user_id),
        Some(json!({ "name": name })),
        None,
    )
    .await?;
    tx.commit().await?;
    // Reactions keep their name; deleting the file clears their file_id.
    files::remove_file(state, file_id).await?;
    state
        .hub
        .broadcast(Event::EmojiDeleted(Deleted { id: p.emoji_id }));
    Ok(Empty {})
}

/// Promotes a profile image upload, or `None` to remove the image.
async fn profile_image(
    state: &AppState,
    user_id: i64,
    temp_id: Option<String>,
    max_bytes: Option<i64>,
) -> ApiResult<Option<i64>> {
    let Some(temp_id) = temp_id else {
        return Ok(None);
    };
    let size = state.files.temp_size(user_id, &temp_id)?;
    if let Some(max) = max_bytes
        && size > max
    {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "fileId",
            "File size exceeds the limit of 20 MB",
        ));
    }
    Ok(files::promote(state, user_id, &[temp_id]).await?.pop())
}

/// Where an image is used. Replacing one deletes the file it replaces.
#[derive(Clone, Copy)]
enum Slot {
    Avatar(i64),
    Banner(i64),
    Logo,
}

async fn replace_image(state: &AppState, slot: Slot, new: Option<i64>) -> ApiResult<()> {
    let (select, update, user_id) = match slot {
        Slot::Avatar(user_id) => (
            "SELECT avatar_id FROM users WHERE id = ?",
            "UPDATE users SET avatar_id = ? WHERE id = ?",
            Some(user_id),
        ),
        Slot::Banner(user_id) => (
            "SELECT banner_id FROM users WHERE id = ?",
            "UPDATE users SET banner_id = ? WHERE id = ?",
            Some(user_id),
        ),
        Slot::Logo => (
            "SELECT logo_id FROM settings",
            "UPDATE settings SET logo_id = ?",
            None,
        ),
    };
    let mut old = sqlx::query_scalar::<_, Option<i64>>(select);
    let mut set = sqlx::query(update).bind(new);
    if let Some(user_id) = user_id {
        old = old.bind(user_id);
        set = set.bind(user_id);
    }
    let old = old.fetch_one(&state.db.read).await?;
    set.execute(&state.db.write).await?;
    if let Some(old) = old.filter(|old| Some(*old) != new) {
        files::remove_file(state, old).await?;
    }
    Ok(())
}

pub async fn set_avatar((state, session): Ctx<'_>, p: SetImageParams) -> ApiResult<Member> {
    set_profile_image(state, session.user_id, p, Slot::Avatar(session.user_id)).await
}

pub async fn set_banner((state, session): Ctx<'_>, p: SetImageParams) -> ApiResult<Member> {
    set_profile_image(state, session.user_id, p, Slot::Banner(session.user_id)).await
}

async fn set_profile_image(
    state: &AppState,
    user_id: i64,
    p: SetImageParams,
    slot: Slot,
) -> ApiResult<Member> {
    let new = profile_image(state, user_id, p.file_id, Some(MAX_PROFILE_IMAGE_BYTES)).await?;
    replace_image(state, slot, new).await?;
    let member = store::member(state, user_id)
        .await?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "User not found"))?;
    state.hub.broadcast(Event::UserUpdated(member.clone()));
    Ok(member)
}

pub async fn set_logo((state, session): Ctx<'_>, p: SetImageParams) -> ApiResult<ServerInfo> {
    access::require(&state.db.read, session.user_id, Permission::ManageSettings).await?;
    let new = profile_image(state, session.user_id, p.file_id, None).await?;
    replace_image(state, Slot::Logo, new).await?;
    let info = store::server_info(&state.db.read).await?;
    state.hub.broadcast(Event::ServerUpdated(info.clone()));
    Ok(info)
}

/// v2.8 read and changed storage through its server settings, under
/// `MANAGE_SETTINGS`, so either permission works.
async fn require_storage_access(state: &AppState, user_id: i64) -> ApiResult<()> {
    let grants = access::user_grants(&state.db.read, user_id).await?;
    if grants.is_some_and(|g| g.has(Permission::ManageStorage) || g.has(Permission::ManageSettings))
    {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "Missing permission MANAGE_STORAGE or MANAGE_SETTINGS",
        ))
    }
}

pub async fn get_storage((state, session): Ctx<'_>) -> ApiResult<StorageSettings> {
    require_storage_access(state, session.user_id).await?;
    Ok(files::storage_settings(&state.db.read).await?)
}

pub async fn update_storage(
    (state, session): Ctx<'_>,
    p: UpdateStorageParams,
) -> ApiResult<StorageSettings> {
    require_storage_access(state, session.user_id).await?;
    for (field, value) in [
        ("maxFileSize", p.max_file_size),
        ("quota", p.quota),
        ("quotaPerUser", p.quota_per_user),
    ] {
        if value.is_some_and(|v| v < 0) {
            return Err(ApiError::field(
                ErrorCode::BadRequest,
                field,
                format!("{field} cannot be negative"),
            ));
        }
    }
    if p.overflow_action == Some(StorageOverflowAction::Unknown) {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "overflowAction",
            "Unknown overflow action",
        ));
    }
    let mut tx = state.db.write.begin().await?;
    sqlx::query(
        "UPDATE settings SET
            storage_uploads_enabled = COALESCE(?, storage_uploads_enabled),
            storage_upload_max_file_size = COALESCE(?, storage_upload_max_file_size),
            storage_quota = COALESCE(?, storage_quota),
            storage_space_quota_by_user = COALESCE(?, storage_space_quota_by_user),
            storage_overflow_action = COALESCE(?, storage_overflow_action)",
    )
    .bind(p.uploads_enabled)
    .bind(p.max_file_size)
    .bind(p.quota)
    .bind(p.quota_per_user)
    .bind(p.overflow_action.map(files::overflow_action_to_db))
    .execute(&mut *tx)
    .await?;
    activity(
        &mut tx,
        "EDIT_SERVER_SETTINGS",
        Some(session.user_id),
        Some(json!({ "values": p })),
        None,
    )
    .await?;
    tx.commit().await?;
    Ok(files::storage_settings(&state.db.read).await?)
}
