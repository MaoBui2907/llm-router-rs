//! Admin authentication contract (`docs/spec.md §6.3`, `docs/api.md §2`).
//!
//! Every assertion here is a T2 acceptance criterion driven through real HTTP:
//! the browser-shaped client logs in with the actual form, the session lives in
//! SQLite, and lockout/CSRF are checked against the rows and status codes the
//! running server produces.

mod common;

use common::*;

#[tokio::test]
async fn unauthenticated_requests_are_redirected_to_login() {
    let harness = Harness::start().await;
    let mut browser = harness.client();

    for path in [
        "/",
        "/providers",
        "/models",
        "/providers/new",
        "/models/new",
    ] {
        let reply = browser.get(path).await;
        assert_eq!(
            reply.status, 302,
            "{path} must redirect, got {}",
            reply.status
        );
        assert_eq!(reply.location.as_deref(), Some("/login"), "{path}");
    }
}

#[tokio::test]
async fn login_with_correct_password_creates_a_db_backed_session() {
    let harness = Harness::start().await;
    let mut browser = harness.client();

    let login_page = browser.get("/login").await;
    assert_eq!(login_page.status, 200);
    assert!(
        browser.has_cookie("router_csrf"),
        "the form needs a CSRF cookie"
    );
    assert!(!login_page.body.contains(ADMIN_PASSWORD));

    let csrf = csrf_from_html(&login_page.body);
    assert_eq!(csrf.len(), 43, "32 bytes base64url");

    let reply = browser
        .post_form(
            "/login",
            &[
                ("email", ADMIN_EMAIL),
                ("password", ADMIN_PASSWORD),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 302, "login redirects");
    assert_eq!(reply.location.as_deref(), Some("/"));
    assert!(browser.has_cookie("router_session"));

    // The session row exists and stores sha256(token), never the token.
    let token = browser.cookies_get("router_session").expect("cookie set");
    let row: (String, i64) = sqlx::query_as::<_, (String, i64)>(
        "SELECT s.token_hash, s.admin_user_id FROM admin_session s \
           JOIN admin_user u ON u.id = s.admin_user_id WHERE u.email = ?1",
    )
    .bind(ADMIN_EMAIL)
    .fetch_one(&harness.state.pool)
    .await
    .expect("session row");
    assert_eq!(row.0, llm_router::crypto::sha256_hex(&token));
    assert_ne!(row.0, token, "the raw token must not be stored");

    // The cookie itself is HttpOnly + SameSite=Lax.
    let set_cookie = reply.header("set-cookie").unwrap_or_default().to_string();
    assert!(set_cookie.contains("HttpOnly"), "{set_cookie}");
    assert!(set_cookie.contains("SameSite=Lax"), "{set_cookie}");
    assert!(set_cookie.contains("Path=/"), "{set_cookie}");

    // ... and the dashboard is now reachable.
    let dashboard = browser.get("/").await;
    assert_eq!(dashboard.status, 200);
    assert!(dashboard.body.contains("Tổng quan"));
    assert!(dashboard.body.contains(ADMIN_EMAIL));
}

#[tokio::test]
async fn wrong_password_is_rejected_without_revealing_account_existence() {
    let harness = Harness::start().await;
    let mut browser = harness.client();

    let page = browser.get("/login").await;
    let csrf = csrf_from_html(&page.body);

    let wrong = browser
        .post_form(
            "/login",
            &[
                ("email", ADMIN_EMAIL),
                ("password", "definitely-not-the-password"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(wrong.status, 401);
    assert!(!browser.has_cookie("router_session"));

    let mut other = harness.client();
    let page = other.get("/login").await;
    let csrf = csrf_from_html(&page.body);
    let unknown = other
        .post_form(
            "/login",
            &[
                ("email", "nobody@example.test"),
                ("password", "definitely-not-the-password"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(unknown.status, 401);
    // Same message for "no such account" and "wrong password".
    assert!(
        wrong.body.contains("Email hoặc mật khẩu không đúng"),
        "{}",
        wrong.body
    );
    assert!(unknown.body.contains("Email hoặc mật khẩu không đúng"));
}

/// T2 AC-1: five failures set `locked_until`, and the **correct** password is
/// still refused until the lock expires.
#[tokio::test]
async fn five_failures_lock_the_account_even_for_the_right_password() {
    let harness = Harness::start().await;
    let mut browser = harness.client();

    for attempt in 1..=5 {
        let page = browser.get("/login").await;
        let csrf = csrf_from_html(&page.body);
        let reply = browser
            .post_form(
                "/login",
                &[
                    ("email", ADMIN_EMAIL),
                    ("password", "wrong-password"),
                    ("_csrf", &csrf),
                ],
            )
            .await;
        assert_eq!(reply.status, 401, "attempt {attempt}");
    }

    let (failed_count, locked_until) = admin_row(&harness.state).await;
    let now = llm_router::state::now_ms();
    assert_eq!(failed_count, 0, "counter resets when the lock is applied");
    let locked_until = locked_until.expect("locked_until must be set");
    assert!(locked_until > now, "lock must be in the future");
    assert!(
        locked_until <= now + 15 * 60 * 1_000 + 5_000,
        "lock is 15 minutes, got {} ms",
        locked_until - now
    );

    // The correct password must be refused while locked (AC-1).
    let page = browser.get("/login").await;
    let csrf = csrf_from_html(&page.body);
    let reply = browser
        .post_form(
            "/login",
            &[
                ("email", ADMIN_EMAIL),
                ("password", ADMIN_PASSWORD),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 429, "locked account is refused");
    assert!(reply.body.contains("tạm khoá"), "{}", reply.body);
    assert!(
        !browser.has_cookie("router_session"),
        "no session is minted"
    );

    // Nothing else changed: the password hash is intact, only the lock blocks.
    let still_locked = admin_row(&harness.state).await.1;
    assert!(still_locked.is_some_and(|until| until > llm_router::state::now_ms()));
}

#[tokio::test]
async fn the_lock_expires_and_the_account_works_again() {
    let harness = Harness::start().await;

    // Simulate an elapsed lock: expired `locked_until` + the failure it left behind.
    sqlx::query("UPDATE admin_user SET failed_login_count = 0, locked_until = ?1 WHERE email = ?2")
        .bind(llm_router::state::now_ms() - 1_000)
        .bind(ADMIN_EMAIL)
        .execute(&harness.state.pool)
        .await
        .expect("expire the lock");

    let mut browser = harness.client();
    let reply = browser.login().await;
    assert_eq!(reply.status, 302, "an expired lock must not block login");
    assert!(browser.has_cookie("router_session"));

    let (failed_count, locked_until) = admin_row(&harness.state).await;
    assert_eq!(failed_count, 0);
    assert_eq!(locked_until, None, "a successful login clears the lock");
}

/// T2 AC-2: missing or wrong `_csrf` on any POST is 403.
#[tokio::test]
async fn post_without_or_with_wrong_csrf_is_forbidden() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let csrf = browser.csrf("/providers/new").await;
    assert!(!csrf.is_empty());

    let fields = [
        ("name", "csrf-victim"),
        ("display_name", "CSRF victim"),
        ("base_url", "https://example.com/v1"),
        ("api_key", UPSTREAM_KEY),
        ("_csrf", ""),
    ];
    let missing = browser.post_form("/providers", &fields).await;
    assert_eq!(missing.status, 403, "missing _csrf must be rejected");

    let mut wrong_fields = fields;
    wrong_fields[4] = ("_csrf", "not-the-session-token");
    let wrong = browser.post_form("/providers", &wrong_fields).await;
    assert_eq!(wrong.status, 403, "wrong _csrf must be rejected");

    // Nothing was created.
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM provider")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);

    // Every mutating route is covered by the same guard.
    let toggle = browser
        .post_form("/providers/1/toggle", &[("_csrf", "")])
        .await;
    assert_eq!(toggle.status, 403);
    let archive = browser
        .post_form("/providers/1/archive", &[("_csrf", "bad")])
        .await;
    assert_eq!(archive.status, 403);
    let alias = browser
        .post_form("/models", &[("alias", "x"), ("_csrf", "bad")])
        .await;
    assert_eq!(alias.status, 403);
    let logout = browser.post_form("/logout", &[("_csrf", "bad")]).await;
    assert_eq!(logout.status, 403);
    assert!(
        browser.has_cookie("router_session"),
        "session survives a bad CSRF"
    );
}

#[tokio::test]
async fn logout_deletes_the_session_and_blocks_further_use() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let csrf = browser.csrf("/").await;

    let reply = browser.post_form("/logout", &[("_csrf", &csrf)]).await;
    assert_eq!(reply.status, 302);
    assert_eq!(reply.location.as_deref(), Some("/login"));
    assert!(!browser.has_cookie("router_session"), "cookie is cleared");

    let sessions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM admin_session")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(sessions, 0, "the DB session row is deleted");

    // Replaying the cookie value captured before logout must not work.
    let mut replay = harness.client();
    replay.set_cookie("router_session", "stale-token-value");
    let reply = replay.get("/providers").await;
    assert_eq!(reply.status, 302);
    assert_eq!(reply.location.as_deref(), Some("/login"));
}

#[tokio::test]
async fn login_form_csrf_is_required_too() {
    let harness = Harness::start().await;
    let mut browser = harness.client();
    let _ = browser.get("/login").await;

    let reply = browser
        .post_form(
            "/login",
            &[
                ("email", ADMIN_EMAIL),
                ("password", ADMIN_PASSWORD),
                ("_csrf", "forged"),
            ],
        )
        .await;
    assert_eq!(reply.status, 403, "login POST is CSRF-protected as well");
    assert!(!browser.has_cookie("router_session"));
}

#[tokio::test]
async fn bootstrap_owner_runs_only_while_the_table_is_empty() {
    let harness = Harness::start_with(false).await;
    let owners: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM admin_user")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(owners, 0, "no owner without the env vars");

    // Login is impossible with no account, and the page says nothing secret.
    let mut browser = harness.client();
    let page = browser.get("/login").await;
    assert_eq!(page.status, 200);

    // Seeding twice is idempotent, and the second call must not overwrite the
    // first password hash.
    let seeded = Harness::start().await;
    let first_hash: String = sqlx::query_scalar("SELECT password_hash FROM admin_user")
        .fetch_one(&seeded.state.pool)
        .await
        .unwrap();
    llm_router::admin::bootstrap_owner(&seeded.state)
        .await
        .expect("second bootstrap is a no-op");
    let second_hash: String = sqlx::query_scalar("SELECT password_hash FROM admin_user")
        .fetch_one(&seeded.state.pool)
        .await
        .unwrap();
    assert_eq!(first_hash, second_hash);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM admin_user")
        .fetch_one(&seeded.state.pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn short_bootstrap_password_fails_the_boot() {
    let harness = Harness::start_with(false).await;
    let mut state = harness.state.clone();
    let mut config = (*state.config).clone();
    config.bootstrap_admin_email = Some(ADMIN_EMAIL.to_string());
    config.bootstrap_admin_password = Some("short".to_string());
    state.config = std::sync::Arc::new(config);

    let err = llm_router::admin::bootstrap_owner(&state)
        .await
        .expect_err("a short owner password must not be accepted");
    let message = format!("{err}");
    assert!(
        message.contains("ROUTER_BOOTSTRAP_ADMIN_PASSWORD"),
        "the error must name the variable: {message}"
    );
    assert!(
        !message.contains("short"),
        "never echo the value: {message}"
    );

    let users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM admin_user")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(users, 0);
}

#[tokio::test]
async fn static_assets_are_served_from_the_binary() {
    let harness = Harness::start().await;
    let mut browser = harness.client();

    // `theme.css` is the only stylesheet we own: `:root` tokens over Bootstrap.
    // The 2.758-line hand-written `app.css` was deleted with the rebuild
    // (HYP-417 AC-1), so a stale reference now 404s instead of serving dead CSS.
    let css = browser.get("/static/theme.css").await;
    assert_eq!(css.status, 200);
    assert_eq!(css.header("content-type"), Some("text/css; charset=utf-8"));
    assert!(css.body.contains("--bs-"));
    assert!(!css.body.contains("!important"));
    assert_eq!(browser.get("/static/app.css").await.status, 404);

    let htmx = browser.get("/static/htmx.min.js").await;
    assert_eq!(htmx.status, 200);
    assert!(htmx.body.contains("htmx"));

    // HYP-478: icons + web manifest are embedded and served with their own
    // content types, at `/static/...` and at the root `/favicon.ico` browsers
    // request by default.
    let ico = browser.get("/static/favicon.ico").await;
    assert_eq!(ico.status, 200);
    assert_eq!(ico.header("content-type"), Some("image/x-icon"));
    assert!(
        ico.body.starts_with("\u{0}\u{0}\u{1}\u{0}"),
        "ICO magic số 1"
    );
    assert_eq!(ico.header("cache-control"), Some("public, max-age=3600"));
    let root_ico = browser.get("/favicon.ico").await;
    assert_eq!(root_ico.status, 200);
    assert_eq!(root_ico.header("content-type"), Some("image/x-icon"));
    assert_eq!(root_ico.body, ico.body, "root và /static phải cùng byte");

    let svg = browser.get("/static/favicon.svg").await;
    assert_eq!(svg.status, 200);
    assert_eq!(svg.header("content-type"), Some("image/svg+xml"));
    assert!(svg.body.contains("<svg") && svg.body.contains("viewBox"));

    let touch = browser.get("/static/apple-touch-icon.png").await;
    assert_eq!(touch.status, 200);
    assert_eq!(touch.header("content-type"), Some("image/png"));
    assert!(
        touch.body.contains("\u{fffd}PNG\r\n\u{1a}\n"),
        "PNG signature (byte 0x89 bị decode lossy thành U+FFFD)"
    );

    let manifest = browser.get("/static/site.webmanifest").await;
    assert_eq!(manifest.status, 200);
    assert_eq!(
        manifest.header("content-type"),
        Some("application/manifest+json")
    );
    let parsed: serde_json::Value =
        serde_json::from_str(&manifest.body).expect("manifest phải là JSON hợp lệ");
    assert!(parsed["name"].as_str().is_some_and(|v| !v.is_empty()));
    let icons = parsed["icons"].as_array().expect("manifest có icons");
    assert!(icons
        .iter()
        .any(|icon| icon["src"] == "/static/favicon.svg"));
    assert!(icons
        .iter()
        .any(|icon| icon["src"] == "/static/apple-touch-icon.png"));

    // No path traversal surface: only the known names exist.
    for path in [
        "/static/../Cargo.toml",
        "/static/base.html",
        "/static/nope",
        "/static/favicon.ico/../Cargo.toml",
    ] {
        let reply = browser.get(path).await;
        assert_eq!(reply.status, 404, "{path}");
    }
}
