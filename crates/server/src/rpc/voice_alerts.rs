//! Preferences belong to an account and installation. Only a live refresh
//! session can attach a delivery address to them.

use ripcord_protocol::{
    Empty, ErrorCode,
    methods::{SetVoiceAlertsParams, VoiceAlertDevice, VoiceAlertSettings},
};

use super::{Ctx, account};
use crate::{
    access,
    auth::tokens,
    db::{now_ms, sha256_hex},
    error::{ApiError, ApiResult},
    store, voice,
};

fn installation(id: &str) -> ApiResult<String> {
    uuid::Uuid::parse_str(id)
        .map(|id| id.to_string())
        .map_err(|_| ApiError::new(ErrorCode::BadRequest, "Invalid installation ID"))
}

async fn eligible((state, session): Ctx<'_>) -> ApiResult<Vec<i64>> {
    let pool = &state.db.read;
    let Some(grants) = access::user_grants(pool, session.user_id).await? else {
        return Ok(vec![]);
    };
    let mut overrides = access::channel_overrides(pool, None).await?;
    Ok(store::channels(pool, None)
        .await?
        .into_iter()
        .filter_map(|channel| {
            let rules = overrides.remove(&channel.id).unwrap_or_default();
            voice::allowed_sources(&grants, &channel, &rules).map(|_| channel.id)
        })
        .collect())
}

pub async fn get(ctx: Ctx<'_>, p: VoiceAlertDevice) -> ApiResult<VoiceAlertSettings> {
    let (state, session) = ctx;
    let device = installation(&p.device_id)?;
    let _visibility = state.visibility.read().await;
    account::require_current(ctx).await?;
    let enabled = state.alerts.is_some();
    let saved: Option<String> = sqlx::query_scalar(
        "SELECT channel_ids FROM voice_alert_devices WHERE user_id = ? AND device_id = ?",
    )
    .bind(session.user_id)
    .bind(device)
    .fetch_optional(&state.db.read)
    .await?;
    Ok(VoiceAlertSettings {
        enabled,
        eligible_channel_ids: if enabled {
            eligible(ctx).await?
        } else {
            vec![]
        },
        channel_ids: saved
            .and_then(|ids| serde_json::from_str(&ids).ok())
            .unwrap_or_default(),
    })
}

pub async fn set(ctx: Ctx<'_>, p: SetVoiceAlertsParams) -> ApiResult<Empty> {
    let (state, session) = ctx;
    let user = session.user_id;
    state.limits.voice_alerts.check(
        &user.to_string(),
        "Too many voice alert changes. Please slow down.",
    )?;
    let device = installation(&p.device_id)?;
    let _visibility = state.visibility.read().await;
    account::require_current(ctx).await?;
    let Some(mut registration) = p.registration else {
        sqlx::query("DELETE FROM voice_alert_devices WHERE user_id = ? AND device_id = ?")
            .bind(user)
            .bind(device)
            .execute(&state.db.write)
            .await?;
        return Ok(Empty {});
    };
    if state.alerts.is_none() {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "This server hasn't set up voice alerts",
        ));
    }
    let token = registration.device_token.to_ascii_lowercase();
    let ids = &mut registration.channel_ids;
    if !(2..=512).contains(&token.len())
        || !token.len().is_multiple_of(2)
        || !token.bytes().all(|b| b.is_ascii_hexdigit())
        || !(1..=256).contains(&registration.refresh_token.len())
        || !(1..=100).contains(&ids.len())
        || ids.iter().any(|&id| id <= 0)
    {
        return Err(ApiError::new(
            ErrorCode::BadRequest,
            "Invalid voice alert registration",
        ));
    }
    ids.sort_unstable();
    ids.dedup();
    let allowed = eligible(ctx).await?;
    if !ids.iter().all(|id| allowed.contains(id)) {
        return Err(ApiError::forbidden(
            "You cannot join one of these voice channels",
        ));
    }

    let mut tx = state.db.write.begin().await?;
    let now = now_ms();
    let refresh: i64 = sqlx::query_scalar(
        "SELECT id FROM refresh_tokens WHERE user_id = ? AND token_hash = ?
         AND revoked_at IS NULL AND expires_at > ?",
    )
    .bind(user)
    .bind(sha256_hex(&registration.refresh_token))
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(tokens::session_invalid)?;
    // Account switch or reinstall: retain the old choices, never the route.
    sqlx::query(
        "UPDATE voice_alert_devices SET device_token = NULL
                 WHERE device_token = ? OR (device_id = ? AND user_id <> ?)",
    )
    .bind(&token)
    .bind(&device)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO voice_alert_devices (user_id, device_id, device_token, refresh_session_id, channel_ids, registered_at)
         VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT(user_id, device_id) DO UPDATE SET device_token = excluded.device_token,
           refresh_session_id = excluded.refresh_session_id, channel_ids = excluded.channel_ids,
           registered_at = max(voice_alert_devices.registered_at + 1, excluded.registered_at)",
    ).bind(user).bind(device).bind(token).bind(refresh)
        .bind(serde_json::to_string(ids).expect("channel ids serialize")).bind(now)
        .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Empty {})
}
