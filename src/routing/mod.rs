//! Routing engine — two tiers, one attempt loop (`docs/routing.md §3–§6`,
//! `docs/tasks.md §T10`).
//!
//! ```text
//! client --model="ds-flash"-->  ALIAS (model_alias)
//!                                  │  target_strategy: fallback | round_robin
//!                                  │  sticky_limit (requests held on one target)
//!                                  ▼  live targets, order (priority, id)
//!                             TARGET (model_alias_target) = (provider, model, price)
//!                                  │  inherits provider.key_strategy
//!                                  ▼  keys, order (priority, id) / last_used_at
//!                              KEY (provider_key) = one upstream credential
//!                                  │  cooldown_until / backoff_level / last_used_at
//!                                  ▼
//!                               upstream
//! ```
//!
//! Three modules, each owning one question:
//!
//! * [`classify`] — *what kind of failure is this, and what may we do next?*
//!   (`docs/routing.md §5`). Pure functions: no IO, so the retry matrix is
//!   unit-tested without a database.
//! * [`keys`] — *which key of this provider do we use, and what does a failure do
//!   to it?* Selection state (`last_used_at`, `consecutive_use_count`,
//!   `cooldown_until`) lives in SQLite, never in RAM, so round-robin survives a
//!   restart (`docs/routing.md §4`).
//! * [`targets`] — *which (provider, model) do we try, in what order, and where
//!   does the alias rotation cursor live?* Same rule: the cursor is a column
//!   (`model_alias.rotation_cursor`), updated in one `UPDATE … RETURNING`.
//!
//! Scope note: this module decides **what to try next**; it never sends a
//! request. The attempt loop that consumes these decisions is
//! `crate::proxy::attempts`.

pub mod classify;
pub mod keys;
pub mod targets;

/// One failed attempt, as recorded in `usage_log.attempt_trail`
/// (`docs/routing.md §7.1`).
///
/// The shape is deliberately narrow — **no** request body, no header, no key
/// material, only the last four characters of the key hint. A diagnostic column
/// must never become a second copy of the secret or the prompt.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct AttemptEntry {
    /// 1-based attempt number within the client request.
    pub n: i64,
    /// `model_alias_target.id` the attempt went to.
    pub target_id: i64,
    /// Provider name (not the base URL: a URL can embed a token).
    pub provider: String,
    /// `provider_key.api_key_last4`, the same hint `usage_log` carries.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_hint: Option<String>,
    /// Upstream model the attempt asked for.
    pub model: String,
    /// HTTP status the upstream answered, when it answered at all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<i64>,
    /// `docs/routing.md §5` class name.
    pub class: &'static str,
    /// Wall time of the attempt, milliseconds.
    pub latency_ms: i64,
    /// Cooldown the failure put on the key (0 = none).
    pub cooldown_ms: i64,
}

/// Serialise a trail for `usage_log.attempt_trail`.
///
/// `None` when nothing failed (the DDL says the column is NULL for
/// `attempt_count = 1`), and capped at [`MAX_TRAIL`] entries: the tail of a long
/// chain is what explains the final answer, so the **first** entries are dropped.
pub fn trail_json(entries: &[AttemptEntry]) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    let start = entries.len().saturating_sub(MAX_TRAIL);
    serde_json::to_string(&entries[start..]).ok()
}

/// Upper bound from `docs/routing.md §7.1` (`attempt_trail` JSON holds ≤8).
pub const MAX_TRAIL: usize = 8;

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(n: i64) -> AttemptEntry {
        AttemptEntry {
            n,
            target_id: n,
            provider: "deepseek".to_string(),
            key_hint: None,
            model: "deepseek-chat".to_string(),
            status: Some(429),
            class: "key_rate_limited",
            latency_ms: 10,
            cooldown_ms: 4_000,
        }
    }

    #[test]
    fn no_failure_means_no_trail() {
        assert_eq!(trail_json(&[]), None, "attempt_count=1 must store NULL");
    }

    #[test]
    fn the_trail_is_capped_and_keeps_the_newest_entries() {
        let entries: Vec<AttemptEntry> = (1..=12).map(entry).collect();
        let json = trail_json(&entries).expect("some trail");
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
        let list = parsed.as_array().expect("an array");
        assert_eq!(list.len(), MAX_TRAIL);
        assert_eq!(list[0]["n"], 5, "the first four entries are dropped");
        assert_eq!(list[MAX_TRAIL - 1]["n"], 12);
    }

    #[test]
    fn a_trail_never_carries_key_material() {
        let json = trail_json(&[entry(1)]).expect("some trail");
        assert!(!json.contains("Bearer"), "{json}");
        assert!(!json.contains("sk-"), "{json}");
        assert!(!json.contains("messages"), "no request body: {json}");
    }
}
