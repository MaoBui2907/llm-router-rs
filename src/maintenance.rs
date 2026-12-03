//! In-process maintenance: expired admin sessions and usage retention
//! (`docs/tasks.md §T6`; `docs/api.md §2` `/sessions`;
//! `docs/schema.md §8` `usage_retention_days`).
//!
//! Two jobs, one sweep, **no cron and no extra service** (`docs/spec.md §8.2`):
//!
//! * **Sessions** — every tick deletes `admin_session` rows whose `expires_at`
//!   passed. A revoked/expired session is already refused by the auth middleware
//!   on the next request; this job only stops the table from growing.
//! * **Usage retention** — at most once per UTC day (tracked in `setting` so a
//!   restart cannot make the purge run twice, and so the "daily" cadence survives
//!   restarts), deletes `usage_log` rows older than `usage_retention_days`.
//!   Deletion is batched ([`USAGE_PURGE_BATCH`] rows per statement) so a purge on
//!   a large table never holds the SQLite write lock for long and never builds one
//!   giant transaction.
//!
//! `usage_retention_days` is read **at the start of each sweep**, not cached at
//! boot: an operator changing it in `/settings` sees the new value on the next
//! sweep without a restart (AC-4).
//!
//! What retention does **not** do: it never touches `quota_window`. The invariant
//! "`used_micro_usd` = Σ `usage_log.cost_micro_usd` of the period" holds for every
//! period whose rows still exist; purging a period's rows leaves its already
//! settled total in place, which is what the operator saw when the period was
//! live. Documented in `docs/schema.md §8`.

use std::time::Duration;

use sqlx::SqlitePool;

use crate::db;
use crate::settings;
use crate::state::AppState;

/// How often the session sweep runs. Sessions live for `ROUTER_SESSION_TTL`
/// (hours); a 15-minute sweep keeps the table small without a timer per session.
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(15 * 60);

/// Rows deleted per statement by the retention purge (`docs/tasks.md §T6`).
pub const USAGE_PURGE_BATCH: usize = 5_000;

/// `setting` key recording the last UTC day the retention purge ran.
pub const LAST_RETENTION_DAY_KEY: &str = "usage_retention_last_day";

/// What one sweep did — returned so tests and the log line agree.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweepStats {
    pub expired_sessions: u64,
    pub purged_usage_rows: u64,
    pub retention_days: i64,
    pub retention_ran: bool,
}

/// One sweep using the state's clock.
pub async fn sweep(state: &AppState) -> anyhow::Result<SweepStats> {
    sweep_at(&state.pool, state.now()).await
}

/// One sweep at an explicit instant (the tests drive this without waiting).
pub async fn sweep_at(pool: &SqlitePool, now_ms: i64) -> anyhow::Result<SweepStats> {
    let mut stats = SweepStats {
        expired_sessions: purge_expired_sessions(pool, now_ms)
            .await
            .map_err(|e| anyhow::anyhow!("cannot delete expired admin sessions: {e}"))?,
        ..SweepStats::default()
    };

    // Read per sweep: a `/settings` change applies to the next run (AC-4).
    let retention_days = settings::usage_retention_days(pool).await;
    stats.retention_days = retention_days;

    let today = utc_day(now_ms);
    let last = db::get_setting(pool, LAST_RETENTION_DAY_KEY)
        .await
        .map_err(|e| anyhow::anyhow!("cannot read {LAST_RETENTION_DAY_KEY}: {e}"))?;
    if last.as_deref() == Some(today.as_str()) {
        return Ok(stats);
    }

    let cutoff_ms = now_ms.saturating_sub(retention_days.saturating_mul(86_400_000));
    stats.purged_usage_rows = purge_usage_before(pool, cutoff_ms)
        .await
        .map_err(|e| anyhow::anyhow!("cannot purge usage_log: {e}"))?;
    stats.retention_ran = true;

    db::put_setting(pool, LAST_RETENTION_DAY_KEY, &today, now_ms)
        .await
        .map_err(|e| anyhow::anyhow!("cannot record {LAST_RETENTION_DAY_KEY}: {e}"))?;

    Ok(stats)
}

/// Delete every admin session whose `expires_at` has passed.
pub async fn purge_expired_sessions(pool: &SqlitePool, now_ms: i64) -> Result<u64, sqlx::Error> {
    let result = sqlx::query("DELETE FROM admin_session WHERE expires_at <= ?1")
        .bind(now_ms)
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}

/// Delete `usage_log` rows older than `cutoff_ms`, [`USAGE_PURGE_BATCH`] at a time.
///
/// Returns the total number of rows deleted. Each statement is its own implicit
/// transaction, so a concurrent writer is blocked for one batch, never for the
/// whole purge.
pub async fn purge_usage_before(pool: &SqlitePool, cutoff_ms: i64) -> Result<u64, sqlx::Error> {
    let mut deleted = 0_u64;
    loop {
        let result = sqlx::query(
            "DELETE FROM usage_log WHERE id IN \
                (SELECT id FROM usage_log WHERE ts < ?1 ORDER BY id LIMIT ?2)",
        )
        .bind(cutoff_ms)
        .bind(USAGE_PURGE_BATCH as i64)
        .execute(pool)
        .await?;

        deleted = deleted.saturating_add(result.rows_affected());
        if (result.rows_affected() as usize) < USAGE_PURGE_BATCH {
            return Ok(deleted);
        }
    }
}

/// `YYYY-MM-DD` in UTC for `now_ms`, the retention "once a day" marker.
pub fn utc_day(now_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(now_ms)
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "1970-01-01".to_string())
}

/// Start the sweep loop. Returns the handle so `main` can stop it on shutdown.
pub fn spawn(state: AppState) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(SWEEP_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            match sweep(&state).await {
                Ok(stats) => {
                    if stats.expired_sessions > 0 || stats.retention_ran {
                        tracing::info!(
                            expired_sessions = stats.expired_sessions,
                            purged_usage_rows = stats.purged_usage_rows,
                            retention_days = stats.retention_days,
                            "maintenance sweep"
                        );
                    }
                }
                Err(error) => tracing::warn!(error = %error, "maintenance sweep failed"),
            }
            ticker.tick().await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    async fn pool(dir: &TempDir) -> SqlitePool {
        db::open_and_migrate(&dir.path().join("router.db"))
            .await
            .expect("boots")
    }

    async fn insert_usage(pool: &SqlitePool, ts: i64, request_id: &str) {
        sqlx::query(
            "INSERT INTO usage_log (request_id, ts, outcome, stream, cost_micro_usd, \
             usage_source, created_at) VALUES (?1, ?2, 'ok', 0, 0, 'missing', ?2)",
        )
        .bind(request_id)
        .bind(ts)
        .execute(pool)
        .await
        .expect("usage row inserts");
    }

    const DAY_MS: i64 = 86_400_000;

    #[tokio::test]
    async fn purge_usage_deletes_in_batches_and_keeps_recent_rows() {
        let dir = TempDir::new().unwrap();
        let pool = pool(&dir).await;
        let now = 1_788_000_000_000_i64;
        let old = now - 200 * DAY_MS;

        for index in 0..(USAGE_PURGE_BATCH + 7) {
            insert_usage(&pool, old, &format!("old-{index}")).await;
        }
        insert_usage(&pool, now, "recent").await;

        let deleted = purge_usage_before(&pool, now - 90 * DAY_MS)
            .await
            .expect("purge runs");
        assert_eq!(deleted as usize, USAGE_PURGE_BATCH + 7);

        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM usage_log")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(left, 1, "the recent row survives");
    }

    #[tokio::test]
    async fn sweep_runs_retention_once_per_utc_day() {
        let dir = TempDir::new().unwrap();
        let pool = pool(&dir).await;
        let now = 1_788_000_000_000_i64;
        insert_usage(&pool, now - 200 * DAY_MS, "old").await;

        let first = sweep_at(&pool, now).await.expect("sweep runs");
        assert!(first.retention_ran);
        assert_eq!(first.purged_usage_rows, 1);
        assert_eq!(first.retention_days, settings::DEFAULT_USAGE_RETENTION_DAYS);

        insert_usage(&pool, now - 201 * DAY_MS, "old-2").await;
        let second = sweep_at(&pool, now + 60_000).await.expect("sweep runs");
        assert!(
            !second.retention_ran,
            "same UTC day: the daily purge is done"
        );
        assert_eq!(second.purged_usage_rows, 0);

        let next_day = sweep_at(&pool, now + DAY_MS).await.expect("sweep runs");
        assert!(next_day.retention_ran, "a new UTC day purges again");
        assert_eq!(next_day.purged_usage_rows, 1);
    }

    #[tokio::test]
    async fn sweep_reads_the_retention_setting_each_run() {
        let dir = TempDir::new().unwrap();
        let pool = pool(&dir).await;
        let now = 1_788_000_000_000_i64;

        db::put_setting(&pool, settings::KEY_USAGE_RETENTION_DAYS, "1", now)
            .await
            .unwrap();
        insert_usage(&pool, now - 2 * DAY_MS, "two-days-old").await;

        let stats = sweep_at(&pool, now).await.expect("sweep runs");
        assert_eq!(
            stats.retention_days, 1,
            "read from the setting, not a default"
        );
        assert_eq!(stats.purged_usage_rows, 1);
    }

    #[tokio::test]
    async fn expired_sessions_are_deleted_and_live_ones_kept() {
        let dir = TempDir::new().unwrap();
        let pool = pool(&dir).await;
        let now = 1_788_000_000_000_i64;

        for (hash, expires_at) in [("expired", now - 1), ("live", now + DAY_MS)] {
            sqlx::query(
                "INSERT INTO admin_user (email, password_hash, role, failed_login_count, \
                 created_at, updated_at) VALUES ('a@b.test', 'x', 'owner', 0, 0, 0) \
                 ON CONFLICT DO NOTHING",
            )
            .execute(&pool)
            .await
            .unwrap();
            let user_id: i64 = sqlx::query_scalar("SELECT id FROM admin_user LIMIT 1")
                .fetch_one(&pool)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO admin_session (token_hash, admin_user_id, csrf_token, created_at, \
                 last_seen_at, expires_at) VALUES (?1, ?2, 'c', 0, 0, ?3)",
            )
            .bind(hash)
            .bind(user_id)
            .bind(expires_at)
            .execute(&pool)
            .await
            .unwrap();
        }

        let deleted = purge_expired_sessions(&pool, now)
            .await
            .expect("purge runs");
        assert_eq!(deleted, 1);
        let left: Vec<String> = sqlx::query_scalar("SELECT token_hash FROM admin_session")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(left, vec!["live".to_string()]);
    }

    #[test]
    fn utc_day_is_a_stable_marker() {
        assert_eq!(utc_day(0), "1970-01-01");
        // 2026-05-01T00:00:00Z
        assert_eq!(utc_day(1_777_593_600_000), "2026-05-01");
    }
}
