//! `/models` — CRUD for model aliases: the `model` string a client sends, mapped
//! to one upstream model on one provider, with three prices
//! (`docs/schema.md §4`, `docs/spec.md §7.1`).
//!
//! Prices are micro-USD per **one million tokens** and live in the alias, not in
//! the provider: two aliases may point at the same upstream model with different
//! prices, and every request snapshots the price it was charged.

use std::collections::HashMap;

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
use crate::state::{now_ms, AppState};

/// Upper bound on a price, matching the CHECK constraints in
/// `migrations/0001_init.sql` (1e9 micro-USD = 1 000 USD per 1M tokens). Keeping
/// it here means the operator gets a form error instead of a SQL error.
pub const MAX_PRICE_MICRO_PER_MTOK: i64 = 1_000_000_000;

/// Optional advisory context window bound (sanity, not a hard limit).
pub const MAX_CONTEXT_WINDOW: i64 = 100_000_000;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/models", get(list).post(create))
        .route("/models/new", get(new_form))
        .route("/models/{id}", get(edit_form).post(update))
        .route("/models/{id}/toggle", post(toggle))
        .route("/models/{id}/archive", post(archive))
}

// ---------------------------------------------------------------------------
// Rows and view models
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, FromRow)]
pub struct AliasRow {
    pub id: i64,
    pub alias: String,
    pub provider_id: i64,
    pub provider_name: String,
    pub provider_enabled: i64,
    pub upstream_model: String,
    pub price_in_micro_per_mtok: i64,
    pub price_cached_in_micro_per_mtok: Option<i64>,
    pub price_out_micro_per_mtok: i64,
    pub context_window: Option<i64>,
    pub enabled: i64,
    pub updated_at: i64,
}

impl AliasRow {
    pub fn enabled(&self) -> bool {
        self.enabled == 1
    }

    /// An alias only serves traffic when the alias **and** its provider are on.
    pub fn routable(&self) -> bool {
        self.enabled == 1 && self.provider_enabled == 1
    }

    /// `NULL` = no cached discount (billed at the uncached price); `0` = cached
    /// tokens are free. Rendering must keep that distinction visible.
    pub fn cached_price_display(&self) -> String {
        match self.price_cached_in_micro_per_mtok {
            None => "— (bằng giá input)".to_string(),
            Some(0) => "0 (miễn phí)".to_string(),
            Some(value) => view::price_per_mtok(value),
        }
    }

    pub fn price_in_display(&self) -> String {
        view::price_per_mtok(self.price_in_micro_per_mtok)
    }

    pub fn price_out_display(&self) -> String {
        view::price_per_mtok(self.price_out_micro_per_mtok)
    }

    pub fn context_display(&self) -> String {
        match self.context_window {
            Some(value) => value.to_string(),
            None => "—".to_string(),
        }
    }
}

/// A provider option in the alias form's `<select>`.
#[derive(Debug, Clone, FromRow)]
pub struct ProviderOption {
    pub id: i64,
    pub name: String,
    pub display_name: String,
    pub enabled: i64,
}

fn alias_select(where_clause: &str) -> String {
    format!(
        "SELECT a.id, a.alias, a.provider_id, p.name AS provider_name, \
                p.enabled AS provider_enabled, a.upstream_model, \
                a.price_in_micro_per_mtok, a.price_cached_in_micro_per_mtok, \
                a.price_out_micro_per_mtok, a.context_window, a.enabled, a.updated_at \
           FROM model_alias a JOIN provider p ON p.id = a.provider_id \
          WHERE a.archived_at IS NULL AND {where_clause}"
    )
}

async fn load_alias(state: &AppState, id: i64) -> Result<AliasRow, AdminError> {
    sqlx::query_as::<_, AliasRow>(&alias_select("a.id = ?1"))
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AdminError::NotFound("Alias không tồn tại hoặc đã bị archive.".to_string()))
}

async fn provider_options(state: &AppState) -> Result<Vec<ProviderOption>, AdminError> {
    Ok(sqlx::query_as::<_, ProviderOption>(
        "SELECT id, name, display_name, enabled FROM provider \
          WHERE archived_at IS NULL ORDER BY name",
    )
    .fetch_all(&state.pool)
    .await?)
}

// ---------------------------------------------------------------------------
// Validation (pure, unit-tested)
// ---------------------------------------------------------------------------

/// A validated alias form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasInput {
    pub alias: String,
    pub provider_id: i64,
    pub upstream_model: String,
    pub price_in: i64,
    pub price_cached_in: Option<i64>,
    pub price_out: i64,
    pub context_window: Option<i64>,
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

/// Validate the whole alias form.
pub fn validate_alias_form(raw: &AliasForm) -> Result<AliasInput, String> {
    let alias = validate_alias(&raw.alias)?;
    let upstream_model = validate_upstream_model(&raw.upstream_model)?;

    let provider_id = parse_optional_i64(&raw.provider_id, "Provider")?
        .ok_or_else(|| "Chọn một provider đang hoạt động.".to_string())?;
    if provider_id <= 0 {
        return Err("Chọn một provider đang hoạt động.".to_string());
    }

    let price_in = parse_price(&raw.price_in, "Giá input (uncached)")?;
    let price_out = parse_price(&raw.price_out, "Giá output")?;
    // Empty = NULL = "no cached discount" (billed at price_in). 0 is a distinct,
    // intentional "cached tokens are free".
    let price_cached_in = match parse_optional_i64(&raw.price_cached_in, "Giá input cached")? {
        Some(value) if value > MAX_PRICE_MICRO_PER_MTOK => {
            return Err(format!(
                "Giá input cached vượt mức tối đa {MAX_PRICE_MICRO_PER_MTOK} micro-USD / 1M token."
            ))
        }
        other => other,
    };

    let context_window = match parse_optional_i64(&raw.context_window, "Context window")? {
        Some(0) => None,
        Some(value) if value > MAX_CONTEXT_WINDOW => {
            return Err(format!("Context window tối đa {MAX_CONTEXT_WINDOW} token."))
        }
        other => other,
    };

    Ok(AliasInput {
        alias,
        provider_id,
        upstream_model,
        price_in,
        price_cached_in,
        price_out,
        context_window,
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
}

#[derive(Template)]
#[template(path = "models/form.html")]
struct FormTemplate {
    base: Base,
    is_new: bool,
    alias_id: i64,
    alias: String,
    provider_id: i64,
    providers: Vec<ProviderOption>,
    upstream_model: String,
    price_in: String,
    price_cached_in: String,
    price_out: String,
    context_window: String,
    error: String,
    provider_missing: bool,
}

impl FormTemplate {
    fn new_page(base: Base, providers: Vec<ProviderOption>) -> Self {
        let provider_missing = providers.is_empty();
        let provider_id = providers.first().map(|p| p.id).unwrap_or(0);
        Self {
            base,
            is_new: true,
            alias_id: 0,
            alias: String::new(),
            provider_id,
            providers,
            upstream_model: String::new(),
            price_in: "0".to_string(),
            price_cached_in: String::new(),
            price_out: "0".to_string(),
            context_window: String::new(),
            error: String::new(),
            provider_missing,
        }
    }

    /// Read-only `≈ USD` echo under each price field (spec §6.6): the operator
    /// types micro-USD and sees the dollars without doing the 1000× in their
    /// head. Blank/invalid input renders `—`, cached still blank means "billed at
    /// the uncached price".
    pub fn price_in_usd(&self) -> String {
        price_echo(&self.price_in)
    }

    pub fn price_out_usd(&self) -> String {
        price_echo(&self.price_out)
    }

    pub fn price_cached_usd(&self) -> String {
        match self.price_cached_in.trim() {
            "" => "theo giá input".to_string(),
            raw => match raw.parse::<i64>() {
                Ok(0) => "0 (miễn phí)".to_string(),
                _ => price_echo(raw),
            },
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

// ---------------------------------------------------------------------------
// Forms
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
pub struct AliasForm {
    #[serde(rename = "_csrf", default)]
    pub csrf: String,
    #[serde(default)]
    pub alias: String,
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
    Ok(Html(ListTemplate { base, aliases }.render()?).into_response())
}

async fn new_form(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
) -> Result<Response, AdminError> {
    let base = Base::load(&state, &session, Nav::Models, view::Flash::NONE).await;
    let providers = provider_options(&state).await?;
    Ok(Html(FormTemplate::new_page(base, providers).render()?).into_response())
}

async fn edit_form(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
) -> Result<Response, AdminError> {
    let row = load_alias(&state, id).await?;
    let base = Base::load(&state, &session, Nav::Models, view::Flash::NONE).await;
    let providers = provider_options(&state).await?;
    let template = FormTemplate {
        base,
        is_new: false,
        alias_id: row.id,
        alias: row.alias,
        provider_id: row.provider_id,
        providers,
        upstream_model: row.upstream_model,
        price_in: row.price_in_micro_per_mtok.to_string(),
        price_cached_in: row
            .price_cached_in_micro_per_mtok
            .map(|v| v.to_string())
            .unwrap_or_default(),
        price_out: row.price_out_micro_per_mtok.to_string(),
        context_window: row
            .context_window
            .map(|v| v.to_string())
            .unwrap_or_default(),
        error: String::new(),
        provider_missing: false,
    };
    Ok(Html(template.render()?).into_response())
}

async fn create(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Form(form): Form<AliasForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;

    let input = match validate_alias_form(&form) {
        Ok(input) => input,
        Err(message) => return alias_form_error(&state, &session, None, form, message).await,
    };

    // A live provider is required; the FK alone would accept an archived one.
    let provider_live: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM provider WHERE id = ?1 AND archived_at IS NULL")
            .bind(input.provider_id)
            .fetch_one(&state.pool)
            .await?;
    if provider_live == 0 {
        return alias_form_error(
            &state,
            &session,
            None,
            form,
            "Provider đã chọn không tồn tại hoặc đã bị archive.".to_string(),
        )
        .await;
    }

    let now = now_ms();
    let result = sqlx::query(
        "INSERT INTO model_alias \
            (alias, provider_id, upstream_model, price_in_micro_per_mtok, \
             price_cached_in_micro_per_mtok, price_out_micro_per_mtok, context_window, \
             enabled, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8, ?8)",
    )
    .bind(&input.alias)
    .bind(input.provider_id)
    .bind(&input.upstream_model)
    .bind(input.price_in)
    .bind(input.price_cached_in)
    .bind(input.price_out)
    .bind(input.context_window)
    .bind(now)
    .execute(&state.pool)
    .await;

    match result {
        Ok(_) => {
            tracing::info!(alias = %input.alias, upstream_model = %input.upstream_model, "alias created");
            Ok(crate::admin::redirect(
                "/models?ok=alias_created",
                Vec::new(),
            ))
        }
        Err(err) if is_unique_violation(&err) => {
            alias_form_error(
                &state,
                &session,
                None,
                form,
                "Alias này đã tồn tại ở một hàng đang hoạt động.".to_string(),
            )
            .await
        }
        Err(err) => Err(err.into()),
    }
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .map(|db| db.message().to_ascii_lowercase().contains("unique"))
        .unwrap_or(false)
}

async fn update(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<AliasForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let existing = load_alias(&state, id).await?;

    let input = match validate_alias_form(&form) {
        Ok(input) => input,
        Err(message) => {
            return alias_form_error(&state, &session, Some(&existing), form, message).await
        }
    };

    let provider_live: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM provider WHERE id = ?1 AND archived_at IS NULL")
            .bind(input.provider_id)
            .fetch_one(&state.pool)
            .await?;
    if provider_live == 0 {
        return alias_form_error(
            &state,
            &session,
            Some(&existing),
            form,
            "Provider đã chọn không tồn tại hoặc đã bị archive.".to_string(),
        )
        .await;
    }

    let result = sqlx::query(
        "UPDATE model_alias SET alias = ?2, provider_id = ?3, upstream_model = ?4, \
                price_in_micro_per_mtok = ?5, price_cached_in_micro_per_mtok = ?6, \
                price_out_micro_per_mtok = ?7, context_window = ?8, updated_at = ?9 \
          WHERE id = ?1 AND archived_at IS NULL",
    )
    .bind(existing.id)
    .bind(&input.alias)
    .bind(input.provider_id)
    .bind(&input.upstream_model)
    .bind(input.price_in)
    .bind(input.price_cached_in)
    .bind(input.price_out)
    .bind(input.context_window)
    .bind(now_ms())
    .execute(&state.pool)
    .await;

    match result {
        Ok(done) if done.rows_affected() == 0 => Ok(crate::admin::redirect(
            "/models?err=alias_not_found",
            Vec::new(),
        )),
        Ok(_) => {
            tracing::info!(alias_id = existing.id, alias = %input.alias, "alias updated");
            Ok(crate::admin::redirect(
                "/models?ok=alias_updated",
                Vec::new(),
            ))
        }
        Err(err) if is_unique_violation(&err) => {
            alias_form_error(
                &state,
                &session,
                Some(&existing),
                form,
                "Alias này đã tồn tại ở một hàng đang hoạt động.".to_string(),
            )
            .await
        }
        Err(err) => Err(err.into()),
    }
}

async fn toggle(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<IdForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let done = sqlx::query(
        "UPDATE model_alias SET enabled = 1 - enabled, updated_at = ?2 \
          WHERE id = ?1 AND archived_at IS NULL",
    )
    .bind(id)
    .bind(now_ms())
    .execute(&state.pool)
    .await?;

    if done.rows_affected() == 0 {
        return Err(AdminError::NotFound(
            "Alias không tồn tại hoặc đã bị archive.".to_string(),
        ));
    }
    Ok(crate::admin::redirect(
        "/models?ok=alias_toggled",
        Vec::new(),
    ))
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
        return Err(AdminError::NotFound(
            "Alias không tồn tại hoặc đã bị archive.".to_string(),
        ));
    }
    tracing::info!(alias_id = id, "alias archived");
    Ok(crate::admin::redirect(
        "/models?ok=alias_archived",
        Vec::new(),
    ))
}

async fn alias_form_error(
    state: &AppState,
    session: &AdminSession,
    existing: Option<&AliasRow>,
    form: AliasForm,
    message: String,
) -> Result<Response, AdminError> {
    let base = Base::load(state, session, Nav::Models, view::Flash::NONE).await;
    let providers = provider_options(state).await?;
    let provider_id = form.provider_id.trim().parse::<i64>().unwrap_or(0);
    let template = FormTemplate {
        base,
        is_new: existing.is_none(),
        alias_id: existing.map(|r| r.id).unwrap_or(0),
        alias: form.alias,
        provider_id,
        provider_missing: providers.is_empty(),
        providers,
        upstream_model: form.upstream_model,
        price_in: form.price_in,
        price_cached_in: form.price_cached_in,
        price_out: form.price_out,
        context_window: form.context_window,
        error: message,
    };
    Ok((StatusCode::BAD_REQUEST, Html(template.render()?)).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> AliasForm {
        AliasForm {
            csrf: "csrf".into(),
            alias: "ds-flash".into(),
            provider_id: "1".into(),
            upstream_model: "deepseek-chat".into(),
            price_in: "200000".into(),
            price_cached_in: "".into(),
            price_out: "800000".into(),
            context_window: "65536".into(),
        }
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
        assert_eq!(input.price_cached_in, None, "empty = no cached discount");

        f.price_cached_in = "0".into();
        assert_eq!(
            validate_alias_form(&f).unwrap().price_cached_in,
            Some(0),
            "0 = cached tokens free, a different meaning"
        );

        f.price_cached_in = "50000".into();
        assert_eq!(
            validate_alias_form(&f).unwrap().price_cached_in,
            Some(50_000)
        );
    }

    #[test]
    fn provider_is_mandatory_and_must_be_positive() {
        let mut f = form();
        f.provider_id = String::new();
        assert!(validate_alias_form(&f).is_err());
        f.provider_id = "0".into();
        assert!(validate_alias_form(&f).is_err());
        f.provider_id = "abc".into();
        assert!(validate_alias_form(&f).is_err());
        f.provider_id = "7".into();
        assert_eq!(validate_alias_form(&f).unwrap().provider_id, 7);
    }

    #[test]
    fn context_window_is_optional_and_zero_means_unset() {
        let mut f = form();
        f.context_window = String::new();
        assert_eq!(validate_alias_form(&f).unwrap().context_window, None);
        f.context_window = "0".into();
        assert_eq!(validate_alias_form(&f).unwrap().context_window, None);
        f.context_window = "abc".into();
        assert!(validate_alias_form(&f).is_err());
    }

    #[test]
    fn display_helpers_make_prices_readable() {
        let row = AliasRow {
            id: 1,
            alias: "ds-flash".into(),
            provider_id: 1,
            provider_name: "deepseek".into(),
            provider_enabled: 1,
            upstream_model: "deepseek-chat".into(),
            price_in_micro_per_mtok: 200_000,
            price_cached_in_micro_per_mtok: None,
            price_out_micro_per_mtok: 800_000,
            context_window: None,
            enabled: 1,
            updated_at: 0,
        };
        assert_eq!(row.price_in_display(), "0.2");
        assert_eq!(row.price_out_display(), "0.8");
        assert_eq!(row.cached_price_display(), "— (bằng giá input)");
        assert_eq!(row.context_display(), "—");
        assert!(row.routable());

        let mut disabled_provider = row.clone();
        disabled_provider.provider_enabled = 0;
        assert!(!disabled_provider.routable(), "provider off ⇒ not served");

        let mut free_cached = row;
        free_cached.price_cached_in_micro_per_mtok = Some(0);
        assert_eq!(free_cached.cached_price_display(), "0 (miễn phí)");
    }
}
