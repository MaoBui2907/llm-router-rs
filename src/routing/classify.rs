//! Failure classification and cooldown policy (`docs/routing.md §5`).
//!
//! Two questions that look like one, and must stay separate — this split is the
//! part worth copying from 9router (`open-sse/services/accountFallback.js`):
//!
//! * **Is this key broken?** → put it in cooldown, try another key.
//! * **Is this request able to travel past this target?** → maybe the mapping is
//!   wrong (`404`) or the body is invalid (`400`); another key of the same
//!   provider would fail identically, so go straight to the next target.
//!
//! Everything here is a pure function of the status / transport error, so the
//! retry matrix is provable without a mock server. The hard safety rule is
//! `Aborted`: a timeout, or any error after the first byte reached the client,
//! must never be retried — a non-idempotent `POST /v1/chat/completions` might
//! have already been billed (`docs/spec.md §9` decision 14, narrowed exactly as
//! `docs/routing.md §5.1` describes).

use axum::http::header::RETRY_AFTER;
use axum::http::HeaderMap;

/// `401` — the credential is wrong.
pub const KEY_INVALID_COOLDOWN_MS: i64 = 600_000;
/// `403` — the credential is understood but not allowed.
pub const KEY_FORBIDDEN_COOLDOWN_MS: i64 = 600_000;
/// `402` — payment required: the key needs operator attention.
pub const PAYMENT_REQUIRED_COOLDOWN_MS: i64 = 1_800_000;
/// `5xx` — the provider is unhealthy; short cooldown, try a sibling key.
pub const UPSTREAM_FAULT_COOLDOWN_MS: i64 = 60_000;
/// TCP/TLS/DNS never completed — the request provably never left.
pub const CONNECT_FAILED_COOLDOWN_MS: i64 = 30_000;
/// Key cannot be decrypted / static header broken: needs a human.
pub const CONFIG_COOLDOWN_MS: i64 = 3_600_000;
/// `429` exponential base: `2 s × 2^(level-1)`.
pub const RATE_LIMIT_BASE_COOLDOWN_MS: i64 = 2_000;
/// `429` exponential ceiling without `Retry-After`.
pub const RATE_LIMIT_MAX_COOLDOWN_MS: i64 = 300_000;
/// Ceiling for an upstream-supplied `Retry-After`.
pub const RATE_LIMIT_RETRY_AFTER_MAX_MS: i64 = 1_800_000;
/// `provider_key.backoff_level` ceiling (matches the DDL CHECK).
pub const MAX_BACKOFF_LEVEL: i64 = 15;

/// One row of the `docs/routing.md §5` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    KeyInvalid,
    KeyForbidden,
    KeyRateLimited,
    /// The provider does not serve this model — the mapping is wrong, the key is
    /// healthy.
    ModelUnsupported,
    /// The upstream rejected the body itself.
    RequestInvalid,
    UpstreamFault,
    ConnectFailed,
    /// Timeout, or a failure after bytes reached the client: never retried.
    Aborted,
    /// Router-side configuration problem (undecryptable key or header).
    Config,
}

impl Class {
    /// The stable string written to `usage_log.attempt_trail` and logs.
    pub fn as_str(self) -> &'static str {
        match self {
            Class::KeyInvalid => "key_invalid",
            Class::KeyForbidden => "key_forbidden",
            Class::KeyRateLimited => "key_rate_limited",
            Class::ModelUnsupported => "model_unsupported",
            Class::RequestInvalid => "request_invalid",
            Class::UpstreamFault => "upstream_fault",
            Class::ConnectFailed => "connect_failed",
            Class::Aborted => "aborted",
            Class::Config => "config",
        }
    }

    /// Whether the next key of the **same** provider is worth trying.
    pub fn try_next_key(self) -> bool {
        matches!(
            self,
            Class::KeyInvalid
                | Class::KeyForbidden
                | Class::KeyRateLimited
                | Class::UpstreamFault
                | Class::ConnectFailed
                | Class::Config
        )
    }

    /// Whether the next **target** is worth trying. Only `aborted` stops the
    /// whole request: a timeout does not prove the upstream skipped the work, so
    /// another target could double-charge.
    pub fn try_next_target(self) -> bool {
        !matches!(self, Class::Aborted)
    }
}

/// What one failure implies for the key and for the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Effects {
    pub class: Class,
    /// Cooldown to apply to the key that failed, absolute duration in ms.
    pub cooldown_ms: Option<i64>,
    /// `429` only: increment `provider_key.backoff_level` (capped).
    pub bump_backoff: bool,
}

impl Effects {
    fn new(class: Class, cooldown_ms: Option<i64>) -> Self {
        Self {
            class,
            cooldown_ms,
            bump_backoff: false,
        }
    }
}

/// Classify an upstream HTTP response (`docs/routing.md §5`).
///
/// `backoff_level` is the failing key's current level, so a repeated `429`
/// escalates: 2 s, 4 s, 8 s, … up to [`RATE_LIMIT_MAX_COOLDOWN_MS`]. An
/// upstream `Retry-After` always wins over the exponential guess, but is capped
/// so one hostile value cannot park a key for a day.
pub fn classify_status(status: u16, retry_after_secs: Option<i64>, backoff_level: i64) -> Effects {
    match status {
        401 => Effects::new(Class::KeyInvalid, Some(KEY_INVALID_COOLDOWN_MS)),
        402 => Effects::new(Class::KeyForbidden, Some(PAYMENT_REQUIRED_COOLDOWN_MS)),
        403 => Effects::new(Class::KeyForbidden, Some(KEY_FORBIDDEN_COOLDOWN_MS)),
        404 | 406 => Effects::new(Class::ModelUnsupported, None),
        400 | 413 | 415 | 422 => Effects::new(Class::RequestInvalid, None),
        429 => Effects {
            class: Class::KeyRateLimited,
            cooldown_ms: Some(rate_limit_cooldown_ms(backoff_level, retry_after_secs)),
            bump_backoff: true,
        },
        500..=599 => Effects::new(Class::UpstreamFault, Some(UPSTREAM_FAULT_COOLDOWN_MS)),
        // Any other 4xx is still "this request will not work here" — no key
        // cooldown (the key is fine), and the loop moves to the next target.
        400..=499 => Effects::new(Class::RequestInvalid, None),
        // Unreachable in practice: `>= 400` is the only caller contract.
        _ => Effects::new(Class::UpstreamFault, Some(UPSTREAM_FAULT_COOLDOWN_MS)),
    }
}

/// [`classify_status`] for a real response, where the body can tell a provider
/// `403` ("this credential is blocked") from an edge `403` (WAF/Cloudflare
/// interstitial such as `error code: 1010`).
///
/// Only the provider's own JSON error makes the key the suspect. An edge block
/// is infrastructure: the key stays usable, so no 10-minute cooldown — one
/// client with an unusual `User-Agent` must not park the only key of a provider
/// and answer `429 all_keys_cooling` to everyone else.
pub fn classify_response(
    status: u16,
    retry_after_secs: Option<i64>,
    backoff_level: i64,
    provider_error_body: bool,
) -> Effects {
    if status == 403 && !provider_error_body {
        return Effects::new(Class::UpstreamFault, None);
    }
    classify_status(status, retry_after_secs, backoff_level)
}

/// Cooldown for a `429` (`docs/routing.md §5`).
pub fn rate_limit_cooldown_ms(backoff_level: i64, retry_after_secs: Option<i64>) -> i64 {
    match retry_after_secs {
        Some(secs) => secs
            .saturating_mul(1_000)
            .clamp(1_000, RATE_LIMIT_RETRY_AFTER_MAX_MS),
        None => {
            // `2 s × 2^(level-1)`, doubling from the key's current level. Clamped
            // before the shift so a corrupt level cannot overflow.
            let level = backoff_level.clamp(1, 8);
            (RATE_LIMIT_BASE_COOLDOWN_MS << (level - 1)).min(RATE_LIMIT_MAX_COOLDOWN_MS)
        }
    }
}

/// Classify a transport failure.
///
/// * timeout or read error → [`Class::Aborted`] — never retried.
/// * connect/TLS/DNS failure → [`Class::ConnectFailed`] — the request never
///   reached the upstream, so a sibling key/target is safe.
pub fn classify_transport(is_connect: bool) -> Effects {
    if is_connect {
        Effects::new(Class::ConnectFailed, Some(CONNECT_FAILED_COOLDOWN_MS))
    } else {
        Effects::new(Class::Aborted, None)
    }
}

/// A key (or a static header) that cannot be decrypted.
pub fn classify_config() -> Effects {
    Effects::new(Class::Config, Some(CONFIG_COOLDOWN_MS))
}

/// `Retry-After` in whole seconds.
///
/// Only the delta-seconds form is honoured; the HTTP-date form is ignored rather
/// than guessed, because a clock skew between router and provider would
/// otherwise park a good key for an arbitrary time.
pub fn parse_retry_after(headers: &HeaderMap) -> Option<i64> {
    headers
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|secs| *secs >= 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_table_matches_section_5() {
        let cases = [
            (401, Class::KeyInvalid, Some(KEY_INVALID_COOLDOWN_MS), false),
            (
                402,
                Class::KeyForbidden,
                Some(PAYMENT_REQUIRED_COOLDOWN_MS),
                false,
            ),
            (
                403,
                Class::KeyForbidden,
                Some(KEY_FORBIDDEN_COOLDOWN_MS),
                false,
            ),
            (404, Class::ModelUnsupported, None, false),
            (406, Class::ModelUnsupported, None, false),
            (400, Class::RequestInvalid, None, false),
            (422, Class::RequestInvalid, None, false),
            (
                429,
                Class::KeyRateLimited,
                Some(RATE_LIMIT_BASE_COOLDOWN_MS),
                true,
            ),
            (
                500,
                Class::UpstreamFault,
                Some(UPSTREAM_FAULT_COOLDOWN_MS),
                false,
            ),
            (
                503,
                Class::UpstreamFault,
                Some(UPSTREAM_FAULT_COOLDOWN_MS),
                false,
            ),
        ];
        for (status, class, cooldown, bump) in cases {
            let effects = classify_status(status, None, 1);
            assert_eq!(effects.class, class, "status {status}");
            assert_eq!(effects.cooldown_ms, cooldown, "status {status}");
            assert_eq!(effects.bump_backoff, bump, "status {status}");
        }
    }

    #[test]
    fn model_and_request_errors_do_not_burn_the_key_but_do_move_target() {
        for status in [404, 406, 400, 413, 415, 422] {
            let effects = classify_status(status, None, 1);
            assert_eq!(effects.cooldown_ms, None, "{status} must not cool the key");
            assert!(
                !effects.class.try_next_key(),
                "{status}: a sibling key would fail identically"
            );
            assert!(
                effects.class.try_next_target(),
                "{status}: next target is fine"
            );
        }
    }

    #[test]
    fn a_429_honours_retry_after_and_escalates_without_it() {
        assert_eq!(
            rate_limit_cooldown_ms(1, Some(7)),
            7_000,
            "AC-5: cooldown is at least the upstream's Retry-After"
        );
        assert_eq!(
            rate_limit_cooldown_ms(1, Some(99_999)),
            RATE_LIMIT_RETRY_AFTER_MAX_MS,
            "a hostile Retry-After is capped"
        );
        assert_eq!(rate_limit_cooldown_ms(1, None), 2_000);
        assert_eq!(rate_limit_cooldown_ms(2, None), 4_000);
        assert_eq!(rate_limit_cooldown_ms(3, None), 8_000);
        // The level is clamped at 8 before the shift, so the ladder tops out at
        // 2 s × 2^7 = 256 s and never overflows — a corrupt level cannot park a
        // key for longer than the ladder allows.
        assert_eq!(rate_limit_cooldown_ms(8, None), 256_000);
        assert_eq!(rate_limit_cooldown_ms(15, None), 256_000);
    }

    #[test]
    fn a_timeout_is_aborted_and_never_retried() {
        let effects = classify_transport(false);
        assert_eq!(effects.class, Class::Aborted);
        assert_eq!(
            effects.cooldown_ms, None,
            "a timeout is not the key's fault"
        );
        assert!(!effects.class.try_next_key());
        assert!(
            !effects.class.try_next_target(),
            "AC-6: a timeout stops the request"
        );
    }

    #[test]
    fn a_refused_connect_may_move_on() {
        let effects = classify_transport(true);
        assert_eq!(effects.class, Class::ConnectFailed);
        assert_eq!(effects.cooldown_ms, Some(CONNECT_FAILED_COOLDOWN_MS));
        assert!(effects.class.try_next_key());
        assert!(effects.class.try_next_target());
    }

    #[test]
    fn retry_after_only_accepts_delta_seconds() {
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, "7".parse().unwrap());
        assert_eq!(parse_retry_after(&headers), Some(7));

        headers.insert(
            RETRY_AFTER,
            "Wed, 21 Oct 2015 07:28:00 GMT".parse().unwrap(),
        );
        assert_eq!(
            parse_retry_after(&headers),
            None,
            "the HTTP-date form is deliberately ignored"
        );

        headers.insert(RETRY_AFTER, "-3".parse().unwrap());
        assert_eq!(parse_retry_after(&headers), None);
    }
}
