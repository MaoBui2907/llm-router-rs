//! `GET /models/new[?plane=…]` — the create form opens on the plane it was asked
//! for (`HYP-414 D1`).
//!
//! The defect these tests cover: the form always rendered `plane=llm` and always
//! preselected the first provider, so a user who wanted a decision alias had to
//! submit a body the server refused (`400 Provider '…' phục vụ LLM …`) before the
//! provider select offered anything usable. The assertions are on the rendered
//! markup, because that is what the browser shows before any script runs, and
//! because the two script-driven steps (radio change, option filtering) must
//! start from a truthful server state.

mod common;

use common::*;

/// The `<option>` element of one provider inside a rendered select.
fn option_block(html: &str, provider_id: i64) -> &str {
    let needle = format!("<option value=\"{provider_id}\"");
    let start = html
        .find(&needle)
        .unwrap_or_else(|| panic!("no <option> for provider {provider_id} in:\n{html}"));
    let rest = &html[start..];
    let end = rest.find("</option>").expect("option element closes");
    &rest[..end]
}

/// One `<input>`/`<select>` tag by `id`, from `<tag id="…"` to its `>`.
fn tag_of<'a>(html: &'a str, id: &str) -> &'a str {
    let needle = format!("id=\"{id}\"");
    let at = html
        .find(&needle)
        .unwrap_or_else(|| panic!("no element with id={id} in:\n{html}"));
    let start = html[..at].rfind('<').expect("tag opens before the id");
    let rest = &html[start..];
    let end = rest.find('>').expect("tag closes");
    &rest[..end]
}

/// Whether `markup` carries the bare attribute `name`. Split on whitespace and on
/// the characters that can glue an attribute to its neighbour (`>` at the end of a
/// tag, `/` in a self-closing one, `=`/`"` for values), so `selected>` still reads
/// as `selected` and a value that happens to contain the word does not.
fn has_attr(markup: &str, name: &str) -> bool {
    markup
        .split(|c: char| c.is_whitespace() || matches!(c, '>' | '/' | '=' | '"'))
        .any(|part| part == name)
}

fn is_checked(tag: &str) -> bool {
    has_attr(tag, "checked")
}

fn is_disabled(tag: &str) -> bool {
    has_attr(tag, "disabled")
}

fn is_selected(tag: &str) -> bool {
    has_attr(tag, "selected")
}

/// One chat-only provider and one decision-only provider, through the real admin
/// form, in the order that makes the old bug reachable: the chat provider has the
/// lower id, so "first provider" and "provider that serves decision" differ.
async fn seed_both_planes(harness: &Harness, browser: &mut Browser) -> (i64, i64) {
    let llm_id = harness
        .create_provider_with_capabilities(
            browser,
            "chat-only",
            "https://api.deepseek.com/v1",
            UPSTREAM_KEY,
            true,
            false,
        )
        .await;
    let decision_id = harness
        .create_provider_with_capabilities(
            browser,
            "decide-only",
            "https://api.verathos.ai/v1",
            UPSTREAM_KEY,
            false,
            true,
        )
        .await;
    (llm_id, decision_id)
}

#[tokio::test]
async fn create_form_defaults_to_the_llm_plane_and_an_llm_provider() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (llm_id, decision_id) = seed_both_planes(&harness, &mut browser).await;

    let page = browser.get("/models/new").await;
    assert_eq!(page.status, 200, "{}", page.body);

    assert!(
        is_checked(tag_of(&page.body, "plane_llm")),
        "llm is the default plane"
    );
    assert!(!is_checked(tag_of(&page.body, "plane_decision")));

    let llm = option_block(&page.body, llm_id);
    assert!(!is_disabled(llm), "a chat alias can use a chat provider");
    assert!(is_selected(llm), "it is the preselect");
    assert!(
        is_disabled(option_block(&page.body, decision_id)),
        "a chat-only alias must not be able to pick a decision-only provider"
    );
}

/// The regression: `?plane=decision` must open on decision, with a decision
/// provider preselected. Before the fix this page rendered `plane=llm` and
/// preselected the chat-only provider, so the only way forward was a failed
/// submit.
#[tokio::test]
async fn create_form_honours_plane_decision_from_the_query() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let (llm_id, decision_id) = seed_both_planes(&harness, &mut browser).await;

    let page = browser.get("/models/new?plane=decision").await;
    assert_eq!(page.status, 200, "{}", page.body);

    assert!(
        is_checked(tag_of(&page.body, "plane_decision")),
        "?plane=decision must render the decision radio as checked, otherwise the \
         only way to a decision alias is a 400 first"
    );
    assert!(!is_checked(tag_of(&page.body, "plane_llm")));

    let decision = option_block(&page.body, decision_id);
    assert!(
        !is_disabled(decision),
        "the decision provider has to be selectable on the decision plane"
    );
    assert!(is_selected(decision), "and it has to be the preselect");
    assert!(
        is_disabled(option_block(&page.body, llm_id)),
        "a decision alias must not be able to pick a chat-only provider"
    );
}

#[tokio::test]
async fn create_form_refuses_a_plane_it_does_not_have() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let page = browser.get("/models/new?plane=image").await;
    assert_eq!(
        page.status, 400,
        "an unknown plane is a 400, not a silent llm default: {}",
        page.body
    );
    assert!(
        page.body.contains("image"),
        "the error names the value that was refused: {}",
        page.body
    );
}

/// The plane radio changes before any submit, so the server `disabled` attribute
/// alone cannot keep the select honest. This asserts the handler ships with the
/// form (the behaviour itself is measured in a real browser by the QA gate —
/// HYP-414).
#[tokio::test]
async fn create_form_ships_the_plane_switch_for_the_provider_select() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    // A provider has to exist for the option-level attributes below to be on the
    // page at all: with an empty pool the select renders no `<option>`.
    harness
        .create_provider(
            &mut browser,
            "deepseek",
            "https://api.deepseek.com/v1",
            UPSTREAM_KEY,
        )
        .await;

    let page = browser.get("/models/new").await;
    assert_eq!(page.status, 200, "{}", page.body);

    assert!(
        page.body.contains("data-plane-form"),
        "the create form must be identifiable to the plane switch"
    );
    // HYP-447: the listener itself moved out of the template into `app.js` (the
    // same form now also renders inside the alias dialog, and a fragment's copy
    // of the script would drift from the page's). The claim is unchanged: the
    // switch ships, it just lives in the one file that owns behaviour.
    let glue = browser.get("/static/app.js").await;
    assert_eq!(glue.status, 200);
    assert!(
        glue.body.contains("name=\"plane\""),
        "the switch has to listen on the plane radios"
    );
    assert!(
        page.body.contains("data-capability"),
        "each provider option must carry its capability for the switch to filter on"
    );
    assert!(
        page.body.contains("data-label"),
        "and its plane-neutral label, so the note does not go stale after a switch"
    );
}

/// The markup of the model `<select>` (`id="upstream_model"`) on the create page.
fn model_select(html: &str) -> &str {
    let start = html
        .find("id=\"upstream_model\"")
        .unwrap_or_else(|| panic!("no model select in:\n{html}"));
    let start = html[..start].rfind('<').expect("tag opens before the id");
    let rest = &html[start..];
    let end = rest.find("</select>").expect("select closes");
    &rest[..end]
}

/// `HYP-429/T3`: the model field is a **dropdown of active models**, not free text,
/// and it only carries the models the admin activated per provider. Archived models
/// stay out so a new alias cannot be pointed at them; the server refuses them too
/// (`tests/models.rs`).
#[tokio::test]
async fn the_model_dropdown_lists_only_the_active_models_of_each_provider() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let declared = harness
        .create_provider(
            &mut browser,
            "declared",
            "https://api.deepseek.com/v1",
            UPSTREAM_KEY,
        )
        .await;
    harness.activate_model(declared, "deepseek-chat").await;
    harness.activate_model(declared, "deepseek-gone").await;
    sqlx::query(
        "UPDATE provider_model SET archived_at = 1 \
          WHERE provider_id = ?1 AND upstream_model = 'deepseek-gone'",
    )
    .bind(declared)
    .execute(&harness.state.pool)
    .await
    .unwrap();

    // A provider that never declared a model list contributes no option at all.
    let undeclared = harness
        .create_provider(
            &mut browser,
            "undeclared",
            "https://api.example.test/v1",
            UPSTREAM_KEY,
        )
        .await;

    let page = browser.get("/models/new").await;
    assert_eq!(page.status, 200, "{}", page.body);
    let select = model_select(&page.body);

    assert!(
        select.contains(&format!(
            "value=\"deepseek-chat\" data-provider=\"{declared}\""
        )),
        "the activated model is an option of its provider: {select}"
    );
    assert!(
        !select.contains("deepseek-gone"),
        "an archived model is not offered: {select}"
    );
    assert!(
        !select.contains(&format!("data-provider=\"{undeclared}\"")),
        "a provider with no active model offers nothing: {select}"
    );
    assert!(
        !page
            .body
            .contains("<input class=\"form-control\" id=\"upstream_model\""),
        "the field is no longer free text: {}",
        page.body.len()
    );
    assert!(
        page.body.contains("data-model-select"),
        "the dropdown is identifiable to the provider switch"
    );
}
