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
use llm_router::admin::provider_quota::{
    alpha_billing, balance, go_usage, key_usage, QuotaAdapter,
};
use serde_json::json;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SECOND_KEY: &str = "sk-upstream-FIXTURE-SECOND-4a1d8e";
const OTHER_UPSTREAM_KEY: &str = "sk-other-upstream-FIXTURE-9c31bb";

const BALANCE_FIXTURE: &str = include_str!("fixtures/deepseek_balance.json");
const KEY_FIXTURE: &str = include_str!("fixtures/openrouter_key.json");
const WHOAMI_FIXTURE: &str = include_str!("fixtures/commandcode_whoami.json");
const CREDITS_FIXTURE: &str = include_str!("fixtures/commandcode_credits.json");
const SUBS_FIXTURE: &str = include_str!("fixtures/commandcode_subscriptions.json");
/// Personal plan sample: `whoami` answers `org: null` and the billing windows
/// carry a numeric epoch millisecond `resetAt` (`0` = no reset).
const WHOAMI_PERSONAL_FIXTURE: &str = include_str!("fixtures/commandcode_whoami_personal.json");
const CREDITS_PERSONAL_FIXTURE: &str = include_str!("fixtures/commandcode_credits_personal.json");
const SUBS_PERSONAL_FIXTURE: &str =
    include_str!("fixtures/commandcode_subscriptions_personal.json");
const GO_USAGE_FIXTURE: &str = include_str!("fixtures/opencode_go_usage.json");

/// The Go plan usage endpoint, as documented: sibling of the chat version prefix.
const GO_USAGE_PATH: &str = "/inference/go/v1/usage";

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

/// HYP-468 AC-3: a balance is an absolute amount with no denominator, so no
/// metric of this adapter may carry a bar (a bar would invent a proportion).
#[test]
fn a_balance_has_no_denominator_so_no_metric_gets_a_bar() {
    let body: serde_json::Value = serde_json::from_str(BALANCE_FIXTURE).unwrap();
    let metrics = balance::Adapter.parse(&body).unwrap();
    assert!(!metrics.is_empty());
    assert!(metrics.iter().all(|m| !m.has_percent()), "{metrics:?}");
    assert!(metrics.iter().all(|m| m.bar_percent() == 0));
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

/// HYP-468: in this block only `Đã dùng` has both parts of a ratio
/// (`usage / limit`), so it is the only metric with a bar. `Credit còn lại` and
/// `Hạn mức` are absolute amounts and keep the text-only rendering.
#[test]
fn key_usage_gives_a_bar_only_where_a_denominator_exists() {
    let body: serde_json::Value = serde_json::from_str(KEY_FIXTURE).unwrap();
    let metrics = key_usage::Adapter.parse(&body).unwrap();
    let with_bar: Vec<&str> = metrics
        .iter()
        .filter(|m| m.has_percent())
        .map(|m| m.label.as_str())
        .collect();
    assert_eq!(with_bar, vec!["Đã dùng"]);
    // 25.5 / 100 = 25.5 % → thanh 25 % (làm tròn xuống), chữ vẫn là "25.50".
    assert_eq!(metrics[2].bar_percent(), 25);
    assert_eq!(metrics[2].bar_tone(), "");

    // `effective_budget` is a denominator too: spend_usd / limit_usd = 65 %.
    let budget = json!({"data": {"effective_budget": {
        "limit_usd": 50, "remaining_usd": 17.5, "spend_usd": 32.5
    }}});
    let metrics = key_usage::Adapter.parse(&budget).unwrap();
    assert_eq!(metrics[2].label, "Đã dùng");
    assert_eq!(metrics[2].bar_percent(), 65);

    // No ceiling ⇒ no ratio ⇒ no bar anywhere in the block.
    let unlimited = json!({"data": {"usage": 3.25, "limit": null}});
    let metrics = key_usage::Adapter.parse(&unlimited).unwrap();
    assert!(metrics.iter().all(|m| !m.has_percent()), "{metrics:?}");
}

#[test]
fn alpha_billing_adapter_reads_the_three_step_payload() {
    let bodies: Vec<serde_json::Value> = [WHOAMI_FIXTURE, CREDITS_FIXTURE, SUBS_FIXTURE]
        .iter()
        .map(|fixture| serde_json::from_str(fixture).unwrap())
        .collect();
    let metrics = alpha_billing::Adapter.parse_all(&bodies).unwrap();
    let pairs: Vec<(&str, &str)> = metrics
        .iter()
        .map(|metric| (metric.label.as_str(), metric.value.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("Credit tháng", "12.50"),
            ("Credit đã mua", "5"),
            ("Credit miễn phí", "2"),
            ("Window 5 giờ", "3/10"),
            ("Window tuần", "21.50/70"),
            ("Gói", "individual-pro"),
        ]
    );
    // Reset time comes from upstream, verbatim.
    assert_eq!(metrics[3].reset_at, "2026-12-10T20:00:00.000Z");
    assert_eq!(metrics[5].reset_at, "2027-01-10T00:00:00.000Z");
    // No plan-to-cap table: the cap shown is the one upstream declared.
    assert!(!metrics[3].value.contains("30"), "{}", metrics[3].value);
}

#[test]
fn alpha_billing_personal_accounts_without_an_org_id_keep_the_chain_without_org_scope() {
    // Real personal plans answer `{"org": null}` (HYP-477). Refusing there made
    // the quota dialog show an error even though billing is readable without
    // `orgId` (9Router calls `qs(path, { orgId: null })` = plain path).
    for whoami in [
        serde_json::json!({"user": {}, "org": null}),
        serde_json::json!({"user": {"id": "u"}}),
        serde_json::json!({}),
    ] {
        let second = alpha_billing::Adapter
            .follow_up("https://api.example.test/v1", std::slice::from_ref(&whoami))
            .expect("a second call is always made")
            .expect("a URL");
        assert_eq!(second, "https://api.example.test/alpha/billing/credits");
        let third = alpha_billing::Adapter
            .follow_up(
                "https://api.example.test/v1",
                &[whoami.clone(), serde_json::json!({})],
            )
            .expect("a third call")
            .expect("a URL");
        assert_eq!(
            third,
            "https://api.example.test/alpha/billing/subscriptions"
        );
    }
}

#[test]
fn alpha_billing_still_requires_a_usable_credits_body() {
    let whoami: serde_json::Value = serde_json::from_str(WHOAMI_FIXTURE).unwrap();
    // A 200 body that is not the credits contract is an error, never a fake zero.
    assert!(alpha_billing::Adapter
        .parse_all(&[whoami, serde_json::json!({"unexpected": true})])
        .is_err());
}

#[test]
fn alpha_billing_reads_the_personal_payload_and_its_numeric_reset_times() {
    let bodies: Vec<serde_json::Value> = [
        WHOAMI_PERSONAL_FIXTURE,
        CREDITS_PERSONAL_FIXTURE,
        SUBS_PERSONAL_FIXTURE,
    ]
    .iter()
    .map(|fixture| serde_json::from_str(fixture).unwrap())
    .collect();
    let metrics = alpha_billing::Adapter.parse_all(&bodies).unwrap();
    let pairs: Vec<(&str, &str)> = metrics
        .iter()
        .map(|metric| (metric.label.as_str(), metric.value.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("Credit tháng", "6.39"),
            ("Credit đã mua", "0"),
            ("Credit miễn phí", "0"),
            ("Window 5 giờ", "0/3"),
            ("Window tuần", "2.30/6"),
            ("Gói", "individual-go-v1"),
        ]
    );
    // `resetAt: 0` is "no reset" — never rendered as 1970.
    assert!(metrics[3].reset_at.is_empty(), "{:?}", metrics[3].reset_at);
    // Epoch milliseconds from the real personal body become a readable UTC time.
    assert_eq!(metrics[4].reset_at, "2026-10-22T15:36:17.745Z");
    assert_eq!(metrics[5].reset_at, "2026-10-29T07:18:18.000Z");
}

#[test]
fn alpha_billing_adapter_skips_a_window_upstream_left_empty() {
    let whoami: serde_json::Value = serde_json::from_str(WHOAMI_FIXTURE).unwrap();
    let credits = serde_json::json!({"credits": {}, "windowLimits": {"fiveHour": {"used": 4}}});
    let metrics = alpha_billing::Adapter
        .parse_all(&[whoami, credits, serde_json::json!({})])
        .unwrap();
    assert!(metrics.is_empty(), "{metrics:?}");
}

/// HYP-468: a window is `used/cap` — a real denominator, so it gets a bar. A
/// window whose `cap` is 0 has no usable denominator and must stay text-only.
#[test]
fn alpha_billing_windows_carry_a_bar_and_a_zero_cap_draws_none() {
    let whoami: serde_json::Value = serde_json::from_str(WHOAMI_FIXTURE).unwrap();
    let credits = json!({"credits": {}, "windowLimits": {
        "fiveHour": {"used": 3, "cap": 10},
        "weekly": {"used": 7, "cap": 0}
    }});
    let metrics = alpha_billing::Adapter
        .parse_all(&[whoami, credits, json!({})])
        .unwrap();
    let labels: Vec<&str> = metrics.iter().map(|m| m.label.as_str()).collect();
    assert_eq!(labels, vec!["Window 5 giờ", "Window tuần"]);
    assert!(metrics[0].has_percent());
    assert_eq!(metrics[0].bar_percent(), 30);
    assert!(
        !metrics[1].has_percent(),
        "cap 0 ⇒ không tỉ lệ, không thanh"
    );
}

/// HYP-468: the metrics that carry `used/cap` get a bar; the credit amounts and
/// the plan label (no denominator) stay exactly as before.
#[test]
fn alpha_billing_windows_carry_a_bar_and_credits_do_not() {
    let bodies: Vec<serde_json::Value> = [WHOAMI_FIXTURE, CREDITS_FIXTURE, SUBS_FIXTURE]
        .iter()
        .map(|fixture| serde_json::from_str(fixture).unwrap())
        .collect();
    let metrics = alpha_billing::Adapter.parse_all(&bodies).unwrap();
    let with_bar: Vec<&str> = metrics
        .iter()
        .filter(|m| m.has_percent())
        .map(|m| m.label.as_str())
        .collect();
    assert_eq!(with_bar, vec!["Window 5 giờ", "Window tuần"]);
    assert_eq!(metrics[3].bar_percent(), 30); // 3 / 10
    assert_eq!(metrics[4].bar_percent(), 30); // 21.5 / 70 = 30.71 % → 30
    assert!(metrics.iter().skip(5).all(|m| !m.has_percent()));
}

// ---------------------------------------------------------------------------
// HYP-463 — the Go plan usage adapter (three limit meters)
// ---------------------------------------------------------------------------

#[test]
fn go_usage_adapter_reads_the_documented_payload() {
    let body: serde_json::Value = serde_json::from_str(GO_USAGE_FIXTURE).unwrap();
    let metrics = go_usage::Adapter.parse(&body).unwrap();
    let pairs: Vec<(&str, &str)> = metrics
        .iter()
        .map(|metric| (metric.label.as_str(), metric.value.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("Hạn mức 5 giờ (rolling)", "30%"),
            // A meter already at its limit still shows its number and its state.
            ("Hạn mức tuần (weekly)", "100% · rate-limited"),
            ("Hạn mức tháng (monthly)", "50%"),
        ]
    );
    // `resetsAt` is upstream's ISO 8601, verbatim.
    assert_eq!(metrics[0].reset_at, "2026-11-21T15:00:00.000Z");
    assert_eq!(metrics[1].reset_at, "2026-11-23T00:00:00.000Z");
    assert_eq!(metrics[2].reset_at, "2026-12-01T00:00:00.000Z");
}

#[test]
fn go_usage_endpoint_is_the_usage_plane_not_the_chat_plane() {
    // AC-2: the chat base_url must not be treated as the quota parent path.
    assert_eq!(
        go_usage::Adapter
            .endpoint("https://opencode.ai/inference/go/openai/v1")
            .unwrap(),
        "https://opencode.ai/inference/go/v1/usage"
    );
    // Nor is it {base_url}/usage on any other shape of the same origin.
    assert_eq!(
        go_usage::Adapter
            .endpoint("https://opencode.ai/inference/go/anthropic/v1")
            .unwrap(),
        "https://opencode.ai/inference/go/v1/usage"
    );
    assert!(!go_usage::Adapter
        .endpoint("https://opencode.ai/inference/go/openai/v1")
        .unwrap()
        .ends_with("/openai/v1/usage"));
}

#[test]
fn go_usage_adapter_refuses_to_invent_a_meter() {
    // A 200 body missing one of the three meters is an error, not a fake 0%.
    let two_meters = json!({"usage": {
        "rolling": {"status": "ok", "percent": 10},
        "monthly": {"status": "ok", "percent": 20}
    }});
    assert!(go_usage::Adapter.parse(&two_meters).is_err());
    assert!(go_usage::Adapter
        .parse(&json!({"usage": {"rolling": {"status": "ok", "percent": 10}}}))
        .is_err());
    assert!(go_usage::Adapter.parse(&json!({"data": {}})).is_err());
    // A meter without `percent` has no number to show either.
    let no_percent = json!({"usage": {
        "rolling": {"status": "ok"},
        "weekly": {"status": "ok", "percent": 10},
        "monthly": {"status": "ok", "percent": 20}
    }});
    assert!(go_usage::Adapter.parse(&no_percent).is_err());
}

/// HYP-468: every meter of this adapter publishes `percent`, so every meter gets
/// a bar. A number above 100 is real (the plan is overspent): the **width** is
/// clamped to 100 but the text keeps the real figure — the bar must never hide
/// that the limit was crossed.
#[test]
fn go_usage_meters_carry_a_bar_and_only_the_width_is_clamped() {
    let body: serde_json::Value = serde_json::from_str(GO_USAGE_FIXTURE).unwrap();
    let metrics = go_usage::Adapter.parse(&body).unwrap();
    assert!(metrics.iter().all(|m| m.has_percent()));
    let bars: Vec<u32> = metrics.iter().map(|m| m.bar_percent()).collect();
    assert_eq!(bars, vec![30, 100, 50]);
    assert_eq!(metrics[0].bar_tone(), "");
    assert_eq!(metrics[1].bar_tone(), " bg-danger");
    assert_eq!(metrics[2].bar_tone(), "");

    let overspent = json!({"usage": {
        "rolling": {"status": "ok", "percent": 137},
        "weekly": {"status": "ok", "percent": 80},
        "monthly": {"status": "ok", "percent": 79.4}
    }});
    let metrics = go_usage::Adapter.parse(&overspent).unwrap();
    assert_eq!(metrics[0].value, "137%");
    assert_eq!(metrics[0].bar_percent(), 100, "độ rộng bị kẹp");
    assert_eq!(metrics[0].bar_tone(), " bg-danger");
    assert_eq!(metrics[1].bar_tone(), " bg-warning", "đúng ngưỡng 80 %");
    assert_eq!(metrics[2].bar_tone(), "");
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

/// HYP-446: the 8 s budget covers the whole 3-call chain, not each call.
/// Three 5 s-delayed steps would take ~15 s per-call; a shared budget cuts the
/// chain at ~8 s.
#[tokio::test]
async fn a_slow_chain_is_cut_off_by_the_single_total_quota_timeout() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let upstream = MockServer::start().await;
    let slow = |fixture: &str| fixture_body(fixture).set_delay(Duration::from_secs(5));
    mount_commandcode(
        &upstream,
        slow(WHOAMI_FIXTURE),
        slow(CREDITS_FIXTURE),
        slow(SUBS_FIXTURE),
    )
    .await;

    let provider_id = harness
        .create_provider(
            &mut browser,
            "commandcode",
            &format!("{}/provider/v1", upstream.uri()),
            UPSTREAM_KEY,
        )
        .await;

    let started = std::time::Instant::now();
    let reply = quota_fragment(&mut browser, provider_id).await;
    let elapsed = started.elapsed();
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        reply.body.contains(r#"data-quota-status="error""#),
        "{}",
        reply.body
    );
    // Shared budget: ~8 s + harness overhead. Per-call: 3 × 5 s = 15 s+.
    assert!(
        elapsed < Duration::from_secs(12),
        "budget must be 8 s for the whole chain, took {elapsed:?}"
    );

    // The chain never reached the third step within the shared budget.
    let seen: Vec<String> = upstream
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| request.url.path().to_string())
        .collect();
    assert!(
        !seen.iter().any(|p| p == "/alpha/billing/subscriptions"),
        "{seen:?}"
    );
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

/// A Go-plan row stores the **chat** base_url; the quota endpoint is a sibling of
/// that version prefix, so the mock only answers on the usage path.
async fn mount_go_usage(upstream: &MockServer, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(GO_USAGE_PATH))
        .and(header("authorization", format!("Bearer {UPSTREAM_KEY}")))
        .respond_with(response)
        .mount(upstream)
        .await;
}

#[tokio::test]
async fn the_go_usage_fragment_shows_the_three_limit_meters() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let upstream = MockServer::start().await;
    mount_go_usage(&upstream, fixture_body(GO_USAGE_FIXTURE)).await;

    let provider_id = harness
        .create_provider(
            &mut browser,
            "opencode-go",
            &format!("{}/inference/go/openai/v1", upstream.uri()),
            UPSTREAM_KEY,
        )
        .await;

    let reply = quota_fragment(&mut browser, provider_id).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        reply.body.contains(r#"data-quota-adapter="go-usage""#),
        "{}",
        reply.body
    );
    assert!(
        reply.body.contains(r#"data-quota-status="available""#),
        "{}",
        reply.body
    );
    // Three meters, three rows.
    assert_eq!(
        reply.body.matches("data-quota-metric=").count(),
        3,
        "{}",
        reply.body
    );
    for (percent, reset) in [
        ("30%", "2026-11-21T15:00:00.000Z"),
        ("100%", "2026-11-23T00:00:00.000Z"),
        ("50%", "2026-12-01T00:00:00.000Z"),
    ] {
        assert!(reply.body.contains(percent), "{percent}: {}", reply.body);
        assert!(reply.body.contains(reset), "{reset}: {}", reply.body);
    }
    // A used-up meter is still shown, with its state next to the number.
    assert!(reply.body.contains("rate-limited"), "{}", reply.body);
    assert!(!reply.body.contains(UPSTREAM_KEY), "{}", reply.body);

    // The call went to the usage plane, authenticated with the pool key.
    let seen: Vec<String> = upstream
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| request.url.path().to_string())
        .collect();
    assert_eq!(seen, vec![GO_USAGE_PATH.to_string()]);
}

#[tokio::test]
async fn a_key_the_go_plan_does_not_cover_is_unsupported_not_an_error() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let upstream = MockServer::start().await;
    mount_go_usage(
        &upstream,
        ResponseTemplate::new(403).set_body_json(json!({
            "type": "error",
            "error": {
                "type": "EntitlementError",
                "message": "OpenCode Go subscription required."
            }
        })),
    )
    .await;

    let provider_id = harness
        .create_provider(
            &mut browser,
            "opencode-go",
            &format!("{}/inference/go/openai/v1", upstream.uri()),
            UPSTREAM_KEY,
        )
        .await;

    let reply = quota_fragment(&mut browser, provider_id).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    // A key outside the plan is a normal state, not a transport failure.
    assert!(
        reply.body.contains(r#"data-quota-status="unsupported""#),
        "{}",
        reply.body
    );
    assert!(
        reply.body.contains("Gói Go không bao gồm key này"),
        "{}",
        reply.body
    );
    // Neither the key nor the upstream error body reaches the fragment.
    assert!(!reply.body.contains(UPSTREAM_KEY), "{}", reply.body);
    assert!(
        !reply.body.contains("OpenCode Go subscription required"),
        "upstream body must not be echoed: {}",
        reply.body
    );
}

#[tokio::test]
async fn a_bad_key_on_the_go_usage_endpoint_is_a_displayable_error() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let upstream = MockServer::start().await;
    mount_go_usage(
        &upstream,
        ResponseTemplate::new(401).set_body_json(json!({
            "type": "error",
            "error": {"type": "AuthError", "message": "Unauthorized"}
        })),
    )
    .await;

    let provider_id = harness
        .create_provider(
            &mut browser,
            "opencode-go",
            &format!("{}/inference/go/openai/v1", upstream.uri()),
            UPSTREAM_KEY,
        )
        .await;

    let reply = quota_fragment(&mut browser, provider_id).await;
    assert_eq!(
        reply.status, 200,
        "a refused read is never a 5xx: {}",
        reply.body
    );
    assert!(
        reply.body.contains(r#"data-quota-status="error""#),
        "{}",
        reply.body
    );
    assert!(reply.body.contains("401"), "{}", reply.body);
    assert!(!reply.body.contains(UPSTREAM_KEY), "{}", reply.body);
}

#[tokio::test]
async fn a_go_body_without_all_three_meters_is_an_error_not_a_zero() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let upstream = MockServer::start().await;
    mount_go_usage(
        &upstream,
        ResponseTemplate::new(200).set_body_json(json!({"usage": {
            "rolling": {"status": "ok", "percent": 10},
            "monthly": {"status": "ok", "percent": 20}
        }})),
    )
    .await;

    let provider_id = harness
        .create_provider(
            &mut browser,
            "opencode-go",
            &format!("{}/inference/go/openai/v1", upstream.uri()),
            UPSTREAM_KEY,
        )
        .await;

    let reply = quota_fragment(&mut browser, provider_id).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        reply.body.contains(r#"data-quota-status="error""#),
        "{}",
        reply.body
    );
    assert!(
        !reply.body.contains("10%"),
        "no partial meter set is rendered: {}",
        reply.body
    );
}

/// The three calls of the chain, in order, each carrying its own stub.
async fn mount_commandcode(
    upstream: &MockServer,
    whoami: ResponseTemplate,
    credits: ResponseTemplate,
    subs: ResponseTemplate,
) {
    Mock::given(method("GET"))
        .and(path("/alpha/whoami"))
        .and(query_param("limits", "1"))
        .respond_with(whoami)
        .mount(upstream)
        .await;
    Mock::given(method("GET"))
        .and(path("/alpha/billing/credits"))
        .and(query_param("orgId", "org_fixture_0001"))
        .respond_with(credits)
        .mount(upstream)
        .await;
    Mock::given(method("GET"))
        .and(path("/alpha/billing/subscriptions"))
        .and(query_param("orgId", "org_fixture_0001"))
        .respond_with(subs)
        .mount(upstream)
        .await;
}

fn fixture_body(fixture: &str) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .set_body_json(serde_json::from_str::<serde_json::Value>(fixture).unwrap())
}

#[tokio::test]
async fn the_alpha_billing_chain_reports_real_numbers_for_every_key() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let upstream = MockServer::start().await;
    mount_commandcode(
        &upstream,
        fixture_body(WHOAMI_FIXTURE),
        fixture_body(CREDITS_FIXTURE),
        fixture_body(SUBS_FIXTURE),
    )
    .await;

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
        reply.body.contains(r#"data-quota-adapter="alpha-billing""#),
        "{}",
        reply.body
    );
    assert!(
        reply.body.contains(r#"data-quota-status="available""#),
        "{}",
        reply.body
    );
    assert!(reply.body.contains("12.50"), "{}", reply.body);
    assert!(reply.body.contains("3/10"), "{}", reply.body);
    assert!(reply.body.contains("21.50/70"), "{}", reply.body);
    assert!(reply.body.contains("individual-pro"), "{}", reply.body);
    assert!(!reply.body.contains(UPSTREAM_KEY), "{}", reply.body);

    // The three calls happened in order, all authenticated with the pool key.
    let requests = upstream.received_requests().await.unwrap();
    let seen: Vec<String> = requests
        .iter()
        .map(|request| request.url.path().to_string())
        .collect();
    assert_eq!(
        seen,
        vec![
            "/alpha/whoami",
            "/alpha/billing/credits",
            "/alpha/billing/subscriptions"
        ],
        "{seen:?}"
    );
    // HYP-477 / HYP-498: the quota calls carry the same CLI identity header set
    // as 9Router v0.6.3 (official CLI 1.96.1), and one shared UUID session id
    // for the whole chain.
    let session_ids: std::collections::HashSet<&str> = requests
        .iter()
        .map(|request| {
            let headers = &request.headers;
            assert_eq!(
                headers.get("authorization").and_then(|v| v.to_str().ok()),
                Some(format!("Bearer {UPSTREAM_KEY}").as_str())
            );
            assert_eq!(
                headers.get("user-agent").and_then(|v| v.to_str().ok()),
                Some("cli")
            );
            assert_eq!(
                headers
                    .get("x-command-code-version")
                    .and_then(|v| v.to_str().ok()),
                Some("1.96.1")
            );
            assert_eq!(
                headers
                    .get("x-cli-environment")
                    .and_then(|v| v.to_str().ok()),
                Some("production")
            );
            assert_eq!(
                headers.get("x-cli-surface").and_then(|v| v.to_str().ok()),
                Some("cli")
            );
            assert_eq!(
                headers
                    .get("x-taste-learning")
                    .and_then(|v| v.to_str().ok()),
                Some("false")
            );
            assert!(headers.get("x-project-slug").is_some());
            let session = headers
                .get("x-session-id")
                .and_then(|v| v.to_str().ok())
                .expect("x-session-id");
            assert!(
                uuid::Uuid::parse_str(session).is_ok(),
                "valid UUID session id: {session}"
            );
            session
        })
        .collect();
    assert_eq!(session_ids.len(), 1, "one session id for the whole chain");
}

#[tokio::test]
async fn a_refusal_at_any_step_of_the_chain_is_a_displayable_error() {
    for refused in [
        "/alpha/whoami",
        "/alpha/billing/credits",
        "/alpha/billing/subscriptions",
    ] {
        let harness = Harness::start().await;
        let mut browser = harness.admin().await;
        let upstream = MockServer::start().await;
        // The refused step answers 401; every step has a stub so the assertion is
        // about the refusal, not about a missing mock.
        let refused_body = || ResponseTemplate::new(401).set_body_json(json!({"error": "no"}));
        mount_commandcode(
            &upstream,
            if refused == "/alpha/whoami" {
                refused_body()
            } else {
                fixture_body(WHOAMI_FIXTURE)
            },
            if refused == "/alpha/billing/credits" {
                refused_body()
            } else {
                fixture_body(CREDITS_FIXTURE)
            },
            if refused == "/alpha/billing/subscriptions" {
                refused_body()
            } else {
                fixture_body(SUBS_FIXTURE)
            },
        )
        .await;

        let provider_id = harness
            .create_provider(
                &mut browser,
                "commandcode",
                &format!("{}/provider/v1", upstream.uri()),
                UPSTREAM_KEY,
            )
            .await;
        let reply = quota_fragment(&mut browser, provider_id).await;
        assert_eq!(reply.status, 200, "{refused}: {}", reply.body);
        assert!(
            reply.body.contains(r#"data-quota-status="error""#),
            "{refused}: {}",
            reply.body
        );
        assert!(reply.body.contains("401"), "{refused}: {}", reply.body);
        assert!(!reply.body.contains(UPSTREAM_KEY), "{refused}");
        // A refused chain stops there: later steps are never called.
        let seen: Vec<String> = upstream
            .received_requests()
            .await
            .unwrap()
            .iter()
            .map(|request| request.url.path().to_string())
            .collect();
        assert_eq!(seen.last().map(String::as_str), Some(refused), "{seen:?}");
    }
}

#[tokio::test]
async fn a_personal_account_without_an_org_id_reads_quota_without_org_scope() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let upstream = MockServer::start().await;
    // `org: null` is the real personal-plan answer. Billing is still readable by
    // omitting `orgId`; the old adapter stopped after call 1 with an error.
    Mock::given(method("GET"))
        .and(path("/alpha/whoami"))
        .respond_with(fixture_body(WHOAMI_PERSONAL_FIXTURE))
        .mount(&upstream)
        .await;
    Mock::given(method("GET"))
        .and(path("/alpha/billing/credits"))
        .respond_with(fixture_body(CREDITS_PERSONAL_FIXTURE))
        .mount(&upstream)
        .await;
    Mock::given(method("GET"))
        .and(path("/alpha/billing/subscriptions"))
        .respond_with(fixture_body(SUBS_PERSONAL_FIXTURE))
        .mount(&upstream)
        .await;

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
        reply.body.contains(r#"data-quota-status="available""#),
        "{}",
        reply.body
    );
    assert!(reply.body.contains("6.39"), "{}", reply.body);
    assert!(reply.body.contains("0/3"), "{}", reply.body);
    assert!(reply.body.contains("2.30/6"), "{}", reply.body);
    assert!(
        reply.body.contains("2026-10-22T15:36:17.745Z"),
        "{}",
        reply.body
    );
    assert!(reply.body.contains("individual-go-v1"), "{}", reply.body);
    assert!(!reply.body.contains(UPSTREAM_KEY), "{}", reply.body);

    let requests = upstream.received_requests().await.unwrap();
    let seen: Vec<String> = requests
        .iter()
        .map(|request| request.url.path().to_string())
        .collect();
    assert_eq!(
        seen,
        vec![
            "/alpha/whoami",
            "/alpha/billing/credits",
            "/alpha/billing/subscriptions"
        ],
        "{seen:?}"
    );
    for request in &requests[1..] {
        assert!(
            !request.url.query_pairs().any(|(key, _)| key == "orgId"),
            "no orgId is fabricated for a personal account: {}",
            request.url
        );
    }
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

/// HYP-458 AC-1: the fragment names the provider, not where it points — the
/// address lives in the configuration dialog only.
#[tokio::test]
async fn the_quota_fragment_no_longer_prints_the_base_url() {
    const ADDRESS: &str = "https://quota-quiet.example/v1";
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider(&mut browser, "quota-quiet", ADDRESS, UPSTREAM_KEY)
        .await;

    let reply = quota_fragment(&mut browser, provider_id).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        reply.body.contains("quota-quiet"),
        "the header still names the provider: {}",
        reply.body
    );
    assert!(
        !reply.body.contains(ADDRESS),
        "but not its base URL: {}",
        reply.body
    );
}
