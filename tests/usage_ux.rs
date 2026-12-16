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

/// Visible text of an HTML fragment: tags dropped, whitespace collapsed.
fn visible_text(fragment: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in fragment.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The `<th>` labels of the page table, in document order.
fn header_labels(html: &str) -> Vec<String> {
    let start = html.find("<thead>").expect("a thead");
    let end = html.find("</thead>").expect("a closing thead");
    let mut rest = &html[start..end];
    let mut labels = Vec::new();
    while let Some(index) = rest.find("<th") {
        rest = &rest[index..];
        let open_end = rest.find('>').expect("th opens") + 1;
        let close = rest.find("</th>").expect("th closes");
        labels.push(visible_text(&rest[open_end..close]));
        rest = &rest[close + 5..];
    }
    labels
}

/// The `<td>` texts of every data row (`<tr data-request-id=...>`), in order.
/// The sentinel row has no `data-request-id`, so it is not counted here.
fn data_row_cells(html: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut rest = html;
    while let Some(index) = rest.find("<tr data-request-id=") {
        rest = &rest[index..];
        let end = rest.find("</tr>").expect("row closes") + 5;
        let block = &rest[..end];
        let mut cells = Vec::new();
        let mut cell_rest = block;
        while let Some(td) = cell_rest.find("<td") {
            cell_rest = &cell_rest[td..];
            let open_end = cell_rest.find('>').expect("td opens") + 1;
            let close = cell_rest.find("</td>").expect("td closes");
            cells.push(visible_text(&cell_rest[open_end..close]));
            cell_rest = &cell_rest[close + 5..];
        }
        rows.push(cells);
        rest = &rest[end..];
    }
    rows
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
// HYP-491 — the table keeps only the 8 requested columns; the rest live in the
// row dialog
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_usage_table_has_exactly_the_eight_requested_columns_and_hides_the_rest() {
    let (_harness, mut browser, _key_id) = seeded(3).await;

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
        "the table header must be exactly the 8 requested columns, in order: {}",
        page.body
    );

    let rows = data_row_cells(&page.body);
    assert_eq!(rows.len(), 3, "one row per request: {}", page.body);
    for cells in &rows {
        assert_eq!(
            cells.len(),
            8,
            "every data row has one cell per header column: {cells:?}"
        );
        assert_eq!(cells[1], "key-ux");
        assert_eq!(cells[2], "ds-flash");
        assert_eq!(cells[3], "deepseek", "provider is now a table column");
        assert!(
            cells[4].starts_with("deepseek-chat") && cells[4].contains("SSE"),
            "model cell keeps the SSE badge: {cells:?}"
        );
        assert!(
            cells[5].contains("200") && cells[5].contains("ok"),
            "status cell keeps HTTP code + outcome badge: {cells:?}"
        );
        assert_eq!(cells[6], "900 ms");
        assert_eq!(cells[7], "120 ms");
    }

    // Sentinel / end-of-list rows span all 8 columns, not 13.
    assert!(
        page.body.contains(r#"<td colspan="8""#),
        "the sentinel spans the 8 columns: {}",
        page.body
    );
    assert!(
        !page.body.contains(r#"colspan="13""#),
        "no row still spans the old 13 columns: {}",
        page.body
    );

    // Token counts, costs and allowance are no longer in the table body.
    let tbody_start = page.body.find("<tbody>").expect("tbody");
    let tbody_end = page.body.find("</tbody>").expect("/tbody");
    let tbody = &page.body[tbody_start..tbody_end];
    for gone in [
        "1\u{202f}000", // prompt tokens
        "1.234567",     // internal cost
        "Hạn mức",      // allowance column
        "Prompt",
        "Cached",
    ] {
        assert!(
            !tbody.contains(gone),
            "the table body must not show {gone}: {tbody}"
        );
    }

    // ...but the dialog for the row still carries them.
    let dialog = browser.get("/usage/ux-000/dialog").await;
    assert_eq!(dialog.status, 200, "{}", dialog.body);
    for kept in [
        "deepseek",
        "1\u{202f}000", // prompt tokens
        "500",          // completion tokens
        "1.234567",     // internal cost
        "Hạn mức (request này)",
        "— upstream không báo",
    ] {
        assert!(
            dialog.body.contains(kept),
            "the dialog must keep {kept}: {}",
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
