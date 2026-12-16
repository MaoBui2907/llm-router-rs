//! `/usage` and `/usage/export.csv` — the usage table with filters, cursor
//! pagination and a streaming CSV export (`docs/tasks.md §T6` AC-2, AC-3, AC-6;
//! `docs/api.md §2`).
//!
//! **Cursor pagination, not `OFFSET`.** Rows are ordered by `(ts DESC, id DESC)`
//! and the next page starts strictly after the last row of the previous page
//! (`ts < ? OR (ts = ? AND id < ?)`). `OFFSET` would shift when a concurrent
//! request appends a row, which is exactly the "page 2 repeats or skips a row"
//! failure AC-2 forbids.
//!
//! **Query budget.** One `/usage` page load issues exactly three statements —
//! `setting` (site name), the filtered page rows, and the key list for the filter
//! `<select>` — whatever the number of rows rendered (AC-6: no N+1). The auth
//! middleware's session read/refresh is outside the handler and is not counted.
//!
//! **Streaming export.** The CSV handler never holds the result set: it walks the
//! same filter in keyset batches of [`CSV_BATCH_ROWS`] and pushes each batch into a
//! bounded channel that feeds the response body, so a 10k-row export uses the
//! channel depth, not 10k rows, of memory (AC-3).

use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Router};
use serde::Deserialize;
use sqlx::sqlite::SqliteArguments;
use sqlx::{FromRow, Sqlite, SqlitePool};
use tokio::sync::mpsc;

use crate::admin::view::{self, Base, Nav};
use crate::admin::{AdminError, AdminSession};
use crate::settings;
use crate::state::AppState;

/// Rows per page when the request does not ask for another size.
pub const DEFAULT_PAGE_SIZE: u32 = 50;
/// Upper bound on `?limit=`, so one page cannot ask SQLite for the whole table.
pub const MAX_PAGE_SIZE: u32 = 200;
/// Rows per keyset batch while streaming the CSV export.
pub const CSV_BATCH_ROWS: i64 = 1_000;
/// Page sizes the `/usage` control offers, smallest first.
const PAGE_SIZES: [u32; 4] = [25, 50, 100, 200];
/// How many CSV chunks may wait in the channel before the database loop blocks.
pub const CSV_CHANNEL_DEPTH: usize = 8;
/// HYP-496: how many of the most recent requests the four stat cards summarise.
/// The window is fixed (not the page's filters), so the numbers describe the
/// router's recent throughput rather than the table currently on screen.
pub const STATS_WINDOW: i64 = 100;

/// CSV header — the same columns as the `/usage` table, `request_id` included
/// (`docs/tasks.md §T6` AC-3).
pub const CSV_HEADER: &str = "request_id,ts,key_label,alias,provider_name,upstream_model,outcome,\
stream,status_code,prompt_tokens,completion_tokens,cached_tokens,cost_micro_usd,latency_ms,\
ttft_ms,usage_source,upstream_cost_micro_usd,upstream_list_cost_micro_usd,\
upstream_allowance_micro_usd,upstream_billing_source\n";

// --- the three money numbers, named once (HYP-470) -----------------------
//
// Since `0007` a request can carry **three** different amounts, and they answer
// three different questions. Printing them without naming them is what made a
// dashboard `0` read like "this request was free": `usage.cost = 0` inside a Go
// allowance is a real charge of zero, while the pay-per-token value of the same
// request sits in `opencode.list_cost`, and the internal quota number is
// `cost_micro_usd` (alias price × tokens). Every surface — dashboard KPI, the
// `/usage` table, the row dialog — renders these labels from here, so one page
// cannot rename a number the other page already explained.

/// `upstream_cost_micro_usd` — what the upstream says it actually took off the
/// balance.
pub const LABEL_UPSTREAM_COST: &str = "tiền thật đã trừ";
/// `upstream_list_cost_micro_usd` — the pay-per-token reference price.
pub const LABEL_UPSTREAM_LIST: &str = "giá list";
/// `cost_micro_usd` — alias price × tokens, the number quota is settled on.
pub const LABEL_INTERNAL_COST: &str = "cost nội bộ";

/// A micro-USD amount the upstream reported, or `—` when it reported nothing.
///
/// `None` is not `0`: on the dashboard a missing report must never be drawn as a
/// free request (`docs/schema.md §7.4`, U1).
pub fn upstream_usd_or_dash(value: Option<i64>) -> String {
    value
        .map(view::micro_usd)
        .unwrap_or_else(|| "—".to_string())
}

/// The billing-source line: `go 3 · go-plus 1 · other 2`.
///
/// Input is `(count, source name)` pairs in display order; zero counts are
/// dropped and an empty result means "upstream reported no billing source",
/// which the caller renders as `—` rather than as a row of zeros.
pub fn billing_summary(counts: &[(i64, &str)]) -> String {
    counts
        .iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, source)| format!("{source} {}", view::thousands(*count)))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The `outcome` values `migrations/0001_init.sql` allows.
pub const OUTCOMES: [&str; 5] = [
    "ok",
    "upstream_error",
    "client_error",
    "client_closed",
    "internal_error",
];

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/usage", get(list))
        // HYP-454: the table loads page by page (`usage/rows.html` sentinel) and
        // a row answers its own dialog. Both are fragments, so neither has the
        // page's layout statements — the `/usage` budget of 3 stays untouched.
        .route("/usage/rows", get(rows_fragment))
        // HYP-495: the newest-row poll the usage page fires every ~5s. A fragment
        // of rows only, so the page's own budget of 3 stays untouched.
        .route("/usage/live", get(live_fragment))
        .route("/usage/{request_id}/dialog", get(row_dialog))
        .route("/usage/export.csv", get(export))
}

// ---------------------------------------------------------------------------
// Filters
// ---------------------------------------------------------------------------

/// Raw `?query` values. Everything is a string because it arrives from a form;
/// [`Filters::parse`] validates and turns it into SQL.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Filters {
    /// Inclusive lower bound, `YYYY-MM-DD` (UTC).
    #[serde(default)]
    pub from: String,
    /// Inclusive upper bound, `YYYY-MM-DD` (UTC).
    #[serde(default)]
    pub to: String,
    /// `client_key.id`.
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub outcome: String,
    /// `1` = only streams, `0` = only non-streams.
    #[serde(default)]
    pub stream: String,
    /// `1` = only rows where the upstream reported no usage.
    #[serde(default)]
    pub missing: String,
    /// `<ts>_<id>` of the last row of the previous page.
    #[serde(default)]
    pub cursor: String,
    /// `<ts>_<id>` of the newest row already on screen — `/usage/live` asks for
    /// rows strictly newer than this. Named `after` (not `cursor`) so the page's
    /// existing no-JS `cursor=` fallback link stays unambiguous.
    #[serde(default)]
    pub after: String,
    /// How many rows the table had already appended. Carried in the sentinel's
    /// own URL so the fragment can add its page to a running total without a
    /// `COUNT` (which would break the `/usage` budget of 3 statements). Display
    /// only, never SQL, and a bad value simply restarts the count.
    #[serde(default)]
    pub loaded: String,
    #[serde(default)]
    pub limit: String,
}

/// One bound SQL value. The filters are dynamic, so the bind list is dynamic too.
#[derive(Debug, Clone)]
enum Bind {
    I64(i64),
    Text(String),
}

impl Bind {
    fn apply<'q, O>(
        &self,
        query: sqlx::query::QueryAs<'q, Sqlite, O, SqliteArguments<'q>>,
    ) -> sqlx::query::QueryAs<'q, Sqlite, O, SqliteArguments<'q>> {
        match self {
            Bind::I64(value) => query.bind(*value),
            Bind::Text(value) => query.bind(value.clone()),
        }
    }
}

/// A validated filter set, ready to build the page query and the export.
#[derive(Debug, Clone)]
pub struct SqlFilter {
    /// `WHERE …` clause, or an empty string when nothing is filtered.
    where_sql: String,
    binds: Vec<Bind>,
    limit: i64,
    cursor: Option<(i64, i64)>,
    /// Normalised values, echoed back into the form.
    pub from: String,
    pub to: String,
    pub key: String,
    pub alias: String,
    pub outcome: String,
    pub stream: String,
    pub missing: String,
    pub limit_raw: String,
}

/// Parse a `<ts>_<id>` position cursor (pagination `cursor=` or the live poll's
/// `after=`). Empty is `None`; anything else must be two integers joined by `_`.
fn parse_position(raw: &str) -> Result<Option<(i64, i64)>, AdminError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let invalid = || AdminError::BadRequest("Cursor phân trang không hợp lệ.".to_string());
    let (ts, id) = trimmed.split_once('_').ok_or_else(invalid)?;
    let ts: i64 = ts.parse().map_err(|_| invalid())?;
    let id: i64 = id.parse().map_err(|_| invalid())?;
    Ok(Some((ts, id)))
}

fn parse_day(raw: &str, field: &str) -> Result<Option<(String, i64)>, AdminError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let date = chrono::NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").map_err(|_| {
        AdminError::BadRequest(format!(
            "{field} phải có dạng YYYY-MM-DD (ví dụ 2026-05-01)."
        ))
    })?;
    let start = date
        .and_hms_opt(0, 0, 0)
        .map(|dt| dt.and_utc().timestamp_millis())
        .unwrap_or(0);
    Ok(Some((date.format("%Y-%m-%d").to_string(), start)))
}

/// `YYYY-MM-DD` → midnight UTC in unix ms, plus the start of the next day
/// (exclusive upper bound).
fn day_start_ms(day: &str) -> i64 {
    chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d")
        .ok()
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|dt| dt.and_utc().timestamp_millis())
        .unwrap_or(0)
}

const DAY_MS: i64 = 86_400_000;

impl Filters {
    /// Validate the query string into SQL.
    pub fn parse(&self) -> Result<SqlFilter, AdminError> {
        let mut parts: Vec<String> = Vec::new();
        let mut binds: Vec<Bind> = Vec::new();

        let mut from = String::new();
        let mut to = String::new();
        let mut lower: Option<i64> = None;
        let mut upper: Option<i64> = None;

        if let Some((day, start)) = parse_day(&self.from, "Từ ngày")? {
            parts.push("ts >= ?".to_string());
            binds.push(Bind::I64(start));
            lower = Some(start);
            from = day;
        }
        if let Some((day, start)) = parse_day(&self.to, "Đến ngày")? {
            parts.push("ts < ?".to_string());
            binds.push(Bind::I64(start.saturating_add(DAY_MS)));
            upper = Some(start);
            to = day;
        }
        if let (Some(lower), Some(upper)) = (lower, upper) {
            if lower > upper {
                return Err(AdminError::BadRequest(
                    "Khoảng thời gian không hợp lệ: \"từ ngày\" phải trước hoặc bằng \"đến ngày\"."
                        .to_string(),
                ));
            }
        }

        let mut key = String::new();
        if !self.key.trim().is_empty() {
            let id: i64 = self.key.trim().parse().map_err(|_| {
                AdminError::BadRequest(
                    "Key không hợp lệ — chọn một key trong danh sách.".to_string(),
                )
            })?;
            parts.push("client_key_id = ?".to_string());
            binds.push(Bind::I64(id));
            key = id.to_string();
        }

        let alias = self.alias.trim().to_string();
        if !alias.is_empty() {
            parts.push("alias = ?".to_string());
            binds.push(Bind::Text(alias.clone()));
        }

        let outcome = self.outcome.trim().to_string();
        if !outcome.is_empty() {
            if !OUTCOMES.contains(&outcome.as_str()) {
                return Err(AdminError::BadRequest(
                    "Outcome không nằm trong danh sách cho phép.".to_string(),
                ));
            }
            parts.push("outcome = ?".to_string());
            binds.push(Bind::Text(outcome.clone()));
        }

        let stream = self.stream.trim().to_string();
        if !stream.is_empty() {
            let flag = match stream.as_str() {
                "1" => 1_i64,
                "0" => 0_i64,
                _ => {
                    return Err(AdminError::BadRequest(
                        "Stream phải là 0 hoặc 1.".to_string(),
                    ))
                }
            };
            parts.push("stream = ?".to_string());
            binds.push(Bind::I64(flag));
        }

        let missing = if self.missing.trim() == "1" {
            parts.push("usage_source = 'missing'".to_string());
            "1".to_string()
        } else {
            String::new()
        };

        let cursor = parse_position(&self.cursor)?;

        let limit = match self.limit.trim() {
            "" => DEFAULT_PAGE_SIZE,
            raw => raw.parse::<u32>().map_err(|_| {
                AdminError::BadRequest("Số hàng mỗi trang phải là số nguyên.".to_string())
            })?,
        }
        .clamp(1, MAX_PAGE_SIZE) as i64;

        let where_sql = if parts.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", parts.join(" AND "))
        };

        Ok(SqlFilter {
            where_sql,
            binds,
            limit,
            cursor,
            from,
            to,
            key,
            alias,
            outcome,
            stream,
            missing,
            limit_raw: limit.to_string(),
        })
    }
}

#[derive(FromRow)]
struct UsageRow {
    id: i64,
    request_id: String,
    ts: i64,
    client_key_id: Option<i64>,
    key_label: Option<String>,
    alias: Option<String>,
    provider_name: Option<String>,
    upstream_model: Option<String>,
    outcome: String,
    stream: i64,
    status_code: Option<i64>,
    prompt_tokens: Option<i64>,
    completion_tokens: Option<i64>,
    cached_tokens: Option<i64>,
    cost_micro_usd: i64,
    latency_ms: Option<i64>,
    ttft_ms: Option<i64>,
    usage_source: String,
    /// HYP-464: what the upstream reported, NULL when it reported nothing.
    upstream_cost_micro_usd: Option<i64>,
    upstream_list_cost_micro_usd: Option<i64>,
    upstream_allowance_micro_usd: Option<i64>,
    upstream_billing_source: Option<String>,
}

/// The `/usage` list and pages keep this statement exactly as it was before
/// HYP-471: the retry columns are a **detail** concern, so fetching them for
/// every row of a 50-row page would be cost the list never reads.
const SELECT_COLUMNS: &str = "SELECT id, request_id, ts, client_key_id, key_label, alias, \
     provider_name, upstream_model, outcome, stream, status_code, prompt_tokens, \
     completion_tokens, cached_tokens, cost_micro_usd, latency_ms, ttft_ms, usage_source, \
     upstream_cost_micro_usd, upstream_list_cost_micro_usd, upstream_allowance_micro_usd, \
     upstream_billing_source \
     FROM usage_log";

/// The detail dialog's statement: [`SELECT_COLUMNS`] plus the two retry columns
/// HYP-471 displays (`attempt_count`, `attempt_trail` — `migrations/0003:108-110`).
///
/// Still **one** statement on the same `request_id` unique index: the dialog adds
/// no round trip, only two columns from the row it was already reading. The
/// `the_detail_select_covers_every_list_column` test keeps the two column lists
/// from drifting apart.
const DETAIL_SELECT: &str = "SELECT id, request_id, ts, client_key_id, key_label, alias, \
     provider_name, upstream_model, outcome, stream, status_code, prompt_tokens, \
     completion_tokens, cached_tokens, cost_micro_usd, latency_ms, ttft_ms, usage_source, \
     upstream_cost_micro_usd, upstream_list_cost_micro_usd, upstream_allowance_micro_usd, \
     upstream_billing_source, attempt_count, attempt_trail \
     FROM usage_log WHERE request_id = ?";

fn bind_all<'q, O>(
    mut query: sqlx::query::QueryAs<'q, Sqlite, O, SqliteArguments<'q>>,
    binds: &[Bind],
) -> sqlx::query::QueryAs<'q, Sqlite, O, SqliteArguments<'q>> {
    for bind in binds {
        query = bind.apply(query);
    }
    query
}

// ---------------------------------------------------------------------------
// View models
// ---------------------------------------------------------------------------

#[derive(FromRow)]
struct KeyAndStatsRow {
    sample_count: i64,
    stat_min_ts: Option<i64>,
    stat_max_ts: Option<i64>,
    stat_total_tokens: f64,
    stat_avg_ttft: Option<f64>,
    stat_avg_latency: Option<f64>,
    key_id: Option<i64>,
    key_label: Option<String>,
}

/// HYP-496: the raw aggregate over the most recent [`STATS_WINDOW`] requests.
///
/// One statement returns both the filter dropdown's key list and these numbers
/// (`KEY_AND_STATS_SQL`), which is what keeps `/usage` at its AC-6 budget of
/// three handler reads: settings, page rows, keys + stats. A separate stats
/// query would be a fourth statement.
#[derive(Debug, Clone, Default)]
pub struct WindowStats {
    pub sample_count: i64,
    pub min_ts: Option<i64>,
    pub max_ts: Option<i64>,
    pub total_tokens: f64,
    pub avg_ttft: Option<f64>,
    pub avg_latency: Option<f64>,
}

/// The four cards' display-ready strings. Formatting lives here (not in the
/// template) so an empty window prints `—` and never divides by zero.
#[derive(Debug, Clone)]
pub struct UsageStatsView {
    pub sample_count: i64,
    pub window_label: String,
    pub span_note: String,
    pub request_rate: String,
    pub token_rate: String,
    pub avg_ttft: String,
    pub avg_latency: String,
}

impl WindowStats {
    fn view(&self) -> UsageStatsView {
        let count = self.sample_count.max(0);
        // `(max(ts) - min(ts))` is the wall-clock span of the window. With 0 or 1
        // request (or identical timestamps) the span is zero, so a rate would be
        // a division by zero — show `—` instead of inventing a number.
        let span_ms = match (self.min_ts, self.max_ts) {
            (Some(min), Some(max)) if count >= 2 && max > min => Some(max - min),
            _ => None,
        };
        let (request_rate, token_rate) = match span_ms {
            Some(span) => {
                let seconds = span as f64 / 1000.0;
                (
                    format!("{:.2}", count as f64 / seconds),
                    format!("{:.2}", self.total_tokens / seconds),
                )
            }
            None => ("—".to_string(), "—".to_string()),
        };
        let avg_ttft = self
            .avg_ttft
            .map(|value| format!("{} ms", view::thousands(value.round() as i64)))
            .unwrap_or_else(|| "—".to_string());
        let avg_latency = self
            .avg_latency
            .map(|value| format!("{} ms", view::thousands(value.round() as i64)))
            .unwrap_or_else(|| "—".to_string());
        let span_note = match span_ms {
            Some(span) => format!("khoảng {}", format_span_ms(span)),
            None if count == 0 => "chưa có request nào".to_string(),
            None => "cần ít nhất 2 request để tính tốc độ".to_string(),
        };
        UsageStatsView {
            sample_count: count,
            window_label: format!("{} request gần nhất", view::thousands(count)),
            span_note,
            request_rate,
            token_rate,
            avg_ttft,
            avg_latency,
        }
    }
}

/// `span_ms` as seconds, trimmed to at most one decimal (`99` not `99.0`, and
/// minutes once the window is longer than a minute).
fn format_span_ms(span_ms: i64) -> String {
    let seconds = span_ms as f64 / 1000.0;
    let rendered = if seconds >= 60.0 {
        format!("{:.1} phút", seconds / 60.0)
    } else {
        format!("{:.1} giây", seconds)
    };
    rendered
        .replace(".0 giây", " giây")
        .replace(".0 phút", " phút")
}

/// One statement for the filter's key `<select>` **and** the HYP-496 stat cards.
///
/// `stats` is a single-row aggregate, so the `LEFT JOIN` always returns at least
/// one row (with NULL key columns when `client_key` is empty) and the page never
/// loses its stats on an empty table.
const KEY_AND_STATS_SQL: &str = "WITH recent AS ( \
     SELECT ts, prompt_tokens, completion_tokens, latency_ms, ttft_ms \
     FROM usage_log ORDER BY ts DESC, id DESC LIMIT ? \
 ), stats AS ( \
     SELECT COUNT(*) AS sample_count, MIN(ts) AS stat_min_ts, MAX(ts) AS stat_max_ts, \
            TOTAL(COALESCE(prompt_tokens, 0) + COALESCE(completion_tokens, 0)) AS stat_total_tokens, \
            AVG(ttft_ms) AS stat_avg_ttft, AVG(latency_ms) AS stat_avg_latency \
     FROM recent \
 ) \
 SELECT s.sample_count, s.stat_min_ts, s.stat_max_ts, s.stat_total_tokens, \
        s.stat_avg_ttft, s.stat_avg_latency, k.id AS key_id, k.label AS key_label \
 FROM stats s LEFT JOIN client_key k ON 1=1 \
 ORDER BY k.label IS NULL, k.label, k.id";

/// One `<option>`: askama compares `&String` fields with string literals
/// unreliably, so the "is this one selected" decision is made in Rust.
pub struct OptionView {
    pub value: String,
    pub label: String,
    pub selected: bool,
}

impl OptionView {
    fn new(value: &str, label: &str, selected: bool) -> Self {
        Self {
            value: value.to_string(),
            label: label.to_string(),
            selected,
        }
    }
}

pub struct UsageRowView {
    pub request_id: String,
    pub ts: String,
    pub key: String,
    pub alias: String,
    pub provider: String,
    pub upstream_model: String,
    pub prompt: String,
    pub completion: String,
    pub cached: String,
    /// `cost_micro_usd` — **our** price snapshot × tokens (`docs/schema.md §7.1`).
    pub cost: String,
    /// `upstream_cost_micro_usd`, formatted; empty = upstream reported no cost
    /// (the template renders an em dash with a title, never a fake `0`).
    pub upstream_cost: String,
    /// Second line of the same cell: list price and billing source, when known.
    pub upstream_note: String,
    /// `upstream_allowance_micro_usd`, formatted; empty = not reported.
    pub upstream_allowance: String,
    /// HYP-470: the names a reader needs to tell the money columns apart. Carried
    /// on the row so `rows.html`/`detail.html` render the same words the
    /// dashboard cards use (`LABEL_*` above) instead of hand-written labels that
    /// drift; the list-price wording lives in `upstream_note` itself.
    pub internal_cost_label: &'static str,
    pub upstream_cost_label: &'static str,
    pub status: String,
    pub outcome: String,
    /// Bootstrap variant for the outcome badge (`success` / `warning` /
    /// `danger`), so the table and the row dialog cannot colour one outcome two
    /// different ways.
    pub badge_variant: &'static str,
    pub latency: String,
    pub ttft: String,
    /// HYP-471: `1 lần thử — không retry`, or `N lần thử` when it retried.
    pub attempt_summary: String,
    /// The failed attempts that led to the answer, oldest first. Empty when the
    /// first attempt succeeded — the template then prints no table at all.
    pub attempts: Vec<AttemptView>,
    /// The column holds something that is not a trail we understand. Said out
    /// loud instead of rendering an empty table or failing the dialog: latency
    /// and ttft are still what the operator opened it for.
    pub trail_unreadable: bool,
    pub stream: bool,
    pub missing_usage: bool,
}

/// One failed attempt in the dialog's retry table (HYP-471).
///
/// Every field is already display-ready, so the template never formats and can
/// never print a `0` where the trail recorded nothing. The trail carries no
/// request body and no key material — `key_hint` is the same four-character
/// tail `usage_log` already shows (`src/routing/mod.rs:39-83`).
pub struct AttemptView {
    pub n: String,
    pub provider: String,
    pub model: String,
    pub key_hint: String,
    pub status: String,
    pub class: String,
    pub latency: String,
    pub cooldown: String,
}

/// One entry of `usage_log.attempt_trail`, as [`AttemptEntry`] serialises it
/// (`src/routing/mod.rs:46`) — but decoded defensively: the column is JSON
/// written by an older build of this binary, so a missing field must degrade to
/// a blank, not blank out the whole dialog.
///
/// [`AttemptEntry`]: crate::routing::AttemptEntry
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AttemptTrailEntry {
    n: i64,
    provider: String,
    key_hint: Option<String>,
    model: String,
    status: Option<i64>,
    class: String,
    latency_ms: i64,
    cooldown_ms: i64,
}

/// Decode `attempt_count` + `attempt_trail` into the dialog's summary line, its
/// retry rows, and whether the column was unreadable.
fn attempt_detail(count: i64, trail: Option<&str>) -> (String, Vec<AttemptView>, bool) {
    // The DDL allows 1..=20, and `1` is the "no retry" case the operator reads
    // first: say so in words rather than printing a bare `1`.
    let summary = if count <= 1 {
        "1 lần thử — không retry".to_string()
    } else {
        format!("{} lần thử", view::thousands(count))
    };

    let entries: Vec<AttemptTrailEntry> = match trail {
        Some(raw) if !raw.trim().is_empty() => match serde_json::from_str(raw) {
            Ok(entries) => entries,
            // A trail we cannot read is reported, never fatal: the dialog is a
            // read path and must not answer 500 over one diagnostic column.
            Err(_) => return (summary, Vec::new(), true),
        },
        _ => return (summary, Vec::new(), false),
    };

    let attempts = entries
        .iter()
        .map(|entry| AttemptView {
            n: format!("#{}", entry.n),
            provider: non_empty(&entry.provider),
            model: non_empty(&entry.model),
            key_hint: entry
                .key_hint
                .as_deref()
                .map(non_empty)
                .unwrap_or_else(|| "—".to_string()),
            status: entry
                .status
                .map(|code| code.to_string())
                .unwrap_or_else(|| "—".to_string()),
            class: non_empty(&entry.class),
            latency: opt_ms(Some(entry.latency_ms)),
            // `0` means "this failure cooled nothing down", not "0 ms of
            // cooldown to explain" — an em dash reads that faster.
            cooldown: if entry.cooldown_ms > 0 {
                format!("{} ms", view::thousands(entry.cooldown_ms))
            } else {
                "—".to_string()
            },
        })
        .collect();
    (summary, attempts, false)
}

fn non_empty(value: &str) -> String {
    if value.is_empty() {
        "—".to_string()
    } else {
        value.to_string()
    }
}

fn opt_tokens(value: Option<i64>) -> String {
    match value {
        Some(value) => view::thousands(value),
        None => "—".to_string(),
    }
}

fn opt_ms(value: Option<i64>) -> String {
    match value {
        Some(value) => format!("{} ms", view::thousands(value)),
        None => "—".to_string(),
    }
}

/// A micro-USD amount from the upstream, or an empty string when it reported
/// none. Empty (not `—`) so the template can add its own label and a `title`.
fn upstream_usd(value: Option<i64>) -> String {
    value.map(view::micro_usd).unwrap_or_default()
}

/// The muted second line of the "upstream" cell: list price and billing source,
/// whichever the upstream sent. Empty when it sent neither.
///
/// The word in front of the amount is [`LABEL_UPSTREAM_LIST`]: the bare number
/// above it is money already taken from the balance, this line is the reference
/// price of the same request (HYP-470).
fn upstream_note(list_cost_micro_usd: Option<i64>, billing_source: Option<&str>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(list) = list_cost_micro_usd {
        parts.push(format!("{} {}", LABEL_UPSTREAM_LIST, view::micro_usd(list)));
    }
    if let Some(source) = billing_source {
        parts.push(source.to_string());
    }
    parts.join(" · ")
}

impl UsageRowView {
    /// Shared conversion for both read paths. `attempt` is `Some` only on the
    /// detail path — the one statement that selects `attempt_count` and
    /// `attempt_trail`, so the list rows carry an empty retry block instead of a
    /// fabricated "1 lần thử" (`rows.html` renders none of it).
    fn build(row: UsageRow, attempt: Option<(i64, Option<String>)>) -> Self {
        let badge_variant = match row.outcome.as_str() {
            "ok" => "success",
            "client_closed" => "warning",
            _ => "danger",
        };
        let (attempt_summary, attempts, trail_unreadable) = match attempt {
            Some((count, trail)) => attempt_detail(count, trail.as_deref()),
            None => (String::new(), Vec::new(), false),
        };
        Self {
            request_id: row.request_id,
            ts: view::format_ms(row.ts),
            key: row
                .key_label
                .clone()
                .or_else(|| row.client_key_id.map(|id| format!("#{id}")))
                .unwrap_or_else(|| "—".to_string()),
            alias: row.alias.clone().unwrap_or_else(|| "—".to_string()),
            provider: row.provider_name.clone().unwrap_or_else(|| "—".to_string()),
            upstream_model: row
                .upstream_model
                .clone()
                .unwrap_or_else(|| "—".to_string()),
            prompt: opt_tokens(row.prompt_tokens),
            completion: opt_tokens(row.completion_tokens),
            cached: opt_tokens(row.cached_tokens),
            cost: view::micro_usd(row.cost_micro_usd),
            upstream_cost: upstream_usd(row.upstream_cost_micro_usd),
            upstream_note: upstream_note(
                row.upstream_list_cost_micro_usd,
                row.upstream_billing_source.as_deref(),
            ),
            upstream_allowance: upstream_usd(row.upstream_allowance_micro_usd),
            internal_cost_label: LABEL_INTERNAL_COST,
            upstream_cost_label: LABEL_UPSTREAM_COST,
            status: row
                .status_code
                .map(|code| code.to_string())
                .unwrap_or_else(|| "—".to_string()),
            outcome: row.outcome,
            badge_variant,
            latency: opt_ms(row.latency_ms),
            ttft: opt_ms(row.ttft_ms),
            attempt_summary,
            attempts,
            trail_unreadable,
            stream: row.stream == 1,
            missing_usage: row.usage_source == "missing",
        }
    }
}

/// A `/usage` list row: [`SELECT_COLUMNS`], which does not include the retry
/// diagnostics (HYP-471).
impl From<UsageRow> for UsageRowView {
    fn from(row: UsageRow) -> Self {
        Self::build(row, None)
    }
}

/// A row of the detail dialog: [`SELECT_COLUMNS`] **plus** `attempt_count` and
/// `attempt_trail` ([`DETAIL_SELECT`]). Flattened so one `FromRow` derive covers
/// the whole row without a second struct repeating 22 fields.
#[derive(FromRow)]
struct UsageDetailRow {
    #[sqlx(flatten)]
    row: UsageRow,
    /// HYP-471: upstream attempts the request took (≥1, `migrations/0003:108`).
    attempt_count: i64,
    /// HYP-471: JSON trail of the **failed** attempts, `NULL` when the request
    /// needed only one (`docs/routing.md §7.1`).
    attempt_trail: Option<String>,
}

impl From<UsageDetailRow> for UsageRowView {
    fn from(detail: UsageDetailRow) -> Self {
        Self::build(
            detail.row,
            Some((detail.attempt_count, detail.attempt_trail)),
        )
    }
}

#[derive(Template)]
#[template(path = "usage/list.html")]
struct UsageTemplate {
    base: Base,
    rows: Vec<UsageRowView>,
    keys: Vec<OptionView>,
    outcomes: Vec<OptionView>,
    streams: Vec<OptionView>,
    limits: Vec<OptionView>,
    only_missing: bool,
    from: String,
    to: String,
    alias: String,
    base_query: String,
    next_href: String,
    next_page_href: String,
    page_label: String,
    has_filters: bool,
    filter_count: usize,
    filter_summary: String,
    page_cost: String,
    /// HYP-470: column names for the money columns (same constants the dashboard
    /// cards and the row cells use).
    label_internal_cost: &'static str,
    label_upstream_cost: &'static str,
    label_upstream_list: &'static str,
    /// Rows rendered so far: page 1 is exactly this page's rows.
    loaded: usize,
    page_requests: usize,
    first_ts: String,
    last_ts: String,
    /// HYP-495: `/usage/live` URL for the polling anchor row, carrying the
    /// current filters and the newest row's `<ts>_<id>`.
    live_href: String,
    /// `/usage` with the same filters — the empty state polls this so its first
    /// arriving row can replace the whole empty block with the real table.
    page_href: String,
    /// HYP-496: the four stat cards over the most recent [`STATS_WINDOW`]
    /// requests (independent of the filters and of the page shown).
    stats: UsageStatsView,
}

/// Percent-encode one query-string value (only the characters the filters can
/// contain matter, but the encoder is general).
fn url_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

fn base_query(filter: &SqlFilter) -> String {
    let pairs = [
        ("from", filter.from.as_str()),
        ("to", filter.to.as_str()),
        ("key", filter.key.as_str()),
        ("alias", filter.alias.as_str()),
        ("outcome", filter.outcome.as_str()),
        ("stream", filter.stream.as_str()),
        ("missing", filter.missing.as_str()),
        ("limit", filter.limit_raw.as_str()),
    ];
    pairs
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(name, value)| format!("{}={}", name, url_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// `path` + the current filter + the cursor of the next page. Used for both the
/// fragment the sentinel asks for and the no-JS fallback link (`/usage`), so the
/// two can never disagree about what "next page" means.
/// `path` + a query string, with no dangling `?` when the query is empty.
fn with_query(path: &str, query: &str) -> String {
    if query.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{query}")
    }
}

/// The live-poll URL for the polling anchor: current filters plus the newest row
/// already on screen. `/usage/live` answers rows strictly newer than `after`.
fn live_href(filter: &SqlFilter, after: &str) -> String {
    let mut base = base_query(filter);
    if !after.is_empty() {
        let param = format!("after={}", url_encode(after));
        base = if base.is_empty() {
            param
        } else {
            format!("{base}&{param}")
        };
    }
    with_query("/usage/live", &base)
}

fn cursor_href(path: &str, filter: &SqlFilter, cursor: &str, loaded: usize) -> String {
    let mut base = base_query(filter);
    if loaded > 0 {
        let param = format!("loaded={loaded}");
        base = if base.is_empty() {
            param
        } else {
            format!("{base}&{param}")
        };
    }
    if base.is_empty() {
        format!("{path}?cursor={cursor}")
    } else {
        format!("{path}?{base}&cursor={cursor}")
    }
}

/// "What am I filtering by" — printed in the collapsed filter panel's summary, so
/// a closed panel still says what the table is showing. Returns the number of
/// active filters and the human-readable list.
fn filter_summary(filter: &SqlFilter, keys: &[OptionView]) -> (usize, String) {
    let mut parts: Vec<String> = Vec::new();
    match (filter.from.is_empty(), filter.to.is_empty()) {
        (false, false) => parts.push(format!("{} → {}", filter.from, filter.to)),
        (false, true) => parts.push(format!("từ {}", filter.from)),
        (true, false) => parts.push(format!("đến {}", filter.to)),
        (true, true) => {}
    }
    if !filter.key.is_empty() {
        let label = keys
            .iter()
            .find(|option| option.value == filter.key)
            .map(|option| option.label.clone())
            .unwrap_or_else(|| format!("#{}", filter.key));
        parts.push(format!("key {label}"));
    }
    if !filter.alias.is_empty() {
        parts.push(format!("alias {}", filter.alias));
    }
    if !filter.outcome.is_empty() {
        parts.push(format!("outcome {}", filter.outcome));
    }
    if !filter.stream.is_empty() {
        parts.push(format!(
            "stream {}",
            if filter.stream == "1" {
                "có"
            } else {
                "không"
            }
        ));
    }
    if !filter.missing.is_empty() {
        parts.push("thiếu usage".to_string());
    }
    (parts.len(), parts.join(" · "))
}

// ---------------------------------------------------------------------------
// GET /usage
// ---------------------------------------------------------------------------

/// One page of rows plus "is there another page". `LIMIT n+1` answers the second
/// question without a COUNT, which is what keeps `/usage` at three statements.
async fn fetch_page(
    pool: &SqlitePool,
    filter: &SqlFilter,
) -> Result<(Vec<UsageRow>, bool), sqlx::Error> {
    let mut sql = format!("{SELECT_COLUMNS}{}", filter.where_sql);
    let mut binds = filter.binds.clone();
    if let Some((ts, id)) = filter.cursor {
        sql.push_str(if filter.where_sql.is_empty() {
            " WHERE "
        } else {
            " AND "
        });
        sql.push_str("(ts < ? OR (ts = ? AND id < ?))");
        binds.push(Bind::I64(ts));
        binds.push(Bind::I64(ts));
        binds.push(Bind::I64(id));
    }
    sql.push_str(" ORDER BY ts DESC, id DESC LIMIT ?");
    binds.push(Bind::I64(filter.limit + 1));

    let query = bind_all(sqlx::query_as::<_, UsageRow>(&sql), &binds);
    let mut rows: Vec<UsageRow> = query.fetch_all(pool).await?;
    let has_more = rows.len() as i64 > filter.limit;
    if has_more {
        rows.truncate(filter.limit as usize);
    }
    Ok((rows, has_more))
}

/// Build the table body. `has_more` decides whether the trailing sentinel asks
/// for another page or says the list is finished.
fn rows_template(
    rows: Vec<UsageRow>,
    filter: &SqlFilter,
    has_more: bool,
    loaded_before: usize,
) -> RowsTemplate {
    let cursor = if has_more {
        rows.last()
            .map(|row| format!("{}_{}", row.ts, row.id))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let loaded = loaded_before.saturating_add(rows.len());
    let (next_href, next_page_href) = if cursor.is_empty() {
        (String::new(), String::new())
    } else {
        (
            cursor_href("/usage/rows", filter, &cursor, loaded),
            cursor_href("/usage", filter, &cursor, 0),
        )
    };
    RowsTemplate {
        rows: rows.into_iter().map(UsageRowView::from).collect(),
        next_href,
        next_page_href,
        loaded,
    }
}

/// `?loaded=` as a number. A cosmetic counter: a malformed value starts the count
/// again instead of a `400`, because nothing else depends on it.
fn loaded_before(raw: &str) -> usize {
    raw.trim().parse().unwrap_or(0)
}

/// `GET /usage/rows` — the next page of the table, for the sentinel row.
/// Swapped with `outerHTML` over the sentinel, so rows append in `ts DESC` order
/// and the new sentinel takes the old one's place.
async fn rows_fragment(
    State(state): State<AppState>,
    Extension(_session): Extension<AdminSession>,
    Query(raw): Query<Filters>,
) -> Result<Response, AdminError> {
    let filter = raw.parse()?;
    let (rows, has_more) = fetch_page(&state.pool, &filter).await?;
    let template = rows_template(rows, &filter, has_more, loaded_before(&raw.loaded));
    Ok(Html(template.render()?).into_response())
}

/// Newest rows that fit one live poll, oldest-first in SQL then reversed so the
/// answer is newest-first for an `outerHTML` prepend.
///
/// Reading oldest-first is what makes a burst larger than `limit` safe: the first
/// poll takes the oldest `limit` rows and advances `after` to the newest it took,
/// the next poll picks up the rest, and each answer prepends above the previous
/// one — so the table ends up newest-first with no skipped row. `LIMIT n+1` tells
/// the handler the truncation happened without a `COUNT`.
async fn fetch_live(
    pool: &SqlitePool,
    filter: &SqlFilter,
    after: Option<(i64, i64)>,
) -> Result<(Vec<UsageRow>, String), sqlx::Error> {
    let mut sql = format!("{SELECT_COLUMNS}{}", filter.where_sql);
    let mut binds = filter.binds.clone();
    let previous = after.map(|(ts, id)| format!("{ts}_{id}"));
    if let Some((ts, id)) = after {
        sql.push_str(if filter.where_sql.is_empty() {
            " WHERE "
        } else {
            " AND "
        });
        sql.push_str("(ts > ? OR (ts = ? AND id > ?))");
        binds.push(Bind::I64(ts));
        binds.push(Bind::I64(ts));
        binds.push(Bind::I64(id));
    }
    sql.push_str(" ORDER BY ts ASC, id ASC LIMIT ?");
    binds.push(Bind::I64(filter.limit + 1));

    let query = bind_all(sqlx::query_as::<_, UsageRow>(&sql), &binds);
    let mut rows: Vec<UsageRow> = query.fetch_all(pool).await?;
    let has_more = rows.len() as i64 > filter.limit;
    if has_more {
        rows.truncate(filter.limit as usize);
    }
    let next_after = rows
        .last()
        .map(|row| format!("{}_{}", row.ts, row.id))
        .or(previous)
        .unwrap_or_default();
    rows.reverse();
    Ok((rows, next_after))
}

/// `GET /usage/live` — the newest matching rows after `?after=`, plus the next
/// polling anchor row. The answer always starts with a `<tr>` (the anchor) so
/// htmx's `<template>` parser keeps every row that follows.
async fn live_fragment(
    State(state): State<AppState>,
    Extension(_session): Extension<AdminSession>,
    Query(raw): Query<Filters>,
) -> Result<Response, AdminError> {
    let filter = raw.parse()?;
    let after = parse_position(&raw.after)?;
    let (rows, next_after) = fetch_live(&state.pool, &filter, after).await?;
    let template = LiveTemplate {
        rows: rows.into_iter().map(UsageRowView::from).collect(),
        live_href: live_href(&filter, &next_after),
    };
    Ok(Html(template.render()?).into_response())
}

#[derive(Template)]
#[template(path = "usage/live.html")]
struct LiveTemplate {
    rows: Vec<UsageRowView>,
    live_href: String,
}

#[derive(Template)]
#[template(path = "usage/rows.html")]
struct RowsTemplate {
    rows: Vec<UsageRowView>,
    next_href: String,
    next_page_href: String,
    /// Rows appended so far, this page included — printed by the sentinel row.
    loaded: usize,
}

#[derive(Template)]
#[template(path = "usage/detail.html")]
struct DetailTemplate {
    row: UsageRowView,
}

/// `GET /usage/{request_id}/dialog` — one row, opened as the page's single
/// dialog. `request_id` is `UNIQUE` (`migrations/0001_init.sql`), so this is one
/// indexed lookup: no extra statement, no scan of the table. HYP-471 added the two
/// retry columns ([`DETAIL_SELECT`]) to the same lookup, not a second query.
async fn row_dialog(
    State(state): State<AppState>,
    Extension(_session): Extension<AdminSession>,
    Path(request_id): Path<String>,
) -> Result<Response, AdminError> {
    let row: Option<UsageDetailRow> = sqlx::query_as(DETAIL_SELECT)
        .bind(&request_id)
        .fetch_optional(&state.pool)
        .await?;
    // htmx does not swap a non-2xx answer, so a row that retention already
    // deleted leaves the table and its dialog placeholder exactly as they were.
    let row = row.ok_or_else(|| {
        AdminError::NotFound(
            "Request này không còn trong log (có thể đã bị xoá theo hạn lưu).".to_string(),
        )
    })?;
    Ok(Html(DetailTemplate { row: row.into() }.render()?).into_response())
}

async fn list(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Query(raw): Query<Filters>,
) -> Result<Response, AdminError> {
    let filter = raw.parse()?;

    // One statement for the whole layout's site name (the page's query budget is
    // 3: settings, rows, key list).
    let settings = settings::load(&state.pool).await?;
    let base = Base::from_settings(&settings, &session, Nav::Usage, view::Flash::NONE);

    // Page rows, plus the sentinel's next href. `LIMIT n+1` means "is there a
    // next page" needs no COUNT query.
    let (rows, has_more) = fetch_page(&state.pool, &filter).await?;

    let total_cost: i64 = rows
        .iter()
        .fold(0_i64, |acc, row| acc.saturating_add(row.cost_micro_usd));
    let page_requests = rows.len();
    let first_ts = rows
        .first()
        .map(|row| view::format_ms(row.ts))
        .unwrap_or_default();
    let last_ts = rows
        .last()
        .map(|row| view::format_ms(row.ts))
        .unwrap_or_default();
    let page_label = match filter.cursor {
        None => "Trang 1".to_string(),
        Some(_) => format!("Sau {}", first_ts),
    };

    // Filter dropdown + the four stat cards: one statement, never one per row.
    // Merged on purpose so `/usage` stays within its AC-6 budget of three handler
    // statements (a separate stats read would be a fourth).
    let key_rows: Vec<KeyAndStatsRow> = sqlx::query_as(KEY_AND_STATS_SQL)
        .bind(STATS_WINDOW)
        .fetch_all(&state.pool)
        .await?;
    let window_stats = key_rows
        .first()
        .map(|row| WindowStats {
            sample_count: row.sample_count,
            min_ts: row.stat_min_ts,
            max_ts: row.stat_max_ts,
            total_tokens: row.stat_total_tokens,
            avg_ttft: row.stat_avg_ttft,
            avg_latency: row.stat_avg_latency,
        })
        .unwrap_or_default();
    let keys: Vec<OptionView> = key_rows
        .into_iter()
        .filter_map(|row| {
            let id = row.key_id?;
            let label = row.key_label.unwrap_or_default();
            let selected = filter.key == id.to_string();
            Some(OptionView::new(&id.to_string(), &label, selected))
        })
        .collect();

    let (filter_count, filter_summary) = filter_summary(&filter, &keys);
    let has_filters = filter_count > 0;
    // The live anchor starts just above the newest row already on page 1.
    let newest_cursor = rows
        .first()
        .map(|row| format!("{}_{}", row.ts, row.id))
        .unwrap_or_default();
    let live_href = live_href(&filter, &newest_cursor);
    let page_href = with_query("/usage", &base_query(&filter));
    let rows = rows_template(rows, &filter, has_more, 0);
    let next_href = rows.next_href.clone();
    let next_page_href = rows.next_page_href.clone();
    let loaded = rows.loaded;

    let body = UsageTemplate {
        base,
        rows: rows.rows,
        keys,
        outcomes: OUTCOMES
            .iter()
            .map(|o| OptionView::new(o, o, filter.outcome == *o))
            .collect(),
        streams: [("", "Tất cả"), ("1", "Có"), ("0", "Không")]
            .iter()
            .map(|(value, label)| OptionView::new(value, label, filter.stream == *value))
            .collect(),
        limits: PAGE_SIZES
            .iter()
            .map(|size| {
                let value = size.to_string();
                OptionView::new(&value, &value, filter.limit_raw == value)
            })
            .collect(),
        only_missing: filter.missing == "1",
        from: filter.from.clone(),
        to: filter.to.clone(),
        alias: filter.alias.clone(),
        base_query: base_query(&filter),
        next_href,
        next_page_href,
        page_label,
        has_filters,
        filter_count,
        filter_summary,
        page_cost: view::micro_usd(total_cost),
        label_internal_cost: LABEL_INTERNAL_COST,
        label_upstream_cost: LABEL_UPSTREAM_COST,
        label_upstream_list: LABEL_UPSTREAM_LIST,
        loaded,
        page_requests,
        first_ts,
        last_ts,
        live_href,
        page_href,
        stats: window_stats.view(),
    };
    Ok(Html(body.render()?).into_response())
}

// ---------------------------------------------------------------------------
// GET /usage/export.csv — streamed
// ---------------------------------------------------------------------------

#[derive(FromRow)]
struct CsvRow {
    id: i64,
    ts: i64,
    request_id: String,
    key_label: Option<String>,
    alias: Option<String>,
    provider_name: Option<String>,
    upstream_model: Option<String>,
    outcome: String,
    stream: i64,
    status_code: Option<i64>,
    prompt_tokens: Option<i64>,
    completion_tokens: Option<i64>,
    cached_tokens: Option<i64>,
    cost_micro_usd: i64,
    latency_ms: Option<i64>,
    ttft_ms: Option<i64>,
    usage_source: String,
    upstream_cost_micro_usd: Option<i64>,
    upstream_list_cost_micro_usd: Option<i64>,
    upstream_allowance_micro_usd: Option<i64>,
    upstream_billing_source: Option<String>,
}

const CSV_COLUMNS: &str = "SELECT id, ts, request_id, key_label, alias, provider_name, \
     upstream_model, outcome, stream, status_code, prompt_tokens, completion_tokens, \
     cached_tokens, cost_micro_usd, latency_ms, ttft_ms, usage_source, \
     upstream_cost_micro_usd, upstream_list_cost_micro_usd, upstream_allowance_micro_usd, \
     upstream_billing_source FROM usage_log";

/// Quote one CSV field (RFC 4180): double the quotes, wrap when needed.
fn csv_field(value: &str) -> String {
    if value
        .chars()
        .any(|c| c == ',' || c == '"' || c == '\n' || c == '\r')
    {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

fn csv_number(value: Option<i64>) -> String {
    value.map(|v| v.to_string()).unwrap_or_default()
}

fn csv_line(row: &CsvRow) -> String {
    let fields = [
        csv_field(&row.request_id),
        row.ts.to_string(),
        csv_field(row.key_label.as_deref().unwrap_or("")),
        csv_field(row.alias.as_deref().unwrap_or("")),
        csv_field(row.provider_name.as_deref().unwrap_or("")),
        csv_field(row.upstream_model.as_deref().unwrap_or("")),
        csv_field(&row.outcome),
        row.stream.to_string(),
        csv_number(row.status_code),
        csv_number(row.prompt_tokens),
        csv_number(row.completion_tokens),
        csv_number(row.cached_tokens),
        row.cost_micro_usd.to_string(),
        csv_number(row.latency_ms),
        csv_number(row.ttft_ms),
        csv_field(&row.usage_source),
        csv_number(row.upstream_cost_micro_usd),
        csv_number(row.upstream_list_cost_micro_usd),
        csv_number(row.upstream_allowance_micro_usd),
        csv_field(row.upstream_billing_source.as_deref().unwrap_or("")),
    ];
    let mut line = fields.join(",");
    line.push('\n');
    line
}

/// One `body::Body` chunk streamed from the export task.
struct CsvStream(mpsc::Receiver<Result<Bytes, Infallible>>);

impl futures_core::Stream for CsvStream {
    type Item = Result<Bytes, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

async fn export(
    State(state): State<AppState>,
    Extension(_session): Extension<AdminSession>,
    Query(raw): Query<Filters>,
) -> Result<Response, AdminError> {
    let filter = raw.parse()?;
    let where_sql = filter.where_sql.clone();
    let base_binds = filter.binds.clone();
    let pool = state.pool.clone();
    let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(CSV_CHANNEL_DEPTH);

    // The export runs on its own task so the response starts streaming
    // immediately and the database loop is back-pressured by the channel.
    tokio::spawn(async move {
        if tx
            .send(Ok(Bytes::from_static(CSV_HEADER.as_bytes())))
            .await
            .is_err()
        {
            return;
        }
        if let Err(error) = stream_batches(&pool, &where_sql, &base_binds, &tx).await {
            tracing::error!(error = %error, "usage CSV export failed mid-stream");
        }
    });

    let filename = format!("usage-{}.csv", chrono::Utc::now().format("%Y%m%d-%H%M%S"));
    let body = axum::body::Body::from_stream(CsvStream(rx));
    Ok((
        axum::http::StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        body,
    )
        .into_response())
}

/// Walk the filter in keyset batches, sending one CSV chunk per batch.
async fn stream_batches(
    pool: &SqlitePool,
    where_sql: &str,
    base_binds: &[Bind],
    tx: &mpsc::Sender<Result<Bytes, Infallible>>,
) -> Result<(), sqlx::Error> {
    let mut last: Option<(i64, i64)> = None;
    loop {
        let mut sql = format!("{CSV_COLUMNS}{where_sql}");
        let mut binds = base_binds.to_vec();
        if let Some((ts, id)) = last {
            sql.push_str(if where_sql.is_empty() {
                " WHERE "
            } else {
                " AND "
            });
            sql.push_str("(ts < ? OR (ts = ? AND id < ?))");
            binds.push(Bind::I64(ts));
            binds.push(Bind::I64(ts));
            binds.push(Bind::I64(id));
        }
        sql.push_str(" ORDER BY ts DESC, id DESC LIMIT ?");
        binds.push(Bind::I64(CSV_BATCH_ROWS));

        let query = bind_all(sqlx::query_as::<_, CsvRow>(&sql), &binds);
        let rows: Vec<CsvRow> = query.fetch_all(pool).await?;
        if rows.is_empty() {
            return Ok(());
        }

        let mut chunk = String::with_capacity(rows.len() * 160);
        for row in &rows {
            chunk.push_str(&csv_line(row));
        }
        last = rows.last().map(|row| (row.ts, row.id));
        let full_batch = rows.len() as i64 == CSV_BATCH_ROWS;

        if tx.send(Ok(Bytes::from(chunk.into_bytes()))).await.is_err() {
            // The client went away; stop querying instead of filling memory.
            return Ok(());
        }
        if !full_batch {
            return Ok(());
        }
    }
}

/// Expose the day boundary helper for the dashboard's 14-day window.
pub fn utc_day_start_ms(day: &str) -> i64 {
    day_start_ms(day)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The columns a `SELECT` names, in order, between `SELECT` and `FROM`.
    fn columns(sql: &str) -> Vec<String> {
        let select = sql
            .trim_start()
            .strip_prefix("SELECT")
            .expect("a SELECT statement");
        let fields = select
            .split("FROM")
            .next()
            .expect("a SELECT always has fields");
        fields
            .split(',')
            .map(|column| column.trim().replace(' ', ""))
            .filter(|column| !column.is_empty())
            .collect()
    }

    /// HYP-471: [`DETAIL_SELECT`] is [`SELECT_COLUMNS`] plus the two retry
    /// columns. It is a separate const on purpose (the list must not pay for
    /// columns it never renders), so this test is what keeps the copy honest:
    /// a column added to the list and forgotten here would silently answer the
    /// dialog with a stale `—`.
    #[test]
    fn the_detail_select_covers_every_list_column() {
        let list = columns(SELECT_COLUMNS);
        let detail = columns(DETAIL_SELECT);
        for column in &list {
            assert!(
                detail.contains(column),
                "DETAIL_SELECT dropped {column}: detail={detail:?}"
            );
        }
        let extra: Vec<&String> = detail.iter().filter(|c| !list.contains(c)).collect();
        assert_eq!(
            extra,
            vec!["attempt_count", "attempt_trail"],
            "the detail query adds exactly the HYP-471 retry columns"
        );
    }

    /// AC-1 wording, and the two branches the dialog switches on.
    #[test]
    fn one_attempt_is_stated_in_words_and_shows_no_table() {
        let (summary, attempts, unreadable) = attempt_detail(1, None);
        assert_eq!(summary, "1 lần thử — không retry");
        assert!(attempts.is_empty(), "no retry => no rows");
        assert!(!unreadable);
    }

    /// AC-2: every trail field reaches the view model, and `cooldown_ms = 0`
    /// reads as "nothing cooled down" rather than a literal `0 ms`.
    #[test]
    fn the_trail_is_decoded_field_by_field() {
        let trail = r#"[{"n":1,"target_id":7,"provider":"deepseek","key_hint":"9f3c",
            "model":"deepseek-chat","status":429,"class":"key_rate_limited",
            "latency_ms":120,"cooldown_ms":4000},
            {"n":2,"target_id":8,"provider":"deepseek-eu","key_hint":null,
            "model":"deepseek/deepseek-chat","class":"upstream_unavailable",
            "latency_ms":250,"cooldown_ms":0}]"#;
        let (summary, attempts, unreadable) = attempt_detail(3, Some(trail));
        assert_eq!(summary, "3 lần thử");
        assert!(!unreadable);
        assert_eq!(attempts.len(), 2);
        assert_eq!(attempts[0].n, "#1");
        assert_eq!(attempts[0].provider, "deepseek");
        assert_eq!(attempts[0].key_hint, "9f3c");
        assert_eq!(attempts[0].class, "key_rate_limited");
        assert_eq!(attempts[0].status, "429");
        assert_eq!(attempts[0].latency, "120 ms");
        assert_eq!(attempts[0].cooldown, "4\u{202f}000 ms");
        // A trail written by a build that recorded less must not blank the cell.
        assert_eq!(attempts[1].key_hint, "—", "null hint degrades to a dash");
        assert_eq!(attempts[1].status, "—", "missing status degrades too");
        assert_eq!(attempts[1].cooldown, "—", "0 ms of cooldown is not a wait");
    }

    /// HYP-496: the four numbers, their rounding, and the empty/single-row
    /// branches that must never divide by zero.
    #[test]
    fn window_stats_compute_rates_and_average_only_present_samples() {
        let empty = WindowStats::default().view();
        assert_eq!(empty.sample_count, 0);
        assert_eq!(empty.request_rate, "—");
        assert_eq!(empty.token_rate, "—");
        assert_eq!(empty.avg_ttft, "—");
        assert_eq!(empty.avg_latency, "—");
        assert!(empty.span_note.contains("chưa có request"));

        let single = WindowStats {
            sample_count: 1,
            min_ts: Some(1_000),
            max_ts: Some(1_000),
            total_tokens: 1_500.0,
            avg_ttft: Some(120.0),
            avg_latency: Some(900.4),
        }
        .view();
        assert_eq!(single.request_rate, "—", "one point has no span");
        assert_eq!(single.token_rate, "—");
        assert_eq!(single.avg_ttft, "120 ms");
        assert_eq!(single.avg_latency, "900 ms");
        assert!(single.span_note.contains("ít nhất 2"));

        let window = WindowStats {
            sample_count: 100,
            min_ts: Some(1_000),
            max_ts: Some(100_000), // 99 s
            total_tokens: 150_000.0,
            avg_ttft: Some(120.0),
            avg_latency: Some(900.0),
        }
        .view();
        assert_eq!(window.request_rate, "1.01");
        assert_eq!(window.token_rate, "1515.15");
        assert_eq!(window.avg_ttft, "120 ms");
        assert_eq!(window.avg_latency, "900 ms");
        assert!(window.span_note.contains("1.6 phút"));
        assert_eq!(window.window_label, "100 request gần nhất");
    }

    /// AC-3: unreadable JSON is a note, never an error and never a silent gap.
    #[test]
    fn an_unreadable_trail_is_reported_not_fatal() {
        for broken in ["", "   ", "{not json", r#"{"n":1}"#, "[1,2,3]"] {
            let (summary, attempts, unreadable) = attempt_detail(2, Some(broken));
            assert_eq!(
                summary, "2 lần thử",
                "the count still comes from the column"
            );
            assert!(attempts.is_empty(), "{broken:?} yields no rows");
            // An empty column is "no retry recorded", not "unreadable".
            assert_eq!(
                unreadable,
                !broken.trim().is_empty(),
                "{broken:?}: only real content that fails to parse is flagged"
            );
        }
    }
}
