//! First-start seeding and the seed owner account, matching
//! `apps/server/src/db/seed.ts` and `seed-owner.ts` in production mode.

use anyhow::{Context, Result};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ripcord_protocol::{OWNER_ROLE_ID, Permission};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};

use crate::{
    auth::password,
    db::{Db, fold_identity, now_ms, sha256_hex},
};

/// Seeds a new database: settings, the default categories and channels, the
/// Owner and Member roles, and user 1 with random credentials.
pub async fn seed_if_empty(db: &Db) -> Result<()> {
    let mut tx = db.write.begin().await?;
    let seeded: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM settings")
        .fetch_one(&mut *tx)
        .await?;
    if seeded > 0 {
        return Ok(());
    }

    let now = now_ms();
    sqlx::query(
        "INSERT INTO settings (name, description, password, server_id, auth_token_secret,
            allow_new_users, storage_uploads_enabled, storage_quota, storage_upload_max_file_size,
            storage_space_quota_by_user, storage_overflow_action, enable_plugins)
         VALUES ('ripcord', 'This is the default Ripcord description. Change me in the server settings!', '',
            ?, ?, 0, 1, ?, ?, 0, 'prevent', 0)",
    )
    .bind(uuid::Uuid::now_v7().to_string())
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

    // User 1 authors the welcome message. The operator creates a separate account.
    let password_hash = password::hash(random_secret()).await?;
    let identity = sha256_hex(&uuid::Uuid::now_v7().to_string());
    sqlx::query(
        "INSERT INTO users (identity, identity_folded, name, password, bio, banner_color, last_login_at, created_at)
         VALUES (?, ?, 'Ripcord', ?, 'Hey, I am Ripcord!',
            'linear-gradient(90deg, rgba(67,49,215,1) 30%, rgba(182,1,116,1) 100%)', ?, ?)",
    )
    .bind(&identity)
    .bind(fold_identity(&identity))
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
    tracing::info!("Run ripcord-server owner-code to set up the first Owner");
    Ok(())
}

pub const OWNER_PREFIX: &str = "rc-owner-";

/// The operator command must not bootstrap or migrate a second database.
/// Reissuing replaces the sole outstanding code, even across restarts.
pub async fn issue_owner_code(path: &std::path::Path) -> Result<String> {
    let mut conn = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(path))
        .await
        .context("start the server first and check RIPCORD_DATA_DIR")?;
    let code = format!("{OWNER_PREFIX}{}", random_secret());
    sqlx::query("INSERT OR REPLACE INTO owner_setup (id, code_hash, expires_at) VALUES (1, ?, ?)")
        .bind(sha256_hex(&code))
        .bind(now_ms() + 10 * 60 * 1000)
        .execute(&mut conn)
        .await?;
    Ok(code)
}

pub async fn consume_owner_code(
    conn: &mut SqliteConnection,
    code: &str,
    now: i64,
) -> sqlx::Result<bool> {
    let spent = sqlx::query("DELETE FROM owner_setup WHERE code_hash = ? AND expires_at > ?")
        .bind(sha256_hex(code))
        .bind(now)
        .execute(conn)
        .await?;
    Ok(spent.rows_affected() == 1)
}

/// A development-seeded v2.8 database leaves user 1 with the password
/// `ripcord`. Discard the replacement password and revoke its sessions.
pub async fn rotate_default_owner_password(db: &Db) -> Result<()> {
    let Some(stored) = sqlx::query_scalar::<_, String>("SELECT password FROM users WHERE id = 1")
        .fetch_optional(&db.read)
        .await?
    else {
        return Ok(());
    };
    if !password::verify("ripcord".into(), stored.clone()).await {
        return Ok(());
    }

    let new_hash = password::hash(random_secret()).await?;
    let now = now_ms();
    let mut tx = db.write.begin().await?;
    let updated = sqlx::query(
        "UPDATE users SET password = ?, token_version = token_version + 1, must_change_password = 1
         WHERE id = 1 AND password = ?",
    )
    .bind(&new_hash)
    .bind(&stored)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Ok(());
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
    Ok(())
}

fn random_secret() -> String {
    URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

#[tokio::test]
async fn owner_code_expires_after_ten_minutes() -> Result<()> {
    let path = std::env::temp_dir().join(format!("rc-owner-{}.sqlite", uuid::Uuid::now_v7()));
    let db = Db::open(&path).await?;
    let before = now_ms();
    let code = issue_owner_code(&path).await?;
    let after = now_ms();
    let mut conn = db.write.acquire().await?;
    assert!(!consume_owner_code(&mut conn, &code, after + 600_000).await?);
    assert!(consume_owner_code(&mut conn, &code, before + 599_999).await?);
    drop(conn);
    db.close().await;
    std::fs::remove_file(path)?;
    Ok(())
}
