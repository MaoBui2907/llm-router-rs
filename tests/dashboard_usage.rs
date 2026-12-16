//! T6 / HYP-310 — dashboard, `/usage` (filters + CSV), `/settings`, `/sessions`
//! and the retention job (`docs/tasks.md §T6` AC-1 … AC-9).
//!
//! Every test drives the real router over TCP with a real login cookie, so what
//! is asserted is the HTML the operator would see and the bytes a client would
//! download.
//!
//! `usage_log` rows are inserted directly instead of being generated through the
//! proxy: the dashboard and `/usage` are read paths, and inserting lets a test own
//! `ts` (the 14-day window, "older than retention") and every token/cost column
//! without a wiremock round trip per row. The single test that must observe the
//! *request* path (AC-4, `warn_ratio_default`) calls the proxy for real.

mod common;

use std::sync::Arc;

use common::*;
use llm_router::clock::FixedClock;
use llm_router::quota::Period;
use sqlx::Sqlite;

/// 2026-05-20T00:00:00Z — the "today" every test starts from.
const NOW: i64 = 1_779_408_000_000;
const DAY_MS: i64 = 86_400_000;

/// One `usage_log` row, with every column the pages read.
struct Row<'a> {
    request_id: String,
    ts: i64,
    key_id: i64,
    key_label: &'a str,
    alias: &'a str,
    provider: &'a str,
    upstream_model: &'a str,
    prompt: Option<i64>,
    completion: Option<i64>,
    cached: Option<i64>,
    cost: i64,
    outcome: &'a str,
    status_code: i64,
    stream: i64,
    latency_ms: i64,
    ttft_ms: Option<i64>,
    usage_source: &'a str,
    /// HYP-464: what the upstream itself reported. `None` = it did not say.
    upstream_cost: Option<i64>,
    upstream_list_cost: Option<i64>,
    upstream_allowance: Option<i64>,
    upstream_source: Option<&'a str>,
    /// HYP-471: attempts taken, and the JSON trail of the failures before the
    /// winning one. `1` / `None` on every other test — the DDL default.
    attempt_count: i64,
    attempt_trail: Option<String>,
}

impl<'a> Row<'a> {
    /// An `ok`, non-streaming row with real token counts.
    fn ok(request_id: &str, ts: i64, key_id: i64, alias: &'a str) -> Self {
        Self {
            request_id: request_id.to_string(),
            ts,
            key_id,
            key_label: "key-A",
            alias,
            provider: "deepseek",
            upstream_model: "deepseek-chat",
            prompt: Some(1_000),
            completion: Some(500),
            cached: Some(0),
            cost: 1_234_567,
            outcome: "ok",
            status_code: 200,
            stream: 0,
            latency_ms: 900,
            ttft_ms: None,
            usage_source: "upstream",
            upstream_cost: None,
            upstream_list_cost: None,
            upstream_allowance: None,
            upstream_source: None,
            attempt_count: 1,
            attempt_trail: None,
        }
    }

    /// A row whose upstream reported its own billing block (HYP-464).
    fn upstream(mut self, cost: i64, allowance: i64, source: &'a str) -> Self {
        self.upstream_cost = Some(cost);
        self.upstream_list_cost = Some(cost + 1);
        self.upstream_allowance = Some(allowance);
        self.upstream_source = Some(source);
        self
    }

    /// Same, with the list price named explicitly — the HYP-470 shape: OpenCode Go
    /// charges **0** inside the allowance while the same request still has a
    /// non-zero pay-per-token price.
    fn billed(mut self, cost: i64, list: i64, allowance: i64, source: &'a str) -> Self {
        self.upstream_cost = Some(cost);
        self.upstream_list_cost = Some(list);
        self.upstream_allowance = Some(allowance);
        self.upstream_source = Some(source);
        self
    }

    /// A row the upstream gave a list price but no charge — OpenCode reports
    /// `opencode.list_cost` without a `usage.cost` (HYP-461/HYP-470).
    fn list_only(mut self, list: i64) -> Self {
        self.upstream_cost = None;
        self.upstream_list_cost = Some(list);
        self.upstream_allowance = None;
        self.upstream_source = Some("go");
        self
    }

    fn key_label(mut self, label: &'a str) -> Self {
        self.key_label = label;
        self
    }
    fn cost(mut self, cost: i64) -> Self {
        self.cost = cost;
        self
    }
    fn provider(mut self, provider: &'a str) -> Self {
        self.provider = provider;
        self
    }
    fn outcome(mut self, outcome: &'a str) -> Self {
        self.outcome = outcome;
        self
    }
    fn stream(mut self, ttft_ms: Option<i64>) -> Self {
        self.stream = 1;
        self.ttft_ms = ttft_ms;
        self
    }
    /// An upstream that reported no `usage` block: token columns stay NULL.
    fn missing(mut self) -> Self {
        self.prompt = None;
        self.completion = None;
        self.cached = None;
        self.cost = 0;
        self.usage_source = "missing";
        self
    }
    /// HYP-471: a request that retried — `count` attempts, `trail` as stored.
    fn attempts(mut self, count: i64, trail: &str) -> Self {
        self.attempt_count = count;
        self.attempt_trail = Some(trail.to_string());
        self
    }
}

/// Insert one row through any executor (pool, or a transaction for bulk).
async fn insert<'e, E>(executor: E, row: Row<'_>)
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    sqlx::query(
        "INSERT INTO usage_log (request_id, ts, client_key_id, key_label, alias, provider_name, \
             upstream_model, status_code, outcome, stream, prompt_tokens, completion_tokens, \
             cached_tokens, cost_micro_usd, latency_ms, ttft_ms, usage_source, created_at, \
             upstream_cost_micro_usd, upstream_list_cost_micro_usd, \
             upstream_allowance_micro_usd, upstream_billing_source, \
             attempt_count, attempt_trail) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?2, \
             ?18, ?19, ?20, ?21, ?22, ?23)",
    )
    .bind(&row.request_id)
    .bind(row.ts)
    .bind(row.key_id)
    .bind(row.key_label)
    .bind(row.alias)
    .bind(row.provider)
    .bind(row.upstream_model)
    .bind(row.status_code)
    .bind(row.outcome)
    .bind(row.stream)
    .bind(row.prompt)
    .bind(row.completion)
    .bind(row.cached)
    .bind(row.cost)
    .bind(row.latency_ms)
    .bind(row.ttft_ms)
    .bind(row.usage_source)
    .bind(row.upstream_cost)
    .bind(row.upstream_list_cost)
    .bind(row.upstream_allowance)
    .bind(row.upstream_source)
    .bind(row.attempt_count)
    .bind(row.attempt_trail.as_deref())
    .execute(executor)
    .await
    .expect("usage row inserts");
}

/// Boot on a frozen clock, log in, return `(harness, browser)`.
async fn signed_in() -> (Harness, Browser) {
    let harness = Harness::start_fixed_clock(Arc::new(FixedClock::new(NOW))).await;
    let mut browser = harness.client();
    let reply = browser.login().await;
    assert_eq!(reply.status, 302, "login: {}", reply.body);
    (harness, browser)
}

/// The `data-request-id` values on a `/usage` page, in document order.
fn rendered_rows(html: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for chunk in html.split("data-request-id=\"").skip(1) {
        if let Some(end) = chunk.find('"') {
            ids.push(chunk[..end].to_string());
        }
    }
    ids
}

/// The `cursor=` value of the "next page" link, if the page offers one.
fn cursor_from(html: &str) -> Option<String> {
    let start = html.find("cursor=")? + 7;
    let rest = &html[start..];
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '_'))
        .unwrap_or(rest.len());
    Some(rest[..end].to_string())
}

/// The `<strong>` labels of the "top keys" card, in document order.
fn top_key_labels(html: &str) -> Vec<String> {
    let Some(start) = html.find("Top 5 key theo chi phí") else {
        return Vec::new();
    };
    let rest = &html[start..];
    let end = rest.find("Cấu hình hiện tại").unwrap_or(rest.len());
    let mut labels = Vec::new();
    for chunk in rest[..end].split("<strong>").skip(1) {
        if let Some(close) = chunk.find("</strong>") {
            labels.push(chunk[..close].to_string());
        }
    }
    labels
}

// ---------------------------------------------------------------------------
// ---------------------------------------------------------------------------
// HYP-470 — telling the three money numbers apart
// ---------------------------------------------------------------------------

/// Text of an HTML fragment: tags dropped, whitespace collapsed. Enough for the
/// assertions below, which care about what a reader sees in a cell or a card.
fn text_of(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in html.chars() {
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

/// The visible text of one KPI card, located by its `data-kpi` hook.
fn kpi_card(html: &str, name: &str) -> String {
    let marker = format!("data-kpi=\"{name}\"");
    let Some(start) = html.find(&marker) else {
        return String::new();
    };
    let rest = &html[start + marker.len()..];
    let end = rest.find("</div></div>").unwrap_or(rest.len());
    text_of(&rest[..end])
}

/// The cells of the 14-day table row for `day`, date column first:
/// `[day, requests, prompt, completion, upstream cost, list, internal, billing,
/// missing, failed]`.
fn day_row_cells(html: &str, day: &str) -> Option<Vec<String>> {
    let marker = format!("<tr data-day=\"{day}\">");
    let start = html.find(&marker)?;
    let rest = &html[start + marker.len()..];
    let end = rest.find("</tr>")?;
    Some(
        rest[..end]
            .split("<td")
            .skip(1)
            .map(|cell| {
                let body = &cell[cell.find('>').expect("a <td> has a closing >") + 1..];
                text_of(body)
            })
            .collect(),
    )
}

// AC-1 — dashboard
// --------------------------------------------------------------------------

/// One drawn bar of a dashboard chart (HYP-460).
#[derive(Debug)]
struct Bar {
    /// `data-day` (`YYYY-MM-DD`) on a daily chart; `data-name` on a
    /// provider/alias/key chart.
    day: String,
    /// `data-series` (`ok`, `failed`, `prompt`, `completion`, `cost`, `missing`),
    /// or empty for the single-series horizontal charts.
    series: String,
    /// `data-value`, in micro-USD / tokens / requests — the number the bar's
    /// height was scaled from, not the scaled height.
    value: i64,
    /// The drawn width in viewBox units, for the horizontal charts.
    width: i32,
    /// The `<title>` tooltip text.
    title: String,
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=\"");
    let start = tag.find(&needle)? + needle.len();
    let rest = &tag[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// Every bar of the chart tagged `data-chart="<hook>"`, in document order.
///
/// The charts are inline SVG, so this reads the plotted value back out of the
/// markup: a test compares a bar with the `usage_log` row that produced it
/// instead of trusting a picture.
fn chart_bars(html: &str, hook: &str) -> Vec<Bar> {
    let needle = format!("data-chart=\"{hook}\"");
    let Some(start) = html.find(&needle) else {
        return Vec::new();
    };
    let rest = &html[start..];
    // Slice to the next chart, not to the first `</svg>`: a bar list renders one
    // small `<svg>` per row, a daily chart exports one. Either way the bars of
    // this chart are exactly the `<rect>`s before the next hook.
    let end = rest[needle.len()..]
        .find("data-chart=\"")
        .map(|next| needle.len() + next)
        .unwrap_or(rest.len());
    let svg = &rest[..end];

    let mut bars = Vec::new();
    for chunk in svg.split("<rect ").skip(1) {
        let tag = &chunk[..chunk.find('>').unwrap_or(chunk.len())];
        let inner = chunk
            .find('>')
            .map(|close| &chunk[close + 1..])
            .unwrap_or("");
        let title = inner
            .find("</title>")
            .map(|close| inner[..close].to_string())
            .unwrap_or_default();
        bars.push(Bar {
            day: attr(tag, "data-day")
                .or_else(|| attr(tag, "data-name"))
                .unwrap_or_default(),
            series: attr(tag, "data-series").unwrap_or_default(),
            value: attr(tag, "data-value")
                .and_then(|value| value.parse().ok())
                .unwrap_or(i64::MIN),
            width: attr(tag, "width")
                .and_then(|value| value.parse().ok())
                .unwrap_or(0),
            title,
        });
    }
    bars
}

/// Every `dd/mm` label under the chart `hook`, in document order. The labels are
/// HTML text beside the plot, not SVG text, so they stay legible at 360 px.
fn chart_axis_labels(html: &str, hook: &str) -> Vec<String> {
    let needle = format!("data-chart-labels=\"{hook}\"");
    let Some(start) = html.find(&needle) else {
        return Vec::new();
    };
    let rest = &html[start..];
    let end = rest.find("</div>").unwrap_or(rest.len());
    rest[..end]
        .split("<span>")
        .skip(1)
        .filter_map(|chunk| {
            chunk
                .find("</span>")
                .map(|close| chunk[..close].to_string())
        })
        .collect()
}

/// The `data-value` of one series on one day, or `None` when nothing is drawn.
fn bar_value(html: &str, hook: &str, series: &str, day: &str) -> Option<i64> {
    chart_bars(html, hook)
        .into_iter()
        .find(|bar| bar.series == series && bar.day == day)
        .map(|bar| bar.value)
}

/// AC-1: `/` shows the 14-day cost + token rollup from `v_usage_daily`, always 14
/// rows (zero-filled), the failure count and the "missing usage" badge.
#[tokio::test]
async fn dashboard_shows_the_14_day_rollup_with_zero_fill() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("dash"))
        .await;

    insert(
        pool,
        Row::ok("dash-today", NOW, key_id, "deepseek-flash").cost(2_000_000),
    )
    .await;
    insert(
        pool,
        Row::ok("dash-3d", NOW - 3 * DAY_MS, key_id, "deepseek-flash").cost(1_000_000),
    )
    .await;
    insert(
        pool,
        Row::ok("dash-fail", NOW, key_id, "deepseek-flash")
            .outcome("upstream_error")
            .cost(0),
    )
    .await;
    insert(
        pool,
        Row::ok("dash-missing", NOW, key_id, "deepseek-flash").missing(),
    )
    .await;

    let page = browser.get("/").await;
    assert_eq!(page.status, 200, "dashboard renders: {}", page.body);

    // Today and the oldest day of the window both appear, so the empty days are
    // rendered as zeros rather than omitted.
    let today = llm_router::maintenance::utc_day(NOW);
    let oldest = llm_router::maintenance::utc_day(NOW - 13 * DAY_MS);
    assert!(page.body.contains(&today), "today's row");
    assert!(page.body.contains(&oldest), "the zero-filled oldest row");

    // 2 + 1 USD of cost, 3 requests × (1000 + 500) tokens, 1 failure, 1 missing.
    assert!(
        page.body.contains("3.000000"),
        "the 14-day cost total: {}",
        page.body
    );
    assert!(
        page.body.contains("4\u{202f}500"),
        "prompt + completion tokens: {}",
        page.body
    );
    assert!(
        page.body.contains("request upstream không trả usage"),
        "the missing-usage badge: {}",
        page.body
    );
}

/// HYP-470, hypothesis 1 — the reported `0` is correct and the dashboard has to
/// say *which* zero it is.
///
/// An OpenCode Go request inside the allowance really charges `0`, while the same
/// request has a non-zero pay-per-token price and a non-zero internal cost. Before
/// this fix the dashboard printed one unlabelled number, so that real `0` read as
/// "this router lost track of cost". The three amounts must be visible side by
/// side, and a day the upstream stayed silent must print `—`, never `0`.
#[tokio::test]
async fn dashboard_keeps_go_allowance_zero_apart_from_list_price_and_null() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("go"))
        .await;

    // Today: Go allowance — upstream charged 0, list price 0.50 USD, internal 1 USD.
    insert(
        pool,
        Row::ok("go-allowed", NOW, key_id, "opencode-go")
            .provider("opencode")
            .cost(1_000_000)
            .billed(0, 500_000, 2_000_000, "go"),
    )
    .await;
    // Two days ago: a provider that sends no billing block at all — NULL, not 0.
    insert(
        pool,
        Row::ok("silent", NOW - 2 * DAY_MS, key_id, "opencode-go")
            .provider("opencode")
            .cost(2_000_000),
    )
    .await;

    let page = browser.get("/").await;
    assert_eq!(page.status, 200, "dashboard renders: {}", page.body);
    let body = &page.body;
    let today = llm_router::maintenance::utc_day(NOW);
    let silent_day = llm_router::maintenance::utc_day(NOW - 2 * DAY_MS);

    // The three cards exist and name their own question.
    let upstream = kpi_card(body, "upstream-cost");
    let list = kpi_card(body, "upstream-list");
    let internal = kpi_card(body, "internal-cost");
    assert!(
        upstream.contains("tiền thật đã trừ") && upstream.contains("0.000000"),
        "the charged amount is 0 and says what it is: {upstream}"
    );
    assert!(
        upstream.contains("1 request upstream báo số") && upstream.contains("go 1"),
        "the card says how many requests reported and under which billing source: {upstream}"
    );
    assert!(
        list.contains("giá list") && list.contains("0.500000"),
        "the list price of the same requests is shown separately: {list}"
    );
    assert!(
        internal.contains("cost nội bộ") && internal.contains("3.000000"),
        "the internal cost still totals both rows: {internal}"
    );
    assert!(
        !internal.contains("—"),
        "the internal column is always a number — the alias price and the token
         count are ours, not the upstream's: {internal}"
    );

    // Day table: 0 from the upstream is printed as 0, silence as an em dash.
    let today_cells = day_row_cells(body, &today).expect("today has a row");
    assert_eq!(today_cells[4], "0.000000", "Go charge of zero stays a zero");
    assert_eq!(today_cells[5], "0.500000", "list price is its own column");
    assert_eq!(
        today_cells[6], "1.000000",
        "internal cost is its own column"
    );
    assert_eq!(today_cells[7], "go 1", "billing source is counted per day");

    let silent_cells = day_row_cells(body, &silent_day).expect("that day has a row");
    assert_eq!(
        silent_cells[4], "—",
        "no upstream report is not a free request"
    );
    assert_eq!(silent_cells[5], "—");
    assert_eq!(silent_cells[6], "2.000000", "internal cost is still known");
    assert_eq!(silent_cells[7], "—", "no source reported, nothing to count");

    // Chart: the reported zero plots no bar (a 0-height bar would claim a
    // measurement), the list price does — and the legend names all three series
    // in the same words as the cards.
    assert_eq!(
        bar_value(body, "cost", "upstream_cost", &today),
        None,
        "a zero charge draws no bar — the table is where the 0 is read"
    );
    assert_eq!(
        bar_value(body, "cost", "upstream_list", &today),
        Some(500_000),
        "the list price is plotted on the same day"
    );
    assert_eq!(
        bar_value(body, "cost", "upstream_list", &silent_day),
        None,
        "a silent day plots nothing for that series"
    );
    assert_eq!(
        bar_value(body, "cost", "cost", &silent_day),
        Some(2_000_000),
        "the internal series is unaffected by the missing upstream block"
    );
    let section_start = body
        .find("data-chart-section=\"cost\"")
        .expect("the cost chart section exists");
    let section = &body[section_start..];
    let section = &section[..section.find("</section>").unwrap_or(section.len())];
    let cost_chart = text_of(section);
    for label in ["tiền thật đã trừ", "giá list", "cost nội bộ"] {
        assert!(
            cost_chart.contains(label),
            "the cost chart legend names `{label}`: {cost_chart}"
        );
    }
}

/// HYP-470 AC-1, cases the CTO brief names explicitly: a row with **only**
/// `opencode.list_cost` (no `usage.cost`), and a row whose alias has **no price**.
///
/// Both used to be indistinguishable on the dashboard, because the only number it
/// had was `cost_micro_usd` — which is `0` in both cases for two unrelated
/// reasons (upstream charged nothing vs. we have no price to charge).
#[tokio::test]
async fn dashboard_shows_the_list_price_and_a_priceless_alias_without_a_fake_zero() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("go"))
        .await;

    // Row 1: upstream gave a list price but no charge.
    insert(
        pool,
        Row::ok("list-only", NOW, key_id, "opencode-go")
            .provider("opencode")
            .cost(0)
            .list_only(750_000),
    )
    .await;
    // Row 2: alias has no price at all, so our own cost is 0 although tokens > 0.
    insert(
        pool,
        Row::ok("priceless-alias", NOW, key_id, "moi-tao").cost(0),
    )
    .await;

    let page = browser.get("/").await;
    assert_eq!(page.status, 200, "dashboard renders: {}", page.body);
    let body = &page.body;
    let today = llm_router::maintenance::utc_day(NOW);

    // The list price is real data and must survive on its own, with no charge
    // beside it pretending to be 0.
    let list = kpi_card(body, "upstream-list");
    assert!(
        list.contains("0.750000"),
        "the list price is shown even with no usage.cost: {list}"
    );
    let upstream = kpi_card(body, "upstream-cost");
    assert!(
        upstream.contains('—'),
        "no upstream charge was reported, so the amount is unknown — not 0: {upstream}"
    );

    // The internal cost really is 0 for a priceless alias — the card says why,
    // so a reader does not go looking for a calculation bug.
    let internal = kpi_card(body, "internal-cost");
    assert!(
        internal.contains("0.000000"),
        "an alias without a price costs 0 by definition: {internal}"
    );
    assert!(
        internal.contains("alias không cấu hình giá"),
        "the card names the reason the zero is legitimate: {internal}"
    );

    let cells = day_row_cells(body, &today).expect("today has a row");
    assert_eq!(cells[4], "—", "upstream cost: not reported");
    assert_eq!(cells[5], "0.750000", "list price: reported");
    assert_eq!(cells[6], "0.000000", "internal: no alias price");
    assert_eq!(
        cells[7], "go 1",
        "the billing source is counted even without a charge"
    );
}

/// HYP-470, the other half of AC-1: with no upstream report anywhere in the
/// window the dashboard must say "không biết", not print `0 USD`.
#[tokio::test]
async fn dashboard_says_unknown_instead_of_zero_upstream_cost() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("ds"))
        .await;
    insert(
        pool,
        Row::ok("ds-1", NOW, key_id, "deepseek-flash").cost(1_000_000),
    )
    .await;

    let page = browser.get("/").await;
    assert_eq!(page.status, 200, "dashboard renders: {}", page.body);
    let body = &page.body;
    let today = llm_router::maintenance::utc_day(NOW);

    let upstream = kpi_card(body, "upstream-cost");
    let list = kpi_card(body, "upstream-list");
    assert!(
        upstream.contains('—') && upstream.contains("chưa báo số tiền nào"),
        "the card refuses to invent a number: {upstream}"
    );
    assert!(
        !upstream.contains("0 USD") && !upstream.contains("0.000000"),
        "a provider that reported nothing must not read as free: {upstream}"
    );
    assert!(list.contains('—'), "the list price is unknown too: {list}");

    let cells = day_row_cells(body, &today).expect("today has a row");
    assert_eq!(cells[4], "—", "upstream cost column: unknown");
    assert_eq!(cells[5], "—", "list price column: unknown");
    assert_eq!(cells[7], "—", "billing column: nothing reported");
    assert_eq!(cells[6], "1.000000", "internal cost is still printed");
}

/// AC-1: the top-keys card is capped at five keys, highest cost first.
#[tokio::test]
async fn dashboard_top_keys_are_capped_at_five_and_sorted_by_cost() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;

    for (index, cost) in [100_i64, 900, 500, 700, 300, 50].into_iter().enumerate() {
        let label = format!("top-{index}");
        let (_, key_id) = harness
            .create_key(&mut browser, &KeyFields::default().label(&label))
            .await;
        insert(
            pool,
            Row::ok(&format!("top-row-{index}"), NOW, key_id, "deepseek-flash")
                .key_label(&label)
                .cost(cost),
        )
        .await;
    }

    let page = browser.get("/").await;
    assert_eq!(page.status, 200, "{}", page.body);

    let labels = top_key_labels(&page.body);
    assert_eq!(
        labels,
        vec!["top-1", "top-3", "top-2", "top-4", "top-0"],
        "five keys, highest cost first"
    );

    // The same five keys are drawn, in the same order, and each bar's width is its
    // cost share of the winner: 900 → the full track, 700 → 7/9 of it, …
    let bars = chart_bars(&page.body, "top-keys");
    assert_eq!(
        bars.iter().map(|bar| bar.value).collect::<Vec<_>>(),
        vec![900, 700, 500, 300, 100],
        "the chart plots the same costs the table prints"
    );
    assert_eq!(
        bars.iter().map(|bar| bar.day.as_str()).collect::<Vec<_>>(),
        labels,
        "the bar labels and the table labels are the same keys, same order"
    );
    assert_eq!(bars[0].width, 100, "the costliest key fills the track");
    assert_eq!(
        bars[1].width,
        (100.0_f64 * 7.0 / 9.0).round() as i32,
        "the next bar is drawn at its cost share of the track, in percent"
    );
    for bar in &bars {
        assert!(
            bar.title.contains(&bar.day) && bar.title.contains("request"),
            "every tooltip names its key and its request count: {}",
            bar.title
        );
    }
}

/// AC-1: no traffic says so, and the configuration summary is still rendered.
#[tokio::test]
async fn dashboard_with_no_traffic_shows_the_empty_state() {
    let (_harness, mut browser) = signed_in().await;

    let page = browser.get("/").await;
    assert_eq!(page.status, 200);
    assert!(
        page.body.contains("Chưa có request nào trong 14 ngày"),
        "empty state: {}",
        page.body
    );
    assert!(page.body.contains("Provider"));
    assert!(page.body.contains("Client key còn hiệu lực"));
}

/// HYP-460: the four daily charts plot exactly the numbers `v_usage_daily` holds
/// — the same numbers the raw table under them prints.
#[tokio::test]
async fn dashboard_charts_plot_the_rollup_numbers() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("charts"))
        .await;

    // Today: one success worth 2 USD and one failure with no cost.
    insert(
        pool,
        Row::ok("chart-today-ok", NOW, key_id, "deepseek-flash").cost(2_000_000),
    )
    .await;
    insert(
        pool,
        Row::ok("chart-today-fail", NOW, key_id, "deepseek-flash")
            .outcome("upstream_error")
            .cost(0),
    )
    .await;
    // Three days ago: one success worth 1 USD and one row with no usage at all.
    insert(
        pool,
        Row::ok("chart-3d-ok", NOW - 3 * DAY_MS, key_id, "deepseek-flash").cost(1_000_000),
    )
    .await;
    insert(
        pool,
        Row::ok(
            "chart-3d-missing",
            NOW - 3 * DAY_MS,
            key_id,
            "deepseek-flash",
        )
        .missing(),
    )
    .await;

    let page = browser.get("/").await;
    assert_eq!(page.status, 200, "dashboard renders: {}", page.body);
    let body = &page.body;
    let today = llm_router::maintenance::utc_day(NOW);
    let three_days_ago = llm_router::maintenance::utc_day(NOW - 3 * DAY_MS);

    // Requests: stacked, so the day's total (2) is split into 1 ok + 1 failed.
    assert_eq!(bar_value(body, "requests", "ok", &today), Some(1));
    assert_eq!(bar_value(body, "requests", "failed", &today), Some(1));
    assert_eq!(bar_value(body, "requests", "ok", &three_days_ago), Some(2));
    assert_eq!(
        bar_value(body, "requests", "failed", &three_days_ago),
        None,
        "a day with no failure draws no failure bar instead of a zero-height one"
    );

    // Cost: the micro-USD the rollup holds, not a re-derived estimate.
    assert_eq!(bar_value(body, "cost", "cost", &today), Some(2_000_000));
    assert_eq!(
        bar_value(body, "cost", "cost", &three_days_ago),
        Some(1_000_000)
    );
    let plotted_cost: i64 = chart_bars(body, "cost").iter().map(|bar| bar.value).sum();
    assert_eq!(
        plotted_cost, 3_000_000,
        "the cost chart adds up to the 3 USD the KPI card prints"
    );
    assert!(
        body.contains("3.000000"),
        "the KPI card agrees with the chart"
    );

    // Tokens: prompt + completion are separate series, and the two days differ.
    assert_eq!(bar_value(body, "tokens", "prompt", &today), Some(2_000));
    assert_eq!(bar_value(body, "tokens", "completion", &today), Some(1_000));
    assert_eq!(
        bar_value(body, "tokens", "prompt", &three_days_ago),
        Some(1_000)
    );
    assert_eq!(
        bar_value(body, "tokens", "completion", &three_days_ago),
        Some(500)
    );

    // Failures and missing usage are grouped (independent counts), not stacked.
    assert_eq!(bar_value(body, "problems", "failed", &today), Some(1));
    assert_eq!(bar_value(body, "problems", "missing", &today), None);
    assert_eq!(
        bar_value(body, "problems", "missing", &three_days_ago),
        Some(1)
    );

    // Nothing is plotted outside the 14-day window, and the axis is labelled.
    let oldest = llm_router::maintenance::utc_day(NOW - 13 * DAY_MS);
    for bar in chart_bars(body, "cost") {
        assert!(
            bar.day.as_str() >= oldest.as_str() && bar.day.as_str() <= today.as_str(),
            "{} is outside the 14-day window",
            bar.day
        );
        assert!(
            bar.title.contains(&bar.day),
            "the tooltip names its day: {}",
            bar.title
        );
    }
    // The axis names today and every second day before it. 14 labels under a
    // 300 px card are 21 px apart — narrower than `05/20` — so the axis is thinned
    // instead of being unreadable on a phone.
    assert!(
        body.contains(&format!(">{}/{}</span>", &today[8..10], &today[5..7])),
        "today is labelled on the axis as dd/mm"
    );
    assert_eq!(
        chart_axis_labels(body, "cost").len(),
        7,
        "14 days, one label every second day"
    );
}

/// HYP-460: rows older than the window never reach a chart, even though the raw
/// table stays a 14-row window too.
#[tokio::test]
async fn dashboard_charts_stay_inside_the_14_day_window() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("window"))
        .await;

    let stale = llm_router::maintenance::utc_day(NOW - 20 * DAY_MS);
    insert(
        pool,
        Row::ok("window-stale", NOW - 20 * DAY_MS, key_id, "deepseek-flash").cost(9_000_000),
    )
    .await;
    insert(
        pool,
        Row::ok("window-fresh", NOW, key_id, "deepseek-flash").cost(500_000),
    )
    .await;

    let page = browser.get("/").await;
    assert_eq!(page.status, 200, "{}", page.body);

    let bars = chart_bars(&page.body, "cost");
    assert_eq!(bars.len(), 1, "one day in the window has cost: {bars:?}");
    assert_eq!(bars[0].value, 500_000);
    assert!(
        !page.body.contains(&stale),
        "a row 20 days old must not appear on the dashboard at all"
    );
}

/// HYP-460 (QA D3): the breakdown charts read the same window as the daily
/// charts. They used to bound only the lower end, so a row stamped after the end
/// of today showed up in top-key / provider / alias bars while the daily charts
/// and the KPI cards excluded it — one page, two answers.
#[tokio::test]
async fn breakdown_charts_ignore_rows_after_the_window() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, in_window) = harness
        .create_key(&mut browser, &KeyFields::default().label("in-window"))
        .await;
    let (_, later) = harness
        .create_key(&mut browser, &KeyFields::default().label("after-window"))
        .await;

    insert(
        pool,
        Row::ok("in-window", NOW, in_window, "deepseek-flash").cost(1_000_000),
    )
    .await;
    insert(
        pool,
        Row::ok("after-window", NOW + 2 * DAY_MS, later, "future-alias")
            .cost(5_555_555)
            .provider("future-provider"),
    )
    .await;

    let page = browser.get("/").await;
    assert_eq!(page.status, 200, "{}", page.body);
    let body = &page.body;

    let cost: i64 = chart_bars(body, "cost").iter().map(|bar| bar.value).sum();
    assert_eq!(cost, 1_000_000, "the KPI/chart window ends today");

    for hook in ["top-keys", "providers", "aliases"] {
        let total: i64 = chart_bars(body, hook).iter().map(|bar| bar.value).sum();
        assert_eq!(
            total, 1_000_000,
            "{hook} must not add up a row dated after the window"
        );
    }
    assert!(
        !body.contains("future-provider") && !body.contains("future-alias"),
        "a name only seen after the window must not be charted or listed"
    );
    assert!(
        !body.contains("after-window"),
        "a key that only spent after the window must not appear"
    );
}

/// HYP-460: when a metric has no data but the page has traffic, that one chart
/// says so — instead of drawing an empty axis that reads like a rendering bug.
#[tokio::test]
async fn dashboard_chart_empty_state_is_per_chart() {
    let (harness, mut browser) = signed_in().await;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("sparse"))
        .await;

    // A single request whose upstream reported no usage: it is a request (so the
    // page is not in its global empty state) but it carries no cost or token.
    insert(
        &harness.state.pool,
        Row::ok("sparse-missing", NOW, key_id, "deepseek-flash").missing(),
    )
    .await;

    let page = browser.get("/").await;
    assert_eq!(page.status, 200, "{}", page.body);
    let body = &page.body;

    assert!(
        !body.contains("Chưa có request nào trong 14 ngày"),
        "the page itself is not empty"
    );
    assert!(
        body.contains("data-chart=\"requests\""),
        "requests is drawn"
    );
    assert!(
        body.contains("data-chart=\"problems\""),
        "problems is drawn"
    );
    assert!(chart_bars(body, "requests")
        .iter()
        .any(|bar| bar.series == "ok" && bar.value == 1));

    for (hook, copy) in [
        ("cost", "14 ngày qua chưa phát sinh chi phí nào."),
        ("tokens", "14 ngày qua chưa có token nào."),
    ] {
        assert!(
            !body.contains(&format!("data-chart=\"{hook}\"")),
            "{hook} has nothing to plot, so it draws no axis"
        );
        assert!(
            body.contains(&format!("data-chart-empty=\"{hook}\"")),
            "{hook} renders its own empty state"
        );
        assert!(body.contains(copy), "{hook} explains what is missing");
        assert!(chart_bars(body, hook).is_empty());
    }
}

/// HYP-460: the cost split by provider and by alias is one chart each, drawn from
/// the same `usage_log` window — the chart, the raw table under it and the
/// numbers all agree.
#[tokio::test]
async fn dashboard_distribution_charts_split_cost_by_provider_and_alias() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("split"))
        .await;

    // deepseek: 1 + 1 USD across two aliases; openai: 3 USD on one alias.
    insert(
        pool,
        Row::ok("split-1", NOW, key_id, "flash")
            .provider("deepseek")
            .cost(1_000_000),
    )
    .await;
    insert(
        pool,
        Row::ok("split-2", NOW, key_id, "pro")
            .provider("deepseek")
            .cost(1_000_000),
    )
    .await;
    insert(
        pool,
        Row::ok("split-3", NOW, key_id, "mini")
            .provider("openai")
            .cost(3_000_000),
    )
    .await;

    let page = browser.get("/").await;
    assert_eq!(page.status, 200, "{}", page.body);
    let body = &page.body;

    let providers = chart_bars(body, "providers");
    assert_eq!(
        providers
            .iter()
            .map(|bar| (bar.day.as_str(), bar.value))
            .collect::<Vec<_>>(),
        vec![("openai", 3_000_000), ("deepseek", 2_000_000)],
        "both providers, highest cost first, sums per provider"
    );
    assert_eq!(
        providers[0].width, 100,
        "the costliest provider fills the track"
    );
    assert_eq!(providers[1].width, (100.0_f64 * 2.0 / 3.0).round() as i32);
    assert!(
        providers[0].title.contains("openai") && providers[0].title.contains("1 request"),
        "the tooltip names the provider and its request count: {}",
        providers[0].title
    );

    let aliases = chart_bars(body, "aliases");
    assert_eq!(
        aliases
            .iter()
            .map(|bar| (bar.day.as_str(), bar.value))
            .collect::<Vec<_>>(),
        vec![
            ("mini", 3_000_000),
            ("flash", 1_000_000),
            ("pro", 1_000_000),
        ],
        "each alias is its own bar, with its own cost"
    );

    // The raw tables under each chart still carry every name (nothing is hidden by
    // the chart's five-row summary).
    for name in ["deepseek", "openai", "mini", "flash", "pro"] {
        assert!(
            body.contains(&format!(
                "<td class=\"font-monospace text-break\">{name}</td>"
            )),
            "the raw table under the charts lists {name}"
        );
    }
}

// ---------------------------------------------------------------------------
// AC-2 — /usage: columns, filters, cursor pagination
// ---------------------------------------------------------------------------

/// AC-2: `/usage` lists rows newest first with the columns an operator bills on.
#[tokio::test]
async fn usage_lists_rows_newest_first_with_all_columns() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("usage-a"))
        .await;

    insert(
        pool,
        Row::ok("u-old", NOW - 2 * DAY_MS, key_id, "deepseek-flash"),
    )
    .await;
    insert(
        pool,
        Row::ok("u-new", NOW - DAY_MS, key_id, "deepseek-flash"),
    )
    .await;

    let page = browser.get("/usage").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(
        rendered_rows(&page.body),
        vec!["u-new", "u-old"],
        "newest first"
    );

    // HYP-491: the table keeps Time · Key · Alias · Provider · Model · Status ·
    // Latency · TTFT; tokens and cost moved to the row dialog.
    assert!(page.body.contains("900 ms"), "latency");
    assert!(page.body.contains("deepseek-chat"), "upstream model");
    assert!(page.body.contains("usage-a"), "key label");
    assert!(page.body.contains(">ok<"), "outcome badge");
    let tbody_start = page.body.find("<tbody>").expect("tbody");
    let tbody_end = page.body.find("</tbody>").expect("/tbody");
    let tbody = &page.body[tbody_start..tbody_end];
    assert!(
        !tbody.contains("1\u{202f}000") && !tbody.contains("1.234567"),
        "token and cost columns left the table: {tbody}"
    );

    let dialog = browser.get("/usage/u-new/dialog").await;
    assert_eq!(dialog.status, 200, "{}", dialog.body);
    assert!(dialog.body.contains("1\u{202f}000"), "prompt tokens");
    assert!(dialog.body.contains("1.234567"), "cost in micro-USD");
}

/// AC-2: every filter narrows the same query — date range, key, alias, outcome,
/// stream and "missing usage".
#[tokio::test]
async fn usage_filters_narrow_by_date_key_alias_outcome_stream_and_missing() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_a) = harness
        .create_key(&mut browser, &KeyFields::default().label("filter-a"))
        .await;
    let (_, key_b) = harness
        .create_key(&mut browser, &KeyFields::default().label("filter-b"))
        .await;

    insert(
        pool,
        Row::ok("f-a-ok", NOW - DAY_MS, key_a, "deepseek-flash"),
    )
    .await;
    insert(
        pool,
        Row::ok("f-b-ok", NOW - DAY_MS, key_b, "deepseek-pro")
            .outcome("upstream_error")
            .cost(0),
    )
    .await;
    insert(
        pool,
        Row::ok("f-a-stream", NOW - DAY_MS, key_a, "deepseek-flash").stream(Some(120)),
    )
    .await;
    insert(
        pool,
        Row::ok("f-a-missing", NOW - 10 * DAY_MS, key_a, "deepseek-flash").missing(),
    )
    .await;

    let all = browser.get("/usage").await;
    assert_eq!(rendered_rows(&all.body).len(), 4, "no filter: all four");

    let by_key = browser.get(&format!("/usage?key={key_a}")).await;
    assert_eq!(rendered_rows(&by_key.body).len(), 3, "key filter");

    let by_alias = browser.get("/usage?alias=deepseek-pro").await;
    assert_eq!(
        rendered_rows(&by_alias.body),
        vec!["f-b-ok"],
        "alias filter"
    );

    let by_outcome = browser.get("/usage?outcome=upstream_error").await;
    assert_eq!(
        rendered_rows(&by_outcome.body),
        vec!["f-b-ok"],
        "outcome filter"
    );

    let by_stream = browser.get("/usage?stream=1").await;
    assert_eq!(
        rendered_rows(&by_stream.body),
        vec!["f-a-stream"],
        "stream filter"
    );

    let by_missing = browser.get("/usage?missing=1").await;
    assert_eq!(
        rendered_rows(&by_missing.body),
        vec!["f-a-missing"],
        "missing filter"
    );

    // Date range: only the last UTC day, so the 10-day-old row drops out.
    let yesterday = llm_router::maintenance::utc_day(NOW - DAY_MS);
    let by_day = browser
        .get(&format!("/usage?from={yesterday}&to={yesterday}"))
        .await;
    let mut ids = rendered_rows(&by_day.body);
    ids.sort();
    assert_eq!(
        ids,
        vec!["f-a-ok", "f-a-stream", "f-b-ok"],
        "date range filter"
    );
}

/// AC-2: filters combine, and "no match" is stated explicitly.
#[tokio::test]
async fn usage_combined_filters_and_empty_state() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("combo"))
        .await;
    insert(pool, Row::ok("combo-ok", NOW, key_id, "deepseek-flash")).await;
    insert(
        pool,
        Row::ok("combo-fail", NOW, key_id, "deepseek-flash").outcome("upstream_error"),
    )
    .await;

    let combined = browser
        .get(&format!(
            "/usage?key={key_id}&alias=deepseek-flash&outcome=ok"
        ))
        .await;
    assert_eq!(rendered_rows(&combined.body), vec!["combo-ok"]);

    let none = browser.get("/usage?alias=does-not-exist").await;
    assert_eq!(none.status, 200);
    assert!(rendered_rows(&none.body).is_empty());
    assert!(
        none.body.contains("Không có request nào khớp bộ lọc"),
        "explicit empty state: {}",
        none.body
    );
}

/// AC-2: an invalid filter is a 400, never a 500 or a silently empty table.
#[tokio::test]
async fn usage_rejects_invalid_filters() {
    let (_harness, mut browser) = signed_in().await;

    for path in [
        "/usage?from=not-a-date",
        "/usage?outcome=not-an-outcome",
        "/usage?stream=2",
        "/usage?key=abc",
        "/usage?cursor=broken",
        "/usage?from=2026-05-10&to=2026-05-01",
        "/usage?limit=abc",
    ] {
        let reply = browser.get(path).await;
        assert_eq!(
            reply.status, 400,
            "{path} must be a client error: {}",
            reply.body
        );
    }
}

/// AC-2: with 250 rows the pages neither repeat nor lose a row, and a row that
/// arrives mid-scroll cannot shift the rest (which `OFFSET` would).
#[tokio::test]
async fn usage_pagination_over_250_rows_repeats_and_loses_nothing() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("page"))
        .await;

    // 250 rows, one per second, so `ts` ordering is unambiguous.
    let mut tx = pool.begin().await.expect("tx");
    for index in 0..250 {
        insert(
            &mut *tx,
            Row::ok(
                &format!("page-{index:03}"),
                NOW - (249 - index) * 1_000,
                key_id,
                "deepseek-flash",
            ),
        )
        .await;
    }
    tx.commit().await.expect("commit");

    // Walk every page through the rendered cursor link, exactly as an operator
    // would click through the table.
    let mut seen: Vec<String> = Vec::new();
    let mut path = "/usage".to_string();
    let mut pages = 0;
    loop {
        let page = browser.get(&path).await;
        assert_eq!(page.status, 200, "{}", page.body);
        let ids = rendered_rows(&page.body);
        assert!(!ids.is_empty(), "page {pages} is empty: {}", page.body);
        seen.extend(ids.iter().cloned());
        pages += 1;
        match cursor_from(&page.body) {
            Some(cursor) => path = format!("/usage?cursor={cursor}"),
            None => break,
        }
        assert!(pages < 20, "pagination must terminate");
    }
    assert_eq!(pages, 5, "250 rows at the default 50 per page");
    assert_eq!(seen.len(), 250, "no row is lost");

    let unique = {
        let mut deduped = seen.clone();
        deduped.sort_unstable();
        deduped.dedup();
        deduped
    };
    assert_eq!(unique.len(), 250, "no row is repeated across pages");

    // Newest first, all the way down.
    assert_eq!(seen.first().map(String::as_str), Some("page-249"));
    assert_eq!(seen.last().map(String::as_str), Some("page-000"));

    // A row that arrives between page 1 and page 2 does not shift the window.
    let first = browser.get("/usage").await;
    let page1 = rendered_rows(&first.body);
    insert(
        pool,
        Row::ok("page-late", NOW + 60_000, key_id, "deepseek-flash"),
    )
    .await;
    let cursor = cursor_from(&first.body).expect("a next cursor");
    let second = browser.get(&format!("/usage?cursor={cursor}")).await;
    let page2 = rendered_rows(&second.body);
    assert_eq!(page2.len(), 50);
    for id in &page1 {
        assert!(!page2.contains(id), "{id} must not repeat after an insert");
    }
}

/// AC-2, the case the cursor tiebreaker exists for: many rows share the same
/// `ts` (unix **ms**), and `id` order is **not** monotone with `ts` order — a
/// request that starts earlier can finish (and be appended) later, and the usage
/// writer batches, so `id` follows *write* order, not start order.
///
/// This is the test that pins `(ts < ? OR (ts = ? AND id < ?))` in
/// `src/admin/usage.rs`. Replace the tiebreaker with something coarser — e.g.
/// `(ts <= ? AND id < ?)`, which drops every row whose `ts` is older but whose
/// `id` is newer — and this test must go red: those rows are skipped for good
/// because the cursor only ever moves forward.
///
/// The previous 250-row test spaces rows one second apart, so it *cannot* see
/// that bug; it is kept as the "clean ordering" case.
#[tokio::test]
async fn usage_cursor_survives_ts_collisions_and_non_monotone_ids() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("collide"))
        .await;

    // 250 rows spread over 47 distinct millisecond values, and because the step is
    // 7 — coprime with 47 — the `ts` of consecutive `id`s jumps around instead of
    // descending. Two properties are deliberate:
    //
    //  * 250 is not a multiple of 47, so a `ts` group straddles the 50-row page
    //    boundary. A cursor that compares only `ts` (`ts < ?`) then drops the rest
    //    of that group; with equal-sized groups landing on page edges, such a
    //    cursor would slip through.
    //  * `id` order disagrees with `ts` order (inversions), so the row at the page
    //    boundary shares its `ts` with rows that still have a larger `id` — the
    //    exact case the `(ts, id)` tiebreaker exists to keep.
    let mut tx = pool.begin().await.expect("tx");
    for index in 0..250_i64 {
        insert(
            &mut *tx,
            Row::ok(
                &format!("collide-{index:03}"),
                NOW - ((index * 7) % 47) * 1_000,
                key_id,
                "deepseek-flash",
            ),
        )
        .await;
    }
    tx.commit().await.expect("commit");

    // Guard: the fixture must really collide, and `id` order must really differ
    // from `ts` order — otherwise this test would silently degrade into the
    // easy case above.
    let distinct_ts: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT ts) FROM usage_log WHERE request_id LIKE 'collide-%'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        distinct_ts, 47,
        "250 rows must share only 47 millisecond values, and 250 = 47 × 5 + 15 is \
         not a multiple of the 50-row page"
    );
    let inversions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM usage_log a JOIN usage_log b ON b.id = a.id + 1 \
          WHERE a.request_id LIKE 'collide-%' AND b.request_id LIKE 'collide-%' \
            AND a.ts > b.ts",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(
        inversions > 10,
        "consecutive ids must not follow ts order, otherwise the tiebreaker is \
         never exercised: {inversions} inversions"
    );

    // The page the operator should see: every row in `(ts DESC, id DESC)` order.
    let expected: Vec<String> = sqlx::query_scalar(
        "SELECT request_id FROM usage_log WHERE request_id LIKE 'collide-%' \
          ORDER BY ts DESC, id DESC",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(expected.len(), 250);
    // The first row is the highest `id` inside the newest millisecond — decided by
    // the tiebreaker, not by `ts`.
    let first_row = expected.first().cloned().expect("250 rows");
    let (first_ts, first_id): (i64, i64) =
        sqlx::query_as("SELECT ts, id FROM usage_log WHERE request_id = ?1")
            .bind(&first_row)
            .fetch_one(pool)
            .await
            .unwrap();
    let newest_ts: i64 =
        sqlx::query_scalar("SELECT MAX(ts) FROM usage_log WHERE request_id LIKE 'collide-%'")
            .fetch_one(pool)
            .await
            .unwrap();
    let max_id_in_group: i64 = sqlx::query_scalar("SELECT MAX(id) FROM usage_log WHERE ts = ?1")
        .bind(newest_ts)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(
        first_ts, newest_ts,
        "the first row is in the newest millisecond"
    );
    assert_eq!(
        first_id, max_id_in_group,
        "inside one millisecond the highest id comes first"
    );

    // Walk every page through the rendered cursor link.
    let mut seen: Vec<String> = Vec::new();
    let mut path = "/usage".to_string();
    let mut pages = 0;
    loop {
        let page = browser.get(&path).await;
        assert_eq!(page.status, 200, "{}", page.body);
        let ids = rendered_rows(&page.body);
        assert!(
            !ids.is_empty(),
            "page {pages} came back empty: {}",
            page.body
        );
        seen.extend(ids);
        pages += 1;
        assert!(pages < 40, "pagination must terminate");
        match cursor_from(&page.body) {
            Some(cursor) => path = format!("/usage?cursor={cursor}"),
            None => break,
        }
    }

    // Assert the harm first, so a broken cursor reports "rows lost", not "page
    // count differs" — the page count is only a consequence.
    assert_eq!(
        seen.len(),
        250,
        "walking the cursor must return every row exactly once, but {} of 250 came \
         back in {pages} pages — rows were skipped or repeated at a page boundary",
        seen.len()
    );
    assert_eq!(pages, 5, "250 rows at the default 50 per page");
    assert_eq!(
        seen, expected,
        "the pages must reproduce (ts DESC, id DESC) exactly: no row dropped at a \
         page boundary, none repeated, none out of order"
    );
}

// ---------------------------------------------------------------------------
// AC-3 — CSV export
// ---------------------------------------------------------------------------

/// AC-3: the export is a downloadable CSV with a header row and one line per
/// request, newest first.
#[tokio::test]
async fn csv_export_streams_the_filtered_rows() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("csv-key"))
        .await;

    insert(
        pool,
        Row::ok("csv-1", NOW, key_id, "deepseek-flash")
            .key_label("csv-key")
            .cost(2_500_000),
    )
    .await;
    insert(
        pool,
        Row::ok("csv-2", NOW - 1_000, key_id, "deepseek-pro")
            .outcome("upstream_error")
            .stream(Some(90))
            .cost(0),
    )
    .await;

    let reply = browser.get("/usage/export.csv").await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(
        reply.header("content-type"),
        Some("text/csv; charset=utf-8")
    );
    let disposition = reply.header("content-disposition").unwrap_or_default();
    assert!(
        disposition.starts_with("attachment; filename=\"usage-"),
        "download disposition: {disposition}"
    );
    assert_eq!(reply.header("cache-control"), Some("no-store"));

    let mut lines = reply.body.lines();
    let header = lines.next().expect("a header row");
    for column in [
        "request_id",
        "ts",
        "key_label",
        "alias",
        "provider_name",
        "upstream_model",
        "outcome",
        "stream",
        "status_code",
        "prompt_tokens",
        "completion_tokens",
        "cached_tokens",
        "cost_micro_usd",
        "latency_ms",
        "ttft_ms",
        "usage_source",
        "upstream_cost_micro_usd",
        "upstream_list_cost_micro_usd",
        "upstream_allowance_micro_usd",
        "upstream_billing_source",
    ] {
        assert!(
            header.contains(column),
            "header must carry {column}: {header}"
        );
    }

    let rows: Vec<&str> = lines.collect();
    assert_eq!(rows.len(), 2, "one line per request: {rows:?}");
    assert!(rows[0].starts_with("csv-1,"), "newest first: {}", rows[0]);
    assert!(rows[1].starts_with("csv-2,"));
    assert!(
        rows[0].contains("2500000"),
        "cost as micro-USD: {}",
        rows[0]
    );
    assert!(rows[1].contains("upstream_error"));
}

/// AC-3: the export honours the page's filters and quotes RFC 4180 correctly.
#[tokio::test]
async fn csv_export_applies_filters_and_escapes_values() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("csv,quoted\"key"))
        .await;

    insert(
        pool,
        Row::ok("csvq-1", NOW, key_id, "alias,with,commas")
            .key_label("csv,quoted\"key")
            .cost(1),
    )
    .await;
    insert(pool, Row::ok("csvq-2", NOW, key_id, "plain")).await;

    let filtered = browser.get("/usage/export.csv?alias=plain").await;
    assert_eq!(filtered.status, 200);
    let rows: Vec<&str> = filtered.body.lines().skip(1).collect();
    assert_eq!(rows.len(), 1, "the filter is applied: {rows:?}");
    assert!(rows[0].starts_with("csvq-2,"));

    let all = browser.get("/usage/export.csv").await;
    assert!(
        all.body.contains("\"csv,quoted\"\"key\""),
        "quotes are doubled: {}",
        all.body
    );
    assert!(
        all.body.contains("\"alias,with,commas\""),
        "comma-bearing alias is quoted: {}",
        all.body
    );
}

/// AC-3: a 10k-row export is complete — every row exactly once across the ten
/// keyset batches, without materialising the whole table.
#[tokio::test]
async fn csv_export_covers_every_row_across_batches() {
    let (harness, mut browser) = signed_in().await;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("bulk"))
        .await;

    // The AC's size: 10k rows is ten keyset batches. The response is streamed, so
    // this also proves the export does not build one 10k-row String in memory.
    let total = 10_000_i64;
    let mut tx = harness.state.pool.begin().await.expect("tx");
    for index in 0..total {
        insert(
            &mut *tx,
            Row::ok(
                &format!("bulk-{index:05}"),
                NOW - index * 1_000,
                key_id,
                "deepseek-flash",
            ),
        )
        .await;
    }
    tx.commit().await.expect("commit");

    let reply = browser.get("/usage/export.csv").await;
    assert_eq!(reply.status, 200);
    let rows: Vec<&str> = reply.body.lines().skip(1).collect();
    assert_eq!(rows.len() as i64, total, "every row exported exactly once");

    let mut ids: Vec<&str> = rows
        .iter()
        .map(|line| line.split(',').next().unwrap_or_default())
        .collect();
    ids.sort_unstable();
    let unique = {
        let mut deduped = ids.clone();
        deduped.dedup();
        deduped
    };
    assert_eq!(unique.len(), ids.len(), "no duplicated row");
    assert!(unique.contains(&"bulk-00000"));
    assert!(unique.contains(&format!("bulk-{:05}", total - 1).as_str()));
}

/// The export needs a session, exactly like the page.
#[tokio::test]
async fn csv_export_requires_an_admin_session() {
    let harness = Harness::start_fixed_clock(Arc::new(FixedClock::new(NOW))).await;
    let mut anonymous = harness.client();

    let reply = anonymous.get("/usage/export.csv").await;
    assert_eq!(reply.status, 302, "anonymous export must redirect");
    assert_eq!(reply.location.as_deref(), Some("/login"));
}

// ---------------------------------------------------------------------------
// AC-4 — /settings applies live
// ---------------------------------------------------------------------------

/// AC-4: saving `/settings` changes `site_name` on the next render — same
/// process, no restart — and the values survive a reload of the form.
#[tokio::test]
async fn settings_save_applies_immediately() {
    let (harness, mut browser) = signed_in().await;

    let csrf = browser.csrf("/settings").await;
    let reply = browser
        .post_form(
            "/settings",
            &[
                ("site_name", "Router nội bộ"),
                ("warn_ratio_default", "65"),
                ("usage_retention_days", "30"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 302, "save redirects: {}", reply.body);
    assert_eq!(
        reply.location.as_deref(),
        Some("/settings?ok=settings_saved")
    );

    let page = browser.get("/settings").await;
    assert_eq!(page.status, 200);
    assert!(
        page.body.contains("Router nội bộ"),
        "site name: {}",
        page.body
    );
    assert!(page.body.contains("value=\"65\""), "warn ratio prefilled");
    assert!(page.body.contains("value=\"30\""), "retention prefilled");

    // The layout of another page picks the new name up too (nothing cached).
    let dashboard = browser.get("/").await;
    assert!(dashboard.body.contains("Router nội bộ"));

    let stored: Vec<(String, String)> = sqlx::query_as(
        "SELECT key, value FROM setting WHERE key IN \
         ('site_name','warn_ratio_default','usage_retention_days') ORDER BY key",
    )
    .fetch_all(&harness.state.pool)
    .await
    .unwrap();
    assert_eq!(
        stored,
        vec![
            ("site_name".to_string(), "Router nội bộ".to_string()),
            ("usage_retention_days".to_string(), "30".to_string()),
            ("warn_ratio_default".to_string(), "65".to_string()),
        ]
    );
}

/// AC-4: the global `warn_ratio_default` governs the *next proxied request*, and
/// the effective threshold is the smaller of the key's own value and the global.
#[tokio::test]
async fn warn_ratio_default_governs_the_next_request() {
    let (harness, mut browser) = signed_in().await;

    // 10 micro-USD per request (prompt 10 × 0.2 + completion 10 × 0.8), a limit of
    // 1000 and 850 already settled: 85% used.
    let (plaintext, key_id) = harness
        .create_key(
            &mut browser,
            &KeyFields::default().label("warn").quota(1_000),
        )
        .await;
    sqlx::query("UPDATE client_key SET warn_ratio_pct = 95 WHERE id = ?1")
        .bind(key_id)
        .execute(&harness.state.pool)
        .await
        .unwrap();
    let (period_start, period_end) = Period::Month.bounds(NOW);
    sqlx::query(
        "INSERT INTO quota_window (client_key_id, period_kind, period_start, period_end, \
             used_micro_usd, pending_micro_usd, used_tokens, used_requests, updated_at) \
         VALUES (?1, 'month', ?2, ?3, 850, 0, 0, 1, 0)",
    )
    .bind(key_id)
    .bind(period_start)
    .bind(period_end)
    .execute(&harness.state.pool)
    .await
    .unwrap();

    let upstream = chat_upstream().await;
    let provider_id = harness
        .create_provider(&mut browser, "warnsrv", &upstream.uri(), "sk-upstream-test")
        .await;
    let created = harness
        .create_alias(
            &mut browser,
            "warn-alias",
            provider_id,
            "deepseek-chat",
            200_000,
            None,
            800_000,
        )
        .await;
    assert_eq!(created.status, 303, "alias create: {}", created.body);

    let body = r#"{"model":"warn-alias","max_tokens":10,
                   "messages":[{"role":"user","content":"hi"}]}"#;

    // 1. Key threshold 95, global 80 → the smaller (80) governs: 86% > 80% warns.
    let reply = browser
        .post_json("/v1/chat/completions", body, Some(&plaintext))
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(
        reply.header("x-quota-warning"),
        Some("1"),
        "86% is past the 80% default: {:?}",
        reply.headers
    );

    // 2. The operator moves the global threshold to 95 → 87% no longer warns.
    let csrf = browser.csrf("/settings").await;
    let saved = browser
        .post_form(
            "/settings",
            &[
                ("site_name", "llm-router"),
                ("warn_ratio_default", "95"),
                ("usage_retention_days", "90"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(saved.status, 302, "{}", saved.body);

    let after = browser
        .post_json("/v1/chat/completions", body, Some(&plaintext))
        .await;
    assert_eq!(after.status, 200, "{}", after.body);
    assert!(
        after.header("x-quota-warning").is_none(),
        "87% is below the new 95% default: {:?}",
        after.headers
    );
}

/// AC-4: settings are validated as a whole — a bad value re-renders the form with
/// a message and writes nothing.
#[tokio::test]
async fn settings_reject_invalid_values_without_writing() {
    let (harness, mut browser) = signed_in().await;
    let csrf = browser.csrf("/settings").await;

    let before: Vec<(String, String)> =
        sqlx::query_as("SELECT key, value FROM setting ORDER BY key")
            .fetch_all(&harness.state.pool)
            .await
            .unwrap();

    let reply = browser
        .post_form(
            "/settings",
            &[
                ("site_name", "Tên mới"),
                ("warn_ratio_default", "150"),
                ("usage_retention_days", "0"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 400, "invalid settings: {}", reply.body);
    assert!(
        reply.body.contains("1–100"),
        "the warn-ratio message: {}",
        reply.body
    );
    assert!(
        reply.body.contains("Số ngày lưu usage"),
        "the retention message: {}",
        reply.body
    );
    // The submitted values are echoed back so the bad field stays visible.
    assert!(reply.body.contains("Tên mới"));

    let after: Vec<(String, String)> =
        sqlx::query_as("SELECT key, value FROM setting ORDER BY key")
            .fetch_all(&harness.state.pool)
            .await
            .unwrap();
    assert_eq!(before, after, "nothing was written");
}

/// Any POST on the new pages must carry the CSRF token.
#[tokio::test]
async fn settings_and_session_forms_require_csrf() {
    let (_harness, mut browser) = signed_in().await;

    let settings = browser
        .post_form(
            "/settings",
            &[
                ("site_name", "hijacked"),
                ("warn_ratio_default", "50"),
                ("usage_retention_days", "30"),
            ],
        )
        .await;
    assert_eq!(settings.status, 403, "{}", settings.body);

    let revoke = browser.post_form("/sessions/abc/revoke", &[]).await;
    assert_eq!(revoke.status, 403, "{}", revoke.body);
}

// ---------------------------------------------------------------------------
// AC-5 — /sessions
// ---------------------------------------------------------------------------

/// AC-5: `/sessions` lists open sessions and a revoke takes effect on that
/// browser's very next request.
#[tokio::test]
async fn sessions_can_be_listed_and_revoked() {
    let (harness, mut browser) = signed_in().await;

    // A second browser logs in too, so there are two live sessions.
    let mut other = harness.client();
    assert_eq!(other.login().await.status, 302);

    let page = browser.get("/sessions").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.matches("owner@example.test").count() >= 2);
    assert!(
        page.body.contains("phiên này"),
        "the current session is marked"
    );

    let hashes = session_hashes(&page.body);
    assert!(hashes.len() >= 2, "two revoke forms: {hashes:?}");
    let current = browser
        .cookies_get(llm_router::admin::SESSION_COOKIE)
        .expect("cookie");
    let target = hashes
        .iter()
        .find(|hash| !current.starts_with(hash.as_str()))
        .expect("a session that is not this one")
        .clone();

    let csrf = browser.csrf("/sessions").await;
    let revoked = browser
        .post_form(&format!("/sessions/{target}/revoke"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(revoked.status, 302, "{}", revoked.body);
    assert_eq!(
        revoked.location.as_deref(),
        Some("/sessions?ok=session_revoked")
    );

    // The killed browser is sent back to /login on its next request.
    let kicked = other.get("/keys").await;
    assert_eq!(kicked.status, 302, "the revoked session is refused");
    assert_eq!(kicked.location.as_deref(), Some("/login"));

    // The surviving browser still works.
    assert_eq!(browser.get("/usage").await.status, 200);
}

/// AC-5: revoking your own session logs you out and clears the cookie.
#[tokio::test]
async fn revoking_the_current_session_logs_out() {
    let (_harness, mut browser) = signed_in().await;

    let page = browser.get("/sessions").await;
    // The current row is the one carrying the "phiên này" badge; take the hash of
    // the revoke form that follows that badge.
    let marker = page.body.find("phiên này").expect("badge");
    let after_marker = &page.body[marker..];
    let own_hash = session_hashes(after_marker)
        .first()
        .cloned()
        .expect("the current row's hash");

    let csrf = browser.csrf("/sessions").await;
    let revoked = browser
        .post_form(&format!("/sessions/{own_hash}/revoke"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(revoked.status, 302, "{}", revoked.body);
    assert_eq!(revoked.location.as_deref(), Some("/login"));
    assert!(
        !browser.has_cookie(llm_router::admin::SESSION_COOKIE),
        "the session cookie is cleared"
    );

    let after = browser.get("/").await;
    assert_eq!(after.location.as_deref(), Some("/login"));
}

/// The session hashes on a page, in document order.
fn session_hashes(html: &str) -> Vec<String> {
    let mut hashes = Vec::new();
    for chunk in html.split("/sessions/").skip(1) {
        if let Some(end) = chunk.find("/revoke") {
            hashes.push(chunk[..end].to_string());
        }
    }
    hashes
}

// ---------------------------------------------------------------------------
// AC-6 — retention job
// ---------------------------------------------------------------------------

/// AC-6: the retention job deletes rows older than `usage_retention_days` and
/// keeps newer ones (default 90 days).
#[tokio::test]
async fn retention_job_purges_only_rows_older_than_the_setting() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("retain"))
        .await;

    insert(pool, Row::ok("keep-now", NOW, key_id, "a")).await;
    insert(pool, Row::ok("keep-89d", NOW - 89 * DAY_MS, key_id, "a")).await;
    insert(pool, Row::ok("purge-91d", NOW - 91 * DAY_MS, key_id, "a")).await;
    insert(pool, Row::ok("purge-400d", NOW - 400 * DAY_MS, key_id, "a")).await;

    let stats = llm_router::maintenance::sweep_at(pool, NOW)
        .await
        .expect("sweep runs");
    assert!(stats.retention_ran, "the daily purge ran");
    assert_eq!(stats.retention_days, 90);
    assert_eq!(stats.purged_usage_rows, 2, "only the two old rows are gone");

    let left: Vec<String> = sqlx::query_scalar("SELECT request_id FROM usage_log ORDER BY ts")
        .fetch_all(pool)
        .await
        .unwrap();
    assert_eq!(left, vec!["keep-89d".to_string(), "keep-now".to_string()]);
}

/// AC-6: a new `usage_retention_days` governs the next sweep, and the purge runs
/// at most once per UTC day (recorded in `setting`, so a restart cannot double it).
#[tokio::test]
async fn retention_follows_the_setting_and_runs_once_a_day() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("retain2"))
        .await;

    let csrf = browser.csrf("/settings").await;
    browser
        .post_form(
            "/settings",
            &[
                ("site_name", "llm-router"),
                ("warn_ratio_default", "80"),
                ("usage_retention_days", "1"),
                ("_csrf", &csrf),
            ],
        )
        .await;

    insert(pool, Row::ok("r-now", NOW, key_id, "a")).await;
    insert(pool, Row::ok("r-2d", NOW - 2 * DAY_MS, key_id, "a")).await;

    let first = llm_router::maintenance::sweep_at(pool, NOW).await.unwrap();
    assert_eq!(first.retention_days, 1, "read from /settings");
    assert!(first.retention_ran);
    assert_eq!(first.purged_usage_rows, 1);

    insert(pool, Row::ok("r-2d-b", NOW - 2 * DAY_MS, key_id, "a")).await;
    let second = llm_router::maintenance::sweep_at(pool, NOW + 60_000)
        .await
        .unwrap();
    assert!(!second.retention_ran, "same UTC day: nothing to do");
    assert_eq!(second.purged_usage_rows, 0);

    let third = llm_router::maintenance::sweep_at(pool, NOW + DAY_MS)
        .await
        .unwrap();
    assert!(third.retention_ran, "a new UTC day purges again");
    assert_eq!(third.purged_usage_rows, 1);
}

/// AC-6: the purge never touches `quota_window` — a settled period keeps its
/// totals after its detail rows are gone.
#[tokio::test]
async fn retention_never_touches_quota_windows() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("retain3"))
        .await;

    let (period_start, period_end) = Period::Month.bounds(NOW);
    sqlx::query(
        "INSERT INTO quota_window (client_key_id, period_kind, period_start, period_end, \
             used_micro_usd, pending_micro_usd, used_tokens, used_requests, updated_at) \
         VALUES (?1, 'month', ?2, ?3, 4242, 0, 10, 1, 0)",
    )
    .bind(key_id)
    .bind(period_start)
    .bind(period_end)
    .execute(pool)
    .await
    .unwrap();

    insert(pool, Row::ok("q-old", NOW - 400 * DAY_MS, key_id, "a")).await;

    let stats = llm_router::maintenance::sweep_at(pool, NOW).await.unwrap();
    assert_eq!(stats.purged_usage_rows, 1);

    let used: i64 =
        sqlx::query_scalar("SELECT used_micro_usd FROM quota_window WHERE client_key_id = ?1")
            .bind(key_id)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(used, 4242, "the settled quota total is untouched");
}

/// AC-6: expired admin sessions are swept and live ones are kept.
#[tokio::test]
async fn expired_admin_sessions_are_swept() {
    let (harness, mut browser) = signed_in().await;
    let user_id: i64 = sqlx::query_scalar("SELECT id FROM admin_user LIMIT 1")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();

    sqlx::query(
        "INSERT INTO admin_session (token_hash, admin_user_id, csrf_token, created_at, \
             last_seen_at, expires_at, user_agent, ip) \
         VALUES ('expired-hash', ?1, 'csrf', 0, 0, ?2, 'ua', '127.0.0.1')",
    )
    .bind(user_id)
    .bind(NOW - 1)
    .execute(&harness.state.pool)
    .await
    .unwrap();

    let stats = llm_router::maintenance::sweep_at(&harness.state.pool, NOW)
        .await
        .unwrap();
    assert_eq!(stats.expired_sessions, 1);

    let rows: Vec<String> = sqlx::query_scalar("SELECT token_hash FROM admin_session")
        .fetch_all(&harness.state.pool)
        .await
        .unwrap();
    assert!(!rows.contains(&"expired-hash".to_string()));
    assert!(!rows.is_empty(), "the live session survives");

    assert_eq!(browser.get("/keys").await.status, 200);
}

// ---------------------------------------------------------------------------
// AC-8 — the pages never render secret material
// ---------------------------------------------------------------------------

/// AC-5: no admin page renders a stored secret — not the key hash, not the upstream
/// ciphertext, not the session token, not a client key plaintext. Every HTML page
/// the admin area can serve is checked, not just the T6 ones.
#[tokio::test]
async fn new_pages_never_render_secret_material() {
    let (harness, mut browser) = signed_in().await;
    let (plaintext, _key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("secret-check"))
        .await;

    let upstream = chat_upstream().await;
    let provider_id = harness
        .create_provider(&mut browser, "secretprov", &upstream.uri(), UPSTREAM_KEY)
        .await;
    harness
        .create_alias(
            &mut browser,
            "secret-alias",
            provider_id,
            "deepseek-chat",
            1,
            None,
            1,
        )
        .await;

    let reply = browser
        .post_json(
            "/v1/chat/completions",
            r#"{"model":"secret-alias","messages":[{"role":"user","content":"hi"}]}"#,
            Some(&plaintext),
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    // After `0003` the credential lives in the pool, not on the provider row
    // (`provider.api_key_*` stays as an empty, always-blank column).
    let ciphertext: String = sqlx::query_scalar(
        "SELECT provider_key.api_key_cipher FROM provider_key \
           JOIN provider ON provider.id = provider_key.provider_id \
          WHERE provider.name = 'secretprov'",
    )
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    assert!(!ciphertext.is_empty(), "the fixture must own a key");
    let blank: String =
        sqlx::query_scalar("SELECT api_key_cipher FROM provider WHERE name = 'secretprov'")
            .fetch_one(&harness.state.pool)
            .await
            .unwrap();
    assert!(
        blank.is_empty(),
        "B2: the provider row must never hold a key again"
    );
    let secret_hash: String = sqlx::query_scalar("SELECT secret_hash FROM client_key LIMIT 1")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    let session_cookie = browser
        .cookies_get(llm_router::admin::SESSION_COOKIE)
        .expect("cookie");

    harness.state.flush_usage().await;

    for path in [
        "/",
        "/providers",
        "/providers/new",
        "/models",
        "/models/new",
        "/keys",
        "/keys/new",
        "/usage",
        "/settings",
        "/sessions",
    ] {
        let page = browser.get(path).await;
        assert_eq!(page.status, 200, "{path}: {}", page.body);
        for secret in [&ciphertext, &secret_hash, &session_cookie, &plaintext] {
            assert!(
                !page.body.contains(secret.as_str()),
                "{path} must not render secret material"
            );
        }
        assert!(
            !page.body.contains("sk-upstream-"),
            "{path} leaks a key shape"
        );
        assert!(
            !page.body.contains("Bearer "),
            "{path} leaks a bearer value"
        );
    }
}

// ---------------------------------------------------------------------------
// AC-9 — the CSV column set matches the schema
// ---------------------------------------------------------------------------

/// AC-9: every CSV column is a real `usage_log` column, so the export can be
/// joined back into the database without a translation table.
#[tokio::test]
async fn csv_header_matches_the_usage_log_schema() {
    let harness = Harness::start_fixed_clock(Arc::new(FixedClock::new(NOW))).await;

    let columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('usage_log')")
            .fetch_all(&harness.state.pool)
            .await
            .unwrap();

    let header = llm_router::admin::usage::CSV_HEADER.trim_end();
    let exported: Vec<&str> = header.split(',').collect();
    assert!(!exported.is_empty());

    for column in &exported {
        assert!(
            columns.contains(&column.to_string()),
            "CSV column {column} is not a usage_log column"
        );
    }

    // The columns needed to reconcile a bill are all present.
    for required in [
        "request_id",
        "ts",
        "alias",
        "upstream_model",
        "prompt_tokens",
        "completion_tokens",
        "cached_tokens",
        "cost_micro_usd",
        "usage_source",
        // HYP-464: reconciling a bill needs both halves of the story.
        "upstream_cost_micro_usd",
        "upstream_allowance_micro_usd",
        "upstream_billing_source",
    ] {
        assert!(exported.contains(&required), "missing {required}");
    }
}

/// A wiremock chat-completions upstream that answers with a real `usage` block.
async fn chat_upstream() -> wiremock::MockServer {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            r#"{"id":"chatcmpl-1","object":"chat.completion",
                "choices":[{"index":0,"message":{"role":"assistant","content":"pong"},
                            "finish_reason":"stop"}],
                "usage":{"prompt_tokens":10,"completion_tokens":10,"total_tokens":20}}"#,
        ))
        .mount(&server)
        .await;
    server
}

// ---------------------------------------------------------------------------
// HYP-341 MINOR-3 — the dashboard carries the quota warning banner
// (`docs/spec.md §4.1` step 2), using the data it already reads.
// ---------------------------------------------------------------------------

/// Insert the current month's `quota_window` row for `key_id`.
async fn set_month_usage(harness: &Harness, key_id: i64, used_micro_usd: i64) {
    let (start, end) = Period::Month.bounds(NOW);
    sqlx::query(
        "INSERT INTO quota_window (client_key_id, period_kind, period_start, period_end, \
             used_micro_usd, pending_micro_usd, used_tokens, used_requests, updated_at) \
         VALUES (?1, 'month', ?2, ?3, ?4, 0, 0, 1, ?5) \
         ON CONFLICT(client_key_id, period_kind, period_start) \
         DO UPDATE SET used_micro_usd = excluded.used_micro_usd, updated_at = excluded.updated_at",
    )
    .bind(key_id)
    .bind(start)
    .bind(end)
    .bind(used_micro_usd)
    .bind(NOW)
    .execute(&harness.state.pool)
    .await
    .expect("quota_window row inserts");
}

#[tokio::test]
async fn the_dashboard_warns_when_a_key_crosses_its_effective_warn_ratio() {
    let (harness, mut browser) = signed_in().await;
    let (_, key_id) = harness
        .create_key(
            &mut browser,
            &KeyFields::default()
                .label("quota")
                .quota(1_000_000)
                .warn(80),
        )
        .await;

    // No quota window yet → nothing to warn about.
    let page = browser.get("/").await;
    assert_eq!(page.status, 200);
    assert!(
        !page.body.contains("data-quota-banner"),
        "no key has spent anything yet"
    );

    // 60 % of the limit with a per-key threshold of 80 % and a global default of
    // 80 % → still below the effective threshold.
    set_month_usage(&harness, key_id, 600_000).await;
    let page = browser.get("/").await;
    assert!(
        !page.body.contains("data-quota-banner"),
        "60 % is below the effective 80 % threshold"
    );

    // The global default is the *lower* half of the effective threshold: 55 %
    // makes 60 % a warning even though the key itself says 80 %.
    llm_router::db::put_setting(&harness.state.pool, "warn_ratio_default", "55", NOW)
        .await
        .expect("the setting is writable");
    let page = browser.get("/").await;
    assert_eq!(page.status, 200);
    assert!(
        page.body.contains("data-quota-banner"),
        "60 % of the limit is at/over the effective 55 % threshold: {}",
        page.body
    );
    assert!(
        page.body.contains("1 client key"),
        "the banner counts the keys over the threshold: {}",
        page.body
    );
}

// ---------------------------------------------------------------------------
// HYP-464 — `/usage` shows what the upstream charged next to what we charged
// ---------------------------------------------------------------------------

/// The two numbers must be **side by side and never merged**: `cost_micro_usd`
/// is our alias price (the one quota blocks on), the `upstream_*` columns are
/// what the provider said it billed. A row the provider said nothing about stays
/// an em dash — rendering a `0` there would look like "this request was free".
#[tokio::test]
async fn usage_shows_the_upstream_cost_and_allowance_beside_our_price() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("go-key"))
        .await;

    // Inside the Go allowance: the upstream billed 0 from the balance and 45
    // micro-USD from the monthly allowance. Our alias price is unrelated.
    insert(
        pool,
        Row::ok("go-1", NOW, key_id, "go-flash")
            .key_label("go-key")
            .cost(1_234_567)
            .upstream(0, 45, "go"),
    )
    .await;
    // A provider that reports no billing block at all.
    insert(
        pool,
        Row::ok("plain-1", NOW - 1_000, key_id, "ds-flash")
            .key_label("go-key")
            .cost(10),
    )
    .await;

    let page = browser.get("/usage").await;
    assert_eq!(page.status, 200, "{}", page.body);
    // HYP-491: the money columns left the table; the row dialog still carries
    // the three separate numbers side by side.
    let tbody_start = page.body.find("<tbody>").expect("tbody");
    let tbody_end = page.body.find("</tbody>").expect("/tbody");
    let tbody = &page.body[tbody_start..tbody_end];
    for moved in ["1.234567", "0.000045", "list 0.000001"] {
        assert!(
            !tbody.contains(moved),
            "{moved} belongs to the row dialog, not the table: {tbody}"
        );
    }

    let go = browser.get("/usage/go-1/dialog").await;
    assert_eq!(go.status, 200, "{}", go.body);
    assert!(
        go.body.contains("1.234567"),
        "our own price is still shown: {}",
        go.body
    );
    assert!(
        go.body.contains("0.000000"),
        "an upstream cost of 0 is a real report and must be shown: {}",
        go.body
    );
    assert!(
        go.body.contains("0.000045"),
        "the allowance this request consumed: {}",
        go.body
    );
    assert!(
        go.body.contains("list 0.000001 · go"),
        "list price and billing source on the second line: {}",
        go.body
    );

    // The row without a billing block says so instead of faking 0, on both
    // money fields of the dialog.
    let plain = browser.get("/usage/plain-1/dialog").await;
    assert_eq!(plain.status, 200, "{}", plain.body);
    assert_eq!(
        plain.body.matches("— upstream không báo").count(),
        2,
        "the dialog without upstream numbers says so for cost and allowance: {}",
        plain.body
    );
    assert!(
        !plain.body.contains("0.000000 USD") && !plain.body.contains("list "),
        "no fake 0 or list note where the upstream reported nothing: {}",
        plain.body
    );
}

/// The export carries the same four columns so a bill can be reconciled outside
/// the dashboard — empty when the upstream reported nothing.
#[tokio::test]
async fn csv_export_carries_the_upstream_billing_columns() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("go-key"))
        .await;

    insert(
        pool,
        Row::ok("go-1", NOW, key_id, "go-flash")
            .key_label("go-key")
            .cost(1_234_567)
            .upstream(0, 45, "go"),
    )
    .await;
    insert(
        pool,
        Row::ok("plain-1", NOW - 1_000, key_id, "ds-flash").key_label("go-key"),
    )
    .await;

    let reply = browser.get("/usage/export.csv").await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let body = reply.body;

    let go = body
        .lines()
        .find(|line| line.starts_with("go-1,"))
        .expect("the Go row is exported");
    assert!(
        go.ends_with(",1234567,900,,upstream,0,1,45,go"),
        "our cost and the upstream's numbers travel together: {go}"
    );

    let plain = body
        .lines()
        .find(|line| line.starts_with("plain-1,"))
        .expect("the plain row is exported");
    assert!(
        plain.ends_with(",upstream,,,,"),
        "no billing block => four empty fields, never 0: {plain}"
    );
}

/// HYP-466 AC-1: a row the upstream gave `opencode.list_cost` + `billing_source`
/// but **no** `usage.cost` shows those two on `/usage` **and** in the row dialog,
/// while the upstream charge stays an em dash; a row with nothing still shows
/// `—` with its note, never a fake 0.
#[tokio::test]
async fn usage_list_and_dialog_show_list_price_without_the_charge() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("go-key"))
        .await;

    insert(
        pool,
        Row::ok("list-only", NOW, key_id, "go-flash")
            .key_label("go-key")
            .cost(0)
            .list_only(750_000),
    )
    .await;
    insert(
        pool,
        Row::ok("silent", NOW - 1_000, key_id, "ds-flash").key_label("go-key"),
    )
    .await;

    let page = browser.get("/usage").await;
    assert_eq!(page.status, 200, "{}", page.body);
    // HYP-491: the list price and the missing-charge note moved off the table;
    // they are read in the row dialog below.
    assert!(
        !page.body.contains("giá list 0.750000 · go"),
        "the list price is no longer a table column: {}",
        page.body
    );

    let dialog = browser.get("/usage/list-only/dialog").await;
    assert_eq!(dialog.status, 200, "{}", dialog.body);
    assert!(
        dialog.body.contains("giá list 0.750000 · go"),
        "the dialog shows the list price and billing source: {}",
        dialog.body
    );
    assert!(
        dialog.body.contains("— upstream không báo"),
        "the charge itself is still unknown, not 0: {}",
        dialog.body
    );
    let silent = browser.get("/usage/silent/dialog").await;
    assert_eq!(silent.status, 200, "{}", silent.body);
    assert!(
        silent.body.contains("— upstream không báo"),
        "a row with no upstream numbers says so: {}",
        silent.body
    );
    assert!(
        !silent.body.contains("giá list"),
        "nothing to note means no note line: {}",
        silent.body
    );
}

// ---------------------------------------------------------------------------
// HYP-471 — the request dialog shows how many attempts it took, and why the
// earlier ones failed. The data was already in `usage_log`; only the read path
// was missing it.
// ---------------------------------------------------------------------------

/// A trail shaped exactly like `routing::trail_json` writes it
/// (`src/routing/mod.rs:46`), with two failed attempts.
const TWO_FAILURES: &str = r#"[{"n":1,"target_id":7,"provider":"deepseek","key_hint":"9f3c",
    "model":"deepseek-chat","status":429,"class":"key_rate_limited","latency_ms":120,
    "cooldown_ms":4000},{"n":2,"target_id":8,"provider":"deepseek-eu","key_hint":"1a2b",
    "model":"deepseek/deepseek-chat","status":503,"class":"upstream_unavailable",
    "latency_ms":250,"cooldown_ms":0}]"#;

/// The `<td>` texts of the dialog's retry table, row by row.
fn attempt_rows(html: &str) -> Vec<Vec<String>> {
    let Some(start) = html.find("<tbody>") else {
        return Vec::new();
    };
    let body = &html[start..html.find("</tbody>").expect("a closed tbody")];
    body.split("<tr>")
        .skip(1)
        .map(|row| {
            row.split("<td")
                .skip(1)
                .map(|cell| {
                    // Drop the opening tag's attributes (up to and including its
                    // `>`), then the closing `</td`. Splitting on `>` alone would
                    // eat the `>` of `</td>` and leave it in the value.
                    let inner = cell
                        .split_once('>')
                        .map(|(_, rest)| rest)
                        .unwrap_or_default();
                    let text = inner.split("</td").next().unwrap_or_default();
                    text.trim().to_string()
                })
                .collect()
        })
        .collect()
}

/// AC-1: one attempt is stated in words and mounts no empty table — "no retry
/// recorded" and "retried and lost the trail" must not look the same.
#[tokio::test]
async fn usage_dialog_says_no_retry_when_the_first_attempt_succeeded() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("attempt-once"))
        .await;
    insert(
        pool,
        Row::ok("at-1", NOW, key_id, "ds-flash").stream(Some(120)),
    )
    .await;

    let dialog = browser.get("/usage/at-1/dialog").await;
    assert_eq!(dialog.status, 200, "{}", dialog.body);
    assert!(
        dialog.body.contains("1 lần thử — không retry"),
        "the dialog states the single attempt: {}",
        dialog.body
    );
    assert!(
        !dialog.body.contains("<tbody>") && !dialog.body.contains("thử thất bại"),
        "no retry => no table at all: {}",
        dialog.body
    );
    // The fields the operator opened the dialog for are untouched.
    assert!(dialog.body.contains("900 ms"), "latency stays");
    assert!(dialog.body.contains("120 ms"), "ttft stays");
}

/// AC-2: three attempts with a two-entry trail renders every field of every
/// entry, in order, next to latency and ttft.
#[tokio::test]
async fn usage_dialog_lists_every_failed_attempt_with_its_numbers() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("attempt-three"))
        .await;
    insert(
        pool,
        Row::ok("at-3", NOW, key_id, "ds-flash")
            .outcome("ok")
            .attempts(3, TWO_FAILURES),
    )
    .await;

    let dialog = browser.get("/usage/at-3/dialog").await;
    assert_eq!(dialog.status, 200, "{}", dialog.body);
    assert!(
        dialog.body.contains("3 lần thử"),
        "the attempt count is the count, not the trail length: {}",
        dialog.body
    );

    let rows = attempt_rows(&dialog.body);
    assert_eq!(rows.len(), 2, "one row per trail entry: {}", dialog.body);
    assert_eq!(
        rows[0],
        vec![
            "#1",       // n
            "deepseek", // provider
            "deepseek-chat",
            "9f3c", // key_hint, 4 chars — never the key
            "429",
            "key_rate_limited",
            "120 ms",
            "4\u{202f}000 ms", // cooldown_ms grouped
        ],
        "first failure, every field: {}",
        dialog.body
    );
    assert_eq!(
        rows[1],
        vec![
            "#2",
            "deepseek-eu",
            "deepseek/deepseek-chat",
            "1a2b",
            "503",
            "upstream_unavailable",
            "250 ms",
            "—", // 0 = no cooldown, not "0 ms"
        ],
        "second failure, every field: {}",
        dialog.body
    );
}

/// AC-3: a trail that is not JSON we understand must not 500 the read path and
/// must not hide the latency the dialog exists for.
#[tokio::test]
async fn usage_dialog_survives_an_unreadable_trail() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("attempt-broken"))
        .await;
    insert(
        pool,
        Row::ok("at-broken", NOW, key_id, "ds-flash").attempts(2, "{not json at all"),
    )
    .await;
    // A well-formed JSON document of the wrong shape is the other half of the
    // same failure: an array is required, so an object is unreadable too.
    insert(
        pool,
        Row::ok("at-object", NOW - 1_000, key_id, "ds-flash").attempts(2, r#"{"n":1}"#),
    )
    .await;

    for id in ["at-broken", "at-object"] {
        let dialog = browser.get(&format!("/usage/{id}/dialog")).await;
        assert_eq!(dialog.status, 200, "{id}: {}", dialog.body);
        assert!(
            dialog.body.contains("trail không đọc được"),
            "{id}: the summary says so instead of lying with a count: {}",
            dialog.body
        );
        assert!(
            dialog.body.contains("sai định dạng"),
            "{id}: the note explains it: {}",
            dialog.body
        );
        assert!(
            !dialog.body.contains("<tbody>"),
            "{id}: no half-parsed table: {}",
            dialog.body
        );
        assert!(
            dialog.body.contains("900 ms"),
            "{id}: latency still renders: {}",
            dialog.body
        );
        assert!(
            dialog.body.contains("2 lần thử"),
            "{id}: the stored attempt count is still shown: {}",
            dialog.body
        );
    }
}

/// AC-4 (regression): the retry columns ride along in the shared `SELECT` for the
/// list rows too, and neither the CSV shape nor the list page gained a column.
#[tokio::test]
async fn the_retry_columns_stay_out_of_the_list_and_the_csv() {
    let (harness, mut browser) = signed_in().await;
    let pool = &harness.state.pool;
    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("attempt-csv"))
        .await;
    insert(
        pool,
        Row::ok("at-csv", NOW, key_id, "ds-flash").attempts(2, TWO_FAILURES),
    )
    .await;

    let page = browser.get("/usage").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(rendered_rows(&page.body), vec!["at-csv"]);

    let header = browser.get("/usage/export.csv").await;
    assert_eq!(header.status, 200, "{}", header.body);
    let header = header.body.lines().next().unwrap_or_default().to_string();
    assert!(
        !header.contains("attempt"),
        "the export shape is unchanged: {header}"
    );
}
