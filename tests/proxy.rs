//! T4 / HYP-308 — chat proxy non-stream, `/v1/models`, usage log
//! (`docs/tasks.md §T4` AC-1…AC-7).
//!
//! Every test drives the real router over TCP against a `wiremock` upstream. The
//! proxy claims it forwards the body verbatim and swaps only the credentials, so
//! the assertions here compare **raw bytes** and the headers the mock actually
//! received — never a re-serialised copy.

mod common;

use std::sync::Arc;

use common::*;
use llm_router::clock::FixedClock;
use wiremock::matchers::{header_exists, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// 2026-05-01T00:00:00Z — start of a month, so `day` and `month` share a start.
const MAY_1: i64 = 1_777_593_600_000;

const PRICE_IN: i64 = 200_000; // 0.2 USD / 1M uncached input tokens
const PRICE_CACHED: i64 = 50_000; // 0.05 USD / 1M cached input tokens
const PRICE_OUT: i64 = 800_000; // 0.8 USD / 1M completion tokens

/// prompt=10, completion=10, no cache → 2 + 8 = 10 micro-USD.
const COST_PER_REQUEST: i64 = 10;

fn upstream_body(prompt: i64, completion: i64) -> String {
    serde_json::json!({
        "id": "chatcmpl-1",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": "pong" },
            "finish_reason": "stop",
        }],
        "usage": {
            "prompt_tokens": prompt,
            "completion_tokens": completion,
            "total_tokens": prompt + completion,
            "prompt_tokens_details": { "cached_tokens": 0 },
        },
    })
    .to_string()
}

/// A wiremock upstream answering every chat completion with `body`, and keeping
/// the requests so the test can inspect what the router actually sent.
async fn upstream(body: String) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body, "application/json"))
        .mount(&server)
        .await;
    server
}

async fn received(server: &MockServer) -> Vec<Request> {
    server.received_requests().await.unwrap_or_default()
}

/// Seed a provider pointing at `server` plus one alias; returns `(provider_id, alias_id)`.
async fn seed_route(
    harness: &Harness,
    browser: &mut Browser,
    server: &MockServer,
    alias: &str,
) -> (i64, i64) {
    seed_route_with(harness, browser, server, alias, "mock-model").await
}

/// Same, with the alias's upstream model named explicitly.
async fn seed_route_with(
    harness: &Harness,
    browser: &mut Browser,
    server: &MockServer,
    alias: &str,
    upstream_model: &str,
) -> (i64, i64) {
    let provider_id = harness
        .create_provider(
            browser,
            "mock",
            &format!("{}/v1", server.uri()),
            UPSTREAM_KEY,
        )
        .await;
    let reply = harness
        .create_alias(
            browser,
            alias,
            provider_id,
            upstream_model,
            PRICE_IN,
            Some(PRICE_CACHED),
            PRICE_OUT,
        )
        .await;
    assert_eq!(reply.status, 303, "alias create: {}", reply.body);
    let alias_id =
        sqlx::query_scalar("SELECT id FROM model_alias WHERE alias = ?1 ORDER BY id DESC LIMIT 1")
            .bind(alias)
            .fetch_one(&harness.state.pool)
            .await
            .expect("the alias row exists");
    (provider_id, alias_id)
}

fn chat_body(alias: &str) -> String {
    format!(r#"{{"model":"{alias}","messages":[{{"role":"user","content":"ping"}}]}}"#)
}

/// The body a well-behaved client sends, as **exact bytes**: unicode, an escaped
/// sequence, a nested unknown field, an integer and a float. Any re-serialisation
/// would change at least one of these (key order, `\u` escapes, float form), which
/// is precisely what AC-1 forbids.
const VERBATIM_BODY: &str = concat!(
    r#"{"model":"ds-flash","#,
    r#""temperature":0.70,"max_tokens":256,"stream":false,"#,
    r#""messages":[{"role":"system","content":"Bạn là trợ lý tiếng Việt 🌏 — giữ nguyên \"trích dẫn\"\n"#,
    r#"xuống dòng"},{"role":"user","content":"Xin chào 👋 emoji, dấu tiếng Việt: ặ ệ ỡ ự"}],"#,
    r#""vendor_specific_flag":"keep-me","metadata":{"trace":"abc\\ndef\u00e9","n":12345678901234},"#,
    r#""nested":{"list":[1,2.50,null,true,{"deep":"值"}]}}"#,
);

// ---------------------------------------------------------------------------
// AC-1 / HYP-452 — the upstream receives the client's bytes, except `model`
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_upstream_receives_the_client_body_byte_for_byte_except_model() {
    let server = upstream(upstream_body(10, 10)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    // HYP-452: the alias and the upstream id differ, which is the whole point of
    // the UI's alias → upstream mapping — before the fix the upstream was handed
    // `"model":"ds-flash"` and answered 400 (OpenCode Go, live).
    seed_route_with(
        &harness,
        &mut browser,
        &server,
        "ds-flash",
        "deepseek-v4.1-flash",
    )
    .await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_raw(
            "/v1/chat/completions",
            VERBATIM_BODY.as_bytes().to_vec(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    let requests = received(&server).await;
    assert_eq!(requests.len(), 1, "exactly one upstream call");
    let sent = requests[0].body.clone();
    // AC-2: byte surgery, not a re-serialisation — the client body with only the
    // `model` value spliced.
    let expected = VERBATIM_BODY.replacen(
        r#""model":"ds-flash""#,
        r#""model":"deepseek-v4.1-flash""#,
        1,
    );
    assert_eq!(
        sent,
        expected.as_bytes().to_vec(),
        "AC-1: the upstream must receive the client's bytes with only `model` changed, got:\n{}",
        String::from_utf8_lossy(&sent)
    );
    assert!(
        !String::from_utf8_lossy(&sent).contains(r#""model":"ds-flash""#),
        "AC-1: the alias name never reaches the upstream"
    );
    // Spot-check the parts a re-serialiser would quietly normalise.
    let text = String::from_utf8(sent).unwrap();
    assert!(
        text.contains(r#""temperature":0.70"#),
        "float form preserved"
    );
    assert!(text.contains(r#"\"trích dẫn\""#), "escaped quote preserved");
    assert!(text.contains(r"\u00e9"), "unicode escape preserved");
    assert!(text.contains("Bạn là trợ lý"), "raw UTF-8 preserved");
    assert!(
        text.contains(r#""vendor_specific_flag":"keep-me""#),
        "unknown field preserved"
    );
}

// AC-3 / HYP-452 — an alias that mirrors its upstream id is not patched
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_alias_whose_upstream_id_is_its_own_name_is_forwarded_unaltered() {
    let server = upstream(upstream_body(10, 10)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route_with(&harness, &mut browser, &server, "ds-flash", "ds-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_raw(
            "/v1/chat/completions",
            VERBATIM_BODY.as_bytes().to_vec(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    let requests = received(&server).await;
    assert_eq!(
        requests[0].body,
        VERBATIM_BODY.as_bytes().to_vec(),
        "AC-3: alias == upstream id ⇒ no patch, byte-identical"
    );
}

// ---------------------------------------------------------------------------
// AC-2 — credential swap, `host` stripped, other headers forwarded
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_authorization_header_is_replaced_and_host_is_not_forwarded() {
    let server = upstream(upstream_body(10, 10)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_raw(
            "/v1/chat/completions",
            chat_body("ds-flash").into_bytes(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
                ("x-custom", "forward-me-please"),
                ("user-agent", "curl/8.0.1"),
            ],
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    let requests = received(&server).await;
    assert_eq!(requests.len(), 1);
    let headers = &requests[0].headers;

    let authorization = headers
        .get("authorization")
        .expect("AC-2: the upstream call carries an Authorization header")
        .to_str()
        .unwrap();
    assert_eq!(
        authorization,
        format!("Bearer {UPSTREAM_KEY}"),
        "AC-2: the client key is replaced by the decrypted upstream key"
    );
    assert!(
        !authorization.contains(&key),
        "the client's own key must never reach the upstream"
    );

    assert!(
        headers.get("host").is_none() || headers.get("host").unwrap().to_str().unwrap().ends_with(&upstream_host(&server)),
        "AC-2: `host` is rewritten by the HTTP client to the upstream, never the router's own value"
    );
    assert_eq!(
        headers.get("x-custom").unwrap().to_str().unwrap(),
        "forward-me-please",
        "AC-2: a custom header is forwarded verbatim"
    );
    assert_eq!(
        headers.get("content-type").unwrap().to_str().unwrap(),
        "application/json"
    );
    // HYP-450 AC-1: the client's `user-agent` never travels; the upstream sees
    // the router's own, so an edge provider cannot block one SDK for everybody.
    assert_eq!(
        headers.get("user-agent").unwrap().to_str().unwrap(),
        llm_router::proxy::attempts::ROUTER_USER_AGENT,
        "AC-1: the upstream gets the router's UA, not `curl/8.0.1`"
    );
}

/// HYP-450 AC-1: any client UA ends up as the router's UA upstream.
#[tokio::test]
async fn whatever_user_agent_the_client_sends_the_upstream_sees_the_routers() {
    let server = upstream(upstream_body(10, 10)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    for ua in [
        "Python-urllib/3.11",
        "Go-http-client/2.0",
        "Mozilla/5.0 (Macintosh) Chrome/131.0 Safari/537.36",
    ] {
        let reply = harness
            .client()
            .post_raw(
                "/v1/chat/completions",
                chat_body("ds-flash").into_bytes(),
                &[
                    ("content-type", "application/json"),
                    ("authorization", &format!("Bearer {key}")),
                    ("user-agent", ua),
                ],
            )
            .await;
        assert_eq!(reply.status, 200, "{ua}: {}", reply.body);
    }

    for request in received(&server).await {
        assert_eq!(
            request.headers.get("user-agent").unwrap().to_str().unwrap(),
            llm_router::proxy::attempts::ROUTER_USER_AGENT,
            "AC-1: the client UA is dropped, the router's UA is sent"
        );
    }
}

fn upstream_host(server: &MockServer) -> String {
    server.uri().trim_start_matches("http://").to_string()
}

// ---------------------------------------------------------------------------
// AC-3 — status, body and headers are forwarded; router adds its own
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_upstream_status_body_and_headers_are_forwarded_verbatim() {
    let server = MockServer::start().await;
    let body = upstream_body(7, 11);
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("x-upstream-trace", "trace-42")
                .insert_header("openai-organization", "org-abc")
                .insert_header("x-ratelimit-remaining-requests", "999")
                .set_body_raw(body.clone(), "application/json"),
        )
        .mount(&server)
        .await;

    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;
    let (key, key_row_id) = harness
        .create_key(
            &mut harness.admin().await,
            &KeyFields::default().quota(1_000_000).rpm(60),
        )
        .await;

    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body, body, "AC-3: the body is untouched");

    assert_eq!(
        reply.header("x-upstream-trace"),
        Some("trace-42"),
        "AC-3: an upstream header is forwarded"
    );
    assert_eq!(reply.header("openai-organization"), Some("org-abc"));

    let request_id = reply
        .header("x-request-id")
        .expect("AC-3: every response carries x-request-id")
        .to_string();
    assert_eq!(request_id.len(), 36, "uuid v7: {request_id}");
    assert_eq!(
        request_id.as_bytes()[14],
        b'7',
        "the request id is a v7 UUID: {request_id}"
    );

    // The router owns the quota headers: the upstream's own `x-ratelimit-*` must
    // not shadow the values reported for this key.
    // ceil(7 × 200_000 / 1e6) = 2, ceil(11 × 800_000 / 1e6) = 9 → 11 micro-USD.
    assert_eq!(
        reply.header("x-quota-used-micro-usd"),
        Some("11"),
        "AC-3: the router reports the charge of this request"
    );
    assert_eq!(reply.header("x-quota-limit-micro-usd"), Some("1000000"));
    // The upstream echoed `x-ratelimit-remaining-requests: 999`. That describes the
    // *upstream's* budget, not this key's, so it is not forwarded: the header the
    // client sees is the router's own for `rpm_limit=60`.
    assert_eq!(
        reply.header("x-ratelimit-limit-requests"),
        Some("60"),
        "AC-3: the router reports its own rate limit"
    );
    assert_ne!(
        reply.header("x-ratelimit-remaining-requests"),
        Some("999"),
        "an upstream rate-limit echo must not shadow the router's own accounting"
    );
    assert_eq!(
        harness
            .window(key_row_id, "month")
            .await
            .unwrap()
            .used_micro_usd,
        11,
        "the charge uses the upstream's real token counts"
    );
}

#[tokio::test]
async fn an_upstream_error_status_and_body_are_forwarded_with_the_router_request_id() {
    let server = MockServer::start().await;
    let upstream_error = serde_json::json!({
        "error": {
            "message": "model overloaded",
            "type": "server_error",
            "code": "overloaded",
        }
    })
    .to_string();
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(503)
                .insert_header("retry-after", "3")
                .set_body_raw(upstream_error.clone(), "application/json"),
        )
        .mount(&server)
        .await;

    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(
        reply.status, 503,
        "docs/api.md §3: the upstream status is forwarded"
    );
    assert_eq!(reply.body, upstream_error, "the upstream body is forwarded");
    assert_eq!(reply.header("retry-after"), Some("3"));
    assert!(reply.header("x-request-id").is_some());

    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status_code, 503);
    assert_eq!(rows[0].outcome, "upstream_error");
    assert_eq!(
        rows[0].error_code.as_deref(),
        Some("overloaded"),
        "AC: the upstream's own error.code is recorded"
    );
    assert_eq!(rows[0].usage_source, "missing");
    assert_eq!(rows[0].prompt_tokens, None);
    assert_eq!(rows[0].cost_micro_usd, 0);
}

// ---------------------------------------------------------------------------
// AC-4 — unknown alias: 404, upstream untouched, still logged
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_unknown_alias_answers_404_without_calling_the_upstream() {
    let server = upstream(upstream_body(10, 10)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("nope-alias"), Some(&key))
        .await;
    assert_eq!(reply.status, 404, "{}", reply.body);
    assert!(
        reply.body.contains("model_not_found"),
        "AC-4: got {}",
        reply.body
    );
    assert_eq!(
        received(&server).await.len(),
        0,
        "AC-4: the rejected request must never reach the upstream"
    );

    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 1, "the rejection is logged");
    assert_eq!(rows[0].status_code, 404);
    assert_eq!(rows[0].outcome, "client_error");
    assert_eq!(rows[0].error_code.as_deref(), Some("model_not_found"));
    assert_eq!(rows[0].alias, None, "no alias was resolved");
    assert_eq!(rows[0].usage_source, "missing");
}

#[tokio::test]
async fn a_disabled_provider_answers_403_without_calling_the_upstream() {
    let server = upstream(upstream_body(10, 10)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (provider_id, _) = seed_route(&harness, &mut browser, &server, "ds-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let csrf = browser.csrf(&format!("/providers/{provider_id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{provider_id}/toggle"),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(reply.status, 200, "toggle: {}", reply.body);

    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(reply.status, 403, "{}", reply.body);
    assert!(reply.body.contains("provider_disabled"));
    assert_eq!(
        received(&server).await.len(),
        0,
        "a disabled provider is never called"
    );
}

// ---------------------------------------------------------------------------
// AC-5 — one request produces one complete `usage_log` row
// ---------------------------------------------------------------------------

#[tokio::test]
async fn one_request_writes_one_complete_usage_row() {
    let clock = Arc::new(FixedClock::new(MAY_1 + 3_600_000));
    let server = upstream(upstream_body(10, 10)).await;
    let harness = Harness::start_fixed_clock(clock).await;
    let mut browser = harness.admin().await;
    let (provider_id, alias_id) = seed_route(&harness, &mut browser, &server, "ds-flash").await;
    let (key, key_row_id) = harness
        .create_key(
            &mut harness.admin().await,
            &KeyFields::default().label("laptop"),
        )
        .await;

    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let request_id = reply.header("x-request-id").unwrap().to_string();

    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 1, "AC-5: exactly one row per request");
    let row = &rows[0];

    assert_eq!(row.request_id, request_id, "AC-5: matches x-request-id");
    assert_eq!(row.ts, MAY_1 + 3_600_000, "AC-5: request timestamp");
    assert_eq!(row.client_key_id, Some(key_row_id), "AC-5: key attribution");
    assert_eq!(row.key_label.as_deref(), Some("laptop"), "label snapshot");
    assert_eq!(row.model_alias_id, Some(alias_id));
    assert_eq!(row.alias.as_deref(), Some("ds-flash"));
    assert_eq!(row.provider_id, Some(provider_id));
    assert_eq!(row.provider_name.as_deref(), Some("mock"));
    assert_eq!(
        row.upstream_model.as_deref(),
        Some("mock-model"),
        "AC-5: the upstream model, not the alias"
    );
    assert_eq!(row.status_code, 200);
    assert_eq!(row.outcome, "ok");
    assert_eq!(row.stream, 0, "a non-stream request");
    assert_eq!(row.prompt_tokens, Some(10));
    assert_eq!(row.completion_tokens, Some(10));
    assert_eq!(row.cached_tokens, Some(0));
    assert_eq!(row.total_tokens, Some(20));
    assert_eq!(row.price_in_snapshot, Some(PRICE_IN), "price snapshot");
    assert_eq!(row.price_cached_in_snapshot, Some(PRICE_CACHED));
    assert_eq!(row.price_out_snapshot, Some(PRICE_OUT));
    assert_eq!(row.cost_micro_usd, COST_PER_REQUEST);
    assert_eq!(row.usage_source, "upstream");
    assert!(row.latency_ms >= 0, "latency is recorded");
    assert_eq!(row.ttft_ms, None, "no ttft without a stream");
    assert_eq!(row.error_code, None);

    // AC-5: the quota window agrees with the logged cost.
    let window = harness.window(key_row_id, "month").await.unwrap();
    assert_eq!(window.used_micro_usd, row.cost_micro_usd);
    assert_eq!(window.pending_micro_usd, 0);
}

#[tokio::test]
async fn a_response_without_usage_is_logged_with_null_tokens_and_zero_cost() {
    let server = upstream(
        serde_json::json!({
            "id": "chatcmpl-2",
            "object": "chat.completion",
            "choices": [{ "index": 0, "message": { "role": "assistant", "content": "pong" } }],
        })
        .to_string(),
    )
    .await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(reply.status, 200);

    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].usage_source, "missing", "docs/schema.md §7.2");
    assert_eq!(rows[0].prompt_tokens, None);
    assert_eq!(rows[0].completion_tokens, None);
    assert_eq!(rows[0].total_tokens, None);
    assert_eq!(rows[0].cost_micro_usd, 0);
    assert_eq!(rows[0].outcome, "ok", "the request itself succeeded");
}

#[tokio::test]
async fn a_cached_token_count_is_recorded_and_priced_at_the_cached_rate() {
    let server = upstream(
        serde_json::json!({
            "id": "chatcmpl-3",
            "object": "chat.completion",
            "choices": [],
            "usage": {
                "prompt_tokens": 10,
                "completion_tokens": 10,
                "total_tokens": 20,
                "prompt_tokens_details": { "cached_tokens": 4 },
            },
        })
        .to_string(),
    )
    .await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(reply.status, 200);

    let rows = harness.usage_rows().await;
    assert_eq!(rows[0].cached_tokens, Some(4), "the cache field is kept");
    // ceil(6 × 200_000/1e6)=2 (uncached) + ceil(4 × 50_000/1e6)=1 + ceil(10 × 800_000/1e6)=8.
    assert_eq!(rows[0].cost_micro_usd, 11);
}

#[tokio::test]
async fn a_price_edit_does_not_rewrite_the_cost_of_past_requests() {
    let server = upstream(upstream_body(10, 10)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (_, alias_id) = seed_route(&harness, &mut browser, &server, "ds-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(reply.status, 200);
    let rows = harness.usage_rows().await;
    assert_eq!(rows[0].cost_micro_usd, COST_PER_REQUEST);

    // Double the price through the admin UI.
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let provider_id = rows[0].provider_id.unwrap().to_string();
    let reply = browser
        .post_form(
            &format!("/models/{alias_id}"),
            &[
                ("alias", "ds-flash"),
                ("plane", "llm"),
                ("provider_id", &provider_id),
                ("upstream_model", "mock-model"),
                ("price_in", &(PRICE_IN * 2).to_string()),
                ("price_cached_in", &(PRICE_CACHED * 2).to_string()),
                ("price_out", &(PRICE_OUT * 2).to_string()),
                ("context_window", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "alias update: {}", reply.body);

    let rows = harness.usage_rows().await;
    assert_eq!(
        rows[0].cost_micro_usd, COST_PER_REQUEST,
        "docs/schema.md §7: the row keeps the prices it was charged"
    );
    assert_eq!(rows[0].price_in_snapshot, Some(PRICE_IN));
}

// ---------------------------------------------------------------------------
// AC-6 — `/v1/models` lists exactly the live aliases
// ---------------------------------------------------------------------------

#[tokio::test]
async fn models_lists_only_enabled_aliases_on_live_providers() {
    let server = upstream(upstream_body(10, 10)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let provider_id = harness
        .create_provider(
            &mut browser,
            "mock",
            &format!("{}/v1", server.uri()),
            UPSTREAM_KEY,
        )
        .await;
    for alias in ["ds-flash", "ds-pro"] {
        let reply = harness
            .create_alias(
                &mut browser,
                alias,
                provider_id,
                "mock-model",
                PRICE_IN,
                Some(PRICE_CACHED),
                PRICE_OUT,
            )
            .await;
        assert_eq!(reply.status, 303);
    }
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness.client().get_with_bearer("/v1/models", &key).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let body: serde_json::Value = serde_json::from_str(&reply.body).expect("JSON body");
    assert_eq!(body["object"], "list");
    let ids: Vec<String> = body["data"]
        .as_array()
        .expect("data is an array")
        .iter()
        .map(|model| model["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        ids,
        vec!["ds-flash".to_string(), "ds-pro".to_string()],
        "AC-6: only live aliases, sorted"
    );
    assert_eq!(body["data"][0]["object"], "model");
    assert_eq!(
        body["data"][0]["owned_by"], "mock",
        "owned_by = provider.name"
    );
}

#[tokio::test]
async fn models_requires_a_client_key() {
    let harness = Harness::start().await;
    let reply = harness.client().get("/v1/models").await;
    assert_eq!(reply.status, 401, "{}", reply.body);
    assert!(reply.body.contains("unauthorized"));

    let reply = harness
        .client()
        .get_with_bearer("/v1/models", "sk-lr-not_a_real_key")
        .await;
    assert_eq!(reply.status, 401);
}

#[tokio::test]
async fn a_disabled_alias_or_provider_disappears_from_models() {
    let server = upstream(upstream_body(10, 10)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider(
            &mut browser,
            "mock",
            &format!("{}/v1", server.uri()),
            UPSTREAM_KEY,
        )
        .await;
    let alias_id = {
        let reply = harness
            .create_alias(
                &mut browser,
                "ds-flash",
                provider_id,
                "mock-model",
                PRICE_IN,
                None,
                PRICE_OUT,
            )
            .await;
        assert_eq!(reply.status, 303);
        sqlx::query_scalar::<_, i64>("SELECT id FROM model_alias WHERE alias = 'ds-flash'")
            .fetch_one(&harness.state.pool)
            .await
            .unwrap()
    };
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    // Aliases enabled → visible.
    let reply = harness.client().get_with_bearer("/v1/models", &key).await;
    let body: serde_json::Value = serde_json::from_str(&reply.body).unwrap();
    assert_eq!(body["data"].as_array().unwrap().len(), 1);

    // Disable the alias.
    let csrf = browser.csrf("/models").await;
    browser
        .post_form(&format!("/models/{alias_id}/toggle"), &[("_csrf", &csrf)])
        .await;
    let reply = harness.client().get_with_bearer("/v1/models", &key).await;
    let body: serde_json::Value = serde_json::from_str(&reply.body).unwrap();
    assert_eq!(
        body["data"].as_array().unwrap().len(),
        0,
        "AC-6: a disabled alias is hidden"
    );

    // Re-enable it, then disable the provider.
    let csrf = browser.csrf("/models").await;
    browser
        .post_form(&format!("/models/{alias_id}/toggle"), &[("_csrf", &csrf)])
        .await;
    let reply = harness.client().get_with_bearer("/v1/models", &key).await;
    let body: serde_json::Value = serde_json::from_str(&reply.body).unwrap();
    assert_eq!(body["data"].as_array().unwrap().len(), 1, "toggle back");

    let csrf = browser.csrf(&format!("/providers/{provider_id}")).await;
    browser
        .post_form(
            &format!("/providers/{provider_id}/toggle"),
            &[("_csrf", &csrf)],
        )
        .await;
    let reply = harness.client().get_with_bearer("/v1/models", &key).await;
    let body: serde_json::Value = serde_json::from_str(&reply.body).unwrap();
    assert_eq!(
        body["data"].as_array().unwrap().len(),
        0,
        "AC-6: a disabled provider hides its aliases"
    );
}

#[tokio::test]
async fn an_archived_alias_disappears_from_models() {
    let server = upstream(upstream_body(10, 10)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (_, alias_id) = seed_route(&harness, &mut browser, &server, "ds-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let csrf = browser.csrf("/models").await;
    let reply = browser
        .post_form(&format!("/models/{alias_id}/archive"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(reply.status, 200, "archive: {}", reply.body);

    let reply = harness.client().get_with_bearer("/v1/models", &key).await;
    let body: serde_json::Value = serde_json::from_str(&reply.body).unwrap();
    assert_eq!(body["data"].as_array().unwrap().len(), 0);
}

// ---------------------------------------------------------------------------
// AC-7 — the prompt never reaches the logs
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_log_and_the_database_never_contain_the_prompt_text() {
    const MARKER: &str = "HYP-308-PROMPT-MARKER-c4f1e8";
    let server = upstream(upstream_body(10, 10)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let body = serde_json::json!({
        "model": "ds-flash",
        "messages": [{ "role": "user", "content": MARKER }],
    })
    .to_string();
    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &body, Some(&key))
        .await;
    assert_eq!(reply.status, 200);
    assert!(!reply.body.contains(MARKER), "the upstream echo is not it");

    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 1, "the request was logged");
    // Every text column of the row, concatenated: the marker must appear nowhere.
    let dump = format!("{rows:?}");
    assert!(
        !dump.contains(MARKER),
        "AC-7: no prompt text in usage_log: {dump}"
    );

    let all_rows: Vec<(String, String)> =
        sqlx::query_as("SELECT key_label, COALESCE(alias,'') FROM usage_log")
            .fetch_all(&harness.state.pool)
            .await
            .unwrap();
    assert!(all_rows
        .iter()
        .all(|(label, alias)| !label.contains(MARKER) && !alias.contains(MARKER)));
}

// ---------------------------------------------------------------------------
// batching — the queue coalesces into one transaction and the flush is exact
// ---------------------------------------------------------------------------

#[tokio::test]
async fn many_requests_are_all_logged_and_the_quota_matches_the_sum() {
    let server = upstream(upstream_body(10, 10)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;
    let (key, key_row_id) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    for index in 0..8 {
        let reply = harness
            .client()
            .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
            .await;
        assert_eq!(reply.status, 200, "request {index}: {}", reply.body);
    }

    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 8, "every request is logged exactly once");
    assert!(
        rows.iter()
            .all(|row| row.cost_micro_usd == COST_PER_REQUEST),
        "each row carries its own cost"
    );

    let unique: std::collections::HashSet<&str> =
        rows.iter().map(|row| row.request_id.as_str()).collect();
    assert_eq!(unique.len(), 8, "request ids are unique");

    let window = harness.window(key_row_id, "month").await.unwrap();
    assert_eq!(window.used_micro_usd, 8 * COST_PER_REQUEST);
    assert_eq!(window.used_requests, 8);
}

#[tokio::test]
async fn an_unreachable_upstream_is_logged_as_an_upstream_error() {
    // A provider on a port nothing can be listening on (1): connect is refused
    // deterministically, unlike a released ephemeral port that the runtime may
    // hand to another test's mock server in between.
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider(&mut browser, "dead", "http://127.0.0.1:1/v1", UPSTREAM_KEY)
        .await;
    let reply = harness
        .create_alias(
            &mut browser,
            "ds-flash",
            provider_id,
            "mock-model",
            PRICE_IN,
            None,
            PRICE_OUT,
        )
        .await;
    assert_eq!(reply.status, 303);
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(reply.status, 502, "{}", reply.body);
    assert!(
        reply.body.contains("upstream_unavailable"),
        "{}",
        reply.body
    );

    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].outcome, "upstream_error");
    assert_eq!(rows[0].status_code, 502);
    assert_eq!(rows[0].usage_source, "missing");
    assert_eq!(rows[0].cost_micro_usd, 0);
    assert_eq!(
        rows[0].alias.as_deref(),
        Some("ds-flash"),
        "routing is known"
    );
}

// ---------------------------------------------------------------------------
// HYP-341 MAJOR-1 — an upstream 4xx is an *upstream* error, not a client error
// (`docs/api.md §3`: status/body forwarded verbatim, `outcome='upstream_error'`,
// `error_code` = upstream `error.code`).
// ---------------------------------------------------------------------------

/// A wiremock upstream that answers every chat completion with `status` and an
/// OpenAI-shaped error body carrying `code`.
async fn upstream_error(status: u16, code: &str) -> (MockServer, String) {
    let server = MockServer::start().await;
    let body = serde_json::json!({
        "error": {
            "message": format!("upstream refused the request with {status}"),
            "type": "invalid_request_error",
            "code": code,
        }
    })
    .to_string();
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(status).set_body_raw(body.clone(), "application/json"))
        .mount(&server)
        .await;
    (server, body)
}

#[tokio::test]
async fn an_upstream_4xx_is_logged_as_an_upstream_error_and_is_filterable() {
    let (server, upstream_body) = upstream_error(400, "mock_bad_request").await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(reply.status, 400, "{}", reply.body);
    assert_eq!(
        reply.body, upstream_body,
        "docs/api.md §3: the upstream error body is forwarded verbatim"
    );

    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status_code, 400);
    assert_eq!(
        rows[0].outcome, "upstream_error",
        "an upstream 4xx is not a router-side client error"
    );
    assert_eq!(
        rows[0].error_code.as_deref(),
        Some("mock_bad_request"),
        "error_code is the upstream's own error.code"
    );

    // The operator can find it through the /usage filter.
    let page = browser.get("/usage?outcome=upstream_error").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains(&rows[0].request_id),
        "the row must appear under outcome=upstream_error"
    );
}

#[tokio::test]
async fn an_upstream_4xx_to_a_stream_request_is_also_an_upstream_error() {
    let (server, upstream_body) = upstream_error(400, "mock_stream_bad_request").await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let stream_body =
        r#"{"model":"ds-flash","messages":[{"role":"user","content":"ping"}],"stream":true}"#;
    let reply = harness
        .client()
        .post_json("/v1/chat/completions", stream_body, Some(&key))
        .await;
    assert_eq!(reply.status, 400, "{}", reply.body);
    assert_eq!(
        reply.body, upstream_body,
        "a `stream: true` request whose upstream answers JSON takes the buffered path"
    );

    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status_code, 400);
    assert_eq!(rows[0].stream, 1, "the request asked for a stream");
    assert_eq!(rows[0].outcome, "upstream_error");
    assert_eq!(
        rows[0].error_code.as_deref(),
        Some("mock_stream_bad_request")
    );
}

// ---------------------------------------------------------------------------
// HYP-341 MAJOR-2 — hop-by-hop headers: `proxy-*` and every name listed in
// `Connection` stay on the hop that produced them (RFC 7230 §6.1).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn proxy_and_connection_listed_headers_never_reach_the_upstream() {
    let server = upstream(upstream_body(10, 10)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let auth = format!("Bearer {key}");
    let reply = harness
        .client()
        .post_raw(
            "/v1/chat/completions",
            chat_body("ds-flash").into_bytes(),
            &[
                ("content-type", "application/json"),
                ("authorization", &auth),
                ("x-keep-me", "this-one-is-forwarded"),
                ("proxy-connection", "keep-alive"),
                ("proxy-authorization", "Basic Zml4dHVyZQ=="),
                ("x-secret-hop", "leak-me"),
                ("connection", "keep-alive, X-Secret-Hop"),
            ],
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    let request = received(&server)
        .await
        .pop()
        .expect("the upstream received the request");
    for name in ["proxy-connection", "proxy-authorization", "x-secret-hop"] {
        assert!(
            request.headers.get(name).is_none(),
            "RFC 7230 §6.1: `{name}` is hop-by-hop and must not be forwarded"
        );
    }
    assert_eq!(
        request
            .headers
            .get("x-keep-me")
            .and_then(|value| value.to_str().ok()),
        Some("this-one-is-forwarded"),
        "a normal client header is still forwarded"
    );
}

#[tokio::test]
async fn proxy_and_connection_listed_response_headers_never_reach_the_client() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("x-upstream-trace", "keep-this")
                .insert_header("proxy-connection", "keep-alive")
                .insert_header("proxy-authenticate", "Basic realm=upstream")
                .insert_header("x-secret-hop", "leak-me")
                .insert_header("connection", "keep-alive, X-Secret-Hop")
                .set_body_raw(upstream_body(10, 10), "application/json"),
        )
        .mount(&server)
        .await;

    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    for name in ["proxy-connection", "proxy-authenticate", "x-secret-hop"] {
        assert!(
            reply.header(name).is_none(),
            "RFC 7230 §6.1: the upstream's `{name}` must not reach the client"
        );
    }
    assert_eq!(
        reply.header("x-upstream-trace"),
        Some("keep-this"),
        "a normal upstream response header is still forwarded"
    );
}

// ---------------------------------------------------------------------------
// HYP-341 MINOR-5 — unimplemented endpoints answer a documented JSON 404, and
// are never admitted (no `usage_log` row).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unimplemented_endpoints_answer_a_json_404_without_an_usage_row() {
    let harness = Harness::start().await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    for path in [
        "/v1/embeddings",
        "/v1/responses",
        "/v1/completions",
        "/v2/chat/completions",
    ] {
        let reply = harness
            .client()
            .post_json(path, r#"{"model":"ds-flash"}"#, Some(&key))
            .await;
        assert_eq!(reply.status, 404, "{path}: {}", reply.body);
        let body: serde_json::Value =
            serde_json::from_str(&reply.body).unwrap_or_else(|_| panic!("{path}: not JSON"));
        let error = &body["error"];
        assert_eq!(
            error["code"], "endpoint_not_supported",
            "{path}: the documented error code"
        );
        assert_eq!(error["type"], "invalid_request_error", "{path}");
        assert!(
            error["message"].as_str().is_some_and(|m| !m.is_empty()),
            "{path}: a human-readable message"
        );
        assert!(
            error["request_id"]
                .as_str()
                .is_some_and(|id| id.len() == 36),
            "{path}: request_id must be a uuid"
        );
        assert_eq!(
            reply.header("x-request-id"),
            error["request_id"].as_str(),
            "{path}: the header and body carry the same id"
        );
    }

    assert!(
        harness.usage_rows().await.is_empty(),
        "an unadmitted endpoint must not write usage_log rows"
    );
}

// ---------------------------------------------------------------------------
// HYP-412 — the LLM plane is isolated from a same-name decision alias
// ---------------------------------------------------------------------------

/// `0005` widens `ux_model_alias_live` to `(alias, plane)`, so two live aliases may
/// share a name. `/v1/chat/completions` and `/v1/models` are the **LLM** plane and
/// must keep answering with the LLM row: `/v1/systemone` (HYP-413) is where the
/// decision row gets served.
///
/// This is not a hypothetical: the admin UI can create the second alias today, and
/// before `resolve_alias` was pinned to `plane = 'llm'` the decision row (which has
/// no targets) won the lookup and turned a working `flash` into a
/// `403 provider_disabled`.
#[tokio::test]
async fn a_decision_alias_cannot_shadow_the_llm_alias_of_the_same_name() {
    let server = upstream(upstream_body(10, 10)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (provider_id, llm_alias_id) = seed_route(&harness, &mut browser, &server, "flash").await;

    // The provider must serve the decision plane too, or the second alias is
    // refused for a different (and correct) reason: `0005` pairs the alias plane
    // with the provider's declared capability.
    let csrf = browser.csrf(&format!("/providers/{provider_id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{provider_id}"),
            &[
                ("name", "mock"),
                ("display_name", "mock"),
                ("base_url", &format!("{}/v1", server.uri())),
                ("api_key", ""),
                ("extra_headers", ""),
                ("capabilities_posted", "1"),
                ("supports_llm", "1"),
                ("supports_decision", "1"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "provider update: {}", reply.body);

    // The same name on the decision plane, inserted the way the admin form would.
    let csrf = browser.csrf("/models").await;
    let reply = browser
        .post_form(
            "/models",
            &[
                ("alias", "flash"),
                ("plane", "decision"),
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "mock-model"),
                ("price_in", "1000"),
                ("price_out", "2000"),
                ("target_strategy", "fallback"),
                ("sticky_limit", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(
        reply.status, 303,
        "the same name on the other plane is legal: {}",
        reply.body
    );
    let decision_alias_id: i64 = sqlx::query_scalar(
        "SELECT id FROM model_alias WHERE alias = 'flash' AND plane = 'decision'",
    )
    .fetch_one(&harness.state.pool)
    .await
    .expect("the decision alias exists");
    assert_ne!(decision_alias_id, llm_alias_id);

    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    // The chat plane still serves the LLM alias: one upstream call, LLM's prices.
    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("flash"), Some(&key))
        .await;
    assert_eq!(
        reply.status, 200,
        "the decision row must not shadow the LLM one: {}",
        reply.body
    );
    assert_eq!(
        received(&server).await.len(),
        1,
        "exactly one upstream call"
    );
    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 1, "one usage row");
    assert_eq!(
        rows[0].model_alias_id,
        Some(llm_alias_id),
        "the usage row names the LLM alias, not the decision one"
    );
    assert_eq!(
        rows[0].cost_micro_usd, COST_PER_REQUEST,
        "priced with the LLM alias's prices"
    );

    // `/v1/models` is the LLM catalogue: it offers the name once, from the LLM row.
    let catalogue = harness.client().get_with_bearer("/v1/models", &key).await;
    assert_eq!(catalogue.status, 200, "{}", catalogue.body);
    let body: serde_json::Value = serde_json::from_str(&catalogue.body).expect("JSON body");
    let ids: Vec<&str> = body["data"]
        .as_array()
        .expect("data is an array")
        .iter()
        .map(|model| model["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec!["flash"],
        "one entry, not two: the decision alias is not a chat model"
    );

    // And with only the decision alias left, `/v1/chat/completions` refuses the name
    // loudly rather than borrowing the other plane's row. HYP-413 §4 supplies the
    // code: the name *is* configured, just on `decision`, so this is
    // `400 plane_mismatch` ("not served by chat without an error", AC-9) and not
    // `404` — a 404 would claim nothing is configured, which is now false. Either
    // way the two invariants this test exists for hold: nothing goes upstream, and
    // the decision row is never used to answer a chat request.
    sqlx::query("UPDATE model_alias SET archived_at = 1 WHERE id = ?1")
        .bind(llm_alias_id)
        .execute(&harness.state.pool)
        .await
        .unwrap();
    // HYP-487: this hand-edited row bypasses the admin write hooks, so flush the
    // routing cache explicitly (the equivalent of waiting out the safety TTL).
    harness.state.hot_cache.invalidate_routing();
    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("flash"), Some(&key))
        .await;
    assert_eq!(
        reply.status, 400,
        "an archived LLM alias is gone, not replaced by the decision one: {}",
        reply.body
    );
    assert!(
        reply.body.contains("plane_mismatch"),
        "and the refusal names the plane: {}",
        reply.body
    );
    assert_eq!(received(&server).await.len(), 1, "no new upstream call");
}

// ---------------------------------------------------------------------------
// HYP-441 — an alias on the `opencode-go` preset proxies chat and logs cost
// ---------------------------------------------------------------------------

/// The Go preset has no chat-specific code path: its row is an ordinary bearer
/// provider at `https://opencode.ai/inference/go/openai/v1`, so this asserts the
/// **shared** proxy/usage path with the preset's row identity in place — the half
/// of the AC that a catalogue test cannot show.
///
/// The stub **refuses** a request without `x-opencode-session` (`400
/// MissingSessionID`, as the real gateway does before it looks at the key), so a
/// row that stops carrying that header cannot pass this test again.
#[tokio::test]
async fn an_opencode_go_alias_proxies_chat_and_records_usage_and_cost() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/go/openai/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(400).set_body_raw(
            r#"{"type":"error","error":{"type":"MissingSessionID","message":"missing x-opencode-session"}}"#,
            "application/json",
        ))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/go/openai/v1/chat/completions"))
        .and(header_exists("x-opencode-session"))
        // Highest priority: on equal priority the first mounted mock wins, and the
        // header-less reject mock above is path-only.
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(upstream_body(10, 10), "application/json"),
        )
        .with_priority(1)
        .mount(&server)
        .await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider(
            &mut browser,
            "opencode-go",
            &format!("{}/go/openai/v1", server.uri()),
            UPSTREAM_KEY,
        )
        .await;
    let alias = harness
        .create_alias(
            &mut browser,
            "go-flash",
            provider_id,
            "deepseek-v4.1-flash",
            PRICE_IN,
            Some(PRICE_CACHED),
            PRICE_OUT,
        )
        .await;
    assert_eq!(alias.status, 303, "alias create: {}", alias.body);
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("go-flash"), Some(&key))
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    // The upstream saw exactly one call on the Go chat path, with the pool key.
    let requests = received(&server).await;
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url.path(), "/go/openai/v1/chat/completions");
    assert_eq!(
        requests[0].headers.get("authorization").unwrap(),
        format!("Bearer {UPSTREAM_KEY}").as_str()
    );
    // AC-3 against the real gateway's first gate: the session header is on the
    // wire, and it is the row's data that put it there.
    let session = requests[0]
        .headers
        .get("x-opencode-session")
        .expect("the Go row's x-opencode-session header reached the upstream");
    assert!(!session.is_empty(), "the session id is not blank");

    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.provider_name.as_deref(), Some("opencode-go"));
    assert_eq!(row.alias.as_deref(), Some("go-flash"));
    assert_eq!(row.upstream_model.as_deref(), Some("deepseek-v4.1-flash"));
    assert_eq!(row.status_code, 200);
    assert_eq!(
        row.cost_micro_usd, COST_PER_REQUEST,
        "cost uses the alias price"
    );

    // AC-4: the dashboard reads that row like any other provider's — by alias and
    // by key — so the Go preset needs no reporting code of its own.
    let usage = browser.get("/usage").await;
    assert_eq!(usage.status, 200, "{}", usage.body);
    // `/usage` prints alias + upstream model; the provider name is on the row we
    // already asserted above. HYP-491: our cost is no longer a table cell, so
    // read it from the row's dialog rather than from the page footer total that
    // happens to carry the same number.
    for needle in ["go-flash", "deepseek-v4.1-flash"] {
        assert!(
            usage.body.contains(needle),
            "/usage must show {needle}: {}",
            usage.body
        );
    }
    let dialog = browser
        .get(&format!("/usage/{}/dialog", row.request_id))
        .await;
    assert_eq!(dialog.status, 200, "{}", dialog.body);
    assert!(
        dialog.body.contains("0.000010"),
        "the row dialog shows the Go request's cost: {}",
        dialog.body
    );
    let dashboard = browser.get("/").await;
    assert_eq!(dashboard.status, 200);
    assert!(
        dashboard.body.contains("0.000010"),
        "the 14-day rollup carries the Go request's cost: {}",
        dashboard.body
    );
}

/// AC-4: a Go key the upstream rejects must surface as the upstream's own `401`
/// with its error body — never a router `500` — and still leave one honest row.
#[tokio::test]
async fn a_rejected_opencode_go_key_comes_back_as_401_not_500() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/go/openai/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(401).set_body_raw(
            r#"{"error":{"message":"invalid api key","type":"authentication_error","code":"invalid_api_key"}}"#,
            "application/json",
        ))
        .mount(&server)
        .await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider(
            &mut browser,
            "opencode-go",
            &format!("{}/go/openai/v1", server.uri()),
            UPSTREAM_KEY,
        )
        .await;
    let reply = harness
        .create_alias(
            &mut browser,
            "go-dead",
            provider_id,
            "deepseek-v4.1-flash",
            PRICE_IN,
            Some(PRICE_CACHED),
            PRICE_OUT,
        )
        .await;
    assert_eq!(reply.status, 303, "alias create: {}", reply.body);
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("go-dead"), Some(&key))
        .await;
    assert_eq!(
        reply.status, 401,
        "an upstream 401 is forwarded, not remapped: {}",
        reply.body
    );
    assert!(
        reply.body.contains("authentication_error"),
        "the upstream error body is passed through: {}",
        reply.body
    );

    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status_code, 401);
    assert_eq!(rows[0].outcome, "upstream_error");
    assert_eq!(rows[0].provider_name.as_deref(), Some("opencode-go"));
    assert_eq!(rows[0].cost_micro_usd, 0, "a rejected call costs nothing");
}

/// HYP-441 (QA M4): the `{session}` placeholder is replaced **on the wire**, not
/// just in a pure helper — deleting the substitution in `send_once` turns this
/// red. One id per conversation (the first message is the stable part of a
/// stateless OpenAI request), a different id for another conversation, and a
/// client that sends its own header keeps it, exactly once.
#[tokio::test]
async fn the_session_placeholder_is_replaced_per_conversation_on_the_wire() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/go/openai/v1/chat/completions"))
        .and(header_exists("x-opencode-session"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(upstream_body(10, 10), "application/json"),
        )
        .mount(&server)
        .await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider(
            &mut browser,
            "opencode-go",
            &format!("{}/go/openai/v1", server.uri()),
            UPSTREAM_KEY,
        )
        .await;
    let reply = harness
        .create_alias(
            &mut browser,
            "go-session",
            provider_id,
            "deepseek-v4.1-flash",
            PRICE_IN,
            Some(PRICE_CACHED),
            PRICE_OUT,
        )
        .await;
    assert_eq!(reply.status, 303, "alias create: {}", reply.body);
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    // Same conversation, second turn: only the tail of `messages` grew.
    let turn_1 = r#"{"model":"go-session","messages":[{"role":"user","content":"first"}]}"#;
    let turn_2 = r#"{"model":"go-session","messages":[{"role":"user","content":"first"},{"role":"assistant","content":"ok"},{"role":"user","content":"next"}]}"#;
    // A different conversation: a different opening message.
    let other = r#"{"model":"go-session","messages":[{"role":"user","content":"different"}]}"#;

    let mut sessions = Vec::new();
    for body in [turn_1, turn_2, other] {
        let reply = harness
            .client()
            .post_json("/v1/chat/completions", body, Some(&key))
            .await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        let requests = received(&server).await;
        let last = requests.last().expect("the upstream saw the request");
        let value = last
            .headers
            .get("x-opencode-session")
            .expect("the placeholder became a header")
            .to_str()
            .expect("header is ASCII")
            .to_string();
        assert_eq!(value.len(), 32, "a 32-char hex session id: {value}");
        assert!(
            value.chars().all(|c| c.is_ascii_hexdigit()),
            "hex only: {value}"
        );
        assert!(
            !value.contains("{session}"),
            "the placeholder itself must never reach the upstream: {value}"
        );
        sessions.push(value);
    }
    assert_eq!(
        sessions[0], sessions[1],
        "the second turn of the same conversation keeps the session"
    );
    assert_ne!(
        sessions[0], sessions[2],
        "another conversation gets another session"
    );

    // The client's own header wins, and is not duplicated by the router's.
    let reply = harness
        .client()
        .post_json_as(
            "/v1/chat/completions",
            turn_1,
            Some(&key),
            Some("client-conversation-1"),
            None,
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let requests = received(&server).await;
    let last = requests.last().expect("the upstream saw the request");
    let values: Vec<&str> = last
        .headers
        .get_all("x-opencode-session")
        .iter()
        .map(|value| value.to_str().unwrap())
        .collect();
    assert_eq!(
        values,
        vec!["client-conversation-1"],
        "one header, the client's value"
    );
}

// ---------------------------------------------------------------------------
// HYP-498 — Command Code's Provider API requires a per-conversation session id
// ---------------------------------------------------------------------------

/// The Command Code Provider API (https://commandcode.ai/docs/provider) requires
/// `CommandCode-Session-Id` on `/chat/completions` from 23/12/2026 00:00 UTC:
/// a missing id is `400 session_id_required`. The stub rejects the header-less
/// request exactly that way, so deleting the preset header (or its `{session}`
/// substitution) turns this test red. The id must be stable for every turn of
/// one conversation and different for another one.
#[tokio::test]
async fn a_commandcode_alias_sends_one_session_header_per_conversation() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/provider/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(400).set_body_raw(
            r#"{"success":false,"error":{"code":"SESSION_ID_REQUIRED","message":"session_id_required"}}"#,
            "application/json",
        ))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/provider/v1/chat/completions"))
        .and(header_exists("CommandCode-Session-Id"))
        // Highest priority: the path-only reject mock above is mounted first.
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(upstream_body(10, 10), "application/json"),
        )
        .with_priority(1)
        .mount(&server)
        .await;

    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider(
            &mut browser,
            "commandcode",
            &format!("{}/provider/v1", server.uri()),
            UPSTREAM_KEY,
        )
        .await;
    let alias = harness
        .create_alias(
            &mut browser,
            "cc-flash",
            provider_id,
            "deepseek/deepseek-v4.1-flash",
            PRICE_IN,
            Some(PRICE_CACHED),
            PRICE_OUT,
        )
        .await;
    assert_eq!(alias.status, 303, "alias create: {}", alias.body);
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let turn_1 = r#"{"model":"cc-flash","messages":[{"role":"user","content":"first"}]}"#;
    let turn_2 = r#"{"model":"cc-flash","messages":[{"role":"user","content":"first"},{"role":"assistant","content":"ok"},{"role":"user","content":"next"}]}"#;
    let other = r#"{"model":"cc-flash","messages":[{"role":"user","content":"different"}]}"#;

    let mut sessions = Vec::new();
    for body in [turn_1, turn_2, other] {
        let reply = harness
            .client()
            .post_json("/v1/chat/completions", body, Some(&key))
            .await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        let requests = received(&server).await;
        let last = requests.last().expect("the upstream saw the request");
        assert_eq!(last.url.path(), "/provider/v1/chat/completions");
        assert_eq!(
            last.headers.get("authorization").unwrap(),
            format!("Bearer {UPSTREAM_KEY}").as_str()
        );
        let value = last
            .headers
            .get("commandcode-session-id")
            .expect("the preset header reached the upstream")
            .to_str()
            .expect("header is ASCII")
            .to_string();
        assert_eq!(value.len(), 32, "a 32-char hex session id: {value}");
        assert!(
            value.chars().all(|c| c.is_ascii_hexdigit()),
            "hex only: {value}"
        );
        assert!(
            !value.contains("{session}"),
            "the placeholder itself must never reach the upstream: {value}"
        );
        sessions.push(value);
    }
    assert_eq!(
        sessions[0], sessions[1],
        "the second turn of the same conversation keeps the session id"
    );
    assert_ne!(
        sessions[0], sessions[2],
        "another conversation gets another session id"
    );

    // The client's own session id wins and is sent exactly once, despite the
    // mixed-case stored header name (header names are case-insensitive).
    let reply = harness
        .client()
        .post_json_as(
            "/v1/chat/completions",
            turn_1,
            Some(&key),
            None,
            Some(("CommandCode-Session-Id", "client-conversation-1")),
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let requests = received(&server).await;
    let last = requests.last().expect("the upstream saw the request");
    let values: Vec<&str> = last
        .headers
        .get_all("commandcode-session-id")
        .iter()
        .map(|value| value.to_str().unwrap())
        .collect();
    assert_eq!(
        values,
        vec!["client-conversation-1"],
        "one header, the client's value"
    );
}

// ---------------------------------------------------------------------------
// HYP-464 (HYP-461B) — the billing block the upstream reports, next to ours
// ---------------------------------------------------------------------------

/// `upstream_body`, plus the block OpenCode Go puts in the **same** `usage`
/// object: `cost` at the top (0 when the request stayed inside the Go
/// allowance) and the `opencode` sub-object. `serde_json` is used only to build
/// the fixture; the assertion below compares the bytes that actually went over
/// the wire, because the router must forward them untouched.
fn upstream_body_with_billing(prompt: i64, completion: i64) -> String {
    serde_json::json!({
        "id": "chatcmpl-1",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": "pong" },
            "finish_reason": "stop",
        }],
        "usage": {
            "prompt_tokens": prompt,
            "completion_tokens": completion,
            "total_tokens": prompt + completion,
            "prompt_tokens_details": { "cached_tokens": 0 },
            "cost": 0,
            "opencode": {
                "list_cost": 0.000123,
                "allowance": 0.0000456,
                "billing_source": "go",
                "tokens": { "prompt": prompt, "completion": completion },
            },
        },
    })
    .to_string()
}

/// AC-1/AC-2: the extra numbers are read at settle time and stored beside
/// `cost_micro_usd`; the response the client gets is still the upstream's bytes,
/// and our own price/quota stay exactly what they were.
#[tokio::test]
async fn upstream_reported_cost_and_allowance_are_logged_beside_our_price() {
    let body = upstream_body_with_billing(10, 10);
    let server = upstream(body.clone()).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "go-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("go-flash"), Some(&key))
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(
        reply.body, body,
        "AC-2: the billing block is read, not rewritten — the client gets the upstream bytes"
    );

    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    // Our price, unchanged: 10 in + 10 out at PRICE_IN/PRICE_OUT.
    assert_eq!(
        row.cost_micro_usd, COST_PER_REQUEST,
        "AC-3: the alias price still decides the internal cost"
    );
    assert_eq!(row.total_tokens, Some(20), "tokens still come from `usage`");
    // The upstream's own numbers, converted to micro-USD exactly.
    assert_eq!(
        row.upstream_cost_micro_usd,
        Some(0),
        "cost 0 is a real report (inside the Go allowance), not 'missing'"
    );
    assert_eq!(row.upstream_list_cost_micro_usd, Some(123));
    assert_eq!(
        row.upstream_allowance_micro_usd,
        Some(46),
        "0.0000456 USD rounds half up to 46 micro-USD"
    );
    assert_eq!(row.upstream_billing_source.as_deref(), Some("go"));

    // HYP-491: the list table keeps only the 8 scannable columns — our price,
    // the upstream charge/allowance and the list price now live in the row's
    // dialog. Scope the "gone from the list" check to `<tbody>` because the
    // page footer total legitimately prints our cost.
    let usage = browser.get("/usage").await;
    assert_eq!(usage.status, 200, "{}", usage.body);
    let tbody = usage
        .body
        .split_once("<tbody>")
        .and_then(|(_, rest)| rest.split_once("</tbody>"))
        .map(|(tbody, _)| tbody)
        .unwrap_or_else(|| panic!("/usage table has a <tbody>: {}", usage.body));
    for hidden in ["0.000010", "0.000000", "0.000046", "list 0.000123 · go"] {
        assert!(
            !tbody.contains(hidden),
            "{hidden} must not be a table cell any more: {tbody}"
        );
    }

    // The dialog shows both halves, so the operator can compare them.
    let dialog = browser
        .get(&format!("/usage/{}/dialog", row.request_id))
        .await;
    assert_eq!(dialog.status, 200, "{}", dialog.body);
    assert!(
        dialog.body.contains("0.000010"),
        "our price: {}",
        dialog.body
    );
    assert!(
        dialog.body.contains("0.000000"),
        "an upstream cost of 0 is a real report and must be shown: {}",
        dialog.body
    );
    assert!(
        dialog.body.contains("0.000046"),
        "the allowance the upstream reported: {}",
        dialog.body
    );
    assert!(
        dialog.body.contains("list 0.000123 · go"),
        "list price + billing source: {}",
        dialog.body
    );
}

/// AC-4: a provider that reports no billing block leaves all four columns NULL —
/// never a zero-filled guess that would read as "this request was free".
#[tokio::test]
async fn a_provider_that_reports_no_billing_block_leaves_them_null() {
    let body = upstream_body(10, 10);
    let server = upstream(body.clone()).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    let rows = harness.usage_rows().await;
    let row = &rows[0];
    assert_eq!(
        row.cost_micro_usd, COST_PER_REQUEST,
        "our price is unaffected"
    );
    assert_eq!(row.upstream_cost_micro_usd, None);
    assert_eq!(row.upstream_list_cost_micro_usd, None);
    assert_eq!(row.upstream_allowance_micro_usd, None);
    assert_eq!(row.upstream_billing_source, None);
}
