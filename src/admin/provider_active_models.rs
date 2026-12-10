//! Model được active của một provider — `provider_model` (HYP-429/T1, HYP-430).
//!
//! Đây là **nguồn sự thật duy nhất** cho "provider này đang bật những model nào":
//! dialog Models (T2) và alias form (T3) đọc cùng bảng này, không có bảng model
//! thứ hai ở đâu khác. Lát cắt này chỉ có **dữ liệu + API admin** — chưa có UI.
//!
//! Ba bất biến module này chịu trách nhiệm:
//!
//! * **P1** — chỉ thao tác trên provider **live** (`archived_at IS NULL`).
//!   Provider không tồn tại hoặc đã archive ⇒ `404`, không phải "danh sách rỗng":
//!   rỗng nghĩa là "provider này chưa active model nào", còn 404 nghĩa là "không
//!   có provider đó".
//! * **P2** — không có hai hàng **live** cùng `(provider_id, upstream_model)`.
//!   Tầng HTTP chặn trước (400, message đọc được); partial unique index
//!   `ux_provider_model_live` là hàng phòng thủ thứ hai cho hai tab ghi cùng lúc
//!   và trả **409** — khác hẳn 400, nên test phân biệt được hai đường.
//! * **P3** — response **không bao giờ** chứa key/secret: struct trả ra chỉ có
//!   `id`, `provider_id`, `upstream_model`, `display_name`, `enabled`,
//!   `archived_at`, `created_at`, `updated_at`. Module này không đọc cột nào của
//!   `provider_key` hay `provider.api_key_*`.
//!
//! Route trả **JSON** (không phải fragment HTML): lát này chưa có UI, và hai lát
//! sau dựng fragment bằng chính các hàm `list_models` / `add_model` /
//! `toggle_model` / `archive_model` ở đây. Mọi route nằm sau `require_admin`
//! (`src/admin/mod.rs`) nên thiếu session ⇒ `302 /login`; POST nào cũng kiểm CSRF
//! như mọi route admin khác.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Json, Router};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::admin::{AdminError, AdminSession};
use crate::state::{now_ms, AppState};

/// `display_name` upper bound, characters (`migrations/0006`).
pub const MAX_DISPLAY_NAME_LEN: usize = 100;
/// `upstream_model` upper bound, characters (`migrations/0006`).
pub const MAX_UPSTREAM_MODEL_LEN: usize = 200;

// ---------------------------------------------------------------------------
// Row + view
// ---------------------------------------------------------------------------

/// One `provider_model` row, exactly as stored.
#[derive(Debug, Clone, FromRow)]
pub struct ProviderModel {
    pub id: i64,
    pub provider_id: i64,
    pub upstream_model: String,
    pub display_name: String,
    pub enabled: i64,
    pub archived_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl ProviderModel {
    pub fn enabled(&self) -> bool {
        self.enabled == 1
    }

    pub fn archived(&self) -> bool {
        self.archived_at.is_some()
    }

    /// What the API may show. Secret-free by construction: it is built from
    /// [`ProviderModel`] field by field, not from a row that could carry more.
    pub fn view(&self) -> ProviderModelView {
        ProviderModelView {
            id: self.id,
            provider_id: self.provider_id,
            upstream_model: self.upstream_model.clone(),
            display_name: self.display_name.clone(),
            enabled: self.enabled(),
            archived_at: self.archived_at,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

/// The JSON shape of one model. No key, no ciphertext, no upstream credential.
#[derive(Debug, Clone, Serialize)]
pub struct ProviderModelView {
    pub id: i64,
    pub provider_id: i64,
    pub upstream_model: String,
    pub display_name: String,
    pub enabled: bool,
    pub archived_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

// ---------------------------------------------------------------------------
// Errors (JSON, never HTML — this surface is an API)
// ---------------------------------------------------------------------------

/// Errors of this module, mapped to JSON. `Internal` never leaks its detail.
#[derive(Debug)]
pub enum ModelError {
    BadRequest(String),
    Forbidden(String),
    NotFound(String),
    Conflict(String),
    Internal(String),
}

impl ModelError {
    fn status(&self) -> StatusCode {
        match self {
            ModelError::BadRequest(_) => StatusCode::BAD_REQUEST,
            ModelError::Forbidden(_) => StatusCode::FORBIDDEN,
            ModelError::NotFound(_) => StatusCode::NOT_FOUND,
            ModelError::Conflict(_) => StatusCode::CONFLICT,
            ModelError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn code(&self) -> &'static str {
        match self {
            ModelError::BadRequest(_) => "invalid_request",
            ModelError::Forbidden(_) => "forbidden",
            ModelError::NotFound(_) => "not_found",
            ModelError::Conflict(_) => "duplicate_model",
            ModelError::Internal(_) => "internal_error",
        }
    }

    fn public_message(&self) -> String {
        match self {
            ModelError::BadRequest(m)
            | ModelError::Forbidden(m)
            | ModelError::NotFound(m)
            | ModelError::Conflict(m) => m.clone(),
            ModelError::Internal(_) => {
                "Lỗi hệ thống khi xử lý yêu cầu — chi tiết đã ghi vào log máy chủ.".to_string()
            }
        }
    }
}

impl From<sqlx::Error> for ModelError {
    fn from(err: sqlx::Error) -> Self {
        ModelError::Internal(format!("sqlx: {err}"))
    }
}

impl From<AdminError> for ModelError {
    /// The only `AdminError` this module produces is the CSRF refusal from
    /// [`AdminSession::verify_csrf`]; anything else would be a bug, and an
    /// internal one must not be reported as a 400.
    fn from(err: AdminError) -> Self {
        match err {
            AdminError::Forbidden(message) => ModelError::Forbidden(message),
            AdminError::BadRequest(message) => ModelError::BadRequest(message),
            AdminError::NotFound(message) => ModelError::NotFound(message),
            AdminError::Internal(detail) => ModelError::Internal(detail),
        }
    }
}

impl IntoResponse for ModelError {
    fn into_response(self) -> Response {
        if let ModelError::Internal(detail) = &self {
            tracing::error!(error = %detail, "provider active-model handler failed");
        }
        let body = serde_json::json!({
            "error": {
                "code": self.code(),
                "message": self.public_message(),
            }
        });
        (self.status(), Json(body)).into_response()
    }
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

/// A validated "add model" form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewModelInput {
    pub display_name: String,
    pub upstream_model: String,
}

/// Trim and validate the add-model form.
///
/// Both fields are mandatory: an empty `upstream_model` cannot be sent upstream,
/// and an empty `display_name` would render as a blank row the admin cannot tell
/// apart from another blank row. Lengths are counted in **characters**, the same
/// unit the `CHECK (length(...) <= …)` constraints in `0006` use.
pub fn validate_new_model(
    display_name: &str,
    upstream_model: &str,
) -> Result<NewModelInput, String> {
    let upstream_model = upstream_model.trim();
    if upstream_model.is_empty() {
        return Err("Model upstream không được để trống.".to_string());
    }
    if upstream_model.chars().count() > MAX_UPSTREAM_MODEL_LEN {
        return Err(format!(
            "Model upstream tối đa {MAX_UPSTREAM_MODEL_LEN} ký tự."
        ));
    }
    if upstream_model.chars().any(|c| c.is_control()) {
        return Err(
            "Model upstream chứa ký tự điều khiển — kiểm tra lại khi copy/paste.".to_string(),
        );
    }

    let display_name = display_name.trim();
    if display_name.is_empty() {
        return Err("Tên hiển thị không được để trống.".to_string());
    }
    if display_name.chars().count() > MAX_DISPLAY_NAME_LEN {
        return Err(format!("Tên hiển thị tối đa {MAX_DISPLAY_NAME_LEN} ký tự."));
    }
    if display_name.chars().any(|c| c.is_control()) {
        return Err("Tên hiển thị chứa ký tự điều khiển.".to_string());
    }

    Ok(NewModelInput {
        display_name: display_name.to_string(),
        upstream_model: upstream_model.to_string(),
    })
}

// ---------------------------------------------------------------------------
// Data access
// ---------------------------------------------------------------------------

/// Whether `provider_id` is a live provider row (P1).
pub async fn provider_is_live(state: &AppState, provider_id: i64) -> Result<bool, sqlx::Error> {
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM provider WHERE id = ?1 AND archived_at IS NULL")
            .bind(provider_id)
            .fetch_one(&state.pool)
            .await?;
    Ok(count > 0)
}

/// P1: refuse anything but a live provider, with a 404.
async fn require_live_provider(state: &AppState, provider_id: i64) -> Result<(), ModelError> {
    if provider_is_live(state, provider_id).await? {
        Ok(())
    } else {
        Err(ModelError::NotFound(
            "Provider không tồn tại hoặc đã bị archive.".to_string(),
        ))
    }
}

const SELECT_COLUMNS: &str = "id, provider_id, upstream_model, display_name, enabled, \
                              archived_at, created_at, updated_at";

/// Models of one provider, `(display_name, id)` order so the list the admin sees
/// is stable across reloads. Live rows only unless `include_archived`.
pub async fn list_models(
    state: &AppState,
    provider_id: i64,
    include_archived: bool,
) -> Result<Vec<ProviderModel>, sqlx::Error> {
    let filter = if include_archived {
        "provider_id = ?1"
    } else {
        "provider_id = ?1 AND archived_at IS NULL"
    };
    sqlx::query_as::<_, ProviderModel>(&format!(
        "SELECT {SELECT_COLUMNS} FROM provider_model WHERE {filter} ORDER BY display_name, id"
    ))
    .bind(provider_id)
    .fetch_all(&state.pool)
    .await
}

/// One model of one provider — the scoping is in the WHERE clause, so a model id
/// belonging to another provider cannot be reached through this provider's URL.
pub async fn load_model(
    state: &AppState,
    provider_id: i64,
    model_id: i64,
) -> Result<ProviderModel, ModelError> {
    sqlx::query_as::<_, ProviderModel>(&format!(
        "SELECT {SELECT_COLUMNS} FROM provider_model WHERE id = ?1 AND provider_id = ?2"
    ))
    .bind(model_id)
    .bind(provider_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| {
        ModelError::NotFound("Model này không tồn tại trong provider đang chọn.".to_string())
    })
}

/// Whether a **live** model with this upstream name already exists (P2).
pub async fn live_duplicate_exists(
    state: &AppState,
    provider_id: i64,
    upstream_model: &str,
) -> Result<bool, sqlx::Error> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM provider_model \
          WHERE provider_id = ?1 AND upstream_model = ?2 AND archived_at IS NULL",
    )
    .bind(provider_id)
    .bind(upstream_model)
    .fetch_one(&state.pool)
    .await?;
    Ok(count > 0)
}

/// Add one active model to a provider.
///
/// The duplicate check is done here first so the admin gets a 400 with a usable
/// message; the partial unique index is the second line of defence and answers
/// **409** (two tabs racing on the same model).
pub async fn add_model(
    state: &AppState,
    provider_id: i64,
    input: &NewModelInput,
) -> Result<ProviderModel, ModelError> {
    if live_duplicate_exists(state, provider_id, &input.upstream_model).await? {
        return Err(ModelError::BadRequest(format!(
            "Provider này đã active model '{}' rồi — không thêm lần nữa.",
            input.upstream_model
        )));
    }

    let now = now_ms();
    let inserted = sqlx::query(
        "INSERT INTO provider_model \
            (provider_id, upstream_model, display_name, enabled, created_at, updated_at) \
         VALUES (?1, ?2, ?3, 1, ?4, ?4)",
    )
    .bind(provider_id)
    .bind(&input.upstream_model)
    .bind(&input.display_name)
    .bind(now)
    .execute(&state.pool)
    .await;

    match inserted {
        Ok(done) => {
            let id = done.last_insert_rowid();
            tracing::info!(provider_id, model_id = id, "provider model activated");
            load_model(state, provider_id, id).await
        }
        Err(err) if is_unique_violation(&err) => Err(ModelError::Conflict(format!(
            "Model '{}' vừa được thêm ở tab khác — tải lại danh sách.",
            input.upstream_model
        ))),
        Err(err) => Err(err.into()),
    }
}

/// Flip `enabled` on one live model. Archived rows are terminal (P3 of
/// `provider_keys`: a row that is in the table, listed nowhere and usable by
/// nothing), so toggling one is a 404 rather than a silent resurrection.
pub async fn toggle_model(
    state: &AppState,
    provider_id: i64,
    model_id: i64,
) -> Result<ProviderModel, ModelError> {
    let model = load_model(state, provider_id, model_id).await?;
    if model.archived() {
        return Err(ModelError::NotFound(
            "Model này đã bị gỡ — không bật/tắt được nữa. Thêm lại nếu cần.".to_string(),
        ));
    }
    sqlx::query("UPDATE provider_model SET enabled = 1 - enabled, updated_at = ?2 WHERE id = ?1")
        .bind(model_id)
        .bind(now_ms())
        .execute(&state.pool)
        .await?;
    load_model(state, provider_id, model_id).await
}

/// Archive (gỡ) one model. Archive, not `DELETE`: nothing disappears from the
/// table, so a later alias/usage reference keeps a row to point at.
pub async fn archive_model(
    state: &AppState,
    provider_id: i64,
    model_id: i64,
) -> Result<ProviderModel, ModelError> {
    let model = load_model(state, provider_id, model_id).await?;
    if model.archived() {
        return Err(ModelError::NotFound(
            "Model này đã bị gỡ trước đó.".to_string(),
        ));
    }
    let now = now_ms();
    sqlx::query("UPDATE provider_model SET archived_at = ?2, updated_at = ?2 WHERE id = ?1")
        .bind(model_id)
        .bind(now)
        .execute(&state.pool)
        .await?;
    tracing::info!(provider_id, model_id, "provider model archived");
    load_model(state, provider_id, model_id).await
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .map(|db| db.message().to_ascii_lowercase().contains("unique"))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// HTTP
// ---------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/providers/{id}/active-models", get(list).post(create))
        .route(
            "/providers/{id}/active-models/{model_id}/toggle",
            post(toggle),
        )
        .route(
            "/providers/{id}/active-models/{model_id}/archive",
            post(archive),
        )
}

#[derive(Debug, Deserialize)]
struct NewModelForm {
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    upstream_model: String,
    #[serde(rename = "_csrf", default)]
    csrf: String,
}

#[derive(Debug, Deserialize)]
struct CsrfForm {
    #[serde(rename = "_csrf", default)]
    csrf: String,
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    #[serde(default)]
    archived: Option<String>,
}

/// `GET /providers/{id}/active-models` — live models of one provider.
///
/// `?archived=1` includes archived rows (audit); the default is live only.
async fn list(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<ListQuery>,
) -> Result<Response, ModelError> {
    require_live_provider(&state, id).await?;
    let include_archived = query.archived.as_deref() == Some("1");
    let models = list_models(&state, id, include_archived).await?;
    Ok(Json(serde_json::json!({
        "provider_id": id,
        "models": models.iter().map(ProviderModel::view).collect::<Vec<_>>(),
    }))
    .into_response())
}

/// `POST /providers/{id}/active-models` — activate one model.
async fn create(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<NewModelForm>,
) -> Result<Response, ModelError> {
    session.verify_csrf(&form.csrf)?;
    require_live_provider(&state, id).await?;
    let input = validate_new_model(&form.display_name, &form.upstream_model)
        .map_err(ModelError::BadRequest)?;
    let model = add_model(&state, id, &input).await?;
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({"model": model.view()})),
    )
        .into_response())
}

/// `POST /providers/{id}/active-models/{model_id}/toggle`
async fn toggle(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path((id, model_id)): Path<(i64, i64)>,
    Form(form): Form<CsrfForm>,
) -> Result<Response, ModelError> {
    session.verify_csrf(&form.csrf)?;
    require_live_provider(&state, id).await?;
    let model = toggle_model(&state, id, model_id).await?;
    Ok(Json(serde_json::json!({"model": model.view()})).into_response())
}

/// `POST /providers/{id}/active-models/{model_id}/archive`
async fn archive(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path((id, model_id)): Path<(i64, i64)>,
    Form(form): Form<CsrfForm>,
) -> Result<Response, ModelError> {
    session.verify_csrf(&form.csrf)?;
    require_live_provider(&state, id).await?;
    let model = archive_model(&state, id, model_id).await?;
    Ok(Json(serde_json::json!({"model": model.view()})).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_valid_form_is_trimmed() {
        let input = validate_new_model("  DeepSeek Chat ", "  deepseek-chat  ").unwrap();
        assert_eq!(input.display_name, "DeepSeek Chat");
        assert_eq!(input.upstream_model, "deepseek-chat");
    }

    #[test]
    fn empty_and_oversized_fields_are_refused() {
        assert!(validate_new_model("x", "   ").is_err(), "empty upstream");
        assert!(
            validate_new_model("   ", "deepseek-chat").is_err(),
            "empty name"
        );
        assert!(
            validate_new_model(&"n".repeat(MAX_DISPLAY_NAME_LEN + 1), "m").is_err(),
            "name too long"
        );
        assert!(
            validate_new_model("n", &"m".repeat(MAX_UPSTREAM_MODEL_LEN + 1)).is_err(),
            "upstream too long"
        );
        assert!(
            validate_new_model("n", "m\u{0}del").is_err(),
            "control char"
        );
    }

    #[test]
    fn the_limits_are_counted_in_characters_not_bytes() {
        // 100 multi-byte characters is exactly the ceiling, not over it.
        let name = "à".repeat(MAX_DISPLAY_NAME_LEN);
        assert!(validate_new_model(&name, "m").is_ok());
    }

    #[test]
    fn a_view_carries_no_secret_column() {
        let model = ProviderModel {
            id: 7,
            provider_id: 3,
            upstream_model: "deepseek-chat".to_string(),
            display_name: "DeepSeek Chat".to_string(),
            enabled: 1,
            archived_at: None,
            created_at: 1,
            updated_at: 2,
        };
        let json = serde_json::to_string(&model.view()).unwrap();
        assert!(json.contains("\"enabled\":true"));
        assert!(!json.contains("api_key"));
        assert!(!json.contains("cipher"));
        assert!(!json.contains("secret"));
    }
}
