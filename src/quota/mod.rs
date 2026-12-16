//! Quota windows — the billing period, lazy window creation, synchronous
//! admission and the writer-batched settle (`docs/schema.md §6`, `§7.3`, `§7.4`).
//!
//! Three rules shape this module:
//!
//! 1. **One row per (key, period kind, period start).** `day` and `month` both
//!    exist for the same key, so on the 1st of a month the two windows share a
//!    `period_start` and only `period_kind` tells them apart — hence the period
//!    kind is part of the identity, not a column alongside it.
//! 2. **No cron.** A window is created by the first request of its period with
//!    `INSERT … ON CONFLICT DO NOTHING`.
//! 3. **Admission is synchronous and atomic.** Before the upstream call the
//!    request reserves `est_cost` in `pending_micro_usd` inside `BEGIN IMMEDIATE`;
//!    the reservation is what stops twenty concurrent requests from all fitting
//!    into one remaining slot.

use sqlx::{SqliteConnection, SqlitePool};

use crate::client_key::KeyRow;
use crate::cost;

/// Billing period of a client key (`client_key.quota_period`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Period {
    Day,
    /// Default per `docs/schema.md §5`.
    #[default]
    Month,
}

impl Period {
    pub fn parse(value: &str) -> Option<Period> {
        match value {
            "day" => Some(Period::Day),
            "month" => Some(Period::Month),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Period::Day => "day",
            Period::Month => "month",
        }
    }

    /// Label shown in the admin UI.
    pub fn label(self) -> &'static str {
        match self {
            Period::Day => "Ngày",
            Period::Month => "Tháng",
        }
    }

    /// `[start, end)` of the period containing `now_ms`, both unix ms UTC.
    ///
    /// `day` starts at 00:00 UTC — never local midnight: the whole system stores
    /// UTC and a DST-dependent billing boundary would be a bug.
    pub fn bounds(self, now_ms: i64) -> (i64, i64) {
        use chrono::{Datelike, TimeZone, Timelike, Utc};
        let now = Utc
            .timestamp_millis_opt(now_ms)
            .single()
            .unwrap_or_else(|| Utc.timestamp_millis_opt(0).unwrap());
        let (year, month, day) = (now.year(), now.month(), now.day());
        let start = Utc
            .with_ymd_and_hms(year, month, day, 0, 0, 0)
            .single()
            .expect("midnight is a valid UTC instant");
        match self {
            Period::Day => (
                start.timestamp_millis(),
                start.timestamp_millis() + 86_400_000,
            ),
            Period::Month => {
                let start = start
                    .with_day(1)
                    .expect("day 1 exists")
                    .with_hour(0)
                    .unwrap();
                let (next_year, next_month) = if month == 12 {
                    (year + 1, 1)
                } else {
                    (year, month + 1)
                };
                let end = Utc
                    .with_ymd_and_hms(next_year, next_month, 1, 0, 0, 0)
                    .single()
                    .expect("first of month is a valid UTC instant");
                (start.timestamp_millis(), end.timestamp_millis())
            }
        }
    }
}

/// A `quota_window` row plus what the proxy needs to answer with headers.
#[derive(Debug, Clone, Copy)]
pub struct WindowView {
    pub period_start: i64,
    pub period_end: i64,
    pub used_micro_usd: i64,
    pub pending_micro_usd: i64,
    pub used_tokens: i64,
    pub used_requests: i64,
}

impl WindowView {
    pub const EMPTY: WindowView = WindowView {
        period_start: 0,
        period_end: 0,
        used_micro_usd: 0,
        pending_micro_usd: 0,
        used_tokens: 0,
        used_requests: 0,
    };

    /// `x-quota-warning` — `used/limit >= warn_ratio_pct` (`docs/api.md §4`).
    pub fn is_warning(self, limit: Option<i64>, warn_ratio_pct: i64) -> bool {
        match limit {
            None => false,
            Some(limit) if limit <= 0 => true,
            Some(limit) => {
                i128::from(self.used_micro_usd) * 100
                    >= i128::from(limit) * i128::from(warn_ratio_pct)
            }
        }
    }
}

/// A granted reservation, redeemed by exactly one [`settle`] or [`release`].
#[derive(Debug, Clone, Copy)]
pub struct Reservation {
    pub client_key_id: i64,
    pub period: Period,
    pub period_start: i64,
    pub period_end: i64,
    /// Micro-USD held in `pending_micro_usd` while the request is in flight.
    pub est_micro_usd: i64,
    /// Limit read at admission time (`None` = unlimited), for the headers.
    pub limit_micro_usd: Option<i64>,
    /// Window state *before* this request, for the response headers.
    pub before: WindowView,
}

/// Why admission was refused.
#[derive(Debug)]
pub enum Denied {
    /// `used >= limit`: the key is out of budget for the current period.
    QuotaExceeded { limit: i64, used: i64 },
    /// SQLite said no (busy, closed, corrupt).
    Database(sqlx::Error),
}

impl From<sqlx::Error> for Denied {
    fn from(error: sqlx::Error) -> Self {
        Denied::Database(error)
    }
}

/// Estimated cost of one request (`docs/schema.md §7.4`).
///
/// `max_tokens × price_out` when the client declared a bound, the whole remaining
/// budget otherwise — the conservative choice: an unbounded request could consume
/// everything that is left, so it must not run twice in parallel.
fn estimate(
    limit: i64,
    used: i64,
    pending: i64,
    max_tokens: Option<i64>,
    price_out_micro_per_mtok: Option<i64>,
) -> Option<i64> {
    let remaining = limit.saturating_sub(used).saturating_sub(pending);
    match (max_tokens, price_out_micro_per_mtok) {
        (Some(max_tokens), Some(price)) if max_tokens > 0 && price >= 0 => {
            Some(cost::ceil_micro(max_tokens, price))
        }
        _ => Some(remaining),
    }
}

/// Ensure the window of `key`'s current period exists and reserve `est_cost`.
///
/// The write lock is taken up front and the transaction is retried while the lock
/// is held elsewhere (`db::begin_immediate`), and the connection is closed rather
/// than pooled if the transaction cannot be closed — the HYP-473 leak.
pub async fn reserve(
    pool: &SqlitePool,
    key: &KeyRow,
    max_tokens: Option<i64>,
    price_out_micro_per_mtok: Option<i64>,
    now_ms: i64,
) -> Result<Reservation, Denied> {
    // HYP-485: wall time of the whole admission (its `BEGIN IMMEDIATE`, the
    // statements and the commit), emitted on the request log.
    crate::timing::timed(
        crate::timing::Wait::QuotaReserve,
        reserve_inner(pool, key, max_tokens, price_out_micro_per_mtok, now_ms),
    )
    .await
}

async fn reserve_inner(
    pool: &SqlitePool,
    key: &KeyRow,
    max_tokens: Option<i64>,
    price_out_micro_per_mtok: Option<i64>,
    now_ms: i64,
) -> Result<Reservation, Denied> {
    let period = key.quota_period;
    let (period_start, period_end) = period.bounds(now_ms);

    let mut conn = crate::db::begin_immediate(pool).await?;

    let outcome = reserve_in(
        &mut conn,
        key,
        period,
        period_start,
        period_end,
        max_tokens,
        price_out_micro_per_mtok,
        now_ms,
    )
    .await;
    match outcome {
        Ok(state) => {
            crate::db::commit(conn).await?;
            Ok(state)
        }
        Err(error) => {
            conn.rollback().await;
            Err(error)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn reserve_in(
    conn: &mut sqlx::SqliteConnection,
    key: &KeyRow,
    period: Period,
    period_start: i64,
    period_end: i64,
    max_tokens: Option<i64>,
    price_out: Option<i64>,
    now_ms: i64,
) -> Result<Reservation, Denied> {
    sqlx::query(
        "INSERT INTO quota_window
             (client_key_id, period_kind, period_start, period_end, updated_at)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (client_key_id, period_kind, period_start) DO NOTHING",
    )
    .bind(key.id)
    .bind(period.as_str())
    .bind(period_start)
    .bind(period_end)
    .bind(now_ms)
    .execute(&mut *conn)
    .await?;

    let (used, pending, used_tokens, used_requests): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT used_micro_usd, pending_micro_usd, used_tokens, used_requests
           FROM quota_window
          WHERE client_key_id = ? AND period_kind = ? AND period_start = ?",
    )
    .bind(key.id)
    .bind(period.as_str())
    .bind(period_start)
    .fetch_one(&mut *conn)
    .await?;

    let before = WindowView {
        period_start,
        period_end,
        used_micro_usd: used,
        pending_micro_usd: pending,
        used_tokens,
        used_requests,
    };

    let est = match key.quota_limit() {
        None => 0,
        Some(limit) => {
            // Nothing left to admit: the key is spent (`used >= limit`) or every
            // remaining micro-USD is already reserved by an in-flight request.
            if used >= limit || pending >= limit.saturating_sub(used) {
                return Err(Denied::QuotaExceeded { limit, used });
            }
            let remaining = limit.saturating_sub(used).saturating_sub(pending);
            let est = estimate(limit, used, pending, max_tokens, price_out)
                .unwrap_or(0)
                .max(0);
            if est > remaining {
                return Err(Denied::QuotaExceeded { limit, used });
            }
            est
        }
    };

    if est > 0 {
        sqlx::query(
            "UPDATE quota_window
                SET pending_micro_usd = pending_micro_usd + ?, updated_at = ?
              WHERE client_key_id = ? AND period_kind = ? AND period_start = ?",
        )
        .bind(est)
        .bind(now_ms)
        .bind(key.id)
        .bind(period.as_str())
        .bind(period_start)
        .execute(&mut *conn)
        .await?;
    }

    Ok(Reservation {
        client_key_id: key.id,
        period,
        period_start,
        period_end,
        est_micro_usd: est,
        limit_micro_usd: key.quota_limit(),
        before,
    })
}

/// Give back a reservation without charging it (the request failed before it
/// could produce usage). `pending` never goes negative.
///
/// HYP-492: the `UPDATE` is a [`crate::proxy::usage::Writer`] command the caller
/// awaits; queue full / writer gone falls back to an inline transaction so a
/// failed request never leaks `pending_micro_usd`.
pub async fn release(writer: &crate::proxy::usage::Writer, reservation: &Reservation, now_ms: i64) {
    if reservation.est_micro_usd == 0 {
        return;
    }
    if let Err(error) = writer.release(reservation, now_ms).await {
        tracing::error!(error = %error, "cannot release a quota reservation");
    }
}

/// The `quota_window` half of a release, run inside the caller's transaction.
pub(crate) async fn apply_release(
    conn: &mut SqliteConnection,
    reservation: &Reservation,
    now_ms: i64,
) -> Result<(), sqlx::Error> {
    if reservation.est_micro_usd == 0 {
        return Ok(());
    }
    sqlx::query(
        "UPDATE quota_window
            SET pending_micro_usd = MAX(pending_micro_usd - ?, 0), updated_at = ?
          WHERE client_key_id = ? AND period_kind = ? AND period_start = ?",
    )
    .bind(reservation.est_micro_usd)
    .bind(now_ms)
    .bind(reservation.client_key_id)
    .bind(reservation.period.as_str())
    .bind(reservation.period_start)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Charge `usage` to the window and drop the pending reservation
/// (`docs/schema.md §7.3`).
///
/// The charge, `client_key.last_used_at` and the once-per-period `warned_at`
/// stamp travel as one [`crate::proxy::usage::Writer`] command and commit in the
/// same batch transaction as `INSERT usage_log`; the returned [`WindowView`] is
/// read inside that transaction *after* the UPDATE and delivered only after the
/// commit, so `x-quota-used-micro-usd` / `x-quota-warning` still describe this
/// request exactly. HYP-492 removed the per-statement autocommit path; a full
/// queue / dead writer falls back to an inline transaction.
pub async fn settle(
    writer: &crate::proxy::usage::Writer,
    reservation: &Reservation,
    usage: Usage,
    warn_ratio_pct: i64,
    now_ms: i64,
) -> Result<WindowView, sqlx::Error> {
    // HYP-485: wall time of the settlement, emitted on the request log. The
    // wrapper surrounds the whole call, including waiting for the writer's ack.
    crate::timing::timed(
        crate::timing::Wait::QuotaSettle,
        settle_inner(writer, reservation, usage, warn_ratio_pct, now_ms),
    )
    .await
}

async fn settle_inner(
    writer: &crate::proxy::usage::Writer,
    reservation: &Reservation,
    usage: Usage,
    warn_ratio_pct: i64,
    now_ms: i64,
) -> Result<WindowView, sqlx::Error> {
    writer
        .settle(reservation, usage, warn_ratio_pct, now_ms)
        .await
}

/// The `quota_window` / `client_key` / `warned_at` half of a settle, run inside
/// the usage writer's batch transaction. Returns the window as seen after this
/// request's UPDATE.
pub(crate) async fn apply_settle(
    conn: &mut SqliteConnection,
    reservation: &Reservation,
    usage: Usage,
    warn_ratio_pct: i64,
    now_ms: i64,
) -> Result<WindowView, sqlx::Error> {
    sqlx::query(
        "UPDATE quota_window
            SET used_micro_usd = used_micro_usd + ?,
                pending_micro_usd = MAX(pending_micro_usd - ?, 0),
                used_tokens = used_tokens + ?,
                used_requests = used_requests + 1,
                updated_at = ?
          WHERE client_key_id = ? AND period_kind = ? AND period_start = ?",
    )
    .bind(usage.cost_micro_usd)
    .bind(reservation.est_micro_usd)
    .bind(usage.total_tokens)
    .bind(now_ms)
    .bind(reservation.client_key_id)
    .bind(reservation.period.as_str())
    .bind(reservation.period_start)
    .execute(&mut *conn)
    .await?;

    if usage.requests_key_touched {
        sqlx::query("UPDATE client_key SET last_used_at = ? WHERE id = ?")
            .bind(now_ms)
            .bind(reservation.client_key_id)
            .execute(&mut *conn)
            .await?;
    }

    let view = load_window_in(
        &mut *conn,
        reservation.client_key_id,
        reservation.period,
        reservation.period_start,
    )
    .await?
    .unwrap_or(reservation.before);

    if let Some(limit) = reservation.limit_micro_usd {
        if view.is_warning(Some(limit), warn_ratio_pct) {
            // Written exactly once per period; a second crossing is a no-op.
            if let Err(error) = sqlx::query(
                "UPDATE quota_window SET warned_at = ?
                  WHERE client_key_id = ? AND period_kind = ? AND period_start = ?
                    AND warned_at IS NULL",
            )
            .bind(now_ms)
            .bind(reservation.client_key_id)
            .bind(reservation.period.as_str())
            .bind(reservation.period_start)
            .execute(&mut *conn)
            .await
            {
                tracing::warn!(error = %error, "cannot stamp quota_window.warned_at");
            }
        }
    }
    Ok(view)
}

/// Current window of `key`'s period, `None` before the first request of the period.
pub async fn snapshot(
    pool: &SqlitePool,
    client_key_id: i64,
    period: Period,
    now_ms: i64,
) -> Result<Option<WindowView>, sqlx::Error> {
    let (period_start, _) = period.bounds(now_ms);
    load_window(pool, client_key_id, period, period_start).await
}

async fn load_window(
    pool: &SqlitePool,
    client_key_id: i64,
    period: Period,
    period_start: i64,
) -> Result<Option<WindowView>, sqlx::Error> {
    let row: Option<(i64, i64, i64, i64, i64)> = sqlx::query_as(
        "SELECT period_end, used_micro_usd, pending_micro_usd, used_tokens, used_requests
           FROM quota_window
          WHERE client_key_id = ? AND period_kind = ? AND period_start = ?",
    )
    .bind(client_key_id)
    .bind(period.as_str())
    .bind(period_start)
    .fetch_optional(pool)
    .await?;
    Ok(
        row.map(|(period_end, used, pending, tokens, requests)| WindowView {
            period_start,
            period_end,
            used_micro_usd: used,
            pending_micro_usd: pending,
            used_tokens: tokens,
            used_requests: requests,
        }),
    )
}

async fn load_window_in(
    conn: &mut SqliteConnection,
    client_key_id: i64,
    period: Period,
    period_start: i64,
) -> Result<Option<WindowView>, sqlx::Error> {
    let row: Option<(i64, i64, i64, i64, i64)> = sqlx::query_as(
        "SELECT period_end, used_micro_usd, pending_micro_usd, used_tokens, used_requests
           FROM quota_window
          WHERE client_key_id = ? AND period_kind = ? AND period_start = ?",
    )
    .bind(client_key_id)
    .bind(period.as_str())
    .bind(period_start)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(
        row.map(|(period_end, used, pending, tokens, requests)| WindowView {
            period_start,
            period_end,
            used_micro_usd: used,
            pending_micro_usd: pending,
            used_tokens: tokens,
            used_requests: requests,
        }),
    )
}

/// Reset every in-flight reservation (`docs/schema.md §7.3`): after a restart the
/// requests that were in flight are gone, so their pending bytes would otherwise
/// block keys for a whole period.
pub async fn reset_pending(pool: &SqlitePool) -> Result<u64, sqlx::Error> {
    let result =
        sqlx::query("UPDATE quota_window SET pending_micro_usd = 0 WHERE pending_micro_usd <> 0")
            .execute(pool)
            .await?;
    Ok(result.rows_affected())
}

/// What a settled request is charged for.
pub mod settle {
    /// One settled request.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct Usage {
        /// Cost computed from the upstream `usage` block, micro-USD.
        pub cost_micro_usd: i64,
        /// `prompt + completion`, 0 when the upstream reported no usage.
        pub total_tokens: i64,
        /// Whether this request should move `client_key.last_used_at`.
        pub requests_key_touched: bool,
    }

    impl Usage {
        pub fn new(cost_micro_usd: i64, total_tokens: i64) -> Self {
            Self {
                cost_micro_usd,
                total_tokens,
                requests_key_touched: true,
            }
        }
    }
}

pub use settle::Usage;

/// Convenience for callers that only need "does this key have a limit".
pub fn is_limited(key: &KeyRow) -> bool {
    key.quota_limit().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc_ms(year: i32, month: u32, day: u32, hour: u32) -> i64 {
        use chrono::{TimeZone, Utc};
        Utc.with_ymd_and_hms(year, month, day, hour, 0, 0)
            .single()
            .unwrap()
            .timestamp_millis()
    }

    #[test]
    fn period_round_trips() {
        assert_eq!(Period::parse("day"), Some(Period::Day));
        assert_eq!(Period::parse("month"), Some(Period::Month));
        assert_eq!(Period::parse("week"), None);
        assert_eq!(Period::default(), Period::Month);
        assert_eq!(Period::Day.as_str(), "day");
    }

    #[test]
    fn day_bounds_are_utc_midnight_to_midnight() {
        let now = utc_ms(2026, 3, 15, 13) + 3_600_000;
        let (start, end) = Period::Day.bounds(now);
        assert_eq!(start, utc_ms(2026, 3, 15, 0));
        assert_eq!(end, utc_ms(2026, 3, 16, 0));
        assert_eq!(end - start, 86_400_000);
    }

    #[test]
    fn month_bounds_handle_the_last_month_of_the_year() {
        let now = utc_ms(2026, 12, 31, 23);
        let (start, end) = Period::Month.bounds(now);
        assert_eq!(start, utc_ms(2026, 12, 1, 0));
        assert_eq!(end, utc_ms(2027, 1, 1, 0));
    }

    #[test]
    fn february_uses_the_real_month_length() {
        let (start, end) = Period::Month.bounds(utc_ms(2024, 2, 10, 0));
        assert_eq!(start, utc_ms(2024, 2, 1, 0));
        assert_eq!(end, utc_ms(2024, 3, 1, 0));
        assert_eq!(
            (end - start) / 86_400_000,
            29,
            "2024 is a leap year, and the window is [start, end)"
        );
    }

    #[test]
    fn the_first_of_the_month_shares_a_start_between_day_and_month() {
        let now = utc_ms(2026, 5, 1, 9);
        assert_eq!(Period::Day.bounds(now).0, Period::Month.bounds(now).0);
    }

    #[test]
    fn estimate_uses_max_tokens_when_given() {
        // 4096 tokens × $0.80/1M = 3_276.8 micro → 3277 (ceil)
        assert_eq!(
            estimate(1_000_000, 0, 0, Some(4096), Some(800_000)),
            Some(3277)
        );
    }

    #[test]
    fn estimate_falls_back_to_the_whole_remaining_budget() {
        assert_eq!(
            estimate(1_000_000, 250_000, 50_000, None, None),
            Some(700_000)
        );
        assert_eq!(estimate(1_000_000, 1_000_000, 0, None, None), Some(0));
    }

    #[test]
    fn warning_threshold_is_inclusive() {
        let view = WindowView {
            used_micro_usd: 800,
            ..WindowView::EMPTY
        };
        assert!(view.is_warning(Some(1000), 80));
        assert!(!view.is_warning(Some(1000), 81));
        assert!(!view.is_warning(None, 80));
    }
}
