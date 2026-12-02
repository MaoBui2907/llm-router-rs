//! SQLite pool construction and migrations (`docs/spec.md §7.1`, `§7.4`).
//!
//! The pool is the single source of the runtime contract:
//!
//! * `journal_mode=WAL`, `synchronous=NORMAL`, `busy_timeout=5000`,
//!   `foreign_keys=ON` — the last one is **per connection**, so it must be
//!   applied in `after_connect`; setting it once on a pooled handle silently
//!   stops enforcing FKs on every other connection.
//! * `max_connections=8` with `min_connections=1`: SQLite allows exactly one
//!   writer, so write traffic is serialised by `busy_timeout` and the batched
//!   usage writer (T4) uses a single connection. `sqlx` has no per-connection
//!   read/write split, so the split is enforced at the call-site level: reader
//!   queries only, and one writer task.
//! * Migrations run at boot from the embedded `migrations/` directory
//!   (`sqlx::migrate!`), forward-only, and are idempotent — a second boot on the
//!   same file is a no-op (AC-3).

use std::path::Path;
use std::time::Duration;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{ConnectOptions, SqlitePool};

/// Busy timeout, milliseconds (`§7.4`).
pub const BUSY_TIMEOUT_MS: u64 = 5_000;
/// Pool ceiling (`§7.4`).
pub const MAX_CONNECTIONS: u32 = 8;
/// Keep one connection warm so the first proxy request does not pay a connect.
pub const MIN_CONNECTIONS: u32 = 1;

/// Tables `migrations/0001_init.sql` must create (AC-3).
pub const EXPECTED_TABLES: [&str; 8] = [
    "admin_session",
    "admin_user",
    "client_key",
    "model_alias",
    "provider",
    "quota_window",
    "setting",
    "usage_log",
];

/// Views `migrations/0001_init.sql` must create (AC-3).
pub const EXPECTED_VIEWS: [&str; 1] = ["v_usage_daily"];

/// Build connect options with the pragmas the spec mandates.
///
/// `create_if_missing` is on: a fresh volume must boot without a manual
/// `sqlite3` step (AC-4).
pub fn connect_options(db_path: &Path) -> SqliteConnectOptions {
    let options = SqliteConnectOptions::new()
        .filename(db_path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))
        // Per-connection, and also set explicitly in `after_connect` below.
        .foreign_keys(true)
        .optimize_on_close(true, None);

    // sqlx logs every statement at DEBUG through its own layer; keep the
    // router's own logs readable at `info`.
    options.log_statements(tracing::log::LevelFilter::Trace)
}

/// Open (and create, if absent) the SQLite database.
pub async fn open(db_path: &Path) -> Result<SqlitePool, sqlx::Error> {
    let options = connect_options(db_path);

    let pool = SqlitePoolOptions::new()
        .max_connections(MAX_CONNECTIONS)
        .min_connections(MIN_CONNECTIONS)
        .acquire_timeout(Duration::from_secs(5))
        .idle_timeout(Duration::from_secs(600))
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                // Pragma per connection: a pooled handle does not inherit the
                // options of the connection that created the pool.
                sqlx::query("PRAGMA foreign_keys = ON")
                    .execute(&mut *conn)
                    .await?;
                sqlx::query("PRAGMA busy_timeout = 5000")
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?;

    Ok(pool)
}

/// Run the embedded migrations. Forward-only; safe to call on every boot.
///
/// `PRAGMA foreign_keys` is turned **off** for the single connection that runs
/// the migrations, then back on, because a SQLite migration that rebuilds a
/// table (`migrations/0002_provider_optional_key.sql` must, since SQLite has no
/// `ALTER TABLE … DROP NOT NULL`) has to `DROP TABLE provider` while
/// `model_alias` and `usage_log` still reference it.
///
/// Why not inside the SQL file: `sqlx-sqlite` wraps every migration in its own
/// transaction, `PRAGMA foreign_keys` is a no-op **inside** a transaction, and
/// `-- no-transaction` is only honoured by the Postgres driver. The pragma has
/// to be issued outside, on the same connection, which is what this function
/// does — and it restores `foreign_keys=ON` before returning the connection so
/// later requests on the pool keep the constraint.
pub async fn migrate(pool: &SqlitePool) -> Result<(), sqlx::migrate::MigrateError> {
    let mut conn = pool.acquire().await?;
    sqlx::query("PRAGMA foreign_keys = OFF")
        .execute(&mut *conn)
        .await
        .map_err(sqlx::migrate::MigrateError::from)?;

    let result = sqlx::migrate!("./migrations").run(&mut *conn).await;

    // Restore before the connection goes back to the pool, whatever happened.
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&mut *conn)
        .await
        .map_err(sqlx::migrate::MigrateError::from)?;

    result
}

/// `SELECT 1` — the `/readyz` database probe (AC-4).
pub async fn ping(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    sqlx::query_scalar::<_, i64>("SELECT 1")
        .fetch_one(pool)
        .await
        .map(|_| ())
}

/// Create the parent directory of the database file if it does not exist.
///
/// Docker mounts `/data` as a volume; a bind mount can still arrive without the
/// intermediate path (e.g. `ROUTER_DB_PATH=/srv/router/data/router.db`).
pub fn ensure_parent_dir(db_path: &Path) -> std::io::Result<()> {
    match db_path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => std::fs::create_dir_all(dir),
        _ => Ok(()),
    }
}

/// Table names present in the database, sorted.
pub async fn tables(pool: &SqlitePool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(
        "SELECT name FROM sqlite_master WHERE type = 'table' \
         AND name NOT LIKE 'sqlite_%' AND name NOT LIKE '_sqlx_%' ORDER BY name",
    )
    .fetch_all(pool)
    .await
}

/// View names present in the database, sorted.
pub async fn views(pool: &SqlitePool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(
        "SELECT name FROM sqlite_master WHERE type = 'view' ORDER BY name",
    )
    .fetch_all(pool)
    .await
}

/// Applied migration versions, ascending — proves idempotency on re-boot.
pub async fn applied_migrations(pool: &SqlitePool) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar::<_, i64>("SELECT version FROM _sqlx_migrations ORDER BY version")
        .fetch_all(pool)
        .await
}

/// Read one pragma value from the pool.
pub async fn pragma_i64(pool: &SqlitePool, name: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(&format!("PRAGMA {name}"))
        .fetch_one(pool)
        .await
}

/// Read the `journal_mode` pragma (a text value).
pub async fn journal_mode(pool: &SqlitePool) -> Result<String, sqlx::Error> {
    sqlx::query_scalar::<_, String>("PRAGMA journal_mode")
        .fetch_one(pool)
        .await
}

/// Close the pool, waiting at most `grace` for in-flight statements.
///
/// A hung upstream must not hold the process open past the shutdown budget
/// (`§7.5`: 10 s).
pub async fn close(pool: SqlitePool, grace: Duration) {
    match tokio::time::timeout(grace, pool.close()).await {
        Ok(()) => tracing::debug!("database pool closed"),
        Err(_) => tracing::warn!(
            grace_ms = grace.as_millis() as u64,
            "database pool did not close in time; exiting anyway"
        ),
    }
}

/// Open a pool at `db_path` and migrate it. Convenience for tests and boot.
pub async fn open_and_migrate(db_path: &Path) -> anyhow::Result<SqlitePool> {
    if let Err(e) = ensure_parent_dir(db_path) {
        anyhow::bail!("cannot create directory for {}: {e}", db_path.display());
    }
    let pool = open(db_path).await?;
    migrate(&pool).await?;
    Ok(pool)
}

/// `Settings`-style accessor used by T2+; kept here so callers agree on the
/// parse of the `setting` table's value column.
pub async fn get_setting(pool: &SqlitePool, key: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>("SELECT value FROM setting WHERE key = ?1")
        .bind(key)
        .fetch_optional(pool)
        .await
}

/// Write a setting (upsert).
pub async fn put_setting(
    pool: &SqlitePool,
    key: &str,
    value: &str,
    now_ms: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO setting (key, value, updated_at) VALUES (?1, ?2, ?3) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(key)
    .bind(value)
    .bind(now_ms)
    .execute(pool)
    .await
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn db_path(dir: &TempDir) -> std::path::PathBuf {
        dir.path().join("router.db")
    }

    #[tokio::test]
    async fn boot_creates_all_tables_and_the_view() {
        let dir = TempDir::new().unwrap();
        let pool = open_and_migrate(&db_path(&dir)).await.unwrap();

        let mut tables = tables(&pool).await.unwrap();
        tables.sort();
        assert_eq!(tables, EXPECTED_TABLES.to_vec(), "AC-3: 8 tables");

        assert_eq!(views(&pool).await.unwrap(), EXPECTED_VIEWS.to_vec());
        assert_eq!(applied_migrations(&pool).await.unwrap(), vec![1, 2]);

        close(pool, Duration::from_secs(5)).await;
    }

    #[tokio::test]
    async fn boot_twice_is_idempotent() {
        let dir = TempDir::new().unwrap();
        let path = db_path(&dir);

        {
            let pool = open_and_migrate(&path).await.unwrap();
            close(pool, Duration::from_secs(5)).await;
        }
        // Second boot on the same file, as AC-3 requires.
        let pool = open_and_migrate(&path).await.unwrap();
        assert_eq!(applied_migrations(&pool).await.unwrap(), vec![1, 2]);
        assert_eq!(tables(&pool).await.unwrap().len(), EXPECTED_TABLES.len());
        close(pool, Duration::from_secs(5)).await;
    }

    #[tokio::test]
    async fn pragmas_are_wal_normal_busy_timeout_and_fk_on() {
        let dir = TempDir::new().unwrap();
        let pool = open_and_migrate(&db_path(&dir)).await.unwrap();

        assert_eq!(journal_mode(&pool).await.unwrap().to_lowercase(), "wal");
        // synchronous=NORMAL (1) on every connection
        assert_eq!(pragma_i64(&pool, "synchronous").await.unwrap(), 1);
        assert_eq!(
            pragma_i64(&pool, "busy_timeout").await.unwrap() as u64,
            BUSY_TIMEOUT_MS
        );

        // foreign_keys is per connection: check more than one.
        let mut handles = Vec::new();
        for _ in 0..4 {
            let pool = pool.clone();
            handles.push(tokio::spawn(async move {
                pragma_i64(&pool, "foreign_keys").await.unwrap()
            }));
        }
        for handle in handles {
            assert_eq!(
                handle.await.unwrap(),
                1,
                "FK enforcement on every connection"
            );
        }

        close(pool, Duration::from_secs(5)).await;
    }

    #[tokio::test]
    async fn foreign_key_violation_is_rejected() {
        let dir = TempDir::new().unwrap();
        let pool = open_and_migrate(&db_path(&dir)).await.unwrap();

        let result = sqlx::query(
            "INSERT INTO model_alias (provider_id, alias, upstream_model, price_in_micro_per_mtok, \
             price_out_micro_per_mtok, created_at, updated_at) \
             VALUES (9999, 'x', 'y', 1, 1, 0, 0)",
        )
        .execute(&pool)
        .await;
        let err = result.expect_err("FK to provider must reject a dangling id");
        assert!(
            err.to_string().to_lowercase().contains("foreign key"),
            "{err}"
        );

        close(pool, Duration::from_secs(5)).await;
    }

    #[tokio::test]
    async fn creates_missing_parent_directory() {
        let dir = TempDir::new().unwrap();
        let nested = dir.path().join("a/b/c/router.db");
        let pool = open_and_migrate(&nested).await.unwrap();
        assert!(nested.exists());
        close(pool, Duration::from_secs(5)).await;
    }

    #[tokio::test]
    async fn multiple_connections_are_usable() {
        let dir = TempDir::new().unwrap();
        let pool = open_and_migrate(&db_path(&dir)).await.unwrap();

        let mut handles = Vec::new();
        for _ in 0..8 {
            let pool = pool.clone();
            handles.push(tokio::spawn(async move { ping(&pool).await }));
        }
        for handle in handles {
            handle.await.unwrap().unwrap();
        }
        close(pool, Duration::from_secs(5)).await;
    }

    #[tokio::test]
    async fn setting_upsert_roundtrips() {
        let dir = TempDir::new().unwrap();
        let pool = open_and_migrate(&db_path(&dir)).await.unwrap();

        assert_eq!(get_setting(&pool, "bootstrap_done").await.unwrap(), None);
        put_setting(&pool, "bootstrap_done", "1", 1_700_000_000_000)
            .await
            .unwrap();
        put_setting(&pool, "bootstrap_done", "0", 1_700_000_000_001)
            .await
            .unwrap();
        assert_eq!(
            get_setting(&pool, "bootstrap_done")
                .await
                .unwrap()
                .as_deref(),
            Some("0"),
            "ON CONFLICT must update, not fail"
        );

        close(pool, Duration::from_secs(5)).await;
    }

    #[tokio::test]
    async fn ping_fails_after_close() {
        let dir = TempDir::new().unwrap();
        let pool = open_and_migrate(&db_path(&dir)).await.unwrap();
        close(pool.clone(), Duration::from_secs(5)).await;
        assert!(
            ping(&pool).await.is_err(),
            "closed pool must not report ready"
        );
    }

    #[test]
    fn expected_table_list_is_sorted_for_stable_comparison() {
        let mut sorted = EXPECTED_TABLES.to_vec();
        sorted.sort();
        assert_eq!(sorted, EXPECTED_TABLES.to_vec());
    }
}
