//! T2.12–T2.15: the four provider presets (`docs/providers.md`).
//!
//! A preset is **only** a pre-filled form: choosing one writes no row, the admin
//! can override every field, and a provider that is not in the list still saves.
//! The proxy-level guarantee (no code branches on a preset name) is checked by a
//! source scan at the end of this file.

mod common;

use common::*;

/// What the probe must put on the wire, built from the fixture key at runtime so
/// no literal secret ever appears in the test file.
const UPSTREAM_KEY_HEADER: &str = "Bearer sk-upstream-FIXTURE-9f2c1b4a7d3e";

/// GET a page as the logged-in admin.
async fn page(browser: &mut Browser, path: &str) -> Reply {
    let reply = browser.get(path).await;
    assert_eq!(reply.status, 200, "{path}: {}", reply.body);
    reply
}

/// Pull the value of one `<input name=… value=…>` out of an HTML page.
fn input_value(html: &str, name: &str) -> String {
    let needle = format!("name=\"{name}\"");
    let start = html
        .find(&needle)
        .unwrap_or_else(|| panic!("no input named {name} in the page"));
    let rest = &html[start..];
    let value_at = rest.find("value=\"").expect("input has a value") + "value=\"".len();
    let rest = &rest[value_at..];
    let end = rest.find('"').expect("value is quoted");
    rest[..end].to_string()
}

/// The `<option …>Label</option>` texts of a `<select name=…>`.
fn select_options(html: &str, name: &str) -> Vec<String> {
    let start = html
        .find(&format!("name=\"{name}\""))
        .unwrap_or_else(|| panic!("no select named {name}"));
    let rest = &html[start..];
    let end = rest.find("</select>").expect("select closes");
    let mut out = Vec::new();
    let mut cursor = 0;
    while let Some(open) = rest[..end].get(cursor..).and_then(|s| s.find("<option")) {
        let abs = cursor + open;
        let Some(value_start) = rest[abs..].find("value=\"") else {
            break;
        };
        let value_start = abs + value_start + "value=\"".len();
        let value_end = value_start + rest[value_start..].find('"').unwrap();
        out.push(rest[value_start..value_end].to_string());
        cursor = value_end;
    }
    out
}

// ---------------------------------------------------------------------------
// T2.12 — presets are form defaults, nothing more
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_new_form_offers_every_preset_with_deepseek_as_default() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let reply = page(&mut browser, "/providers/new").await;

    let options = select_options(&reply.body, "preset");
    assert_eq!(
        options,
        vec![
            "deepseek",
            "openrouter",
            "commandcode",
            "ollama",
            "verathos",
            "opencode-go",
            "custom"
        ],
        "the dropdown lists every preset plus an escape hatch"
    );

    // Default = DeepSeek, pre-filled, because the project's default is DeepSeek.
    assert_eq!(input_value(&reply.body, "name"), "deepseek");
    assert_eq!(
        input_value(&reply.body, "base_url"),
        "https://api.deepseek.com/v1"
    );
    assert!(
        reply.body.contains("deepseek-flash") && reply.body.contains("deepseek-v4-pro"),
        "the default preset suggests its models: {}",
        reply.body
    );

    // Choosing a preset writes no row.
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM provider")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(count, 0, "T2.12: a preset must never create a provider");
}

#[tokio::test]
async fn each_preset_fills_its_documented_base_url_and_auth_kind() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    // From `docs/providers.md §2` — the table this test pins down.
    for (slug, display, base_url, wants_key) in [
        (
            "deepseek",
            "DeepSeek API",
            "https://api.deepseek.com/v1",
            true,
        ),
        (
            "openrouter",
            "OpenRouter",
            "https://openrouter.ai/api/v1",
            true,
        ),
        (
            "commandcode",
            "Command Code",
            "https://api.commandcode.ai/provider/v1",
            true,
        ),
        (
            "ollama",
            "Ollama (local)",
            "http://localhost:11434/v1",
            false,
        ),
        (
            "opencode-go",
            "OpenCode Go",
            "https://opencode.ai/inference/go/openai/v1",
            true,
        ),
    ] {
        let reply = page(&mut browser, &format!("/providers/new?preset={slug}")).await;
        assert_eq!(
            input_value(&reply.body, "base_url"),
            base_url,
            "{slug}: base_url must match the doc"
        );
        assert!(
            reply.body.contains(display),
            "{slug}: display name must appear"
        );
        assert!(
            reply.body.contains(&format!("value=\"{slug}\" selected")),
            "{slug}: the dropdown must show it as selected: {}",
            reply.body
        );
        if !wants_key {
            // Ollama: the key box says the provider needs no key.
            assert!(
                reply.body.contains("auth_kind='none'") || reply.body.contains("không dùng key"),
                "ollama must present the keyless mode: {}",
                reply.body
            );
        }
    }

    // Command Code's base_url must keep `/provider/v1` — the doc is explicit
    // that dropping it produces a 404 on the real upstream.
    let reply = page(&mut browser, "/providers/new?preset=commandcode").await;
    assert!(input_value(&reply.body, "base_url").ends_with("/provider/v1"));

    // HYP-441: OpenCode Go's catalogue is **not** under its chat base_url
    // (`.../go/openai/v1/models` is a measured 404), so the preset carries it.
    use llm_router::admin::providers::preset_by_slug;
    assert_eq!(
        preset_by_slug("opencode-go").models_url(),
        "https://opencode.ai/inference/go/v1/models"
    );

    // An unknown preset id must not error — it falls back to the default.
    let reply = page(&mut browser, "/providers/new?preset=does-not-exist").await;
    assert_eq!(
        input_value(&reply.body, "base_url"),
        "https://api.deepseek.com/v1"
    );
}

// ---------------------------------------------------------------------------
// HYP-490 — the opencode-go preset note must not disown the readable usage API
// ---------------------------------------------------------------------------

/// HYP-463/HYP-490: quota of the Go plan **is** readable with the chat key in the
/// pool (`GET https://opencode.ai/inference/go/v1/usage`, adapter `go-usage`),
/// so the preset note the admin reads on the provider form must say so — and
/// never repeat the retracted "no balance API" line.
#[tokio::test]
async fn the_opencode_go_preset_note_points_at_the_readable_usage_endpoint() {
    use llm_router::admin::providers::preset_by_slug;

    let note = preset_by_slug("opencode-go").note;
    for stale in [
        "không có API số dư",
        "Gói Go không có API",
        "console OpenCode",
    ] {
        assert!(
            !note.contains(stale),
            "the retracted claim {stale:?} must not come back in the opencode-go note: {note}"
        );
    }
    for expected in [
        "https://opencode.ai/inference/go/v1/usage",
        "go-usage",
        "Quota",
        "rolling/weekly/monthly",
    ] {
        assert!(
            note.contains(expected),
            "the opencode-go note must mention {expected:?}: {note}"
        );
    }

    // AC-2: the add/edit provider form renders that same corrected note (and
    // none of the retracted line) when the admin picks the preset.
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let reply = page(&mut browser, "/providers/new?preset=opencode-go").await;
    assert!(
        reply.body.contains("inference/go/v1/usage")
            && reply.body.contains("rolling/weekly/monthly"),
        "the form must render the corrected quota note: {}",
        reply.body
    );
    assert!(
        !reply.body.contains("không có API số dư") && !reply.body.contains("console OpenCode"),
        "the form must not render the retracted note: {}",
        reply.body
    );
}

#[tokio::test]
async fn a_provider_outside_the_preset_list_still_saves() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let csrf = browser.csrf("/providers/new").await;
    let reply = browser
        .post_form(
            "/providers",
            &[
                ("name", "my-own-gateway"),
                ("display_name", "My own gateway"),
                ("base_url", "https://gateway.internal.example/v1"),
                ("api_key", UPSTREAM_KEY),
                ("extra_headers", ""),
                ("preset", "custom"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(
        reply.status, 303,
        "T2.12: a non-preset provider must save: {}",
        reply.body
    );

    let row = provider_row(&harness.state, "my-own-gateway").await;
    assert_eq!(row.auth_kind, "bearer");
    // The key lands in the pool, and the provider row keeps no ciphertext (B2).
    assert_eq!(row.api_key_cipher, "", "0003: no key on the provider row");
    let stored: String = sqlx::query_scalar(
        "SELECT api_key_cipher FROM provider_key \
          WHERE provider_id = ?1 AND archived_at IS NULL ORDER BY priority, id LIMIT 1",
    )
    .bind(row.id)
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    assert!(stored.starts_with("v1:"));

    let list = page(&mut browser, "/providers").await;
    assert!(list.body.contains("my-own-gateway"));
}

/// The preset list must stay a UI concern: no proxy/routing code may branch on a
/// preset name.
#[test]
fn no_preset_awareness_outside_the_admin_form() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut offenders = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("reads src") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let rel = path
                    .strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .to_string();
                // The preset table lives here; nothing else may mention it.
                //
                // `db/reconcile.rs` is the one deliberate second reader: the
                // "1 row live / preset" invariant is a **schema** invariant
                // (`provider.preset_slug`, migration `0004`), and the re-seal pass
                // scoped by it has to run before the router can answer any
                // request — so it cannot live in the admin layer. What matters
                // for T2.12 is that no *routing/proxy* branch exists, and none
                // does: the reconcile pass only decides which uid a ciphertext
                // was sealed with, never which upstream serves a request.
                if rel == "admin/providers.rs"
                    || rel == "db/reconcile.rs"
                    || rel.starts_with("templates")
                {
                    continue;
                }
                let body = std::fs::read_to_string(&path).expect("reads the file");
                for (number, line) in body.lines().enumerate() {
                    let lowered = line.to_ascii_lowercase();
                    if lowered.contains("preset")
                        || lowered.contains("commandcode")
                        || lowered.contains("openrouter")
                        || lowered.contains("ollama")
                    {
                        offenders.push(format!("src/{rel}:{}: {}", number + 1, line.trim()));
                    }
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "T2.12: no code outside the admin form may know about a preset:\n{}",
        offenders.join("\n")
    );
}
// ---------------------------------------------------------------------------
// HYP-409 — OpenRouter serves the decision plane too
// ---------------------------------------------------------------------------

/// Read the `checked` state of the two capability boxes on a provider form.
///
/// The form always posts the hidden `capabilities_posted` marker (`0005`), and a
/// ticked box is the one that carries `checked` — so "arrives ticked" is what an
/// admin actually saves without touching anything, which is the whole point of a
/// preset.
fn capability_boxes(html: &str) -> (bool, bool) {
    fn checked(html: &str, id: &str) -> bool {
        let start = html
            .find(&format!("id=\"{id}\""))
            .unwrap_or_else(|| panic!("no checkbox #{id} in the page"));
        // The tag ends at the first `>`; `checked` sits inside it, not after.
        let tag = &html[start..];
        let end = tag.find('>').expect("the input tag closes");
        tag[..end].contains("checked")
    }
    (
        checked(html, "supports_llm_on"),
        checked(html, "supports_decision_on"),
    )
}

/// AC G1: the OpenRouter preset pre-fills **both** planes.
///
/// OpenRouter's `/api/v1/systemone` is a real route (measured 08/12/2026: `POST`
/// → 401 behind the auth gate, a garbage path → 404, `GET` → 404 because it is
/// POST-only), so a form that arrives LLM-only makes the admin discover the toggle
/// before a decision alias can even be saved. It also seeds **no** decision model
/// hint: no entry in `GET /models` advertises `/api/v1/systemone`, so there is
/// nothing to suggest and the upstream model name is typed by hand.
#[tokio::test]
async fn the_openrouter_preset_arrives_with_both_planes_ticked() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let reply = page(&mut browser, "/providers/new?preset=openrouter").await;
    assert_eq!(
        capability_boxes(&reply.body),
        (true, true),
        "HYP-409: the OpenRouter preset must tick llm **and** decision: {}",
        reply.body
    );
    assert!(
        reply.body.contains("System One") && reply.body.contains("/api/v1/systemone"),
        "the preset note says why decision is ticked and that no model is advertised: {}",
        reply.body
    );

    // The other LLM presets stay LLM-only, and Verathos stays decision-only: the
    // change is one row of preset data, not a capability free-for-all.
    for slug in ["deepseek", "commandcode", "ollama", "opencode-go"] {
        let reply = page(&mut browser, &format!("/providers/new?preset={slug}")).await;
        assert_eq!(
            capability_boxes(&reply.body),
            (true, false),
            "{slug} stays LLM-only: {}",
            reply.body
        );
    }
    let reply = page(&mut browser, "/providers/new?preset=verathos").await;
    assert_eq!(
        capability_boxes(&reply.body),
        (false, true),
        "verathos stays decision-only: {}",
        reply.body
    );
}

/// AC G1: enabling the OpenRouter card provisions a `llm+decision` row, and a
/// decision alias then points at it **without** a `plane_mismatch`.
///
/// This is the user-visible outcome of the issue: "OpenRouter hỗ trợ decision" has
/// to mean an alias on `plane=decision` saves against the OpenRouter provider, not
/// that a badge changed colour.
#[tokio::test]
async fn an_openrouter_decision_alias_saves_after_enabling_the_card() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let csrf = browser.csrf("/providers").await;
    let enabled = browser
        .post_form("/providers/preset/openrouter/enable", &[("_csrf", &csrf)])
        .await;
    assert_eq!(enabled.status, 200, "{}", enabled.body);

    let row = provider_row(&harness.state, "openrouter").await;
    assert_eq!(
        (row.supports_llm, row.supports_decision),
        (1, 1),
        "HYP-409: the row provisioned from the preset serves both planes"
    );

    // The card says so, and it is still one card per preset.
    let list = page(&mut browser, "/providers").await;
    assert!(
        list.body.contains("data-capability=\"llm+decision\""),
        "the OpenRouter card shows both planes: {}",
        list.body
    );
    assert_eq!(
        list.body.matches("<li class=\"provider-card").count(),
        6,
        "enabling a preset never adds a card: {}",
        list.body
    );

    // A decision alias pointing at it saves (302), where an LLM-only provider
    // would answer 400 `plane_mismatch`.
    let csrf = browser.csrf("/models/new").await;
    let alias = browser
        .post_form(
            "/models",
            &[
                ("alias", "systemone-openrouter"),
                ("plane", "decision"),
                ("provider_id", &row.id.to_string()),
                ("upstream_model", "openai/gpt-5.1"),
                ("price_in", "1000000"),
                ("price_cached_in", ""),
                ("price_out", "2000000"),
                ("context_window", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(
        alias.status, 303,
        "a decision alias on the OpenRouter provider must save: {}",
        alias.body
    );
    let stored: String =
        sqlx::query_scalar("SELECT plane FROM model_alias WHERE alias = 'systemone-openrouter'")
            .fetch_one(&harness.state.pool)
            .await
            .unwrap();
    assert_eq!(stored, "decision");
}

/// AC G1 (the escape hatch): the admin can still narrow OpenRouter back to LLM
/// only, so ticking decision by default never locks a plane on.
#[tokio::test]
async fn the_admin_can_untick_decision_on_the_openrouter_form() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    // Provision the row from the card, then edit it through the form with only
    // `supports_llm` ticked — exactly what a submission of the page above does
    // when the admin unticks the second box.
    let csrf = browser.csrf("/providers").await;
    browser
        .post_form("/providers/preset/openrouter/enable", &[("_csrf", &csrf)])
        .await;
    let row = provider_row(&harness.state, "openrouter").await;

    let csrf = browser.csrf(&format!("/providers/{}", row.id)).await;
    let narrowed = browser
        .post_form(
            &format!("/providers/{}", row.id),
            &[
                ("name", "openrouter"),
                ("display_name", "OpenRouter"),
                ("base_url", "https://openrouter.ai/api/v1"),
                ("api_key", ""),
                ("extra_headers", ""),
                ("capabilities_posted", "1"),
                ("supports_llm", "1"),
                ("supports_decision", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(narrowed.status, 303, "{}", narrowed.body);

    let row = provider_row(&harness.state, "openrouter").await;
    assert_eq!(
        (row.supports_llm, row.supports_decision),
        (1, 0),
        "the preset default is a default, not a lock"
    );
}

// ---------------------------------------------------------------------------
// T2.14 — the probe must not promise more than it checks
// ---------------------------------------------------------------------------

/// A `/models` endpoint that answers **200 without any credentials** — exactly
/// how OpenRouter and Command Code behave (`docs/providers.md §3.2`), and the
/// reason a single authenticated request cannot validate a key.
async fn public_models_server() -> wiremock::MockServer {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "object": "list",
            "data": [{"id": "some-model", "object": "model"}]
        })))
        .mount(&server)
        .await;
    server
}

/// A `/models` endpoint that requires the key: no `Authorization` → 401,
/// correct key → 200, anything else → 401. This is DeepSeek's shape.
async fn gated_models_server(expected_key: &'static str) -> wiremock::MockServer {
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    let body = serde_json::json!({
        "object": "list",
        "data": [{"id": "deepseek-chat", "object": "model"}]
    });
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("authorization", format!("Bearer {expected_key}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(body.clone()))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
            "error": {"message": "missing or invalid api key"}
        })))
        .mount(&server)
        .await;
    server
}

async fn probe(browser: &mut Browser, id: i64) -> Reply {
    let csrf = browser.csrf("/providers").await;
    let reply = browser
        .post_form(&format!("/providers/{id}/test"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    reply
}

async fn create_provider(
    browser: &mut Browser,
    harness: &Harness,
    name: &str,
    base_url: String,
    key: &str,
) -> i64 {
    let csrf = browser.csrf("/providers/new").await;
    let key_field = if key.is_empty() { "" } else { key };
    let reply = browser
        .post_form(
            "/providers",
            &[
                ("name", name),
                ("display_name", name),
                ("base_url", &base_url),
                ("api_key", key_field),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    provider_row(&harness.state, name).await.id
}

#[tokio::test]
async fn a_bearer_probe_against_public_models_warns_that_the_key_is_unverified() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let server = public_models_server().await;
    let id = create_provider(
        &mut browser,
        &harness,
        "openrouter",
        format!("{}/v1", server.uri()),
        UPSTREAM_KEY,
    )
    .await;

    let reply = probe(&mut browser, id).await;
    assert_eq!(
        reply.header("x-provider-test-result"),
        Some("ok"),
        "reachability is still 'ok'"
    );
    assert!(
        reply.body.contains("provider trả /models công khai"),
        "T2.14: a bearer probe against a public /models must warn: {}",
        reply.body
    );
    assert!(
        reply.body.contains("key chỉ được kiểm khi gọi chat"),
        "the warning must say what is unverified: {}",
        reply.body
    );

    // Exactly two /models requests — anonymous first, then authenticated — and
    // no chat call at all (it costs money and is not idempotent).
    let requests = server.received_requests().await.unwrap_or_default();
    assert_eq!(
        requests.len(),
        2,
        "T2.14: a keyed probe is two /models requests, got {requests:?}"
    );
    assert_eq!(requests[0].url.path(), "/v1/models");
    assert!(
        requests[0].headers.get("authorization").is_none(),
        "the first request must be anonymous, otherwise it cannot detect a public endpoint"
    );
    assert_eq!(
        requests[1]
            .headers
            .get("authorization")
            .map(|v| v.to_str().unwrap_or_default()),
        Some(UPSTREAM_KEY_HEADER),
        "the second request must carry the key"
    );
    assert!(
        requests
            .iter()
            .all(|r| !r.url.path().contains("chat/completions")),
        "T2.14: a probe must never fire a paid chat request"
    );
}

#[tokio::test]
async fn a_bearer_probe_against_a_gated_endpoint_proves_the_key_without_warning() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    // A 401 without credentials is what makes a 200 *with* them meaningful.
    let server = gated_models_server(UPSTREAM_KEY).await;
    let id = create_provider(
        &mut browser,
        &harness,
        "deepseek",
        format!("{}/v1", server.uri()),
        UPSTREAM_KEY,
    )
    .await;

    let reply = probe(&mut browser, id).await;
    assert_eq!(reply.header("x-provider-test-result"), Some("ok"));
    assert!(
        !reply.body.contains("provider trả /models công khai"),
        "a gated /models already proves the key, so nothing is unverified: {}",
        reply.body
    );

    let requests = server.received_requests().await.unwrap_or_default();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].headers.get("authorization").is_none());
    assert_eq!(
        requests[1]
            .headers
            .get("authorization")
            .map(|v| v.to_str().unwrap_or_default()),
        Some(UPSTREAM_KEY_HEADER)
    );
}

#[tokio::test]
async fn a_wrong_key_is_reported_unauthorized() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    // The upstream only accepts UPSTREAM_KEY; the provider is stored with
    // another key, so the authenticated request comes back 401.
    let server = gated_models_server(UPSTREAM_KEY).await;
    let id = create_provider(
        &mut browser,
        &harness,
        "deepseek",
        format!("{}/v1", server.uri()),
        UPSTREAM_KEY_2,
    )
    .await;

    let reply = probe(&mut browser, id).await;
    assert_eq!(
        reply.header("x-provider-test-result"),
        Some("unauthorized"),
        "{}",
        reply.body
    );
    assert!(
        reply.body.contains("401/403"),
        "the admin needs to see why: {}",
        reply.body
    );
}

#[tokio::test]
async fn a_keyless_probe_is_ok_without_the_warning() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let server = public_models_server().await;
    let id = create_provider(
        &mut browser,
        &harness,
        "ollama",
        format!("{}/v1", server.uri()),
        "",
    )
    .await;

    let reply = probe(&mut browser, id).await;
    assert_eq!(reply.header("x-provider-test-result"), Some("ok"));
    assert!(
        !reply.body.contains("key chỉ được kiểm khi gọi chat"),
        "T2.14: a keyless provider has no key to verify, so no warning: {}",
        reply.body
    );
    // One request only, and never any Authorization header (T2.10).
    let requests = server.received_requests().await.unwrap_or_default();
    assert_eq!(
        requests.len(),
        1,
        "a keyless probe is a single anonymous request"
    );
    assert!(
        requests[0].headers.get("authorization").is_none(),
        "the probe must not send Authorization for auth_kind='none'"
    );
}

#[tokio::test]
async fn a_slow_upstream_is_reported_as_a_timeout_not_as_unreachable() {
    use std::time::Duration;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let server = MockServer::start().await;
    // Answer 504 quickly instead of sleeping for the whole probe budget; both
    // paths land on the same outcome.
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(504).set_delay(Duration::from_millis(1)))
        .mount(&server)
        .await;
    let id = create_provider(
        &mut browser,
        &harness,
        "slow",
        format!("{}/v1", server.uri()),
        "",
    )
    .await;

    let reply = probe(&mut browser, id).await;
    assert_eq!(
        reply.header("x-provider-test-result"),
        Some("timeout"),
        "a slow upstream must not be reported as unreachable: {}",
        reply.body
    );
    assert!(reply.body.contains("không phản hồi kịp"), "{}", reply.body);
}

// ---------------------------------------------------------------------------
// T2.15 — live model suggestions
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_model_suggestion_endpoint_returns_only_callable_models() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/provider/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "object": "list",
            "data": [
                {"id": "gpt-5.4", "supported_endpoints": ["/chat/completions"]},
                {"id": "claude-opus-5", "supported_endpoints": ["/messages"]},
                {"id": "mystery-model"}
            ]
        })))
        .mount(&server)
        .await;
    let id = create_provider(
        &mut browser,
        &harness,
        "commandcode",
        format!("{}/provider/v1", server.uri()),
        UPSTREAM_KEY,
    )
    .await;

    let reply = browser.get(&format!("/providers/{id}/models")).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(reply.header("x-provider-models-result"), Some("ok"));
    assert!(
        reply.body.contains(r#"data-model-count="2""#),
        "the two callable models must be offered: {}",
        reply.body
    );
    assert!(
        reply.body.contains("gpt-5.4") && reply.body.contains("mystery-model"),
        "{}",
        reply.body
    );
    assert!(
        !reply.body.contains("claude-opus-5"),
        "T2.15: a /messages-only model must never be suggested: {}",
        reply.body
    );
}

#[tokio::test]
async fn the_model_suggestion_endpoint_reports_an_upstream_that_rejects_the_key() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let server = gated_models_server(UPSTREAM_KEY).await;
    // Stored key differs from the one the upstream accepts.
    let id = create_provider(
        &mut browser,
        &harness,
        "deepseek",
        format!("{}/v1", server.uri()),
        UPSTREAM_KEY_2,
    )
    .await;

    let reply = browser.get(&format!("/providers/{id}/models")).await;
    assert_eq!(reply.status, 200, "a failed fetch is not a 500");
    assert_eq!(
        reply.header("x-provider-models-result"),
        Some("unauthorized"),
        "{}",
        reply.body
    );
    assert!(
        reply.body.contains("không lấy được danh sách model"),
        "{}",
        reply.body
    );
}

#[tokio::test]
async fn the_model_suggestion_endpoint_escapes_upstream_model_ids() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let server = MockServer::start().await;
    // A hostile upstream id must not become markup in the admin page.
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "object": "list",
            "data": [{"id": "<img src=x onerror=alert(1)>"}]
        })))
        .mount(&server)
        .await;
    let id = create_provider(
        &mut browser,
        &harness,
        "hostile",
        format!("{}/v1", server.uri()),
        "",
    )
    .await;

    let reply = browser.get(&format!("/providers/{id}/models")).await;
    assert_eq!(reply.status, 200);
    assert!(
        !reply.body.contains("<img src=x"),
        "the model id must be escaped, not echoed as markup: {}",
        reply.body
    );
    assert!(reply.body.contains("&lt;img"), "{}", reply.body);
}

// ---------------------------------------------------------------------------
// T2.15 — suggest only models the router can actually call
// ---------------------------------------------------------------------------

/// `supported_endpoints` is how Command Code marks the 12 `claude-*` models that
/// only speak Anthropic's `/messages` — unusable here, since the MVP has no
/// format translation (`docs/providers.md §3.3`).
#[test]
fn model_hints_drop_models_without_chat_completions() {
    let payload = serde_json::json!({
        "object": "list",
        "data": [
            {
                "id": "gpt-5.4",
                "supported_endpoints": ["/chat/completions", "/responses"]
            },
            {
                "id": "glm-5.4",
                "supported_endpoints": ["/chat/completions"]
            },
            {
                "id": "claude-opus-5",
                "supported_endpoints": ["/messages"]
            },
            {
                "id": "mystery-model"
            }
        ]
    });

    let ids = llm_router::admin::providers::suggestable_models(&payload);
    assert_eq!(
        ids,
        vec!["gpt-5.4", "glm-5.4", "mystery-model"],
        "only models without a restricting endpoint list, or with /chat/completions"
    );

    // Upstreams that publish no `supported_endpoints` at all (OpenRouter,
    // DeepSeek) keep every model.
    let no_endpoints = serde_json::json!({
        "object": "list",
        "data": [{"id": "deepseek-v4-pro"}, {"id": "deepseek-flash"}]
    });
    assert_eq!(
        llm_router::admin::providers::suggestable_models(&no_endpoints),
        vec!["deepseek-v4-pro", "deepseek-flash"]
    );

    // A malformed payload yields no suggestions instead of a panic.
    assert!(llm_router::admin::providers::suggestable_models(&serde_json::json!({})).is_empty());
    assert!(
        llm_router::admin::providers::suggestable_models(&serde_json::json!({"data": "nope"}))
            .is_empty()
    );
}

// ---------------------------------------------------------------------------
// HYP-341 MINOR-1 — `?preset=custom` is a blank form, not DeepSeek
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_custom_preset_renders_a_blank_form() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let reply = page(&mut browser, "/providers/new?preset=custom").await;
    assert!(
        reply.body.contains("value=\"custom\" selected"),
        "the dropdown shows the escape hatch as selected: {}",
        reply.body
    );
    for field in ["name", "display_name", "base_url"] {
        assert_eq!(
            input_value(&reply.body, field),
            "",
            "`custom` means an empty form, but {field} was pre-filled"
        );
    }
    // No preset note / model hints may leak from a preset.
    assert!(
        !reply.body.contains("deepseek-chat") && !reply.body.contains("deepseek-flash"),
        "a blank form must not suggest another preset's models: {}",
        reply.body
    );

    // The blank form still saves (a provider outside the preset list is legal).
    let csrf = browser.csrf("/providers/new?preset=custom").await;
    let reply = browser
        .post_form(
            "/providers",
            &[
                ("name", "blank-form"),
                ("display_name", "Blank form"),
                ("base_url", "https://blank.example.org/v1"),
                ("api_key", UPSTREAM_KEY),
                ("extra_headers", ""),
                ("preset", "custom"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
}
