//! Injectable wall clock.
//!
//! Every persisted timestamp is unix milliseconds read from [`AppState::clock`]
//! (`docs/schema.md` §"Quy ước chung"). The proxy path needs the same clock for
//! `usage_log.ts`, `quota_window.period_start` and `client_key.expires_at`, and
//! the quota tests must be able to travel to "tomorrow" or "next month" without
//! waiting — so the clock is a trait object on [`crate::state::AppState`] instead
//! of a bare `SystemTime::now()` call.
//!
//! [`AppState::clock`]: crate::state::AppState::clock

use std::sync::atomic::{AtomicI64, Ordering};

/// Source of "now" in unix milliseconds.
pub trait Clock: Send + Sync + std::fmt::Debug {
    fn now_ms(&self) -> i64;
}

/// The production clock: real wall time.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        crate::state::now_ms()
    }
}

/// A clock frozen at a fixed instant, movable by tests.
///
/// The value is kept in an `AtomicI64` rather than a `Mutex` so a test can move
/// time forward while requests are in flight (`quota_window` admission under a
/// next-day clock).
#[derive(Debug)]
pub struct FixedClock {
    now_ms: AtomicI64,
}

impl FixedClock {
    pub fn new(now_ms: i64) -> Self {
        Self {
            now_ms: AtomicI64::new(now_ms),
        }
    }

    /// Move the clock to `now_ms` (tests: "next day", "next month").
    pub fn set(&self, now_ms: i64) {
        self.now_ms.store(now_ms, Ordering::SeqCst);
    }

    /// Advance by `delta_ms` (tests: "60 seconds later").
    pub fn advance(&self, delta_ms: i64) {
        self.now_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

impl Default for FixedClock {
    fn default() -> Self {
        Self::new(0)
    }
}

impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_clock_holds_and_moves() {
        let clock = FixedClock::new(1_700_000_000_000);
        assert_eq!(clock.now_ms(), 1_700_000_000_000);
        clock.advance(60_000);
        assert_eq!(clock.now_ms(), 1_700_000_060_000);
        clock.set(5);
        assert_eq!(clock.now_ms(), 5);
    }

    #[test]
    fn system_clock_is_a_plausible_unix_millisecond_value() {
        let now = SystemClock.now_ms();
        // 2020-01-01 .. 2100-01-01: catches a seconds/micros mix-up.
        assert!(
            (1_577_836_800_000..4_102_444_800_000).contains(&now),
            "{now}"
        );
    }
}
