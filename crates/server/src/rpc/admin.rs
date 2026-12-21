//! Server settings, invites, and kick and ban.

use ripcord_protocol::{
    Empty, ErrorCode, Event, Invite, OWNER_ROLE_ID, Permission, ServerInfo, close, methods::*,
};
use serde_json::json;

use super::Ctx;
use crate::{
    access,
    auth::password,
    db::{activity, now_ms},
    error::{ApiError, ApiResult},
    store,
};

pub(super) async fn publish_user(state: &crate::state::AppState, user_id: i64) -> ApiResult<()> {
    if let Some(member) = store::member(state, user_id).await? {
        state.hub.broadcast(Event::UserUpdated(member));
    }
    Ok(())
}

pub async fn update_settings(
    (state, session): Ctx<'_>,
    p: UpdateServerSettingsParams,
) -> ApiResult<ServerInfo> {
    access::require(&state.db.read, session.user_id, Permission::ManageSettings).await?;
    // The v2.8 limits.
    if let Some(name) = &p.name {
        super::check_len("name", name.trim(), 2, 24)?;
    }
    if let Some(description) = &p.description {
        super::check_len("description", description, 0, 128)?;
    }
    if let Some(password) = &p.password {
        super::check_len("password", password, 0, 32)?;
    }
    let password_hash = match &p.password {
        None => None,
        Some(empty) if empty.is_empty() => Some(String::new()),
        Some(new) => Some(password::hash(new.clone()).await?),
    };
    let mut tx = state.db.write.begin().await?;
    sqlx::query(
        "UPDATE settings SET name = COALESCE(?, name), description = COALESCE(?, description),
            password = COALESCE(?, password), allow_new_users = COALESCE(?, allow_new_users)",
    )
    .bind(&p.name)
    .bind(&p.description)
    .bind(password_hash)
    .bind(p.allow_new_users)
    .execute(&mut *tx)
    .await?;
    let values = json!({
        "allowNewUsers": p.allow_new_users,
        "passwordChanged": p.password.is_some(),
    });
    activity(
        &mut tx,
        "EDIT_SERVER_SETTINGS",
        Some(session.user_id),
        Some(json!({ "values": values })),
    )
    .await?;
    tx.commit().await?;
    let info = store::server_info(&state.db.read).await?;
    state.hub.broadcast(Event::ServerUpdated(info.clone()));
    Ok(info)
}

pub async fn create_invite((state, session): Ctx<'_>, p: CreateInviteParams) -> ApiResult<Invite> {
    access::require(&state.db.read, session.user_id, Permission::ManageInvites).await?;
    let max_uses = p.max_uses.unwrap_or(1);
    if !(0..=100).contains(&max_uses) {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "maxUses",
            "Max uses must be 0 to 100",
        ));
    }
    let code = match p.code {
        Some(code) if code.starts_with(crate::seed::OWNER_PREFIX) => {
            return Err(ApiError::field(
                ErrorCode::BadRequest,
                "code",
                "Reserved code prefix",
            ));
        }
        Some(code) if !(4..=64).contains(&code.chars().count()) => {
            return Err(ApiError::field(
                ErrorCode::BadRequest,
                "code",
                "Code must be 4 to 64 characters",
            ));
        }
        Some(code) => code,
        None => random_code(24),
    };
    let max_uses = (max_uses > 0).then_some(max_uses);
    let now = now_ms();
    let expires_at = Some(p.expires_at.unwrap_or(now + 7 * 86_400_000)).filter(|at| *at > 0);
    let mut tx = state.db.write.begin().await?;
    let id: Option<i64> = sqlx::query_scalar(
        "INSERT OR IGNORE INTO invites (code, creator_id, max_uses, uses, expires_at, created_at)
         VALUES (?, ?, ?, 0, ?, ?) RETURNING id",
    )
    .bind(&code)
    .bind(session.user_id)
    .bind(max_uses)
    .bind(expires_at)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(id) = id else {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "An invite with this code already exists",
        ));
    };
    activity(
        &mut tx,
        "CREATED_INVITE",
        Some(session.user_id),
        Some(json!({ "inviteId": id, "maxUses": max_uses.unwrap_or(0), "expiresAt": expires_at })),
    )
    .await?;
    tx.commit().await?;
    Ok(Invite {
        id,
        code,
        creator_id: session.user_id,
        max_uses,
        uses: 0,
        expires_at,
        created_at: now,
    })
}

pub async fn list_invites((state, session): Ctx<'_>) -> ApiResult<Vec<Invite>> {
    access::require(&state.db.read, session.user_id, Permission::ManageInvites).await?;
    Ok(store::invites(&state.db.read).await?)
}

pub async fn delete_invite((state, session): Ctx<'_>, p: InviteIdParams) -> ApiResult<Empty> {
    access::require(&state.db.read, session.user_id, Permission::ManageInvites).await?;
    let mut tx = state.db.write.begin().await?;
    let deleted = sqlx::query("DELETE FROM invites WHERE id = ?")
        .bind(p.invite_id)
        .execute(&mut *tx)
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(ApiError::not_found("Invite not found"));
    }
    activity(
        &mut tx,
        "DELETED_INVITE",
        Some(session.user_id),
        Some(json!({ "inviteId": p.invite_id })),
    )
    .await?;
    tx.commit().await?;
    Ok(Empty {})
}

fn random_code(len: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    (0..len)
        .map(|_| ALPHABET[rand::random::<u8>() as usize % ALPHABET.len()] as char)
        .collect()
}

/// Checks `MANAGE_USERS` and that only Owners act on Owners. Returns the
/// caller's grants.
pub(super) async fn can_moderate(
    (state, session): Ctx<'_>,
    target: i64,
) -> ApiResult<ripcord_protocol::MemberGrants> {
    let grants = access::require(&state.db.read, session.user_id, Permission::ManageUsers).await?;
    if !store::user_exists(&state.db.read, target).await? {
        return Err(ApiError::not_found("User not found"));
    }
    let target_is_owner = store::role_ids(&state.db.read, target)
        .await?
        .contains(&OWNER_ROLE_ID);
    if target_is_owner && !grants.is_owner {
        return Err(ApiError::forbidden("Only Owners can act on an Owner"));
    }
    Ok(grants)
}

pub async fn kick(ctx: Ctx<'_>, p: ModerateUserParams) -> ApiResult<Empty> {
    let (state, session) = ctx;
    can_moderate(ctx, p.user_id).await?;
    let reason = p.reason.clone().unwrap_or_default();
    let closed = state
        .hub
        .close_user(p.user_id, close::KICKED, &reason, None);
    // A seat waiting for its user to reconnect goes too.
    let evicted = crate::voice::evict(state, p.user_id, true).await;
    if closed == 0 && !evicted {
        return Err(ApiError::new(ErrorCode::NotFound, "User is not connected"));
    }
    let mut conn = state.db.write.acquire().await?;
    activity(
        &mut conn,
        "USER_KICKED",
        Some(p.user_id),
        Some(json!({ "kickedBy": session.user_id })),
    )
    .await?;
    Ok(Empty {})
}

pub async fn ban(ctx: Ctx<'_>, p: ModerateUserParams) -> ApiResult<Empty> {
    let (state, session) = ctx;
    if p.user_id == session.user_id {
        return Err(ApiError::new(
            ErrorCode::BadRequest,
            "You cannot ban yourself.",
        ));
    }
    can_moderate(ctx, p.user_id).await?;
    let visibility = state.visibility.write().await;
    let mut tx = state.db.write.begin().await?;
    sqlx::query("UPDATE users SET banned = 1, ban_reason = ?, banned_at = ? WHERE id = ?")
        .bind(&p.reason)
        .bind(now_ms())
        .bind(p.user_id)
        .execute(&mut *tx)
        .await?;
    activity(
        &mut tx,
        "USER_BANNED",
        Some(p.user_id),
        Some(json!({ "bannedBy": session.user_id })),
    )
    .await?;
    tx.commit().await?;
    state.hub.close_user(
        p.user_id,
        close::BANNED,
        p.reason.as_deref().unwrap_or(""),
        None,
    );
    drop(visibility);
    crate::voice::evict(state, p.user_id, false).await;
    publish_user(state, p.user_id).await?;
    Ok(Empty {})
}
