//! The OpenAI-compatible data plane (`docs/api.md §1`).
//!
//! Every proxied request walks the gate in this order — the order is the contract
//! (`docs/spec.md §4.1`):
//!
//! ```text
//! 401 client key  →  429 rate limit  →  413/400 body  →  404/403 routing
//!                 →  429 quota admission (reserve est_cost)
//!                 →  upstream  →  settle (charge cost, drop reservation)
//!                 →  usage_log (batched, `usage/`)
//! ```
//!
//! Everything that rejects a request answers before a single byte goes upstream,
//! which is what the `wiremock` assertions in `tests/quota.rs` and
//! `tests/proxy.rs` rely on.
//!
//! Scope note: T4 owns `usage_log` (`usage/`, the batched writer), `/v1/models`
//! and the log fields. T5 adds `stream/` — true SSE pass-through. A
//! `stream: true` request whose upstream answers `text/event-stream` is forwarded
//! frame by frame (`docs/spec.md §4.2`) and settled when the stream ends; every
//! other response — including a `stream: true` request that comes back as plain
//! JSON — still takes the buffered path below.

pub mod attempts;
pub mod body;
pub mod stream;
pub mod usage;

use std::time::Instant;

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, RETRY_AFTER};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::Router;
use serde::Serialize;
use serde_json::json;
use sqlx::FromRow;

use crate::client_key::{self, AuthError};
use crate::cost::{self, UpstreamBilling};
use crate::proxy::attempts::Plane;
use crate::proxy::stream::StreamContext;
use crate::proxy::usage::{Outcome, UsageRecord};
use crate::quota::{self, Denied};
use crate::ratelimit::Decision;
use crate::routing;
use crate::state::AppState;
use crate::timing;

/// Body cap from `docs/api.md §3` (`413 payload_too_large`).
pub const MAX_BODY_BYTES: usize = 10 * 1024 * 1024;

/// Hop-by-hop headers plus the ones the router owns; never forwarded either way
/// (`docs/api.md §1`, RFC 7230 §6.1). Every `proxy-*` header is hop-by-hop too and
/// is matched by prefix in [`is_hop_by_hop`], plus whatever name the peer listed
/// in its `Connection` value.
const HOP_BY_HOP: [&str; 9] = [
    "connection",
    "keep-alive",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "proxy-authenticate",
    "proxy-authorization",
    "host",
];

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/chat/completions", post(chat_completions))
        .route("/v1/systemone", post(systemone))
        // A `308` rather than a second handler: the decision body must be read and
        // parsed **once**, so an unversioned call is redirected to the one route
        // that owns it instead of being processed here as well.
        .route("/systemone", post(systemone_redirect))
        .route("/v1/models", get(models))
        // Deliberately unimplemented upstream shapes: a documented JSON 404 with
        // no `usage_log` row, because the request is never admitted
        // (`docs/api.md §3`, §5).
        .route("/v1/embeddings", any(unsupported_endpoint))
        .route("/v1/responses", any(unsupported_endpoint))
        .route("/v1/completions", any(unsupported_endpoint))
        .route("/v2/chat/completions", any(unsupported_endpoint))
}

/// `POST /v1/chat/completions` — the LLM plane's gated pass-through
/// (`docs/api.md §1`).
async fn chat_completions(State(state): State<AppState>, request: Request) -> Response {
    proxy_completions(state, request, Plane::Llm).await
}

/// `POST /v1/systemone` — the decision plane (System One, HYP-408/HYP-413).
///
/// Same gate, attempt loop, quota and `usage_log` as the LLM plane: one engine,
/// two shapes. Only the upstream path differs (`crate::proxy::attempts::send_once`),
/// plus the `usage` block the response carries ([`tokens_for_plane`]); `model` is
/// spliced to the target's `upstream_model` on both planes (HYP-452).
async fn systemone(State(state): State<AppState>, request: Request) -> Response {
    proxy_completions(state, request, Plane::Decision).await
}

/// `POST /systemone` → `308` to `/v1/systemone`.
///
async fn systemone_redirect() -> Response {
    (
        StatusCode::PERMANENT_REDIRECT,
        [(axum::http::header::LOCATION, "/v1/systemone")],
    )
        .into_response()
}

/// The gate both planes share, parameterised by plane.
///
/// The order is the contract and is **identical** on both planes
/// (`docs/spec.md §4.1`):
///
/// ```text
/// 401 client key  →  429 rate limit  →  413/400 body  →  404/400/403 routing
///                 →  429 quota admission (reserve est_cost)
///                 →  upstream  →  settle (charge cost, drop reservation)
///                 →  usage_log
/// ```
///
async fn proxy_completions(state: AppState, request: Request, plane: Plane) -> Response {
    // HYP-485: one read-only timing carrier per request. Everything inside the
    // handler (and the detached stream finaliser, which gets the same `Arc`)
    // records its internal wait times here; without a scope those helpers are
    // no-ops, so admin paths and unit tests are unaffected.
    let timings = timing::RequestTimings::new();
    timing::scope(
        timings.clone(),
        proxy_completions_inner(state, request, plane, timings),
    )
    .await
}

async fn proxy_completions_inner(
    state: AppState,
    request: Request,
    plane: Plane,
    timings: std::sync::Arc<timing::RequestTimings>,
) -> Response {
    let request_id = uuid::Uuid::now_v7();
    let started = Instant::now();
    let ts = state.now();

    // --- 1. client key -----------------------------------------------------
    let header = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    let key = match client_key::authenticate(&state, header, ts).await {
        Ok(key) => key,
        Err(error) => return auth_error_rejection(request_id, error),
    };

    // The effective warning threshold is the *smaller* of this key's own
    // `warn_ratio_pct` and the global `warn_ratio_default` from `/settings`, read
    // here so a saved setting governs the very next request (T6 AC-4). Warning is
    // advisory — it only sets `x-quota-warning` — so warning earlier is safe.
    let warn_ratio_pct =
        crate::settings::effective_warn_ratio(&state.pool, key.warn_ratio_pct).await;

    // --- 2. rate limit -----------------------------------------------------
    let decision = match key.rpm_limit {
        Some(rpm) => {
            let decision = state.rate_limiter.check(key.id, rpm, Instant::now());
            if !decision.allowed {
                tracing::warn!(
                    request_id = %request_id,
                    client_key_id = key.id,
                    rpm_limit = rpm,
                    retry_after = decision.retry_after_secs,
                    "rate limited"
                );
                return attach_header(
                    attach(
                        error_response(
                            StatusCode::TOO_MANY_REQUESTS,
                            "rate_limited",
                            "rate_limit_error",
                            "the rate limit of this API key has been exceeded",
                            request_id,
                        ),
                        rate_limit_headers(&decision),
                    ),
                    RETRY_AFTER.as_str(),
                    &decision.retry_after_secs.to_string(),
                );
            }
            Some(decision)
        }
        None => None,
    };

    // --- 3. body -----------------------------------------------------------
    let (parts, body) = request.into_parts();
    let body = match axum::body::to_bytes(body, MAX_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "invalid_request_error",
                "request body larger than 10 MB",
                request_id,
            );
        }
    };

    let parsed: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(value @ serde_json::Value::Object(_)) => value,
        _ => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "invalid_request_error",
                "request body must be a JSON object",
                request_id,
            );
        }
    };
    let Some(model) = parsed.get("model").and_then(|value| value.as_str()) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "invalid_request_error",
            "missing \"model\"",
            request_id,
        );
    };
    // A decision body carries no `stream` and System One answers **one** JSON
    // document (`answers` + `receipt`). Reading `stream` on the LLM plane only keeps
    // the SSE tee — written against OpenAI chunk frames — out of the decision path.
    // The field is still forwarded verbatim if a client sends it (pass-through); it
    // just cannot make the router treat the answer as SSE.
    let stream = plane == Plane::Llm
        && parsed
            .get("stream")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
    let max_tokens = parsed
        .get("max_tokens")
        .and_then(|value| value.as_i64())
        .or_else(|| parsed.get("max_completion_tokens").and_then(|v| v.as_i64()));

    // --- 4. routing --------------------------------------------------------
    // Two independent tiers (`docs/routing.md §3`): the alias decides *which*
    // `(provider, model)` pairs are candidates, and each provider decides *which*
    // of its keys to use. Both are resolved here, before any quota reservation,
    // so a `404`/`400`/`403` costs neither an attempt nor a reservation.
    let alias = match attempts::resolve_alias(&state, model, plane).await {
        Ok(Some(alias)) => alias,
        Ok(None) => {
            // The alias may be perfectly valid on the *other* plane: that is a
            // `400 plane_mismatch` with a code, not a `404`. Nothing is sent
            // upstream and the request is not silently re-routed to the other
            // plane's endpoint (HYP-413 §4, AC-4).
            let elsewhere = attempts::alias_exists_anywhere(&state, model)
                .await
                .ok()
                .flatten();
            if let Some(other) = elsewhere.filter(|other| *other != plane) {
                let code = "plane_mismatch";
                let message = format!(
                    "model \"{model}\" is configured on the {} plane; it cannot be served by {}",
                    other.as_str(),
                    plane.endpoint()
                );
                let response = error_response(
                    StatusCode::BAD_REQUEST,
                    code,
                    "invalid_request_error",
                    &message,
                    request_id,
                );
                log_rejection(
                    &state,
                    &key,
                    &request_id,
                    ts,
                    StatusCode::BAD_REQUEST,
                    code,
                    stream,
                    started,
                )
                .await;
                return response;
            }

            let response = error_response(
                StatusCode::NOT_FOUND,
                "model_not_found",
                "invalid_request_error",
                &format!("model \"{model}\" is not configured on this router"),
                request_id,
            );
            log_rejection(
                &state,
                &key,
                &request_id,
                ts,
                StatusCode::NOT_FOUND,
                "model_not_found",
                stream,
                started,
            )
            .await;
            return response;
        }
        Err(error) => {
            let response = internal_error(request_id, &error.to_string());
            log_rejection(
                &state,
                &key,
                &request_id,
                ts,
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                stream,
                started,
            )
            .await;
            return response;
        }
    };
    // An alias with no live target is disabled as far as the API is concerned:
    // same `403 provider_disabled` the single-provider mapping used to give.
    let live = match routing::targets::live_targets(&state, alias.id, plane.as_str()).await {
        Ok(live) => live,
        Err(error) => {
            let response = internal_error(request_id, &error.to_string());
            log_rejection(
                &state,
                &key,
                &request_id,
                ts,
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                stream,
                started,
            )
            .await;
            return response;
        }
    };
    if !alias.enabled || alias.archived || live.is_empty() {
        let response = error_response(
            StatusCode::FORBIDDEN,
            "provider_disabled",
            "permission_error",
            &format!("model \"{model}\" is currently disabled"),
            request_id,
        );
        log_rejection(
            &state,
            &key,
            &request_id,
            ts,
            StatusCode::FORBIDDEN,
            "provider_disabled",
            stream,
            started,
        )
        .await;
        return response;
    }

    // --- 5. quota admission (synchronous, before the upstream call) --------
    // The reservation is sized against the **most expensive** live target: a
    // fallback may land on a pricier model, and a reservation sized for the first
    // target would let that request overshoot the quota (`docs/routing.md §8`).
    let max_price_out = live.iter().map(|target| target.price_out).max();
    let reservation = match quota::reserve(&state.pool, &key, max_tokens, max_price_out, ts).await {
        Ok(reservation) => reservation,
        Err(Denied::QuotaExceeded { limit, used }) => {
            tracing::warn!(
                request_id = %request_id,
                client_key_id = key.id,
                used,
                limit,
                "quota exceeded, request rejected before upstream"
            );
            return attach(
                attach(
                    error_response(
                        StatusCode::TOO_MANY_REQUESTS,
                        "quota_exceeded",
                        "insufficient_quota",
                        "the quota of this API key is exhausted for the current period",
                        request_id,
                    ),
                    quota_headers(
                        limit,
                        used,
                        used * 100 >= limit.saturating_mul(warn_ratio_pct),
                    ),
                ),
                optional_rate_limit_headers(decision),
            );
        }
        Err(Denied::Database(error)) => {
            return internal_error(request_id, &format!("quota admission failed: {error}"));
        }
    };

    // --- 6. attempt loop ---------------------------------------------------
    // Everything below is one client request, however many upstream attempts it
    // took: one reservation, one `usage_log` row (`docs/routing.md §8`).
    let won = match attempts::run(
        &state,
        &alias,
        live,
        &parts.headers,
        &body,
        request_id,
        stream,
        started,
        model,
    )
    .await
    {
        attempts::Outcome::Won(won) => *won,
        attempts::Outcome::Failed(failed) => {
            let failed = *failed;
            // A request that never produced a token is still a request the
            // operator wants to see (`docs/schema.md §7.2`: token NULL, cost 0,
            // `usage_source='missing'`), with the attempts that were spent on it.
            record(
                &state,
                UsageRecord {
                    request_id: request_id.to_string(),
                    ts,
                    client_key_id: Some(key.id),
                    key_label: Some(key.label.clone()),
                    model_alias_id: Some(alias.id),
                    alias: Some(alias.alias.clone()),
                    provider_id: failed.target.as_ref().map(|target| target.provider_id),
                    provider_name: failed
                        .target
                        .as_ref()
                        .map(|target| target.provider_name.clone()),
                    model_alias_target_id: failed.target.as_ref().map(|target| target.id),
                    provider_key_id: failed.key.as_ref().map(|used| used.id),
                    provider_key_hint: failed.key.as_ref().map(|used| used.hint.clone()),
                    attempt_count: failed.attempts,
                    attempt_trail: routing::trail_json(&failed.trail),
                    upstream_model: failed
                        .target
                        .as_ref()
                        .map(|target| target.upstream_model.clone()),
                    status_code: i64::from(failed.status.as_u16()),
                    outcome: if failed.error_code == "internal_error" {
                        Outcome::InternalError
                    } else {
                        Outcome::UpstreamError
                    },
                    stream,
                    tokens: None,
                    prices: failed.target.as_ref().map(|target| target.prices()),
                    cost_micro_usd: 0,
                    // No winning response, so no billing block to read (HYP-464).
                    upstream: UpstreamBilling::default(),
                    latency_ms: elapsed_ms(started),
                    ttft_ms: None,
                    error_code: Some(failed.error_code.clone()),
                    upstream_request_id: upstream_request_id(&failed.headers),
                    created_at: state.now(),
                },
            )
            .await;
            // HYP-492: the release travels as a writer command in the same batch
            // transaction as the row above, and is acknowledged before the
            // failure response returns, so `pending_micro_usd` is already 0.
            quota::release(&state.usage_writer, &reservation, state.now()).await;
            let timings = timings.snapshot();
            tracing::info!(
                request_id = %request_id,
                client_key_id = key.id,
                alias = %alias.alias,
                status = failed.status.as_u16(),
                error_code = %failed.error_code,
                attempts = failed.attempts,
                stream,
                db_acquire_us = timings.db_acquire_us,
                tx_begin_immediate_us = timings.tx_begin_immediate_us,
                tx_busy_retries = timings.tx_busy_retries,
                quota_reserve_us = timings.quota_reserve_us,
                quota_settle_us = timings.quota_settle_us,
                key_select_us = timings.key_select_us,
                select_client_key_us = timings.select_client_key_us,
                select_targets_us = timings.select_targets_us,
                "proxied request failed"
            );
            return failure_response(request_id, failed, decision);
        }
    };

    let attempts::Won {
        target,
        key: used_key,
        fetched,
        attempts: attempt_count,
        trail,
    } = won;
    let trail_json = routing::trail_json(&trail);
    let provider_key_id = used_key.as_ref().map(|used| used.id);
    let provider_key_hint = used_key.as_ref().map(|used| used.hint.clone());

    // --- 6b. SSE: forward byte-for-byte, settle when the stream ends --------
    let upstream = match fetched {
        Fetched::Sse(upstream) => {
            let upstream_request_id = upstream_request_id(upstream.headers());
            let upstream_status =
                StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::OK);
            return stream_response(
                &state,
                upstream,
                StreamContext {
                    request_id: request_id.to_string(),
                    ts,
                    started,
                    status: upstream_status,
                    client_key_id: key.id,
                    key_label: key.label.clone(),
                    warn_ratio_pct,
                    quota_limit: key.quota_limit(),
                    alias_id: alias.id,
                    alias: alias.alias.clone(),
                    provider_id: target.provider_id,
                    provider_name: target.provider_name.clone(),
                    model_alias_target_id: Some(target.id),
                    provider_key_id,
                    provider_key_hint,
                    attempt_count,
                    attempt_trail: trail_json,
                    upstream_model: target.upstream_model.clone(),
                    prices: target.prices(),
                    reservation,
                    upstream_request_id,
                    timings: timings.clone(),
                },
                decision,
            );
        }
        Fetched::Buffered(upstream) => upstream,
    };

    // --- 7. settle ---------------------------------------------------------
    // The plane decides how the response's usage block is read: OpenAI/DeepSeek
    // report `prompt_tokens`/`completion_tokens`, System One reports
    // `input_tokens` (plus `image_tokens`) and **no completion count at all**
    // (`https://verathos.ai/docs/api.md`). Everything downstream — cost, quota,
    // `usage_log` — is the same code for both.
    let tokens = tokens_for_plane(plane, &upstream.body);
    // What the upstream says it billed (HYP-464). Read from the same bytes the
    // client receives verbatim — nothing here rewrites the response, and a
    // provider that reports no billing block yields four NULLs (`§7`).
    let billing = cost::billing_from_body(&upstream.body);
    // The cost is the winning target's price (`docs/routing.md §8`), not the
    // alias default and not the price of a target that failed.
    let price = target.prices();
    let charge = match tokens {
        Some(tokens) => cost::compute(&price, &tokens),
        None => cost::Cost::ZERO,
    };
    if charge.cached_clamped {
        tracing::warn!(
            request_id = %request_id,
            cached = tokens.map(|t| t.cached).unwrap_or(0),
            prompt = tokens.map(|t| t.prompt).unwrap_or(0),
            "upstream reported cached_tokens > prompt_tokens — clamped"
        );
    }
    // --- 8. usage log + quota settle (one batch transaction, HYP-492) ------
    let outcome = outcome_for(upstream.status);
    record(
        &state,
        UsageRecord {
            request_id: request_id.to_string(),
            ts,
            client_key_id: Some(key.id),
            key_label: Some(key.label.clone()),
            model_alias_id: Some(alias.id),
            alias: Some(alias.alias.clone()),
            provider_id: Some(target.provider_id),
            provider_name: Some(target.provider_name.clone()),
            model_alias_target_id: Some(target.id),
            provider_key_id,
            provider_key_hint,
            attempt_count,
            attempt_trail: trail_json,
            upstream_model: Some(target.upstream_model.clone()),
            status_code: i64::from(upstream.status.as_u16()),
            outcome,
            stream,
            tokens,
            prices: Some(price),
            cost_micro_usd: charge.micro_usd,
            upstream: billing.clone(),
            latency_ms: elapsed_ms(started),
            ttft_ms: None,
            error_code: upstream.error_code(),
            upstream_request_id: upstream_request_id(&upstream.headers),
            created_at: state.now(),
        },
    )
    .await;

    // The settle is enqueued right after the row, carries a oneshot ack and
    // flushes the batch immediately; the response waits for that commit so the
    // headers below report this request's own cost and the next request's 429
    // guard reads the committed `used_micro_usd`.
    let usage = quota::settle::Usage::new(charge.micro_usd, tokens.unwrap_or_default().total());
    let window = match quota::settle(
        &state.usage_writer,
        &reservation,
        usage,
        warn_ratio_pct,
        state.now(),
    )
    .await
    {
        Ok(window) => window,
        Err(error) => {
            tracing::error!(request_id = %request_id, error = %error, "cannot settle the quota window");
            reservation.before
        }
    };

    let warning = window.is_warning(key.quota_limit(), warn_ratio_pct);
    let timings = timings.snapshot();
    tracing::info!(
        request_id = %request_id,
        client_key_id = key.id,
        alias = %alias.alias,
        provider = %target.provider_name,
        upstream_model = %target.upstream_model,
        status = upstream.status.as_u16(),
        stream,
        attempts = attempt_count,
        cost_micro_usd = charge.micro_usd,
        upstream_cost_micro_usd = ?billing.cost_micro_usd,
        billing_source = billing.billing_source.as_deref().unwrap_or("-"),
        total_tokens = usage.total_tokens,
        used_micro_usd = window.used_micro_usd,
        db_acquire_us = timings.db_acquire_us,
        tx_begin_immediate_us = timings.tx_begin_immediate_us,
        tx_busy_retries = timings.tx_busy_retries,
        quota_reserve_us = timings.quota_reserve_us,
        quota_settle_us = timings.quota_settle_us,
        key_select_us = timings.key_select_us,
        select_client_key_us = timings.select_client_key_us,
        select_targets_us = timings.select_targets_us,
        "proxied request"
    );

    let mut response = upstream.into_response(request_id);
    response
        .headers_mut()
        .extend(rate_limit_headers_opt(decision));
    if let Some(limit) = key.quota_limit() {
        response
            .headers_mut()
            .extend(quota_headers(limit, window.used_micro_usd, warning));
    }
    response
}

/// Read the `usage` block of a response body **for the plane that produced it**.
///
/// The two planes report different shapes and must not share one extractor: an
/// OpenAI body has no `input_tokens`, and a System One body has no
/// `prompt_tokens`. Sharing would silently record every decision request as
/// `usage_source='missing'` with cost 0 — a free router (HYP-413 §6).
///
/// Returning `None` keeps the existing convention on both planes: no usable
/// `usage` ⇒ NULL tokens, cost 0, `usage_source='missing'` (`docs/schema.md §7.2`).
fn tokens_for_plane(plane: Plane, body: &[u8]) -> Option<cost::TokenUsage> {
    match plane {
        Plane::Llm => cost::tokens_from_body(body),
        Plane::Decision => cost::tokens_from_systemone_body(body),
    }
}

/// Turn the attempt loop's final failure into the client response
/// (`docs/routing.md §6.1`).
///
/// An upstream 4xx/5xx that carried a JSON error body is forwarded verbatim — the
/// status, the body and the client-relevant headers — because rewriting it would
/// hide what the provider actually said (`docs/api.md §3`). Anything the router
/// had to synthesise (no JSON body, connect failure, timeout, every key cooling)
/// becomes a router-shaped error with its own `code`.
fn failure_response(
    request_id: uuid::Uuid,
    failed: attempts::Failed,
    decision: Option<Decision>,
) -> Response {
    let status = failed.status;
    let mut response = if is_json_error_body(&failed.body) {
        UpstreamResponse {
            status,
            headers: failed.headers,
            body: failed.body,
        }
        .into_response(request_id)
    } else {
        let (code, kind) = match failed.error_code.as_str() {
            "all_keys_cooling" => ("all_keys_cooling", "rate_limit_error"),
            "upstream_timeout" => ("upstream_timeout", "upstream_error"),
            "internal_error" => ("internal_error", "api_error"),
            other => (other, "upstream_error"),
        };
        let message = if failed.body.is_empty() {
            match code {
                "all_keys_cooling" => {
                    "every upstream key of this model is cooling down, retry later".to_string()
                }
                "upstream_timeout" => "the upstream provider did not answer in time".to_string(),
                "internal_error" => "internal router error".to_string(),
                _ => "cannot reach the upstream provider".to_string(),
            }
        } else {
            String::from_utf8_lossy(&failed.body).into_owned()
        };
        error_response(status, code, kind, &message, request_id)
    };
    if let Some(secs) = failed.retry_after_secs {
        if let Ok(value) = HeaderValue::from_str(&secs.max(1).to_string()) {
            response.headers_mut().insert(RETRY_AFTER, value);
        }
    }
    attach(response, optional_rate_limit_headers(decision))
}

fn elapsed_ms(started: Instant) -> i64 {
    i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX)
}

/// The upstream's own `x-request-id`, kept for support tickets.
fn upstream_request_id(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
}

/// Whether a `content-type` names an SSE stream.
///
/// Tolerant on purpose: providers send `text/event-stream` with and without a
/// charset, and some add a space after the semicolon.
fn is_event_stream(value: &str) -> bool {
    value
        .split(';')
        .next()
        .map(|mime| mime.trim().eq_ignore_ascii_case("text/event-stream"))
        .unwrap_or(false)
}

/// Answer a `stream: true` request whose upstream is an SSE stream.
///
/// The body is handed to [`crate::proxy::stream::body`], which forwards every
/// frame unchanged and finalises the `usage_log` row + quota settlement when the
/// stream ends — after this function has already returned.
///
/// Because the cost is unknown until the last event, the `x-quota-*` headers
/// report the window **before** this request (`docs/api.md §1`); the dashboard
/// shows the settled number a moment later.
fn stream_response(
    state: &AppState,
    upstream: reqwest::Response,
    ctx: StreamContext,
    decision: Option<Decision>,
) -> Response {
    let status = ctx.status;
    let mut builder = Response::builder().status(status);
    let headers = match builder.headers_mut() {
        Some(headers) => headers,
        None => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "server_error",
                "cannot build the upstream response",
                uuid::Uuid::parse_str(&ctx.request_id).unwrap_or_else(|_| uuid::Uuid::now_v7()),
            );
        }
    };

    copy_upstream_headers(headers, upstream.headers());
    // Framing belongs to this response, not to the upstream: a pass-through body
    // has no known length, and any buffering layer in front of the client would
    // destroy `ttft_ms`.
    headers.remove(axum::http::header::CONTENT_LENGTH);
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    if !headers.contains_key(CONTENT_TYPE) {
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    }
    if let Ok(value) = HeaderValue::from_str(&ctx.request_id) {
        headers.insert(HeaderName::from_static("x-request-id"), value);
    }
    headers.extend(rate_limit_headers_opt(decision));
    if let Some(limit) = ctx.quota_limit {
        headers.extend(quota_headers(
            limit,
            ctx.reservation.before.used_micro_usd,
            ctx.reservation
                .before
                .is_warning(ctx.quota_limit, ctx.warn_ratio_pct),
        ));
    }

    let body = crate::proxy::stream::body(state.clone(), upstream, ctx);
    builder.body(body).unwrap_or_else(|_| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "server_error",
            "cannot build the upstream response",
            uuid::Uuid::now_v7(),
        )
    })
}

/// The outcome of an **upstream** response (`docs/api.md §3`).
///
/// Every `>= 400` the upstream produced is `upstream_error`, 4xx included: the
/// client's request reached the upstream and the upstream rejected it, so this is
/// not a router-side rejection (`log_rejection` is the only `client_error`
/// writer). Only 2xx/3xx count as `ok`.
fn outcome_for(status: StatusCode) -> Outcome {
    if status.is_client_error() || status.is_server_error() {
        Outcome::UpstreamError
    } else {
        Outcome::Ok
    }
}

/// `GET/POST /v1/embeddings`, `/v1/responses`, `/v1/completions`,
/// `/v2/chat/completions` — not proxied (`docs/api.md §5`).
///
/// Answers the documented OpenAI-shaped error body instead of an empty 404, and
/// writes nothing: the request was never admitted, so there is no key spend, no
/// alias and no cost to log.
async fn unsupported_endpoint(request: Request) -> Response {
    let request_id = uuid::Uuid::now_v7();
    let path = request.uri().path().to_string();
    error_response(
        StatusCode::NOT_FOUND,
        "endpoint_not_supported",
        "invalid_request_error",
        &format!(
            "{path} is not implemented by this router; only /v1/chat/completions, \
             /v1/systemone and /v1/models are proxied"
        ),
        request_id,
    )
}

/// Hand one record to the batched writer (`docs/spec.md §7.3`).
async fn record(state: &AppState, record: UsageRecord) {
    state.usage_writer.record(record).await;
}

/// Log a request the router answered before the upstream call, but only for
/// routing rejections (`404 model_not_found`, `403 provider_disabled`).
///
/// Authentication, rate-limit, body and quota rejections are deliberately **not**
/// logged: they carry no cost, the 401 path has no key to attribute them to, and
/// an unauthenticated caller could otherwise make the router write rows.
#[allow(clippy::too_many_arguments)]
async fn log_rejection(
    state: &AppState,
    key: &crate::client_key::KeyRow,
    request_id: &uuid::Uuid,
    ts: i64,
    status: StatusCode,
    error_code: &str,
    stream: bool,
    started: Instant,
) {
    record(
        state,
        UsageRecord {
            request_id: request_id.to_string(),
            ts,
            client_key_id: Some(key.id),
            key_label: Some(key.label.clone()),
            // `docs/schema.md §7`: `alias`/`model_alias_id` stay NULL when the
            // requested model was not resolved.
            model_alias_id: None,
            alias: None,
            provider_id: None,
            provider_name: None,
            model_alias_target_id: None,
            provider_key_id: None,
            provider_key_hint: None,
            attempt_count: 1,
            attempt_trail: None,
            upstream_model: None,
            status_code: i64::from(status.as_u16()),
            outcome: Outcome::ClientError,
            stream,
            tokens: None,
            prices: None,
            cost_micro_usd: 0,
            // Rejected before calling upstream: nothing reported a cost.
            upstream: UpstreamBilling::default(),
            latency_ms: elapsed_ms(started),
            ttft_ms: None,
            error_code: Some(error_code.to_string()),
            upstream_request_id: None,
            created_at: state.now(),
        },
    )
    .await;
}

// ---------------------------------------------------------------------------
// GET /v1/models
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct ModelObject {
    id: String,
    object: &'static str,
    owned_by: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_window: Option<i64>,
    /// Which endpoint serves this id (`HYP-413 §9`).
    ///
    /// Always present, and always `"llm"` on this catalogue: an id listed here is
    /// served by `POST /v1/chat/completions`. A decision alias is listed by
    /// `GET /v1/models?plane=decision` (see below) and never appears here without
    /// saying so — the router refusing to answer is only useful if a client can
    /// see *why*.
    plane: &'static str,
}

#[derive(Serialize)]
struct ModelList {
    object: &'static str,
    data: Vec<ModelObject>,
}

#[derive(FromRow)]
struct ModelRow {
    alias: String,
    provider_name: String,
    context_window: Option<i64>,
    plane: String,
}

/// `GET /v1/models` — the aliases a client may ask for (`docs/api.md §1`).
///
/// Only live rows on live providers appear: archiving or disabling either side
/// removes the alias, which is what makes `/v1/models` a truthful catalogue
/// instead of a dump of the configuration tables.
///
/// Since `0003` an alias owns an ordered target list, so `owned_by` and
/// `context_window` come from the alias's **smallest live target** `(priority,
/// id)` — the one `fallback` would serve first, and the same row the mirror
/// columns on `model_alias` are kept equal to (`docs/routing.md §3`).
///
/// # The plane (`HYP-413 §9`)
///
/// Without `?plane=`, this is the **LLM catalogue**: every entry is served by
/// `/v1/chat/completions` and carries `"plane":"llm"`. An OpenAI client that
/// ignores the extra field sees exactly the list it saw before, and strict clients
/// reject unknown fields only on *requests*, so the shape stays usable.
///
/// `?plane=decision` is the System One catalogue: the aliases `POST /v1/systemone`
/// will accept, each with `"plane":"decision"`. Any other value is a `400` rather
/// than a silently empty list — an operator asking for the wrong plane should get
/// an answer, not a blank catalogue.
async fn models(State(state): State<AppState>, request: Request) -> Response {
    let request_id = uuid::Uuid::now_v7();
    let header = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    if let Err(error) = client_key::authenticate(&state, header, state.now()).await {
        return auth_error_rejection(request_id, error);
    }

    let requested = request.uri().query().and_then(|query| {
        query.split('&').find_map(|pair| {
            let (name, value) = pair.split_once('=')?;
            (name == "plane").then(|| value.to_string())
        })
    });
    let plane = match requested.as_deref() {
        None | Some("llm") => "llm",
        Some("decision") => "decision",
        Some(other) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "invalid_request_error",
                &format!("unknown plane \"{other}\"; expected \"llm\" or \"decision\""),
                request_id,
            );
        }
    };

    // `t.id = (SELECT MIN(...))` rather than a window function or a `GROUP BY`: it
    // uses the `model_alias_target` unique index on `(model_alias_id, priority)`
    // and cannot fan out an alias into two rows. An alias with no live target is
    // simply absent from the catalogue — it has nothing to serve.
    //
    // The provider capability join mirrors `routing::targets::live_targets`: a row
    // listed here must be one the proxy would actually accept, or the catalogue
    // advertises a 403.
    let rows: Vec<ModelRow> = match sqlx::query_as(
        "SELECT a.alias AS alias,
                p.name AS provider_name,
                t.context_window AS context_window,
                a.plane AS plane
           FROM model_alias a
           JOIN model_alias_target t
                ON t.id = (SELECT t2.id FROM model_alias_target t2
                            WHERE t2.model_alias_id = a.id
                              AND t2.archived_at IS NULL AND t2.enabled = 1
                            ORDER BY t2.priority, t2.id LIMIT 1)
           JOIN provider p ON p.id = t.provider_id
          WHERE a.enabled = 1 AND a.archived_at IS NULL AND a.plane = ?1
            AND p.enabled = 1 AND p.archived_at IS NULL
            AND ((?1 = 'decision' AND p.supports_decision = 1)
              OR (?1 <> 'decision' AND p.supports_llm = 1))
          ORDER BY a.alias",
    )
    .bind(plane)
    .fetch_all(&state.pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => return internal_error(request_id, &error.to_string()),
    };

    let list = ModelList {
        object: "list",
        data: rows
            .into_iter()
            .map(|row| ModelObject {
                id: row.alias,
                object: "model",
                owned_by: row.provider_name,
                context_window: row.context_window,
                // `plane` on the row is the filter it matched, so this is the same
                // value on every entry — kept per row so the field can never drift
                // from what was actually selected.
                plane: if row.plane == "decision" {
                    "decision"
                } else {
                    "llm"
                },
            })
            .collect(),
    };

    let mut response = axum::Json(list).into_response();
    if let Ok(value) = HeaderValue::from_str(&request_id.to_string()) {
        response
            .headers_mut()
            .insert(HeaderName::from_static("x-request-id"), value);
    }
    response
}

// ---------------------------------------------------------------------------
// Upstream forwarding
// ---------------------------------------------------------------------------

/// What the upstream handed back, before the router decides how to forward it.
///
/// `pub(crate)` because the attempt loop (`routing::attempts`) hands a winning
/// response back in this shape — the type stays internal to the crate.
pub(crate) enum Fetched {
    /// A live SSE stream: forward frame by frame, never buffer (`T5`).
    Sse(reqwest::Response),
    /// Everything else, read into memory so it can be inspected and logged.
    Buffered(UpstreamResponse),
}

/// A forwarded upstream response, buffered.
pub(crate) struct UpstreamResponse {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl UpstreamResponse {
    pub(crate) fn into_response(self, request_id: uuid::Uuid) -> Response {
        let mut response = Response::builder().status(self.status);
        if let Some(headers) = response.headers_mut() {
            copy_upstream_headers(headers, &self.headers);
            if let Ok(value) = HeaderValue::from_str(&request_id.to_string()) {
                headers.insert(HeaderName::from_static("x-request-id"), value);
            }
        }
        let body = Body::from(self.body);
        response.body(body).unwrap_or_else(|_| {
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "server_error",
                "cannot build the upstream response",
                request_id,
            )
        })
    }

    /// The upstream's own error code, when it answered with an OpenAI-shaped
    /// error body (`docs/api.md §3`).
    fn error_code(&self) -> Option<String> {
        let value: serde_json::Value = serde_json::from_slice(&self.body).ok()?;
        value
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(|code| code.as_str())
            .map(str::to_string)
    }
}

fn copy_upstream_headers(target: &mut HeaderMap, source: &HeaderMap) {
    // The `Connection` value has to be read **before** the header itself is
    // skipped, otherwise the names it lists would be forwarded (RFC 7230 §6.1).
    let listed = connection_listed(source);
    for (name, value) in source {
        // `HeaderName` is already lowercase, and so are the listed tokens.
        let lower = name.as_str();
        if is_hop_by_hop(lower) || listed.iter().any(|token| token == lower) {
            continue;
        }
        if lower == "content-length" || lower == "server" {
            continue;
        }
        if lower.starts_with("x-ratelimit-")
            || lower == "x-request-id"
            || lower.starts_with("x-quota-")
        {
            // The router owns these; an upstream echo must not shadow ours.
            continue;
        }
        target.append(name.clone(), value.clone());
    }
}

/// A header one hop must consume instead of forwarding: the fixed hop-by-hop set
/// (`docs/api.md §1`) plus **every** `proxy-*` header (RFC 7230 §6.1 — a proxy
/// credential or connection directive is addressed to the proxy, not to the peer
/// behind it).
fn is_hop_by_hop(lower: &str) -> bool {
    HOP_BY_HOP.contains(&lower) || lower.starts_with("proxy-")
}

/// Lowercased header names listed in `Connection` (comma-separated, matched
/// case-insensitively), the hop-by-hop set a peer declares for itself.
fn connection_listed(headers: &HeaderMap) -> Vec<String> {
    let mut listed = Vec::new();
    for value in headers.get_all(axum::http::header::CONNECTION) {
        let Ok(value) = value.to_str() else {
            continue;
        };
        listed.extend(
            value
                .split(',')
                .map(|token| token.trim().to_ascii_lowercase())
                .filter(|token| !token.is_empty()),
        );
    }
    listed
}

/// Why an upstream attempt failed.
pub(crate) enum UpstreamFault {
    /// The request never came back: connect/TLS/read failure.
    Transport(reqwest::Error),
    /// The provider row could not be used (key or static header undecryptable).
    Config(String),
}

fn is_json_error_body(body: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(body)
        .map(|value| value.get("error").is_some())
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Errors & headers
// ---------------------------------------------------------------------------

fn auth_error_rejection(request_id: uuid::Uuid, error: AuthError) -> Response {
    error_response(
        StatusCode::UNAUTHORIZED,
        error.code(),
        "authentication_error",
        error.message(),
        request_id,
    )
}

fn internal_error(request_id: uuid::Uuid, detail: &str) -> Response {
    tracing::error!(request_id = %request_id, detail, "internal error");
    error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        "server_error",
        "internal router error",
        request_id,
    )
}

/// Attach headers to a finished response (rate-limit / quota headers must appear
/// on both the success path and the rejections).
fn attach(mut response: Response, headers: HeaderMap) -> Response {
    if !headers.is_empty() {
        response.headers_mut().extend(headers);
    }
    response
}

fn attach_header(mut response: Response, name: &'static str, value: &str) -> Response {
    if let Ok(value) = HeaderValue::from_str(value) {
        response
            .headers_mut()
            .insert(HeaderName::from_static(name), value);
    }
    response
}

/// The OpenAI-shaped error body (`docs/api.md §3`).
fn error_response(
    status: StatusCode,
    code: &str,
    error_type: &str,
    message: &str,
    request_id: uuid::Uuid,
) -> Response {
    let mut response = (
        status,
        axum::Json(json!({
            "error": {
                "message": message,
                "type": error_type,
                "code": code,
                "request_id": request_id.to_string(),
            }
        })),
    )
        .into_response();
    if let Ok(value) = HeaderValue::from_str(&request_id.to_string()) {
        response
            .headers_mut()
            .insert(HeaderName::from_static("x-request-id"), value);
    }
    response
}

fn rate_limit_headers(decision: &Decision) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in [
        ("x-ratelimit-limit-requests", decision.limit),
        ("x-ratelimit-remaining-requests", decision.remaining),
        ("x-ratelimit-reset-requests", decision.reset_secs),
    ] {
        if let Ok(value) = HeaderValue::from_str(&value.to_string()) {
            headers.insert(HeaderName::from_static(name), value);
        }
    }
    headers
}

fn optional_rate_limit_headers(decision: Option<Decision>) -> HeaderMap {
    decision
        .map(|decision| rate_limit_headers(&decision))
        .unwrap_or_default()
}

fn rate_limit_headers_opt(decision: Option<Decision>) -> HeaderMap {
    optional_rate_limit_headers(decision)
}

fn quota_headers(limit: i64, used: i64, warning: bool) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in [
        ("x-quota-limit-micro-usd", limit),
        ("x-quota-used-micro-usd", used),
    ] {
        if let Ok(value) = HeaderValue::from_str(&value.to_string()) {
            headers.insert(HeaderName::from_static(name), value);
        }
    }
    if warning {
        headers.insert(
            HeaderName::from_static("x-quota-warning"),
            HeaderValue::from_static("1"),
        );
    }
    headers
}
