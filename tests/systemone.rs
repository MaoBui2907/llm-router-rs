//! HYP-413 — the System One data plane: `POST /v1/systemone` on the **same** engine
//! as `/v1/chat/completions` (HYP-408 stage 2).
//!
//! Every test drives the real router over TCP against a `wiremock` upstream and
//! asserts on what that upstream **actually received** (raw bytes, path), on the
//! `usage_log` / `quota_window` rows, or on stored key cooldowns — never on a log
//! line. The pass-through claim is a byte comparison, not a shape comparison:
//! `docs/api.md §1` and Verathos' own reference both say the router may change
//! exactly one thing, the `model` value.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use common::*;
use llm_router::clock::Clock;
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request as UpstreamRequest, Respond, ResponseTemplate};

const PRICE_IN: i64 = 200_000; // 0.2 USD / 1M input tokens
const PRICE_OUT: i64 = 800_000; // never charged on the decision plane

/// A System One body as a client sends it: the router alias `d3-mini`, a free-form
/// `state`, both question types Verathos documents, unknown fields and hostile
/// formatting (float form, `\u` escape, raw UTF-8). Any re-serialisation would
/// change at least one of these, which is exactly what AC-2 forbids.
const DECISION_BODY: &str = concat!(
    r#"{"model":"d3-mini","#,
    r#""state":"Khách đòi hoàn tiền 🌏 — billed twice for March,\n"#,
    r#"\"refund today\" hoặc huỷ hợp đồng.","#,
    r#""questions":{"team":{"type":"choice","criteria":{"billing":"refunds","technical":"bugs"}},"#,
    r#""urgency":{"type":"score","criteria":["low","normal","high"]},"#,
    r#""churn":{"type":"noul","instructions":"Does the client threaten to cancel?"}},"#,
    r#""temperature":0.70,"metadata":{"trace":"abc\\ndef\u00e9","n":12345678901234},"#,
    r#""nested":{"list":[1,2.50,null,true,{"deep":"值"}]}}"#,
);

/// The System One response shape from `https://verathos.ai/docs/api.md`: `answers`
/// per question, `usage.input_tokens` and a `receipt` the router must not touch.
fn systemone_body(input_tokens: i64) -> String {
    serde_json::json!({
        "id": "629b21f5f9f7934391d43557",
        "model": "d3-mini",
        "answers": {
            "team": {"type": "choice", "choice": "billing", "confidence": 0.91,
                     "probabilities": {"billing": 0.97, "technical": 0.03}},
            "urgency": {"type": "score", "score": 1.62, "confidence": 0.3,
                        "legend": {"0": "low", "1": "normal", "2": "high"},
                        "probabilities": {"0": 0.06, "1": 0.26, "2": 0.68}},
            "churn": {"type": "noul", "noul": 0.91}
        },
        "usage": {"input_tokens": input_tokens},
        "receipt": {
            "receipt": {"miner_hotkey": "5Czn…", "endpoint_id": "gpu0",
                        "request_sha256": "…", "answers_sha256": "…",
                        "input_tokens": input_tokens},
            "signature": "…"
        }
    })
    .to_string()
}

fn chat_body(alias: &str) -> String {
    format!(r#"{{"model":"{alias}","messages":[{{"role":"user","content":"ping"}}]}}"#)
}

fn chat_ok_body(prompt: i64, completion: i64) -> String {
    serde_json::json!({
        "id": "chatcmpl-1",
        "object": "chat.completion",
        "choices": [{"index": 0,
                     "message": {"role": "assistant", "content": "pong"},
                     "finish_reason": "stop"}],
        "usage": {"prompt_tokens": prompt, "completion_tokens": completion,
                  "total_tokens": prompt + completion},
    })
    .to_string()
}

/// A decided request whose `model` has to become the target's upstream id.
const ALIAS: &str = "d3-mini";
const UPSTREAM: &str = "d3-mini-upstream";

// ---------------------------------------------------------------------------
// Upstreams
// ---------------------------------------------------------------------------

/// A wiremock upstream that answers `POST /v1/systemone` with `body`.
///
/// Mounted on the **versioned** path only: a router that forgot the `base_url`
/// already carries `/v1` would 404 here instead of silently passing.
async fn systemone_upstream(body: String) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/systemone"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body, "application/json"))
        .mount(&server)
        .await;
    server
}

/// Answers `/v1/chat/completions` (LLM) and `/v1/systemone` (decision) on one
/// server, so a test can prove which path was taken.
async fn both_planes_upstream(chat: String, decision: String) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(chat, "application/json"))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/systemone"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(decision, "application/json"))
        .mount(&server)
        .await;
    server
}

/// Answers successive calls from a fixed list, repeating the last entry
/// (wiremock has no ordered sequence, and "first 401, then 200" is the point).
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

async fn sequenced_systemone(responses: Vec<ResponseTemplate>) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/systemone"))
        .respond_with(Sequenced {
            responses,
            calls: Arc::new(AtomicUsize::new(0)),
        })
        .mount(&server)
        .await;
    server
}

fn json_ok() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(systemone_body(52), "application/json")
}

async fn received(server: &MockServer) -> Vec<UpstreamRequest> {
    let mut all = server.received_requests().await.unwrap_or_default();
    all.sort_by_key(|request| request.url.query().map(str::len));
    all
}

/// Every request the mock saw, in arrival order (wiremock preserves it).
async fn received_in_order(server: &MockServer) -> Vec<UpstreamRequest> {
    server.received_requests().await.unwrap_or_default()
}

fn auth_of(request: &UpstreamRequest) -> String {
    request
        .headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

// ---------------------------------------------------------------------------
// Seeding
// ---------------------------------------------------------------------------

/// A decision-only provider on `server` plus one decision alias, through the real
/// admin forms. Returns `(provider_id, alias_id)`.
async fn seed_decision(
    harness: &Harness,
    browser: &mut Browser,
    server: &MockServer,
    alias: &str,
    upstream_model: &str,
) -> (i64, i64) {
    let provider_id = harness
        .create_provider_with_capabilities(
            browser,
            "verathos-mock",
            &format!("{}/v1", server.uri()),
            UPSTREAM_KEY,
            false,
            true,
        )
        .await;
    let reply = harness
        .create_alias_on(
            browser,
            "decision",
            alias,
            provider_id,
            upstream_model,
            PRICE_IN,
            None,
            PRICE_OUT,
        )
        .await;
    assert_eq!(reply.status, 303, "decision alias create: {}", reply.body);
    let alias_id =
        sqlx::query_scalar("SELECT id FROM model_alias WHERE alias = ?1 AND plane = 'decision'")
            .bind(alias)
            .fetch_one(&harness.state.pool)
            .await
            .expect("the decision alias row exists");
    (provider_id, alias_id)
}

/// An LLM-only provider plus alias, through the real admin forms.
async fn seed_llm(
    harness: &Harness,
    browser: &mut Browser,
    server: &MockServer,
    alias: &str,
) -> (i64, i64) {
    let provider_id = harness
        .create_provider(
            browser,
            "deepseek-mock",
            &format!("{}/v1", server.uri()),
            UPSTREAM_KEY,
        )
        .await;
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
    assert_eq!(reply.status, 303, "llm alias create: {}", reply.body);
    let alias_id =
        sqlx::query_scalar("SELECT id FROM model_alias WHERE alias = ?1 AND plane = 'llm'")
            .bind(alias)
            .fetch_one(&harness.state.pool)
            .await
            .expect("the llm alias row exists");
    (provider_id, alias_id)
}

/// `(id, last4, cooldown_until)` per key of a provider, in pool order.
async fn key_cooldowns(harness: &Harness, provider_id: i64) -> Vec<(i64, String, Option<i64>)> {
    sqlx::query_as(
        "SELECT id, api_key_last4, cooldown_until FROM provider_key \
          WHERE provider_id = ?1 ORDER BY priority, id",
    )
    .bind(provider_id)
    .fetch_all(&harness.state.pool)
    .await
    .expect("key rows")
}

// ---------------------------------------------------------------------------
// AC-1 + AC-2 — 200 with the upstream body verbatim, and the upstream received the
// client body with only `model` changed
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ac1_a_decision_alias_answers_200_with_the_upstream_body_verbatim() {
    let upstream_body = systemone_body(52);
    let server = systemone_upstream(upstream_body.clone()).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_decision(&harness, &mut browser, &server, ALIAS, UPSTREAM).await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_raw(
            "/v1/systemone",
            DECISION_BODY.as_bytes().to_vec(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    // AC-1: `answers` and `receipt` survive untouched — the router forwards the
    // upstream document, it does not extract answers and rebuild them.
    let body: Value = serde_json::from_str(&reply.body).expect("JSON body");
    assert_eq!(body["answers"]["team"]["choice"], "billing");
    assert_eq!(body["answers"]["urgency"]["score"], 1.62);
    assert_eq!(body["answers"]["churn"]["noul"], 0.91);
    assert_eq!(
        body["receipt"]["receipt"]["miner_hotkey"], "5Czn…",
        "AC-1: the receipt is part of the body, not stripped"
    );
    assert_eq!(reply.body, upstream_body, "AC-1: byte-identical response");
}

#[tokio::test]
async fn ac2_the_upstream_body_differs_from_the_client_body_only_in_model() {
    let server = systemone_upstream(systemone_body(52)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_decision(&harness, &mut browser, &server, ALIAS, UPSTREAM).await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_raw(
            "/v1/systemone",
            DECISION_BODY.as_bytes().to_vec(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    let requests = received(&server).await;
    assert_eq!(requests.len(), 1, "exactly one upstream call");
    assert_eq!(
        requests[0].url.path(),
        "/v1/systemone",
        "the versioned decision path, built from base_url + plane"
    );

    let sent = String::from_utf8(requests[0].body.clone()).expect("UTF-8 body");
    // AC-2 is a **byte** claim: the only difference must be the model value.
    let expected = DECISION_BODY.replacen(
        &format!(r#""model":"{ALIAS}""#),
        &format!(r#""model":"{UPSTREAM}""#),
        1,
    );
    assert_eq!(
        sent, expected,
        "AC-2: upstream body must be the client body with only `model` changed.\n\
         client:   {DECISION_BODY}\n\
         upstream: {sent}"
    );

    // Spot-check the parts a re-serialiser would quietly normalise, so a future
    // "simplification" to serde_json fails here with a readable reason.
    assert!(
        sent.contains(r#""temperature":0.70"#),
        "float form preserved"
    );
    assert!(sent.contains(r#"\u00e9"#), "unicode escape preserved");
    assert!(
        sent.contains("Khách đòi hoàn tiền 🌏"),
        "raw UTF-8 preserved"
    );
    assert!(
        sent.contains(r#"\"refund today\""#),
        "escaped quote preserved"
    );
    assert!(
        sent.contains(r#""nested":{"list":[1,2.50,null,true"#),
        "nested kept"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&sent).expect("still valid JSON")["model"],
        UPSTREAM,
        "and the patch really took effect"
    );
}

#[tokio::test]
async fn ac2_a_decision_alias_whose_upstream_id_equals_the_alias_forwards_the_same_bytes() {
    // The patch is a no-op when alias and upstream id agree; the bytes must be
    // forwarded exactly as the client sent them (the LLM-plane guarantee, kept).
    let server = systemone_upstream(systemone_body(52)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_decision(&harness, &mut browser, &server, "kev-4b", "kev-4b").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let body = r#"{"model":"kev-4b","state":"x","questions":{"q":{"type":"noul"}}}"#;
    let reply = harness
        .client()
        .post_raw(
            "/v1/systemone",
            body.as_bytes().to_vec(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    let requests = received(&server).await;
    assert_eq!(requests[0].body, body.as_bytes().to_vec());
}

// ---------------------------------------------------------------------------
// AC-3 — accounting: one row, input_tokens as prompt, exact cost, quota, block
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ac3_one_usage_row_with_input_tokens_as_prompt_and_zero_completion() {
    // 52 input tokens at 0.2 USD/1M = ceil(52 * 200_000 / 1e6) = ceil(10.4) = 11
    // micro-USD. The interesting part is the **ceil**: rounding down to 10 (or to 0
    // with a smaller count) is the bug HYP-413 §6 names explicitly.
    let server = systemone_upstream(systemone_body(52)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_decision(&harness, &mut browser, &server, ALIAS, UPSTREAM).await;
    let (key, key_row_id) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_raw(
            "/v1/systemone",
            DECISION_BODY.as_bytes().to_vec(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 1, "AC-3: exactly one row for one request");
    let row = &rows[0];
    assert_eq!(row.alias.as_deref(), Some(ALIAS));
    assert_eq!(row.upstream_model.as_deref(), Some(UPSTREAM));
    assert_eq!(row.prompt_tokens, Some(52), "prompt = usage.input_tokens");
    assert_eq!(
        row.completion_tokens,
        Some(0),
        "the plane has no output tokens"
    );
    assert_eq!(
        row.cached_tokens,
        Some(0),
        "no cached-input price on this plane"
    );
    assert_eq!(row.total_tokens, Some(52));
    assert_eq!(row.cost_micro_usd, 11, "ceil(52 × 0.2 / 1e6) = 11, never 0");
    assert_eq!(
        row.usage_source, "upstream",
        "input_tokens is real usage evidence"
    );
    assert_eq!(row.status_code, 200);
    assert_eq!(row.outcome, "ok");
    assert_eq!(row.stream, 0);
    assert!(row.latency_ms >= 0);

    // AC-3: the window moved by exactly the cost, and the invariant holds.
    let window = harness.window(key_row_id, "month").await.unwrap();
    assert_eq!(window.used_micro_usd, 11);
    assert_eq!(window.used_requests, 1);
    assert_eq!(window.pending_micro_usd, 0, "the reservation was released");

    let sum: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(cost_micro_usd),0) FROM usage_log")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(
        window.used_micro_usd, sum,
        "invariant: used_micro_usd = Σ usage_log.cost_micro_usd"
    );
}

#[tokio::test]
async fn ac3_a_tiny_token_count_still_costs_one_micro_usd() {
    // 1 token at 0.015 USD/1M (the published Verathos kev-4b price) is 0.015
    // micro-USD: a floor would record 0 and make the router free. `ceil` is the
    // contract.
    let server = systemone_upstream(systemone_body(1)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    // 15_000 micro-USD per 1M tokens = 0.015 USD/1M, the published kev-4b price.
    let provider_id = harness
        .create_provider_with_capabilities(
            &mut browser,
            "verathos-mock",
            &format!("{}/v1", server.uri()),
            UPSTREAM_KEY,
            false,
            true,
        )
        .await;
    let reply = harness
        .create_alias_on(
            &mut browser,
            "decision",
            "kev-4b",
            provider_id,
            "kev-4b",
            15_000,
            None,
            0,
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let (key, key_row_id) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let body = r#"{"model":"kev-4b","state":"x","questions":{"q":{"type":"noul"}}}"#;
    let reply = harness
        .client()
        .post_raw(
            "/v1/systemone",
            body.as_bytes().to_vec(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    let rows = harness.usage_rows().await;
    assert_eq!(rows[0].cost_micro_usd, 1, "ceil(1 × 0.015) = 1, not 0");
    let window = harness.window(key_row_id, "month").await.unwrap();
    assert_eq!(window.used_micro_usd, 1);
}

#[tokio::test]
async fn ac3_an_exhausted_quota_blocks_the_decision_plane_before_upstream() {
    let server = systemone_upstream(systemone_body(52)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_decision(&harness, &mut browser, &server, ALIAS, UPSTREAM).await;
    // 5 micro-USD of budget, 11 per request: the first is admitted (nothing is used
    // yet, the same soft admission chat has), the second is refused.
    let (key, key_row_id) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default().quota(5))
        .await;

    let first = harness
        .client()
        .post_raw(
            "/v1/systemone",
            DECISION_BODY.as_bytes().to_vec(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(received(&server).await.len(), 1);
    assert_eq!(
        harness
            .window(key_row_id, "month")
            .await
            .unwrap()
            .used_micro_usd,
        11,
        "the decision call really charges the monthly window"
    );

    let second = harness
        .client()
        .post_raw(
            "/v1/systemone",
            DECISION_BODY.as_bytes().to_vec(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(second.status, 429, "{}", second.body);
    assert!(
        second.body.contains("quota_exceeded"),
        "the same code as chat: {}",
        second.body
    );
    assert_eq!(
        received(&server).await.len(),
        1,
        "AC-3: the blocked request never reaches the upstream"
    );

    // One row: the admitted request. A quota rejection is a client error with no
    // cost, the same convention as chat.
    assert_eq!(harness.usage_rows().await.len(), 1);
}

#[tokio::test]
async fn ac3_a_response_without_usage_is_logged_as_missing_not_zero_cost_evidence() {
    // §6: `usage` missing ⇒ the existing `usage_source` convention, never invented
    // tokens. The body is still forwarded verbatim.
    let body = r#"{"answers":{"q":{"type":"noul","noul":0.4}},"receipt":{"signature":"…"}}"#;
    let server = systemone_upstream(body.to_string()).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_decision(&harness, &mut browser, &server, ALIAS, UPSTREAM).await;
    let (key, key_row_id) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_raw(
            "/v1/systemone",
            DECISION_BODY.as_bytes().to_vec(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(reply.body, body, "no usage does not mean no body");

    let rows = harness.usage_rows().await;
    assert_eq!(rows[0].usage_source, "missing");
    assert_eq!(rows[0].prompt_tokens, None, "tokens are never invented");
    assert_eq!(rows[0].completion_tokens, None);
    assert_eq!(rows[0].cost_micro_usd, 0);
    let window = harness.window(key_row_id, "month").await.unwrap();
    assert_eq!(window.used_micro_usd, 0);
}

// ---------------------------------------------------------------------------
// AC-4 — cross-plane attempts: a code, zero upstream calls, no fallback
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ac4_an_llm_alias_called_on_systemone_is_a_plane_mismatch_with_no_request() {
    let server = both_planes_upstream(chat_ok_body(10, 10), systemone_body(52)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_llm(&harness, &mut browser, &server, "ds-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_raw(
            "/v1/systemone",
            chat_body("ds-flash").into_bytes(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(reply.status, 400, "{}", reply.body);
    let body: Value = serde_json::from_str(&reply.body).unwrap();
    assert_eq!(body["error"]["code"], "plane_mismatch");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("llm plane"),
        "the message names the plane it actually lives on: {body}"
    );
    assert!(
        received(&server).await.is_empty(),
        "AC-4: zero requests — not on the decision path, not silently on the chat one"
    );

    // The rejection is logged with the code, and names no target: nothing served it.
    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].outcome, "client_error");
    assert_eq!(rows[0].status_code, 400);
    assert_eq!(rows[0].error_code.as_deref(), Some("plane_mismatch"));
    assert!(rows[0].alias.is_none(), "the alias was never resolved");
    assert_eq!(rows[0].cost_micro_usd, 0);
}

#[tokio::test]
async fn ac4_a_decision_alias_called_on_chat_completions_is_a_plane_mismatch_with_no_request() {
    let server = both_planes_upstream(chat_ok_body(10, 10), systemone_body(52)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_decision(&harness, &mut browser, &server, ALIAS, UPSTREAM).await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_raw(
            "/v1/chat/completions",
            chat_body(ALIAS).into_bytes(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(reply.status, 400, "{}", reply.body);
    let body: Value = serde_json::from_str(&reply.body).unwrap();
    assert_eq!(body["error"]["code"], "plane_mismatch");
    assert!(received(&server).await.is_empty(), "AC-4: zero requests");

    // No fallback to the decision endpoint happened either.
    assert_eq!(harness.usage_rows().await.len(), 1);
}

#[tokio::test]
async fn ac4_the_same_name_on_both_planes_serves_each_plane_its_own_target() {
    // `ux_model_alias_live` is `(alias, plane)` since `0005`: one name, two aliases,
    // and each endpoint must pick its own. This is the pair the plane filter exists
    // for — and the reason a mismatch is a 400 rather than a wrong answer.
    let server = both_planes_upstream(chat_ok_body(10, 10), systemone_body(52)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let llm_provider = harness
        .create_provider_with_capabilities(
            &mut browser,
            "both",
            &format!("{}/v1", server.uri()),
            UPSTREAM_KEY,
            true,
            true,
        )
        .await;
    let reply = harness
        .create_alias(
            &mut browser,
            "flash",
            llm_provider,
            "deepseek-chat",
            PRICE_IN,
            None,
            PRICE_OUT,
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let reply = harness
        .create_alias_on(
            &mut browser,
            "decision",
            "flash",
            llm_provider,
            UPSTREAM,
            PRICE_IN,
            None,
            PRICE_OUT,
        )
        .await;
    assert_eq!(
        reply.status, 303,
        "the same name on the other plane: {}",
        reply.body
    );

    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let decision = harness
        .client()
        .post_raw(
            "/v1/systemone",
            DECISION_BODY.replace(ALIAS, "flash").into_bytes(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(decision.status, 200, "{}", decision.body);
    let chat = harness
        .client()
        .post_raw(
            "/v1/chat/completions",
            chat_body("flash").into_bytes(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(chat.status, 200, "{}", chat.body);

    let requests = received_in_order(&server).await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].url.path(), "/v1/systemone");
    assert_eq!(requests[1].url.path(), "/v1/chat/completions");

    // Each row names its own alias row, which is what makes the two planes
    // auditable when they share a name.
    let rows = harness.usage_rows().await;
    let planes: Vec<i64> = rows.iter().filter_map(|row| row.model_alias_id).collect();
    assert_eq!(planes.len(), 2);
    assert_ne!(planes[0], planes[1], "two distinct alias rows served this");
}

#[tokio::test]
async fn ac4_an_unknown_name_on_systemone_is_still_404() {
    let server = systemone_upstream(systemone_body(52)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_decision(&harness, &mut browser, &server, ALIAS, UPSTREAM).await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_raw(
            "/v1/systemone",
            chat_body("never-configured").into_bytes(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(reply.status, 404, "{}", reply.body);
    let body: Value = serde_json::from_str(&reply.body).unwrap();
    assert_eq!(body["error"]["code"], "model_not_found");
    assert!(received(&server).await.is_empty());
}

// ---------------------------------------------------------------------------
// AC-5 — key pool / retry matrix on the decision plane
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ac5_a_401_cools_the_key_and_moves_to_the_next_one() {
    let clock = Arc::new(llm_router::clock::FixedClock::new(1_760_000_000_000));
    let harness = Harness::start_fixed_clock(clock.clone()).await;
    let mut browser = harness.admin().await;
    // First attempt 401 (key A), everything after succeeds (key B).
    let server = sequenced_systemone(vec![
        ResponseTemplate::new(401).set_body_raw(
            r#"{"error":{"type":"authentication_error","message":"bad key"}}"#,
            "application/json",
        ),
        json_ok(),
        json_ok(),
    ])
    .await;

    let provider_id = harness
        .create_provider_with_capabilities(
            &mut browser,
            "verathos-mock",
            &format!("{}/v1", server.uri()),
            UPSTREAM_KEY,
            false,
            true,
        )
        .await;
    // A second key in the pool.
    let csrf = browser.csrf(&format!("/providers/{provider_id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{provider_id}/keys"),
            &[
                ("label", "key-1"),
                ("api_key", UPSTREAM_KEY_2),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 200, "add key: {}", reply.body);
    let reply = harness
        .create_alias_on(
            &mut browser,
            "decision",
            ALIAS,
            provider_id,
            UPSTREAM,
            PRICE_IN,
            None,
            PRICE_OUT,
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);

    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;
    let reply = harness
        .client()
        .post_raw(
            "/v1/systemone",
            DECISION_BODY.as_bytes().to_vec(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(reply.status, 200, "AC-5: the retry wins: {}", reply.body);

    let requests = received_in_order(&server).await;
    assert_eq!(requests.len(), 2, "AC-5: one attempt per key");
    assert_eq!(auth_of(&requests[0]), format!("Bearer {UPSTREAM_KEY}"));
    assert_eq!(
        auth_of(&requests[1]),
        format!("Bearer {UPSTREAM_KEY_2}"),
        "AC-5: the sibling key is tried next"
    );

    // The cooldown is stored in SQLite, not remembered in RAM.
    let keys = key_cooldowns(&harness, provider_id).await;
    let cooldown = keys[0].2.expect("AC-5: the failed key is parked");
    assert_eq!(cooldown - clock.now_ms(), 600_000, "the classifier's 600 s");
    assert_eq!(keys[1].2, None, "the healthy key is untouched");
}

#[tokio::test]
async fn ac5_a_429_honours_retry_after_and_moves_to_the_next_key() {
    let clock = Arc::new(llm_router::clock::FixedClock::new(1_760_000_000_000));
    let harness = Harness::start_fixed_clock(clock.clone()).await;
    let mut browser = harness.admin().await;
    let server = sequenced_systemone(vec![
        ResponseTemplate::new(429)
            .insert_header("retry-after", "7")
            .set_body_raw(
                r#"{"error":{"type":"rate_limit_error","message":"busy"}}"#,
                "application/json",
            ),
        json_ok(),
    ])
    .await;
    let provider_id = harness
        .create_provider_with_capabilities(
            &mut browser,
            "verathos-mock",
            &format!("{}/v1", server.uri()),
            UPSTREAM_KEY,
            false,
            true,
        )
        .await;
    let csrf = browser.csrf(&format!("/providers/{provider_id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{provider_id}/keys"),
            &[
                ("label", "key-1"),
                ("api_key", UPSTREAM_KEY_2),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 200, "add key: {}", reply.body);
    let reply = harness
        .create_alias_on(
            &mut browser,
            "decision",
            ALIAS,
            provider_id,
            UPSTREAM,
            PRICE_IN,
            None,
            PRICE_OUT,
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_raw(
            "/v1/systemone",
            DECISION_BODY.as_bytes().to_vec(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(
        reply.status, 200,
        "AC-5: a 429 on one key retries the sibling: {}",
        reply.body
    );

    let keys = key_cooldowns(&harness, provider_id).await;
    let cooldown = keys[0].2.expect("the rate-limited key is parked");
    assert_eq!(
        cooldown - clock.now_ms(),
        7_000,
        "AC-5: the upstream's Retry-After wins over the 2 s exponential guess"
    );
    assert_eq!(keys[1].2, None, "the healthy key is untouched");
}

#[tokio::test]
async fn ac5_a_429_with_no_other_key_answers_429_and_echoes_retry_after() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let server = sequenced_systemone(vec![ResponseTemplate::new(429)
        .insert_header("retry-after", "5")
        .set_body_raw(
            r#"{"error":{"type":"rate_limit_error","message":"busy"}}"#,
            "application/json",
        )])
    .await;
    seed_decision(&harness, &mut browser, &server, ALIAS, UPSTREAM).await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_raw(
            "/v1/systemone",
            DECISION_BODY.as_bytes().to_vec(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(reply.status, 429, "{}", reply.body);
    assert_eq!(
        reply.header("retry-after"),
        Some("5"),
        "AC-5: the client is told when to come back"
    );

    let rows = harness.usage_rows().await;
    assert_eq!(rows[0].outcome, "upstream_error");
    assert_eq!(rows[0].cost_micro_usd, 0, "nothing was billed");
}

#[tokio::test]
async fn ac5_a_503_falls_back_to_the_sibling_key() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let server = sequenced_systemone(vec![
        ResponseTemplate::new(503).set_body_raw(
            r#"{"error":{"type":"server_error","message":"overloaded"}}"#,
            "application/json",
        ),
        json_ok(),
    ])
    .await;
    let provider_id = harness
        .create_provider_with_capabilities(
            &mut browser,
            "verathos-mock",
            &format!("{}/v1", server.uri()),
            UPSTREAM_KEY,
            false,
            true,
        )
        .await;
    let csrf = browser.csrf(&format!("/providers/{provider_id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{provider_id}/keys"),
            &[
                ("label", "key-1"),
                ("api_key", UPSTREAM_KEY_2),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 200, "add key: {}", reply.body);
    let reply = harness
        .create_alias_on(
            &mut browser,
            "decision",
            ALIAS,
            provider_id,
            UPSTREAM,
            PRICE_IN,
            None,
            PRICE_OUT,
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_raw(
            "/v1/systemone",
            DECISION_BODY.as_bytes().to_vec(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(
        reply.status, 200,
        "AC-5: a 5xx falls back to a sibling key: {}",
        reply.body
    );
    assert_eq!(received_in_order(&server).await.len(), 2);
}

#[tokio::test]
async fn ac5_a_non_json_5xx_is_our_own_502_not_a_leaked_html_page() {
    // The upstream answered, so the cooldown parks the only key and no retry is
    // possible — the point here is the *shape* of the answer: our envelope, not the
    // provider's maintenance page.
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let server = sequenced_systemone(vec![
        ResponseTemplate::new(503).set_body_raw("<html>maintenance</html>", "text/html")
    ])
    .await;
    seed_decision(&harness, &mut browser, &server, ALIAS, UPSTREAM).await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_raw(
            "/v1/systemone",
            DECISION_BODY.as_bytes().to_vec(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(reply.status, 502, "{}", reply.body);
    assert!(
        reply.body.contains("upstream_unavailable"),
        "{} — and it must be our JSON envelope",
        reply.body
    );
    assert!(
        !reply.body.contains("<html>"),
        "the HTML never reaches the client"
    );

    let rows = harness.usage_rows().await;
    assert_eq!(rows[0].status_code, 502);
    assert_eq!(rows[0].outcome, "upstream_error");
    assert_eq!(rows[0].cost_micro_usd, 0);
}

#[tokio::test]
async fn ac5_an_unreachable_decision_upstream_is_a_502_with_no_retry_loop() {
    // Port 1 refuses the connection deterministically. Retrying is allowed
    // (connect never sent the request), but the final answer must be a router 502,
    // not a hang and not a leaked upstream body.
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider_with_capabilities(
            &mut browser,
            "dead",
            "http://127.0.0.1:1/v1",
            UPSTREAM_KEY,
            false,
            true,
        )
        .await;
    let reply = harness
        .create_alias_on(
            &mut browser,
            "decision",
            ALIAS,
            provider_id,
            UPSTREAM,
            PRICE_IN,
            None,
            PRICE_OUT,
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_raw(
            "/v1/systemone",
            DECISION_BODY.as_bytes().to_vec(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(reply.status, 502, "{}", reply.body);
    assert!(
        reply.body.contains("upstream_unavailable"),
        "{}",
        reply.body
    );

    let rows = harness.usage_rows().await;
    assert_eq!(
        rows.len(),
        1,
        "one row per client request, however many attempts"
    );
    assert_eq!(rows[0].outcome, "upstream_error");
    assert_eq!(rows[0].usage_source, "missing");
    assert_eq!(rows[0].cost_micro_usd, 0);
}

// ---------------------------------------------------------------------------
// §1 — the route shapes
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_unversioned_path_redirects_once_without_reading_the_body() {
    let harness = Harness::start().await;
    let reply = harness
        .client()
        .post_raw(
            "/systemone",
            b"{}".to_vec(),
            &[("content-type", "application/json")],
        )
        .await;
    assert_eq!(reply.status, 308, "{}", reply.body);
    assert_eq!(
        reply.header("location"),
        Some("/v1/systemone"),
        "a fixed redirect, so the body is parsed exactly once — by the real handler"
    );
}

#[tokio::test]
async fn systemone_requires_a_client_key_before_anything_else() {
    let server = systemone_upstream(systemone_body(52)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_decision(&harness, &mut browser, &server, ALIAS, UPSTREAM).await;

    let reply = harness
        .client()
        .post_raw(
            "/v1/systemone",
            DECISION_BODY.as_bytes().to_vec(),
            &[("content-type", "application/json")],
        )
        .await;
    assert_eq!(reply.status, 401, "{}", reply.body);
    assert!(received(&server).await.is_empty());
    assert!(harness.usage_rows().await.is_empty(), "no key, no row");
}

#[tokio::test]
async fn a_malformed_body_is_400_before_routing() {
    let server = systemone_upstream(systemone_body(52)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_decision(&harness, &mut browser, &server, ALIAS, UPSTREAM).await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness
        .client()
        .post_raw(
            "/v1/systemone",
            b"not json".to_vec(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(reply.status, 400, "{}", reply.body);
    assert!(reply.body.contains("invalid_request"), "{}", reply.body);
    assert!(received(&server).await.is_empty());
}

// ---------------------------------------------------------------------------
// AC-6 — both planes patch `model` and nothing else (HYP-452)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ac6_the_llm_plane_patches_only_model() {
    // HYP-452: the UI lets an alias name an upstream model that differs from the
    // alias. Until this test changed, the LLM plane forwarded the alias and the
    // upstream rejected it (`Model ds-flash isn't included in OpenCode Go`). The
    // claim stays a byte claim: one string value differs, nothing else.
    let server = both_planes_upstream(chat_ok_body(10, 10), systemone_body(52)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_llm(&harness, &mut browser, &server, "ds-flash").await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    // The client sends the alias name; the target's upstream id is `deepseek-chat`.
    let body = chat_body("ds-flash");
    let reply = harness
        .client()
        .post_raw(
            "/v1/chat/completions",
            body.clone().into_bytes(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    let requests = received(&server).await;
    assert_eq!(requests[0].url.path(), "/v1/chat/completions");
    let sent = String::from_utf8(requests[0].body.clone()).expect("UTF-8 body");
    assert_eq!(
        sent,
        body.replacen(r#""model":"ds-flash""#, r#""model":"deepseek-chat""#, 1),
        "AC-6: only `model` may differ from the client body"
    );
    assert_eq!(harness.usage_rows().await[0].prompt_tokens, Some(10));
}

// ---------------------------------------------------------------------------
// AC-9 — `/v1/models` and the plane
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ac9_models_separates_the_two_planes_and_labels_every_entry() {
    let server = both_planes_upstream(chat_ok_body(10, 10), systemone_body(52)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider_with_capabilities(
            &mut browser,
            "both",
            &format!("{}/v1", server.uri()),
            UPSTREAM_KEY,
            true,
            true,
        )
        .await;
    let reply = harness
        .create_alias(
            &mut browser,
            "ds-flash",
            provider_id,
            "deepseek-chat",
            PRICE_IN,
            None,
            PRICE_OUT,
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let reply = harness
        .create_alias_on(
            &mut browser,
            "decision",
            ALIAS,
            provider_id,
            UPSTREAM,
            PRICE_IN,
            None,
            PRICE_OUT,
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    // Default: the LLM catalogue, every entry labelled.
    let reply = harness.client().get_with_bearer("/v1/models", &key).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let body: Value = serde_json::from_str(&reply.body).unwrap();
    let ids: Vec<&str> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec!["ds-flash"],
        "AC-9: the decision alias is not offered to chat"
    );
    assert_eq!(body["data"][0]["plane"], "llm");

    // `?plane=decision`: the System One catalogue.
    let reply = harness
        .client()
        .get_with_bearer("/v1/models?plane=decision", &key)
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let body: Value = serde_json::from_str(&reply.body).unwrap();
    let ids: Vec<&str> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![ALIAS]);
    assert_eq!(body["data"][0]["plane"], "decision");
    assert_eq!(body["data"][0]["object"], "model");
    assert_eq!(body["object"], "list");

    // An unknown plane is an error, not a silently empty catalogue.
    let reply = harness
        .client()
        .get_with_bearer("/v1/models?plane=embedding", &key)
        .await;
    assert_eq!(reply.status, 400, "{}", reply.body);
    assert!(reply.body.contains("unknown plane"), "{}", reply.body);
}

#[tokio::test]
async fn ac9_a_decision_alias_never_cannot_be_served_by_chat_without_a_loud_error() {
    // The catalogue says "llm" for everything it lists, and the proxy refuses a
    // decision id with `plane_mismatch` — the two must agree, or a client that read
    // the catalogue would get a surprise.
    let server = both_planes_upstream(chat_ok_body(10, 10), systemone_body(52)).await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    seed_decision(&harness, &mut browser, &server, ALIAS, UPSTREAM).await;
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = harness.client().get_with_bearer("/v1/models", &key).await;
    let body: Value = serde_json::from_str(&reply.body).unwrap();
    assert!(
        !body["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|model| model["id"] == ALIAS),
        "not offered as an LLM"
    );

    let reply = harness
        .client()
        .post_raw(
            "/v1/chat/completions",
            chat_body(ALIAS).into_bytes(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await;
    assert_eq!(reply.status, 400);
    assert!(reply.body.contains("plane_mismatch"), "{}", reply.body);
}

// ---------------------------------------------------------------------------
// Endpoint surface
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_unsupported_endpoint_message_names_systemone() {
    let harness = Harness::start().await;
    let reply = harness
        .client()
        .post_json("/v1/embeddings", "{}", None)
        .await;
    assert_eq!(reply.status, 404, "{}", reply.body);
    assert!(
        reply.body.contains("/v1/systemone"),
        "the error should say what *is* proxied: {}",
        reply.body
    );
}
