//! HYP-400 — the model catalogue behind `GET /providers/{id}/models`.
//!
//! The old fragment printed model ids as chips. It now prints a table of the
//! seven fields an admin needs to pick a model (id, name, context, max output,
//! the three prices, modality) plus a `free` badge and a server-side
//! `chỉ model free` toggle — the feature the user asked for on 07/12.
//!
//! Everything here runs against the pinned fixture
//! `tests/fixtures/openrouter_models.json` (trimmed from a real
//! `GET https://openrouter.ai/api/v1/models`, 08/12/2026, 471 models / 933 KB)
//! served by wiremock: **no test touches the network**, and prices/context
//! lengths in the assertions are the upstream's own numbers.
//!
//! Covered: AC-2 (free filter + count line, 15/471 today), AC-3 (`×1e12`
//! conversion, `-1` → "biến động", never counted as free), AC-4 (missing fields
//! are `—`, not `0`), AC-5 (free by pricing, not by the `:free` suffix), AC-6
//! (`data-model-count` still there for the alias form), AC-7 (outcomes and
//! escaping unchanged).

mod common;

use common::*;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// The fixture as the upstream sends it.
const FIXTURE: &str = include_str!("fixtures/openrouter_models.json");

/// The pinned payload holds 473 rows; one of them publishes only
/// `supported_endpoints: ["/messages"]`, so **472** are callable — the number
/// the panel must state. 15 are free (`prompt == 0 && completion == 0`) and 9
/// carry the `-1` variable price. Asserting the exact numbers is what makes a
/// regression in the free/priced logic visible.
const REAL_TOTAL: usize = 472;
const REAL_FREE: usize = 15;
const REAL_VARIABLE: usize = 9;
const REAL_PAGES: usize = REAL_TOTAL.div_ceil(50);

const UPSTREAM_KEY: &str = "sk-upstream-FIXTURE-9f2c1b4a7d3e";

/// A provider row pointing at a wiremock server that answers `/v1/models` with
/// the fixture.
///
/// The server is **returned**, not dropped: `MockServer` shuts down on drop, and
/// a caller that let it fall out of scope here would see a dead upstream and an
/// `unreachable` badge — which would make the paging assertions pass or fail on
/// a race instead of on the parser.
async fn provider_with_fixture(
    harness: &Harness,
    browser: &mut Browser,
    name: &str,
) -> (i64, MockServer) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_string(FIXTURE))
        .mount(&server)
        .await;
    let id = create_provider(
        browser,
        harness,
        name,
        format!("{}/v1", server.uri()),
        UPSTREAM_KEY,
    )
    .await;
    (id, server)
}

async fn create_provider(
    browser: &mut Browser,
    harness: &Harness,
    name: &str,
    base_url: String,
    key: &str,
) -> i64 {
    let csrf = browser.csrf("/providers/new").await;
    let reply = browser
        .post_form(
            "/providers",
            &[
                ("name", name),
                ("display_name", name),
                ("base_url", &base_url),
                ("api_key", key),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 302, "{}", reply.body);
    provider_row(&harness.state, name).await.id
}

/// Count the `data-model="…"` rows in the fragment.
fn row_count(html: &str) -> usize {
    html.matches("class=\"model-row\"").count()
}

/// The `model-rows` slice of the fragment, so a badge assertion cannot be
/// satisfied by the footnote.
fn rows_slice(html: &str) -> &str {
    let start = html.find("model-rows").unwrap_or_else(|| {
        panic!("the fragment has no model rows: {html}");
    });
    &html[start..]
}

/// Walk the pages until the row for `needle` shows up, returning that page.
///
/// The fixture keeps the upstream's own ordering, so `openai/gpt-5.4` is not on
/// page 1 — and asserting a hard-coded page number would break the day the
/// fixture is refreshed. Walking also proves the pager really reaches every row.
async fn page_with(browser: &mut Browser, provider_id: i64, needle: &str) -> String {
    for page in 1..=REAL_PAGES {
        let query = if page == 1 {
            String::new()
        } else {
            format!("?page={page}")
        };
        let reply = browser
            .get(&format!("/providers/{provider_id}/models{query}"))
            .await;
        assert_eq!(reply.status, 200, "page {page}: {}", reply.body);
        if reply.body.contains(needle) {
            return reply.body;
        }
    }
    panic!("no page of {REAL_PAGES} contains {needle}");
}

#[tokio::test]
async fn the_fragment_prints_every_field_the_admin_needs() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (id, _server) = provider_with_fixture(&harness, &mut browser, "openrouter").await;

    let reply = browser.get(&format!("/providers/{id}/models")).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(reply.header("x-provider-models-result"), Some("ok"));

    // gpt-5.4: pricing 0.0000025 / 0.000015 / 0.00000025 USD per token,
    // context 1 050 000, max output 128 000. It sits deep in the upstream
    // ordering, which is what the pager is for.
    let body = page_with(&mut browser, id, "openai/gpt-5.4").await;
    assert!(
        body.contains("data-model=\"openai/gpt-5.4\""),
        "the model id must be a row: {body}"
    );
    assert!(
        body.contains("1\u{202f}050\u{202f}000"),
        "context length must be printed with thousands separators: {body}"
    );
    assert!(
        body.contains("128\u{202f}000"),
        "max output tokens must be printed: {body}"
    );
    assert!(
        body.contains("2\u{202f}500\u{202f}000 (2.5)"),
        "price in = 0.0000025 USD/token × 1e12 micro-USD/1M: {body}"
    );
    assert!(
        body.contains("15\u{202f}000\u{202f}000 (15)"),
        "price out: {body}"
    );
    assert!(
        body.contains("250\u{202f}000 (0.25)"),
        "cached price: {body}"
    );
    assert!(
        body.contains("OpenAI: GPT-5.4"),
        "the upstream display name: {body}"
    );
    // The count line is `hiển thị N/M`, and `data-model-count` keeps the
    // contract `tests/presets.rs` asserts on the alias form.
    assert!(
        body.contains(&format!("data-model-count=\"{REAL_TOTAL}\"")),
        "the unfiltered count must be on the root element: {body}"
    );
    assert!(
        body.contains(&format!("hiển thị 50/{REAL_TOTAL}")),
        "a 472-model upstream is paged, and the cut is stated: {body}"
    );
    // `data-model-count` is the post-filter count (all 472 here) while this page
    // printed 50 rows — the distinction the pager needs.
    assert!(body.contains("data-model-page-rows=\"50\""), "{body}");
}

#[tokio::test]
async fn the_free_toggle_filters_server_side_and_states_the_count() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (id, _server) = provider_with_fixture(&harness, &mut browser, "openrouter").await;

    let all = browser.get(&format!("/providers/{id}/models")).await;
    assert!(
        all.body.contains("Chỉ model free"),
        "the toggle offers the free filter: {}",
        all.body
    );
    assert!(
        all.body
            .contains(&format!("data-model-total=\"{REAL_TOTAL}\"")),
        "{}",
        all.body
    );

    let free = browser.get(&format!("/providers/{id}/models?free=1")).await;
    assert_eq!(free.header("x-provider-models-result"), Some("ok"));
    assert!(
        free.body
            .contains(&format!("data-model-count=\"{REAL_FREE}\"")),
        "the fixture has exactly {REAL_FREE} free models today: {}",
        free.body
    );
    assert!(
        free.body
            .contains(&format!("hiển thị {REAL_FREE}/{REAL_TOTAL}")),
        "the count line states N/M: {}",
        free.body
    );
    assert!(
        free.body.contains("Chỉ model free") || free.body.contains("Bỏ lọc free"),
        "the toggle flips: {}",
        free.body
    );
    // A free model without the `:free` suffix must be there; a variable-priced
    // auto router and a paid model must not.
    assert!(
        free.body.contains("stealth/tinsel-alpha"),
        "a free model whose id has no `:free` suffix must survive the filter: {}",
        free.body
    );
    assert!(
        !free.body.contains("openrouter/auto"),
        "AC-3: a variable-priced model must not appear when only free is shown: {}",
        free.body
    );
    assert!(
        !free.body.contains("openai/gpt-5.4"),
        "a paid model must not appear when only free is shown: {}",
        free.body
    );
}

#[tokio::test]
async fn free_is_decided_by_pricing_and_variable_prices_are_not_numbers() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (id, _server) = provider_with_fixture(&harness, &mut browser, "openrouter").await;

    // `scaledown/summarize` has completion "0" with prompt > 0 → not free.
    let summarize_page = page_with(&mut browser, id, "scaledown/summarize").await;
    let summarize = summarize_page
        .split("class=\"model-row\"")
        .find(|chunk| chunk.contains("scaledown/summarize"))
        .expect("scaledown/summarize is in the fixture");
    assert!(
        !summarize.contains(">free<"),
        "AC-5: a zero completion price alone is not a free model: {summarize}"
    );

    // `openrouter/auto` prices are "-1": printed as "biến động", with no number.
    let auto_page = page_with(&mut browser, id, "openrouter/auto").await;
    let auto = auto_page
        .split("class=\"model-row\"")
        .find(|chunk| chunk.contains("openrouter/auto"))
        .expect("openrouter/auto is in the fixture");
    assert!(
        auto.contains("biến động"),
        "AC-3: a `-1` price is a variable price: {auto}"
    );
    assert!(
        !auto.contains("-1\u{202f}000\u{202f}000"),
        "a `-1` price must never be converted to a number: {auto}"
    );
    assert!(
        !auto.contains(">free<"),
        "a variable price is not free: {auto}"
    );

    // And every variable-priced row in the payload is marked, on every page.
    let mut variable = 0;
    for page in 1..=REAL_PAGES {
        let reply = browser
            .get(&format!("/providers/{id}/models?page={page}"))
            .await;
        variable += reply
            .body
            .split("class=\"model-row\"")
            .skip(1)
            .filter(|row| row.contains(">biến động</span>"))
            .count();
    }
    assert_eq!(
        variable, REAL_VARIABLE,
        "the fixture pins {REAL_VARIABLE} variable-priced models, and every one \
         of them must be marked — a missed mark would show a converted number"
    );
}

#[tokio::test]
async fn missing_fields_are_dashes_not_zeroes() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (id, _server) = provider_with_fixture(&harness, &mut browser, "openrouter").await;

    // `openrouter/free` publishes `max_completion_tokens: null`; 7 models in the
    // pinned payload have no output cap at all.
    let reply = browser.get(&format!("/providers/{id}/models?page=1")).await;
    assert_eq!(reply.status, 200);

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "object": "list",
            "data": [{
                "id": "bare-model",
                "pricing": {"prompt": "0.0000005"},
                "top_provider": {"max_completion_tokens": null}
            }]
        })))
        .mount(&server)
        .await;
    let bare = create_provider(
        &mut browser,
        &harness,
        "bare",
        format!("{}/v1", server.uri()),
        UPSTREAM_KEY,
    )
    .await;
    let reply = browser.get(&format!("/providers/{bare}/models")).await;
    assert_eq!(reply.status, 200);
    let row = rows_slice(&reply.body);
    assert!(
        row.contains("—"),
        "AC-4: a missing context/output/name is a dash: {}",
        reply.body
    );
    assert!(
        !row.contains(">0<"),
        "a missing field must not be printed as 0: {}",
        reply.body
    );
    assert!(
        !reply.body.contains(">free<"),
        "an incompletely priced model is not free: {}",
        reply.body
    );
}

#[tokio::test]
async fn a_messages_only_model_is_never_listed() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (id, _server) = provider_with_fixture(&harness, &mut browser, "openrouter").await;

    // The two synthetic rows sit at the end of the fixture, so scan every page:
    // "not on page 1" would pass even if the filter were broken.
    let mut escaped = false;
    for page in 1..=REAL_PAGES {
        let reply = browser
            .get(&format!("/providers/{id}/models?page={page}"))
            .await;
        assert!(
            !reply.body.contains("anthropic-only/claude-test"),
            "AC-7: a model that only speaks /messages cannot be called by this              router, so it must never be listed: {}",
            reply.body
        );
        assert!(
            !reply.body.contains("<img src=x"),
            "AC-7: a hostile model id must be escaped, not echoed as markup: {}",
            reply.body
        );
        escaped |= reply.body.contains("&lt;img");
    }
    assert!(
        escaped,
        "the fixture's hostile id is still a row — it must appear escaped"
    );
}

#[tokio::test]
async fn the_pager_walks_a_large_catalogue_without_losing_rows() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (id, _server) = provider_with_fixture(&harness, &mut browser, "openrouter").await;

    let first = browser.get(&format!("/providers/{id}/models")).await;
    assert_eq!(row_count(&first.body), 50, "one page is 50 rows");
    assert!(
        first.body.contains(&format!("trang 1/{REAL_PAGES}")),
        "{}",
        first.body
    );

    let last_page = REAL_PAGES;
    let last = browser
        .get(&format!("/providers/{id}/models?page={last_page}"))
        .await;
    assert_eq!(
        row_count(&last.body),
        REAL_TOTAL - (last_page - 1) * 50,
        "the last page holds the remainder, not a silently dropped tail"
    );
    assert!(
        last.body
            .contains(&format!("trang {last_page}/{REAL_PAGES}")),
        "{}",
        last.body
    );

    // Every row is reachable: the union of the pages is the whole catalogue.
    let mut seen = 0;
    for page in 1..=REAL_PAGES {
        let reply = browser
            .get(&format!("/providers/{id}/models?page={page}"))
            .await;
        seen += row_count(&reply.body);
    }
    assert_eq!(seen, REAL_TOTAL, "paging must not lose or repeat rows");

    // A page past the end clamps instead of rendering an empty table.
    let clamped = browser
        .get(&format!("/providers/{id}/models?page=99"))
        .await;
    assert_eq!(row_count(&clamped.body), REAL_TOTAL - (last_page - 1) * 50);
    assert!(
        clamped
            .body
            .contains(&format!("trang {last_page}/{REAL_PAGES}")),
        "{}",
        clamped.body
    );
}

#[tokio::test]
async fn the_provider_page_offers_the_model_panel() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (id, _server) = provider_with_fixture(&harness, &mut browser, "openrouter").await;

    let page = browser.get(&format!("/providers/{id}")).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains("id=\"provider-models\""),
        "the provider page must have the model panel target: {}",
        page.body
    );
    assert!(
        page.body.contains(&format!("/providers/{id}/models")),
        "and a button that hits the endpoint for this provider: {}",
        page.body
    );
    // The panel is lazy: the page load itself must not have fetched /models.
    assert!(
        !page.body.contains("data-model-count"),
        "the panel is filled by a click, not by the page render: {}",
        page.body
    );

    // `/providers/new` has no provider yet, so no panel.
    let blank = browser.get("/providers/new?preset=custom").await;
    assert!(
        !blank.body.contains("id=\"provider-models\""),
        "a provider that does not exist yet has no model panel: {}",
        blank.body
    );
}

#[tokio::test]
async fn a_failing_upstream_keeps_the_documented_outcomes() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let id = create_provider(
        &mut browser,
        &harness,
        "rejecting",
        format!("{}/v1", server.uri()),
        UPSTREAM_KEY,
    )
    .await;

    let reply = browser.get(&format!("/providers/{id}/models")).await;
    assert_eq!(reply.status, 200, "a failed fetch is not a 500");
    assert_eq!(
        reply.header("x-provider-models-result"),
        Some("unauthorized")
    );
    assert!(
        reply.body.contains("không lấy được danh sách model"),
        "the failure badge text is a contract (presets.rs): {}",
        reply.body
    );
    assert!(
        reply.body.contains("data-result=\"unauthorized\""),
        "{}",
        reply.body
    );
    // A failed fetch never leaks the upstream key.
    assert!(
        !reply.body.contains(UPSTREAM_KEY),
        "the upstream key must never reach the fragment: {}",
        reply.body
    );
}

/// The body of every rule whose selector list starts with `selector`.
fn rules_for<'a>(css: &'a str, selector: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(rel) = css[from..].find(selector) {
        let at = from + rel;
        // `selector` must start a selector, not sit inside a longer identifier.
        let starts_rule = at == 0
            || matches!(
                css.as_bytes()[at - 1],
                b'\n' | b'}' | b',' | b' ' | b'\t' | b'\r'
            );
        let body = if starts_rule {
            css[at..].find('{').map(|i| at + i)
        } else {
            None
        };
        match body {
            Some(open) => {
                let mut depth = 0usize;
                let mut end = css.len();
                for (i, ch) in css[open..].char_indices() {
                    match ch {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                end = open + i + 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                out.push(&css[open..end]);
                from = end;
            }
            None => from = at + selector.len(),
        }
    }
    out
}

/// HYP-400, found on the 360/768/1440px screenshots rather than in Rust: the
/// seven-column catalogue overflowed its own grid. Two causes, both invisible
/// to a markup test —
///
///  * a grid/flex child defaults to `min-width: auto` (its min-content width),
///    so a long `vendor/model:free` id widened its track past the container and
///    `overflow-x: hidden` on `.model-rows` then **clipped** the last column;
///  * `.model-pick` is a `<button>`, and the global `button { white-space:
///    nowrap }` kept the id on one unbreakable line even after the track could
///    shrink (measured 205px of text in a 161px cell, 31 of 50 rows).
///
/// The layout contract is the served stylesheet, so pin it there (same approach
/// as `tests/providers_list_grid.rs`).
#[tokio::test]
async fn the_catalogue_layout_lets_every_cell_shrink_and_wrap() {
    let harness = Harness::start().await;
    let mut browser = harness.client();
    let css = browser.get("/static/app.css").await;
    assert_eq!(css.status, 200);

    let children = rules_for(&css.body, ".model-row > *").join("\n");
    assert!(
        children.contains("min-width: 0"),
        "every cell may shrink below its content width: {children}"
    );

    let pick = rules_for(&css.body, ".model-pick").join("\n");
    assert!(
        pick.contains("white-space: normal"),
        "the id button must escape the global `button {{ white-space: nowrap }}`: {pick}"
    );
    assert!(
        pick.contains("min-width: 0"),
        "and it may shrink inside its track: {pick}"
    );

    // The CTO pinned the layout split: a table from 768px up, cards below.
    // Shrinking cells is what makes the table actually fit at 768px, so the
    // breakpoint must stay exactly there rather than creep upward.
    assert!(
        css.body.contains("@media (max-width: 767px)"),
        "the catalogue stacks below 768px (CTO ruling)"
    );
    assert!(
        !css.body
            .contains("@media (max-width: 1023px) {\n  .model-row"),
        "and not at an invented, higher breakpoint"
    );
}
