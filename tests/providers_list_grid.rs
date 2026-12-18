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
    // exactly one card — 6 presets, 6 cards, no second card type.
    let page = browser.get("/providers").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(
        page.body.matches("<li class=\"provider-card").count(),
        6,
        "one card per preset before anything is configured: {}",
        page.body
    );
    for slug in [
        "deepseek",
        "openrouter",
        "commandcode",
        "ollama",
        "verathos",
        "opencode-go",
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
        6,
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
    for slug in [
        "deepseek",
        "openrouter",
        "commandcode",
        "opencode-go",
        "ollama",
    ] {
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
    assert_eq!(enabled.status, 200, "{}", enabled.body);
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
    assert_eq!(first.status, 200, "{}", first.body);
    assert!(
        first.body.contains("Đã thêm key"),
        "the add-key answer is the key card itself, not a redirect: {}",
        first.body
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
    assert_eq!(second.status, 200, "{}", second.body);

    // 4. One card, and it counts both keys.
    let page = browser.get("/providers").await;
    assert_eq!(
        page.body.matches("<li class=\"provider-card").count(),
        6,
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
    // The unconfigured dialog's enable form must be an htmx swap onto the grid,
    // not a plain submit: the demo run of HYP-418 caught it navigating away to
    // the fragment URL, the "bấm nút loạn" bug in its smallest form.
    let fresh = browser.get("/providers/dialog?preset=openrouter").await;
    assert_eq!(fresh.status, 200, "{}", fresh.body);
    assert!(
        fresh
            .body
            .contains("hx-post=\"/providers/preset/openrouter/enable\"")
            && fresh.body.contains("hx-target=\"#providers-grid\"")
            && fresh.body.contains("hx-swap=\"outerHTML\""),
        "the enable form swaps the grid in place: {}",
        fresh.body
    );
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
    // hand. The behaviour lives in `app.js` behind `data-close-on-backdrop`
    // (HYP-417: no inline handler may exist in any template), so the markup only
    // declares the intent and the glue compares `event.target` with the dialog.
    assert!(
        page.body.contains("data-close-on-backdrop"),
        "clicking the backdrop closes the dialog: {}",
        page.body
    );
    let glue = browser.get("/static/app.js").await;
    assert_eq!(glue.status, 200);
    assert!(
        glue.body.contains("data-close-on-backdrop")
            && glue.body.contains("event.target.matches")
            && glue.body.contains("close()"),
        "and app.js is what implements it: {}",
        glue.body
    );

    // The fragment carries the provider's key pool — and, since HYP-462, nothing
    // about the connection: no base URL, no header names, no alias count, no key
    // count. The dialog is opened to manage keys, not to audit the connection.
    let dialog = browser.get("/providers/dialog?preset=openrouter").await;
    assert_eq!(dialog.status, 200, "{}", dialog.body);
    for expected in ["Upstream keys", "••••1111", "fill_first"] {
        assert!(
            dialog.body.contains(expected),
            "the dialog shows {expected:?}: {}",
            dialog.body
        );
    }
    for hidden in [
        "https://openrouter.ai/api/v1", // the upstream address (HYP-462)
        "Base URL",
        "HTTP-Referer", // header *name*
        "Alias đang bật",
        "key ·", // the pool's own count in the caption
    ] {
        assert!(
            !dialog.body.contains(hidden),
            "the dialog no longer prints {hidden:?}: {}",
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

    // An unconfigured preset still answers with its dialog (enable form) — and it
    // too stays silent about where the preset points (HYP-462).
    let dialog = browser.get("/providers/dialog?preset=ollama").await;
    assert_eq!(dialog.status, 200, "{}", dialog.body);
    assert!(
        !dialog.body.contains("http://localhost:11434/v1"),
        "an unconfigured dialog no longer prints the preset defaults: {}",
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
    assert_eq!(first.status, 200);
    assert!(
        first.body.contains("Đã tạo provider"),
        "the enable answer is the grid with its flash: {}",
        first.body
    );
    let csrf = browser.csrf("/providers").await;
    let second = browser
        .post_form("/providers/preset/openrouter/enable", &[("_csrf", &csrf)])
        .await;
    assert_eq!(second.status, 200, "{}", second.body);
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
    assert_eq!(reply.status, 200, "{}", reply.body);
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
        card.contains("role=\"switch\""),
        "the toggle is a switch, not a plain button: {card}"
    );
    assert!(
        card.contains("class=\"btn"),
        "and it is styled by the component library, not a bare button: {card}"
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
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        reply.body.contains("provider-card"),
        "the toggle answer is the grid itself (HYP-418 — no redirect at all): {}",
        reply.body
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
    assert_eq!(reply.status, 303, "alias create: {}", reply.body);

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
    assert_eq!(reply.status, 303, "provider update: {}", reply.body);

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

/// The hand-written stylesheet is gone (HYP-417 AC-1: `src/static/app.css` is
/// deleted, the UI is Bootstrap + `theme.css` tokens). What the grid tests used
/// to pin — 4/3/2/1 columns, the dialog's shrink rules, the wrapped probe answer
/// — were declarations inside that file, so they cannot be asserted any more.
///
/// The **markup anchor** is kept on purpose: stage 3 (HYP-418) rebuilds this
/// screen on Bootstrap's `row-cols-*` and must keep one `.provider-grid` per
/// card, so the grid contract has something to attach to when it is re-pinned.
#[tokio::test]
async fn the_grid_markup_survives_the_stylesheet_removal() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let page = browser.get("/providers").await;
    assert_eq!(page.status, 200);
    assert!(
        page.body.matches("provider-grid").count() >= 1,
        "every card still renders its grid container"
    );

    // The legacy stylesheet is not served at all any more: no page can depend on
    // it by accident, and a stale bookmark gets a 404 instead of dead CSS.
    assert_eq!(browser.get("/static/app.css").await.status, 404);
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
    assert_eq!(enabled.status, 200, "{}", enabled.body);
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
    assert_eq!(renamed.status, 303, "{}", renamed.body);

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
        6,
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
    assert_eq!(enabled.status, 200, "{}", enabled.body);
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
        custom.status, 303,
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
        7,
        "six presets + one hand-written upstream: {}",
        page.body
    );
    let card = card_block(&page.body, "openrouter");
    assert!(
        card.contains(&format!("/providers/{card_row}/toggle")),
        "the OpenRouter card still drives the row the switch created: {card}"
    );
}

// ---------------------------------------------------------------------------
// HYP-435 — one quota button per card, wired to the page's single dialog
// ---------------------------------------------------------------------------

/// AC-1 (HYP-435): **every** provider card — configured or not — carries exactly
/// one quota button, and the button opens the page's single dialog without
/// touching the URL.
///
/// The unconfigured case is the one that is easy to get wrong: a card with no
/// row has no `/providers/{id}/quota` to ask about, so it must not carry an
/// `hx-get` that could only 404. It declares `data-quota-unconfigured` instead
/// and `app.js` answers inside the same dialog.
#[tokio::test]
async fn every_card_has_one_quota_button_that_opens_the_page_dialog() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    // Nothing configured yet: one quota button per preset card. The count is the
    // real number of presets — HYP-441 added `opencode-go` as the sixth.
    let page = browser.get("/providers").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(
        page.body.matches("data-open-quota=").count(),
        6,
        "one quota button per card before anything is configured: {}",
        page.body
    );
    for slug in [
        "deepseek",
        "openrouter",
        "commandcode",
        "ollama",
        "verathos",
        "opencode-go",
    ] {
        let card = card_block(&page.body, slug);
        assert_eq!(
            card.matches("data-open-quota=").count(),
            1,
            "exactly one quota button on the card ({slug}): {card}"
        );
        assert!(
            card.contains(&format!("data-open-quota=\"{slug}\"")),
            "the button names its provider ({slug}): {card}"
        );
        assert!(
            card.contains(&format!("data-focus-id=\"quota-{slug}\"")),
            "focus follows the button through a grid swap ({slug}): {card}"
        );
        assert!(
            card.contains(&format!("aria-label=\"Xem quota của provider {slug}\"")),
            "the button is announced, not just drawn ({slug}): {card}"
        );
        assert!(
            card.contains("data-quota-unconfigured"),
            "a card with no row says so instead of asking a 404 ({slug}): {card}"
        );
        assert!(
            !card.contains("/quota\""),
            "there is no quota endpoint to fetch for a card with no row ({slug}): {card}"
        );
    }

    // A configured preset card fetches the read-only fragment into the dialog.
    let id = harness
        .create_provider(
            &mut browser,
            "openrouter",
            "https://openrouter.ai/api/v1",
            "sk-or-v1-FIXTURE-quota-button-9f2c1b",
        )
        .await;
    // …and a hand-written (non-preset) upstream gets the same button.
    let custom = harness
        .create_provider(
            &mut browser,
            "myupstream",
            "https://upstream.example.test/v1",
            "sk-upstream-FIXTURE-quota-button-4a1d8e",
        )
        .await;

    let page = browser.get("/providers").await;
    assert_eq!(page.status, 200, "{}", page.body);
    for (slug, provider_id) in [("openrouter", id), ("myupstream", custom)] {
        let card = card_block(&page.body, slug);
        assert_eq!(
            card.matches("data-open-quota=").count(),
            1,
            "exactly one quota button on the card ({slug}): {card}"
        );
        assert!(
            card.contains(&format!("hx-get=\"/providers/{provider_id}/quota\"")),
            "the card fetches its quota fragment ({slug}): {card}"
        );
        assert!(
            card.contains("hx-target=\"#provider-dialog-body\""),
            "into the page's single dialog body ({slug}): {card}"
        );
        assert!(
            card.contains("hx-swap=\"innerHTML\""),
            "the fragment is the dialog's body ({slug}): {card}"
        );
        assert!(
            card.contains("hx-push-url=\"false\""),
            "opening quota must not change the URL ({slug}): {card}"
        );
        assert!(
            card.contains(&format!("href=\"/providers/{provider_id}/quota\"")),
            "a browser without htmx still reaches the fragment ({slug}): {card}"
        );
        assert!(
            !card.contains("data-quota-unconfigured"),
            "a configured card has a real endpoint ({slug}): {card}"
        );
    }

    // The dialog contract HYP-400 pinned is untouched: one dialog, one mount.
    assert_eq!(
        page.body.matches("<dialog id=\"provider-dialog\"").count(),
        1,
        "the quota button must not add a second dialog: {}",
        page.body
    );
    assert_eq!(
        page.body.matches("id=\"provider-dialog-body\"").count(),
        1,
        "one htmx mount point for the whole page: {}",
        page.body
    );
}

/// The behaviour of that button lives in `app.js`, never in the markup
/// (HYP-417: zero inline handlers). This pins the two halves that are easy to
/// lose in a refactor — the unconfigured answer and the dialog-level status
/// derived from the key blocks — to the asset the page actually serves.
#[tokio::test]
async fn the_quota_button_keeps_its_behaviour_in_app_js_and_off_the_markup() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let page = browser.get("/providers").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        !page.body.contains("onclick=") && !page.body.contains("onsubmit="),
        "no inline handler may come back with the quota button: {}",
        page.body
    );
    assert!(
        !page.body.contains("style=\""),
        "no inline style either — Bootstrap utility classes only: {}",
        page.body
    );

    let glue = browser.get("/static/app.js").await;
    assert_eq!(glue.status, 200);
    for needle in [
        "data-quota-unconfigured",
        "data-quota-dialog-summary",
        "deriveQuotaStatus",
        "section[data-quota-scope=\"key\"]",
    ] {
        assert!(
            glue.body.contains(needle),
            "app.js phải còn `{needle}` — hành vi của nút quota nằm ở đây: {}",
            glue.body
        );
    }
}
/// HYP-498: enabling the `commandcode` card creates a row that already carries
/// the Provider API's required `CommandCode-Session-Id` header, sealed like any
/// header an admin types (the value is the `{session}` placeholder, not a
/// constant secret).
#[tokio::test]
async fn enabling_the_commandcode_card_carries_the_session_header() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let csrf = browser.csrf("/providers").await;
    let reply = browser
        .post_form("/providers/preset/commandcode/enable", &[("_csrf", &csrf)])
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    let (_id, preset_slug, base_url, sealed_headers): (i64, String, String, String) =
        sqlx::query_as(
            "SELECT id, preset_slug, base_url, extra_headers_json \
               FROM provider WHERE name = 'commandcode'",
        )
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(preset_slug, "commandcode");
    assert_eq!(base_url, "https://api.commandcode.ai/provider/v1");
    let sealed: std::collections::BTreeMap<String, String> =
        serde_json::from_str(&sealed_headers).unwrap();
    let session = sealed
        .get("CommandCode-Session-Id")
        .expect("the Command Code row carries CommandCode-Session-Id");
    assert!(session.starts_with("v1:"), "sealed at rest: {session}");
    assert!(
        !sealed_headers.contains("{session}"),
        "the placeholder is not stored in the clear: {sealed_headers}"
    );
}

/// HYP-441 AC-1: the `opencode-go` card is not a display-only entry — enabling it
/// creates the same bearer row every keyed preset gets, the catalogue lives
/// outside its chat base URL, and a pasted `oc_sk_…` key lands sealed (`v1:`).
#[tokio::test]
async fn enabling_the_opencode_go_card_creates_a_bearer_row_with_a_sealed_key() {
    const GO_KEY: &str = "oc_sk_FIXTURE_9f2c1b4a7d3e";
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let csrf = browser.csrf("/providers").await;
    let reply = browser
        .post_form("/providers/preset/opencode-go/enable", &[("_csrf", &csrf)])
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    let (id, base_url, auth_kind, preset_slug, enabled, supports_llm, supports_decision): (
        i64,
        String,
        String,
        String,
        i64,
        i64,
        i64,
    ) = sqlx::query_as(
        "SELECT id, base_url, auth_kind, preset_slug, enabled, supports_llm, supports_decision
           FROM provider WHERE name = 'opencode-go'",
    )
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    assert_eq!(
        base_url, "https://opencode.ai/inference/go/openai/v1",
        "chat base URL"
    );
    assert_eq!(auth_kind, "bearer");
    assert_eq!(preset_slug, "opencode-go");
    assert_eq!(enabled, 1);
    assert_eq!((supports_llm, supports_decision), (1, 0), "chat plane only");

    // Defect 1 (HYP-441): a row born from this preset carries the session header
    // the real Go chat plane demands before it even reads the key. It is stored
    // sealed, like any header an admin types — the value is a placeholder for a
    // per-conversation id, not a secret and not a constant.
    let sealed_headers: String =
        sqlx::query_scalar("SELECT extra_headers_json FROM provider WHERE id = ?1")
            .bind(id)
            .fetch_one(&harness.state.pool)
            .await
            .unwrap();
    let sealed: std::collections::BTreeMap<String, String> =
        serde_json::from_str(&sealed_headers).unwrap();
    let session = sealed
        .get("x-opencode-session")
        .expect("the Go row carries x-opencode-session");
    assert!(session.starts_with("v1:"), "sealed at rest: {session}");
    assert!(
        !sealed_headers.contains("{session}"),
        "the placeholder is not stored in the clear: {sealed_headers}"
    );

    // Paste the key the way the operator does, then read the pool back.
    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}/keys"),
            &[("label", "go"), ("api_key", GO_KEY), ("_csrf", &csrf)],
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(!reply.body.contains(GO_KEY), "plaintext key in HTML");

    let (cipher, last4): (String, String) = sqlx::query_as(
        "SELECT api_key_cipher, api_key_last4 FROM provider_key WHERE provider_id = ?1",
    )
    .bind(id)
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    assert!(cipher.starts_with("v1:"), "key sealed at rest: {cipher}");
    assert!(!cipher.contains(GO_KEY), "plaintext key in the database");
    assert_eq!(last4, "7d3e");

    // The card now shows the preset's own catalogue URL, not `{base_url}/models`.
    let page = browser.get("/providers").await;
    let card = card_block(&page.body, "opencode-go");
    assert!(
        !card.contains("chưa cấu hình"),
        "an enabled card no longer says unconfigured: {card}"
    );
}

/// HYP-458 AC-1, narrowed by HYP-462: the upstream address is printed in no
/// rendered admin surface — not the grid card, not the dashboard table, and no
/// longer the provider dialog either. It survives only as a form *input* on the
/// full provider page (`GET /providers/{id}`), which is where it is edited.
#[tokio::test]
async fn the_upstream_base_url_is_not_printed_on_any_admin_surface() {
    const ADDRESS: &str = "https://quiet-upstream.example/v1";
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = harness
        .create_provider(&mut browser, "quiet-gw", ADDRESS, "sk-quiet-FIXTURE-1a2b")
        .await;

    let grid = browser.get("/providers").await;
    assert_eq!(grid.status, 200, "{}", grid.body);
    assert!(
        !grid.body.contains(ADDRESS),
        "the card does not print base_url"
    );

    let dashboard = browser.get("/").await;
    assert_eq!(dashboard.status, 200, "{}", dashboard.body);
    assert!(
        !dashboard.body.contains(ADDRESS),
        "the dashboard table does not print base_url"
    );
    assert!(
        !dashboard.body.contains("Base URL"),
        "and its column is gone with the cell"
    );

    let dialog = browser.get(&format!("/providers/dialog?id={id}")).await;
    assert_eq!(dialog.status, 200, "{}", dialog.body);
    assert!(
        !dialog.body.contains(ADDRESS),
        "HYP-462: the dialog is keys + strategy only — not even a hidden field: {}",
        dialog.body
    );
    assert!(
        dialog.body.contains("Upstream keys") && dialog.body.contains("fill_first"),
        "but it still carries the pool and the strategy: {}",
        dialog.body
    );

    // The address is not lost from the app: the full provider page still edits it.
    let page = browser.get(&format!("/providers/{id}")).await;
    assert_eq!(page.status, 200);
    assert!(
        page.body.contains(ADDRESS),
        "the edit form is where the address lives: {}",
        page.body
    );
}

/// HYP-458 AC-2: the model-panel hint names the catalogue URL, not
/// `{chat base_url}/models` — for `opencode-go` those differ.
#[tokio::test]
async fn the_model_panel_hint_names_the_real_catalogue_url() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let csrf = browser.csrf("/providers").await;
    let reply = browser
        .post_form("/providers/preset/opencode-go/enable", &[("_csrf", &csrf)])
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let id: i64 = sqlx::query_scalar("SELECT id FROM provider WHERE name = 'opencode-go'")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();

    let page = browser.get(&format!("/providers/{id}")).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body
            .contains("https://opencode.ai/inference/go/v1/models"),
        "the hint names the preset's catalogue URL: {}",
        page.body
    );
    assert!(
        !page
            .body
            .contains("https://opencode.ai/inference/go/openai/v1/models"),
        "and never the chat base_url with /models glued on"
    );
}
