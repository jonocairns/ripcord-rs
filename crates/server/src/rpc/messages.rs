//! Messages, reactions, typing, read state, and attachments, matching the
//! v2.8 `messages` and `files` routers and `channels.markAsRead` and
//! `channels.rotateFileAccessToken`. Channel events go through
//! `access::send_to_viewers`; DMs go only to current participants.

use std::collections::{HashMap, HashSet};

use ripcord_protocol::{
    ChannelPermission, Empty, ErrorCode, Event, FileAccessChanged, Message, MessageDeleted,
    MessagePage, Permission, ReadState, Typing, methods::*,
};
use serde_json::json;

use super::{Ctx, directs};
use crate::{
    access,
    chat::{self, MARKDOWN, MessageRow},
    db::{activity, now_ms},
    error::{ApiError, ApiResult},
    files, preview,
    state::AppState,
};

/// Characters of Markdown a message may hold, as v2.8 allowed of text.
const MAX_CONTENT_CHARS: usize = 4000;
const MAX_PAGE: u32 = 100;
const MAX_ATTACHMENTS: usize = 10;
const MAX_REFRESH_IDS: usize = 100;

fn not_found(what: &str) -> ApiError {
    ApiError::new(ErrorCode::NotFound, format!("{what} not found"))
}

pub(super) fn check_content(content: &str, has_files: bool) -> ApiResult<()> {
    if content.chars().count() > MAX_CONTENT_CHARS {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "content",
            "Message is too long. The limit is 4000 characters.",
        ));
    }
    if content.trim().is_empty() && !has_files {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "content",
            "Message cannot be empty.",
        ));
    }
    Ok(())
}

async fn row((state, session): Ctx<'_>, message_id: i64) -> ApiResult<MessageRow> {
    let row = chat::message_row(&state.db.read, message_id)
        .await?
        .ok_or_else(|| not_found("Message"))?;
    if message_id < 0 {
        directs::require_member(&state.db.read, session.user_id, row.channel_id)
            .await
            .map_err(|_| not_found("Message"))?;
    }
    Ok(row)
}

async fn lock_direct(state: &AppState, id: i64) -> Option<tokio::sync::RwLockWriteGuard<'_, ()>> {
    if id < 0 {
        Some(state.visibility.write().await)
    } else {
        None
    }
}

async fn require_contact(
    (state, session): Ctx<'_>,
    channel: i64,
    retracting_reaction: bool,
) -> ApiResult<()> {
    directs::require_contact(
        &mut *state.db.read.acquire().await?,
        session.user_id,
        channel,
        retracting_reaction,
    )
    .await
}

async fn load(state: &AppState, message_id: i64) -> ApiResult<Message> {
    chat::message(state, message_id)
        .await?
        .ok_or_else(|| not_found("Message"))
}

/// Fails unless the caller wrote the message or holds `MANAGE_MESSAGES`.
async fn require_author_or_moderator(
    (state, session): Ctx<'_>,
    author: i64,
    action: &str,
) -> ApiResult<()> {
    if author == session.user_id {
        return Ok(());
    }
    access::require(&state.db.read, session.user_id, Permission::ManageMessages)
        .await
        .map(|_| ())
        .map_err(|_| ApiError::forbidden(format!("You do not have permission to {action}")))
}

pub(super) async fn require_send((state, session): Ctx<'_>) -> ApiResult<()> {
    let user_id = session.user_id;
    state.limits.send_message.check(
        &format!("user:{user_id}"),
        "Too many messages. Please slow down.",
    )?;
    access::require(&state.db.read, user_id, Permission::SendMessages).await?;
    Ok(())
}

pub async fn send(ctx: Ctx<'_>, p: SendMessageParams) -> ApiResult<Message> {
    require_send(ctx).await?;
    if p.channel_id < 0 {
        return directs::send(
            ctx,
            directs::Destination::Existing(p.channel_id),
            p.content,
            p.files,
        )
        .await;
    }
    let (state, session) = ctx;
    let user_id = session.user_id;
    access::require_channel(
        &state.db.read,
        user_id,
        p.channel_id,
        ChannelPermission::SendMessages,
    )
    .await?;
    check_content(&p.content, !p.files.is_empty())?;
    if p.files.len() > MAX_ATTACHMENTS {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "files",
            format!("A message can have at most {MAX_ATTACHMENTS} attachments"),
        ));
    }
    // Promoted files whose message never gets written are orphans, which
    // the cleanup job deletes.
    let file_ids = files::promote(state, user_id, &p.files).await?;
    let now = now_ms();
    let mut tx = state.db.write.begin().await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO messages (content, content_format, user_id, channel_id, editable, created_at)
         VALUES (?, ?, ?, ?, 1, ?) RETURNING id",
    )
    .bind(&p.content)
    .bind(MARKDOWN)
    .bind(user_id)
    .bind(p.channel_id)
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    for file_id in &file_ids {
        sqlx::query("INSERT INTO message_files (message_id, file_id, created_at) VALUES (?, ?, ?)")
            .bind(id)
            .bind(file_id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    let message = load(state, id).await?;
    access::send_to_viewers(state, p.channel_id, Event::MessageCreated(message.clone())).await?;
    if let Some(url) = preview::first_link(&p.content) {
        state.previews.enqueue(id, url);
    }
    Ok(message)
}

pub async fn edit(ctx: Ctx<'_>, p: EditMessageParams) -> ApiResult<Message> {
    let (state, session) = ctx;
    state.limits.send_message.check(
        &format!("user:{}", session.user_id),
        "Too many messages. Please slow down.",
    )?;
    if p.message_id < 0 {
        let _lock = state.visibility.write().await;
        let row = row(ctx, p.message_id).await?;
        if row.user_id != session.user_id {
            return Err(ApiError::forbidden("Only the author can edit this message"));
        }
        access::require(&state.db.read, session.user_id, Permission::SendMessages).await?;
        require_contact(ctx, row.channel_id, false).await?;
        check_content(&p.content, false)?;
        sqlx::query("UPDATE direct_messages SET content = ?, updated_at = ? WHERE id = ?")
            .bind(p.content)
            .bind(now_ms())
            .bind(row.id)
            .execute(&state.db.write)
            .await?;
        return publish_direct_update(state, row.id).await;
    }
    let _guard = state.message_updates.lock().await;
    let row = row(ctx, p.message_id).await?;
    access::require_channel(
        &state.db.read,
        session.user_id,
        row.channel_id,
        ChannelPermission::SendMessages,
    )
    .await?;
    if row.editable == Some(false) {
        return Err(ApiError::forbidden("This message is not editable"));
    }
    require_author_or_moderator(ctx, row.user_id, "edit this message").await?;
    let has_files: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM message_files WHERE message_id = ?)")
            .bind(row.id)
            .fetch_one(&state.db.read)
            .await?;
    check_content(&p.content, has_files)?;
    let old = if row.content_format.as_deref() == Some(MARKDOWN) {
        row.content.unwrap_or_default()
    } else {
        load(state, row.id).await?.content
    };
    let link = preview::first_link(&p.content);
    let changed = link != preview::first_link(&old);
    sqlx::query(
        "UPDATE messages SET content = ?, content_format = ?, updated_at = ?,
        metadata = CASE WHEN ? THEN NULL ELSE metadata END WHERE id = ?",
    )
    .bind(&p.content)
    .bind(MARKDOWN)
    .bind(now_ms())
    .bind(changed)
    .bind(row.id)
    .execute(&state.db.write)
    .await?;
    let message = publish_update(state, row.id).await?;
    if changed
        && !row.preview_removed
        && let Some(url) = link
    {
        state.previews.enqueue(row.id, url);
    }
    Ok(message)
}

pub async fn remove_preview(ctx: Ctx<'_>, p: MessageIdParams) -> ApiResult<Message> {
    let (state, session) = ctx;
    if p.message_id < 0 {
        return Err(not_found("Message"));
    }
    let row = row(ctx, p.message_id).await?;
    access::require_channel(
        &state.db.read,
        session.user_id,
        row.channel_id,
        ChannelPermission::ViewChannel,
    )
    .await?;
    require_author_or_moderator(ctx, row.user_id, "remove this preview").await?;
    let _guard = state.message_updates.lock().await;
    sqlx::query("UPDATE messages SET metadata = NULL, preview_removed = 1 WHERE id = ?")
        .bind(row.id)
        .execute(&state.db.write)
        .await?;
    publish_update(state, row.id).await
}

async fn publish_direct_update(state: &AppState, message_id: i64) -> ApiResult<Message> {
    let message = load(state, message_id).await?;
    let event = Event::MessageUpdated(message.clone());
    directs::publish(state, message.channel_id, event).await?;
    Ok(message)
}

async fn publish_update(state: &AppState, message_id: i64) -> ApiResult<Message> {
    chat::publish_update(state, message_id)
        .await?
        .ok_or_else(|| not_found("Message"))
}

/// Deletes a message and its attachments, and tells its channel.
async fn delete_with_files(state: &AppState, message_id: i64, channel_id: i64) -> ApiResult<()> {
    let file_ids: Vec<i64> =
        sqlx::query_scalar("SELECT file_id FROM message_files WHERE message_id = ?")
            .bind(message_id)
            .fetch_all(&state.db.read)
            .await?;
    sqlx::query("DELETE FROM messages WHERE id = ?")
        .bind(message_id)
        .execute(&state.db.write)
        .await?;
    for file_id in file_ids {
        files::remove_file(state, file_id).await?;
    }
    access::send_to_viewers(
        state,
        channel_id,
        Event::MessageDeleted(MessageDeleted {
            id: message_id,
            channel_id,
        }),
    )
    .await?;
    Ok(())
}

pub async fn delete(ctx: Ctx<'_>, p: MessageIdParams) -> ApiResult<Empty> {
    let (state, session) = ctx;
    let _lock = lock_direct(state, p.message_id).await;
    let row = row(ctx, p.message_id).await?;
    if row.id < 0 {
        if row.user_id != session.user_id {
            return Err(ApiError::forbidden(
                "Only the author can delete this message",
            ));
        }
        sqlx::query("DELETE FROM direct_messages WHERE id = ?")
            .bind(row.id)
            .execute(&state.db.write)
            .await?;
        directs::publish(
            state,
            row.channel_id,
            Event::MessageDeleted(MessageDeleted {
                id: row.id,
                channel_id: row.channel_id,
            }),
        )
        .await?;
        directs::refresh(state, row.channel_id).await?;
        return Ok(Empty {});
    }
    access::require_channel(
        &state.db.read,
        session.user_id,
        row.channel_id,
        ChannelPermission::ViewChannel,
    )
    .await?;
    require_author_or_moderator(ctx, row.user_id, "delete this message").await?;
    let _guard = state.message_updates.lock().await;
    delete_with_files(state, row.id, row.channel_id).await?;
    Ok(Empty {})
}

/// A history cursor: the oldest message's `createdAt` and id, so messages
/// sharing a timestamp are neither repeated nor skipped.
fn parse_cursor(cursor: &str) -> ApiResult<(i64, i64)> {
    cursor
        .split_once('.')
        .and_then(|(at, id)| Some((at.parse().ok()?, id.parse().ok()?)))
        .ok_or_else(|| ApiError::field(ErrorCode::BadRequest, "before", "Invalid cursor"))
}

pub async fn list((state, session): Ctx<'_>, p: ListMessagesParams) -> ApiResult<MessagePage> {
    let _lock = state.visibility.read().await;
    let direct = p.channel_id < 0;
    if direct {
        directs::require_member(&state.db.read, session.user_id, p.channel_id).await?;
    } else {
        access::require_channel(
            &state.db.read,
            session.user_id,
            p.channel_id,
            ChannelPermission::ViewChannel,
        )
        .await?;
    }
    let limit = match p.limit {
        Some(0) => {
            return Err(ApiError::field(
                ErrorCode::BadRequest,
                "limit",
                "Limit must be at least 1",
            ));
        }
        Some(limit) => limit.min(MAX_PAGE),
        None => MAX_PAGE,
    };
    let before = p.before.as_deref().map(parse_cursor).transpose()?;
    let (at, id) = before.unwrap_or((i64::MAX, i64::MAX));
    let mut rows: Vec<MessageRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{}
         WHERE channel_id = ? AND (created_at < ? OR (created_at = ? AND id < ?))
         ORDER BY created_at DESC, id DESC LIMIT ?",
        chat::message_select(direct)
    )))
    .bind(p.channel_id)
    .bind(at)
    .bind(at)
    .bind(id)
    .bind(i64::from(limit) + 1)
    .fetch_all(&state.db.read)
    .await?;
    let next_cursor = if rows.len() > limit as usize {
        rows.truncate(limit as usize);
        rows.last().map(|r| format!("{}.{}", r.created_at, r.id))
    } else {
        None
    };
    Ok(MessagePage {
        messages: chat::messages(state, rows).await?,
        next_cursor,
    })
}

pub async fn change_reaction(
    (state, session): Ctx<'_>,
    p: ToggleReactionParams,
    remove_only: bool,
) -> ApiResult<Message> {
    let user_id = session.user_id;
    state.limits.reaction.check(
        &format!("user:{user_id}"),
        "Too many reactions. Please slow down.",
    )?;
    access::require(&state.db.read, user_id, Permission::ReactToMessages).await?;
    let _lock = lock_direct(state, p.message_id).await;
    let row = row((state, session), p.message_id).await?;
    if row.id < 0 {
        require_contact((state, session), row.channel_id, remove_only).await?;
    } else {
        access::require_channel(
            &state.db.read,
            user_id,
            row.channel_id,
            ChannelPermission::ViewChannel,
        )
        .await?;
    }
    let invalid = || ApiError::field(ErrorCode::BadRequest, "emoji", "Unknown emoji");
    // Stored as v2.8 stores them; see `chat`.
    let (stored, file_id) = match chat::custom_emoji_id(&p.emoji) {
        Some(emoji_id) => {
            let (name, file_id): (String, i64) =
                sqlx::query_as("SELECT name, file_id FROM emojis WHERE id = ?")
                    .bind(emoji_id)
                    .fetch_optional(&state.db.read)
                    .await?
                    .ok_or_else(invalid)?;
            (name, Some(file_id))
        }
        None => {
            let emoji = p.emoji.as_str();
            let unicode = emojis::get(emoji).is_some()
                || (!emoji.is_empty() && emoji.len() <= 64 && emoji.chars().all(|c| !c.is_ascii()));
            if !unicode {
                return Err(invalid());
            }
            (chat::stored_reaction(emoji), None)
        }
    };
    // A custom emoji's older reactions keep the name it had then, so match
    // them by its file as well.
    let table = chat::reactions_table(row.id);
    let removed = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM {table}
         WHERE message_id = ? AND user_id = ? AND (emoji = ? OR file_id = ?)",
    )))
    .bind(row.id)
    .bind(user_id)
    .bind(&stored)
    .bind(file_id)
    .execute(&state.db.write)
    .await?;
    if removed.rows_affected() == 0 {
        if remove_only {
            return load(state, row.id).await;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO {table} (message_id, user_id, emoji, file_id, created_at)
             VALUES (?, ?, ?, ?, ?)",
        )))
        .bind(row.id)
        .bind(user_id)
        .bind(&stored)
        .bind(file_id)
        .bind(now_ms())
        .execute(&state.db.write)
        .await?;
    }
    if row.id < 0 {
        return publish_direct_update(state, row.id).await;
    }
    let _guard = state.message_updates.lock().await;
    publish_update(state, row.id).await
}

pub async fn typing((state, session): Ctx<'_>, p: TypingParams) -> ApiResult<Empty> {
    access::require(&state.db.read, session.user_id, Permission::SendMessages).await?;
    let event = Event::MessageTyping(Typing {
        channel_id: p.channel_id,
        user_id: session.user_id,
    });
    if p.channel_id < 0 {
        let _lock = state.visibility.read().await;
        require_contact((state, session), p.channel_id, false).await?;
        directs::publish(state, p.channel_id, event).await?;
        return Ok(Empty {});
    }
    access::require_channel(
        &state.db.read,
        session.user_id,
        p.channel_id,
        ChannelPermission::SendMessages,
    )
    .await?;
    access::send_to_viewers(state, p.channel_id, event).await?;
    Ok(Empty {})
}

pub async fn mark_read((state, session): Ctx<'_>, p: MarkReadParams) -> ApiResult<ReadState> {
    let user_id = session.user_id;
    access::require_channel(
        &state.db.read,
        user_id,
        p.channel_id,
        ChannelPermission::ViewChannel,
    )
    .await?;
    let newest: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM messages WHERE channel_id = ? ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(p.channel_id)
    .fetch_optional(&state.db.read)
    .await?;
    sqlx::query(
        "INSERT INTO channel_read_states (user_id, channel_id, last_read_message_id, last_read_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (user_id, channel_id)
         DO UPDATE SET last_read_message_id = ?3, last_read_at = ?4",
    )
    .bind(user_id)
    .bind(p.channel_id)
    .bind(newest)
    .bind(now_ms())
    .execute(&state.db.write)
    .await?;
    let read_state = chat::read_state(&state.db.read, user_id, p.channel_id).await?;
    state
        .hub
        .send_to_user(user_id, Event::ChannelReadState(read_state));
    Ok(read_state)
}

pub async fn rotate_file_access(
    (state, session): Ctx<'_>,
    p: RotateFileAccessParams,
) -> ApiResult<Empty> {
    access::require(&state.db.read, session.user_id, Permission::ManageChannels).await?;
    let private: bool = sqlx::query_scalar("SELECT private FROM channels WHERE id = ?")
        .bind(p.channel_id)
        .fetch_optional(&state.db.read)
        .await?
        .ok_or_else(|| not_found("Channel"))?;
    if private {
        access::require_channel(
            &state.db.read,
            session.user_id,
            p.channel_id,
            ChannelPermission::ViewChannel,
        )
        .await?;
    }
    let now = now_ms();
    let mut tx = state.db.write.begin().await?;
    sqlx::query(
        "UPDATE channels SET file_access_token = ?, file_access_token_updated_at = ? WHERE id = ?",
    )
    .bind(uuid::Uuid::now_v7().to_string())
    .bind(now)
    .bind(p.channel_id)
    .execute(&mut *tx)
    .await?;
    activity(
        &mut tx,
        "ROTATE_CHANNEL_FILE_ACCESS_TOKEN",
        Some(session.user_id),
        Some(json!({ "channelId": p.channel_id })),
        None,
    )
    .await?;
    tx.commit().await?;
    access::send_to_viewers(
        state,
        p.channel_id,
        Event::ChannelFileAccess(FileAccessChanged {
            channel_id: p.channel_id,
        }),
    )
    .await?;
    Ok(Empty {})
}

pub async fn delete_temp((state, session): Ctx<'_>, p: TempFileIdParams) -> ApiResult<Empty> {
    state.files.delete_temp(session.user_id, &p.file_id).await?;
    Ok(Empty {})
}

pub async fn delete_attachment(ctx: Ctx<'_>, p: FileIdParams) -> ApiResult<Empty> {
    let (state, session) = ctx;
    let message_id: i64 =
        sqlx::query_scalar("SELECT message_id FROM message_files WHERE file_id = ? LIMIT 1")
            .bind(p.file_id)
            .fetch_optional(&state.db.read)
            .await?
            .ok_or_else(|| not_found("Attachment"))?;
    let row = row(ctx, message_id).await?;
    access::require_channel(
        &state.db.read,
        session.user_id,
        row.channel_id,
        ChannelPermission::ViewChannel,
    )
    .await?;
    require_author_or_moderator(ctx, row.user_id, "delete this file").await?;
    files::remove_file(state, p.file_id).await?;
    let _guard = state.message_updates.lock().await;
    let message = load(state, message_id).await?;
    if message.content.trim().is_empty() && message.files.is_empty() {
        delete_with_files(state, message_id, message.channel_id).await?;
    } else {
        access::send_to_viewers(state, message.channel_id, Event::MessageUpdated(message)).await?;
    }
    Ok(Empty {})
}

pub async fn refresh_access_tokens(
    (state, session): Ctx<'_>,
    p: RefreshAccessTokensParams,
) -> ApiResult<Vec<FileAccessToken>> {
    if p.file_ids.len() > MAX_REFRESH_IDS {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "fileIds",
            format!("At most {MAX_REFRESH_IDS} file ids"),
        ));
    }
    let ids: HashSet<i64> = p.file_ids.into_iter().collect();
    let attachments: Vec<(i64, i64, String)> = sqlx::query_as(
        "SELECT DISTINCT mf.file_id, c.id, c.file_access_token FROM message_files mf
         JOIN messages m ON m.id = mf.message_id JOIN channels c ON c.id = m.channel_id
         WHERE mf.file_id IN (SELECT value FROM json_each(?)) ORDER BY mf.file_id",
    )
    .bind(serde_json::to_string(&ids).expect("ids serialize"))
    .fetch_all(&state.db.read)
    .await?;
    let mut can_view: HashMap<i64, bool> = HashMap::new();
    let mut tokens = Vec::new();
    for (file_id, channel_id, channel_token) in attachments {
        let visible = match can_view.get(&channel_id) {
            Some(visible) => *visible,
            None => {
                let visible = access::has_channel(
                    &state.db.read,
                    session.user_id,
                    channel_id,
                    ChannelPermission::ViewChannel,
                )
                .await?;
                can_view.insert(channel_id, visible);
                visible
            }
        };
        if visible {
            tokens.push(FileAccessToken {
                file_id,
                access_token: files::access_token(&state.auth_secret, file_id, &channel_token),
            });
        }
    }
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_bounds_count_characters() {
        assert!(check_content(&"é".repeat(4000), false).is_ok());
        assert!(check_content(&"a".repeat(4001), false).is_err());
        assert!(check_content(" \n ", false).is_err());
        assert!(check_content("", true).is_ok());
    }

    #[test]
    fn cursors_round_trip_and_reject_garbage() {
        assert_eq!(parse_cursor("1700.42").unwrap(), (1700, 42));
        assert!(parse_cursor("1700").is_err());
        assert!(parse_cursor("a.b").is_err());
    }
}
