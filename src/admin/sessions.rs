//! `/sessions` — every open admin session, with a revoke button
//! (`docs/api.md §2`).
//!
//! Revoking is a `DELETE` on the row the auth middleware looks up on **every**
//! request, so the revoked browser gets `302 /login` on its next click instead of
//! keeping access until its TTL runs out. The list shows the stored sha256 of the
//! token, never the token: the hash cannot be replayed as a credential.
//!
//! Two answer shapes on the same route (`docs/ui-v2.md §5`): an htmx POST gets
//! the re-rendered `<table>` back, so the row disappears in place with no page
//! reload, no scroll jump and no lost focus; a plain form POST (no JS) still gets
//! the `302` it always did.

use std::collections::HashMap;

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::Deserialize;
use sqlx::FromRow;

use crate::admin::view::{self, Base, Nav};
use crate::admin::{AdminError, AdminSession};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/sessions", get(sessions_page))
        .route("/sessions/{token_hash}/revoke", post(revoke_session))
}

// ---------------------------------------------------------------------------
// GET /sessions
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "sessions/list.html")]
struct SessionsTemplate {
    base: Base,
    sessions: Vec<SessionView>,
}

/// The swap target: `hx-post … hx-target="#sessions-table" hx-swap="outerHTML"`.
/// Same `base` field so `sessions/table.html` can be `{% include %}`d by the page
/// and rendered on its own by a fragment response.
#[derive(Template)]
#[template(path = "sessions/table.html")]
struct SessionsTableTemplate {
    base: Base,
    sessions: Vec<SessionView>,
}

pub struct SessionView {
    /// Already stored as sha256 hex — never a usable credential.
    pub token_hash: String,
    pub email: String,
    pub role: String,
    pub user_agent: String,
    pub ip: String,
    pub created: String,
    pub last_seen: String,
    pub expires: String,
    pub is_current: bool,
}

#[derive(FromRow)]
struct SessionListRow {
    token_hash: String,
    email: String,
    role: String,
    user_agent: Option<String>,
    ip: Option<String>,
    created_at: i64,
    last_seen_at: i64,
    expires_at: i64,
}

/// Read every live session, newest activity first. Shared by the page and by the
/// fragment the revoke answers with, so both always agree on ordering.
async fn load_sessions(
    state: &AppState,
    session: &AdminSession,
) -> Result<Vec<SessionView>, AdminError> {
    let rows: Vec<SessionListRow> = sqlx::query_as(
        "SELECT s.token_hash, u.email, u.role, s.user_agent, s.ip, s.created_at, \
                s.last_seen_at, s.expires_at \
           FROM admin_session s JOIN admin_user u ON u.id = s.admin_user_id \
          WHERE s.expires_at > ?1 \
          ORDER BY s.last_seen_at DESC",
    )
    .bind(state.now())
    .fetch_all(&state.pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| SessionView {
            is_current: row.token_hash == session.token_hash,
            token_hash: row.token_hash,
            email: row.email,
            role: row.role,
            user_agent: row
                .user_agent
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "—".to_string()),
            ip: row.ip.unwrap_or_else(|| "—".to_string()),
            created: view::format_ms(row.created_at),
            last_seen: view::format_ms(row.last_seen_at),
            expires: view::format_ms(row.expires_at),
        })
        .collect())
}

async fn sessions_page(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AdminError> {
    let base = Base::load(&state, &session, Nav::Sessions, view::flash_from(&query)).await;
    let sessions = load_sessions(&state, &session).await?;
    let body = SessionsTemplate { base, sessions };
    Ok(Html(body.render()?).into_response())
}

#[derive(Deserialize)]
struct RevokeForm {
    #[serde(rename = "_csrf", default)]
    csrf: String,
}

/// `POST /sessions/:token_hash/revoke`.
///
/// Revoking the **current** session is allowed (it is the same thing as logout)
/// and sends the browser to `/login`; any other revoke returns to the list — as a
/// fragment under htmx, as a `302` without it.
async fn revoke_session(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(token_hash): Path<String>,
    headers: HeaderMap,
    Form(form): Form<RevokeForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;

    let result = sqlx::query("DELETE FROM admin_session WHERE token_hash = ?1")
        .bind(&token_hash)
        .execute(&state.pool)
        .await?;

    let htmx = crate::admin::is_htmx(&headers);

    if result.rows_affected() == 0 {
        if htmx {
            // Re-render what is really there: a stale row must not survive a
            // "revoke" that changed nothing.
            let base = Base::load(&state, &session, Nav::Sessions, view::Flash::NONE).await;
            let sessions = load_sessions(&state, &session).await?;
            let body = SessionsTableTemplate { base, sessions };
            let message = view::flash_err("session_not_found").unwrap_or_default();
            return Ok(crate::admin::with_header(
                (StatusCode::OK, Html(body.render()?)).into_response(),
                header::HeaderName::from_static("hx-trigger"),
                crate::admin::hx_flash("danger", message),
            ));
        }
        return Ok(crate::admin::redirect(
            "/sessions?err=session_not_found",
            Vec::new(),
        ));
    }

    tracing::info!(
        revoked_current = token_hash == session.token_hash,
        "admin session revoked"
    );

    if token_hash == session.token_hash {
        let cookie = crate::admin::cookie(
            crate::admin::SESSION_COOKIE,
            "",
            Some(0),
            state.config.cookie_secure,
        );
        let response = Response::builder()
            .status(StatusCode::FOUND)
            .header(header::LOCATION, "/login")
            .header(header::SET_COOKIE, cookie)
            .body(axum::body::Body::empty())
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
        if htmx {
            // A full navigation is the only correct answer here: the session the
            // page is riding on is gone, so there is nothing left to swap.
            return Ok(crate::admin::with_header(
                Response::builder()
                    .status(StatusCode::OK)
                    .body(axum::body::Body::empty())
                    .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
                header::HeaderName::from_static("hx-redirect"),
                header::HeaderValue::from_static("/login"),
            ));
        }
        return Ok(response);
    }

    if htmx {
        let base = Base::load(&state, &session, Nav::Sessions, view::Flash::NONE).await;
        let sessions = load_sessions(&state, &session).await?;
        let body = SessionsTableTemplate { base, sessions };
        let message = view::flash_ok("session_revoked").unwrap_or_default();
        return Ok(crate::admin::with_header(
            (StatusCode::OK, Html(body.render()?)).into_response(),
            header::HeaderName::from_static("hx-trigger"),
            crate::admin::hx_flash("success", message),
        ));
    }

    Ok(crate::admin::redirect(
        "/sessions?ok=session_revoked",
        Vec::new(),
    ))
}
