use std::{sync::Arc, time::Duration};

use anyhow::Result;

use crate::{
    auth::totp::ReplayGuard, config::Config, db::Db, files::FileStore, gateway::Hub,
    rate_limit::RateLimiter, voice::Voice,
};

pub type SharedState = Arc<AppState>;

pub struct AppState {
    pub db: Db,
    /// `settings.auth_token_secret`: signs JWTs and keys the TOTP encryption.
    pub auth_secret: String,
    pub hub: Hub,
    /// Held for writing by changes to who can see which channel and for
    /// reading while sending events to a channel's viewers. See `access`.
    pub visibility: tokio::sync::RwLock<()>,
    pub totp_replay: ReplayGuard,
    pub limits: Limits,
    /// See [`Config::idle_timeout`].
    pub idle_timeout: Duration,
    /// See [`Config::trusted_proxies`].
    pub trusted_proxies: Vec<ipnet::IpNet>,
    pub files: FileStore,
    pub previews: crate::preview::Previews,
    /// Order message updates and deletions with background preview results.
    pub message_updates: tokio::sync::Mutex<()>,
    /// Voice seats and the LiveKit child. See `voice`.
    pub voice: Voice,
    pub alerts: Option<crate::voice::alerts::Alerts>,
}

/// The v2.8 limits. `login_ip` also covers `/verify-2fa`.
pub struct Limits {
    pub diagnostics: RateLimiter,
    pub login_ip: RateLimiter,
    pub login_account: RateLimiter,
    pub two_factor_account: RateLimiter,
    pub refresh_ip: RateLimiter,
    pub logout_ip: RateLimiter,
    pub preview_image_ip: RateLimiter,
    /// Shared by every request that checks the caller's current password.
    pub password_check: RateLimiter,
    /// Per user: uploads, message sends and edits together, and reactions.
    pub upload: RateLimiter,
    pub send_message: RateLimiter,
    pub reaction: RateLimiter,
    /// Per user: `voice.join` and `voice.restoreOrJoin` together, as v2.8.
    pub voice_join: RateLimiter,
    pub voice_alerts: RateLimiter,
}

impl AppState {
    pub async fn new(config: &Config, db: Db) -> Result<SharedState> {
        let mut auth_secret: String =
            sqlx::query_scalar("SELECT auth_token_secret FROM settings LIMIT 1")
                .fetch_one(&db.read)
                .await?;
        if auth_secret.is_empty() {
            auth_secret = format!("{}.{}", uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
            sqlx::query("UPDATE settings SET auth_token_secret = ?")
                .bind(&auth_secret)
                .execute(&db.write)
                .await?;
        }
        let minute = Duration::from_secs(60);
        let quarter_hour = Duration::from_secs(15 * 60);
        let limits = Limits {
            diagnostics: RateLimiter::new(20, Duration::from_secs(5)),
            login_ip: RateLimiter::new(config.login_attempts_per_minute, minute),
            login_account: RateLimiter::new(10, quarter_hour),
            two_factor_account: RateLimiter::new(10, quarter_hour),
            refresh_ip: RateLimiter::new(60, minute),
            logout_ip: RateLimiter::new(60, minute),
            preview_image_ip: RateLimiter::new(120, minute),
            password_check: RateLimiter::new(10, minute),
            upload: RateLimiter::new(60, minute),
            send_message: RateLimiter::new(60, minute),
            reaction: RateLimiter::new(120, minute),
            voice_join: RateLimiter::new(60, minute),
            voice_alerts: RateLimiter::new(15, minute),
        };
        let (previews, jobs) = crate::preview::Previews::new(config.preview_test_port)?;
        let (alerts, joins) = crate::voice::alerts::Alerts::load(config.listen.ip().is_loopback());
        let state = Arc::new(AppState {
            db,
            auth_secret,
            previews,
            message_updates: tokio::sync::Mutex::new(()),
            hub: Hub::default(),
            visibility: tokio::sync::RwLock::new(()),
            totp_replay: ReplayGuard::default(),
            limits,
            idle_timeout: config.idle_timeout,
            trusted_proxies: config.trusted_proxies.clone(),
            files: FileStore::open(&config.data_dir)?,
            voice: Voice::new(&config.data_dir)?,
            alerts,
        });
        tokio::spawn(crate::preview::run(Arc::downgrade(&state), jobs));
        if state.alerts.is_some() {
            tokio::spawn(crate::voice::alerts::run(Arc::downgrade(&state), joins));
        }
        Ok(state)
    }
}
