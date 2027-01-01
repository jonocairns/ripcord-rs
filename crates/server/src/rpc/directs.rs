//! Direct conversations use their own membership graph, never channel
//! overrides. Hold visibility through fan-out so a leave can't overtake it.

use ripcord_protocol::{
    ChannelKind, Deleted, DirectSummary, Empty, ErrorCode, Event, Message, ReadState, methods::*,
};
use sqlx::{SqliteConnection, SqlitePool};

use super::{Ctx, messages};
use crate::{
    chat,
    db::now_ms,
    error::{ApiError, ApiResult},
    state::AppState,
};

#[derive(sqlx::FromRow)]
struct Summary {
    id: i64,
    pair: bool,
    name: Option<String>,
    created_at: i64,
    last_message_at: Option<i64>,
    members: String,
}

/// Start from the caller's memberships. Both correlated subqueries seek
/// into one conversation's index, even when other groups have long histories.
async fn summaries(
    pool: &SqlitePool,
    user: i64,
    only: Option<i64>,
) -> sqlx::Result<Vec<DirectSummary>> {
    let rows: Vec<Summary> = sqlx::query_as(
        "SELECT d.id, d.user_low IS NOT NULL AS pair, d.name, d.created_at,
            (SELECT MAX(created_at) FROM direct_messages WHERE channel_id = d.id) AS last_message_at,
            (SELECT json_group_array(user_id) FROM channel_members WHERE channel_id = d.id) AS members
         FROM channel_members mine JOIN direct_channels d ON d.id = mine.channel_id
         WHERE mine.user_id = ?1 AND (?2 IS NULL OR mine.channel_id = ?2)"
    ).bind(user).bind(only).fetch_all(pool).await?;
    Ok(rows
        .into_iter()
        .map(|r| DirectSummary {
            id: r.id,
            name: r.name,
            created_at: r.created_at,
            last_message_at: r.last_message_at,
            member_ids: serde_json::from_str(&r.members).expect("SQLite array of user ids"),
            kind: if r.pair {
                ChannelKind::Direct
            } else {
                ChannelKind::GroupDirect
            },
        })
        .collect())
}

async fn reads(pool: &SqlitePool, user: i64, only: Option<i64>) -> sqlx::Result<Vec<ReadState>> {
    let rows: Vec<(i64, Option<i64>, i64)> = sqlx::query_as(
        "SELECT mine.channel_id, mine.last_read_message_id,
            (SELECT COUNT(*) FROM direct_messages m WHERE m.channel_id = mine.channel_id
             AND m.id > COALESCE(mine.last_read_message_id, -9007199254740992) AND m.user_id != ?1)
         FROM channel_members mine WHERE mine.user_id = ?1 AND (?2 IS NULL OR mine.channel_id = ?2)"
    ).bind(user).bind(only).fetch_all(pool).await?;
    Ok(rows
        .into_iter()
        .map(
            |(channel_id, last_read_message_id, unread_count)| ReadState {
                channel_id,
                last_read_message_id,
                unread_count,
                preview: None,
            },
        )
        .collect())
}

pub async fn inbox(
    pool: &SqlitePool,
    user: i64,
    read_states: &mut Vec<ReadState>,
) -> sqlx::Result<Vec<DirectSummary>> {
    let mut items = summaries(pool, user, None).await?;
    items.sort_by_key(|s| std::cmp::Reverse((s.last_message_at.unwrap_or(s.created_at), s.id)));
    read_states.extend(reads(pool, user, None).await?);
    Ok(items)
}

fn unavailable() -> ApiError {
    ApiError::forbidden("This conversation is unavailable")
}

pub async fn block((state, session): Ctx<'_>, p: SetDirectBlockParams) -> ApiResult<Empty> {
    let user = session.user_id;
    let _lock = state.visibility.write().await;
    if user == p.user_id || !crate::store::user_exists(&state.db.read, p.user_id).await? {
        return Err(unavailable());
    }
    let query = if p.blocked {
        "INSERT INTO direct_blocks (user_id, blocked_id) VALUES (?, ?) ON CONFLICT DO NOTHING"
    } else {
        "DELETE FROM direct_blocks WHERE user_id = ? AND blocked_id = ?"
    };
    let result = sqlx::query(query)
        .bind(user)
        .bind(p.user_id)
        .execute(&state.db.write)
        .await?;
    if result.rows_affected() > 0 {
        state.hub.send_to_user(user, Event::DirectBlockChanged(p));
    }
    Ok(Empty {})
}

pub(super) async fn require_member(pool: &SqlitePool, user: i64, id: i64) -> ApiResult<()> {
    sqlx::query("SELECT 1 FROM channel_members m JOIN users u ON u.id = m.user_id
                 WHERE m.channel_id = ? AND m.user_id = ? AND NOT u.banned AND NOT u.must_change_password")
        .bind(id).bind(user).fetch_optional(pool).await?.ok_or_else(unavailable)?;
    Ok(())
}

async fn recipients(state: &AppState, id: i64) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar(
        "SELECT m.user_id FROM channel_members m JOIN users u ON u.id = m.user_id
                        WHERE m.channel_id = ? AND NOT u.banned AND NOT u.must_change_password",
    )
    .bind(id)
    .fetch_all(&state.db.read)
    .await
}

pub(super) async fn publish(state: &AppState, id: i64, event: Event) -> sqlx::Result<()> {
    let users = recipients(state, id).await?;
    state.hub.send_where(|user| users.contains(&user), event);
    Ok(())
}

fn group_name(name: Option<&str>) -> ApiResult<Option<&str>> {
    let name = name.map(str::trim).filter(|s| !s.is_empty());
    if let Some(value) = name {
        super::check_len("name", value, 1, 64)?;
    }
    Ok(name)
}

async fn publish_group(state: &AppState, user: i64, id: i64) -> ApiResult<DirectSummary> {
    let summary = summaries(&state.db.read, user, Some(id))
        .await?
        .pop()
        .ok_or_else(unavailable)?;
    publish(state, id, Event::DirectUpdated(summary.clone())).await?;
    Ok(summary)
}

pub async fn create_group(ctx: Ctx<'_>, mut p: CreateGroupParams) -> ApiResult<DirectSummary> {
    let (state, session) = ctx;
    messages::require_send(ctx).await?;
    let name = group_name(p.name.as_deref())?;
    p.user_ids.push(session.user_id);
    let size = p.user_ids.len();
    p.user_ids.sort_unstable();
    p.user_ids.dedup();
    if !(3..=10).contains(&size) || p.user_ids.len() != size {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "userIds",
            "Choose 2 to 9 different people",
        ));
    }
    let ids = serde_json::to_string(&p.user_ids).expect("user ids serialize");
    let _lock = state.visibility.write().await;
    let mut tx = state.db.write.begin().await?;
    // Check every pair so a third person cannot circumvent a block.
    let eligible: bool = sqlx::query_scalar(
        "WITH picked AS (SELECT value FROM json_each(?1))
         SELECT (SELECT COUNT(*) FROM users WHERE id IN picked AND NOT banned) = json_array_length(?1)
         AND NOT EXISTS (SELECT 1 FROM direct_blocks WHERE user_id IN picked AND blocked_id IN picked)"
    ).bind(&ids).fetch_one(&mut *tx).await?;
    if !eligible {
        return Err(unavailable());
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO direct_channels (created_at, name) VALUES (?, ?) RETURNING id",
    )
    .bind(now_ms())
    .bind(name)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO channel_members (channel_id, user_id) SELECT ?, value FROM json_each(?)",
    )
    .bind(id)
    .bind(ids)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    publish_group(state, session.user_id, id).await
}

async fn require_group(ctx: Ctx<'_>, id: i64) -> ApiResult<()> {
    let (state, session) = ctx;
    require_member(&state.db.read, session.user_id, id).await?;
    sqlx::query("SELECT 1 FROM direct_channels WHERE id = ? AND user_low IS NULL")
        .bind(id)
        .fetch_optional(&state.db.read)
        .await?
        .ok_or_else(unavailable)?;
    Ok(())
}

pub async fn rename_group(ctx: Ctx<'_>, p: RenameGroupParams) -> ApiResult<DirectSummary> {
    let (state, session) = ctx;
    let name = group_name(p.name.as_deref())?;
    let _lock = state.visibility.write().await;
    require_group(ctx, p.channel_id).await?;
    sqlx::query("UPDATE direct_channels SET name = ? WHERE id = ?")
        .bind(name)
        .bind(p.channel_id)
        .execute(&state.db.write)
        .await?;
    publish_group(state, session.user_id, p.channel_id).await
}

pub async fn leave_group(ctx: Ctx<'_>, p: LeaveGroupParams) -> ApiResult<Empty> {
    let (state, session) = ctx;
    let _lock = state.visibility.write().await;
    require_group(ctx, p.channel_id).await?;
    sqlx::query("DELETE FROM channel_members WHERE user_id = ? AND channel_id = ?")
        .bind(session.user_id)
        .bind(p.channel_id)
        .execute(&state.db.write)
        .await?;
    state.hub.send_to_user(
        session.user_id,
        Event::DirectRemoved(Deleted { id: p.channel_id }),
    );
    refresh(state, p.channel_id).await?;
    Ok(Empty {})
}

/// After deleting a message, both the last activity and each reader's
/// unread total can change. Never send one reader's cursor to the others.
pub(super) async fn refresh(state: &AppState, id: i64) -> sqlx::Result<()> {
    let users = recipients(state, id).await?;
    let Some(&member) = users.first() else {
        return Ok(());
    };
    if let Some(summary) = summaries(&state.db.read, member, Some(id)).await?.pop() {
        state
            .hub
            .send_where(|user| users.contains(&user), Event::DirectUpdated(summary));
    }
    for user in users {
        if let Some(read) = reads(&state.db.read, user, Some(id)).await?.pop() {
            state.hub.send_to_user(user, Event::ChannelReadState(read));
        }
    }
    Ok(())
}

async fn pair(conn: &mut SqliteConnection, user: i64, peer: i64) -> ApiResult<i64> {
    let (low, high) = (user.min(peer), user.max(peer));
    if low == high {
        return Err(unavailable());
    }
    if let Some(id) =
        sqlx::query_scalar("SELECT id FROM direct_channels WHERE user_low = ? AND user_high = ?")
            .bind(low)
            .bind(high)
            .fetch_optional(&mut *conn)
            .await?
    {
        return Ok(id);
    }
    let id: i64 = sqlx::query_scalar("INSERT INTO direct_channels (user_low, user_high, created_at) VALUES (?, ?, ?) RETURNING id")
        .bind(low).bind(high).bind(now_ms()).fetch_one(&mut *conn).await?;
    sqlx::query("INSERT INTO channel_members (channel_id, user_id) VALUES (?1, ?2), (?1, ?3)")
        .bind(id)
        .bind(user)
        .bind(peer)
        .execute(conn)
        .await?;
    Ok(id)
}

pub async fn first_send(ctx: Ctx<'_>, p: SendDirectParams) -> ApiResult<Message> {
    messages::require_send(ctx).await?;
    send(ctx, Destination::Peer(p.peer_id), p.content, p.files).await
}

pub(super) enum Destination {
    Peer(i64),
    Existing(i64),
}

pub(super) async fn send(
    (state, session): Ctx<'_>,
    to: Destination,
    content: String,
    files: Vec<String>,
) -> ApiResult<Message> {
    if !files.is_empty() {
        return Err(ApiError::forbidden("Direct attachments are unavailable"));
    }
    messages::check_content(&content, false)?;
    let user = session.user_id;
    let _lock = state.visibility.write().await;
    let mut tx = state.db.write.begin().await?;
    let id = match to {
        Destination::Peer(peer) => {
            sqlx::query("SELECT 1 FROM users WHERE id = ? AND NOT banned")
                .bind(peer)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(unavailable)?;
            pair(&mut tx, user, peer).await?
        }
        Destination::Existing(id) => id,
    };
    require_contact(&mut tx, user, id, false).await?;
    let message_id: i64 = sqlx::query_scalar("INSERT INTO direct_messages (channel_id, user_id, content, created_at) VALUES (?, ?, ?, ?) RETURNING id")
        .bind(id).bind(user).bind(content).bind(now_ms()).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    let summary = summaries(&state.db.read, user, Some(id))
        .await?
        .pop()
        .ok_or_else(unavailable)?;
    let message = chat::message(state, message_id)
        .await?
        .ok_or_else(unavailable)?;
    for recipient in recipients(state, id).await? {
        state
            .hub
            .send_to_user(recipient, Event::DirectUpdated(summary.clone()));
        state
            .hub
            .send_to_user(recipient, Event::MessageCreated(message.clone()));
    }
    if let Some(alerts) = &state.alerts {
        alerts.message(&message);
    }
    Ok(message)
}

/// An existing group stays usable. A pair block stops contact in both
/// directions without telling the other person who blocked them.
pub(super) async fn require_contact(
    conn: &mut SqliteConnection,
    user: i64,
    id: i64,
    retracting_reaction: bool,
) -> ApiResult<()> {
    sqlx::query("SELECT 1 FROM channel_members m JOIN direct_channels d ON d.id = m.channel_id
                 JOIN users u ON u.id = m.user_id
                 WHERE m.channel_id = ? AND m.user_id = ? AND NOT u.banned AND NOT u.must_change_password
                 AND EXISTS (SELECT 1 FROM channel_members WHERE channel_id = d.id AND user_id != m.user_id)
                 AND (d.user_low IS NULL OR (
                    (SELECT COUNT(*) FROM users WHERE id IN (d.user_low,d.user_high) AND NOT banned) = 2
                    AND (? OR NOT EXISTS (SELECT 1 FROM direct_blocks WHERE user_id IN (d.user_low,d.user_high)
                                    AND blocked_id IN (d.user_low,d.user_high)))))")
        .bind(id).bind(user).bind(retracting_reaction).fetch_optional(conn).await?.ok_or_else(unavailable)?;
    Ok(())
}

pub async fn mark_read((state, session): Ctx<'_>, p: MarkDirectReadParams) -> ApiResult<ReadState> {
    let user = session.user_id;
    let _lock = state.visibility.write().await;
    require_member(&state.db.read, user, p.channel_id).await?;
    let updated = sqlx::query("UPDATE channel_members SET last_read_message_id = MAX(COALESCE(last_read_message_id, ?1), ?1)
        WHERE user_id = ?2 AND channel_id = ?3 AND EXISTS (SELECT 1 FROM direct_messages WHERE id = ?1 AND channel_id = ?3)")
        .bind(p.message_id).bind(user).bind(p.channel_id).execute(&state.db.write).await?;
    if updated.rows_affected() == 0 {
        return Err(unavailable());
    }
    let read = reads(&state.db.read, user, Some(p.channel_id))
        .await?
        .pop()
        .ok_or_else(unavailable)?;
    state
        .hub
        .send_to_user(user, Event::ChannelReadState(read.clone()));
    Ok(read)
}
