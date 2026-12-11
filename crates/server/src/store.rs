//! Reads that turn database rows into protocol types, and the global
//! permission check. s1 grows the permission check with channel overrides.

use std::collections::{HashMap, HashSet};

use ripcord_protocol::{
    Category, Channel, ChannelKind, ErrorCode, Member, Permission, PresenceStatus, Role, ServerInfo,
};
use sqlx::SqlitePool;

use crate::{
    error::{ApiError, ApiResult},
    seed::OWNER_ROLE_ID,
    state::AppState,
};

pub async fn server_info(pool: &SqlitePool) -> sqlx::Result<ServerInfo> {
    let (id, name, description, password, allow_new_users): (
        String,
        String,
        Option<String>,
        Option<String>,
        bool,
    ) = sqlx::query_as(
        "SELECT server_id, name, description, password, allow_new_users FROM settings LIMIT 1",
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
);

macro_rules! member_query {
    ($tail:literal) => {
        concat!(
            "SELECT id, name, bio, banner_color, banned, presence_status, created_at FROM users ",
            $tail
        )
    };
}

fn to_member(row: MemberRow, role_ids: Vec<i64>, online: bool) -> Member {
    let (id, name, bio, banner_color, banned, presence, created_at) = row;
    Member {
        id,
        name,
        bio,
        banner_color,
        role_ids,
        banned,
        status: match (online, presence.as_str()) {
            (false, _) => PresenceStatus::Offline,
            (true, "away") => PresenceStatus::Away,
            (true, _) => PresenceStatus::Online,
        },
        created_at,
    }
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
    Ok(Some(to_member(row, role_ids, state.hub.is_online(user_id))))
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
    let online = state.hub.online_users();
    Ok(rows
        .into_iter()
        .map(|row| {
            let id = row.0;
            to_member(
                row,
                roles.remove(&id).unwrap_or_default(),
                online.contains(&id),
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

/// Channels the user can see. Until s1 adds overrides, private channels are
/// visible to Owners only.
pub async fn visible_channels(pool: &SqlitePool, is_owner: bool) -> sqlx::Result<Vec<Channel>> {
    #[derive(sqlx::FromRow)]
    struct ChannelRow {
        id: i64,
        kind: String,
        name: String,
        topic: Option<String>,
        private: bool,
        position: i64,
        category_id: Option<i64>,
    }
    let rows: Vec<ChannelRow> = sqlx::query_as(
        "SELECT id, type AS kind, name, topic, private, position, category_id FROM channels
         WHERE ? OR private = 0 ORDER BY position, id",
    )
    .bind(is_owner)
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
        })
        .collect())
}

/// A user's global permissions: the union of their roles'. Owners hold all.
pub struct Grants {
    pub is_owner: bool,
    permissions: HashSet<Permission>,
}

impl Grants {
    pub fn has(&self, permission: Permission) -> bool {
        self.is_owner || self.permissions.contains(&permission)
    }
}

pub async fn grants(pool: &SqlitePool, user_id: i64) -> sqlx::Result<Grants> {
    let is_owner = role_ids(pool, user_id).await?.contains(&OWNER_ROLE_ID);
    let permissions = sqlx::query_scalar::<_, String>(
        "SELECT DISTINCT rp.permission FROM role_permissions rp
         JOIN user_roles ur ON ur.role_id = rp.role_id WHERE ur.user_id = ?",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?
    .iter()
    .filter_map(|p| Permission::parse(p))
    .collect();
    Ok(Grants {
        is_owner,
        permissions,
    })
}

pub async fn require(pool: &SqlitePool, user_id: i64, permission: Permission) -> ApiResult<Grants> {
    let grants = grants(pool, user_id).await?;
    if grants.has(permission) {
        Ok(grants)
    } else {
        Err(ApiError::new(
            ErrorCode::Forbidden,
            format!("Missing permission {}", permission.as_str()),
        ))
    }
}
