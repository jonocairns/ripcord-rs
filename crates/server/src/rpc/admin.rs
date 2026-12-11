//! The ownership claim and the few admin methods s0 needs to exercise login:
//! server settings (the join password), invites, and kick and ban. s1 owns
//! the full admin and moderation surface.

use ripcord_protocol::{
    Empty, ErrorCode, Event, Invite, Permission, ServerInfo, close, methods::*,
};
use serde_json::json;

use super::Ctx;
use crate::{
    auth::password,
    db::{activity, now_ms, sha256_hex},
    error::{ApiError, ApiResult},
    seed::OWNER_ROLE_ID,
    store,
};

pub async fn claim_ownership(
    (state, session): Ctx<'_>,
    p: ClaimOwnershipParams,
) -> ApiResult<Empty> {
    state.limits.secret_token.check(
        &format!("user:{}", session.user_id),
        "Too many requests. Please try again shortly.",
    )?;
    let stored: Option<String> = sqlx::query_scalar("SELECT secret_token FROM settings LIMIT 1")
        .fetch_one(&state.db.read)
        .await?;
    if stored.is_none_or(|stored| stored != sha256_hex(&p.token)) {
        tracing::warn!(user_id = session.user_id, "failed secret token attempt");
        return Err(ApiError::forbidden("Invalid secret token"));
    }
    let mut tx = state.db.write.begin().await?;
    let inserted = sqlx::query(
        "INSERT OR IGNORE INTO user_roles (user_id, role_id, created_at) VALUES (?, ?, ?)",
    )
    .bind(session.user_id)
    .bind(OWNER_ROLE_ID)
    .bind(now_ms())
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "You are already an Owner",
        ));
    }
    activity(
        &mut tx,
        "USER_USED_SECRET_TOKEN",
        Some(session.user_id),
        None,
        None,
    )
    .await?;
    tx.commit().await?;
    tracing::info!(
        user_id = session.user_id,
        "secret token used; owner role granted"
    );
    // s1: also push the private channels the new Owner can now see.
    publish_user(state, session.user_id).await?;
    Ok(Empty {})
}

async fn publish_user(state: &crate::state::AppState, user_id: i64) -> ApiResult<()> {
    if let Some(member) = store::member(state, user_id).await? {
        state.hub.broadcast(Event::UserUpdated(member));
    }
    Ok(())
}

pub async fn update_settings(
    (state, session): Ctx<'_>,
    p: UpdateServerSettingsParams,
) -> ApiResult<ServerInfo> {
    store::require(&state.db.read, session.user_id, Permission::ManageSettings).await?;
    if p.name
        .as_ref()
        .is_some_and(|n| n.trim().is_empty() || n.len() > 64)
    {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "name",
            "Name must be 1 to 64 characters",
        ));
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
        "name": p.name,
        "description": p.description,
        "allowNewUsers": p.allow_new_users,
        "passwordChanged": p.password.is_some(),
    });
    activity(
        &mut tx,
        "EDIT_SERVER_SETTINGS",
        Some(session.user_id),
        Some(json!({ "values": values })),
        None,
    )
    .await?;
    tx.commit().await?;
    let info = store::server_info(&state.db.read).await?;
    state.hub.broadcast(Event::ServerUpdated(info.clone()));
    Ok(info)
}

pub async fn create_invite((state, session): Ctx<'_>, p: CreateInviteParams) -> ApiResult<Invite> {
    store::require(&state.db.read, session.user_id, Permission::ManageInvites).await?;
    let max_uses = p.max_uses.unwrap_or(0);
    if !(0..=100).contains(&max_uses) {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "maxUses",
            "Max uses must be 0 to 100",
        ));
    }
    let code = match p.code {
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
    let expires_at = p.expires_at.filter(|at| *at > 0);
    let now = now_ms();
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
        Some(json!({ "code": code, "maxUses": max_uses.unwrap_or(0), "expiresAt": expires_at })),
        None,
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

fn random_code(len: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    (0..len)
        .map(|_| ALPHABET[rand::random::<u8>() as usize % ALPHABET.len()] as char)
        .collect()
}

/// Checks `MANAGE_USERS` and that only Owners act on Owners.
async fn can_moderate((state, session): Ctx<'_>, target: i64) -> ApiResult<()> {
    let grants = store::require(&state.db.read, session.user_id, Permission::ManageUsers).await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE id = ?)")
        .bind(target)
        .fetch_one(&state.db.read)
        .await?;
    if !exists {
        return Err(ApiError::new(ErrorCode::NotFound, "User not found"));
    }
    let target_is_owner = store::role_ids(&state.db.read, target)
        .await?
        .contains(&OWNER_ROLE_ID);
    if target_is_owner && !grants.is_owner {
        return Err(ApiError::forbidden("Only Owners can act on an Owner"));
    }
    Ok(())
}

pub async fn kick(ctx: Ctx<'_>, p: ModerateUserParams) -> ApiResult<Empty> {
    let (state, session) = ctx;
    can_moderate(ctx, p.user_id).await?;
    let reason = p.reason.clone().unwrap_or_default();
    if state
        .hub
        .close_user(p.user_id, close::KICKED, &reason, None)
        == 0
    {
        return Err(ApiError::new(ErrorCode::NotFound, "User is not connected"));
    }
    let mut conn = state.db.write.acquire().await?;
    activity(
        &mut conn,
        "USER_KICKED",
        Some(p.user_id),
        Some(json!({ "reason": p.reason, "kickedBy": session.user_id })),
        None,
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
        Some(json!({ "reason": p.reason, "bannedBy": session.user_id })),
        None,
    )
    .await?;
    tx.commit().await?;
    state.hub.close_user(
        p.user_id,
        close::BANNED,
        p.reason.as_deref().unwrap_or(""),
        None,
    );
    publish_user(state, p.user_id).await?;
    Ok(Empty {})
}
