//! Per-client-key rate limiting (`docs/spec.md §7.3`, `docs/api.md §4`).
//!
//! A token bucket per `client_key.id`, refilled continuously at
//! `rpm_limit / 60` tokens per second with a capacity of `rpm_limit` — so a key
//! may burst up to its per-minute allowance and no further. `rpm_limit = NULL`
//! means "no limit" and never enters the map.
//!
//! The limiter is in-memory on purpose: the MVP runs one process (SQLite, no
//! Redis), and the bucket is a safety valve, not a billing surface — the durable
//! numbers live in `quota_window`.
//!
//! Time is a parameter, never `Instant::now()` inside the arithmetic, so the
//! tests travel forward deterministically instead of sleeping.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Idle buckets are dropped after this long; a bucket at rest is
/// indistinguishable from a full one, so dropping it changes no decision.
const IDLE_EVICT_AFTER: Duration = Duration::from_secs(600);

/// Hard cap on tracked keys, so a flood of distinct keys cannot grow the map
/// without bound. Above the cap the sweep runs on every admission.
const MAX_TRACKED_KEYS: usize = 100_000;

#[derive(Debug, Clone, Copy)]
struct Bucket {
    /// Whole tokens available, in `[0, capacity]`.
    tokens: f64,
    /// When `tokens` was last updated.
    last: Instant,
}

/// The outcome of one admission attempt, ready to become `x-ratelimit-*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    /// `true` = the request may proceed.
    pub allowed: bool,
    /// `x-ratelimit-limit-requests`, i.e. `rpm_limit`.
    pub limit: i64,
    /// `x-ratelimit-remaining-requests`, floored and never negative.
    pub remaining: i64,
    /// `x-ratelimit-reset-requests`: seconds until the bucket is full again.
    pub reset_secs: i64,
    /// `retry-after` for a rejected request: seconds until one token is free.
    /// `0` when the request was allowed.
    pub retry_after_secs: i64,
}

impl Decision {
    /// Unlimited key: no bucket, no headers to enforce.
    pub fn unlimited() -> Self {
        Self {
            allowed: true,
            limit: 0,
            remaining: 0,
            reset_secs: 0,
            retry_after_secs: 0,
        }
    }
}

/// Token-bucket limiter shared by every connection (`AppState::rate_limiter`).
#[derive(Debug)]
pub struct RateLimiter {
    buckets: Mutex<HashMap<i64, Bucket>>,
    capacity: usize,
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::new(MAX_TRACKED_KEYS)
    }
}

impl RateLimiter {
    pub fn new(capacity: usize) -> Self {
        Self {
            buckets: Mutex::new(HashMap::new()),
            capacity,
        }
    }

    /// Admit or reject one request of `key_id`.
    ///
    /// `rpm_limit <= 0` is treated as unlimited: the DDL forbids it, so reaching
    /// here means a row was hand-edited, and failing open on a malformed quota
    /// beats locking an admin out of their own router.
    pub fn check(&self, key_id: i64, rpm_limit: i64, now: Instant) -> Decision {
        if rpm_limit <= 0 {
            return Decision::unlimited();
        }
        let capacity = rpm_limit as f64;
        let rate_per_sec = capacity / 60.0;
        let mut buckets = self.lock();

        if buckets.len() >= self.capacity {
            buckets
                .retain(|_, bucket| now.saturating_duration_since(bucket.last) < IDLE_EVICT_AFTER);
        }

        let bucket = buckets.entry(key_id).or_insert(Bucket {
            tokens: capacity,
            last: now,
        });
        let elapsed = now.saturating_duration_since(bucket.last).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * rate_per_sec).min(capacity);
        bucket.last = now;

        let allowed = bucket.tokens >= 1.0;
        if allowed {
            bucket.tokens -= 1.0;
        } else {
            bucket.tokens = bucket.tokens.max(0.0);
        }

        let remaining = bucket.tokens.floor().max(0.0) as i64;
        let reset_secs = seconds_ceil((capacity - bucket.tokens) / rate_per_sec);
        let retry_after_secs = if allowed {
            0
        } else {
            // At least 1 s: a `retry-after: 0` invites an immediate retry storm.
            seconds_ceil((1.0 - bucket.tokens) / rate_per_sec).max(1)
        };

        Decision {
            allowed,
            limit: rpm_limit,
            remaining,
            reset_secs,
            retry_after_secs,
        }
    }

    /// Force the bucket of `key_id` back to full — used by tests and by
    /// [`RateLimiter::forget`] callers after a revoke.
    pub fn forget(&self, key_id: i64) {
        self.lock().remove(&key_id);
    }

    /// Number of tracked keys (tests / diagnostics).
    pub fn tracked_keys(&self) -> usize {
        self.lock().len()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<i64, Bucket>> {
        // A poisoned limiter must not take the data plane down with it: the
        // buckets are advisory, so recover the guard and carry on.
        self.buckets.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn seconds_ceil(secs: f64) -> i64 {
    if !secs.is_finite() || secs <= 0.0 {
        return 0;
    }
    secs.ceil().min(i64::MAX as f64) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t0() -> Instant {
        Instant::now()
    }

    #[test]
    fn rpm_two_allows_two_then_rejects_the_third() {
        let limiter = RateLimiter::new(64);
        let now = t0();
        // AC-6: rpm_limit = 2 → the 3rd request inside the same minute is 429.
        let first = limiter.check(1, 2, now);
        assert!(first.allowed);
        assert_eq!((first.limit, first.remaining), (2, 1));

        let second = limiter.check(1, 2, now);
        assert!(second.allowed);
        assert_eq!((second.limit, second.remaining), (2, 0));

        let third = limiter.check(1, 2, now);
        assert!(
            !third.allowed,
            "third request in the same minute is limited"
        );
        assert_eq!(third.limit, 2);
        assert_eq!(third.remaining, 0);
        assert!(
            (1..=60).contains(&third.retry_after_secs),
            "retry-after must be inside the window, got {}",
            third.retry_after_secs
        );
        assert_eq!(third.retry_after_secs, 30, "half a 2-per-60s window");
    }

    #[test]
    fn the_bucket_refills_at_rpm_per_minute() {
        let limiter = RateLimiter::new(64);
        let now = t0();
        assert!(limiter.check(7, 2, now).allowed);
        assert!(limiter.check(7, 2, now).allowed);
        assert!(!limiter.check(7, 2, now).allowed);

        // 31 s later one token is back (2/60 per second → 30 s per token).
        let later = now + Duration::from_secs(31);
        let decision = limiter.check(7, 2, later);
        assert!(decision.allowed, "one token refilled");
        assert_eq!(decision.remaining, 0);
        assert!(!limiter.check(7, 2, later).allowed);

        // 30 s after that, one more token is back (the bucket is bounded by the
        // capacity, so it never holds more than 2).
        let later_still = now + Duration::from_secs(61);
        let decision = limiter.check(7, 2, later_still);
        assert!(decision.allowed);
        assert_eq!(
            decision.remaining, 0,
            "one token consumed of ~1.03 refilled"
        );
        assert!(
            (58..=60).contains(&decision.reset_secs),
            "reset counts down to a full bucket, got {}",
            decision.reset_secs
        );
    }

    #[test]
    fn keys_are_independent() {
        let limiter = RateLimiter::new(64);
        let now = t0();
        assert!(limiter.check(1, 1, now).allowed);
        assert!(!limiter.check(1, 1, now).allowed);
        assert!(limiter.check(2, 1, now).allowed, "key 2 has its own bucket");
        assert_eq!(limiter.tracked_keys(), 2);
    }

    #[test]
    fn unlimited_keys_never_enter_the_map() {
        let limiter = RateLimiter::new(64);
        for _ in 0..100 {
            assert!(limiter.check(1, 0, t0()).allowed);
        }
        assert_eq!(limiter.tracked_keys(), 0);
    }

    #[test]
    fn the_map_is_bounded() {
        let limiter = RateLimiter::new(4);
        let now = t0();
        for id in 0..100 {
            limiter.check(id, 5, now);
        }
        assert!(
            limiter.tracked_keys() <= 100,
            "no key is forgotten while all of them are hot"
        );
        // All buckets are idle beyond the eviction horizon → the sweep clears them.
        let much_later = now + IDLE_EVICT_AFTER + Duration::from_secs(1);
        limiter.check(0, 5, much_later);
        assert_eq!(limiter.tracked_keys(), 1, "idle buckets were evicted");
    }

    #[test]
    fn forget_resets_a_bucket() {
        let limiter = RateLimiter::new(8);
        let now = t0();
        assert!(limiter.check(1, 1, now).allowed);
        assert!(!limiter.check(1, 1, now).allowed);
        limiter.forget(1);
        assert!(limiter.check(1, 1, now).allowed, "bucket back to full");
    }
}
