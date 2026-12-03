//! The OpenAI-compatible data plane (`docs/api.md §1`).
//!
//! T3 delivers the **gate** every proxied request walks through, in this order
//! (the order is the contract, `docs/spec.md §4.1`):
//!
//! ```text
//! 401 client key  →  429 rate limit  →  413/400 body  →  404/403 routing
//!                 →  429 quota admission (reserve est_cost)
//!                 →  upstream  →  settle (charge cost, drop reservation)
//! ```
//!
//! Everything that rejects a request answers before a single byte goes upstream,
//! which is what the `wiremock` assertions in `tests/quota.rs` rely on.
//!
//! Scope note: T4 owns `usage_log` (the batched writer), `/v1/models` and the log
//! fields; T5 owns true SSE pass-through. Here the upstream body is buffered — a
//! `stream: true` request works end to end but arrives in one piece — because the
//! quota settlement of this task needs the `usage` block, and T5 replaces this
//! path with a byte-by-byte forward.

use std::time::Instant;

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::header::{ACCEPT_ENCODING, AUTHORIZATION, RETRY_AFTER};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use serde_json::json;
use sqlx::FromRow;

use crate::client_key::{self, AuthError};
use crate::cost::{self, Prices};
use crate::quota::settle::Usage;
use crate::quota::{self, Denied};
use crate::ratelimit::Decision;
use crate::state::AppState;

/// Body cap from `docs/api.md §3` (`413 payload_too_large`).
pub const MAX_BODY_BYTES: usize = 10 * 1024 * 1024;

/// Hop-by-hop headers plus the ones the router owns; never forwarded either way
/// (`docs/api.md §1`).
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
    Router::new().route("/v1/chat/completions", post(chat_completions))
}

/// The alias + provider a request resolved to.
#[derive(Debug, Clone, FromRow)]
struct Route {
    /// Kept for the T4 `usage_log` writer, which snapshots the alias id.
    #[allow(dead_code)]
    alias_id: i64,
    alias: String,
    upstream_model: String,
    price_in: i64,
    price_cached_in: Option<i64>,
    price_out: i64,
    alias_enabled: bool,
    alias_archived: bool,
    provider_uid: String,
    provider_name: String,
    base_url: String,
    auth_kind: String,
    api_key_cipher: String,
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
                p.uid AS provider_uid, p.name AS provider_name, p.base_url, p.auth_kind,
                p.api_key_cipher, p.extra_headers_json,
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
    let now_ms = state.now();

    // --- 1. client key -----------------------------------------------------
    let header = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    let key = match client_key::authenticate(&state, header, now_ms).await {
        Ok(key) => key,
        Err(error) => return auth_error_rejection(request_id, error),
    };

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
            return error_response(
                StatusCode::NOT_FOUND,
                "model_not_found",
                "invalid_request_error",
                &format!("model \"{model}\" is not configured on this router"),
                request_id,
            );
        }
        Err(error) => return internal_error(request_id, &error.to_string()),
    };
    if !route.alias_enabled
        || route.alias_archived
        || !route.provider_enabled
        || route.provider_archived
    {
        return error_response(
            StatusCode::FORBIDDEN,
            "provider_disabled",
            "permission_error",
            &format!("model \"{model}\" is currently disabled"),
            request_id,
        );
    }

    // --- 5. quota admission (synchronous, before the upstream call) --------
    let reservation =
        match quota::reserve(&state.pool, &key, max_tokens, Some(route.price_out), now_ms).await {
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
                            used * 100 >= limit.saturating_mul(key.warn_ratio_pct),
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
    let upstream = match forward(&state, &route, &parts.headers, body, request_id, stream).await {
        Ok(response) => response,
        Err(message) => {
            quota::release(&state.pool, &reservation, state.now()).await;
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
    let usage = Usage::new(charge.micro_usd, tokens.unwrap_or_default().total());
    let window = match quota::settle(
        &state.pool,
        &reservation,
        usage,
        key.warn_ratio_pct,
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

    let warning = window.is_warning(key.quota_limit(), key.warn_ratio_pct);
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
}

fn copy_upstream_headers(target: &mut HeaderMap, source: &HeaderMap) {
    for (name, value) in source {
        let lower = name.as_str();
        if HOP_BY_HOP.contains(&lower) || lower == "content-length" || lower == "server" {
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

/// Send the client's body verbatim to the alias' provider (`docs/api.md §1`).
async fn forward(
    state: &AppState,
    route: &Route,
    client_headers: &HeaderMap,
    body: Bytes,
    request_id: uuid::Uuid,
    stream: bool,
) -> Result<UpstreamResponse, String> {
    let url = format!("{}/chat/completions", route.base_url.trim_end_matches('/'));

    let mut request = state.http.post(&url).body(body);
    for (name, value) in client_headers {
        let lower = name.as_str();
        if HOP_BY_HOP.contains(&lower)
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
    if stream {
        // `docs/api.md §1`: identity encoding while streaming, so no chunk is
        // buffered by a decompressor.
        request = request.header(ACCEPT_ENCODING, "identity");
    }

    // Provider credentials.
    if route.auth_kind == "bearer" {
        let secret = crate::admin::providers::open_upstream_key(
            state,
            &route.provider_uid,
            &route.api_key_cipher,
        )
        .inspect_err(|_| {
            tracing::error!(provider = %route.provider_name, "cannot decrypt the upstream key");
        })?;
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
    })?;
    for (name, value) in extra {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            request = request.header(name, value);
        }
    }

    let response = request.send().await.map_err(|error| {
        // Never log the body or the headers, only the transport failure.
        tracing::warn!(request_id = %request_id, error = %error, "upstream request failed");
        if error.is_timeout() {
            "upstream timed out".to_string()
        } else if error.is_connect() {
            "cannot connect to the upstream provider".to_string()
        } else {
            "upstream request failed".to_string()
        }
    })?;

    let status =
        StatusCode::from_u16(response.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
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

    Ok(UpstreamResponse {
        status,
        headers,
        body: bytes,
    })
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
