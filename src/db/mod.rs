//! SQLite pool construction and migrations (`docs/spec.md §7.1`, `§7.4`).
//!
//! The pool is the single source of the runtime contract:
//!
//! * `journal_mode=WAL`, `synchronous=NORMAL`, `busy_timeout=5000`,
//!   `foreign_keys=ON` — the last one is **per connection**, so it must be
//!   applied in `after_connect`; setting it once on a pooled handle silently
//!   stops enforcing FKs on every other connection.
//! * `max_connections=64` with `min_connections=1`: SQLite allows exactly one
//!   writer, so write traffic is serialised by `busy_timeout` and the batched
//!   usage writer (T4) uses a single connection. `sqlx` has no per-connection
//!   read/write split, so the split is enforced at the call-site level: reader
//!   queries only, and one writer task.
//!
//!   HYP-483 raised the ceiling from 8 to 64 after the local-mock concurrency
//!   bench showed `db_acquire_us` waiting on pool slots from c=64 upwards while
//!   `tx_busy_retries` stayed 0. Under WAL, readers proceed while writers queue
//!   on the single write lock, so a wider pool removes the slot queue without
//!   changing write serialisation. SQLite keeps its default page cache
//!   (`cache_size=-2000`, ~2 MiB/connection), which bounds the 64-slot case;
//!   `temp_store=MEMORY`, `mmap_size` and 9Router's `cache_size=-64000` were
//!   measured and not adopted (`docs/bench.md` §HYP-483).
//! * Migrations run at boot from the embedded `migrations/` directory
//!   (`sqlx::migrate!`), forward-only, and are idempotent — a second boot on the
//!   same file is a no-op (AC-3).

use std::path::Path;
use std::time::Duration;

use sqlx::pool::PoolConnection;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{ConnectOptions, Sqlite, SqlitePool};

/// Busy timeout, milliseconds (`§7.4`).
pub const BUSY_TIMEOUT_MS: u64 = 5_000;
/// Pool ceiling (`§7.4`, widened by HYP-483 from 8 after pool-acquire wait
/// dominated at c=64/128 in the local-mock bench — `docs/bench.md` §HYP-483).
pub const MAX_CONNECTIONS: u32 = 64;
/// Keep one connection warm so the first proxy request does not pay a connect.
pub const MIN_CONNECTIONS: u32 = 1;

/// Production acquire budget (`§7.4`): 5 s.
///
/// `acquire_timeout` is **not** "how long I wait for a free slot" — in
/// `sqlx-core 0.8.2` it is a wall-clock cap on the whole acquire
/// (`pool/options.rs::connect_with` builds `deadline = now + acquire_timeout`
/// and hands it to `try_min_connections` *and* to the validating `acquire()`;
/// `pool/inner.rs::connect` wraps every `connect_options.connect()` in
/// `rt::timeout(deadline_as_timeout(deadline), …)` and maps the expiry to
/// `Error::PoolTimedOut`). Connection *establishment* is inside that budget:
/// `sqlite3_open_v2` + the whole `PRAGMA …` string (`journal_mode=WAL` needs the
/// file lock and waits up to `BUSY_TIMEOUT_MS`) + `after_connect`.
pub const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);

/// Acquire budget for pools built by **tests** (HYP-381).
///
/// A loaded runner (22 test binaries, cold page cache, another build still
/// linking) can push a single connection establishment past 5 s, and the
/// resulting `pool timed out while waiting for an open connection` reads like a
/// product regression when it is only the test machine being slow. Tests get a
/// budget that is generous enough to absorb that; **production is untouched**
/// (`db::open` still uses [`ACQUIRE_TIMEOUT`]).
pub const TEST_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(30);

/// Which acquire budget a pool is built with. Everything else — pragmas,
/// `max_connections`, `min_connections`, `idle_timeout`, `after_connect` — is
/// identical for both variants, so a test pool is the production pool with a
/// longer clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoolTuning {
    /// The production contract (`§7.4`).
    Prod,
    /// Test-only acquire budget (HYP-381).
    Test,
}

impl PoolTuning {
    /// Wall-clock cap of one acquire, connect phase included.
    pub const fn acquire_timeout(self) -> Duration {
        match self {
            Self::Prod => ACQUIRE_TIMEOUT,
            Self::Test => TEST_ACQUIRE_TIMEOUT,
        }
    }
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

/// Open (and create, if absent) the SQLite database — the **production** pool.
///
/// This is the only builder `main` reaches (`AppState::bootstrap` →
/// `db::open`), and its contract is frozen: `MAX_CONNECTIONS`,
/// `MIN_CONNECTIONS`, [`ACQUIRE_TIMEOUT`], `idle_timeout`, the pragmas in
/// [`connect_options`] and the `after_connect` pragmas below.
pub async fn open(db_path: &Path) -> Result<SqlitePool, sqlx::Error> {
    open_with(db_path, PoolTuning::Prod).await
}

/// [`open`] with an explicit acquire budget. Only the timeout differs.
pub async fn open_with(db_path: &Path, tuning: PoolTuning) -> Result<SqlitePool, sqlx::Error> {
    let options = connect_options(db_path);

    let pool = SqlitePoolOptions::new()
        .max_connections(MAX_CONNECTIONS)
        .min_connections(MIN_CONNECTIONS)
        .acquire_timeout(tuning.acquire_timeout())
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
/// copy misses the WAL). It also **fails if the target exists**, so when a
/// snapshot of the same second is already on disk (a restore followed by an
/// immediate boot) we add a `_NN` suffix that sorts after the base name — name
/// order stays age order for pruning.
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
    let base = format!("pre-migrate-{version:04}-{stamp}");
    let mut target = dir.join(format!("{base}.db"));
    // `_` (0x5F) sorts after `.` (0x2E), so `…{stamp}_01.db` sorts after
    // `…{stamp}.db` and prune's name-order age check still holds.
    let mut seq = 1u32;
    while target.exists() {
        target = dir.join(format!("{base}_{seq:02}.db"));
        seq += 1;
    }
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

/// Attempts for one write transaction that keeps losing the lock race (HYP-473).
///
/// Each attempt can wait up to [`BUSY_TIMEOUT_MS`] inside SQLite, so the budget is
/// a handful of 5 s windows, not a busy loop.
pub const TX_ATTEMPTS: u32 = 4;

/// `SQLITE_BUSY` / `SQLITE_LOCKED` and their extended codes: another writer held
/// the lock, so the transaction must be re-run. A unique violation is not busy.
///
/// sqlx exposes the *extended* result code (`517` = `SQLITE_BUSY_SNAPSHOT`), so
/// compare the low byte with the primary codes 5 and 6 (HYP-382).
pub fn is_busy(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|db| db.code())
        .and_then(|code| code.parse::<u32>().ok())
        .is_some_and(|code| matches!(code & 0xff, 5 | 6))
}

/// Taking the write lock is the only thing on the request path that waits for
/// another writer, and a saturated pool looks the same to the caller.
fn is_contended(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::PoolTimedOut) || is_busy(error)
}

/// Backoff before attempt `attempt + 1`: 50, 100, 200 ms.
fn backoff(attempt: u32) -> Duration {
    Duration::from_millis(50u64 << (attempt - 1).min(4))
}

/// Take the write lock on a pooled connection (`BEGIN IMMEDIATE`, never deferred:
/// `admin/models.rs:632` explains why), retrying while SQLite reports the database
/// busy.
///
/// Two separate failures are handled here, both measured on SQLite 3.4x through
/// `sqlx` 0.8.2 (`HYP-473`):
///
/// * **The lock is held past [`BUSY_TIMEOUT_MS`].** A single `BEGIN IMMEDIATE` then
///   gives up at 5 s, which used to reach the client as a 500 at the 5 s mark. It
///   is now retried up to [`TX_ATTEMPTS`] busy windows with a short backoff.
/// * **A failed `BEGIN IMMEDIATE` can leave the connection inside a transaction.**
///   A later `BEGIN` on that connection answers `cannot start a transaction within
///   a transaction` even after the lock is free — the poisoned-pool symptom from the
///   incident. [`abort`] cleans or discards such a connection
///   before it goes back to the pool.
pub async fn begin_immediate(pool: &SqlitePool) -> Result<Tx, sqlx::Error> {
    // HYP-485: total wall time of the whole retry loop, emitted on the request
    // log. Outside a request scope this is a no-op (see `crate::timing`).
    crate::timing::timed(
        crate::timing::Wait::TxBeginImmediate,
        begin_immediate_inner(pool),
    )
    .await
}

async fn begin_immediate_inner(pool: &SqlitePool) -> Result<Tx, sqlx::Error> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        let acquired = {
            let started = std::time::Instant::now();
            let result = pool.acquire().await;
            crate::timing::add(crate::timing::Wait::DbAcquire, started.elapsed());
            result
        };
        let mut conn = match acquired {
            Ok(conn) => conn,
            Err(error) => {
                if attempt < TX_ATTEMPTS && is_contended(&error) {
                    tracing::debug!(attempt, error = %error, "write transaction: no connection yet");
                    crate::timing::inc_retry();
                    tokio::time::sleep(backoff(attempt)).await;
                    continue;
                }
                return Err(error);
            }
        };
        match sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await {
            Ok(_) => return Ok(Tx { conn: Some(conn) }),
            Err(error) => {
                let retry = attempt < TX_ATTEMPTS && is_contended(&error);
                tracing::debug!(
                    attempt,
                    error = %error,
                    retry,
                    "write transaction: BEGIN IMMEDIATE failed"
                );
                abort(&mut conn).await;
                if !retry {
                    return Err(error);
                }
                crate::timing::inc_retry();
                tokio::time::sleep(backoff(attempt)).await;
            }
        }
    }
}

/// Guard over a pooled connection inside a `BEGIN IMMEDIATE` transaction
/// (`HYP-475`).
///
/// The transaction is owned by this value, not by every handler's error arm: a
/// handler cancelled mid-transaction (client disconnect, timeout, dropped
/// future) drops the guard, and [`Drop`] closes the connection so SQLite rolls
/// the transaction back and the connection never returns to the pool still
/// inside one. Explicit completion goes through [`Tx::commit`] or
/// [`Tx::rollback`].
pub struct Tx {
    conn: Option<PoolConnection<Sqlite>>,
}

impl Tx {
    /// `COMMIT` the transaction. A rejected `COMMIT` leaves the transaction
    /// open, so it is rolled back before the error is returned.
    pub async fn commit(mut self) -> Result<(), sqlx::Error> {
        let mut conn = self.conn.take().expect("transaction guard is still active");
        match sqlx::query("COMMIT").execute(&mut *conn).await {
            Ok(_) => Ok(()),
            Err(error) => {
                abort(&mut conn).await;
                Err(error)
            }
        }
    }

    /// Roll back explicitly so the connection can return to the pool.
    pub async fn rollback(&mut self) {
        if let Some(mut conn) = self.conn.take() {
            abort(&mut conn).await;
        }
    }
}

impl std::ops::Deref for Tx {
    type Target = sqlx::SqliteConnection;

    fn deref(&self) -> &Self::Target {
        self.conn
            .as_ref()
            .expect("transaction guard is still active")
    }
}

impl std::ops::DerefMut for Tx {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.conn
            .as_mut()
            .expect("transaction guard is still active")
    }
}

impl Drop for Tx {
    fn drop(&mut self) {
        if let Some(mut conn) = self.conn.take() {
            // `Drop` cannot await a ROLLBACK. Closing the connection makes
            // SQLite roll back the open transaction, and `close_on_drop` keeps
            // the connection out of the pool — the same fallback `abort` uses.
            conn.close_on_drop();
        }
    }
}

/// Close out whatever transaction `conn` is in, so the connection goes back to the
/// pool **outside** one. This is the `ROLLBACK` every error path after
/// [`begin_immediate`] must use: a bare `let _ = ROLLBACK` that fails leaves the
/// write lock on the pooled connection, which is the `HYP-473` outage.
///
/// Measured on `sqlx` 0.8.2: after a `BEGIN IMMEDIATE` that gave up on a busy
/// database the connection can still report a transaction, and every later `BEGIN`
/// on it answers `cannot start a transaction within a transaction` — the poisoned
/// pool behind the incident. `ROLLBACK` clears that state; when there is nothing to
/// clear SQLite says `no transaction is active`, which is the normal case. Any
/// other failure means the connection cannot be trusted, so it is closed.
pub async fn abort(conn: &mut PoolConnection<Sqlite>) {
    match sqlx::query("ROLLBACK").execute(&mut **conn).await {
        Ok(_) => tracing::debug!("write transaction rolled back"),
        Err(error) if error.to_string().contains("no transaction is active") => {}
        Err(error) => {
            tracing::warn!(error = %error, "cannot roll back the write transaction — closing the connection");
            conn.close_on_drop();
        }
    }
}

/// `COMMIT` the transaction on `conn`, taking the connection back either way.
///
/// A rejected `COMMIT` leaves the transaction open, so it is rolled back before
/// the error is returned; if even the rollback fails the connection is closed,
/// because a pooled connection that still holds a write lock is exactly the
/// `cannot start a transaction within a transaction` of `HYP-473`.
pub async fn commit(conn: Tx) -> Result<(), sqlx::Error> {
    conn.commit().await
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

/// Open a pool at `db_path` and migrate it. Convenience for **tests**.
///
/// Production does not come through here — `main` boots through
/// `AppState::bootstrap`, which calls [`open`] and keeps the 5 s contract — so
/// this helper carries [`PoolTuning::Test`] (HYP-381): the flake was
/// `pool timed out` raised from *inside* `db::tests` and the integration tests,
/// all of which open their pool through this function. If a production path
/// ever starts calling it, it must switch to [`open_and_migrate_with`] with
/// [`PoolTuning::Prod`] instead of silently inheriting the test budget.
pub async fn open_and_migrate(db_path: &Path) -> anyhow::Result<SqlitePool> {
    open_and_migrate_with(db_path, PoolTuning::Test).await
}

/// [`open_and_migrate`] with an explicit acquire budget.
pub async fn open_and_migrate_with(
    db_path: &Path,
    tuning: PoolTuning,
) -> anyhow::Result<SqlitePool> {
    if let Err(e) = ensure_parent_dir(db_path) {
        anyhow::bail!("cannot create directory for {}: {e}", db_path.display());
    }
    let pool = open_with(db_path, tuning).await?;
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
    async fn is_busy_matches_extended_busy_snapshot_code() {
        let dir = TempDir::new().unwrap();
        let pool = open_and_migrate(&db_path(&dir)).await.unwrap();
        let mut reader = pool.acquire().await.unwrap();
        let mut writer = pool.acquire().await.unwrap();

        sqlx::query("BEGIN DEFERRED")
            .execute(&mut *reader)
            .await
            .unwrap();
        let _: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM setting")
            .fetch_one(&mut *reader)
            .await
            .unwrap();
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *writer)
            .await
            .unwrap();
        sqlx::query("INSERT INTO setting (key, value, updated_at) VALUES ('k', 'v', 0)")
            .execute(&mut *writer)
            .await
            .unwrap();
        sqlx::query("COMMIT").execute(&mut *writer).await.unwrap();

        let error =
            sqlx::query("INSERT INTO setting (key, value, updated_at) VALUES ('k2', 'v', 0)")
                .execute(&mut *reader)
                .await
                .expect_err(
                    "a deferred reader writing after another commit is a snapshot conflict",
                );
        assert_eq!(
            error
                .as_database_error()
                .and_then(|db| db.code())
                .as_deref(),
            Some("517"),
            "SQLite returns SQLITE_BUSY_SNAPSHOT"
        );
        assert!(is_busy(&error), "517 must be retried as busy");

        sqlx::query("ROLLBACK").execute(&mut *reader).await.unwrap();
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

    // --- HYP-381: the acquire budget is the only thing the test tuning moves ---

    #[test]
    fn production_acquire_budget_is_still_five_seconds() {
        assert_eq!(ACQUIRE_TIMEOUT, Duration::from_secs(5));
        assert_eq!(PoolTuning::Prod.acquire_timeout(), ACQUIRE_TIMEOUT);
        // HYP-483: the ceiling was widened from 8; the rest of the contract
        // (5 s acquire, 1 s floor, 5 s busy timeout) is unchanged.
        assert_eq!(MAX_CONNECTIONS, 64);
        assert_eq!(MIN_CONNECTIONS, 1);
        assert_eq!(BUSY_TIMEOUT_MS, 5_000);
    }

    #[test]
    fn test_tuning_only_widens_the_acquire_budget() {
        assert_eq!(PoolTuning::Test.acquire_timeout(), Duration::from_secs(30));
        assert!(
            PoolTuning::Test.acquire_timeout() > PoolTuning::Prod.acquire_timeout(),
            "the test budget must absorb a slow runner, not shrink the contract"
        );
    }

    /// The production pool is byte-for-byte the pool it was before HYP-381:
    /// same ceiling, same floor, same 5 s acquire budget, same pragmas.
    #[tokio::test]
    async fn both_tunings_build_the_same_pool_shape() {
        for tuning in [PoolTuning::Prod, PoolTuning::Test] {
            let dir = TempDir::new().unwrap();
            let pool = open_with(&db_path(&dir), tuning).await.unwrap();

            assert_eq!(pool.options().get_max_connections(), MAX_CONNECTIONS);
            assert_eq!(pool.options().get_min_connections(), MIN_CONNECTIONS);
            assert_eq!(
                pool.options().get_acquire_timeout(),
                tuning.acquire_timeout(),
                "{tuning:?}: only the acquire budget may differ"
            );

            assert_eq!(journal_mode(&pool).await.unwrap().to_lowercase(), "wal");
            assert_eq!(pragma_i64(&pool, "synchronous").await.unwrap(), 1);
            assert_eq!(
                pragma_i64(&pool, "busy_timeout").await.unwrap() as u64,
                BUSY_TIMEOUT_MS
            );
            assert_eq!(pragma_i64(&pool, "foreign_keys").await.unwrap(), 1);

            close(pool, Duration::from_secs(5)).await;
        }
    }

    /// `db::open` — the only builder production reaches — must keep the
    /// production budget even though `open_and_migrate` carries the test one.
    #[tokio::test]
    async fn open_keeps_the_production_budget() {
        let dir = TempDir::new().unwrap();
        let pool = open(&db_path(&dir)).await.unwrap();
        assert_eq!(pool.options().get_acquire_timeout(), ACQUIRE_TIMEOUT);
        close(pool, Duration::from_secs(5)).await;
    }
}
