//! First-start seeding and the seed owner account, matching
//! `apps/server/src/db/seed.ts` and `seed-owner.ts` in production mode.

use anyhow::Result;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ripcord_protocol::Permission;

use crate::{
    auth::password,
    db::{Db, now_ms, sha256_hex},
};

pub const OWNER_ROLE_ID: i64 = 1;

/// Seeds a new database: settings, the default categories and channels, the
/// Owner and Member roles, and user 1 with random credentials. Returns the
/// ownership secret token, which is stored only as a hash.
pub async fn seed_if_empty(db: &Db) -> Result<Option<String>> {
    let mut tx = db.write.begin().await?;
    let seeded: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM settings")
        .fetch_one(&mut *tx)
        .await?;
    if seeded > 0 {
        return Ok(None);
    }

    let now = now_ms();
    let secret_token = uuid::Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO settings (name, description, password, server_id, secret_token, auth_token_secret,
            allow_new_users, storage_uploads_enabled, storage_quota, storage_upload_max_file_size,
            storage_space_quota_by_user, storage_overflow_action, enable_plugins)
         VALUES ('ripcord', 'This is the default Ripcord description. Change me in the server settings!', '',
            ?, ?, ?, 1, 1, ?, ?, 0, 'prevent', 0)",
    )
    .bind(uuid::Uuid::now_v7().to_string())
    .bind(sha256_hex(&secret_token))
    .bind(format!("{}.{}", uuid::Uuid::now_v7(), uuid::Uuid::now_v7()))
    .bind(100_i64 * 1024 * 1024 * 1024)
    .bind(2_i64 * 1024 * 1024 * 1024)
    .execute(&mut *tx)
    .await?;

    for (name, position) in [("Text Channels", 1), ("Voice Channels", 2)] {
        sqlx::query("INSERT INTO categories (name, position, created_at) VALUES (?, ?, ?)")
            .bind(name)
            .bind(position)
            .bind(now)
            .execute(&mut *tx)
            .await?;
    }
    for (kind, name, position, category, topic) in [
        ("TEXT", "General Text", 0, 1, "General text channel"),
        ("TEXT", "General Text 2", 1, 1, "General text channel 2"),
        ("VOICE", "General Voice", 0, 2, "General voice channel"),
        ("VOICE", "General Voice 2", 1, 2, "General voice channel 2"),
    ] {
        sqlx::query(
            "INSERT INTO channels (type, name, position, file_access_token, file_access_token_updated_at,
                category_id, topic, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(kind)
        .bind(name)
        .bind(position)
        .bind(uuid::Uuid::now_v7().to_string())
        .bind(now)
        .bind(category)
        .bind(topic)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }

    for (name, is_default) in [("Owner", false), ("Member", true)] {
        sqlx::query(
            "INSERT INTO roles (name, color, is_persistent, is_default, created_at) VALUES (?, '#FFFFFF', 1, ?, ?)",
        )
        .bind(name)
        .bind(is_default)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    let grants = Permission::ALL
        .iter()
        .map(|p| (OWNER_ROLE_ID, *p))
        .chain(Permission::DEFAULT_MEMBER.iter().map(|p| (2, *p)));
    for (role_id, permission) in grants {
        sqlx::query(
            "INSERT INTO role_permissions (role_id, permission, created_at) VALUES (?, ?, ?)",
        )
        .bind(role_id)
        .bind(permission.as_str())
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }

    // Nobody signs in as user 1; the operator claims ownership on their own
    // account with the secret token.
    let password_hash = password::hash(random_secret()).await?;
    sqlx::query(
        "INSERT INTO users (identity, name, password, bio, banner_color, last_login_at, created_at)
         VALUES (?, 'Ripcord', ?, 'Hey, I am Ripcord!',
            'linear-gradient(90deg, rgba(67,49,215,1) 30%, rgba(182,1,116,1) 100%)', ?, ?)",
    )
    .bind(sha256_hex(&uuid::Uuid::now_v7().to_string()))
    .bind(password_hash)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO user_roles (user_id, role_id, created_at) VALUES (1, ?, ?)")
        .bind(OWNER_ROLE_ID)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO messages (channel_id, content, user_id, created_at) VALUES (1, '<p>Welcome to ripcord!</p>', 1, ?)",
    )
    .bind(now)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(Some(secret_token))
}

/// User 1's new credentials, for the operator, when its default password was
/// rotated on an account that has been used.
pub struct RotatedOwner {
    pub identity: String,
    pub password: String,
}

/// A development-seeded v2.8 database leaves user 1 with the password
/// `ripcord`. Rotate it and revoke its sessions. If the account was used, the
/// new password is returned for the operator and must be changed at sign-in.
pub async fn rotate_default_owner_password(db: &Db) -> Result<Option<RotatedOwner>> {
    let Some((identity, stored, created_at, last_login_at)) =
        sqlx::query_as::<_, (String, String, i64, i64)>(
            "SELECT identity, password, created_at, last_login_at FROM users WHERE id = 1",
        )
        .fetch_optional(&db.read)
        .await?
    else {
        return Ok(None);
    };
    if !password::verify("ripcord".into(), stored.clone()).await {
        return Ok(None);
    }

    let new_password = random_secret();
    let new_hash = password::hash(new_password.clone()).await?;
    let now = now_ms();
    let mut tx = db.write.begin().await?;
    let has_logins: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM logins WHERE user_id = 1) OR EXISTS(SELECT 1 FROM refresh_tokens WHERE user_id = 1)",
    )
    .fetch_one(&mut *tx)
    .await?;
    // lastLoginAt defaults to the insert time, so only a join well after the
    // account was created counts as use.
    let used = has_logins || last_login_at > created_at + 60_000;
    let updated = sqlx::query(
        "UPDATE users SET password = ?, token_version = token_version + 1,
            must_change_password = CASE WHEN ? THEN 1 ELSE must_change_password END
         WHERE id = 1 AND password = ?",
    )
    .bind(&new_hash)
    .bind(used)
    .bind(&stored)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Ok(None);
    }
    sqlx::query(
        "UPDATE refresh_tokens SET revoked_at = ?, updated_at = ? WHERE user_id = 1 AND revoked_at IS NULL",
    )
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    tracing::warn!(
        "seed owner account (user 1) default password was rotated; existing sessions were revoked"
    );
    Ok(used.then_some(RotatedOwner {
        identity,
        password: new_password,
    }))
}

fn random_secret() -> String {
    URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}
