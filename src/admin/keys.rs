//! `/keys` — client key management: create (plaintext shown exactly once),
//! revoke, rotate, and the per-key quota / rate-limit / expiry settings
//! (`docs/schema.md §5`, `docs/spec.md §6.2`, `docs/api.md §2`).
//!
//! Two rules the whole module exists to enforce:
//!
//! * **The plaintext key is never stored, never logged and never re-rendered.**
//!   It is created in memory, handed to [`RevealStore`] for one page view, and
//!   only `argon2id(secret)` plus the last 4 characters reach SQLite.
//! * **Revoke and rotate take effect immediately.** Both bump `auth_version` in
//!   the same statement that changes the row, so the argon2 verdict cache (scoped
//!   by that version) cannot keep the old key alive for its 60 s TTL.

use std::collections::HashMap;
use std::sync::Mutex;

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::Deserialize;
use sqlx::FromRow;

use crate::admin::view::{self, Base, Nav};
use crate::admin::{AdminError, AdminSession};
use crate::client_key::{self, GeneratedKey};
use crate::quota::Period;
use crate::state::AppState;

/// How long a freshly created key stays available on its one-time page.
const REVEAL_TTL_MS: i64 = 120_000;

/// Upper bound on a quota limit: 1e12 micro-USD = 1 000 000 USD per period.
pub const MAX_QUOTA_LIMIT_MICRO_USD: i64 = 1_000_000_000_000;

/// Upper bound on `rpm_limit`; beyond this the token bucket is not the limiter.
pub const MAX_RPM_LIMIT: i64 = 1_000_000;

/// Longest accepted label.
pub const MAX_LABEL_LEN: usize = 80;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/keys", get(list).post(create))
        .route("/keys/new", get(new_form))
        .route("/keys/reveal/{token}", get(reveal))
        .route("/keys/{id}", get(edit_form).post(update))
        .route("/keys/{id}/revoke", post(revoke))
        .route("/keys/{id}/rotate", post(rotate))
}

// ---------------------------------------------------------------------------
// One-time plaintext handoff
// ---------------------------------------------------------------------------

struct Revealed {
    plaintext: String,
    key_row_id: i64,
    expires_at_ms: i64,
}

/// In-memory, one-shot, TTL-bounded store for the plaintext of a new key.
///
/// Deliberately **not** the database and **not** a cookie: the value lives in the
/// process for at most [`REVEAL_TTL_MS`], is deleted by the first read, and a
/// reload of the page after that read finds nothing (the row exists, the secret
/// does not). The URL carries an opaque random token, never the key.
#[derive(Default)]
pub struct RevealStore {
    entries: Mutex<HashMap<String, Revealed>>,
}

impl std::fmt::Debug for RevealStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let len = self.entries.lock().map(|e| e.len()).unwrap_or(0);
        f.debug_struct("RevealStore")
            .field("pending", &len)
            .finish()
    }
}

impl RevealStore {
    /// Store `plaintext` and return the opaque token that reveals it exactly once.
    pub fn put(&self, plaintext: String, key_row_id: i64, now_ms: i64) -> String {
        let token = crate::crypto::random_token();
        let mut entries = self.lock();
        // Drop anything already expired so a long-running process cannot grow.
        entries.retain(|_, revealed| revealed.expires_at_ms > now_ms);
        entries.insert(
            token.clone(),
            Revealed {
                plaintext,
                key_row_id,
                expires_at_ms: now_ms + REVEAL_TTL_MS,
            },
        );
        token
    }

    /// Take the plaintext for `token` — the entry is consumed.
    pub fn take(&self, token: &str, now_ms: i64) -> Option<(String, i64)> {
        let mut entries = self.lock();
        let revealed = entries.remove(token)?;
        if revealed.expires_at_ms <= now_ms {
            return None;
        }
        Some((revealed.plaintext, revealed.key_row_id))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Revealed>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }
}

// ---------------------------------------------------------------------------
// Rows and view models
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, FromRow)]
pub struct KeyListRow {
    pub id: i64,
    pub key_id: String,
    pub label: String,
    pub hint: String,
    pub auth_version: i64,
    pub quota_period: String,
    pub quota_limit_micro_usd: Option<i64>,
    pub warn_ratio_pct: i64,
    pub rpm_limit: Option<i64>,
    pub expires_at: Option<i64>,
    pub revoked_at: Option<i64>,
    pub last_used_at: Option<i64>,
    pub created_at: i64,
}

impl KeyListRow {
    pub fn period(&self) -> Period {
        Period::parse(&self.quota_period).unwrap_or_default()
    }

    /// `sk-lr-<key_id>…` — the public half only, plus the hint.
    pub fn public_id(&self) -> String {
        format!("sk-lr-{}…{}", self.key_id, self.hint)
    }

    pub fn quota_display(&self) -> String {
        match self.quota_limit_micro_usd {
            None => "không giới hạn".to_string(),
            Some(limit) => format!("{} USD", view::micro_usd(limit)),
        }
    }

    pub fn rpm_display(&self) -> String {
        match self.rpm_limit {
            None => "không giới hạn".to_string(),
            Some(rpm) => format!("{rpm} req/phút"),
        }
    }

    pub fn expires_display(&self) -> String {
        match self.expires_at {
            None => "không hết hạn".to_string(),
            Some(at) => format!("{} UTC", view::format_ms(at)),
        }
    }

    pub fn last_used_display(&self) -> String {
        match self.last_used_at {
            None => "chưa dùng".to_string(),
            Some(at) => format!("{} UTC", view::format_ms(at)),
        }
    }

    pub fn created_display(&self) -> String {
        format!("{} UTC", view::format_ms(self.created_at))
    }

    /// `revoked` beats `expired`: a revoked key is rejected for that reason.
    pub fn status(&self, now_ms: i64) -> &'static str {
        if self.revoked_at.is_some() {
            "revoked"
        } else if self.expires_at.map(|at| at <= now_ms).unwrap_or(false) {
            "expired"
        } else {
            "active"
        }
    }
}

/// Usage of the current period, joined in by the list handler.
#[derive(Debug, Clone, Copy, Default)]
pub struct PeriodUsage {
    pub used_micro_usd: i64,
    pub used_requests: i64,
}

/// A row of the list page: the key plus its current period usage and the two
/// derived flags (template calls cannot take arguments).
#[derive(Debug, Clone)]
pub struct KeyView {
    pub row: KeyListRow,
    pub usage: PeriodUsage,
    /// `active` | `revoked` | `expired`.
    pub status: &'static str,
    /// `used / limit >= warn_ratio_pct` and still active.
    pub warning: bool,
}

impl KeyView {
    pub fn used_display(&self) -> String {
        view::micro_usd(self.usage.used_micro_usd)
    }

    /// `NULL` limit → the bar is meaningless, so the template hides it.
    pub fn used_percent(&self) -> i64 {
        match self.row.quota_limit_micro_usd {
            None => 0,
            Some(limit) if limit <= 0 => 100,
            Some(limit) => {
                let used = i128::from(self.usage.used_micro_usd) * 100 / i128::from(limit);
                used.clamp(0, 100) as i64
            }
        }
    }

    pub fn warn_at(&self) -> i64 {
        self.row.warn_ratio_pct
    }

    /// Build the view row, deriving `status` and `warning` from the clock.
    pub fn build(row: KeyListRow, usage: PeriodUsage, now_ms: i64) -> Self {
        let status = row.status(now_ms);
        let warning = status == "active"
            && match row.quota_limit_micro_usd {
                None => false,
                Some(limit) if limit <= 0 => true,
                Some(limit) => {
                    i128::from(usage.used_micro_usd) * 100
                        >= i128::from(limit) * i128::from(row.warn_ratio_pct)
                }
            };
        Self {
            row,
            usage,
            status,
            warning,
        }
    }
}

// ---------------------------------------------------------------------------
// Validation (pure, unit-tested)
// ---------------------------------------------------------------------------

/// A validated key form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyInput {
    pub label: String,
    pub quota_period: Period,
    pub quota_limit_micro_usd: Option<i64>,
    pub warn_ratio_pct: i64,
    pub rpm_limit: Option<i64>,
    pub expires_at: Option<i64>,
}

fn required_i64(raw: &str, field: &str) -> Result<i64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{field} không được để trống."));
    }
    if trimmed.starts_with('+') || trimmed.contains('.') || trimmed.contains(',') {
        return Err(format!("{field} phải là số nguyên không âm."));
    }
    trimmed
        .parse::<i64>()
        .map_err(|_| format!("{field} phải là số nguyên không âm."))
}

/// Optional integer field: empty → `None`.
pub fn parse_optional_i64(raw: &str, field: &str) -> Result<Option<i64>, String> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    required_i64(raw, field).and_then(|value| {
        if value < 0 {
            Err(format!("{field} không được âm."))
        } else {
            Ok(Some(value))
        }
    })
}

/// `YYYY-MM-DD` or `YYYY-MM-DDTHH:MM`, read as **UTC** (`docs/schema.md §1`).
///
/// A date-only value means "expires at 00:00 UTC that day", which matches what
/// `<input type="date">` sends and keeps the boundary independent of the admin's
/// local timezone.
pub fn parse_expires_at(raw: &str) -> Result<Option<i64>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    use chrono::{NaiveDate, NaiveDateTime, TimeZone, Utc};
    let naive = if let Ok(datetime) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M") {
        datetime
    } else if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        date.and_hms_opt(0, 0, 0)
            .ok_or_else(|| "Ngày hết hạn không hợp lệ.".to_string())?
    } else {
        return Err("Hạn dùng phải có dạng YYYY-MM-DD hoặc YYYY-MM-DDTHH:MM (UTC).".to_string());
    };
    let millis = Utc.from_utc_datetime(&naive).timestamp_millis();
    if millis <= 0 {
        return Err("Hạn dùng phải là một thời điểm sau 1970.".to_string());
    }
    Ok(Some(millis))
}

/// Format a stored `expires_at` back into the form's value shape.
pub fn expires_input(value: Option<i64>) -> String {
    use chrono::{TimeZone, Utc};
    match value.and_then(|ms| Utc.timestamp_millis_opt(ms).single()) {
        Some(dt) if dt.time() == chrono::NaiveTime::MIN => dt.format("%Y-%m-%d").to_string(),
        Some(dt) => dt.format("%Y-%m-%dT%H:%M").to_string(),
        None => String::new(),
    }
}

/// Validate the whole key form.
///
/// `warn_ratio_default` is the operator's current `/settings` value: a POST that
/// omits `warn_ratio_pct` (a hand-written `curl`, not the prefilled form) must
/// inherit it rather than a hardcoded number (`HYP-341` MINOR-4).
pub fn validate_key_form(
    raw: &KeyForm,
    now_ms: i64,
    warn_ratio_default: i64,
) -> Result<KeyInput, String> {
    let label = raw.label.trim();
    if label.is_empty() {
        return Err("Nhãn không được để trống.".to_string());
    }
    if label.chars().count() > MAX_LABEL_LEN {
        return Err(format!("Nhãn tối đa {MAX_LABEL_LEN} ký tự."));
    }
    if label.chars().any(char::is_control) {
        return Err("Nhãn không được chứa ký tự điều khiển.".to_string());
    }

    let quota_period = Period::parse(raw.quota_period.trim())
        .ok_or_else(|| "Kỳ hạn mức phải là \"day\" hoặc \"month\".".to_string())?;

    let quota_limit_micro_usd = match parse_optional_i64(&raw.quota_limit, "Hạn mức (micro-USD)")?
    {
        Some(value) if value > MAX_QUOTA_LIMIT_MICRO_USD => {
            return Err(format!(
                "Hạn mức tối đa {MAX_QUOTA_LIMIT_MICRO_USD} micro-USD (1.000.000 USD)."
            ))
        }
        Some(0) => None,
        other => other,
    };

    let warn_ratio_pct = match raw.warn_ratio_pct.trim() {
        "" => warn_ratio_default.clamp(1, 100),
        other => required_i64(other, "Ngưỡng cảnh báo (%)")?,
    };
    if !(1..=100).contains(&warn_ratio_pct) {
        return Err("Ngưỡng cảnh báo phải trong khoảng 1..100 (%).".to_string());
    }

    let rpm_limit = match parse_optional_i64(&raw.rpm_limit, "Giới hạn request/phút")? {
        Some(value) if value > MAX_RPM_LIMIT => {
            return Err(format!("Giới hạn request/phút tối đa {MAX_RPM_LIMIT}."))
        }
        Some(0) => None,
        other => other,
    };

    let expires_at = parse_expires_at(&raw.expires_at)?;
    if let Some(at) = expires_at {
        if at <= now_ms {
            return Err(
                "Hạn dùng phải ở tương lai — key sẽ bị từ chối ngay từ request đầu.".to_string(),
            );
        }
    }

    Ok(KeyInput {
        label: label.to_string(),
        quota_period,
        quota_limit_micro_usd,
        warn_ratio_pct,
        rpm_limit,
        expires_at,
    })
}

// ---------------------------------------------------------------------------
// Templates
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "keys/list.html")]
struct ListTemplate {
    base: Base,
    keys: Vec<KeyView>,
    flash_level: String,
    flash_text: String,
    reveal_plaintext: String,
    reveal_public_id: String,
}

/// The table fragment (`keys/table.html`), rendered on its own by every key
/// action (revoke, rotate) and `{% include %}`d by the list page.
///
/// Stage 4 turned those writes from `302 → full page reload` into `200 → swap
/// this fragment over #keys-region`. One request, no scroll jump, no lost
/// focus, and the state the operator sees is the state the database holds.
#[derive(Template)]
#[template(path = "keys/table.html")]
struct TableTemplate {
    base: Base,
    keys: Vec<KeyView>,
    flash_level: String,
    flash_text: String,
    reveal_plaintext: String,
    reveal_public_id: String,
}

/// One htmx answer: just the fragment body. Always `200` (see providers.rs).
fn htmx_fragment(html: String) -> Response {
    Html(html).into_response()
}

/// A 303 for the standalone form pages (`/keys/new`, `/keys/{id}`).
/// Built here instead of through `admin::redirect` so this module contains zero
/// page-reloading redirects on the list/fragment path.
fn form_redirect(to: &str) -> Response {
    Response::builder()
        .status(axum::http::StatusCode::SEE_OTHER)
        .header(axum::http::header::LOCATION, to)
        .body(axum::body::Body::empty())
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// The one-line tally above the table (spec §6.7): total, still usable, and
/// how many sit in each quota band. Counted from the rows already loaded, so
/// the page adds no query.
fn summary_line(keys: &[KeyView]) -> String {
    let active = keys
        .iter()
        .filter(|k| k.status == "active")
        .collect::<Vec<_>>();
    let over = active.iter().filter(|k| k.used_percent() >= 100).count();
    let near = active
        .iter()
        .filter(|k| k.warning && k.used_percent() < 100)
        .count();
    let mut parts = vec![
        format!("{} client key", keys.len()),
        format!("{} còn hiệu lực", active.len()),
    ];
    if near > 0 {
        parts.push(format!("{near} gần hạn mức"));
    }
    if over > 0 {
        parts.push(format!("{over} vượt hạn mức"));
    }
    parts.join(" · ")
}

impl ListTemplate {
    pub fn summary_line(&self) -> String {
        summary_line(&self.keys)
    }
}

impl TableTemplate {
    /// Re-read the table from SQL after a write, so the answer can never disagree
    /// with the stored row.
    async fn load(state: &AppState, session: &AdminSession) -> Result<Self, AdminError> {
        let now_ms = state.now();
        let rows = sqlx::query_as::<_, KeyListRow>(&format!("{KEY_SELECT} ORDER BY id DESC"))
            .fetch_all(&state.pool)
            .await?;
        let usage = period_usage(state, &rows, now_ms).await?;
        let keys: Vec<KeyView> = rows
            .into_iter()
            .map(|row| {
                let usage = usage.get(&row.id).copied().unwrap_or_default();
                KeyView::build(row, usage, now_ms)
            })
            .collect();
        let base = Base::load(state, session, Nav::Keys, view::Flash::NONE).await;
        Ok(Self {
            base,
            keys,
            flash_level: String::new(),
            flash_text: String::new(),
            reveal_plaintext: String::new(),
            reveal_public_id: String::new(),
        })
    }

    fn answer(mut self, level: &str, message: &str) -> Result<Response, AdminError> {
        self.flash_level = level.to_string();
        self.flash_text = message.to_string();
        Ok(htmx_fragment(self.render()?))
    }

    /// Attach the one-time reveal of a freshly rotated secret.
    fn with_reveal(mut self, plaintext: &str, public_id: &str) -> Self {
        self.reveal_plaintext = plaintext.to_string();
        self.reveal_public_id = public_id.to_string();
        self
    }

    pub fn summary_line(&self) -> String {
        summary_line(&self.keys)
    }
}

#[derive(Template)]
#[template(path = "keys/form.html")]
struct FormTemplate {
    base: Base,
    is_new: bool,
    key_row_id: i64,
    label: String,
    quota_period: String,
    quota_limit: String,
    warn_ratio_pct: String,
    rpm_limit: String,
    expires_at: String,
    public_id: String,
    revoked: bool,
    error: String,
    max_quota: i64,
}

impl FormTemplate {
    /// Read-only `≈ USD` echo beside the micro-USD field: `5000000` →
    /// `5.000000 USD`. Blank while the field is blank, so "để trống = không
    /// giới hạn" stays legible.
    pub fn quota_limit_usd(&self) -> String {
        match self.quota_limit.trim().parse::<i64>() {
            Ok(value) if value >= 0 => format!("{} USD", view::micro_usd(value)),
            _ => "không giới hạn".to_string(),
        }
    }

    /// True when the typed value is above the ceiling, so the echo can flag it
    /// before the POST round-trip.
    pub fn quota_limit_over(&self) -> bool {
        matches!(
            self.quota_limit.trim().parse::<i64>(),
            Ok(value) if value > self.max_quota
        )
    }
}

impl FormTemplate {
    /// `warn_ratio_pct` prefills from the global `warn_ratio_default`
    /// (`/settings`), so the form starts at the operator's threshold instead of a
    /// hardcoded 80.
    fn new_page(base: Base, warn_ratio_pct: i64) -> Self {
        Self {
            base,
            is_new: true,
            key_row_id: 0,
            label: String::new(),
            quota_period: Period::default().as_str().to_string(),
            quota_limit: String::new(),
            warn_ratio_pct: warn_ratio_pct.to_string(),
            rpm_limit: String::new(),
            expires_at: String::new(),
            public_id: String::new(),
            revoked: false,
            error: String::new(),
            max_quota: MAX_QUOTA_LIMIT_MICRO_USD,
        }
    }

    fn from_row(base: Base, row: &KeyListRow) -> Self {
        Self {
            base,
            is_new: false,
            key_row_id: row.id,
            label: row.label.clone(),
            quota_period: row.period().as_str().to_string(),
            quota_limit: row
                .quota_limit_micro_usd
                .map(|v| v.to_string())
                .unwrap_or_default(),
            warn_ratio_pct: row.warn_ratio_pct.to_string(),
            rpm_limit: row.rpm_limit.map(|v| v.to_string()).unwrap_or_default(),
            expires_at: expires_input(row.expires_at),
            public_id: row.public_id(),
            revoked: row.revoked_at.is_some(),
            error: String::new(),
            max_quota: MAX_QUOTA_LIMIT_MICRO_USD,
        }
    }
}

#[derive(Template)]
#[template(path = "keys/reveal.html")]
struct RevealTemplate {
    base: Base,
    label: String,
    plaintext: String,
    public_id: String,
}

// ---------------------------------------------------------------------------
// Forms
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
pub struct KeyForm {
    #[serde(rename = "_csrf", default)]
    pub csrf: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub quota_period: String,
    #[serde(default)]
    pub quota_limit: String,
    #[serde(default)]
    pub warn_ratio_pct: String,
    #[serde(default)]
    pub rpm_limit: String,
    #[serde(default)]
    pub expires_at: String,
}

#[derive(Debug, Deserialize)]
struct IdForm {
    #[serde(rename = "_csrf", default)]
    csrf: String,
}

// ---------------------------------------------------------------------------
// Queries
// ---------------------------------------------------------------------------

const KEY_SELECT: &str = "SELECT id, key_id, label, hint, auth_version, quota_period, \
        quota_limit_micro_usd, warn_ratio_pct, rpm_limit, expires_at, revoked_at, \
        last_used_at, created_at \
   FROM client_key";

async fn load_key(state: &AppState, id: i64) -> Result<KeyListRow, AdminError> {
    sqlx::query_as::<_, KeyListRow>(&format!("{KEY_SELECT} WHERE id = ?1"))
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AdminError::NotFound("Không tìm thấy client key này.".to_string()))
}

/// Usage of every key in its own current period, in one query.
async fn period_usage(
    state: &AppState,
    keys: &[KeyListRow],
    now_ms: i64,
) -> Result<HashMap<i64, PeriodUsage>, AdminError> {
    let day_start = Period::Day.bounds(now_ms).0;
    let month_start = Period::Month.bounds(now_ms).0;
    let rows: Vec<(i64, String, i64, i64)> = sqlx::query_as(
        "SELECT client_key_id, period_kind, used_micro_usd, used_requests \
           FROM quota_window \
          WHERE (period_kind = 'day' AND period_start = ?1) \
             OR (period_kind = 'month' AND period_start = ?2)",
    )
    .bind(day_start)
    .bind(month_start)
    .fetch_all(&state.pool)
    .await?;

    let mut by_period: HashMap<(i64, String), PeriodUsage> = HashMap::new();
    for (key_id, kind, used, requests) in rows {
        by_period.insert(
            (key_id, kind),
            PeriodUsage {
                used_micro_usd: used,
                used_requests: requests,
            },
        );
    }

    Ok(keys
        .iter()
        .map(|key| {
            let usage = by_period
                .get(&(key.id, key.period().as_str().to_string()))
                .copied()
                .unwrap_or_default();
            (key.id, usage)
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn list(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AdminError> {
    let now_ms = state.now();
    let rows = sqlx::query_as::<_, KeyListRow>(&format!("{KEY_SELECT} ORDER BY id DESC"))
        .fetch_all(&state.pool)
        .await?;
    let usage = period_usage(&state, &rows, now_ms).await?;
    let keys: Vec<KeyView> = rows
        .into_iter()
        .map(|row| {
            let usage = usage.get(&row.id).copied().unwrap_or_default();
            KeyView::build(row, usage, now_ms)
        })
        .collect();

    let base = Base::load(&state, &session, Nav::Keys, view::flash_from(&query)).await;
    Ok(Html(
        ListTemplate {
            base,
            keys,
            flash_level: String::new(),
            flash_text: String::new(),
            reveal_plaintext: String::new(),
            reveal_public_id: String::new(),
        }
        .render()?,
    )
    .into_response())
}

async fn new_form(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
) -> Result<Response, AdminError> {
    let base = Base::load(&state, &session, Nav::Keys, view::Flash::NONE).await;
    let warn_ratio_pct = crate::settings::warn_ratio_pct(&state.pool).await;
    Ok(Html(FormTemplate::new_page(base, warn_ratio_pct).render()?).into_response())
}

async fn edit_form(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
) -> Result<Response, AdminError> {
    let row = load_key(&state, id).await?;
    let base = Base::load(&state, &session, Nav::Keys, view::Flash::NONE).await;
    Ok(Html(FormTemplate::from_row(base, &row).render()?).into_response())
}

async fn create(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Form(form): Form<KeyForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let now_ms = state.now();

    // The operator's saved threshold is the value a POST without `warn_ratio_pct`
    // inherits, and it is also what the re-rendered form starts from.
    let warn_ratio_pct = crate::settings::warn_ratio_pct(&state.pool).await;
    let input = match validate_key_form(&form, now_ms, warn_ratio_pct) {
        Ok(input) => input,
        Err(message) => {
            let base = Base::load(&state, &session, Nav::Keys, view::Flash::NONE).await;
            let mut template = FormTemplate::new_page(base, warn_ratio_pct);
            template.label = form.label;
            template.quota_period = form.quota_period;
            template.quota_limit = form.quota_limit;
            template.warn_ratio_pct = form.warn_ratio_pct;
            template.rpm_limit = form.rpm_limit;
            template.expires_at = form.expires_at;
            template.error = message;
            // A validation error is a 200 with the form re-rendered: no row, no key.
            return Ok(Html(template.render()?).into_response());
        }
    };

    let (row_id, generated) =
        insert_key(&state, &input, Some(session.admin_user_id), now_ms).await?;
    let token = state.key_reveals.put(generated.full, row_id, now_ms);
    tracing::info!(client_key_id = row_id, label = %input.label, "client key created");
    Ok(form_redirect(&format!("/keys/reveal/{token}")))
}

/// Insert a key row (retrying a `key_id` collision) and hand back the row id plus
/// the generated key whose plaintext is still only in memory.
async fn insert_key(
    state: &AppState,
    input: &KeyInput,
    created_by: Option<i64>,
    now_ms: i64,
) -> Result<(i64, GeneratedKey), AdminError> {
    for attempt in 0..5 {
        let generated = client_key::generate().map_err(|error| {
            AdminError::Internal(format!("không sinh được client key: {error}"))
        })?;
        let result = sqlx::query(
            "INSERT INTO client_key \
                (key_id, label, secret_hash, hint, auth_version, quota_period, \
                 quota_limit_micro_usd, warn_ratio_pct, rpm_limit, expires_at, \
                 created_by, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
        )
        .bind(&generated.key_id)
        .bind(&input.label)
        .bind(&generated.secret_hash)
        .bind(&generated.hint)
        .bind(input.quota_period.as_str())
        .bind(input.quota_limit_micro_usd)
        .bind(input.warn_ratio_pct)
        .bind(input.rpm_limit)
        .bind(input.expires_at)
        .bind(created_by)
        .bind(now_ms)
        .execute(&state.pool)
        .await;

        match result {
            Ok(done) => {
                state.hot_cache.invalidate_key(&generated.key_id);
                return Ok((done.last_insert_rowid(), generated));
            }
            Err(error) if is_unique_key_id(&error) && attempt < 4 => {
                tracing::warn!(attempt, "key_id collision, regenerating");
                continue;
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err(AdminError::Internal(
        "không sinh được key_id không trùng".to_string(),
    ))
}

fn is_unique_key_id(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .map(|db| db.message().to_ascii_lowercase().contains("unique"))
        .unwrap_or(false)
}

async fn update(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<KeyForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let existing = load_key(&state, id).await?;
    let now_ms = state.now();
    let warn_ratio_default = crate::settings::warn_ratio_pct(&state.pool).await;

    let input = match validate_key_form(&form, now_ms, warn_ratio_default) {
        Ok(input) => input,
        Err(message) => {
            let base = Base::load(&state, &session, Nav::Keys, view::Flash::NONE).await;
            let mut template = FormTemplate::from_row(base, &existing);
            template.label = form.label;
            template.quota_period = form.quota_period;
            template.quota_limit = form.quota_limit;
            template.warn_ratio_pct = form.warn_ratio_pct;
            template.rpm_limit = form.rpm_limit;
            template.expires_at = form.expires_at;
            template.error = message;
            return Ok(Html(template.render()?).into_response());
        }
    };

    // `auth_version + 1` in the same statement: the cached argon2 verdict for this
    // key is discarded and the next request re-reads the row (§5).
    sqlx::query(
        "UPDATE client_key SET label = ?2, quota_period = ?3, quota_limit_micro_usd = ?4, \
                warn_ratio_pct = ?5, rpm_limit = ?6, expires_at = ?7, \
                auth_version = auth_version + 1, updated_at = ?8 \
          WHERE id = ?1",
    )
    .bind(id)
    .bind(&input.label)
    .bind(input.quota_period.as_str())
    .bind(input.quota_limit_micro_usd)
    .bind(input.warn_ratio_pct)
    .bind(input.rpm_limit)
    .bind(input.expires_at)
    .bind(now_ms)
    .execute(&state.pool)
    .await?;
    state.hot_cache.invalidate_key(&existing.key_id);

    tracing::info!(client_key_id = id, "client key updated");
    Ok(form_redirect("/keys?ok=key_updated"))
}

async fn revoke(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<IdForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let now_ms = state.now();

    let revoked_key_id: Option<String> = sqlx::query_scalar(
        "UPDATE client_key SET revoked_at = ?2, auth_version = auth_version + 1, updated_at = ?2 \
          WHERE id = ?1 AND revoked_at IS NULL RETURNING key_id",
    )
    .bind(id)
    .bind(now_ms)
    .fetch_optional(&state.pool)
    .await?;

    let Some(key_id) = revoked_key_id else {
        // Either the key does not exist or it was already revoked — both mean the
        // session's cached view is stale. A refused write still answers `200`
        // with the unchanged table plus a `danger` flash: htmx does not swap a
        // non-2xx response, so a 400 here would leave the key looking revoked
        // when it is not.
        return TableTemplate::load(&state, &session)
            .await?
            .answer("danger", "Key không tồn tại hoặc đã bị thu hồi.");
    };

    // The bucket belongs to a key that must stop working *now*, and the very next
    // request must re-read the revoked row instead of the hot-cache copy.
    state.hot_cache.invalidate_key(&key_id);
    state.rate_limiter.forget(id);
    tracing::info!(client_key_id = id, "client key revoked");
    let message = view::flash_ok("key_revoked").unwrap_or_default();
    TableTemplate::load(&state, &session)
        .await?
        .answer("success", message)
}

async fn rotate(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<IdForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let existing = load_key(&state, id).await?;
    if existing.revoked_at.is_some() {
        return TableTemplate::load(&state, &session)
            .await?
            .answer("danger", "Key đã thu hồi — không rotate được.");
    }

    let now_ms = state.now();
    // Rotate keeps the public `key_id`: it is the lookup handle the operator's
    // dashboards already record, and only the secret is compromised.
    let generated = client_key::rotate(&existing.key_id)
        .map_err(|error| AdminError::Internal(format!("không sinh được secret mới: {error}")))?;

    sqlx::query(
        "UPDATE client_key SET secret_hash = ?2, hint = ?3, \
                auth_version = auth_version + 1, updated_at = ?4 \
          WHERE id = ?1",
    )
    .bind(id)
    .bind(&generated.secret_hash)
    .bind(&generated.hint)
    .bind(now_ms)
    .execute(&state.pool)
    .await?;
    state.hot_cache.invalidate_key(&existing.key_id);

    state.rate_limiter.forget(id);
    tracing::info!(client_key_id = id, "client key rotated");
    let public_id = existing.public_id();
    let template = TableTemplate::load(&state, &session)
        .await?
        .with_reveal(&generated.full, &public_id);
    let message = view::flash_ok("key_rotated").unwrap_or_default();
    template.answer("success", message)
}

async fn reveal(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(token): Path<String>,
) -> Result<Response, AdminError> {
    let now_ms = state.now();
    let Some((plaintext, key_row_id)) = state.key_reveals.take(&token, now_ms) else {
        return Err(AdminError::NotFound(
            "Key này đã được hiển thị hoặc đã hết hạn — không xem lại được. \
             Hãy tạo key mới hoặc rotate key cũ."
                .to_string(),
        ));
    };
    let row = load_key(&state, key_row_id).await?;
    let base = Base::load(&state, &session, Nav::Keys, view::Flash::NONE).await;
    let template = RevealTemplate {
        base,
        label: row.label.clone(),
        plaintext,
        public_id: row.public_id(),
    };
    // `Cache-Control: no-store`: the page carries the only copy of the secret.
    let mut response = Html(template.render()?).into_response();
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The unit tests do not exercise the per-install default, so they pass the
    /// documented one.
    fn validate(raw: &KeyForm, now_ms: i64) -> Result<KeyInput, String> {
        validate_key_form(raw, now_ms, 80)
    }

    fn form() -> KeyForm {
        KeyForm {
            label: "laptop".to_string(),
            quota_period: "month".to_string(),
            quota_limit: "5000000".to_string(),
            warn_ratio_pct: "80".to_string(),
            rpm_limit: "60".to_string(),
            expires_at: String::new(),
            csrf: String::new(),
        }
    }

    #[test]
    fn a_complete_form_validates() {
        let input = validate(&form(), 1_700_000_000_000).unwrap();
        assert_eq!(input.label, "laptop");
        assert_eq!(input.quota_period, Period::Month);
        assert_eq!(input.quota_limit_micro_usd, Some(5_000_000));
        assert_eq!(input.warn_ratio_pct, 80);
        assert_eq!(input.rpm_limit, Some(60));
        assert_eq!(input.expires_at, None);
    }

    #[test]
    fn empty_limits_mean_unlimited() {
        let mut f = form();
        f.quota_limit = String::new();
        f.rpm_limit = String::new();
        let input = validate(&f, 0).unwrap();
        assert_eq!(input.quota_limit_micro_usd, None);
        assert_eq!(input.rpm_limit, None);
    }

    #[test]
    fn zero_is_treated_as_unlimited_not_as_a_zero_quota() {
        let mut f = form();
        f.quota_limit = "0".to_string();
        f.rpm_limit = "0".to_string();
        let input = validate(&f, 0).unwrap();
        assert_eq!(
            input.quota_limit_micro_usd, None,
            "0 must never mean 'block everything'"
        );
        assert_eq!(input.rpm_limit, None);
    }

    #[test]
    fn bad_inputs_are_rejected_with_a_message() {
        let mut f = form();
        f.label = "   ".to_string();
        assert!(validate(&f, 0).is_err());

        let mut f = form();
        f.quota_period = "week".to_string();
        assert!(validate(&f, 0).is_err());

        let mut f = form();
        f.warn_ratio_pct = "0".to_string();
        assert!(validate(&f, 0).is_err());

        let mut f = form();
        f.warn_ratio_pct = "101".to_string();
        assert!(validate(&f, 0).is_err());

        let mut f = form();
        f.quota_limit = "-5".to_string();
        assert!(validate(&f, 0).is_err());

        let mut f = form();
        f.quota_limit = (MAX_QUOTA_LIMIT_MICRO_USD + 1).to_string();
        assert!(validate(&f, 0).is_err());

        let mut f = form();
        f.rpm_limit = "abc".to_string();
        assert!(validate(&f, 0).is_err());

        let mut f = form();
        f.rpm_limit = (MAX_RPM_LIMIT + 1).to_string();
        assert!(validate(&f, 0).is_err());
    }

    #[test]
    fn expiry_accepts_dates_and_datetimes_in_utc() {
        let parsed = parse_expires_at("2026-03-01").unwrap().unwrap();
        assert_eq!(parsed, Period::Day.bounds(parsed).0);
        let parsed = parse_expires_at("2026-03-01T09:30").unwrap().unwrap();
        assert_eq!(parsed % 60_000, 0);
        assert!(parse_expires_at("01/03/2026").is_err());
        assert!(parse_expires_at("2026-13-01").is_err());
        assert_eq!(parse_expires_at("  ").unwrap(), None);
    }

    #[test]
    fn an_expiry_in_the_past_is_rejected() {
        let mut f = form();
        f.expires_at = "2020-01-01".to_string();
        assert!(validate(&f, 1_700_000_000_000).is_err());

        f.expires_at = "2100-01-01".to_string();
        assert!(validate(&f, 1_700_000_000_000).is_ok());
    }

    #[test]
    fn reveal_store_is_one_shot_and_respects_ttl() {
        let store = RevealStore::default();
        let token = store.put("sk-lr-ABCDEFGHIJKL_secret".to_string(), 7, 1_000);
        assert_eq!(
            store.take(&token, 1_000).map(|(k, _)| k).as_deref(),
            Some("sk-lr-ABCDEFGHIJKL_secret")
        );
        assert!(
            store.take(&token, 1_000).is_none(),
            "second read finds nothing"
        );

        let token = store.put("sk-lr-ABCDEFGHIJKL_secret".to_string(), 7, 1_000);
        assert!(
            store.take(&token, 1_000 + REVEAL_TTL_MS).is_none(),
            "expired"
        );
    }

    #[test]
    fn expires_input_round_trips_through_the_parser() {
        for raw in ["2026-03-01", "2026-03-01T09:30"] {
            let parsed = parse_expires_at(raw).unwrap();
            assert_eq!(expires_input(parsed), raw);
        }
        assert_eq!(expires_input(None), "");
    }
}
