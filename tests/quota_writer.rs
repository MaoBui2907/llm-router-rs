//! HYP-492 — quota settle/release through the batched usage writer.
//!
//! These tests pin the contract that moved the hot-path SQLite writes while
//! keeping the response headers and the 429 guard honest:
//!
//! * `settle`/`release` share the batch transaction with `INSERT usage_log` and
//!   acknowledge **after** commit; the batch never waits for the 250 ms timer;
//! * a non-stream response waits for its own settle, so `x-quota-*` and the next
//!   request's admission see the committed numbers;
//! * a failed upstream releases `pending_micro_usd` before the response returns;
//! * the stream finaliser settles via the writer even with a long flush window.

mod common;

use std::time::Duration;

use common::*;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PRICE_IN: i64 = 200_000; // 0.2 USD / 1M uncached input tokens
const PRICE_CACHED: i64 = 50_000; // 0.05 USD / 1M cached input tokens
const PRICE_OUT: i64 = 800_000; // 0.8 USD / 1M completion tokens
const COST_PER_REQUEST: i64 = 10;

fn upstream_body() -> String {
    serde_json::json!({
        "id": "chatcmpl-1",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": "pong" },
            "finish_reason": "stop",
        }],
        "usage": {
            "prompt_tokens": 10,
            "completion_tokens": 10,
            "total_tokens": 20,
        },
    })
    .to_string()
}

async fn upstream(body: String, delay: Option<Duration>) -> MockServer {
    let server = MockServer::start().await;
    let content_type = if body.starts_with("data:") {
        "text/event-stream"
    } else {
        "application/json"
    };
    let mut template = ResponseTemplate::new(200).set_body_raw(body, content_type);
    if let Some(delay) = delay {
        template = template.set_delay(delay);
    }
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(template)
        .mount(&server)
        .await;
    server
}

async fn failing_upstream() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(500).set_body_raw(r#"{"error":"boom"}"#, "application/json"),
        )
        .mount(&server)
        .await;
    server
}

async fn seed_route(
    harness: &Harness,
    browser: &mut Browser,
    provider_name: &str,
    server: &MockServer,
    alias: &str,
) -> i64 {
    let provider_id = harness
        .create_provider(
            browser,
            provider_name,
            &format!("{}/v1", server.uri()),
            UPSTREAM_KEY,
        )
        .await;
    let reply = harness
        .create_alias(
            browser,
            alias,
            provider_id,
            "mock-model",
            PRICE_IN,
            Some(PRICE_CACHED),
            PRICE_OUT,
        )
        .await;
    assert_eq!(reply.status, 303, "alias create: {}", reply.body);
    provider_id
}

fn chat_body(alias: &str) -> String {
    format!(r#"{{"model":"{alias}","messages":[{{"role":"user","content":"ping"}}]}}"#)
}

fn stream_body(alias: &str) -> String {
    format!(
        r#"{{"model":"{alias}","stream":true,"stream_options":{{"include_usage":true}},"messages":[{{"role":"user","content":"ping"}}]}}"#
    )
}

#[tokio::test]
async fn non_stream_waits_for_the_settle_commit_and_never_for_the_flush_timer() {
    // 60 s flush window: a request that waited for the timer would time out here.
    let server = upstream(upstream_body(), None).await;
    let harness = Harness::start_env(&[("ROUTER_USAGE_FLUSH_MS", "60000")]).await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, "mock", &server, "ds-flash").await;

    let (key, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().quota(20))
        .await;

    let first = tokio::time::timeout(
        Duration::from_secs(4),
        harness
            .client()
            .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key)),
    )
    .await
    .expect("the response must not wait for ROUTER_USAGE_FLUSH_MS");
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(first.header("x-quota-used-micro-usd"), Some("10"));
    assert!(
        first.header("x-quota-warning").is_none(),
        "10/20 is below the 80% warning ratio"
    );

    // No `flush_usage()` here: the response waited for the batch commit, so both
    // the usage row and the settled window are already visible.
    let row_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM usage_log WHERE client_key_id = ?1 AND status_code = 200",
    )
    .bind(key_id)
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    assert_eq!(
        row_count, 1,
        "the settle batch committed the usage_log row before responding"
    );
    let window = harness.window(key_id, "month").await.expect("window");
    assert_eq!(window.used_micro_usd, COST_PER_REQUEST);
    assert_eq!(window.pending_micro_usd, 0);
    assert_eq!(window.used_requests, 1);
    let last_used: Option<i64> =
        sqlx::query_scalar("SELECT last_used_at FROM client_key WHERE id = ?1")
            .bind(key_id)
            .fetch_one(&harness.state.pool)
            .await
            .unwrap();
    assert!(
        last_used.is_some(),
        "client_key.last_used_at committed in the settle batch"
    );

    // The next request's header and warning threshold see the committed charge.
    let second = tokio::time::timeout(
        Duration::from_secs(4),
        harness
            .client()
            .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key)),
    )
    .await
    .expect("the second response must not wait for the flush timer");
    assert_eq!(second.status, 200, "{}", second.body);
    assert_eq!(second.header("x-quota-used-micro-usd"), Some("20"));
    assert_eq!(
        second.header("x-quota-warning"),
        Some("1"),
        "20/20 is past the 80% warning ratio"
    );

    // The committed used_micro_usd now blocks the third request before upstream.
    let third = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(third.status, 429, "{}", third.body);
    assert!(third.body.contains("quota_exceeded"));
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn concurrent_requests_get_cumulative_headers_and_the_exact_final_used() {
    let server = upstream(upstream_body(), Some(Duration::from_millis(40))).await;
    let harness = Harness::start_env(&[("ROUTER_USAGE_FLUSH_MS", "60000")]).await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, "mock", &server, "ds-flash").await;

    let (key, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().quota(40))
        .await;

    // A bounded `max_tokens` makes each reservation 8 µ$ (10 × 0.8 USD/1M) so
    // all four unbounded-elsewhere requests are admitted against the 40 µ$ limit.
    let body =
        r#"{"model":"ds-flash","max_tokens":10,"messages":[{"role":"user","content":"ping"}]}"#;
    let mut tasks = Vec::new();
    for _ in 0..4 {
        let mut client = harness.client();
        let key = key.clone();
        let body = body.to_string();
        tasks.push(tokio::spawn(async move {
            client
                .post_json("/v1/chat/completions", &body, Some(&key))
                .await
        }));
    }

    let mut used_headers = Vec::new();
    let mut warnings = 0;
    for task in tasks {
        let reply = tokio::time::timeout(Duration::from_secs(6), task)
            .await
            .expect("each concurrent response finishes without the timer")
            .expect("task joins");
        assert_eq!(reply.status, 200, "{}", reply.body);
        let used: i64 = reply
            .header("x-quota-used-micro-usd")
            .expect("limited key has the used header")
            .parse()
            .unwrap();
        used_headers.push(used);
        if reply.header("x-quota-warning") == Some("1") {
            warnings += 1;
        }
    }
    used_headers.sort_unstable();
    assert_eq!(
        used_headers,
        vec![10, 20, 30, 40],
        "each waiters' settle sees the previous committed charge"
    );
    assert_eq!(warnings, 1, "only 40/40 crosses the 80% warning threshold");

    let window = harness.window(key_id, "month").await.expect("window");
    assert_eq!(window.used_micro_usd, 4 * COST_PER_REQUEST);
    assert_eq!(window.pending_micro_usd, 0);
    assert_eq!(window.used_requests, 4);
    assert_eq!(window.used_tokens, 80);
    let row_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM usage_log WHERE client_key_id = ?1 AND status_code = 200",
    )
    .bind(key_id)
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    assert_eq!(
        row_count, 4,
        "all four usage rows committed with their settles"
    );
}

#[tokio::test]
async fn upstream_failure_releases_pending_through_the_writer_before_responding() {
    let failing = failing_upstream().await;
    let working = upstream(upstream_body(), None).await;
    let harness = Harness::start_env(&[
        ("ROUTER_USAGE_FLUSH_MS", "60000"),
        ("ROUTER_MAX_ATTEMPTS", "1"),
    ])
    .await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, "failing", &failing, "fail").await;
    seed_route(&harness, &mut browser, "working", &working, "ok").await;

    let (key, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().quota(1_000))
        .await;

    let failed = tokio::time::timeout(
        Duration::from_secs(4),
        harness
            .client()
            .post_json("/v1/chat/completions", &chat_body("fail"), Some(&key)),
    )
    .await
    .expect("failure response must not wait for the flush timer");
    assert_ne!(
        failed.status, 200,
        "the upstream 500 must surface as an error"
    );

    // No flush_usage(): the release is acknowledged before the failure response.
    let window = harness.window(key_id, "month").await.expect("window");
    assert_eq!(
        window.pending_micro_usd, 0,
        "pending returned to 0 before the error response"
    );
    assert_eq!(
        window.used_micro_usd, 0,
        "an upstream failure costs nothing"
    );
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM usage_log WHERE client_key_id = ?1")
        .bind(key_id)
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(rows, 1, "the failed request row shared the release batch");

    // The next request is admitted and charges normally.
    let ok = tokio::time::timeout(
        Duration::from_secs(4),
        harness
            .client()
            .post_json("/v1/chat/completions", &chat_body("ok"), Some(&key)),
    )
    .await
    .expect("next response must not wait for the flush timer");
    assert_eq!(ok.status, 200, "{}", ok.body);
    assert_eq!(ok.header("x-quota-used-micro-usd"), Some("10"));
    let window = harness.window(key_id, "month").await.expect("window");
    assert_eq!(window.pending_micro_usd, 0);
    assert_eq!(window.used_micro_usd, COST_PER_REQUEST);
}

#[tokio::test]
async fn stream_finaliser_settles_through_the_writer_without_waiting_for_the_timer() {
    let sse = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":10,\"total_tokens\":20}}\n\n",
        "data: [DONE]\n\n"
    )
    .to_string();
    let server = upstream(sse, None).await;
    let harness = Harness::start_env(&[("ROUTER_USAGE_FLUSH_MS", "60000")]).await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, "mock", &server, "ds-flash").await;

    let (key, key_id) = harness
        .create_key(&mut browser, &KeyFields::default())
        .await;

    let http = reqwest::Client::builder().build().expect("client builds");
    let response = tokio::time::timeout(
        Duration::from_secs(4),
        http.post(format!("{}/v1/chat/completions", harness.base))
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {key}"))
            .body(stream_body("ds-flash"))
            .send(),
    )
    .await
    .expect("stream response starts")
    .expect("request succeeds");
    assert_eq!(response.status().as_u16(), 200);
    let _ = tokio::time::timeout(Duration::from_secs(4), response.text())
        .await
        .expect("stream finishes")
        .expect("body reads");
    let _ = &http;

    // The finaliser is detached; poll briefly for its settle commit. With the 60 s
    // flush window, a settle that did not flush immediately would not appear.
    let mut window = None;
    for _ in 0..80 {
        let current = harness.window(key_id, "month").await;
        if current
            .as_ref()
            .map(|w| w.used_requests == 1 && w.pending_micro_usd == 0)
            .unwrap_or(false)
        {
            window = current;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let window = window.expect("the stream settle committed without waiting for the timer");
    assert_eq!(window.used_micro_usd, COST_PER_REQUEST);
    assert_eq!(window.pending_micro_usd, 0);
    assert_eq!(window.used_tokens, 20);
    let stream_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM usage_log WHERE client_key_id = ?1 AND stream = 1",
    )
    .bind(key_id)
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    assert_eq!(stream_rows, 1);
}
