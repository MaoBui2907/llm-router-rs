//! HYP-399: `GET /providers` is a card grid, not a table (`docs/ui.md` §6.3).
//!
//! The point of these tests is the part a screenshot cannot check: that the
//! redesign kept the *contract* — the toggle really toggles through the same
//! `POST /providers/{id}/toggle` + `_csrf`, Test still targets `#probe-{id}`,
//! Archive is still a form, and no key material became renderable along the way.
//!
//! Layout itself (4/3/2/1 columns, no horizontal overflow at 360px) is not
//! asserted here: it needs a real viewport measurement, which is the QA gate's
//! job, not a string assertion's.

mod common;

use common::*;

/// One `<li …>…</li>` block, so a card can be asserted about on its own.
fn card_block<'a>(html: &'a str, name: &str) -> &'a str {
    let slug = format!(">{name}<");
    let at = html
        .find(&slug)
        .unwrap_or_else(|| panic!("card for {name} renders: {html}"));
    let start = html[..at]
        .rfind("<li class=\"provider-card")
        .expect("the title lives inside a card");
    let rest = &html[start..];
    let end = rest.find("</li>").expect("the card closes") + "</li>".len();
    &rest[..end]
}

#[tokio::test]
async fn the_provider_list_is_a_grid_of_cards_with_one_icon_each() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    harness
        .create_provider(
            &mut browser,
            "openrouter",
            "https://openrouter.ai/api/v1",
            "sk-x",
        )
        .await;
    harness
        .create_provider(
            &mut browser,
            "deepseek",
            "https://api.deepseek.com/v1",
            "sk-y",
        )
        .await;
    harness
        .create_provider(&mut browser, "my-gateway", "https://gw.local/v1", "sk-z")
        .await;

    let page = browser.get("/providers").await;
    assert_eq!(page.status, 200, "{}", page.body);

    // The table is gone, the grid is the whole list.
    assert!(
        !page.body.contains("<table"),
        "the provider list must not render a table any more: {}",
        page.body
    );
    assert!(
        page.body.contains("<ul class=\"provider-grid\">"),
        "the grid container renders: {}",
        page.body
    );
    assert_eq!(
        page.body.matches("<li class=\"provider-card").count(),
        3,
        "one card per live provider: {}",
        page.body
    );

    for name in ["openrouter", "deepseek", "my-gateway"] {
        let card = card_block(&page.body, name);
        assert_eq!(
            card.matches("<svg").count(),
            1,
            "every card carries exactly one icon ({name}): {card}"
        );
        assert!(
            card.contains("aria-hidden=\"true\""),
            "the icon is decorative — the name is beside it ({name}): {card}"
        );
        assert!(
            card.contains("class=\"provider-card-link\" href=\"/providers/"),
            "the whole card links to the configuration page ({name}): {card}"
        );
    }

    // Known slugs get their own mark; an unknown slug still gets one (generic),
    // which is what makes "add any OpenAI-compatible upstream" not look broken.
    let openrouter = card_block(&page.body, "openrouter");
    let generic = card_block(&page.body, "my-gateway");
    assert!(
        !openrouter.contains(&generic_mark()),
        "openrouter must not fall through to the generic icon"
    );
    assert!(
        generic.contains(&generic_mark()),
        "an unknown provider slug falls back to the generic icon: {generic}"
    );
}

/// The generic icon's single identifying path, copied from
/// `src/templates/providers/icons.html` — the only shape that file gives a
/// provider it does not know.
fn generic_mark() -> String {
    "<path d=\"M12.25 16H19\"/>".to_string()
}

#[tokio::test]
async fn the_card_toggle_is_a_real_switch_that_flips_the_provider() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = harness
        .create_provider(
            &mut browser,
            "openrouter",
            "https://openrouter.ai/api/v1",
            "sk-x",
        )
        .await;

    let page = browser.get("/providers").await;
    let card = card_block(&page.body, "openrouter").to_string();
    assert!(
        card.contains(&format!(
            "method=\"post\" action=\"/providers/{id}/toggle\""
        )),
        "the toggle still posts to the same endpoint: {card}"
    );
    assert!(
        card.contains("name=\"_csrf\""),
        "the toggle still carries its CSRF field: {card}"
    );
    assert!(
        card.contains("class=\"switch\""),
        "the toggle is a switch, not a plain button: {card}"
    );
    assert!(
        card.contains("aria-pressed=\"true\""),
        "a live provider reports its state to assistive tech: {card}"
    );
    assert!(
        card.contains("aria-label=\"Bật/tắt provider openrouter\""),
        "the switch is named for a screen reader: {card}"
    );
    assert!(
        card.contains(">bật<"),
        "the state is also a word, never colour alone: {card}"
    );

    // Clicking it is the same contract as before the redesign.
    let csrf = browser.csrf("/providers").await;
    let reply = browser
        .post_form(&format!("/providers/{id}/toggle"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(reply.status, 302, "{}", reply.body);
    assert_eq!(
        reply.location.as_deref(),
        Some("/providers?ok=provider_toggled")
    );

    let page = browser.get("/providers").await;
    let card = card_block(&page.body, "openrouter").to_string();
    assert!(
        card.contains("aria-pressed=\"false\""),
        "the switch now reports off: {card}"
    );
    assert!(card.contains(">tắt<"), "the word follows the state: {card}");
    assert!(
        card.contains("class=\"provider-card is-off\""),
        "a switched-off card is distinguishable without reading the badge: {card}"
    );

    // And without CSRF the endpoint is still refused — the redesign did not
    // touch the handler, and this pins that.
    let mut raw = harness.admin().await;
    let reply = raw
        .post_form(&format!("/providers/{id}/toggle"), &[("_csrf", "")])
        .await;
    assert_eq!(reply.status, 403, "{}", reply.body);
}

#[tokio::test]
async fn test_and_archive_survive_the_redesign_with_the_same_targets() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = harness
        .create_provider(
            &mut browser,
            "commandcode",
            "https://api.commandcode.ai/provider/v1",
            "sk-x",
        )
        .await;

    let page = browser.get("/providers").await;
    let card = card_block(&page.body, "commandcode").to_string();

    assert!(
        card.contains(&format!("hx-post=\"/providers/{id}/test\"")),
        "Test still uses htmx POST: {card}"
    );
    assert!(
        card.contains("hx-swap=\"innerHTML\""),
        "Test still swaps innerHTML: {card}"
    );
    assert!(
        card.contains(&format!("hx-target=\"#probe-{id}\"")),
        "Test still targets the same element id: {card}"
    );
    assert!(
        card.contains("hx-vals='{\"_csrf\":"),
        "Test still ships its CSRF token through hx-vals: {card}"
    );
    assert!(
        card.contains(&format!("id=\"probe-{id}\"")),
        "the probe target exists in the card, full width: {card}"
    );
    assert!(
        card.contains(&format!("action=\"/providers/{id}/archive\"")),
        "Archive is still a real form post: {card}"
    );
    assert!(
        card.contains("Archive"),
        "the archive button is labelled: {card}"
    );

    // The probe endpoint itself is untouched: it still answers into its target.
    let reply = browser.get(&format!("/providers/{id}/models")).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
}

#[tokio::test]
async fn a_card_shows_pool_size_alias_count_and_header_names_but_never_a_secret() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    // Built at runtime so no literal credential sits in this file.
    let upstream_key = format!("sk-upstream-FIXTURE-{}", "a1b2c3d4");
    let id = harness
        .create_provider(
            &mut browser,
            "openrouter",
            "https://openrouter.ai/api/v1",
            &upstream_key,
        )
        .await;

    // One live alias, so the card has a number that is not zero.
    let csrf = browser.csrf("/models/new").await;
    let reply = browser
        .post_form(
            "/models",
            &[
                ("alias", "or-sonnet"),
                ("provider_id", &id.to_string()),
                ("upstream_model", "anthropic/claude-sonnet-4.5"),
                ("price_in", "3000000"),
                ("price_out", "15000000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 302, "alias create: {}", reply.body);

    // And static attribution headers, whose *names* the card must show.
    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}"),
            &[
                ("name", "openrouter"),
                ("display_name", "openrouter"),
                ("base_url", "https://openrouter.ai/api/v1"),
                ("api_key", ""),
                (
                    "extra_headers",
                    "HTTP-Referer: https://router.example.test\nX-Title: llm-router",
                ),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 302, "provider update: {}", reply.body);

    let page = browser.get("/providers").await;
    let card = card_block(&page.body, "openrouter").to_string();

    assert!(
        card.contains("1 key"),
        "the card states the pool size: {card}"
    );
    assert!(
        card.contains(">1<"),
        "the card states how many aliases are live: {card}"
    );
    assert!(
        card.contains("HTTP-Referer"),
        "header names are shown: {card}"
    );
    assert!(
        card.contains("X-Title"),
        "every header name is shown: {card}"
    );

    // Nothing secret, anywhere on the page.
    for forbidden in [
        upstream_key.as_str(),
        "FIXTURE",
        "v1:",                         // ciphertext prefix
        "https://router.example.test", // header *value*
        "ROUTER_MASTER_KEY",
        "fingerprint",
    ] {
        assert!(
            !page.body.contains(forbidden),
            "the provider list leaked {forbidden:?}"
        );
    }
}

#[tokio::test]
async fn a_keyless_provider_says_so_in_words_on_its_card() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    // Ollama is the keyless preset (`auth_kind = "none"`).
    harness
        .create_provider(&mut browser, "ollama", "http://127.0.0.1:11434/v1", "")
        .await;

    let page = browser.get("/providers").await;
    let card = card_block(&page.body, "ollama").to_string();
    assert!(
        card.contains("không dùng key"),
        "a keyless provider is labelled, not mistaken for an empty pool: {card}"
    );
    assert!(
        card.contains('—'),
        "and its key field shows a dash rather than an empty gap: {card}"
    );
}

/// Column counts are a design-system contract (`docs/ui.md` §7), so pin the
/// breakpoints at the source of truth: the served stylesheet. A real viewport
/// measurement is the QA gate's job; this test only stops the rules from being
/// deleted or renamed while the doc keeps claiming 4/3/2/1.
#[tokio::test]
async fn the_grid_pins_the_documented_breakpoints_in_css() {
    let harness = Harness::start().await;
    let mut browser = harness.client();
    let css = browser.get("/static/app.css").await;
    assert_eq!(css.status, 200);

    for (query, cols) in [
        ("(min-width: 1200px)", 4),
        ("(min-width: 1024px) and (max-width: 1199px)", 3),
        ("(min-width: 769px) and (max-width: 1023px)", 2),
    ] {
        let block_start = css
            .body
            .find(&format!("@media {query}"))
            .unwrap_or_else(|| panic!("breakpoint {query} is declared"));
        let block = &css.body[block_start..];
        let block = &block[..block.find("}\n}").map(|i| i + 2).unwrap_or(block.len())];
        assert!(
            block.contains(".provider-grid")
                && block.contains(&format!("repeat({cols}, minmax(0, 1fr))")),
            "breakpoint {query} gives .provider-grid {cols} columns: {block}"
        );
    }

    // The single-column fallback for ≤768 lives inside the shared narrow-screen
    // rule, which is the `max-width: 768px` block containing `.provider-grid`.
    let narrow_ok = css
        .body
        .match_indices("@media (max-width: 768px)")
        .any(|(at, _)| {
            let rest = &css.body[at..];
            let end = rest.find("\n}\n").map(|i| i + 2).unwrap_or(rest.len());
            let block = &rest[..end];
            block.contains(".provider-grid") && block.contains("grid-template-columns: 1fr")
        });
    assert!(
        narrow_ok,
        "a max-width: 768px rule collapses .provider-grid to one column"
    );

    assert!(
        css.body.contains("repeat(auto-fill, minmax(300px, 1fr))"),
        "the grid keeps a fluid baseline for widths no breakpoint covers"
    );
}
