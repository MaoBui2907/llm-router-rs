//! `GET /` — the dashboard (`docs/api.md §2`, `docs/tasks.md §T6` AC-1).
//!
//! Everything on this page comes from one of four places:
//!
//! * the **14-day rollup** — `v_usage_daily` (`docs/schema.md §9`), the view the
//!   spec names as the dashboard source, aggregated per UTC day;
//! * **top keys** — `usage_log` over the same window, five rows, ordered by
//!   settled cost. The label is the snapshot taken at request time, so a renamed
//!   or deleted key still shows what it spent;
//! * the **provider / alias split** — the same window grouped two ways in one
//!   `UNION ALL` statement, so the distributions cost the page a single query;
//! * **provider status** — `provider` left-joined to its live aliases.
//!
//! The window is computed from the injectable clock (`state.now()`), not from
//! SQLite's `now()`, so a test can own "today" and assert on exact days.
//!
//! ## Charts are SVG the server draws (HYP-460)
//!
//! `docs/spec.md §2` forbids a build step and a CDN, and `base.html` promises
//! every page renders without JavaScript, so the dashboard plots its numbers as
//! **inline SVG built here**: a chart is a list of `<rect>`s whose coordinates
//! are already in the SVG's own viewBox units. The template only loops — there is
//! no arithmetic in markup, no `style=`, and no `<script>`.
//!
//! Two consequences worth naming:
//!
//! * **The numbers stay assertable.** Each `<rect>` carries `data-day`,
//!   `data-series` and `data-value`, so `tests/dashboard_usage.rs` can read the
//!   plotted value back and compare it with the seeded `usage_log` instead of
//!   trusting a picture. `scripts/qa/dashboard-charts-probe.mjs` does the same
//!   through a real browser and also checks the layout at 360/768/1200 px.
//! * **Colour is a Bootstrap class, never a literal.** Rectangles are filled with
//!   `currentColor` inside a `<g class="text-…">`, so `theme.css` and
//!   `scripts/ci/ui-config.mjs` stay untouched and the static UI gate
//!   (`scripts/ci/ui-gate.mjs`) resolves every class against Bootstrap dist.
//!
//! Secrets: every field rendered here is a count, a price, a name or a badge.
//! No ciphertext, no `last4`, no client secret, no upstream base URL — the charts
//! plot provider and alias *names* only (`docs/api.md §2`).

use askama::Template;
use axum::extract::State;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Router};
use sqlx::FromRow;

use crate::admin::view::{self, Base, Nav};
use crate::admin::{AdminError, AdminSession};
use crate::settings;
use crate::state::AppState;

/// Days shown in the rollup (`docs/tasks.md §T6` AC-1: 14 days).
pub const DASHBOARD_DAYS: i64 = 14;
/// How many keys the "top spenders" card lists.
pub const TOP_KEYS: i64 = 5;
/// How many provider / alias rows a distribution chart lists before the tail is
/// only visible in the raw table under it.
pub const TOP_BREAKDOWNS: usize = 5;

// --- chart geometry -------------------------------------------------------
//
// Every chart is drawn **without any text inside the SVG**. A 720-unit canvas
// squeezed into a 300 px phone card shrinks an 11 px label to 4 px — unreadable
// — and no media query can fix it here: `theme.css` is token-only and the UI gate
// forbids inline `style`. So the numbers, the day labels and the row names are
// real HTML text (legible at any width, selectable, read by screen readers) and
// the SVG only carries geometry, stretched to its container.
//
// Daily charts keep **1 unit = 1 px vertically** (`height` = viewBox height, no
// vertical scaling) and stretch only horizontally via
// `preserveAspectRatio="none"`, so a bar's height in the DOM equals its
// `height` attribute — the invariant the tests assert. Horizontal bars are a
// 0..100 share of the track, also stretched, so a bar fills its row exactly.
const CHART_W: i32 = 720;
/// Left edge of the plot area.
const PLOT_LEFT: i32 = 2;
/// Right edge of the plot area.
const PLOT_RIGHT: i32 = 718;
/// Top of the tallest possible bar.
const PLOT_TOP: i32 = 0;
/// The baseline: zero. Doubles as the SVG's pixel height.
const PLOT_BOTTOM: i32 = 152;
const PLOT_H: i32 = PLOT_BOTTOM - PLOT_TOP;
/// One day = one column.
const SLOT_W: i32 = (PLOT_RIGHT - PLOT_LEFT) / DASHBOARD_DAYS as i32;
/// The bar inside a column, with breathing room on both sides.
const BAR_W: i32 = SLOT_W - 18;
/// One x-axis label every N days. 14 labels under a 300 px chart is 21 px each —
/// narrower than `08/12` — so the axis names every second day.
const DAY_LABEL_STEP: usize = 2;
/// Horizontal bars: the track is 0..100 and the browser stretches it to the row.
const H_TRACK: i32 = 100;
const H_BAR_H: i32 = 8;

pub fn routes() -> Router<AppState> {
    Router::new().route("/", get(index))
}

#[derive(FromRow)]
struct DayRow {
    day: String,
    requests: i64,
    prompt_tokens: i64,
    completion_tokens: i64,
    cost_micro_usd: i64,
    /// `SUM` over the view's nullable columns: `None` means **every** request of
    /// that day carried no upstream report (`docs/schema.md §7.4`, U1) — never
    /// folded into `0` here, because `0` is a real answer (Go allowance).
    upstream_cost_micro_usd: Option<i64>,
    upstream_list_cost_micro_usd: Option<i64>,
    requests_upstream_reported: i64,
    requests_billing_free: i64,
    requests_billing_balance: i64,
    requests_billing_go: i64,
    requests_billing_go_plus: i64,
    requests_billing_byok: i64,
    requests_billing_other: i64,
    requests_missing_usage: i64,
    requests_failed: i64,
}

/// How many requests of a period the upstream billed under each source
/// (`usage.opencode.billing_source`), counted by `v_usage_daily`.
///
/// The names are the ones upstream documents today; `0007` deliberately does not
/// restrict the column, so an unseen source lands in `other` instead of
/// vanishing from the count (`0008`, V4).
#[derive(Default, Clone, Copy)]
struct BillingCounts {
    free: i64,
    balance: i64,
    go: i64,
    go_plus: i64,
    byok: i64,
    other: i64,
}

impl BillingCounts {
    /// The slide text for the KPI card and the day table; empty when the upstream
    /// reported no source at all.
    fn summary(&self) -> String {
        crate::admin::usage::billing_summary(&[
            (self.free, "free"),
            (self.balance, "balance"),
            (self.go, "go"),
            (self.go_plus, "go-plus"),
            (self.byok, "byok"),
            (self.other, "nguồn khác"),
        ])
    }

    fn add(&mut self, other: &BillingCounts) {
        self.free = self.free.saturating_add(other.free);
        self.balance = self.balance.saturating_add(other.balance);
        self.go = self.go.saturating_add(other.go);
        self.go_plus = self.go_plus.saturating_add(other.go_plus);
        self.byok = self.byok.saturating_add(other.byok);
        self.other = self.other.saturating_add(other.other);
    }
}

/// One day of the window with its **raw** numbers. The table formats them, the
/// charts scale them; both read the same values, so a chart cannot disagree with
/// the numbers printed under it.
///
/// `Default` exists so a test can name only the day it cares about — `requests:
/// 0, cost: 0` would otherwise have to be repeated (and can lie about a day
/// being silent).
#[derive(Default)]
struct DayPoint {
    day: String,
    requests: i64,
    prompt: i64,
    completion: i64,
    cost: i64,
    upstream_cost: Option<i64>,
    upstream_list: Option<i64>,
    billing: BillingCounts,
    missing: i64,
    failed: i64,
}

pub struct DayView {
    pub day: String,
    pub requests: String,
    pub prompt_tokens: String,
    pub completion_tokens: String,
    /// `cost_micro_usd` — internal, alias price × tokens.
    pub cost: String,
    /// `upstream_cost_micro_usd` — what the upstream really charged, `—` when it
    /// reported nothing that day.
    pub upstream_cost: String,
    /// `upstream_list_cost_micro_usd` — the list price, `—` when not reported.
    pub upstream_list: String,
    /// `go 3 · go-plus 1`, empty when the upstream named no source.
    pub billing: String,
    pub missing: String,
    pub failed: String,
}

#[derive(FromRow)]
struct TopKeyRow {
    client_key_id: Option<i64>,
    label: Option<String>,
    cost_micro_usd: i64,
    requests: i64,
}

pub struct TopKeyView {
    pub label: String,
    pub key_id: Option<i64>,
    pub cost: String,
    pub requests: String,
}

/// One row of the provider/alias split: the same `UNION ALL` statement returns
/// both groups, distinguished by `kind`.
#[derive(FromRow)]
struct BreakdownRow {
    kind: String,
    name: Option<String>,
    cost_micro_usd: i64,
    requests: i64,
}

/// One name in a provider/alias/raw table.
pub struct BreakdownView {
    pub name: String,
    pub cost: String,
    pub requests: String,
}

#[derive(FromRow)]
struct ProviderStatusRow {
    name: String,
    display_name: String,
    enabled: i64,
    auth_kind: String,
    live_aliases: i64,
}

pub struct ProviderStatusView {
    pub name: String,
    pub display_name: String,
    pub key_label: &'static str,
    pub live_aliases: i64,
    pub enabled: bool,
}

#[derive(FromRow)]
struct TotalsRow {
    providers_live: i64,
    providers_enabled: i64,
    aliases_live: i64,
    keys_live: i64,
    keys_with_quota: i64,
    pending_micro_usd: i64,
    /// Active keys whose current period is at/over their **effective** warning
    /// threshold (`HYP-341` MINOR-3, `docs/spec.md §4.1` step 2).
    keys_over_warn: i64,
}

// --- chart view models ----------------------------------------------------

/// One `<rect>` of a chart, positioned in viewBox units.
pub struct BarView {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// `YYYY-MM-DD`, or the row name for a horizontal chart.
    pub day: String,
    /// The series this bar belongs to (`cost`, `prompt`, `completion`, `ok`,
    /// `failed`, `missing`, `share`).
    pub series: &'static str,
    /// The raw number the height was scaled from, in micro-USD / tokens /
    /// requests depending on the chart.
    pub value: i64,
    /// The `<title>` tooltip: day, series and the number in the chart's unit.
    pub title: String,
}

/// Bars that share a colour and a legend entry.
pub struct SeriesView {
    pub label: String,
    /// Bootstrap colour word: `primary`, `secondary`, `success` or `danger`.
    /// The template maps it to a `text-*` class so the fill follows
    /// `currentColor`.
    pub tone: &'static str,
    pub bars: Vec<BarView>,
}

/// A y-axis step. `y` places its gridline in the SVG; `label` is printed in the
/// HTML column beside the plot.
pub struct TickView {
    pub y: i32,
    pub label: String,
}

/// A stacked/grouped bar chart over the 14-day window.
pub struct DailyChartView {
    /// `data-chart` hook the tests and the QA probe slice on.
    pub hook: &'static str,
    pub heading: String,
    pub unit: &'static str,
    pub aria: String,
    pub series: Vec<SeriesView>,
    /// Top (the max) first, so a `justify-content-between` column lines the
    /// numbers up with their gridlines.
    pub ticks: Vec<TickView>,
    /// The widest tick label — an invisible spacer of exactly that text keeps the
    /// day labels under the plot area instead of under the axis column.
    pub axis_spacer: String,
    /// One label every [`DAY_LABEL_STEP`] days, oldest first.
    pub labels: Vec<String>,
    /// False when every plotted value is zero: the card then says so instead of
    /// drawing an empty axis that reads like a crash.
    pub has_data: bool,
    pub empty: String,
    pub width: i32,
    pub height: i32,
    pub plot_left: i32,
    pub plot_right: i32,
    pub plot_bottom: i32,
    pub stacked: bool,
}

/// One horizontal bar: a name, its share of the track and the formatted value.
pub struct RowBarView {
    pub label: String,
    pub name: String,
    pub value: String,
    pub raw: i64,
    /// 0..100 of the bar track.
    pub percent: i32,
    pub requests: String,
    pub title: String,
}

/// A horizontal bar chart — the shape the top-keys and provider/alias cards use.
pub struct BreakdownChartView {
    pub hook: &'static str,
    pub aria: String,
    pub tone: &'static str,
    pub rows: Vec<RowBarView>,
    pub has_data: bool,
    pub empty: String,
    pub title: String,
    pub track: i32,
    pub bar_h: i32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AxisDomain {
    Usd,
    Tokens,
    Requests,
}

/// Stacked (sum to the day's total) or grouped (independent counts).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ChartMode {
    Stacked,
    Grouped,
}

struct ChartSeries {
    key: &'static str,
    label: &'static str,
    tone: &'static str,
    unit_word: &'static str,
    values: Vec<i64>,
}

struct ChartSpec {
    hook: &'static str,
    heading: String,
    unit: &'static str,
    domain: AxisDomain,
    mode: ChartMode,
    empty: String,
}

#[derive(Template)]
#[template(path = "dashboard.html")]
struct DashboardTemplate {
    base: Base,
    days: Vec<DayView>,
    charts: Vec<DailyChartView>,
    top_keys: Vec<TopKeyView>,
    top_keys_chart: BreakdownChartView,
    provider_chart: BreakdownChartView,
    alias_chart: BreakdownChartView,
    providers_by_provider: Vec<BreakdownView>,
    providers_by_alias: Vec<BreakdownView>,
    providers: Vec<ProviderStatusView>,
    period_label: String,
    /// `cost_micro_usd` total — alias price × tokens, the number quota settles on.
    total_cost: String,
    /// `upstream_cost_micro_usd` total — what the upstream really took off the
    /// balance, `—` when no day in the window reported.
    total_upstream_cost: String,
    /// `upstream_list_cost_micro_usd` total, `—` when not reported.
    total_upstream_list: String,
    /// `go 12 · go-plus 3`, empty when the upstream named no source.
    upstream_billing: String,
    /// Requests whose upstream sent a billing block — the denominator behind the
    /// `—` above, so "no data" reads as "0 reported", not as "cost 0".
    total_upstream_reported: i64,
    /// The three names from `admin::usage`, so a card here and a column on
    /// `/usage` cannot call the same number two different things.
    label_upstream_cost: &'static str,
    label_upstream_list: &'static str,
    label_internal_cost: &'static str,
    total_requests: String,
    total_tokens: String,
    total_missing: i64,
    /// The badge copy for `total_missing`, built here because askama 0.12 has no
    /// string concatenation operator inside a call.
    missing_text: String,
    total_failed: i64,
    providers_live: i64,
    providers_enabled: i64,
    aliases_live: i64,
    keys_live: i64,
    keys_with_quota: i64,
    pending: String,
    /// Keys over the warning threshold, and the global threshold the banner
    /// names. Both come from statements this page already ran.
    keys_over_warn: i64,
    warn_ratio_pct: i64,
    has_traffic: bool,
    top_keys_truncated: bool,
}

/// `GET /`.
async fn index(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
) -> Result<Response, AdminError> {
    let settings = settings::load(&state.pool).await?;
    let base = Base::from_settings(&settings, &session, Nav::Dashboard, view::Flash::NONE);

    let now = state.now();
    let today = crate::maintenance::utc_day(now);
    let since = crate::maintenance::utc_day(now - (DASHBOARD_DAYS - 1) * 86_400_000);

    // 1. The 14-day rollup, straight from the view the spec designates. The three
    //    money columns are summed side by side and never into each other; the
    //    upstream ones stay nullable so "not reported" survives the fold.
    let rows: Vec<DayRow> = sqlx::query_as(
        "SELECT day, \
                CAST(SUM(requests) AS INTEGER) AS requests, \
                CAST(SUM(prompt_tokens) AS INTEGER) AS prompt_tokens, \
                CAST(SUM(completion_tokens) AS INTEGER) AS completion_tokens, \
                CAST(SUM(cost_micro_usd) AS INTEGER) AS cost_micro_usd, \
                CAST(SUM(upstream_cost_micro_usd) AS INTEGER) AS upstream_cost_micro_usd, \
                CAST(SUM(upstream_list_cost_micro_usd) AS INTEGER) AS upstream_list_cost_micro_usd, \
                CAST(SUM(requests_upstream_reported) AS INTEGER) AS requests_upstream_reported, \
                CAST(SUM(requests_billing_free) AS INTEGER) AS requests_billing_free, \
                CAST(SUM(requests_billing_balance) AS INTEGER) AS requests_billing_balance, \
                CAST(SUM(requests_billing_go) AS INTEGER) AS requests_billing_go, \
                CAST(SUM(requests_billing_go_plus) AS INTEGER) AS requests_billing_go_plus, \
                CAST(SUM(requests_billing_byok) AS INTEGER) AS requests_billing_byok, \
                CAST(SUM(requests_billing_other) AS INTEGER) AS requests_billing_other, \
                CAST(SUM(requests_missing_usage) AS INTEGER) AS requests_missing_usage, \
                CAST(SUM(requests_failed) AS INTEGER) AS requests_failed \
           FROM v_usage_daily WHERE day >= ?1 AND day <= ?2 \
          GROUP BY day ORDER BY day DESC",
    )
    .bind(&since)
    .bind(&today)
    .fetch_all(&state.pool)
    .await?;

    // Totals come from the same typed rows, so the KPI cards and the charts cannot
    // disagree and no extra query is spent on them.
    let total_cost_micro: i64 = rows
        .iter()
        .map(|row| row.cost_micro_usd)
        .fold(0_i64, i64::saturating_add);
    // `None` only when **no** day reported: the card then prints `—`, not `0`.
    let total_upstream_cost = sum_reported(rows.iter().map(|row| row.upstream_cost_micro_usd));
    let total_upstream_list = sum_reported(rows.iter().map(|row| row.upstream_list_cost_micro_usd));
    let total_upstream_reported: i64 = rows
        .iter()
        .map(|row| row.requests_upstream_reported)
        .fold(0_i64, i64::saturating_add);
    let mut total_billing = BillingCounts::default();
    for row in &rows {
        total_billing.add(&BillingCounts {
            free: row.requests_billing_free,
            balance: row.requests_billing_balance,
            go: row.requests_billing_go,
            go_plus: row.requests_billing_go_plus,
            byok: row.requests_billing_byok,
            other: row.requests_billing_other,
        });
    }
    let total_requests_raw: i64 = rows.iter().map(|row| row.requests).sum();
    let total_tokens_raw: i64 = rows
        .iter()
        .map(|row| row.prompt_tokens.saturating_add(row.completion_tokens))
        .fold(0_i64, i64::saturating_add);
    let total_missing: i64 = rows.iter().map(|row| row.requests_missing_usage).sum();
    let total_failed: i64 = rows.iter().map(|row| row.requests_failed).sum();

    // Zero-fill: the window always has 14 points, newest first here, so "no
    // traffic on the 3rd" is a visible zero rather than a missing line.
    let mut by_day = std::collections::HashMap::new();
    for row in rows {
        by_day.insert(row.day.clone(), row);
    }
    let mut points: Vec<DayPoint> = Vec::with_capacity(DASHBOARD_DAYS as usize);
    for offset in 0..DASHBOARD_DAYS {
        let day = crate::maintenance::utc_day(now - offset * 86_400_000);
        let row = by_day.remove(&day);
        points.push(DayPoint {
            day,
            requests: row.as_ref().map(|r| r.requests).unwrap_or(0),
            prompt: row.as_ref().map(|r| r.prompt_tokens).unwrap_or(0),
            completion: row.as_ref().map(|r| r.completion_tokens).unwrap_or(0),
            cost: row.as_ref().map(|r| r.cost_micro_usd).unwrap_or(0),
            upstream_cost: row.as_ref().and_then(|r| r.upstream_cost_micro_usd),
            upstream_list: row.as_ref().and_then(|r| r.upstream_list_cost_micro_usd),
            billing: row
                .as_ref()
                .map(|r| BillingCounts {
                    free: r.requests_billing_free,
                    balance: r.requests_billing_balance,
                    go: r.requests_billing_go,
                    go_plus: r.requests_billing_go_plus,
                    byok: r.requests_billing_byok,
                    other: r.requests_billing_other,
                })
                .unwrap_or_default(),
            missing: row.as_ref().map(|r| r.requests_missing_usage).unwrap_or(0),
            failed: row.as_ref().map(|r| r.requests_failed).unwrap_or(0),
        });
    }

    let days: Vec<DayView> = points
        .iter()
        .map(|point| DayView {
            day: point.day.clone(),
            requests: view::thousands(point.requests),
            prompt_tokens: view::thousands(point.prompt),
            completion_tokens: view::thousands(point.completion),
            cost: view::micro_usd(point.cost),
            upstream_cost: crate::admin::usage::upstream_usd_or_dash(point.upstream_cost),
            upstream_list: crate::admin::usage::upstream_usd_or_dash(point.upstream_list),
            billing: point.billing.summary(),
            missing: view::thousands(point.missing),
            failed: view::thousands(point.failed),
        })
        .collect();

    // Charts read left-to-right in time: the window is built newest-first above.
    points.reverse();
    let charts = daily_charts(&points);

    // 2. Top five keys by settled cost over the same window.
    let cutoff_ms = crate::admin::usage::utc_day_start_ms(&since);
    // The daily rollup reads `day >= since AND day <= today`; these two reads used
    // to bound only the lower end, so a row stamped later than today landed in the
    // breakdown charts but not in the daily ones or the KPI cards (QA D3).
    let window_end_ms = crate::admin::usage::utc_day_start_ms(&today) + 86_400_000;
    let top_rows: Vec<TopKeyRow> = sqlx::query_as(
        "SELECT client_key_id, \
                MAX(key_label) AS label, \
                CAST(SUM(cost_micro_usd) AS INTEGER) AS cost_micro_usd, \
                CAST(COUNT(*) AS INTEGER) AS requests \
           FROM usage_log WHERE ts >= ?1 AND ts < ?2 \
          GROUP BY client_key_id ORDER BY cost_micro_usd DESC, requests DESC LIMIT ?3",
    )
    .bind(cutoff_ms)
    .bind(window_end_ms)
    .bind(TOP_KEYS)
    .fetch_all(&state.pool)
    .await?;

    let top_key_rows: Vec<(String, i64, i64)> = top_rows
        .iter()
        .map(|row| {
            (
                key_label(row.label.clone(), row.client_key_id),
                row.cost_micro_usd,
                row.requests,
            )
        })
        .collect();
    let top_keys: Vec<TopKeyView> = top_rows
        .into_iter()
        .map(|row| TopKeyView {
            label: key_label(row.label, row.client_key_id),
            key_id: row.client_key_id,
            cost: view::micro_usd(row.cost_micro_usd),
            requests: view::thousands(row.requests),
        })
        .collect();

    let top_keys_chart = breakdown_chart(
        "top-keys",
        "Top 5 key theo chi phí, 14 ngày gần nhất",
        "primary",
        top_key_rows,
        "Chưa có key nào phát sinh chi phí trong 14 ngày.",
    );

    // 3. Provider / alias split — one statement for both groups (no N+1, and the
    //    page budget in `tests/usage_query_budget.rs` counts it as exactly one).
    let breakdown_rows: Vec<BreakdownRow> = sqlx::query_as(
        "SELECT 'provider' AS kind, provider_name AS name, \
                CAST(SUM(cost_micro_usd) AS INTEGER) AS cost_micro_usd, \
                CAST(COUNT(*) AS INTEGER) AS requests \
           FROM usage_log WHERE ts >= ?1 AND ts < ?2 GROUP BY provider_name \
          UNION ALL \
         SELECT 'alias' AS kind, alias AS name, \
                CAST(SUM(cost_micro_usd) AS INTEGER) AS cost_micro_usd, \
                CAST(COUNT(*) AS INTEGER) AS requests \
           FROM usage_log WHERE ts >= ?1 AND ts < ?2 GROUP BY alias",
    )
    .bind(cutoff_ms)
    .bind(window_end_ms)
    .fetch_all(&state.pool)
    .await?;

    let (by_provider, by_alias): (Vec<BreakdownRow>, Vec<BreakdownRow>) = breakdown_rows
        .into_iter()
        .partition(|row| row.kind == "provider");
    // The chart draws the five costliest names; the raw table under it keeps every
    // name, so nothing is hidden — it is only summarised.
    let providers_by_provider = breakdown_series(by_provider);
    let providers_by_alias = breakdown_series(by_alias);
    let provider_chart = breakdown_chart(
        "providers",
        "Phân bố chi phí theo provider, 14 ngày gần nhất",
        "primary",
        providers_by_provider.clone(),
        "Chưa có request nào gắn với provider trong 14 ngày.",
    );
    let alias_chart = breakdown_chart(
        "aliases",
        "Phân bố chi phí theo model alias, 14 ngày gần nhất",
        "secondary",
        providers_by_alias.clone(),
        "Chưa có request nào gắn với model alias trong 14 ngày.",
    );
    let providers_by_provider: Vec<BreakdownView> = providers_by_provider
        .into_iter()
        .map(breakdown_view)
        .collect();
    let providers_by_alias: Vec<BreakdownView> =
        providers_by_alias.into_iter().map(breakdown_view).collect();

    // 4. Provider status (never a key, only whether one is configured).
    let provider_rows: Vec<ProviderStatusRow> = sqlx::query_as(
        "SELECT p.name, p.display_name, p.enabled, p.auth_kind, \
                CAST(SUM(CASE WHEN a.archived_at IS NULL AND a.enabled = 1 THEN 1 ELSE 0 END) \
                     AS INTEGER) AS live_aliases \
           FROM provider p LEFT JOIN model_alias a ON a.provider_id = p.id \
          WHERE p.archived_at IS NULL \
          GROUP BY p.id ORDER BY p.name",
    )
    .fetch_all(&state.pool)
    .await?;
    let providers: Vec<ProviderStatusView> = provider_rows
        .into_iter()
        .map(|row| ProviderStatusView {
            name: row.name,
            display_name: row.display_name,
            key_label: if row.auth_kind == "none" {
                "không dùng key"
            } else {
                "đã cấu hình key"
            },
            live_aliases: row.live_aliases,
            enabled: row.enabled == 1,
        })
        .collect();

    // 5. Counters + reservations currently held by in-flight requests
    //    (`docs/spec.md §7.4`: the dashboard shows `pending`), plus the number of
    //    active keys at/over their effective warning threshold. All of it is one
    //    statement: the quota warning must not cost the page another query
    //    (`docs/api.md §2` dashboard budget).
    let (day_start, _) = crate::quota::Period::Day.bounds(now);
    let (month_start, _) = crate::quota::Period::Month.bounds(now);
    let totals: TotalsRow = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM provider WHERE archived_at IS NULL) AS providers_live, \
                (SELECT COUNT(*) FROM provider WHERE archived_at IS NULL AND enabled = 1) \
                    AS providers_enabled, \
                (SELECT COUNT(*) FROM model_alias WHERE archived_at IS NULL AND enabled = 1) \
                    AS aliases_live, \
                (SELECT COUNT(*) FROM client_key WHERE revoked_at IS NULL) AS keys_live, \
                (SELECT COUNT(*) FROM client_key WHERE revoked_at IS NULL \
                    AND quota_limit_micro_usd IS NOT NULL) AS keys_with_quota, \
                (SELECT CAST(COALESCE(SUM(pending_micro_usd), 0) AS INTEGER) FROM quota_window) \
                    AS pending_micro_usd, \
                (SELECT COUNT(*) FROM client_key k \
                   JOIN quota_window q ON q.client_key_id = k.id \
                  WHERE k.revoked_at IS NULL \
                    AND (k.expires_at IS NULL OR k.expires_at > ?4) \
                    AND k.quota_limit_micro_usd IS NOT NULL \
                    AND k.quota_limit_micro_usd > 0 \
                    AND q.period_kind = k.quota_period \
                    AND q.period_start = \
                        CASE k.quota_period WHEN 'day' THEN ?1 ELSE ?2 END \
                    AND q.used_micro_usd * 100 \
                        >= k.quota_limit_micro_usd * MIN(k.warn_ratio_pct, ?3)) \
                    AS keys_over_warn",
    )
    .bind(day_start)
    .bind(month_start)
    .bind(settings.warn_ratio_pct)
    .bind(now)
    .fetch_one(&state.pool)
    .await?;

    let has_traffic = total_requests_raw > 0;
    let top_keys_truncated = top_keys.len() as i64 == TOP_KEYS;
    let total_cost = view::micro_usd(total_cost_micro);
    let total_upstream_cost = crate::admin::usage::upstream_usd_or_dash(total_upstream_cost);
    let total_upstream_list = crate::admin::usage::upstream_usd_or_dash(total_upstream_list);
    let upstream_billing = total_billing.summary();
    let total_requests = view::thousands(total_requests_raw);
    let total_tokens = view::thousands(total_tokens_raw);

    let body = DashboardTemplate {
        base,
        days,
        charts,
        top_keys,
        top_keys_chart,
        provider_chart,
        alias_chart,
        providers_by_provider,
        providers_by_alias,
        providers,
        period_label: format!("{since} → {today} (UTC)"),
        total_cost,
        total_upstream_cost,
        total_upstream_list,
        upstream_billing,
        total_upstream_reported,
        label_upstream_cost: crate::admin::usage::LABEL_UPSTREAM_COST,
        label_upstream_list: crate::admin::usage::LABEL_UPSTREAM_LIST,
        label_internal_cost: crate::admin::usage::LABEL_INTERNAL_COST,
        total_requests,
        total_tokens,
        total_missing,
        missing_text: format!("{total_missing} request upstream không trả usage"),
        total_failed,
        providers_live: totals.providers_live,
        providers_enabled: totals.providers_enabled,
        aliases_live: totals.aliases_live,
        keys_live: totals.keys_live,
        keys_with_quota: totals.keys_with_quota,
        pending: view::micro_usd(totals.pending_micro_usd),
        keys_over_warn: totals.keys_over_warn,
        warn_ratio_pct: settings.warn_ratio_pct,
        has_traffic,
        top_keys_truncated,
    };
    Ok(Html(body.render()?).into_response())
}

/// Sum only the days that actually reported a value: `None` when **no** day did.
///
/// Folding a silent day as `0` is exactly the bug HYP-470 fixes: the card would
/// print `0 USD` for a provider that never sent a billing block, which reads as
/// "these requests were free" instead of "we were not told" (`docs/schema.md
/// §7.4`, U1: NULL ≠ 0).
fn sum_reported(values: impl Iterator<Item = Option<i64>>) -> Option<i64> {
    values
        .filter(|value| value.is_some())
        .fold(None, |acc: Option<i64>, value| {
            Some(acc.unwrap_or(0).saturating_add(value.unwrap_or(0)))
        })
}

/// The key copy for a row: the snapshot label, else `key #<id>`, else a dash.
fn key_label(label: Option<String>, key_id: Option<i64>) -> String {
    label
        .filter(|label| !label.trim().is_empty())
        .unwrap_or_else(|| {
            key_id
                .map(|id| format!("key #{id}"))
                .unwrap_or_else(|| "(không xác định)".to_string())
        })
}

/// The four daily charts of the "Usage 14 ngày" card, in render order.
fn daily_charts(points: &[DayPoint]) -> Vec<DailyChartView> {
    let requests_ok = points
        .iter()
        .map(|point| (point.requests - point.failed).max(0))
        .collect();

    vec![
        build_daily_chart(
            ChartSpec {
                hook: "requests",
                heading: "Request theo ngày".to_string(),
                unit: "request",
                domain: AxisDomain::Requests,
                mode: ChartMode::Stacked,
                empty: "14 ngày qua không có request nào.".to_string(),
            },
            points,
            vec![
                ChartSeries {
                    key: "ok",
                    label: "thành công",
                    tone: "success",
                    unit_word: "request",
                    values: requests_ok,
                },
                ChartSeries {
                    key: "failed",
                    label: "lỗi",
                    tone: "danger",
                    unit_word: "request",
                    values: points.iter().map(|point| point.failed).collect(),
                },
            ],
        ),
        build_daily_chart(
            ChartSpec {
                hook: "cost",
                heading: "Chi phí theo ngày".to_string(),
                unit: "USD",
                domain: AxisDomain::Usd,
                mode: ChartMode::Grouped,
                empty: "14 ngày qua chưa phát sinh chi phí nào.".to_string(),
            },
            points,
            vec![
                // Three answers to three different questions (HYP-470). Grouped,
                // never stacked: they are not parts of one total. A day the
                // upstream said nothing about plots no bar (value 0 is not drawn)
                // while the table under it prints `—`.
                ChartSeries {
                    key: "cost",
                    label: crate::admin::usage::LABEL_INTERNAL_COST,
                    tone: "secondary",
                    unit_word: "USD",
                    values: points.iter().map(|point| point.cost).collect(),
                },
                ChartSeries {
                    key: "upstream_cost",
                    label: crate::admin::usage::LABEL_UPSTREAM_COST,
                    tone: "primary",
                    unit_word: "USD",
                    values: points
                        .iter()
                        .map(|point| point.upstream_cost.unwrap_or(0))
                        .collect(),
                },
                ChartSeries {
                    key: "upstream_list",
                    label: crate::admin::usage::LABEL_UPSTREAM_LIST,
                    tone: "warning",
                    unit_word: "USD",
                    values: points
                        .iter()
                        .map(|point| point.upstream_list.unwrap_or(0))
                        .collect(),
                },
            ],
        ),
        build_daily_chart(
            ChartSpec {
                hook: "tokens",
                heading: "Token theo ngày".to_string(),
                unit: "token",
                domain: AxisDomain::Tokens,
                mode: ChartMode::Stacked,
                empty: "14 ngày qua chưa có token nào.".to_string(),
            },
            points,
            vec![
                ChartSeries {
                    key: "prompt",
                    label: "prompt",
                    tone: "primary",
                    unit_word: "token",
                    values: points.iter().map(|point| point.prompt).collect(),
                },
                ChartSeries {
                    key: "completion",
                    label: "completion",
                    tone: "secondary",
                    unit_word: "token",
                    values: points.iter().map(|point| point.completion).collect(),
                },
            ],
        ),
        build_daily_chart(
            ChartSpec {
                hook: "problems",
                heading: "Lỗi và thiếu usage theo ngày".to_string(),
                unit: "request",
                domain: AxisDomain::Requests,
                mode: ChartMode::Grouped,
                empty: "14 ngày qua không có request lỗi hay thiếu usage.".to_string(),
            },
            points,
            vec![
                ChartSeries {
                    key: "failed",
                    label: "lỗi",
                    tone: "danger",
                    unit_word: "request",
                    values: points.iter().map(|point| point.failed).collect(),
                },
                ChartSeries {
                    key: "missing",
                    label: "thiếu usage",
                    tone: "warning",
                    unit_word: "request",
                    values: points.iter().map(|point| point.missing).collect(),
                },
            ],
        ),
    ]
}

/// Scale one chart. `points` is chronological (oldest first) so the columns read
/// like the axis label under them.
fn build_daily_chart(
    spec: ChartSpec,
    points: &[DayPoint],
    series: Vec<ChartSeries>,
) -> DailyChartView {
    // Stacked charts are scaled by the day's total, grouped ones by the tallest
    // single bar — otherwise a grouped chart would waste most of its height.
    let max = match spec.mode {
        ChartMode::Stacked => points
            .iter()
            .enumerate()
            .map(|(index, _)| {
                series
                    .iter()
                    .map(|s| s.values[index].max(0))
                    .fold(0_i64, i64::saturating_add)
            })
            .max()
            .unwrap_or(0),
        ChartMode::Grouped => series
            .iter()
            .flat_map(|s| s.values.iter().copied())
            .max()
            .unwrap_or(0),
    };
    let has_data = max > 0;

    let values: Vec<Vec<i64>> = series.iter().map(|s| s.values.clone()).collect();
    let mut series_views: Vec<SeriesView> = Vec::with_capacity(series.len());
    let count = series.len().max(1);
    for (position, s) in series.into_iter().enumerate() {
        let mut bars = Vec::new();
        if has_data {
            for (index, point) in points.iter().enumerate() {
                let value = s.values.get(index).copied().unwrap_or(0).max(0);
                let slot = PLOT_LEFT + index as i32 * SLOT_W;
                let (x, y, h) = match spec.mode {
                    ChartMode::Stacked => {
                        // Everything below this segment is the sum of the series
                        // that came before it, so the column's total height is the
                        // day's total, exactly.
                        let below: i64 = (0..position)
                            .map(|k| values.get(k).and_then(|v| v.get(index)).copied())
                            .map(|v| v.unwrap_or(0).max(0))
                            .sum();
                        // `bottom` is the lower edge of the segment (larger y),
                        // `top` the upper one: subtracting the *smaller* scaled
                        // value first is what makes the height positive.
                        let bottom = PLOT_TOP + (PLOT_H - scale(below, max));
                        let top = PLOT_TOP + (PLOT_H - scale(below + value, max));
                        (slot + (SLOT_W - BAR_W) / 2, top, bottom - top)
                    }
                    ChartMode::Grouped => {
                        let sub = BAR_W / count as i32;
                        let top = PLOT_TOP + (PLOT_H - scale(value, max));
                        (
                            slot + (SLOT_W - BAR_W) / 2 + position as i32 * sub,
                            top,
                            PLOT_BOTTOM - top,
                        )
                    }
                };
                if h <= 0 {
                    continue;
                }
                let width = match spec.mode {
                    ChartMode::Stacked => BAR_W,
                    ChartMode::Grouped => (BAR_W / count as i32 - 2).max(2),
                };
                bars.push(BarView {
                    x,
                    y,
                    w: width,
                    h,
                    day: point.day.clone(),
                    series: s.key,
                    value,
                    title: format!(
                        "{} · {} {} {}",
                        point.day,
                        s.label,
                        axis_text(value, spec.domain),
                        s.unit_word
                    ),
                });
            }
        }
        series_views.push(SeriesView {
            label: s.label.to_string(),
            tone: s.tone,
            bars,
        });
    }

    // The top and the baseline always sit on 0 % and 100 % of the HTML axis
    // column (`justify-content-between`). A middle number is only honest when the
    // maximum halves exactly: with max = 3 requests the halfway line is 1.5, so a
    // "1" printed there would point at a height that is not 1.
    let ticks: Vec<TickView> = if has_data {
        let mut values = vec![max];
        if max % 2 == 0 {
            values.push(max / 2);
        }
        values.push(0);
        values
            .into_iter()
            .map(|value| TickView {
                y: PLOT_BOTTOM - scale(value, max),
                label: axis_text(value, spec.domain),
            })
            .collect()
    } else {
        Vec::new()
    };
    let axis_spacer = ticks
        .iter()
        .max_by_key(|tick| tick.label.chars().count())
        .map(|tick| tick.label.clone())
        .unwrap_or_default();
    // Label the newest day (the one a reader looks for) and walk backwards.
    let labels: Vec<String> = points
        .iter()
        .enumerate()
        .filter(|(index, _)| (points.len() - 1 - index) % DAY_LABEL_STEP == 0)
        .map(|(_, point)| day_short(&point.day))
        .collect();

    DailyChartView {
        hook: spec.hook,
        heading: spec.heading,
        unit: spec.unit,
        aria: format!(
            "{}, 14 ngày gần nhất{}",
            match spec.hook {
                "requests" => "Số request mỗi ngày",
                "cost" => "Chi phí mỗi ngày",
                "tokens" => "Số token mỗi ngày",
                _ => "Số request lỗi và thiếu usage mỗi ngày",
            },
            if has_data {
                format!(", cao nhất {} {}", axis_text(max, spec.domain), spec.unit)
            } else {
                String::new()
            }
        ),
        series: series_views,
        ticks,
        axis_spacer,
        labels,
        has_data,
        empty: spec.empty,
        width: CHART_W,
        height: PLOT_BOTTOM,
        plot_left: PLOT_LEFT,
        plot_right: PLOT_RIGHT,
        plot_bottom: PLOT_BOTTOM,
        stacked: spec.mode == ChartMode::Stacked,
    }
}

/// Height in viewBox units for `value` against `max` — one place, so a bar, its
/// axis tick and its stacked neighbour are all rounded the same way.
fn scale(value: i64, max: i64) -> i32 {
    if max <= 0 {
        return 0;
    }
    let ratio = (value.max(0) as f64) / (max as f64);
    (ratio * f64::from(PLOT_H)).round() as i32
}

/// `2026-12-08` → `08/12`.
fn day_short(day: &str) -> String {
    match (day.get(5..7), day.get(8..10)) {
        (Some(month), Some(date)) => format!("{date}/{month}"),
        _ => day.to_string(),
    }
}

/// A tick/tooltip number in the chart's own unit.
fn axis_text(value: i64, domain: AxisDomain) -> String {
    match domain {
        AxisDomain::Usd => usd_axis(value),
        AxisDomain::Tokens | AxisDomain::Requests => view::thousands(value),
    }
}

/// USD on an axis: exact micro-USD, trailing zeros trimmed (`2`, `1.33`, `0.005`).
///
/// Truncating to cents used to print `0` for a maximum of 0.005 USD next to a
/// bar drawn at full height, and printed `0.28` for a grid line that is really at
/// 0.285. The store's precision is micro-USD, so an axis that keeps it can never
/// contradict the bar it labels.
fn usd_axis(value: i64) -> String {
    let abs = value.unsigned_abs();
    if abs == 0 {
        return "0".to_string();
    }
    let sign = if value < 0 { "-" } else { "" };
    let whole = abs / 1_000_000;
    let mut frac = format!("{:06}", abs % 1_000_000);
    while frac.ends_with('0') {
        frac.pop();
    }
    if frac.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{frac}")
    }
}

/// Turn the `UNION ALL` rows of one group into `(name, cost, requests)`, highest
/// cost first. Uncapped: the chart takes the first [`TOP_BREAKDOWNS`], the raw
/// table keeps the rest.
fn breakdown_series(rows: Vec<BreakdownRow>) -> Vec<(String, i64, i64)> {
    let mut out: Vec<(String, i64, i64)> = rows
        .into_iter()
        .map(|row| {
            (
                row.name
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| "(không rõ)".to_string()),
                row.cost_micro_usd,
                row.requests,
            )
        })
        .collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));
    out
}

/// The raw row printed under a distribution chart.
fn breakdown_view((name, cost, requests): (String, i64, i64)) -> BreakdownView {
    BreakdownView {
        name,
        cost: view::micro_usd(cost),
        requests: view::thousands(requests),
    }
}

/// A horizontal bar chart: `rows` are `(name, cost_micro_usd, requests)` already
/// ordered by cost. The bar is the cost share; the value column prints the same
/// cost the bar encodes, so a reader never has to guess the scale.
fn breakdown_chart(
    hook: &'static str,
    aria: &str,
    tone: &'static str,
    rows: Vec<(String, i64, i64)>,
    empty: &str,
) -> BreakdownChartView {
    let max = rows.iter().map(|row| row.1).max().unwrap_or(0);
    let has_data = max > 0;
    let rows: Vec<RowBarView> = if has_data {
        rows.into_iter()
            .take(TOP_BREAKDOWNS)
            .map(|(name, cost, requests)| {
                // A share of the track, not a pixel width: the browser stretches
                // the rect to the row, so the bar is the same shape on a phone as
                // on a 1440 px screen. A non-zero cost always keeps a hairline.
                let percent = if cost <= 0 {
                    0
                } else {
                    ((H_TRACK as f64) * (cost as f64) / (max as f64)).round() as i32
                };
                RowBarView {
                    label: shorten(&name, 26),
                    value: view::micro_usd(cost),
                    requests: view::thousands(requests),
                    name: name.clone(),
                    raw: cost,
                    percent: percent.max(if cost > 0 { 1 } else { 0 }),
                    title: format!(
                        "{name} · {} USD · {} request",
                        view::micro_usd(cost),
                        view::thousands(requests)
                    ),
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    BreakdownChartView {
        hook,
        aria: aria.to_string(),
        tone,
        rows,
        has_data,
        empty: empty.to_string(),
        title: format!("{}: cao nhất {} USD", aria, view::micro_usd(max)),
        track: H_TRACK,
        bar_h: H_BAR_H,
    }
}

/// Keep an SVG label inside its column: the full value stays in the `<title>`
/// tooltip and in the raw table under the chart.
fn shorten(value: &str, max_chars: usize) -> String {
    let count = value.chars().count();
    if count <= max_chars {
        return value.to_string();
    }
    let kept: String = value.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{kept}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usd_axis_keeps_two_decimals_and_drops_noise() {
        assert_eq!(usd_axis(0), "0");
        assert_eq!(usd_axis(2_000_000), "2");
        assert_eq!(usd_axis(1_330_000), "1.33");
        assert_eq!(usd_axis(570_000), "0.57");
    }

    #[test]
    fn a_sub_cent_maximum_never_prints_a_zero_tick() {
        // D2 from the QA round: 0.005 USD drew a full-height bar against an axis
        // that said 0, 0, 0. Precision follows the value instead of cents.
        assert_eq!(usd_axis(5_000), "0.005", "half a cent stays visible");
        assert_eq!(usd_axis(12_500), "0.0125");
        assert_eq!(usd_axis(285_000), "0.285", "no truncation to a lying 0.28");
        assert_eq!(
            usd_axis(1),
            "0.000001",
            "the store's smallest unit stays real"
        );
        assert_ne!(usd_axis(1), "0");
    }

    #[test]
    fn day_short_reads_day_then_month() {
        assert_eq!(day_short("2026-12-08"), "08/12");
        assert_eq!(day_short("broken"), "broken");
    }

    /// HYP-470: `None` and `Some(0)` must not collapse into each other, because
    /// the card above them prints `—` for silence and `0.000000` for a Go request
    /// that really cost nothing.
    #[test]
    fn summing_reported_money_keeps_silence_and_zero_apart() {
        let silent = [None, None];
        assert_eq!(
            sum_reported(silent.into_iter()),
            None,
            "no day reported: the total is unknown, not zero"
        );
        let reported_zero = [Some(0), None];
        assert_eq!(
            sum_reported(reported_zero.into_iter()),
            Some(0),
            "one day reported a real zero: the total is a real zero"
        );
        let mixed = [Some(0), None, Some(500_000)];
        assert_eq!(
            sum_reported(mixed.into_iter()),
            Some(500_000),
            "silent days add nothing and do not erase the reported ones"
        );
        assert_eq!(sum_reported(std::iter::empty()), None);
    }

    /// The billing line names the real sources and files anything the upstream
    /// invented under `nguồn khác` instead of dropping it from the count.
    #[test]
    fn billing_counts_name_their_source() {
        let counts = BillingCounts {
            free: 0,
            balance: 2,
            go: 1_200,
            go_plus: 0,
            byok: 0,
            other: 3,
        };
        let summary = counts.summary();
        assert!(summary.contains("balance 2"), "{summary}");
        assert!(summary.contains("nguồn khác 3"), "{summary}");
        assert!(
            !summary.contains("go-plus") && !summary.contains("free"),
            "a source with no request is left out instead of printed as a fake 0: {summary}"
        );
        assert!(
            summary.contains("go 1\u{202f}200"),
            "counts are grouped like every other number on the page: {summary}"
        );
        assert_eq!(
            BillingCounts::default().summary(),
            "",
            "nothing reported is an empty line, which the tables render as an em dash"
        );
    }

    #[test]
    fn scale_maps_the_tallest_bar_to_the_plot_height() {
        assert_eq!(scale(0, 10), 0);
        assert_eq!(scale(10, 10), PLOT_H);
        assert_eq!(scale(5, 10), PLOT_H / 2);
        assert_eq!(scale(3, 0), 0, "an empty chart has no height at all");
    }

    #[test]
    fn the_daily_axis_names_the_newest_day_and_every_second_one_before_it() {
        let points: Vec<DayPoint> = (1..=14)
            .map(|day| DayPoint {
                day: format!("2026-12-{day:02}"),
                requests: day,
                ..DayPoint::default()
            })
            .collect();
        let chart = build_daily_chart(
            ChartSpec {
                hook: "requests",
                heading: "Request".to_string(),
                unit: "request",
                domain: AxisDomain::Requests,
                mode: ChartMode::Stacked,
                empty: String::new(),
            },
            &points,
            vec![ChartSeries {
                key: "ok",
                label: "thành công",
                tone: "success",
                unit_word: "request",
                values: points.iter().map(|point| point.requests).collect(),
            }],
        );
        assert_eq!(
            chart.labels,
            vec!["02/12", "04/12", "06/12", "08/12", "10/12", "12/12", "14/12"],
            "7 labels fit a 300 px card; 14 do not"
        );
        assert_eq!(
            chart.labels.last().unwrap(),
            "14/12",
            "the newest day is named — it is the one a reader looks for"
        );
        assert_eq!(
            chart
                .ticks
                .iter()
                .map(|t| t.label.as_str())
                .collect::<Vec<_>>(),
            vec!["14", "7", "0"],
            "top tick first, so the HTML column reads downwards"
        );
        assert_eq!(
            chart.ticks.iter().map(|t| t.y).collect::<Vec<_>>(),
            vec![PLOT_TOP, PLOT_TOP + PLOT_H / 2, PLOT_BOTTOM],
            "the numbers land on 0 %, 50 % and 100 % of the plot"
        );
        assert_eq!(
            chart.axis_spacer, "14",
            "the day labels are indented by the widest tick, so they sit under the plot"
        );
    }

    #[test]
    fn a_one_request_chart_draws_a_zero_and_a_one_tick_not_three_zeroes() {
        let points = vec![DayPoint {
            day: "2026-12-08".to_string(),
            requests: 1,
            ..DayPoint::default()
        }];
        let chart = &daily_charts(&points)[0];
        assert_eq!(
            chart
                .ticks
                .iter()
                .map(|t| t.label.as_str())
                .collect::<Vec<_>>(),
            vec!["1", "0"],
            "1 does not halve, so the axis has no middle number that could lie"
        );
        assert_eq!(chart.ticks[0].y, PLOT_TOP);
        assert_eq!(chart.ticks[1].y, PLOT_BOTTOM);
        let bar = &chart.series[0].bars[0];
        assert_eq!(bar.h, PLOT_H, "a lone request still fills the plot height");
    }

    #[test]
    fn a_stacked_chart_fits_the_day_total_and_a_grouped_one_hits_the_max() {
        let points = vec![
            DayPoint {
                day: "2026-12-07".to_string(),
                requests: 10,
                prompt: 100,
                completion: 50,
                cost: 1_000_000,
                missing: 2,
                failed: 4,
                ..DayPoint::default()
            },
            DayPoint {
                day: "2026-12-08".to_string(),
                requests: 6,
                prompt: 20,
                completion: 30,
                cost: 2_000_000,
                missing: 1,
                failed: 1,
                ..DayPoint::default()
            },
        ];
        let charts = daily_charts(&points);
        assert_eq!(charts.len(), 4);
        assert_eq!(charts[0].hook, "requests");
        assert_eq!(charts[1].hook, "cost");
        assert_eq!(charts[2].hook, "tokens");
        assert_eq!(charts[3].hook, "problems");

        // Requests: stacked, so the two series add up to the day's total and the
        // tallest day (10) reaches the top of the plot.
        let requests = &charts[0];
        assert!(requests.stacked);
        let ok_last = requests.series[0]
            .bars
            .iter()
            .find(|bar| bar.day == "2026-12-07")
            .expect("the busiest day has an ok bar");
        let failed_last = requests.series[1]
            .bars
            .iter()
            .find(|bar| bar.day == "2026-12-07")
            .expect("the busiest day has a failed bar");
        assert_eq!(ok_last.value, 6, "10 requests − 4 failures");
        assert_eq!(failed_last.value, 4);
        assert_eq!(
            ok_last.y + ok_last.h,
            PLOT_BOTTOM,
            "the first stacked segment sits on the baseline"
        );
        assert_eq!(
            failed_last.y + failed_last.h,
            ok_last.y,
            "the second segment stacks on top of the first"
        );
        assert_eq!(
            failed_last.y, PLOT_TOP,
            "the busiest day's stack reaches the top of the plot"
        );

        // Grouped: the tallest single value owns the plot height, not the sum.
        let problems = &charts[3];
        assert!(!problems.stacked);
        let tallest = problems
            .series
            .iter()
            .flat_map(|series| series.bars.iter())
            .map(|bar| bar.y)
            .min()
            .expect("bars are drawn");
        assert_eq!(tallest, PLOT_TOP);
    }

    #[test]
    fn an_odd_maximum_never_prints_a_middle_tick_that_lies() {
        // 3 requests: the halfway line is at 1.5, so a "1" label would point at a
        // height that is not 1. Only an even maximum gets a middle number.
        for (max, domain, expected) in [
            (3_i64, AxisDomain::Requests, vec!["3", "0"]),
            (4, AxisDomain::Requests, vec!["4", "2", "0"]),
            (2_000_000, AxisDomain::Usd, vec!["2", "1", "0"]),
            (11_505, AxisDomain::Tokens, vec!["11\u{202f}505", "0"]),
        ] {
            let points = vec![DayPoint {
                day: "2026-12-08".to_string(),
                ..DayPoint::default()
            }];
            let chart = build_daily_chart(
                ChartSpec {
                    hook: "requests",
                    heading: String::new(),
                    unit: "request",
                    domain,
                    mode: ChartMode::Grouped,
                    empty: String::new(),
                },
                &points,
                vec![ChartSeries {
                    key: "ok",
                    label: "ok",
                    tone: "success",
                    unit_word: "request",
                    values: vec![max],
                }],
            );
            assert_eq!(
                chart
                    .ticks
                    .iter()
                    .map(|t| t.label.as_str())
                    .collect::<Vec<_>>(),
                expected,
                "max {max}"
            );
            assert_eq!(
                chart.ticks[0].y, PLOT_TOP,
                "the top tick is still the top of the plot"
            );
        }
    }

    #[test]
    fn a_chart_with_no_numbers_draws_no_axis() {
        let points = vec![DayPoint {
            day: "2026-12-08".to_string(),
            ..DayPoint::default()
        }];
        let charts = daily_charts(&points);
        for chart in &charts {
            assert!(!chart.has_data, "{} has nothing to plot", chart.hook);
            assert!(chart.ticks.is_empty(), "no empty axis for {}", chart.hook);
            for series in &chart.series {
                assert!(series.bars.is_empty());
            }
        }
    }

    #[test]
    fn breakdown_bars_scale_to_the_largest_cost_and_shrink_long_names() {
        let rows = vec![
            (
                "a-very-long-key-label-that-would-overflow".to_string(),
                2_000_000_i64,
                4_i64,
            ),
            ("small".to_string(), 500_000, 2),
        ];
        let chart = breakdown_chart("providers", "aria", "primary", rows, "empty");
        assert!(chart.has_data);
        assert_eq!(chart.rows.len(), 2);
        assert_eq!(
            chart.rows[0].percent, H_TRACK,
            "the largest cost fills the track"
        );
        assert_eq!(chart.rows[1].percent, H_TRACK / 4);
        assert_eq!(chart.rows[0].value, "2.000000");
        assert_eq!(chart.rows[0].raw, 2_000_000);
        assert!(
            chart.rows[0].label.ends_with('…'),
            "the bar label is shortened: {}",
            chart.rows[0].label
        );
        assert_eq!(
            chart.rows[0].name, "a-very-long-key-label-that-would-overflow",
            "the untruncated name stays available to the tooltip and the probe"
        );
    }

    #[test]
    fn a_tiny_share_still_draws_a_hairline() {
        let rows = vec![
            ("big".to_string(), 10_000_000_i64, 90_i64),
            ("dust".to_string(), 1_000, 1),
        ];
        let chart = breakdown_chart("providers", "aria", "primary", rows, "empty");
        assert_eq!(chart.rows[0].percent, H_TRACK);
        assert_eq!(
            chart.rows[1].percent, 1,
            "0.01 % of the track rounds to 0 — the bar must stay visible"
        );
    }
}
