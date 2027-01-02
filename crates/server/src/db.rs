//! SQLite access. The schema is the v2.8 Drizzle schema: a new database is
//! created by replaying the same Drizzle migration files the Bun server runs,
//! recorded in `__drizzle_migrations` the same way, so the old server can
//! still open a database this server created.

use std::{path::Path, str::FromStr, time::Duration};

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use sqlx::{
    Connection, SqliteConnection, SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};

/// The write pool has one connection, so writes and write transactions run
/// one at a time; reads use the read-only pool and never wait on a writer.
#[derive(Clone)]
pub struct Db {
    pub write: SqlitePool,
    pub read: SqlitePool,
}

impl Db {
    pub async fn open(path: &Path) -> Result<Db> {
        let options = SqliteConnectOptions::from_str("sqlite://")?
            .filename(path)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let write = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone().create_if_missing(true))
            .await
            .with_context(|| format!("opening {}", path.display()))?;
        run_drizzle_migrations(&mut *write.acquire().await?).await?;
        run_rust_migrations(&mut *write.acquire().await?).await?;
        let read = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options.read_only(true))
            .await?;
        Ok(Db { write, read })
    }

    pub async fn close(&self) {
        self.read.close().await;
        self.write.close().await;
    }
}

/// The Drizzle migrations from `apps/server/src/db/migrations`, copied
/// byte-for-byte because their sha256 is recorded in `__drizzle_migrations`.
/// Each entry is the journal's `when` and the file contents.
const DRIZZLE_MIGRATIONS: [(i64, &str); 16] = [
    (
        1769619685540,
        include_str!("../drizzle/0000_rich_jetstream.sql"),
    ),
    (
        1771401600000,
        include_str!("../drizzle/0001_bright_refresh_tokens.sql"),
    ),
    (
        1772064000000,
        include_str!("../drizzle/0002_glossy_auth_token_secret.sql"),
    ),
    (
        1772150400000,
        include_str!("../drizzle/0003_user_token_version.sql"),
    ),
    (
        1772236800000,
        include_str!("../drizzle/0004_user_must_change_password.sql"),
    ),
    (1772780671172, include_str!("../drizzle/0005_cold_chat.sql")),
    (
        1772791707162,
        include_str!("../drizzle/0006_red_radioactive_man.sql"),
    ),
    (
        1772843085571,
        include_str!("../drizzle/0007_fluffy_champions.sql"),
    ),
    (
        1772853323401,
        include_str!("../drizzle/0008_peaceful_juggernaut.sql"),
    ),
    (
        1773047549219,
        include_str!("../drizzle/0009_kind_susan_delgado.sql"),
    ),
    (
        1774167655495,
        include_str!("../drizzle/0010_robust_dazzler.sql"),
    ),
    (
        1774221527882,
        include_str!("../drizzle/0011_motionless_morph.sql"),
    ),
    (
        1776937022109,
        include_str!("../drizzle/0012_fuzzy_jetstream.sql"),
    ),
    (
        1777071090620,
        include_str!("../drizzle/0013_zippy_blue_marvel.sql"),
    ),
    (
        1790918544349,
        include_str!("../drizzle/0014_delete_command_messages.sql"),
    ),
    (
        1796946163774,
        include_str!("../drizzle/0015_luxuriant_chat.sql"),
    ),
];

/// Applies every Drizzle migration newer than the newest recorded one, as
/// drizzle-orm's SQLite migrator does. A database the v2.8 server created
/// already has all of them, so this changes nothing there.
///
/// Rust-only migrations (additive tables and columns) run after this, in
/// [`run_rust_migrations`].
async fn run_drizzle_migrations(conn: &mut SqliteConnection) -> Result<()> {
    sqlx::raw_sql(
        r#"CREATE TABLE IF NOT EXISTS "__drizzle_migrations" (
				id SERIAL PRIMARY KEY,
				hash text NOT NULL,
				created_at numeric
			)"#,
    )
    .execute(&mut *conn)
    .await?;
    let last: Option<i64> = sqlx::query_scalar(
        r#"SELECT CAST(created_at AS INTEGER) FROM "__drizzle_migrations" ORDER BY created_at DESC LIMIT 1"#,
    )
    .fetch_optional(&mut *conn)
    .await?;

    let pending: Vec<_> = DRIZZLE_MIGRATIONS
        .iter()
        .filter(|(when, _)| last.is_none_or(|last| last < *when))
        .collect();
    if pending.is_empty() {
        return Ok(());
    }

    sqlx::raw_sql("BEGIN").execute(&mut *conn).await?;
    let result: Result<()> = async {
        for (when, sql) in &pending {
            for statement in sql.split("--> statement-breakpoint") {
                if !statement.trim().is_empty() {
                    sqlx::raw_sql(statement)
                        .execute(&mut *conn)
                        .await
                        .inspect_err(|_| {
                            tracing::error!(migration = *when, "drizzle migration failed")
                        })
                        .with_context(|| format!("drizzle migration {when}"))?;
                }
            }
            sqlx::query(
                r#"INSERT INTO "__drizzle_migrations" ("hash", "created_at") VALUES (?, ?)"#,
            )
            .bind(hex::encode(Sha256::digest(sql.as_bytes())))
            .bind(when)
            .execute(&mut *conn)
            .await?;
        }
        Ok(())
    }
    .await;
    match result {
        Ok(()) => {
            sqlx::raw_sql("COMMIT").execute(&mut *conn).await?;
            tracing::info!(applied = pending.len(), "applied drizzle migrations");
            Ok(())
        }
        Err(error) => {
            sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await?;
            Err(error)
        }
    }
}

/// Additive changes the v2.8 server ignores, each applied when missing, so
/// a database can go back and forth between the servers.
///
/// - `messages.content_format`: NULL for v2.8's HTML rows, `markdown` for
///   rows this server writes. The v2.8 server leaves it NULL on its own
///   inserts, so its rows stay marked as HTML after a rollback.
/// - `messages.preview_removed`: explicit removal survives edits. Neither
///   NULL nor an empty metadata array implied removal in v2.8.
async fn run_rust_migrations(conn: &mut SqliteConnection) -> Result<()> {
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS owner_setup (
            id INTEGER PRIMARY KEY CHECK (id = 1), code_hash TEXT NOT NULL, expires_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS reset_notices (
            user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            kind TEXT NOT NULL, notice TEXT NOT NULL, created_at INTEGER NOT NULL,
            PRIMARY KEY (user_id, kind)
        );
        UPDATE settings SET secret_token = NULL WHERE secret_token IS NOT NULL;",
    )
    .execute(&mut *conn)
    .await?;
    let has_format: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('messages') WHERE name = 'content_format')",
    )
    .fetch_one(&mut *conn)
    .await?;
    if !has_format {
        sqlx::raw_sql("ALTER TABLE messages ADD COLUMN content_format text")
            .execute(&mut *conn)
            .await
            .context("adding messages.content_format")?;
    }
    let has_removed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('messages') WHERE name = 'preview_removed')",
    )
    .fetch_one(&mut *conn)
    .await?;
    if !has_removed {
        sqlx::raw_sql("ALTER TABLE messages ADD COLUMN preview_removed integer NOT NULL DEFAULT 0")
            .execute(&mut *conn)
            .await
            .context("adding messages.preview_removed")?;
    }
    // A legacy installation only opted into its selected voice channels.
    let has_alerts: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('voice_alert_devices') WHERE name = 'message_alerts')",
    )
    .fetch_one(&mut *conn)
    .await?;
    if !has_alerts {
        sqlx::raw_sql("ALTER TABLE voice_alert_devices ADD COLUMN message_alerts text")
            .execute(&mut *conn)
            .await
            .context("adding voice_alert_devices.message_alerts")?;
    }
    // Older servers send every non-null device_token to Apple on rollback.
    let has_fcm: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('voice_alert_devices') WHERE name = 'fcm_token')",
    )
    .fetch_one(&mut *conn)
    .await?;
    if !has_fcm {
        sqlx::raw_sql("ALTER TABLE voice_alert_devices ADD COLUMN fcm_token text")
            .execute(&mut *conn)
            .await
            .context("adding voice_alert_devices.fcm_token")?;
    }
    sqlx::raw_sql("CREATE UNIQUE INDEX IF NOT EXISTS voice_alert_devices_fcm_token_unique ON voice_alert_devices(fcm_token)")
        .execute(&mut *conn)
        .await?;
    sqlx::raw_sql(include_str!("direct.sql"))
        .execute(&mut *conn)
        .await
        .context("adding direct message tables")?;
    reconcile_username_index(conn)
        .await
        .context("indexing usernames")
}

/// A private lookup key. SQLite NOCASE only handles ASCII, and v2.8 cannot
/// write an index that depends on a Rust collation.
pub fn fold_identity(identity: &str) -> String {
    unicase::UniCase::new(identity).to_folded_case()
}

async fn reconcile_username_index(conn: &mut SqliteConnection) -> Result<()> {
    let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
    let has_folded: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('users') WHERE name = 'identity_folded')",
    )
    .fetch_one(&mut *tx)
    .await?;
    if !has_folded {
        sqlx::raw_sql("ALTER TABLE users ADD COLUMN identity_folded TEXT")
            .execute(&mut *tx)
            .await?;
    }

    // A rollback can leave new rows without keys or old rows with stale keys.
    // Check in bounded batches before serving, writing only changed rows.
    let mut next = Some(i64::MIN);
    while let Some(start) = next {
        let rows: Vec<(i64, String, Option<String>)> = sqlx::query_as(
            "SELECT id, identity, identity_folded FROM users WHERE id >= ? ORDER BY id LIMIT 512",
        )
        .bind(start)
        .fetch_all(&mut *tx)
        .await?;
        next = rows.last().and_then(|row| row.0.checked_add(1));
        for (id, identity, stored) in rows {
            let folded = fold_identity(&identity);
            if stored.as_ref() != Some(&folded) {
                sqlx::query("UPDATE users SET identity_folded = ? WHERE id = ?")
                    .bind(folded)
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
            }
        }
    }
    // Existing accounts may share a folded key. Only their exact spellings are unique.
    sqlx::raw_sql("CREATE INDEX IF NOT EXISTS users_by_folded_identity ON users(identity_folded)")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn sha256_hex(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

/// Only record event types, internal IDs and counts. Never copy request
/// bodies, free text or connection metadata into the activity log.
pub async fn activity(
    conn: &mut SqliteConnection,
    kind: &str,
    user_id: Option<i64>,
    details: Option<serde_json::Value>,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO activity_log (user_id, type, details, created_at) VALUES (?, ?, ?, ?)",
    )
    .bind(user_id)
    .bind(kind)
    .bind(details.map(|d| d.to_string()))
    .bind(now_ms())
    .execute(conn)
    .await?;
    Ok(())
}

/// Default to the shorter lifetime, including for unfamiliar legacy events.
/// Rust doesn't write the legacy logins table. It can still contain old rows.
pub async fn expire_logs(pool: &SqlitePool, now: i64) -> sqlx::Result<()> {
    const DAY: i64 = 86_400_000;
    let mut tx = pool.begin().await?;
    sqlx::query(
        "DELETE FROM activity_log WHERE created_at <= ? AND (created_at <= ? OR type NOT IN (
            'USER_CREATED', 'USER_DELETED', 'USER_USED_SECRET_TOKEN', 'USED_INVITE',
            'CREATED_INVITE', 'DELETED_INVITE', 'USER_UPDATED_PASSWORD', 'USER_RESET_PASSWORD',
            'USER_ENABLED_2FA', 'USER_DISABLED_2FA', 'USER_RESET_2FA',
            'USER_REGENERATED_RECOVERY_CODES', 'USER_USED_RECOVERY_CODE',
            'USER_KICKED', 'USER_BANNED', 'USER_UNBANNED', 'EDIT_SERVER_SETTINGS',
            'USER_ROLE_ADDED', 'USER_ROLE_REMOVED', 'UPDATED_DEFAULT_ROLE',
            'CREATED_ROLE', 'UPDATED_ROLE', 'DELETED_ROLE', 'UPDATED_CHANNEL_PERMISSIONS',
            'DELETED_CHANNEL_PERMISSIONS', 'ROTATE_CHANNEL_FILE_ACCESS_TOKEN'
        ))",
    )
    .bind(now - 7 * DAY)
    .bind(now - 30 * DAY)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM logins WHERE created_at <= ?")
        .bind(now - 30 * DAY)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM reset_notices WHERE created_at <= ?")
        .bind(now - 30 * DAY)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::ConnectOptions;

    #[tokio::test]
    async fn diagnostics_expire_at_seven_days_and_security_at_thirty() -> Result<()> {
        let path = std::env::temp_dir().join(format!("rc-logs-{}.sqlite", uuid::Uuid::now_v7()));
        let db = Db::open(&path).await?;
        crate::seed::seed_if_empty(&db).await?;
        let now = 1_900_000_000_000_i64;
        let week = now - 604_800_000;
        let month = now - 2_592_000_000;
        for offset in [-1, 0, 1] {
            sqlx::query("INSERT INTO activity_log (type, created_at) VALUES ('SERVER_STARTED', ?), ('USER_USED_RECOVERY_CODE', ?)")
                .bind(week + offset).bind(month + offset).execute(&db.write).await?;
            sqlx::query("INSERT INTO logins (user_id, created_at) VALUES (1, ?)")
                .bind(month + offset)
                .execute(&db.write)
                .await?;
            sqlx::query("INSERT INTO reset_notices (user_id, kind, notice, created_at) VALUES (1, ?, 'reset', ?)")
                .bind(offset).bind(month + offset).execute(&db.write).await?;
        }
        expire_logs(&db.write, now).await?;
        let activity: Vec<i64> =
            sqlx::query_scalar("SELECT created_at FROM activity_log ORDER BY created_at")
                .fetch_all(&db.read)
                .await?;
        assert_eq!(activity, [month + 1, week + 1]);
        let logins: Vec<i64> = sqlx::query_scalar("SELECT created_at FROM logins")
            .fetch_all(&db.read)
            .await?;
        assert_eq!(logins, [month + 1]);
        let notices: Vec<i64> = sqlx::query_scalar("SELECT created_at FROM reset_notices")
            .fetch_all(&db.read)
            .await?;
        assert_eq!(notices, [month + 1]);
        db.close().await;
        std::fs::remove_file(path)?;
        Ok(())
    }

    #[tokio::test]
    async fn direct_history_survives_rollback_outside_the_drizzle_tables() -> Result<()> {
        let path = std::env::temp_dir().join(format!("rc-dm-{}.sqlite", uuid::Uuid::now_v7()));
        std::fs::copy("../e2e/fixtures/v2.8/db.sqlite", &path)?;
        let db = Db::open(&path).await?;
        let pair = "INSERT INTO direct_channels (user_low, user_high, created_at) VALUES (?, ?, 1) RETURNING id";
        let channel: i64 = sqlx::query_scalar(pair)
            .bind(2)
            .bind(3)
            .fetch_one(&db.write)
            .await?;
        assert!(channel < 0);
        for (a, b) in [(2, 3), (3, 2), (2, 2)] {
            let error = sqlx::query(pair)
                .bind(a)
                .bind(b)
                .execute(&db.write)
                .await
                .unwrap_err();
            assert!(error.as_database_error().is_some());
        }
        sqlx::query("INSERT INTO channel_members (channel_id, user_id) VALUES (?, 2), (?, 3)")
            .bind(channel)
            .bind(channel)
            .execute(&db.write)
            .await?;
        let send = "INSERT INTO direct_messages (channel_id, user_id, content, created_at)
                    VALUES (?, 2, 'pair history', 3) RETURNING id";
        let first: i64 = sqlx::query_scalar(send)
            .bind(channel)
            .fetch_one(&db.write)
            .await?;
        db.close().await;

        // Reopen with just the v2.8 migrator and its unrestricted owner queries.
        let mut legacy = SqliteConnectOptions::new()
            .filename(&path)
            .connect()
            .await?;
        run_drizzle_migrations(&mut legacy).await?;
        let hidden: bool = sqlx::query_scalar(
            "SELECT NOT EXISTS(SELECT 1 FROM channels WHERE id = ?)
                AND NOT EXISTS(SELECT 1 FROM messages WHERE id = ? OR content = 'pair history')",
        )
        .bind(channel)
        .bind(first)
        .fetch_one(&mut legacy)
        .await?;
        assert!(hidden);
        sqlx::query(
            "INSERT INTO messages (user_id, channel_id, content, created_at)
                     SELECT 2, id, 'legacy', 4 FROM channels LIMIT 1",
        )
        .execute(&mut legacy)
        .await?;
        drop(legacy);

        let db = Db::open(&path).await?;
        let removed: bool = sqlx::query_scalar(
            "SELECT preview_removed FROM messages WHERE content = 'legacy' AND created_at = 4",
        )
        .fetch_one(&db.read)
        .await?;
        assert!(!removed);
        let second: i64 = sqlx::query_scalar(send)
            .bind(channel)
            .fetch_one(&db.write)
            .await?;
        assert!(first < second && second < 0);
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM direct_messages WHERE channel_id = ?")
                .bind(channel)
                .fetch_one(&db.read)
                .await?;
        assert_eq!(count, 2);
        // Account deletion can also remove a group's final participant.
        let group: i64 =
            sqlx::query_scalar("INSERT INTO direct_channels (created_at) VALUES (5) RETURNING id")
                .fetch_one(&db.write)
                .await?;
        sqlx::query("INSERT INTO channel_members (channel_id, user_id) VALUES (?, 3)")
            .bind(group)
            .execute(&db.write)
            .await?;
        sqlx::query("DELETE FROM users WHERE id = 3")
            .execute(&db.write)
            .await?;
        let gone: bool = sqlx::query_scalar(
            "SELECT NOT EXISTS(SELECT 1 FROM direct_channels)
                AND NOT EXISTS(SELECT 1 FROM channel_members)
                AND NOT EXISTS(SELECT 1 FROM direct_messages)",
        )
        .fetch_one(&db.read)
        .await?;
        assert!(gone);
        db.close().await;
        std::fs::remove_file(path)?;
        Ok(())
    }

    #[tokio::test]
    async fn username_index_survives_legacy_writes_and_case_collisions() -> Result<()> {
        let path = std::env::temp_dir().join(format!("rc-users-{}.sqlite", uuid::Uuid::now_v7()));
        std::fs::copy("../e2e/fixtures/v2.8/db.sqlite", &path)?;
        let insert = "INSERT INTO users (identity, name, password, last_login_at, created_at)
                      SELECT ?, 'River', password, 1, 1 FROM users WHERE id = 1";
        let mut legacy = SqliteConnectOptions::new()
            .filename(&path)
            .connect()
            .await?;
        sqlx::query(insert)
            .bind("Straße")
            .execute(&mut legacy)
            .await?;
        legacy.close().await?;

        let db = Db::open(&path).await?;
        let lookup = "SELECT identity FROM users WHERE identity_folded = ? ORDER BY identity";
        let first: String = sqlx::query_scalar(lookup)
            .bind("strasse")
            .fetch_one(&db.read)
            .await?;
        assert_eq!(first, "Straße");
        db.close().await;

        // Roll back without registering any Rust collation. One key becomes
        // stale, and v2.8 leaves the other NULL when it creates a second account.
        let mut legacy = SqliteConnectOptions::new()
            .filename(&path)
            .connect()
            .await?;
        run_drizzle_migrations(&mut legacy).await?;
        sqlx::query("UPDATE users SET identity = 'Zoë' WHERE identity = 'Straße'")
            .execute(&mut legacy)
            .await?;
        sqlx::query(insert).bind("ZOË").execute(&mut legacy).await?;
        legacy.close().await?;

        let db = Db::open(&path).await?;
        let both: Vec<String> = sqlx::query_scalar(lookup)
            .bind("zoë")
            .fetch_all(&db.read)
            .await?;
        assert_eq!(both, ["ZOË", "Zoë"]);
        db.close().await;
        std::fs::remove_file(path)?;
        Ok(())
    }

    /// v2.8 must still read and write a database this server has opened, so
    /// new columns need a default or NULL and nothing it made may change.
    #[tokio::test]
    async fn rust_migrations_only_add_to_the_v2_8_schema() -> Result<()> {
        type Column = (String, String, String, bool, Option<String>, i64);
        async fn schema(conn: &mut SqliteConnection) -> Result<(Vec<Column>, Vec<String>)> {
            let columns = sqlx::query_as(
                r#"SELECT t.name, c.name, c.type, c."notnull", c.dflt_value, c.pk
                   FROM sqlite_schema t JOIN pragma_table_info(t.name) c WHERE t.type = 'table'"#,
            )
            .fetch_all(&mut *conn)
            .await?;
            let indexes = sqlx::query_scalar(
                "SELECT sql FROM sqlite_schema WHERE type = 'index' AND sql IS NOT NULL",
            )
            .fetch_all(conn)
            .await?;
            Ok((columns, indexes))
        }
        let mut conn = SqliteConnection::connect("sqlite::memory:").await?;
        run_drizzle_migrations(&mut conn).await?;
        let (old_columns, old_indexes) = schema(&mut conn).await?;
        run_rust_migrations(&mut conn).await?;
        let (columns, indexes) = schema(&mut conn).await?;

        for column in &old_columns {
            assert!(columns.contains(column), "v2.8 needs {column:?}");
        }
        for index in &old_indexes {
            assert!(indexes.contains(index), "v2.8 needs {index}");
        }
        for column in columns
            .iter()
            .filter(|column| !old_columns.contains(column))
        {
            let (table, _, _, not_null, default, _) = column;
            let v2_8_table = old_columns.iter().any(|(old, ..)| old == table);
            assert!(
                !v2_8_table || !not_null || default.is_some(),
                "v2.8 inserts leave out {column:?}; make it nullable or give it a default"
            );
        }
        Ok(())
    }

    /// v2.8 records each file's hash, so an edited copy would not match.
    #[tokio::test]
    async fn drizzle_files_are_the_ones_v2_8_applied() -> Result<()> {
        let mut v2_8 = SqliteConnectOptions::new()
            .filename("../e2e/fixtures/v2.8/db.sqlite")
            .immutable(true)
            .connect()
            .await?;
        let applied: Vec<String> =
            sqlx::query_scalar("SELECT hash FROM __drizzle_migrations ORDER BY created_at")
                .fetch_all(&mut v2_8)
                .await?;
        let ours: Vec<_> = DRIZZLE_MIGRATIONS
            .iter()
            .map(|(_, sql)| sha256_hex(sql))
            .collect();
        assert_eq!(ours, applied);
        Ok(())
    }

    #[test]
    fn migrations_match_the_drizzle_journal() {
        let journal: serde_json::Value =
            serde_json::from_str(include_str!("../drizzle/meta/_journal.json")).unwrap();
        let whens: Vec<i64> = journal["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["when"].as_i64().unwrap())
            .collect();
        let ours: Vec<i64> = DRIZZLE_MIGRATIONS.iter().map(|(when, _)| *when).collect();
        assert_eq!(ours, whens);
    }
}
