//! HYP-434 — upstream quota adapters and the `GET /providers/{id}/quota` fragment.
//!
//! The upstream is a local `wiremock` server, so these tests never touch the
//! network and never need a real key. What is asserted is behaviour, not shape:
//! the three displayable states (`available` / `unsupported` / `error`), the
//! provider block plus one block per live key, the short-lived cache, and the
//! rule that neither the plaintext key nor the ciphertext ever reaches the HTML.

mod common;

use std::time::Duration;

use common::{Browser, Harness, UPSTREAM_KEY};
use llm_router::admin::provider_quota::{balance, key_usage, session_only, QuotaAdapter};
use serde_json::json;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SECOND_KEY: &str = "sk-upstream-FIXTURE-SECOND-4a1d8e";
const OTHER_UPSTREAM_KEY: &str = "sk-other-upstream-FIXTURE-9c31bb";

const BALANCE_FIXTURE: &str = include_str!("fixtures/deepseek_balance.json");
const KEY_FIXTURE: &str = include_str!("fixtures/openrouter_key.json");

// ---------------------------------------------------------------------------
// adapters: contract shape, from the documented examples
// ---------------------------------------------------------------------------

#[test]
fn balance_adapter_reads_the_documented_payload() {
    let body: serde_json::Value = serde_json::from_str(BALANCE_FIXTURE).unwrap();
    let metrics = balance::Adapter.parse(&body).unwrap();
    let labels: Vec<&str> = metrics.iter().map(|m| m.label.as_str()).collect();
    assert_eq!(
        labels,
        vec![
            "Khả dụng",
            "Số dư còn lại (CNY)",
            "Trong đó được tặng (CNY)",
            "Trong đó đã nạp (CNY)",
        ]
    );
    assert_eq!(metrics[1].value, "110");
    assert!(metrics.iter().all(|m| m.reset_at.is_empty()));
}

#[test]
fn balance_endpoint_ignores_the_version_prefix() {
    assert_eq!(
        balance::Adapter
            .endpoint("https://api.deepseek.com/v1")
            .unwrap(),
        "https://api.deepseek.com/user/balance"
    );
}

#[test]
fn key_usage_adapter_reads_the_documented_payload() {
    let body: serde_json::Value = serde_json::from_str(KEY_FIXTURE).unwrap();
    let metrics = key_usage::Adapter.parse(&body).unwrap();
    assert_eq!(metrics[0].label, "Credit còn lại");
    assert_eq!(metrics[0].value, "74.50");
    assert_eq!(metrics[1].label, "Hạn mức");
    assert_eq!(metrics[1].value, "100");
    assert_eq!(metrics[2].label, "Đã dùng");
    assert_eq!(metrics[2].value, "25.50");
    assert_eq!(metrics[2].reset_at, "monthly");
}

#[test]
fn an_unlimited_key_is_never_rendered_as_zero() {
    let body = json!({"data": {"usage": 3.25, "limit": null, "is_free_tier": true}});
    let metrics = key_usage::Adapter.parse(&body).unwrap();
    assert_eq!(metrics[0].label, "Credit còn lại");
    assert_eq!(metrics[0].value, "không giới hạn");
    assert_eq!(metrics[1].label, "Đã dùng");
    assert_eq!(metrics[2].value, "free tier");
}

#[test]
fn a_session_only_adapter_never_reaches_an_endpoint() {
    assert!(!session_only::Adapter.usable_with_api_key());
    assert!(session_only::Adapter
        .endpoint("https://api.example.test/provider/v1")
        .is_err());
    let reason = session_only::Adapter.unsupported_reason();
    assert!(reason.contains("API key"), "{reason}");
}

// ---------------------------------------------------------------------------
// the fragment
// ---------------------------------------------------------------------------

async fn quota_fragment(browser: &mut Browser, provider_id: i64) -> common::Reply {
    browser
        .get(&format!("/providers/{provider_id}/quota"))
        .await
}

#[tokio::test]
async fn fragment_shows_the_provider_and_every_live_key() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let upstream = MockServer::start().await;
    // One balance per key, so a per-key block is provably read with its own key.
    Mock::given(method("GET"))
        .and(path("/user/balance"))
        .and(header("authorization", format!("Bearer {UPSTREAM_KEY}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "is_available": true,
            "balance_infos": [{"currency": "CNY", "total_balance": "110.00"}]
        })))
        .mount(&upstream)
        .await;
    Mock::given(method("GET"))
        .and(path("/user/balance"))
        .and(header("authorization", format!("Bearer {SECOND_KEY}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "is_available": true,
            "balance_infos": [{"currency": "CNY", "total_balance": "7.25"}]
        })))
        .mount(&upstream)
        .await;

    let provider_id = harness
        .create_provider(
            &mut browser,
            "deepseek",
            &format!("{}/v1", upstream.uri()),
            UPSTREAM_KEY,
        )
        .await;
    let csrf = browser.csrf(&format!("/providers/{provider_id}")).await;
    let added = browser
        .post_form(
            &format!("/providers/{provider_id}/keys"),
            &[
                ("_csrf", &csrf),
                ("label", "second"),
                ("api_key", SECOND_KEY),
            ],
        )
        .await;
    assert!(added.status < 500, "adding a key must not 5xx");

    let reply = quota_fragment(&mut browser, provider_id).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        reply.body.contains(r#"data-quota-scope="provider""#),
        "{}",
        reply.body
    );
    assert_eq!(
        reply.body.matches(r#"data-quota-scope="key""#).count(),
        2,
        "one block per live key: {}",
        reply.body
    );
    assert_eq!(
        reply
            .body
            .matches(r#"data-quota-status="available""#)
            .count(),
        3
    );
    assert!(reply.body.contains("110"), "{}", reply.body);
    assert!(reply.body.contains("7.25"), "{}", reply.body);
    assert!(reply.body.contains(r#"data-quota-adapter="balance""#));

    // The read is read-only: no upstream call other than the balance endpoint.
    let seen: Vec<String> = upstream
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| request.url.path().to_string())
        .collect();
    assert!(seen.iter().all(|p| p == "/user/balance"), "{seen:?}");

    // Nothing secret in the HTML: neither the plaintext key nor any ciphertext.
    assert!(!reply.body.contains(UPSTREAM_KEY));
    assert!(!reply.body.contains(SECOND_KEY));
    assert!(!reply.body.contains("api_key_cipher"));
}

#[tokio::test]
async fn a_key_that_upstream_refuses_is_a_displayable_state_not_a_crash() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/user/balance"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({"error": "no"})))
        .mount(&upstream)
        .await;

    let provider_id = harness
        .create_provider(
            &mut browser,
            "deepseek",
            &format!("{}/v1", upstream.uri()),
            UPSTREAM_KEY,
        )
        .await;

    let reply = quota_fragment(&mut browser, provider_id).await;
    assert_eq!(
        reply.status, 200,
        "a refused read must not 5xx the dashboard"
    );
    assert!(
        reply.body.contains(r#"data-quota-status="error""#),
        "{}",
        reply.body
    );
    assert!(reply.body.contains("401"), "{}", reply.body);
    assert!(!reply.body.contains(UPSTREAM_KEY));
}

#[tokio::test]
async fn an_upstream_5xx_is_a_displayable_state() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/user/balance"))
        .respond_with(ResponseTemplate::new(503).set_body_string("upstream is down"))
        .mount(&upstream)
        .await;

    let provider_id = harness
        .create_provider(
            &mut browser,
            "deepseek",
            &format!("{}/v1", upstream.uri()),
            UPSTREAM_KEY,
        )
        .await;
    let reply = quota_fragment(&mut browser, provider_id).await;
    assert_eq!(reply.status, 200);
    assert!(reply.body.contains("503"), "{}", reply.body);
    // The upstream body is never echoed back.
    assert!(!reply.body.contains("upstream is down"), "{}", reply.body);
}

#[tokio::test]
async fn an_upstream_200_that_is_not_the_contract_is_an_error_not_a_zero() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    // 200 with a body that is not the balance contract: the adapter must refuse
    // it rather than render an invented number.
    let broken = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/user/balance"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"unexpected": true})))
        .mount(&broken)
        .await;
    let broken_id = harness
        .create_provider(
            &mut browser,
            "deepseek",
            &format!("{}/v1", broken.uri()),
            OTHER_UPSTREAM_KEY,
        )
        .await;
    let reply = quota_fragment(&mut browser, broken_id).await;
    assert_eq!(reply.status, 200);
    assert!(
        reply.body.contains(r#"data-quota-status="error""#),
        "{}",
        reply.body
    );
    assert!(!reply.body.contains("unexpected"), "{}", reply.body);
    assert!(
        !reply.body.contains("0.00"),
        "no invented zero: {}",
        reply.body
    );
}

#[tokio::test]
async fn a_slow_upstream_is_cut_off_by_the_quota_timeout() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/user/balance"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(30)))
        .mount(&upstream)
        .await;

    let provider_id = harness
        .create_provider(
            &mut browser,
            "deepseek",
            &format!("{}/v1", upstream.uri()),
            UPSTREAM_KEY,
        )
        .await;

    let reply = quota_fragment(&mut browser, provider_id).await;
    assert_eq!(reply.status, 200, "a timeout must stay inside the fragment");
    assert!(
        reply.body.contains(r#"data-quota-status="error""#),
        "{}",
        reply.body
    );
    assert!(!reply.body.contains(UPSTREAM_KEY));
}

#[tokio::test]
async fn the_second_open_is_served_from_the_short_lived_cache() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/user/balance"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "is_available": true,
            "balance_infos": [{"currency": "CNY", "total_balance": "42.00"}]
        })))
        .mount(&upstream)
        .await;

    let provider_id = harness
        .create_provider(
            &mut browser,
            "deepseek",
            &format!("{}/v1", upstream.uri()),
            UPSTREAM_KEY,
        )
        .await;

    let first = quota_fragment(&mut browser, provider_id).await;
    let second = quota_fragment(&mut browser, provider_id).await;
    assert_eq!(first.status, 200);
    assert_eq!(second.status, 200);
    assert!(second.body.contains("42"), "{}", second.body);
    assert_eq!(
        upstream.received_requests().await.unwrap().len(),
        1,
        "the fragment must not hammer upstream on every open"
    );
}

#[tokio::test]
async fn the_key_usage_adapter_is_reached_through_the_versioned_base_url() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/key"))
        .and(header("authorization", format!("Bearer {UPSTREAM_KEY}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"usage": 25.5, "limit": 100, "limit_remaining": 74.5, "limit_reset": "monthly"}
        })))
        .mount(&upstream)
        .await;

    let provider_id = harness
        .create_provider(
            &mut browser,
            "openrouter",
            &format!("{}/api/v1", upstream.uri()),
            UPSTREAM_KEY,
        )
        .await;

    let reply = quota_fragment(&mut browser, provider_id).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        reply.body.contains(r#"data-quota-adapter="key-usage""#),
        "{}",
        reply.body
    );
    assert!(reply.body.contains("74.50"), "{}", reply.body);
    assert!(reply.body.contains("monthly"), "{}", reply.body);
    assert!(!reply.body.contains(UPSTREAM_KEY));
}

#[tokio::test]
async fn a_session_only_upstream_is_unsupported_and_never_called() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let upstream = MockServer::start().await;
    // Nothing is mounted: if the handler ever called upstream, wiremock answers
    // 404 and the assertion below on "no request" fails.
    let provider_id = harness
        .create_provider(
            &mut browser,
            "commandcode",
            &format!("{}/provider/v1", upstream.uri()),
            UPSTREAM_KEY,
        )
        .await;

    let reply = quota_fragment(&mut browser, provider_id).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        reply.body.contains(r#"data-quota-status="unsupported""#),
        "{}",
        reply.body
    );
    assert!(reply.body.contains("API key"), "{}", reply.body);
    assert!(
        upstream.received_requests().await.unwrap().is_empty(),
        "a session-only upstream must not be probed with the router's key"
    );
    assert!(!reply.body.contains(UPSTREAM_KEY));
}

#[tokio::test]
async fn a_provider_without_an_adapter_says_so_instead_of_rendering_nothing() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let provider_id = harness
        .create_provider(
            &mut browser,
            "custom-upstream",
            "http://127.0.0.1:9/v1",
            UPSTREAM_KEY,
        )
        .await;

    let reply = quota_fragment(&mut browser, provider_id).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        reply.body.contains(r#"data-quota-adapter="none""#),
        "{}",
        reply.body
    );
    assert!(
        reply.body.contains(r#"data-quota-status="unsupported""#),
        "{}",
        reply.body
    );
}

#[tokio::test]
async fn the_quota_route_is_admin_gated() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider(
            &mut browser,
            "custom-upstream",
            "http://127.0.0.1:9/v1",
            UPSTREAM_KEY,
        )
        .await;

    let mut anonymous = harness.client();
    let reply = anonymous
        .get(&format!("/providers/{provider_id}/quota"))
        .await;
    assert!(
        reply.status == 303 || reply.status == 401 || reply.status == 302,
        "anonymous must not read quota, got {}",
        reply.status
    );
}
