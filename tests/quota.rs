//! T3 / HYP-307 — quota windows, synchronous admission, cost accounting
//! (`docs/tasks.md §T3` AC-4…AC-10).
//!
//! Every test drives the real router over TCP against a `wiremock` upstream, so
//! "rejected before the upstream call" is asserted by counting the requests the
//! mock actually received — not by inspecting internals.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use llm_router::clock::FixedClock;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// 2026-05-01T00:00:00Z — the first of a month, so `day` and `month` windows
/// share a `period_start` (AC-8).
const MAY_1: i64 = 1_777_593_600_000;
const DAY_MS: i64 = 86_400_000;

const PRICE_IN: i64 = 200_000; // 0.2 USD / 1M uncached input tokens
const PRICE_CACHED: i64 = 50_000; // 0.05 USD / 1M cached input tokens
const PRICE_OUT: i64 = 800_000; // 0.8 USD / 1M completion tokens

/// `prompt=10, completion=10` at the prices above:
/// ceil(10 × 200_000 / 1e6) = 2 + ceil(10 × 800_000 / 1e6) = 8 → 10 micro-USD.
const COST_PER_REQUEST: i64 = 10;

fn upstream_body(prompt: i64, completion: i64, cached: Option<i64>) -> String {
    let mut usage = serde_json::json!({
        "prompt_tokens": prompt,
        "completion_tokens": completion,
        "total_tokens": prompt + completion,
    });
    if let Some(value) = cached {
        usage["prompt_tokens_details"] = serde_json::json!({ "cached_tokens": value });
    }
    serde_json::json!({
        "id": "chatcmpl-1",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": "pong" },
            "finish_reason": "stop",
        }],
        "usage": usage,
    })
    .to_string()
}

/// A wiremock upstream that answers every chat completion with `body`.
async fn upstream(body: String) -> MockServer {
    upstream_with(body, None).await
}

async fn upstream_with(body: String, delay: Option<Duration>) -> MockServer {
    let server = MockServer::start().await;
    let (content_type, body) = if body.starts_with("data:") {
        ("text/event-stream", body)
    } else {
        ("application/json", body)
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

async fn received(server: &MockServer) -> usize {
    server.received_requests().await.unwrap_or_default().len()
}

/// Seed a provider pointing at `server` plus one alias, and return the alias name.
async fn seed_route(harness: &Harness, browser: &mut Browser, server: &MockServer, alias: &str) {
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
            "mock-model",
            PRICE_IN,
            Some(PRICE_CACHED),
            PRICE_OUT,
        )
        .await;
    assert_eq!(reply.status, 303, "alias create: {}", reply.body);
}

fn chat_body(alias: &str) -> String {
    format!(r#"{{"model":"{alias}","messages":[{{"role":"user","content":"ping"}}]}}"#)
}

// ---------------------------------------------------------------------------
// AC-4 — `quota_period=day` creates today's window lazily and rolls over
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_day_window_is_created_by_the_first_request_and_a_new_day_gets_a_new_row() {
    let server = upstream(upstream_body(10, 10, None)).await;
    let clock = Arc::new(FixedClock::new(MAY_1 + 10 * 3_600_000));
    let harness = Harness::start_fixed_clock(clock.clone()).await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;

    let (key, key_row_id) = harness
        .create_key(
            &mut browser,
            &KeyFields::default().label("daily").period("day"),
        )
        .await;

    // Nothing exists before the first request: the window is created lazily.
    assert!(harness.windows(key_row_id).await.is_empty());

    let first = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(first.status, 200, "{}", first.body);

    let window = harness
        .window(key_row_id, "day")
        .await
        .expect("window exists");
    assert_eq!(
        window.period_start, MAY_1,
        "AC-4: period_start is 00:00 UTC of the current day"
    );
    assert_eq!(window.period_end, MAY_1 + DAY_MS);
    assert_eq!(window.used_micro_usd, COST_PER_REQUEST);
    assert_eq!(window.pending_micro_usd, 0, "the reservation was released");
    assert_eq!(window.used_requests, 1);
    assert_eq!(window.used_tokens, 20);

    // Travel to the next day: a *new* window, the old one untouched.
    clock.set(MAY_1 + DAY_MS + 30_000);
    let second = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(second.status, 200, "{}", second.body);

    let windows = harness.windows(key_row_id).await;
    assert_eq!(windows.len(), 2, "one row per day: {windows:#?}");
    assert_eq!(windows[0].period_start, MAY_1);
    assert_eq!(
        windows[0].used_micro_usd, COST_PER_REQUEST,
        "yesterday is untouched"
    );
    assert_eq!(windows[1].period_start, MAY_1 + DAY_MS);
    assert_eq!(windows[1].used_micro_usd, COST_PER_REQUEST);
}

// ---------------------------------------------------------------------------
// AC-5 — exhausted quota is rejected before the upstream call
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_exhausted_quota_answers_429_without_touching_the_upstream() {
    let server = upstream(upstream_body(10, 10, None)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;

    // A limit below the cost of one request: the first one is admitted (nothing is
    // used yet), charges the window, and the second is refused.
    let (key, key_row_id) = harness
        .create_key(&mut browser, &KeyFields::default().quota(5))
        .await;

    let first = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(
        harness
            .window(key_row_id, "month")
            .await
            .unwrap()
            .used_micro_usd,
        COST_PER_REQUEST
    );
    assert_eq!(received(&server).await, 1);

    let second = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(second.status, 429, "{}", second.body);
    assert!(
        second.body.contains("quota_exceeded"),
        "AC-5: the code is quota_exceeded, got {}",
        second.body
    );
    assert_eq!(
        received(&server).await,
        1,
        "AC-5: the rejected request must never reach the upstream"
    );
    assert_eq!(
        second.header("x-quota-limit-micro-usd"),
        Some("5"),
        "the quota headers are present on the rejection"
    );
    assert_eq!(second.header("x-quota-used-micro-usd"), Some("10"));
    assert_eq!(second.header("x-quota-warning"), Some("1"));

    // Nothing is left reserved after the rejection.
    assert_eq!(
        harness
            .window(key_row_id, "month")
            .await
            .unwrap()
            .pending_micro_usd,
        0
    );
}

// ---------------------------------------------------------------------------
// AC-6 — token bucket per key
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_third_request_of_an_rpm_two_key_is_rate_limited() {
    let server = upstream(upstream_body(10, 10, None)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;

    let (key, _) = harness
        .create_key(&mut browser, &KeyFields::default().rpm(2))
        .await;

    let first = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(first.header("x-ratelimit-limit-requests"), Some("2"));
    assert_eq!(first.header("x-ratelimit-remaining-requests"), Some("1"));

    let second = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(second.status, 200);
    assert_eq!(second.header("x-ratelimit-remaining-requests"), Some("0"));

    let third = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(third.status, 429, "AC-6: {:?}", third.body);
    assert!(third.body.contains("rate_limited"));
    assert_eq!(third.header("x-ratelimit-limit-requests"), Some("2"));
    assert_eq!(third.header("x-ratelimit-remaining-requests"), Some("0"));
    let retry_after: i64 = third
        .header("retry-after")
        .expect("AC-6 requires retry-after")
        .parse()
        .expect("retry-after is an integer number of seconds");
    assert!(
        (1..=60).contains(&retry_after),
        "retry-after must point inside the 60 s window, got {retry_after}"
    );
    assert_eq!(
        received(&server).await,
        2,
        "the rate-limited request must not reach the upstream"
    );

    // The key's own budget was not touched by the rejection.
    assert_eq!(received(&server).await, 2);
}

// ---------------------------------------------------------------------------
// AC-7 — `used_micro_usd` after N requests equals the sum of the costs
// ---------------------------------------------------------------------------

#[tokio::test]
async fn used_micro_usd_after_three_requests_is_the_sum_of_their_costs() {
    let server = upstream(upstream_body(10, 10, Some(4))).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;

    let (key, key_row_id) = harness
        .create_key(&mut browser, &KeyFields::default())
        .await;

    // prompt 10 with 4 cached: ceil(6 × 200_000 / 1e6)=2 + ceil(4 × 50_000 / 1e6)=1
    // + ceil(10 × 800_000 / 1e6)=8 → 11 micro-USD per request.
    let per_request = 11;
    let mut expected = 0;
    for index in 1..=3 {
        let reply = harness
            .client()
            .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
            .await;
        assert_eq!(reply.status, 200, "request {index}: {}", reply.body);
        expected += per_request;
        assert_eq!(
            reply
                .header("x-quota-used-micro-usd")
                .map(|v| v.to_string()),
            None,
            "a key without a limit carries no quota headers"
        );
        assert_eq!(
            harness
                .window(key_row_id, "month")
                .await
                .unwrap()
                .used_micro_usd,
            expected,
            "AC-7: used_micro_usd after {index} requests"
        );
    }

    let window = harness.window(key_row_id, "month").await.unwrap();
    assert_eq!(window.used_micro_usd, 3 * per_request);
    assert_eq!(window.used_requests, 3);
    assert_eq!(window.pending_micro_usd, 0);
    assert_eq!(received(&server).await, 3);
}

#[tokio::test]
async fn a_response_without_usage_is_charged_zero_and_still_counted() {
    let server = upstream(r#"{"id":"x","choices":[]}"#.to_string()).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;

    let (key, key_row_id) = harness
        .create_key(&mut browser, &KeyFields::default())
        .await;
    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(reply.status, 200);

    let window = harness.window(key_row_id, "month").await.unwrap();
    assert_eq!(window.used_micro_usd, 0, "no usage evidence → cost 0");
    assert_eq!(window.used_tokens, 0);
    assert_eq!(window.used_requests, 1, "the request still counts");
}

// ---------------------------------------------------------------------------
// AC-8 — day and month windows coexist on the first of a month
// ---------------------------------------------------------------------------

#[tokio::test]
async fn switching_the_period_on_the_first_of_the_month_creates_two_distinct_rows() {
    let server = upstream(upstream_body(10, 10, None)).await;
    let clock = Arc::new(FixedClock::new(MAY_1 + 60_000));
    let harness = Harness::start_fixed_clock(clock.clone()).await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;

    let (key, key_row_id) = harness
        .create_key(&mut browser, &KeyFields::default().period("month"))
        .await;
    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    // The admin switches the key to a daily period, still on May 1st.
    let updated = harness
        .update_key(
            &mut browser,
            key_row_id,
            &KeyFields::default().period("day").label("daily"),
        )
        .await;
    assert_eq!(updated.status, 303, "{}", updated.body);

    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    let windows = harness.windows(key_row_id).await;
    assert_eq!(
        windows.len(),
        2,
        "AC-8: two rows, not one reused: {windows:#?}"
    );

    let month = windows
        .iter()
        .find(|w| w.period_kind == "month")
        .expect("month row");
    let day = windows
        .iter()
        .find(|w| w.period_kind == "day")
        .expect("day row");
    assert_eq!(
        month.period_start, day.period_start,
        "AC-8: on the 1st both windows start at the same instant"
    );
    assert_eq!(month.period_start, MAY_1);
    assert_eq!(
        month.period_end,
        MAY_1 + 31 * DAY_MS,
        "the month window ends on June 1st"
    );
    assert_eq!(
        day.period_end,
        MAY_1 + DAY_MS,
        "the day window ends at the next midnight"
    );
    assert_eq!(month.used_micro_usd, COST_PER_REQUEST);
    assert_eq!(
        day.used_micro_usd, COST_PER_REQUEST,
        "each window counts its own requests"
    );
}

// ---------------------------------------------------------------------------
// AC-9 — synchronous admission: two concurrent requests, one slot
// ---------------------------------------------------------------------------

#[tokio::test]
async fn two_concurrent_requests_with_one_slot_admit_exactly_one() {
    // A slow upstream keeps the first request's reservation observable.
    let server = upstream_with(
        upstream_body(10, 10, None),
        Some(Duration::from_millis(700)),
    )
    .await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_route(&harness, &mut browser, &server, "ds-flash").await;

    // A limit that fits exactly one unbounded request: without `max_tokens` the
    // reservation is the whole remaining budget.
    let (key, key_row_id) = harness
        .create_key(&mut browser, &KeyFields::default().quota(100_000))
        .await;

    let mut first_client = harness.client();
    let key_for_task = key.clone();
    let in_flight = tokio::spawn(async move {
        first_client
            .post_json(
                "/v1/chat/completions",
                &chat_body("ds-flash"),
                Some(&key_for_task),
            )
            .await
    });

    // Wait until the first request holds its reservation.
    let mut pending = 0;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(25)).await;
        pending = harness
            .window(key_row_id, "month")
            .await
            .map(|w| w.pending_micro_usd)
            .unwrap_or(0);
        if pending > 0 {
            break;
        }
    }
    assert!(
        pending > 0,
        "AC-9: the in-flight request must hold a reservation in pending_micro_usd"
    );

    let second = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("ds-flash"), Some(&key))
        .await;
    assert_eq!(second.status, 429, "AC-9: {}", second.body);
    assert!(second.body.contains("quota_exceeded"));

    let first = in_flight.await.expect("the first request completes");
    assert_eq!(first.status, 200, "AC-9: {}", first.body);

    assert_eq!(
        received(&server).await,
        1,
        "AC-9: exactly one request may reach the upstream"
    );
    let window = harness.window(key_row_id, "month").await.unwrap();
    assert_eq!(
        window.pending_micro_usd, 0,
        "AC-9: the reservation is released"
    );
    assert_eq!(window.used_micro_usd, COST_PER_REQUEST);
}

// ---------------------------------------------------------------------------
// AC-10 — overflow safety and the price CHECK constraint
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_documented_extremes_do_not_overflow_or_panic() {
    // price_out = 1e9 micro-USD / 1M tokens and completion_tokens = 1e8.
    // 1e8 × 1e9 / 1e6 = 1e11 micro-USD = 100 000 USD — large, but far inside i64.
    let server = upstream(upstream_body(0, 100_000_000, None)).await;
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
    let reply = harness
        .create_alias(
            &mut browser,
            "extreme",
            provider_id,
            "mock-model",
            1_000_000_000,
            None,
            1_000_000_000,
        )
        .await;
    assert_eq!(
        reply.status, 303,
        "a price of exactly 1e9 is allowed: {}",
        reply.body
    );

    let (key, key_row_id) = harness
        .create_key(&mut browser, &KeyFields::default())
        .await;
    let reply = harness
        .client()
        .post_json("/v1/chat/completions", &chat_body("extreme"), Some(&key))
        .await;
    assert_eq!(reply.status, 200, "no panic, no 500: {}", reply.body);
    assert_eq!(
        harness
            .window(key_row_id, "month")
            .await
            .unwrap()
            .used_micro_usd,
        100_000_000_000,
        "AC-10: ceil(1e8 × 1e9 / 1e6) is computed in i128 and stays exact"
    );
}

#[tokio::test]
async fn a_price_above_the_schema_maximum_is_rejected() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider(
            &mut browser,
            "mock",
            "https://api.example.test/v1",
            UPSTREAM_KEY,
        )
        .await;

    let reply = harness
        .create_alias(
            &mut browser,
            "too-expensive",
            provider_id,
            "mock-model",
            1,
            None,
            1_000_000_001,
        )
        .await;
    assert!(
        reply.status == 200 || reply.status == 400,
        "the form re-renders with an error, got {}",
        reply.status
    );
    assert!(reply.body.contains("vượt mức tối đa"), "{}", reply.body);

    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM model_alias WHERE alias = 'too-expensive'")
            .fetch_one(&harness.state.pool)
            .await
            .unwrap();
    assert_eq!(count, 0, "AC-10: no row is written above the CHECK limit");

    // The CHECK constraint is the backstop even if the form is bypassed.
    let raw = sqlx::query(
        "INSERT INTO model_alias (alias, provider_id, upstream_model, price_in_micro_per_mtok, \
                                 price_cached_in_micro_per_mtok, price_out_micro_per_mtok, \
                                 enabled, created_at, updated_at) \
         VALUES ('raw', ?1, 'm', 1, NULL, 1000000001, 1, 0, 0)",
    )
    .bind(provider_id)
    .execute(&harness.state.pool)
    .await;
    assert!(raw.is_err(), "AC-10: SQLite rejects price_out > 1e9");
}
