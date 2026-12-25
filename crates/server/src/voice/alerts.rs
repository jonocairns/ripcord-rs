//! Best-effort notifications. A slow provider cannot delay a voice join or
//! hold the visibility lock while an administrator revokes access.

use std::{sync::Weak, time::Duration};

use reqwest::StatusCode;
use serde_json::json;
use tokio::sync::mpsc;

use super::{allowed_sources, apns::Apns};
use crate::{access, db::now_ms, rate_limit::RateLimiter, state::AppState, store};

pub struct Join {
    channel: i64,
    actor: i64,
    incarnation: u64,
    started: i64,
}

pub struct Alerts {
    jobs: mpsc::Sender<Join>,
    apns: Apns,
    cooldown: RateLimiter,
}

impl Alerts {
    pub fn load(loopback: bool) -> (Option<Self>, mpsc::Receiver<Join>) {
        let (jobs, rx) = mpsc::channel(32);
        let alerts = Apns::load(loopback).map(|apns| Self {
            jobs,
            apns,
            cooldown: RateLimiter::new(1, Duration::from_secs(60)),
        });
        (alerts, rx)
    }

    pub fn enqueue(&self, channel: i64, actor: i64, incarnation: u64) {
        let _ = self.jobs.try_send(Join {
            channel,
            actor,
            incarnation,
            started: now_ms(),
        });
    }

    async fn deliver(&self, state: &AppState, join: Join) -> sqlx::Result<()> {
        let pool = &state.db.read;
        let devices: Vec<(i64, String)> = sqlx::query_as(
            "SELECT d.user_id, d.device_id FROM voice_alert_devices d
             JOIN refresh_tokens r ON r.id = d.refresh_session_id AND r.user_id = d.user_id
             WHERE d.user_id <> ? AND d.device_token IS NOT NULL AND d.registered_at <= ?
             AND r.revoked_at IS NULL AND r.expires_at > ?
             AND EXISTS (SELECT 1 FROM json_each(d.channel_ids) WHERE value = ?)",
        )
        .bind(join.actor)
        .bind(join.started)
        .bind(now_ms())
        .bind(join.channel)
        .fetch_all(pool)
        .await?;
        let mut first = true;
        for (user, device) in devices {
            // A previous send may have taken seconds. Read current privacy,
            // grants, subscription and login again immediately before each post.
            let visibility = state.visibility.read().await;
            let Some(channel) = store::channel(pool, join.channel).await? else {
                break;
            };
            let Some(grants) = access::user_grants(pool, user).await? else {
                continue;
            };
            let rules = access::channel_overrides(pool, Some(join.channel))
                .await?
                .remove(&join.channel)
                .unwrap_or_default();
            if allowed_sources(&grants, &channel, &rules).is_none() {
                continue;
            }
            let target: Option<(String, i64, String, String)> = sqlx::query_as(
                "SELECT d.device_token, d.registered_at, s.server_id, a.name
                 FROM voice_alert_devices d JOIN refresh_tokens r ON r.id = d.refresh_session_id AND r.user_id = d.user_id
                 JOIN users a ON a.id = ? CROSS JOIN settings s
                 WHERE d.user_id = ? AND d.device_id = ? AND d.device_token IS NOT NULL
                 AND d.registered_at <= ? AND r.revoked_at IS NULL AND r.expires_at > ?
                 AND EXISTS (SELECT 1 FROM json_each(d.channel_ids) WHERE value = ?)",
            ).bind(join.actor).bind(user).bind(&device).bind(join.started).bind(now_ms())
                .bind(join.channel).fetch_optional(pool).await?;
            let Some((token, registered, server, name)) = target else {
                continue;
            };
            {
                let seats = state.voice.seats();
                if seats
                    .get(&join.actor)
                    .is_none_or(|seat| seat.incarnation != join.incarnation)
                {
                    break;
                }
                if seats
                    .get(&user)
                    .is_some_and(|seat| seat.channel_id == join.channel)
                {
                    continue;
                }
            }
            if first && self.cooldown.consume(&join.channel.to_string()).is_err() {
                break;
            }
            first = false;
            let text = if channel.private {
                "Someone started a voice chat.".to_string()
            } else {
                format!("{name} joined {}.", channel.name)
            };
            let body = json!({
                "aps": {"alert": {"title": "Ripcord", "body": text}, "sound": "default"},
                "kind": "voice-activity", "serverId": server, "userId": user, "channelId": join.channel,
            });
            drop(visibility);
            match self.apns.send(&token, body, join.started / 1000 + 60).await {
                Some(StatusCode::OK) => {}
                Some(StatusCode::GONE) => {
                    // Never erase a registration renewed while this request was in flight.
                    sqlx::query("UPDATE voice_alert_devices SET device_token = NULL
                                 WHERE user_id = ? AND device_id = ? AND device_token = ? AND registered_at = ?")
                        .bind(user).bind(device).bind(token).bind(registered).execute(&state.db.write).await?;
                }
                status => {
                    tracing::warn!(
                        status = status.map(|s| s.as_u16()),
                        "APNs rejected a voice alert"
                    );
                    if matches!(status, None | Some(StatusCode::FORBIDDEN)) {
                        break;
                    }
                }
            }
        }
        Ok(())
    }
}

pub async fn run(state: Weak<AppState>, mut jobs: mpsc::Receiver<Join>) {
    while let Some(job) = jobs.recv().await {
        let Some(state) = state.upgrade() else { break };
        let Some(alerts) = &state.alerts else { break };
        if now_ms() - job.started < 60_000
            && !matches!(
                tokio::time::timeout(Duration::from_secs(5), alerts.deliver(&state, job)).await,
                Ok(Ok(()))
            )
        {
            tracing::warn!("Voice alert delivery failed");
        }
    }
}
