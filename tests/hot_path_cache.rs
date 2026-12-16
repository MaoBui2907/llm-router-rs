//! HYP-487 — in-process cache for the hot-path SELECTs, verified over the real
//! HTTP surface.
//!
//! Two things must hold together:
//! * a row/list already read is served from the process cache (proved by a direct
//!   SQL edit staying invisible until the safety TTL expires);
//! * an admin write invalidates it immediately — the very next request sees the
//!   change even with the default 60 s TTL in force.

mod common;

use std::time::Duration;

use common::*;
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const CHAT: &str = r#"{"model":"cache-alias","messages":[{"role":"user","content":"ping"}]}"#;

fn ok_body() -> String {
    serde_json::json!({
        "id": "chatcmpl-cache",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": "pong" },
            "finish_reason": "stop",
        }],
        "usage": {
            "prompt_tokens": 10,
            "completion_tokens": 10,
            "total_tokens": 20,
        },
    })
    .to_string()
}

async fn chat_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ok_body(), "application/json"))
        .mount(&server)
        .await;
    server
}

async fn received_count(server: &MockServer) -> usize {
    server.received_requests().await.unwrap_or_default().len()
}

async fn last_upstream_model(server: &MockServer) -> String {
    let requests = server.received_requests().await.unwrap_or_default();
    let last = requests.last().expect("at least one upstream request");
    let body: Value = serde_json::from_slice(&last.body).expect("upstream body is JSON");
    body["model"].as_str().unwrap_or_default().to_string()
}

/// G1(a): the client key row is cached, expires after the safety TTL, and an
/// admin revoke invalidates it immediately.
#[tokio::test]
async fn client_key_row_is_cached_with_ttl_and_invalidated_by_revoke() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let (cached_key, _cached_row) = harness
        .create_key(&mut browser, &KeyFields::default().label("cached"))
        .await;

    let warm = browser.get_with_bearer("/v1/models", &cached_key).await;
    assert_eq!(warm.status, 200, "key accepted: {}", warm.body);

    // Shorten the safety TTL only after the warm request (argon2 verification is
    // the slow part and must not eat the test window). The cached row is already
    // in place, and admin invalidation must still work independently below.
    harness.state.hot_cache.set_ttl(Duration::from_millis(3000));

    // Bypass every admin write path: the cached row still says "live".
    sqlx::query("UPDATE client_key SET revoked_at = 1 WHERE label = 'cached'")
        .execute(&harness.state.pool)
        .await
        .unwrap();

    let cached = browser.get_with_bearer("/v1/models", &cached_key).await;
    assert_eq!(
        cached.status, 200,
        "the hot-cache row is served before its TTL expires: {}",
        cached.body
    );

    tokio::time::sleep(Duration::from_millis(3200)).await;
    let expired = browser.get_with_bearer("/v1/models", &cached_key).await;
    assert_eq!(expired.status, 401, "after TTL: {}", expired.body);
    assert!(
        expired.body.contains("key_revoked"),
        "the re-read row is revoked: {}",
        expired.body
    );

    // Back to the production TTL: an admin revoke must be effective immediately.
    harness.state.hot_cache.set_ttl(Duration::from_secs(60));
    let (revoked_key, revoked_row_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("revoked"))
        .await;
    assert_eq!(
        browser
            .get_with_bearer("/v1/models", &revoked_key)
            .await
            .status,
        200
    );
    let csrf = browser.csrf(&format!("/keys/{revoked_row_id}")).await;
    let reply = browser
        .post_form(
            &format!("/keys/{revoked_row_id}/revoke"),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(reply.status, 200, "revoke: {}", reply.body);

    let next = browser.get_with_bearer("/v1/models", &revoked_key).await;
    assert_eq!(
        next.status, 401,
        "admin revoke must not wait for the 60 s TTL: {}",
        next.body
    );
    assert!(next.body.contains("key_revoked"), "{}", next.body);

    // AC-2: rotating a warmed key also takes effect immediately — the old secret
    // is rejected on the next request and the newly revealed secret works.
    let (old_key, rotate_row_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("rotate"))
        .await;
    assert_eq!(
        browser.get_with_bearer("/v1/models", &old_key).await.status,
        200,
        "the key to rotate is warmed and accepted"
    );
    let csrf = browser.csrf(&format!("/keys/{rotate_row_id}")).await;
    let reply = browser
        .post_form(
            &format!("/keys/{rotate_row_id}/rotate"),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(reply.status, 200, "rotate: {}", reply.body);
    let new_key = input_value_by_id(&reply.body, "plaintext-key").expect("new plaintext");
    assert_ne!(new_key, old_key, "rotate produces a different secret");

    let stale = browser.get_with_bearer("/v1/models", &old_key).await;
    assert_eq!(
        stale.status, 401,
        "the old secret is rejected right after rotate: {}",
        stale.body
    );
    let fresh = browser.get_with_bearer("/v1/models", &new_key).await;
    assert_eq!(
        fresh.status, 200,
        "the rotated secret works right away: {}",
        fresh.body
    );
}

/// G1(b): alias row + target list are cached with a TTL bound, and admin writes
/// to alias, target and provider are visible on the very next request.
#[tokio::test]
async fn routing_rows_are_cached_with_ttl_and_invalidated_by_admin_writes() {
    let server = chat_server().await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let (key, _) = harness
        .create_key(&mut browser, &KeyFields::default().label("route"))
        .await;
    let provider_id = harness
        .create_provider(
            &mut browser,
            "cache-provider",
            &format!("{}/v1", server.uri()),
            UPSTREAM_KEY,
        )
        .await;
    let reply = harness
        .create_alias(
            &mut browser,
            "cache-alias",
            provider_id,
            "mock-model",
            200_000,
            None,
            800_000,
        )
        .await;
    assert_eq!(reply.status, 303, "alias create: {}", reply.body);
    let alias_id: i64 = sqlx::query_scalar(
        "SELECT id FROM model_alias WHERE alias = 'cache-alias' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    let target_id: i64 = sqlx::query_scalar(
        "SELECT id FROM model_alias_target WHERE model_alias_id = ?1 ORDER BY id LIMIT 1",
    )
    .bind(alias_id)
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();

    let first = browser
        .post_json("/v1/chat/completions", CHAT, Some(&key))
        .await;
    assert_eq!(first.status, 200, "warm route: {}", first.body);
    assert_eq!(received_count(&server).await, 1);

    // Shorten the safety TTL after warming: the cached alias + target list are in
    // place and must still serve until this TTL elapses.
    harness.state.hot_cache.set_ttl(Duration::from_millis(3000));

    // Direct SQL bypasses the admin handlers.
    sqlx::query("UPDATE model_alias_target SET enabled = 0 WHERE id = ?1")
        .bind(target_id)
        .execute(&harness.state.pool)
        .await
        .unwrap();
    let still_cached = browser
        .post_json("/v1/chat/completions", CHAT, Some(&key))
        .await;
    assert_eq!(
        still_cached.status, 200,
        "cached targets still serve before TTL: {}",
        still_cached.body
    );
    assert_eq!(received_count(&server).await, 2);

    tokio::time::sleep(Duration::from_millis(3200)).await;
    let expired = browser
        .post_json("/v1/chat/completions", CHAT, Some(&key))
        .await;
    assert_eq!(
        expired.status, 403,
        "after TTL the disabled target is read from SQLite: {}",
        expired.body
    );
    assert!(
        expired.body.contains("provider_disabled"),
        "{}",
        expired.body
    );
    assert_eq!(
        received_count(&server).await,
        2,
        "no upstream call for the empty live target list"
    );

    // Re-enable via direct SQL, then restore the production TTL and prove that
    // every admin write below takes effect immediately.
    sqlx::query("UPDATE model_alias_target SET enabled = 1 WHERE id = ?1")
        .bind(target_id)
        .execute(&harness.state.pool)
        .await
        .unwrap();
    harness.state.hot_cache.set_ttl(Duration::from_secs(60));
    // Restoring the longer TTL must not resurrect the cached empty target list.
    harness.state.hot_cache.invalidate_routing();
    let warm_login = browser
        .post_json("/v1/chat/completions", CHAT, Some(&key))
        .await;
    assert_eq!(warm_login.status, 200, "re-warm: {}", warm_login.body);

    // 1. Alias rename through the real admin form: old name gone, new name serves.
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let renamed = browser
        .post_form(
            &format!("/models/{alias_id}"),
            &[
                ("alias", "renamed-alias"),
                ("plane", "llm"),
                ("target_strategy", "fallback"),
                ("sticky_limit", "1"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(renamed.status, 303, "alias update: {}", renamed.body);
    let old_name = browser
        .post_json("/v1/chat/completions", CHAT, Some(&key))
        .await;
    assert_eq!(
        old_name.status, 404,
        "renamed alias must be evicted immediately: {}",
        old_name.body
    );
    let renamed_body = CHAT.replace("cache-alias", "renamed-alias");
    let new_name = browser
        .post_json("/v1/chat/completions", &renamed_body, Some(&key))
        .await;
    assert_eq!(new_name.status, 200, "new alias name: {}", new_name.body);

    // 2. Target edit through the real admin form: the next request uses the new
    // upstream model, not the cached old target row.
    harness.activate_model(provider_id, "mock-model-2").await;
    let csrf = browser.csrf(&format!("/models/{alias_id}")).await;
    let edited = browser
        .post_form(
            &format!("/models/{alias_id}/targets/{target_id}"),
            &[
                ("provider_id", &provider_id.to_string()),
                ("upstream_model", "mock-model-2"),
                ("price_in", "200000"),
                ("price_out", "800000"),
                ("_csrf", &csrf),
            ],
        )
        .await;
    assert_eq!(edited.status, 303, "target update: {}", edited.body);
    let after_target_edit = browser
        .post_json("/v1/chat/completions", &renamed_body, Some(&key))
        .await;
    assert_eq!(after_target_edit.status, 200, "{}", after_target_edit.body);
    assert_eq!(
        last_upstream_model(&server).await,
        "mock-model-2",
        "target edit must not wait for the 60 s TTL"
    );

    // 3. Provider toggle off/on through the real admin form: the cached target
    // list (which joins provider.enabled) is evicted immediately both ways.
    let csrf = browser.csrf("/providers").await;
    let off = browser
        .post_form(
            &format!("/providers/{provider_id}/toggle"),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(off.status, 200, "provider off: {}", off.body);
    let disabled = browser
        .post_json("/v1/chat/completions", &renamed_body, Some(&key))
        .await;
    assert_eq!(
        disabled.status, 403,
        "provider toggle off must be immediate: {}",
        disabled.body
    );
    assert!(
        disabled.body.contains("provider_disabled"),
        "{}",
        disabled.body
    );

    let csrf = browser.csrf("/providers").await;
    let on = browser
        .post_form(
            &format!("/providers/{provider_id}/toggle"),
            &[("_csrf", &csrf)],
        )
        .await;
    assert_eq!(on.status, 200, "provider on: {}", on.body);
    let enabled = browser
        .post_json("/v1/chat/completions", &renamed_body, Some(&key))
        .await;
    assert_eq!(
        enabled.status, 200,
        "provider toggle on must be immediate: {}",
        enabled.body
    );
}
