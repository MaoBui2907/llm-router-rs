//! Key tier — choose one credential from a provider's pool, and record what a
//! failure did to it (`docs/routing.md §4`, `docs/tasks.md §T10` AC-1/AC-2/AC-5).
//!
//! # Why the state lives in SQLite
//!
//! Round-robin needs a cursor. 9router keeps it in a process-local `Map`, which
//! loses fairness on restart and disagrees between processes (this project is
//! single-replica, but a restart is routine: every deploy). So the two state
//! columns on `provider_key` — `last_used_at` and `consecutive_use_count` — are
//! the cursor, and selection reads/writes them inside one `BEGIN IMMEDIATE`
//! transaction. SQLite serialises writers, so two concurrent requests cannot pick
//! the same key and both decide to advance.
//!
//! # Two strategies
//!
//! * `fill_first` — always the live, enabled, non-cooling key with the smallest
//!   `(priority, id)`. "Use key #1 until it breaks, then #2."
//! * `round_robin` — the key used least recently (`last_used_at` NULL first, ties
//!   broken by `priority`), **unless** the key just used is still under its
//!   `sticky_limit`, in which case it is kept (prompt-cache friendly).
//!
//! A key in cooldown is invisible to both strategies; cooldown expiry needs no
//! write, so "the key comes back" is free (AC-1).

use sqlx::SqliteConnection;

use crate::admin::provider_keys::UsableKey;
use crate::routing::classify::{Effects, MAX_BACKOFF_LEVEL};
use crate::state::AppState;

/// How a provider rotates its pool (`docs/routing.md §4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyStrategy {
    FillFirst,
    RoundRobin,
}

impl KeyStrategy {
    /// Unknown strategies fall back to `fill_first`, the conservative default:
    /// a typo in a row must not turn into random behaviour.
    pub fn parse(raw: &str) -> Self {
        match raw {
            "round_robin" => KeyStrategy::RoundRobin,
            _ => KeyStrategy::FillFirst,
        }
    }
}

/// The provider-side inputs of one selection.
#[derive(Debug, Clone)]
pub struct KeyPool {
    pub provider_id: i64,
    pub strategy: KeyStrategy,
    pub sticky_limit: i64,
}

/// A key the caller may attempt, with its ciphertext for use-time decryption.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub key: UsableKey,
    pub consecutive_use_count: i64,
    pub backoff_level: i64,
    /// The chosen key has a cooldown, backoff level or failure count to clear
    /// after it serves a request (HYP-492). Clean keys skip the no-op UPDATE.
    pub needs_reset: bool,
    /// `api_key_last4` — the only part of the credential that may be logged.
    pub key_hint: String,
}

/// Why no key could be produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectError {
    /// Every live key is in cooldown: `429 all_keys_cooling`, and **no** request
    /// goes upstream (AC-8). Carries the soonest expiry, in unix ms.
    AllCooling {
        retry_after_ms: i64,
    },
    /// The provider has no usable key at all (should be impossible while the B1
    /// trigger holds).
    Empty,
    Database(String),
}

impl From<sqlx::Error> for SelectError {
    fn from(error: sqlx::Error) -> Self {
        SelectError::Database(error.to_string())
    }
}

/// Keys of one provider, live, enabled and not cooling, in selection order.
///
/// `exclude` holds the ids already attempted in this client request: a pair
/// `(target, key)` is tried at most once (`docs/routing.md §5`).
pub async fn select(
    state: &AppState,
    pool: &KeyPool,
    now_ms: i64,
    exclude: &[i64],
) -> Result<Candidate, SelectError> {
    // HYP-485: every call is timed into the request's `key_select_us` (summed
    // over the attempts of one client request).
    crate::timing::timed(
        crate::timing::Wait::KeySelect,
        select_inner(state, pool, now_ms, exclude),
    )
    .await
}

async fn select_inner(
    state: &AppState,
    pool: &KeyPool,
    now_ms: i64,
    exclude: &[i64],
) -> Result<Candidate, SelectError> {
    // One short write transaction: read the pool, decide, stamp the choice. The
    // alternative — read outside a transaction and update after — lets two
    // concurrent requests pick the same key. `db::begin_immediate` retries while
    // another writer holds the lock and closes the connection if it cannot close
    // the transaction, so a failed stamp can never leave the lock on the pool
    // (HYP-473).
    let mut conn = crate::db::begin_immediate(&state.pool).await?;

    let outcome = select_in(&mut conn, pool, now_ms, exclude).await;
    match outcome {
        Ok(candidate) => {
            crate::db::commit(conn).await?;
            Ok(candidate)
        }
        Err(error) => {
            conn.rollback().await;
            Err(error)
        }
    }
}

#[derive(Debug, sqlx::FromRow)]
struct PoolRow {
    id: i64,
    uid: String,
    aad_kind: String,
    api_key_cipher: String,
    api_key_last4: String,
    /// Admin-defined order; ties broken by `id`.
    priority: i64,
    consecutive_use_count: i64,
    backoff_level: i64,
    consecutive_failures: i64,
    cooldown_until: Option<i64>,
    last_used_at: Option<i64>,
}

async fn select_in(
    conn: &mut SqliteConnection,
    pool: &KeyPool,
    now_ms: i64,
    exclude: &[i64],
) -> Result<Candidate, SelectError> {
    let rows: Vec<PoolRow> = sqlx::query_as(
        "SELECT id, uid, aad_kind, api_key_cipher, api_key_last4, priority, \
                consecutive_use_count, backoff_level, consecutive_failures, cooldown_until, last_used_at \
           FROM provider_key \
          WHERE provider_id = ?1 AND enabled = 1 AND archived_at IS NULL \
          ORDER BY priority, id",
    )
    .bind(pool.provider_id)
    .fetch_all(&mut *conn)
    .await?;

    if rows.is_empty() {
        return Err(SelectError::Empty);
    }

    let attempts: Vec<&PoolRow> = rows
        .iter()
        .filter(|row| !exclude.contains(&row.id))
        .collect();
    if attempts.is_empty() {
        // The pool exists but every key was already tried in this request: the
        // caller moves to the next target, exactly as if it were cooling.
        return Err(SelectError::AllCooling {
            retry_after_ms: now_ms,
        });
    }

    let mut available: Vec<&PoolRow> = attempts
        .iter()
        .copied()
        .filter(|row| is_ready(row, now_ms))
        .collect();

    if available.is_empty() {
        let soonest = attempts
            .iter()
            .filter_map(|row| row.cooldown_until)
            .filter(|until| *until > now_ms)
            .min()
            .unwrap_or(now_ms);
        return Err(SelectError::AllCooling {
            retry_after_ms: soonest,
        });
    }

    let chosen = match pool.strategy {
        KeyStrategy::FillFirst => choose_fill_first(&mut available),
        KeyStrategy::RoundRobin => choose_round_robin(&mut available, pool.sticky_limit),
    };

    // Stamp the choice in the same transaction: this is the round-robin cursor.
    let consecutive = next_consecutive(
        chosen.consecutive_use_count,
        pool.sticky_limit,
        pool.strategy,
    );
    sqlx::query(
        "UPDATE provider_key SET last_used_at = ?2, consecutive_use_count = ?3 WHERE id = ?1",
    )
    .bind(chosen.id)
    .bind(now_ms)
    .bind(consecutive)
    .execute(&mut *conn)
    .await?;

    Ok(Candidate {
        key: UsableKey {
            id: chosen.id,
            uid: chosen.uid.clone(),
            aad_kind: chosen.aad_kind.clone(),
            api_key_cipher: chosen.api_key_cipher.clone(),
            api_key_last4: chosen.api_key_last4.clone(),
        },
        consecutive_use_count: chosen.consecutive_use_count,
        backoff_level: chosen.backoff_level,
        needs_reset: needs_reset(chosen),
        key_hint: chosen.api_key_last4.clone(),
    })
}

/// `fill_first`: the smallest `(priority, id)`.
///
/// `available` arrives ordered by `last_used_at`, which is *not* the fill-first
/// order — so sort explicitly. Keeping the two orders separate is what makes
/// `fill_first` stable even after a key has been used.
fn choose_fill_first<'a>(available: &'a mut [&'a PoolRow]) -> &'a PoolRow {
    available.sort_by_key(|row| (row.priority, row.id));
    available[0]
}

/// `round_robin`: keep the most recent key while under `sticky_limit`, else move
/// to the least recently used.
fn choose_round_robin<'a>(available: &'a mut [&'a PoolRow], sticky_limit: i64) -> &'a PoolRow {
    // `last_used_at` NULL sorts first, so it is the *least* recently used; the
    // **last** element is the key used most recently.
    available.sort_by_key(|row| (row.last_used_at.unwrap_or(i64::MIN), row.priority, row.id));
    let most_recent = available[available.len() - 1];
    if most_recent.last_used_at.is_some() && most_recent.consecutive_use_count < sticky_limit {
        return most_recent;
    }
    available[0]
}

/// The round-robin cursor's counter: how many back-to-back requests the chosen
/// key has served.
///
/// [`select_in`] is its **only** writer. It resets to 1 exactly when the key has
/// already served `sticky_limit` requests in a row, which is what makes
/// `choose_round_robin` move on at the next call. Anything else that resets this
/// column (a success handler, for instance) caps it at 1 and pins the pool to a
/// single key — the B1 defect of HYP-356.
fn next_consecutive(current: i64, sticky_limit: i64, strategy: KeyStrategy) -> i64 {
    if strategy == KeyStrategy::RoundRobin && current >= sticky_limit {
        1
    } else {
        current.saturating_add(1)
    }
}

fn is_ready(row: &PoolRow, now_ms: i64) -> bool {
    match row.cooldown_until {
        Some(until) => until <= now_ms,
        None => true,
    }
}

/// Apply one failure to its key (`docs/routing.md §5`).
///
/// * cooldown → `cooldown_until = now + cooldown`, and the cooldown **never
///   shortens** an existing one (`MAX`), so a 429 storm cannot pull a 10-minute
///   401 cooldown back to 2 seconds.
/// * `429` → `backoff_level` + 1, capped. Success resets it via
///   [`record_success`].
/// * always → `consecutive_failures` + 1 and the class as `last_error_code`, so
///   the dashboard shows a broken key without a second table.
pub async fn record_failure(
    state: &AppState,
    key_id: i64,
    effects: Effects,
    now_ms: i64,
) -> Result<(), sqlx::Error> {
    let cooldown_until = effects.cooldown_ms.map(|ms| now_ms.saturating_add(ms));
    let bump = i64::from(effects.bump_backoff);

    match cooldown_until {
        Some(until) => {
            sqlx::query(
                "UPDATE provider_key \
                    SET cooldown_until = MAX(COALESCE(cooldown_until, 0), ?2), \
                        backoff_level = MIN(backoff_level + ?3, ?4), \
                        consecutive_failures = consecutive_failures + 1, \
                        last_error_code = ?5, last_error_at = ?6, updated_at = ?6 \
                  WHERE id = ?1",
            )
            .bind(key_id)
            .bind(until)
            .bind(bump)
            .bind(MAX_BACKOFF_LEVEL)
            .bind(effects.class.as_str())
            .bind(now_ms)
            .execute(&state.pool)
            .await?;
        }
        None => {
            sqlx::query(
                "UPDATE provider_key \
                    SET backoff_level = MIN(backoff_level + ?2, ?3), \
                        consecutive_failures = consecutive_failures + 1, \
                        last_error_code = ?4, last_error_at = ?5, updated_at = ?5 \
                  WHERE id = ?1",
            )
            .bind(key_id)
            .bind(bump)
            .bind(MAX_BACKOFF_LEVEL)
            .bind(effects.class.as_str())
            .bind(now_ms)
            .execute(&state.pool)
            .await?;
        }
    }
    Ok(())
}

/// Whether a key has anything for [`record_success`] to clear.
///
/// HYP-492: a clean key (`cooldown_until IS NULL AND backoff_level = 0 AND
/// consecutive_failures = 0`) would only rewrite its own identical values, so
/// the happy path skips the UPDATE entirely. This predicate is evaluated on the
/// row [`select_in`] already read for the round-robin decision — no extra query.
fn needs_reset(row: &PoolRow) -> bool {
    row.cooldown_until.is_some() || row.backoff_level != 0 || row.consecutive_failures != 0
}

/// A key that just served a request is healthy: clear its cooldown, reset the
/// escalation and the failure count.
///
/// Without this a key that hit one 429 would keep its `backoff_level` forever and
/// escalate straight to a 300 s cooldown on its next single 429.
///
/// HYP-492: when [`Candidate::needs_reset`] is false the key is already clean
/// and this returns without touching the database. Callers pass the flag the
/// selection computed, not a fresh read.
///
/// It deliberately **leaves `consecutive_use_count` alone**. That counter is the
/// round-robin cursor and [`select_in`] is its only writer: it stamps the key it
/// picks and resets the count to 1 when it wraps. Resetting the counter here as
/// well would cap it at 1 forever, and `choose_round_robin` would then keep the
/// same key for every request whenever `key_sticky_limit >= 2` — which is the
/// **default** of 3 (`migrations/0003_provider_keys.sql`).
pub async fn record_success(
    state: &AppState,
    key_id: i64,
    needs_reset: bool,
    now_ms: i64,
) -> Result<(), sqlx::Error> {
    if !needs_reset {
        return Ok(());
    }
    sqlx::query(
        "UPDATE provider_key \
            SET cooldown_until = NULL, backoff_level = 0, consecutive_failures = 0, \
                updated_at = ?2 \
          WHERE id = ?1",
    )
    .bind(key_id)
    .bind(now_ms)
    .execute(&state.pool)
    .await?;
    Ok(())
}

/// The key's pool settings, read from the provider row.
///
/// Returned by `route`'s query in the proxy; kept here so the routing module owns
/// the mapping from the two `provider` columns.
pub fn pool_from_row(strategy: &str, sticky_limit: i64, provider_id: i64) -> KeyPool {
    KeyPool {
        provider_id,
        strategy: KeyStrategy::parse(strategy),
        sticky_limit: sticky_limit.clamp(1, 100),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: i64, last_used_at: Option<i64>, consecutive: i64) -> PoolRow {
        PoolRow {
            id,
            uid: format!("uid-{id}"),
            aad_kind: "provider_key_uid".to_string(),
            api_key_cipher: String::new(),
            api_key_last4: format!("{id:04}"),
            priority: id * 10,
            consecutive_use_count: consecutive,
            backoff_level: 0,
            consecutive_failures: 0,
            cooldown_until: None,
            last_used_at,
        }
    }

    #[test]
    fn unknown_strategies_are_conservative() {
        assert_eq!(KeyStrategy::parse("round_robin"), KeyStrategy::RoundRobin);
        assert_eq!(KeyStrategy::parse("fill_first"), KeyStrategy::FillFirst);
        assert_eq!(KeyStrategy::parse("random"), KeyStrategy::FillFirst);
        assert_eq!(KeyStrategy::parse(""), KeyStrategy::FillFirst);
    }

    #[test]
    fn fill_first_ignores_last_used_at() {
        // Fill-first is `(priority, id)` — the order of *use* must not move it.
        // The rows are bound to a local so the `&PoolRow` slices outlive the call.
        let rows = [row(3, Some(300), 1), row(1, None, 0), row(2, Some(100), 1)];
        let mut available: Vec<&PoolRow> = rows.iter().collect();
        assert_eq!(choose_fill_first(&mut available).id, 1);
    }

    #[test]
    fn fill_first_respects_priority_before_id() {
        let mut low = row(2, None, 0);
        low.priority = 0;
        let mut high = row(1, None, 0);
        high.priority = 10;
        let rows = [high, low];
        let mut available: Vec<&PoolRow> = rows.iter().collect();
        assert_eq!(
            choose_fill_first(&mut available).id,
            2,
            "priority 0 wins over a smaller id"
        );
    }

    #[test]
    fn round_robin_keeps_a_key_until_its_sticky_limit() {
        // `sticky_limit = 2`: the freshly used key (id 2, count 1) is kept.
        let rows = [row(1, None, 0), row(2, Some(100), 1)];
        let mut available: Vec<&PoolRow> = rows.iter().collect();
        assert_eq!(choose_round_robin(&mut available, 2).id, 2);
        // At the limit it advances to the least recently used key (id 1, never).
        let rows = [row(1, None, 0), row(2, Some(100), 2)];
        let mut available: Vec<&PoolRow> = rows.iter().collect();
        assert_eq!(choose_round_robin(&mut available, 2).id, 1);
    }

    #[test]
    fn round_robin_with_sticky_one_never_repeats_a_key() {
        // Three keys, `sticky_limit=1`: each pick after the first has count 1, so
        // the choice always moves to the least recently used key.
        let rows = [row(1, None, 0), row(2, Some(100), 1), row(3, Some(200), 1)];
        let mut available: Vec<&PoolRow> = rows.iter().collect();
        assert_eq!(choose_round_robin(&mut available, 1).id, 1);
        // After key 1 is used, key 2 (now the oldest stamp) is next.
        let rows = [
            row(1, Some(300), 1),
            row(2, Some(100), 1),
            row(3, Some(200), 1),
        ];
        let mut available: Vec<&PoolRow> = rows.iter().collect();
        assert_eq!(choose_round_robin(&mut available, 1).id, 2);
    }

    /// Drive the cursor protocol on an in-memory pool: choose, stamp, repeat.
    /// This is `select_in` minus the database, so the sequence spec §4 promises
    /// is asserted where a future edit to `record_success` would break it.
    fn picks(keys: usize, sticky_limit: i64, requests: usize, strategy: KeyStrategy) -> Vec<i64> {
        let mut pool: Vec<PoolRow> = (1..=keys as i64).map(|id| row(id, None, 0)).collect();
        let mut picks = Vec::new();
        let mut clock = 0;
        for _ in 0..requests {
            clock += 1;
            let chosen = {
                let mut available: Vec<&PoolRow> = pool.iter().collect();
                match strategy {
                    KeyStrategy::FillFirst => choose_fill_first(&mut available).id,
                    KeyStrategy::RoundRobin => choose_round_robin(&mut available, sticky_limit).id,
                }
            };
            let slot = pool
                .iter_mut()
                .find(|row| row.id == chosen)
                .expect("chosen");
            slot.consecutive_use_count =
                next_consecutive(slot.consecutive_use_count, sticky_limit, strategy);
            slot.last_used_at = Some(clock);
            picks.push(chosen);
        }
        picks
    }

    #[test]
    fn the_key_cursor_walks_sticky_limit_requests_per_key() {
        // Spec §4, verbatim: `sticky_limit = 2` over two keys is `0,0,1,1` and
        // then it wraps.
        assert_eq!(
            picks(2, 2, 6, KeyStrategy::RoundRobin),
            vec![1, 1, 2, 2, 1, 1]
        );
        // `sticky_limit = 1` never repeats a key.
        assert_eq!(
            picks(3, 1, 6, KeyStrategy::RoundRobin),
            vec![1, 2, 3, 1, 2, 3]
        );
        // The DDL default of 3 (`migrations/0003_provider_keys.sql`): every key
        // must still get its turn — this is the case B1 broke.
        assert_eq!(
            picks(3, 3, 9, KeyStrategy::RoundRobin),
            vec![1, 1, 1, 2, 2, 2, 3, 3, 3]
        );
        // `fill_first` never rotates, whatever the sticky limit says.
        assert_eq!(picks(3, 3, 4, KeyStrategy::FillFirst), vec![1, 1, 1, 1]);
    }

    #[test]
    fn a_sticky_limit_below_one_cannot_pin_the_pool() {
        // `pool_from_row` clamps to the DDL range, so a 0 read from an old row
        // can never make `next_consecutive` wrap on every request.
        let pool = pool_from_row("round_robin", 0, 1);
        assert_eq!(
            next_consecutive(0, pool.sticky_limit, pool.strategy),
            1,
            "first use of a fresh key"
        );
        assert_eq!(
            next_consecutive(1, pool.sticky_limit, pool.strategy),
            1,
            "at the limit the counter restarts"
        );
        assert_eq!(
            next_consecutive(7, 1, KeyStrategy::FillFirst),
            8,
            "fill-first keeps counting; the counter is unused there"
        );
    }

    #[test]
    fn a_cooling_key_is_not_ready_and_a_released_one_is() {
        let mut row = row(1, None, 0);
        row.cooldown_until = Some(1_000);
        assert!(!is_ready(&row, 999));
        assert!(is_ready(&row, 1_000), "cooldown expiry is inclusive");
        assert!(is_ready(&row, 1_001));
    }

    #[test]
    fn a_clean_key_needs_no_success_reset() {
        let mut clean = row(1, None, 0);
        assert!(!needs_reset(&clean), "cooldown/backoff/failures all clean");

        clean.cooldown_until = Some(1_000);
        assert!(
            needs_reset(&clean),
            "an expired cooldown still needs clearing"
        );
        clean.cooldown_until = None;

        clean.backoff_level = 1;
        assert!(needs_reset(&clean), "backoff escalation needs resetting");
        clean.backoff_level = 0;

        clean.consecutive_failures = 1;
        assert!(needs_reset(&clean), "a failure count needs clearing");
    }

    #[test]
    fn pool_settings_are_clamped_to_the_ddl_range() {
        let pool = pool_from_row("round_robin", 0, 7);
        assert_eq!(pool.sticky_limit, 1, "the DDL CHECK is 1..100");
        assert_eq!(pool.strategy, KeyStrategy::RoundRobin);
        let pool = pool_from_row("fill_first", 5_000, 7);
        assert_eq!(pool.sticky_limit, 100);
    }
}
