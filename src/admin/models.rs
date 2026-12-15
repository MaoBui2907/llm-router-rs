//! `/models` — CRUD for model aliases and their **target pool** (`docs/routing.md
//! §3`, `§7.1`, `docs/tasks.md §T9`).
//!
//! An alias is the string a client sends in `body.model`. Since `0003` it no
//! longer points at one upstream model: it owns an ordered list of targets, each
//! a `(provider, upstream_model)` pair with its own three prices and context
//! window. The router tries them in `(priority, id)` order and `target_strategy`
//! decides whether it always starts at the first one (`fallback`) or rotates
//! (`round_robin`).
//!
//! Two states are maintained by triggers in `migrations/0003_provider_keys.sql`,
//! not by this module, and the code below is written around that:
//!
//! * **B3 (mirror)** — `model_alias.provider_id/upstream_model/price_*/
//!   context_window` is a copy of the smallest live target `(priority, id)`. The
//!   alias table still has those columns `NOT NULL`, so a create must write a
//!   plausible value first and then let the trigger overwrite it from the target
//!   it inserts. Read paths that print "where does this alias point" read the
//!   mirror (that is the same thing, by construction, as the first target).
//! * **B3 (≥1 target)** — an alias is only usable while it has one. The triggers
//!   cannot enforce it (the mirror legitimately keeps its last value when the
//!   last target is archived, see `tests/migrations_0003.rs`), so this module is
//!   what turns the broken state into a `400` with a message instead of an alias
//!   that answers `model_not_found` for traffic that used to work.
//!
//! Prices are micro-USD per **one million tokens** and live on each target: two
//! targets of one alias may have different prices, and every request snapshots
//! the price it was charged.

use std::collections::HashMap;

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::Deserialize;
use sqlx::FromRow;

use crate::admin::view::{self, Base, Nav};
use crate::admin::{AdminError, AdminSession};
use crate::state::{now_ms, AppState};

/// Upper bound on a price, matching the CHECK constraints in
/// `migrations/0001_init.sql` (1e9 micro-USD = 1 000 USD per 1M tokens). Keeping
/// it here means the operator gets a form error instead of a SQL error.
pub const MAX_PRICE_MICRO_PER_MTOK: i64 = 1_000_000_000;

/// Optional advisory context window bound (sanity, not a hard limit).
pub const MAX_CONTEXT_WINDOW: i64 = 100_000_000;

/// Priority gap used when targets are appended or swapped: `0, 10, 20…`, the same
/// scheme the key pool uses (`provider_keys::PRIORITY_STEP`).
pub const PRIORITY_STEP: i64 = 10;

/// Upper bound on one alias's target list. Not a routing limit — `attempt_count`
/// is capped at 20 by the `usage_log` CHECK, so a longer list could never be
/// signed in one request anyway; this is the guard that says so in the form.
pub const MAX_TARGETS_PER_ALIAS: i64 = 20;

/// `model_alias.sticky_limit` default (round-robin memory of 1 = plain rotation).
pub const DEFAULT_STICKY_LIMIT: i64 = 1;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/models", get(list).post(create))
        .route("/models/new", get(new_form))
        // The create form as the list page's dialog fragment (HYP-447). Same
        // fields, same handler behind `POST /models`; only the answer differs.
        .route("/models/new/dialog", get(new_dialog))
        .route("/models/{id}", get(edit_form).post(update))
        .route("/models/{id}/toggle", post(toggle))
        .route("/models/{id}/archive", post(archive))
        .route("/models/{id}/targets", post(add_target))
        .route("/models/{id}/targets/{target_id}", post(update_target))
        .route("/models/{id}/targets/{target_id}/move", post(move_target))
        .route(
            "/models/{id}/targets/{target_id}/toggle",
            post(toggle_target),
        )
        .route(
            "/models/{id}/targets/{target_id}/archive",
            post(archive_target),
        )
}

// ---------------------------------------------------------------------------
// Rows and view models
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, FromRow)]
pub struct AliasRow {
    pub id: i64,
    pub alias: String,
    /// `model_alias.plane` (`0005`): `llm` or `decision`. Twice-named aliases are
    /// legal as long as they sit on different planes (`ux_model_alias_live`).
    pub plane: String,
    pub provider_id: i64,
    pub provider_name: String,
    pub provider_enabled: i64,
    pub upstream_model: String,
    pub price_in_micro_per_mtok: i64,
    pub price_cached_in_micro_per_mtok: Option<i64>,
    pub price_out_micro_per_mtok: i64,
    pub context_window: Option<i64>,
    pub enabled: i64,
    pub target_strategy: String,
    pub sticky_limit: i64,
    pub target_count: i64,
    pub updated_at: i64,
}

impl AliasRow {
    pub fn enabled(&self) -> bool {
        self.enabled == 1
    }

    /// An alias only serves traffic when the alias **and** its provider are on.
    pub fn routable(&self) -> bool {
        self.enabled == 1 && self.provider_enabled == 1 && self.target_count > 0
    }

    /// `NULL` = no cached discount (billed at the uncached price); `0` = cached
    /// tokens are free. Rendering must keep that distinction visible.
    pub fn cached_price_display(&self) -> String {
        cached_price_display(self.price_cached_in_micro_per_mtok)
    }

    pub fn price_in_display(&self) -> String {
        view::price_per_mtok(self.price_in_micro_per_mtok)
    }

    pub fn price_out_display(&self) -> String {
        view::price_per_mtok(self.price_out_micro_per_mtok)
    }

    pub fn context_display(&self) -> String {
        context_display(self.context_window)
    }

    /// The plane in words, for the alias list and the form.
    pub fn plane_display(&self) -> &'static str {
        plane_display(&self.plane)
    }

    /// `fallback` / `round_robin`, as the list and the form radio show it.
    pub fn strategy_display(&self) -> &'static str {
        match self.target_strategy.as_str() {
            "round_robin" => "xoay vòng",
            _ => "fallback",
        }
    }

    pub fn round_robin(&self) -> bool {
        self.target_strategy == "round_robin"
    }

    pub fn has_fallback(&self) -> bool {
        self.target_count > 1
    }
}

/// Every plane the router can carry (`0005`). One entry per value of the
/// `model_alias.plane` `CHECK`, in display order.
pub const PLANES: [&str; 2] = ["llm", "decision"];

/// Vietnamese label of a plane, for the alias list, the form and error messages.
pub fn plane_display(plane: &str) -> &'static str {
    match plane {
        "decision" => "Decision (System One)",
        _ => "LLM (chat)",
    }
}

/// Validate a posted `plane`. Empty means "not chosen" and is refused instead of
/// defaulted: a silently defaulted plane is exactly how an alias ends up on the
/// wrong surface.
pub fn validate_plane(raw: &str) -> Result<String, String> {
    match raw.trim() {
        "" => Err("Chọn mặt phẳng cho alias: LLM (chat) hoặc Decision (System One).".to_string()),
        plane if PLANES.contains(&plane) => Ok(plane.to_string()),
        other => Err(format!(
            "Mặt phẳng '{other}' không hợp lệ — chỉ có llm hoặc decision."
        )),
    }
}

fn cached_price_display(value: Option<i64>) -> String {
    match value {
        None => "— (bằng giá input)".to_string(),
        Some(0) => "0 (miễn phí)".to_string(),
        Some(price) => view::price_per_mtok(price),
    }
}

fn context_display(value: Option<i64>) -> String {
    match value {
        Some(value) => value.to_string(),
        None => "—".to_string(),
    }
}

/// One row of `model_alias_target`, joined with its provider so the target table
/// can print a name without a second query per row.
#[derive(Debug, Clone, FromRow)]
pub struct TargetRow {
    pub id: i64,
    pub model_alias_id: i64,
    pub provider_id: i64,
    pub provider_name: String,
    pub provider_display: String,
    pub provider_enabled: i64,
    pub upstream_model: String,
    pub priority: i64,
    pub price_in: i64,
    pub price_cached_in: Option<i64>,
    pub price_out: i64,
    pub context_window: Option<i64>,
    pub enabled: i64,
    pub archived_at: Option<i64>,
    pub last_error_code: Option<String>,
    pub last_error_at: Option<i64>,
}

impl TargetRow {
    pub fn enabled(&self) -> bool {
        self.enabled == 1
    }

    /// `true` when a request could actually land on this target: the target, its
    /// provider and the provider archive flag all have to agree (`docs/routing.md
    /// §3`).
    pub fn routable(&self) -> bool {
        self.enabled == 1 && self.archived_at.is_none() && self.provider_enabled == 1
    }

    pub fn price_in_display(&self) -> String {
        view::price_per_mtok(self.price_in)
    }

    pub fn price_cached_in_display(&self) -> String {
        cached_price_display(self.price_cached_in)
    }

    pub fn price_out_display(&self) -> String {
        view::price_per_mtok(self.price_out)
    }

    pub fn context_display(&self) -> String {
        context_display(self.context_window)
    }

    /// The value the edit form's `<input type="number">` carries: `NULL` must stay
    /// empty, `0` must stay `0` (they mean different things).
    pub fn cached_price_input(&self) -> String {
        self.price_cached_in
            .map(|v| v.to_string())
            .unwrap_or_default()
    }

    pub fn context_window_input(&self) -> String {
        self.context_window
            .map(|v| v.to_string())
            .unwrap_or_default()
    }

    /// Short, secret-free status line for the target card.
    pub fn status_text(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.archived_at.is_some() {
            parts.push("đã archive".to_string());
        } else if !self.enabled() {
            parts.push("tắt".to_string());
        } else if self.provider_enabled != 1 {
            parts.push("provider đang tắt".to_string());
        } else {
            parts.push("sẵn sàng".to_string());
        }
        if let Some(code) = &self.last_error_code {
            parts.push(format!("lỗi cuối: {code}"));
        }
        parts.join(" · ")
    }
}

/// One target as the template renders it: the row plus its position, so the ↑/↓
/// buttons can disable themselves at either end without the template doing index
/// arithmetic.
pub struct TargetView {
    pub row: TargetRow,
    pub first: bool,
    pub last: bool,
    pub status: String,
    /// `false` when this target points at a model that is no longer active
    /// (archived or disabled in the provider dialog). The row then keeps its
    /// current model as a selectable option and shows a warning — it still
    /// serves, and the operator is the one who decides to repoint it.
    pub model_active: bool,
}

impl TargetView {
    fn collect(rows: Vec<TargetRow>, active: &[ActiveModelOption]) -> Vec<Self> {
        let total = rows.len();
        rows.into_iter()
            .enumerate()
            .map(|(index, row)| Self {
                first: index == 0,
                last: index + 1 == total,
                status: row.status_text(),
                model_active: active
                    .iter()
                    .any(|m| m.is_pair(row.provider_id, &row.upstream_model)),
                row,
            })
            .collect()
    }
}

/// A provider option in the target `<select>`.
#[derive(Debug, Clone, FromRow)]
pub struct ProviderOption {
    pub id: i64,
    pub name: String,
    pub display_name: String,
    pub enabled: i64,
    /// Capability of this provider (`0005`), so the alias form can show which
    /// plane each option serves and the server can refuse a mismatch.
    pub supports_llm: i64,
    pub supports_decision: i64,
}

impl ProviderOption {
    pub fn capabilities(&self) -> crate::admin::providers::Capabilities {
        crate::admin::providers::Capabilities::from_row(self.supports_llm, self.supports_decision)
    }

    /// `llm`, `decision` or `llm+decision` — shown next to the option label.
    pub fn capability_slug(&self) -> &'static str {
        self.capabilities().slug()
    }

    /// Whether this provider can serve `plane`. The alias forms disable the
    /// options that cannot, so the dropdown cannot offer a combination the server
    /// would refuse (the server still refuses it — the UI is not the gate).
    pub fn supports_plane(&self, plane: &str) -> bool {
        self.capabilities().supports(plane)
    }
}

/// One `<option>` of the alias form's model dropdown: a model the admin
/// **activated** for its provider (`provider_model`, HYP-429/T1).
///
/// The dropdown is built from this list only, and the same list is the server's
/// gate (`model_gate_error`): a model that is not active here cannot be written
/// into a target, so the UI and the API agree instead of the UI merely being
/// nicer.
#[derive(Debug, Clone, FromRow)]
pub struct ActiveModelOption {
    pub provider_id: i64,
    pub upstream_model: String,
    pub display_name: String,
}

impl ActiveModelOption {
    fn is_pair(&self, provider_id: i64, upstream_model: &str) -> bool {
        self.provider_id == provider_id && self.upstream_model == upstream_model
    }
}

/// Every active model of every live provider, ordered so the dropdown is stable
/// across reloads.
///
async fn active_model_options(state: &AppState) -> Result<Vec<ActiveModelOption>, AdminError> {
    Ok(sqlx::query_as::<_, ActiveModelOption>(
        "SELECT provider_id, upstream_model, display_name FROM provider_model \
          WHERE archived_at IS NULL AND enabled = 1 \
          ORDER BY provider_id, display_name, upstream_model",
    )
    .fetch_all(&state.pool)
    .await?)
}

/// `true` when `(provider, model)` is an active model: live (not archived) and
/// enabled in `provider_model`.
async fn model_is_active(
    state: &AppState,
    provider_id: i64,
    upstream_model: &str,
) -> Result<bool, sqlx::Error> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM provider_model \
          WHERE provider_id = ?1 AND upstream_model = ?2 \
            AND archived_at IS NULL AND enabled = 1",
    )
    .bind(provider_id)
    .bind(upstream_model)
    .fetch_one(&state.pool)
    .await?;
    Ok(count > 0)
}

/// `true` when the admin ever declared a model list for this provider — any
/// `provider_model` row, live or archived.
///
/// This is the migration line, not a loophole: a provider created before
/// HYP-429 has no list at all, and the alias form/API must keep working for it
/// exactly as before (free text), otherwise every existing client and every
/// existing test breaks with no data migration. The moment the admin activates a
/// model in the provider dialog, the list becomes the only source — and archiving
/// the last model does **not** reopen free text: that provider declared its
/// models, and saying "none are active" is a decision, not a missing answer.
async fn provider_declares_models(state: &AppState, provider_id: i64) -> Result<bool, sqlx::Error> {
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM provider_model WHERE provider_id = ?1")
            .bind(provider_id)
            .fetch_one(&state.pool)
            .await?;
    Ok(count > 0)
}

/// The 400 message for "this model is not active on this provider".
///
/// Names both sides, like `plane_mismatch_message`: the operator either picked the
/// wrong provider or never activated the model, and a message without the model
/// name leaves them guessing which.
pub fn model_not_active_message(upstream_model: &str, provider: &ProviderOption) -> String {
    format!(
        "Model '{upstream_model}' chưa được active trong provider '{}' — bật nó ở dialog \
         Models của provider rồi chọn lại. Alias chỉ trỏ tới model đã active.",
        provider.name
    )
}

/// The server gate: `Some(message)` when `(provider, upstream_model)` may **not**
/// be written into a target.
///
/// Two exemptions, both deliberate:
///
/// * `unchanged` (T3 AC-3): a target that already stores exactly this pair keeps
///   serving after its model is deactivated, so editing its prices — or any other
///   field — must not be refused. Only a **new** pair has to be active. Nothing
///   here rewrites or deletes an existing target: an alias is a live snapshot, and
///   silently repointing it would change what clients pay.
/// * the provider declared no model list at all (see `provider_declares_models`).
async fn model_gate_error(
    state: &AppState,
    provider: &ProviderOption,
    upstream_model: &str,
    unchanged: bool,
) -> Result<Option<String>, sqlx::Error> {
    if unchanged || !provider_declares_models(state, provider.id).await? {
        return Ok(None);
    }
    if model_is_active(state, provider.id, upstream_model).await? {
        Ok(None)
    } else {
        Ok(Some(model_not_active_message(upstream_model, provider)))
    }
}

fn alias_select(where_clause: &str) -> String {
    format!(
        "SELECT a.id, a.alias, a.plane, a.provider_id, p.name AS provider_name, \
                p.enabled AS provider_enabled, a.upstream_model, \
                a.price_in_micro_per_mtok, a.price_cached_in_micro_per_mtok, \
                a.price_out_micro_per_mtok, a.context_window, a.enabled, \
                a.target_strategy, a.sticky_limit, \
                (SELECT COUNT(*) FROM model_alias_target t \
                  WHERE t.model_alias_id = a.id AND t.archived_at IS NULL) AS target_count, \
                a.updated_at \
           FROM model_alias a JOIN provider p ON p.id = a.provider_id \
          WHERE a.archived_at IS NULL AND {where_clause}"
    )
}

/// Targets of one alias in routing order. Archived rows are invisible here: they
/// exist only so `usage_log.model_alias_target_id` keeps a referent.
fn target_select(where_clause: &str) -> String {
    format!(
        "SELECT t.id, t.model_alias_id, t.provider_id, p.name AS provider_name, \
                p.display_name AS provider_display, p.enabled AS provider_enabled, \
                t.upstream_model, t.priority, \
                t.price_in_micro_per_mtok AS price_in, \
                t.price_cached_in_micro_per_mtok AS price_cached_in, \
                t.price_out_micro_per_mtok AS price_out, t.context_window, \
                t.enabled, t.archived_at, t.last_error_code, t.last_error_at \
           FROM model_alias_target t JOIN provider p ON p.id = t.provider_id \
          WHERE {where_clause} ORDER BY t.priority, t.id"
    )
}

async fn load_alias(state: &AppState, id: i64) -> Result<AliasRow, AdminError> {
    sqlx::query_as::<_, AliasRow>(&alias_select("a.id = ?1"))
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AdminError::NotFound("Alias không tồn tại hoặc đã bị archive.".to_string()))
}

async fn list_targets(state: &AppState, alias_id: i64) -> Result<Vec<TargetRow>, AdminError> {
    Ok(sqlx::query_as::<_, TargetRow>(&target_select(
        "t.model_alias_id = ?1 AND t.archived_at IS NULL",
    ))
    .bind(alias_id)
    .fetch_all(&state.pool)
    .await?)
}

/// One target of one alias — scoped by `model_alias_id` in the WHERE clause, so a
/// target id from another alias cannot be acted on through this alias's URL.
async fn load_target(
    state: &AppState,
    alias_id: i64,
    target_id: i64,
) -> Result<TargetRow, AdminError> {
    sqlx::query_as::<_, TargetRow>(&target_select(
        "t.model_alias_id = ?1 AND t.id = ?2 AND t.archived_at IS NULL",
    ))
    .bind(alias_id)
    .bind(target_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| {
        AdminError::NotFound("Target không tồn tại trong alias này hoặc đã bị archive.".to_string())
    })
}

/// Live (non-archived) targets, i.e. the rows B3 counts when it says "an alias
/// needs at least one".
async fn live_target_count(state: &AppState, alias_id: i64) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM model_alias_target \
          WHERE model_alias_id = ?1 AND archived_at IS NULL",
    )
    .bind(alias_id)
    .fetch_one(&state.pool)
    .await
}

/// The 400 message for "this alias plane does not match the provider".
///
/// Deliberately explicit about **both** sides: the operator has either picked the
/// wrong plane or the wrong provider, and a message that only says "không hợp lệ"
/// leaves them guessing which. Like the plane itself, the check is a comparison of
/// two stored values — never a branch on a provider name or slug.
pub fn plane_mismatch_message(alias_plane: &str, provider: &ProviderOption) -> String {
    let capabilities = provider.capabilities();
    format!(
        "Provider '{}' phục vụ {} — không dùng được cho alias mặt phẳng {}. \
         Chọn provider khác, hoặc bật mặt phẳng đó trong cấu hình provider.",
        provider.name,
        capabilities.label(),
        plane_display(alias_plane)
    )
}

/// `None` when the provider can serve `plane`, otherwise the 400 message.
///
/// The DB cannot express this (`model_alias.provider_id` may point anywhere), so
/// this is the only place a cross-plane target is refused before it is written.
pub fn plane_mismatch(alias_plane: &str, provider: &ProviderOption) -> Option<String> {
    if provider.capabilities().supports(alias_plane) {
        None
    } else {
        Some(plane_mismatch_message(alias_plane, provider))
    }
}

/// Load one provider option (live rows only) — used by the plane check.
async fn provider_option(
    state: &AppState,
    provider_id: i64,
) -> Result<Option<ProviderOption>, sqlx::Error> {
    sqlx::query_as::<_, ProviderOption>(
        "SELECT id, name, display_name, enabled, supports_llm, supports_decision \
           FROM provider WHERE id = ?1 AND archived_at IS NULL",
    )
    .bind(provider_id)
    .fetch_optional(&state.pool)
    .await
}

/// `ux_mat_triple`, asked before the insert so the operator gets a message
/// instead of a raw SQL unique violation (the index stays the backstop).
///
/// `exclude_id` is the row being edited: a target may keep its own pair.
async fn triple_taken(
    state: &AppState,
    alias_id: i64,
    provider_id: i64,
    upstream_model: &str,
    exclude_id: Option<i64>,
) -> Result<bool, sqlx::Error> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM model_alias_target \
          WHERE model_alias_id = ?1 AND provider_id = ?2 AND upstream_model = ?3 \
            AND archived_at IS NULL AND id IS NOT ?4",
    )
    .bind(alias_id)
    .bind(provider_id)
    .bind(upstream_model)
    .bind(exclude_id)
    .fetch_one(&state.pool)
    .await?;
    Ok(count > 0)
}

async fn provider_options(state: &AppState) -> Result<Vec<ProviderOption>, AdminError> {
    Ok(sqlx::query_as::<_, ProviderOption>(
        "SELECT id, name, display_name, enabled, supports_llm, supports_decision \
           FROM provider WHERE archived_at IS NULL ORDER BY name",
    )
    .fetch_all(&state.pool)
    .await?)
}

/// How often a write that lost a contention race is retried before the operator
/// gets an error. Each retry re-reads and re-writes inside one lock, so the window
/// is microseconds; three attempts is already generous.
const APPEND_ATTEMPTS: u32 = 3;

/// Append `target` to an alias, assigning the next free `priority`.
///
/// The value is computed by the INSERT itself, inside a transaction that already
/// holds the database write lock, so two concurrent submits cannot read the same
/// `MAX(priority)` and write the same number — the bug the first review found on
/// `4c9f989`.
///
/// Both halves matter and neither is enough alone:
///
/// * **`BEGIN IMMEDIATE`, not `BEGIN`.** A deferred transaction (what
///   `pool.begin()` issues) takes the write lock at the first *write*, i.e. after
///   the read; `IMMEDIATE` takes it first, so the two statements are serialised
///   against every other writer. The read and the insert are also one statement,
///   so there is no gap for a competing writer to slot into even in principle.
/// * **Retry on `SQLITE_BUSY`.** A transaction that starts while another writer
///   holds the lock gets `SQLITE_BUSY` / `SQLITE_BUSY_SNAPSHOT` rather than a
///   silent super-fresh read, so it must be rolled back and re-run. Retries are
///   bounded by [`APPEND_ATTEMPTS`] and only for lock contention — a duplicate
///   `(provider, model)` pair is *not* retried, it is reported.
///
/// New targets go last, so adding one never changes what the alias currently
/// serves — that is the whole point of an ordered fallback list.
async fn append_target(
    state: &AppState,
    alias_id: i64,
    target: &TargetInput,
    now: i64,
) -> Result<sqlx::sqlite::SqliteQueryResult, sqlx::Error> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        // `db::begin_immediate` owns the retry while the lock is held elsewhere
        // and closes the connection if the transaction cannot be closed.
        let mut conn = match crate::db::begin_immediate(&state.pool).await {
            Ok(conn) => conn,
            Err(err) => return Err(err),
        };

        let inserted = sqlx::query(
            "INSERT INTO model_alias_target \
                (model_alias_id, provider_id, upstream_model, priority, \
                 price_in_micro_per_mtok, price_cached_in_micro_per_mtok, \
                 price_out_micro_per_mtok, context_window, enabled, created_at, updated_at) \
             SELECT ?1, ?2, ?3, \
                    COALESCE(MAX(priority), -?9) + ?9, \
                    ?4, ?5, ?6, ?7, 1, ?8, ?8 \
               FROM model_alias_target WHERE model_alias_id = ?1",
        )
        .bind(alias_id)
        .bind(target.provider_id)
        .bind(&target.upstream_model)
        .bind(target.price_in)
        .bind(target.price_cached_in)
        .bind(target.price_out)
        .bind(target.context_window)
        .bind(now)
        .bind(PRIORITY_STEP)
        .execute(&mut *conn)
        .await;

        let result = match inserted {
            Ok(result) => result,
            Err(err) => {
                conn.rollback().await;
                if crate::db::is_busy(&err) && attempt < APPEND_ATTEMPTS {
                    tracing::debug!(alias_id, attempt, "append target lost a contention race");
                    continue;
                }
                return Err(err);
            }
        };

        match crate::db::commit(conn).await {
            Ok(_) => return Ok(result),
            Err(err) => return Err(err),
        }
    }
}

// ---------------------------------------------------------------------------
// Validation (pure, unit-tested)
// ---------------------------------------------------------------------------

/// One validated target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetInput {
    pub provider_id: i64,
    pub upstream_model: String,
    pub price_in: i64,
    pub price_cached_in: Option<i64>,
    pub price_out: i64,
    pub context_window: Option<i64>,
}

/// A validated alias form: the client-visible name, the strategy pair, and the
/// first target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasInput {
    pub alias: String,
    /// `llm` or `decision` (`0005`). Validated against the target provider's
    /// capability by the handler, which is the only layer that can read it.
    pub plane: String,
    pub target_strategy: String,
    pub sticky_limit: i64,
    pub target: TargetInput,
}

/// Validate the `alias` string. It is echoed by `/v1/models` and compared
/// literally against `body.model`, so it must be a safe, non-empty token.
pub fn validate_alias(raw: &str) -> Result<String, String> {
    let alias = raw.trim();
    if alias.is_empty() {
        return Err("Alias không được để trống.".to_string());
    }
    if alias.len() > 120 {
        return Err("Alias tối đa 120 ký tự.".to_string());
    }
    if alias.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Alias không được chứa khoảng trắng hay ký tự điều khiển.".to_string());
    }
    Ok(alias.to_string())
}

/// Validate `upstream_model` — sent verbatim upstream, so no whitespace.
pub fn validate_upstream_model(raw: &str) -> Result<String, String> {
    let model = raw.trim();
    if model.is_empty() {
        return Err("Model upstream không được để trống.".to_string());
    }
    if model.len() > 200 {
        return Err("Model upstream tối đa 200 ký tự.".to_string());
    }
    if model.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(
            "Model upstream không được chứa khoảng trắng hay ký tự điều khiển.".to_string(),
        );
    }
    Ok(model.to_string())
}

/// Parse one non-negative integer field, empty → `Ok(None)`.
pub fn parse_optional_i64(raw: &str, field: &str) -> Result<Option<i64>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.starts_with('+') || trimmed.contains('.') || trimmed.contains(',') {
        return Err(format!("{field} phải là số nguyên không âm."));
    }
    trimmed
        .parse::<i64>()
        .map_err(|_| {
            format!("{field} phải là số nguyên (đơn vị micro-USD cho giá, token cho context).")
        })
        .and_then(|value| {
            if value < 0 {
                Err(format!("{field} không được âm."))
            } else {
                Ok(Some(value))
            }
        })
}

/// Validate a price: required, in `0..=MAX_PRICE_MICRO_PER_MTOK`.
pub fn parse_price(raw: &str, field: &str) -> Result<i64, String> {
    match parse_optional_i64(raw, field)? {
        None => Err(format!(
            "{field} không được để trống (dùng 0 nếu miễn phí)."
        )),
        Some(value) if value > MAX_PRICE_MICRO_PER_MTOK => Err(format!(
            "{field} vượt mức tối đa {} micro-USD / 1M token (1.000 USD).",
            MAX_PRICE_MICRO_PER_MTOK
        )),
        Some(value) => Ok(value),
    }
}

/// Validate one target's six fields. Shared by every path that writes a target —
/// create, add, edit — so a rule can never hold on one route and not another.
pub fn validate_target_fields(
    provider_id_raw: &str,
    upstream_model_raw: &str,
    price_in_raw: &str,
    price_cached_in_raw: &str,
    price_out_raw: &str,
    context_window_raw: &str,
) -> Result<TargetInput, String> {
    let upstream_model = validate_upstream_model(upstream_model_raw)?;

    let provider_id = parse_optional_i64(provider_id_raw, "Provider")?
        .ok_or_else(|| "Chọn một provider đang hoạt động.".to_string())?;
    if provider_id <= 0 {
        return Err("Chọn một provider đang hoạt động.".to_string());
    }

    let price_in = parse_price(price_in_raw, "Giá input (uncached)")?;
    let price_out = parse_price(price_out_raw, "Giá output")?;
    // Empty = NULL = "no cached discount" (billed at price_in). 0 is a distinct,
    // intentional "cached tokens are free".
    let price_cached_in = match parse_optional_i64(price_cached_in_raw, "Giá input cached")? {
        Some(value) if value > MAX_PRICE_MICRO_PER_MTOK => {
            return Err(format!(
                "Giá input cached vượt mức tối đa {MAX_PRICE_MICRO_PER_MTOK} micro-USD / 1M token."
            ))
        }
        other => other,
    };

    let context_window = match parse_optional_i64(context_window_raw, "Context window")? {
        Some(0) => None,
        Some(value) if value > MAX_CONTEXT_WINDOW => {
            return Err(format!("Context window tối đa {MAX_CONTEXT_WINDOW} token."))
        }
        other => other,
    };

    Ok(TargetInput {
        provider_id,
        upstream_model,
        price_in,
        price_cached_in,
        price_out,
        context_window,
    })
}

fn validate_alias_target(raw: &AliasForm) -> Result<TargetInput, String> {
    validate_target_fields(
        &raw.provider_id,
        &raw.upstream_model,
        &raw.price_in,
        &raw.price_cached_in,
        &raw.price_out,
        &raw.context_window,
    )
}

fn validate_target_form(raw: &TargetForm) -> Result<TargetInput, String> {
    validate_target_fields(
        &raw.provider_id,
        &raw.upstream_model,
        &raw.price_in,
        &raw.price_cached_in,
        &raw.price_out,
        &raw.context_window,
    )
}

/// `fallback` (default) or `round_robin`, and nothing else.
///
/// The column carries the same `CHECK`; validating here is what turns a bad radio
/// value into a 400 with a message instead of a raw SQL constraint error.
pub fn validate_target_strategy(raw: &str) -> Result<String, String> {
    match raw.trim() {
        "" | "fallback" => Ok("fallback".to_string()),
        "round_robin" => Ok("round_robin".to_string()),
        other => Err(format!(
            "Strategy chọn target không hợp lệ ('{other}') — chỉ có fallback hoặc round_robin."
        )),
    }
}

/// `model_alias.sticky_limit`: 1..=100, default 1 (`docs/routing.md §3`).
///
/// Empty is the default, not an error: the alias form may be submitted before the
/// operator touches the field, and the DDL default is 1.
pub fn validate_sticky_limit(raw: &str) -> Result<i64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(DEFAULT_STICKY_LIMIT);
    }
    let value: i64 = trimmed
        .parse()
        .map_err(|_| "Sticky limit phải là số nguyên từ 1 đến 100.".to_string())?;
    if !(1..=100).contains(&value) {
        return Err(format!(
            "Sticky limit phải trong khoảng 1..100 (đang là {value})."
        ));
    }
    Ok(value)
}

/// Validate the whole create form: alias + strategy + first target.
pub fn validate_alias_form(raw: &AliasForm) -> Result<AliasInput, String> {
    let alias = validate_alias(&raw.alias)?;
    let plane = validate_plane(&raw.plane)?;
    let target_strategy = validate_target_strategy(&raw.target_strategy)?;
    let sticky_limit = validate_sticky_limit(&raw.sticky_limit)?;
    let target = validate_alias_target(raw).map_err(|message| {
        if raw.provider_id.trim().is_empty() {
            "Alias phải có ít nhất một target: chọn provider, model upstream và giá.".to_string()
        } else {
            message
        }
    })?;
    Ok(AliasInput {
        alias,
        plane,
        target_strategy,
        sticky_limit,
        target,
    })
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "models/list.html")]
struct ListTemplate {
    base: Base,
    aliases: Vec<AliasRow>,
    flash_level: String,
    flash_text: String,
    /// `models/table.html` is `{% include %}`d here, so the page carries the
    /// fragment's out-of-band switch too — `false`, the page is not an answer.
    oob: bool,
}

/// The `/models` table fragment: the swap target of every action taken on an
/// alias row. Rendered by the list page (as an `{% include %}`) and on its own
/// as the answer to `POST /models/{id}/toggle` and `POST /models/{id}/archive`.
#[derive(Template)]
#[template(path = "models/table.html")]
struct TableTemplate {
    base: Base,
    aliases: Vec<AliasRow>,
    flash_level: String,
    flash_text: String,
    /// `true` when this render is the *second* fragment of an answer (the
    /// successful create in `#alias-dialog`): htmx then swaps it into
    /// `#models-region` as an out-of-band swap while the dialog is what the
    /// request targeted.
    oob: bool,
}

/// The create form as a dialog fragment (HYP-447). Same field names as
/// [`FormTemplate`] on purpose: one POST, one validator, two presentations.
#[derive(Template)]
#[template(path = "models/dialog.html")]
struct DialogTemplate {
    base: Base,
    alias: String,
    plane: String,
    providers: Vec<ProviderOption>,
    active_models: Vec<ActiveModelOption>,
    provider_id: i64,
    upstream_model: String,
    seed_model_active: bool,
    price_in: String,
    price_cached_in: String,
    price_out: String,
    context_window: String,
    error: String,
    provider_missing: bool,
    /// Open the dialog after the swap: the first open, and a rejected
    /// submission (the operator must see the reason, with what they typed).
    /// A successful create answers `false`, so the dialog closes itself.
    reopen: bool,
}

impl TableTemplate {
    async fn load(state: &AppState, session: &AdminSession) -> Result<Self, AdminError> {
        let base = Base::load(
            state,
            session,
            Nav::Models,
            view::flash_from(&std::collections::HashMap::new()),
        )
        .await;
        let aliases = sqlx::query_as::<_, AliasRow>(&alias_select("1 = 1 ORDER BY a.alias"))
            .fetch_all(&state.pool)
            .await?;
        Ok(Self {
            base,
            aliases,
            flash_level: String::new(),
            flash_text: String::new(),
            oob: false,
        })
    }

    fn answer(self, level: &str, text: &str) -> Result<Response, AdminError> {
        Ok(htmx_fragment(self.with_flash(level, text)))
    }

    fn with_flash(mut self, level: &str, text: &str) -> Self {
        self.flash_level = level.to_string();
        self.flash_text = text.to_string();
        self
    }
}

/// An htmx answer is a fragment, never a redirect: htmx swaps it over
/// `#models-region`.
fn htmx_fragment(template: TableTemplate) -> Response {
    let body = template.render().unwrap_or_default();
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "text/html; charset=utf-8")
        .body(body.into())
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Built here instead of through `admin::redirect` so this module follows the
/// same standalone-form contract as `keys.rs`.
fn form_redirect(location: &str) -> Response {
    Response::builder()
        .status(StatusCode::SEE_OTHER)
        .header("Location", location)
        .body(axum::body::Body::empty())
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Fields the alias card (settings only) carries. Deliberately separate from
/// [`AliasForm`]: the settings POST must not silently accept a price edit that it
/// does not apply.
#[derive(Debug, Default, Deserialize)]
pub struct AliasSettingsForm {
    #[serde(rename = "_csrf", default)]
    pub csrf: String,
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub target_strategy: String,
    #[serde(default)]
    pub sticky_limit: String,
}

#[derive(Template)]
#[template(path = "models/form.html")]
struct FormTemplate {
    base: Base,
    is_new: bool,
    alias_id: i64,
    alias: String,
    /// Current/desired plane (`0005`). Editable only while creating: changing the
    /// plane of an alias with live targets would silently repoint live traffic.
    plane: String,
    target_strategy: String,
    sticky_limit: String,
    providers: Vec<ProviderOption>,
    /// Models the admin activated, one `<option>` group per provider: the only
    /// values the model dropdown offers (T3).
    active_models: Vec<ActiveModelOption>,
    /// Values for the "first target" (create) / "add target" (edit) form.
    provider_id: i64,
    upstream_model: String,
    /// Whether `upstream_model` above is still an active model of `provider_id`.
    /// A rejected submission keeps the typed value as a warning option instead of
    /// silently swapping it for the first active model.
    seed_model_active: bool,
    price_in: String,
    price_cached_in: String,
    price_out: String,
    context_window: String,
    targets: Vec<TargetView>,
    error: String,
    provider_missing: bool,
}

impl FormTemplate {
    /// The alias's plane in words (read-only on the edit page).
    pub fn plane_display(&self) -> &'static str {
        plane_display(&self.plane)
    }

    /// Read-only `≈ USD` echo under the create form's price inputs (spec §6.6):
    /// the operator types micro-USD and sees the dollars without doing the 1000×
    /// in their head. Blank/invalid input renders `—`; a blank cached price means
    /// "billed at the uncached price".
    pub fn price_in_usd(&self) -> String {
        price_echo(&self.price_in)
    }

    pub fn price_out_usd(&self) -> String {
        price_echo(&self.price_out)
    }

    pub fn price_cached_usd(&self) -> String {
        cached_price_echo(&self.price_cached_in)
    }
}

/// What the target form(s) should show when a page is rendered.
///
/// Kept as strings so a rejected submission is echoed back verbatim — a typo in
/// one price must not wipe the other four fields.
struct TargetSeed {
    provider_id: i64,
    upstream_model: String,
    price_in: String,
    price_cached_in: String,
    price_out: String,
    context_window: String,
}

impl TargetSeed {
    fn empty(providers: &[ProviderOption]) -> Self {
        Self {
            provider_id: providers.first().map(|p| p.id).unwrap_or(0),
            upstream_model: String::new(),
            price_in: "0".to_string(),
            price_cached_in: String::new(),
            price_out: "0".to_string(),
            context_window: String::new(),
        }
    }

    /// Seed the create form with a provider that can actually serve `plane`
    /// (`HYP-414 D1`). Picking `providers.first()` preselects a chat-only
    /// provider for a decision alias, and the browser then has to submit a 400
    /// before the select offers anything usable. No provider serving the plane
    /// keeps the first option — the server still refuses the mismatch.
    fn empty_for_plane(providers: &[ProviderOption], plane: &str) -> Self {
        let mut seed = Self::empty(providers);
        if let Some(capable) = providers.iter().find(|p| p.supports_plane(plane)) {
            seed.provider_id = capable.id;
        }
        seed
    }

    fn from_alias_form(form: &AliasForm) -> Self {
        Self {
            provider_id: form.provider_id.trim().parse::<i64>().unwrap_or(0),
            upstream_model: form.upstream_model.clone(),
            price_in: form.price_in.clone(),
            price_cached_in: form.price_cached_in.clone(),
            price_out: form.price_out.clone(),
            context_window: form.context_window.clone(),
        }
    }

    fn from_target_form(form: &TargetForm) -> Self {
        Self {
            provider_id: form.provider_id.trim().parse::<i64>().unwrap_or(0),
            upstream_model: form.upstream_model.clone(),
            price_in: form.price_in.clone(),
            price_cached_in: form.price_cached_in.clone(),
            price_out: form.price_out.clone(),
            context_window: form.context_window.clone(),
        }
    }
}

/// `200000` → `0.200000 USD`; anything unparsable → `—` so a half-typed number
/// never looks like a price.
fn price_echo(raw: &str) -> String {
    match raw.trim().parse::<i64>() {
        Ok(value) if value >= 0 => format!("{} USD", view::micro_usd(value)),
        _ => "—".to_string(),
    }
}

/// Cached-price echo: blank means the cached tokens are billed at the uncached
/// price, `0` means they are free, anything else is a normal micro-USD echo.
fn cached_price_echo(raw: &str) -> String {
    match raw.trim() {
        "" => "theo giá input".to_string(),
        raw => match raw.parse::<i64>() {
            Ok(0) => "0 (miễn phí)".to_string(),
            _ => price_echo(raw),
        },
    }
}

// ---------------------------------------------------------------------------
// Forms
// ---------------------------------------------------------------------------

/// `POST /models` — create an alias together with its first target. The field
/// names are the ones the single-target form always used, so nothing an operator
/// already knows changes meaning.
#[derive(Debug, Default, Deserialize)]
pub struct AliasForm {
    #[serde(rename = "_csrf", default)]
    pub csrf: String,
    #[serde(default)]
    pub alias: String,
    /// `llm` | `decision` (`0005`). Required on create; on edit it is fixed and
    /// the form does not post it.
    #[serde(default)]
    pub plane: String,
    #[serde(default)]
    pub target_strategy: String,
    #[serde(default)]
    pub sticky_limit: String,
    #[serde(default)]
    pub provider_id: String,
    #[serde(default)]
    pub upstream_model: String,
    #[serde(default)]
    pub price_in: String,
    #[serde(default)]
    pub price_cached_in: String,
    #[serde(default)]
    pub price_out: String,
    #[serde(default)]
    pub context_window: String,
}

/// One target row's fields (`POST /models/{id}/targets` and
/// `POST /models/{id}/targets/{target_id}`).
#[derive(Debug, Default, Deserialize)]
pub struct TargetForm {
    #[serde(rename = "_csrf", default)]
    pub csrf: String,
    #[serde(default)]
    pub provider_id: String,
    #[serde(default)]
    pub upstream_model: String,
    #[serde(default)]
    pub price_in: String,
    #[serde(default)]
    pub price_cached_in: String,
    #[serde(default)]
    pub price_out: String,
    #[serde(default)]
    pub context_window: String,
}

#[derive(Debug, Deserialize)]
struct IdForm {
    #[serde(rename = "_csrf", default)]
    csrf: String,
}

/// The ↑/↓ buttons submit the row's own form with `formaction` pointing here, so
/// the whole row body arrives — `delta` is the only field that matters.
#[derive(Debug, Deserialize)]
struct MoveForm {
    #[serde(rename = "_csrf", default)]
    csrf: String,
    #[serde(default)]
    delta: String,
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn list(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AdminError> {
    let aliases = sqlx::query_as::<_, AliasRow>(&alias_select("1 = 1 ORDER BY a.alias"))
        .fetch_all(&state.pool)
        .await?;
    let base = Base::load(&state, &session, Nav::Models, view::flash_from(&query)).await;
    Ok(Html(
        ListTemplate {
            base,
            aliases,
            flash_level: String::new(),
            flash_text: String::new(),
            oob: false,
        }
        .render()?,
    )
    .into_response())
}

/// The plane the create form opens on (`GET /models/new[?plane=…]`).
///
/// An explicit `?plane=` is honoured so a link (the provider card, the decision
/// docs) can open the form already on the right surface; an unknown value is a
/// 400 rather than a silent default, for the same reason `validate_plane`
/// refuses an empty plane on submit: a guessed plane is how an alias ends up on
/// the wrong endpoint (`HYP-414 D1`).
fn plane_from_query(query: &HashMap<String, String>) -> Result<String, AdminError> {
    match query.get("plane").map(|raw| raw.trim()) {
        None | Some("") => Ok(PLANES[0].to_string()),
        Some(plane) if PLANES.contains(&plane) => Ok(plane.to_string()),
        Some(other) => Err(AdminError::BadRequest(format!(
            "Mặt phẳng '{other}' không hợp lệ — chỉ có llm hoặc decision."
        ))),
    }
}

async fn new_form(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AdminError> {
    let plane = plane_from_query(&query)?;
    let base = Base::load(&state, &session, Nav::Models, view::Flash::NONE).await;
    let providers = provider_options(&state).await?;
    let active_models = active_model_options(&state).await?;
    let seed = TargetSeed::empty_for_plane(&providers, &plane);
    Ok(Html(
        build_form(
            base,
            None,
            String::new(),
            plane,
            "fallback".to_string(),
            DEFAULT_STICKY_LIMIT.to_string(),
            providers,
            active_models,
            Vec::new(),
            seed,
            String::new(),
        )
        .render()?,
    )
    .into_response())
}

/// `GET /models/new/dialog` — the create form as the list page's dialog.
///
/// `?plane=` is honoured for the same reason the page honours it (`HYP-414 D1`):
/// an unknown value is a `400`, never a silent default.
async fn new_dialog(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AdminError> {
    let plane = plane_from_query(&query)?;
    let template = dialog_fragment(&state, &session, plane, None, String::new(), true).await?;
    Ok(Html(template.render()?).into_response())
}

/// Build the dialog fragment. `form = None` is a fresh open (seeded with a
/// provider that can serve `plane`); `Some` echoes a rejected submission back, so
/// a typo in one field never wipes the others.
async fn dialog_fragment(
    state: &AppState,
    session: &AdminSession,
    plane: String,
    form: Option<AliasForm>,
    error: String,
    reopen: bool,
) -> Result<DialogTemplate, AdminError> {
    let base = Base::load(state, session, Nav::Models, view::Flash::NONE).await;
    let providers = provider_options(state).await?;
    let active_models = active_model_options(state).await?;
    let seed = match &form {
        Some(form) => TargetSeed::from_alias_form(form),
        None => TargetSeed::empty_for_plane(&providers, &plane),
    };
    let seed_model_active = active_models
        .iter()
        .any(|m| m.is_pair(seed.provider_id, &seed.upstream_model));
    Ok(DialogTemplate {
        base,
        alias: form.as_ref().map(|f| f.alias.clone()).unwrap_or_default(),
        plane,
        provider_missing: providers.is_empty(),
        providers,
        active_models,
        provider_id: seed.provider_id,
        upstream_model: seed.upstream_model,
        seed_model_active,
        price_in: seed.price_in,
        price_cached_in: seed.price_cached_in,
        price_out: seed.price_out,
        context_window: seed.context_window,
        error,
        reopen,
    })
}

async fn edit_form(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
) -> Result<Response, AdminError> {
    let row = load_alias(&state, id).await?;
    let base = Base::load(&state, &session, Nav::Models, view::Flash::NONE).await;
    let providers = provider_options(&state).await?;
    let seed = TargetSeed::empty(&providers);
    Ok(Html(
        render_edit(&state, base, &row, providers, seed, String::new())
            .await?
            .render()?,
    )
    .into_response())
}

/// Build the alias form. `row = None` means "create": the page then shows the
/// first target's fields instead of a target table.
#[allow(clippy::too_many_arguments)]
fn build_form(
    base: Base,
    row: Option<&AliasRow>,
    alias: String,
    plane: String,
    target_strategy: String,
    sticky_limit: String,
    providers: Vec<ProviderOption>,
    active_models: Vec<ActiveModelOption>,
    targets: Vec<TargetRow>,
    seed: TargetSeed,
    error: String,
) -> FormTemplate {
    let provider_missing = providers.is_empty();
    let seed_model_active = active_models
        .iter()
        .any(|m| m.is_pair(seed.provider_id, &seed.upstream_model));
    let targets = TargetView::collect(targets, &active_models);
    FormTemplate {
        base,
        is_new: row.is_none(),
        alias_id: row.map(|r| r.id).unwrap_or(0),
        alias,
        plane,
        target_strategy,
        sticky_limit,
        providers,
        active_models,
        provider_id: seed.provider_id,
        upstream_model: seed.upstream_model,
        seed_model_active,
        price_in: seed.price_in,
        price_cached_in: seed.price_cached_in,
        price_out: seed.price_out,
        context_window: seed.context_window,
        targets,
        error,
        provider_missing,
    }
}

async fn render_edit(
    state: &AppState,
    base: Base,
    row: &AliasRow,
    providers: Vec<ProviderOption>,
    seed: TargetSeed,
    error: String,
) -> Result<FormTemplate, AdminError> {
    let targets = list_targets(state, row.id).await?;
    let active_models = active_model_options(state).await?;
    Ok(build_form(
        base,
        Some(row),
        row.alias.clone(),
        row.plane.clone(),
        row.target_strategy.clone(),
        row.sticky_limit.to_string(),
        providers,
        active_models,
        targets,
        seed,
        error,
    ))
}

async fn create(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<AliasForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    // One handler, two answers. An htmx request comes from `#alias-dialog`: it
    // gets fragments (the dialog closed, the list swapped out-of-band) instead of
    // a redirect that would throw the operator back to a full page load (HYP-447).
    let from_dialog = headers.contains_key("hx-request");

    let input = match validate_alias_form(&form) {
        Ok(input) => input,
        Err(message) => return new_page_error(&state, &session, form, message, from_dialog).await,
    };

    // A live provider is required; the FK alone would accept an archived one.
    let Some(provider) = provider_option(&state, input.target.provider_id).await? else {
        return new_page_error(
            &state,
            &session,
            form,
            "Provider đã chọn không tồn tại hoặc đã bị archive.".to_string(),
            from_dialog,
        )
        .await;
    };

    // HYP-412 AC-4: an alias only makes sense on a plane its provider serves.
    // Refused with a 400 that names both sides, never silently accepted and never
    // silently repointed to another provider.
    if let Some(message) = plane_mismatch(&input.plane, &provider) {
        return new_page_error(&state, &session, form, message, from_dialog).await;
    }

    // T3: a new target may only point at a model the admin activated for that
    // provider. UI and API share this list, so a hand-written POST cannot get
    // past what the dropdown offers.
    if let Some(message) =
        model_gate_error(&state, &provider, &input.target.upstream_model, false).await?
    {
        return new_page_error(&state, &session, form, message, from_dialog).await;
    }

    let now = now_ms();
    let mut tx = state.pool.begin().await?;

    // The alias row must carry the (NOT NULL) mirror columns before the target
    // exists; `model_alias_mirror_ins` then rewrites them from the target, so the
    // two writes can never disagree.
    let inserted = sqlx::query(
        "INSERT INTO model_alias \
            (alias, plane, provider_id, upstream_model, price_in_micro_per_mtok, \
             price_cached_in_micro_per_mtok, price_out_micro_per_mtok, context_window, \
             target_strategy, sticky_limit, enabled, created_at, updated_at) \
         VALUES (?1, ?11, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10, ?10)",
    )
    .bind(&input.alias)
    .bind(input.target.provider_id)
    .bind(&input.target.upstream_model)
    .bind(input.target.price_in)
    .bind(input.target.price_cached_in)
    .bind(input.target.price_out)
    .bind(input.target.context_window)
    .bind(&input.target_strategy)
    .bind(input.sticky_limit)
    .bind(now)
    .bind(&input.plane)
    .execute(&mut *tx)
    .await;

    let alias_id = match inserted {
        Ok(done) => done.last_insert_rowid(),
        Err(err) if is_unique_violation(&err) => {
            drop(tx);
            return new_page_error(
                &state,
                &session,
                form,
                "Alias này đã tồn tại ở một hàng đang hoạt động **cùng mặt phẳng** — \
                 cùng tên khác mặt phẳng thì hợp lệ."
                    .to_string(),
                from_dialog,
            )
            .await;
        }
        Err(err) => return Err(err.into()),
    };

    sqlx::query(
        "INSERT INTO model_alias_target \
            (model_alias_id, provider_id, upstream_model, priority, \
             price_in_micro_per_mtok, price_cached_in_micro_per_mtok, \
             price_out_micro_per_mtok, context_window, enabled, created_at, updated_at) \
         VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?7, 1, ?8, ?8)",
    )
    .bind(alias_id)
    .bind(input.target.provider_id)
    .bind(&input.target.upstream_model)
    .bind(input.target.price_in)
    .bind(input.target.price_cached_in)
    .bind(input.target.price_out)
    .bind(input.target.context_window)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    tracing::info!(
        alias = %input.alias,
        upstream_model = %input.target.upstream_model,
        strategy = %input.target_strategy,
        "alias created with its first target"
    );
    if from_dialog {
        return created_in_dialog(&state, &session).await;
    }
    Ok(form_redirect("/models?ok=alias_created"))
}

/// The answer to a create submitted from `#alias-dialog`: the dialog replaces
/// itself **closed** and the re-read list arrives as an out-of-band swap of
/// `#models-region`, so one request gives the operator the new row, a closed
/// dialog and the flash — no page load, no second request (HYP-447).
async fn created_in_dialog(
    state: &AppState,
    session: &AdminSession,
) -> Result<Response, AdminError> {
    let mut table = TableTemplate::load(state, session).await?.with_flash(
        "success",
        view::flash_ok("alias_created").unwrap_or_default(),
    );
    table.oob = true;
    let mut body = dialog_fragment(
        state,
        session,
        PLANES[0].to_string(),
        None,
        String::new(),
        false,
    )
    .await?
    .render()?;
    body.push_str(&table.render()?);
    Ok(Html(body).into_response())
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .map(|db| db.message().to_ascii_lowercase().contains("unique"))
        .unwrap_or(false)
}

/// `POST /models/{id}` — the alias card: name, `target_strategy`, `sticky_limit`.
///
/// The body may additionally carry one target's fields: that is the combined
/// "alias + first target" submission the page used before targets existed, and it
/// still applies to the alias's first live target, atomically with the settings.
async fn update(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<AliasForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let existing = load_alias(&state, id).await?;
    let seed = TargetSeed::from_alias_form(&form);

    let alias = match validate_alias(&form.alias) {
        Ok(alias) => alias,
        Err(message) => return edit_page_error(&state, &session, id, seed, message).await,
    };
    let target_strategy = match validate_target_strategy(&form.target_strategy) {
        Ok(strategy) => strategy,
        Err(message) => return edit_page_error(&state, &session, id, seed, message).await,
    };
    let sticky_limit = match validate_sticky_limit(&form.sticky_limit) {
        Ok(limit) => limit,
        Err(message) => return edit_page_error(&state, &session, id, seed, message).await,
    };

    let targets = list_targets(&state, id).await?;
    if targets.is_empty() {
        return edit_page_error(
            &state,
            &session,
            id,
            seed,
            "Alias chưa có target nào còn sống — thêm ít nhất một target trước khi lưu."
                .to_string(),
        )
        .await;
    }

    // A target block is present only when a provider was chosen; a lone price must
    // not be silently dropped.
    let primary = if form.provider_id.trim().is_empty() {
        if has_target_fields(&form) {
            return edit_page_error(
                &state,
                &session,
                id,
                seed,
                "Chọn provider cho target chính (hoặc bỏ trống toàn bộ nhóm provider/model/giá)."
                    .to_string(),
            )
            .await;
        }
        None
    } else {
        match validate_alias_target(&form) {
            Ok(target) => {
                let Some(provider) = provider_option(&state, target.provider_id).await? else {
                    return edit_page_error(
                        &state,
                        &session,
                        id,
                        seed,
                        "Provider đã chọn không tồn tại hoặc đã bị archive.".to_string(),
                    )
                    .await;
                };
                // The alias's plane is fixed on the edit page, so a target that
                // does not serve it must be refused here (AC-4, both directions).
                if let Some(message) = plane_mismatch(&existing.plane, &provider) {
                    return edit_page_error(&state, &session, id, seed, message).await;
                }
                // The primary target may keep the model it already stores — that
                // is how an alias whose model was deactivated stays editable and
                // keeps serving (T3 AC-3) — but may not move to an inactive one.
                let unchanged = targets[0].provider_id == target.provider_id
                    && targets[0].upstream_model == target.upstream_model;
                if let Some(message) =
                    model_gate_error(&state, &provider, &target.upstream_model, unchanged).await?
                {
                    return edit_page_error(&state, &session, id, seed, message).await;
                }
                Some(target)
            }
            Err(message) => return edit_page_error(&state, &session, id, seed, message).await,
        }
    };

    let now = now_ms();
    let mut tx = state.pool.begin().await?;

    let updated = sqlx::query(
        "UPDATE model_alias SET alias = ?2, target_strategy = ?3, sticky_limit = ?4, \
                updated_at = ?5 \
          WHERE id = ?1 AND archived_at IS NULL",
    )
    .bind(existing.id)
    .bind(&alias)
    .bind(&target_strategy)
    .bind(sticky_limit)
    .bind(now)
    .execute(&mut *tx)
    .await;

    match updated {
        Ok(done) if done.rows_affected() == 0 => {
            drop(tx);
            return Ok(form_redirect("/models?err=alias_not_found"));
        }
        Ok(_) => {}
        Err(err) if is_unique_violation(&err) => {
            drop(tx);
            return edit_page_error(
                &state,
                &session,
                id,
                seed,
                "Alias này đã tồn tại ở một hàng đang hoạt động **cùng mặt phẳng** — \
                 cùng tên khác mặt phẳng thì hợp lệ."
                    .to_string(),
            )
            .await;
        }
        Err(err) => return Err(err.into()),
    }

    if let Some(target) = &primary {
        // The first live target is what the mirror copies (B3), so "the alias now
        // points at provider X / model Y / these prices" is exactly this update.
        let primary_id = targets[0].id;
        if triple_taken(
            &state,
            id,
            target.provider_id,
            &target.upstream_model,
            Some(primary_id),
        )
        .await?
        {
            drop(tx);
            return edit_page_error(
                &state,
                &session,
                id,
                seed,
                "Alias đã có target trùng (provider, model) này — mỗi cặp chỉ được xuất hiện một lần."
                    .to_string(),
            )
            .await;
        }
        sqlx::query(
            "UPDATE model_alias_target SET provider_id = ?2, upstream_model = ?3, \
                    price_in_micro_per_mtok = ?4, price_cached_in_micro_per_mtok = ?5, \
                    price_out_micro_per_mtok = ?6, context_window = ?7, updated_at = ?8 \
              WHERE id = ?1",
        )
        .bind(primary_id)
        .bind(target.provider_id)
        .bind(&target.upstream_model)
        .bind(target.price_in)
        .bind(target.price_cached_in)
        .bind(target.price_out)
        .bind(target.context_window)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;

    tracing::info!(
        alias_id = existing.id,
        alias = %alias,
        strategy = %target_strategy,
        "alias updated"
    );
    Ok(form_redirect("/models?ok=alias_updated"))
}

fn has_target_fields(form: &AliasForm) -> bool {
    [
        &form.upstream_model,
        &form.price_in,
        &form.price_cached_in,
        &form.price_out,
        &form.context_window,
    ]
    .iter()
    .any(|value| !value.trim().is_empty())
}

/// `POST /models/{id}/targets` — append one target at the end of the list.
async fn add_target(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<TargetForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let existing = load_alias(&state, id).await?;
    let seed = TargetSeed::from_target_form(&form);

    let target = match validate_target_form(&form) {
        Ok(target) => target,
        Err(message) => return edit_page_error(&state, &session, id, seed, message).await,
    };
    let Some(provider) = provider_option(&state, target.provider_id).await? else {
        return edit_page_error(
            &state,
            &session,
            id,
            seed,
            "Provider đã chọn không tồn tại hoặc đã bị archive.".to_string(),
        )
        .await;
    };
    // Every target of an alias must serve the same plane as the alias itself,
    // otherwise one alias would carry traffic across planes.
    if let Some(message) = plane_mismatch(&existing.plane, &provider) {
        return edit_page_error(&state, &session, id, seed, message).await;
    }
    if let Some(message) =
        model_gate_error(&state, &provider, &target.upstream_model, false).await?
    {
        return edit_page_error(&state, &session, id, seed, message).await;
    }

    let live = live_target_count(&state, id).await?;
    if live >= MAX_TARGETS_PER_ALIAS {
        return edit_page_error(
            &state,
            &session,
            id,
            seed,
            format!(
                "Một alias tối đa {MAX_TARGETS_PER_ALIAS} target — xoá target không dùng trước khi thêm."
            ),
        )
        .await;
    }

    if triple_taken(&state, id, target.provider_id, &target.upstream_model, None).await? {
        return edit_page_error(
            &state,
            &session,
            id,
            seed,
            "Alias đã có target trùng (provider, model) này — mỗi cặp chỉ được xuất hiện một lần."
                .to_string(),
        )
        .await;
    }

    let now = now_ms();
    let inserted = append_target(&state, id, &target, now).await;

    if let Err(err) = inserted {
        if is_unique_violation(&err) {
            return edit_page_error(
                &state,
                &session,
                id,
                seed,
                "Alias đã có target trùng (provider, model) này — mỗi cặp chỉ được xuất hiện một lần."
                    .to_string(),
            )
            .await;
        }
        return Err(err.into());
    }

    tracing::info!(
        alias_id = existing.id,
        provider_id = target.provider_id,
        upstream_model = %target.upstream_model,
        "alias target added"
    );
    Ok(form_redirect(&format!(
        "/models/{}?ok=target_added",
        existing.id
    )))
}

/// `POST /models/{id}/targets/{target_id}` — one target's provider, model, prices
/// and context window.
async fn update_target(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path((id, target_id)): Path<(i64, i64)>,
    Form(form): Form<TargetForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let existing = load_alias(&state, id).await?;
    let current = load_target(&state, id, target_id).await?;
    let seed = TargetSeed::from_target_form(&form);

    let target = match validate_target_form(&form) {
        Ok(target) => target,
        Err(message) => return edit_page_error(&state, &session, id, seed, message).await,
    };
    let Some(provider) = provider_option(&state, target.provider_id).await? else {
        return edit_page_error(
            &state,
            &session,
            id,
            seed,
            "Provider đã chọn không tồn tại hoặc đã bị archive.".to_string(),
        )
        .await;
    };
    if let Some(message) = plane_mismatch(&existing.plane, &provider) {
        return edit_page_error(&state, &session, id, seed, message).await;
    }
    let unchanged = current.provider_id == target.provider_id
        && current.upstream_model == target.upstream_model;
    if let Some(message) =
        model_gate_error(&state, &provider, &target.upstream_model, unchanged).await?
    {
        return edit_page_error(&state, &session, id, seed, message).await;
    }
    if triple_taken(
        &state,
        id,
        target.provider_id,
        &target.upstream_model,
        Some(current.id),
    )
    .await?
    {
        return edit_page_error(
            &state,
            &session,
            id,
            seed,
            "Alias đã có target trùng (provider, model) này — mỗi cặp chỉ được xuất hiện một lần."
                .to_string(),
        )
        .await;
    }

    sqlx::query(
        "UPDATE model_alias_target SET provider_id = ?2, upstream_model = ?3, \
                price_in_micro_per_mtok = ?4, price_cached_in_micro_per_mtok = ?5, \
                price_out_micro_per_mtok = ?6, context_window = ?7, updated_at = ?8 \
          WHERE id = ?1 AND model_alias_id = ?9 AND archived_at IS NULL",
    )
    .bind(current.id)
    .bind(target.provider_id)
    .bind(&target.upstream_model)
    .bind(target.price_in)
    .bind(target.price_cached_in)
    .bind(target.price_out)
    .bind(target.context_window)
    .bind(now_ms())
    .bind(id)
    .execute(&state.pool)
    .await?;

    tracing::info!(
        alias_id = existing.id,
        target_id = current.id,
        "alias target updated"
    );
    Ok(form_redirect(&format!(
        "/models/{}?ok=target_updated",
        existing.id
    )))
}

/// `POST /models/{id}/targets/{target_id}/move` — the ↑/↓ buttons.
///
/// The list is read in routing order `(priority, id)`, the two rows swap places in
/// that vector, and **the whole sequence is written back as `0, 10, 20…`** inside
/// one `BEGIN IMMEDIATE` transaction. Renumbering the full list rather than
/// trading two values is what makes the result unambiguous:
///
/// * Trading values only works while priorities are distinct. A pair that shares a
///   priority (possible: an earlier release computed `priority` outside the write,
///   and T8's backfill can hand two rows the same number) is read in `id` order, so
///   writing the same two values back changes nothing while the UI reports success
///   — the bug the first review found on `4c9f989`.
/// * Writing the desired order back leaves strictly increasing priorities, so the
///   next move always starts from an unambiguous state instead of inheriting one.
///
/// After writing, the order is read back and compared: if it still differs, the
/// operator gets a `400` rather than a silent "đã đổi thứ tự". The same `400` is
/// used for a row that is no longer in the list (someone archived it in another
/// tab while this button was being clicked).
///
/// A no-op at either end of the list is still a redirect, not an error: the button
/// is disabled in the UI, but a stale tab can legitimately post it.
/// Test-only fault injection for the read-back `?` in [`move_target_in`]
/// (`HYP-475` AC-2). Inert unless a test sets it; one shot.
static FAIL_REORDER_READ_BACK: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Arm [`FAIL_REORDER_READ_BACK`] for the next reorder request.
#[doc(hidden)]
pub fn fail_next_reorder_read_back() {
    FAIL_REORDER_READ_BACK.store(true, std::sync::atomic::Ordering::SeqCst);
}

fn take_reorder_read_back_failure() -> bool {
    FAIL_REORDER_READ_BACK.swap(false, std::sync::atomic::Ordering::SeqCst)
}

async fn move_target(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path((id, target_id)): Path<(i64, i64)>,
    Form(form): Form<MoveForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let delta: i64 = form.delta.trim().parse().unwrap_or(0);
    if delta != -1 && delta != 1 {
        return Err(AdminError::BadRequest(
            "Chiều di chuyển target không hợp lệ (chỉ nhận ↑ hoặc ↓).".to_string(),
        ));
    }

    let targets = list_targets(&state, id).await?;
    let Some(index) = targets.iter().position(|target| target.id == target_id) else {
        return Err(AdminError::NotFound(
            "Target không tồn tại trong alias này hoặc đã bị archive.".to_string(),
        ));
    };
    let destination = index as i64 + delta;
    if destination < 0 || destination as usize >= targets.len() {
        return Ok(form_redirect(&format!("/models/{}", id)));
    }

    // The desired order: the two neighbours swap, everything else keeps its place.
    let mut desired: Vec<i64> = targets.iter().map(|target| target.id).collect();
    desired.swap(index, destination as usize);

    let now = now_ms();
    let mut conn = crate::db::begin_immediate(&state.pool).await?;

    // `conn` is a `db::Tx` guard: an early `?` or a dropped request future rolls
    // the transaction back instead of pooling a connection still holding the
    // write lock (`HYP-473`, `HYP-475`).
    move_target_in(&mut conn, id, target_id, delta, &desired, now).await?;
    crate::db::commit(conn).await?;

    tracing::info!(alias_id = id, target_id, delta, "alias target moved");
    Ok(form_redirect(&format!("/models/{}?ok=target_moved", id)))
}

/// The transactional half of [`move_target`]: rewrite the priorities, read the
/// order back, and refuse to commit a move that did not take.
///
/// Every error returned here is rolled back by the caller — the statements are
/// written with plain `?` on purpose, so a new statement cannot reintroduce the
/// "connection inside a transaction" leak.
async fn move_target_in(
    conn: &mut sqlx::SqliteConnection,
    id: i64,
    target_id: i64,
    delta: i64,
    desired: &[i64],
    now: i64,
) -> Result<(), AdminError> {
    // Write the whole sequence back as `0, 10, 20…`, so the stored order is exactly
    // the order just computed — no tie can survive and no tie can be created.
    for (position, row_id) in desired.iter().enumerate() {
        let priority = position as i64 * PRIORITY_STEP;
        sqlx::query("UPDATE model_alias_target SET priority = ?2, updated_at = ?3 WHERE id = ?1")
            .bind(row_id)
            .bind(priority)
            .bind(now)
            .execute(&mut *conn)
            .await?;
    }

    // Read the order back before committing: a write that reported success but did
    // not move the rows is the failure mode the review rejected, so it is checked,
    // not assumed.
    if take_reorder_read_back_failure() {
        return Err(sqlx::Error::Protocol(
            "injected failure: reorder read-back (HYP-475 test hook)".to_string(),
        )
        .into());
    }
    let stored: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM model_alias_target \
          WHERE model_alias_id = ?1 AND archived_at IS NULL \
          ORDER BY priority, id",
    )
    .bind(id)
    .fetch_all(&mut *conn)
    .await?;

    if stored != desired {
        tracing::warn!(
            alias_id = id,
            target_id,
            delta,
            expected = ?desired,
            actual = ?stored,
            "alias target order did not change"
        );
        return Err(AdminError::BadRequest(
            "Không đổi được thứ tự target: danh sách vừa bị thay đổi ở nơi khác. \
             Tải lại trang rồi thử lại."
                .to_string(),
        ));
    }

    Ok(())
}

/// `POST /models/{id}/targets/{target_id}/toggle` — refuse to turn off the last
/// enabled live target, which would leave the alias advertised but unroutable.
async fn toggle_target(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path((id, target_id)): Path<(i64, i64)>,
    Form(form): Form<IdForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let current = load_target(&state, id, target_id).await?;

    if current.enabled() {
        let enabled: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM model_alias_target \
              WHERE model_alias_id = ?1 AND archived_at IS NULL AND enabled = 1",
        )
        .bind(id)
        .fetch_one(&state.pool)
        .await?;
        if enabled <= 1 {
            return Err(AdminError::BadRequest(
                "Đây là target bật cuối cùng của alias. Tắt nó sẽ làm alias không còn target \
                 nào phục vụ — thêm target khác trước, hoặc tắt cả alias ở trang danh sách."
                    .to_string(),
            ));
        }
    }

    sqlx::query(
        "UPDATE model_alias_target SET enabled = 1 - enabled, updated_at = ?2 WHERE id = ?1",
    )
    .bind(current.id)
    .bind(now_ms())
    .execute(&state.pool)
    .await?;
    Ok(form_redirect(&format!("/models/{}?ok=target_toggled", id)))
}

/// `POST /models/{id}/targets/{target_id}/archive` — archive, not delete, so
/// `usage_log.model_alias_target_id` keeps pointing at the mapping that earned the
/// cost. Refuses to remove the last live target (B3).
async fn archive_target(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path((id, target_id)): Path<(i64, i64)>,
    Form(form): Form<IdForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let current = load_target(&state, id, target_id).await?;

    if live_target_count(&state, id).await? <= 1 {
        return Err(AdminError::BadRequest(
            "Đây là target cuối cùng còn sống của alias — xoá nó sẽ làm alias không còn đích nào \
             để gọi. Thêm target khác trước, hoặc archive cả alias."
                .to_string(),
        ));
    }

    let now = now_ms();
    sqlx::query(
        "UPDATE model_alias_target SET archived_at = ?2, enabled = 0, updated_at = ?2 \
          WHERE id = ?1",
    )
    .bind(current.id)
    .bind(now)
    .execute(&state.pool)
    .await?;

    tracing::info!(
        alias_id = id,
        target_id = current.id,
        "alias target archived"
    );
    Ok(form_redirect(&format!("/models/{}?ok=target_archived", id)))
}

async fn toggle(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<IdForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let row = load_alias(&state, id).await?;

    // B3: an alias is only enabled while it has a target to serve. Turning on an
    // alias with none would advertise a model that always answers
    // `model_not_found`.
    if !row.enabled() {
        let enabled: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM model_alias_target \
              WHERE model_alias_id = ?1 AND archived_at IS NULL AND enabled = 1",
        )
        .bind(id)
        .fetch_one(&state.pool)
        .await?;
        if enabled == 0 {
            return TableTemplate::load(&state, &session)
                .await?
                .answer("danger", "Không bật được alias: chưa có target nào đang bật. Thêm hoặc bật một target trước.");
        }
    }

    let done = sqlx::query(
        "UPDATE model_alias SET enabled = 1 - enabled, updated_at = ?2 \
          WHERE id = ?1 AND archived_at IS NULL",
    )
    .bind(id)
    .bind(now_ms())
    .execute(&state.pool)
    .await?;

    if done.rows_affected() == 0 {
        return TableTemplate::load(&state, &session)
            .await?
            .answer("danger", "Alias không tồn tại hoặc đã bị archive.");
    }
    let message = view::flash_ok("alias_toggled").unwrap_or_default();
    TableTemplate::load(&state, &session)
        .await?
        .answer("success", message)
}

async fn archive(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<IdForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let done = sqlx::query(
        "UPDATE model_alias SET archived_at = ?2, updated_at = ?2 \
          WHERE id = ?1 AND archived_at IS NULL",
    )
    .bind(id)
    .bind(now_ms())
    .execute(&state.pool)
    .await?;

    if done.rows_affected() == 0 {
        return TableTemplate::load(&state, &session)
            .await?
            .answer("danger", "Alias không tồn tại hoặc đã bị archive.");
    }
    tracing::info!(alias_id = id, "alias archived");
    let message = view::flash_ok("alias_archived").unwrap_or_default();
    TableTemplate::load(&state, &session)
        .await?
        .answer("success", message)
}

/// Re-render the create page at `400`, echoing what the operator typed.
async fn new_page_error(
    state: &AppState,
    session: &AdminSession,
    form: AliasForm,
    message: String,
    from_dialog: bool,
) -> Result<Response, AdminError> {
    if from_dialog {
        // `200`, not `400`: htmx does not swap a non-2xx answer by default, so a
        // `400` here would close nothing and show nothing — the operator would
        // stare at the dialog they just submitted with no reason on it. The
        // message travels as markup inside the fragment, like every other htmx
        // answer in this admin (`providers::htmx_fragment`).
        let template = dialog_fragment(
            state,
            session,
            if form.plane.trim().is_empty() {
                PLANES[0].to_string()
            } else {
                form.plane.clone()
            },
            Some(form),
            message,
            true,
        )
        .await?;
        return Ok(Html(template.render()?).into_response());
    }
    let base = Base::load(state, session, Nav::Models, view::Flash::NONE).await;
    let providers = provider_options(state).await?;
    let active_models = active_model_options(state).await?;
    let seed = TargetSeed::from_alias_form(&form);
    let template = build_form(
        base,
        None,
        form.alias,
        if form.plane.trim().is_empty() {
            PLANES[0].to_string()
        } else {
            form.plane
        },
        if form.target_strategy.trim().is_empty() {
            "fallback".to_string()
        } else {
            form.target_strategy
        },
        if form.sticky_limit.trim().is_empty() {
            DEFAULT_STICKY_LIMIT.to_string()
        } else {
            form.sticky_limit
        },
        providers,
        active_models,
        Vec::new(),
        seed,
        message,
    );
    Ok((StatusCode::BAD_REQUEST, Html(template.render()?)).into_response())
}

/// Re-render the edit page at `400`, keeping the alias's stored settings and
/// echoing the target fields that were just typed.
async fn edit_page_error(
    state: &AppState,
    session: &AdminSession,
    id: i64,
    seed: TargetSeed,
    message: String,
) -> Result<Response, AdminError> {
    let row = load_alias(state, id).await?;
    let base = Base::load(state, session, Nav::Models, view::Flash::NONE).await;
    let providers = provider_options(state).await?;
    let template = render_edit(state, base, &row, providers, seed, message).await?;
    Ok((StatusCode::BAD_REQUEST, Html(template.render()?)).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> AliasForm {
        AliasForm {
            csrf: "csrf".into(),
            alias: "ds-flash".into(),
            plane: "llm".into(),
            target_strategy: "fallback".into(),
            sticky_limit: "1".into(),
            provider_id: "1".into(),
            upstream_model: "deepseek-chat".into(),
            price_in: "200000".into(),
            price_cached_in: "".into(),
            price_out: "800000".into(),
            context_window: "65536".into(),
        }
    }

    #[test]
    fn a_plane_is_one_of_the_two_known_ones_and_never_defaulted() {
        assert_eq!(validate_plane("llm").unwrap(), "llm");
        assert_eq!(validate_plane(" decision ").unwrap(), "decision");
        // Empty is refused, not defaulted: a silently defaulted plane is how an
        // alias ends up on the surface nobody asked for.
        assert!(validate_plane("").is_err());
        assert!(validate_plane("   ").is_err());
        assert!(validate_plane("embedding").is_err());
        assert!(
            validate_plane("LLM").is_err(),
            "the stored value is lowercase"
        );
        assert_eq!(plane_display("decision"), "Decision (System One)");
        assert_eq!(plane_display("llm"), "LLM (chat)");
        assert_eq!(PLANES, ["llm", "decision"]);
    }

    #[test]
    fn an_alias_plane_must_be_served_by_its_provider() {
        let option = |llm, decision| ProviderOption {
            id: 1,
            name: "p".into(),
            display_name: "P".into(),
            enabled: 1,
            supports_llm: llm,
            supports_decision: decision,
        };
        let llm_only = option(1, 0);
        let decision_only = option(0, 1);
        let both = option(1, 1);

        assert!(plane_mismatch("llm", &llm_only).is_none());
        assert!(plane_mismatch("decision", &llm_only).is_some());
        assert!(plane_mismatch("llm", &decision_only).is_some());
        assert!(plane_mismatch("decision", &decision_only).is_none());
        assert!(plane_mismatch("llm", &both).is_none());
        assert!(plane_mismatch("decision", &both).is_none());

        // The message must name both sides: with only one side named the operator
        // cannot tell whether to change the provider or the plane.
        let message = plane_mismatch("decision", &llm_only).unwrap();
        assert!(message.contains("LLM"), "names what the provider serves");
        assert!(
            message.contains("Decision"),
            "names the plane the alias wants"
        );
        assert!(llm_only.supports_plane("llm") && !llm_only.supports_plane("decision"));
    }

    #[test]
    fn alias_and_model_rules() {
        assert_eq!(validate_alias(" ds-flash ").unwrap(), "ds-flash");
        assert!(validate_alias("").is_err());
        assert!(validate_alias("two words").is_err());
        assert!(validate_alias(&"a".repeat(121)).is_err());
        assert_eq!(
            validate_upstream_model("deepseek-chat").unwrap(),
            "deepseek-chat"
        );
        assert!(validate_upstream_model(" ").is_err());
    }

    #[test]
    fn prices_are_required_non_negative_and_bounded() {
        assert_eq!(parse_price("200000", "p").unwrap(), 200_000);
        assert_eq!(parse_price("0", "p").unwrap(), 0);
        assert!(parse_price("", "p").is_err(), "price must be explicit");
        assert!(parse_price("-1", "p").is_err());
        assert!(parse_price("1.5", "p").is_err());
        assert!(parse_price("1e9", "p").is_err());
        assert_eq!(
            parse_price(&MAX_PRICE_MICRO_PER_MTOK.to_string(), "p").unwrap(),
            MAX_PRICE_MICRO_PER_MTOK
        );
        assert!(parse_price(&(MAX_PRICE_MICRO_PER_MTOK + 1).to_string(), "p").is_err());
    }

    #[test]
    fn cached_price_distinguishes_null_from_zero() {
        let mut f = form();
        let input = validate_alias_form(&f).unwrap();
        assert_eq!(
            input.target.price_cached_in, None,
            "empty = no cached discount"
        );

        f.price_cached_in = "0".into();
        assert_eq!(
            validate_alias_form(&f).unwrap().target.price_cached_in,
            Some(0),
            "0 = cached tokens free, a different meaning"
        );

        f.price_cached_in = "50000".into();
        assert_eq!(
            validate_alias_form(&f).unwrap().target.price_cached_in,
            Some(50_000)
        );
    }

    #[test]
    fn provider_is_mandatory_and_must_be_positive() {
        let mut f = form();
        f.provider_id = String::new();
        let error = validate_alias_form(&f).unwrap_err();
        assert!(
            error.contains("ít nhất một target"),
            "an alias without a target must say so: {error}"
        );
        f.provider_id = "0".into();
        assert!(validate_alias_form(&f).is_err());
        f.provider_id = "abc".into();
        assert!(validate_alias_form(&f).is_err());
        f.provider_id = "7".into();
        assert_eq!(validate_alias_form(&f).unwrap().target.provider_id, 7);
    }

    #[test]
    fn context_window_is_optional_and_zero_means_unset() {
        let mut f = form();
        f.context_window = String::new();
        assert_eq!(validate_alias_form(&f).unwrap().target.context_window, None);
        f.context_window = "0".into();
        assert_eq!(validate_alias_form(&f).unwrap().target.context_window, None);
        f.context_window = "abc".into();
        assert!(validate_alias_form(&f).is_err());
    }

    #[test]
    fn target_strategy_is_closed_and_sticky_limit_is_bounded() {
        assert_eq!(validate_target_strategy("").unwrap(), "fallback");
        assert_eq!(validate_target_strategy("fallback").unwrap(), "fallback");
        assert_eq!(
            validate_target_strategy(" round_robin ").unwrap(),
            "round_robin"
        );
        assert!(validate_target_strategy("roundrobin").is_err());
        assert!(validate_target_strategy("random").is_err());

        assert_eq!(validate_sticky_limit("").unwrap(), DEFAULT_STICKY_LIMIT);
        assert_eq!(validate_sticky_limit("1").unwrap(), 1);
        assert_eq!(validate_sticky_limit("100").unwrap(), 100);
        assert!(validate_sticky_limit("0").is_err());
        assert!(validate_sticky_limit("101").is_err());
        assert!(validate_sticky_limit("-3").is_err());
        assert!(validate_sticky_limit("abc").is_err());
        assert!(validate_sticky_limit("2.5").is_err());
    }

    #[test]
    fn strategy_and_sticky_limit_ride_along_on_the_alias_form() {
        let mut f = form();
        assert_eq!(validate_alias_form(&f).unwrap().target_strategy, "fallback");
        assert_eq!(validate_alias_form(&f).unwrap().sticky_limit, 1);

        f.target_strategy = "round_robin".into();
        f.sticky_limit = "2".into();
        let input = validate_alias_form(&f).unwrap();
        assert_eq!(input.target_strategy, "round_robin");
        assert_eq!(input.sticky_limit, 2);

        f.sticky_limit = "0".into();
        assert!(validate_alias_form(&f).is_err());
    }

    #[test]
    fn display_helpers_make_prices_readable() {
        let row = AliasRow {
            id: 1,
            alias: "ds-flash".into(),
            plane: "llm".into(),
            provider_id: 1,
            provider_name: "deepseek".into(),
            provider_enabled: 1,
            upstream_model: "deepseek-chat".into(),
            price_in_micro_per_mtok: 200_000,
            price_cached_in_micro_per_mtok: None,
            price_out_micro_per_mtok: 800_000,
            context_window: None,
            enabled: 1,
            target_strategy: "round_robin".into(),
            sticky_limit: 2,
            target_count: 3,
            updated_at: 0,
        };
        assert_eq!(row.price_in_display(), "0.2");
        assert_eq!(row.price_out_display(), "0.8");
        assert_eq!(row.cached_price_display(), "— (bằng giá input)");
        assert_eq!(row.context_display(), "—");
        assert!(row.routable());
        assert!(row.round_robin());
        assert!(row.has_fallback());

        let mut disabled_provider = row.clone();
        disabled_provider.provider_enabled = 0;
        assert!(!disabled_provider.routable(), "provider off ⇒ not served");

        let mut no_targets = row.clone();
        no_targets.target_count = 0;
        assert!(!no_targets.routable(), "0 target ⇒ nothing to serve");

        let mut free_cached = row;
        free_cached.price_cached_in_micro_per_mtok = Some(0);
        assert_eq!(free_cached.cached_price_display(), "0 (miễn phí)");
    }

    #[test]
    fn target_status_lines_say_why_a_target_will_not_serve() {
        let row = TargetRow {
            id: 9,
            model_alias_id: 1,
            provider_id: 2,
            provider_name: "backup-pool".into(),
            provider_display: "Backup pool".into(),
            provider_enabled: 1,
            upstream_model: "ds-chat-v2".into(),
            priority: 10,
            price_in: 200_000,
            price_cached_in: Some(0),
            price_out: 800_000,
            context_window: Some(128_000),
            enabled: 1,
            archived_at: None,
            last_error_code: None,
            last_error_at: None,
        };
        assert_eq!(row.status_text(), "sẵn sàng");
        assert!(row.routable());
        assert_eq!(row.cached_price_input(), "0");
        assert_eq!(row.context_window_input(), "128000");

        let mut off = row.clone();
        off.enabled = 0;
        assert_eq!(off.status_text(), "tắt");

        let mut provider_off = row.clone();
        provider_off.provider_enabled = 0;
        assert_eq!(provider_off.status_text(), "provider đang tắt");
        assert!(!provider_off.routable());

        let mut failing = row;
        failing.last_error_code = Some("model_unsupported".into());
        assert!(failing.status_text().contains("model_unsupported"));
    }

    #[test]
    fn empty_cached_price_and_context_stay_empty_in_the_form() {
        let mut row = TargetRow {
            id: 9,
            model_alias_id: 1,
            provider_id: 2,
            provider_name: "backup-pool".into(),
            provider_display: "Backup pool".into(),
            provider_enabled: 1,
            upstream_model: "m".into(),
            priority: 0,
            price_in: 1,
            price_cached_in: None,
            price_out: 2,
            context_window: None,
            enabled: 1,
            archived_at: None,
            last_error_code: None,
            last_error_at: None,
        };
        assert_eq!(row.cached_price_input(), "");
        assert_eq!(row.context_window_input(), "");
        assert_eq!(row.price_cached_in_display(), "— (bằng giá input)");

        row.price_cached_in = Some(0);
        assert_eq!(row.cached_price_input(), "0");
        assert_eq!(row.price_cached_in_display(), "0 (miễn phí)");
    }
}
