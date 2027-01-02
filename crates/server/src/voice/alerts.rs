//! Best-effort notifications. A slow provider cannot delay a join or message or
//! hold the visibility lock while an administrator revokes access.

use std::{
    collections::HashSet,
    sync::{Arc, OnceLock, Weak},
    time::Duration,
};

use futures_util::{StreamExt, stream};
use markdown::{ParseOptions, mdast::Node, to_mdast};
use reqwest::StatusCode;
use ripcord_protocol::{
    ChannelPermission, Message,
    methods::{TextAlertMode, TextAlertOverride},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::broadcast;

use super::{allowed_sources, apns::Apns, fcm::Fcm};
use crate::{access, db::now_ms, rate_limit::RateLimiter, state::AppState, store};

#[derive(Serialize, Deserialize)]
pub struct MessageAlerts {
    pub direct_messages: bool,
    pub default_text: TextAlertMode,
    pub text_overrides: Vec<TextAlertOverride>,
}

impl MessageAlerts {
    fn alert(&self, channel: i64, mentioned: bool) -> Option<(&'static str, &'static str)> {
        if channel < 0 {
            return self
                .direct_messages
                .then_some(("direct-message", "You have a new direct message."));
        }
        let mode = self
            .text_overrides
            .iter()
            .find(|o| o.channel_id == channel)
            .map_or(self.default_text, |o| o.mode);
        match (mode, mentioned) {
            (TextAlertMode::Off, _) | (TextAlertMode::Mentions, false) => None,
            (_, true) => Some(("mention", "Someone mentioned you.")),
            (TextAlertMode::All, false) => {
                Some(("channel-message", "You have a new channel message."))
            }
        }
    }
}

// Only wire tokens in Markdown text count. Scanning the source span avoids
// turning escaped brackets or HTML entities into a mention after decoding.
fn mentions(content: &str) -> HashSet<i64> {
    let mut ids = HashSet::new();
    if !content.contains("<@") {
        return ids;
    }
    let Ok(root) = to_mdast(content, &ParseOptions::gfm()) else {
        return ids;
    };
    let mut pending = vec![&root];
    while let Some(node) = pending.pop() {
        if let Node::Text(text) = node
            && let Some(pos) = &text.position
        {
            let source = &content[pos.start.offset..pos.end.offset];
            for (start, _) in source.match_indices("<@") {
                let escapes = content[..pos.start.offset + start]
                    .bytes()
                    .rev()
                    .take_while(|&b| b == b'\\')
                    .count();
                let rest = &source[start + 2..];
                let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
                if escapes.is_multiple_of(2)
                    && rest[digits..].starts_with('>')
                    && let Ok(id) = rest[..digits].parse::<i64>()
                {
                    ids.insert(id);
                }
            }
        } else if let Some(children) = node.children() {
            pending.extend(children);
        }
    }
    ids
}

enum Activity {
    Voice {
        incarnation: u64,
        allowed: OnceLock<bool>,
    },
    Message {
        id: i64,
        mentions: HashSet<i64>,
    },
}

enum Notice<'a> {
    Voice {
        incarnation: u64,
        allowed: &'a OnceLock<bool>,
        channel: ripcord_protocol::Channel,
    },
    Message {
        id: i64,
        kind: &'static str,
        text: &'static str,
    },
}

struct Job {
    channel: i64,
    actor: i64,
    activity: Activity,
    started: i64,
}

pub struct Alerts {
    jobs: broadcast::Sender<Arc<Job>>,
    apns: Option<Apns>,
    fcm: Option<Fcm>,
    cooldown: RateLimiter,
}

impl Alerts {
    pub fn load(loopback: bool) -> Option<Self> {
        let apns = Apns::load(loopback);
        let fcm = Fcm::load(loopback);
        (apns.is_some() || fcm.is_some()).then(|| Self {
            jobs: broadcast::Sender::new(32),
            apns,
            fcm,
            cooldown: RateLimiter::new(1, Duration::from_secs(60)),
        })
    }

    // Each provider drains the bounded queue independently. A stalled FCM
    // request can't block Apple deliveries, or vice versa.
    pub fn start(&self, state: Weak<AppState>) {
        if self.apns.is_some() {
            tokio::spawn(run(state.clone(), self.jobs.subscribe(), false));
        }
        if self.fcm.is_some() {
            tokio::spawn(run(state, self.jobs.subscribe(), true));
        }
    }

    pub fn supports(&self, device: &str) -> bool {
        if device.starts_with("fcm:") {
            self.fcm.is_some()
        } else {
            self.apns.is_some()
        }
    }

    pub fn enqueue(&self, channel: i64, actor: i64, incarnation: u64) {
        let _ = self.jobs.send(Arc::new(Job {
            channel,
            actor,
            activity: Activity::Voice {
                incarnation,
                allowed: OnceLock::new(),
            },
            started: now_ms(),
        }));
    }

    pub fn message(&self, message: &Message) {
        let mentions = if message.channel_id < 0 {
            HashSet::new()
        } else {
            mentions(&message.content)
        };
        let _ = self.jobs.send(Arc::new(Job {
            channel: message.channel_id,
            actor: message.user_id,
            activity: Activity::Message {
                id: message.id,
                mentions,
            },
            started: message.created_at,
        }));
    }

    async fn deliver(&self, state: &AppState, job: &Job, android: bool) -> sqlx::Result<()> {
        let pool = &state.db.read;
        let devices: Vec<(i64, String, i64, Option<String>)> = sqlx::query_as(
            "SELECT d.user_id, d.device_id, d.registered_at, d.message_alerts FROM voice_alert_devices d
             JOIN refresh_tokens r ON r.id = d.refresh_session_id AND r.user_id = d.user_id
             WHERE d.user_id <> ?1 AND d.registered_at <= ?2
             AND CASE WHEN ?6 THEN d.fcm_token IS NOT NULL ELSE d.device_token IS NOT NULL END
             AND r.revoked_at IS NULL AND r.expires_at > ?3
             AND CASE WHEN ?4 THEN EXISTS (SELECT 1 FROM json_each(d.channel_ids) WHERE value = ?5)
                      ELSE d.message_alerts IS NOT NULL AND (?5 > 0 OR EXISTS (
                          SELECT 1 FROM channel_members WHERE channel_id = ?5 AND user_id = d.user_id)) END",
        )
        .bind(job.actor)
        .bind(job.started)
        .bind(now_ms())
        .bind(matches!(job.activity, Activity::Voice { .. }))
        .bind(job.channel)
        .bind(android)
        .fetch_all(pool)
        .await?;
        let mut deliveries = stream::iter(devices)
            .map(|device| self.deliver_device(state, job, device))
            .buffer_unordered(8);
        while let Some(result) = deliveries.next().await {
            result?;
        }
        Ok(())
    }

    async fn deliver_device(
        &self,
        state: &AppState,
        job: &Job,
        (user, device, registered, preferences): (i64, String, i64, Option<String>),
    ) -> sqlx::Result<()> {
        let android = if device.starts_with("fcm:") {
            let Some(fcm) = &self.fcm else { return Ok(()) };
            let Some(bearer) = fcm.bearer().await else {
                return Ok(());
            };
            Some((fcm, bearer))
        } else {
            if self.apns.is_none() {
                return Ok(());
            }
            None
        };
        let pool = &state.db.read;
        // A previous send may have taken seconds. Read current privacy,
        // grants, registration generation and login before each post.
        let visibility = state.visibility.read().await;
        let alert = match &job.activity {
            Activity::Message { id, mentions } => {
                let Some((kind, text)) = preferences
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<MessageAlerts>(s).ok())
                    .and_then(|p| p.alert(job.channel, mentions.contains(&user)))
                else {
                    return Ok(());
                };
                if !message_visible(pool, job.channel, *id, user).await? {
                    return Ok(());
                }
                Notice::Message {
                    id: *id,
                    kind,
                    text,
                }
            }
            Activity::Voice {
                incarnation,
                allowed,
            } => {
                let Some(channel) = store::channel(pool, job.channel).await? else {
                    return Ok(());
                };
                let Some(grants) = access::user_grants(pool, user).await? else {
                    return Ok(());
                };
                let rules = access::channel_overrides(pool, Some(job.channel))
                    .await?
                    .remove(&job.channel)
                    .unwrap_or_default();
                if allowed_sources(&grants, &channel, &rules).is_none() {
                    return Ok(());
                }
                Notice::Voice {
                    incarnation: *incarnation,
                    allowed,
                    channel,
                }
            }
        };
        let target: Option<(String, String, String)> = sqlx::query_as(
                "SELECT coalesce(d.device_token, d.fcm_token), s.server_id, a.name
                 FROM voice_alert_devices d JOIN refresh_tokens r ON r.id = d.refresh_session_id AND r.user_id = d.user_id
                 JOIN users a ON a.id = ?1 JOIN users u ON u.id = d.user_id CROSS JOIN settings s
                 WHERE d.user_id = ?2 AND d.device_id = ?3 AND (d.device_token IS NOT NULL OR d.fcm_token IS NOT NULL)
                 AND d.registered_at = ?4 AND r.revoked_at IS NULL AND r.expires_at > ?5
                 AND NOT u.banned AND NOT u.must_change_password AND NOT a.banned
                 AND NOT EXISTS (SELECT 1 FROM direct_blocks WHERE (user_id = ?1 AND blocked_id = ?2)
                                 OR (user_id = ?2 AND blocked_id = ?1))",
            ).bind(job.actor).bind(user).bind(&device).bind(registered).bind(now_ms())
                .fetch_optional(pool).await?;
        let Some((token, server, name)) = target else {
            return Ok(());
        };
        let (kind, message, text) = match alert {
            Notice::Message { id, kind, text } => (kind, Some(id), text.to_owned()),
            Notice::Voice {
                incarnation,
                allowed,
                channel,
            } => {
                let seats = state.voice.seats();
                if seats
                    .get(&job.actor)
                    .is_none_or(|seat| seat.incarnation != incarnation)
                {
                    return Ok(());
                }
                if seats
                    .get(&user)
                    .is_some_and(|seat| seat.channel_id == job.channel)
                {
                    return Ok(());
                }
                // Only eligible recipients can start the cooldown. Share the
                // decision across both providers for this room incarnation.
                if !allowed.get_or_init(|| self.cooldown.consume(&job.channel.to_string()).is_ok())
                {
                    return Ok(());
                }
                let text = if channel.private {
                    "Someone started a voice chat.".to_string()
                } else {
                    format!("{name} joined {}.", channel.name)
                };
                ("voice-activity", None, text)
            }
        };
        drop(visibility);
        let lifetime = match job.activity {
            Activity::Voice { .. } => 60,
            Activity::Message { .. } => 86_400,
        };
        let expiry = job.started / 1000 + lifetime;
        let status = if let Some((fcm, bearer)) = android {
            // Data-only: Android checks the active account before displaying
            // an alert. Never include names or text, even for public rooms.
            let mut data = json!({"kind": kind, "serverId": server,
                "userId": user.to_string(), "channelId": job.channel.to_string()});
            if let Some(id) = message {
                data["messageId"] = json!(id.to_string());
            }
            fcm.send(&bearer, &token, data, expiry).await
        } else {
            let mut body = json!({
                "aps": {"alert": {"title": "Ripcord", "body": text}, "sound": "default"},
                "kind": kind, "serverId": server, "userId": user, "channelId": job.channel,
            });
            if let Some(id) = message {
                body["messageId"] = json!(id);
            }
            self.apns
                .as_ref()
                .expect("checked above")
                .send(&token, body, expiry)
                .await
        };
        match status {
            Some(StatusCode::OK) => {}
            Some(StatusCode::GONE) => {
                // Never erase a registration renewed while this request was in flight.
                sqlx::query("UPDATE voice_alert_devices SET device_token = NULL, fcm_token = NULL
                                 WHERE user_id = ? AND device_id = ? AND coalesce(device_token, fcm_token) = ? AND registered_at = ?")
                        .bind(user).bind(device).bind(token).bind(registered).execute(&state.db.write).await?;
            }
            status => {
                tracing::warn!(
                    status = status.map(|s| s.as_u16()),
                    provider = if device.starts_with("fcm:") {
                        "fcm"
                    } else {
                        "apns"
                    },
                    "Notification delivery failed"
                );
            }
        }
        Ok(())
    }
}

async fn message_visible(
    pool: &sqlx::SqlitePool,
    channel: i64,
    id: i64,
    user: i64,
) -> sqlx::Result<bool> {
    if channel < 0 {
        return sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM direct_messages m JOIN channel_members c ON c.channel_id = m.channel_id
                           WHERE m.id = ? AND m.channel_id = ? AND c.user_id = ?)",
        ).bind(id).bind(channel).bind(user).fetch_one(pool).await;
    }
    if !access::has_channel(pool, user, channel, ChannelPermission::ViewChannel).await? {
        return Ok(false);
    }
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM messages m JOIN channels c ON c.id = m.channel_id
                       WHERE m.id = ? AND m.channel_id = ? AND c.type = 'TEXT')",
    )
    .bind(id)
    .bind(channel)
    .fetch_one(pool)
    .await
}

async fn run(state: Weak<AppState>, mut jobs: broadcast::Receiver<Arc<Job>>, android: bool) {
    loop {
        let job = match jobs.recv().await {
            Ok(job) => job,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => break,
        };
        let Some(state) = state.upgrade() else { break };
        let Some(alerts) = &state.alerts else { break };
        if now_ms() - job.started < 60_000 && alerts.deliver(&state, &job, android).await.is_err() {
            tracing::warn!("Notification delivery failed");
        }
    }
}
