//! Reads messages, reactions, custom emoji, and read state into protocol
//! types. Request handlers are in `rpc::messages` and `rpc::media`.
//!
//! Rows this server writes hold Markdown and set `messages.content_format`
//! to `markdown`; rows v2.8 wrote hold HTML and leave it NULL, and are
//! converted when served. Reactions store what v2.8 stores, so either server
//! reads both: a GitHub shortcode (`+1`) for Unicode emoji, or the custom
//! emoji's name with its `file_id`.

use std::collections::{BTreeSet, HashMap};

use ripcord_protocol::{Emoji, Event, FileRef, Message, MessageDeleted, Reaction, ReadState};
use sqlx::SqlitePool;

use crate::{access, files, markdown, preview, state::AppState};

pub const MARKDOWN: &str = "markdown";
pub fn message_select(direct: bool) -> &'static str {
    if direct {
        "SELECT id, channel_id, user_id, content, 'markdown' AS content_format, 1 AS editable,
                created_at, updated_at, NULL AS metadata, 0 AS preview_removed FROM direct_messages"
    } else {
        "SELECT id, channel_id, user_id, content, content_format, editable,
                created_at, updated_at, metadata, preview_removed FROM messages"
    }
}

#[derive(Debug, sqlx::FromRow)]
pub struct MessageRow {
    pub id: i64,
    pub channel_id: i64,
    pub user_id: i64,
    pub content: Option<String>,
    pub content_format: Option<String>,
    pub metadata: Option<String>,
    pub preview_removed: bool,
    pub editable: Option<bool>,
    pub created_at: i64,
    pub updated_at: Option<i64>,
}

pub async fn message_row(pool: &SqlitePool, id: i64) -> sqlx::Result<Option<MessageRow>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{} WHERE id = ?",
        message_select(id < 0)
    )))
    .bind(id)
    .fetch_optional(pool)
    .await
}

pub struct CustomEmoji {
    pub id: i64,
    pub name: String,
    pub file_id: i64,
    file_name: String,
}

/// Every custom emoji, for turning stored rows into tokens.
pub struct EmojiIndex(Vec<CustomEmoji>);

impl EmojiIndex {
    pub async fn load(pool: &SqlitePool) -> sqlx::Result<EmojiIndex> {
        let rows: Vec<(i64, String, i64, String)> = sqlx::query_as(
            "SELECT e.id, e.name, e.file_id, f.name FROM emojis e JOIN files f ON f.id = e.file_id",
        )
        .fetch_all(pool)
        .await?;
        Ok(EmojiIndex(
            rows.into_iter()
                .map(|(id, name, file_id, file_name)| CustomEmoji {
                    id,
                    name,
                    file_id,
                    file_name,
                })
                .collect(),
        ))
    }

    /// For legacy HTML: the stored image file first, since names change.
    fn legacy(&self, name: Option<&str>, file: Option<&str>) -> Option<(i64, String)> {
        file.and_then(|f| self.0.iter().find(|e| e.file_name == f))
            .or_else(|| name.and_then(|n| self.0.iter().find(|e| e.name == n)))
            .map(|e| (e.id, e.name.clone()))
    }

    /// The token for a stored reaction (see the module docs).
    pub fn reaction_token(&self, stored: &str, file_id: Option<i64>) -> String {
        if let Some(file_id) = file_id {
            return match self.0.iter().find(|e| e.file_id == file_id) {
                Some(e) => format!("<:{}:{}>", e.name, e.id),
                None => format!(":{stored}:"),
            };
        }
        if !stored.is_ascii() {
            return stored.to_string();
        }
        match emojis::get_by_shortcode(stored) {
            Some(emoji) => emoji.as_str().to_string(),
            // A custom emoji that was deleted, which clears `file_id`.
            None => format!(":{stored}:"),
        }
    }
}

/// What a Unicode reaction is stored as: its GitHub shortcode when it has
/// one, as v2.8 clients send, otherwise the emoji itself.
pub fn stored_reaction(emoji: &str) -> String {
    emojis::get(emoji)
        .and_then(|e| e.shortcode())
        .map_or_else(|| emoji.to_string(), str::to_string)
}

/// The emoji id in a `<:name:emojiId>` token.
pub fn custom_emoji_id(token: &str) -> Option<i64> {
    let inner = token.strip_prefix("<:")?.strip_suffix('>')?;
    let (name, id) = inner.rsplit_once(':')?;
    (!name.is_empty()).then_some(())?;
    id.parse().ok()
}

fn content(row: &MessageRow, emoji: &EmojiIndex) -> String {
    let raw = row.content.as_deref().unwrap_or_default();
    if row.content_format.as_deref() == Some(MARKDOWN) {
        raw.to_string()
    } else {
        markdown::html_to_markdown(raw, &|name, file| emoji.legacy(name, file))
    }
}

fn ids_json(ids: impl IntoIterator<Item = i64>) -> String {
    serde_json::to_string(&ids.into_iter().collect::<Vec<_>>()).expect("ids serialize")
}

pub fn reactions_table(id: i64) -> &'static str {
    if id < 0 {
        "direct_reactions"
    } else {
        "message_reactions"
    }
}

/// Messages with their attachments and reactions, in the order given.
pub async fn messages(state: &AppState, rows: Vec<MessageRow>) -> sqlx::Result<Vec<Message>> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let pool = &state.db.read;
    let ids = ids_json(rows.iter().map(|r| r.id));
    let attachments: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT message_id, file_id FROM message_files WHERE message_id IN (SELECT value FROM json_each(?))
         ORDER BY created_at, file_id",
    )
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    let refs = files::file_refs(pool, &attachments.iter().map(|a| a.1).collect::<Vec<_>>()).await?;
    let table = reactions_table(rows[0].id);
    let reactions: Vec<(i64, i64, String, Option<i64>, i64)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT message_id, user_id, emoji, file_id, created_at FROM {table}
         WHERE message_id IN (SELECT value FROM json_each(?)) ORDER BY created_at, user_id",
        )))
        .bind(&ids)
        .fetch_all(pool)
        .await?;
    let emoji = EmojiIndex::load(pool).await?;

    let mut files_of: HashMap<i64, Vec<FileRef>> = HashMap::new();
    for (message_id, file_id) in attachments {
        if let Some(file) = refs.get(&file_id) {
            files_of.entry(message_id).or_default().push(file.clone());
        }
    }
    let mut reactions_of: HashMap<i64, Vec<Reaction>> = HashMap::new();
    for (message_id, user_id, stored, file_id, created_at) in reactions {
        reactions_of.entry(message_id).or_default().push(Reaction {
            user_id,
            emoji: emoji.reaction_token(&stored, file_id),
            created_at,
        });
    }
    Ok(rows
        .into_iter()
        .map(|row| Message {
            content: content(&row, &emoji),
            id: row.id,
            channel_id: row.channel_id,
            user_id: row.user_id,
            editable: row.editable.unwrap_or(true),
            created_at: row.created_at,
            updated_at: row.updated_at,
            files: files_of.remove(&row.id).unwrap_or_default(),
            reactions: reactions_of.remove(&row.id).unwrap_or_default(),
            preview: row
                .metadata
                .as_deref()
                .filter(|_| !row.preview_removed)
                .and_then(|raw| preview::from_metadata(&state.auth_secret, row.id, raw)),
        })
        .collect())
}

pub async fn message(state: &AppState, id: i64) -> sqlx::Result<Option<Message>> {
    let Some(row) = message_row(&state.db.read, id).await? else {
        return Ok(None);
    };
    Ok(messages(state, vec![row]).await?.pop())
}

/// Manual removal and quota eviction both publish the final state once per
/// message, even when the server evicts several attachments from one post.
pub async fn remove_attachments(state: &AppState, file_ids: &[i64]) -> sqlx::Result<()> {
    let _guard = state.message_updates.lock().await;
    let mut affected = BTreeSet::new();
    for &id in file_ids {
        affected.extend(files::remove_file(state, id).await?);
    }
    for id in affected {
        let Some(message) = message(state, id).await? else {
            continue;
        };
        if message.content.trim().is_empty() && message.files.is_empty() {
            delete_with_files(state, id, message.channel_id).await?;
        } else {
            access::send_to_viewers(state, message.channel_id, Event::MessageUpdated(message))
                .await?;
        }
    }
    Ok(())
}

/// Deletes a message and its attachments, and tells its channel. The caller
/// holds `message_updates` through publication.
pub async fn delete_with_files(
    state: &AppState,
    message_id: i64,
    channel_id: i64,
) -> sqlx::Result<()> {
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
    .await
}

pub async fn publish_update(state: &AppState, id: i64) -> sqlx::Result<Option<Message>> {
    let Some(message) = message(state, id).await? else {
        return Ok(None);
    };
    access::send_to_viewers(
        state,
        message.channel_id,
        Event::MessageUpdated(message.clone()),
    )
    .await?;
    Ok(Some(message))
}

/// Every custom emoji, or one.
pub async fn emojis(pool: &SqlitePool, only: Option<i64>) -> sqlx::Result<Vec<Emoji>> {
    let rows: Vec<(i64, String, i64, i64, i64)> = sqlx::query_as(
        "SELECT id, name, file_id, user_id, created_at FROM emojis WHERE ?1 IS NULL OR id = ?1 ORDER BY id",
    )
    .bind(only)
    .fetch_all(pool)
    .await?;
    let refs = files::file_refs(pool, &rows.iter().map(|r| r.2).collect::<Vec<_>>()).await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, name, file_id, user_id, created_at)| {
            Some(Emoji {
                id,
                name,
                file: refs.get(&file_id)?.clone(),
                user_id,
                created_at,
            })
        })
        .collect())
}

/// The user's read state in each of `channel_ids`.
///
/// Unread messages are other members' messages after the last read one.
/// When that message was deleted (which clears the id), the time it was
/// read decides instead, so the whole channel does not turn unread.
pub async fn read_states(
    pool: &SqlitePool,
    user_id: i64,
    channel_ids: &[i64],
) -> sqlx::Result<Vec<ReadState>> {
    let counts: HashMap<i64, i64> = sqlx::query_as(
        "SELECT m.channel_id, COUNT(*) FROM messages m
         LEFT JOIN channel_read_states rs ON rs.channel_id = m.channel_id AND rs.user_id = ?1
         WHERE m.user_id != ?1 AND m.channel_id IN (SELECT value FROM json_each(?2))
           AND (rs.user_id IS NULL
             OR (rs.last_read_message_id IS NOT NULL AND m.id > rs.last_read_message_id)
             OR (rs.last_read_message_id IS NULL AND m.created_at > rs.last_read_at))
         GROUP BY m.channel_id",
    )
    .bind(user_id)
    .bind(ids_json(channel_ids.iter().copied()))
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();
    let last_read: HashMap<i64, Option<i64>> = sqlx::query_as(
        "SELECT channel_id, last_read_message_id FROM channel_read_states WHERE user_id = ?",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();
    Ok(channel_ids
        .iter()
        .map(|&channel_id| ReadState {
            channel_id,
            last_read_message_id: last_read.get(&channel_id).copied().flatten(),
            unread_count: counts.get(&channel_id).copied().unwrap_or(0),
        })
        .collect())
}

pub async fn read_state(
    pool: &SqlitePool,
    user_id: i64,
    channel_id: i64,
) -> sqlx::Result<ReadState> {
    Ok(read_states(pool, user_id, &[channel_id])
        .await?
        .pop()
        .expect("one channel in, one out"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index() -> EmojiIndex {
        EmojiIndex(vec![CustomEmoji {
            id: 3,
            name: "party".into(),
            file_id: 9,
            file_name: "0190-party.png".into(),
        }])
    }

    #[test]
    fn reactions_read_what_either_server_stored() {
        let index = index();
        assert_eq!(index.reaction_token("+1", None), "👍");
        assert_eq!(index.reaction_token("tada", None), "🎉");
        assert_eq!(index.reaction_token("🫨", None), "🫨");
        assert_eq!(index.reaction_token("party", Some(9)), "<:party:3>");
        // The custom emoji was deleted.
        assert_eq!(index.reaction_token("party", Some(10)), ":party:");
        assert_eq!(index.reaction_token("party", None), ":party:");
        assert_eq!(stored_reaction("👍"), "+1");
        assert_eq!(stored_reaction("hello"), "hello");
    }

    #[test]
    fn custom_emoji_tokens_parse() {
        assert_eq!(custom_emoji_id("<:party:3>"), Some(3));
        assert_eq!(custom_emoji_id("<:a_b:12>"), Some(12));
        assert_eq!(custom_emoji_id("<::3>"), None);
        assert_eq!(custom_emoji_id("<:party:x>"), None);
        assert_eq!(custom_emoji_id("👍"), None);
    }
}
