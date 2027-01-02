//! Preferences belong to an account and installation. Only a live refresh
//! session can attach a delivery address to them.

use ripcord_protocol::{
    ChannelKind, Empty, ErrorCode,
    methods::{
        PushPreferences, PushRegistration, PushSettings, SetPushSettingsParams,
        SetVoiceAlertsParams, TextAlertMode, VoiceAlertDevice, VoiceAlertSettings,
    },
};

use super::{Ctx, account};
use crate::{
    access,
    auth::tokens,
    db::{now_ms, sha256_hex},
    error::{ApiError, ApiResult},
    store,
    voice::{self, alerts::MessageAlerts},
};

fn installation(id: &str) -> ApiResult<String> {
    // Plain UUIDs are existing Apple installations. Namespace the Android
    // installation so push.get can report availability before registration.
    let (prefix, uuid) = match id.strip_prefix("fcm:") {
        Some(uuid) => ("fcm:", uuid),
        None => ("", id),
    };
    uuid::Uuid::parse_str(uuid)
        .map(|id| format!("{prefix}{id}"))
        .map_err(|_| ApiError::new(ErrorCode::BadRequest, "Invalid installation ID"))
}

async fn eligible((state, session): Ctx<'_>) -> ApiResult<(Vec<i64>, Vec<i64>)> {
    let pool = &state.db.read;
    let mut voice = vec![];
    let mut text = vec![];
    let Some(grants) = access::user_grants(pool, session.user_id).await? else {
        return Ok((voice, text));
    };
    let mut overrides = access::channel_overrides(pool, None).await?;
    for channel in store::channels(pool, None).await? {
        let rules = overrides.remove(&channel.id).unwrap_or_default();
        if channel.kind == ChannelKind::Text && grants.can_view(channel.private, &rules) {
            text.push(channel.id);
        } else if voice::allowed_sources(&grants, &channel, &rules).is_some() {
            voice.push(channel.id);
        }
    }
    Ok((voice, text))
}

pub async fn get(ctx: Ctx<'_>, p: VoiceAlertDevice) -> ApiResult<PushSettings> {
    let (state, session) = ctx;
    let device = installation(&p.device_id)?;
    let _visibility = state.visibility.read().await;
    account::require_current(ctx).await?;
    let enabled = state.alerts.as_ref().is_some_and(|a| a.supports(&device));
    let saved: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT channel_ids, message_alerts FROM voice_alert_devices WHERE user_id = ? AND device_id = ?",
    )
    .bind(session.user_id)
    .bind(device)
    .fetch_optional(&state.db.read)
    .await?;
    let (eligible_voice_channel_ids, eligible_text_channel_ids) = if enabled {
        eligible(ctx).await?
    } else {
        Default::default()
    };
    Ok(PushSettings {
        enabled,
        eligible_voice_channel_ids,
        eligible_text_channel_ids,
        preferences: saved.map(|(ids, messages)| {
            let alerts = messages.and_then(|s| serde_json::from_str::<MessageAlerts>(&s).ok());
            PushPreferences {
                direct_messages: alerts.as_ref().is_some_and(|m| m.direct_messages),
                default_text: alerts
                    .as_ref()
                    .map_or(TextAlertMode::Off, |m| m.default_text),
                text_overrides: alerts.map(|m| m.text_overrides).unwrap_or_default(),
                voice_channel_ids: serde_json::from_str(&ids).unwrap_or_default(),
            }
        }),
    })
}

pub async fn get_voice(ctx: Ctx<'_>, p: VoiceAlertDevice) -> ApiResult<VoiceAlertSettings> {
    let settings = get(ctx, p).await?;
    Ok(VoiceAlertSettings {
        enabled: settings.enabled,
        eligible_channel_ids: settings.eligible_voice_channel_ids,
        channel_ids: settings
            .preferences
            .map(|p| p.voice_channel_ids)
            .unwrap_or_default(),
    })
}

pub async fn set_voice(ctx: Ctx<'_>, p: SetVoiceAlertsParams) -> ApiResult<Empty> {
    let registration = p.registration.map(|r| PushRegistration {
        device_token: r.device_token,
        refresh_token: r.refresh_token,
        preferences: PushPreferences {
            direct_messages: false,
            default_text: TextAlertMode::Off,
            text_overrides: vec![],
            voice_channel_ids: r.channel_ids,
        },
    });
    if registration
        .as_ref()
        .is_some_and(|r| r.preferences.voice_channel_ids.is_empty())
    {
        return Err(ApiError::new(
            ErrorCode::BadRequest,
            "Invalid voice alert registration",
        ));
    }
    save(
        ctx,
        SetPushSettingsParams {
            device_id: p.device_id,
            registration,
        },
        true,
    )
    .await
}

pub async fn set(ctx: Ctx<'_>, p: SetPushSettingsParams) -> ApiResult<Empty> {
    save(ctx, p, false).await
}

async fn save(ctx: Ctx<'_>, p: SetPushSettingsParams, voice_only: bool) -> ApiResult<Empty> {
    let (state, session) = ctx;
    let user = session.user_id;
    state.limits.voice_alerts.check(
        &user.to_string(),
        "Too many notification changes. Please slow down.",
    )?;
    let device = installation(&p.device_id)?;
    let _visibility = state.visibility.read().await;
    account::require_current(ctx).await?;
    let Some(registration) = p.registration else {
        sqlx::query("DELETE FROM voice_alert_devices WHERE user_id = ? AND device_id = ?")
            .bind(user)
            .bind(device)
            .execute(&state.db.write)
            .await?;
        return Ok(Empty {});
    };
    if !state.alerts.as_ref().is_some_and(|a| a.supports(&device)) {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "This server hasn't set up notifications",
        ));
    }
    let token = registration.device_token;
    let (apns, fcm) = if device.starts_with("fcm:") {
        if !(1..=4096).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(ApiError::new(
                ErrorCode::BadRequest,
                "Invalid notification registration",
            ));
        }
        (None, Some(token))
    } else {
        if !(2..=512).contains(&token.len())
            || !token.len().is_multiple_of(2)
            || !token.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(ApiError::new(
                ErrorCode::BadRequest,
                "Invalid notification registration",
            ));
        }
        (Some(token.to_ascii_lowercase()), None)
    };
    let PushPreferences {
        direct_messages,
        default_text,
        mut text_overrides,
        voice_channel_ids: mut ids,
    } = registration.preferences;
    if !(1..=256).contains(&registration.refresh_token.len())
        || ids.len() > 100
        || ids.iter().any(|&id| id <= 0)
    {
        return Err(ApiError::new(
            ErrorCode::BadRequest,
            "Invalid notification registration",
        ));
    }
    ids.sort_unstable();
    ids.dedup();
    text_overrides.sort_unstable_by_key(|o| o.channel_id);
    if text_overrides
        .windows(2)
        .any(|w| w[0].channel_id == w[1].channel_id)
    {
        return Err(ApiError::new(
            ErrorCode::BadRequest,
            "Duplicate text channel",
        ));
    }
    let (voice, text) = eligible(ctx).await?;
    if !ids.iter().all(|id| voice.contains(id)) {
        return Err(ApiError::forbidden(
            "You cannot join one of these voice channels",
        ));
    }
    if !text_overrides.iter().all(|o| text.contains(&o.channel_id)) {
        return Err(ApiError::forbidden(
            "You cannot view one of these text channels",
        ));
    }
    let messages = (direct_messages
        || default_text != TextAlertMode::Off
        || !text_overrides.is_empty())
    .then(|| {
        serde_json::to_string(&MessageAlerts {
            direct_messages,
            default_text,
            text_overrides,
        })
        .expect("preferences serialize")
    });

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
        "UPDATE voice_alert_devices SET device_token = NULL, fcm_token = NULL
                 WHERE device_token = ? OR fcm_token = ? OR (device_id = ? AND user_id <> ?)",
    )
    .bind(&apns)
    .bind(&fcm)
    .bind(&device)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO voice_alert_devices (user_id, device_id, device_token, fcm_token, refresh_session_id, channel_ids, message_alerts, registered_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(user_id, device_id) DO UPDATE SET device_token = excluded.device_token,
           fcm_token = excluded.fcm_token,
           refresh_session_id = excluded.refresh_session_id, channel_ids = excluded.channel_ids,
           message_alerts = CASE WHEN ? THEN voice_alert_devices.message_alerts ELSE excluded.message_alerts END,
           registered_at = max(voice_alert_devices.registered_at + 1, excluded.registered_at)",
    ).bind(user).bind(device).bind(apns).bind(fcm).bind(refresh)
        .bind(serde_json::to_string(&ids).expect("channel ids serialize")).bind(messages).bind(now)
        .bind(voice_only)
        .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Empty {})
}
