//! HYP-496 — the four stat cards on `/usage` (request/s, token/s, average
//! TTFT, average latency), asserted on the served markup and on the exact
//! numbers seeded into `usage_log`.
//!
//! The window is the **100 most recent requests** (`ts DESC, id DESC`), fixed
//! and independent of the table's filters:
//! - request/s = count / `(max(ts) - min(ts))` of the window,
//! - token/s   = total prompt + completion tokens / the same span,
//! - TTFT/latency average = arithmetic mean over rows that have a value (NULL
//!   rows are skipped), `—` when there is no sample.
//!
//! A window with 0 or 1 row has no positive span, so the rates print `—`
//! instead of dividing by zero.

mod common;

use common::*;
use sqlx::Sqlite;

const NOW: i64 = 1_779_408_000_000;

struct SeedRow<'a> {
    request_id: String,
    ts: i64,
    prompt: Option<i64>,
    completion: Option<i64>,
    latency: Option<i64>,
    ttft: Option<i64>,
    alias: &'a str,
}

impl<'a> SeedRow<'a> {
    fn full(request_id: String, ts: i64) -> Self {
        Self {
            request_id,
            ts,
            prompt: Some(1_000),
            completion: Some(500),
            latency: Some(900),
            ttft: Some(120),
            alias: "ds-flash",
        }
    }
}

async fn insert_row<'e, E>(executor: E, key_id: i64, row: &SeedRow<'_>)
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    sqlx::query(
        "INSERT INTO usage_log (request_id, ts, client_key_id, key_label, alias, provider_name, \
             upstream_model, status_code, outcome, stream, prompt_tokens, completion_tokens, \
             cached_tokens, cost_micro_usd, latency_ms, ttft_ms, usage_source, created_at) \
         VALUES (?1, ?2, ?3, 'key-stats', ?4, 'deepseek', 'deepseek-chat', 200, 'ok', 1, ?5, ?6, \
             0, 10, ?7, ?8, 'upstream', ?2)",
    )
    .bind(&row.request_id)
    .bind(row.ts)
    .bind(key_id)
    .bind(row.alias)
    .bind(row.prompt)
    .bind(row.completion)
    .bind(row.latency)
    .bind(row.ttft)
    .execute(executor)
    .await
    .expect("usage row inserts");
}

/// The visible value of one stat card, located by its `data-stat` hook.
///
/// Two card shapes exist (rates wrap their number in `<span data-stat-value>`,
/// the average cards put the attribute on the value element itself); both are
/// read by `data-stat-value`.
fn stat_value(html: &str, name: &str) -> String {
    let marker = format!("data-stat=\"{name}\"");
    let start = html
        .find(&marker)
        .unwrap_or_else(|| panic!("missing card {name}: {html}"));
    let rest = &html[start..];
    let value_attr = "data-stat-value";
    let at = rest
        .find(value_attr)
        .unwrap_or_else(|| panic!("card {name} has no data-stat-value: {rest}"));
    let after = &rest[at + value_attr.len()..];
    let content = if let Some(stripped) = after.strip_prefix('>') {
        stripped
    } else if let Some(stripped) = after.strip_prefix("=\"") {
        // plain attribute form: data-stat-value="120 ms"
        let end = stripped.find('"').expect("closing quote");
        return stripped[..end].to_string();
    } else {
        after
    };
    content
        .split('<')
        .next()
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Seed one key and hand the harness/browser/key id back.
async fn boot_with_key() -> (Harness, Browser, i64) {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("key-stats"))
        .await;
    (harness, browser, key_id)
}

/// 110 rows one second apart: the newest 100 (ts NOW-99s … NOW) carry the
/// normal numbers; the 10 older rows carry absurd numbers that would move every
/// card if the window were not limited to 100 recent requests.
#[tokio::test]
async fn the_four_stat_cards_summarise_only_the_100_most_recent_requests() {
    let (harness, mut browser, key_id) = boot_with_key().await;
    let mut tx = harness.state.pool.begin().await.expect("tx");
    for index in 0..10 {
        insert_row(
            &mut *tx,
            key_id,
            &SeedRow {
                request_id: format!("old-{index:03}"),
                ts: NOW - 109_000 + index * 1_000,
                prompt: Some(999_000),
                completion: Some(999_000),
                latency: Some(55_000),
                ttft: Some(44_000),
                alias: "old-alias",
            },
        )
        .await;
    }
    for index in 0..100 {
        let mut row = SeedRow::full(
            format!("new-{index:03}"),
            NOW - (99 - index) * 1_000, // NOW-99s … NOW: span = 99 s
        );
        row.alias = "ds-flash";
        insert_row(&mut *tx, key_id, &row).await;
    }
    tx.commit().await.expect("commit");

    let page = browser.get("/usage").await;
    assert_eq!(page.status, 200, "{}", page.body);

    // count = 100, span = 99 s
    assert_eq!(stat_value(&page.body, "request-rate"), "1.01");
    // 100 × (1000 + 500) = 150 000 tokens / 99 s
    assert_eq!(stat_value(&page.body, "token-rate"), "1515.15");
    assert_eq!(stat_value(&page.body, "avg-ttft"), "120 ms");
    assert_eq!(stat_value(&page.body, "avg-latency"), "900 ms");
    assert!(
        page.body.contains("100 request gần nhất"),
        "the note names the window size: {}",
        page.body
    );
    assert!(
        page.body.contains("khoảng 1.6 phút"),
        "the note names the wall-clock span (99 s = 1.65 min → 1.6 phút): {}",
        page.body
    );
    // The 10 older rows are outside the window: their numbers must not leak in.
    assert!(
        !page.body.contains("44\u{202f}000 ms") && !page.body.contains("55\u{202f}000 ms"),
        "old rows must not affect the cards: {}",
        page.body
    );

    // The cards are fixed to the 100 most recent requests — a filter that
    // excludes everything from the table must not blank them.
    let filtered = browser.get("/usage?alias=khong-ton-tai").await;
    assert_eq!(filtered.status, 200, "{}", filtered.body);
    assert!(
        filtered.body.contains("Không có request nào khớp bộ lọc"),
        "the table is empty under the filter: {}",
        filtered.body
    );
    assert_eq!(stat_value(&filtered.body, "request-rate"), "1.01");
    assert_eq!(stat_value(&filtered.body, "token-rate"), "1515.15");
    assert_eq!(stat_value(&filtered.body, "avg-ttft"), "120 ms");
    assert_eq!(stat_value(&filtered.body, "avg-latency"), "900 ms");
}

/// No `usage_log` row at all (and no `client_key` either, so the merged
/// keys+stats statement returns only its NULL-key stats row): the page still
/// renders 200 with four `—` cards and no division by zero.
#[tokio::test]
async fn an_empty_usage_log_shows_four_dashes_and_no_panic() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let page = browser.get("/usage").await;
    assert_eq!(page.status, 200, "{}", page.body);
    for name in ["request-rate", "token-rate", "avg-ttft", "avg-latency"] {
        assert_eq!(
            stat_value(&page.body, name),
            "—",
            "empty window card {name}: {}",
            page.body
        );
    }
    assert!(
        page.body.contains("0 request gần nhất") && page.body.contains("chưa có request nào"),
        "the note explains the empty window: {}",
        page.body
    );
}

/// One row: no positive span, so both rates are `—`; the averages still use
/// that row's values.
#[tokio::test]
async fn a_single_request_has_no_rate_but_still_has_averages() {
    let (harness, mut browser, key_id) = boot_with_key().await;
    let mut tx = harness.state.pool.begin().await.expect("tx");
    insert_row(&mut *tx, key_id, &SeedRow::full("only".to_string(), NOW)).await;
    tx.commit().await.expect("commit");

    let page = browser.get("/usage").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(stat_value(&page.body, "request-rate"), "—");
    assert_eq!(stat_value(&page.body, "token-rate"), "—");
    assert_eq!(stat_value(&page.body, "avg-ttft"), "120 ms");
    assert_eq!(stat_value(&page.body, "avg-latency"), "900 ms");
    assert!(
        page.body.contains("cần ít nhất 2 request"),
        "the note says why the rates are dashes: {}",
        page.body
    );
}

/// Averages skip rows with NULL measurements (never treat NULL as 0) and the
/// token sum counts a missing-usage row as zero tokens, not as a failed sum.
#[tokio::test]
async fn averages_ignore_null_samples_and_rates_use_the_shared_span() {
    let (harness, mut browser, key_id) = boot_with_key().await;
    let mut tx = harness.state.pool.begin().await.expect("tx");
    // ts NOW-10s, NOW-9s, NOW-8s → span 2 s, count 3.
    insert_row(
        &mut *tx,
        key_id,
        &SeedRow {
            request_id: "a".to_string(),
            ts: NOW - 10_000,
            prompt: Some(1_000),
            completion: Some(500),
            latency: Some(500),
            ttft: Some(100),
            alias: "ds-flash",
        },
    )
    .await;
    insert_row(
        &mut *tx,
        key_id,
        &SeedRow {
            request_id: "b".to_string(),
            ts: NOW - 9_000,
            prompt: None,
            completion: None,
            latency: None,
            ttft: None,
            alias: "ds-flash",
        },
    )
    .await;
    insert_row(
        &mut *tx,
        key_id,
        &SeedRow {
            request_id: "c".to_string(),
            ts: NOW - 8_000,
            prompt: Some(1_000),
            completion: Some(500),
            latency: Some(1_000),
            ttft: Some(300),
            alias: "ds-flash",
        },
    )
    .await;
    tx.commit().await.expect("commit");

    let page = browser.get("/usage").await;
    assert_eq!(page.status, 200, "{}", page.body);
    // 3 requests / 2 s = 1.50 req/s; 3 000 tokens / 2 s = 1500.00 token/s
    assert_eq!(stat_value(&page.body, "request-rate"), "1.50");
    assert_eq!(stat_value(&page.body, "token-rate"), "1500.00");
    // Averages over the two rows that have values: (100+300)/2 and (500+1000)/2.
    assert_eq!(stat_value(&page.body, "avg-ttft"), "200 ms");
    assert_eq!(stat_value(&page.body, "avg-latency"), "750 ms");
}
