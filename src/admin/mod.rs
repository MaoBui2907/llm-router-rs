//! Admin dashboard (`docs/spec.md §3`, `§6.3`, `docs/api.md §2`).
//!
//! T2 delivers the authentication layer and the provider/alias CRUD pages:
//!
//! * `GET/POST /login`, `POST /logout` — argon2id verify, brute-force lockout
//!   (`failed_login_count` + `locked_until`), DB-backed session (`admin_session`)
//!   with a `router_session` cookie (HttpOnly, SameSite=Lax), CSRF double-submit
//!   on **every** POST (`_csrf`), sliding `last_seen_at`.
//! * `/` dashboard shell, `/providers*`, `/models*` — server-rendered askama
//!   templates with htmx vendored in `src/static/` (no CDN, no npm step).
//! * one-time owner bootstrap from `ROUTER_BOOTSTRAP_ADMIN_EMAIL` /
//!   `_PASSWORD`, only while `admin_user` is empty.
//!
//! Every page is rendered from view structs that carry **no** secret material:
//! upstream keys are reduced to their last four characters at query time
//! (`ProviderRow::masked_key`), and the master key never leaves `AppState`.

pub mod dashboard;
pub mod keys;
pub mod models;
pub mod provider_active_models;
pub mod provider_keys;
pub mod provider_models;
pub mod provider_quota;
pub mod providers;
pub mod sessions;
pub mod settings;
pub mod usage;
pub mod view;

use std::sync::Arc;

use askama::Template;
use axum::extract::{Path, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::Deserialize;
use sqlx::FromRow;

use crate::config::var;
use crate::crypto;
use crate::db;
use crate::state::{now_ms, AppState};

pub use view::{Base, Nav};

/// Session cookie name (`docs/api.md §2`).
pub const SESSION_COOKIE: &str = "router_session";
/// Pre-session CSRF cookie used by the login form (double-submit without a
/// session yet).
pub const CSRF_COOKIE: &str = "router_csrf";
/// Failed logins before the account is locked (`§6.3`).
pub const MAX_FAILED_LOGINS: i64 = 5;
/// Lockout duration after [`MAX_FAILED_LOGINS`] failures: 15 minutes.
pub const LOCKOUT_MS: i64 = 15 * 60 * 1_000;
/// Minimum bootstrap password length (`§6.3`: 12 characters).
pub const MIN_ADMIN_PASSWORD_LEN: usize = 12;
/// How often `admin_session.last_seen_at` is rewritten (avoids a WAL write per
/// request while keeping the "open sessions" view useful).
const LAST_SEEN_REFRESH_MS: i64 = 60_000;

/// The authenticated dashboard session, inserted into request extensions by
/// [`require_admin`]. Carries the CSRF secret the rendered forms must echo.
#[derive(Debug, Clone)]
pub struct AdminSession {
    pub token_hash: String,
    pub admin_user_id: i64,
    pub email: String,
    pub role: String,
    pub csrf_token: String,
    pub expires_at: i64,
}

impl AdminSession {
    /// CSRF check for a POSTed form value (`§6.3`). An empty or mismatched token
    /// is a 403 — never a silent pass.
    pub fn verify_csrf(&self, provided: &str) -> Result<(), AdminError> {
        if !view::tokens_equal(&self.csrf_token, provided) {
            return Err(AdminError::Forbidden(
                "CSRF token thiếu hoặc không khớp phiên hiện tại. Tải lại trang rồi thử lại."
                    .to_string(),
            ));
        }
        Ok(())
    }
}

/// Errors the admin handlers return. `Internal` never leaks its detail to the
/// browser; it is logged instead.
#[derive(Debug)]
pub enum AdminError {
    BadRequest(String),
    Forbidden(String),
    NotFound(String),
    Internal(String),
}

impl AdminError {
    fn public_message(&self) -> String {
        match self {
            AdminError::BadRequest(m) | AdminError::Forbidden(m) | AdminError::NotFound(m) => {
                m.clone()
            }
            AdminError::Internal(_) => {
                "Lỗi hệ thống khi xử lý yêu cầu — chi tiết đã ghi vào log máy chủ.".to_string()
            }
        }
    }

    fn status(&self) -> StatusCode {
        match self {
            AdminError::BadRequest(_) => StatusCode::BAD_REQUEST,
            AdminError::Forbidden(_) => StatusCode::FORBIDDEN,
            AdminError::NotFound(_) => StatusCode::NOT_FOUND,
            AdminError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl From<sqlx::Error> for AdminError {
    fn from(err: sqlx::Error) -> Self {
        AdminError::Internal(format!("sqlx: {err}"))
    }
}

impl From<askama::Error> for AdminError {
    fn from(err: askama::Error) -> Self {
        AdminError::Internal(format!("askama: {err}"))
    }
}

#[derive(Template)]
#[template(path = "error.html")]
struct ErrorTemplate {
    status: u16,
    title: &'static str,
    message: String,
    /// The brand line only. The error page is standalone (CTO-Q4 = A): it may
    /// render before any session or DB read succeeds, so it falls back to the
    /// compiled default instead of reading `setting.site_name`.
    site_name: &'static str,
}

impl IntoResponse for AdminError {
    fn into_response(self) -> Response {
        let status = self.status();
        let title = match self {
            AdminError::BadRequest(_) => "Yêu cầu không hợp lệ",
            AdminError::Forbidden(_) => "Bị từ chối",
            AdminError::NotFound(_) => "Không tìm thấy",
            AdminError::Internal(_) => "Lỗi hệ thống",
        };
        if let AdminError::Internal(detail) = &self {
            tracing::error!(error = %detail, "admin handler failed");
        }
        let body = ErrorTemplate {
            status: status.as_u16(),
            title,
            message: self.public_message(),
            site_name: crate::settings::DEFAULT_SITE_NAME,
        };
        match body.render() {
            Ok(html) => (status, Html(html)).into_response(),
            Err(err) => {
                tracing::error!(error = %err, "cannot render the error page");
                (status, "error").into_response()
            }
        }
    }
}

/// Redirect helper. `302 Found` is what `docs/api.md §2` specifies: after a
/// successful POST the browser fetches the target as a GET, so a form cannot be
/// resubmitted by reloading the response.
///
/// It is also the **no-JS** answer: every write action keeps a plain
/// `method="post" action="/…"` form, so a browser without htmx still works.
/// The htmx path answers with a fragment instead (see [`is_htmx`]).
fn redirect(location: &str, cookies: Vec<String>) -> Response {
    let mut response = Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, location)
        .body(axum::body::Body::empty())
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    for cookie in cookies {
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}

// ---------------------------------------------------------------------------
// htmx helpers (one interaction model, `docs/ui-v2.md §5`)
// ---------------------------------------------------------------------------

/// `true` when the request came from htmx (`HX-Request: true`).
///
/// Every write handler branches on this: with htmx it answers a **fragment** so
/// the page keeps its scroll and focus; without it, the same handler falls back
/// to the 302 the tests and a JS-less browser expect. Two callers, one route.
pub(crate) fn is_htmx(headers: &HeaderMap) -> bool {
    headers
        .get("HX-Request")
        .and_then(|value| value.to_str().ok())
        .map(|value| value == "true")
        .unwrap_or(false)
}

/// `HX-Trigger` value carrying one flash message to the page's single region.
///
/// `level` is the Bootstrap alert variant the page should use (`success` /
/// `danger`), so the copy never decides its own colour. The message is JSON
/// escaped — it is always our own copy, never user data.
pub(crate) fn hx_flash(level: &str, text: &str) -> HeaderValue {
    let body = format!(
        "{{\"router:flash\":{{\"text\":\"{}\",\"level\":\"{}\"}}}}",
        json_escape(text),
        json_escape(level)
    );
    HeaderValue::from_str(&body).unwrap_or_else(|_| HeaderValue::from_static("{}"))
}

/// Minimal JSON string escaping, ASCII-only on purpose.
///
/// `HeaderValue::from_str` accepts visible ASCII (plus tab) and nothing else, so
/// an unescaped Vietnamese message would fail to build the header and silently
/// degrade to `{}` — a flash that never shows. Escaping every non-ASCII char as
/// `\uXXXX` keeps the header legal and the JSON still decodes back to the same
/// text in `app.js`.
fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7E => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// Attach one header to an already-built response (`HX-Trigger`, `HX-Redirect`).
pub(crate) fn with_header(
    mut response: Response,
    name: header::HeaderName,
    value: HeaderValue,
) -> Response {
    response.headers_mut().insert(name, value);
    response
}

/// Build one `Set-Cookie` value (no cookie crate: three attributes are all we
/// need, and the header must be exactly what `docs/spec.md §6.3` specifies).
pub(crate) fn cookie(name: &str, value: &str, max_age_secs: Option<i64>, secure: bool) -> String {
    let mut out = format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax");
    if let Some(max_age) = max_age_secs {
        out.push_str(&format!("; Max-Age={max_age}"));
    }
    if secure {
        out.push_str("; Secure");
    }
    out
}

/// Read one cookie from the request headers.
pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| key.trim() == name)
        .map(|(_, value)| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

// ---------------------------------------------------------------------------
// Session middleware
// ---------------------------------------------------------------------------

#[derive(FromRow)]
struct SessionRow {
    token_hash: String,
    admin_user_id: i64,
    csrf_token: String,
    expires_at: i64,
    last_seen_at: i64,
    email: String,
    role: String,
    disabled_at: Option<i64>,
}

/// Reject unauthenticated requests and attach [`AdminSession`] to the request.
///
/// The session is DB-backed, so a revoke (`POST /logout`, `/sessions` in T6) takes
/// effect on the very next request. `expires_at` is enforced in SQL as well as in
/// Rust so a clock skew cannot resurrect an expired row.
async fn require_admin(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    let Some(token) = cookie_value(req.headers(), SESSION_COOKIE) else {
        return redirect("/login", Vec::new());
    };
    let token_hash = crypto::sha256_hex(&token);
    let now = now_ms();

    let row = sqlx::query_as::<_, SessionRow>(
        "SELECT s.token_hash, s.admin_user_id, s.csrf_token, s.expires_at, s.last_seen_at, \
                u.email, u.role, u.disabled_at \
           FROM admin_session s JOIN admin_user u ON u.id = s.admin_user_id \
          WHERE s.token_hash = ?1 AND s.expires_at > ?2",
    )
    .bind(&token_hash)
    .bind(now)
    .fetch_optional(&state.pool)
    .await;

    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => {
            return redirect(
                "/login",
                vec![cookie(
                    SESSION_COOKIE,
                    "",
                    Some(0),
                    state.config.cookie_secure,
                )],
            )
        }
        Err(err) => {
            tracing::error!(error = %err, "cannot read the admin session");
            return (StatusCode::INTERNAL_SERVER_ERROR, "session lookup failed").into_response();
        }
    };

    if row.disabled_at.is_some() {
        // A disabled account must not keep an open session alive.
        if let Err(err) = sqlx::query("DELETE FROM admin_session WHERE token_hash = ?1")
            .bind(&token_hash)
            .execute(&state.pool)
            .await
        {
            tracing::warn!(error = %err, "cannot delete the session of a disabled admin");
        }
        return redirect("/login", Vec::new());
    }

    // Sliding `last_seen_at`: at most one write per minute per session. The
    // throttle is checked here as well as in SQL so a request that does not need
    // the write does not issue the statement at all — the dashboard pages are
    // built to a fixed statement budget (`tests/usage_query_budget.rs`).
    if now.saturating_sub(row.last_seen_at) >= LAST_SEEN_REFRESH_MS {
        if let Err(err) = sqlx::query(
            "UPDATE admin_session SET last_seen_at = ?2 \
              WHERE token_hash = ?1 AND last_seen_at < ?3",
        )
        .bind(&token_hash)
        .bind(now)
        .bind(now - LAST_SEEN_REFRESH_MS)
        .execute(&state.pool)
        .await
        {
            tracing::warn!(error = %err, "cannot refresh admin_session.last_seen_at");
        }
    }

    req.extensions_mut().insert(AdminSession {
        token_hash: row.token_hash,
        admin_user_id: row.admin_user_id,
        email: row.email,
        role: row.role,
        csrf_token: row.csrf_token,
        expires_at: row.expires_at,
    });

    next.run(req).await
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Admin routes. The caller merges this into the application router and supplies
/// the state (see `state::router`).
pub fn router(state: AppState) -> Router<AppState> {
    let protected = Router::new()
        .route("/logout", post(logout))
        .merge(dashboard::routes())
        .merge(providers::routes())
        // HYP-429/T1: JSON surface for "model được active của provider".
        .merge(provider_active_models::routes())
        .merge(models::routes())
        .merge(keys::routes())
        .merge(usage::routes())
        .merge(settings::routes())
        .merge(sessions::routes())
        .route_layer(middleware::from_fn_with_state(state, require_admin));

    Router::new()
        .route("/login", get(login_page).post(login))
        .route("/favicon.ico", get(favicon_ico))
        .route("/static/{*path}", get(static_file))
        .merge(protected)
        // A mistyped admin URL is still an operator looking at the dashboard, so
        // it gets the same error screen as every handler failure instead of
        // axum's bare "404 Not Found" text. Deliberately outside `protected`: a
        // 404 says nothing about whether a session exists, and it must not
        // redirect (a redirect loop is worse than a card).
        .fallback(unknown_route)
}

/// Any URL the admin router does not know. Renders `error.html` with a 404.
///
/// The OpenAI-compatible surface is excluded on purpose: `/v1/*` is an API for
/// clients, so an unknown path there keeps the bare `404` it has always returned
/// instead of an HTML page a client cannot parse.
async fn unknown_route(request: Request) -> Response {
    let path = request.uri().path();
    if path == "/v1" || path.starts_with("/v1/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    AdminError::NotFound("Đường dẫn này không tồn tại trong dashboard quản trị.".to_string())
        .into_response()
}

// ---------------------------------------------------------------------------
// Login / logout
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "login.html")]
struct LoginTemplate {
    site_name: String,
    email: String,
    csrf: String,
    error: String,
}

fn login_page_html(status: StatusCode, error: String, email: &str, csrf: &str) -> Response {
    let body = LoginTemplate {
        site_name: "llm-router".to_string(),
        email: email.to_string(),
        csrf: csrf.to_string(),
        error,
    };
    match body.render() {
        Ok(html) => (status, Html(html)).into_response(),
        Err(err) => {
            tracing::error!(error = %err, "cannot render the login page");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// `GET /login` — issue a fresh pre-session CSRF token as a cookie and echo it in
/// the form (double-submit, so the login POST is also CSRF-protected).
async fn login_page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(token) = cookie_value(&headers, SESSION_COOKIE) {
        if session_is_live(&state, &token).await {
            return redirect("/", Vec::new());
        }
    }
    let csrf = crypto::random_token();
    let mut response = login_page_html(StatusCode::OK, String::new(), "", &csrf);
    if let Ok(value) = HeaderValue::from_str(&cookie(
        CSRF_COOKIE,
        &csrf,
        None,
        state.config.cookie_secure,
    )) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

async fn session_is_live(state: &AppState, token: &str) -> bool {
    let hash = crypto::sha256_hex(token);
    matches!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM admin_session s JOIN admin_user u ON u.id = s.admin_user_id \
              WHERE s.token_hash = ?1 AND s.expires_at > ?2 AND u.disabled_at IS NULL",
        )
        .bind(hash)
        .bind(now_ms())
        .fetch_one(&state.pool)
        .await,
        Ok(count) if count > 0
    )
}

#[derive(Deserialize)]
struct LoginForm {
    #[serde(default)]
    email: String,
    #[serde(default)]
    password: String,
    #[serde(rename = "_csrf", default)]
    csrf: String,
}

#[derive(FromRow)]
struct LoginRow {
    id: i64,
    password_hash: String,
    disabled_at: Option<i64>,
    failed_login_count: i64,
    locked_until: Option<i64>,
}

/// `POST /login`.
async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<LoginForm>,
) -> Response {
    // CSRF double-submit: the hidden field must match the cookie from GET /login.
    let cookie_csrf = cookie_value(&headers, CSRF_COOKIE).unwrap_or_default();
    if !view::tokens_equal(&cookie_csrf, &form.csrf) {
        return login_page_html(
            StatusCode::FORBIDDEN,
            "Phiên đăng nhập đã hết hạn (CSRF không khớp). Tải lại trang /login rồi thử lại."
                .to_string(),
            &form.email,
            &cookie_csrf,
        );
    }

    let email = form.email.trim();
    let now = now_ms();

    let row = sqlx::query_as::<_, LoginRow>(
        "SELECT id, password_hash, disabled_at, failed_login_count, locked_until \
           FROM admin_user WHERE email = ?1",
    )
    .bind(email)
    .fetch_optional(&state.pool)
    .await;

    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => {
            // Same generic message as a wrong password: do not confirm which
            // emails exist. The argon2 cost is paid anyway so timing does not
            // disclose existence either.
            let _ = crypto::verify_secret(DUMMY_PHC, &form.password);
            return login_page_html(
                StatusCode::UNAUTHORIZED,
                "Email hoặc mật khẩu không đúng.".to_string(),
                &form.email,
                &cookie_csrf,
            );
        }
        Err(err) => {
            tracing::error!(error = %err, "cannot read admin_user at login");
            return login_page_html(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Lỗi hệ thống — xem log máy chủ.".to_string(),
                &form.email,
                &cookie_csrf,
            );
        }
    };

    if row.disabled_at.is_some() {
        return login_page_html(
            StatusCode::UNAUTHORIZED,
            "Tài khoản đã bị vô hiệu hoá.".to_string(),
            &form.email,
            &cookie_csrf,
        );
    }

    // Locked accounts are refused **before** the password is checked: a correct
    // password must not shorten or bypass the lockout (T2 AC-1).
    if let Some(locked_until) = row.locked_until {
        if locked_until > now {
            let minutes = ((locked_until - now) as f64 / 60_000.0).ceil() as i64;
            tracing::warn!(admin_user_id = row.id, "login refused: account locked");
            return login_page_html(
                StatusCode::TOO_MANY_REQUESTS,
                format!(
                    "Tài khoản đang tạm khoá sau {MAX_FAILED_LOGINS} lần đăng nhập sai. \
                     Thử lại sau {minutes} phút."
                ),
                &form.email,
                &cookie_csrf,
            );
        }
    }

    if !crypto::verify_secret(&row.password_hash, &form.password) {
        let failed = row.failed_login_count + 1;
        let (count, locked_until) = if failed >= MAX_FAILED_LOGINS {
            (0, Some(now + LOCKOUT_MS))
        } else {
            (failed, None)
        };
        if let Err(err) = sqlx::query(
            "UPDATE admin_user SET failed_login_count = ?2, locked_until = ?3, updated_at = ?4 \
              WHERE id = ?1",
        )
        .bind(row.id)
        .bind(count)
        .bind(locked_until)
        .bind(now)
        .execute(&state.pool)
        .await
        {
            tracing::error!(error = %err, "cannot record a failed login");
        }
        tracing::warn!(
            admin_user_id = row.id,
            failed_count = failed,
            locked = locked_until.is_some(),
            "admin login failed"
        );
        let message = if locked_until.is_some() {
            format!("Sai mật khẩu {MAX_FAILED_LOGINS} lần — tài khoản bị khoá 15 phút.")
        } else {
            format!("Email hoặc mật khẩu không đúng (lần {failed}/{MAX_FAILED_LOGINS}).")
        };
        return login_page_html(StatusCode::UNAUTHORIZED, message, &form.email, &cookie_csrf);
    }

    // Success: reset the counter, mint a session, set the cookie.
    let token = crypto::random_token();
    let csrf = crypto::random_token();
    let ttl_ms = state.config.session_ttl.as_millis() as i64;
    let expires_at = now + ttl_ms;
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.chars().take(200).collect::<String>());

    if let Err(err) = sqlx::query(
        "UPDATE admin_user SET failed_login_count = 0, locked_until = NULL, \
                last_login_at = ?2, updated_at = ?2 WHERE id = ?1",
    )
    .bind(row.id)
    .bind(now)
    .execute(&state.pool)
    .await
    {
        tracing::error!(error = %err, "cannot reset the login counters");
    }

    let insert = sqlx::query(
        "INSERT INTO admin_session \
            (token_hash, admin_user_id, csrf_token, created_at, last_seen_at, expires_at, user_agent, ip) \
         VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6, NULL)",
    )
    .bind(crypto::sha256_hex(&token))
    .bind(row.id)
    .bind(&csrf)
    .bind(now)
    .bind(expires_at)
    .bind(user_agent)
    .execute(&state.pool)
    .await;

    if let Err(err) = insert {
        tracing::error!(error = %err, "cannot create an admin session");
        return login_page_html(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Không tạo được phiên đăng nhập — xem log máy chủ.".to_string(),
            &form.email,
            &cookie_csrf,
        );
    }

    tracing::info!(admin_user_id = row.id, "admin login ok");
    redirect(
        "/",
        vec![
            cookie(
                SESSION_COOKIE,
                &token,
                Some(state.config.session_ttl.as_secs() as i64),
                state.config.cookie_secure,
            ),
            cookie(CSRF_COOKIE, "", Some(0), state.config.cookie_secure),
        ],
    )
}

#[derive(Deserialize)]
struct LogoutForm {
    #[serde(rename = "_csrf", default)]
    csrf: String,
}

/// `POST /logout` — delete this session row and clear the cookie.
async fn logout(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Form(form): Form<LogoutForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    sqlx::query("DELETE FROM admin_session WHERE token_hash = ?1")
        .bind(&session.token_hash)
        .execute(&state.pool)
        .await?;
    Ok(redirect(
        "/login",
        vec![
            cookie(SESSION_COOKIE, "", Some(0), state.config.cookie_secure),
            cookie(CSRF_COOKIE, "", Some(0), state.config.cookie_secure),
        ],
    ))
}

// ---------------------------------------------------------------------------
// Embedded static assets
// ---------------------------------------------------------------------------

/// `GET /static/{path}` — assets are compiled in, so the runtime filesystem can
/// stay read-only (`§8.1`). Only the known front-end files are reachable: no path
/// traversal surface, and nothing outside this match can be served.
///
/// `app.css` was the **legacy** stylesheet. It is deleted (HYP-417 AC-1): the
/// rebuild ships Bootstrap + `theme.css` tokens only, and this match no longer
/// has an `app.css` arm, so `/static/app.css` is a 404 instead of dead CSS.
async fn static_file(Path(path): Path<String>) -> Response {
    let path = path.trim_start_matches('/');
    let (body, content_type): (&[u8], &str) = match path {
        "theme.css" => (
            include_str!("../static/theme.css").as_bytes(),
            "text/css; charset=utf-8",
        ),
        "app.js" => (
            include_str!("../static/app.js").as_bytes(),
            "application/javascript; charset=utf-8",
        ),
        "htmx.min.js" => (
            include_bytes!("../static/htmx.min.js").as_slice(),
            "application/javascript; charset=utf-8",
        ),
        "vendor/bootstrap.min.css" => (
            include_str!("../static/vendor/bootstrap.min.css").as_bytes(),
            "text/css; charset=utf-8",
        ),
        "vendor/bootstrap.bundle.min.js" => (
            include_str!("../static/vendor/bootstrap.bundle.min.js").as_bytes(),
            "application/javascript; charset=utf-8",
        ),
        // Site icons + web manifest (HYP-478): same embedded-only rule, so the
        // dashboard still needs no writable static directory at runtime.
        "favicon.ico" => (
            include_bytes!("../static/favicon.ico").as_slice(),
            "image/x-icon",
        ),
        "favicon.svg" => (
            include_str!("../static/favicon.svg").as_bytes(),
            "image/svg+xml",
        ),
        "apple-touch-icon.png" => (
            include_bytes!("../static/apple-touch-icon.png").as_slice(),
            "image/png",
        ),
        "site.webmanifest" => (
            include_str!("../static/site.webmanifest").as_bytes(),
            "application/manifest+json",
        ),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    embedded_asset(body, content_type)
}

/// `GET /favicon.ico` — browsers ask for this at the origin root even when the
/// `<head>` declares `/static/favicon.ico`; same embedded bytes, no disk read.
async fn favicon_ico() -> Response {
    embedded_asset(include_bytes!("../static/favicon.ico"), "image/x-icon")
}

fn embedded_asset(body: &'static [u8], content_type: &'static str) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        body,
    )
        .into_response()
}

/// A valid argon2id PHC string with the spec parameters, used to spend the same
/// CPU time on an unknown email as on a wrong password.
const DUMMY_PHC: &str = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHR2YWx1ZQ$\
                         zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";

// ---------------------------------------------------------------------------
// One-time owner bootstrap
// ---------------------------------------------------------------------------

/// Seed the first `owner` from the environment **only while `admin_user` is
/// empty** (`§6.3`, `docs/schema.md §1`).
///
/// A password shorter than [`MIN_ADMIN_PASSWORD_LEN`] is a boot failure, not a
/// warning: a weak owner password on a dashboard that holds every upstream key
/// is worse than a container that refuses to start. Neither value is ever
/// logged.
pub async fn bootstrap_owner(state: &AppState) -> anyhow::Result<()> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM admin_user")
        .fetch_one(&state.pool)
        .await
        .map_err(|e| anyhow::anyhow!("cannot count admin_user rows: {e}"))?;

    if count > 0 {
        if state.config.bootstrap_admin_email.is_some() {
            tracing::info!(
                "admin_user is not empty: {var} is ignored (remove it from the environment)",
                var = var::BOOTSTRAP_ADMIN_EMAIL
            );
        }
        return Ok(());
    }

    let (Some(email), Some(password)) = (
        state.config.bootstrap_admin_email.clone(),
        state.config.bootstrap_admin_password.clone(),
    ) else {
        tracing::warn!(
            "no admin account exists and {email_var}/{pw_var} are unset — the dashboard \
             cannot be used until they are set and the process restarts",
            email_var = var::BOOTSTRAP_ADMIN_EMAIL,
            pw_var = var::BOOTSTRAP_ADMIN_PASSWORD
        );
        return Ok(());
    };

    if password.chars().count() < MIN_ADMIN_PASSWORD_LEN {
        anyhow::bail!(
            "{} must be at least {} characters (the value was not logged)",
            var::BOOTSTRAP_ADMIN_PASSWORD,
            MIN_ADMIN_PASSWORD_LEN
        );
    }

    let hash = crypto::hash_secret(&password)
        .map_err(|e| anyhow::anyhow!("cannot hash the bootstrap password: {e}"))?;
    let now = now_ms();

    // `INSERT OR IGNORE` + the unique email index closes the double-boot race:
    // two containers starting together can only create one owner.
    sqlx::query(
        "INSERT OR IGNORE INTO admin_user \
            (email, password_hash, role, failed_login_count, created_at, updated_at) \
         VALUES (?1, ?2, 'owner', 0, ?3, ?3)",
    )
    .bind(&email)
    .bind(&hash)
    .bind(now)
    .execute(&state.pool)
    .await
    .map_err(|e| anyhow::anyhow!("cannot create the bootstrap owner: {e}"))?;

    db::put_setting(&state.pool, "bootstrap_completed", "1", now)
        .await
        .map_err(|e| anyhow::anyhow!("cannot record bootstrap_completed: {e}"))?;

    tracing::warn!(
        email = %email,
        "created the bootstrap owner — remove {email_var} and {pw_var} from the environment",
        email_var = var::BOOTSTRAP_ADMIN_EMAIL,
        pw_var = var::BOOTSTRAP_ADMIN_PASSWORD
    );
    Ok(())
}

/// Helper so handlers can share one Arc of the state in tests.
#[allow(dead_code)]
pub(crate) fn arc_state(state: &AppState) -> Arc<AppState> {
    Arc::new(state.clone())
}
