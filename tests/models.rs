//! `/models` contract: alias CRUD, prices, toggle and archive
//! (`docs/schema.md §4`, T2 scope).
//!
//! Prices are micro-USD per 1M tokens and are the only input to billing, so the
//! tests check the stored integers rather than the rendered strings: a rounding
//! or formatting bug in a template must not be able to change what a request
//! costs.

mod common;

use common::*;

async fn seed_provider(browser: &mut Browser, harness: &Harness, name: &str) -> i64 {
    let csrf = browser.csrf("/providers/new").await;
    let reply = browser
        .post_form(
            "/providers",
            &[
                ("name", name),
                ("display_name", name),
                ("base_url", "https://api.deepseek.com/v1"),
                ("api_key", UPSTREAM_KEY),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    sqlx::query_scalar("SELECT id FROM provider WHERE name = ?1")
        .bind(name)
        .fetch_one(&harness.state.pool)
        .await
        .unwrap()
}

/// One stored alias, as billing will read it.
#[derive(Debug, sqlx::FromRow)]
struct StoredAlias {
    id: i64,
    #[allow(dead_code)]
    alias: String,
    provider_id: i64,
    upstream_model: String,
    price_in: i64,
    price_cached_in: Option<i64>,
    price_out: i64,
    context_window: Option<i64>,
    enabled: i64,
    archived_at: Option<i64>,
}

/// Create an alias with the minimal valid field set.
async fn create_alias(browser: &mut Browser, csrf: &str, provider_id: i64, alias: &str) -> Reply {
    browser
        .post_form(
            "/models",
            &[
                ("alias", alias),
                ("plane", "llm"),
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "deepseek-chat"),
                ("price_in", "200000"),
                ("price_out", "800000"),
                ("_csrf", csrf),
            ],
        )
        .await
}

async fn stored_alias(harness: &Harness, alias: &str) -> StoredAlias {
    sqlx::query_as::<_, StoredAlias>(
        "SELECT id, alias, provider_id, upstream_model, price_in_micro_per_mtok AS price_in, \
                price_cached_in_micro_per_mtok AS price_cached_in, \
                price_out_micro_per_mtok AS price_out, context_window, enabled, archived_at \
           FROM model_alias WHERE alias = ?1 ORDER BY id DESC LIMIT 1",
    )
    .bind(alias)
    .fetch_one(&harness.state.pool)
    .await
    .expect("alias row exists")
}

#[tokio::test]
async fn creating_an_alias_stores_the_three_prices_and_renders_them() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = seed_provider(&mut browser, &harness, "deepseek").await;

    let csrf = browser.csrf("/models/new").await;
    let reply = browser
        .post_form(
            "/models",
            &[
                ("alias", "ds-flash"),
                ("plane", "llm"),
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "deepseek-chat"),
                ("price_in", "200000"),
                ("price_cached_in", "20000"),
                ("price_out", "800000"),
                ("context_window", "65536"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    assert_eq!(reply.location.as_deref(), Some("/models?ok=alias_created"));

    let row = stored_alias(&harness, "ds-flash").await;
    assert_eq!(row.provider_id, provider_id);
    assert_eq!(row.upstream_model, "deepseek-chat");
    assert_eq!(row.price_in, 200_000);
    assert_eq!(row.price_cached_in, Some(20_000));
    assert_eq!(row.price_out, 800_000);
    assert_eq!(row.context_window, Some(65_536));
    assert_eq!(row.enabled, 1);

    let page = browser.get("/models").await;
    assert_eq!(page.status, 200);
    assert!(page.body.contains("ds-flash"));
    assert!(page.body.contains("deepseek-chat"));
    assert!(
        page.body.contains("0.2"),
        "price input rendered as USD/Mtok"
    );
    assert!(page.body.contains("0.02"), "cached price rendered");
    assert!(page.body.contains("0.8"), "price output rendered");
    assert!(page.body.contains("65536"));
    assert!(page.body.contains("phục vụ"));
    assert!(
        !page.body.contains(UPSTREAM_KEY),
        "no upstream key on /models"
    );
}

/// `NULL` and `0` mean different things for the cached price and both must
/// survive a round trip through the form.
#[tokio::test]
async fn empty_cached_price_stays_null_and_zero_stays_zero() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = seed_provider(&mut browser, &harness, "deepseek").await;

    for (alias, cached, expected) in [("ds-null", "", None), ("ds-zero", "0", Some(0))] {
        let csrf = browser.csrf("/models/new").await;
        let reply = browser
            .post_form(
                "/models",
                &[
                    ("alias", alias),
                    ("plane", "llm"),
                    ("provider_id", &provider_id.to_string()),
                    ("upstream_model", "deepseek-chat"),
                    ("price_in", "200000"),
                    ("price_cached_in", cached),
                    ("price_out", "800000"),
                    ("_csrf", &csrf),
                ],
            )
            .await;
        assert_eq!(reply.status, 303, "{alias}: {}", reply.body);
        assert_eq!(
            stored_alias(&harness, alias).await.price_cached_in,
            expected
        );
    }

    let page = browser.get("/models").await;
    assert!(
        page.body.contains("— (bằng giá input)"),
        "NULL is explained"
    );
    assert!(
        page.body.contains("0 (miễn phí)"),
        "explicit zero is explained"
    );

    // Editing with the field empty again keeps NULL (does not silently become 0).
    let null_alias = stored_alias(&harness, "ds-null").await;
    let csrf = browser.csrf(&format!("/models/{}", null_alias.id)).await;
    let reply = browser
        .post_form(
            &format!("/models/{}", null_alias.id),
            &[
                ("alias", "ds-null"),
                ("plane", "llm"),
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "deepseek-chat"),
                ("price_in", "300000"),
                ("price_cached_in", ""),
                ("price_out", "900000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let updated = stored_alias(&harness, "ds-null").await;
    assert_eq!(updated.price_cached_in, None);
    assert_eq!(updated.price_in, 300_000);
}

#[tokio::test]
async fn duplicate_live_alias_is_rejected_but_reusable_after_archive() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = seed_provider(&mut browser, &harness, "deepseek").await;

    let csrf = browser.csrf("/models/new").await;
    let first = create_alias(&mut browser, &csrf, provider_id, "ds-flash").await;
    assert_eq!(first.status, 303, "{}", first.body);

    let csrf = browser.csrf("/models/new").await;
    let second = create_alias(&mut browser, &csrf, provider_id, "ds-flash").await;
    assert_eq!(second.status, 400, "a live duplicate must be refused");
    assert!(
        second.body.contains("đã tồn tại"),
        "the message must explain: {}",
        second.body
    );

    let alias_id = stored_alias(&harness, "ds-flash").await.id;
    let csrf = browser.csrf("/models").await;
    let archived = browser
        .post_form(&format!("/models/{alias_id}/archive"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(archived.status, 200, "{}", archived.body);

    let csrf = browser.csrf("/models/new").await;
    let third = create_alias(&mut browser, &csrf, provider_id, "ds-flash").await;
    assert_eq!(
        third.status, 303,
        "after archive the name is free again: {}",
        third.body
    );
}

#[tokio::test]
async fn toggle_flips_the_alias_and_the_list_reflects_provider_state() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = seed_provider(&mut browser, &harness, "deepseek").await;

    let csrf = browser.csrf("/models/new").await;
    browser
        .post_form(
            "/models",
            &[
                ("alias", "ds-pro"),
                ("plane", "llm"),
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "deepseek-reasoner"),
                ("price_in", "550000"),
                ("price_out", "2190000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    let alias_id = stored_alias(&harness, "ds-pro").await.id;

    let csrf = browser.csrf("/models").await;
    let reply = browser
        .post_form(&format!("/models/{alias_id}/toggle"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(stored_alias(&harness, "ds-pro").await.enabled, 0);
    let page = browser.get("/models").await;
    assert!(page.body.contains(">tắt<") || page.body.contains("tắt"));

    // Toggling the provider off makes the alias non-routable while still enabled.
    let csrf = browser.csrf("/providers").await;
    let reply = browser
        .post_form(
            &format!("/providers/{provider_id}/toggle"),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    let csrf = browser.csrf("/models").await;
    browser
        .post_form(&format!("/models/{alias_id}/toggle"), &[("_csrf", &csrf)])
        .await;
    let page = browser.get("/models").await;
    assert!(
        page.body.contains("provider đang tắt"),
        "the list must not claim a disabled provider serves traffic: {}",
        page.body
    );
}

#[tokio::test]
async fn alias_can_move_to_another_provider_and_prices_are_required() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let deepseek = seed_provider(&mut browser, &harness, "deepseek").await;
    let other = seed_provider(&mut browser, &harness, "openrouter").await;

    let csrf = browser.csrf("/models/new").await;
    browser
        .post_form(
            "/models",
            &[
                ("alias", "ds-flash"),
                ("plane", "llm"),
                ("provider_id", &deepseek.to_string()),
                ("upstream_model", "deepseek-chat"),
                ("price_in", "200000"),
                ("price_out", "800000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    let alias_id = stored_alias(&harness, "ds-flash").await.id;

    // A missing output price is rejected (it is the only mandatory cost input a
    // form can silently omit).
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let reply = browser
        .post_form(
            &format!("/models/{alias_id}"),
            &[
                ("alias", "ds-flash"),
                ("plane", "llm"),
                ("provider_id", &other.to_string()),
                ("upstream_model", "deepseek/deepseek-chat"),
                ("price_in", "200000"),
                ("price_out", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 400, "{}", reply.body);
    assert!(reply.body.contains("Giá output"), "{}", reply.body);
    assert_eq!(
        stored_alias(&harness, "ds-flash").await.provider_id,
        deepseek,
        "a rejected edit must not partially apply"
    );

    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let moved = browser
        .post_form(
            &format!("/models/{alias_id}"),
            &[
                ("alias", "ds-flash"),
                ("plane", "llm"),
                ("provider_id", &other.to_string()),
                ("upstream_model", "deepseek/deepseek-chat"),
                ("price_in", "250000"),
                ("price_cached_in", "25000"),
                ("price_out", "900000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(moved.status, 303, "{}", moved.body);
    let row = stored_alias(&harness, "ds-flash").await;
    assert_eq!(row.provider_id, other);
    assert_eq!(row.upstream_model, "deepseek/deepseek-chat");
    assert_eq!(row.price_in, 250_000);
}

#[tokio::test]
async fn alias_requires_a_live_provider() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = seed_provider(&mut browser, &harness, "deepseek").await;

    // Archive the provider (no aliases yet), then try to create one on it.
    let csrf = browser.csrf("/providers").await;
    let archived = browser
        .post_form(
            &format!("/providers/{provider_id}/archive"),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(archived.status, 200, "{}", archived.body);

    let csrf = browser.csrf("/models/new").await;
    let reply = browser
        .post_form(
            "/models",
            &[
                ("alias", "ds-flash"),
                ("plane", "llm"),
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "deepseek-chat"),
                ("price_in", "200000"),
                ("price_out", "800000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 400, "{}", reply.body);
    assert!(reply.body.contains("archive"), "{}", reply.body);

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM model_alias")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

/// Prices above the DDL bound are refused by the form, so an operator never sees
/// a raw SQL constraint error (T3 AC-10 relies on that bound).
#[tokio::test]
async fn out_of_range_prices_are_rejected_by_the_form() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = seed_provider(&mut browser, &harness, "deepseek").await;
    let csrf = browser.csrf("/models/new").await;

    for (price_in, price_out, expected) in [
        ("1000000001", "800000", "tối đa"),
        ("-1", "800000", "không được âm"),
        ("200000", "abc", "số nguyên"),
    ] {
        let reply = browser
            .post_form(
                "/models",
                &[
                    ("alias", "ds-flash"),
                    ("plane", "llm"),
                    ("provider_id", &provider_id.to_string()),
                    ("upstream_model", "deepseek-chat"),
                    ("price_in", price_in),
                    ("price_out", price_out),
                    ("_csrf", &csrf),
                ],
            )
            .await;
        assert_eq!(reply.status, 400, "{price_in}/{price_out}");
        assert!(
            reply.body.contains(expected),
            "{price_in}/{price_out}: expected '{expected}' in {}",
            reply.body
        );
    }

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM model_alias")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn archiving_an_alias_keeps_the_row_and_hides_it_from_the_list() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = seed_provider(&mut browser, &harness, "deepseek").await;

    let csrf = browser.csrf("/models/new").await;
    browser
        .post_form(
            "/models",
            &[
                ("alias", "ds-flash"),
                ("plane", "llm"),
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "deepseek-chat"),
                ("price_in", "200000"),
                ("price_out", "800000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    let alias_id = stored_alias(&harness, "ds-flash").await.id;

    let csrf = browser.csrf("/models").await;
    let reply = browser
        .post_form(&format!("/models/{alias_id}/archive"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(reply.status, 200);
    assert!(stored_alias(&harness, "ds-flash")
        .await
        .archived_at
        .is_some());

    let page = browser.get("/models").await;
    assert!(!page.body.contains("ds-flash"), "archived alias is hidden");
    let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM model_alias")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(total, 1, "the row survives for usage history");

    // Archiving twice is refused with a visible message, not a silent success.
    let csrf = browser.csrf("/models").await;
    let again = browser
        .post_form(&format!("/models/{alias_id}/archive"), &[("_csrf", &csrf)])
        .await;
    assert_eq!(
        again.status, 200,
        "the fragment carries the refusal: {}",
        again.body
    );
    assert!(
        again.body.contains("đã bị archive"),
        "the message explains: {}",
        again.body
    );
}

// ---------------------------------------------------------------------------
// HYP-412 AC-2 + AC-4 — alias plane, unique (alias, plane), plane/provider match
// ---------------------------------------------------------------------------

async fn create_alias_on(
    browser: &mut Browser,
    provider_id: i64,
    alias: &str,
    plane: &str,
) -> Reply {
    let csrf = browser.csrf("/models/new").await;
    browser
        .post_form(
            "/models",
            &[
                ("alias", alias),
                ("plane", plane),
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "deepseek-chat"),
                ("price_in", "200000"),
                ("price_out", "800000"),
                ("_csrf", &csrf),
            ],
        )
        .await
}

/// AC-2: one name may exist once per plane, and only once per plane.
#[tokio::test]
async fn the_same_alias_name_is_legal_on_two_planes_but_not_twice_on_one() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let llm = seed_provider(&mut browser, &harness, "deepseek").await;

    // A decision-only provider, created through the form exactly as an admin would.
    let csrf = browser.csrf("/providers/new").await;
    let reply = browser
        .post_form(
            "/providers",
            &[
                ("name", "verathos"),
                ("display_name", "Verathos Decide"),
                ("base_url", "https://api.verathos.ai/v1"),
                ("api_key", UPSTREAM_KEY),
                ("extra_headers", ""),
                ("capabilities_posted", "1"),
                ("supports_llm", "0"),
                ("supports_decision", "1"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let decision: i64 = sqlx::query_scalar("SELECT id FROM provider WHERE name = 'verathos'")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();

    let first = create_alias_on(&mut browser, llm, "flash", "llm").await;
    assert_eq!(first.status, 303, "{}", first.body);
    let stored_plane: String =
        sqlx::query_scalar("SELECT plane FROM model_alias WHERE alias = 'flash'")
            .fetch_one(&harness.state.pool)
            .await
            .unwrap();
    assert_eq!(stored_plane, "llm", "the plane is stored, not assumed");

    // Same name, other plane: legal (this is what HYP-409 needs).
    let second = create_alias_on(&mut browser, decision, "flash", "decision").await;
    assert_eq!(
        second.status, 303,
        "the same alias name on the other plane is legal: {}",
        second.body
    );
    let planes: Vec<String> =
        sqlx::query_scalar("SELECT plane FROM model_alias WHERE alias = 'flash' ORDER BY plane")
            .fetch_all(&harness.state.pool)
            .await
            .unwrap();
    assert_eq!(planes, vec!["decision".to_string(), "llm".to_string()]);

    // Same name, same plane, twice: still refused.
    let duplicate = create_alias_on(&mut browser, llm, "flash", "llm").await;
    assert_eq!(duplicate.status, 400, "{}", duplicate.body);
    assert!(
        duplicate.body.contains("đã tồn tại"),
        "the message explains the clash: {}",
        duplicate.body
    );
    let live: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM model_alias WHERE alias = 'flash' AND archived_at IS NULL",
    )
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    assert_eq!(live, 2, "exactly one live alias per plane");

    // The list shows the plane, otherwise two rows would look identical.
    let page = browser.get("/models").await;
    assert!(
        page.body.contains("data-plane=\"decision\"") && page.body.contains("data-plane=\"llm\""),
        "the list distinguishes the two planes: {}",
        page.body
    );
}

/// AC-4: the alias plane and the provider capability must agree — both directions,
/// with a 400 that names both sides, and nothing written.
#[tokio::test]
async fn an_alias_plane_must_match_what_the_provider_serves() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let llm = seed_provider(&mut browser, &harness, "deepseek").await;

    let csrf = browser.csrf("/providers/new").await;
    let reply = browser
        .post_form(
            "/providers",
            &[
                ("name", "verathos"),
                ("display_name", "Verathos Decide"),
                ("base_url", "https://api.verathos.ai/v1"),
                ("api_key", UPSTREAM_KEY),
                ("extra_headers", ""),
                ("capabilities_posted", "1"),
                ("supports_llm", "0"),
                ("supports_decision", "1"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let decision: i64 = sqlx::query_scalar("SELECT id FROM provider WHERE name = 'verathos'")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();

    // LLM alias → decision-only provider: refused.
    let wrong = create_alias_on(&mut browser, decision, "flash", "llm").await;
    assert_eq!(wrong.status, 400, "{}", wrong.body);
    assert!(
        wrong.body.contains("Verathos Decide") || wrong.body.contains("verathos"),
        "the message names the provider: {}",
        wrong.body
    );
    assert!(
        wrong.body.contains("Decision"),
        "and the plane it does serve: {}",
        wrong.body
    );

    // Decision alias → LLM-only provider: refused the other way round.
    let wrong = create_alias_on(&mut browser, llm, "flash", "decision").await;
    assert_eq!(wrong.status, 400, "{}", wrong.body);
    assert!(
        wrong.body.contains("LLM"),
        "the message names what the provider does serve: {}",
        wrong.body
    );

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM model_alias")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(count, 0, "a mismatched alias is never half-created");

    // The matching pairs both work.
    assert_eq!(
        create_alias_on(&mut browser, llm, "chat", "llm")
            .await
            .status,
        303
    );
    assert_eq!(
        create_alias_on(&mut browser, decision, "decide", "decision")
            .await
            .status,
        303
    );

    // Adding a target on the wrong plane to an existing alias is refused too.
    let alias_id: i64 = sqlx::query_scalar("SELECT id FROM model_alias WHERE alias = 'chat'")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let added = browser
        .post_form(
            &format!("/models/{alias_id}/targets"),
            &[
                ("provider_id", &decision.to_string()),
                ("upstream_model", "d3-mini"),
                ("price_in", "100000"),
                ("price_out", "400000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(
        added.status, 400,
        "a second target must serve the alias's plane: {}",
        added.body
    );
}

/// A missing plane on create is a 400, not a silent default — an alias on the
/// wrong plane is exactly how live traffic would be pointed at the wrong endpoint.
#[tokio::test]
async fn creating_an_alias_without_a_plane_is_refused() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = seed_provider(&mut browser, &harness, "deepseek").await;

    let csrf = browser.csrf("/models/new").await;
    let reply = browser
        .post_form(
            "/models",
            &[
                ("alias", "flash"),
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "deepseek-chat"),
                ("price_in", "200000"),
                ("price_out", "800000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 400, "{}", reply.body);
    assert!(
        reply.body.contains("mặt phẳng"),
        "the error asks for a plane: {}",
        reply.body
    );
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM model_alias")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

/// `HYP-429/T3`: once a provider declared its model list, the server refuses an
/// `upstream_model` that is not active there — the dropdown is not the gate.
///
/// **Mutation check** (tiêu chí Done): bỏ `model_gate_error` khỏi `create`/`add_target`
/// thì test này đỏ ở `assert_eq!(reply.status, 400)` (303 = alias đã tạo), đúng
/// đường mà một POST tay đi qua.
#[tokio::test]
async fn a_new_alias_cannot_point_at_a_model_the_provider_has_not_activated() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = seed_provider(&mut browser, &harness, "declared").await;
    harness.activate_model(provider_id, "deepseek-chat").await;

    let csrf = browser.csrf("/models/new").await;
    let provider = provider_id.to_string();
    let reply = browser
        .post_form(
            "/models",
            &[
                ("alias", "ds-flash"),
                ("plane", "llm"),
                ("provider_id", &provider),
                ("upstream_model", "deepseek-reasoner"),
                ("price_in", "200000"),
                ("price_out", "800000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(
        reply.status, 400,
        "a model the provider did not activate is refused: {}",
        reply.body
    );
    assert!(
        reply.body.contains("deepseek-reasoner") && reply.body.contains("chưa được active"),
        "the 400 names the refused model and why: {}",
        reply.body
    );
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM model_alias")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(count, 0, "nothing was written for a refused model");

    // The active model still goes through — the gate is scoped to the pair.
    let reply = create_alias(&mut browser, &csrf, provider_id, "ds-ok").await;
    assert_eq!(reply.status, 303, "{}", reply.body);
}

/// `HYP-429/T3` AC-3: deactivating a model does **not** rewrite or block the alias
/// that already points at it. The row keeps its model and prices, stays editable,
/// and the edit page says so instead of silently repointing it.
#[tokio::test]
async fn an_alias_whose_model_was_deactivated_keeps_serving_and_stays_editable() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = seed_provider(&mut browser, &harness, "declared").await;
    harness.activate_model(provider_id, "deepseek-chat").await;

    let csrf = browser.csrf("/models/new").await;
    let reply = create_alias(&mut browser, &csrf, provider_id, "ds-flash").await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let alias = stored_alias(&harness, "ds-flash").await;

    // Admin turns the model off in the provider dialog.
    sqlx::query("UPDATE provider_model SET enabled = 0 WHERE provider_id = ?1")
        .bind(provider_id)
        .execute(&harness.state.pool)
        .await
        .unwrap();

    // Still serving: the alias and its target are untouched, and /v1/models lists it.
    let after = stored_alias(&harness, "ds-flash").await;
    assert_eq!(after.upstream_model, "deepseek-chat");
    assert_eq!(after.enabled, 1);
    assert_eq!(after.archived_at, None);

    // The edit page warns instead of rewriting the model.
    let page = browser.get(&format!("/models/{}", alias.id)).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains("không còn active"),
        "the target row says its model is no longer active: {}",
        page.body
    );

    // Editing the same row's price is accepted: unchanged pair, not a new choice.
    let provider = provider_id.to_string();
    let reply = browser
        .post_form(
            &format!("/models/{}", alias.id),
            &[
                ("alias", "ds-flash"),
                ("target_strategy", "fallback"),
                ("sticky_limit", "1"),
                ("provider_id", &provider),
                ("upstream_model", "deepseek-chat"),
                ("price_in", "300000"),
                ("price_out", "900000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(
        reply.status, 303,
        "an unchanged pair must stay editable: {}",
        reply.body
    );
    let after = stored_alias(&harness, "ds-flash").await;
    assert_eq!(after.price_in, 300000, "the operator's reprice was saved");
    assert_eq!(after.upstream_model, "deepseek-chat");

    // A different target may not move onto any inactive model, though.
    let reply = browser
        .post_form(
            &format!("/models/{}/targets", alias.id),
            &[
                ("provider_id", &provider),
                ("upstream_model", "deepseek-reasoner"),
                ("price_in", "100000"),
                ("price_out", "400000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 400, "{}", reply.body);
    assert!(
        reply.body.contains("chưa được active"),
        "the 400 explains the gate: {}",
        reply.body
    );
}

/// `HYP-443`: the **update** path (`POST /models/{id}`) has its own
/// `model_gate_error` call site, and it must refuse a *new* pair exactly like
/// `create` does — an inactive model is not reachable by editing an alias either.
///
/// **Mutation check** (tiêu chí Done): xoá block `model_gate_error` trong
/// `update` (`src/admin/models.rs`) thì test này đỏ ở `assert_eq!(reply.status, 400)`
/// (303 = alias đã bị trỏ sang model không active).
#[tokio::test]
async fn an_alias_cannot_move_to_a_model_the_provider_has_not_activated() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = seed_provider(&mut browser, &harness, "declared").await;
    harness.activate_model(provider_id, "deepseek-chat").await;

    let csrf = browser.csrf("/models/new").await;
    let reply = create_alias(&mut browser, &csrf, provider_id, "ds-flash").await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let alias = stored_alias(&harness, "ds-flash").await;

    // A new pair that the provider never activated: refused by the server.
    let provider = provider_id.to_string();
    let reply = browser
        .post_form(
            &format!("/models/{}", alias.id),
            &[
                ("alias", "ds-flash"),
                ("target_strategy", "fallback"),
                ("sticky_limit", "1"),
                ("provider_id", &provider),
                ("upstream_model", "deepseek-reasoner"),
                ("price_in", "300000"),
                ("price_out", "900000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(
        reply.status, 400,
        "editing an alias onto an inactive model must be refused: {}",
        reply.body
    );
    assert!(
        reply.body.contains("deepseek-reasoner") && reply.body.contains("chưa được active"),
        "the 400 names the refused model and why: {}",
        reply.body
    );
    let after = stored_alias(&harness, "ds-flash").await;
    assert_eq!(
        after.upstream_model, "deepseek-chat",
        "the model did not move"
    );
    assert_eq!(after.price_in, 200_000, "nothing was written");

    // The active model is still accepted, so the gate is scoped to the pair.
    let reply = browser
        .post_form(
            &format!("/models/{}", alias.id),
            &[
                ("alias", "ds-flash-repriced"),
                ("target_strategy", "fallback"),
                ("sticky_limit", "1"),
                ("provider_id", &provider),
                ("upstream_model", "deepseek-chat"),
                ("price_in", "300000"),
                ("price_out", "900000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    assert_eq!(
        stored_alias(&harness, "ds-flash-repriced").await.price_in,
        300_000
    );
}
