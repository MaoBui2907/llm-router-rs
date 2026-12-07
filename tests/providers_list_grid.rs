//! HYP-399: `GET /providers` is a card grid, not a table (`docs/ui.md` §6.3).
//!
//! The point of these tests is the part a screenshot cannot check: that the
//! redesign kept the *contract* — the toggle really toggles through the same
//! `POST /providers/{id}/toggle` + `_csrf`, Test still targets `#probe-{id}`,
//! Archive is still a form, and no key material became renderable along the way.
//!
//! Two things a string assertion *can* do about layout, and both are pinned
//! here because they already broke once:
//!
//! 1. **The breakpoints** (4/3/2/1 columns) are read out of the stylesheet the
//!    server actually serves, in `the_grid_pins_the_documented_breakpoints_in_css`.
//! 2. **The probe answer must be allowed to wrap** — see
//!    `a_long_probe_answer_is_contained_by_its_card`. Before HYP-399 the answer
//!    lived in a `<td>` inside `.table-wrap { overflow: auto }`, so a 400px
//!    sentence scrolled *inside the table*. The grid has no scroller, so the
//!    same sentence pushed `document.scrollWidth` past `innerWidth` on every
//!    viewport above 480px. No string test caught it; the rule that wraps it is
//!    what this test pins.
//!
//! A real viewport measurement (and clicking Test before measuring, rather than
//! measuring an idle page) stays the QA gate's job.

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

/// The `@media <query>` blocks in `css`, cut by balanced braces rather than by
/// the first `}\n}` — an earlier version of this helper sliced on formatting and
/// would have silently pinned the wrong text the day someone added a nested
/// rule or reformatted the file.
fn media_blocks<'a>(css: &'a str, query: &str) -> Vec<&'a str> {
    let needle = format!("@media {query}");
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(rel) = css[from..].find(&needle) {
        let start = from + rel;
        // Walk from the block's opening brace to its match.
        let open = match css[start..].find('{') {
            Some(i) => start + i,
            None => break,
        };
        let mut depth = 0usize;
        let mut end = css.len();
        for (i, ch) in css[open..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = open + i + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        out.push(&css[start..end]);
        from = end;
    }
    out
}

/// The declarations of every rule whose selector list mentions `selector`, so a
/// pinned property can be checked without depending on how the file is wrapped.
fn rules_for<'a>(css: &'a str, selector: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(rel) = css[from..].find(selector) {
        let at = from + rel;
        // `selector` must start a selector, not sit inside a longer identifier.
        let starts_rule = at == 0
            || matches!(
                css.as_bytes()[at - 1],
                b'\n' | b'}' | b',' | b' ' | b'\t' | b'\r'
            );
        let body = if starts_rule {
            css[at..].find('{').map(|i| at + i)
        } else {
            None
        };
        match body {
            Some(open) => {
                let mut depth = 0usize;
                let mut end = css.len();
                for (i, ch) in css[open..].char_indices() {
                    match ch {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                end = open + i + 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                out.push(&css[open..end]);
                from = end;
            }
            None => from = at + selector.len(),
        }
    }
    out
}

/// Column counts are a design-system contract (`docs/ui.md` §7), so pin the
/// breakpoints at the source of truth: the served stylesheet.
#[tokio::test]
async fn the_grid_pins_the_documented_breakpoints_in_css() {
    let harness = Harness::start().await;
    let mut browser = harness.client();
    let css = browser.get("/static/app.css").await;
    assert_eq!(css.status, 200);

    for (query, cols) in [
        ("(min-width: 1200px)", 4),
        ("(min-width: 1024px) and (max-width: 1199px)", 3),
        ("(min-width: 768px) and (max-width: 1023px)", 2),
    ] {
        let blocks = media_blocks(&css.body, query);
        assert!(!blocks.is_empty(), "breakpoint {query} is declared");
        assert!(
            blocks.iter().any(|b| b.contains(".provider-grid")
                && b.contains(&format!("repeat({cols}, minmax(0, 1fr))"))),
            "breakpoint {query} gives .provider-grid {cols} columns: {blocks:?}"
        );
    }

    let narrow = media_blocks(&css.body, "(max-width: 767px)");
    assert!(
        narrow
            .iter()
            .any(|b| b.contains(".provider-grid") && b.contains("grid-template-columns: 1fr")),
        "a max-width: 767px rule collapses .provider-grid to one column: {narrow:?}"
    );

    assert!(
        css.body.contains("repeat(auto-fill, minmax(300px, 1fr))"),
        "the grid keeps a fluid baseline for widths no breakpoint covers"
    );
}

/// B1 (CTO review of HYP-399): the probe answer is a `.badge`, and `.badge` is
/// `white-space: nowrap` above 480px. `upstream từ chối key (401/403) · HTTP 401
/// (không auth: 401) · 1400 ms` is ~400px wide against a 276–326px card, so it
/// drew over the neighbouring card and pushed `document.scrollWidth` to 853 at
/// 768px and 1361 at 1200px. The answer must be allowed to wrap **inside** the
/// card; the card must not need a scroller to contain it.
#[tokio::test]
async fn a_long_probe_answer_is_contained_by_its_card() {
    let harness = Harness::start().await;
    let mut browser = harness.client();
    let css = browser.get("/static/app.css").await;
    assert_eq!(css.status, 200);

    // The hazard is real: the badge is nowrap in the base stylesheet, so any
    // containment has to be a deliberate, scoped override.
    assert!(
        rules_for(&css.body, ".badge")
            .iter()
            .any(|r| r.contains("white-space: nowrap")),
        "the base `.badge` is nowrap — the probe override below exists because of it"
    );

    let scoped: Vec<&str> = rules_for(&css.body, ".provider-card .probe-result")
        .into_iter()
        .chain(rules_for(
            &css.body,
            ".provider-card .probe-result > .badge",
        ))
        .collect();
    assert!(
        !scoped.is_empty(),
        "the answer inside a card's probe strip has its own rules: {scoped:?}"
    );
    let joined = scoped.join("\n");
    assert!(
        joined.contains("white-space: normal"),
        "a long probe answer wraps instead of running past the card: {joined}"
    );
    assert!(
        joined.contains("max-width: 100%") || joined.contains("overflow-wrap: anywhere"),
        "and it is bounded by the card's width: {joined}"
    );
}
