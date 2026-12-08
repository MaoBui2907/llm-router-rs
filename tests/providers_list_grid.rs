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

/// AC-2 (HYP-405): the grid is **fixed by preset**. Every supported provider has
/// a card whether or not it has a row, so an empty install already shows four
/// cards — and one configured provider does not change the count.
#[tokio::test]
async fn the_grid_shows_every_preset_even_before_it_is_configured() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    // Nothing configured: every supported provider is still on screen.
    // HYP-412: `verathos` (decision-only) is a preset like any other and gets
    // exactly one card — 5 presets, 5 cards, no second card type.
    let page = browser.get("/providers").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(
        page.body.matches("<li class=\"provider-card").count(),
        5,
        "one card per preset before anything is configured: {}",
        page.body
    );
    for slug in [
        "deepseek",
        "openrouter",
        "commandcode",
        "ollama",
        "verathos",
    ] {
        let card = card_block(&page.body, slug);
        assert!(
            card.contains("chưa cấu hình"),
            "an unconfigured preset says so in words ({slug}): {card}"
        );
        assert!(
            card.contains("provider-card is-unconfigured") || card.contains("is-unconfigured"),
            "and carries a distinguishable state class ({slug}): {card}"
        );
        assert!(
            card.contains(&format!("action=\"/providers/preset/{slug}/enable\"")),
            "its switch provisions the row lazily ({slug}): {card}"
        );
        assert!(
            card.contains("aria-pressed=\"false\""),
            "an unconfigured card is not reported as on ({slug}): {card}"
        );
    }

    // One configured provider: still exactly four cards, and the other three keep
    // their unconfigured state.
    harness
        .create_provider(
            &mut browser,
            "openrouter",
            "https://openrouter.ai/api/v1",
            "sk-x",
        )
        .await;
    let page = browser.get("/providers").await;
    assert_eq!(
        page.body.matches("<li class=\"provider-card").count(),
        5,
        "configuring a preset must not add a card: {}",
        page.body
    );
    let openrouter = card_block(&page.body, "openrouter");
    assert!(
        openrouter.contains("aria-pressed=\"true\""),
        "the configured preset reports on: {openrouter}"
    );
    assert!(
        !openrouter.contains("chưa cấu hình"),
        "a configured preset is no longer unconfigured: {openrouter}"
    );
    assert!(
        page.body.contains(">chưa cấu hình<"),
        "the other three presets stay unconfigured: {}",
        page.body
    );

    // Every card carries exactly one decorative icon.
    for slug in ["deepseek", "openrouter", "commandcode", "ollama"] {
        let card = card_block(&page.body, slug);
        assert_eq!(
            card.matches("<svg").count(),
            1,
            "every card carries exactly one icon ({slug}): {card}"
        );
        assert!(
            card.contains("aria-hidden=\"true\""),
            "the icon is decorative — the name is beside it ({slug}): {card}"
        );
    }
    let openrouter = card_block(&page.body, "openrouter");
    let ollama = card_block(&page.body, "ollama");
    assert!(
        openrouter.contains(&format!(
            "href=\"/providers/{}",
            provider_id_after(&harness, "openrouter").await
        )),
        "a configured card links to its full page as the no-JS fallback: {openrouter}"
    );
    assert!(
        ollama.contains("href=\"/providers/new?preset=ollama\""),
        "an unconfigured card falls back to the prefilled create form: {ollama}"
    );
    // Known slugs get their own mark; unknown slugs are not on this page at all
    // any more (they are appended after the presets).
    assert!(
        !openrouter.contains(&generic_mark()),
        "openrouter must not fall through to the generic icon"
    );
}

async fn provider_id_after(harness: &Harness, name: &str) -> i64 {
    sqlx::query_scalar("SELECT id FROM provider WHERE name = ?1 AND archived_at IS NULL")
        .bind(name)
        .fetch_one(&harness.state.pool)
        .await
        .expect("the provider has a row")
}

/// AC-1 (HYP-405): two keys on one provider are **one card with two keys**, not
/// two cards. This is the whole user-visible bug, and it is exercised the way the
/// user does it — through the UI, never SQL: create the OpenRouter card from the
/// preset, then add a second key in its dialog.
#[tokio::test]
async fn two_keys_on_one_provider_stay_one_card_that_counts_both() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    // 1. The card's own switch provisions the row from the preset.
    let csrf = browser.csrf("/providers").await;
    let enabled = browser
        .post_form("/providers/preset/openrouter/enable", &[("_csrf", &csrf)])
        .await;
    assert_eq!(enabled.status, 302, "{}", enabled.body);
    let provider_id = provider_id_after(&harness, "openrouter").await;

    // 2. First key, entered in the dialog (`back` = the card, so it returns there).
    let csrf = browser.csrf("/providers").await;
    let first = browser
        .post_form(
            &format!("/providers/{provider_id}/keys"),
            &[
                ("_csrf", &csrf),
                ("label", "personal"),
                ("api_key", "sk-openrouter-key-1111"),
                ("back", "openrouter"),
            ],
        )
        .await;
    assert_eq!(first.status, 302, "{}", first.body);
    assert_eq!(
        first.location.as_deref(),
        Some("/providers?open=openrouter&ok=key_added"),
        "a key added inside the dialog returns to that dialog"
    );

    // 3. Second key on the *same* provider, also from the UI.
    let csrf = browser.csrf("/providers").await;
    let second = browser
        .post_form(
            &format!("/providers/{provider_id}/keys"),
            &[
                ("_csrf", &csrf),
                ("label", "team"),
                ("api_key", "sk-openrouter-key-2222"),
                ("back", "openrouter"),
            ],
        )
        .await;
    assert_eq!(second.status, 302, "{}", second.body);

    // 4. One card, and it counts both keys.
    let page = browser.get("/providers").await;
    assert_eq!(
        page.body.matches("<li class=\"provider-card").count(),
        5,
        "one card per preset, never one per key: {}",
        page.body
    );
    let card = card_block(&page.body, "openrouter");
    assert!(
        card.contains("2 key"),
        "the card reports the pool size: {card}"
    );

    // 5. The dialog shows both keys (last 4 only) — the pool lives in the card.
    let dialog = browser.get("/providers/dialog?preset=openrouter").await;
    assert_eq!(dialog.status, 200, "{}", dialog.body);
    // NOTE: the fragment is the dialog *body*; it is not a full page.
    assert!(
        !dialog.body.contains("<html"),
        "the dialog route returns a fragment, not a page: {}",
        dialog.body
    );
    let dialog = browser.get(&format!("/providers/{provider_id}")).await;
    assert_eq!(dialog.status, 200);
    for last4 in ["1111", "2222"] {
        assert!(
            dialog.body.contains(&format!("••••{last4}")),
            "the pool lists key {last4} masked: {}",
            dialog.body
        );
    }
    for leaked in [
        "sk-openrouter-key-1111",
        "sk-openrouter-key-2222",
        "v1:",
        "fingerprint",
    ] {
        assert!(
            !dialog.body.contains(leaked),
            "the key card leaked {leaked:?}"
        );
    }
}

/// AC-3 (HYP-405): clicking a card opens a dialog **in place**. The markup that
/// makes that work is htmx into one page-level `<dialog>`, with the URL explicitly
/// left alone (`hx-push-url="false"`), plus a plain `href` fallback so the page
/// still works without JavaScript.
#[tokio::test]
async fn a_card_opens_a_dialog_without_navigating() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    // Long enough that "the page does not contain this string" is a real
    // assertion rather than one that passes because the fixture is 4 chars.
    let upstream_key = format!("sk-or-v1-FIXTURE-{}", "a1b2c3d4e5f6");
    let id = harness
        .create_provider(
            &mut browser,
            "openrouter",
            "https://openrouter.ai/api/v1",
            &upstream_key,
        )
        .await;
    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    browser
        .post_form(
            &format!("/providers/{id}/keys"),
            &[
                ("_csrf", &csrf),
                ("label", "personal"),
                ("api_key", "sk-or-v1-FIXTURE-second-key-1111"),
                ("back", "openrouter"),
            ],
        )
        .await;
    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    browser
        .post_form(
            &format!("/providers/{id}"),
            &[
                ("name", "openrouter"),
                ("display_name", "OpenRouter"),
                ("base_url", "https://openrouter.ai/api/v1"),
                ("api_key", ""),
                ("extra_headers", "HTTP-Referer: https://router.example.test"),
                ("_csrf", &csrf),
            ],
        )
        .await;

    let page = browser.get("/providers").await;
    let card = card_block(&page.body, "openrouter").to_string();
    assert!(
        card.contains("hx-get=\"/providers/dialog?preset=openrouter\""),
        "the card fetches its dialog fragment: {card}"
    );
    assert!(
        card.contains("hx-target=\"#provider-dialog-body\""),
        "into the page's single dialog body: {card}"
    );
    assert!(
        card.contains("hx-push-url=\"false\""),
        "and the URL must not change (AC-3): {card}"
    );
    assert!(
        page.body.contains("<dialog id=\"provider-dialog\""),
        "the page owns one native <dialog>: {}",
        page.body
    );
    // The HTML spec only closes a modal <dialog> on Escape or an explicit
    // `close()`, so a click on the backdrop does nothing unless it is wired by
    // hand. The target comparison is what makes it the backdrop and not the
    // card: a click inside the body targets a descendant, not the <dialog>.
    assert!(
        page.body
            .contains("onclick=\"if (event.target === this) { this.close(); }\""),
        "clicking the backdrop closes the dialog: {}",
        page.body
    );

    // The fragment carries the connection facts, the header *name*, and the key
    // pool — all of it inside the dialog, with no navigation.
    let dialog = browser.get("/providers/dialog?preset=openrouter").await;
    assert_eq!(dialog.status, 200, "{}", dialog.body);
    for expected in [
        "https://openrouter.ai/api/v1",
        "HTTP-Referer",
        "••••1111",
        "Upstream keys",
    ] {
        assert!(
            dialog.body.contains(expected),
            "the dialog shows {expected:?}: {}",
            dialog.body
        );
    }
    for leaked in [
        "https://router.example.test", // header *value*
        upstream_key.as_str(),
        "sk-or-v1-FIXTURE-second-key",
        "v1:", // ciphertext prefix
        "fingerprint",
    ] {
        assert!(
            !dialog.body.contains(leaked),
            "the dialog leaked {leaked:?}: {}",
            dialog.body
        );
    }

    // An unconfigured preset still answers with its dialog (enable form).
    let dialog = browser.get("/providers/dialog?preset=ollama").await;
    assert_eq!(dialog.status, 200, "{}", dialog.body);
    assert!(
        dialog.body.contains("http://localhost:11434/v1"),
        "an unconfigured dialog shows the preset defaults: {}",
        dialog.body
    );
    assert!(
        dialog
            .body
            .contains("action=\"/providers/preset/ollama/enable\""),
        "and the form that provisions it: {}",
        dialog.body
    );

    // The dialog states the provider's on/off state: it is the only surface that
    // shows the pool while the provider is off, so it must not look live.
    let dialog = browser.get("/providers/dialog?preset=openrouter").await;
    assert_eq!(dialog.status, 200);
    assert!(
        dialog.body.contains(">bật<"),
        "an enabled provider's dialog says so: {}",
        dialog.body
    );
    assert!(
        !dialog.body.contains("Provider đang <strong>tắt</strong>"),
        "and carries no off-warning: {}",
        dialog.body
    );
    let csrf = browser.csrf("/providers").await;
    browser
        .post_form(&format!("/providers/{id}/toggle"), &[("_csrf", &csrf)])
        .await;
    let dialog = browser.get("/providers/dialog?preset=openrouter").await;
    assert_eq!(dialog.status, 200);
    assert!(
        dialog.body.contains("Provider đang <strong>tắt</strong>"),
        "a disabled provider's dialog says it is off: {}",
        dialog.body
    );
    assert!(
        dialog.body.contains("••••1111"),
        "and still lists the pool, because nothing was deleted: {}",
        dialog.body
    );

    // The full page is still reachable without JavaScript.
    let page = browser.get(&format!("/providers/{id}")).await;
    assert_eq!(page.status, 200, "the no-JS fallback page still works");
}

/// The lazy-enable endpoint is a write, so it has to behave like every other
/// write in the admin: CSRF enforced, unknown slug is a 404 (not a panic, not a
/// 500), and asking twice must not create a second row — the invariant HYP-406
/// will move into the schema is enforced in the app until then.
#[tokio::test]
async fn enabling_a_preset_is_a_guarded_idempotent_write() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    // A forged CSRF token is refused before anything is written. (An anonymous
    // client never gets this far — it is redirected to /login first.)
    let refused = browser
        .post_form("/providers/preset/openrouter/enable", &[("_csrf", "nope")])
        .await;
    assert_eq!(refused.status, 403, "AC: CSRF is enforced");
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM provider")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(rows, 0, "a rejected request writes nothing");

    // An unknown slug is a 404 with a message, never a 500.
    let csrf = browser.csrf("/providers").await;
    let unknown = browser
        .post_form(
            "/providers/preset/not-a-provider/enable",
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);
    let dialog = browser.get("/providers/dialog?preset=not-a-provider").await;
    assert_eq!(dialog.status, 404, "the dialog route agrees");

    // Enabling twice leaves exactly one live row and reports "already on".
    let csrf = browser.csrf("/providers").await;
    let first = browser
        .post_form("/providers/preset/openrouter/enable", &[("_csrf", &csrf)])
        .await;
    assert_eq!(first.status, 302);
    assert_eq!(
        first.location.as_deref(),
        Some("/providers?open=openrouter&ok=provider_created")
    );
    let csrf = browser.csrf("/providers").await;
    let second = browser
        .post_form("/providers/preset/openrouter/enable", &[("_csrf", &csrf)])
        .await;
    assert_eq!(second.status, 302, "{}", second.body);
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM provider WHERE name = 'openrouter'")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(
        rows, 1,
        "one live row per preset — no duplicate from a retry"
    );

    // The row is seeded from the preset, not from form input: base_url and
    // auth_kind are the documented values, and the app owns the uid.
    let (base_url, auth_kind, uid): (String, String, String) =
        sqlx::query_as("SELECT base_url, auth_kind, uid FROM provider WHERE name = 'openrouter'")
            .fetch_one(&harness.state.pool)
            .await
            .unwrap();
    assert_eq!(base_url, "https://openrouter.ai/api/v1");
    assert_eq!(auth_kind, "bearer");
    assert!(
        !uid.is_empty(),
        "the row is not left without an app-side uid"
    );

    // Enabling writes no key: a provider with none is still `bearer`+keyless
    // only through the documented path, so check the invariant held.
    let (cipher, last4): (String, String) = sqlx::query_as(
        "SELECT api_key_cipher, api_key_last4 FROM provider WHERE name = 'openrouter'",
    )
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    assert_eq!(cipher, "", "no key material is invented at enable time");
    assert_eq!(last4, "");
}

/// A preset whose `auth_kind` is `none` must be provisioned keyless: the B1
/// invariant is `auth_kind='none'` ⇔ zero key columns, and the enable path is a
/// new writer that could have broken it.
#[tokio::test]
async fn enabling_a_keyless_preset_creates_a_keyless_row() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let csrf = browser.csrf("/providers").await;
    let reply = browser
        .post_form("/providers/preset/ollama/enable", &[("_csrf", &csrf)])
        .await;
    assert_eq!(reply.status, 302, "{}", reply.body);
    let (auth_kind, cipher, last4, fingerprint): (String, String, String, String) = sqlx::query_as(
        "SELECT auth_kind, api_key_cipher, api_key_last4, api_key_fingerprint
           FROM provider WHERE name = 'ollama'",
    )
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    assert_eq!(auth_kind, "none");
    for (field, value) in [
        ("api_key_cipher", cipher),
        ("api_key_last4", last4),
        ("api_key_fingerprint", fingerprint),
    ] {
        assert_eq!(value, "", "a keyless preset keeps {field} empty");
    }
    let page = browser.get("/providers").await;
    let card = card_block(&page.body, "ollama");
    assert!(
        card.contains("không dùng key"),
        "and its card says it needs no key: {card}"
    );
}

/// AC-4 (HYP-405): "Thêm provider" leaves the primary action slot. The route
/// survives as a secondary footnote link for a hand-written upstream.
#[tokio::test]
async fn add_provider_is_no_longer_a_page_action() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let page = browser.get("/providers").await;
    assert_eq!(page.status, 200);

    let head_end = page
        .body
        .find("</div>\n\n<p class=\"grid-summary\"")
        .or_else(|| page.body.find("grid-summary"))
        .expect("the summary follows the page head");
    let head = &page.body[..head_end];
    assert!(
        !head.contains("href=\"/providers/new\""),
        "the page head must not offer 'Thêm provider' any more: {head}"
    );
    assert!(
        page.body.contains("<a href=\"/providers/new\">"),
        "but the route stays reachable as a secondary link: {}",
        page.body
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
        Some("/providers?open=openrouter&ok=provider_toggled"),
        "the toggle returns to the card's own dialog (HYP-405)"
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
                ("plane", "llm"),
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

/// HYP-405: the dialog holds the key pool, and the pool is a table of nowrap
/// cells (~544px minimum). A grid item defaults to `min-width: auto` — its
/// min-content width — so the column grew to 588px inside a 324px dialog at
/// 360px and the whole dialog scrolled sideways. Measured on a real browser at
/// 360/480/767/768/1024/1199/1440px: `dialog.scrollWidth == clientWidth` at all
/// seven widths once the columns can shrink. Pin the declarations that do it.
#[tokio::test]
async fn the_dialog_columns_can_shrink_below_the_key_table() {
    let harness = Harness::start().await;
    let mut browser = harness.client();
    let css = browser.get("/static/app.css").await;
    assert_eq!(css.status, 200);

    let grid = rules_for(&css.body, ".dialog-grid").join("\n");
    assert!(
        grid.contains("minmax(0, 1fr)"),
        "the dialog's grid columns start at 0, not at their content size: {grid}"
    );

    let item = rules_for(&css.body, ".dialog-section > *").join("\n");
    assert!(
        item.contains("min-width: 0"),
        "and each section may shrink, so the key table's scroller can work: {item}"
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

/// HYP-406 AC-4 — a merge keeps the **smallest id**, so after `0004` the row the
/// OpenRouter card represents may be one the admin named `openrouter-main` (that
/// name is how a second row came to exist in the first place). Stage 1 decided
/// which card a row belongs to by `name == preset.slug`, so such a row lost its
/// card *and* reappeared as a fifth, "custom" card — the same upstream twice.
/// `preset_slug` is now the identity, and this drives it through the real column.
#[tokio::test]
async fn a_merged_row_keeps_its_card_even_when_its_name_is_not_the_slug() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    // Provision from the preset, then rename the row the way a merge can leave it:
    // the editor allows any live name, and `preset_slug` must follow `base_url`.
    let csrf = browser.csrf("/providers").await;
    let enabled = browser
        .post_form("/providers/preset/openrouter/enable", &[("_csrf", &csrf)])
        .await;
    assert_eq!(enabled.status, 302, "{}", enabled.body);
    let provider_id = provider_id_after(&harness, "openrouter").await;

    let csrf = browser.csrf("/providers").await;
    let renamed = browser
        .post_form(
            &format!("/providers/{provider_id}"),
            &[
                ("_csrf", &csrf),
                ("name", "openrouter-main"),
                ("display_name", "OpenRouter"),
                ("base_url", "https://openrouter.ai/api/v1"),
                ("key_strategy", "fill_first"),
                ("key_sticky_limit", "3"),
            ],
        )
        .await;
    assert_eq!(renamed.status, 302, "{}", renamed.body);

    // `preset_slug` follows the base_url, not the name — that is what makes the
    // card survive a rename (and what the `0004` backfill relies on).
    let slug: Option<String> = sqlx::query_scalar("SELECT preset_slug FROM provider WHERE id = ?1")
        .bind(provider_id)
        .fetch_one(&harness.state.pool)
        .await
        .expect("the row is readable");
    assert_eq!(
        slug.as_deref(),
        Some("openrouter"),
        "a rename within the same upstream must not detach the row from its preset"
    );

    let page = browser.get("/providers").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(
        page.body.matches("<li class=\"provider-card").count(),
        5,
        "the renamed row is still the OpenRouter card, not an extra one: {}",
        page.body
    );
    let card = card_block(&page.body, "openrouter");
    assert!(
        card.contains(&format!("/providers/{provider_id}/toggle")),
        "the preset card drives the renamed row: {card}"
    );
    assert!(
        !page.body.contains(">openrouter-main<"),
        "and the row does not also render as a hand-written card: {}",
        page.body
    );

    // The dialog opens on the same row, so the key pool stays reachable.
    let dialog = browser.get("/providers/dialog?preset=openrouter").await;
    assert_eq!(dialog.status, 200, "{}", dialog.body);
    assert!(
        dialog
            .body
            .contains(&format!("/providers/{provider_id}/keys")),
        "the dialog's key forms point at the surviving row: {}",
        dialog.body
    );
}

/// HYP-406 AC-4 (CTO FAIL round 1) — **every** writer that creates a provider row
/// must leave `preset_slug` NOT NULL when the row belongs to a preset, because
/// `ux_provider_preset_live` is partial (`WHERE preset_slug IS NOT NULL`). A NULL
/// there does not merely skip the index: the row falls outside the preset's slot,
/// so `/providers/new` can mint a second live row for the same upstream, the
/// OpenRouter card keeps pointing at the *first* row, and the key the admin just
/// pasted becomes invisible in the dialog — the exact "2 key ⇒ 2 card" complaint
/// HYP-404 exists to fix, reached through the route stage 1 deliberately kept.
///
/// The previous round of tests all missed it because they only used paths that
/// happen to write the column: the card switch (which did not) was never checked
/// for it, and `create` was only ever exercised with a non-preset `base_url`.
#[tokio::test]
async fn every_route_that_creates_a_preset_row_stamps_preset_slug() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    // --- Path 1: the card's own switch (`/providers/preset/{slug}/enable`) ----
    let csrf = browser.csrf("/providers").await;
    let enabled = browser
        .post_form("/providers/preset/openrouter/enable", &[("_csrf", &csrf)])
        .await;
    assert_eq!(enabled.status, 302, "{}", enabled.body);
    let card_row = provider_id_after(&harness, "openrouter").await;
    let slug: Option<String> = sqlx::query_scalar("SELECT preset_slug FROM provider WHERE id = ?1")
        .bind(card_row)
        .fetch_one(&harness.state.pool)
        .await
        .expect("the card row is readable");
    assert_eq!(
        slug.as_deref(),
        Some("openrouter"),
        "the row the card switch inserts must carry its preset — NULL puts it \
         outside ux_provider_preset_live and reopens the duplicate-row hole"
    );

    // --- Path 2: `/providers/new` pointed at the same upstream is refused ------
    //
    // This is the request that used to succeed: the admin pastes a second
    // OpenRouter key on the hand-written form, gets a second row, and the card
    // never shows the key (`ux_provider_name_live` does not stop it either —
    // `openrouter-2` is a different name). It must be a 400 that says where to go,
    // not a redirect and not an opaque "unique" error.
    let csrf = browser.csrf("/providers/new").await;
    let second = browser
        .post_form(
            "/providers",
            &[
                ("_csrf", &csrf),
                ("name", "openrouter-second"),
                ("display_name", "OpenRouter thứ hai"),
                ("base_url", "https://openrouter.ai/api/v1"),
                ("api_key", "sk-openrouter-second-3333"),
                ("extra_headers", ""),
            ],
        )
        .await;
    assert_eq!(
        second.status, 400,
        "a second live row for a preset upstream must be refused, not created: {}",
        second.body
    );
    assert!(
        second.body.contains("/providers?open=openrouter")
            || second.body.contains("card openrouter")
            || second.body.contains("card <strong>openrouter")
            || second.body.contains("open card"),
        "the refusal names the card to use instead: {}",
        second.body
    );
    let live_on_upstream: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM provider
          WHERE archived_at IS NULL
            AND lower(rtrim(trim(base_url), '/')) = 'https://openrouter.ai/api/v1'",
    )
    .fetch_one(&harness.state.pool)
    .await
    .expect("the count runs");
    assert_eq!(
        live_on_upstream, 1,
        "still exactly one live row on the OpenRouter upstream"
    );

    // --- Path 3: editing a custom row onto a preset that already has a row -----
    //
    // Same invariant from the other side: the editor writes `preset_slug`, so an
    // edit that moves a hand-written upstream onto a taken preset would collide on
    // the index; it has to be explained rather than surfaced as a slug clash.
    let csrf = browser.csrf("/providers/new").await;
    let custom = browser
        .post_form(
            "/providers",
            &[
                ("_csrf", &csrf),
                ("name", "internal-vllm"),
                ("display_name", "vLLM nội bộ"),
                ("base_url", "http://vllm.internal:8000/v1"),
                ("api_key", "sk-internal-4444"),
                ("extra_headers", ""),
            ],
        )
        .await;
    assert_eq!(
        custom.status, 302,
        "a genuine custom upstream still works: {}",
        custom.body
    );
    let custom_id = provider_id_after(&harness, "internal-vllm").await;
    let slug: Option<String> = sqlx::query_scalar("SELECT preset_slug FROM provider WHERE id = ?1")
        .bind(custom_id)
        .fetch_one(&harness.state.pool)
        .await
        .expect("the custom row is readable");
    assert_eq!(
        slug, None,
        "a hand-written upstream stays outside every preset"
    );

    let csrf = browser.csrf("/providers").await;
    let moved = browser
        .post_form(
            &format!("/providers/{custom_id}"),
            &[
                ("_csrf", &csrf),
                ("name", "internal-vllm"),
                ("display_name", "vLLM nội bộ"),
                ("base_url", "https://openrouter.ai/api/v1"),
                ("key_strategy", "fill_first"),
                ("key_sticky_limit", "3"),
            ],
        )
        .await;
    assert_eq!(
        moved.status, 400,
        "moving a custom row onto a taken preset must be refused: {}",
        moved.body
    );
    let still_custom: Option<String> =
        sqlx::query_scalar("SELECT preset_slug FROM provider WHERE id = ?1")
            .bind(custom_id)
            .fetch_one(&harness.state.pool)
            .await
            .expect("the custom row survives the rejected edit");
    assert_eq!(still_custom, None, "the rejected edit changed nothing");

    // The grid is still one card per preset plus the one genuine custom upstream,
    // and the OpenRouter card still counts only the row the card owns.
    let page = browser.get("/providers").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(
        page.body.matches("<li class=\"provider-card").count(),
        6,
        "five presets + one hand-written upstream: {}",
        page.body
    );
    let card = card_block(&page.body, "openrouter");
    assert!(
        card.contains(&format!("/providers/{card_row}/toggle")),
        "the OpenRouter card still drives the row the switch created: {card}"
    );
}
