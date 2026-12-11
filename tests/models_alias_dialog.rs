//! `HYP-447` — creating an alias happens in a **dialog**, not on a page.
//!
//! The claims under test are the ones a browser can see, so they are asserted on
//! the served markup and on the two answer shapes of `POST /models`:
//!
//!  * `GET /models/new/dialog` is a fragment (one `<dialog>`, no page chrome) and
//!    it carries only the fields an alias needs — the long explanations and the
//!    `round_robin` knobs are gone, because they have defaults and stay editable
//!    on the alias page;
//!  * `POST /models` answered to an htmx request (`HX-Request: true`) returns
//!    fragments: a rejected body re-opens the dialog with the reason **and the
//!    typed values**, a successful one closes it and swaps the list out-of-band;
//!  * a plain form POST keeps the `303` redirect it always had — the dialog is an
//!    additional entry point, not a change to the write contract.

mod common;

use common::*;

/// Open the dialog fragment and hand back its HTML.
async fn dialog(browser: &mut Browser) -> String {
    let reply = browser.get("/models/new/dialog").await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    reply.body
}

fn has(html: &str, needle: &str) -> bool {
    html.contains(needle)
}

#[tokio::test]
async fn the_dialog_fragment_is_a_dialog_with_only_the_fields_an_alias_needs() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider(
            &mut browser,
            "deepseek",
            "https://api.deepseek.com/v1",
            UPSTREAM_KEY,
        )
        .await;
    harness.activate_model(provider_id, "deepseek-chat").await;

    let body = dialog(&mut browser).await;

    // A fragment, not a page: no chrome, and it opens itself after the swap.
    assert!(
        has(&body, r#"<dialog id="alias-dialog""#),
        "the answer is the dialog the page mounts: {body}"
    );
    assert!(has(&body, "data-open-on-swap"), "it opens itself: {body}");
    assert!(
        !has(&body, "<html") && !has(&body, "<nav"),
        "a fragment carries no page chrome: {body}"
    );
    assert!(
        has(&body, r#"hx-post="/models""#) && has(&body, r##"hx-target="#alias-dialog""##),
        "the form answers into the dialog itself: {body}"
    );

    // The fields that make an alias serve, and nothing else.
    for field in [
        "name=\"alias\"",
        "name=\"plane\"",
        "name=\"provider_id\"",
        "name=\"upstream_model\"",
        "name=\"price_in\"",
        "name=\"price_out\"",
    ] {
        assert!(has(&body, field), "missing {field}: {body}");
    }
    for knob in ["name=\"target_strategy\"", "name=\"sticky_limit\""] {
        assert!(
            !has(&body, knob),
            "{knob} has a default and stays on the alias page: {body}"
        );
    }

    // The copy that made the old form a reading exercise is gone (HYP-447).
    for noise in [
        "Không khoảng trắng",
        "micro-USD trên 1 triệu token",
        "Ví dụ DeepSeek",
        "không dùng để chặn",
    ] {
        assert!(!has(&body, noise), "still explaining {noise}: {body}");
    }
}

#[tokio::test]
async fn the_list_page_opens_the_dialog_in_place_instead_of_navigating() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let page = browser.get("/models").await;
    assert_eq!(page.status, 200, "{}", page.body);

    assert!(
        has(&page.body, r#"hx-get="/models/new/dialog""#),
        "the button fetches the dialog: {}",
        page.body
    );
    assert!(
        has(&page.body, r##"hx-target="#alias-dialog""##)
            && has(&page.body, "hx-swap=\"outerHTML\""),
        "and swaps it over the mount point: {}",
        page.body
    );
    assert!(
        has(&page.body, r#"<dialog id="alias-dialog""#),
        "the mount point exists before the first click: {}",
        page.body
    );
    assert!(
        !has(&page.body, r#"href="/models/new""#),
        "no link to the create page is left on the list: {}",
        page.body
    );
}

/// The whole point of the dialog: one submit, then the operator is back on the
/// list with the new alias, the dialog closed and a short confirmation.
#[tokio::test]
async fn a_create_from_the_dialog_closes_it_and_swaps_the_list_out_of_band() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider(
            &mut browser,
            "deepseek",
            "https://api.deepseek.com/v1",
            UPSTREAM_KEY,
        )
        .await;
    harness.activate_model(provider_id, "deepseek-chat").await;
    let csrf = browser.csrf("/models").await;

    let reply = browser
        .post_form_with_headers(
            "/models",
            &[
                ("alias", "ds-dialog"),
                ("plane", "llm"),
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "deepseek-chat"),
                ("price_in", "200000"),
                ("price_cached_in", ""),
                ("price_out", "800000"),
                ("_csrf", &csrf),
            ],
            &[("HX-Request", "true")],
        )
        .await;

    assert_eq!(
        reply.status, 200,
        "htmx cannot swap a non-2xx: {}",
        reply.body
    );
    assert!(
        has(&reply.body, r#"hx-swap-oob="outerHTML:#models-region""#),
        "the list arrives out-of-band: {}",
        reply.body
    );
    assert!(
        has(&reply.body, "ds-dialog") && has(&reply.body, "deepseek-chat"),
        "the new row is in the list: {}",
        reply.body
    );
    assert!(
        has(&reply.body, "Đã tạo model alias."),
        "the confirmation is short and in the swapped list: {}",
        reply.body
    );
    assert!(
        has(&reply.body, r#"<dialog id="alias-dialog""#),
        "the dialog replaces itself instead of lingering: {}",
        reply.body
    );
    assert!(
        !has(&reply.body, "data-open-on-swap"),
        "and it stays closed: {}",
        reply.body
    );

    // The row really is stored, and the page reload the operator did not get
    // would show the same thing.
    let page = browser.get("/models").await;
    assert!(page.body.contains("ds-dialog"));
}

/// A rejected submission must not lose what was typed: the dialog comes back
/// open, with the reason on it.
#[tokio::test]
async fn a_rejected_create_reopens_the_dialog_with_the_message_and_the_values() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider(
            &mut browser,
            "deepseek",
            "https://api.deepseek.com/v1",
            UPSTREAM_KEY,
        )
        .await;
    harness.activate_model(provider_id, "deepseek-chat").await;
    let csrf = browser.csrf("/models").await;

    // `price_out` is not a number: caught by the server, not the browser.
    let reply = browser
        .post_form_with_headers(
            "/models",
            &[
                ("alias", "ds-kept"),
                ("plane", "llm"),
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "deepseek-chat"),
                ("price_in", "123000"),
                ("price_cached_in", "45000"),
                ("price_out", "khong-phai-so"),
                ("_csrf", &csrf),
            ],
            &[("HX-Request", "true")],
        )
        .await;

    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        has(&reply.body, "data-open-on-swap"),
        "the dialog comes back open so the reason is visible: {}",
        reply.body
    );
    assert!(
        !has(&reply.body, "hx-swap-oob"),
        "nothing was written, so the list must not be touched: {}",
        reply.body
    );
    assert!(
        has(&reply.body, "alert-danger"),
        "the reason is rendered in the dialog: {}",
        reply.body
    );
    for kept in ["ds-kept", "123000", "45000"] {
        assert!(
            has(&reply.body, kept),
            "the operator's {kept} is echoed back: {}",
            reply.body
        );
    }

    // Nothing was stored.
    let page = browser.get("/models").await;
    assert!(!page.body.contains("ds-kept"));
}

/// The write contract itself is unchanged for a non-htmx client.
#[tokio::test]
async fn a_plain_form_post_still_redirects() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider(
            &mut browser,
            "deepseek",
            "https://api.deepseek.com/v1",
            UPSTREAM_KEY,
        )
        .await;
    harness.activate_model(provider_id, "deepseek-chat").await;
    let csrf = browser.csrf("/models/new").await;

    let reply = browser
        .post_form(
            "/models",
            &[
                ("alias", "ds-plain"),
                ("plane", "llm"),
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "deepseek-chat"),
                ("price_in", "200000"),
                ("price_cached_in", ""),
                ("price_out", "800000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    assert_eq!(reply.location.as_deref(), Some("/models?ok=alias_created"));
}
