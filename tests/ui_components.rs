//! Stage 2 of the UI rebuild (HYP-417): the component library and the four light
//! screens that prove it — login, error, sessions, settings (`docs/ui-v2.md`).
//!
//! What is asserted here is **behaviour**, not markup decoration:
//!
//! 1. every rebuilt page is built from the shared vocabulary (one navbar, one
//!    flash region, one confirm dialog, zero inline handlers), so a later stage
//!    reuses the same fragments instead of inventing its own;
//! 2. the two answer shapes on one route actually both exist: an htmx POST gets a
//!    fragment plus `HX-Trigger`, a plain form POST still gets the `302` a
//!    browser without JS needs (progressive enhancement is a claim, so it is
//!    tested from both sides);
//! 3. the static assets the layout points at are served, are pinned bytes, and
//!    cannot be escaped with a path traversal.
//!
//! The static contract for the *sources* (no new stylesheet, tokens-only theme,
//! frozen legacy CSS, vendored hashes) is `scripts/ci/ui-gate.mjs`, which runs in
//! CI as its own job with its own tests; this file is the runtime half.

mod common;

use common::*;

/// The four classes of change this stage introduces, in one place.
const HTMX: &[(&str, &str)] = &[("HX-Request", "true")];

/// Every page that extends `base.html` must carry exactly one of each shared
/// fragment. Two flash regions or two confirm dialogs is the bug class this
/// stage exists to prevent — "bấm nút loạn" starts with duplicated handlers.
fn assert_shared_layout(body: &str, page: &str) {
    assert_eq!(
        body.matches("data-flash-region").count(),
        1,
        "{page}: phải có đúng một flash region"
    );
    // Out of the document flow, deliberately. Measured in a real browser: an
    // in-flow banner appearing above the form grew the document by 54px and the
    // browser re-anchored the scroll, so a save the operator never scrolled for
    // moved the page. A flash region that can move the layout is the bug.
    assert!(
        body.contains("position-fixed") && body.contains("data-flash-region"),
        "{page}: flash region phải ra ngoài flow (position-fixed), nếu không swap sẽ đẩy trang"
    );
    assert_eq!(
        body.matches("id=\"confirm-dialog\"").count(),
        1,
        "{page}: phải có đúng một confirm dialog"
    );
    assert!(
        body.contains("class=\"navbar "),
        "{page}: thiếu navbar dùng chung"
    );
    assert_component_library(body, page);
}

/// The vocabulary every rebuilt page shares, logged-in or not: Bootstrap dist,
/// the token theme, and **no** behaviour hidden in markup attributes.
fn assert_component_library(body: &str, page: &str) {
    assert!(
        body.contains("/static/vendor/bootstrap.min.css") && body.contains("/static/theme.css"),
        "{page}: thiếu asset của component library"
    );
    // `docs/ui-v2.md §4`: hành vi nằm trong app.js, không nằm trong attribute.
    assert!(
        !body.contains("onclick=") && !body.contains("onsubmit=") && !body.contains("onchange="),
        "{page}: còn inline handler"
    );
    assert!(!body.contains("style=\""), "{page}: còn inline style");
}

/// Read the flash copy out of the `HX-Trigger` JSON.
///
/// The header is ASCII-only (`json_escape` writes `\uXXXX` for every non-ASCII
/// char, because `HeaderValue` rejects UTF-8), so decoding here is what proves
/// `app.js` will see the Vietnamese sentence and not mojibake.
fn trigger_text(trigger: &str) -> String {
    let key = "\"text\":\"";
    let Some(start) = trigger.find(key) else {
        return String::new();
    };
    let rest = &trigger[start + key.len()..];
    let end = rest.find('"').unwrap_or(rest.len());
    let mut out = String::new();
    let mut chars = rest[..end].chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('u') => {
                let mut hex = String::new();
                for _ in 0..4 {
                    if let Some(digit) = chars.next() {
                        hex.push(digit);
                    }
                }
                if let Ok(code) = u16::from_str_radix(&hex, 16) {
                    // BMP only: mọi câu copy đều là tiếng Việt, không có emoji.
                    if let Some(decoded) = char::from_u32(u32::from(code)) {
                        out.push(decoded);
                    }
                }
            }
            Some(other) => out.push(other),
            None => break,
        }
    }
    out
}

#[tokio::test]
async fn every_data_attribute_in_markup_has_a_handler_in_app_js() {
    // The behaviour of the screens stages 3–4 have not rebuilt yet did not
    // disappear when their `on*=` attributes were removed — it moved into
    // `app.js` behind one `data-*` attribute each. That is only honest if the
    // two halves stay paired: every `data-*` the templates emit must be read by
    // something, or the control is dead and the gate said nothing.
    let harness = Harness::start().await;
    let mut admin = harness.admin().await;

    let glue = admin.get("/static/app.js").await;
    assert_eq!(glue.status, 200);
    // The templates that still carry these hooks. Read as sources on purpose: the
    // model-pick button only renders once a provider with a catalogue exists, so
    // driving every hook through HTTP would mean a fixture per hook. Each source
    // is also rendered by a route, asserted just below: a hook that only exists in
    // a template nothing renders would be just as dead.
    let markup = [
        include_str!("../src/templates/providers/list.html"),
        include_str!("../src/templates/providers/form.html"),
        include_str!("../src/templates/providers/keys.html"),
        include_str!("../src/templates/providers/models.html"),
        include_str!("../src/templates/providers/dialog.html"),
        include_str!("../src/templates/providers/active_models.html"),
        include_str!("../src/templates/providers/active_models_form.html"),
        include_str!("../src/templates/models/list.html"),
        include_str!("../src/templates/models/form.html"),
        include_str!("../src/templates/keys/list.html"),
    ]
    .concat();

    // The routes below render those templates (with defaults, so a fragment that
    // needs a fixture is not exercised here — that is each screen's own test).
    for route in ["/providers", "/providers/new", "/keys", "/models", "/"] {
        let page = admin.get(route).await;
        assert_eq!(page.status, 200, "{route}");
    }

    // Only the interaction hooks this file owns; `data-bs-*` belongs to Bootstrap
    // and `data-*` view metadata (data-model, data-result, data-fill-value) is
    // read by the hook that owns it.
    let hooks = [
        "data-confirm",
        "data-fill",
        "data-navigate",
        "data-close-on-backdrop",
        // HYP-429/T2: dialog con (Models + form Add) tự mở sau khi htmx swap xong.
        "data-open-on-swap",
    ];
    for hook in hooks {
        assert!(markup.contains(hook), "không template nào còn đặt {hook}");
        assert!(
            glue.body.contains(hook),
            "app.js không đọc {hook}, nên control trong markup là nút chết"
        );
    }

    // `window.confirm()` blocks the event loop, drops focus and is the mechanism
    // the old UI used 7 times. The replacing modal is markup + this file.
    assert!(
        !glue.body.contains("return confirm("),
        "không dùng window.confirm"
    );
    assert!(
        glue.body.contains("confirm-dialog"),
        "modal xác nhận phải được app.js mở, không phải htmx"
    );
}

#[tokio::test]
async fn every_swap_target_restores_focus_through_a_stable_hook() {
    // AC-2 says focus must survive the swap. Measured in a real browser, it did
    // not: an `outerHTML` swap replaces the focused button, the browser drops
    // focus to `<body>`, and `Tab` restarts at the top of the page. The fix is
    // two-sided, so both sides are pinned here:
    //
    //  * markup: the control that will be replaced carries a stable
    //    `data-focus-id` (`macros.html` is not enough — the id has to be on the
    //    button itself);
    //  * glue: `app.js` reads it, re-finds it in the *new* markup, and when the
    //    control is genuinely gone (revoking a row deletes its own button) parks
    //    focus on the swapped region rather than on `<body>`.
    let harness = Harness::start().await;
    let mut admin = harness.admin().await;
    let glue = admin.get("/static/app.js").await;
    assert_eq!(glue.status, 200);

    for (template, hook) in [
        (
            include_str!("../src/templates/settings/_form.html"),
            "settings-save",
        ),
        (
            include_str!("../src/templates/sessions/table.html"),
            "revoke-",
        ),
    ] {
        assert!(
            template.contains("data-focus-id="),
            "{hook}: nút bị swap mất không có data-focus-id"
        );
        assert!(template.contains(hook), "thiếu hook ổn định {hook}");
    }

    for snippet in [
        "data-focus-id",           // đọc hook
        "htmx:afterSwap",          // đúng thời điểm
        "isConnected",             // target cũ đã rời DOM sau outerHTML
        "!node.disabled",          // nút disabled không nhận focus
        "setAttribute('tabindex'", // fallback: focus vào chính region
        // HYP-444: dialog trả focus về control đã mở nó. Fragment thay chính
        // opener (`outerHTML`) hoặc mở lại dialog cha ở trạng thái đóng, nên
        // phải nhớ hook theo id dialog và trả lại khi `close`.
        "dialogOpeners",
        "addEventListener('close'",
        "focusin",
    ] {
        assert!(
            glue.body.contains(snippet),
            "app.js thiếu {snippet} — focus không sống qua swap"
        );
    }

    // The region fallback must not be `<body>`: focusing the body is what put
    // `Tab` back at the top of the page.
    assert!(
        !glue.body.contains("document.body.focus("),
        "không focus vào <body>"
    );
}

#[tokio::test]
async fn login_page_is_built_from_the_component_library() {
    let harness = Harness::start().await;
    let mut browser = harness.client();
    let page = browser.get("/login").await;

    assert_eq!(page.status, 200);
    // Login is standalone on purpose: no session, so no navbar — but it is built
    // from the same card/button/alert vocabulary.
    assert_component_library(&page.body, "/login");
    assert!(page.body.contains("card"), "login dùng card của Bootstrap");
    assert!(page.body.contains("btn btn-dark"), "nút chính dùng .btn");
    // The form still posts the classic way: the page must work before app.js.
    assert!(page.body.contains("method=\"post\""));
    assert!(page.body.contains("name=\"_csrf\""));
    // No password ever reaches the page — the prototype's mock had no login at
    // all, so this is the guard that the real form did not grow a value.
    assert!(!page.body.contains(ADMIN_PASSWORD));
}

#[tokio::test]
async fn rebuilt_screens_share_one_vocabulary() {
    let harness = Harness::start().await;
    let mut admin = harness.admin().await;

    for page in ["/", "/sessions", "/settings"] {
        let reply = admin.get(page).await;
        assert_eq!(reply.status, 200, "{page}");
        assert_shared_layout(&reply.body, page);
    }
}

/// HYP-478: every page shell (`base.html`, `login.html`, `error.html`) declares
/// the real icon set and basic metadata — the old shell shipped a blank
/// `<link rel="icon" href="data:,">` and no description/OG tags.
fn assert_site_head(body: &str, page: &str) {
    assert!(
        body.contains("<meta name=\"description\" content=\"Bảng điều khiển")
            || body.contains("<meta name=\"description\" content=\"Đăng nhập")
            || body.contains("<meta name=\"description\" content=\"Trang lỗi"),
        "{page}: thiếu meta description có nội dung"
    );
    assert!(
        body.contains("<meta name=\"theme-color\" content=\"#212529\">"),
        "{page}: thiếu theme-color"
    );
    assert!(
        body.contains("<link rel=\"icon\" href=\"/static/favicon.ico\""),
        "{page}: thiếu link favicon.ico"
    );
    assert!(
        body.contains("<link rel=\"icon\" href=\"/static/favicon.svg\" type=\"image/svg+xml\">"),
        "{page}: thiếu link favicon.svg"
    );
    assert!(
        body.contains("<link rel=\"apple-touch-icon\" href=\"/static/apple-touch-icon.png\">"),
        "{page}: thiếu apple-touch-icon"
    );
    assert!(
        body.contains("<link rel=\"manifest\" href=\"/static/site.webmanifest\">"),
        "{page}: thiếu manifest"
    );
    assert!(
        body.contains("<meta property=\"og:title\" content=\"")
            && body.contains("<meta property=\"og:description\" content=\""),
        "{page}: thiếu Open Graph title/description"
    );
    assert!(
        body.contains("<meta name=\"twitter:card\" content=\"summary\">"),
        "{page}: thiếu Twitter card"
    );
    assert!(
        !body.contains("href=\"data:,\""),
        "{page}: vẫn còn favicon rỗng data:,"
    );
}

#[tokio::test]
async fn every_page_shell_declares_icons_and_metadata() {
    let harness = Harness::start().await;

    let mut anonymous = harness.client();
    let login = anonymous.get("/login").await;
    assert_eq!(login.status, 200);
    assert_site_head(&login.body, "/login");
    assert!(login.body.contains("<title>Đăng nhập · "));

    let mut admin = harness.admin().await;
    let dashboard = admin.get("/").await;
    assert_eq!(dashboard.status, 200);
    assert_site_head(&dashboard.body, "/");
    assert!(dashboard.body.contains("property=\"og:site_name\""));

    let error = admin.get("/khong-ton-tai").await;
    assert_eq!(error.status, 404);
    assert_site_head(&error.body, "404");
    assert!(error.body.contains("<title>404 · "));
}

#[tokio::test]
async fn error_page_uses_the_same_card() {
    let harness = Harness::start().await;
    let mut admin = harness.admin().await;

    let reply = admin.get("/khong-ton-tai").await;
    assert_eq!(reply.status, 404);
    assert_component_library(&reply.body, "404");
    assert!(reply.body.contains("Không tìm thấy"));

    // The API surface keeps its bare 404: a client parsing JSON must never get
    // an HTML page back (the fallback excludes `/v1/*`).
    let api = admin.get("/v1/khong-co").await;
    assert_eq!(api.status, 404);
    assert!(!api.body.contains("<!DOCTYPE html>"));
}

#[tokio::test]
async fn dark_theme_is_the_default_shell() {
    // HYP-479: the app has one theme — dark — and no stored preference. Every
    // shell must declare it on the html element (so Bootstrap's
    // `[data-bs-theme=dark]` tokens apply even before theme.css), advertise
    // `color-scheme: dark` to native controls, and carry no light-only surface
    // utility. The rendered contrast is measured by scripts/qa/ui-dark-probe.mjs.
    let harness = Harness::start().await;
    let mut browser = harness.client();
    let login = browser.get("/login").await;
    assert_eq!(login.status, 200);

    let mut admin = harness.admin().await;
    let pages = [
        ("/", 200),
        ("/providers", 200),
        ("/models", 200),
        ("/keys", 200),
        ("/usage", 200),
        ("/settings", 200),
        ("/sessions", 200),
        ("/khong-ton-tai", 404),
    ];

    let check_shell = |body: &str, page: &str| {
        assert!(
            body.contains("<html lang=\"vi\" data-bs-theme=\"dark\">"),
            "{page}: thiếu data-bs-theme=dark trên <html>"
        );
        assert!(
            body.contains("<meta name=\"color-scheme\" content=\"dark\">"),
            "{page}: color-scheme phải là dark"
        );
        for stale in ["bg-white", "text-bg-dark"] {
            assert!(
                !body.contains(stale),
                "{page}: còn lớp nền tối kiểu sáng {stale}"
            );
        }
    };

    check_shell(&login.body, "/login");
    for (page, expected) in pages {
        let reply = admin.get(page).await;
        assert_eq!(reply.status, expected, "{page}");
        check_shell(&reply.body, page);
    }

    // The dark palette is tokens in :root; the one action-button exception is
    // named and token-only (no literal colour, no !important).
    let theme = include_str!("../src/static/theme.css");
    for token in [
        "--bs-body-bg: #161a20;",
        "--bs-body-bg-rgb: 22, 26, 32;",
        "--bs-body-color: #e6e9ee;",
        "--bs-secondary-color: #9aa4b2;",
        "--bs-tertiary-bg: #0f1115;",
        "--bs-secondary-bg: #1b2028;",
        "--bs-border-color: #657186;",
        "--bs-primary: #2f6fdd;",
        "--lr-on-primary: #fff;",
        ".btn-dark {",
        "--bs-btn-bg: var(--bs-primary);",
        "--lr-outline-color: #c5cedb;",
        ".btn-outline-secondary {",
        ".btn-outline-danger {",
        "--lr-danger-outline-color: #ea868f;",
    ] {
        assert!(theme.contains(token), "theme.css thiếu token tối {token}");
    }
    for light in [
        "--bs-body-bg: #f6f7f8",
        "--bs-body-color: #1b1f24",
        "--bs-tertiary-bg: #eef1f4",
        "--bs-border-color: #ccd3db",
    ] {
        assert!(!theme.contains(light), "theme.css còn token sáng {light}");
    }
    assert!(!theme.contains("!important"));

    // The key-quota progress bars carry visible text; warning/danger need the
    // paired foreground colour, not a bare background utility.
    let keys_table = include_str!("../src/templates/keys/table.html");
    assert!(keys_table.contains("text-bg-danger") && keys_table.contains("text-bg-warning"));
}

#[tokio::test]
async fn static_assets_are_served_from_the_binary() {
    let harness = Harness::start().await;
    let mut browser = harness.client();

    let theme = browser.get("/static/theme.css").await;
    assert_eq!(theme.status, 200);
    assert!(
        theme.body.contains("--bs-"),
        "theme.css phải là token --bs-*"
    );
    assert!(!theme.body.contains("!important"));
    // HYP-444 QA D1: our two dialog shells are native <dialog> with no `.modal`
    // ancestor, so Bootstrap's `.modal{--bs-modal-padding:1rem;…}` never applies.
    // Without these token declarations in `:root` every `var(--bs-modal-*)` in
    // `.modal-header/.modal-body/.modal-footer` resolves to nothing: padding 0,
    // header rule none, `.btn-close` loses `margin-left:auto`. Cheap pin — the
    // rendered geometry is measured by scripts/qa/ui-active-models-probe.mjs.
    for token in [
        "--bs-modal-padding:",
        "--bs-modal-header-padding:",
        "--bs-modal-footer-gap:",
        "--bs-modal-inner-border-radius:",
        "--bs-modal-header-border-width:",
        "--bs-modal-footer-border-width:",
    ] {
        assert!(
            theme.body.contains(token),
            "theme.css thiếu {token} — dialog shell mất padding/đường kẻ"
        );
    }

    let bootstrap = browser.get("/static/vendor/bootstrap.min.css").await;
    assert_eq!(bootstrap.status, 200);
    assert!(
        bootstrap.body.len() > 100_000,
        "Bootstrap dist phải được nhúng"
    );

    let bundle = browser.get("/static/vendor/bootstrap.bundle.min.js").await;
    assert_eq!(bundle.status, 200);

    // app.js is the only behavioural JS we own, and it is a thin glue layer.
    let app = browser.get("/static/app.js").await;
    assert_eq!(app.status, 200);
    assert!(app.body.contains("router:flash"));
    assert!(app.body.contains("data-confirm"));

    // Anything not in the allow-list is a 404 — no traversal, no source files.
    for path in [
        "/static/vendor/README.md",
        "/static/../Cargo.toml",
        "/static/%2e%2e/Cargo.toml",
        "/static/main.rs",
    ] {
        assert_eq!(browser.get(path).await.status, 404, "{path}");
    }
}

#[tokio::test]
async fn revoking_another_session_over_htmx_swaps_the_table() {
    let harness = Harness::start().await;
    let mut admin = harness.admin().await;
    // A second live session (another browser logged in as the same operator).
    let mut other = harness.client();
    other.login().await;
    let victim_hash: String =
        sqlx::query_scalar("SELECT token_hash FROM admin_session WHERE token_hash <> ?1")
            .bind(llm_router::crypto::sha256_hex(
                &admin.cookies_get("router_session").expect("cookie"),
            ))
            .fetch_one(&harness.state.pool)
            .await
            .expect("a second session row");

    let csrf = admin.csrf("/sessions").await;
    let reply = admin
        .post_form_with_headers(
            &format!("/sessions/{victim_hash}/revoke"),
            &[("_csrf", &csrf)],
            HTMX,
        )
        .await;

    assert_eq!(reply.status, 200, "htmx nhận fragment, không phải redirect");
    assert_eq!(reply.location, None, "không có Location khi swap tại chỗ");
    // The answer *is* the swap target: one table, no page chrome.
    assert!(reply.body.contains("id=\"sessions-table\""));
    assert!(
        reply.body.starts_with("<table"),
        "chỉ fragment, không cả trang"
    );
    assert!(!reply.body.contains("<nav class=\"navbar"));

    let trigger = reply.header("hx-trigger").unwrap_or_default();
    assert!(trigger.contains("router:flash"), "{trigger}");
    assert_eq!(trigger_text(trigger), "Đã thu hồi phiên admin.");
    assert!(trigger.contains("\"level\":\"success\""), "{trigger}");

    // ... and it is a real revoke, not just a re-render.
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM admin_session WHERE token_hash = ?1")
        .bind(&victim_hash)
        .fetch_one(&harness.state.pool)
        .await
        .expect("count");
    assert_eq!(left, 0, "hàng phiên phải bị xoá");
}

#[tokio::test]
async fn revoking_a_session_that_is_already_gone_still_tells_the_truth() {
    let harness = Harness::start().await;
    let mut admin = harness.admin().await;
    let csrf = admin.csrf("/sessions").await;

    let htmx = admin
        .post_form_with_headers("/sessions/khong-co/revoke", &[("_csrf", &csrf)], HTMX)
        .await;
    assert_eq!(htmx.status, 200);
    assert!(htmx
        .header("hx-trigger")
        .map(trigger_text)
        .unwrap_or_default()
        .contains("Không tìm thấy phiên admin"));

    // Without JS the same failure is the old redirect, with the old flash code.
    let plain = admin
        .post_form("/sessions/khong-co/revoke", &[("_csrf", &csrf)])
        .await;
    assert_eq!(plain.status, 302);
    assert_eq!(
        plain.location.as_deref(),
        Some("/sessions?err=session_not_found")
    );
}

#[tokio::test]
async fn revoking_the_current_session_over_htmx_forces_a_full_navigation() {
    let harness = Harness::start().await;
    let mut admin = harness.admin().await;
    let token = admin.cookies_get("router_session").expect("cookie");
    let hash = llm_router::crypto::sha256_hex(&token);
    let csrf = admin.csrf("/sessions").await;

    let reply = admin
        .post_form_with_headers(
            &format!("/sessions/{hash}/revoke"),
            &[("_csrf", &csrf)],
            HTMX,
        )
        .await;

    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.header("hx-redirect"),
        Some("/login"),
        "phiên đang dùng mất rồi thì phải điều hướng cả trang, không swap"
    );
    assert_eq!(admin.get("/").await.status, 302, "phiên đã chết");
}

#[tokio::test]
async fn settings_save_over_htmx_returns_only_the_form() {
    let harness = Harness::start().await;
    let mut admin = harness.admin().await;
    let csrf = admin.csrf("/settings").await;

    let reply = admin
        .post_form_with_headers(
            "/settings",
            &[
                ("site_name", "Router nội bộ"),
                ("warn_ratio_default", "75"),
                ("usage_retention_days", "30"),
                ("_csrf", &csrf),
            ],
            HTMX,
        )
        .await;

    assert_eq!(reply.status, 200);
    assert_eq!(reply.location, None);
    assert!(
        reply.body.starts_with("<form"),
        "fragment, không phải cả trang"
    );
    assert!(reply.body.contains("id=\"settings-form\""));
    assert!(reply.body.contains("hx-post=\"/settings\""));
    assert!(!reply.body.contains("<nav class=\"navbar"));
    // The fragment shows what the database now holds.
    assert!(reply.body.contains("value=\"Router nội bộ\""));
    assert!(reply.body.contains("value=\"75\""));
    assert!(reply.body.contains("value=\"30\""));

    let trigger = reply.header("hx-trigger").unwrap_or_default();
    assert_eq!(
        trigger_text(trigger),
        "Đã lưu cài đặt — áp dụng ngay cho request kế tiếp."
    );
    assert!(trigger.contains("\"level\":\"success\""), "{trigger}");

    let saved = llm_router::settings::load(&harness.state.pool)
        .await
        .expect("settings load");
    assert_eq!(saved.site_name, "Router nội bộ");
    assert_eq!(saved.warn_ratio_pct, 75);
    assert_eq!(saved.usage_retention_days, 30);
}

#[tokio::test]
async fn settings_validation_over_htmx_keeps_errors_inside_the_form() {
    let harness = Harness::start().await;
    let mut admin = harness.admin().await;
    let csrf = admin.csrf("/settings").await;

    let reply = admin
        .post_form_with_headers(
            "/settings",
            &[
                ("site_name", "   "),
                ("warn_ratio_default", "0"),
                ("usage_retention_days", "999999"),
                ("_csrf", &csrf),
            ],
            HTMX,
        )
        .await;

    // 200, not 400: htmx only swaps a 2xx answer, and the errors belong inside
    // the form the operator is still looking at.
    assert_eq!(reply.status, 200);
    assert!(reply.body.contains("id=\"settings-form\""));
    assert_eq!(
        reply.body.matches("is-invalid").count(),
        3,
        "cả ba ô đều sai"
    );
    assert!(reply.body.contains("Tên hiển thị không được để trống."));
    assert!(reply.body.contains("1–100%"));
    assert!(reply
        .body
        .contains("Số ngày lưu usage phải nằm trong khoảng 1–"));

    let trigger = reply.header("hx-trigger").unwrap_or_default();
    assert!(trigger.contains("\"level\":\"danger\""), "{trigger}");
    assert!(
        trigger_text(trigger).contains("Cài đặt không hợp lệ"),
        "{trigger}"
    );

    // Nothing was written: a typo in one box cannot save the other two.
    let saved = llm_router::settings::load(&harness.state.pool)
        .await
        .expect("settings load");
    assert_eq!(saved.site_name, llm_router::settings::DEFAULT_SITE_NAME);
    assert_eq!(
        saved.warn_ratio_pct,
        llm_router::settings::DEFAULT_WARN_RATIO_PCT
    );
    assert_eq!(
        saved.usage_retention_days,
        llm_router::settings::DEFAULT_USAGE_RETENTION_DAYS
    );
}

#[tokio::test]
async fn settings_validation_without_js_is_still_a_400() {
    let harness = Harness::start().await;
    let mut admin = harness.admin().await;
    let csrf = admin.csrf("/settings").await;

    let reply = admin
        .post_form(
            "/settings",
            &[
                ("site_name", "Router"),
                ("warn_ratio_default", "0"),
                ("usage_retention_days", "30"),
                ("_csrf", &csrf),
            ],
        )
        .await;

    assert_eq!(reply.status, 400);
    assert!(reply.body.contains("is-invalid"));
    assert!(
        reply.body.contains("class=\"navbar "),
        "cả trang, không fragment"
    );
}

#[tokio::test]
async fn settings_success_without_js_redirects_with_the_flash_code() {
    let harness = Harness::start().await;
    let mut admin = harness.admin().await;
    let csrf = admin.csrf("/settings").await;

    let reply = admin
        .post_form(
            "/settings",
            &[
                ("site_name", "Router nội bộ"),
                ("warn_ratio_default", "70"),
                ("usage_retention_days", "45"),
                ("_csrf", &csrf),
            ],
        )
        .await;

    assert_eq!(reply.status, 302);
    assert_eq!(
        reply.location.as_deref(),
        Some("/settings?ok=settings_saved")
    );

    // The redirect target renders the message the htmx path sends as a header:
    // one copy, two transports.
    let page = admin.get("/settings?ok=settings_saved").await;
    assert_eq!(page.status, 200);
    assert!(page
        .body
        .contains("Đã lưu cài đặt — áp dụng ngay cho request kế tiếp."));
    assert!(page.body.contains("alert-success"));
}

#[tokio::test]
async fn confirm_dialog_is_a_top_layer_dialog_so_it_works_inside_the_provider_dialog() {
    // HYP-420 fix round — the blocker QA and CTO both reproduced by hand: pressing
    // "Xoá" on a provider key **inside** `#provider-dialog` opened a confirm that
    // could never be seen or clicked, so no key could be archived from the dialog.
    //
    // Cause, and why this test is the guard: `#provider-dialog` is a modal
    // `<dialog>`, i.e. it is painted in the browser's **top layer**, above every
    // z-index of the normal layer. A Bootstrap `.modal` (z-index 1055) therefore
    // always loses. Only another `showModal()` dialog stacks on top of it.
    //
    // The server-side suite cannot click a button, but it can pin the two halves
    // that make the click possible, so a future "let's go back to a Bootstrap
    // modal" cannot pass CI silently.
    let harness = Harness::start().await;
    let mut admin = harness.admin().await;

    let page = admin.get("/providers").await;
    assert_eq!(page.status, 200);
    assert!(
        page.body.contains("<dialog id=\"provider-dialog\""),
        "provider dialog phải là native <dialog> (top layer): {}",
        page.body
    );
    assert!(
        page.body.contains("<dialog id=\"confirm-dialog\""),
        "confirm dialog phải là native <dialog>, không phải Bootstrap .modal: {}",
        page.body
    );
    // The Bootstrap modal that caused the blocker: its dismiss hooks must be gone
    // from the confirm dialog, or `app.js` would be hiding a modal nothing shows.
    assert!(
        !page
            .body
            .contains("class=\"modal fade\" id=\"confirm-dialog\""),
        "confirm dialog quay lại là Bootstrap .modal — sẽ bị #provider-dialog che"
    );

    let glue = admin.get("/static/app.js").await;
    assert_eq!(glue.status, 200);
    assert!(
        glue.body.contains("dialog.showModal()"),
        "app.js phải mở confirm bằng showModal() để vào top layer"
    );
    assert!(
        !glue
            .body
            .contains("bootstrap.Modal.getOrCreateInstance(dialog)"),
        "app.js không được mở confirm bằng Bootstrap Modal (layer thường, z-index 1055)"
    );
    // One accept path only: two stacked click handlers would fire the action twice.
    assert_eq!(
        glue.body.matches("[data-confirm-accept]").count(),
        1,
        "chỉ một listener duy nhất cho nút Xác nhận"
    );
}

// ---------------------------------------------------------------------------
// HYP-435 — what the quota button puts inside the dialog
// ---------------------------------------------------------------------------
//
// The dialog body is filled by htmx from `GET /providers/{id}/quota` (HYP-434),
// so the object under test here is the fragment **as it lands in the dialog**
// plus the contract `app.js` reads off it. Nothing here re-tests the adapters
// (`tests/provider_quota.rs` owns those); what is pinned is that the dialog can
// always say something readable, and that a provider block may never be read as
// "quota available" while every key block failed.

use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// AC-2 (HYP-435): the fragment that lands in the dialog carries the provider
/// block **and** one block per live key, each with the machine-readable status
/// the dialog-level status is derived from.
#[tokio::test]
async fn the_quota_fragment_carries_the_provider_and_every_key_block() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/user/balance"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "is_available": true,
            "balance_infos": [{"currency": "CNY", "total_balance": "110.00"}]
        })))
        .mount(&upstream)
        .await;

    let id = harness
        .create_provider(
            &mut browser,
            "deepseek",
            &format!("{}/v1", upstream.uri()),
            UPSTREAM_KEY,
        )
        .await;

    let reply = browser.get(&format!("/providers/{id}/quota")).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        reply.body.contains("data-quota-provider="),
        "the dialog gets the quota root it summarises, by attribute: {}",
        reply.body
    );
    assert_eq!(
        reply.body.matches("data-quota-scope=\"provider\"").count(),
        1,
        "exactly one provider block: {}",
        reply.body
    );
    assert_eq!(
        reply.body.matches("data-quota-scope=\"key\"").count(),
        1,
        "one block per live key: {}",
        reply.body
    );
    assert!(
        reply.body.contains("data-quota-status=\"available\""),
        "a readable key carries its status: {}",
        reply.body
    );
    // The dialog is read-only and shows no key material: the fragment names a
    // key by label + last four characters only.
    assert!(!reply.body.contains(UPSTREAM_KEY), "{}", reply.body);
    assert!(!reply.body.contains("api_key_cipher"), "{}", reply.body);
}

/// AC-3 (HYP-435): a provider upstream cannot be read from says so **with a
/// reason**, so the dialog never renders a blank line. The reason is the
/// fragment's own sentence — `app.js` copies it verbatim into the dialog.
#[tokio::test]
async fn an_unsupported_provider_states_its_reason_in_the_dialog_fragment() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    // An upstream with no adapter at all: nothing is called, so this test needs
    // no stub and no network.
    let id = harness
        .create_provider(
            &mut browser,
            "custom-upstream",
            "http://127.0.0.1:9/v1",
            UPSTREAM_KEY,
        )
        .await;

    let reply = browser.get(&format!("/providers/{id}/quota")).await;
    assert_eq!(
        reply.status, 200,
        "a quota dialog must not 5xx: {}",
        reply.body
    );
    assert!(
        reply.body.contains("data-quota-status=\"unsupported\""),
        "{}",
        reply.body
    );
    assert!(
        reply.body.contains("data-quota-message"),
        "the state must come with a sentence, not an empty block: {}",
        reply.body
    );
    assert!(
        reply.body.contains("API key"),
        "and the sentence says why: {}",
        reply.body
    );
    assert!(!reply.body.contains(UPSTREAM_KEY), "{}", reply.body);

    // The dialog banner copies that sentence instead of writing its own.
    let glue = browser.get("/static/app.js").await;
    assert_eq!(glue.status, 200);
    assert!(
        glue.body.contains("data-quota-message"),
        "app.js đọc nguyên văn lý do từ fragment: {}",
        glue.body
    );
}

/// The constraint QA raised on HYP-434, carried into this issue by the CTO: the
/// provider block only means "an adapter exists and there are live keys", so it
/// can be `available` while **every** key block failed. The dialog must not
/// present that as readable quota.
#[tokio::test]
async fn a_provider_whose_every_key_fails_is_never_read_as_available() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    // Every key of this provider is refused by upstream.
    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/user/balance"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({"error": "no"})))
        .mount(&upstream)
        .await;

    let id = harness
        .create_provider(
            &mut browser,
            "deepseek",
            &format!("{}/v1", upstream.uri()),
            UPSTREAM_KEY,
        )
        .await;
    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let added = browser
        .post_form(
            &format!("/providers/{id}/keys"),
            &[
                ("_csrf", &csrf),
                ("label", "second"),
                ("api_key", "sk-upstream-FIXTURE-SECOND-4a1d8e"),
            ],
        )
        .await;
    assert!(added.status < 500, "adding a key must not 5xx");

    let reply = browser.get(&format!("/providers/{id}/quota")).await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    // The input the dialog is handed: the provider block still says `available`,
    // and both key blocks failed — each with a sentence a human can read.
    assert!(
        reply
            .body
            .contains("data-quota-scope=\"provider\" data-quota-status=\"available\""),
        "the provider block is the adapter statement, not availability: {}",
        reply.body
    );
    assert_eq!(
        reply
            .body
            .matches("data-quota-scope=\"key\" data-quota-status=\"error\"")
            .count(),
        2,
        "every key block failed: {}",
        reply.body
    );
    // Every failed key block carries its own sentence — a dialog that listed
    // two red blocks with nothing in them would be unreadable.
    let key_sections: Vec<&str> = reply
        .body
        .split("data-quota-scope=\"key\"")
        .skip(1)
        .map(|rest| &rest[..rest.find("</section>").expect("a key block closes")])
        .collect();
    assert_eq!(key_sections.len(), 2, "{}", reply.body);
    for section in &key_sections {
        assert!(
            section.contains("data-quota-status=\"error\""),
            "this key block failed: {section}"
        );
        assert!(
            section.contains("data-quota-message"),
            "and it says why: {section}"
        );
        assert!(
            section.contains("401"),
            "the message carries the status code, never the upstream body: {section}"
        );
    }

    // The dialog half: `app.js` derives the dialog status from the key blocks
    // and stops the provider block from reading as "còn hàng".
    let glue = browser.get("/static/app.js").await;
    assert_eq!(glue.status, 200);
    assert!(
        glue.body.contains("section[data-quota-scope=\"key\"]"),
        "trạng thái dialog phải suy ra từ khối key, không phải khối provider: {}",
        glue.body
    );
    assert!(
        glue.body.contains("data-quota-derived-note"),
        "khối provider phải bị vô hiệu khi mọi key lỗi: {}",
        glue.body
    );
    assert!(
        glue.body
            .contains("Không key nào trong pool đọc được quota"),
        "dialog phải có một câu lỗi đọc được ở cấp dialog: {}",
        glue.body
    );
    assert!(
        glue.body.contains("role', 'alert'") || glue.body.contains("'alert'"),
        "lỗi cấp dialog phải được thông báo (role=alert): {}",
        glue.body
    );
}

/// The blocker QA raised on this issue, kept as a guard. HYP-436 removes the two
/// decorative classes from `quota.html` (a file of HYP-434) and keeps every
/// `data-quota-*`; the dialog must therefore never anchor on a class. QA's repro:
/// with the class gone, `app.js` found no root and returned **silently** — no
/// `role="alert"` banner, and the provider block still reading `available` above
/// a list of failed keys. The runtime half of the repro (the real fragment with
/// both classes stripped, still producing the banner) lives in
/// `scripts/qa/ui-quota-dialog-probe.mjs`; this half runs in CI and goes red the
/// moment anyone re-anchors on a class the fragment is about to lose.
#[tokio::test]
async fn the_dialog_never_anchors_on_a_class_the_quota_fragment_is_losing() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    // An upstream with no adapter: it answers without calling upstream, so this
    // guard needs no stub and no network.
    let id = harness
        .create_provider(
            &mut browser,
            "custom-upstream",
            "http://127.0.0.1:9/v1",
            UPSTREAM_KEY,
        )
        .await;

    let reply = browser.get(&format!("/providers/{id}/quota")).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        reply.body.contains("data-quota-provider="),
        "the fragment keeps the attribute the dialog anchors on: {}",
        reply.body
    );

    let glue = browser.get("/static/app.js").await;
    assert_eq!(glue.status, 200);
    assert!(
        glue.body.contains("[data-quota-provider]"),
        "app.js phải neo vào attribute mà fragment giữ: {}",
        glue.body
    );
    assert!(
        !glue.body.contains("provider-quota"),
        "app.js không được neo vào class mà HYP-436 xoá — mất root là return im lặng, \
         không banner và khối provider vẫn đọc là available: {}",
        glue.body
    );
}

// ---------------------------------------------------------------------------
// HYP-468 — the quota dialog draws a bar only where a ratio exists
// ---------------------------------------------------------------------------
//
// The adapters are `tests/provider_quota.rs`'s subject; what is pinned here is
// what the **fragment** puts in front of the operator: a metric that has a
// denominator carries a Bootstrap progress track with the accessibility
// attributes and the clamped width, and a metric that has none (a balance, "không
// giới hạn") keeps exactly the text-only rendering it had before this issue.

/// A Go-plan provider: three meters, three published percentages. One of them is
/// above 100 % (a real overspend) and one is in the warning band.
#[tokio::test]
async fn a_metric_with_a_ratio_renders_a_progress_bar_next_to_its_number() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/inference/go/v1/usage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "usage": {
                "rolling": {"status": "ok", "percent": 30, "resetsAt": "2026-11-21T15:00:00.000Z"},
                "weekly": {"status": "rate-limited", "percent": 120},
                "monthly": {"status": "ok", "percent": 85}
            }
        })))
        .mount(&upstream)
        .await;

    let id = harness
        .create_provider(
            &mut browser,
            "opencode-go",
            &format!("{}/inference/go/openai/v1", upstream.uri()),
            UPSTREAM_KEY,
        )
        .await;

    let reply = browser.get(&format!("/providers/{id}/quota")).await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    // One track per meter, and the accessible shape the AC asks for.
    assert_eq!(
        reply.body.matches("data-quota-bar=\"").count(),
        3,
        "{}",
        reply.body
    );
    assert_eq!(
        reply.body.matches("role=\"progressbar\"").count(),
        3,
        "{}",
        reply.body
    );
    assert!(
        reply.body.contains("aria-valuenow=\"30\""),
        "{}",
        reply.body
    );
    assert!(
        reply.body.contains("aria-valuenow=\"85\""),
        "{}",
        reply.body
    );
    assert!(
        reply.body.contains("aria-valuemin=\"0\"") && reply.body.contains("aria-valuemax=\"100\""),
        "{}",
        reply.body
    );

    // 120 % is real: the width is clamped to 100, the number is not.
    assert!(
        reply.body.contains("data-quota-bar=\"100\""),
        "{}",
        reply.body
    );
    assert!(reply.body.contains("120%"), "{}", reply.body);
    assert!(
        !reply.body.contains("aria-valuenow=\"120\""),
        "aria-valuenow không được vượt 100: {}",
        reply.body
    );

    // Thresholds use the Bootstrap tokens the keys table already uses.
    assert!(reply.body.contains("bg-danger"), "{}", reply.body);
    assert!(reply.body.contains("bg-warning"), "{}", reply.body);
    // The reset line survives next to the track.
    assert!(reply.body.contains("data-quota-reset"), "{}", reply.body);
    assert!(!reply.body.contains(UPSTREAM_KEY), "{}", reply.body);

    // The width is painted by the shipped script: a template may not carry
    // `style=` (AC-1), so the fragment publishes the number and app.js paints it.
    let glue = browser.get("/static/app.js").await;
    assert_eq!(glue.status, 200);
    assert!(
        glue.body.contains("[data-quota-bar]"),
        "app.js phải tô độ rộng từ data-quota-bar: {}",
        glue.body
    );
    assert!(
        glue.body.contains(".style.width"),
        "app.js phải đặt width cho thanh: {}",
        glue.body
    );
}

/// A balance has no denominator: no track anywhere in the block, and the numbers
/// are still there — the bar is an addition, never a replacement.
#[tokio::test]
async fn a_metric_without_a_denominator_renders_no_bar_and_keeps_its_number() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/user/balance"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "is_available": true,
            "balance_infos": [{"currency": "CNY", "total_balance": "110.00"}]
        })))
        .mount(&upstream)
        .await;

    let id = harness
        .create_provider(
            &mut browser,
            "deepseek",
            &format!("{}/v1", upstream.uri()),
            UPSTREAM_KEY,
        )
        .await;

    let reply = browser.get(&format!("/providers/{id}/quota")).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        reply.body.contains("data-quota-metric="),
        "metric vẫn được render: {}",
        reply.body
    );
    assert!(reply.body.contains("110"), "{}", reply.body);
    assert!(
        !reply.body.contains("data-quota-bar"),
        "số dư tuyệt đối không có mẫu số nên không được có thanh: {}",
        reply.body
    );
    assert!(
        !reply.body.contains("role=\"progressbar\""),
        "không được bịa tỉ lệ: {}",
        reply.body
    );
}
