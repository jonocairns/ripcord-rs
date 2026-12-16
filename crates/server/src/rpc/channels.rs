//! Categories, channels, and channel overrides, matching
//! `apps/server/src/routers/categories` and `channels`. Every change that can
//! alter who sees a channel runs inside an `access::Change`, so connected
//! users get the channels they gain or lose live.

use ripcord_protocol::{
    Category, Channel, ChannelKind, ChannelOverride, ChannelPermission, Deleted, Empty, ErrorCode,
    Event, Permission, methods::*,
};
use serde_json::json;

use super::{Ctx, check_len};
use crate::{
    access::{self, Change},
    db::{activity, now_ms},
    error::{ApiError, ApiResult},
    state::AppState,
    store,
};

async fn existing_category(state: &AppState, id: i64) -> ApiResult<Category> {
    store::category(&state.db.read, id)
        .await?
        .ok_or_else(|| ApiError::not_found("Category not found"))
}

/// The channel, after checking the caller may manage it: a private channel
/// also needs `VIEW_CHANNEL`.
async fn manageable_channel((state, session): Ctx<'_>, id: i64) -> ApiResult<Channel> {
    let channel = store::channel(&state.db.read, id)
        .await?
        .ok_or_else(|| ApiError::not_found("Channel not found"))?;
    if channel.private {
        access::require_channel(
            &state.db.read,
            session.user_id,
            id,
            ChannelPermission::ViewChannel,
        )
        .await?;
    }
    Ok(channel)
}

pub async fn create_category(
    (state, session): Ctx<'_>,
    p: CreateCategoryParams,
) -> ApiResult<Category> {
    access::require(
        &state.db.read,
        session.user_id,
        Permission::ManageCategories,
    )
    .await?;
    check_len("name", &p.name, 1, 32)?;
    let mut tx = state.db.write.begin().await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO categories (name, position, created_at)
         SELECT ?, COALESCE(MAX(position), 0) + 1, ? FROM categories RETURNING id",
    )
    .bind(&p.name)
    .bind(now_ms())
    .fetch_one(&mut *tx)
    .await?;
    activity(
        &mut tx,
        "CREATED_CATEGORY",
        Some(session.user_id),
        Some(json!({ "categoryId": id, "categoryName": p.name })),
        None,
    )
    .await?;
    tx.commit().await?;
    let category = existing_category(state, id).await?;
    state
        .hub
        .broadcast(Event::CategoryCreated(category.clone()));
    Ok(category)
}

pub async fn update_category(
    (state, session): Ctx<'_>,
    p: UpdateCategoryParams,
) -> ApiResult<Category> {
    access::require(
        &state.db.read,
        session.user_id,
        Permission::ManageCategories,
    )
    .await?;
    check_len("name", &p.name, 1, 32)?;
    let mut tx = state.db.write.begin().await?;
    let updated = sqlx::query("UPDATE categories SET name = ?, updated_at = ? WHERE id = ?")
        .bind(&p.name)
        .bind(now_ms())
        .bind(p.category_id)
        .execute(&mut *tx)
        .await?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::not_found("Category not found"));
    }
    activity(
        &mut tx,
        "UPDATED_CATEGORY",
        Some(session.user_id),
        Some(json!({ "categoryId": p.category_id, "values": { "name": p.name } })),
        None,
    )
    .await?;
    tx.commit().await?;
    let category = existing_category(state, p.category_id).await?;
    state
        .hub
        .broadcast(Event::CategoryUpdated(category.clone()));
    Ok(category)
}

pub async fn delete_category(ctx: Ctx<'_>, p: CategoryIdParams) -> ApiResult<Empty> {
    let (state, session) = ctx;
    access::require(
        &state.db.read,
        session.user_id,
        Permission::ManageCategories,
    )
    .await?;
    let category = existing_category(state, p.category_id).await?;
    // Every channel change takes the same lock, so the category's channels
    // cannot change between these checks and the delete.
    let change = Change::begin(state).await?;
    let channels: Vec<(i64, bool)> =
        sqlx::query_as("SELECT id, private FROM channels WHERE category_id = ?")
            .bind(category.id)
            .fetch_all(&state.db.read)
            .await?;
    if !channels.is_empty() {
        access::require(&state.db.read, session.user_id, Permission::ManageChannels).await?;
        for (id, _) in channels.iter().filter(|(_, private)| *private) {
            access::require_channel(
                &state.db.read,
                session.user_id,
                *id,
                ChannelPermission::ViewChannel,
            )
            .await?;
        }
    }
    let mut tx = state.db.write.begin().await?;
    sqlx::query("DELETE FROM channels WHERE category_id = ?")
        .bind(category.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM categories WHERE id = ?")
        .bind(category.id)
        .execute(&mut *tx)
        .await?;
    activity(
        &mut tx,
        "DELETED_CATEGORY",
        Some(session.user_id),
        Some(json!({ "categoryId": category.id, "categoryName": category.name })),
        None,
    )
    .await?;
    tx.commit().await?;
    // The channel deletions go first, so clients never hold an orphan.
    change.publish().await?;
    state
        .hub
        .broadcast(Event::CategoryDeleted(Deleted { id: category.id }));
    Ok(Empty {})
}

pub async fn reorder_categories(
    (state, session): Ctx<'_>,
    p: ReorderCategoriesParams,
) -> ApiResult<Empty> {
    access::require(
        &state.db.read,
        session.user_id,
        Permission::ManageCategories,
    )
    .await?;
    let now = now_ms();
    let mut tx = state.db.write.begin().await?;
    for (index, id) in p.category_ids.iter().enumerate() {
        sqlx::query("UPDATE categories SET position = ?, updated_at = ? WHERE id = ?")
            .bind(index as i64 + 1)
            .bind(now)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(first) = p.category_ids.first() {
        activity(
            &mut tx,
            "UPDATED_CATEGORY",
            Some(session.user_id),
            Some(json!({ "categoryId": first, "values": { "position": p.category_ids.len() } })),
            None,
        )
        .await?;
    }
    tx.commit().await?;
    for category in store::categories(&state.db.read).await? {
        if p.category_ids.contains(&category.id) {
            state.hub.broadcast(Event::CategoryUpdated(category));
        }
    }
    Ok(Empty {})
}

pub async fn create_channel(
    (state, session): Ctx<'_>,
    p: CreateChannelParams,
) -> ApiResult<Channel> {
    access::require(&state.db.read, session.user_id, Permission::ManageChannels).await?;
    check_len("name", &p.name, 1, 27)?;
    let kind = match p.kind {
        ChannelKind::Text => "TEXT",
        ChannelKind::Voice => "VOICE",
        ChannelKind::Direct | ChannelKind::GroupDirect | ChannelKind::Unknown => {
            return Err(ApiError::field(
                ErrorCode::BadRequest,
                "kind",
                "Unknown channel kind",
            ));
        }
    };
    existing_category(state, p.category_id).await?;
    let change = Change::begin(state).await?;
    let now = now_ms();
    let mut tx = state.db.write.begin().await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO channels (type, name, position, file_access_token, file_access_token_updated_at,
            category_id, created_at)
         SELECT ?1, ?2, COALESCE(MAX(position) + 1, 0), ?3, ?4, ?5, ?4 FROM channels WHERE category_id = ?5
         RETURNING id",
    )
    .bind(kind)
    .bind(&p.name)
    .bind(uuid::Uuid::now_v7().to_string())
    .bind(now)
    .bind(p.category_id)
    .fetch_one(&mut *tx)
    .await?;
    activity(
        &mut tx,
        "CREATED_CHANNEL",
        Some(session.user_id),
        Some(json!({ "channelId": id, "channelName": p.name, "type": kind })),
        None,
    )
    .await?;
    tx.commit().await?;
    change.publish().await?;
    store::channel(&state.db.read, id)
        .await?
        .ok_or_else(|| ApiError::not_found("Channel not found"))
}

pub async fn update_channel(ctx: Ctx<'_>, p: UpdateChannelParams) -> ApiResult<Channel> {
    let (state, session) = ctx;
    access::require(&state.db.read, session.user_id, Permission::ManageChannels).await?;
    if let Some(name) = &p.name {
        check_len("name", name, 2, 27)?;
    }
    if let Some(topic) = &p.topic {
        check_len("topic", topic, 0, 128)?;
    }
    if p.voice_bitrate
        .is_some_and(|b| ![64_000, 96_000, 128_000].contains(&b))
    {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "voiceBitrate",
            "Voice bitrate must be 64000, 96000, or 128000",
        ));
    }
    let change = Change::begin(state).await?;
    let old = manageable_channel(ctx, p.channel_id).await?;
    let topic = match &p.topic {
        None => old.topic,
        Some(topic) if topic.is_empty() => None,
        Some(topic) => Some(topic.clone()),
    };
    let mut tx = state.db.write.begin().await?;
    sqlx::query(
        "UPDATE channels SET name = ?, topic = ?, private = ?, voice_bitrate = ?, voice_dtx = ?,
            updated_at = ? WHERE id = ?",
    )
    .bind(p.name.as_ref().unwrap_or(&old.name))
    .bind(topic)
    .bind(p.private.unwrap_or(old.private))
    .bind(p.voice_bitrate.unwrap_or(old.voice_bitrate))
    .bind(p.voice_dtx.unwrap_or(old.voice_dtx))
    .bind(now_ms())
    .bind(old.id)
    .execute(&mut *tx)
    .await?;
    activity(
        &mut tx,
        "UPDATED_CHANNEL",
        Some(session.user_id),
        Some(json!({ "channelId": old.id, "values": p })),
        None,
    )
    .await?;
    tx.commit().await?;
    change.publish().await?;
    store::channel(&state.db.read, old.id)
        .await?
        .ok_or_else(|| ApiError::not_found("Channel not found"))
}

pub async fn delete_channel(ctx: Ctx<'_>, p: ChannelIdParams) -> ApiResult<Empty> {
    let (state, session) = ctx;
    access::require(&state.db.read, session.user_id, Permission::ManageChannels).await?;
    let change = Change::begin(state).await?;
    let channel = manageable_channel(ctx, p.channel_id).await?;
    let mut tx = state.db.write.begin().await?;
    sqlx::query("DELETE FROM channels WHERE id = ?")
        .bind(channel.id)
        .execute(&mut *tx)
        .await?;
    activity(
        &mut tx,
        "DELETED_CHANNEL",
        Some(session.user_id),
        Some(json!({ "channelId": channel.id, "channelName": channel.name })),
        None,
    )
    .await?;
    tx.commit().await?;
    change.publish().await?;
    Ok(Empty {})
}

/// The new order of a category's channels, as v2.8's reorder: the listed
/// channels the caller can see, in list order and without repeats, then the
/// visible channels left out. Hidden channels keep their slots. `current`
/// is the category's channels by position, each with whether it is visible.
fn reorder(current: &[(i64, bool)], requested: &[i64]) -> Vec<i64> {
    let mut ordered: Vec<i64> = Vec::new();
    for id in requested
        .iter()
        .chain(current.iter().filter(|(_, v)| *v).map(|(id, _)| id))
    {
        if current.contains(&(*id, true)) && !ordered.contains(id) {
            ordered.push(*id);
        }
    }
    let mut visible = ordered.into_iter();
    current
        .iter()
        .map(|(id, v)| {
            if *v {
                visible.next().unwrap_or(*id)
            } else {
                *id
            }
        })
        .collect()
}

pub async fn reorder_channels(
    (state, session): Ctx<'_>,
    p: ReorderChannelsParams,
) -> ApiResult<Empty> {
    access::require(&state.db.read, session.user_id, Permission::ManageChannels).await?;
    let change = Change::begin(state).await?;
    // Read the grants under the lock, with the membership they decide.
    let grants =
        access::require(&state.db.read, session.user_id, Permission::ManageChannels).await?;
    let overrides = access::channel_overrides(&state.db.read, None).await?;
    let current: Vec<(i64, bool)> = store::channels(&state.db.read, None)
        .await?
        .into_iter()
        .filter(|c| c.category_id == Some(p.category_id))
        .map(|c| {
            let rules = overrides.get(&c.id).map_or(&[][..], Vec::as_slice);
            let visible = grants.has_channel(c.private, rules, ChannelPermission::ViewChannel);
            (c.id, visible)
        })
        .collect();
    let now = now_ms();
    let mut tx = state.db.write.begin().await?;
    for (index, id) in reorder(&current, &p.channel_ids).into_iter().enumerate() {
        sqlx::query("UPDATE channels SET position = ?, updated_at = ? WHERE id = ?")
            .bind(index as i64 + 1)
            .bind(now)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(first) = p.channel_ids.first() {
        activity(
            &mut tx,
            "UPDATED_CHANNEL",
            Some(session.user_id),
            Some(json!({ "channelId": first, "values": { "position": p.channel_ids.len() } })),
            None,
        )
        .await?;
    }
    tx.commit().await?;
    change.publish().await?;
    Ok(Empty {})
}

/// The statements for one override table: delete a subject's rows, and
/// insert one row.
type OverrideSql = (&'static str, &'static str);

const ROLE_OVERRIDE_SQL: OverrideSql = (
    "DELETE FROM channel_role_permissions WHERE channel_id = ? AND role_id = ?",
    "INSERT INTO channel_role_permissions (channel_id, role_id, permission, allow, created_at)
     VALUES (?, ?, ?, ?, ?)",
);
const USER_OVERRIDE_SQL: OverrideSql = (
    "DELETE FROM channel_user_permissions WHERE channel_id = ? AND user_id = ?",
    "INSERT INTO channel_user_permissions (channel_id, user_id, permission, allow, created_at)
     VALUES (?, ?, ?, ?, ?)",
);

/// Checks the caller may manage the channel's overrides and that the subject
/// exists. Returns the subject's statements and id.
async fn override_target(
    ctx: Ctx<'_>,
    subject: ChannelOverrideSubject,
) -> ApiResult<(OverrideSql, i64)> {
    let (state, session) = ctx;
    access::require(
        &state.db.read,
        session.user_id,
        Permission::ManageChannelPermissions,
    )
    .await?;
    manageable_channel(ctx, subject.channel_id).await?;
    match (subject.role_id, subject.user_id) {
        (Some(role_id), None) => {
            store::role(&state.db.read, role_id)
                .await?
                .ok_or_else(|| ApiError::not_found("Role not found"))?;
            Ok((ROLE_OVERRIDE_SQL, role_id))
        }
        (None, Some(user_id)) => {
            if !store::user_exists(&state.db.read, user_id).await? {
                return Err(ApiError::not_found("User not found"));
            }
            Ok((USER_OVERRIDE_SQL, user_id))
        }
        _ => Err(ApiError::new(
            ErrorCode::BadRequest,
            "Give exactly one of roleId and userId",
        )),
    }
}

pub async fn get_overrides(ctx: Ctx<'_>, p: ChannelIdParams) -> ApiResult<Vec<ChannelOverride>> {
    let (state, session) = ctx;
    access::require(
        &state.db.read,
        session.user_id,
        Permission::ManageChannelPermissions,
    )
    .await?;
    manageable_channel(ctx, p.channel_id).await?;
    Ok(
        access::channel_overrides(&state.db.read, Some(p.channel_id))
            .await?
            .remove(&p.channel_id)
            .unwrap_or_default(),
    )
}

pub async fn set_override(ctx: Ctx<'_>, p: SetChannelOverrideParams) -> ApiResult<Empty> {
    let (state, session) = ctx;
    if p.permissions.contains(&ChannelPermission::Unknown) {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "permissions",
            "Unknown channel permission",
        ));
    }
    let change = Change::begin(state).await?;
    let ((delete_sql, insert_sql), subject_id) = override_target(ctx, p.subject).await?;
    let now = now_ms();
    let mut tx = state.db.write.begin().await?;
    sqlx::query(delete_sql)
        .bind(p.subject.channel_id)
        .bind(subject_id)
        .execute(&mut *tx)
        .await?;
    for permission in ChannelPermission::ALL {
        sqlx::query(insert_sql)
            .bind(p.subject.channel_id)
            .bind(subject_id)
            .bind(permission.as_str())
            .bind(p.permissions.contains(&permission))
            .bind(now)
            .execute(&mut *tx)
            .await?;
    }
    activity(
        &mut tx,
        "UPDATED_CHANNEL_PERMISSIONS",
        Some(session.user_id),
        Some(json!({
            "channelId": p.subject.channel_id,
            "targetUserId": p.subject.user_id,
            "targetRoleId": p.subject.role_id,
            "permissions": p.permissions,
        })),
        None,
    )
    .await?;
    tx.commit().await?;
    change.publish().await?;
    Ok(Empty {})
}

pub async fn delete_override(ctx: Ctx<'_>, p: ChannelOverrideSubject) -> ApiResult<Empty> {
    let (state, session) = ctx;
    let change = Change::begin(state).await?;
    let ((delete_sql, _), subject_id) = override_target(ctx, p).await?;
    let mut tx = state.db.write.begin().await?;
    sqlx::query(delete_sql)
        .bind(p.channel_id)
        .bind(subject_id)
        .execute(&mut *tx)
        .await?;
    activity(
        &mut tx,
        "DELETED_CHANNEL_PERMISSIONS",
        Some(session.user_id),
        Some(json!({
            "channelId": p.channel_id,
            "targetUserId": p.user_id,
            "targetRoleId": p.role_id,
        })),
        None,
    )
    .await?;
    tx.commit().await?;
    change.publish().await?;
    Ok(Empty {})
}

#[cfg(test)]
mod tests {
    use super::reorder;

    /// Channels 1 to 4 by position; 2 is hidden from the caller.
    const CURRENT: [(i64, bool); 4] = [(1, true), (2, false), (3, true), (4, true)];

    #[test]
    fn hidden_channels_keep_their_slots() {
        assert_eq!(reorder(&CURRENT, &[4, 3, 1]), [4, 2, 3, 1]);
        // Naming the hidden channel does not move it.
        assert_eq!(reorder(&CURRENT, &[2, 4, 3, 1]), [4, 2, 3, 1]);
    }

    #[test]
    fn unknown_and_repeated_ids_are_ignored_and_left_out_ones_follow() {
        assert_eq!(reorder(&CURRENT, &[3, 99, 3]), [3, 2, 1, 4]);
        assert_eq!(reorder(&CURRENT, &[]), [1, 2, 3, 4]);
    }
}
