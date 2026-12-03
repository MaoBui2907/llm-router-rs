//! `/sessions` — every open admin session, with a revoke button
//! (`docs/api.md §2`).
//!
//! Revoking is a `DELETE` on the row the auth middleware looks up on **every**
//! request, so the revoked browser gets `302 /login` on its next click instead of
//! keeping access until its TTL runs out. The list shows the stored sha256 of the
//! token, never the token: the hash cannot be replayed as a credential.

use std::collections::HashMap;

use askama::Template;
use axum::extract::{Path, Query, State};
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

async fn sessions_page(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AdminError> {
    let base = Base::load(
        &state,
        &session,
        Nav::Sessions,
        view::flash_from(&query).to_string(),
    )
    .await;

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

    let sessions = rows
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
        .collect();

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
/// and redirects to `/login`; any other revoke returns to the list.
async fn revoke_session(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(token_hash): Path<String>,
    Form(form): Form<RevokeForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;

    let result = sqlx::query("DELETE FROM admin_session WHERE token_hash = ?1")
        .bind(&token_hash)
        .execute(&state.pool)
        .await?;

    if result.rows_affected() == 0 {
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
        return Ok(axum::response::Response::builder()
            .status(axum::http::StatusCode::FOUND)
            .header(axum::http::header::LOCATION, "/login")
            .header(
                axum::http::header::SET_COOKIE,
                crate::admin::cookie(
                    crate::admin::SESSION_COOKIE,
                    "",
                    Some(0),
                    state.config.cookie_secure,
                ),
            )
            .body(axum::body::Body::empty())
            .unwrap_or_else(|_| axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response()));
    }

    Ok(crate::admin::redirect(
        "/sessions?ok=session_revoked",
        Vec::new(),
    ))
}
