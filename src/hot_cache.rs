//! In-process cache for the three read-only SELECTs on the proxy hot path
//! (`HYP-487`, follow-up of `HYP-476`/`HYP-480`).
//!
//! The proxy reads three rows on every request: the `client_key` row behind the
//! bearer `key_id` ([`crate::client_key::find_by_key_id`]), the `model_alias` row
//! for `(alias, plane)` ([`crate::proxy::attempts::resolve_alias`]) and the live
//! target list for `(alias_id, plane)` ([`crate::routing::targets::live_targets`]).
//! They change only when an admin writes; caching them removes two or three
//! pool round-trips per request under load while keeping the answers exact.
//!
//! # Bounds and correctness
//!
//! * **Admin writes are effective immediately.** Every admin write path touching
//!   `client_key`, `model_alias`, `model_alias_target`, `provider` (a column the
//!   target query joins) or `provider.auth_kind` invalidates the matching cache
//!   entries after the write commits (`src/admin/keys.rs`, `models.rs`,
//!   `providers.rs`, `provider_keys.rs`). Revoking/rotating a key therefore
//!   rejects the very next request, and changing an alias/provider/target is seen
//!   by the very next request.
//! * **A direct SQL edit is visible within `ttl`** (60 s default, same as
//!   `KeyVerifyCache::spec_default()`). The cache is process-local and is not
//!   shared between replicas or across restarts.
//! * **No negative key entries.** A lookup for an unknown `key_id` is never
//!   cached, so a freshly created key works on its first request. An unknown
//!   alias is also left uncached.
//! * **No plaintext secret.** The key cache holds the same row SQLite returns
//!   (including the argon2 PHC `secret_hash`, never logged) in process memory;
//!   `expires_at`/`revoked_at` are still re-checked per request on the cached row,
//!   and `auth_version` in that row is what the argon2 verdict cache is scoped by.
//! * **Rotation state is never cached.** `rotation_cursor`/`rotation_served` are
//!   still read and advanced in SQL on every round-robin request
//!   (`routing::targets::attempt_order`).
//!
//! A zero `ttl` disables caching (reads always hit SQLite). Tests use the TTL
//! seam on the shared `Arc<HotCache>` to prove expiry without waiting 60 s.

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use lru::LruCache;

use crate::client_key::KeyRow;
use crate::proxy::attempts::Alias;
use crate::routing::targets::Target;

/// Default entry count for each of the three caches. Sized so a normal operator
/// workspace never evicts a hot entry; eviction only costs a DB re-read.
const DEFAULT_CAPACITY: usize = 10_000;

/// Default safety TTL: admin writes in this process invalidate immediately, this
/// bounds how long a hand-edited SQLite row could stay stale.
pub const DEFAULT_TTL: Duration = Duration::from_secs(60);

struct Cached<T> {
    value: T,
    inserted_at: Instant,
}

struct Inner {
    keys: LruCache<String, Cached<KeyRow>>,
    aliases: LruCache<(String, String), Cached<Alias>>,
    targets: LruCache<(i64, String), Cached<Vec<Target>>>,
}

/// Process-local cache shared by every clone of [`crate::state::AppState`].
pub struct HotCache {
    inner: Mutex<Inner>,
    /// Safety TTL in whole milliseconds (0 disables caching). `AtomicU64` so the
    /// test seam can shorten it through the shared `Arc` without rebuilding state.
    ttl_ms: AtomicU64,
}

impl HotCache {
    /// Cache with `capacity` entries per map and the given safety `ttl`.
    /// A zero `ttl` disables caching.
    pub fn new(ttl: Duration) -> Self {
        let capacity = NonZeroUsize::new(DEFAULT_CAPACITY).expect("capacity >= 1");
        Self {
            inner: Mutex::new(Inner {
                keys: LruCache::new(capacity),
                aliases: LruCache::new(capacity),
                targets: LruCache::new(capacity),
            }),
            ttl_ms: AtomicU64::new(duration_millis(ttl)),
        }
    }

    /// Production default: 10k entries per map, 60 s safety TTL.
    pub fn spec_default() -> Self {
        Self::new(DEFAULT_TTL)
    }

    /// Shorten or lengthen the safety TTL for every existing and future entry.
    /// `Duration::ZERO` disables caching. Admin invalidation is independent of it.
    pub fn set_ttl(&self, ttl: Duration) {
        self.ttl_ms
            .store(duration_millis(ttl), Ordering::Relaxed);
    }

    /// Current safety TTL (`Duration::ZERO` when caching is disabled).
    pub fn ttl(&self) -> Duration {
        Duration::from_millis(self.ttl_ms.load(Ordering::Relaxed))
    }

    /// Cached `client_key` row for `key_id`, or `None` on miss/expiry.
    pub(crate) fn key_row(&self, key_id: &str) -> Option<KeyRow> {
        let ttl = self.ttl();
        if ttl.is_zero() {
            return None;
        }
        let mut inner = self.lock();
        let expired = match inner.keys.peek(key_id) {
            Some(entry) => entry.inserted_at.elapsed() >= ttl,
            None => return None,
        };
        if expired {
            inner.keys.pop(key_id);
            return None;
        }
        inner.keys.get(key_id).map(|entry| entry.value.clone())
    }

    /// Cache one `client_key` row. Only called for a row that exists in SQLite.
    pub(crate) fn put_key_row(&self, key_id: &str, row: KeyRow) {
        if self.ttl().is_zero() {
            return;
        }
        self.lock().keys.put(
            key_id.to_string(),
            Cached {
                value: row,
                inserted_at: Instant::now(),
            },
        );
    }

    /// Drop one key's cached row (admin update/revoke/rotate, key create).
    pub fn invalidate_key(&self, key_id: &str) {
        self.lock().keys.pop(key_id);
    }

    /// Cached alias row for `(alias, plane)`, or `None` on miss/expiry.
    pub(crate) fn alias(&self, alias: &str, plane: &str) -> Option<Alias> {
        let ttl = self.ttl();
        if ttl.is_zero() {
            return None;
        }
        let key = (alias.to_string(), plane.to_string());
        let mut inner = self.lock();
        let expired = match inner.aliases.peek(&key) {
            Some(entry) => entry.inserted_at.elapsed() >= ttl,
            None => return None,
        };
        if expired {
            inner.aliases.pop(&key);
            return None;
        }
        inner.aliases.get(&key).map(|entry| entry.value.clone())
    }

    /// Cache a resolved alias row. Unknown aliases are not cached (no negative
    /// entry), so a newly created alias works on its first request.
    pub(crate) fn put_alias(&self, alias: &str, plane: &str, row: Alias) {
        if self.ttl().is_zero() {
            return;
        }
        self.lock().aliases.put(
            (alias.to_string(), plane.to_string()),
            Cached {
                value: row,
                inserted_at: Instant::now(),
            },
        );
    }

    /// Cached live target list for `(alias_id, plane)`, or `None` on miss/expiry.
    pub(crate) fn targets(&self, alias_id: i64, plane: &str) -> Option<Vec<Target>> {
        let ttl = self.ttl();
        if ttl.is_zero() {
            return None;
        }
        let key = (alias_id, plane.to_string());
        let mut inner = self.lock();
        let expired = match inner.targets.peek(&key) {
            Some(entry) => entry.inserted_at.elapsed() >= ttl,
            None => return None,
        };
        if expired {
            inner.targets.pop(&key);
            return None;
        }
        inner.targets.get(&key).map(|entry| entry.value.clone())
    }

    /// Cache one live target list (including an empty list — it is the real answer
    /// for a disabled provider and is invalidated by every admin write).
    pub(crate) fn put_targets(&self, alias_id: i64, plane: &str, rows: Vec<Target>) {
        if self.ttl().is_zero() {
            return;
        }
        self.lock().targets.put(
            (alias_id, plane.to_string()),
            Cached {
                value: rows,
                inserted_at: Instant::now(),
            },
        );
    }

    /// Drop every cached alias and target list (coarse invalidation for any admin
    /// write to `model_alias`, `model_alias_target` or a `provider` column the
    /// target query joins). Admin writes are rare; correctness over precision.
    pub fn invalidate_routing(&self) {
        let mut inner = self.lock();
        inner.aliases.clear();
        inner.targets.clear();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // A poisoned mutex must not take the proxy down: the cache is an
        // optimisation, so recover the inner maps and carry on.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn duration_millis(ttl: Duration) -> u64 {
    u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX)
}
