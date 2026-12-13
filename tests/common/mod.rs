//! Shared harness for the admin-dashboard integration tests.
//!
//! Each test gets a **real** `AppState` on a temporary SQLite file, a real TCP
//! listener running the real router, and a small cookie-aware client. That is the
//! same code path the container runs, so the assertions are about behaviour a
//! reviewer can reproduce in a browser — not about internals.
//!
//! The client does **not** follow redirects: a POST is expected to answer
//! `302 Found`, and silently following it would hide the status code the
//! tests are checking.

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Arc;

use llm_router::clock::FixedClock;
use llm_router::config::Config;
use llm_router::state::{self, AppState};

/// 32 bytes, base64 — a fixture only; never a real credential.
pub const MASTER_KEY: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";
/// Upstream key used by the tests. Deliberately shaped like a real key so the
/// "never appears in HTML/DB" assertions are meaningful.
pub const UPSTREAM_KEY: &str = "sk-upstream-FIXTURE-9f2c1b4a7d3e";
pub const UPSTREAM_KEY_2: &str = "sk-upstream-FIXTURE-SECOND-4a1d8e";
pub const ADMIN_EMAIL: &str = "owner@example.test";
pub const ADMIN_PASSWORD: &str = "correct-horse-battery-staple";

/// A running router on an ephemeral port plus the state behind it.
pub struct Harness {
    pub base: String,
    pub state: AppState,
    dir: tempfile::TempDir,
}

impl Harness {
    /// Boot with a bootstrap owner already seeded.
    pub async fn start() -> Self {
        Self::start_with(true).await
    }

    /// Boot without the bootstrap owner (for the bootstrap-condition tests).
    pub async fn start_with(seed_owner: bool) -> Self {
        Self::start_config(seed_owner, true).await
    }

    /// Boot with an explicit `ROUTER_ALLOW_INSECURE_UPSTREAM` setting, so the
    /// http-vs-https provider rule can be tested in both directions.
    pub async fn start_secure_only() -> Self {
        Self::start_config(true, false).await
    }

    /// Boot with a frozen, movable clock so a test can travel to "tomorrow" or
    /// "next month" without waiting (quota periods, `expires_at`).
    pub async fn start_fixed_clock(clock: Arc<FixedClock>) -> Self {
        Self::start_full(true, true, Some(clock), &[]).await
    }

    /// Boot with extra `ROUTER_*` variables for **this instance only**
    /// (`ROUTER_MAX_ATTEMPTS`, …).
    ///
    /// They go into the harness' own `Config` map rather than `std::env`, so a
    /// test that turns retries off cannot change the settings of a test running
    /// beside it.
    pub async fn start_env(extra: &[(&str, &str)]) -> Self {
        Self::start_full(true, true, None, extra).await
    }

    /// [`Harness::start_env`] and a frozen clock together.
    pub async fn start_fixed_clock_env(clock: Arc<FixedClock>, extra: &[(&str, &str)]) -> Self {
        Self::start_full(true, true, Some(clock), extra).await
    }

    async fn start_config(seed_owner: bool, allow_insecure_upstream: bool) -> Self {
        Self::start_full(seed_owner, allow_insecure_upstream, None, &[]).await
    }

    async fn start_full(
        seed_owner: bool,
        allow_insecure_upstream: bool,
        clock: Option<Arc<FixedClock>>,
        extra: &[(&str, &str)],
    ) -> Self {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let mut env = HashMap::new();
        env.insert("ROUTER_MASTER_KEY".to_string(), MASTER_KEY.to_string());
        env.insert(
            "ROUTER_DB_PATH".to_string(),
            dir.path().join("router.db").display().to_string(),
        );
        if allow_insecure_upstream {
            env.insert(
                "ROUTER_ALLOW_INSECURE_UPSTREAM".to_string(),
                "1".to_string(),
            );
        }
        env.insert("LOG_FORMAT".to_string(), "json".to_string());
        env.insert("RUST_LOG".to_string(), "warn".to_string());
        if seed_owner {
            env.insert(
                "ROUTER_BOOTSTRAP_ADMIN_EMAIL".to_string(),
                ADMIN_EMAIL.to_string(),
            );
            env.insert(
                "ROUTER_BOOTSTRAP_ADMIN_PASSWORD".to_string(),
                ADMIN_PASSWORD.to_string(),
            );
        }

        for (name, value) in extra {
            env.insert((*name).to_string(), (*value).to_string());
        }

        let config = Config::load(&env).expect("valid test config");
        // HYP-381: the harness boots the same router, but with the test acquire
        // budget — a slow runner must not surface as `pool timed out`.
        let state = match clock {
            Some(clock) => {
                AppState::bootstrap_with_tuning(config, clock, llm_router::db::PoolTuning::Test)
                    .await
                    .expect("boots")
            }
            None => AppState::bootstrap_for_test(config).await.expect("boots"),
        };
        if seed_owner {
            llm_router::admin::bootstrap_owner(&state)
                .await
                .expect("seeds the owner");
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("binds an ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        let app = state::router(state.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        Self {
            base: format!("http://{addr}"),
            state,
            dir,
        }
    }

    /// Restart the router against the **same** database file: a fresh `AppState`
    /// and a new listener, the same rows.
    ///
    /// This is what makes "the routing state lives in SQLite, not in RAM" a
    /// testable claim (`docs/routing.md §4`): anything held in a process-local
    /// `Map` — the round-robin cursor, a key cooldown — is gone after this call,
    /// so a following request can only be correct if it reads the rows.
    pub async fn restart(&mut self) {
        self.state.flush_usage().await;

        let mut env = HashMap::new();
        env.insert("ROUTER_MASTER_KEY".to_string(), MASTER_KEY.to_string());
        env.insert(
            "ROUTER_DB_PATH".to_string(),
            self.db_path().display().to_string(),
        );
        env.insert(
            "ROUTER_ALLOW_INSECURE_UPSTREAM".to_string(),
            "1".to_string(),
        );
        env.insert("LOG_FORMAT".to_string(), "json".to_string());
        env.insert("RUST_LOG".to_string(), "warn".to_string());

        let config = Config::load(&env).expect("valid test config");
        let state = AppState::bootstrap_for_test(config).await.expect("boots");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("binds an ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        let app = state::router(state.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        self.base = format!("http://{addr}");
        self.state = state;
    }

    /// Path of the SQLite file (for direct `SELECT` assertions).
    pub fn db_path(&self) -> std::path::PathBuf {
        self.dir.path().join("router.db")
    }

    /// A fresh cookie-aware client (one "browser").
    pub fn client(&self) -> Browser {
        Browser {
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("builds an HTTP client without redirect following"),
            base: self.base.clone(),
            cookies: HashMap::new(),
        }
    }

    /// A client with an authenticated admin session, ready for CSRF-protected
    /// POSTs.
    pub async fn admin(&self) -> Browser {
        let mut browser = self.client();
        browser.login().await;
        browser
    }
}

/// One simulated browser: holds cookies, reports raw status/headers/body.
pub struct Browser {
    http: reqwest::Client,
    base: String,
    cookies: HashMap<String, String>,
}

/// A captured response, so tests can assert on status, headers and body without
/// depending on reqwest's lifetime rules.
pub struct Reply {
    pub status: u16,
    pub location: Option<String>,
    pub headers: HashMap<String, String>,
    pub body: String,
}

impl Reply {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }
}

impl Browser {
    fn store_cookies(&mut self, response: &reqwest::Response) {
        for value in response.headers().get_all(reqwest::header::SET_COOKIE) {
            let Ok(raw) = value.to_str() else { continue };
            let mut parts = raw.split(';');
            let Some(pair) = parts.next() else { continue };
            let Some((name, value)) = pair.split_once('=') else {
                continue;
            };
            let name = name.trim().to_string();
            let value = value.trim().to_string();
            let expires = parts.any(|attr| attr.trim().eq_ignore_ascii_case("max-age=0"));
            if value.is_empty() || expires {
                self.cookies.remove(&name);
            } else {
                self.cookies.insert(name, value);
            }
        }
    }

    /// The `Cookie:` header this browser would send — for tests that open
    /// several connections in parallel instead of going through `post_form`.
    pub fn session_cookie(&self) -> String {
        self.cookie_header().unwrap_or_default()
    }

    fn cookie_header(&self) -> Option<String> {
        if self.cookies.is_empty() {
            return None;
        }
        Some(
            self.cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }

    pub async fn get(&mut self, path: &str) -> Reply {
        let mut request = self.http.get(format!("{}{path}", self.base));
        if let Some(cookies) = self.cookie_header() {
            request = request.header(reqwest::header::COOKIE, cookies);
        }
        let response = request.send().await.expect("GET completes");
        self.reply(response).await
    }

    /// POST a JSON body to the OpenAI-compatible surface, optionally with a
    /// bearer credential.
    pub async fn post_json(&mut self, path: &str, body: &str, bearer: Option<&str>) -> Reply {
        self.post_json_as(path, body, bearer, None, None).await
    }

    /// The same POST with a client-chosen `x-opencode-session` and/or an extra
    /// raw header — for the tests that pin a placeholder the router fills.
    pub async fn post_json_as(
        &mut self,
        path: &str,
        body: &str,
        bearer: Option<&str>,
        session: Option<&str>,
        extra: Option<(&str, &str)>,
    ) -> Reply {
        let mut request = self
            .http
            .post(format!("{}{path}", self.base))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.to_string());
        if let Some(token) = bearer {
            request = request.header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"));
        }
        if let Some(session) = session {
            request = request.header("x-opencode-session", session);
        }
        if let Some((name, value)) = extra {
            request = request.header(name, value);
        }
        if let Some(cookies) = self.cookie_header() {
            request = request.header(reqwest::header::COOKIE, cookies);
        }
        let response = request.send().await.expect("JSON POST completes");
        self.reply(response).await
    }

    /// GET with a client key, for the authenticated proxy surface.
    pub async fn get_with_bearer(&mut self, path: &str, bearer: &str) -> Reply {
        let request = self
            .http
            .get(format!("{}{path}", self.base))
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {bearer}"));
        let response = request.send().await.expect("GET completes");
        self.reply(response).await
    }

    /// POST exact bytes with exact headers — the only way to prove the router
    /// forwards the client body verbatim (T4 AC-1) instead of re-serialising it.
    pub async fn post_raw(&mut self, path: &str, body: Vec<u8>, headers: &[(&str, &str)]) -> Reply {
        let mut request = self.http.post(format!("{}{path}", self.base)).body(body);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = request.send().await.expect("raw POST completes");
        self.reply(response).await
    }

    pub async fn post_form(&mut self, path: &str, fields: &[(&str, &str)]) -> Reply {
        self.post_form_with_headers(path, fields, &[]).await
    }

    /// Form POST with extra request headers — the only way to drive the htmx
    /// branch of a handler (`HX-Request: true`) from a test, and the reason the
    /// two answer shapes can be asserted instead of assumed.
    pub async fn post_form_with_headers(
        &mut self,
        path: &str,
        fields: &[(&str, &str)],
        headers: &[(&str, &str)],
    ) -> Reply {
        let body = fields
            .iter()
            .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        let mut request = self
            .http
            .post(format!("{}{path}", self.base))
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(body);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        if let Some(cookies) = self.cookie_header() {
            request = request.header(reqwest::header::COOKIE, cookies);
        }
        let response = request.send().await.expect("POST completes");
        self.reply(response).await
    }

    async fn reply(&mut self, response: reqwest::Response) -> Reply {
        self.store_cookies(&response);
        let status = response.status().as_u16();
        let mut headers = HashMap::new();
        for (name, value) in response.headers().iter() {
            if let Ok(value) = value.to_str() {
                headers.insert(name.as_str().to_ascii_lowercase(), value.to_string());
            }
        }
        let location = headers.get("location").cloned();
        let body = response.text().await.unwrap_or_default();
        Reply {
            status,
            location,
            headers,
            body,
        }
    }

    /// Read the CSRF token a rendered page embeds in its forms.
    pub async fn csrf(&mut self, path: &str) -> String {
        let reply = self.get(path).await;
        csrf_from_html(&reply.body)
    }

    /// Log in through the real form (GET for the CSRF cookie, then POST).
    pub async fn login(&mut self) -> Reply {
        let page = self.get("/login").await;
        let csrf = csrf_from_html(&page.body);
        self.post_form(
            "/login",
            &[
                ("email", ADMIN_EMAIL),
                ("password", ADMIN_PASSWORD),
                ("_csrf", &csrf),
            ],
        )
        .await
    }

    pub fn has_cookie(&self, name: &str) -> bool {
        self.cookies.contains_key(name)
    }

    /// Read a cookie value (session token assertions).
    pub fn cookies_get(&self, name: &str) -> Option<String> {
        self.cookies.get(name).cloned()
    }

    /// Force a cookie, to replay a value the server should reject.
    pub fn set_cookie(&mut self, name: &str, value: &str) {
        self.cookies.insert(name.to_string(), value.to_string());
    }
}

/// Extract `name="_csrf" value="…"` from a page.
pub fn csrf_from_html(html: &str) -> String {
    let marker = "name=\"_csrf\"";
    let Some(start) = html.find(marker) else {
        return String::new();
    };
    let rest = &html[start + marker.len()..];
    let Some(value_start) = rest.find("value=\"") else {
        return String::new();
    };
    let rest = &rest[value_start + "value=\"".len()..];
    match rest.find('"') {
        Some(end) => rest[..end].to_string(),
        None => String::new(),
    }
}

/// Minimal `application/x-www-form-urlencoded` encoder (the tests avoid a
/// dependency for four characters).
fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Read one provider row straight from SQLite, for the "what is actually stored"
/// assertions (AC-3, AC-4).
pub async fn provider_row(state: &AppState, name: &str) -> ProviderSnapshot {
    sqlx::query_as::<_, ProviderSnapshot>(
        "SELECT id, uid, auth_kind, api_key_cipher, api_key_last4, api_key_fingerprint, \
                extra_headers_json, enabled, archived_at, supports_llm, supports_decision \
           FROM provider WHERE name = ?1 ORDER BY id DESC LIMIT 1",
    )
    .bind(name)
    .fetch_one(&state.pool)
    .await
    .expect("provider row exists")
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ProviderSnapshot {
    pub id: i64,
    pub uid: String,
    /// `'bearer'` or `'none'`. A keyless provider (`auth_kind='none'`) has no
    /// pool at all.
    pub auth_kind: String,
    /// Always empty after `0003`: the three key columns survive as dormant
    /// `NOT NULL DEFAULT ''` columns that the B2 triggers keep blank, and the
    /// credential itself lives in `provider_key` ([`key_snapshot`]).
    pub api_key_cipher: String,
    pub api_key_last4: String,
    pub api_key_fingerprint: String,
    pub extra_headers_json: String,
    pub enabled: i64,
    pub archived_at: Option<i64>,
    /// `0005`: which plane(s) this provider serves. `(1,0)` = LLM only,
    /// `(0,1)` = decision only, `(1,1)` = both.
    pub supports_llm: i64,
    pub supports_decision: i64,
}

/// One row of a provider's key pool, with the ciphertext, for the at-rest
/// assertions that used to read the provider row (T8).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct KeySnapshot {
    pub id: i64,
    pub uid: String,
    pub label: String,
    pub api_key_cipher: String,
    pub api_key_last4: String,
    pub api_key_fingerprint: String,
    pub aad_kind: String,
    pub priority: i64,
    pub enabled: i64,
    pub archived_at: Option<i64>,
    pub last_error_code: Option<String>,
}

/// The live key the pool would hand out first: `(priority, id)` smallest among
/// live, enabled rows.
pub async fn key_snapshot(state: &AppState, provider_name: &str) -> KeySnapshot {
    sqlx::query_as::<_, KeySnapshot>(
        "SELECT k.id, k.uid, k.label, k.api_key_cipher, k.api_key_last4, \
                k.api_key_fingerprint, k.aad_kind, k.priority, k.enabled, \
                k.archived_at, k.last_error_code \
           FROM provider_key k JOIN provider p ON p.id = k.provider_id \
          WHERE p.name = ?1 AND k.enabled = 1 AND k.archived_at IS NULL \
          ORDER BY k.priority, k.id LIMIT 1",
    )
    .bind(provider_name)
    .fetch_one(&state.pool)
    .await
    .expect("the provider has a live key")
}

/// Total pool rows, including archived ones.
pub async fn key_count(state: &AppState, provider_name: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM provider_key k JOIN provider p ON p.id = k.provider_id \
          WHERE p.name = ?1",
    )
    .bind(provider_name)
    .fetch_one(&state.pool)
    .await
    .expect("counts the pool")
}

/// The `admin_user` row, for direct lockout assertions.
pub async fn admin_row(state: &AppState) -> (i64, Option<i64>) {
    sqlx::query_as::<_, (i64, Option<i64>)>(
        "SELECT failed_login_count, locked_until FROM admin_user \
          WHERE email = ?1",
    )
    .bind(ADMIN_EMAIL)
    .fetch_one(&state.pool)
    .await
    .expect("admin row exists")
}

/// Arc helper kept so future tests can share one state.
pub fn shared(state: &AppState) -> Arc<AppState> {
    Arc::new(state.clone())
}

// ---------------------------------------------------------------------------
// T3 helpers: client keys, providers/aliases pointing at a wiremock upstream
// ---------------------------------------------------------------------------

/// Everything the key form needs, with the schema defaults filled in.
pub struct KeyFields {
    pub label: String,
    pub period: String,
    pub quota_limit: String,
    pub warn_ratio_pct: String,
    pub rpm_limit: String,
    pub expires_at: String,
}

impl Default for KeyFields {
    fn default() -> Self {
        Self {
            label: "laptop".to_string(),
            period: "month".to_string(),
            quota_limit: String::new(),
            warn_ratio_pct: "80".to_string(),
            rpm_limit: String::new(),
            expires_at: String::new(),
        }
    }
}

impl KeyFields {
    pub fn label(mut self, label: &str) -> Self {
        self.label = label.to_string();
        self
    }
    pub fn period(mut self, period: &str) -> Self {
        self.period = period.to_string();
        self
    }
    pub fn quota(mut self, micro_usd: i64) -> Self {
        self.quota_limit = micro_usd.to_string();
        self
    }
    pub fn rpm(mut self, rpm: i64) -> Self {
        self.rpm_limit = rpm.to_string();
        self
    }
    pub fn warn(mut self, pct: i64) -> Self {
        self.warn_ratio_pct = pct.to_string();
        self
    }
    pub fn expires(mut self, value: &str) -> Self {
        self.expires_at = value.to_string();
        self
    }
    fn fields(&self) -> Vec<(&str, &str)> {
        vec![
            ("label", self.label.as_str()),
            ("quota_period", self.period.as_str()),
            ("quota_limit", self.quota_limit.as_str()),
            ("warn_ratio_pct", self.warn_ratio_pct.as_str()),
            ("rpm_limit", self.rpm_limit.as_str()),
            ("expires_at", self.expires_at.as_str()),
        ]
    }
}

impl Harness {
    /// Create a client key through the real form and read its one-time plaintext.
    ///
    /// Returns `(plaintext, key_row_id)`.
    pub async fn create_key(&self, browser: &mut Browser, fields: &KeyFields) -> (String, i64) {
        let csrf = browser.csrf("/keys/new").await;
        let mut form = fields.fields();
        form.push(("_csrf", csrf.as_str()));
        let reply = browser.post_form("/keys", &form).await;
        assert_eq!(
            reply.status, 303,
            "key create must redirect: {}",
            reply.body
        );
        let location = reply.location.clone().expect("redirect location");
        assert!(
            location.starts_with("/keys/reveal/"),
            "the plaintext is handed out through a one-time reveal page, got {location}"
        );

        let page = browser.get(&location).await;
        assert_eq!(page.status, 200, "reveal page: {}", page.body);
        let plaintext = input_value_by_id(&page.body, "plaintext-key")
            .expect("the reveal page carries the plaintext exactly once");

        let key_row_id: i64 = sqlx::query_scalar(
            "SELECT id FROM client_key WHERE label = ?1 ORDER BY id DESC LIMIT 1",
        )
        .bind(&fields.label)
        .fetch_one(&self.state.pool)
        .await
        .expect("the key row exists");
        (plaintext, key_row_id)
    }

    /// Update an existing key through the form (period, limits, expiry…).
    pub async fn update_key(
        &self,
        browser: &mut Browser,
        key_row_id: i64,
        fields: &KeyFields,
    ) -> Reply {
        let csrf = browser.csrf(&format!("/keys/{key_row_id}")).await;
        let mut form = fields.fields();
        form.push(("_csrf", csrf.as_str()));
        browser
            .post_form(&format!("/keys/{key_row_id}"), &form)
            .await
    }

    /// Create a provider whose `base_url` is the wiremock server's `/v1`.
    pub async fn create_provider(
        &self,
        browser: &mut Browser,
        name: &str,
        base_url: &str,
        api_key: &str,
    ) -> i64 {
        let csrf = browser.csrf("/providers/new").await;
        let reply = browser
            .post_form(
                "/providers",
                &[
                    ("name", name),
                    ("display_name", name),
                    ("base_url", base_url),
                    ("api_key", api_key),
                    ("extra_headers", ""),
                    ("_csrf", &csrf),
                ],
            )
            .await;
        // Stage 3 keeps the form pages a redirect (built inline, no `?open=`):
        // 303 is the same contract, just the see-other spelling.
        assert_eq!(reply.status, 303, "provider create: {}", reply.body);
        sqlx::query_scalar("SELECT id FROM provider WHERE name = ?1 ORDER BY id DESC LIMIT 1")
            .bind(name)
            .fetch_one(&self.state.pool)
            .await
            .expect("the provider row exists")
    }

    /// Create a model alias pointing at `provider_id` (`plane='llm'`).
    #[allow(clippy::too_many_arguments)]
    pub async fn create_alias(
        &self,
        browser: &mut Browser,
        alias: &str,
        provider_id: i64,
        upstream_model: &str,
        price_in: i64,
        price_cached_in: Option<i64>,
        price_out: i64,
    ) -> Reply {
        self.create_alias_on(
            browser,
            "llm",
            alias,
            provider_id,
            upstream_model,
            price_in,
            price_cached_in,
            price_out,
        )
        .await
    }

    /// Create a model alias on an explicit plane (`llm` / `decision`, `0005`).
    ///
    /// The plane is a **form field** since HYP-412, so a decision alias is created
    /// through the same page as an LLM one — there is no second flow.
    ///
    /// The model is activated first (`HYP-429/T3`): the alias form only accepts a
    /// model the provider has active, so this mirrors what an operator does in the
    /// provider dialog before configuring an alias.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_alias_on(
        &self,
        browser: &mut Browser,
        plane: &str,
        alias: &str,
        provider_id: i64,
        upstream_model: &str,
        price_in: i64,
        price_cached_in: Option<i64>,
        price_out: i64,
    ) -> Reply {
        self.activate_model(provider_id, upstream_model).await;
        let csrf = browser.csrf("/models/new").await;
        let provider_id = provider_id.to_string();
        let price_in = price_in.to_string();
        let price_cached_in = price_cached_in.map(|v| v.to_string()).unwrap_or_default();
        let price_out = price_out.to_string();
        browser
            .post_form(
                "/models",
                &[
                    ("alias", alias),
                    ("plane", plane),
                    ("provider_id", &provider_id),
                    ("upstream_model", upstream_model),
                    ("price_in", &price_in),
                    ("price_cached_in", &price_cached_in),
                    ("price_out", &price_out),
                    ("context_window", ""),
                    ("_csrf", &csrf),
                ],
            )
            .await
    }

    /// Activate `upstream_model` on `provider_id`, the way the provider dialog does
    /// (`provider_model`, HYP-429/T1). An alias may only point at an active model
    /// (`HYP-429/T3`), so any fixture that creates one has to declare its model
    /// first — free text is refused by the server, not only hidden in the UI.
    pub async fn activate_model(&self, provider_id: i64, upstream_model: &str) {
        sqlx::query(
            "INSERT OR IGNORE INTO provider_model \
                (provider_id, upstream_model, display_name, enabled, created_at, updated_at) \
             VALUES (?1, ?2, ?2, 1, ?3, ?3)",
        )
        .bind(provider_id)
        .bind(upstream_model)
        .bind(llm_router::state::now_ms())
        .execute(&self.state.pool)
        .await
        .expect("provider_model insert");
    }

    /// Create a provider whose capability is exactly `capabilities`.
    ///
    /// `POST /providers` takes the two toggles plus the `capabilities_posted`
    /// marker (`0005`, HYP-412): a body without the marker keeps the preset default,
    /// which is right for old clients and wrong for a test that wants
    /// "decision only" on a hand-written upstream.
    pub async fn create_provider_with_capabilities(
        &self,
        browser: &mut Browser,
        name: &str,
        base_url: &str,
        api_key: &str,
        llm: bool,
        decision: bool,
    ) -> i64 {
        let csrf = browser.csrf("/providers/new").await;
        let llm_flag = if llm { "1" } else { "" };
        let decision_flag = if decision { "1" } else { "" };
        let reply = browser
            .post_form(
                "/providers",
                &[
                    ("name", name),
                    ("display_name", name),
                    ("base_url", base_url),
                    ("api_key", api_key),
                    ("extra_headers", ""),
                    ("capabilities_posted", "1"),
                    ("supports_llm", llm_flag),
                    ("supports_decision", decision_flag),
                    ("_csrf", &csrf),
                ],
            )
            .await;
        // Stage 3 keeps the form pages a redirect (built inline, no `?open=`):
        // 303 is the same contract, just the see-other spelling.
        assert_eq!(
            reply.status, 303,
            "provider create (llm={llm}, decision={decision}): {}",
            reply.body
        );
        sqlx::query_scalar("SELECT id FROM provider WHERE name = ?1 ORDER BY id DESC LIMIT 1")
            .bind(name)
            .fetch_one(&self.state.pool)
            .await
            .expect("the provider row exists")
    }

    /// Current `quota_window` row of a key for the period kind that covers `now`.
    pub async fn window(&self, client_key_id: i64, period_kind: &str) -> Option<WindowSnapshot> {
        sqlx::query_as::<_, WindowSnapshot>(
            "SELECT period_kind, period_start, period_end, used_micro_usd, pending_micro_usd, \
                    used_tokens, used_requests, warned_at \
               FROM quota_window WHERE client_key_id = ?1 AND period_kind = ?2 \
              ORDER BY period_start DESC LIMIT 1",
        )
        .bind(client_key_id)
        .bind(period_kind)
        .fetch_optional(&self.state.pool)
        .await
        .expect("quota_window query runs")
    }

    /// Every `quota_window` row of a key, oldest first.
    pub async fn windows(&self, client_key_id: i64) -> Vec<WindowSnapshot> {
        sqlx::query_as::<_, WindowSnapshot>(
            "SELECT period_kind, period_start, period_end, used_micro_usd, pending_micro_usd, \
                    used_tokens, used_requests, warned_at \
               FROM quota_window WHERE client_key_id = ?1 ORDER BY period_start, period_kind",
        )
        .bind(client_key_id)
        .fetch_all(&self.state.pool)
        .await
        .expect("quota_window query runs")
    }

    /// Wait for the batched writer to commit, then read every `usage_log` row
    /// (oldest first). T4 (`docs/spec.md §7.3`) writes asynchronously, so a test
    /// that asserts on the table must flush first.
    pub async fn usage_rows(&self) -> Vec<UsageSnapshot> {
        self.state.flush_usage().await;
        sqlx::query_as::<_, UsageSnapshot>(
            "SELECT request_id, ts, client_key_id, key_label, model_alias_id, alias, \
                    provider_id, provider_name, upstream_model, status_code, outcome, stream, \
                    prompt_tokens, completion_tokens, cached_tokens, total_tokens, \
                    price_in_snapshot, price_cached_in_snapshot, price_out_snapshot, \
                    cost_micro_usd, latency_ms, ttft_ms, usage_source, error_code, \
                    upstream_request_id, \
                    provider_key_id, provider_key_hint, model_alias_target_id, \
                    attempt_count, attempt_trail, upstream_cost_micro_usd, \
                    upstream_list_cost_micro_usd, upstream_allowance_micro_usd, \
                    upstream_billing_source \
               FROM usage_log ORDER BY id",
        )
        .fetch_all(&self.state.pool)
        .await
        .expect("usage_log query runs")
    }

    /// The `client_key` row as stored (never contains the plaintext secret).
    pub async fn key_row(&self, client_key_id: i64) -> ClientKeySnapshot {
        sqlx::query_as::<_, ClientKeySnapshot>(
            "SELECT id, key_id, label, secret_hash, hint, auth_version, quota_period, \
                    quota_limit_micro_usd, warn_ratio_pct, rpm_limit, expires_at, revoked_at, \
                    last_used_at \
               FROM client_key WHERE id = ?1",
        )
        .bind(client_key_id)
        .fetch_one(&self.state.pool)
        .await
        .expect("the key row exists")
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct WindowSnapshot {
    pub period_kind: String,
    pub period_start: i64,
    pub period_end: i64,
    pub used_micro_usd: i64,
    pub pending_micro_usd: i64,
    pub used_tokens: i64,
    pub used_requests: i64,
    pub warned_at: Option<i64>,
}

/// One `usage_log` row (`docs/schema.md §7`).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct UsageSnapshot {
    pub request_id: String,
    pub ts: i64,
    pub client_key_id: Option<i64>,
    pub key_label: Option<String>,
    pub model_alias_id: Option<i64>,
    pub alias: Option<String>,
    pub provider_id: Option<i64>,
    pub provider_name: Option<String>,
    pub upstream_model: Option<String>,
    pub status_code: i64,
    pub outcome: String,
    pub stream: i64,
    pub prompt_tokens: Option<i64>,
    pub completion_tokens: Option<i64>,
    pub cached_tokens: Option<i64>,
    pub total_tokens: Option<i64>,
    pub price_in_snapshot: Option<i64>,
    pub price_cached_in_snapshot: Option<i64>,
    pub price_out_snapshot: Option<i64>,
    pub cost_micro_usd: i64,
    pub latency_ms: i64,
    pub ttft_ms: Option<i64>,
    pub usage_source: String,
    pub error_code: Option<String>,
    pub upstream_request_id: Option<String>,
    /// T10: which pool key served (or last failed), and how many attempts it took.
    pub provider_key_id: Option<i64>,
    pub provider_key_hint: Option<String>,
    pub model_alias_target_id: Option<i64>,
    pub attempt_count: i64,
    pub attempt_trail: Option<String>,
    /// HYP-464: what the upstream said it billed; all NULL when it said nothing.
    pub upstream_cost_micro_usd: Option<i64>,
    pub upstream_list_cost_micro_usd: Option<i64>,
    pub upstream_allowance_micro_usd: Option<i64>,
    pub upstream_billing_source: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ClientKeySnapshot {
    pub id: i64,
    pub key_id: String,
    pub label: String,
    pub secret_hash: String,
    pub hint: String,
    pub auth_version: i64,
    pub quota_period: String,
    pub quota_limit_micro_usd: Option<i64>,
    pub warn_ratio_pct: i64,
    pub rpm_limit: Option<i64>,
    pub expires_at: Option<i64>,
    pub revoked_at: Option<i64>,
    pub last_used_at: Option<i64>,
}

/// Read the `value` of an `<input id="…">`.
pub fn input_value_by_id(html: &str, id: &str) -> Option<String> {
    let marker = format!("id=\"{id}\"");
    let start = html.find(&marker)?;
    let rest = &html[start..];
    let value_at = rest.find("value=\"")? + "value=\"".len();
    let rest = &rest[value_at..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}
