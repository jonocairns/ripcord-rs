//! Reads that turn database rows into protocol types. Permission checks and
//! channel visibility are in `access`.

use std::collections::HashMap;

use ripcord_protocol::{
    Category, Channel, ChannelKind, Invite, Member, Permission, PresenceStatus, Role, ServerInfo,
};
use sqlx::SqlitePool;

use crate::files;
use crate::state::AppState;

pub async fn server_info(pool: &SqlitePool) -> sqlx::Result<ServerInfo> {
    let (id, name, description, password, allow_new_users, logo_id): (
        String,
        String,
        Option<String>,
        Option<String>,
        bool,
        Option<i64>,
    ) = sqlx::query_as(
        "SELECT server_id, name, description, password, allow_new_users, logo_id FROM settings LIMIT 1",
    )
    .fetch_one(pool)
    .await?;
    Ok(ServerInfo {
        id,
        name,
        description,
        version: env!("CARGO_PKG_VERSION").to_string(),
        has_password: password.is_some_and(|p| !p.is_empty()),
        allow_new_users,
        logo: files::file_ref(pool, logo_id).await?,
        separate_registration: true,
        registration_name: true,
    })
}

type MemberRow = (
    i64,
    String,
    Option<String>,
    Option<String>,
    bool,
    String,
    i64,
    Option<i64>,
    Option<i64>,
);

macro_rules! member_query {
    ($tail:literal) => {
        concat!(
            "SELECT id, name, bio, banner_color, banned, presence_status, created_at, avatar_id, banner_id FROM users ",
            $tail
        )
    };
}

/// `idle` is the hub's view of the user's connections: `None` when they have
/// none, otherwise whether every one of them is idle.
/// `images` holds the avatar and banner files by id.
fn to_member(
    row: MemberRow,
    role_ids: Vec<i64>,
    idle: Option<bool>,
    images: &HashMap<i64, ripcord_protocol::FileRef>,
) -> Member {
    let (id, name, bio, banner_color, banned, presence, created_at, avatar_id, banner_id) = row;
    let image = |id: Option<i64>| id.and_then(|id| images.get(&id).cloned());
    Member {
        id,
        name,
        bio,
        banner_color,
        role_ids,
        banned,
        status: match (idle, presence.as_str()) {
            (None, _) => PresenceStatus::Offline,
            (Some(_), "away") => PresenceStatus::Away,
            (Some(true), _) => PresenceStatus::Idle,
            (Some(false), _) => PresenceStatus::Online,
        },
        created_at,
        avatar: image(avatar_id),
        banner: image(banner_id),
    }
}

async fn member_images(
    pool: &SqlitePool,
    rows: &[MemberRow],
) -> sqlx::Result<HashMap<i64, ripcord_protocol::FileRef>> {
    let ids: Vec<i64> = rows.iter().flat_map(|r| [r.7, r.8]).flatten().collect();
    files::file_refs(pool, &ids).await
}

pub async fn member(state: &AppState, user_id: i64) -> sqlx::Result<Option<Member>> {
    let Some(row) = sqlx::query_as::<_, MemberRow>(member_query!("WHERE id = ?"))
        .bind(user_id)
        .fetch_optional(&state.db.read)
        .await?
    else {
        return Ok(None);
    };
    let role_ids = role_ids(&state.db.read, user_id).await?;
    let images = member_images(&state.db.read, std::slice::from_ref(&row)).await?;
    Ok(Some(to_member(
        row,
        role_ids,
        state.hub.presence(user_id),
        &images,
    )))
}

pub async fn members(state: &AppState) -> sqlx::Result<Vec<Member>> {
    let rows: Vec<MemberRow> = sqlx::query_as(member_query!("ORDER BY id"))
        .fetch_all(&state.db.read)
        .await?;
    let mut roles: HashMap<i64, Vec<i64>> = HashMap::new();
    for (user_id, role_id) in
        sqlx::query_as::<_, (i64, i64)>("SELECT user_id, role_id FROM user_roles ORDER BY role_id")
            .fetch_all(&state.db.read)
            .await?
    {
        roles.entry(user_id).or_default().push(role_id);
    }
    let presences = state.hub.presences();
    let images = member_images(&state.db.read, &rows).await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let id = row.0;
            to_member(
                row,
                roles.remove(&id).unwrap_or_default(),
                presences.get(&id).copied(),
                &images,
            )
        })
        .collect())
}

pub async fn role_ids(pool: &SqlitePool, user_id: i64) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar("SELECT role_id FROM user_roles WHERE user_id = ? ORDER BY role_id")
        .bind(user_id)
        .fetch_all(pool)
        .await
}

pub async fn roles(pool: &SqlitePool) -> sqlx::Result<Vec<Role>> {
    let mut permissions: HashMap<i64, Vec<Permission>> = HashMap::new();
    for (role_id, permission) in sqlx::query_as::<_, (i64, String)>(
        "SELECT role_id, permission FROM role_permissions ORDER BY role_id, permission",
    )
    .fetch_all(pool)
    .await?
    {
        if let Some(permission) = Permission::parse(&permission) {
            permissions.entry(role_id).or_default().push(permission);
        }
    }
    let rows: Vec<(i64, String, String, bool, bool)> =
        sqlx::query_as("SELECT id, name, color, is_default, is_persistent FROM roles ORDER BY id")
            .fetch_all(pool)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, color, is_default, is_persistent)| Role {
            id,
            name,
            color,
            is_default,
            is_persistent,
            permissions: permissions.remove(&id).unwrap_or_default(),
        })
        .collect())
}

pub async fn categories(pool: &SqlitePool) -> sqlx::Result<Vec<Category>> {
    let rows: Vec<(i64, String, i64)> =
        sqlx::query_as("SELECT id, name, position FROM categories ORDER BY position, id")
            .fetch_all(pool)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, position)| Category { id, name, position })
        .collect())
}

/// Every channel, or one, ordered by position.
pub async fn channels(pool: &SqlitePool, only: Option<i64>) -> sqlx::Result<Vec<Channel>> {
    #[derive(sqlx::FromRow)]
    struct ChannelRow {
        id: i64,
        kind: String,
        name: String,
        topic: Option<String>,
        private: bool,
        position: i64,
        category_id: Option<i64>,
        voice_bitrate: Option<i64>,
        voice_dtx: Option<bool>,
    }
    let rows: Vec<ChannelRow> = sqlx::query_as(
        "SELECT id, type AS kind, name, topic, private, position, category_id, voice_bitrate, voice_dtx
         FROM channels WHERE ?1 IS NULL OR id = ?1 ORDER BY position, id",
    )
    .bind(only)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| Channel {
            id: row.id,
            kind: match row.kind.as_str() {
                "TEXT" => ChannelKind::Text,
                "VOICE" => ChannelKind::Voice,
                _ => ChannelKind::Unknown,
            },
            name: row.name,
            topic: row.topic,
            private: row.private,
            position: row.position,
            category_id: row.category_id,
            voice_bitrate: row.voice_bitrate.unwrap_or(96_000),
            voice_dtx: row.voice_dtx.unwrap_or(false),
        })
        .collect())
}

pub async fn user_exists(pool: &SqlitePool, user_id: i64) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE id = ?)")
        .bind(user_id)
        .fetch_one(pool)
        .await
}

pub async fn channel(pool: &SqlitePool, id: i64) -> sqlx::Result<Option<Channel>> {
    Ok(channels(pool, Some(id)).await?.pop())
}

pub async fn category(pool: &SqlitePool, id: i64) -> sqlx::Result<Option<Category>> {
    let row: Option<(i64, String, i64)> =
        sqlx::query_as("SELECT id, name, position FROM categories WHERE id = ?")
            .bind(id)
            .fetch_optional(pool)
            .await?;
    Ok(row.map(|(id, name, position)| Category { id, name, position }))
}

pub async fn role(pool: &SqlitePool, id: i64) -> sqlx::Result<Option<Role>> {
    Ok(roles(pool).await?.into_iter().find(|role| role.id == id))
}

pub async fn invites(pool: &SqlitePool) -> sqlx::Result<Vec<Invite>> {
    type InviteRow = (i64, String, i64, Option<i64>, i64, Option<i64>, i64);
    let rows: Vec<InviteRow> = sqlx::query_as(
        "SELECT id, code, creator_id, max_uses, uses, expires_at, created_at FROM invites ORDER BY id",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, code, creator_id, max_uses, uses, expires_at, created_at)| Invite {
                id,
                code,
                creator_id,
                max_uses,
                uses,
                expires_at,
                created_at,
            },
        )
        .collect())
}
