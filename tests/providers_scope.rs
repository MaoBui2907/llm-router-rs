//! T2.8–T2.11: the scope CEO added for the providers actually in use —
//! Ollama (no upstream key) and OpenRouter (static attribution headers).
//!
//! Same rule as the other admin tests: a real router on a real port, a real
//! form, and assertions about the rows and the bytes the upstream receives.

mod common;

use common::*;
use wiremock::matchers::{header_exists, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// Static headers OpenRouter documents for attribution — not secrets, but the
/// form treats every value the same way, so both must stay sealed in the DB.
const REFERER: &str = "https://router.example.test";
const TITLE: &str = "llm-router";

async fn provider_id(harness: &Harness, name: &str) -> i64 {
    sqlx::query_scalar("SELECT id FROM provider WHERE name = ?1")
        .bind(name)
        .fetch_one(&harness.state.pool)
        .await
        .expect("provider exists")
}

async fn create(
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

// ---------------------------------------------------------------------------
// T2.8 — provider with no key at all
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_keyless_provider_stores_nulls_and_renders_on_every_page() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let reply = create(&mut browser, "ollama", "http://127.0.0.1:11434/v1", "", "").await;
    assert_eq!(
        reply.status, 303,
        "a keyless provider must be accepted: {}",
        reply.body
    );
    assert_eq!(
        reply.location.as_deref(),
        Some("/providers?ok=provider_created")
    );

    let row = provider_row(&harness.state, "ollama").await;
    assert_eq!(row.auth_kind, "none", "T2.8: the discriminator says 'none'");
    assert_eq!(row.api_key_cipher, "", "T2.8: empty cipher, never a key");
    assert_eq!(row.api_key_last4, "");
    assert_eq!(row.api_key_fingerprint, "");

    // The list and the detail page both render without an error…
    for page in ["/providers", "/providers/new"] {
        let reply = browser.get(page).await;
        assert_eq!(reply.status, 200, "{page}");
    }
    let list = browser.get("/providers").await;
    assert!(list.body.contains("ollama"));
    // HYP-399 replaced the provider table with a card grid, so the old
    // `contains('—')` assertion — whose own comment said "the key column shows a
    // dash" — was pinning the existence of a *table column*, not behaviour.
    // The behaviour worth keeping is: a keyless provider says so in words and
    // shows no key material at all. `auth_label()` is that word; the negative
    // assertion is the part that would catch a leak.
    //
    // HYP-405 makes that a *per-card* question: the grid always lists all four
    // presets, so the page as a whole legitimately shows "bearer" on the three
    // keyed cards. What must hold is that this keyless provider's own card never
    // claims key material (the old page-wide assertion only passed because the
    // only provider on screen was the keyless one).
    let card = ollama_card(&list.body);
    assert!(
        card.contains("không dùng key"),
        "a keyless provider is labelled as such: {card}"
    );
    for leak in ["1 key", "v1:", "FIXTURE", "bearer", "chưa có key"] {
        assert!(
            !card.contains(leak),
            "a keyless provider must not claim key material ({leak}): {card}"
        );
    }
    for leak in ["v1:", "FIXTURE"] {
        assert!(
            !list.body.contains(leak),
            "no card may render key material ({leak}): {}",
            list.body
        );
    }
    let detail = browser.get(&format!("/providers/{}", row.id)).await;
    assert_eq!(detail.status, 200);
    assert!(
        !detail.body.contains("name=\"remove_key\""),
        "nothing to remove"
    );

    // …and the edit form keeps them NULL when everything else changes.
    let csrf = browser.csrf(&format!("/providers/{}", row.id)).await;
    let reply = browser
        .post_form(
            &format!("/providers/{}", row.id),
            &[
                ("name", "ollama"),
                ("display_name", "Ollama local"),
                ("base_url", "http://127.0.0.1:11434/v1"),
                ("api_key", ""),
                ("extra_headers", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let after = provider_row(&harness.state, "ollama").await;
    assert_eq!(
        after.auth_kind, "none",
        "stays keyless when the field is empty"
    );
    assert_eq!(after.api_key_cipher, "");
    assert_eq!(after.api_key_last4, "");
    assert_eq!(after.api_key_fingerprint, "");
}

#[tokio::test]
async fn ticking_remove_key_turns_a_keyed_provider_keyless() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    create(
        &mut browser,
        "deepseek",
        "https://api.deepseek.com/v1",
        UPSTREAM_KEY,
        "",
    )
    .await;

    let id = provider_id(&harness, "deepseek").await;
    let before = provider_row(&harness.state, "deepseek").await;
    assert_eq!(before.auth_kind, "bearer");
    assert_eq!(
        before.api_key_cipher, "",
        "0003: the credential lives in the pool, not on the provider row"
    );
    assert!(
        key_snapshot(&harness.state, "deepseek")
            .await
            .api_key_cipher
            .starts_with("v1:"),
        "the pool holds the sealed envelope"
    );

    // The edit page offers the checkbox for a keyed provider.
    let form = browser.get(&format!("/providers/{id}")).await;
    assert_eq!(form.status, 200);
    assert!(
        form.body.contains("name=\"remove_key\""),
        "the edit form must offer 'xoá key': {}",
        form.body
    );
    assert!(!form.body.contains(UPSTREAM_KEY));

    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}"),
            &[
                ("name", "deepseek"),
                ("display_name", "DeepSeek"),
                ("base_url", "https://api.deepseek.com/v1"),
                ("api_key", ""),
                ("extra_headers", ""),
                ("remove_key", "1"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);

    let after = provider_row(&harness.state, "deepseek").await;
    assert_eq!(after.auth_kind, "none", "T2.8: the kind flips to 'none'");
    assert!(
        after.api_key_cipher.is_empty()
            && after.api_key_last4.is_empty()
            && after.api_key_fingerprint.is_empty(),
        "T2.8: all three key columns go empty together: {after:?}"
    );

    assert_eq!(
        key_count(&harness.state, "deepseek").await,
        1,
        "the key row is archived, not deleted"
    );
    let live: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM provider_key WHERE archived_at IS NULL \
           AND provider_id = (SELECT id FROM provider WHERE name = 'deepseek')",
    )
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    assert_eq!(live, 0, "no live key left in the pool");

    // The list now shows a dash and the detail page no longer offers the tick.
    let list = browser.get("/providers").await;
    assert!(!list.body.contains("7d3e"), "no key hint left");
    // HYP-399: the list is a card grid. Removing the last key turns the provider
    // keyless, so the card must say that in words and must not still claim a
    // pool — the wording comes from `masked_key()` / `auth_label()`.
    assert!(
        list.body.contains("không dùng key"),
        "a provider whose pool emptied is labelled as keyless: {}",
        list.body
    );
    assert!(
        !list.body.contains("1 key"),
        "the card must not still advertise the removed key"
    );
    let detail = browser.get(&format!("/providers/{id}")).await;
    assert!(!detail.body.contains("name=\"remove_key\""));

    // Ticking "xoá key" while also typing a new key is a contradiction.
    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let contradictory = browser
        .post_form(
            &format!("/providers/{id}"),
            &[
                ("name", "deepseek"),
                ("display_name", "DeepSeek"),
                ("base_url", "https://api.deepseek.com/v1"),
                ("api_key", UPSTREAM_KEY_2),
                ("remove_key", "on"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(contradictory.status, 400, "{}", contradictory.body);
    assert!(
        contradictory.body.contains("mâu thuẫn"),
        "the message must explain the conflict: {}",
        contradictory.body
    );
    assert_eq!(
        provider_row(&harness.state, "deepseek").await.auth_kind,
        "none",
        "a rejected update changes nothing"
    );
}

// ---------------------------------------------------------------------------
// T2.10 — the probe must not send Authorization to a keyless upstream
// ---------------------------------------------------------------------------

/// Assert on the exact header set wiremock received.
///
/// A keyed provider is probed **twice** (T2.14: anonymous first, then
/// authenticated) and a keyless one **once** (T2.10). `requests` keeps every
/// hop so a test can assert on the right one; `saw_authorization` describes the
/// authenticated hop, which for a keyless provider is the only hop and must be
/// unauthenticated.
struct HeaderProbe {
    requests: Vec<Request>,
    saw_authorization: bool,
    saw_referer: Option<String>,
    saw_title: Option<String>,
}

async fn probe_and_capture(
    browser: &mut Browser,
    server: &MockServer,
    provider_id: i64,
    expected: &str,
) -> HeaderProbe {
    let csrf = browser.csrf("/providers").await;
    let reply = browser
        .post_form(
            &format!("/providers/{provider_id}/test"),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(reply.header("x-provider-test-result"), Some(expected));

    let requests: Vec<Request> = server.received_requests().await.unwrap_or_default();
    for request in &requests {
        assert_eq!(request.url.path(), "/v1/models", "only /models is probed");
    }
    // One hop means keyless; two means the T2.14 public-models check ran.
    assert!(
        requests.len() == 1 || requests.len() == 2,
        "a probe is one (keyless) or two (keyed) requests, got {}",
        requests.len()
    );
    if requests.len() == 2 {
        assert!(
            requests[0].headers.get("authorization").is_none(),
            "the first hop of a keyed probe must be anonymous"
        );
    }
    let authenticated = requests
        .iter()
        .find(|r| r.headers.get("authorization").is_some());
    // Header assertions describe the hop that carries the credentials when
    // there is one, otherwise the single anonymous hop.
    let request = authenticated.unwrap_or(&requests[0]);
    HeaderProbe {
        saw_authorization: authenticated.is_some(),
        saw_referer: request
            .headers
            .get("http-referer")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
        saw_title: request
            .headers
            .get("x-title")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
        requests,
    }
}

#[tokio::test]
async fn the_probe_sends_authorization_only_when_a_key_exists() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    // A keyless upstream (Ollama): no Authorization header may be sent.
    let keyless = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&keyless)
        .await;
    create(
        &mut browser,
        "ollama",
        &format!("{}/v1", keyless.uri()),
        "",
        "",
    )
    .await;
    let keyless_id = provider_id(&harness, "ollama").await;
    let probe = probe_and_capture(&mut browser, &keyless, keyless_id, "ok").await;
    assert!(
        !probe.saw_authorization,
        "T2.10: a keyless provider must not receive an Authorization header"
    );
    assert_eq!(
        probe.requests.len(),
        1,
        "T2.10: a keyless probe is a single anonymous request, no public-models check"
    );

    // A keyed upstream: Bearer with the decrypted key.
    let keyed = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header_exists("authorization"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&keyed)
        .await;
    create(
        &mut browser,
        "deepseek",
        &format!("{}/v1", keyed.uri()),
        UPSTREAM_KEY,
        "",
    )
    .await;
    let keyed_id = provider_id(&harness, "deepseek").await;
    let probe = probe_and_capture(&mut browser, &keyed, keyed_id, "ok").await;
    assert!(
        probe.saw_authorization,
        "a keyed provider must be authenticated"
    );
    assert_eq!(
        probe.requests.len(),
        2,
        "T2.14: a keyed probe checks both the anonymous and the authenticated hop"
    );

    // An upstream that only answers *without* Authorization proves the header
    // is the discriminator, not the URL.
    let anonymous_only = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&anonymous_only)
        .await;
    create(
        &mut browser,
        "gateway",
        &format!("{}/v1", anonymous_only.uri()),
        UPSTREAM_KEY_2,
        "",
    )
    .await;
    let gateway_id = provider_id(&harness, "gateway").await;
    probe_and_capture(&mut browser, &anonymous_only, gateway_id, "unauthorized").await;
}

// ---------------------------------------------------------------------------
// T2.11 — static headers for OpenRouter, sealed per value
// ---------------------------------------------------------------------------

#[tokio::test]
async fn static_headers_reach_the_upstream_and_stay_sealed_at_rest() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header_exists("http-referer"))
        .and(header_exists("x-title"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;

    let reply = create(
        &mut browser,
        "openrouter",
        &format!("{}/v1", server.uri()),
        UPSTREAM_KEY,
        &format!("HTTP-Referer: {REFERER}\nX-Title: {TITLE}"),
    )
    .await;
    assert_eq!(reply.status, 302, "{}", reply.body);
    let id = provider_id(&harness, "openrouter").await;

    // Stored: per-value ciphertext with a v1: prefix, never the plaintext.
    let json: String = sqlx::query_scalar("SELECT extra_headers_json FROM provider WHERE id = ?1")
        .bind(id)
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    let sealed: std::collections::BTreeMap<String, String> =
        serde_json::from_str(&json).expect("a JSON object of name → ciphertext");
    assert_eq!(sealed.len(), 2);
    for (name, value) in &sealed {
        assert!(
            value.starts_with("v1:"),
            "header {name} must be sealed, got {value}"
        );
    }
    assert!(
        !json.contains(REFERER),
        "no plaintext header value in the DB"
    );
    assert!(!json.contains(TITLE), "no plaintext header value in the DB");
    // The two values are distinct ciphertexts even for identical AAD prefixes.
    assert_ne!(sealed["HTTP-Referer"], sealed["X-Title"]);

    // The pages show header *names* only.
    let list = browser.get("/providers").await;
    assert!(list.body.contains("HTTP-Referer"), "names are shown");
    assert!(!list.body.contains(REFERER), "values are never shown");
    assert!(!list.body.contains("v1:"), "ciphertext is never rendered");

    // The probe sends them, so the upstream matcher hits.
    let probe = probe_and_capture(&mut browser, &server, id, "ok").await;
    assert_eq!(probe.saw_referer.as_deref(), Some(REFERER));
    assert_eq!(probe.saw_title.as_deref(), Some(TITLE));

    // Each value is bound to its header name: swapping two ciphertexts must fail
    // to decrypt (AAD = <uid>|header:<lowercase name>).
    let swapped = format!(
        r#"{{"HTTP-Referer":"{}","X-Title":"{}"}}"#,
        sealed["X-Title"], sealed["HTTP-Referer"]
    );
    sqlx::query("UPDATE provider SET extra_headers_json = ?2 WHERE id = ?1")
        .bind(id)
        .bind(&swapped)
        .execute(&harness.state.pool)
        .await
        .unwrap();
    let csrf = browser.csrf("/providers").await;
    let reply = browser
        .post_form(&format!("/providers/{id}/test"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(
        reply.header("x-provider-test-result"),
        Some("unreachable"),
        "a swapped ciphertext must not authenticate"
    );
    assert!(
        !reply.body.contains(REFERER),
        "no value in the error either"
    );
}

#[tokio::test]
async fn header_form_rejects_router_owned_and_malformed_headers() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    for (extra, expected) in [
        ("Authorization: Bearer sk-test", "do router quản lý"),
        ("Host: evil.test", "do router quản lý"),
        ("Cookie: a=b", "do router quản lý"),
        ("no colon", "không đúng dạng"),
        ("X-Dup: 1\nx-dup: 2", "bị khai báo hai lần"),
        ("Bad Name: 1", "không hợp lệ"),
    ] {
        let reply = create(
            &mut browser,
            "openrouter",
            "https://openrouter.ai/api/v1",
            UPSTREAM_KEY,
            extra,
        )
        .await;
        assert_eq!(reply.status, 400, "case {extra:?}: {}", reply.body);
        assert!(
            reply.body.contains(expected),
            "case {extra:?}: expected '{expected}' in {}",
            reply.body
        );
    }

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM provider")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(count, 0, "no invalid provider was stored");
}

#[tokio::test]
async fn an_empty_header_textarea_keeps_the_sealed_set() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    create(
        &mut browser,
        "openrouter",
        "https://openrouter.ai/api/v1",
        UPSTREAM_KEY,
        &format!("HTTP-Referer: {REFERER}"),
    )
    .await;
    let id = provider_id(&harness, "openrouter").await;
    let before: String =
        sqlx::query_scalar("SELECT extra_headers_json FROM provider WHERE id = ?1")
            .bind(id)
            .fetch_one(&harness.state.pool)
            .await
            .unwrap();

    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}"),
            &[
                ("name", "openrouter"),
                ("display_name", "OpenRouter"),
                ("base_url", "https://openrouter.ai/api/v1"),
                ("api_key", ""),
                ("extra_headers", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let after: String = sqlx::query_scalar("SELECT extra_headers_json FROM provider WHERE id = ?1")
        .bind(id)
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(
        after, before,
        "an empty textarea must not clear the headers"
    );

    // A new set replaces the whole map (including dropping a header).
    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}"),
            &[
                ("name", "openrouter"),
                ("display_name", "OpenRouter"),
                ("base_url", "https://openrouter.ai/api/v1"),
                ("api_key", ""),
                ("extra_headers", "X-Title: only-this"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let replaced: String =
        sqlx::query_scalar("SELECT extra_headers_json FROM provider WHERE id = ?1")
            .bind(id)
            .fetch_one(&harness.state.pool)
            .await
            .unwrap();
    let map: std::collections::BTreeMap<String, String> = serde_json::from_str(&replaced).unwrap();
    assert_eq!(map.keys().collect::<Vec<_>>(), vec!["X-Title"]);
}

/// The `<li>` block of the Ollama card, so a per-card assertion stops one card's
/// text from vouching for another's.
fn ollama_card(html: &str) -> &str {
    let at = html.find(">ollama<").expect("the ollama card renders");
    let start = html[..at]
        .rfind("<li class=\"provider-card")
        .expect("the slug lives inside a card");
    let rest = &html[start..];
    let end = rest.find("</li>").expect("the card closes") + "</li>".len();
    &rest[..end]
}
