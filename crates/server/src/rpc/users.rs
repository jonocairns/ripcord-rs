//! The caller's profile and presence, and the moderation methods s0 left
//! out, matching `apps/server/src/routers/users`.

use ripcord_protocol::{
    Deleted, Empty, ErrorCode, Event, Member, Permission, PresenceStatus, PresenceUpdate, close,
    methods::*,
};
use serde_json::json;

use super::{Ctx, account, admin::publish_user, check_len, roles::is_hex_color};
use crate::{
    access,
    auth::{password, tokens},
    db::{activity, now_ms},
    error::{ApiError, ApiResult},
    state::AppState,
    store,
};

async fn status_of(state: &AppState, user_id: i64) -> ApiResult<PresenceStatus> {
    Ok(store::member(state, user_id)
        .await?
        .map_or(PresenceStatus::Offline, |m| m.status))
}

pub async fn update_profile(
    (state, session): Ctx<'_>,
    p: UpdateProfileParams,
) -> ApiResult<Member> {
    if let Some(name) = &p.name {
        check_len("name", name.trim(), 1, 24)?;
    }
    if let Some(bio) = &p.bio {
        check_len("bio", bio, 0, 160)?;
    }
    if p.banner_color.as_deref().is_some_and(|c| !is_hex_color(c)) {
        return Err(ApiError::field(
            ErrorCode::BadRequest,
            "bannerColor",
            "Invalid hex color",
        ));
    }
    sqlx::query(
        "UPDATE users SET name = COALESCE(?1, name),
            bio = CASE WHEN ?2 IS NULL THEN bio WHEN ?2 = '' THEN NULL ELSE ?2 END,
            banner_color = COALESCE(?3, banner_color), updated_at = ?4
         WHERE id = ?5",
    )
    .bind(&p.name)
    .bind(&p.bio)
    .bind(&p.banner_color)
    .bind(now_ms())
    .bind(session.user_id)
    .execute(&state.db.write)
    .await?;
    publish_user(state, session.user_id).await?;
    store::member(state, session.user_id)
        .await?
        .ok_or_else(|| ApiError::not_found("User not found"))
}

pub async fn set_status(
    (state, session): Ctx<'_>,
    p: SetStatusParams,
) -> ApiResult<SetStatusOutput> {
    let away = match p.status {
        PresenceStatus::Online => false,
        PresenceStatus::Away => true,
        _ => {
            return Err(ApiError::field(
                ErrorCode::BadRequest,
                "status",
                "Status must be online or away",
            ));
        }
    };
    let before = status_of(state, session.user_id).await?;
    if p.auto {
        state.hub.set_idle(session.conn_id, away);
    } else {
        sqlx::query("UPDATE users SET presence_status = ? WHERE id = ?")
            .bind(if away { "away" } else { "online" })
            .bind(session.user_id)
            .execute(&state.db.write)
            .await?;
        if !away {
            state.hub.set_user_active(session.user_id);
        }
    }
    let status = status_of(state, session.user_id).await?;
    if status != before {
        state.hub.broadcast(Event::UserPresence(PresenceUpdate {
            user_id: session.user_id,
            status,
        }));
    }
    Ok(SetStatusOutput { status })
}

async fn require_existing(state: &AppState, user_id: i64) -> ApiResult<()> {
    if store::user_exists(&state.db.read, user_id).await? {
        Ok(())
    } else {
        Err(ApiError::not_found("User not found"))
    }
}

pub async fn unban((state, session): Ctx<'_>, p: UserIdParams) -> ApiResult<Empty> {
    access::require(&state.db.read, session.user_id, Permission::ManageUsers).await?;
    require_existing(state, p.user_id).await?;
    let mut tx = state.db.write.begin().await?;
    sqlx::query("UPDATE users SET banned = 0, ban_reason = NULL WHERE id = ?")
        .bind(p.user_id)
        .execute(&mut *tx)
        .await?;
    activity(
        &mut tx,
        "USER_UNBANNED",
        Some(p.user_id),
        Some(json!({ "unbannedBy": session.user_id })),
    )
    .await?;
    tx.commit().await?;
    publish_user(state, p.user_id).await?;
    Ok(Empty {})
}

/// Owners only, and never on themselves.
async fn owner_acting_on_other(
    (state, session): Ctx<'_>,
    target: i64,
    yourself: &str,
) -> ApiResult<()> {
    access::require_owner(&state.db.read, session.user_id).await?;
    if target == session.user_id {
        return Err(ApiError::new(ErrorCode::BadRequest, yourself));
    }
    require_existing(state, target).await
}

pub async fn delete(ctx: Ctx<'_>, p: UserIdParams) -> ApiResult<Empty> {
    let (state, session) = ctx;
    owner_acting_on_other(ctx, p.user_id, "You cannot delete your own account").await?;
    // Serialize the cascade and replacement unread states with sends and reads.
    let messages = state.message_updates.lock().await;
    let visibility = state.visibility.write().await;
    // The account's roles, overrides, tokens, messages, and invites go with
    // it through the foreign keys.
    let mut tx = state.db.write.begin().await?;
    let channels: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT channel_id, MAX(id) FROM messages WHERE user_id = ? GROUP BY channel_id",
    )
    .bind(p.user_id)
    .fetch_all(&mut *tx)
    .await?;
    // Leaving a group keeps the account's posts and reactions. Capture all
    // affected groups before the cascade removes that evidence.
    let groups: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM direct_channels WHERE user_low IS NULL AND id IN (
             SELECT channel_id FROM channel_members WHERE user_id = ?1
             UNION SELECT channel_id FROM direct_messages WHERE user_id = ?1
             UNION SELECT m.channel_id FROM direct_reactions r
                 JOIN direct_messages m ON m.id = r.message_id WHERE r.user_id = ?1
         )",
    )
    .bind(p.user_id)
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM users WHERE id = ?")
        .bind(p.user_id)
        .execute(&mut *tx)
        .await?;
    activity(
        &mut tx,
        "USER_DELETED",
        Some(session.user_id),
        Some(json!({ "targetUserId": p.user_id, "deletedBy": session.user_id })),
    )
    .await?;
    tx.commit().await?;
    // Closed after the commit, so a reconnect in between finds no account.
    state.hub.close_user(
        p.user_id,
        close::KICKED,
        "Your account was deleted by a server owner.",
        None,
    );
    // Deletion is committed. A failed refresh must not skip other audiences,
    // voice eviction or the UserDeleted event, or tell the owner to retry.
    for (channel, newest_removed) in channels {
        let viewers = match access::channel_viewers(&state.db.read, channel).await {
            Ok(Some(viewers)) => viewers,
            Ok(None) => continue,
            Err(e) => {
                crate::error::report("reading channel viewers after account deletion", e);
                continue;
            }
        };
        if let Err(e) = crate::chat::refresh_reads(state, channel, &viewers, newest_removed).await {
            crate::error::report("refreshing unread counts after account deletion", e);
        }
    }
    drop(messages);
    for group in groups {
        if let Err(e) = super::directs::refresh(state, group).await {
            crate::error::report("refreshing group after account deletion", e);
        }
        let event = Event::DirectHistoryChanged(ChannelIdParams { channel_id: group });
        if let Err(e) = super::directs::publish(state, group, event).await {
            crate::error::report("notifying group after account deletion", e);
        }
    }
    drop(visibility);
    crate::voice::evict(state, p.user_id, false).await;
    state
        .hub
        .broadcast(Event::UserDeleted(Deleted { id: p.user_id }));
    Ok(Empty {})
}

pub async fn reset_password(ctx: Ctx<'_>, p: ResetPasswordParams) -> ApiResult<Empty> {
    password::validate_new("newPassword", &p.new_password)?;
    reset(ctx, p.target, Some(p.new_password)).await
}

pub async fn reset_totp(ctx: Ctx<'_>, p: OwnerResetParams) -> ApiResult<Empty> {
    reset(ctx, p, None).await
}

async fn reset(
    ctx: Ctx<'_>,
    p: OwnerResetParams,
    new_password: Option<String>,
) -> ApiResult<Empty> {
    let (state, session) = ctx;
    owner_acting_on_other(ctx, p.user_id, "You cannot reset your own credentials").await?;
    account::check_password(ctx, &p.owner_password, "Your password is incorrect").await?;
    let hash = match new_password {
        Some(value) => Some(password::hash(value).await?),
        None => None,
    };

    let _visibility = state.visibility.write().await;
    account::require_current(ctx).await?;
    access::require_owner(&state.db.read, session.user_id).await?;
    let mut tx = state.db.write.begin().await?;
    let (name, enabled, codes): (String, bool, Option<String>) = sqlx::query_as(
        "SELECT name, totp_secret IS NOT NULL, totp_recovery_codes FROM users WHERE id = ?",
    )
    .bind(session.user_id)
    .fetch_one(&mut *tx)
    .await?;
    if enabled {
        state.limits.two_factor_account.check(
            &format!("user:{}", session.user_id),
            "Too many verification attempts. Please try again later.",
        )?;
        if let Some(remaining) =
            codes.and_then(|stored| crate::auth::totp::use_recovery_code(&stored, &p.owner_code))
        {
            sqlx::query("UPDATE users SET totp_recovery_codes = ? WHERE id = ?")
                .bind(remaining)
                .bind(session.user_id)
                .execute(&mut *tx)
                .await?;
            activity(
                &mut tx,
                "USER_USED_RECOVERY_CODE",
                Some(session.user_id),
                None,
            )
            .await?;
        } else {
            account::check_code(ctx, &p.owner_code).await?;
        }
    }
    let (kind, label) = if let Some(hash) = hash {
        sqlx::query("UPDATE users SET password = ?, must_change_password = 1 WHERE id = ?")
            .bind(hash)
            .bind(p.user_id)
            .execute(&mut *tx)
            .await?;
        ("USER_RESET_PASSWORD", "password")
    } else {
        let cleared = sqlx::query(
            "UPDATE users SET totp_secret = NULL, totp_recovery_codes = NULL
             WHERE id = ? AND totp_secret IS NOT NULL",
        )
        .bind(p.user_id)
        .execute(&mut *tx)
        .await?;
        if cleared.rows_affected() == 0 {
            return Err(ApiError::new(
                ErrorCode::BadRequest,
                "Two-factor authentication is not enabled for this user",
            ));
        }
        ("USER_RESET_2FA", "two-factor authentication")
    };
    tokens::rotate_credentials(&mut tx, p.user_id).await?;
    // Snapshot the public name and ID in case a recovery Owner is later deleted.
    let notice: String = sqlx::query_scalar(
        "INSERT OR REPLACE INTO reset_notices(user_id, kind, notice, created_at)
         VALUES (?, ?, ? || datetime(?4 / 1000, 'unixepoch') || ' UTC.', ?4) RETURNING notice",
    )
    .bind(p.user_id)
    .bind(kind)
    .bind(format!(
        "Owner {name} (#{}) reset your {label} at ",
        session.user_id
    ))
    .bind(now_ms())
    .fetch_one(&mut *tx)
    .await?;
    activity(
        &mut tx,
        kind,
        Some(session.user_id),
        Some(json!({ "targetUserId": p.user_id, "resetBy": session.user_id })),
    )
    .await?;
    tx.commit().await?;
    state
        .hub
        .close_user(p.user_id, close::KICKED, &notice, None);
    crate::voice::evict_locked(state, p.user_id).await;
    Ok(Empty {})
}
