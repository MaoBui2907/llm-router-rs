//! `GET /` — the dashboard (`docs/api.md §2`, `docs/tasks.md §T6` AC-1).
//!
//! Everything on this page comes from one of three places:
//!
//! * the **14-day rollup** — `v_usage_daily` (`docs/schema.md §9`), the view the
//!   spec names as the dashboard source, aggregated per UTC day;
//! * **top keys** — `usage_log` over the same window, five rows, ordered by
//!   settled cost. The label is the snapshot taken at request time, so a renamed
//!   or deleted key still shows what it spent;
//! * **provider status** — `provider` left-joined to its live aliases.
//!
//! The window is computed from the injectable clock (`state.now()`), not from
//! SQLite's `now()`, so a test can own "today" and assert on exact days.
//!
//! Secrets: every field rendered here is a count, a price, a name or a badge.
//! No ciphertext, no `last4`, no client secret (`docs/api.md §2`).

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

/// Days shown in the rollup table (`docs/tasks.md §T6` AC-1: 14 days).
pub const DASHBOARD_DAYS: i64 = 14;
/// How many keys the "top spenders" card lists.
pub const TOP_KEYS: i64 = 5;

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
    requests_missing_usage: i64,
    requests_failed: i64,
}

pub struct DayView {
    pub day: String,
    pub requests: String,
    pub prompt_tokens: String,
    pub completion_tokens: String,
    pub cost: String,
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

#[derive(FromRow)]
struct ProviderStatusRow {
    name: String,
    display_name: String,
    enabled: i64,
    auth_kind: String,
    base_url: String,
    live_aliases: i64,
}

pub struct ProviderStatusView {
    pub name: String,
    pub display_name: String,
    pub base_url: String,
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

#[derive(Template)]
#[template(path = "dashboard.html")]
struct DashboardTemplate {
    base: Base,
    days: Vec<DayView>,
    top_keys: Vec<TopKeyView>,
    providers: Vec<ProviderStatusView>,
    period_label: String,
    total_cost: String,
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

    // 1. The 14-day rollup, straight from the view the spec designates.
    let rows: Vec<DayRow> = sqlx::query_as(
        "SELECT day, \
                CAST(SUM(requests) AS INTEGER) AS requests, \
                CAST(SUM(prompt_tokens) AS INTEGER) AS prompt_tokens, \
                CAST(SUM(completion_tokens) AS INTEGER) AS completion_tokens, \
                CAST(SUM(cost_micro_usd) AS INTEGER) AS cost_micro_usd, \
                CAST(SUM(requests_missing_usage) AS INTEGER) AS requests_missing_usage, \
                CAST(SUM(requests_failed) AS INTEGER) AS requests_failed \
           FROM v_usage_daily WHERE day >= ?1 AND day <= ?2 \
          GROUP BY day ORDER BY day DESC",
    )
    .bind(&since)
    .bind(&today)
    .fetch_all(&state.pool)
    .await?;

    // Totals come from the same typed rows, so the KPI cards and the table cannot
    // disagree and no extra query is spent on them.
    let total_cost_micro: i64 = rows
        .iter()
        .map(|row| row.cost_micro_usd)
        .fold(0_i64, i64::saturating_add);
    let total_requests_raw: i64 = rows.iter().map(|row| row.requests).sum();
    let total_tokens_raw: i64 = rows
        .iter()
        .map(|row| row.prompt_tokens.saturating_add(row.completion_tokens))
        .fold(0_i64, i64::saturating_add);
    let total_missing: i64 = rows.iter().map(|row| row.requests_missing_usage).sum();
    let total_failed: i64 = rows.iter().map(|row| row.requests_failed).sum();

    // Zero-fill: the table always shows 14 rows, newest first, so "no traffic on
    // the 3rd" is visibly a zero rather than a missing line.
    let mut by_day = std::collections::HashMap::new();
    for row in rows {
        by_day.insert(row.day.clone(), row);
    }
    let mut days: Vec<DayView> = Vec::with_capacity(DASHBOARD_DAYS as usize);
    for offset in 0..DASHBOARD_DAYS {
        let day = crate::maintenance::utc_day(now - offset * 86_400_000);
        let row = by_day.remove(&day);
        days.push(DayView {
            day,
            requests: row
                .as_ref()
                .map(|r| view::thousands(r.requests))
                .unwrap_or_else(|| "0".to_string()),
            prompt_tokens: row
                .as_ref()
                .map(|r| view::thousands(r.prompt_tokens))
                .unwrap_or_else(|| "0".to_string()),
            completion_tokens: row
                .as_ref()
                .map(|r| view::thousands(r.completion_tokens))
                .unwrap_or_else(|| "0".to_string()),
            cost: view::micro_usd(row.as_ref().map(|r| r.cost_micro_usd).unwrap_or(0)),
            missing: row
                .as_ref()
                .map(|r| view::thousands(r.requests_missing_usage))
                .unwrap_or_else(|| "0".to_string()),
            failed: row
                .as_ref()
                .map(|r| view::thousands(r.requests_failed))
                .unwrap_or_else(|| "0".to_string()),
        });
    }

    // 2. Top five keys by settled cost over the same window.
    let cutoff_ms = crate::admin::usage::utc_day_start_ms(&since);
    let top_rows: Vec<TopKeyRow> = sqlx::query_as(
        "SELECT client_key_id, \
                MAX(key_label) AS label, \
                CAST(SUM(cost_micro_usd) AS INTEGER) AS cost_micro_usd, \
                CAST(COUNT(*) AS INTEGER) AS requests \
           FROM usage_log WHERE ts >= ?1 \
          GROUP BY client_key_id ORDER BY cost_micro_usd DESC, requests DESC LIMIT ?2",
    )
    .bind(cutoff_ms)
    .bind(TOP_KEYS)
    .fetch_all(&state.pool)
    .await?;

    let top_keys: Vec<TopKeyView> = top_rows
        .into_iter()
        .map(|row| TopKeyView {
            label: row
                .label
                .filter(|label| !label.trim().is_empty())
                .unwrap_or_else(|| {
                    row.client_key_id
                        .map(|id| format!("key #{id}"))
                        .unwrap_or_else(|| "(không xác định)".to_string())
                }),
            key_id: row.client_key_id,
            cost: view::micro_usd(row.cost_micro_usd),
            requests: view::thousands(row.requests),
        })
        .collect();

    // 3. Provider status (never a key, only whether one is configured).
    let provider_rows: Vec<ProviderStatusRow> = sqlx::query_as(
        "SELECT p.name, p.display_name, p.enabled, p.auth_kind, p.base_url, \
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
            base_url: row.base_url,
            key_label: if row.auth_kind == "none" {
                "không dùng key"
            } else {
                "đã cấu hình key"
            },
            live_aliases: row.live_aliases,
            enabled: row.enabled == 1,
        })
        .collect();

    // 4. Counters + reservations currently held by in-flight requests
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
    let total_requests = view::thousands(total_requests_raw);
    let total_tokens = view::thousands(total_tokens_raw);

    let body = DashboardTemplate {
        base,
        days,
        top_keys,
        providers,
        period_label: format!("{since} → {today} (UTC)"),
        total_cost,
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
