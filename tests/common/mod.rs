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

    async fn start_config(seed_owner: bool, allow_insecure_upstream: bool) -> Self {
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

        let config = Config::load(&env).expect("valid test config");
        let state = AppState::bootstrap(config).await.expect("boots");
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

    pub async fn post_form(&mut self, path: &str, fields: &[(&str, &str)]) -> Reply {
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
                extra_headers_json, enabled, archived_at \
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
    /// `'bearer'` or `'none'`. A keyless provider (Ollama) has `'none'` and all
    /// three key columns **empty**; the triggers in `migrations/0002_…` refuse
    /// any half-set combination.
    pub auth_kind: String,
    pub api_key_cipher: String,
    pub api_key_last4: String,
    pub api_key_fingerprint: String,
    pub extra_headers_json: String,
    pub enabled: i64,
    pub archived_at: Option<i64>,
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
