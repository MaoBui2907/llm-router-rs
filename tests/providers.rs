//! `/providers` contract: encryption at rest, key masking, archive guard and the
//! connectivity probe (`docs/spec.md §6.1`, `docs/schema.md §3`, T2 AC-3…AC-7).
//!
//! Upstreams are `wiremock` servers or a closed local port — never a real
//! provider, never a real key.

mod common;

use common::*;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn creating_a_provider_seals_the_key_and_the_page_only_shows_last4() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let csrf = browser.csrf("/providers/new").await;

    let reply = browser
        .post_form(
            "/providers",
            &[
                ("name", "deepseek"),
                ("display_name", "DeepSeek"),
                ("base_url", "https://api.deepseek.com/v1/"),
                ("api_key", UPSTREAM_KEY),
                ("extra_headers", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);

    let row = provider_row(&harness.state, "deepseek").await;
    // T8: the credential now lives in the pool; the provider row stays blank (B2).
    assert_eq!(row.api_key_cipher, "", "no ciphertext on the provider row");
    assert_eq!(row.api_key_last4, "");
    assert_eq!(row.api_key_fingerprint, "");

    let key = key_snapshot(&harness.state, "deepseek").await;
    let cipher = &key.api_key_cipher;
    // AC-3: ciphertext is a v1 envelope and holds no plaintext.
    assert!(
        cipher.starts_with("v1:"),
        "cipher must be versioned: {cipher}"
    );
    assert!(
        !cipher.contains(UPSTREAM_KEY),
        "ciphertext must not contain the plaintext"
    );
    assert!(
        !cipher.contains("FIXTURE"),
        "no fragment of the key may leak into the ciphertext"
    );
    assert_eq!(key.api_key_last4.as_str(), "7d3e");
    assert_eq!(
        key.api_key_fingerprint.as_str(),
        llm_router::crypto::blake3_hex(UPSTREAM_KEY).as_str(),
        "fingerprint is blake3(plaintext)"
    );
    // A key created after 0003 is bound to its own uid, not the provider's.
    assert_eq!(key.aad_kind, "provider_key_uid");
    assert_eq!(key.label, "default");
    assert_eq!(key.priority, 0);
    assert_eq!(key.enabled, 1);
    // Trailing slash is normalised away.
    let base_url: String = sqlx::query_scalar("SELECT base_url FROM provider WHERE id = ?1")
        .bind(row.id)
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(base_url, "https://api.deepseek.com/v1");

    // T8: the list page shows the pool *size*, the detail page the last four
    // characters of each key — never the plaintext, never the ciphertext.
    let page = browser.get("/providers").await;
    assert_eq!(page.status, 200);
    assert!(page.body.contains("1 key"), "the pool size is shown");
    assert!(
        !page.body.contains("7d3e"),
        "the list shows no key fragment"
    );
    assert!(!page.body.contains(UPSTREAM_KEY), "plaintext key in HTML!");
    assert!(!page.body.contains("FIXTURE"), "key fragment in HTML!");
    assert!(
        !page.body.contains("v1:"),
        "ciphertext must not be rendered"
    );

    let detail = browser.get(&format!("/providers/{}", row.id)).await;
    assert_eq!(detail.status, 200);
    assert!(
        detail.body.contains("7d3e"),
        "last4 is shown on the detail page"
    );
    assert!(
        detail.body.contains("••••7d3e"),
        "the key is masked, not printed: {}",
        detail.body
    );
    assert!(
        !detail.body.contains(UPSTREAM_KEY),
        "plaintext key in HTML!"
    );
    assert!(!detail.body.contains("FIXTURE"), "key fragment in HTML!");
    assert!(!detail.body.contains("v1:"), "ciphertext in HTML");
    assert!(
        !detail.body.contains(&key.api_key_fingerprint),
        "the fingerprint must never be rendered"
    );
}

#[tokio::test]
async fn an_empty_key_field_keeps_the_ciphertext_and_a_new_key_replaces_everything() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    create_provider_form(
        &mut browser,
        &harness,
        "deepseek",
        "https://api.deepseek.com/v1",
        UPSTREAM_KEY,
    )
    .await;

    let before = provider_row(&harness.state, "deepseek").await;
    let csrf = browser.csrf(&format!("/providers/{}", before.id)).await;

    // AC-4, first half: whitespace-only key field ⇒ keep the stored value.
    let reply = browser
        .post_form(
            &format!("/providers/{}", before.id),
            &[
                ("name", "deepseek"),
                ("display_name", "DeepSeek (renamed)"),
                ("base_url", "https://api.deepseek.com/v1"),
                ("api_key", "   "),
                ("extra_headers", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);

    let after = key_snapshot(&harness.state, "deepseek").await;
    let before_key = key_snapshot(&harness.state, "deepseek").await;
    assert_eq!(
        after.api_key_cipher, before_key.api_key_cipher,
        "empty key field must not re-encrypt"
    );
    assert_eq!(after.api_key_last4, before_key.api_key_last4);
    assert_eq!(after.api_key_fingerprint, before_key.api_key_fingerprint);
    assert_eq!(
        key_count(&harness.state, "deepseek").await,
        1,
        "an untouched form must not add a second pool row"
    );
    let display: String = sqlx::query_scalar("SELECT display_name FROM provider WHERE id = ?1")
        .bind(before.id)
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(display, "DeepSeek (renamed)", "other fields still update");

    // AC-4, second half: a new key changes ciphertext, last4 and fingerprint.
    let csrf = browser.csrf(&format!("/providers/{}", before.id)).await;
    let reply = browser
        .post_form(
            &format!("/providers/{}", before.id),
            &[
                ("name", "deepseek"),
                ("display_name", "DeepSeek (renamed)"),
                ("base_url", "https://api.deepseek.com/v1"),
                ("api_key", UPSTREAM_KEY_2),
                ("extra_headers", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);

    let replaced = key_snapshot(&harness.state, "deepseek").await;
    let provider = provider_row(&harness.state, "deepseek").await;
    assert_ne!(replaced.api_key_cipher, after.api_key_cipher);
    assert_ne!(replaced.api_key_last4, after.api_key_last4);
    assert_eq!(replaced.api_key_last4.as_str(), "1d8e");
    assert_ne!(replaced.api_key_fingerprint, after.api_key_fingerprint);
    assert_eq!(
        replaced.api_key_fingerprint.as_str(),
        llm_router::crypto::blake3_hex(UPSTREAM_KEY_2).as_str(),
        "fingerprint follows the new key"
    );
    // "Replace" is not additive: the old row is archived, kept for usage history.
    assert_eq!(
        key_count(&harness.state, "deepseek").await,
        2,
        "the superseded key is archived, not deleted"
    );

    // The sealed value really decrypts to the new key under its own uid AAD.
    let cipher = &replaced.api_key_cipher;
    let tag = llm_router::crypto::aad(&replaced.uid, "api_key");
    let opened = llm_router::crypto::open(&harness.state.master_key, &tag, cipher)
        .expect("opens with the provider-key uid as AAD");
    assert_eq!(String::from_utf8(opened).unwrap(), UPSTREAM_KEY_2);

    // AAD is bound to the row: the same ciphertext under another uid fails —
    // including the provider uid, which is what a legacy row would use.
    let wrong = llm_router::crypto::aad("00000000-0000-7000-8000-000000000000", "api_key");
    assert!(llm_router::crypto::open(&harness.state.master_key, &wrong, cipher).is_err());
    let provider_tag = llm_router::crypto::aad(&provider.uid, "api_key");
    assert!(llm_router::crypto::open(&harness.state.master_key, &provider_tag, cipher).is_err());
}

/// T2 AC-5: archive is blocked while live aliases point at the provider.
#[tokio::test]
async fn archiving_a_provider_with_live_aliases_is_a_400_with_a_message() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let provider_id = {
        let csrf = browser.csrf("/providers/new").await;
        let reply = browser
            .post_form(
                "/providers",
                &[
                    ("name", "deepseek"),
                    ("display_name", "DeepSeek"),
                    ("base_url", "https://api.deepseek.com/v1"),
                    ("api_key", UPSTREAM_KEY),
                    ("_csrf", &csrf),
                ],
            )
            .await;
        assert_eq!(reply.status, 303);
        provider_row(&harness.state, "deepseek").await.id
    };

    let csrf = browser.csrf("/models/new").await;
    let created = browser
        .post_form(
            "/models",
            &[
                ("alias", "ds-flash"),
                ("plane", "llm"),
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "deepseek-chat"),
                ("price_in", "200000"),
                ("price_cached_in", ""),
                ("price_out", "800000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(created.status, 302, "{}", created.body);

    let csrf = browser.csrf("/providers").await;
    let blocked = browser
        .post_form(
            &format!("/providers/{provider_id}/archive"),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(blocked.status, 200, "AC-5: must refuse in place, not 500");
    assert!(
        blocked.body.contains("alias đang hoạt động"),
        "the message must explain why: {}",
        blocked.body
    );
    assert_eq!(
        provider_row(&harness.state, "deepseek").await.archived_at,
        None,
        "nothing was archived"
    );

    // Archive the alias first, then the provider goes through.
    let alias_id: i64 = sqlx::query_scalar("SELECT id FROM model_alias WHERE alias = 'ds-flash'")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    let csrf = browser.csrf("/models").await;
    let archived_alias = browser
        .post_form(&format!("/models/{alias_id}/archive"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(archived_alias.status, 302, "{}", archived_alias.body);

    let csrf = browser.csrf("/providers").await;
    let ok = browser
        .post_form(
            &format!("/providers/{provider_id}/archive"),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(ok.status, 200, "now it must succeed: {}", ok.body);
    assert!(
        ok.body.contains("Đã archive provider"),
        "the grid answer carries the flash: {}",
        ok.body
    );
    assert!(
        provider_row(&harness.state, "deepseek")
            .await
            .archived_at
            .is_some(),
        "provider is archived, not deleted"
    );

    // The archived provider's *row* disappears from the live list, and the row
    // survives. The card cannot disappear any more (HYP-405): the grid is fixed by
    // preset, so an archived `deepseek` means the card is back to "chưa cấu hình".
    let page = browser.get("/providers").await;
    assert!(
        page.body.contains(">chưa cấu hình<"),
        "the archived preset card goes back to the unconfigured state: {}",
        page.body
    );
    assert!(
        !page
            .body
            .contains(&format!("/providers/{provider_id}/toggle")),
        "the archived row is no longer behind the switch: {}",
        page.body
    );
    assert!(
        page.body
            .contains("action=\"/providers/preset/deepseek/enable\""),
        "the card is back to no row at all, so it provisions again on demand: {}",
        page.body
    );
    let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM provider")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(total, 1, "archive must not hard-delete");
}

/// HYP-412 D1 — the `base_url` of a **decision** preset must be the URL the router
/// actually calls.
///
/// The blocking defect this guards: `verathos` shipped as `https://api.verathos.ai`
/// (no `/v1`), while every consumer concatenates straight onto `base_url`. Nothing
/// asserted the *derived* URL, so the suite stayed green while a healthy upstream
/// rendered `unreachable` on its card and the model panel 404'd. Measured live:
/// `/v1/models` → 200, `/models` → 404.
///
/// So this test mounts the **real** path (`/v1/models`) on a mock and drives the two
/// user-visible consumers — the connectivity probe and the model-suggestion panel —
/// against the preset's own `base_url`. Mounting only `/v1/models` means a wrong
/// prefix cannot pass: the mock would answer 404 and the badges would say so.
#[tokio::test]
async fn a_decision_preset_probes_and_lists_models_on_its_versioned_path() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(r#"{"object":"list","data":[{"id":"d3-mini"},{"id":"kev-4b"}]}"#),
        )
        .mount(&server)
        .await;

    // The preset's own base_url, with only the host swapped for the mock: the path
    // part is exactly what the shipped preset carries.
    let preset = llm_router::admin::providers::preset_by_slug("verathos");
    let preset_path = preset
        .base_url
        .trim_start_matches("https://api.verathos.ai");
    assert!(
        preset_path.starts_with("/v1"),
        "the decision preset must carry its version prefix, got {:?}",
        preset.base_url
    );
    let base_url = format!("{}{preset_path}", server.uri());

    let csrf = browser.csrf("/providers/new").await;
    let reply = browser
        .post_form(
            "/providers",
            &[
                ("name", "verathos"),
                ("display_name", "Verathos Decide"),
                ("base_url", &base_url),
                ("capabilities_posted", "1"),
                ("supports_llm", "0"),
                ("supports_decision", "1"),
                ("extra_headers", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let id = provider_row(&harness.state, "verathos").await.id;

    // Consumer 1 — the "Test kết nối" probe on the card.
    let csrf = browser.csrf("/providers").await;
    let reply = browser
        .post_form(&format!("/providers/{id}/test"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(
        reply.header("x-provider-test-result"),
        Some("ok"),
        "the probe must reach {base_url}/models: {}",
        reply.body
    );

    // Consumer 2 — the model-suggestion panel, i.e. the scope-§2 requirement that
    // the hints come from a real `GET /v1/models`.
    let reply = browser.get(&format!("/providers/{id}/models")).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(
        reply.header("x-provider-models-result"),
        Some("ok"),
        "the model panel must reach {base_url}/models: {}",
        reply.body
    );
    assert!(reply.body.contains("d3-mini"), "{}", reply.body);
    assert!(reply.body.contains("kev-4b"), "{}", reply.body);

    // Both consumers, one request path: the mock saw only `/v1/models`, never a bare
    // `/models`, so a missing prefix could not have been served by luck.
    let seen: Vec<String> = server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .map(|r| r.url.path().to_string())
        .collect();
    assert!(!seen.is_empty(), "the preset's URL was actually called");
    assert!(
        seen.iter().all(|p| p == "/v1/models"),
        "every call went to the versioned path, saw {seen:?}"
    );
}

/// T2 AC-6: the probe returns `ok|unauthorized|unreachable`, and never the key.
#[tokio::test]
async fn connectivity_probe_reports_ok_unauthorized_and_unreachable() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    // --- ok -------------------------------------------------------------
    let ok_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"object":"list","data":[]}"#))
        .mount(&ok_server)
        .await;
    let ok_id = create_provider_form(
        &mut browser,
        &harness,
        "up-ok",
        &format!("{}/v1", ok_server.uri()),
        UPSTREAM_KEY,
    )
    .await;

    let csrf = browser.csrf("/providers").await;
    let reply = browser
        .post_form(&format!("/providers/{ok_id}/test"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(reply.header("x-provider-test-result"), Some("ok"));
    assert!(reply.body.contains("kết nối OK"), "{}", reply.body);
    assert!(
        !reply.body.contains(UPSTREAM_KEY),
        "probe must not echo the key"
    );

    // T2.14: a keyed probe is **two** `/models` requests — anonymous first (to
    // learn whether the endpoint is public), then authenticated.
    let requests = ok_server.received_requests().await.unwrap_or_default();
    assert_eq!(requests.len(), 2, "two probe requests, got {requests:?}");
    assert!(
        requests[0].headers.get("authorization").is_none(),
        "the first probe request must be anonymous"
    );
    assert_eq!(
        requests[1]
            .headers
            .get("authorization")
            .and_then(|v| v.to_str().ok()),
        Some(format!("Bearer {UPSTREAM_KEY}").as_str()),
        "the stored ciphertext must decrypt to the upstream key"
    );
    // ... and the sealed static header was applied to both requests.
    for request in &requests {
        assert_eq!(
            request.headers.get("x-title").and_then(|v| v.to_str().ok()),
            Some("llm-router")
        );
    }

    // --- unauthorized ---------------------------------------------------
    let denied_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&denied_server)
        .await;
    let denied_id = create_provider_form(
        &mut browser,
        &harness,
        "up-denied",
        &format!("{}/v1", denied_server.uri()),
        UPSTREAM_KEY_2,
    )
    .await;
    let csrf = browser.csrf("/providers").await;
    let reply = browser
        .post_form(&format!("/providers/{denied_id}/test"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("x-provider-test-result"), Some("unauthorized"));
    assert!(!reply.body.contains(UPSTREAM_KEY_2));

    // 5xx is "unreachable", not "unauthorized".
    let broken_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&broken_server)
        .await;
    let broken_id = create_provider_form(
        &mut browser,
        &harness,
        "up-broken",
        &format!("{}/v1", broken_server.uri()),
        UPSTREAM_KEY,
    )
    .await;
    let csrf = browser.csrf("/providers").await;
    let reply = browser
        .post_form(&format!("/providers/{broken_id}/test"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(reply.header("x-provider-test-result"), Some("unreachable"));

    // --- unreachable (nothing listening) --------------------------------
    let closed_port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let closed_id = create_provider_form(
        &mut browser,
        &harness,
        "up-closed",
        &format!("http://127.0.0.1:{closed_port}/v1"),
        "",
    )
    .await;
    let csrf = browser.csrf("/providers").await;
    let reply = browser
        .post_form(&format!("/providers/{closed_id}/test"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("x-provider-test-result"), Some("unreachable"));
    assert!(
        !reply.body.contains("127.0.0.1"),
        "no internal detail leak: {}",
        reply.body
    );
}

/// A keyless provider (Ollama) is legal: empty ciphertext, and the probe sends
/// **no** `Authorization` header.
#[tokio::test]
async fn a_keyless_provider_is_allowed_and_probes_without_authorization() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;

    let id = create_provider_form(
        &mut browser,
        &harness,
        "ollama",
        &format!("{}/v1", server.uri()),
        "",
    )
    .await;

    let row = provider_row(&harness.state, "ollama").await;
    assert_eq!(row.auth_kind, "none", "no key means auth_kind='none'");
    assert_eq!(row.api_key_cipher, "");
    assert_eq!(row.api_key_last4, "");
    assert_eq!(row.api_key_fingerprint, "");

    let csrf = browser.csrf("/providers").await;
    let reply = browser
        .post_form(&format!("/providers/{id}/test"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(reply.header("x-provider-test-result"), Some("ok"));

    let requests = server.received_requests().await.unwrap_or_default();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0].headers.get("authorization").is_none(),
        "a keyless upstream must not receive an Authorization header"
    );
}

/// T2 AC-7: no page ever renders the plaintext upstream key or the master key.
#[tokio::test]
async fn no_page_contains_a_plaintext_key_or_the_master_key_name() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;

    let provider_id = create_provider_form(
        &mut browser,
        &harness,
        "deepseek",
        &format!("{}/v1", server.uri()),
        UPSTREAM_KEY,
    )
    .await;

    let csrf = browser.csrf("/models/new").await;
    let created = browser
        .post_form(
            "/models",
            &[
                ("alias", "ds-flash"),
                ("plane", "llm"),
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "deepseek-chat"),
                ("price_in", "200000"),
                ("price_cached_in", "100000"),
                ("price_out", "800000"),
                ("context_window", "65536"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(created.status, 302, "{}", created.body);
    let alias_id: i64 = sqlx::query_scalar("SELECT id FROM model_alias WHERE alias = 'ds-flash'")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();

    // A keyless provider too, so the empty-ciphertext path is covered.
    create_provider_form(
        &mut browser,
        &harness,
        "ollama",
        &format!("{}/v1", server.uri()),
        "",
    )
    .await;

    // A rejected submission renders the form again with an error message.
    let csrf = browser.csrf("/providers/new").await;
    let rejected = browser
        .post_form(
            "/providers",
            &[
                ("name", "Bad Name"),
                ("display_name", "Bad"),
                ("base_url", "https://example.test/v1"),
                ("api_key", UPSTREAM_KEY),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(rejected.status, 400);

    let pages = [
        "/".to_string(),
        "/providers".to_string(),
        "/providers/new".to_string(),
        format!("/providers/{provider_id}"),
        "/models".to_string(),
        "/models/new".to_string(),
        format!("/models/{alias_id}"),
        "/providers/9999".to_string(),
    ];

    let mut bodies = vec![rejected.body.clone()];
    for page in &pages {
        let reply = browser.get(page).await;
        assert!(
            reply.status == 200 || reply.status == 404,
            "{page} → {}",
            reply.status
        );
        bodies.push(reply.body);
    }

    for body in &bodies {
        assert!(
            !body.contains(UPSTREAM_KEY),
            "plaintext upstream key in HTML"
        );
        assert!(
            !body.contains(UPSTREAM_KEY_2),
            "plaintext upstream key in HTML"
        );
        assert!(!body.contains("FIXTURE"), "key fragment in HTML");
        assert!(
            !body.contains("ROUTER_MASTER_KEY"),
            "env name leaked into HTML"
        );
        assert!(
            !body.contains(MASTER_KEY),
            "the master key value must never be rendered"
        );
        assert!(!body.contains("$argon2id$"), "no password hash in HTML");
    }

    // AC-3 restated at the storage layer: the pool holds ciphertext and the
    // provider row holds nothing at all (B2).
    let dump: Vec<(String, String, String)> =
        sqlx::query_as("SELECT api_key_cipher, api_key_last4, api_key_fingerprint FROM provider")
            .fetch_all(&harness.state.pool)
            .await
            .unwrap();
    let dump = format!("{dump:?}");
    assert!(
        !dump.contains(UPSTREAM_KEY),
        "plaintext key in the database"
    );
    assert!(!dump.contains(MASTER_KEY), "master key in the database");
    assert_eq!(
        dump, r#"[("", "", ""), ("", "", "")]"#,
        "after 0003 the provider key columns are permanently blank (B2)"
    );

    // The static headers keep their own `v1:` envelopes on the provider row —
    // that column is not part of the key move.
    let headers: Vec<(String,)> = sqlx::query_as("SELECT extra_headers_json FROM provider")
        .fetch_all(&harness.state.pool)
        .await
        .unwrap();
    assert!(
        format!("{headers:?}").contains("v1:"),
        "sealed headers stay sealed"
    );

    let pool_dump: Vec<(String, String)> = sqlx::query_as(
        "SELECT api_key_cipher, api_key_last4 FROM provider_key ORDER BY priority, id",
    )
    .fetch_all(&harness.state.pool)
    .await
    .unwrap();
    let pool_dump = format!("{pool_dump:?}");
    assert!(
        !pool_dump.contains(UPSTREAM_KEY),
        "plaintext key in the pool"
    );
    assert!(
        pool_dump.contains("v1:"),
        "the stored ciphertext is a v1 envelope"
    );
}

/// Shorthand used by the probe tests.
/// Post the create form and return the raw reply, for cases whose status is the
/// thing under test (a rejection has no row to look up).
async fn try_create_provider(
    browser: &mut Browser,
    name: &str,
    base_url: &str,
    key: &str,
    extra_headers: &str,
) -> Reply {
    let csrf = browser.csrf("/providers/new").await;
    browser
        .post_form(
            "/providers",
            &[
                ("name", name),
                ("display_name", name),
                ("base_url", base_url),
                ("api_key", key),
                ("extra_headers", extra_headers),
                ("_csrf", &csrf),
            ],
        )
        .await
}

async fn create_provider_form(
    browser: &mut Browser,
    harness: &Harness,
    name: &str,
    base_url: &str,
    key: &str,
) -> i64 {
    let csrf = browser.csrf("/providers/new").await;
    let reply = browser
        .post_form(
            "/providers",
            &[
                ("name", name),
                ("display_name", name),
                ("base_url", base_url),
                ("api_key", key),
                ("extra_headers", "X-Title: llm-router"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(
        reply.status, 303,
        "creating {name} must succeed, got {} {}",
        reply.status, reply.body
    );
    let id: i64 = sqlx::query_scalar("SELECT id FROM provider WHERE name = ?1")
        .bind(name)
        .fetch_one(&harness.state.pool)
        .await
        .expect("provider exists");
    id
}

#[tokio::test]
async fn invalid_provider_forms_are_rejected_with_a_message_not_a_500() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let csrf = browser.csrf("/providers/new").await;

    // `DeepSeek` is *normalised* to `deepseek` rather than rejected (covered by
    // the unit test), so the failures here are the genuinely invalid shapes.
    let cases: [(&str, &str, &str, &str, &str); 5] = [
        ("", "DeepSeek", "https://example.test/v1", "", "Tên (slug)"),
        (
            "bad name",
            "Bad",
            "https://example.test/v1",
            "",
            "Tên (slug)",
        ),
        ("ok-slug", "", "https://example.test/v1", "", "Tên hiển thị"),
        ("ok-slug", "Ok", "not-a-url", "", "Base URL"),
        ("ok-slug", "Ok", "ftp://example.test/v1", "", "Base URL"),
    ];

    for (name, display, base_url, key, expected) in cases {
        let reply = browser
            .post_form(
                "/providers",
                &[
                    ("name", name),
                    ("display_name", display),
                    ("base_url", base_url),
                    ("api_key", key),
                    ("_csrf", &csrf),
                ],
            )
            .await;
        assert_eq!(reply.status, 400, "case {name}/{base_url}");
        assert!(
            reply.body.contains(expected),
            "case {name}/{base_url}: expected '{expected}' in {}",
            reply.body
        );
        // The rejected form still never echoes a key that was submitted.
        assert!(!reply.body.contains(UPSTREAM_KEY));
    }

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM provider")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(count, 0, "no invalid provider was stored");
}

/// T2.13 (`docs/providers.md §3.1`): `http://` is a per-host decision, not a
/// global switch. Ollama on loopback must work with the switch **off**, while a
/// public host over `http://` must be refused until the admin opts in.
#[tokio::test]
async fn http_base_url_is_decided_per_host_and_the_switch_only_opens_public_hosts() {
    // (a) switch OFF, loopback → allowed. This is the case the whole change
    // exists for: Ollama's default is http://localhost:11434/v1.
    let harness = Harness::start_secure_only().await;
    let mut browser = harness.admin().await;
    let reply =
        try_create_provider(&mut browser, "ollama", "http://127.0.0.1:11434/v1", "", "").await;
    assert_eq!(
        reply.status, 303,
        "loopback http must be accepted with the switch off: {}",
        reply.body
    );

    // (b) switch OFF, public host → 400 naming the env var.
    let reply = try_create_provider(
        &mut browser,
        "public-http",
        "http://api.example.com/v1",
        UPSTREAM_KEY,
        "",
    )
    .await;
    assert_eq!(
        reply.status, 400,
        "a public host over http must be refused: {}",
        reply.body
    );
    assert!(
        reply.body.contains("ROUTER_ALLOW_INSECURE_UPSTREAM"),
        "the message must name the switch: {}",
        reply.body
    );

    // (c) a name that resolves to a private address is still refused: no DNS.
    let reply = try_create_provider(
        &mut browser,
        "sneaky",
        "http://10.0.0.5.example.com/v1",
        "",
        "",
    )
    .await;
    assert_eq!(reply.status, 400, "{}", reply.body);

    let stored: Vec<String> = sqlx::query_scalar("SELECT name FROM provider ORDER BY name")
        .fetch_all(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(
        stored,
        vec!["ollama".to_string()],
        "only the local one saved"
    );

    // (d) switch ON → the same public host is accepted, so the switch still
    // means what the old test checked.
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let reply = try_create_provider(
        &mut browser,
        "public-http",
        "http://api.example.com/v1",
        UPSTREAM_KEY,
        "",
    )
    .await;
    assert_eq!(
        reply.status, 303,
        "ROUTER_ALLOW_INSECURE_UPSTREAM=1 must open public http: {}",
        reply.body
    );

    // (e) ftp:// is refused even with the switch on.
    let reply = try_create_provider(
        &mut browser,
        "ftp",
        "ftp://example.com/v1",
        UPSTREAM_KEY,
        "",
    )
    .await;
    assert_eq!(reply.status, 400, "{}", reply.body);
}

// ---------------------------------------------------------------------------
// HYP-412 AC-3 — capability on the provider (llm / decision / both)
// ---------------------------------------------------------------------------

/// Create a provider with an explicit capability pair and return the reply.
async fn try_create_with_capability(
    browser: &mut Browser,
    name: &str,
    base_url: &str,
    supports_llm: &str,
    supports_decision: &str,
) -> Reply {
    let csrf = browser.csrf("/providers/new").await;
    browser
        .post_form(
            "/providers",
            &[
                ("name", name),
                ("display_name", name),
                ("base_url", base_url),
                ("api_key", UPSTREAM_KEY),
                ("extra_headers", ""),
                ("capabilities_posted", "1"),
                ("supports_llm", supports_llm),
                ("supports_decision", supports_decision),
                ("_csrf", &csrf),
            ],
        )
        .await
}

/// AC-3: the capability is stored, shown on the one card, and can be widened or
/// narrowed. A provider that serves nothing is a 400, not a DB error page.
#[tokio::test]
async fn a_provider_stores_the_planes_it_serves_and_the_card_says_so() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    // (a) LLM only (the default shape of every pre-0005 row).
    let created = try_create_with_capability(
        &mut browser,
        "deepseek",
        "https://api.deepseek.com/v1",
        "1",
        "",
    )
    .await;
    assert_eq!(created.status, 303, "{}", created.body);

    // (b) decision only — a System One upstream that does not speak
    // `/chat/completions`.
    let created = try_create_with_capability(
        &mut browser,
        "verathos-manual",
        "https://api.verathos.ai/v1",
        "",
        "1",
    )
    .await;
    assert_eq!(created.status, 303, "{}", created.body);

    // (c) both.
    let created =
        try_create_with_capability(&mut browser, "dual", "https://dual.example/v1", "1", "1").await;
    assert_eq!(created.status, 303, "{}", created.body);

    // (d) neither is refused with a message, and no row is written.
    let csrf = browser.csrf("/providers/new").await;
    let refused = browser
        .post_form(
            "/providers",
            &[
                ("name", "nothing"),
                ("display_name", "Nothing"),
                ("base_url", "https://nothing.example/v1"),
                ("api_key", ""),
                ("extra_headers", ""),
                ("capabilities_posted", "1"),
                ("supports_llm", "0"),
                ("supports_decision", "0"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(
        refused.body.contains("ít nhất một mặt phẳng"),
        "the message names the rule: {}",
        refused.body
    );

    let stored: Vec<(String, i64, i64)> =
        sqlx::query_as("SELECT name, supports_llm, supports_decision FROM provider ORDER BY name")
            .fetch_all(&harness.state.pool)
            .await
            .unwrap();
    assert_eq!(
        stored,
        vec![
            ("deepseek".to_string(), 1, 0),
            ("dual".to_string(), 1, 1),
            ("verathos-manual".to_string(), 0, 1),
        ],
        "each row keeps exactly the capability that was posted"
    );

    // The grid shows the capability per card, and never a second card type.
    let page = browser.get("/providers").await;
    // 5 preset cards, one of which owns our `verathos-manual` row (it has the
    // preset's base_url, so it *is* that preset slot), plus the one genuinely
    // custom upstream. No card is ever split by capability.
    let cards = page.body.matches("<li class=\"provider-card").count();
    assert_eq!(
        cards, 6,
        "5 presets + 1 hand-written upstream: {}",
        page.body
    );
    assert!(
        page.body.contains("data-capability=\"decision\""),
        "a decision-only provider says so on its card: {}",
        page.body
    );
    assert!(
        page.body.contains("data-capability=\"llm+decision\""),
        "a dual provider says so too: {}",
        page.body
    );

    // Widening llm → llm+decision from the edit form.
    let id: i64 = sqlx::query_scalar("SELECT id FROM provider WHERE name = 'deepseek'")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let updated = browser
        .post_form(
            &format!("/providers/{id}"),
            &[
                ("name", "deepseek"),
                ("display_name", "DeepSeek"),
                ("base_url", "https://api.deepseek.com/v1"),
                ("api_key", ""),
                ("extra_headers", ""),
                ("capabilities_posted", "1"),
                ("supports_llm", "1"),
                ("supports_decision", "1"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(updated.status, 303, "{}", updated.body);
    let row = provider_row(&harness.state, "deepseek").await;
    assert_eq!(
        (row.supports_llm, row.supports_decision),
        (1, 1),
        "an edit can widen the capability"
    );

    // Narrowing it back is allowed too.
    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let narrowed = browser
        .post_form(
            &format!("/providers/{id}"),
            &[
                ("name", "deepseek"),
                ("display_name", "DeepSeek"),
                ("base_url", "https://api.deepseek.com/v1"),
                ("api_key", ""),
                ("extra_headers", ""),
                ("capabilities_posted", "1"),
                ("supports_llm", "1"),
                ("supports_decision", "0"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(narrowed.status, 303, "{}", narrowed.body);
    let row = provider_row(&harness.state, "deepseek").await;
    assert_eq!((row.supports_llm, row.supports_decision), (1, 0));
}

/// Enabling the `verathos` preset through the card's switch provisions a row that
/// is decision-only — the capability comes from the preset data, not from a branch
/// on the slug.
#[tokio::test]
async fn enabling_the_verathos_card_creates_a_decision_only_row() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let csrf = browser.csrf("/providers").await;
    let reply = browser
        .post_form("/providers/preset/verathos/enable", &[("_csrf", &csrf)])
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    let row = provider_row(&harness.state, "verathos").await;
    assert_eq!(
        (row.supports_llm, row.supports_decision),
        (0, 1),
        "the row is provisioned from the preset, capability included"
    );
    let base_url: String =
        sqlx::query_scalar("SELECT base_url FROM provider WHERE name = 'verathos'")
            .fetch_one(&harness.state.pool)
            .await
            .unwrap();
    assert_eq!(
        base_url, "https://api.verathos.ai/v1",
        "the preset carries its version prefix: every consumer appends onto it"
    );
    assert_eq!(row.auth_kind, "bearer");

    let page = browser.get("/providers").await;
    assert_eq!(
        page.body.matches("<li class=\"provider-card").count(),
        5,
        "enabling a preset never adds a card: {}",
        page.body
    );
    assert!(
        page.body.contains("data-capability=\"decision\""),
        "and the card shows the plane it serves: {}",
        page.body
    );
}
