//! T10 / HYP-356 — the routing engine: key cooldown, key round-robin, alias
//! targets, the attempt cap, and the one-row-per-request accounting
//! (`docs/tasks.md §T10`, `docs/routing.md §3–§8`).
//!
//! Every test drives the real router over TCP against a real SQLite file, then
//! asserts on **stored state** (`provider_key`, `model_alias`, `usage_log`,
//! `quota_window`) and on what the mock upstream actually received. A routing
//! change that only looks right in a log cannot pass: the distribution, the
//! cooldown and the "which credential went out" facts are read back from the
//! database or from the request the upstream saw.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::*;
use llm_router::clock::{Clock, FixedClock};
use llm_router::cost::{compute, Prices, TokenUsage};
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request as UpstreamRequest, Respond, ResponseTemplate};

const KEY_A: &str = UPSTREAM_KEY;
const KEY_B: &str = UPSTREAM_KEY_2;
const KEY_C: &str = "sk-upstream-FIXTURE-THIRD-c0ffee";

const PRICE_IN: i64 = 200_000;
const PRICE_OUT: i64 = 800_000;

/// A frozen, movable clock so "600 seconds later" costs no wall time.
fn clock() -> Arc<FixedClock> {
    Arc::new(FixedClock::new(1_760_000_000_000))
}

fn chat_body(alias: &str) -> String {
    format!(r#"{{"model":"{alias}","messages":[{{"role":"user","content":"ping"}}]}}"#)
}

fn ok_body(prompt: i64, completion: i64) -> String {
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
        },
    })
    .to_string()
}

fn error_body(status: u16, code: &str) -> String {
    serde_json::json!({
        "error": {
            "message": format!("upstream said {status}"),
            "type": "upstream_error",
            "code": code,
        }
    })
    .to_string()
}

/// Answers successive calls from a fixed list, repeating the last entry.
///
/// `wiremock` has no built-in ordered sequence, and "first key 401, second key
/// 200" is the whole point of several tests below.
struct Sequenced {
    responses: Vec<ResponseTemplate>,
    calls: Arc<AtomicUsize>,
}

impl Respond for Sequenced {
    fn respond(&self, _request: &UpstreamRequest) -> ResponseTemplate {
        let index = self.calls.fetch_add(1, Ordering::SeqCst);
        self.responses[index.min(self.responses.len() - 1)].clone()
    }
}

/// A mock upstream that answers `/v1/chat/completions` with `responses` in order.
async fn sequenced(responses: Vec<ResponseTemplate>) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(Sequenced {
            responses,
            calls: Arc::new(AtomicUsize::new(0)),
        })
        .mount(&server)
        .await;
    server
}

fn json_ok() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(ok_body(10, 10), "application/json")
}

fn json_error(status: u16) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_raw(
        error_body(status, &format!("upstream_{status}")),
        "application/json",
    )
}

async fn received(server: &MockServer) -> Vec<UpstreamRequest> {
    server.received_requests().await.unwrap_or_default()
}

/// The credential an attempt actually sent, as the upstream saw it.
fn auth_of(request: &UpstreamRequest) -> String {
    request
        .headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

/// What the router must charge for the fixed `ok_body(10, 10)`.
fn cost_of(price_in: i64, price_out: i64) -> i64 {
    compute(
        &Prices::new(price_in, None, price_out),
        &TokenUsage {
            prompt: 10,
            completion: 10,
            cached: 0,
        },
    )
    .micro_usd
}

fn last4(key: &str) -> String {
    let start = key.len().saturating_sub(4);
    key[start..].to_string()
}

// ---------------------------------------------------------------------------
// Seeding helpers (all through the real admin forms)
// ---------------------------------------------------------------------------

/// A provider on `server` holding `keys`, in creation order (`priority` 0, 10, …).
async fn provider_with_keys(
    harness: &Harness,
    browser: &mut Browser,
    name: &str,
    server: &MockServer,
    keys: &[&str],
) -> i64 {
    let id = harness
        .create_provider(
            browser,
            name,
            &format!("{}/v1", server.uri()),
            keys.first().copied().unwrap_or(KEY_A),
        )
        .await;
    for (index, key) in keys.iter().enumerate().skip(1) {
        let csrf = browser.csrf(&format!("/providers/{id}")).await;
        let reply = browser
            .post_form(
                &format!("/providers/{id}/keys"),
                &[
                    ("label", &format!("key-{index}")),
                    ("api_key", key),
                    ("_csrf", &csrf),
                ],
            )
            .await;
        assert_eq!(reply.status, 200, "add key: {}", reply.body);
    }
    id
}

/// `POST /providers/{id}` — the pool strategy switches.
async fn set_key_strategy(
    harness: &Harness,
    browser: &mut Browser,
    provider_id: i64,
    strategy: &str,
    sticky_limit: i64,
) {
    let name: String = sqlx::query_scalar("SELECT name FROM provider WHERE id = ?1")
        .bind(provider_id)
        .fetch_one(&harness.state.pool)
        .await
        .expect("provider name");
    let base_url: String = sqlx::query_scalar("SELECT base_url FROM provider WHERE id = ?1")
        .bind(provider_id)
        .fetch_one(&harness.state.pool)
        .await
        .expect("provider base_url");
    let csrf = browser.csrf(&format!("/providers/{provider_id}")).await;
    let sticky_limit = sticky_limit.to_string();
    let reply = browser
        .post_form(
            &format!("/providers/{provider_id}"),
            &[
                ("name", &name),
                ("display_name", &name),
                ("base_url", &base_url),
                ("api_key", ""),
                ("extra_headers", ""),
                ("key_strategy", strategy),
                ("key_sticky_limit", &sticky_limit),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "provider edit: {}", reply.body);
}

/// `POST /providers/{id}` keeping whatever `key_sticky_limit` the row holds —
/// the path a user takes when they only flip the strategy radio button.
async fn set_key_strategy_keeping_sticky(
    harness: &Harness,
    browser: &mut Browser,
    provider_id: i64,
    strategy: &str,
) -> i64 {
    let sticky: i64 = sqlx::query_scalar("SELECT key_sticky_limit FROM provider WHERE id = ?1")
        .bind(provider_id)
        .fetch_one(&harness.state.pool)
        .await
        .expect("provider key_sticky_limit");
    set_key_strategy(harness, browser, provider_id, strategy, sticky).await;
    sticky
}

/// The sequence of `last4` hints the upstream actually saw, in request order.
fn key_sequence(requests: &[UpstreamRequest]) -> Vec<String> {
    requests
        .iter()
        .map(|request| {
            let auth = auth_of(request);
            let key = auth.strip_prefix("Bearer ").unwrap_or(&auth);
            last4(key)
        })
        .collect()
}

/// Assert the sequence is `sticky` back-to-back hits per key, never interleaved.
fn assert_sticky_runs(sequence: &[String], sticky: usize, keys: usize) {
    assert_eq!(
        sequence.len() % sticky,
        0,
        "the sequence must be whole runs: {sequence:?}"
    );
    let mut runs: Vec<Vec<&str>> = Vec::new();
    for chunk in sequence.chunks(sticky) {
        assert!(
            chunk.windows(2).all(|pair| pair[0] == pair[1]),
            "sticky_limit = {sticky}: a run must stay on one key: {sequence:?}"
        );
        runs.push(chunk.iter().map(String::as_str).collect());
    }
    for pair in runs.windows(2) {
        assert_ne!(
            pair[0][0], pair[1][0],
            "sticky_limit = {sticky}: consecutive runs must use different keys: {sequence:?}"
        );
    }
    let distinct: std::collections::BTreeSet<&str> = sequence.iter().map(String::as_str).collect();
    assert_eq!(
        distinct.len(),
        keys,
        "sticky_limit = {sticky}: every key must take part: {sequence:?}"
    );
}

/// `POST /models/{id}/targets` — one additional `(provider, model)` mapping.
async fn add_target(
    harness: &Harness,
    browser: &mut Browser,
    alias_id: i64,
    provider_id: i64,
    upstream_model: &str,
    price_out: i64,
) -> i64 {
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let provider_id = provider_id.to_string();
    let reply = browser
        .post_form(
            &format!("/models/{alias_id}/targets"),
            &[
                ("provider_id", &provider_id),
                ("upstream_model", upstream_model),
                ("price_in", &PRICE_IN.to_string()),
                ("price_cached_in", ""),
                ("price_out", &price_out.to_string()),
                ("context_window", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "target create: {}", reply.body);
    sqlx::query_scalar(
        "SELECT id FROM model_alias_target WHERE model_alias_id = ?1 ORDER BY priority DESC, id DESC LIMIT 1",
    )
    .bind(alias_id)
    .fetch_one(&harness.state.pool)
    .await
    .expect("the target row exists")
}

/// `POST /models/{id}` — the alias-level routing settings.
async fn set_alias_strategy(browser: &mut Browser, alias_id: i64, strategy: &str, sticky: i64) {
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let sticky = sticky.to_string();
    let reply = browser
        .post_form(
            &format!("/models/{alias_id}"),
            &[
                ("alias", "ds-flash"),
                ("plane", "llm"),
                ("target_strategy", strategy),
                ("sticky_limit", &sticky),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "alias edit: {}", reply.body);
}

async fn alias_id(harness: &Harness, alias: &str) -> i64 {
    sqlx::query_scalar("SELECT id FROM model_alias WHERE alias = ?1 ORDER BY id DESC LIMIT 1")
        .bind(alias)
        .fetch_one(&harness.state.pool)
        .await
        .expect("the alias row exists")
}

/// A provider + one alias on it, the shape every test starts from.
async fn provider_and_alias(
    harness: &Harness,
    browser: &mut Browser,
    server: &MockServer,
    alias: &str,
    keys: &[&str],
) -> (i64, i64) {
    let provider_id = provider_with_keys(harness, browser, "deepseek", server, keys).await;
    let reply = harness
        .create_alias(
            browser,
            alias,
            provider_id,
            "deepseek-chat",
            PRICE_IN,
            None,
            PRICE_OUT,
        )
        .await;
    assert_eq!(reply.status, 303, "alias create: {}", reply.body);
    (provider_id, alias_id(harness, alias).await)
}

/// `(id, last4, consecutive_use_count, cooldown_until, last_used_at)` per key.
async fn key_rows(
    harness: &Harness,
    provider_id: i64,
) -> Vec<(i64, String, i64, Option<i64>, Option<i64>)> {
    sqlx::query_as(
        "SELECT id, api_key_last4, consecutive_use_count, cooldown_until, last_used_at \
           FROM provider_key WHERE provider_id = ?1 ORDER BY priority, id",
    )
    .bind(provider_id)
    .fetch_all(&harness.state.pool)
    .await
    .expect("key rows")
}

// ---------------------------------------------------------------------------
// AC-1 — `fill_first`: a 401 parks the key for ~600 s, the next request skips it,
// and the key comes back after the cooldown
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ac1_a_401_moves_to_the_next_key_cools_it_and_the_key_returns() {
    let clock = clock();
    let harness = Harness::start_fixed_clock(clock.clone()).await;
    let mut browser = harness.admin().await;
    // Key A answers 401 once; every later call (any key) succeeds.
    let server = sequenced(vec![json_error(401), json_ok(), json_ok(), json_ok()]).await;
    let (provider_id, _) =
        provider_and_alias(&harness, &mut browser, &server, "ds-flash", &[KEY_A, KEY_B]).await;
    let (client_key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let first = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(first.status, 200, "AC-1: the retry wins: {}", first.body);

    let requests = received(&server).await;
    assert_eq!(requests.len(), 2, "AC-1: two attempts, one per key");
    assert_eq!(auth_of(&requests[0]), format!("Bearer {KEY_A}"));
    assert_eq!(
        auth_of(&requests[1]),
        format!("Bearer {KEY_B}"),
        "AC-1: the second key is tried next"
    );

    // The cooldown is stored, not remembered in RAM: 10 minutes from `now`.
    let keys = key_rows(&harness, provider_id).await;
    let cooldown = keys[0].3.expect("AC-1: the failed key carries a cooldown");
    assert_eq!(
        cooldown - clock.now_ms(),
        600_000,
        "AC-1: ~600 s, taken from the classifier"
    );
    assert_eq!(keys[1].3, None, "the healthy key is untouched");

    // Second request: the cooling key is invisible, so key B serves it directly.
    clock.advance(60_000);
    let second = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(second.status, 200, "{}", second.body);
    let requests = received(&server).await;
    assert_eq!(
        requests.len(),
        3,
        "AC-1: cooling key is skipped, not retried"
    );
    assert_eq!(auth_of(&requests[2]), format!("Bearer {KEY_B}"));

    // Past the cooldown the key is usable again — no write was needed to expire it.
    clock.advance(600_000);
    let third = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(third.status, 200, "{}", third.body);
    let requests = received(&server).await;
    assert_eq!(
        auth_of(&requests[3]),
        format!("Bearer {KEY_A}"),
        "AC-1: fill_first returns to the primary key once the cooldown expired"
    );
}

// ---------------------------------------------------------------------------
// AC-2 — `round_robin` over 3 keys with `sticky_limit = 1` → 4/3/3
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ac2_round_robin_over_three_keys_distributes_4_3_3() {
    let clock = clock();
    let harness = Harness::start_fixed_clock(clock.clone()).await;
    let mut browser = harness.admin().await;
    let server = sequenced(vec![json_ok()]).await;
    let (provider_id, _) = provider_and_alias(
        &harness,
        &mut browser,
        &server,
        "ds-flash",
        &[KEY_A, KEY_B, KEY_C],
    )
    .await;
    set_key_strategy(&harness, &mut browser, provider_id, "round_robin", 1).await;
    let (client_key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    for _ in 0..10 {
        // One second apart: `last_used_at` is the cursor, so the stamps must differ.
        clock.advance(1_000);
        let reply = harness
            .client()
            .post_json(
                "/v1/chat/completions",
                &chat_body("ds-flash"),
                Some(&client_key),
            )
            .await;
        assert_eq!(reply.status, 200, "{}", reply.body);
    }

    let requests = received(&server).await;
    assert_eq!(requests.len(), 10, "one attempt per request");
    let mut counts = std::collections::BTreeMap::new();
    for request in &requests {
        *counts.entry(auth_of(request)).or_insert(0usize) += 1;
    }
    assert_eq!(counts.len(), 3, "AC-2: every key is used: {counts:?}");
    let mut distribution: Vec<usize> = counts.values().copied().collect();
    distribution.sort_unstable();
    assert_eq!(
        distribution,
        vec![3, 3, 4],
        "AC-2: 10 requests over 3 keys is 4/3/3, never 10/0/0"
    );

    // …and the same 4/3/3 is visible in the rows the router wrote: the cursor is
    // the `provider_key` state, not RAM (`docs/routing.md §4`).
    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 10, "one row per request");
    let mut stored = std::collections::BTreeMap::new();
    for row in &rows {
        let hint = row
            .provider_key_hint
            .clone()
            .expect("AC-2: every row names the key it used");
        *stored.entry(hint).or_insert(0usize) += 1;
    }
    let mut stored_distribution: Vec<usize> = stored.values().copied().collect();
    stored_distribution.sort_unstable();
    assert_eq!(
        stored_distribution,
        vec![3, 3, 4],
        "AC-2: the stored distribution matches what went upstream: {stored:?}"
    );
    for key in [KEY_A, KEY_B, KEY_C] {
        assert!(
            stored.contains_key(&last4(key)),
            "AC-2: {key:?} took part in the rotation: {stored:?}"
        );
    }

    // The cursor is the row, not a `Map`: every key carries its stamp and, with
    // `sticky_limit = 1`, a consecutive-use count of exactly 1.
    let keys = key_rows(&harness, provider_id).await;
    assert!(
        keys.iter().all(|key| key.3.is_none()),
        "AC-2: no cooldown anywhere"
    );
    assert!(
        keys.iter().all(|key| key.4.is_some()),
        "AC-2: `last_used_at` is what orders the rotation: {keys:?}"
    );
    assert!(
        keys.iter().all(|key| key.2 == 1),
        "AC-2: `sticky_limit = 1` leaves every count at 1: {keys:?}"
    );
}

// ---------------------------------------------------------------------------
// AC-2 (continued) — `sticky_limit ≥ 2` must still rotate. This is the default
// `provider.key_sticky_limit` (3, `migrations/0003_provider_keys.sql`), so a
// counter that never climbs past 1 would quietly turn round-robin into
// fill-first for every provider that was never hand-tuned.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ac2b_round_robin_with_the_default_sticky_limit_serves_every_key() {
    let clock = clock();
    let harness = Harness::start_fixed_clock(clock.clone()).await;
    let mut browser = harness.admin().await;
    let server = sequenced(vec![json_ok()]).await;
    let (provider_id, _) = provider_and_alias(
        &harness,
        &mut browser,
        &server,
        "ds-flash",
        &[KEY_A, KEY_B, KEY_C],
    )
    .await;

    // Switch only the strategy: `key_sticky_limit` keeps its DDL default.
    let sticky = set_key_strategy_keeping_sticky(&harness, &mut browser, provider_id, "round_robin")
        .await as usize;
    assert_eq!(
        sticky, 3,
        "the DDL default is what an untouched provider runs with"
    );
    let (client_key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    // 9 requests = exactly three runs of `sticky`.
    for _ in 0..9 {
        clock.advance(1_000);
        let reply = harness
            .client()
            .post_json(
                "/v1/chat/completions",
                &chat_body("ds-flash"),
                Some(&client_key),
            )
            .await;
        assert_eq!(reply.status, 200, "{}", reply.body);
    }

    let requests = received(&server).await;
    assert_eq!(requests.len(), 9, "one attempt per request");
    let sequence = key_sequence(&requests);
    assert_sticky_runs(&sequence, sticky, 3);

    let mut counts = std::collections::BTreeMap::new();
    for hint in &sequence {
        *counts.entry(hint.clone()).or_insert(0usize) += 1;
    }
    assert_eq!(
        counts.values().copied().collect::<Vec<_>>(),
        vec![3, 3, 3],
        "AC-2: 9 requests over 3 keys with sticky_limit = 3 is 3/3/3, not 9/0/0: {counts:?}"
    );
    for key in [KEY_A, KEY_B, KEY_C] {
        assert!(
            counts.contains_key(&last4(key)),
            "AC-2: {key:?} never got a request: {counts:?}"
        );
    }

    // `usage_log` must agree, and the stored counter is the cursor: each key
    // ended its last run at `sticky_limit`.
    let rows = harness.usage_rows().await;
    let mut stored = std::collections::BTreeMap::new();
    for row in &rows {
        let hint = row
            .provider_key_hint
            .clone()
            .expect("AC-2: every row names the key it used");
        *stored.entry(hint).or_insert(0usize) += 1;
    }
    assert_eq!(
        stored.values().copied().collect::<Vec<_>>(),
        vec![3, 3, 3],
        "AC-2: the stored distribution matches: {stored:?}"
    );
    let keys = key_rows(&harness, provider_id).await;
    assert_eq!(
        keys.iter().map(|key| key.2).collect::<Vec<_>>(),
        vec![3, 3, 3],
        "AC-2: `consecutive_use_count` must climb to `sticky_limit`, not stop at 1: {keys:?}"
    );
}

#[tokio::test]
async fn ac2c_round_robin_sticky_two_holds_each_key_for_two_requests() {
    let clock = clock();
    let harness = Harness::start_fixed_clock(clock.clone()).await;
    let mut browser = harness.admin().await;
    let server = sequenced(vec![json_ok()]).await;
    let (provider_id, _) =
        provider_and_alias(&harness, &mut browser, &server, "ds-flash", &[KEY_A, KEY_B]).await;
    set_key_strategy(&harness, &mut browser, provider_id, "round_robin", 2).await;
    let (client_key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    // One full cycle is `keys × sticky = 4` requests, so 8 is exactly two cycles.
    for _ in 0..8 {
        clock.advance(1_000);
        let reply = harness
            .client()
            .post_json(
                "/v1/chat/completions",
                &chat_body("ds-flash"),
                Some(&client_key),
            )
            .await;
        assert_eq!(reply.status, 200, "{}", reply.body);
    }

    let sequence = key_sequence(&received(&server).await);
    assert_eq!(sequence.len(), 8);
    assert_sticky_runs(&sequence, 2, 2);
    let mut counts = std::collections::BTreeMap::new();
    for hint in &sequence {
        *counts.entry(hint.clone()).or_insert(0usize) += 1;
    }
    assert_eq!(
        counts.values().copied().collect::<Vec<_>>(),
        vec![4, 4],
        "AC-2: 8 requests, 2 keys, sticky_limit = 2 is two cycles of 4/4: {counts:?}"
    );
}

// ---------------------------------------------------------------------------
// AC-3 — alias `fallback`: a 404 skips to target 2, never target 1's second key
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ac3_a_404_moves_to_the_next_target_not_the_next_key() {
    let harness = Harness::start_fixed_clock(clock()).await;
    let mut browser = harness.admin().await;
    // Provider 1 has TWO keys: if routing fell through to the second key instead
    // of the second target, the first server would see a second request.
    let first_upstream = sequenced(vec![json_error(404)]).await;
    let second_upstream = sequenced(vec![json_ok()]).await;
    let (first_id, alias) = provider_and_alias(
        &harness,
        &mut browser,
        &first_upstream,
        "ds-flash",
        &[KEY_A, KEY_B],
    )
    .await;

    // A second provider under its own name, appended as target #2.
    let csrf = browser.csrf("/providers/new").await;
    let reply = browser
        .post_form(
            "/providers",
            &[
                ("name", "backup"),
                ("display_name", "backup"),
                ("base_url", &format!("{}/v1", second_upstream.uri())),
                ("api_key", KEY_C),
                ("extra_headers", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let second_id: i64 = sqlx::query_scalar("SELECT id FROM provider WHERE name = 'backup'")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    let second_target = add_target(
        &harness,
        &mut browser,
        alias,
        second_id,
        "backup-chat",
        3 * PRICE_OUT,
    )
    .await;

    let (client_key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;
    let reply = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(reply.status, 200, "AC-3: target 2 serves: {}", reply.body);

    assert_eq!(
        received(&first_upstream).await.len(),
        1,
        "AC-3: a 404 is not the key's fault — target 1's second key must not be tried"
    );
    assert_eq!(
        received(&second_upstream).await.len(),
        1,
        "AC-3: target 2 tried"
    );

    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].attempt_count, 2, "AC-3: two attempts");
    assert_eq!(
        rows[0].model_alias_target_id,
        Some(second_target),
        "AC-3: the row names the target that served"
    );
    assert_eq!(
        rows[0].cost_micro_usd,
        cost_of(PRICE_IN, 3 * PRICE_OUT),
        "AC-9: cost is the winning target's price, not the alias default"
    );
    assert_ne!(
        rows[0].provider_id,
        Some(first_id),
        "AC-3: the row names target 2's provider, not the one that failed"
    );
}

// ---------------------------------------------------------------------------
// AC-4 — alias `round_robin` `sticky_limit = 2` over 2 targets, and the cursor
// survives a restart
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ac4_alias_round_robin_holds_each_target_for_two_requests_across_a_restart() {
    let harness = Harness::start_fixed_clock(clock()).await;
    let mut browser = harness.admin().await;
    let first_upstream = sequenced(vec![json_ok()]).await;
    let second_upstream = sequenced(vec![json_ok()]).await;
    let (_, alias) = provider_and_alias(
        &harness,
        &mut browser,
        &first_upstream,
        "ds-flash",
        &[KEY_A],
    )
    .await;

    let csrf = browser.csrf("/providers/new").await;
    browser
        .post_form(
            "/providers",
            &[
                ("name", "backup"),
                ("display_name", "backup"),
                ("base_url", &format!("{}/v1", second_upstream.uri())),
                ("api_key", KEY_C),
                ("extra_headers", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    let second_id: i64 = sqlx::query_scalar("SELECT id FROM provider WHERE name = 'backup'")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    add_target(
        &harness,
        &mut browser,
        alias,
        second_id,
        "backup-chat",
        PRICE_OUT,
    )
    .await;
    set_alias_strategy(&mut browser, alias, "round_robin", 2).await;

    let (client_key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    // Four requests: t1, t1, t2, t2 — two per target, then the cursor wraps.
    for _ in 0..4 {
        let reply = harness
            .client()
            .post_json(
                "/v1/chat/completions",
                &chat_body("ds-flash"),
                Some(&client_key),
            )
            .await;
        assert_eq!(reply.status, 200, "{}", reply.body);
    }
    assert_eq!(
        received(&first_upstream).await.len(),
        2,
        "AC-4: target 1 twice"
    );
    assert_eq!(
        received(&second_upstream).await.len(),
        2,
        "AC-4: target 2 twice"
    );

    // The cursor is a row: after 4 requests it wrapped and holds 0 again.
    let cursor: (i64, i64) =
        sqlx::query_as("SELECT rotation_cursor, rotation_served FROM model_alias WHERE id = ?1")
            .bind(alias)
            .fetch_one(&harness.state.pool)
            .await
            .expect("cursor row");
    assert_eq!(
        cursor,
        (1, 2),
        "AC-4: two requests held on target 1, then two on target 2"
    );

    // A restart loses nothing, because nothing lived in RAM.
    let mut harness = harness;
    harness.restart().await;
    let reply = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(
        received(&first_upstream).await.len(),
        3,
        "AC-4: after the restart the cursor advances to target 1 — it came from the row"
    );
    assert_eq!(received(&second_upstream).await.len(), 2);
}

// ---------------------------------------------------------------------------
// AC-5 — `429` with `retry-after: 7` parks the key for ≥7 s and the client is
// told the same number
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ac5_a_429_honours_retry_after_for_the_key_and_for_the_client() {
    let clock = clock();
    let harness = Harness::start_fixed_clock(clock.clone()).await;
    let mut browser = harness.admin().await;
    let server = sequenced(vec![
        ResponseTemplate::new(429)
            .insert_header("retry-after", "7")
            .set_body_raw(error_body(429, "rate_limited"), "application/json"),
        json_ok(),
    ])
    .await;
    let (provider_id, _) =
        provider_and_alias(&harness, &mut browser, &server, "ds-flash", &[KEY_A]).await;
    let (client_key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let first = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(first.status, 429, "AC-5: {}", first.body);
    assert_eq!(
        first.header("retry-after"),
        Some("7"),
        "AC-5: the client is told the upstream's own delay"
    );

    let keys = key_rows(&harness, provider_id).await;
    let cooldown = keys[0].3.expect("AC-5: the key is parked");
    assert!(
        cooldown - clock.now_ms() >= 7_000,
        "AC-5: cooldown must be at least retry-after ({}ms)",
        cooldown - clock.now_ms()
    );

    // Still cooling one second before: no upstream call at all.
    clock.advance(6_000);
    let blocked = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(blocked.status, 429, "{}", blocked.body);
    assert_eq!(received(&server).await.len(), 1, "AC-5: nothing was sent");

    // After the cooldown the key works again.
    clock.advance(2_000);
    let recovered = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(recovered.status, 200, "{}", recovered.body);
    assert_eq!(received(&server).await.len(), 2);
}

#[tokio::test]
async fn ac5_the_client_is_told_the_smallest_retry_after_of_the_attempts() {
    let clock = clock();
    let harness = Harness::start_fixed_clock(clock.clone()).await;
    let mut browser = harness.admin().await;
    // Key A says "come back in 7 s", key B says 3 s: the client must be told 3.
    let server = sequenced(vec![
        ResponseTemplate::new(429)
            .insert_header("retry-after", "7")
            .set_body_raw(error_body(429, "rate_limited"), "application/json"),
        ResponseTemplate::new(429)
            .insert_header("retry-after", "3")
            .set_body_raw(error_body(429, "rate_limited"), "application/json"),
    ])
    .await;
    let (provider_id, _) =
        provider_and_alias(&harness, &mut browser, &server, "ds-flash", &[KEY_A, KEY_B]).await;
    let (client_key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(reply.status, 429, "{}", reply.body);
    assert_eq!(received(&server).await.len(), 2, "both keys were tried");
    assert_eq!(
        reply.header("retry-after"),
        Some("3"),
        "AC-5: the smallest delay across the failed attempts"
    );

    // Each key parked itself for its own delay, never less than what it was told.
    let keys = key_rows(&harness, provider_id).await;
    assert_eq!(keys[0].3.map(|until| until - clock.now_ms()), Some(7_000));
    assert_eq!(keys[1].3.map(|until| until - clock.now_ms()), Some(3_000));
}

// ---------------------------------------------------------------------------
// AC-6 — a timeout is never retried, even with a healthy target waiting
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ac6_a_timeout_is_answered_504_and_never_retried() {
    let harness = Harness::start_env(&[("ROUTER_UPSTREAM_TIMEOUT_SECS", "1")]).await;
    let mut browser = harness.admin().await;
    // Slow upstream: the first target never answers in time.
    let slow = sequenced(vec![json_ok().set_delay(Duration::from_secs(5))]).await;
    let healthy = sequenced(vec![json_ok()]).await;
    let (_, alias) =
        provider_and_alias(&harness, &mut browser, &slow, "ds-flash", &[KEY_A, KEY_B]).await;

    let csrf = browser.csrf("/providers/new").await;
    browser
        .post_form(
            "/providers",
            &[
                ("name", "backup"),
                ("display_name", "backup"),
                ("base_url", &format!("{}/v1", healthy.uri())),
                ("api_key", KEY_C),
                ("extra_headers", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    let second_id: i64 = sqlx::query_scalar("SELECT id FROM provider WHERE name = 'backup'")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    add_target(
        &harness,
        &mut browser,
        alias,
        second_id,
        "backup-chat",
        PRICE_OUT,
    )
    .await;

    let (client_key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;
    let reply = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(reply.status, 504, "AC-6: {}", reply.body);
    assert!(reply.body.contains("upstream_timeout"), "{}", reply.body);

    assert_eq!(
        received(&slow).await.len(),
        1,
        "AC-6: a timeout is not repeated — it may already have been billed"
    );
    assert_eq!(
        received(&healthy).await.len(),
        0,
        "AC-6: `aborted` stops the whole chain, it does not fall through"
    );
    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].attempt_count, 1);
    assert_eq!(rows[0].status_code, 504);
}

// ---------------------------------------------------------------------------
// AC-7 — `ROUTER_MAX_ATTEMPTS=2` with three bad keys: exactly two attempts, and
// the trail carries no key material, headers or body
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ac7_the_attempt_cap_holds_and_the_trail_carries_no_secrets() {
    let harness = Harness::start_env(&[("ROUTER_MAX_ATTEMPTS", "2")]).await;
    let mut browser = harness.admin().await;
    let server = sequenced(vec![json_error(401)]).await;
    let (_, alias) = provider_and_alias(
        &harness,
        &mut browser,
        &server,
        "ds-flash",
        &[KEY_A, KEY_B, KEY_C],
    )
    .await;
    let (client_key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(
        reply.status, 401,
        "AC-7: the upstream's status is forwarded"
    );
    assert_eq!(
        received(&server).await.len(),
        2,
        "AC-7: ROUTER_MAX_ATTEMPTS=2 means exactly two upstream requests"
    );

    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 1, "AC-9: one row per client request");
    assert_eq!(rows[0].attempt_count, 2, "AC-7");
    let trail: Value = serde_json::from_str(
        rows[0]
            .attempt_trail
            .as_deref()
            .expect("AC-7: the failed attempt is recorded"),
    )
    .expect("the trail is JSON");
    let entries = trail.as_array().expect("an array");
    assert_eq!(
        entries.len(),
        1,
        "AC-7: the final attempt is the row itself"
    );
    let entry = &entries[0];
    assert_eq!(entry["n"], 1);
    assert_eq!(entry["status"], 401);
    assert_eq!(entry["class"], "key_invalid");
    assert_eq!(entry["target_id"], rows[0].model_alias_target_id.unwrap());
    assert_eq!(
        entry["key_hint"].as_str(),
        Some(last4(KEY_A).as_str()),
        "AC-7: the hint is the last four characters, the same as usage_log"
    );

    let raw = serde_json::to_string(&trail).unwrap();
    for forbidden in [
        "Bearer ",
        "sk-upstream",
        "authorization",
        "messages",
        "ping",
    ] {
        assert!(
            !raw.contains(forbidden),
            "AC-7: the trail must not contain {forbidden:?}: {raw}"
        );
    }
    assert_eq!(
        alias,
        rows[0].model_alias_id.unwrap(),
        "the row names its alias"
    );
}

// ---------------------------------------------------------------------------
// AC-8 — every key cooling: `429 all_keys_cooling` and zero upstream requests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ac8_all_keys_cooling_answers_429_without_calling_upstream() {
    let clock = clock();
    let harness = Harness::start_fixed_clock(clock.clone()).await;
    let mut browser = harness.admin().await;
    let server = sequenced(vec![json_error(401), json_ok()]).await;
    let (_, _) = provider_and_alias(&harness, &mut browser, &server, "ds-flash", &[KEY_A]).await;
    let (client_key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    // First request parks the only key.
    let first = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(first.status, 401, "{}", first.body);
    assert_eq!(received(&server).await.len(), 1);

    // Second request: nothing to send, so nothing is sent.
    let blocked = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(blocked.status, 429, "AC-8: {}", blocked.body);
    assert!(
        blocked.body.contains("all_keys_cooling"),
        "{}",
        blocked.body
    );
    assert!(
        blocked
            .header("retry-after")
            .and_then(|value| value.parse::<i64>().ok())
            .is_some_and(|secs| secs > 0),
        "AC-8: the client is told when to come back"
    );
    assert_eq!(
        received(&server).await.len(),
        1,
        "AC-8: zero upstream requests while every key is cooling"
    );

    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 2, "the blocked request is still logged");
    assert_eq!(rows[1].error_code.as_deref(), Some("all_keys_cooling"));
    assert_eq!(rows[1].status_code, 429);
    assert_eq!(rows[1].cost_micro_usd, 0);
}

// ---------------------------------------------------------------------------
// AC-9 — one client request across three attempts: one row, one request counted,
// cost at the winning target's price
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ac9_one_request_many_attempts_is_one_row_and_one_counted_request() {
    let harness = Harness::start_fixed_clock(clock()).await;
    let mut browser = harness.admin().await;
    // Two failing keys on target 1, then target 2 answers.
    let broken = sequenced(vec![json_error(500), json_error(500)]).await;
    let healthy = sequenced(vec![json_ok()]).await;
    let (_, alias) =
        provider_and_alias(&harness, &mut browser, &broken, "ds-flash", &[KEY_A, KEY_B]).await;

    let csrf = browser.csrf("/providers/new").await;
    browser
        .post_form(
            "/providers",
            &[
                ("name", "backup"),
                ("display_name", "backup"),
                ("base_url", &format!("{}/v1", healthy.uri())),
                ("api_key", KEY_C),
                ("extra_headers", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    let second_id: i64 = sqlx::query_scalar("SELECT id FROM provider WHERE name = 'backup'")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    let backup_out = 2 * PRICE_OUT;
    let winning_target = add_target(
        &harness,
        &mut browser,
        alias,
        second_id,
        "backup-chat",
        backup_out,
    )
    .await;

    let (client_key, client_key_id) = harness
        .create_key(
            &mut harness.admin().await,
            &KeyFields::default().period("month"),
        )
        .await;

    let reply = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(reply.status, 200, "AC-9: {}", reply.body);
    assert_eq!(received(&broken).await.len(), 2, "two keys of target 1");
    assert_eq!(received(&healthy).await.len(), 1, "then target 2");

    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 1, "AC-9: exactly one usage_log row");
    let row = &rows[0];
    assert_eq!(row.attempt_count, 3, "AC-9: three attempts, one row");
    assert_eq!(row.model_alias_target_id, Some(winning_target));
    assert_eq!(row.provider_id, Some(second_id));
    assert_eq!(
        row.price_out_snapshot,
        Some(backup_out),
        "AC-9: the row is priced with the winning target"
    );
    assert_eq!(
        row.cost_micro_usd,
        cost_of(PRICE_IN, backup_out),
        "AC-9: 10 prompt + 10 completion at target 2's price"
    );
    let trail: Value = serde_json::from_str(row.attempt_trail.as_deref().expect("trail")).unwrap();
    assert_eq!(
        trail.as_array().unwrap().len(),
        2,
        "AC-9: both failed attempts are in the trail"
    );

    // One request counted, not three.
    let window = harness
        .window(client_key_id, "month")
        .await
        .expect("the period window exists");
    assert_eq!(window.used_requests, 1, "AC-9: used_requests +1");
    assert_eq!(window.used_micro_usd, row.cost_micro_usd);
}

// ---------------------------------------------------------------------------
// AC-10 — `ROUTER_MAX_ATTEMPTS=1` restores the pre-routing behaviour: the first
// upstream answer is the client's answer
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ac10_one_attempt_never_retries() {
    let harness = Harness::start_env(&[("ROUTER_MAX_ATTEMPTS", "1")]).await;
    let mut browser = harness.admin().await;
    let server = sequenced(vec![json_error(503), json_ok()]).await;
    let (provider_id, _) =
        provider_and_alias(&harness, &mut browser, &server, "ds-flash", &[KEY_A, KEY_B]).await;
    let (client_key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(reply.status, 503, "AC-10: {}", reply.body);
    assert_eq!(
        received(&server).await.len(),
        1,
        "AC-10: one attempt, exactly like before T10"
    );
    let rows = harness.usage_rows().await;
    assert_eq!(rows[0].attempt_count, 1);
    assert_eq!(
        rows[0].attempt_trail, None,
        "AC-10: no trail for one attempt"
    );
    // Even with retries off, a failure still teaches the pool something.
    let keys = key_rows(&harness, provider_id).await;
    assert!(
        keys[0].3.is_some(),
        "AC-10: the failing key was cooled, not forgotten"
    );
}

// ---------------------------------------------------------------------------
// HYP-450 — a 403 from an edge/WAF is infrastructure, not a blocked key
// ---------------------------------------------------------------------------

/// Cloudflare's interstitial: a plain-text `error code: 1010`, not the
/// provider's JSON error shape.
fn waf_403() -> ResponseTemplate {
    ResponseTemplate::new(403)
        .insert_header("content-type", "text/plain")
        .set_body_string("error code: 1010")
}

#[tokio::test]
async fn hyp450_a_waf_403_is_an_upstream_fault_and_leaves_the_key_usable() {
    let clock = clock();
    let harness = Harness::start_fixed_clock(clock.clone()).await;
    let mut browser = harness.admin().await;
    let server = sequenced(vec![waf_403(), json_ok(), json_ok()]).await;
    let (provider_id, _) =
        provider_and_alias(&harness, &mut browser, &server, "ds-flash", &[KEY_A, KEY_B]).await;
    let (client_key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    // Key A meets the edge; the retry on key B wins, and the trail names the class.
    let first = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(first.status, 200, "{}", first.body);

    let rows = harness.usage_rows().await;
    let trail: Value = serde_json::from_str(
        rows[0]
            .attempt_trail
            .as_deref()
            .expect("the attempt is recorded"),
    )
    .expect("the trail is JSON");
    assert_eq!(
        trail.as_array().expect("an array")[0]["class"],
        "upstream_fault",
        "HYP-450: a non-JSON 403 is `upstream_fault`, not `key_forbidden`"
    );
    let keys = key_rows(&harness, provider_id).await;
    assert_eq!(
        keys[0].3, None,
        "HYP-450: an edge 403 must not park the only key for 600 s"
    );

    // Nothing was parked: the next request starts again at key A.
    let second = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(second.status, 200, "{}", second.body);
    let requests = received(&server).await;
    assert_eq!(
        requests.len(),
        3,
        "two attempts, then one: no key was skipped"
    );
    assert_eq!(auth_of(&requests[2]), format!("Bearer {KEY_A}"));
}

/// HYP-450 AC-3: a 403 that *is* the provider's JSON error still means "this key
/// is blocked" — 600 s cooldown, unchanged.
#[tokio::test]
async fn hyp450_a_provider_json_403_still_cools_the_key() {
    let clock = clock();
    let harness = Harness::start_fixed_clock(clock.clone()).await;
    let mut browser = harness.admin().await;
    let server = sequenced(vec![json_error(403), json_ok()]).await;
    let (provider_id, _) =
        provider_and_alias(&harness, &mut browser, &server, "ds-flash", &[KEY_A]).await;
    let (client_key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let first = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(first.status, 403, "{}", first.body);

    let keys = key_rows(&harness, provider_id).await;
    let cooldown = keys[0].3.expect("AC-3: a provider 403 still cools the key");
    assert_eq!(cooldown - clock.now_ms(), 600_000, "AC-3: unchanged 600 s");

    let blocked = harness
        .client()
        .post_json(
            "/v1/chat/completions",
            &chat_body("ds-flash"),
            Some(&client_key),
        )
        .await;
    assert_eq!(blocked.status, 429, "AC-3: {}", blocked.body);
    assert!(
        blocked.body.contains("all_keys_cooling"),
        "{}",
        blocked.body
    );
    assert_eq!(received(&server).await.len(), 1, "AC-3: zero retries");
}
