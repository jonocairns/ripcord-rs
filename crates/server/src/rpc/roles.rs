//! Roles and role assignment, matching `apps/server/src/routers/roles` and
//! `users/add-role.ts`, `remove-role.ts`, and `assert-can-grant-role.ts`.

use ripcord_protocol::{
    Deleted, Empty, ErrorCode, Event, MemberGrants, OWNER_ROLE_ID, Permission, Role, methods::*,
};
use serde_json::json;

use super::{
    Ctx,
    admin::{can_moderate, publish_user},
};
use crate::{
    access::{self, Change},
    db::{activity, now_ms},
    error::{ApiError, ApiResult},
    state::AppState,
    store,
};

/// `#rgb` or `#rrggbb`.
pub(super) fn is_hex_color(value: &str) -> bool {
    value
        .strip_prefix('#')
        .is_some_and(|hex| matches!(hex.len(), 3 | 6) && hex.chars().all(|c| c.is_ascii_hexdigit()))
}

async fn existing_role(state: &AppState, role_id: i64) -> ApiResult<Role> {
    store::role(&state.db.read, role_id)
        .await?
        .ok_or_else(|| ApiError::not_found("Role not found"))
}

/// Handing out a role, directly or by making it the default, grants all it
/// carries, so the caller must already hold every permission of it. Channel
/// overrides on the role also need `MANAGE_CHANNEL_PERMISSIONS`, which lets
/// its holder open any private channel anyway.
async fn assert_can_grant_role(
    state: &AppState,
    grants: &MemberGrants,
    role_id: i64,
) -> ApiResult<()> {
    if role_id == OWNER_ROLE_ID && !grants.is_owner {
        return Err(ApiError::forbidden(
            "Only server owners can perform this action",
        ));
    }
    let role = existing_role(state, role_id).await?;
    if !grants.has_all(role.permissions) {
        return Err(ApiError::forbidden(
            "You cannot assign a role with permissions that you do not have",
        ));
    }
    let opens_channels: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM channel_role_permissions WHERE role_id = ? AND allow = 1)",
    )
    .bind(role_id)
    .fetch_one(&state.db.read)
    .await?;
    if opens_channels && !grants.has(Permission::ManageChannelPermissions) {
        return Err(ApiError::forbidden(
            "You need the Manage channel permissions permission to assign a role with channel permissions",
        ));
    }
    Ok(())
}

pub async fn create((state, session): Ctx<'_>) -> ApiResult<Role> {
    access::require(&state.db.read, session.user_id, Permission::ManageRoles).await?;
    let mut tx = state.db.write.begin().await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO roles (name, color, is_default, is_persistent, created_at)
         VALUES ('New Role', '#ffffff', 0, 0, ?) RETURNING id",
    )
    .bind(now_ms())
    .fetch_one(&mut *tx)
    .await?;
    activity(
        &mut tx,
        "CREATED_ROLE",
        Some(session.user_id),
        Some(json!({ "roleId": id, "roleName": "New Role" })),
        None,
    )
    .await?;
    tx.commit().await?;
    let role = existing_role(state, id).await?;
    state.hub.broadcast(Event::RoleCreated(role.clone()));
    Ok(role)
}

pub async fn update((state, session): Ctx<'_>, p: UpdateRoleParams) -> ApiResult<Role> {
    let grants = access::require(&state.db.read, session.user_id, Permission::ManageRoles).await?;
    super::check_len("name", &p.name, 1, 26)?;
    if !is_hex_color(&p.color) {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "color",
            "Invalid hex color",
        ));
    }
    if p.permissions.contains(&Permission::Unknown) {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "permissions",
            "Unknown permission",
        ));
    }
    let existing = existing_role(state, p.role_id).await?;
    // Only newly added permissions are checked, so a role holding permissions
    // the caller lacks can still be renamed or lose permissions.
    let added = p
        .permissions
        .iter()
        .copied()
        .filter(|p| !existing.permissions.contains(p));
    if !grants.has_all(added) {
        return Err(ApiError::forbidden(
            "You cannot grant permissions that you do not have",
        ));
    }

    let now = now_ms();
    let mut tx = state.db.write.begin().await?;
    let updated = sqlx::query("UPDATE roles SET name = ?, color = ?, updated_at = ? WHERE id = ?")
        .bind(&p.name)
        .bind(&p.color)
        .bind(now)
        .bind(p.role_id)
        .execute(&mut *tx)
        .await?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::not_found("Role not found"));
    }
    // The Owner role holds every permission whatever its rows say.
    if p.role_id != OWNER_ROLE_ID {
        sqlx::query("DELETE FROM role_permissions WHERE role_id = ?")
            .bind(p.role_id)
            .execute(&mut *tx)
            .await?;
        let mut permissions = p.permissions.clone();
        permissions.sort_by_key(|p| p.as_str());
        permissions.dedup();
        for permission in permissions {
            sqlx::query(
                "INSERT INTO role_permissions (role_id, permission, created_at, updated_at) VALUES (?, ?, ?, ?)",
            )
            .bind(p.role_id)
            .bind(permission.as_str())
            .bind(now)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
    }
    activity(
        &mut tx,
        "UPDATED_ROLE",
        Some(session.user_id),
        Some(json!({ "roleId": p.role_id, "permissions": p.permissions, "values": p })),
        None,
    )
    .await?;
    tx.commit().await?;
    let role = existing_role(state, p.role_id).await?;
    state.hub.broadcast(Event::RoleUpdated(role.clone()));
    // Global permissions decide who may join voice and what they publish.
    crate::voice::revalidate(state).await?;
    Ok(role)
}

pub async fn delete((state, session): Ctx<'_>, p: RoleIdParams) -> ApiResult<Empty> {
    access::require(&state.db.read, session.user_id, Permission::ManageRoles).await?;
    let role = existing_role(state, p.role_id).await?;
    if role.is_persistent {
        return Err(ApiError::forbidden("Cannot delete a persistent role"));
    }
    // Deleting the role drops its channel overrides and moves its members to
    // the default role, which can change what they see.
    let change = Change::begin(state).await?;
    let mut tx = state.db.write.begin().await?;
    let default_id: Option<i64> =
        sqlx::query_scalar("SELECT id FROM roles WHERE is_default = 1 LIMIT 1")
            .fetch_optional(&mut *tx)
            .await?;
    let Some(default_id) = default_id else {
        return Err(ApiError::not_found("Default role not found"));
    };
    // Read inside the transaction: the role may have become the default.
    if default_id == role.id {
        return Err(ApiError::forbidden("Cannot delete the default role"));
    }
    let members: Vec<i64> = sqlx::query_scalar("SELECT user_id FROM user_roles WHERE role_id = ?")
        .bind(role.id)
        .fetch_all(&mut *tx)
        .await?;
    let now = now_ms();
    for user_id in &members {
        sqlx::query(
            "INSERT OR IGNORE INTO user_roles (user_id, role_id, created_at) VALUES (?, ?, ?)",
        )
        .bind(user_id)
        .bind(default_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    let deleted = sqlx::query("DELETE FROM roles WHERE id = ?")
        .bind(role.id)
        .execute(&mut *tx)
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(ApiError::not_found("Role not found"));
    }
    activity(
        &mut tx,
        "DELETED_ROLE",
        Some(session.user_id),
        Some(json!({ "roleId": role.id, "roleName": role.name })),
        None,
    )
    .await?;
    tx.commit().await?;
    state
        .hub
        .broadcast(Event::RoleDeleted(Deleted { id: role.id }));
    for user_id in members {
        publish_user(state, user_id).await?;
    }
    change.publish().await?;
    Ok(Empty {})
}

pub async fn set_default((state, session): Ctx<'_>, p: RoleIdParams) -> ApiResult<Empty> {
    let grants = access::require(&state.db.read, session.user_id, Permission::ManageRoles).await?;
    let role = existing_role(state, p.role_id).await?;
    if role.is_default {
        return Ok(Empty {});
    }
    // Every new account gets the default role, so this is a role grant.
    assert_can_grant_role(state, &grants, role.id).await?;
    let mut tx = state.db.write.begin().await?;
    let previous: Vec<(i64, String)> =
        sqlx::query_as("UPDATE roles SET is_default = 0 WHERE is_default = 1 RETURNING id, name")
            .fetch_all(&mut *tx)
            .await?;
    sqlx::query("UPDATE roles SET is_default = 1 WHERE id = ?")
        .bind(role.id)
        .execute(&mut *tx)
        .await?;
    activity(
        &mut tx,
        "UPDATED_DEFAULT_ROLE",
        Some(session.user_id),
        Some(json!({
            "newRoleId": role.id,
            "newRoleName": role.name,
            "oldRoleId": previous.first().map(|(id, _)| id),
            "oldRoleName": previous.first().map(|(_, name)| name),
        })),
        None,
    )
    .await?;
    tx.commit().await?;
    for id in previous.iter().map(|(id, _)| *id).chain([role.id]) {
        state
            .hub
            .broadcast(Event::RoleUpdated(existing_role(state, id).await?));
    }
    Ok(Empty {})
}

pub async fn add_to_user(ctx: Ctx<'_>, p: UserRoleParams) -> ApiResult<Empty> {
    let (state, session) = ctx;
    let grants = can_moderate(ctx, p.user_id).await?;
    assert_can_grant_role(state, &grants, p.role_id).await?;
    let change = Change::begin(state).await?;
    let mut tx = state.db.write.begin().await?;
    let inserted = sqlx::query(
        "INSERT OR IGNORE INTO user_roles (user_id, role_id, created_at) VALUES (?, ?, ?)",
    )
    .bind(p.user_id)
    .bind(p.role_id)
    .bind(now_ms())
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "User already has this role",
        ));
    }
    activity(
        &mut tx,
        "USER_ROLE_ADDED",
        Some(session.user_id),
        Some(json!({ "targetUserId": p.user_id, "roleId": p.role_id })),
        None,
    )
    .await?;
    tx.commit().await?;
    publish_user(state, p.user_id).await?;
    change.publish().await?;
    Ok(Empty {})
}

pub async fn remove_from_user(ctx: Ctx<'_>, p: UserRoleParams) -> ApiResult<Empty> {
    let (state, session) = ctx;
    let grants = can_moderate(ctx, p.user_id).await?;
    if p.role_id == OWNER_ROLE_ID && !grants.is_owner {
        return Err(ApiError::forbidden(
            "Only server owners can perform this action",
        ));
    }
    let change = Change::begin(state).await?;
    let mut tx = state.db.write.begin().await?;
    let deleted = sqlx::query("DELETE FROM user_roles WHERE user_id = ? AND role_id = ?")
        .bind(p.user_id)
        .bind(p.role_id)
        .execute(&mut *tx)
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(ApiError::not_found("User does not have this role"));
    }
    activity(
        &mut tx,
        "USER_ROLE_REMOVED",
        Some(session.user_id),
        Some(json!({ "targetUserId": p.user_id, "roleId": p.role_id })),
        None,
    )
    .await?;
    tx.commit().await?;
    publish_user(state, p.user_id).await?;
    change.publish().await?;
    Ok(Empty {})
}

#[cfg(test)]
mod tests {
    #[test]
    fn hex_colors() {
        for ok in ["#fff", "#A0b1C2"] {
            assert!(super::is_hex_color(ok), "{ok}");
        }
        for bad in ["fff", "#ffff", "#ggg", "#", "#ffffff0"] {
            assert!(!super::is_hex_color(bad), "{bad}");
        }
    }
}
