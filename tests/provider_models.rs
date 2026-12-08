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

/// CTO D2 of HYP-400. The fragment has two mount points: the alias form has an
/// `#upstream_model` input to fill, the provider panel does not. The old markup
/// rendered a `<button class="model-pick">` with
/// `onclick="…getElementById('upstream_model')…"` in **both**, so on the provider
/// panel — the primary surface of AC-1 — the control advertised "Điền model này
/// vào ô Model upstream" in its tooltip, drew a pointer cursor and took a tab
/// stop, then silently did nothing. Assert both halves, and that the toggle
/// keeps the flag so a click cannot turn the buttons back into text.
#[tokio::test]
async fn a_model_id_is_clickable_only_where_the_field_it_fills_exists() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (id, _server) = provider_with_fixture(&harness, &mut browser, "openrouter").await;

    // The provider page itself has no `#upstream_model` — that is the premise.
    let panel = browser.get(&format!("/providers/{id}")).await;
    assert!(
        !panel.body.contains("id=\"upstream_model\""),
        "premise: the provider form has no upstream_model field: {}",
        panel.body
    );

    // Provider panel (no `pick`): plain text, no affordance, no dead onclick.
    let plain = browser.get(&format!("/providers/{id}/models")).await.body;
    let plain_rows = rows_slice(&plain);
    assert!(
        !plain_rows.contains("<button"),
        "the provider panel must not render a button that fills nothing: {plain_rows}"
    );
    assert!(
        !plain.contains("Điền model này vào ô Model upstream"),
        "and must not advertise the action in a tooltip: {plain}"
    );
    assert!(
        !plain.contains("upstream_model"),
        "no dangling reference to a field that is not on this page: {plain}"
    );
    assert!(
        plain_rows.contains("model-pick is-static"),
        "the id is still printed, just as text: {plain_rows}"
    );
    // The panel's links must not carry the alias-form flag either.
    assert!(
        !plain.contains("pick=1"),
        "the panel's toggle/pager stay on the panel's terms: {plain}"
    );

    // Alias form (`?pick=1`): a real button, and the links keep the flag.
    let pick = browser
        .get(&format!("/providers/{id}/models?pick=1"))
        .await
        .body;
    let pick_rows = rows_slice(&pick);
    assert!(
        pick_rows.contains("<button type=\"button\" class=\"model-pick\""),
        "the alias form keeps the fillable button: {pick_rows}"
    );
    assert!(
        pick.contains("Điền model này vào ô Model upstream"),
        "with its tooltip, which is now true: {pick}"
    );
    assert!(
        pick.contains("pick=1"),
        "the toggle/pager on the alias form must preserve pick=1, or the first \
         click silently turns every button back into text: {pick}"
    );
    // The real invariant, on every state: when the fragment is pickable, **every**
    // link it prints keeps `pick=1`. A single one that drops it silently turns
    // the alias form's buttons back into text after one click.
    for query in ["?pick=1", "?pick=1&free=1", "?pick=1&page=2"] {
        let body = browser
            .get(&format!("/providers/{id}/models{query}"))
            .await
            .body;
        let hrefs: Vec<&str> = body
            .split("href=\"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .collect();
        assert!(
            !hrefs.is_empty(),
            "the fragment prints links ({query}): {body}"
        );
        for href in hrefs {
            assert!(
                href.contains("pick=1"),
                "every link keeps pick=1, `{href}` does not ({query}): {body}"
            );
        }
    }
}

/// CTO D3 of HYP-400: AC-3's third clause — "a price above
/// `MAX_PRICE_MICRO_PER_MTOK` must not break the form" — was claimed but never
/// asserted. The catalogue is display-only (it never writes into an alias price
/// input), so the honest assertion is: an above-ceiling price is printed as a
/// number, is **not** clamped into a lie, is **not** prefilled anywhere, and
/// every cell keeps `overflow-wrap: anywhere` so the wide string wraps.
#[tokio::test]
async fn an_above_ceiling_price_is_printed_and_never_written_into_the_form() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let server = MockServer::start().await;
    // $0.002/token = 2e9 micro-USD per 1M tokens — 2× the 1e9 ceiling.
    let payload = r#"{"object":"list","data":[{
        "id":"expensive/model-x",
        "name":"Expensive X",
        "context_length":200000,
        "top_provider":{"max_completion_tokens":8192},
        "pricing":{"prompt":"0.002","completion":"0.004","input_cache_read":"0.001"},
        "architecture":{"modality":"text->text"}
    }]}"#;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_string(payload))
        .mount(&server)
        .await;
    let id = create_provider(
        &mut browser,
        &harness,
        "expensive",
        format!("{}/v1", server.uri()),
        UPSTREAM_KEY,
    )
    .await;

    let body = browser
        .get(&format!("/providers/{id}/models?pick=1"))
        .await
        .body;

    let ceiling = llm_router::admin::models::MAX_PRICE_MICRO_PER_MTOK;
    // The displayed number is derived from the AC's own rule: usd/token × 1e12.
    let expected_in = 2_000_000_000_i64; // 0.002 × 1e12
    assert!(
        expected_in > ceiling,
        "the fixture must actually exceed the ceiling ({expected_in} vs {ceiling})"
    );
    // `thousands()` groups with U+202F NARROW NO-BREAK SPACE and the cell adds
    // the USD/1M-token echo in parentheses: `2 000 000 000 (2000)`.
    let grouped = "2\u{202F}000\u{202F}000\u{202F}000";
    assert!(
        body.contains(grouped),
        "the above-ceiling price is printed as its true value, not clamped or \
         dropped: {body}"
    );
    assert!(
        body.contains(&format!("{grouped} (2000)")),
        "with the USD/1M-token echo, so the admin can read the scale: {body}"
    );
    assert!(
        !body.contains("vượt mức tối đa"),
        "the catalogue never raises the alias form's validation error — it is \
         not a form: {body}"
    );
    // The panel is on the provider page; nothing here may prefill an alias price.
    let panel = browser.get(&format!("/providers/{id}")).await;
    assert!(
        !panel.body.contains("value=\"2000000000\""),
        "the provider page must not prefill an alias price field: {}",
        panel.body
    );

    // "không tràn" is the other half of the clause: the wide number must be able
    // to wrap instead of pushing the row past the container. `.model-cell` is
    // where a price lands, so pin the rule that breaks the line.
    let css = include_str!("../src/static/app.css");
    let cell = rules_for(css, ".model-cell")
        .into_iter()
        .find(|rule| rule.contains("width"))
        .or_else(|| rules_for(css, ".model-cell").into_iter().next())
        .expect("CSS has a `.model-cell` rule");
    assert!(
        cell.contains("overflow-wrap: anywhere"),
        "an above-ceiling price must be able to break mid-number, or a cell \
         12 digits wide overflows its column: {cell}"
    );
    assert!(
        cell.contains("min-width: 0"),
        "and the cell must be allowed to shrink below its content: {cell}"
    );
}
