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
/// Wall-clock budget of one `Pool::acquire()` in production (`§7.4`).
///
/// In `sqlx` 0.8 this is **not** only "how long to wait for a free connection":
/// `pool/inner.rs::acquire` wraps the whole loop — waiting for a permit *and*
/// establishing a new connection (`sqlite3_open` + `PRAGMA journal_mode = WAL`
/// + the `after_connect` pragmas) — in `rt::timeout(acquire_timeout)`, and maps
/// the elapsed case to `Error::PoolTimedOut` ("pool timed out while waiting for
/// an open connection"). Because it is the same order of magnitude as
/// [`BUSY_TIMEOUT_MS`], one lock-contended or IO-stalled connection attempt can
/// eat the entire budget and surface as a pool timeout that names neither the
/// statement nor the database.
pub const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);

/// The same budget for **test** pools (HYP-381).
///
/// A test run is not a router: 22 test binaries on a 4-core runner each convert
/// a fresh file to WAL, run the migration chain and `VACUUM INTO` a snapshot, so
/// a single connect can stall for seconds. With the production 5 s budget that
/// stall is reported as `pool timed out` — a red CI that looks like a product
/// regression and is not one. Production keeps [`ACQUIRE_TIMEOUT`]; only the
/// test seam below uses this value.
pub const TEST_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(30);

/// Pool sizing, so the production contract stays in one place and tests can opt
/// into a longer acquire budget without touching it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolTuning {
    pub max_connections: u32,
    pub min_connections: u32,
    pub acquire_timeout: Duration,
}

impl PoolTuning {
    /// What the container runs (`§7.4`): 8 connections, one warm, 5 s to acquire.
    pub const PROD: Self = Self {
        max_connections: MAX_CONNECTIONS,
        min_connections: MIN_CONNECTIONS,
        acquire_timeout: ACQUIRE_TIMEOUT,
    };

    /// Test-only: identical sizing, a budget that survives a stalled connect.
    pub const TEST: Self = Self {
        max_connections: MAX_CONNECTIONS,
        min_connections: MIN_CONNECTIONS,
        acquire_timeout: TEST_ACQUIRE_TIMEOUT,
    };
}

/// Tables the migrations must create (AC-3 + `0003_provider_keys.sql` +
/// `0006_provider_active_models.sql`).
pub const EXPECTED_TABLES: [&str; 11] = [
    "admin_session",
    "admin_user",
    "client_key",
    "model_alias",
    "model_alias_target",
    "provider",
    "provider_key",
    "provider_model",
    "quota_window",
    "setting",
    "usage_log",
];

/// Views `migrations/0001_init.sql` must create (AC-3).
pub const EXPECTED_VIEWS: [&str; 1] = ["v_usage_daily"];

/// Versions of the migrations embedded in this binary, ascending.
///
/// Tests assert against this instead of a literal `vec![1]`: adding a migration
/// (`0002_provider_auth_kind.sql`) must not require editing three assertions,
/// and the invariant worth testing is "boot applied exactly what is embedded",
/// not "there is one migration".
pub fn embedded_migration_versions() -> Vec<i64> {
    let mut versions: Vec<i64> = migrator().migrations.iter().map(|m| m.version).collect();
    versions.sort_unstable();
    versions
}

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

/// Open (and create, if absent) the SQLite database — the production contract.
pub async fn open(db_path: &Path) -> Result<SqlitePool, sqlx::Error> {
    open_with(db_path, PoolTuning::PROD).await
}

/// Open with explicit pool sizing.
///
/// The pragmas are deliberately **not** parameterised: `journal_mode=WAL`,
/// `synchronous=NORMAL`, `busy_timeout` and `foreign_keys=ON` are the same on
/// every pool, so a test pool differs from production in the acquire budget
/// only (HYP-381).
pub async fn open_with(db_path: &Path, tuning: PoolTuning) -> Result<SqlitePool, sqlx::Error> {
    let options = connect_options(db_path);

    let pool = SqlitePoolOptions::new()
        .max_connections(tuning.max_connections)
        .min_connections(tuning.min_connections)
        .acquire_timeout(tuning.acquire_timeout)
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
pub async fn migrate(pool: &SqlitePool) -> Result<(), sqlx::migrate::MigrateError> {
    migrator().run(pool).await
}

/// Migrations that rewrite data and therefore ship with a pre-migration
/// snapshot (`docs/routing.md §7.4`).
///
/// `0003_provider_keys.sql` moves every upstream key out of `provider` into
/// `provider_key` and blanks `provider.api_key_*`, so "just roll back the image"
/// is not enough any more: the old binary would read an empty ciphertext. The
/// snapshot taken here is the documented way back.
///
/// The fourth migration merges duplicate `provider` rows that point at the same
/// upstream and re-points every child row, so the same argument applies: it needs
/// a way back that does not depend on the binary.
///
/// The fifth migration (`0005`, HYP-412) rewrites the two facts every later stage
/// reads: it back-fills `provider.supports_llm` / `supports_decision` (including
/// turning a `verathos` row into decision-only) and defaults every existing alias
/// to `plane = 'llm'`. It also **widens** `ux_model_alias_live` from `(alias)` to
/// `(alias, plane)`, and widening is not reversible once aliases with the same
/// name on two planes exist — rebuilding the old index would fail on that data.
/// So the snapshot, not a down-migration, is the way back here too.
///
/// The sixth migration (`0006`, HYP-430) is deliberately **not** listed: it only
/// adds the `provider_model` table and its indexes — no existing row is rewritten
/// and no existing constraint is widened — so rolling back is "run the previous
/// binary" (the extra table is simply ignored) or `DROP TABLE provider_model`.
/// A snapshot would protect nothing that the old binary reads.
pub const SNAPSHOT_MIGRATIONS: [i64; 3] = [3, 4, 5];

/// Reconcile pass that finishes what a data-rewriting migration could not do
/// without the master key (`src/db/reconcile.rs`, HYP-406).
pub mod reconcile;

/// Directory holding pre-migration snapshots, relative to the database file
/// (`/data/backup/…` in the container, next to the WAL otherwise).
pub const BACKUP_DIR: &str = "backup";

/// How many snapshots to keep per migration (`§7.4`: giữ 2 bản gần nhất).
pub const SNAPSHOTS_KEPT: usize = 2;

/// `VACUUM INTO` a copy of `db_path` into `<db_dir>/backup/pre-migrate-<version>-<ts>.db`
/// and prune older copies of the same migration.
///
/// `VACUUM INTO` is the only online-consistent copy SQLite offers (a plain file
/// copy misses the WAL). It also **fails if the target exists**, which makes the
/// filename the idempotency key: the caller derives it from the boot timestamp,
/// so a second boot writes a second snapshot only when it really did apply a new
/// migration.
///
/// Returns the backups directory so the caller can log a path that does not
/// embed a secret (it is just the data directory).
pub async fn snapshot_before_migration(
    pool: &SqlitePool,
    db_path: &Path,
    version: i64,
    now_ms: i64,
) -> Result<std::path::PathBuf, sqlx::Error> {
    let dir = db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join(BACKUP_DIR);
    std::fs::create_dir_all(&dir)
        .map_err(|e| sqlx::Error::Io(std::io::Error::new(e.kind(), e.to_string())))?;

    let stamp = chrono::DateTime::from_timestamp_millis(now_ms)
        .map(|dt| dt.format("%Y%m%dT%H%M%S").to_string())
        .unwrap_or_else(|| now_ms.to_string());
    // sqlx cannot bind a `VACUUM INTO` target as a parameter (it resolves to
    // `non-text filename`), so the path is inlined — quote-escaped, and built
    // from our own data directory plus a timestamp, never from user input.
    let target = dir.join(format!("pre-migrate-{version:04}-{stamp}.db"));
    let escaped = target.display().to_string().replace('\'', "''");
    sqlx::query(&format!("VACUUM INTO '{escaped}'"))
        .execute(pool)
        .await?;

    prune_snapshots(&dir, version);
    Ok(dir)
}

/// Keep only the newest [`SNAPSHOTS_KEPT`] snapshots of `version`.
fn prune_snapshots(dir: &Path, version: i64) {
    let prefix = format!("pre-migrate-{version:04}-");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut ours: Vec<std::path::PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(|name| name.starts_with(&prefix) && name.ends_with(".db"))
                .unwrap_or(false)
        })
        .collect();
    // Filenames carry a sortable timestamp, so name order is age order.
    ours.sort();
    let excess = ours.len().saturating_sub(SNAPSHOTS_KEPT);
    for path in ours.into_iter().take(excess) {
        match std::fs::remove_file(&path) {
            Ok(()) => {
                tracing::info!(path = %path.display(), "pruned an old pre-migration snapshot")
            }
            Err(error) => tracing::warn!(path = %path.display(), %error, "cannot prune snapshot"),
        }
    }
}

/// Snapshots of `version` currently on disk, oldest first (tests + docs).
pub fn snapshots(dir: &Path, version: i64) -> Vec<std::path::PathBuf> {
    let prefix = format!("pre-migrate-{version:04}-");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut ours: Vec<std::path::PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(|name| name.starts_with(&prefix) && name.ends_with(".db"))
                .unwrap_or(false)
        })
        .collect();
    ours.sort();
    ours
}

/// Run the embedded migrations, taking a snapshot first when a destructive
/// migration is still pending (`§7.4`, T8 AC-5).
///
/// The pending check happens **before** migrating, so a normal boot on an
/// already-migrated database writes nothing; the snapshot filename carries the
/// boot timestamp, so two boots that both apply `0003` produce two files, not a
/// clobber.
pub async fn migrate_with_snapshot(
    pool: &SqlitePool,
    db_path: &Path,
) -> Result<Option<std::path::PathBuf>, sqlx::migrate::MigrateError> {
    // A fresh volume has nothing to lose: snapshotting an empty database only
    // leaves litter in `/data/backup`. "Migration chưa áp dụng" (AC-5) means a
    // database that is already running the previous schema.
    let has_history: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations'",
    )
    .fetch_one(pool)
    .await
    .map_err(sqlx::migrate::MigrateError::from)?;
    if has_history == 0 {
        migrate(pool).await?;
        return Ok(None);
    }

    let applied = applied_migrations(pool)
        .await
        .map_err(sqlx::migrate::MigrateError::from)?;
    if applied.is_empty() {
        migrate(pool).await?;
        return Ok(None);
    }

    let pending: Vec<i64> = SNAPSHOT_MIGRATIONS
        .into_iter()
        .filter(|version| !applied.contains(version))
        .collect();

    let mut last_dir = None;
    for version in pending {
        match snapshot_before_migration(pool, db_path, version, now_ms()).await {
            Ok(dir) => {
                tracing::info!(
                    version,
                    dir = %dir.display(),
                    "pre-migration snapshot written (docs/routing.md §7.4)"
                );
                last_dir = Some(dir);
            }
            // A snapshot that cannot be written must stop the boot: migrating
            // without a way back is the one outcome §7.4 forbids.
            Err(error) => {
                return Err(sqlx::migrate::MigrateError::Execute(sqlx::Error::Io(
                    std::io::Error::other(format!(
                        "cannot write the pre-migration snapshot for {version:04}: {error}"
                    )),
                )));
            }
        }
    }

    migrate(pool).await?;
    Ok(last_dir)
}

/// Current unix time in milliseconds (the snapshot filename stamp).
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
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

/// The embedded migrator (`migrations/`), for boot and for tests that need to
/// apply the real chain up to a given version.
pub fn migrator() -> sqlx::migrate::Migrator {
    sqlx::migrate!("./migrations")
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

/// Open a pool at `db_path` with the **test** acquire budget and migrate it.
///
/// Every caller of this helper is a test (`#[cfg(test)]` modules and `tests/`):
/// the binary boots through [`open`] from `src/state.rs`, never through here.
/// That is what lets the whole suite share the longer budget without a second
/// code path in production (HYP-381).
pub async fn open_and_migrate(db_path: &Path) -> anyhow::Result<SqlitePool> {
    if let Err(e) = ensure_parent_dir(db_path) {
        anyhow::bail!("cannot create directory for {}: {e}", db_path.display());
    }
    let pool = open_with(db_path, PoolTuning::TEST).await?;
    migrate_with_snapshot(&pool, db_path).await?;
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
        assert_eq!(tables, EXPECTED_TABLES.to_vec(), "AC-3: every table");

        assert_eq!(views(&pool).await.unwrap(), EXPECTED_VIEWS.to_vec());
        assert_eq!(
            applied_migrations(&pool).await.unwrap(),
            embedded_migration_versions()
        );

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
        assert_eq!(
            applied_migrations(&pool).await.unwrap(),
            embedded_migration_versions()
        );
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
