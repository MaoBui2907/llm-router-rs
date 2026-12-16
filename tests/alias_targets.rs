//! T9 / HYP-355 — alias **target pool** CRUD + `/v1/models` from the smallest
//! live target (`docs/tasks.md §T9`, `docs/routing.md §3`, `§7.1`).
//!
//! Every assertion that matters for money is made against the stored integers:
//! prices live on each target, so "which target served" decides the cost. The
//! order assertions read `model_alias_target.priority` rather than the rendered
//! page, and then check the HTTP catalogue agrees — a template that sorts its own
//! rows must not be able to fake the routing order.

mod common;

use std::time::Duration;

use common::*;

/// One target of an alias, as the router will read it.
#[derive(Debug, sqlx::FromRow)]
struct StoredTarget {
    id: i64,
    model_alias_id: i64,
    provider_id: i64,
    upstream_model: String,
    priority: i64,
    price_in: i64,
    price_cached_in: Option<i64>,
    price_out: i64,
    context_window: Option<i64>,
    enabled: i64,
    archived_at: Option<i64>,
}

#[derive(Debug, sqlx::FromRow)]
struct StoredAlias {
    id: i64,
    target_strategy: String,
    sticky_limit: i64,
    enabled: i64,
    provider_id: i64,
    upstream_model: String,
    price_in: i64,
    price_cached_in: Option<i64>,
    price_out: i64,
    context_window: Option<i64>,
}

async fn live_targets(harness: &Harness, alias_id: i64) -> Vec<StoredTarget> {
    sqlx::query_as::<_, StoredTarget>(
        "SELECT id, model_alias_id, provider_id, upstream_model, priority, \
                price_in_micro_per_mtok AS price_in, \
                price_cached_in_micro_per_mtok AS price_cached_in, \
                price_out_micro_per_mtok AS price_out, context_window, enabled, archived_at \
           FROM model_alias_target \
          WHERE model_alias_id = ?1 AND archived_at IS NULL \
          ORDER BY priority, id",
    )
    .bind(alias_id)
    .fetch_all(&harness.state.pool)
    .await
    .expect("targets query runs")
}

async fn stored_alias(harness: &Harness, alias: &str) -> StoredAlias {
    sqlx::query_as::<_, StoredAlias>(
        "SELECT id, target_strategy, sticky_limit, enabled, provider_id, upstream_model, \
                price_in_micro_per_mtok AS price_in, \
                price_cached_in_micro_per_mtok AS price_cached_in, \
                price_out_micro_per_mtok AS price_out, context_window \
           FROM model_alias WHERE alias = ?1 ORDER BY id DESC LIMIT 1",
    )
    .bind(alias)
    .fetch_one(&harness.state.pool)
    .await
    .expect("alias row exists")
}

/// The whole `/v1/models` payload, so a shape change fails the test.
async fn models_json(harness: &Harness, key: &str) -> serde_json::Value {
    let reply = harness.client().get_with_bearer("/v1/models", key).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    serde_json::from_str(&reply.body).expect("JSON body")
}

/// The keys of one JSON object, sorted: `serde_json` keeps insertion order only
/// with the `preserve_order` feature, so key-set assertions are order-free.
fn sorted_keys(value: &serde_json::Value) -> Vec<&str> {
    let mut keys: Vec<&str> = value
        .as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    keys
}

/// A `(provider, model, price_in)` triple for one target row.
struct TargetSpec<'a> {
    provider_id: i64,
    upstream_model: &'a str,
    price_in: i64,
    context_window: &'a str,
}

fn target(provider_id: i64, upstream_model: &str, price_in: i64) -> TargetSpec<'_> {
    TargetSpec {
        provider_id,
        upstream_model,
        price_in,
        context_window: "",
    }
}

/// `POST /models/{id}/targets` — the "Thêm target" form.
/// Add one target through the "Thêm target" form. The model is activated first:
/// a target may only point at a model the provider has active (`HYP-429/T3`), so
/// this mirrors the operator activating it in the provider dialog.
async fn add_target(
    harness: &Harness,
    browser: &mut Browser,
    alias_id: i64,
    spec: &TargetSpec<'_>,
) -> Reply {
    harness
        .activate_model(spec.provider_id, spec.upstream_model)
        .await;
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let provider_id = spec.provider_id.to_string();
    let price_in = spec.price_in.to_string();
    browser
        .post_form(
            &format!("/models/{alias_id}/targets"),
            &[
                ("provider_id", &provider_id),
                ("upstream_model", spec.upstream_model),
                ("price_in", &price_in),
                ("price_cached_in", ""),
                ("price_out", &(spec.price_in * 4).to_string()),
                ("context_window", spec.context_window),
                ("_csrf", &csrf),
            ],
        )
        .await
}

/// `POST /models/{id}/targets/{target_id}/move`.
async fn move_target(browser: &mut Browser, alias_id: i64, target_id: i64, delta: i64) -> Reply {
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let delta = delta.to_string();
    browser
        .post_form(
            &format!("/models/{alias_id}/targets/{target_id}/move"),
            &[("delta", &delta), ("_csrf", &csrf)],
        )
        .await
}

// ---------------------------------------------------------------------------
// AC-1 — three targets across two providers, order preserved, ↑/↓ reorders
// ---------------------------------------------------------------------------

#[tokio::test]
async fn three_targets_across_two_providers_keep_their_order_and_reorder() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let primary = harness
        .create_provider(
            &mut browser,
            "primary",
            "https://api.deepseek.com/v1",
            UPSTREAM_KEY,
        )
        .await;
    let backup = harness
        .create_provider(
            &mut browser,
            "backup",
            "https://api.backup.example/v1",
            UPSTREAM_KEY_2,
        )
        .await;

    // The create form makes the alias with its first target.
    let reply = harness
        .create_alias(
            &mut browser,
            "ds-flash",
            primary,
            "deepseek-chat",
            200_000,
            None,
            800_000,
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let alias_id = stored_alias(&harness, "ds-flash").await.id;

    for spec in [
        target(primary, "deepseek-chat-v2", 250_000),
        target(backup, "deepseek/deepseek-chat", 300_000),
    ] {
        let reply = add_target(&harness, &mut browser, alias_id, &spec).await;
        assert_eq!(reply.status, 303, "{}", reply.body);
        assert_eq!(
            reply.location.as_deref(),
            Some(format!("/models/{alias_id}?ok=target_added").as_str())
        );
    }

    let targets = live_targets(&harness, alias_id).await;
    assert_eq!(targets.len(), 3, "three targets live");
    let order: Vec<&str> = targets.iter().map(|t| t.upstream_model.as_str()).collect();
    assert_eq!(
        order,
        vec![
            "deepseek-chat",
            "deepseek-chat-v2",
            "deepseek/deepseek-chat"
        ],
        "AC-1: the order targets were created in is the order stored"
    );
    assert!(
        targets.iter().map(|t| t.priority).is_sorted(),
        "priorities ascend: {:?}",
        targets.iter().map(|t| t.priority).collect::<Vec<_>>()
    );
    assert_eq!(
        targets
            .iter()
            .map(|t| t.provider_id)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        2,
        "AC-1: three targets spread over two providers"
    );
    // Each target keeps its own price: this is what makes "target won" billable.
    assert_eq!(targets[2].price_in, 300_000);
    assert_eq!(targets[2].price_out, 1_200_000);
    assert_eq!(targets[2].context_window, None, "left unset on this target");

    // The mirror columns still describe the first target (B3), so anything that
    // has not moved to the target table yet keeps working.
    let alias = stored_alias(&harness, "ds-flash").await;
    assert_eq!(alias.provider_id, primary);
    assert_eq!(alias.upstream_model, "deepseek-chat");
    assert_eq!(alias.price_in, 200_000);
    assert_eq!(
        alias.price_cached_in, None,
        "the mirror keeps NULL distinct from 0"
    );

    // AC-1: ↓ on the first target swaps it with the second.
    let reply = move_target(&mut browser, alias_id, targets[0].id, 1).await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let moved = live_targets(&harness, alias_id).await;
    assert_eq!(
        moved
            .iter()
            .map(|t| t.upstream_model.as_str())
            .collect::<Vec<_>>(),
        vec![
            "deepseek-chat-v2",
            "deepseek-chat",
            "deepseek/deepseek-chat"
        ],
        "AC-1: ↓ moves the row down in the DB"
    );
    assert_eq!(moved[1].id, targets[0].id, "the moved row is the same row");

    // ↑ puts it back at the top.
    let reply = move_target(&mut browser, alias_id, targets[0].id, -1).await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let restored = live_targets(&harness, alias_id).await;
    assert_eq!(
        restored
            .iter()
            .map(|t| t.upstream_model.as_str())
            .collect::<Vec<_>>(),
        vec![
            "deepseek-chat",
            "deepseek-chat-v2",
            "deepseek/deepseek-chat"
        ],
        "AC-1: ↑ restores the order"
    );

    // A no-op at either end is a redirect, not an error (a stale tab can post it).
    let head = move_target(&mut browser, alias_id, restored[0].id, -1).await;
    assert_eq!(head.status, 303, "{}", head.body);
    let tail = move_target(&mut browser, alias_id, restored[2].id, 1).await;
    assert_eq!(tail.status, 303, "{}", tail.body);
    assert_eq!(
        live_targets(&harness, alias_id).await[0].id,
        restored[0].id,
        "the ends of the list do not move"
    );

    // An unknown direction is refused outright.
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let bogus = browser
        .post_form(
            &format!("/models/{alias_id}/targets/{}/move", restored[0].id),
            &[("delta", "5"), ("_csrf", &csrf)],
        )
        .await;
    assert_eq!(bogus.status, 400, "{}", bogus.body);

    // The page shows the targets in the same order, with working ↑/↓ controls.
    let page = browser.get(&format!("/models/{alias_id}")).await;
    assert_eq!(page.status, 200);
    let first = page.body.find("deepseek-chat").expect("first target");
    let second = page.body.find("deepseek-chat-v2").expect("second target");
    let third = page
        .body
        .find("deepseek/deepseek-chat")
        .expect("third target");
    assert!(
        first < second && second < third,
        "the target table renders in routing order"
    );
    assert!(page.body.contains("delta"));
}

#[tokio::test]
async fn the_catalogue_follows_the_first_target_and_its_reorder() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let primary = harness
        .create_provider(
            &mut browser,
            "primary",
            "https://api.deepseek.com/v1",
            UPSTREAM_KEY,
        )
        .await;
    let backup = harness
        .create_provider(
            &mut browser,
            "backup",
            "https://api.backup.example/v1",
            UPSTREAM_KEY_2,
        )
        .await;

    let reply = harness
        .create_alias(
            &mut browser,
            "ds-flash",
            primary,
            "deepseek-chat",
            200_000,
            None,
            800_000,
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let alias_id = stored_alias(&harness, "ds-flash").await.id;

    let reply = add_target(
        &harness,
        &mut browser,
        alias_id,
        &TargetSpec {
            provider_id: backup,
            upstream_model: "backup-model",
            price_in: 300_000,
            context_window: "128000",
        },
    )
    .await;
    assert_eq!(reply.status, 303, "{}", reply.body);

    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    // `owned_by` / `context_window` come from the smallest live target, which is
    // still the primary one.
    let stored = live_targets(&harness, alias_id).await;
    assert_eq!(
        stored[1].context_window,
        Some(128_000),
        "the context window lives on the target"
    );

    let body = models_json(&harness, &key).await;
    assert_eq!(body["data"][0]["id"], "ds-flash");
    assert_eq!(
        body["data"][0]["owned_by"], "primary",
        "AC-5: owned_by = the first target's provider"
    );
    assert!(
        body["data"][0].get("context_window").is_none(),
        "a target without a context window omits the field, as before"
    );

    // Push the backup target to the top: the catalogue must follow.
    let targets = live_targets(&harness, alias_id).await;
    let reply = move_target(&mut browser, alias_id, targets[1].id, -1).await;
    assert_eq!(reply.status, 303, "{}", reply.body);

    let body = models_json(&harness, &key).await;
    assert_eq!(
        body["data"][0]["owned_by"], "backup",
        "AC-1/AC-5: reordering changes what /v1/models advertises"
    );
    assert_eq!(
        body["data"][0]["context_window"], 128_000,
        "the new first target's context window is reported"
    );
    assert_eq!(
        body["data"][0]["id"], "ds-flash",
        "the alias id never changes"
    );

    // Disabling the first target hands the alias to the next live one.
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let reply = browser
        .post_form(
            &format!(
                "/models/{alias_id}/targets/{}/toggle",
                live_targets(&harness, alias_id).await[0].id
            ),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let body = models_json(&harness, &key).await;
    assert_eq!(
        body["data"][0]["owned_by"], "primary",
        "a disabled target is skipped by the catalogue"
    );
}

// ---------------------------------------------------------------------------
// AC-2 — an alias needs at least one live target
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_alias_with_no_live_target_cannot_be_left_that_way() {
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

    let reply = harness
        .create_alias(
            &mut browser,
            "ds-flash",
            provider_id,
            "deepseek-chat",
            200_000,
            None,
            800_000,
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let alias_id = stored_alias(&harness, "ds-flash").await.id;
    let only = live_targets(&harness, alias_id).await;
    assert_eq!(only.len(), 1);
    assert_eq!(only[0].model_alias_id, alias_id);
    assert_eq!(only[0].price_cached_in, None, "no cached discount set");

    // Archiving the last target is refused with a message, not a constraint error.
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let reply = browser
        .post_form(
            &format!("/models/{alias_id}/targets/{}/archive", only[0].id),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(reply.status, 400, "{}", reply.body);
    assert!(
        reply.body.contains("target cuối cùng"),
        "AC-2: the reason must be stated: {}",
        reply.body
    );
    assert_eq!(
        live_targets(&harness, alias_id).await.len(),
        1,
        "AC-2: the last target survives a refused archive"
    );
    assert!(
        live_targets(&harness, alias_id).await[0]
            .archived_at
            .is_none(),
        "the row was not archived"
    );

    // Disabling the last enabled target is refused too: the alias would still be
    // advertised and never answer.
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let reply = browser
        .post_form(
            &format!("/models/{alias_id}/targets/{}/toggle", only[0].id),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(reply.status, 400, "{}", reply.body);
    assert!(
        reply.body.contains("target bật cuối cùng"),
        "AC-2: {}",
        reply.body
    );
    assert_eq!(live_targets(&harness, alias_id).await[0].enabled, 1);

    // The single-target alias is still perfectly editable.
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let edited = browser
        .post_form(
            &format!("/models/{alias_id}/targets/{}", only[0].id),
            &[
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "deepseek-chat"),
                ("price_in", "210000"),
                ("price_cached_in", "21000"),
                ("price_out", "840000"),
                ("context_window", "65536"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(edited.status, 303, "{}", edited.body);
    let row = stored_alias(&harness, "ds-flash").await;
    assert_eq!(row.price_in, 210_000, "the mirror followed the edit");
    assert_eq!(row.context_window, Some(65_536));

    // Once a second target exists, archiving the first is allowed.
    let reply = add_target(
        &harness,
        &mut browser,
        alias_id,
        &target(provider_id, "deepseek-reasoner", 550_000),
    )
    .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let archived = browser
        .post_form(
            &format!("/models/{alias_id}/targets/{}/archive", only[0].id),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(archived.status, 303, "{}", archived.body);
    let remaining = live_targets(&harness, alias_id).await;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].upstream_model, "deepseek-reasoner");
    assert_eq!(
        stored_alias(&harness, "ds-flash").await.upstream_model,
        "deepseek-reasoner",
        "the mirror moved to the surviving target"
    );
}

#[tokio::test]
async fn creating_an_alias_without_a_target_is_refused_with_a_message() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    harness
        .create_provider(
            &mut browser,
            "deepseek",
            "https://api.deepseek.com/v1",
            UPSTREAM_KEY,
        )
        .await;

    let csrf = browser.csrf("/models/new").await;
    let reply = browser
        .post_form(
            "/models",
            &[
                ("alias", "ds-flash"),
                ("plane", "llm"),
                ("provider_id", ""),
                ("upstream_model", ""),
                ("price_in", ""),
                ("price_out", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 400, "AC-2: {}", reply.body);
    assert!(
        reply.body.contains("ít nhất một target"),
        "AC-2: {}",
        reply.body
    );

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM model_alias")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(count, 0, "no half-created alias");
    let targets: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM model_alias_target")
        .fetch_one(&harness.state.pool)
        .await
        .unwrap();
    assert_eq!(targets, 0);
}

// ---------------------------------------------------------------------------
// AC-3 — target_strategy + sticky_limit
// ---------------------------------------------------------------------------

#[tokio::test]
async fn round_robin_and_sticky_limit_are_saved_and_bounded() {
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

    let csrf = browser.csrf("/models/new").await;
    let reply = browser
        .post_form(
            "/models",
            &[
                ("alias", "ds-flash"),
                ("plane", "llm"),
                ("target_strategy", "round_robin"),
                ("sticky_limit", "3"),
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "deepseek-chat"),
                ("price_in", "200000"),
                ("price_out", "800000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let row = stored_alias(&harness, "ds-flash").await;
    assert_eq!(row.target_strategy, "round_robin");
    assert_eq!(row.sticky_limit, 3, "AC-3: sticky_limit round-trips");
    assert_eq!(row.enabled, 1, "creating an alias leaves it enabled");
    assert_eq!(
        row.price_out, 800_000,
        "the mirror carries the target price"
    );

    let page = browser.get("/models").await;
    assert!(page.body.contains("xoay vòng"), "{}", page.body);
    assert!(page.body.contains("sticky 3"), "{}", page.body);

    // Out of range values are refused and nothing changes.
    for (strategy, limit, expected) in [
        ("round_robin", "0", "1..100"),
        ("round_robin", "101", "1..100"),
        ("round_robin", "-1", "1..100"),
        ("round_robin", "abc", "số nguyên"),
        ("random", "3", "không hợp lệ"),
    ] {
        let csrf = browser.csrf(&format!("/models/{}", row.id)).await;
        let reply = browser
            .post_form(
                &format!("/models/{}", row.id),
                &[
                    ("alias", "ds-flash"),
                    ("plane", "llm"),
                    ("target_strategy", strategy),
                    ("sticky_limit", limit),
                    ("_csrf", &csrf),
                ],
            )
            .await;
        assert_eq!(reply.status, 400, "{strategy}/{limit}: {}", reply.body);
        assert!(
            reply.body.contains(expected),
            "{strategy}/{limit}: expected '{expected}' in {}",
            reply.body
        );
        let unchanged = stored_alias(&harness, "ds-flash").await;
        assert_eq!(unchanged.sticky_limit, 3, "a refused edit changes nothing");
        assert_eq!(unchanged.target_strategy, "round_robin");
    }

    // A valid settings-only POST (no target block at all) saves.
    let csrf = browser.csrf(&format!("/models/{}", row.id)).await;
    let reply = browser
        .post_form(
            &format!("/models/{}", row.id),
            &[
                ("alias", "ds-flash"),
                ("plane", "llm"),
                ("target_strategy", "fallback"),
                ("sticky_limit", "1"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let row = stored_alias(&harness, "ds-flash").await;
    assert_eq!(row.target_strategy, "fallback");
    assert_eq!(row.sticky_limit, 1);

    // Empty sticky limit falls back to the default rather than erroring: the
    // field is optional in the form.
    let csrf = browser.csrf(&format!("/models/{}", row.id)).await;
    let reply = browser
        .post_form(
            &format!("/models/{}", row.id),
            &[
                ("alias", "ds-flash"),
                ("plane", "llm"),
                ("target_strategy", "round_robin"),
                ("sticky_limit", ""),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let row = stored_alias(&harness, "ds-flash").await;
    assert_eq!(row.target_strategy, "round_robin");
    assert_eq!(row.sticky_limit, 1, "default when the field is left empty");
}

// ---------------------------------------------------------------------------
// AC-4 — ux_mat_triple
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_duplicate_provider_and_model_pair_is_refused() {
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

    let reply = harness
        .create_alias(
            &mut browser,
            "ds-flash",
            provider_id,
            "deepseek-chat",
            200_000,
            None,
            800_000,
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let alias_id = stored_alias(&harness, "ds-flash").await.id;

    // Same provider, same upstream model → refused, with an explanation.
    let reply = add_target(
        &harness,
        &mut browser,
        alias_id,
        &target(provider_id, "deepseek-chat", 999_000),
    )
    .await;
    assert_eq!(reply.status, 400, "AC-4: {}", reply.body);
    assert!(
        reply.body.contains("trùng (provider, model)"),
        "AC-4: {}",
        reply.body
    );
    assert_eq!(
        live_targets(&harness, alias_id).await.len(),
        1,
        "AC-4: the duplicate was not inserted"
    );

    // A different model on the same provider is fine.
    let reply = add_target(
        &harness,
        &mut browser,
        alias_id,
        &target(provider_id, "deepseek-reasoner", 550_000),
    )
    .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    assert_eq!(live_targets(&harness, alias_id).await.len(), 2);

    // Editing a target onto a pair another target already holds is refused; from
    // the DB's point of view that is the same unique violation.
    let targets = live_targets(&harness, alias_id).await;
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let reply = browser
        .post_form(
            &format!("/models/{alias_id}/targets/{}", targets[1].id),
            &[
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
        reply.body.contains("trùng (provider, model)"),
        "{}",
        reply.body
    );

    // A target may keep its own pair while changing something else.
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let same_pair = browser
        .post_form(
            &format!("/models/{alias_id}/targets/{}", targets[1].id),
            &[
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "deepseek-reasoner"),
                ("price_in", "560000"),
                ("price_out", "2240000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(same_pair.status, 303, "{}", same_pair.body);
    assert_eq!(live_targets(&harness, alias_id).await[1].price_in, 560_000);

    // Archiving frees the pair: the unique index is partial on `archived_at`.
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let archived = browser
        .post_form(
            &format!("/models/{alias_id}/targets/{}/archive", targets[0].id),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(archived.status, 303, "{}", archived.body);
    let reply = add_target(
        &harness,
        &mut browser,
        alias_id,
        &target(provider_id, "deepseek-chat", 200_000),
    )
    .await;
    assert_eq!(
        reply.status, 303,
        "AC-4: an archived pair is free again: {}",
        reply.body
    );
}

// ---------------------------------------------------------------------------
// AC-5 — /v1/models shape is unchanged
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_models_response_keeps_the_old_shape_with_targets() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let primary = harness
        .create_provider(
            &mut browser,
            "primary",
            "https://api.deepseek.com/v1",
            UPSTREAM_KEY,
        )
        .await;
    let backup = harness
        .create_provider(
            &mut browser,
            "backup",
            "https://api.backup.example/v1",
            UPSTREAM_KEY_2,
        )
        .await;

    // A single-target alias, exactly what the old schema produced.
    let reply = harness
        .create_alias(
            &mut browser,
            "ds-flash",
            primary,
            "deepseek-chat",
            200_000,
            Some(20_000),
            800_000,
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let flash_id = stored_alias(&harness, "ds-flash").await.id;
    sqlx::query("UPDATE model_alias_target SET context_window = 65536 WHERE model_alias_id = ?1")
        .bind(flash_id)
        .execute(&harness.state.pool)
        .await
        .expect("sets the context window");

    // A multi-target alias.
    let reply = harness
        .create_alias(
            &mut browser,
            "ds-pro",
            primary,
            "deepseek-reasoner",
            550_000,
            None,
            2_190_000,
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let pro_id = stored_alias(&harness, "ds-pro").await.id;
    let reply = add_target(
        &harness,
        &mut browser,
        pro_id,
        &target(backup, "backup-reasoner", 600_000),
    )
    .await;
    assert_eq!(reply.status, 303, "{}", reply.body);

    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;
    let body = models_json(&harness, &key).await;

    // The exact old shape, plus `plane`: HYP-413 AC-9 requires a decision alias to be
    // distinguishable from an LLM one, and names `plane` as the way to do it. That is
    // the single additive field this endpoint has gained (documented in
    // `docs/api.md §1`), so the rest of the old contract stays pinned: `object` +
    // `data[]`, each entry `id`, `object`, `owned_by`, `context_window` only when set,
    // and nothing from the target table.
    assert_eq!(body["object"], "list", "AC-5: top-level shape unchanged");
    assert_eq!(
        sorted_keys(&body),
        vec!["data", "object"],
        "AC-5: no new top-level field"
    );
    let data = body["data"].as_array().expect("data is an array");
    assert_eq!(data.len(), 2);
    assert_eq!(data[0]["id"], "ds-flash");
    assert_eq!(data[0]["object"], "model");
    assert_eq!(data[0]["owned_by"], "primary");
    assert_eq!(data[0]["context_window"], 65_536);
    assert_eq!(
        data[0]["plane"], "llm",
        "HYP-413 AC-9: the plane is labelled"
    );

    assert_eq!(data[1]["id"], "ds-pro");
    assert_eq!(data[1]["object"], "model");
    assert_eq!(
        data[1]["owned_by"], "primary",
        "AC-5: the smallest live target decides owned_by"
    );
    assert!(
        data[1].get("context_window").is_none(),
        "AC-5: an unset context window is still omitted"
    );

    assert_eq!(
        sorted_keys(&data[0]),
        vec!["context_window", "id", "object", "owned_by", "plane"],
        "AC-5 + HYP-413: a model entry carries the old fields plus `plane`"
    );
    assert_eq!(
        sorted_keys(&data[1]),
        vec!["id", "object", "owned_by", "plane"],
        "AC-5: no context_window key when it is unset"
    );

    // Nothing from the target table leaked into the payload.
    let raw = harness.client().get_with_bearer("/v1/models", &key).await;
    for forbidden in ["upstream_model", "target", "priority", "price"] {
        assert!(
            !raw.body.contains(forbidden),
            "AC-5: '{forbidden}' must not appear in /v1/models: {}",
            raw.body
        );
    }
}

// ---------------------------------------------------------------------------
// Provider scope: a target cannot be edited through another alias's URL
// ---------------------------------------------------------------------------

#[tokio::test]
async fn targets_are_scoped_to_their_alias() {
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

    for alias in ["ds-flash", "ds-pro"] {
        let reply = harness
            .create_alias(
                &mut browser,
                alias,
                provider_id,
                "deepseek-chat",
                200_000,
                None,
                800_000,
            )
            .await;
        assert_eq!(reply.status, 303, "{}", reply.body);
    }
    let flash_id = stored_alias(&harness, "ds-flash").await.id;
    let pro_id = stored_alias(&harness, "ds-pro").await.id;
    let pro_target = live_targets(&harness, pro_id).await[0].id;

    // Editing ds-pro's target through ds-flash's URL must 404, not silently work.
    let csrf = browser.csrf(&format!("/models/{flash_id}")).await;
    let reply = browser
        .post_form(
            &format!("/models/{flash_id}/targets/{pro_target}"),
            &[
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "hijacked"),
                ("price_in", "1"),
                ("price_out", "1"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 404, "{}", reply.body);
    assert_eq!(
        live_targets(&harness, pro_id).await[0].upstream_model,
        "deepseek-chat",
        "the other alias is untouched"
    );

    // Same for move / toggle / archive.
    let csrf = browser.csrf(&format!("/models/{flash_id}")).await;
    let reply = browser
        .post_form(
            &format!("/models/{flash_id}/targets/{pro_target}/archive"),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(reply.status, 404, "{}", reply.body);
    assert_eq!(
        live_targets(&harness, pro_id).await.len(),
        1,
        "no cross-alias archive"
    );
}

// ---------------------------------------------------------------------------
// CTO review vòng 1 — B1/B2: priority phải nguyên tử, reorder phải đổi thật
// ---------------------------------------------------------------------------

/// B1 (CTO FAIL vòng 1) — `priority` của target mới phải được tính **trong**
/// cùng câu ghi.
///
/// Hai submit đồng thời (double-click "Thêm target", hai tab admin) đọc cùng một
/// `MAX(priority)` rồi ghi cùng một số. Khi đó thứ tự `(priority, id)` không còn
/// là thứ tự operator thấy, và `fallback` của T10 sẽ chạy trên một dãy nhoà số.
///
/// Test này mở nhiều kết nối song song thật (không tuần tự hoá ở client), và đòi
/// **hai** điều: không cặp `priority` nào trùng, và thứ tự đọc ra khớp thứ tự
/// chèn. Nó FAIL trên `4c9f989` vì `MAX(priority)+10` được đọc ở một câu riêng
/// ngoài transaction ghi.
#[tokio::test]
async fn concurrent_target_creates_never_share_a_priority() {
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

    let reply = harness
        .create_alias(
            &mut browser,
            "ds-flash",
            provider_id,
            "deepseek-chat",
            200_000,
            None,
            800_000,
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let alias_id = stored_alias(&harness, "ds-flash").await.id;

    // One CSRF token can be captured up front: it belongs to the session, not to
    // the page, so a burst of parallel POSTs may reuse it exactly as a
    // double-clicked button would.
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    // More writers than the pool has connections (`MAX_CONNECTIONS` = 8), so the
    // queue itself is exercised: contention must degrade into a bounded retry, not
    // into a 500 or a shared priority.
    let candidates = [
        "m-a", "m-b", "m-c", "m-d", "m-e", "m-f", "m-g", "m-h", "m-i", "m-j", "m-k", "m-l",
    ];
    // Every candidate is an active model of the provider (`HYP-429/T3`), otherwise
    // the burst is refused for the wrong reason and the race is never reached.
    for model in candidates {
        harness.activate_model(provider_id, model).await;
    }

    let url = format!("{}/models/{alias_id}/targets", harness.base);
    let cookie = browser.session_cookie();
    let provider_id = provider_id.to_string();
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("builds an HTTP client");

    // One task per POST, driven together: `post_form` would serialise the
    // requests, and the bug only exists while two of them overlap.
    let mut set = tokio::task::JoinSet::new();
    for model in candidates {
        let http = http.clone();
        let url = url.clone();
        let cookie = cookie.clone();
        let provider_id = provider_id.clone();
        let csrf = csrf.clone();
        set.spawn(async move {
            let response = http
                .post(&url)
                .header("cookie", cookie)
                .form(&[
                    ("provider_id", provider_id.as_str()),
                    ("upstream_model", model),
                    ("price_in", "200000"),
                    ("price_out", "800000"),
                    ("_csrf", csrf.as_str()),
                ])
                .send()
                .await
                .expect("POST completes");
            response.status()
        });
    }
    let mut statuses: Vec<reqwest::StatusCode> = Vec::new();
    while let Some(result) = set.join_next().await {
        statuses.push(result.expect("task did not panic"));
    }

    let accepted = statuses
        .iter()
        .filter(|status| status.as_u16() == 303)
        .count();
    assert_eq!(
        accepted,
        candidates.len(),
        "every parallel create should be accepted once, got {statuses:?}"
    );

    let targets = live_targets(&harness, alias_id).await;
    assert_eq!(
        targets.len(),
        1 + candidates.len(),
        "no create was lost: {:?}",
        targets
            .iter()
            .map(|t| &t.upstream_model)
            .collect::<Vec<_>>()
    );

    let mut priorities: Vec<i64> = targets.iter().map(|t| t.priority).collect();
    let total = priorities.len();
    priorities.sort_unstable();
    priorities.dedup();
    assert_eq!(
        priorities.len(),
        total,
        "B1: every target must own a distinct priority, got {:?}",
        targets
            .iter()
            .map(|t| (t.upstream_model.as_str(), t.priority))
            .collect::<Vec<_>>()
    );
}

/// B2 (CTO FAIL vòng 1) — ↑/↓ phải đổi thứ tự thật, kể cả khi hai target đang
/// hoà `priority`.
///
/// Nhánh tie-break cũ cộng `delta*10` vào row *kia*, tức đẩy nó ra **sau** row
/// vừa chuyển — đọc `(priority, id)` vẫn ra thứ tự cũ, mà handler vẫn trả 303
/// "đã đổi thứ tự". Tệ hơn, phép ↑ tạo thêm một chỗ hoà mới. Hệ quả: một cặp
/// hoà `priority` vĩnh viễn không đổi chỗ được qua UI.
///
/// Test ép trạng thái hoà bằng SQL trực tiếp (đúng cách CTO tái hiện), rồi đòi
/// cả hai chiều đều đổi thứ tự đọc ra.
#[tokio::test]
async fn reordering_works_even_when_priorities_tie() {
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

    let reply = harness
        .create_alias(
            &mut browser,
            "ds-flash",
            provider_id,
            "deepseek-chat",
            200_000,
            None,
            800_000,
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let alias_id = stored_alias(&harness, "ds-flash").await.id;
    for model in ["model-b", "model-a"] {
        let reply = add_target(
            &harness,
            &mut browser,
            alias_id,
            &target(provider_id, model, 200_000),
        )
        .await;
        assert_eq!(reply.status, 303, "{}", reply.body);
    }

    // Force the tie the review reproduced: rows 2 and 3 share priority 10.
    let targets = live_targets(&harness, alias_id).await;
    assert_eq!(targets.len(), 3);
    sqlx::query("UPDATE model_alias_target SET priority = 10 WHERE id = ?1")
        .bind(targets[2].id)
        .execute(&harness.state.pool)
        .await
        .expect("forces the tie");

    let order = |rows: &[StoredTarget]| -> Vec<String> {
        rows.iter()
            .map(|t| t.upstream_model.clone())
            .collect::<Vec<_>>()
    };
    let before = live_targets(&harness, alias_id).await;
    assert_eq!(
        order(&before),
        vec!["deepseek-chat", "model-b", "model-a"],
        "start state: the tie is read in `id` order"
    );

    // ↓ on the middle row must really move it below its tied neighbour.
    let moved = before[1].id;
    let reply = move_target(&mut browser, alias_id, moved, 1).await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let after_down = live_targets(&harness, alias_id).await;
    assert_eq!(
        order(&after_down),
        vec!["deepseek-chat", "model-a", "model-b"],
        "B2: ↓ must reorder even when the two rows tie on priority"
    );
    assert_eq!(after_down[2].id, moved, "the moved row is the same row");

    // ↑ on the tail must put it back above its tied neighbour.
    let reply = move_target(&mut browser, alias_id, moved, -1).await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let after_up = live_targets(&harness, alias_id).await;
    assert_eq!(
        order(&after_up),
        vec!["deepseek-chat", "model-b", "model-a"],
        "B2: ↑ must reorder too"
    );

    // And the move must not leave new ties behind: a reorder that "succeeds"
    // while creating another tie is how a row becomes unmovable for good.
    let mut priorities: Vec<i64> = after_up.iter().map(|t| t.priority).collect();
    let total = priorities.len();
    priorities.sort_unstable();
    priorities.dedup();
    assert_eq!(
        priorities.len(),
        total,
        "B2: reordering must leave a strictly increasing sequence, got {:?}",
        after_up
            .iter()
            .map(|t| (t.upstream_model.as_str(), t.priority))
            .collect::<Vec<_>>()
    );
    assert!(
        after_up.windows(2).all(|w| w[0].priority < w[1].priority),
        "the stored order must be unambiguous: {:?}",
        after_up.iter().map(|t| t.priority).collect::<Vec<_>>()
    );
}

// ---------------------------------------------------------------------------
// HYP-443 — a target may not *move* onto a model the provider has not activated
// ---------------------------------------------------------------------------

/// The `update_target` gate (`model_gate_error` in `src/admin/models.rs`,
/// `POST /models/{id}/targets/{tid}`): a target may keep the pair it already
/// stores, but a **new** pair must be active — editing is not a back door around
/// the create gate.
///
/// **Mutation check** (tiêu chí Done): xoá block `model_gate_error` trong
/// `update_target` thì test này đỏ ở `assert_eq!(reply.status, 400)`
/// (303 = target đã bị trỏ sang model không active).
#[tokio::test]
async fn a_target_cannot_move_onto_a_model_the_provider_has_not_activated() {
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
    let reply = harness
        .create_alias(
            &mut browser,
            "ds-flash",
            provider_id,
            "deepseek-chat",
            200_000,
            None,
            800_000,
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let alias_id = stored_alias(&harness, "ds-flash").await.id;
    let targets = live_targets(&harness, alias_id).await;
    assert_eq!(targets.len(), 1, "the alias starts with one target");

    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let reply = browser
        .post_form(
            &format!("/models/{alias_id}/targets/{}", targets[0].id),
            &[
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "deepseek-reasoner"),
                ("price_in", "550000"),
                ("price_out", "2200000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(
        reply.status, 400,
        "moving a target onto an inactive model must be refused: {}",
        reply.body
    );
    assert!(
        reply.body.contains("deepseek-reasoner") && reply.body.contains("chưa được active"),
        "the 400 names the refused model and why: {}",
        reply.body
    );
    let after = live_targets(&harness, alias_id).await;
    assert_eq!(after.len(), 1);
    assert_eq!(
        after[0].upstream_model, "deepseek-chat",
        "the model did not move"
    );
    assert_eq!(after[0].price_in, 200_000, "nothing was written");

    // The active model is still accepted on the same row, so the gate is scoped
    // to the pair rather than to editing at all.
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let reply = browser
        .post_form(
            &format!("/models/{alias_id}/targets/{}", targets[0].id),
            &[
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "deepseek-chat"),
                ("price_in", "550000"),
                ("price_out", "2200000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    assert_eq!(live_targets(&harness, alias_id).await[0].price_in, 550_000);
}

/// HYP-382 — creating a target retries when another writer holds the SQLite
/// write lock. `busy_timeout = 0` makes the first `BEGIN IMMEDIATE` fail
/// immediately with `SQLITE_BUSY`; the lock is released after 120 ms, so only
/// the bounded retry in `db::begin_immediate` lets the create succeed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn adding_a_target_retries_while_another_writer_holds_the_lock() {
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
    let reply = harness
        .create_alias(
            &mut browser,
            "ds-flash",
            provider_id,
            "deepseek-chat",
            200_000,
            None,
            800_000,
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    let alias_id = stored_alias(&harness, "ds-flash").await.id;
    harness
        .activate_model(provider_id, "deepseek-reasoner")
        .await;
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;

    // Establish every pool slot and set busy_timeout=0 on each, so lock
    // contention surfaces as SQLITE_BUSY immediately instead of waiting 5 s.
    let mut held = Vec::new();
    for _ in 0..llm_router::db::MAX_CONNECTIONS {
        let mut conn = harness
            .state
            .pool
            .acquire()
            .await
            .expect("establish a pool slot");
        sqlx::query("PRAGMA busy_timeout = 0")
            .execute(&mut *conn)
            .await
            .expect("busy_timeout=0");
        held.push(conn);
    }
    drop(held);

    let mut hog = harness
        .state
        .pool
        .acquire()
        .await
        .expect("hog gets a connection");
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *hog)
        .await
        .expect("hog takes the write lock");
    let hog_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        sqlx::query("COMMIT")
            .execute(&mut *hog)
            .await
            .expect("hog commits");
    });

    let provider_id = provider_id.to_string();
    let reply = browser
        .post_form(
            &format!("/models/{alias_id}/targets"),
            &[
                ("provider_id", &provider_id),
                ("upstream_model", "deepseek-reasoner"),
                ("price_in", "200000"),
                ("price_out", "800000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    hog_task.await.expect("hog task completes");
    assert_eq!(reply.status, 303, "{}", reply.body);
    assert_eq!(
        live_targets(&harness, alias_id).await.len(),
        2,
        "the target was created after the lock was released"
    );
}
