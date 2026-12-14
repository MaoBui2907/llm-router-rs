//! Provider key pool through the admin UI (T8 AC-3, AC-4, AC-6).
//!
//! Every assertion here is about the *behaviour* the operator sees: add a key,
//! reorder, disable, archive, and never — under any of those — a plaintext key or
//! ciphertext in the page. The database-level invariants (B1/B2/B3) are covered by
//! `tests/migrations_0003.rs`; this file covers the HTTP surface on top of them.

mod common;

use common::*;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY_A: &str = "sk-pool-FIXTURE-aaaa-11112222";
const KEY_B: &str = "sk-pool-FIXTURE-bbbb-33334444";
const KEY_C: &str = "sk-pool-FIXTURE-cccc-5555";
const LAST4_A: &str = "2222";
const LAST4_B: &str = "4444";
const LAST4_C: &str = "5555";

/// Reach a state the UI cannot produce, without tripping the guards: a
/// `bearer` provider whose only key is disabled.
///
/// The B1 triggers are order-sensitive by design — the key-last guard counts the
/// provider's *current* `auth_kind`, and the bearer guard only needs a
/// non-archived row — so "kind → none, disable, kind → bearer" is the one legal
/// sequence, inside a single transaction.
async fn disable_the_whole_pool(state: &llm_router::AppState, provider_id: i64) {
    let mut tx = state.pool.begin().await.unwrap();
    sqlx::query("UPDATE provider SET auth_kind = 'none' WHERE id = ?1")
        .bind(provider_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE provider_key SET enabled = 0 WHERE provider_id = ?1")
        .bind(provider_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE provider SET auth_kind = 'bearer' WHERE id = ?1")
        .bind(provider_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// The mirror of the above: empty the pool legally, for a test that then reuses
/// the provider as a keyless one.
async fn empty_the_pool(state: &llm_router::AppState, provider_id: i64) {
    let mut tx = state.pool.begin().await.unwrap();
    sqlx::query("UPDATE provider SET auth_kind = 'none' WHERE id = ?1")
        .bind(provider_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("DELETE FROM provider_key WHERE provider_id = ?1")
        .bind(provider_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// A provider with one key, created through the normal form.
async fn provider_with_one_key(harness: &Harness, browser: &mut Browser) -> i64 {
    let csrf = browser.csrf("/providers/new").await;
    let reply = browser
        .post_form(
            "/providers",
            &[
                ("name", "pooled"),
                ("display_name", "Pooled"),
                ("base_url", "https://pooled.test/v1"),
                ("api_key", KEY_A),
                ("extra_headers", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    provider_row(&harness.state, "pooled").await.id
}

async fn add_key(browser: &mut Browser, provider_id: i64, label: &str, key: &str) -> Reply {
    let csrf = browser.csrf(&format!("/providers/{provider_id}")).await;
    browser
        .post_form(
            &format!("/providers/{provider_id}/keys"),
            &[("label", label), ("api_key", key), ("_csrf", &csrf)],
        )
        .await
}

#[tokio::test]
async fn adding_a_key_shows_only_the_last_four_characters() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider_with_one_key(&harness, &mut browser).await;

    let reply = add_key(&mut browser, id, "team", KEY_B).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        reply.body.contains("Đã thêm key"),
        "the add-key answer is the key card itself, not a redirect: {}",
        reply.body
    );

    let page = browser.get(&format!("/providers/{id}")).await;
    assert_eq!(page.status, 200);
    assert!(page.body.contains("team"), "the label is shown");
    assert!(
        page.body.contains(&format!("••••{LAST4_B}")),
        "the new key is masked to its last 4 characters"
    );
    // AC-4: never the plaintext, never a fragment longer than last4.
    assert!(!page.body.contains(KEY_B), "plaintext key in HTML");
    assert!(!page.body.contains("FIXTURE"), "key fragment in HTML");
    assert!(!page.body.contains("v1:"), "ciphertext in HTML");

    // …and the storage layer holds a sealed envelope, not the key.
    let stored: String = sqlx::query_scalar(
        "SELECT api_key_cipher FROM provider_key WHERE provider_id = ?1 AND label = 'team'",
    )
    .bind(id)
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    assert!(stored.starts_with("v1:"));
    assert!(!stored.contains(KEY_B));
    assert_eq!(key_count(&harness.state, "pooled").await, 2);
}

#[tokio::test]
async fn a_duplicate_key_in_the_same_provider_is_refused_with_a_message() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider_with_one_key(&harness, &mut browser).await;

    let reply = add_key(&mut browser, id, "again", KEY_A).await;
    // Re-rendered in place at 400, so the pool stays visible while the admin fixes
    // the input — and the rejected key is never echoed back into the field.
    assert_eq!(
        reply.status, 200,
        "duplicate, re-rendered into the card: {}",
        reply.body
    );
    assert!(
        reply.body.contains("đã có key trùng"),
        "the admin is told why: {}",
        reply.body
    );
    assert!(
        !reply.body.contains(KEY_A),
        "the rejected key is not echoed"
    );
    assert!(!reply.body.contains("FIXTURE"), "not even a fragment");
    assert_eq!(key_count(&harness.state, "pooled").await, 1, "no new row");
}

#[tokio::test]
async fn keys_can_be_reordered_and_the_database_follows() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider_with_one_key(&harness, &mut browser).await;
    assert_eq!(add_key(&mut browser, id, "second", KEY_B).await.status, 200);

    let labels_in_order = |rows: Vec<(String, i64)>| {
        let mut rows = rows;
        rows.sort_by_key(|(_, priority)| *priority);
        rows.into_iter().map(|(label, _)| label).collect::<Vec<_>>()
    };
    let pool = |state: &llm_router::AppState| {
        let pool = state.pool.clone();
        async move {
            sqlx::query_as::<_, (String, i64)>(
                "SELECT label, priority FROM provider_key \
                  WHERE provider_id = ?1 AND archived_at IS NULL ORDER BY priority, id",
            )
            .bind(id)
            .fetch_all(&pool)
            .await
            .unwrap()
        }
    };

    assert_eq!(
        labels_in_order(pool(&harness.state).await),
        vec!["default".to_string(), "second".to_string()],
        "a new key is appended"
    );

    // Move "second" up: the two priorities swap, so the order is strictly
    // reversed rather than merely renumbered.
    let key = key_snapshot(&harness.state, "pooled").await;
    assert_eq!(key.label, "default", "the first key is `default`");
    let second_id: i64 = sqlx::query_scalar(
        "SELECT id FROM provider_key WHERE provider_id = ?1 AND label = 'second'",
    )
    .bind(id)
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}/keys/{second_id}/move"),
            &[("delta", "-1"), ("_csrf", &csrf)],
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(
        labels_in_order(pool(&harness.state).await),
        vec!["second".to_string(), "default".to_string()],
        "↑ swaps the row above"
    );

    // At the top edge "up" is a no-op, not an error and not a renumbering.
    let before = pool(&harness.state).await;
    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}/keys/{second_id}/move"),
            &[("delta", "-1"), ("_csrf", &csrf)],
        )
        .await;
    assert_eq!(reply.status, 200);
    assert_eq!(
        pool(&harness.state).await,
        before,
        "moving the top key up changes nothing"
    );
}

#[tokio::test]
async fn the_last_live_key_cannot_be_disabled_or_archived() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider_with_one_key(&harness, &mut browser).await;

    let key = key_snapshot(&harness.state, "pooled").await;
    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}/keys/{}/toggle", key.id),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(
        reply.status, 200,
        "refused in place, with the reason: {}",
        reply.body
    );
    assert!(
        reply.body.contains("key bật cuối cùng"),
        "the reason is actionable: {}",
        reply.body
    );
    // B1 survives the round trip: the key is still enabled.
    assert_eq!(
        key_snapshot(&harness.state, "pooled").await.enabled,
        1,
        "a bearer provider keeps its last live key"
    );

    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}/keys/{}/archive", key.id),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(
        reply.status, 200,
        "refused in place, with the reason: {}",
        reply.body
    );
    assert!(reply.body.contains("key bật cuối cùng"));
    assert_eq!(
        key_snapshot(&harness.state, "pooled").await.enabled,
        1,
        "archive of the last key is refused too"
    );
    assert_eq!(key_count(&harness.state, "pooled").await, 1);
}

#[tokio::test]
async fn a_second_key_can_be_disabled_archived_and_re_enabled() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider_with_one_key(&harness, &mut browser).await;
    assert_eq!(add_key(&mut browser, id, "spare", KEY_B).await.status, 200);

    let spare: i64 = sqlx::query_scalar(
        "SELECT id FROM provider_key WHERE provider_id = ?1 AND label = 'spare'",
    )
    .bind(id)
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();

    // Disable: still in the pool, not selectable.
    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}/keys/{spare}/toggle"),
            &[("_csrf", &csrf)],
        )
        .await;
    assert!(
        reply.body.contains("key"),
        "the toggle answer is the key card: {}",
        reply.body
    );
    let enabled: i64 = sqlx::query_scalar("SELECT enabled FROM provider_key WHERE id = ?1")
        .bind(spare)
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(enabled, 0);
    assert_eq!(
        key_snapshot(&harness.state, "pooled").await.label,
        "default",
        "the disabled key is not handed out"
    );

    // Re-enable, then archive.
    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    browser
        .post_form(
            &format!("/providers/{id}/keys/{spare}/toggle"),
            &[("_csrf", &csrf)],
        )
        .await;
    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}/keys/{spare}/archive"),
            &[("_csrf", &csrf)],
        )
        .await;
    assert!(
        reply.body.contains("Đã archive key"),
        "the archive answer is the key card with its notice: {}",
        reply.body
    );

    // Arc hived, not deleted: usage history still points at this row.
    let archived: Option<i64> =
        sqlx::query_scalar("SELECT archived_at FROM provider_key WHERE id = ?1")
            .bind(spare)
            .fetch_one(&harness.state.pool)
            .await
            .unwrap();
    assert!(archived.is_some(), "archive keeps the row");
    assert_eq!(key_count(&harness.state, "pooled").await, 2);
    assert_eq!(
        key_snapshot(&harness.state, "pooled").await.label,
        "default"
    );

    let page = browser.get(&format!("/providers/{id}")).await;
    assert!(
        !page.body.contains(&format!("••••{LAST4_B}")),
        "an archived key is no longer listed"
    );
    assert!(
        !page.body.contains(KEY_B),
        "no plaintext for an archived key"
    );
}

#[tokio::test]
async fn an_archived_key_cannot_be_toggled_back_to_life() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider_with_one_key(&harness, &mut browser).await;
    assert_eq!(add_key(&mut browser, id, "spare", KEY_B).await.status, 200);
    // A third key, so the pool still has two live keys after the archive below.
    // That is what isolates this guard: with one live key left, the *last-key*
    // guard would refuse the toggle as well and the test could not tell them
    // apart.
    assert_eq!(add_key(&mut browser, id, "third", KEY_C).await.status, 200);

    let third: i64 = sqlx::query_scalar(
        "SELECT id FROM provider_key WHERE provider_id = ?1 AND label = 'third'",
    )
    .bind(id)
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}/keys/{third}/archive"),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    // Archive is terminal. The UI does not offer the button for an archived row,
    // so this exercise a hand-written POST: flipping `enabled` on it would
    // produce a row that exists, is listed nowhere, and is selectable by nothing.
    let before: (i64, Option<i64>) =
        sqlx::query_as("SELECT enabled, archived_at FROM provider_key WHERE id = ?1")
            .bind(third)
            .fetch_one(&harness.state.pool)
            .await
            .unwrap();
    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}/keys/{third}/toggle"),
            &[("_csrf", &csrf)],
        )
        .await;
    // `key_page_error` re-renders the provider page (400) so the admin keeps the
    // pool in view — the same shape the last-live-key guard uses. The message has
    // to name the archive: the last-key message would otherwise pass this test.
    assert_eq!(
        reply.status, 200,
        "refused in place, with the reason: {}",
        reply.body
    );
    assert!(
        reply.body.contains("đã bị archive"),
        "the reason names the archive: {}",
        reply.body
    );
    let after: (i64, Option<i64>) =
        sqlx::query_as("SELECT enabled, archived_at FROM provider_key WHERE id = ?1")
            .bind(third)
            .fetch_one(&harness.state.pool)
            .await
            .unwrap();
    assert_eq!(after, before, "the refused toggle changed nothing at all");
    assert!(after.1.is_some(), "the row stays archived");

    // The two live keys still serve; the archived one is out of the rotation.
    assert_eq!(
        key_count(&harness.state, "pooled").await,
        3,
        "archive keeps the row for usage history"
    );
}

#[tokio::test]
async fn moving_a_key_that_is_not_in_this_provider_is_a_404_page() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider_with_one_key(&harness, &mut browser).await;

    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}/keys/999999/move"),
            &[("delta", "-1"), ("_csrf", &csrf)],
        )
        .await;
    assert_eq!(reply.status, 404, "{}", reply.body);
    assert!(
        reply.body.contains("Key không tồn tại trong provider này"),
        "{}",
        reply.body
    );
}

#[tokio::test]
async fn a_keyless_provider_can_gain_its_first_key_and_becomes_bearer() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let csrf = browser.csrf("/providers/new").await;
    let reply = browser
        .post_form(
            "/providers",
            &[
                ("name", "local"),
                ("display_name", "Local"),
                ("base_url", "https://local.test/v1"),
                ("api_key", ""),
                ("extra_headers", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let row = provider_row(&harness.state, "local").await;
    assert_eq!(row.auth_kind, "none");

    // The add form is also the "switch to bearer" action: `promote_none_to_bearer`
    // inserts the key sleeping, flips the kind and enables it in one transaction,
    // because insert-guard and bearer-guard would deadlock in any other order.
    let reply = add_key(&mut browser, row.id, "first", KEY_C).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        reply.body.contains("Đã thêm key"),
        "the promote-to-bearer add answers the card too: {}",
        reply.body
    );
    let row = provider_row(&harness.state, "local").await;
    assert_eq!(row.auth_kind, "bearer", "promoted by adding its first key");
    let key = key_snapshot(&harness.state, "local").await;
    assert_eq!(key.enabled, 1);
    assert_eq!(key.api_key_last4, LAST4_C);
    assert_eq!(key.aad_kind, "provider_key_uid");

    // …and the provider form can do the same thing from scratch.
    empty_the_pool(&harness.state, row.id).await;
    let csrf = browser.csrf(&format!("/providers/{}", row.id)).await;
    let reply = browser
        .post_form(
            &format!("/providers/{}", row.id),
            &[
                ("name", "local"),
                ("display_name", "Local"),
                ("base_url", "https://local.test/v1"),
                ("api_key", KEY_C),
                ("extra_headers", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);

    let row = provider_row(&harness.state, "local").await;
    assert_eq!(row.auth_kind, "bearer", "the provider is promoted");
    let key = key_snapshot(&harness.state, "local").await;
    assert_eq!(key.enabled, 1);
    assert_eq!(key.api_key_last4, LAST4_C);
    assert_eq!(key.aad_kind, "provider_key_uid");

    let page = browser.get(&format!("/providers/{}", row.id)).await;
    assert!(page.body.contains(&format!("••••{LAST4_C}")));
    assert!(!page.body.contains(KEY_C), "no plaintext after promotion");
}

#[tokio::test]
async fn removing_the_key_turns_the_provider_keyless_and_archives_the_pool() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider_with_one_key(&harness, &mut browser).await;
    assert_eq!(add_key(&mut browser, id, "second", KEY_B).await.status, 200);

    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}"),
            &[
                ("name", "pooled"),
                ("display_name", "Pooled"),
                ("base_url", "https://pooled.test/v1"),
                ("api_key", ""),
                ("extra_headers", ""),
                ("remove_key", "on"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);

    let row = provider_row(&harness.state, "pooled").await;
    assert_eq!(row.auth_kind, "none");
    assert_eq!(row.api_key_cipher, "", "the provider row is still blank");
    let live: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM provider_key WHERE provider_id = ?1 AND archived_at IS NULL",
    )
    .bind(id)
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    assert_eq!(live, 0, "the whole pool is archived");
    assert_eq!(key_count(&harness.state, "pooled").await, 2, "rows survive");

    let page = browser.get(&format!("/providers/{id}")).await;
    assert!(page.body.contains("không dùng key"), "the UI says so");
    assert!(!page.body.contains(KEY_A) && !page.body.contains(KEY_B));
}

#[tokio::test]
async fn replacing_the_key_on_the_provider_form_archives_the_old_one() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider_with_one_key(&harness, &mut browser).await;

    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}"),
            &[
                ("name", "pooled"),
                ("display_name", "Pooled"),
                ("base_url", "https://pooled.test/v1"),
                ("api_key", KEY_B),
                ("extra_headers", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);

    let key = key_snapshot(&harness.state, "pooled").await;
    assert_eq!(key.api_key_last4, LAST4_B, "the new key is live");
    assert_eq!(
        key_count(&harness.state, "pooled").await,
        2,
        "the superseded key is archived, not deleted"
    );

    let page = browser.get(&format!("/providers/{id}")).await;
    assert!(page.body.contains(&format!("••••{LAST4_B}")));
    assert!(
        !page.body.contains(&format!("••••{LAST4_A}")),
        "the archived key is gone from the page"
    );
    assert!(!page.body.contains(KEY_B), "no plaintext after replacement");
}

#[tokio::test]
async fn testing_one_key_reports_the_upstream_verdict_inline() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider_with_one_key(&harness, &mut browser).await;

    // `/models` answers 401 without credentials and 200 with a bearer token —
    // the shape that proves the key is what unlocked the endpoint.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(wiremock::matchers::header_exists("authorization"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"data":[]}"#))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    sqlx::query("UPDATE provider SET base_url = ?2 WHERE id = ?1")
        .bind(id)
        .bind(format!("{}/v1", server.uri()))
        .execute(&harness.state.pool)
        .await
        .unwrap();

    let key = key_snapshot(&harness.state, "pooled").await;
    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}/keys/{}/test", key.id),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(
        reply.status, 200,
        "the probe answers inline: {}",
        reply.body
    );
    assert_eq!(reply.header("x-provider-test-result"), Some("ok"));
    assert!(
        reply.body.contains("HTTP 200"),
        "the fragment names the status: {}",
        reply.body
    );
    assert!(
        !reply.body.contains(KEY_A),
        "the probe never echoes the key"
    );
}

#[tokio::test]
async fn a_bearer_provider_with_no_live_key_reports_a_configuration_fault() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider_with_one_key(&harness, &mut browser).await;

    // Reachable only through hand-written SQL (B1 blocks it from the UI): the
    // pool is disabled but the provider still claims `bearer`.
    disable_the_whole_pool(&harness.state, id).await;

    let csrf = browser.csrf("/providers").await;
    let reply = browser
        .post_form(&format!("/providers/{id}/test"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(reply.header("x-provider-test-result"), Some("unreachable"));
    assert!(
        reply.body.contains("chưa có key khả dụng"),
        "the operator is told the pool is empty, not that the network failed: {}",
        reply.body
    );
}

/// The provider form must not carry the pool inside a hidden field: an empty key
/// input is the only way to say "keep the keys".
#[tokio::test]
async fn the_provider_form_never_posts_a_key_back() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider_with_one_key(&harness, &mut browser).await;

    let page = browser.get(&format!("/providers/{id}")).await;
    assert_eq!(page.status, 200);
    assert!(
        page.body.contains(r#"autocomplete="new-password""#),
        "the key input is a password field the browser must not fill"
    );
    assert!(
        !page.body.contains(&format!("value=\"{KEY_A}\"")),
        "the key is never put back into a form value"
    );
}

#[tokio::test]
async fn the_pool_strategy_is_saved_from_the_key_card_and_out_of_range_is_a_400() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider_with_one_key(&harness, &mut browser).await;

    // The card renders both radios and the documented default.
    let page = browser.get(&format!("/providers/{id}")).await;
    assert!(page.body.contains(r#"value="fill_first""#), "{}", page.body);
    assert!(page.body.contains(r#"value="round_robin""#));
    assert!(
        page.body.contains(r#"name="key_sticky_limit""#),
        "the sticky limit input is on the card"
    );

    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}"),
            &[
                ("name", "pooled"),
                ("display_name", "Pooled"),
                ("base_url", "https://pooled.test/v1"),
                ("api_key", ""),
                ("extra_headers", ""),
                ("key_strategy", "round_robin"),
                ("key_sticky_limit", "5"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);

    let stored: (String, i64) =
        sqlx::query_as("SELECT key_strategy, key_sticky_limit FROM provider WHERE id = ?1")
            .bind(id)
            .fetch_one(&harness.state.pool)
            .await
            .unwrap();
    assert_eq!(stored, ("round_robin".to_string(), 5));
    // …and the pool itself was left alone: an empty key field means "keep".
    assert_eq!(key_count(&harness.state, "pooled").await, 1);
    assert_eq!(
        key_snapshot(&harness.state, "pooled").await.api_key_last4,
        LAST4_A
    );

    // The selected radio is the stored one — assert on the attributes that follow
    // the `round_robin` value rather than on the template's whitespace.
    let page = browser.get(&format!("/providers/{id}")).await;
    let at = page
        .body
        .find(r#"value="round_robin""#)
        .expect("the round_robin radio is on the page");
    // The window ends at the end of the tag, not at a fixed byte count: a fixed
    // `at + 120` slice panics (`byte index … is not a char boundary`) as soon as
    // the surrounding copy is Vietnamese and the cut lands inside a multi-byte
    // char — and it also silently changes meaning whenever the copy length does.
    let tag_end = at
        + page.body[at..]
            .find('>')
            .expect("the round_robin radio tag is closed");
    assert!(
        page.body[at..tag_end].contains("checked"),
        "the saved strategy is selected again: {}",
        &page.body[at..tag_end]
    );
    assert!(
        page.body.contains(r#"value="5""#),
        "the stored sticky limit is shown"
    );

    // Out of range is a 400 from the form validator, not a raw trigger abort.
    for bad in ["0", "101", "many"] {
        let csrf = browser.csrf(&format!("/providers/{id}")).await;
        let reply = browser
            .post_form(
                &format!("/providers/{id}"),
                &[
                    ("name", "pooled"),
                    ("display_name", "Pooled"),
                    ("base_url", "https://pooled.test/v1"),
                    ("api_key", ""),
                    ("extra_headers", ""),
                    ("key_strategy", "round_robin"),
                    ("key_sticky_limit", bad),
                    ("_csrf", &csrf),
                ],
            )
            .await;
        assert_eq!(reply.status, 400, "sticky limit {bad}: {}", reply.body);
        assert!(
            reply.body.contains("Sticky limit"),
            "the message names the field: {}",
            reply.body
        );
    }
}

#[tokio::test]
async fn an_unknown_key_strategy_is_refused_with_a_message() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider_with_one_key(&harness, &mut browser).await;

    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}"),
            &[
                ("name", "pooled"),
                ("display_name", "Pooled"),
                ("base_url", "https://pooled.test/v1"),
                ("api_key", ""),
                ("extra_headers", ""),
                ("key_strategy", "random"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 400, "form validation: {}", reply.body);
    assert!(reply.body.contains("fill_first"), "{}", reply.body);

    // The stored value is untouched.
    let stored: String = sqlx::query_scalar("SELECT key_strategy FROM provider WHERE id = ?1")
        .bind(id)
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(stored, "fill_first");
}

/// HYP-462: the key card's strategy form posts the strategy **alone**. The dialog
/// no longer prints the upstream address, so there is no hidden `base_url`/`name`
/// to echo back; the endpoint therefore writes the two strategy columns and
/// leaves every other provider column where it was.
#[tokio::test]
async fn the_strategy_form_saves_posting_no_provider_field_at_all() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider_with_one_key(&harness, &mut browser).await;

    let before: (String, String, String) =
        sqlx::query_as("SELECT name, display_name, base_url FROM provider WHERE id = ?1")
            .bind(id)
            .fetch_one(&harness.state.pool)
            .await
            .unwrap();

    let csrf = browser.csrf(&format!("/providers/{id}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{id}"),
            &[
                ("_csrf", &csrf),
                ("intent", "key_strategy"),
                ("key_strategy", "round_robin"),
                ("key_sticky_limit", "5"),
            ],
        )
        .await;
    assert_eq!(
        reply.status, 200,
        "the answer is the card fragment, not a page: {}",
        reply.body
    );
    assert!(
        reply.body.contains("data-keys-card"),
        "the swap target came back: {}",
        reply.body
    );
    assert!(
        reply.body.contains(r#"value="round_robin""#),
        "and it re-renders with the saved choice checked: {}",
        reply.body
    );

    let after: (String, i64, String, String, String) = sqlx::query_as(
        "SELECT key_strategy, key_sticky_limit, name, display_name, base_url \
           FROM provider WHERE id = ?1",
    )
    .bind(id)
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    assert_eq!(
        (after.0.as_str(), after.1),
        ("round_robin", 5),
        "the strategy landed"
    );
    assert_eq!(
        (after.2, after.3, after.4),
        before,
        "nothing else moved: no field was posted, so no column may be rewritten"
    );
    assert_eq!(
        key_count(&harness.state, "pooled").await,
        1,
        "and the pool is untouched"
    );

    // A rejected strategy is still the operator's to see: the card comes back at
    // 200 with the reason on it (htmx drops a 4xx swap), and nothing is written.
    for (strategy, sticky, needle) in [
        ("round_robin", "0", "Sticky limit"),
        ("random", "3", "fill_first"),
    ] {
        let csrf = browser.csrf(&format!("/providers/{id}")).await;
        let reply = browser
            .post_form(
                &format!("/providers/{id}"),
                &[
                    ("_csrf", &csrf),
                    ("intent", "key_strategy"),
                    ("key_strategy", strategy),
                    ("key_sticky_limit", sticky),
                ],
            )
            .await;
        assert_eq!(reply.status, 200, "{strategy}/{sticky}: {}", reply.body);
        assert!(
            reply.body.contains(needle),
            "the card names the field: {}",
            reply.body
        );
        let stored: (String, i64) =
            sqlx::query_as("SELECT key_strategy, key_sticky_limit FROM provider WHERE id = ?1")
                .bind(id)
                .fetch_one(&harness.state.pool)
                .await
                .unwrap();
        assert_eq!(
            stored,
            ("round_robin".to_string(), 5),
            "{strategy}/{sticky} wrote nothing"
        );
    }
}

// ---------------------------------------------------------------------------
// N2 — the pool order is a promise, not an implementation detail
//
// `select_fill_first` is what the proxy calls to pick the credential
// (`src/proxy/mod.rs`), so `ORDER BY priority, id` is the behaviour the ↑/↓
// buttons and T10's strategy matrix are built on. A test that only reads
// `provider_key` back cannot catch a flipped sort — it has to watch the key that
// actually leaves for the upstream.

/// A wiremock upstream that accepts any chat completion, so the test can read the
/// `Authorization` header it received.
async fn upstream_chat() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(
                serde_json::json!({
                    "id": "chatcmpl-1",
                    "object": "chat.completion",
                    "choices": [{
                        "index": 0,
                        "message": { "role": "assistant", "content": "pong" },
                        "finish_reason": "stop",
                    }],
                    "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 },
                })
                .to_string(),
                "application/json",
            ),
        )
        .mount(&server)
        .await;
    server
}

/// The bearer token of the last upstream request.
async fn last_authorization(server: &MockServer) -> String {
    let requests = server.received_requests().await.unwrap_or_default();
    let last = requests.last().expect("the upstream was called");
    last.headers
        .get("authorization")
        .expect("the proxy sends an Authorization header to a bearer provider")
        .to_str()
        .unwrap()
        .trim_start_matches("Bearer ")
        .to_string()
}

/// One chat completion for `alias`, returning the reply so a caller can assert on
/// the status when it is about something else.
async fn chat(harness: &Harness, alias: &str, key: &str) -> Reply {
    harness
        .client()
        .post_raw(
            "/v1/chat/completions",
            format!(r#"{{"model":"{alias}","messages":[{{"role":"user","content":"ping"}}]}}"#)
                .into_bytes(),
            &[
                ("content-type", "application/json"),
                ("authorization", &format!("Bearer {key}")),
            ],
        )
        .await
}

#[tokio::test]
async fn the_key_with_the_smallest_priority_is_the_one_sent_upstream() {
    let server = upstream_chat().await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    // Provider A: two keys, the second one appended (priority 10).
    let a = harness
        .create_provider(&mut browser, "aaa", &format!("{}/v1", server.uri()), KEY_A)
        .await;
    assert_eq!(add_key(&mut browser, a, "second", KEY_B).await.status, 200);
    assert_eq!(
        harness
            .create_alias(&mut browser, "ds-flash", a, "mock-model", 100, None, 200)
            .await
            .status,
        303
    );

    let (client_key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    // Plain order: the first key wins. This is the default the operator never
    // has to think about.
    assert_eq!(chat(&harness, "ds-flash", &client_key).await.status, 200);
    assert_eq!(
        last_authorization(&server).await,
        KEY_A,
        "fill_first must hand out `(priority, id)` smallest — key #1"
    );

    // Move the second key up through the UI, exactly as an operator would.
    let second: i64 = sqlx::query_scalar(
        "SELECT id FROM provider_key WHERE provider_id = ?1 AND label = 'second'",
    )
    .bind(a)
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    let csrf = browser.csrf(&format!("/providers/{a}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{a}/keys/{second}/move"),
            &[("delta", "-1"), ("_csrf", &csrf)],
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    // ↑ is not cosmetic: the very next request carries the other key.
    assert_eq!(chat(&harness, "ds-flash", &client_key).await.status, 200);
    assert_eq!(
        last_authorization(&server).await,
        KEY_B,
        "after ↑ the moved key is the one the proxy decrypts and sends"
    );

    // Disabling a key removes it from the rotation, not just from the page.
    let first: i64 = sqlx::query_scalar(
        "SELECT id FROM provider_key WHERE provider_id = ?1 AND label = 'default'",
    )
    .bind(a)
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    let csrf = browser.csrf(&format!("/providers/{a}")).await;
    let reply = browser
        .post_form(
            &format!("/providers/{a}/keys/{first}/toggle"),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(chat(&harness, "ds-flash", &client_key).await.status, 200);
    assert_eq!(
        last_authorization(&server).await,
        KEY_B,
        "the disabled key is skipped, so the enabled one keeps serving"
    );
}
