//! The attempt loop — walk targets, then keys, and decide what the client sees
//! (`docs/routing.md §6`, `docs/tasks.md §T10`).
//!
//! One client request becomes 1..`ROUTER_MAX_ATTEMPTS` upstream attempts, each on
//! a distinct `(target, key)` pair:
//!
//! ```text
//! for target in targets:                 # alias tier, §3
//!     for key in keys(target):           # provider tier, §4
//!         if attempts >= ROUTER_MAX_ATTEMPTS or past the deadline: stop
//!         send; 2xx → win
//!         classify(§5) → cooldown the key, record the failure, decide next
//! ```
//!
//! Rules that the loop, and only the loop, is responsible for:
//!
//! * a `(target, key)` pair is attempted at most once per request — the same
//!   bytes going to the same credential twice is exactly the double-charge
//!   `docs/spec.md §9` forbids;
//! * `aborted` (timeout / read failure) stops everything and is never retried;
//! * `model_unsupported` / `request_invalid` skip the rest of that provider's
//!   keys — a sibling key would fail identically;
//! * running out of keys inside one target is not an error: the next target is
//!   tried, and only when every target has been walked does the request fail.
//!
//! The module returns either a winning upstream response (to be streamed,
//! settled and logged by the caller) or the failure to answer with. It performs
//! **no** quota or `usage_log` work: those stay in one place, for one row per
//! client request (`docs/routing.md §8`).

use std::time::Instant;

use axum::body::Bytes;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use sqlx::FromRow;
use uuid::Uuid;

use crate::proxy::{
    connection_listed, is_event_stream, is_hop_by_hop, is_json_error_body, Fetched, UpstreamFault,
    UpstreamResponse,
};
use crate::routing::classify::{self, Class};
use crate::routing::keys::{self, SelectError};
use crate::routing::targets::{self, TargetStrategy};
use crate::routing::AttemptEntry;
use crate::state::AppState;

/// The one `User-Agent` every upstream request carries, whatever the client sent.
pub const ROUTER_USER_AGENT: &str = concat!("rs-router/", env!("CARGO_PKG_VERSION"));

/// The two planes this router serves (HYP-408): the OpenAI-shaped LLM plane
/// (`POST /v1/chat/completions`) and the System One decision plane
/// (`POST /v1/systemone`).
///
/// The value **is** `model_alias.plane` / `provider.supports_*` (`0005`) — the same
/// strings, so "does this alias belong to the plane that was called" is one
/// comparison and not a second mapping table that can drift.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Plane {
    Llm,
    Decision,
}

impl Plane {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Plane::Llm => "llm",
            Plane::Decision => "decision",
        }
    }

    /// The client-facing endpoint of this plane, for error messages.
    pub(crate) fn endpoint(self) -> &'static str {
        match self {
            Plane::Llm => "POST /v1/chat/completions",
            Plane::Decision => "POST /v1/systemone",
        }
    }
}

/// The alias a request resolved to, before its targets are loaded.
#[derive(Debug, Clone, FromRow)]
pub(crate) struct Alias {
    pub(crate) id: i64,
    pub(crate) alias: String,
    pub(crate) enabled: bool,
    pub(crate) archived: bool,
    pub(crate) target_strategy: String,
    pub(crate) sticky_limit: i64,
    /// `model_alias.plane` (`0005`). Read back so the attempt loop patches the body
    /// and picks the upstream path from the stored plane, never from the route.
    pub(crate) plane: String,
}

impl Alias {
    pub(crate) fn plane(&self) -> Plane {
        match self.plane.as_str() {
            "decision" => Plane::Decision,
            _ => Plane::Llm,
        }
    }
}

/// Resolve `body.model` to a live alias row **on the requested plane**.
///
/// An archived alias is invisible (404, as before). A disabled one is resolved so
/// the caller can answer `403 provider_disabled` — same status the pre-routing
/// code gave when the single provider was disabled.
///
/// The plane filter is what makes two planes safe to share one namespace: since
/// `0005` `ux_model_alias_live` is `(alias, plane)`, so the same name may exist on
/// both planes and each endpoint must resolve only its own.
///
/// Without the filter, `fetch_optional` returns whichever row SQLite reaches first
/// — creating a decision alias named `flash` would break the LLM alias `flash` that
/// was working a minute earlier (the regression HYP-412 found and pinned). The
/// mirror direction is HYP-413: `/v1/systemone` resolving the LLM row would send a
/// System One body to `/chat/completions`.
pub(crate) async fn resolve_alias(
    state: &AppState,
    alias: &str,
    plane: Plane,
) -> Result<Option<Alias>, sqlx::Error> {
    sqlx::query_as(
        "SELECT a.id, a.alias, a.enabled AS enabled, \
                (a.archived_at IS NOT NULL) AS archived, \
                a.target_strategy, a.sticky_limit, a.plane \
           FROM model_alias a \
          WHERE a.alias = ?1 AND a.plane = ?2 AND a.archived_at IS NULL",
    )
    .bind(alias)
    .bind(plane.as_str())
    .fetch_optional(&state.pool)
    .await
}

/// Whether `alias` exists at all, on **either** plane.
///
/// Only used to tell `404 model_not_found` (nothing is configured under this name)
/// from `400 plane_mismatch` (the name is configured, just not on this endpoint).
/// One extra `SELECT 1` on the 404 path only — the happy path never calls it.
pub(crate) async fn alias_exists_anywhere(
    state: &AppState,
    alias: &str,
) -> Result<Option<Plane>, sqlx::Error> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT plane FROM model_alias \
          WHERE alias = ?1 AND archived_at IS NULL ORDER BY id",
    )
    .bind(alias)
    .fetch_all(&state.pool)
    .await?;
    Ok(rows.first().map(|(plane,)| match plane.as_str() {
        "decision" => Plane::Decision,
        _ => Plane::Llm,
    }))
}

/// The pool key that served (or last failed) the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UsedKey {
    pub id: i64,
    /// `api_key_last4` — the only fragment that may be logged.
    pub hint: String,
}

/// A winning attempt: the response plus the pair that produced it.
pub(crate) struct Won {
    pub target: targets::Target,
    pub key: Option<UsedKey>,
    pub fetched: Fetched,
    pub attempts: i64,
    pub trail: Vec<AttemptEntry>,
}

/// Every attempt failed: the answer to send, plus what to log.
pub(crate) struct Failed {
    pub status: StatusCode,
    pub body: Bytes,
    pub headers: HeaderMap,
    pub error_code: String,
    /// Explicit `Retry-After` for the client, in seconds (`docs/routing.md §6.1`).
    pub retry_after_secs: Option<i64>,
    pub target: Option<targets::Target>,
    pub key: Option<UsedKey>,
    pub attempts: i64,
    pub trail: Vec<AttemptEntry>,
}

/// What the attempt loop produced.
pub(crate) enum Outcome {
    Won(Box<Won>),
    Failed(Box<Failed>),
}

/// How the last attempt failed, kept so the loop can render the final answer
/// (`docs/routing.md §6.1`) after it stops retrying.
enum LastFailure {
    Response {
        status: StatusCode,
        headers: HeaderMap,
        body: Bytes,
        error_code: Option<String>,
        retry_after_secs: Option<i64>,
    },
    /// A 5xx that is not a structured JSON error is infrastructure, not a model
    /// answer: answer `502` with our own body (as before T10).
    NonJsonServerError(StatusCode),
    /// `model_unsupported` / `request_invalid`: the body is useful to the client,
    /// so it is forwarded verbatim (established behaviour).
    Connect,
    Timeout,
    Read,
    Config(String),
}

struct Run<'a> {
    state: &'a AppState,
    /// Attempt order, already rotated for `round_robin`.
    ordered: Vec<targets::Target>,
    client_headers: &'a HeaderMap,
    body: &'a Bytes,
    request_id: Uuid,
    wants_stream: bool,
    started: Instant,
    /// The plane the alias belongs to. Decides the upstream path
    /// (`/chat/completions` vs `/systemone`) and whether `body.model` is patched.
    plane: Plane,
    /// The alias name the client asked for — the one value a decision body may
    /// change, and only to the target's `upstream_model`.
    requested_model: &'a str,
}

/// Walk targets and keys until one attempt answers 2xx or the budget is spent.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run(
    state: &AppState,
    alias: &Alias,
    live_targets: Vec<targets::Target>,
    client_headers: &HeaderMap,
    body: &Bytes,
    request_id: Uuid,
    wants_stream: bool,
    started: Instant,
    requested_model: &str,
) -> Outcome {
    let strategy = TargetStrategy::parse(&alias.target_strategy);
    let ordered =
        match targets::attempt_order(state, alias.id, strategy, alias.sticky_limit, live_targets)
            .await
        {
            Ok(ordered) => ordered,
            Err(error) => {
                return Outcome::Failed(Box::new(internal_failure(&error)));
            }
        };

    let mut run = Run {
        state,
        ordered,
        client_headers,
        body,
        request_id,
        wants_stream,
        started,
        plane: alias.plane(),
        requested_model,
    };
    run.execute().await
}

impl Run<'_> {
    async fn execute(&mut self) -> Outcome {
        let max_attempts = self.state.config.max_attempts;
        let deadline = self.started + self.state.config.retry_deadline;

        let mut attempts = 0i64;
        let mut failures: Vec<AttemptEntry> = Vec::new();
        let mut cooling_until: Option<i64> = None;
        // The client is told the **smallest** `Retry-After` any attempt produced
        // (`docs/routing.md §6.1`): the soonest moment one of the provider's keys
        // becomes usable again, not the delay of whichever attempt happened last.
        let mut min_retry_after = 0i64;
        let mut last: Option<(targets::Target, Option<UsedKey>)> = None;
        let mut last_failure: Option<LastFailure> = None;

        'targets: for target in std::mem::take(&mut self.ordered) {
            let mut tried: Vec<i64> = Vec::new();
            loop {
                if attempts >= max_attempts {
                    break 'targets;
                }
                if Instant::now() >= deadline {
                    // Out of wall-clock budget: answer with the last failure we
                    // already have, exactly as if the attempt cap had been hit.
                    break 'targets;
                }

                // --- key tier -------------------------------------------------
                let candidate = if target.needs_key() {
                    let pool = keys::pool_from_row(
                        &target.key_strategy,
                        target.key_sticky_limit,
                        target.provider_id,
                    );
                    // Always the *current* time: a chain can last up to
                    // `ROUTER_RETRY_DEADLINE_MS`, and a cooldown computed from the
                    // arrival time would be that much shorter than it says.
                    match keys::select(self.state, &pool, self.state.now(), &tried).await {
                        Ok(candidate) => {
                            tried.push(candidate.key.id);
                            Some(candidate)
                        }
                        Err(SelectError::AllCooling { retry_after_ms }) => {
                            // Remembered for the "nothing was ever attempted" answer
                            // below; it must **not** replace the failure of an
                            // attempt that did happen.
                            cooling_until = Some(match cooling_until {
                                Some(current) => current.min(retry_after_ms),
                                None => retry_after_ms,
                            });
                            if attempts == 0 {
                                last = Some((target.clone(), None));
                            }
                            break;
                        }
                        Err(SelectError::Empty) => {
                            if attempts == 0 {
                                last = Some((target.clone(), None));
                                last_failure = Some(LastFailure::Config(
                                    "provider chưa có key khả dụng".to_string(),
                                ));
                            }
                            break;
                        }
                        Err(SelectError::Database(message)) => {
                            tracing::error!(
                                request_id = %self.request_id,
                                provider = %target.provider_name,
                                error = %message,
                                "cannot read the provider key pool"
                            );
                            return Outcome::Failed(Box::new(internal_failure_str(&message)));
                        }
                    }
                } else {
                    None
                };

                // --- credential ------------------------------------------------
                let key = match &candidate {
                    Some(candidate) => match candidate.key.open(self.state, &target.provider_uid) {
                        Ok(secret) => Some((candidate, secret)),
                        Err(message) => {
                            // Undecryptable key: park it for an hour and try the
                            // next one — a human has to re-enter the credential.
                            let effects = classify::classify_config();
                            self.record_key_failure(candidate.key.id, effects).await;
                            failures.push(self.entry(
                                i64::try_from(failures.len() + 1).unwrap_or(1),
                                &target,
                                Some(&candidate.key_hint),
                                None,
                                Class::Config.as_str(),
                                0,
                                effects.cooldown_ms.unwrap_or(0),
                            ));
                            last = Some((target.clone(), None));
                            last_failure = Some(LastFailure::Config(message));
                            continue;
                        }
                    },
                    None => None,
                };

                attempts += 1;
                let used_key = candidate.as_ref().map(|candidate| UsedKey {
                    id: candidate.key.id,
                    hint: candidate.key_hint.clone(),
                });
                last = Some((target.clone(), used_key.clone()));

                let attempt_started = Instant::now();
                let sent = send_once(
                    self.state,
                    &target,
                    key.as_ref().map(|(_, secret)| secret.as_str()),
                    self.client_headers,
                    self.body,
                    self.request_id,
                    self.wants_stream,
                    self.plane,
                    self.requested_model,
                )
                .await;

                match sent {
                    Ok(response) => {
                        let status = StatusCode::from_u16(response.status().as_u16())
                            .unwrap_or(StatusCode::BAD_GATEWAY);

                        // A live SSE stream must not be read here at all.
                        if status.is_success()
                            && self.wants_stream
                            && response
                                .headers()
                                .get(CONTENT_TYPE)
                                .and_then(|value| value.to_str().ok())
                                .map(is_event_stream)
                                .unwrap_or(false)
                        {
                            if let Some(candidate) = &candidate {
                                self.record_key_success(candidate.key.id).await;
                            }
                            return Outcome::Won(Box::new(Won {
                                target,
                                key: used_key,
                                fetched: Fetched::Sse(response),
                                attempts,
                                trail: failures,
                            }));
                        }

                        let headers = response.headers().clone();
                        let latency_ms = usize_ms(attempt_started);
                        let body = match response.bytes().await {
                            Ok(body) => body,
                            Err(error) => {
                                // A read failure after the request was sent is
                                // `aborted`: never retried.
                                tracing::warn!(
                                    request_id = %self.request_id,
                                    error = %error,
                                    "cannot read the upstream body"
                                );
                                last_failure = Some(LastFailure::Read);
                                break 'targets;
                            }
                        };

                        if status.is_success() || status.is_redirection() {
                            if let Some(candidate) = &candidate {
                                self.record_key_success(candidate.key.id).await;
                            }
                            return Outcome::Won(Box::new(Won {
                                target,
                                key: used_key,
                                fetched: Fetched::Buffered(UpstreamResponse {
                                    status,
                                    headers,
                                    body,
                                }),
                                attempts,
                                trail: failures,
                            }));
                        }

                        // A non-JSON 5xx is infrastructure: still retryable, but
                        // the final answer is our own 502.
                        if status.is_server_error() && !is_json_error_body(&body) {
                            self.record_failure_entry(
                                &target,
                                candidate.as_ref(),
                                &mut failures,
                                classify::classify_status(status.as_u16(), None, 0),
                                Some(status),
                                latency_ms,
                            )
                            .await;
                            last_failure = Some(LastFailure::NonJsonServerError(status));
                            if candidate.is_some() {
                                continue;
                            }
                            continue;
                        }

                        let retry_after = classify::parse_retry_after(&headers);
                        if let Some(secs) = retry_after {
                            if min_retry_after == 0 || secs < min_retry_after {
                                min_retry_after = secs;
                            }
                        }
                        let backoff_level = candidate
                            .as_ref()
                            .map(|candidate| candidate.backoff_level)
                            .unwrap_or(0);
                        let effects = classify::classify_response(
                            status.as_u16(),
                            retry_after,
                            backoff_level,
                            is_json_error_body(&body),
                        );
                        self.record_failure_entry(
                            &target,
                            candidate.as_ref(),
                            &mut failures,
                            effects,
                            Some(status),
                            latency_ms,
                        )
                        .await;
                        // The client-visible answer keeps the upstream's own
                        // `error.code` when it sent one (`docs/api.md §3`).
                        let error_code = body_error_code(&body);
                        last_failure = Some(LastFailure::Response {
                            status,
                            headers,
                            body,
                            error_code,
                            retry_after_secs: retry_after,
                        });

                        if !effects.class.try_next_target() {
                            break 'targets;
                        }
                        if !effects.class.try_next_key() {
                            break;
                        }
                    }
                    Err(UpstreamFault::Config(message)) => {
                        if let Some(candidate) = &candidate {
                            self.record_key_failure(candidate.key.id, classify::classify_config())
                                .await;
                            failures.push(self.entry(
                                i64::try_from(failures.len() + 1).unwrap_or(1),
                                &target,
                                Some(&candidate.key_hint),
                                None,
                                Class::Config.as_str(),
                                0,
                                classify::CONFIG_COOLDOWN_MS,
                            ));
                        }
                        last_failure = Some(LastFailure::Config(message));
                        if candidate.is_none() {
                            break;
                        }
                    }
                    Err(UpstreamFault::Transport(error)) => {
                        let latency_ms = usize_ms(attempt_started);
                        let effects = classify::classify_transport(error.is_connect());
                        self.record_failure_entry(
                            &target,
                            candidate.as_ref(),
                            &mut failures,
                            effects,
                            None,
                            latency_ms,
                        )
                        .await;
                        tracing::warn!(
                            request_id = %self.request_id,
                            target_id = target.id,
                            provider = %target.provider_name,
                            class = effects.class.as_str(),
                            "upstream attempt failed"
                        );
                        last_failure = Some(if error.is_connect() {
                            LastFailure::Connect
                        } else if error.is_timeout() {
                            LastFailure::Timeout
                        } else {
                            LastFailure::Read
                        });
                        if !effects.class.try_next_target() {
                            break 'targets;
                        }
                        if !effects.class.try_next_key() {
                            break;
                        }
                    }
                }
            }
        }

        // --- every attempt failed -------------------------------------------
        let (target, key) = match last {
            Some((target, key)) => (Some(target), key),
            None => (None, None),
        };

        // No attempt reached an upstream at all (every key cooling): the client
        // gets `429 all_keys_cooling` and the trail stays empty (AC-8).
        if attempts == 0 {
            if let Some(until) = cooling_until {
                return Outcome::Failed(Box::new(Failed {
                    status: StatusCode::TOO_MANY_REQUESTS,
                    body: Bytes::new(),
                    headers: HeaderMap::new(),
                    error_code: "all_keys_cooling".to_string(),
                    retry_after_secs: Some(secs_until(until, self.state.now())),
                    target,
                    key,
                    attempts: 1,
                    trail: failures,
                }));
            }
        }

        // The failure that ended the request is the *last* attempt; it is described
        // by the row's own columns, so it is not repeated in the trail (AC-7).
        let trail = if failures.is_empty() {
            failures
        } else {
            failures[..failures.len() - 1].to_vec()
        };
        let attempt_count = attempts.max(1);

        let failure = last_failure.unwrap_or(LastFailure::Connect);
        let message = match &failure {
            LastFailure::Config(message) => Some(message.clone()),
            _ => None,
        };
        Outcome::Failed(Box::new(failure_answer(
            failure,
            target,
            key,
            attempt_count,
            trail,
            message.as_deref(),
            min_retry_after,
        )))
    }

    async fn record_key_failure(&self, key_id: i64, effects: classify::Effects) {
        let now = self.state.now();
        if let Err(error) = keys::record_failure(self.state, key_id, effects, now).await {
            tracing::error!(key_id, error = %error, "cannot record the key cooldown");
        }
    }

    async fn record_key_success(&self, key_id: i64) {
        let now = self.state.now();
        if let Err(error) = keys::record_success(self.state, key_id, now).await {
            tracing::error!(key_id, error = %error, "cannot clear the key cooldown");
        }
    }

    /// One failed attempt: cooldown the key (when the class says the key is at
    /// fault) and append the trail entry.
    ///
    /// `effects` is the classification the loop already acted on — recomputing it
    /// here would drop the `Retry-After` the loop parsed, which is exactly how a
    /// `429` ends up with a 2 s cooldown instead of the upstream's 7 s (AC-5).
    async fn record_failure_entry(
        &self,
        target: &targets::Target,
        candidate: Option<&keys::Candidate>,
        failures: &mut Vec<AttemptEntry>,
        effects: classify::Effects,
        status: Option<StatusCode>,
        latency_ms: i64,
    ) {
        let class = effects.class;
        let mut cooldown_ms = 0;
        if let Some(candidate) = candidate {
            cooldown_ms = effects.cooldown_ms.unwrap_or(0);
            self.record_key_failure(candidate.key.id, effects).await;
        }
        if matches!(
            class,
            Class::ModelUnsupported | Class::UpstreamFault | Class::ConnectFailed
        ) {
            let now = self.state.now();
            if let Err(error) =
                targets::record_error(self.state, target.id, class.as_str(), now).await
            {
                tracing::error!(target_id = target.id, error = %error, "cannot record the target error");
            }
        }
        failures.push(self.entry(
            i64::try_from(failures.len() + 1).unwrap_or(1),
            target,
            candidate.map(|c| c.key_hint.as_str()),
            status,
            class.as_str(),
            latency_ms,
            cooldown_ms,
        ));
    }

    #[allow(clippy::too_many_arguments)]
    fn entry(
        &self,
        n: i64,
        target: &targets::Target,
        key_hint: Option<&str>,
        status: Option<StatusCode>,
        class: &'static str,
        latency_ms: i64,
        cooldown_ms: i64,
    ) -> AttemptEntry {
        AttemptEntry {
            n,
            target_id: target.id,
            provider: target.provider_name.clone(),
            key_hint: key_hint.map(str::to_string),
            model: target.upstream_model.clone(),
            status: status.map(|status| i64::from(status.as_u16())),
            class,
            latency_ms,
            cooldown_ms,
        }
    }
}

/// Render the final answer (`docs/routing.md §6.1`).
#[allow(clippy::too_many_arguments)]
fn failure_answer(
    failure: LastFailure,
    target: Option<targets::Target>,
    key: Option<UsedKey>,
    attempts: i64,
    trail: Vec<AttemptEntry>,
    message: Option<&str>,
    min_retry_after: i64,
) -> Failed {
    let (status, headers, body, error_code, retry_after_secs) = match failure {
        LastFailure::Response {
            status,
            headers,
            body,
            error_code,
            retry_after_secs,
        } => {
            let error_code = error_code.unwrap_or_else(|| {
                if status == StatusCode::TOO_MANY_REQUESTS {
                    "rate_limit_exceeded".to_string()
                } else {
                    "upstream_error".to_string()
                }
            });
            // Only a `429` carries a meaningful delay to the client, and then it is
            // the smallest one any attempt reported.
            let retry_after_secs = if status == StatusCode::TOO_MANY_REQUESTS && min_retry_after > 0
            {
                Some(min_retry_after)
            } else {
                retry_after_secs
            };
            (status, headers, body, error_code, retry_after_secs)
        }
        LastFailure::NonJsonServerError(status) => {
            let message = format!(
                "upstream returned {} without a JSON error body",
                status.as_u16()
            );
            (
                StatusCode::BAD_GATEWAY,
                HeaderMap::new(),
                Bytes::from(message),
                "upstream_unavailable".to_string(),
                None,
            )
        }
        LastFailure::Connect => (
            StatusCode::BAD_GATEWAY,
            HeaderMap::new(),
            Bytes::new(),
            "upstream_unavailable".to_string(),
            None,
        ),
        LastFailure::Timeout => (
            StatusCode::GATEWAY_TIMEOUT,
            HeaderMap::new(),
            Bytes::new(),
            "upstream_timeout".to_string(),
            None,
        ),
        LastFailure::Read => (
            StatusCode::BAD_GATEWAY,
            HeaderMap::new(),
            Bytes::new(),
            "upstream_unavailable".to_string(),
            None,
        ),
        LastFailure::Config(message) => (
            StatusCode::BAD_GATEWAY,
            HeaderMap::new(),
            Bytes::from(message),
            "upstream_unavailable".to_string(),
            None,
        ),
    };
    let body = if message.is_some() && body.is_empty() {
        Bytes::from(message.unwrap_or_default().to_string())
    } else {
        body
    };
    Failed {
        status,
        body,
        headers,
        error_code,
        retry_after_secs,
        target,
        key,
        attempts,
        trail,
    }
}

fn internal_failure(error: &sqlx::Error) -> Failed {
    internal_failure_str(&error.to_string())
}

fn internal_failure_str(message: &str) -> Failed {
    tracing::error!(error = message, "routing failed");
    Failed {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        body: Bytes::new(),
        headers: HeaderMap::new(),
        error_code: "internal_error".to_string(),
        retry_after_secs: None,
        target: None,
        key: None,
        attempts: 1,
        trail: Vec::new(),
    }
}

/// Whole seconds until `until`, rounded up so a client that retries immediately
/// does not land inside the cooldown again.
fn secs_until(until: i64, now: i64) -> i64 {
    let remaining = until.saturating_sub(now);
    if remaining <= 0 {
        0
    } else {
        (remaining + 999) / 1_000
    }
}

fn usize_ms(started: Instant) -> i64 {
    i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX)
}

fn body_error_code(body: &Bytes) -> Option<String> {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()?
        .get("error")?
        .get("code")?
        .as_str()
        .map(str::to_string)
}

/// One upstream round trip with every header decision in one place.
///
/// `secret` is the plaintext of the chosen pool key; `None` for a `auth_kind`
/// `none` provider, which must not carry an `Authorization` header at all
/// (`docs/providers.md §4.1`).
///
/// # The two planes differ in exactly two things
///
/// * **the path** — `{base_url}/chat/completions` on the LLM plane,
///   `{base_url}/systemone` on the decision plane (`Target::endpoint_path`);
/// * **`body.model`** — a decision body names the *router* alias, and Verathos
///   needs its own id, so that one string value is spliced to the target's
///   `upstream_model` ([`crate::proxy::body::with_model`], byte surgery, AC-2).
///
/// The LLM plane keeps sending the original bytes: rewriting `model` there would
/// change the request an upstream sees and break the byte-identity
/// `tests/proxy.rs` pins (proved by `tests/systemone.rs`'s LLM-plane control case).
/// Every other byte — `state`, `questions`, `images`, unknown fields, key order —
/// leaves this function untouched, and retries reuse the same buffer.
/// The value behind a `{session}` placeholder in a static header.
///
/// An OpenAI-compatible client is stateless, so the only part of a request that
/// stays put across the turns of one conversation is its **first** message
/// (system prompt, or the opening user turn). Hashing that keeps one upstream
/// session per conversation, which is what such a header is for; a body that is
/// not JSON (never seen on these planes) falls back to the body itself.
fn session_id(body: &Bytes) -> String {
    let seed = serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|payload| payload.get("messages")?.as_array()?.first().cloned())
        .map_or_else(
            || blake3::hash(body).to_hex().to_string(),
            |first| first.to_string(),
        );
    blake3::hash(seed.as_bytes()).to_hex()[..32].to_string()
}

#[allow(clippy::too_many_arguments)]
async fn send_once(
    state: &AppState,
    target: &targets::Target,
    secret: Option<&str>,
    client_headers: &HeaderMap,
    body: &Bytes,
    request_id: Uuid,
    wants_stream: bool,
    plane: Plane,
    requested_model: &str,
) -> Result<reqwest::Response, UpstreamFault> {
    let url = format!(
        "{}{}",
        target.base_url.trim_end_matches('/'),
        target.endpoint_path()
    );

    // `Bytes` clones are refcount bumps, so a retry re-sends the same buffer.
    let payload = match plane {
        // The upstream model may be the same string the client sent (an alias that
        // mirrors its upstream id); patching is then a no-op and the bytes are
        // forwarded as-is, so this branch cannot regress a plain alias.
        Plane::Decision if target.upstream_model != requested_model => {
            crate::proxy::body::with_model(body, &target.upstream_model).unwrap_or_else(|| {
                // Cannot locate a patchable `model`: send the client's bytes rather
                // than a guessed rewrite. The upstream then answers its own error.
                tracing::warn!(
                    request_id = %request_id,
                    provider = %target.provider_name,
                    "decision body is not patchable — forwarding the client body unchanged"
                );
                body.clone()
            })
        }
        _ => body.clone(),
    };
    let mut request = state.http.post(&url).body(payload);
    let listed = connection_listed(client_headers);
    for (name, value) in client_headers {
        let lower = name.as_str();
        if is_hop_by_hop(lower)
            || listed.iter().any(|token| token == lower)
            || lower == "authorization"
            || lower == "content-length"
            || lower == "host"
            || lower == "accept-encoding"
            // The upstream sees the router, not whichever SDK the client used:
            // edge providers fingerprint `User-Agent` and block non-browser
            // signatures wholesale (HYP-450).
            || lower == "user-agent"
        {
            continue;
        }
        request = request.header(name, value);
    }

    request = request.header(USER_AGENT, ROUTER_USER_AGENT);
    request = request.header("x-request-id", request_id.to_string());
    if wants_stream {
        request = request.header("accept-encoding", "identity");
    }

    if let Some(secret) = secret {
        request = request.header(AUTHORIZATION, format!("Bearer {secret}"));
    }

    let extra = crate::admin::providers::open_static_headers(
        state,
        &target.provider_uid,
        &target.extra_headers_json,
    )
    .inspect_err(|_| {
        tracing::error!(
            provider = %target.provider_name,
            "cannot decrypt a static upstream header"
        );
    })
    .map_err(UpstreamFault::Config)?;
    for (name, value) in extra {
        let value = if value.contains(crate::admin::providers::SESSION_PLACEHOLDER) {
            // The client's own value wins: it knows its conversation better than
            // a stateless body does, and a duplicate header would be ambiguous.
            if client_headers.contains_key(name.as_str()) {
                continue;
            }
            value.replace(
                crate::admin::providers::SESSION_PLACEHOLDER,
                &session_id(body),
            )
        } else {
            value
        };
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            request = request.header(name, value);
        }
    }

    request.send().await.map_err(UpstreamFault::Transport)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(value: serde_json::Value) -> Bytes {
        Bytes::from(value.to_string())
    }

    /// HYP-441 Defect 1: `{session}` must be one id for a conversation and a
    /// different one for another conversation — that is what the header is for.
    #[test]
    fn the_session_placeholder_survives_a_growing_conversation() {
        let turn_1 = body(serde_json::json!({
            "model": "deepseek-v4.1-flash",
            "messages": [{"role": "user", "content": "hello"}]
        }));
        let turn_2 = body(serde_json::json!({
            "model": "deepseek-v4.1-flash",
            "messages": [
                {"role": "user", "content": "hello"},
                {"role": "assistant", "content": "hi"},
                {"role": "user", "content": "and again"}
            ]
        }));
        let other = body(serde_json::json!({
            "model": "deepseek-v4.1-flash",
            "messages": [{"role": "user", "content": "something else"}]
        }));
        assert_eq!(session_id(&turn_1), session_id(&turn_2));
        assert_ne!(session_id(&turn_1), session_id(&other));
        assert!(
            session_id(&turn_1).len() >= 16,
            "long enough to be a session"
        );
    }

    /// A body that is not JSON must still produce a value: the header is a
    /// routing hint, never a reason to refuse a request the upstream accepts.
    #[test]
    fn a_non_json_body_still_gets_a_session_id() {
        let raw = Bytes::from_static(b"not json");
        assert!(!session_id(&raw).is_empty());
    }
}
