//! Per-request internal wait-time instrumentation (`HYP-485`, `HYP-480a`).
//!
//! Read-only: every counter is an in-memory `AtomicU64` on a task-local carrier,
//! created once per proxied request. Nothing here touches the database, the
//! response payload or any header — a code path executed outside a request scope
//! (unit tests, admin handlers, the usage writer) simply records nothing.
//!
//! ## Fields and units
//!
//! All durations are **integer microseconds**, rounded up so a non-zero wait is
//! never reported as `0` (a 300 ns query is `1`). They are emitted as numeric
//! fields on the existing request log lines (`proxied request`,
//! `proxied request failed`, `proxied stream`) under these names:
//!
//! | field | what it covers |
//! |---|---|
//! | `db_acquire_us` | total time waiting for a pooled connection (`SqlitePool::acquire`) |
//! | `tx_begin_immediate_us` | total wall time of every `db::begin_immediate` call, including busy waits and backoff sleeps |
//! | `tx_busy_retries` | number of retry attempts after a contended `BEGIN IMMEDIATE` / acquire (count, not time) |
//! | `quota_reserve_us` | total wall time of `quota::reserve` (includes its `begin_immediate` + statements + commit) |
//! | `quota_settle_us` | total wall time of `quota::settle` |
//! | `key_select_us` | total wall time of `routing::keys::select`, summed over every attempt of the request |
//! | `select_client_key_us` | `client_key::find_by_key_id` SELECT |
//! | `select_targets_us` | `routing::targets::live_targets` SELECT (alias + target list) |
//!
//! Durations are nested where one call contains another (`quota_reserve_us` and
//! `key_select_us` both include their `tx_begin_immediate_us` /
//! `db_acquire_us`); they are not disjoint buckets and must not be summed.
//!
//! No field ever carries a key, a prompt or any client-supplied value.

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// One measured wait bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    DbAcquire,
    TxBeginImmediate,
    QuotaReserve,
    QuotaSettle,
    KeySelect,
    SelectClientKey,
    SelectTargets,
}

/// The timing values of one request, as emitted in the log line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub db_acquire_us: u64,
    pub tx_begin_immediate_us: u64,
    pub tx_busy_retries: u64,
    pub quota_reserve_us: u64,
    pub quota_settle_us: u64,
    pub key_select_us: u64,
    pub select_client_key_us: u64,
    pub select_targets_us: u64,
}

/// The per-request timing carrier (shared between the handler and the detached
/// stream finaliser).
#[derive(Debug, Default)]
pub struct RequestTimings {
    db_acquire_us: AtomicU64,
    tx_begin_immediate_us: AtomicU64,
    tx_busy_retries: AtomicU64,
    quota_reserve_us: AtomicU64,
    quota_settle_us: AtomicU64,
    key_select_us: AtomicU64,
    select_client_key_us: AtomicU64,
    select_targets_us: AtomicU64,
}

impl RequestTimings {
    /// A fresh, zeroed carrier for one request.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn counter(&self, wait: Wait) -> &AtomicU64 {
        match wait {
            Wait::DbAcquire => &self.db_acquire_us,
            Wait::TxBeginImmediate => &self.tx_begin_immediate_us,
            Wait::QuotaReserve => &self.quota_reserve_us,
            Wait::QuotaSettle => &self.quota_settle_us,
            Wait::KeySelect => &self.key_select_us,
            Wait::SelectClientKey => &self.select_client_key_us,
            Wait::SelectTargets => &self.select_targets_us,
        }
    }

    /// Add one measured wait, in whole microseconds rounded **up**.
    pub fn add(&self, wait: Wait, duration: Duration) {
        let nanos = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        // Ceiling keeps a non-zero wait visible instead of truncating to 0.
        let us = nanos.div_ceil(1_000);
        self.counter(wait).fetch_add(us, Ordering::Relaxed);
    }

    /// Count one retry after a contended acquire / `BEGIN IMMEDIATE`.
    pub fn inc_retry(&self) {
        self.tx_busy_retries.fetch_add(1, Ordering::Relaxed);
    }

    /// Read every counter (relaxed: each request reads its own carrier).
    pub fn snapshot(&self) -> Snapshot {
        let get = |wait: Wait| self.counter(wait).load(Ordering::Relaxed);
        Snapshot {
            db_acquire_us: get(Wait::DbAcquire),
            tx_begin_immediate_us: get(Wait::TxBeginImmediate),
            tx_busy_retries: self.tx_busy_retries.load(Ordering::Relaxed),
            quota_reserve_us: get(Wait::QuotaReserve),
            quota_settle_us: get(Wait::QuotaSettle),
            key_select_us: get(Wait::KeySelect),
            select_client_key_us: get(Wait::SelectClientKey),
            select_targets_us: get(Wait::SelectTargets),
        }
    }
}

tokio::task_local! {
    static CURRENT: Arc<RequestTimings>;
}

/// Run `future` with `timings` as the current request's carrier.
pub async fn scope<F: Future>(timings: Arc<RequestTimings>, future: F) -> F::Output {
    CURRENT.scope(timings, future).await
}

/// Record one wait on the current request, if there is one.
pub fn add(wait: Wait, duration: Duration) {
    let _ = CURRENT.try_with(|timings| timings.add(wait, duration));
}

/// Count one busy retry on the current request, if there is one.
pub fn inc_retry() {
    let _ = CURRENT.try_with(|timings| timings.inc_retry());
}

/// Time `future` into `wait` on the current request. Transparent to the future:
/// same output, same errors, same cancellation.
pub async fn timed<T, F: Future<Output = T>>(wait: Wait, future: F) -> T {
    let started = std::time::Instant::now();
    let output = future.await;
    add(wait, started.elapsed());
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_non_zero_wait_is_never_truncated_to_zero() {
        let timings = RequestTimings::new();
        timings.add(Wait::SelectClientKey, Duration::from_nanos(300));
        timings.add(Wait::SelectClientKey, Duration::from_micros(4));
        let snapshot = timings.snapshot();
        assert_eq!(snapshot.select_client_key_us, 5, "ceil(0.3µs) + 4µs");
    }

    #[test]
    fn waits_and_retries_accumulate_independently() {
        let timings = RequestTimings::new();
        timings.add(Wait::DbAcquire, Duration::from_micros(7));
        timings.add(Wait::QuotaReserve, Duration::from_micros(11));
        timings.add(Wait::QuotaReserve, Duration::from_micros(5));
        timings.inc_retry();
        timings.inc_retry();
        let snapshot = timings.snapshot();
        assert_eq!(snapshot.db_acquire_us, 7);
        assert_eq!(snapshot.quota_reserve_us, 16);
        assert_eq!(snapshot.tx_busy_retries, 2);
        assert_eq!(snapshot.select_targets_us, 0);
    }

    #[tokio::test]
    async fn recording_outside_a_scope_is_a_no_op() {
        // Must not panic: admin handlers and unit tests run without a scope.
        add(Wait::KeySelect, Duration::from_micros(3));
        inc_retry();
        let output = timed(Wait::QuotaSettle, async { 42 }).await;
        assert_eq!(output, 42);
    }

    #[tokio::test]
    async fn a_scope_collects_timings_from_nested_awaits_and_timed() {
        let timings = RequestTimings::new();
        let snapshot = scope(timings.clone(), async {
            timed(Wait::KeySelect, async {
                tokio::time::sleep(Duration::from_millis(2)).await;
            })
            .await;
            inc_retry();
            timings.snapshot()
        })
        .await;
        assert!(
            snapshot.key_select_us >= 2_000,
            "a 2 ms wait must be visible: {}",
            snapshot.key_select_us
        );
        assert_eq!(snapshot.tx_busy_retries, 1);
    }
}
