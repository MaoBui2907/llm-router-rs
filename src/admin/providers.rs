//! `/providers` — CRUD for upstream OpenAI-compatible endpoints, with the
//! upstream key encrypted at rest (`docs/spec.md §6.1`, `docs/schema.md §3`,
//! `docs/api.md §2`).
//!
//! Guarantees this module owns:
//!
//! * the plaintext key is used exactly once, to `crypto::seal` it with
//!   AAD `<provider.uid>|api_key`; only `api_key_last4` and a blake3 fingerprint
//!   remain readable;
//! * an empty key field on update keeps the stored ciphertext byte-identical
//!   (T2 AC-4) — and an empty key on create means **no key at all**: all three
//!   key columns are NULL, not an empty ciphertext (T2.8, Ollama);
//! * a keyless provider is legal everywhere: no `Authorization` header is sent
//!   on the probe or by the proxy, and the UI says "không dùng key";
//! * archiving a provider that still has live aliases is a 400 with a message,
//!   not a foreign-key error (T2 AC-5);
//! * no page, fragment or error ever renders the key (T2 AC-3, AC-7).

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::Deserialize;
use sqlx::FromRow;
use uuid::Uuid;

use crate::admin::view::{self, Base, Nav};
use crate::admin::{AdminError, AdminSession};
use crate::crypto;
use crate::state::{now_ms, AppState};

/// Timeout for the connectivity probe: a dashboard button must not hang for the
/// full upstream budget (600 s by default).
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Headers the router owns or that would break the hop — never accepted as a
/// static provider header.
const FORBIDDEN_HEADERS: [&str; 12] = [
    "authorization",
    "host",
    "content-length",
    "content-type",
    "connection",
    "keep-alive",
    "transfer-encoding",
    "te",
    "upgrade",
    "cookie",
    "set-cookie",
    "accept-encoding",
];

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/providers", get(list).post(create))
        .route("/providers/new", get(new_form))
        .route("/providers/{id}", get(edit_form).post(update))
        .route("/providers/{id}/toggle", post(toggle))
        .route("/providers/{id}/test", post(test_connectivity))
        .route("/providers/{id}/archive", post(archive))
}

// ---------------------------------------------------------------------------
// Row + view model
// ---------------------------------------------------------------------------

/// One provider row, including the number of live aliases (for the "in use"
/// guard the list already displays).
#[derive(Debug, Clone, FromRow)]
pub struct ProviderRow {
    pub id: i64,
    pub uid: String,
    pub name: String,
    pub display_name: String,
    pub base_url: String,
    /// `NULL` = the upstream needs no auth (Ollama, LM Studio, vLLM local).
    pub api_key_cipher: Option<String>,
    pub api_key_last4: Option<String>,
    pub api_key_fingerprint: Option<String>,
    pub extra_headers_json: String,
    pub enabled: i64,
    pub created_at: i64,
    pub updated_at: i64,
    /// Live (non-archived) aliases pointing at this provider.
    pub live_aliases: i64,
}

impl ProviderRow {
    /// Whether an upstream key is stored at all (Ollama has none).
    pub fn has_key(&self) -> bool {
        self.api_key_cipher.is_some()
    }

    /// What the UI may show: the last four characters, or a dash.
    pub fn masked_key(&self) -> String {
        match self.api_key_last4.as_deref() {
            Some(last4) if self.has_key() && !last4.is_empty() => format!("…{last4}"),
            _ => "—".to_string(),
        }
    }

    /// Header **names** of the encrypted static headers — values never leave the
    /// database in cleartext, not even for the owner.
    pub fn header_names(&self) -> String {
        let names = static_header_names(&self.extra_headers_json);
        if names.is_empty() {
            "—".to_string()
        } else {
            names.join(", ")
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled == 1
    }

    pub fn updated_display(&self) -> String {
        crate::admin::view::format_ms(self.updated_at)
    }
}

fn provider_select(where_clause: &str) -> String {
    format!(
        "SELECT p.id, p.uid, p.name, p.display_name, p.base_url, p.api_key_cipher, \
                p.api_key_last4, p.api_key_fingerprint, p.extra_headers_json, p.enabled, \
                p.created_at, p.updated_at, \
                (SELECT COUNT(*) FROM model_alias a \
                  WHERE a.provider_id = p.id AND a.archived_at IS NULL) AS live_aliases \
           FROM provider p WHERE {where_clause}"
    )
}

async fn load_provider(state: &AppState, id: i64) -> Result<ProviderRow, AdminError> {
    sqlx::query_as::<_, ProviderRow>(&provider_select("p.id = ?1 AND p.archived_at IS NULL"))
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| {
            AdminError::NotFound("Provider không tồn tại hoặc đã bị archive.".to_string())
        })
}

// ---------------------------------------------------------------------------
// Validation (pure, unit-tested)
// ---------------------------------------------------------------------------

/// The values a provider form can hold, after validation and normalisation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderInput {
    pub name: String,
    pub display_name: String,
    pub base_url: String,
    /// `None` (or empty) means "no upstream key" — legal for Ollama.
    pub api_key: Option<String>,
    pub headers: Vec<(String, String)>,
}

/// Lowercase slug used as `provider.name` and `owned_by` in `/v1/models`.
pub fn validate_slug(raw: &str) -> Result<String, String> {
    let slug = raw.trim().to_ascii_lowercase();
    if slug.is_empty() {
        return Err("Tên (slug) không được để trống.".to_string());
    }
    if slug.len() > 40 {
        return Err("Tên (slug) tối đa 40 ký tự.".to_string());
    }
    if !slug
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(
            "Tên (slug) chỉ dùng chữ thường a-z, số 0-9, '-' và '_' (dùng cho owned_by trong /v1/models)."
                .to_string(),
        );
    }
    if !slug
        .chars()
        .next()
        .map(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .unwrap_or(false)
    {
        return Err("Tên (slug) phải bắt đầu bằng chữ thường hoặc số.".to_string());
    }
    Ok(slug)
}

/// Normalise `base_url`: absolute http(s), no query/fragment, no trailing slash.
///
/// `http://` is refused unless `ROUTER_ALLOW_INSECURE_UPSTREAM=1`, because the
/// next request to it carries the upstream key in a plaintext header.
pub fn validate_base_url(raw: &str, allow_insecure: bool) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Base URL không được để trống.".to_string());
    }
    let url = reqwest::Url::parse(trimmed).map_err(|_| {
        "Base URL không phải URL hợp lệ (ví dụ: https://api.deepseek.com/v1).".to_string()
    })?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Base URL phải dùng http:// hoặc https://.".to_string());
    }
    if url.scheme() == "http" && !allow_insecure {
        return Err(
            "Base URL http:// bị từ chối: key upstream sẽ đi trên kết nối không mã hoá. \
             Bật ROUTER_ALLOW_INSECURE_UPSTREAM=1 nếu đây là upstream nội bộ (ví dụ Ollama)."
                .to_string(),
        );
    }
    if url.host_str().unwrap_or_default().is_empty() {
        return Err("Base URL thiếu host.".to_string());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("Base URL không được chứa query string hoặc fragment.".to_string());
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

fn has_control_chars(value: &str) -> bool {
    value.chars().any(|c| c.is_control() && c != '\t')
}

/// Parse the `Name: value` header textarea. Blank lines and `#` comments are
/// ignored; duplicates (case-insensitive) and router-owned headers are refused.
pub fn parse_extra_headers(raw: &str) -> Result<Vec<(String, String)>, String> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (index, line) in raw.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(format!(
                "Dòng {} của header phụ không đúng dạng 'Tên-Header: giá trị'.",
                index + 1
            ));
        };
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() || value.is_empty() {
            return Err(format!(
                "Dòng {} của header phụ thiếu tên hoặc giá trị.",
                index + 1
            ));
        }
        if name.len() > 64
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(format!(
                "Tên header phụ ở dòng {} không hợp lệ (chỉ a-z, A-Z, 0-9, '-', '_').",
                index + 1
            ));
        }
        let lower = name.to_ascii_lowercase();
        if FORBIDDEN_HEADERS.contains(&lower.as_str()) {
            return Err(format!(
                "Header '{name}' do router quản lý — không đặt được trong header phụ."
            ));
        }
        if has_control_chars(value) {
            return Err(format!("Giá trị header '{name}' chứa ký tự điều khiển."));
        }
        if out
            .iter()
            .any(|(existing, _)| existing.eq_ignore_ascii_case(name))
        {
            return Err(format!("Header '{name}' bị khai báo hai lần."));
        }
        out.push((name.to_string(), value.to_string()));
    }
    Ok(out)
}

/// Validate a submitted provider form.
pub fn validate_provider(
    raw: &ProviderForm,
    allow_insecure: bool,
) -> Result<ProviderInput, String> {
    let name = validate_slug(&raw.name)?;
    let display_name = raw.display_name.trim().to_string();
    if display_name.is_empty() {
        return Err("Tên hiển thị không được để trống.".to_string());
    }
    if display_name.chars().count() > 80 {
        return Err("Tên hiển thị tối đa 80 ký tự.".to_string());
    }
    let base_url = validate_base_url(&raw.base_url, allow_insecure)?;
    let key = raw.api_key.trim();
    if has_control_chars(key) {
        return Err("Key upstream chứa ký tự điều khiển (xuống dòng?) — kiểm tra lại.".to_string());
    }
    let headers = parse_extra_headers(&raw.extra_headers)?;
    Ok(ProviderInput {
        name,
        display_name,
        base_url,
        api_key: (!key.is_empty()).then(|| key.to_string()),
        headers,
    })
}

fn static_header_names(json: &str) -> Vec<String> {
    serde_json::from_str::<BTreeMap<String, String>>(json)
        .map(|map| map.into_keys().collect())
        .unwrap_or_default()
}

fn seal_headers(
    state: &AppState,
    provider_uid: &str,
    headers: &[(String, String)],
) -> Result<String, AdminError> {
    let mut sealed = BTreeMap::new();
    for (name, value) in headers {
        let bound = crypto::aad_header(provider_uid, name);
        let cipher = crypto::seal(&state.master_key, &bound, value.as_bytes())
            .map_err(|e| AdminError::Internal(format!("cannot seal header {name}: {e}")))?;
        sealed.insert(name.clone(), cipher);
    }
    serde_json::to_string(&sealed)
        .map_err(|e| AdminError::Internal(format!("cannot serialise extra headers: {e}")))
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "providers/list.html")]
struct ListTemplate {
    base: Base,
    providers: Vec<ProviderRow>,
}

#[derive(Template)]
#[template(path = "providers/form.html")]
struct FormTemplate {
    base: Base,
    is_new: bool,
    provider_id: i64,
    name: String,
    display_name: String,
    base_url: String,
    key_hint: String,
    extra_header_names: String,
    /// Never pre-filled: the form only accepts a *replacement* set of headers.
    extra_headers_text: String,
    error: String,
    live_aliases: i64,
}

impl FormTemplate {
    fn new_page(base: Base) -> Self {
        Self {
            base,
            is_new: true,
            provider_id: 0,
            name: String::new(),
            display_name: String::new(),
            base_url: String::new(),
            key_hint: String::new(),
            extra_header_names: String::new(),
            extra_headers_text: String::new(),
            error: String::new(),
            live_aliases: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// Forms
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
pub struct ProviderForm {
    #[serde(rename = "_csrf", default)]
    pub csrf: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub extra_headers: String,
    /// Checkbox "xoá key" on the edit form: turn a keyed provider keyless.
    #[serde(default)]
    pub remove_key: String,
}

impl ProviderForm {
    /// Whether the "xoá key" checkbox was ticked. Browsers send `on` for a
    /// checked box and omit it entirely when unchecked, but a hand-written POST
    /// may send any value, so treat only explicit falsy strings as "no".
    pub fn remove_key_flag(&self) -> bool {
        !matches!(
            self.remove_key.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "off" | "false"
        )
    }
}

#[derive(Debug, Deserialize)]
struct IdForm {
    #[serde(rename = "_csrf", default)]
    csrf: String,
}

// ---------------------------------------------------------------------------
// GET /providers
// ---------------------------------------------------------------------------

async fn list(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AdminError> {
    let providers =
        sqlx::query_as::<_, ProviderRow>(&provider_select("p.archived_at IS NULL ORDER BY p.name"))
            .fetch_all(&state.pool)
            .await?;

    let base = Base::load(
        &state,
        &session,
        Nav::Providers,
        view::flash_from(&query).to_string(),
    )
    .await;
    Ok(Html(ListTemplate { base, providers }.render()?).into_response())
}

// ---------------------------------------------------------------------------
// GET /providers/new
// ---------------------------------------------------------------------------

async fn new_form(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
) -> Result<Response, AdminError> {
    let base = Base::load(&state, &session, Nav::Providers, String::new()).await;
    Ok(Html(FormTemplate::new_page(base).render()?).into_response())
}

// ---------------------------------------------------------------------------
// POST /providers
// ---------------------------------------------------------------------------

async fn create(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Form(form): Form<ProviderForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;

    let input = match validate_provider(&form, state.config.allow_insecure_upstream) {
        Ok(input) => input,
        Err(message) => return form_error(&state, &session, None, form, message).await,
    };

    // The uid is generated *before* the insert because it is the AAD of the
    // sealed key (`docs/spec.md §6.1`): the autoincrement id does not exist yet.
    let uid = Uuid::now_v7().to_string();

    let (cipher, last4, fingerprint) = match input.api_key.as_deref() {
        Some(key) => {
            let bound = crypto::aad(&uid, "api_key");
            let cipher = crypto::seal(&state.master_key, &bound, key.as_bytes())
                .map_err(|e| AdminError::Internal(format!("cannot seal the upstream key: {e}")))?;
            (
                Some(cipher),
                Some(tail4(key)),
                Some(crypto::blake3_hex(key)),
            )
        }
        // No key (Ollama): all three columns NULL is the marker the proxy and
        // the connectivity test read as "do not send Authorization".
        None => (None, None, None),
    };

    let extra_headers_json = seal_headers(&state, &uid, &input.headers)?;
    let now = now_ms();

    let result = sqlx::query(
        "INSERT INTO provider \
            (uid, name, display_name, base_url, api_key_cipher, api_key_last4, \
             api_key_fingerprint, extra_headers_json, enabled, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9, ?9)",
    )
    .bind(&uid)
    .bind(&input.name)
    .bind(&input.display_name)
    .bind(&input.base_url)
    .bind(&cipher)
    .bind(&last4)
    .bind(&fingerprint)
    .bind(&extra_headers_json)
    .bind(now)
    .execute(&state.pool)
    .await;

    match result {
        Ok(_) => {
            tracing::info!(
                provider = %input.name,
                base_url = %input.base_url,
                has_key = input.api_key.is_some(),
                "provider created"
            );
            Ok(crate::admin::redirect(
                "/providers?ok=provider_created",
                Vec::new(),
            ))
        }
        Err(err) if is_unique_violation(&err) => Ok(form_error(
            &state,
            &session,
            None,
            form,
            "Tên (slug) này đã được dùng bởi một provider đang hoạt động.".to_string(),
        )
        .await?),
        Err(err) => Err(err.into()),
    }
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .map(|db| db.message().to_ascii_lowercase().contains("unique"))
        .unwrap_or(false)
}

/// Last four characters of a key, for display only.
fn tail4(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    let start = chars.len().saturating_sub(4);
    chars[start..].iter().collect()
}

async fn form_error(
    state: &AppState,
    session: &AdminSession,
    existing: Option<&ProviderRow>,
    form: ProviderForm,
    message: String,
) -> Result<Response, AdminError> {
    let base = Base::load(state, session, Nav::Providers, String::new()).await;
    let template = match existing {
        Some(row) => FormTemplate {
            base,
            is_new: false,
            provider_id: row.id,
            name: form.name,
            display_name: form.display_name,
            base_url: form.base_url,
            key_hint: row.masked_key(),
            extra_header_names: row.header_names(),
            extra_headers_text: form.extra_headers,
            error: message,
            live_aliases: row.live_aliases,
        },
        None => FormTemplate {
            base,
            is_new: true,
            provider_id: 0,
            name: form.name,
            display_name: form.display_name,
            base_url: form.base_url,
            key_hint: String::new(),
            extra_header_names: String::new(),
            extra_headers_text: form.extra_headers,
            error: message,
            live_aliases: 0,
        },
    };
    Ok((StatusCode::BAD_REQUEST, Html(template.render()?)).into_response())
}

// ---------------------------------------------------------------------------
// GET /providers/{id}
// ---------------------------------------------------------------------------

async fn edit_form(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
) -> Result<Response, AdminError> {
    let row = load_provider(&state, id).await?;
    let base = Base::load(&state, &session, Nav::Providers, String::new()).await;
    // Read the derived display values before the plain fields are moved into the
    // template struct.
    let key_hint = row.masked_key();
    let extra_header_names = row.header_names();
    let template = FormTemplate {
        base,
        is_new: false,
        provider_id: row.id,
        name: row.name,
        display_name: row.display_name,
        base_url: row.base_url,
        key_hint,
        extra_header_names,
        extra_headers_text: String::new(),
        error: String::new(),
        live_aliases: row.live_aliases,
    };
    Ok(Html(template.render()?).into_response())
}
// ---------------------------------------------------------------------------
// POST /providers/{id}
// ---------------------------------------------------------------------------

async fn update(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<ProviderForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let existing = load_provider(&state, id).await?;

    let input = match validate_provider(&form, state.config.allow_insecure_upstream) {
        Ok(input) => input,
        Err(message) => return form_error(&state, &session, Some(&existing), form, message).await,
    };

    // Three intents on this form, and they must not be ambiguous:
    //   "xoá key" ticked            → the provider becomes keyless (all NULL);
    //   key field filled            → replace the sealed key;
    //   key field empty, no tick    → keep the stored value untouched (AC-4): the
    //                                 AAD is the provider uid, which never changes.
    let remove_key = form.remove_key_flag();
    if remove_key && input.api_key.is_some() {
        return form_error(
            &state,
            &session,
            Some(&existing),
            form,
            "Chọn 'xoá key' và nhập key mới cùng lúc là mâu thuẫn — bỏ tick hoặc bỏ trống ô key."
                .to_string(),
        )
        .await;
    }

    let (cipher, last4, fingerprint) = if remove_key {
        (None, None, None)
    } else {
        match input.api_key.as_deref() {
            Some(key) => {
                let bound = crypto::aad(&existing.uid, "api_key");
                let cipher =
                    crypto::seal(&state.master_key, &bound, key.as_bytes()).map_err(|e| {
                        AdminError::Internal(format!("cannot seal the upstream key: {e}"))
                    })?;
                (
                    Some(cipher),
                    Some(tail4(key)),
                    Some(crypto::blake3_hex(key)),
                )
            }
            None => (
                existing.api_key_cipher.clone(),
                existing.api_key_last4.clone(),
                existing.api_key_fingerprint.clone(),
            ),
        }
    };

    // Same rule for the static headers: an empty textarea keeps the encrypted
    // set, a non-empty one replaces it (and re-seals every value).
    let extra_headers_json = if input.headers.is_empty() {
        existing.extra_headers_json.clone()
    } else {
        seal_headers(&state, &existing.uid, &input.headers)?
    };

    let result = sqlx::query(
        "UPDATE provider SET name = ?2, display_name = ?3, base_url = ?4, \
                api_key_cipher = ?5, api_key_last4 = ?6, api_key_fingerprint = ?7, \
                extra_headers_json = ?8, updated_at = ?9 \
          WHERE id = ?1 AND archived_at IS NULL",
    )
    .bind(existing.id)
    .bind(&input.name)
    .bind(&input.display_name)
    .bind(&input.base_url)
    .bind(&cipher)
    .bind(&last4)
    .bind(&fingerprint)
    .bind(&extra_headers_json)
    .bind(now_ms())
    .execute(&state.pool)
    .await;

    match result {
        Ok(done) if done.rows_affected() == 0 => Ok(crate::admin::redirect(
            "/providers?err=provider_not_found",
            Vec::new(),
        )),
        Ok(_) => {
            tracing::info!(
                provider_id = existing.id,
                key_replaced = input.api_key.is_some(),
                key_removed = remove_key,
                "provider updated"
            );
            Ok(crate::admin::redirect(
                "/providers?ok=provider_updated",
                Vec::new(),
            ))
        }
        Err(err) if is_unique_violation(&err) => Ok(form_error(
            &state,
            &session,
            Some(&existing),
            form,
            "Tên (slug) này đã được dùng bởi một provider đang hoạt động.".to_string(),
        )
        .await?),
        Err(err) => Err(err.into()),
    }
}

// ---------------------------------------------------------------------------
// POST /providers/{id}/toggle
// ---------------------------------------------------------------------------

async fn toggle(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<IdForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let done = sqlx::query(
        "UPDATE provider SET enabled = 1 - enabled, updated_at = ?2 \
          WHERE id = ?1 AND archived_at IS NULL",
    )
    .bind(id)
    .bind(now_ms())
    .execute(&state.pool)
    .await?;

    if done.rows_affected() == 0 {
        return Err(AdminError::NotFound(
            "Provider không tồn tại hoặc đã bị archive.".to_string(),
        ));
    }
    Ok(crate::admin::redirect(
        "/providers?ok=provider_toggled",
        Vec::new(),
    ))
}

// ---------------------------------------------------------------------------
// POST /providers/{id}/archive
// ---------------------------------------------------------------------------

async fn archive(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<IdForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let row = load_provider(&state, id).await?;

    // AC-5: a provider that still routes live aliases cannot be archived — the
    // client would get `model_not_found` for traffic that used to work.
    if row.live_aliases > 0 {
        return Err(AdminError::BadRequest(format!(
            "Không archive được provider '{}': còn {} alias đang hoạt động trỏ tới nó. \
             Archive các alias đó trước (trang Model alias).",
            row.name, row.live_aliases
        )));
    }

    sqlx::query("UPDATE provider SET archived_at = ?2, updated_at = ?2 WHERE id = ?1")
        .bind(row.id)
        .bind(now_ms())
        .execute(&state.pool)
        .await?;

    tracing::info!(provider_id = row.id, provider = %row.name, "provider archived");
    Ok(crate::admin::redirect(
        "/providers?ok=provider_archived",
        Vec::new(),
    ))
}

// ---------------------------------------------------------------------------
// POST /providers/{id}/test
// ---------------------------------------------------------------------------

/// Result codes of the connectivity probe (`docs/api.md §2`, T2 AC-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeOutcome {
    Ok,
    Unauthorized,
    Unreachable,
}

impl ProbeOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            ProbeOutcome::Ok => "ok",
            ProbeOutcome::Unauthorized => "unauthorized",
            ProbeOutcome::Unreachable => "unreachable",
        }
    }
}

/// Map an upstream `GET {base_url}/models` status to the three documented
/// outcomes.
pub fn classify_probe(status: u16) -> ProbeOutcome {
    match status {
        200..=299 => ProbeOutcome::Ok,
        401 | 403 => ProbeOutcome::Unauthorized,
        _ => ProbeOutcome::Unreachable,
    }
}

async fn test_connectivity(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<IdForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let row = load_provider(&state, id).await?;

    let started = Instant::now();
    let (outcome, detail) = probe_upstream(&state, &row).await;
    let elapsed_ms = started.elapsed().as_millis();

    tracing::info!(
        provider_id = row.id,
        provider = %row.name,
        result = outcome.as_str(),
        elapsed_ms = elapsed_ms as u64,
        "provider connectivity probe"
    );

    // The response carries the outcome and the upstream status only — never the
    // key, never the decrypted headers.
    let (class, label) = match outcome {
        ProbeOutcome::Ok => ("badge ok", "kết nối OK"),
        ProbeOutcome::Unauthorized => ("badge warn", "upstream từ chối key (401/403)"),
        ProbeOutcome::Unreachable => ("badge danger", "không tới được upstream"),
    };
    let html = format!(
        "<span class=\"{class}\" data-result=\"{result}\">{label} · {detail} · {elapsed_ms} ms</span>",
        result = outcome.as_str()
    );

    let mut response = Html(html).into_response();
    if let Ok(value) = axum::http::HeaderValue::from_str(outcome.as_str()) {
        response
            .headers_mut()
            .insert("x-provider-test-result", value);
    }
    Ok(response)
}

async fn probe_upstream(state: &AppState, row: &ProviderRow) -> (ProbeOutcome, String) {
    let mut request = state
        .http
        .get(format!("{}/models", row.base_url))
        .timeout(PROBE_TIMEOUT);

    if let Some(stored) = row.api_key_cipher.as_deref() {
        let bound = crypto::aad(&row.uid, "api_key");
        match crypto::open(&state.master_key, &bound, stored) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(key) => {
                    request = request.bearer_auth(key);
                }
                Err(err) => {
                    tracing::error!(provider_id = row.id, error = %err, "stored upstream key is not UTF-8");
                    return (
                        ProbeOutcome::Unreachable,
                        "không giải mã được key đã lưu".to_string(),
                    );
                }
            },
            Err(err) => {
                tracing::error!(
                    provider_id = row.id,
                    error = %err,
                    "cannot decrypt the stored upstream key (wrong ROUTER_MASTER_KEY?)"
                );
                return (
                    ProbeOutcome::Unreachable,
                    "không giải mã được key đã lưu".to_string(),
                );
            }
        }
    }

    // Static provider headers (OpenRouter attribution, etc.) are sealed per
    // value; a value that cannot be decrypted aborts the probe instead of
    // silently sending a partial header set.
    match decrypt_headers(state, row) {
        Ok(headers) => {
            for (name, value) in headers {
                if let (Ok(name), Ok(value)) = (
                    axum::http::HeaderName::try_from(name.as_str()),
                    axum::http::HeaderValue::from_str(&value),
                ) {
                    request = request.header(name, value);
                }
            }
        }
        Err(detail) => return (ProbeOutcome::Unreachable, detail),
    }

    match request.send().await {
        Ok(response) => {
            let status = response.status().as_u16();
            let outcome = classify_probe(status);
            (outcome, format!("HTTP {status}"))
        }
        Err(err) => {
            let kind = if err.is_timeout() {
                "timeout"
            } else if err.is_connect() {
                "connect"
            } else {
                "request"
            };
            tracing::warn!(provider_id = row.id, error = %err, "provider probe failed");
            (ProbeOutcome::Unreachable, format!("lỗi {kind}"))
        }
    }
}

fn decrypt_headers(state: &AppState, row: &ProviderRow) -> Result<Vec<(String, String)>, String> {
    let sealed: BTreeMap<String, String> =
        serde_json::from_str(&row.extra_headers_json).unwrap_or_default();
    let mut out = Vec::with_capacity(sealed.len());
    for (name, cipher) in sealed {
        let bound = crypto::aad_header(&row.uid, &name);
        let bytes = crypto::open(&state.master_key, &bound, &cipher).map_err(|err| {
            tracing::error!(provider_id = row.id, header = %name, error = %err, "cannot decrypt a static header");
            format!("không giải mã được header {name}")
        })?;
        let value =
            String::from_utf8(bytes).map_err(|_| format!("header {name} không phải UTF-8"))?;
        out.push((name, value));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(name: &str, base_url: &str) -> ProviderForm {
        ProviderForm {
            csrf: "csrf".into(),
            name: name.into(),
            display_name: "Test provider".into(),
            base_url: base_url.into(),
            api_key: "  sk-upstream-test-key-1234  ".into(),
            extra_headers: String::new(),
            remove_key: String::new(),
        }
    }

    #[test]
    fn slug_is_normalised_and_validated() {
        assert_eq!(validate_slug(" DeepSeek ").unwrap(), "deepseek");
        assert_eq!(validate_slug("or-2_x").unwrap(), "or-2_x");
        assert!(validate_slug("").is_err());
        assert!(validate_slug("bad slug").is_err());
        assert!(validate_slug("-leading").is_err());
        assert!(validate_slug(&"a".repeat(41)).is_err());
        assert!(validate_slug("có-dấu").is_err());
    }

    #[test]
    fn base_url_requires_https_unless_allowed() {
        assert_eq!(
            validate_base_url("https://api.deepseek.com/v1/", false).unwrap(),
            "https://api.deepseek.com/v1"
        );
        let err = validate_base_url("http://127.0.0.1:1234/v1", false).unwrap_err();
        assert!(err.contains("http://"), "{err}");
        assert_eq!(
            validate_base_url("http://127.0.0.1:1234/v1", true).unwrap(),
            "http://127.0.0.1:1234/v1"
        );
        assert!(validate_base_url("ftp://example.com", true).is_err());
        assert!(validate_base_url("https://example.com/v1?x=1", false).is_err());
        assert!(validate_base_url("not a url", true).is_err());
        assert!(validate_base_url("  ", true).is_err());
    }

    #[test]
    fn extra_headers_parse_and_reject_bad_input() {
        let parsed = parse_extra_headers(
            "X-Title: llm-router\n\n# comment\nHTTP-Referer: https://example.com\n",
        )
        .unwrap();
        assert_eq!(
            parsed,
            vec![
                ("X-Title".to_string(), "llm-router".to_string()),
                (
                    "HTTP-Referer".to_string(),
                    "https://example.com".to_string()
                ),
            ]
        );
        assert!(parse_extra_headers("no colon here").is_err());
        assert!(parse_extra_headers("X-Title:").is_err());
        assert!(parse_extra_headers("Authorization: Bearer x").is_err());
        assert!(parse_extra_headers("X-A: 1\nx-a: 2").is_err());
        assert!(parse_extra_headers("Bad Name: 1").is_err());
        assert!(parse_extra_headers("X-A: line\nX-B: bad\rvalue").is_err());
    }

    #[test]
    fn provider_form_trims_the_key_and_allows_empty() {
        let mut f = form("ok-provider", "https://example.com/v1");
        let input = validate_provider(&f, false).unwrap();
        assert_eq!(input.api_key.as_deref(), Some("sk-upstream-test-key-1234"));

        f.name = "ollama".into();
        f.api_key = "   ".into();
        let input = validate_provider(&f, false).unwrap();
        assert_eq!(input.api_key, None, "empty key must stay optional");

        f.api_key = "key\nwith-newline".into();
        assert!(validate_provider(&f, false).is_err());
    }

    #[test]
    fn tail4_takes_last_four_chars_safely() {
        assert_eq!(tail4("sk-upstream-test-key-1234"), "1234");
        assert_eq!(tail4("ab"), "ab");
        assert_eq!(tail4(""), "");
    }

    #[test]
    fn probe_classification_matches_the_contract() {
        assert_eq!(classify_probe(200), ProbeOutcome::Ok);
        assert_eq!(classify_probe(204), ProbeOutcome::Ok);
        assert_eq!(classify_probe(401), ProbeOutcome::Unauthorized);
        assert_eq!(classify_probe(403), ProbeOutcome::Unauthorized);
        assert_eq!(classify_probe(404), ProbeOutcome::Unreachable);
        assert_eq!(classify_probe(500), ProbeOutcome::Unreachable);
    }

    #[test]
    fn header_names_are_readable_but_values_are_not_exposed() {
        let row = ProviderRow {
            id: 1,
            uid: "uid".into(),
            name: "p".into(),
            display_name: "P".into(),
            base_url: "https://example.com/v1".into(),
            api_key_cipher: Some("v1:abcdef".into()),
            api_key_last4: Some("9f2c".into()),
            api_key_fingerprint: Some("deadbeef".into()),
            extra_headers_json: r#"{"X-Title":"v1:secret"}"#.into(),
            enabled: 1,
            created_at: 0,
            updated_at: 0,
            live_aliases: 0,
        };
        assert!(row.has_key());
        assert_eq!(row.masked_key(), "…9f2c");
        assert_eq!(row.header_names(), "X-Title");
        assert!(!row.masked_key().contains("abcdef"));
    }
}
