//! Reads messages, reactions, custom emoji, and read state into protocol
//! types. Request handlers are in `rpc::messages` and `rpc::media`.
//!
//! Rows this server writes hold Markdown and set `messages.content_format`
//! to `markdown`; rows v2.8 wrote hold HTML and leave it NULL, and are
//! converted when served. Reactions store what v2.8 stores, so either server
//! reads both: a GitHub shortcode (`+1`) for Unicode emoji, or the custom
//! emoji's name with its `file_id`.

use std::collections::{BTreeSet, HashMap};

use ripcord_protocol::{
    Emoji, Event, FileRef, Message, MessageDeleted, Reaction, ReadState, UnreadPreview,
};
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

fn content(raw: Option<String>, format: Option<&str>, emoji: &EmojiIndex) -> String {
    let raw = raw.unwrap_or_default();
    if format == Some(MARKDOWN) {
        raw
    } else {
        markdown::html_to_markdown(&raw, &|name, file| emoji.legacy(name, file))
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
            content: content(row.content, row.content_format.as_deref(), &emoji),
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
    // Both the replacement preview and whether this message counted as
    // unread depend on the viewer. Keep the audience fixed until fan-out.
    let _visibility = state.visibility.read().await;
    let Some(viewers) = access::channel_viewers(&state.db.read, channel_id).await? else {
        return Ok(());
    };
    state.hub.send_where(
        |id| viewers.contains(id),
        Event::MessageDeleted(MessageDeleted {
            id: message_id,
            channel_id,
        }),
    );
    let readers: Vec<_> = state
        .hub
        .online_users()
        .into_iter()
        .filter(|&id| viewers.contains(id))
        .collect();
    for (user, read) in reads_for(&state.db.read, &readers, &[channel_id]).await? {
        state.hub.send_to_user(user, Event::ChannelReadState(read));
    }
    Ok(())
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
pub async fn read_states(
    pool: &SqlitePool,
    user_id: i64,
    channel_ids: &[i64],
) -> sqlx::Result<Vec<ReadState>> {
    Ok(reads_for(pool, &[user_id], channel_ids)
        .await?
        .into_iter()
        .map(|(_, read)| read)
        .collect())
}

/// One reader's visible channels at sign-in, or one channel's online
/// viewers after a deletion. Only the newest unread body leaves SQLite.
///
/// Unread messages are other members' messages after the last read one.
/// When that message was deleted (which clears the id), the time it was
/// read decides instead, so the whole channel does not turn unread.
async fn reads_for(
    pool: &SqlitePool,
    readers: &[i64],
    channel_ids: &[i64],
) -> sqlx::Result<Vec<(i64, ReadState)>> {
    #[derive(sqlx::FromRow)]
    struct Unread {
        reader: i64,
        channel_id: i64,
        last_read_message_id: Option<i64>,
        total: i64,
        id: Option<i64>,
        user_id: Option<i64>,
        content: Option<String>,
        content_format: Option<String>,
    }
    let rows: Vec<Unread> = sqlx::query_as(
        "WITH unread AS (
            SELECT r.value AS reader, ch.value AS channel_id, rs.last_read_message_id,
                   COUNT(m.id) AS total, MAX(m.id) AS newest
            FROM json_each(?1) r CROSS JOIN json_each(?2) ch
            LEFT JOIN channel_read_states rs ON rs.channel_id = ch.value AND rs.user_id = r.value
            LEFT JOIN messages m ON m.channel_id = ch.value AND m.user_id != r.value
              AND m.id > COALESCE(rs.last_read_message_id, 0)
              AND (rs.user_id IS NULL OR rs.last_read_message_id IS NOT NULL OR m.created_at > rs.last_read_at)
            GROUP BY r.key, ch.key
         )
         SELECT u.reader, u.channel_id, u.last_read_message_id, u.total, m.id, m.user_id, m.content, m.content_format
         FROM unread u LEFT JOIN channels c ON c.id = u.channel_id
         LEFT JOIN messages m ON m.id = u.newest AND c.type = 'TEXT'",
    )
    .bind(ids_json(readers.iter().copied()))
    .bind(ids_json(channel_ids.iter().copied()))
    .fetch_all(pool)
    .await?;
    let emoji = if rows
        .iter()
        .any(|r| r.id.is_some() && r.content_format.as_deref() != Some(MARKDOWN))
    {
        EmojiIndex::load(pool).await?
    } else {
        EmojiIndex(Vec::new())
    };
    Ok(rows
        .into_iter()
        .map(|row| {
            let preview = row.id.zip(row.user_id).map(|(id, author)| {
                let text = content(row.content, row.content_format.as_deref(), &emoji);
                UnreadPreview::new(id, author, &text)
            });
            (
                row.reader,
                ReadState {
                    channel_id: row.channel_id,
                    last_read_message_id: row.last_read_message_id,
                    unread_count: row.total,
                    preview,
                },
            )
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
