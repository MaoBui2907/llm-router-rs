//! Target tier — which `(provider, upstream_model)` an alias should try, in what
//! order (`docs/routing.md §3`, `docs/tasks.md §T10` AC-3/AC-4).
//!
//! # Where the round-robin cursor lives
//!
//! `model_alias.rotation_cursor` + `rotation_served`. The cursor is an index into
//! the live-target list ordered by `(priority, id)`, and `rotation_served` counts
//! the requests already served while holding that index (that is what
//! `sticky_limit` limits).
//!
//! Both are advanced by **one** `UPDATE … RETURNING` statement — read-modify-write
//! in a single statement, so no in-process mutex is needed and two concurrent
//! requests cannot both read "cursor 0" and both advance it to 1. The state
//! survives a restart because it is a row, not a `Map` (the deliberate departure
//! from 9router's `comboRotationState`, `docs/routing.md §3`).
//!
//! # `fallback` versus `round_robin`
//!
//! * `fallback` — always start at the smallest `(priority, id)`. Predictable, and
//!   the best default for prompt caching. No cursor is read or written.
//! * `round_robin` — start at `rotation_cursor`, hold it for `sticky_limit`
//!   requests, then advance. Wraps around; the wrap resets `rotation_served` so
//!   the sticky window applies to each position equally.

use sqlx::FromRow;

use crate::state::AppState;

/// One routable `(provider, model)` of an alias, with everything the attempt loop
/// needs to call it.
#[derive(Debug, Clone, FromRow)]
pub struct Target {
    pub id: i64,
    pub provider_id: i64,
    pub provider_uid: String,
    pub provider_name: String,
    pub base_url: String,
    pub auth_kind: String,
    pub key_strategy: String,
    pub key_sticky_limit: i64,
    pub upstream_model: String,
    pub price_in: i64,
    pub price_cached_in: Option<i64>,
    pub price_out: i64,
    pub extra_headers_json: String,
    /// `model_alias.plane` of the alias this target belongs to (`0005`, HYP-413).
    ///
    /// Carried per target because it decides **which upstream path** the attempt
    /// loop calls (`/chat/completions` vs `/systemone`) and whether the request
    /// body's `model` is patched to `upstream_model`. It is a stored column, never
    /// inferred from the endpoint the client called: the alias says what it is.
    pub plane: String,
}

impl Target {
    pub fn prices(&self) -> crate::cost::Prices {
        crate::cost::Prices::new(self.price_in, self.price_cached_in, self.price_out)
    }

    /// The upstream path for this target's plane, appended to `provider.base_url`.
    ///
    /// The `base_url` already carries the version prefix (`/v1`, `/api/v1`, …), so
    /// this is only the endpoint tail — see `docs/providers.md:41`. Branching on the
    /// stored plane (not on which upstream the provider happens to be, and not on the
    /// alias name) is what keeps one attempt loop serving both shapes.
    pub fn endpoint_path(&self) -> &'static str {
        match self.plane.as_str() {
            "decision" => "/systemone",
            _ => "/chat/completions",
        }
    }

    /// Whether this target sends an `Authorization` header at all
    /// (`docs/providers.md §4.1`): only a `bearer` provider does.
    pub fn needs_key(&self) -> bool {
        self.auth_kind == "bearer"
    }
}

/// Live targets of an alias in `(priority, id)` order.
///
/// A target is routable when the target itself is live and the provider behind it
/// is live (`docs/routing.md §3`): a disabled or archived row on either side is
/// skipped and does **not** count as an attempt — nothing is sent upstream for it.
pub async fn live_targets(
    state: &AppState,
    alias_id: i64,
    plane: &str,
) -> Result<Vec<Target>, sqlx::Error> {
    // HYP-485: wall time of the alias + target list SELECT on the request log.
    crate::timing::timed(
        crate::timing::Wait::SelectTargets,
        live_targets_inner(state, alias_id, plane),
    )
    .await
}

async fn live_targets_inner(
    state: &AppState,
    alias_id: i64,
    plane: &str,
) -> Result<Vec<Target>, sqlx::Error> {
    if let Some(rows) = state.hot_cache.targets(alias_id, plane) {
        return Ok(rows);
    }
    // `a.plane = ?2` **and** the matching provider capability: an alias on the
    // decision plane that points at an LLM-only provider is a configuration the
    // admin API refuses (`plane_mismatch`), and if one ever reaches the data plane
    // (hand-edited row, capability toggled off after the alias existed) it must
    // fall out here as "no live target" instead of being sent to a `/systemone`
    // path the provider does not serve.
    let rows: Vec<Target> = sqlx::query_as(
        "SELECT t.id, t.provider_id, p.uid AS provider_uid, p.name AS provider_name, \
                p.base_url, p.auth_kind, p.key_strategy, p.key_sticky_limit, \
                t.upstream_model, \
                t.price_in_micro_per_mtok AS price_in, \
                t.price_cached_in_micro_per_mtok AS price_cached_in, \
                t.price_out_micro_per_mtok AS price_out, \
                p.extra_headers_json, a.plane AS plane \
           FROM model_alias_target t \
           JOIN model_alias a ON a.id = t.model_alias_id \
           JOIN provider p ON p.id = t.provider_id \
          WHERE t.model_alias_id = ?1 AND a.plane = ?2 \
            AND t.archived_at IS NULL AND t.enabled = 1 \
            AND p.archived_at IS NULL AND p.enabled = 1 \
            AND ((?2 = 'decision' AND p.supports_decision = 1) \
              OR (?2 <> 'decision' AND p.supports_llm = 1)) \
          ORDER BY t.priority, t.id",
    )
    .bind(alias_id)
    .bind(plane)
    .fetch_all(&state.pool)
    .await?;
    state.hot_cache.put_targets(alias_id, plane, rows.clone());
    Ok(rows)
}

/// How the alias rotates its targets (`docs/routing.md §3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetStrategy {
    Fallback,
    RoundRobin,
}

impl TargetStrategy {
    /// Unknown values fall back to `fallback`, which is also the DDL default.
    pub fn parse(raw: &str) -> Self {
        match raw {
            "round_robin" => TargetStrategy::RoundRobin,
            _ => TargetStrategy::Fallback,
        }
    }
}

/// The target list the attempt loop should walk, and where in it to start.
///
/// The returned vector is already rotated, i.e. `targets[start]` is the first one
/// to try and the rest follow in rotation order. For `fallback` it is the plain
/// `(priority, id)` order and the cursor is untouched.
pub async fn attempt_order(
    state: &AppState,
    alias_id: i64,
    strategy: TargetStrategy,
    sticky_limit: i64,
    targets: Vec<Target>,
) -> Result<Vec<Target>, sqlx::Error> {
    if strategy == TargetStrategy::Fallback || targets.len() <= 1 {
        // `fallback` is stateless: nothing to read, nothing to write. Clearing the
        // cursor here would make switching back and forth between strategies
        // unpredictable, so it is left alone.
        return Ok(targets);
    }

    let start = advance_cursor(state, alias_id, targets.len(), sticky_limit.clamp(1, 100)).await?;
    Ok(rotate(targets, start))
}

/// Advance (or hold) the rotation cursor and return the index to start at.
///
/// One statement, so the read and the write cannot be interleaved by another
/// request: `rotation_served` is incremented unless it has reached
/// `sticky_limit`, in which case the cursor wraps and the count restarts at 1.
async fn advance_cursor(
    state: &AppState,
    alias_id: i64,
    live_count: usize,
    sticky_limit: i64,
) -> Result<usize, sqlx::Error> {
    // `?3` is the number of live targets: a cursor left behind by a target that
    // has since been archived (or added) must be wrapped, not trusted. Every SET
    // expression reads the *old* row, so `rotation_served >= ?2` compares the
    // count of requests already served at the current cursor — the definition
    // `sticky_limit` is written in (`docs/routing.md §3`).
    let row: Option<(i64, i64)> = sqlx::query_as(
        "UPDATE model_alias \
            SET rotation_cursor = CASE \
                    WHEN rotation_served >= ?2 THEN (rotation_cursor + 1) % ?3 \
                    ELSE rotation_cursor % ?3 \
                END, \
                rotation_served = CASE \
                    WHEN rotation_served >= ?2 THEN 1 \
                    ELSE rotation_served + 1 \
                END \
          WHERE id = ?1 \
        RETURNING rotation_cursor, rotation_served",
    )
    .bind(alias_id)
    .bind(sticky_limit)
    .bind(i64::try_from(live_count).unwrap_or(1))
    .fetch_optional(&state.pool)
    .await?;

    // The alias row can be gone (deleted between resolve and route): start at the
    // first target rather than failing the request.
    let Some((cursor, _served)) = row else {
        return Ok(0);
    };
    Ok(usize::try_from(cursor).unwrap_or(0) % live_count)
}

fn rotate<T>(mut targets: Vec<T>, start: usize) -> Vec<T> {
    if start == 0 || start >= targets.len() {
        return targets;
    }
    let mut head = targets.split_off(start);
    head.append(&mut targets);
    head
}

/// Remember which failure the target last produced, so the dashboard can show
/// "this mapping is broken" without reading the trailer of every request
/// (`model_alias_target.last_error_code`).
///
/// Advisory only: routing never reads it back, so a stale value cannot steer a
/// request.
pub async fn record_error(
    state: &AppState,
    target_id: i64,
    class: &str,
    now_ms: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE model_alias_target SET last_error_code = ?2, last_error_at = ?3 WHERE id = ?1",
    )
    .bind(target_id)
    .bind(class)
    .bind(now_ms)
    .execute(&state.pool)
    .await?;
    Ok(())
}

/// Snapshot of the rotation state, for tests and the dashboard.
pub async fn rotation_state(state: &AppState, alias_id: i64) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as("SELECT rotation_cursor, rotation_served FROM model_alias WHERE id = ?1")
        .bind(alias_id)
        .fetch_one(&state.pool)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_target_strategies_default_to_fallback() {
        assert_eq!(
            TargetStrategy::parse("round_robin"),
            TargetStrategy::RoundRobin
        );
        assert_eq!(TargetStrategy::parse("fallback"), TargetStrategy::Fallback);
        assert_eq!(TargetStrategy::parse("random"), TargetStrategy::Fallback);
    }

    #[test]
    fn rotation_wraps_around_the_list() {
        assert_eq!(rotate(vec![0, 1, 2], 0), vec![0, 1, 2]);
        assert_eq!(rotate(vec![0, 1, 2], 1), vec![1, 2, 0]);
        assert_eq!(rotate(vec![0, 1, 2], 2), vec![2, 0, 1]);
    }

    #[test]
    fn a_stale_cursor_is_harmless() {
        // A cursor left at 5 when only 2 targets are live must not panic or drop
        // any target.
        assert_eq!(rotate(vec![0, 1], 5), vec![0, 1]);
    }

    #[test]
    fn sticky_two_holds_each_target_for_two_requests() {
        // The pure part of the rule, mirroring the SQL CASE above: with
        // `sticky_limit = 2` and 3 targets the cursor sequence is
        // 0,0,1,1,2,2 — the sequence `tests/routing.rs` proves against the DB.
        let sticky_limit = 2;
        let mut cursor = 0;
        let mut served = 0;
        let mut sequence = Vec::new();
        for _ in 0..6 {
            // The same CASE the SQL runs: advance when the current position has
            // already served `sticky_limit` requests, then count this one.
            if served >= sticky_limit {
                cursor = (cursor + 1) % 3;
                served = 0;
            }
            served += 1;
            sequence.push(cursor);
        }
        assert_eq!(sequence, vec![0, 0, 1, 1, 2, 2]);
    }
}
