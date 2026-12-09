//! `/settings` (`docs/api.md §2`, `docs/schema.md §8`).
//!
//! Edits the three operator knobs in the `setting` table: `site_name`,
//! `warn_ratio_default`, `usage_retention_days`. Nothing is cached at boot — the
//! proxy reads `warn_ratio_default` per request, the CSV/maintenance paths read
//! `usage_retention_days` per run and the layout reads `site_name` per render — so
//! a save is live on the very next request (T6 AC-4).
//!
//! Two answer shapes on the same route (`docs/ui-v2.md §5`): an htmx POST gets
//! the form back (`#settings-form`, `outerHTML`) with either the field errors or
//! the saved values, plus one `HX-Trigger` flash — no page reload, so the cursor
//! stays in the box the operator just typed in. A plain form POST still gets the
//! `302` it always did, and a validation failure still answers `400`.
//!
//! `/sessions` lives in [`crate::admin::sessions`].

use std::collections::HashMap;

use askama::Template;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Form, Router};
use serde::Deserialize;

use crate::admin::view::{self, Base, Nav};
use crate::admin::{AdminError, AdminSession};
use crate::settings::{self, Settings};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().route("/settings", get(settings_page).post(save_settings))
}

// ---------------------------------------------------------------------------
// /settings
// ---------------------------------------------------------------------------

/// Everything the settings form renders. One struct feeds both templates: the
/// page (`settings/form.html`, which pulls in `settings/_form.html`) and the
/// fragment (`settings/_form.html` on its own) that replaces `#settings-form`
/// after an htmx POST. `base` sits next to `view` because `base.html` reads
/// `base.*` directly, including the CSRF token in the form.
pub struct SettingsView {
    pub site_name: String,
    pub warn_ratio_pct: String,
    pub usage_retention_days: String,
    /// Field-level validation errors, keyed for the template.
    pub site_name_error: String,
    pub warn_ratio_error: String,
    pub retention_error: String,
    pub warn_ratio_default_value: i64,
    pub retention_default_value: i64,
}

#[derive(Template)]
#[template(path = "settings/form.html")]
struct SettingsPage {
    base: Base,
    view: SettingsView,
}

#[derive(Template)]
#[template(path = "settings/_form.html")]
struct SettingsForm {
    base: Base,
    view: SettingsView,
}

fn settings_view(settings: &Settings, errors: [String; 3]) -> SettingsView {
    SettingsView {
        site_name: settings.site_name.clone(),
        warn_ratio_pct: settings.warn_ratio_pct.to_string(),
        usage_retention_days: settings.usage_retention_days.to_string(),
        site_name_error: errors[0].clone(),
        warn_ratio_error: errors[1].clone(),
        retention_error: errors[2].clone(),
        warn_ratio_default_value: settings::DEFAULT_WARN_RATIO_PCT,
        retention_default_value: settings::DEFAULT_USAGE_RETENTION_DAYS,
    }
}

async fn settings_page(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AdminError> {
    let settings = settings::load(&state.pool).await?;
    let base = Base::from_settings(&settings, &session, Nav::Settings, view::flash_from(&query));
    let body = SettingsPage {
        view: settings_view(&settings, Default::default()),
        base,
    };
    Ok(Html(body.render()?).into_response())
}

#[derive(Deserialize)]
struct SettingsFormBody {
    #[serde(default)]
    site_name: String,
    #[serde(default)]
    warn_ratio_default: String,
    #[serde(default)]
    usage_retention_days: String,
    #[serde(rename = "_csrf", default)]
    csrf: String,
}

/// `POST /settings`.
///
/// Every field is validated **before** anything is written, so a typo in one box
/// cannot leave the other two saved: the form is re-rendered with the submitted
/// values and per-field messages.
async fn save_settings(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    headers: HeaderMap,
    Form(form): Form<SettingsFormBody>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let htmx = crate::admin::is_htmx(&headers);

    let site_name = settings::parse_site_name(&form.site_name);
    let warn_ratio = settings::parse_warn_ratio(&form.warn_ratio_default);
    let retention = settings::parse_retention_days(&form.usage_retention_days);

    if site_name.is_err() || warn_ratio.is_err() || retention.is_err() {
        let mut current = settings::load(&state.pool).await?;
        // Echo what the operator typed so the bad field stays visible.
        current.site_name = form.site_name.trim().to_string();
        if let Ok(value) = warn_ratio.as_ref() {
            current.warn_ratio_pct = *value;
        }
        if let Ok(value) = retention.as_ref() {
            current.usage_retention_days = *value;
        }
        let base = Base::from_settings(&current, &session, Nav::Settings, view::Flash::NONE);
        let errors = [
            site_name.err().unwrap_or_default(),
            warn_ratio.err().unwrap_or_default(),
            retention.err().unwrap_or_default(),
        ];
        if htmx {
            // 200 on purpose: htmx only swaps a 2xx answer by default, and the
            // errors belong *inside* the form, not in a global banner.
            let fragment = SettingsForm {
                view: settings_view(&current, errors),
                base,
            };
            let message = view::flash_err("settings_invalid").unwrap_or_default();
            return Ok(crate::admin::with_header(
                (StatusCode::OK, Html(fragment.render()?)).into_response(),
                header::HeaderName::from_static("hx-trigger"),
                crate::admin::hx_flash("danger", message),
            ));
        }
        let body = SettingsPage {
            view: settings_view(&current, errors),
            base,
        };
        return Ok((StatusCode::BAD_REQUEST, Html(body.render()?)).into_response());
    }

    let (site_name, warn_ratio, retention) = (
        site_name.unwrap_or_default(),
        warn_ratio.unwrap_or_default(),
        retention.unwrap_or_default(),
    );
    let now = state.now();
    crate::db::put_setting(&state.pool, settings::KEY_SITE_NAME, &site_name, now).await?;
    crate::db::put_setting(
        &state.pool,
        settings::KEY_WARN_RATIO_DEFAULT,
        &warn_ratio.to_string(),
        now,
    )
    .await?;
    crate::db::put_setting(
        &state.pool,
        settings::KEY_USAGE_RETENTION_DAYS,
        &retention.to_string(),
        now,
    )
    .await?;
    // The new retention must be able to run today, not wait for tomorrow.
    crate::db::put_setting(
        &state.pool,
        crate::maintenance::LAST_RETENTION_DAY_KEY,
        "",
        now,
    )
    .await?;

    tracing::info!(
        warn_ratio_pct = warn_ratio,
        usage_retention_days = retention,
        "settings saved"
    );

    if htmx {
        // Re-read the saved settings rather than trusting the form: the fragment
        // must show what the database now holds (defaults applied, trim done).
        let saved = settings::load(&state.pool).await?;
        let base = Base::from_settings(&saved, &session, Nav::Settings, view::Flash::NONE);
        let fragment = SettingsForm {
            view: settings_view(&saved, Default::default()),
            base,
        };
        let message = view::flash_ok("settings_saved").unwrap_or_default();
        return Ok(crate::admin::with_header(
            (StatusCode::OK, Html(fragment.render()?)).into_response(),
            header::HeaderName::from_static("hx-trigger"),
            crate::admin::hx_flash("success", message),
        ));
    }

    Ok(crate::admin::redirect(
        "/settings?ok=settings_saved",
        Vec::new(),
    ))
}
