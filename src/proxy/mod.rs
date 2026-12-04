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
use crate::cost::{self, Prices};
use crate::proxy::stream::StreamContext;
use crate::proxy::usage::{Outcome, UsageRecord};
use crate::quota::{self, Denied};
use crate::ratelimit::Decision;
use crate::state::AppState;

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
        .route("/v1/models", get(models))
        // Deliberately unimplemented upstream shapes: a documented JSON 404 with
        // no `usage_log` row, because the request is never admitted
        // (`docs/api.md §3`, §5).
        .route("/v1/embeddings", any(unsupported_endpoint))
        .route("/v1/responses", any(unsupported_endpoint))
        .route("/v1/completions", any(unsupported_endpoint))
        .route("/v2/chat/completions", any(unsupported_endpoint))
}

/// The alias + provider a request resolved to.
#[derive(Debug, Clone, FromRow)]
struct Route {
    /// Snapshotted into `usage_log.model_alias_id`.
    alias_id: i64,
    alias: String,
    upstream_model: String,
    price_in: i64,
    price_cached_in: Option<i64>,
    price_out: i64,
    alias_enabled: bool,
    alias_archived: bool,
    provider_id: i64,
    provider_uid: String,
    provider_name: String,
    base_url: String,
    auth_kind: String,
    /// `true` when the provider rotates its pool (`key_strategy='round_robin'`).
    ///
    /// T8 ships `fill_first` only, so this is not read yet — it is selected here,
    /// and asserted by the migration test, so T10 can switch on it without
    /// touching `resolve_route` again. Kept as a `bool` rather than the raw string
    /// so the "unknown strategy" case cannot silently behave like a strategy.
    #[allow(dead_code)]
    round_robin_keys: bool,
    extra_headers_json: String,
    provider_enabled: bool,
    provider_archived: bool,
}

impl Route {
    fn prices(&self) -> Prices {
        Prices::new(self.price_in, self.price_cached_in, self.price_out)
    }
}

async fn resolve_route(state: &AppState, alias: &str) -> Result<Option<Route>, sqlx::Error> {
    sqlx::query_as(
        "SELECT a.id AS alias_id, a.alias, a.upstream_model,
                a.price_in_micro_per_mtok AS price_in,
                a.price_cached_in_micro_per_mtok AS price_cached_in,
                a.price_out_micro_per_mtok AS price_out,
                a.enabled AS alias_enabled, (a.archived_at IS NOT NULL) AS alias_archived,
                p.id AS provider_id, p.uid AS provider_uid, p.name AS provider_name,
                p.base_url, p.auth_kind,
                (p.key_strategy = 'round_robin') AS round_robin_keys, p.extra_headers_json,
                p.enabled AS provider_enabled, (p.archived_at IS NOT NULL) AS provider_archived
           FROM model_alias a
           JOIN provider p ON p.id = a.provider_id
          WHERE a.alias = ?1 AND a.archived_at IS NULL",
    )
    .bind(alias)
    .fetch_optional(&state.pool)
    .await
}

/// `POST /v1/chat/completions` — gated pass-through (`docs/api.md §1`).
async fn chat_completions(State(state): State<AppState>, request: Request) -> Response {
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
    let stream = parsed
        .get("stream")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let max_tokens = parsed
        .get("max_tokens")
        .and_then(|value| value.as_i64())
        .or_else(|| parsed.get("max_completion_tokens").and_then(|v| v.as_i64()));

    // --- 4. routing --------------------------------------------------------
    let route = match resolve_route(&state, model).await {
        Ok(Some(route)) => route,
        Ok(None) => {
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
    if !route.alias_enabled
        || route.alias_archived
        || !route.provider_enabled
        || route.provider_archived
    {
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
    let reservation =
        match quota::reserve(&state.pool, &key, max_tokens, Some(route.price_out), ts).await {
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

    // --- 6. upstream -------------------------------------------------------
    let fetched = match forward(&state, &route, &parts.headers, &body, request_id, stream).await {
        Ok(response) => response,
        Err(message) => {
            quota::release(&state.pool, &reservation, state.now()).await;
            // An admitted request that never reached an upstream response is still
            // a request the operator wants to see (`docs/schema.md §7.2`: token
            // NULL, cost 0, `usage_source='missing'`).
            record(
                &state,
                UsageRecord {
                    request_id: request_id.to_string(),
                    ts,
                    client_key_id: Some(key.id),
                    key_label: Some(key.label.clone()),
                    model_alias_id: Some(route.alias_id),
                    alias: Some(route.alias.clone()),
                    provider_id: Some(route.provider_id),
                    provider_name: Some(route.provider_name.clone()),
                    upstream_model: Some(route.upstream_model.clone()),
                    status_code: i64::from(StatusCode::BAD_GATEWAY.as_u16()),
                    outcome: Outcome::UpstreamError,
                    stream,
                    tokens: None,
                    prices: Some(route.prices()),
                    cost_micro_usd: 0,
                    latency_ms: elapsed_ms(started),
                    ttft_ms: None,
                    error_code: Some("upstream_unavailable".to_string()),
                    upstream_request_id: None,
                    created_at: state.now(),
                },
            )
            .await;
            return attach(
                error_response(
                    StatusCode::BAD_GATEWAY,
                    "upstream_unavailable",
                    "upstream_error",
                    &message,
                    request_id,
                ),
                optional_rate_limit_headers(decision),
            );
        }
    };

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
                    alias_id: route.alias_id,
                    alias: route.alias.clone(),
                    provider_id: route.provider_id,
                    provider_name: route.provider_name.clone(),
                    upstream_model: route.upstream_model.clone(),
                    prices: route.prices(),
                    reservation,
                    upstream_request_id,
                },
                decision,
            );
        }
        Fetched::Buffered(upstream) => upstream,
    };

    // --- 7. settle ---------------------------------------------------------
    let tokens = cost::tokens_from_body(&upstream.body);
    let price = route.prices();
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
    let usage = quota::settle::Usage::new(charge.micro_usd, tokens.unwrap_or_default().total());
    let window = match quota::settle(
        &state.pool,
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

    // --- 8. usage log (batched; never blocks the response) -----------------
    let outcome = outcome_for(upstream.status);
    record(
        &state,
        UsageRecord {
            request_id: request_id.to_string(),
            ts,
            client_key_id: Some(key.id),
            key_label: Some(key.label.clone()),
            model_alias_id: Some(route.alias_id),
            alias: Some(route.alias.clone()),
            provider_id: Some(route.provider_id),
            provider_name: Some(route.provider_name.clone()),
            upstream_model: Some(route.upstream_model.clone()),
            status_code: i64::from(upstream.status.as_u16()),
            outcome,
            stream,
            tokens,
            prices: Some(price),
            cost_micro_usd: charge.micro_usd,
            latency_ms: elapsed_ms(started),
            ttft_ms: None,
            error_code: upstream.error_code(),
            upstream_request_id: upstream_request_id(&upstream.headers),
            created_at: state.now(),
        },
    )
    .await;

    let warning = window.is_warning(key.quota_limit(), warn_ratio_pct);
    tracing::info!(
        request_id = %request_id,
        client_key_id = key.id,
        alias = %route.alias,
        provider = %route.provider_name,
        upstream_model = %route.upstream_model,
        status = upstream.status.as_u16(),
        stream,
        cost_micro_usd = charge.micro_usd,
        total_tokens = usage.total_tokens,
        used_micro_usd = window.used_micro_usd,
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
            "{path} is not implemented by this router; only /v1/chat/completions \
             and /v1/models are proxied"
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
            upstream_model: None,
            status_code: i64::from(status.as_u16()),
            outcome: Outcome::ClientError,
            stream,
            tokens: None,
            prices: None,
            cost_micro_usd: 0,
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
/// columns on `model_alias` are kept equal to (`docs/routing.md §3`). The JSON
/// shape is deliberately unchanged: no target information leaks into the OpenAI
/// response, because strict OpenAI clients reject unknown fields.
async fn models(State(state): State<AppState>, request: Request) -> Response {
    let request_id = uuid::Uuid::now_v7();
    let header = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    if let Err(error) = client_key::authenticate(&state, header, state.now()).await {
        return auth_error_rejection(request_id, error);
    }

    // `t.id = (SELECT MIN(...))` rather than a window function or a `GROUP BY`: it
    // uses the `model_alias_target` unique index on `(model_alias_id, priority)`
    // and cannot fan out an alias into two rows. An alias with no live target is
    // simply absent from the catalogue — it has nothing to serve.
    let rows: Vec<ModelRow> = match sqlx::query_as(
        "SELECT a.alias AS alias,
                p.name AS provider_name,
                t.context_window AS context_window
           FROM model_alias a
           JOIN model_alias_target t
                ON t.id = (SELECT t2.id FROM model_alias_target t2
                            WHERE t2.model_alias_id = a.id
                              AND t2.archived_at IS NULL AND t2.enabled = 1
                            ORDER BY t2.priority, t2.id LIMIT 1)
           JOIN provider p ON p.id = t.provider_id
          WHERE a.enabled = 1 AND a.archived_at IS NULL
            AND p.enabled = 1 AND p.archived_at IS NULL
          ORDER BY a.alias",
    )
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
enum Fetched {
    /// A live SSE stream: forward frame by frame, never buffer (`T5`).
    Sse(reqwest::Response),
    /// Everything else, read into memory so it can be inspected and logged.
    Buffered(UpstreamResponse),
}

/// A forwarded upstream response, buffered.
struct UpstreamResponse {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl UpstreamResponse {
    fn into_response(self, request_id: uuid::Uuid) -> Response {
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

/// Send the client's body verbatim to the alias' provider (`docs/api.md §1`).
///
/// The body is buffered before it is sent, so "nothing has reached the client
/// yet" is structurally true for the whole function — the condition under which
/// a single retry is safe. The retry is limited to `is_connect()`: a refused or
/// unreachable connect provably never reached the upstream application, so it
/// cannot have been billed. A **timeout** is *not* retried even though it also
/// precedes the first client byte: `docs/spec.md §9` decision 14 rejects retries
/// because a POST `/v1/chat/completions` is not idempotent and a timeout does not
/// prove the upstream skipped the work — retrying one would double-charge.
async fn forward(
    state: &AppState,
    route: &Route,
    client_headers: &HeaderMap,
    body: &Bytes,
    request_id: uuid::Uuid,
    wants_stream: bool,
) -> Result<Fetched, String> {
    let mut attempt = 0u8;
    let response = loop {
        attempt += 1;
        match send_once(state, route, client_headers, body, request_id, wants_stream).await {
            Ok(response) => break response,
            Err(UpstreamFault::Config(message)) => return Err(message),
            Err(UpstreamFault::Transport(error)) => {
                // Connect failures are the only retryable class: the TCP/TLS
                // handshake never completed, so no request was delivered.
                if attempt == 1 && error.is_connect() {
                    tracing::warn!(
                        request_id = %request_id,
                        provider = %route.provider_name,
                        error = %error,
                        "upstream connect failed — retrying once"
                    );
                    continue;
                }
                // Never log the body or the headers, only the transport failure.
                tracing::warn!(request_id = %request_id, error = %error, "upstream request failed");
                return Err(if error.is_timeout() {
                    "upstream timed out".to_string()
                } else if error.is_connect() {
                    "cannot connect to the upstream provider".to_string()
                } else {
                    "upstream request failed".to_string()
                });
            }
        }
    };

    let status =
        StatusCode::from_u16(response.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);

    // Decide *before* reading the body: a stream is forwarded as it arrives, so
    // nothing may consume it here (`docs/spec.md §4.2`).
    if wants_stream && status.is_success() && is_sse_response(response.headers()) {
        return Ok(Fetched::Sse(response));
    }

    let headers = response.headers().clone();
    let bytes = response.bytes().await.map_err(|error| {
        tracing::warn!(request_id = %request_id, error = %error, "cannot read the upstream body");
        "upstream body could not be read".to_string()
    })?;

    // A 5xx that is not a structured JSON error is an infrastructure failure, not
    // a model answer: answer 502 with our own error body (`docs/api.md §3`).
    if status.is_server_error() && !is_json_error_body(&bytes) {
        tracing::warn!(
            request_id = %request_id,
            upstream_status = status.as_u16(),
            "upstream returned a non-JSON 5xx"
        );
        return Err(format!(
            "upstream returned {} without a JSON error body",
            status.as_u16()
        ));
    }

    Ok(Fetched::Buffered(UpstreamResponse {
        status,
        headers,
        body: bytes,
    }))
}

fn is_sse_response(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(is_event_stream)
        .unwrap_or(false)
}

/// Why an upstream attempt failed.
enum UpstreamFault {
    /// The request never came back: connect/TLS/read failure.
    Transport(reqwest::Error),
    /// The provider row could not be used (key or static header undecryptable).
    Config(String),
}

/// One upstream round trip, with every header decision in one place.
async fn send_once(
    state: &AppState,
    route: &Route,
    client_headers: &HeaderMap,
    body: &Bytes,
    request_id: uuid::Uuid,
    wants_stream: bool,
) -> Result<reqwest::Response, UpstreamFault> {
    let url = format!("{}/chat/completions", route.base_url.trim_end_matches('/'));

    // `Bytes` clones are refcount bumps, so a retry re-sends the same buffer.
    let mut request = state.http.post(&url).body(body.clone());
    // Read the client's `Connection` once, before any header is skipped.
    let listed = connection_listed(client_headers);
    for (name, value) in client_headers {
        // `HeaderName` is already lowercase, and so are the listed tokens.
        let lower = name.as_str();
        if is_hop_by_hop(lower)
            || listed.iter().any(|token| token == lower)
            || lower == "authorization"
            || lower == "content-length"
            || lower == "host"
            || lower == "accept-encoding"
        {
            continue;
        }
        request = request.header(name, value);
    }

    // Router-owned headers.
    request = request.header("x-request-id", request_id.to_string());
    // `docs/api.md §1`: a stream must not be compressed on the wire — a gzip
    // frame would both break the byte-identical guarantee and hide the `data:`
    // lines from the usage tee.
    if wants_stream {
        request = request.header("accept-encoding", "identity");
    }

    // Provider credentials (`docs/providers.md` §4.1): only a `bearer` provider
    // carries an `Authorization` header; a static header can never stand in for it.
    if route.auth_kind == "bearer" {
        // The key lives in the provider's pool, never in `provider` (B2). T8 picks
        // the first live key by `(priority, id)`; the strategy matrix lands in T10.
        let found = crate::admin::provider_keys::select_fill_first(state, route.provider_id)
            .await
            .map_err(|error| {
                tracing::error!(
                    provider = %route.provider_name,
                    error = %error,
                    "cannot read the provider key pool"
                );
                UpstreamFault::Config("không đọc được key pool của provider".to_string())
            })?;
        let Some(key) = found else {
            // Unreachable while the B1 trigger holds; a loud config error beats
            // sending an unauthenticated request that the upstream would bill as
            // a 401 the client cannot act on.
            tracing::error!(provider = %route.provider_name, "bearer provider has no live key");
            return Err(UpstreamFault::Config(
                "provider chưa có key khả dụng".to_string(),
            ));
        };
        let secret = key
            .open(state, &route.provider_uid)
            .inspect_err(|_| {
                tracing::error!(provider = %route.provider_name, "cannot decrypt the upstream key");
            })
            .map_err(UpstreamFault::Config)?;
        request = request.header(AUTHORIZATION, format!("Bearer {secret}"));
    }
    let extra = crate::admin::providers::open_static_headers(
        state,
        &route.provider_uid,
        &route.extra_headers_json,
    )
    .inspect_err(|_| {
        tracing::error!(
            provider = %route.provider_name,
            "cannot decrypt a static upstream header"
        );
    })
    .map_err(UpstreamFault::Config)?;
    for (name, value) in extra {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            request = request.header(name, value);
        }
    }

    request.send().await.map_err(UpstreamFault::Transport)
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
