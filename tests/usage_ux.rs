//! `HYP-454` — the `/usage` page's three UX claims, asserted on the served markup:
//!
//!  1. the filter set is **collapsed by default** (a native `<details>` with no
//!     `open`), and the closed summary still says what is being filtered;
//!  2. the log table **does not load the whole history**: page 1 renders exactly
//!     `limit` rows plus one sentinel that asks for the next page, and that
//!     sentinel carries a cursor — never a full dump;
//!  3. clicking a row opens **one dialog** with that row's fields
//!     (`GET /usage/{request_id}/dialog`), and an unknown id is a `404` rather
//!     than a dialog full of blanks.
//!
//! What this file cannot prove is the browser half (the dialog really opening, the
//! sentinel really firing on scroll) — `app.js` and htmx do that, and it is
//! verified in a real browser on the handover. Everything asserted here is what
//! those scripts act on.

mod common;

use common::*;
use sqlx::Sqlite;

const NOW: i64 = 1_779_408_000_000;

/// Insert one `usage_log` row. Same shape as `tests/dashboard_usage.rs`: the page
/// is a read path, so a test owns every column it asserts on.
async fn insert<'e, E>(executor: E, request_id: &str, ts: i64, key_id: i64, alias: &str)
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    sqlx::query(
        "INSERT INTO usage_log (request_id, ts, client_key_id, key_label, alias, provider_name, \
             upstream_model, status_code, outcome, stream, prompt_tokens, completion_tokens, \
             cached_tokens, cost_micro_usd, latency_ms, ttft_ms, usage_source, created_at) \
         VALUES (?1, ?2, ?3, 'key-ux', ?4, 'deepseek', 'deepseek-chat', 200, 'ok', 1, 1000, 500, \
             200, 1234567, 900, 120, 'upstream', ?2)",
    )
    .bind(request_id)
    .bind(ts)
    .bind(key_id)
    .bind(alias)
    .execute(executor)
    .await
    .expect("usage row inserts");
}

/// Boot, log in, create one key, insert `count` rows one second apart.
async fn seeded(count: i64) -> (Harness, Browser, i64) {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("key-ux"))
        .await;
    let mut tx = harness.state.pool.begin().await.expect("tx");
    for index in 0..count {
        insert(
            &mut *tx,
            &format!("ux-{index:03}"),
            NOW - (count - 1 - index) * 1_000,
            key_id,
            "ds-flash",
        )
        .await;
    }
    tx.commit().await.expect("commit");
    (harness, browser, key_id)
}

fn data_request_ids(html: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for chunk in html.split("data-request-id=\"").skip(1) {
        if let Some(end) = chunk.find('"') {
            ids.push(chunk[..end].to_string());
        }
    }
    ids
}

fn count(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

/// The `href` of the sentinel row's no-JS fallback link, if there is one.
fn sentinel_href(html: &str) -> Option<String> {
    let start = html.find("tải thêm")?;
    let rest = &html[start..];
    let open = rest.find("href=\"")? + 6;
    let end = rest[open..].find('"')?;
    Some(rest[open..open + end].replace("&amp;", "&"))
}

// ---------------------------------------------------------------------------
// AC-1 — the filter panel is hidden until asked for
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_filter_panel_is_collapsed_until_opened_and_still_says_what_is_filtered() {
    let (_harness, mut browser, key_id) = seeded(3).await;

    let plain = browser.get("/usage").await;
    assert_eq!(plain.status, 200, "{}", plain.body);

    // One `<details>`, and nothing opens it on load.
    assert_eq!(
        count(&plain.body, "<details"),
        1,
        "one filter panel: {}",
        plain.body
    );
    assert!(
        !plain.body.contains("<details open")
            && !plain.body.contains("<details class=\"card mb-3\" open"),
        "the panel must be closed on load: {}",
        plain.body
    );
    assert!(
        plain.body.contains("<summary"),
        "the panel has a summary to open it: {}",
        plain.body
    );
    assert!(
        plain.body.contains("Không lọc"),
        "an unfiltered page says so: {}",
        plain.body
    );
    // The form is still there, just inside the collapsed panel — filter values
    // keep working with JS off.
    for field in [
        "name=\"from\"",
        "name=\"to\"",
        "name=\"key\"",
        "name=\"alias\"",
        "name=\"outcome\"",
        "name=\"stream\"",
        "name=\"limit\"",
        "name=\"missing\"",
    ] {
        assert!(
            plain.body.contains(field),
            "missing {field}: {}",
            plain.body
        );
    }

    // With a filter applied the panel stays closed, and the summary carries the
    // two things an operator needs: how many filters, and which ones.
    let filtered = browser
        .get(&format!("/usage?key={key_id}&alias=ds-flash&outcome=ok"))
        .await;
    assert_eq!(filtered.status, 200, "{}", filtered.body);
    assert!(
        !filtered.body.contains("<details open"),
        "applying a filter must not force the panel open: {}",
        filtered.body
    );
    assert!(
        filtered.body.contains("3 bộ lọc"),
        "the closed summary counts the filters: {}",
        filtered.body
    );
    assert!(
        filtered.body.contains("key key-ux")
            && filtered.body.contains("alias ds-flash")
            && filtered.body.contains("outcome ok"),
        "the closed summary names the filters: {}",
        filtered.body
    );
}

// ---------------------------------------------------------------------------
// AC-2 — the table loads by page, not the whole history
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_log_table_renders_one_page_and_asks_for_the_rest_with_a_cursor() {
    let (_harness, mut browser, _key_id) = seeded(120).await;

    let first = browser.get("/usage?limit=25").await;
    assert_eq!(first.status, 200, "{}", first.body);
    let page1 = data_request_ids(&first.body);
    assert_eq!(
        page1.len(),
        25,
        "page 1 renders exactly one page, not the 120 rows in the log: {}",
        first.body
    );
    assert_eq!(
        page1.first().map(String::as_str),
        Some("ux-119"),
        "newest first"
    );

    // The running total is on screen from page 1, and it is the rows on screen —
    // not a `COUNT` of the table (the page's statement budget forbids that).
    assert!(
        first
            .body
            .contains(r#"Đã tải <strong>25</strong> dòng · đang tải thêm…"#),
        "page 1 counts the rows it rendered: {}",
        first.body
    );

    // The sentinel asks for the *next* page and carries the cursor.
    assert!(
        first.body.contains("đang tải thêm"),
        "a sentinel row offers the next page: {}",
        first.body
    );
    assert!(
        first.body.contains(r#"hx-trigger="revealed""#),
        "the sentinel fires when it scrolls into view: {}",
        first.body
    );
    let next = sentinel_href(&first.body).expect("a no-JS fallback link");
    assert!(
        next.starts_with("/usage?") && next.contains("limit=25") && next.contains("cursor="),
        "the fallback keeps the filter and the page size: {next}"
    );
    assert!(
        first.body.contains("loaded=25"),
        "the fragment is told how many rows are already on screen: {}",
        first.body
    );

    // D1 (HYP-454 QA): the swapped sentinel must not be a scroll anchor, or
    // `revealed` re-fires by itself and one scroll loads the whole log. That is
    // browser-only behaviour, so what is asserted here is only that the opt-out
    // is wired end to end: the table carries the hook and `theme.css` has the
    // rule for it. The scroll itself is proved in the browser, not by this test.
    assert!(
        first.body.contains("data-usage-table"),
        "the log table opts out of scroll anchoring: {}",
        first.body
    );
    let theme =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/static/theme.css"))
            .expect("theme.css ships with the binary's asset dir");
    assert!(
        theme.contains("table[data-usage-table]") && theme.contains("overflow-anchor: none"),
        "theme.css must anchor the hook to `overflow-anchor: none`"
    );

    // The fragment the sentinel's htmx request hits: rows and a new sentinel, no
    // page chrome, no `<table>`.
    let cursor = next.split("cursor=").nth(1).expect("cursor").to_string();
    let fragment = browser
        .get(&format!("/usage/rows?limit=25&loaded=25&cursor={cursor}"))
        .await;
    assert_eq!(fragment.status, 200, "{}", fragment.body);
    let page2 = data_request_ids(&fragment.body);
    assert_eq!(page2.len(), 25, "one page per request: {}", fragment.body);
    assert_eq!(page2.first().map(String::as_str), Some("ux-094"));
    assert!(
        page2.iter().all(|id| !page1.contains(id)),
        "page 2 repeats a row from page 1: {}",
        fragment.body
    );
    assert!(
        !fragment.body.contains("<html") && !fragment.body.contains("<table"),
        "the answer is a row fragment: {}",
        fragment.body
    );

    // The rack on which the first attempt hung (HYP-454 review round 2): htmx parses
    // the answer inside a `<template>`, and in that insertion mode a leading
    // non-table token (`<span>`, `<div>`, text) drops the parser into "in body",
    // where the `<tr>`s that follow are **discarded** — the swap then appends
    // nothing and lazy load stops after page 1. So: `<tr>` first, always, and no
    // out-of-band sibling in this payload.
    assert!(
        fragment.body.trim_start().starts_with("<tr"),
        "the fragment must start with a row, or the parser eats every row: {}",
        fragment.body
    );
    assert!(
        !fragment.body.contains("hx-swap-oob"),
        "no out-of-band element in a row payload: {}",
        fragment.body
    );
    // The count lives inside the sentinel's `<td>`, which is what makes it legal.
    let sentinel_cell = fragment
        .body
        .split("<td colspan=\"8\"")
        .nth(1)
        .expect("a sentinel cell");
    assert!(
        sentinel_cell.contains("<strong>50</strong>"),
        "the count sits in the sentinel row's cell: {}",
        fragment.body
    );
    assert!(
        fragment.body.contains("đang tải thêm"),
        "the fragment brings the next sentinel: {}",
        fragment.body
    );
    // 25 + 25, printed by the fragment's own last row.
    assert!(
        fragment
            .body
            .contains(r#"Đã tải <strong>50</strong> dòng · đang tải thêm…"#),
        "page 2 raises the running total to 50: {}",
        fragment.body
    );
    assert!(
        fragment.body.contains("loaded=50"),
        "the next sentinel carries the new total: {}",
        fragment.body
    );

    // Last page: the sentinel says the list is finished instead of loading again.
    let tail = last_page_cursor(&mut browser).await;
    let last = browser
        .get(&format!("/usage/rows?limit=25&loaded=100&cursor={tail}"))
        .await;
    assert_eq!(last.status, 200, "{}", last.body);
    assert_eq!(
        data_request_ids(&last.body).len(),
        20,
        "120 rows at 25 per page leaves 20 on the last page: {}",
        last.body
    );
    assert!(
        last.body
            .contains(r#"Đã hết dòng khớp bộ lọc · <strong>120</strong> dòng."#),
        "the total ends at every row the log has: {}",
        last.body
    );
    assert!(
        last.body.contains("Đã hết dòng") && !last.body.contains("hx-trigger=\"revealed\""),
        "the final page stops asking: {}",
        last.body
    );

    // A filter change is a plain navigation back to page 1 — that is what makes
    // the table reset instead of appending to a stale window.
    let narrowed = browser.get("/usage?limit=25&alias=ds-flash").await;
    assert!(
        narrowed.body.contains("Trang 1"),
        "a filter change starts at page 1: {}",
        narrowed.body
    );
    assert_eq!(data_request_ids(&narrowed.body).len(), 25);
}

/// Walk the pages until the one that says the list is finished, and hand back the
/// cursor that lands on it. Keeps the test from hard-coding a cursor.
async fn last_page_cursor(browser: &mut Browser) -> String {
    let mut cursor = String::new();
    for _ in 0..20 {
        let path = if cursor.is_empty() {
            "/usage?limit=25".to_string()
        } else {
            format!("/usage?limit=25&cursor={cursor}")
        };
        let page = browser.get(&path).await;
        assert_eq!(page.status, 200, "{}", page.body);
        if page.body.contains("Đã hết dòng") {
            return cursor;
        }
        cursor = sentinel_href(&page.body)
            .and_then(|href| href.split("cursor=").nth(1).map(str::to_string))
            .expect("a page that is not the last one offers another");
    }
    panic!("pagination must reach the last page");
}

// ---------------------------------------------------------------------------
// HYP-491 — the list keeps 8 columns, the rest lives in the row dialog
// ---------------------------------------------------------------------------

/// The header row's `<th>` texts, in document order, tags stripped.
fn header_labels(html: &str) -> Vec<String> {
    let Some(start) = html.find("<thead>") else {
        return Vec::new();
    };
    let Some(end) = html[start..].find("</thead>") else {
        return Vec::new();
    };
    html[start..start + end]
        .split("<th scope=\"col\"")
        .skip(1)
        .filter_map(|chunk| {
            let (_, rest) = chunk.split_once('>')?;
            Some(rest.split("</th>").next()?.trim().to_string())
        })
        .collect()
}

/// HYP-491: `/usage` shows exactly the 8 columns the operator asked for, in the
/// order Time · Key · Alias · Provider · Model · Status · Latency · TTFT; every
/// row renders one cell per header, the sentinel spans 8, and the fields that
/// left the table (tokens, cost) are still in that row's dialog.
#[tokio::test]
async fn the_usage_table_keeps_only_the_eight_requested_columns() {
    let (_harness, mut browser, _key_id) = seeded(2).await;

    let page = browser.get("/usage").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(
        header_labels(&page.body),
        vec![
            "Thời điểm",
            "Key",
            "Alias",
            "Provider",
            "Model upstream",
            "Kết quả",
            "Latency",
            "TTFT",
        ],
        "the header is exactly the 8 requested columns, in order: {}",
        page.body
    );

    let body_start = page.body.find("<tbody>").expect("a tbody");
    let body_end = page.body.find("</tbody>").expect("a closing tbody");
    let tbody = &page.body[body_start..body_end];

    let mut cells_per_row = Vec::new();
    for chunk in tbody.split("<tr data-request-id=\"").skip(1) {
        let row = chunk.split("</tr>").next().unwrap_or("");
        cells_per_row.push(row.matches("<td").count());
    }
    assert_eq!(
        cells_per_row,
        vec![8, 8],
        "each row carries 8 cells: {tbody}"
    );
    assert!(
        tbody.contains("<td colspan=\"8\""),
        "the sentinel spans the same 8 columns: {tbody}"
    );
    assert!(
        !tbody.contains("colspan=\"13\""),
        "no stale 13-column sentinel: {tbody}"
    );
    // Provider is the newly visible column, and it uses the row's real value.
    assert!(
        tbody.contains("<td>deepseek</td>"),
        "the Provider cell renders the row's provider: {tbody}"
    );

    // Tokens and cost left the table, not the product.
    for gone in ["Prompt", "Completion", "Cached", "1\u{202f}000", "1.234567"] {
        assert!(
            !tbody.contains(gone),
            "{gone} must no longer be a table cell: {tbody}"
        );
    }

    let dialog = browser.get("/usage/ux-001/dialog").await;
    assert_eq!(dialog.status, 200, "{}", dialog.body);
    for expected in ["deepseek", "1\u{202f}000", "500", "200", "1.234567"] {
        assert!(
            dialog.body.contains(expected),
            "the dialog still carries {expected}: {}",
            dialog.body
        );
    }
}

// ---------------------------------------------------------------------------
// AC-3 — one row, one dialog
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_row_opens_a_dialog_with_that_rows_fields() {
    let (_harness, mut browser, _key_id) = seeded(2).await;

    let page = browser.get("/usage").await;
    assert!(
        page.body.contains(r##"hx-target="#usage-row-dialog""##),
        "every row targets the page's single dialog: {}",
        page.body
    );
    assert!(
        page.body.contains(r#"<dialog id="usage-row-dialog""#),
        "the page mounts the dialog placeholder: {}",
        page.body
    );
    assert!(
        page.body.contains("/usage/ux-001/dialog"),
        "a row asks for its own detail fragment: {}",
        page.body
    );

    let dialog = browser.get("/usage/ux-001/dialog").await;
    assert_eq!(dialog.status, 200, "{}", dialog.body);
    assert!(
        dialog.body.contains(r#"<dialog id="usage-row-dialog""#),
        "the answer is the dialog: {}",
        dialog.body
    );
    assert!(
        dialog.body.contains("data-open-on-swap") && dialog.body.contains("data-close-on-backdrop"),
        "it opens after the swap and closes on backdrop/Escape: {}",
        dialog.body
    );
    assert!(
        !dialog.body.contains("<html") && !dialog.body.contains("<nav"),
        "a fragment carries no page chrome: {}",
        dialog.body
    );
    // Every usage field the page keeps, in one place.
    for expected in [
        "ux-001",
        "key-ux",
        "deepseek",
        "deepseek-chat",
        "ds-flash",
        "1\u{202f}000", // prompt tokens
        "500",          // completion tokens
        "200",          // cached tokens
        "1.234567",     // cost, USD
        "900 ms",       // latency
        "120 ms",       // ttft
        "HTTP 200",     // status
        "Chi tiết request",
    ] {
        assert!(
            dialog.body.contains(expected),
            "the dialog is missing {expected}: {}",
            dialog.body
        );
    }

    // A row retention already deleted is a 404, not a dialog of blanks. htmx does
    // not swap a non-2xx answer, so the placeholder above survives the click.
    let gone = browser.get("/usage/ux-does-not-exist/dialog").await;
    assert_eq!(gone.status, 404, "{}", gone.body);

    // The dialog is read-only: no form, no CSRF token to leak through a GET.
    assert!(
        !dialog.body.contains("<form") && !dialog.body.contains("_csrf"),
        "the detail dialog writes nothing: {}",
        dialog.body
    );
}

// ---------------------------------------------------------------------------
// HYP-495 — the usage log refreshes itself every ~5s
// ---------------------------------------------------------------------------

/// The `hx-get` URL of the page's polling element (the anchor row on a table
/// page, or the empty state block), with HTML entities decoded.
fn live_get_href(html: &str) -> String {
    let start = html
        .find("data-usage-live")
        .unwrap_or_else(|| panic!("no live polling element: {html}"));
    let rest = &html[start..];
    let open = rest
        .find("hx-get=\"")
        .unwrap_or_else(|| panic!("live element has no hx-get: {html}"))
        + 8;
    let end = rest[open..].find('"').expect("closing quote");
    rest[open..open + end].replace("&amp;", "&")
}

#[tokio::test]
async fn usage_rows_refresh_every_five_seconds_without_reloading_the_page() {
    let (harness, mut browser, key_id) = seeded(3).await;

    let page = browser.get("/usage").await;
    assert_eq!(page.status, 200, "{}", page.body);

    // The polling anchor is a table row, carries the auto-updating indicator and
    // is driven by `app.js`'s custom event — no meta refresh, no full-page poll.
    assert!(
        page.body.contains("data-usage-live")
            && page.body.contains("hx-trigger=\"lr-usage-refresh\"")
            && page.body.contains("hx-target=\"this\"")
            && page.body.contains("hx-swap=\"outerHTML\"")
            && page.body.contains("hx-sync=\"this:drop\""),
        "page carries the polling anchor: {}",
        page.body
    );
    assert!(
        page.body.contains("Đang tự cập nhật mỗi 5 giây"),
        "the page says it is auto-updating: {}",
        page.body
    );
    assert!(
        !page.body.contains("http-equiv=\"refresh\""),
        "refreshing rows must not reload the whole page: {}",
        page.body
    );

    // The anchor asks for rows newer than the newest row already on page 1
    // (seeded(3): ux-002 is at NOW), preserving the current filters.
    let live_href = live_get_href(&page.body);
    assert!(
        live_href.starts_with("/usage/live?") && live_href.contains(&format!("after={NOW}_")),
        "anchor asks for rows newer than the newest shown: {live_href}"
    );
    assert!(
        !live_href.contains("cursor="),
        "the live poll must not share the pagination cursor: {live_href}"
    );
    let filtered = browser.get("/usage?alias=ds-flash&limit=25").await;
    let filtered_href = live_get_href(&filtered.body);
    assert!(
        filtered_href.contains("alias=ds-flash")
            && filtered_href.contains("limit=25")
            && filtered_href.contains(&format!("after={NOW}_")),
        "live poll preserves active filters and page size: {filtered_href}"
    );

    // The JS contract: a 5s timer owned by app.js, paused for hidden tabs / open
    // dialogs / in-flight polls, cleared on pagehide. Browser behavior is verified
    // on handover; this asserts the served script still implements those guards.
    let script = browser.get("/static/app.js").await;
    assert_eq!(script.status, 200, "{}", script.body);
    for needle in [
        "var USAGE_REFRESH_MS = 5000;",
        "data-usage-live",
        "lr-usage-refresh",
        "document.hidden",
        "dialog[open]",
        "htmx-request",
        "pagehide",
        "clearInterval",
    ] {
        assert!(
            script.body.contains(needle),
            "app.js is missing the live-poll guard {needle:?}: {}",
            script.body
        );
    }

    // Simulate the poll after a request settles: the same anchor URL now returns
    // the new row, a fresh anchor whose `after` advanced past it, and the row's
    // own dialog hook — markup only, no page chrome, first token `<tr>`.
    insert(
        &harness.state.pool,
        "ux-live-new",
        NOW + 5_000,
        key_id,
        "ds-flash",
    )
    .await;
    let live = browser.get(&live_href).await;
    assert_eq!(live.status, 200, "{}", live.body);
    assert!(
        live.body.trim_start().starts_with("<tr"),
        "the live answer must begin with a table row so htmx parses it in table context: {}",
        live.body
    );
    assert!(
        !live.body.contains("<html") && !live.body.contains("<table"),
        "the live answer is a fragment, not a page: {}",
        live.body
    );
    assert_eq!(
        data_request_ids(&live.body),
        vec!["ux-live-new".to_string()],
        "the poll returns exactly the row that arrived after the anchor: {}",
        live.body
    );
    assert!(
        live.body.find("data-usage-live").unwrap() < live.body.find("data-request-id=\"").unwrap(),
        "the replacement anchor must come before the prepended row: {}",
        live.body
    );
    let next_href = live_get_href(&live.body);
    assert!(
        next_href.contains(&format!("after={}_", NOW + 5_000)),
        "the returned anchor advances `after` to the new newest row: {next_href}"
    );
    assert!(
        live.body.contains("/usage/ux-live-new/dialog")
            && live.body.contains(r##"hx-target="#usage-row-dialog""##),
        "a polled row is clickable like a page-1 row: {}",
        live.body
    );

    // Nothing new: the poll returns only the (re-rendered) anchor, no rows.
    let idle = browser.get(&next_href).await;
    assert_eq!(idle.status, 200, "{}", idle.body);
    assert!(idle.body.trim_start().starts_with("<tr"));
    assert!(idle.body.contains("data-usage-live"));
    assert!(
        data_request_ids(&idle.body).is_empty(),
        "an idle poll returns no duplicate rows: {}",
        idle.body
    );

    // Filtering still applies to live rows: one matching / one non-matching arrival.
    insert(
        &harness.state.pool,
        "ux-live-other-alias",
        NOW + 6_000,
        key_id,
        "ds-pro",
    )
    .await;
    insert(
        &harness.state.pool,
        "ux-live-match",
        NOW + 7_000,
        key_id,
        "ds-flash",
    )
    .await;
    let filtered_live = browser.get(&filtered_href).await;
    assert_eq!(filtered_live.status, 200, "{}", filtered_live.body);
    assert_eq!(
        data_request_ids(&filtered_live.body),
        vec!["ux-live-match".to_string(), "ux-live-new".to_string()],
        "the live poll applies the page's filters (ds-flash only, newest first): {}",
        filtered_live.body
    );
    assert!(
        !filtered_live.body.contains("ux-live-other-alias"),
        "a non-matching arrival never reaches the filtered live poll: {}",
        filtered_live.body
    );

    // Newest-first ordering in the response, and malformed inputs are 400s.
    let unfiltered_after_idle = {
        // Same cursor the idle anchor carried, but unfiltered: both arrivals match.
        let after = idle
            .body
            .split("after=")
            .nth(1)
            .and_then(|rest| rest.split(['&', '"']).next())
            .expect("idle anchor carries after cursor");
        browser.get(&format!("/usage/live?after={after}")).await
    };
    assert_eq!(
        unfiltered_after_idle.status, 200,
        "{}",
        unfiltered_after_idle.body
    );
    assert_eq!(
        data_request_ids(&unfiltered_after_idle.body),
        vec![
            "ux-live-match".to_string(),
            "ux-live-other-alias".to_string()
        ],
        "live rows are rendered newest first: {}",
        unfiltered_after_idle.body
    );
    let bad_after = browser.get("/usage/live?after=not-a-cursor").await;
    assert_eq!(bad_after.status, 400, "{}", bad_after.body);
    let bad_filter = browser.get("/usage/live?outcome=bogus").await;
    assert_eq!(bad_filter.status, 400, "{}", bad_filter.body);
}

#[tokio::test]
async fn a_burst_larger_than_one_live_page_is_drained_in_order_without_skips() {
    let (harness, mut browser, key_id) = seeded(2).await;
    // Page size 2, then 5 rows arrive before the first poll.
    let page = browser.get("/usage?limit=2").await;
    let mut href = live_get_href(&page.body);
    for index in 1..=5 {
        insert(
            &harness.state.pool,
            &format!("ux-burst-{index}"),
            NOW + index * 1_000,
            key_id,
            "ds-flash",
        )
        .await;
    }

    let mut displayed: Vec<String> = Vec::new();
    let mut delivered: Vec<String> = Vec::new();
    for _ in 0..4 {
        let answer = browser.get(&href).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        assert!(answer.body.trim_start().starts_with("<tr"));
        let batch = data_request_ids(&answer.body);
        delivered.extend(batch.iter().cloned());
        // htmx replaces the anchor with `[anchor, batch…]` above the existing
        // rows, so the batch lands in front of everything already displayed.
        let mut next = batch;
        next.extend(displayed);
        displayed = next;
        href = live_get_href(&answer.body);
    }
    // Across the polls every burst row is delivered exactly once (no skip, no
    // duplicate), and prepending each answer leaves the complete log newest-first.
    delivered.sort();
    assert_eq!(
        delivered,
        vec![
            "ux-burst-1".to_string(),
            "ux-burst-2".to_string(),
            "ux-burst-3".to_string(),
            "ux-burst-4".to_string(),
            "ux-burst-5".to_string(),
        ],
        "every burst row is delivered exactly once"
    );
    assert_eq!(
        displayed,
        vec![
            "ux-burst-5".to_string(),
            "ux-burst-4".to_string(),
            "ux-burst-3".to_string(),
            "ux-burst-2".to_string(),
            "ux-burst-1".to_string(),
        ],
        "prepending each batch reconstructs the full newest-first table"
    );
}

#[tokio::test]
async fn an_empty_usage_page_also_polls_and_shows_the_first_row() {
    let (harness, mut browser, key_id) = seeded(0).await;
    let empty = browser.get("/usage").await;
    assert_eq!(empty.status, 200, "{}", empty.body);
    assert!(
        empty.body.contains("Không có request nào khớp bộ lọc"),
        "empty state stays intact: {}",
        empty.body
    );
    assert!(
        empty.body.contains("data-usage-live")
            && empty.body.contains("hx-select=\"#usage-content\"")
            && empty.body.contains("Đang tự cập nhật mỗi 5 giây"),
        "the empty state also refreshes itself: {}",
        empty.body
    );
    let poll_href = live_get_href(&empty.body);
    assert!(
        poll_href.starts_with("/usage?") && !poll_href.contains("/usage/live"),
        "an empty page re-checks the filtered page until a row exists: {poll_href}"
    );

    insert(
        &harness.state.pool,
        "ux-first",
        NOW + 1_000,
        key_id,
        "ds-flash",
    )
    .await;
    let arrived = browser.get(&poll_href).await;
    assert_eq!(arrived.status, 200, "{}", arrived.body);
    assert_eq!(
        data_request_ids(&arrived.body),
        vec!["ux-first".to_string()]
    );
    let anchor = live_get_href(&arrived.body);
    assert!(
        anchor.starts_with("/usage/live?") && anchor.contains(&format!("after={}_", NOW + 1_000)),
        "once a row arrives the table's own live anchor takes over: {anchor}"
    );
}

#[tokio::test]
async fn live_refresh_keeps_lazy_pagination_and_its_cursor_intact() {
    let (harness, mut browser, key_id) = seeded(60).await;
    let page = browser.get("/usage?limit=25").await;
    let page_one = data_request_ids(&page.body);
    assert_eq!(page_one.len(), 25);
    let cursor = sentinel_href(&page.body).expect("page 1 has a lazy-load sentinel");
    let live_href = live_get_href(&page.body);

    insert(
        &harness.state.pool,
        "ux-live-new",
        NOW + 5_000,
        key_id,
        "ds-flash",
    )
    .await;
    let live = browser.get(&live_href).await;
    assert_eq!(
        data_request_ids(&live.body),
        vec!["ux-live-new".to_string()],
        "the poll returns only the new row: {}",
        live.body
    );

    // The lazy-load sentinel (untouched at the bottom) still fetches page 2 from
    // page 1's oldest row — no overlap with page 1, no gap, no live-row duplicate.
    let page_two = browser.get(&cursor).await;
    assert_eq!(page_two.status, 200, "{}", page_two.body);
    let second = data_request_ids(&page_two.body);
    assert_eq!(second.len(), 25);
    assert_eq!(second.first().map(String::as_str), Some("ux-034"));
    assert!(
        second
            .iter()
            .all(|id| !page_one.contains(id) && id != "ux-live-new"),
        "page 2 continues the original keyset window: {}",
        page_two.body
    );
    assert!(
        page_two.body.contains("hx-trigger=\"revealed\"") && page_two.body.contains("tải thêm"),
        "the lazy-load sentinel is still served on the next page: {}",
        page_two.body
    );
}
