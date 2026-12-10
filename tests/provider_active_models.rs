//! Model được active của provider qua HTTP admin (HYP-429/T1, HYP-430).
//!
//! Mọi assertion ở đây là hành vi operator thấy qua API: danh sách rỗng ban đầu,
//! add, trùng → lỗi, toggle, archive, provider không tồn tại → 404, thiếu CSRF →
//! 403, thiếu session → 302. Bất biến schema (unique live, CHECK độ dài, FK) nằm
//! ở `tests/migrations_0006.rs`; file này chỉ lo bề mặt HTTP.
//!
//! **Mutation check** (tiêu chí Done của issue): hai test
//! `a_duplicate_live_model_is_refused_with_400` và
//! `an_empty_name_or_upstream_model_is_refused_with_400` cố tình phân biệt đường
//! validation của tầng ứng dụng với đường phòng thủ của DB:
//!   * tắt validation trùng trong `add_model` ⇒ partial unique index trả **409**,
//!     không phải 400 ⇒ test đỏ;
//!   * tắt validation rỗng/độ dài trong `validate_new_model` ⇒ `CHECK` của
//!     `0006` nổi ⇒ **500**, không phải 400 ⇒ test đỏ.

mod common;

use common::*;
use serde_json::Value;

const KEY_A: &str = "sk-active-FIXTURE-aaaa-11112222";

/// CSRF token of the logged-in session (any admin form carries it).
async fn csrf(browser: &mut Browser) -> String {
    browser.csrf("/providers/new").await
}

/// A live provider created through the normal form (so it also has a key).
async fn provider(harness: &Harness, browser: &mut Browser, name: &str) -> i64 {
    let token = csrf(browser).await;
    let reply = browser
        .post_form(
            "/providers",
            &[
                ("name", name),
                ("display_name", name),
                ("base_url", format!("https://{name}.test/v1").as_str()),
                ("api_key", KEY_A),
                ("extra_headers", ""),
                ("_csrf", &token),
            ],
        )
        .await;
    assert_eq!(reply.status, 303, "{}", reply.body);
    sqlx::query_scalar::<_, i64>("SELECT id FROM provider WHERE name = ?1")
        .bind(name)
        .fetch_one(&harness.state.pool)
        .await
        .unwrap()
}

async fn add(browser: &mut Browser, id: i64, display_name: &str, upstream: &str) -> Reply {
    let token = csrf(browser).await;
    browser
        .post_form(
            &format!("/providers/{id}/active-models"),
            &[
                ("display_name", display_name),
                ("upstream_model", upstream),
                ("_csrf", &token),
            ],
        )
        .await
}

async fn list(browser: &mut Browser, id: i64) -> Value {
    let reply = browser.get(&format!("/providers/{id}/active-models")).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    serde_json::from_str(&reply.body).expect("list answers JSON")
}

fn models(value: &Value) -> &Vec<Value> {
    value["models"].as_array().expect("models array")
}

async fn post_action(browser: &mut Browser, path: &str) -> Reply {
    let token = csrf(browser).await;
    browser.post_form(path, &[("_csrf", &token)]).await
}

#[tokio::test]
async fn the_list_is_empty_before_anything_is_added() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider(&harness, &mut browser, "pooled").await;

    let body = list(&mut browser, id).await;
    assert_eq!(body["provider_id"].as_i64(), Some(id));
    assert!(models(&body).is_empty(), "chưa add thì rỗng: {body}");
}

#[tokio::test]
async fn adding_a_model_returns_it_and_it_shows_up_in_the_list() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider(&harness, &mut browser, "pooled").await;

    let reply = add(&mut browser, id, "DeepSeek Chat", "deepseek-chat").await;
    assert_eq!(reply.status, 201, "{}", reply.body);
    let created: Value = serde_json::from_str(&reply.body).expect("JSON");
    assert_eq!(created["model"]["display_name"], "DeepSeek Chat");
    assert_eq!(created["model"]["upstream_model"], "deepseek-chat");
    assert_eq!(created["model"]["enabled"], Value::Bool(true));
    assert!(created["model"]["archived_at"].is_null());

    let body = list(&mut browser, id).await;
    assert_eq!(models(&body).len(), 1);
    assert_eq!(models(&body)[0]["upstream_model"], "deepseek-chat");

    // The row really is in the table, live and enabled.
    let row: (String, String, i64, Option<i64>) = sqlx::query_as(
        "SELECT upstream_model, display_name, enabled, archived_at FROM provider_model \
          WHERE provider_id = ?1",
    )
    .bind(id)
    .fetch_one(&harness.state.pool)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            "deepseek-chat".to_string(),
            "DeepSeek Chat".to_string(),
            1,
            None
        )
    );
}

#[tokio::test]
async fn a_duplicate_live_model_is_refused_with_400() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider(&harness, &mut browser, "pooled").await;

    assert_eq!(
        add(&mut browser, id, "Chat", "deepseek-chat").await.status,
        201
    );
    let again = add(&mut browser, id, "Chat khác tên", "deepseek-chat").await;

    // 400, not 409: the application-level check owns this answer. Removing it
    // leaves only the partial unique index, which answers 409 (see the header).
    assert_eq!(again.status, 400, "{}", again.body);
    let body: Value = serde_json::from_str(&again.body).expect("JSON");
    assert_eq!(body["error"]["code"], "invalid_request");

    assert_eq!(
        models(&list(&mut browser, id).await).len(),
        1,
        "không ghi trùng"
    );
}

#[tokio::test]
async fn an_empty_name_or_upstream_model_is_refused_with_400() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider(&harness, &mut browser, "pooled").await;

    for (name, upstream) in [
        ("   ", "deepseek-chat"),
        ("Chat", "   "),
        ("", ""),
        ("n".repeat(101).as_str(), "deepseek-chat"),
        ("Chat", "m".repeat(201).as_str()),
    ] {
        let reply = add(&mut browser, id, name, upstream).await;
        // 400 from `validate_new_model`; without it the CHECK of `0006` would
        // turn every one of these into a 500.
        assert_eq!(
            reply.status, 400,
            "name={name:?} upstream={upstream:?}: {}",
            reply.body
        );
    }

    assert!(
        models(&list(&mut browser, id).await).is_empty(),
        "không ghi gì"
    );
}

#[tokio::test]
async fn toggling_flips_enabled_and_an_archived_row_is_terminal() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider(&harness, &mut browser, "pooled").await;
    let created: Value =
        serde_json::from_str(&add(&mut browser, id, "Chat", "deepseek-chat").await.body).unwrap();
    let model_id = created["model"]["id"].as_i64().unwrap();
    let path = format!("/providers/{id}/active-models/{model_id}/toggle");

    let off = post_action(&mut browser, &path).await;
    assert_eq!(off.status, 200, "{}", off.body);
    let off: Value = serde_json::from_str(&off.body).unwrap();
    assert_eq!(off["model"]["enabled"], Value::Bool(false));

    let on: Value = serde_json::from_str(&post_action(&mut browser, &path).await.body).unwrap();
    assert_eq!(on["model"]["enabled"], Value::Bool(true));

    // Archive, then the same toggle must not resurrect the row.
    let archived = post_action(
        &mut browser,
        &format!("/providers/{id}/active-models/{model_id}/archive"),
    )
    .await;
    assert_eq!(archived.status, 200, "{}", archived.body);

    let after = post_action(&mut browser, &path).await;
    assert_eq!(after.status, 404, "{}", after.body);
}

#[tokio::test]
async fn archiving_drops_it_from_the_live_list_and_frees_the_name() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider(&harness, &mut browser, "pooled").await;
    let created: Value =
        serde_json::from_str(&add(&mut browser, id, "Chat", "deepseek-chat").await.body).unwrap();
    let model_id = created["model"]["id"].as_i64().unwrap();

    let archived = post_action(
        &mut browser,
        &format!("/providers/{id}/active-models/{model_id}/archive"),
    )
    .await;
    assert_eq!(archived.status, 200, "{}", archived.body);
    let archived: Value = serde_json::from_str(&archived.body).unwrap();
    assert!(
        archived["model"]["archived_at"].is_i64(),
        "archived_at được set"
    );

    assert!(
        models(&list(&mut browser, id).await).is_empty(),
        "gỡ thì không còn live"
    );

    // `?archived=1` still shows it, so the row is archived and not deleted.
    let all = browser
        .get(&format!("/providers/{id}/active-models?archived=1"))
        .await;
    assert_eq!(all.status, 200, "{}", all.body);
    let all: Value = serde_json::from_str(&all.body).unwrap();
    assert_eq!(models(&all).len(), 1);

    // The name is free again (unique is partial on live rows).
    let again = add(&mut browser, id, "Chat mới", "deepseek-chat").await;
    assert_eq!(again.status, 201, "{}", again.body);

    // Archiving twice is a 404, not a silent second archive.
    let twice = post_action(
        &mut browser,
        &format!("/providers/{id}/active-models/{model_id}/archive"),
    )
    .await;
    assert_eq!(twice.status, 404, "{}", twice.body);
}

#[tokio::test]
async fn an_unknown_or_archived_provider_is_a_404() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider(&harness, &mut browser, "pooled").await;
    let other = provider(&harness, &mut browser, "second").await;

    let unknown = browser.get("/providers/999999/active-models").await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);

    let token = csrf(&mut browser).await;
    let add_unknown = browser
        .post_form(
            "/providers/999999/active-models",
            &[
                ("display_name", "Chat"),
                ("upstream_model", "deepseek-chat"),
                ("_csrf", &token),
            ],
        )
        .await;
    assert_eq!(add_unknown.status, 404, "{}", add_unknown.body);

    // A model id from another provider cannot be reached through this URL.
    let created: Value =
        serde_json::from_str(&add(&mut browser, other, "Chat", "deepseek-chat").await.body)
            .unwrap();
    let foreign_id = created["model"]["id"].as_i64().unwrap();
    let cross = post_action(
        &mut browser,
        &format!("/providers/{id}/active-models/{foreign_id}/toggle"),
    )
    .await;
    assert_eq!(cross.status, 404, "{}", cross.body);

    // An archived provider is not a provider any more.
    let archived = post_action(&mut browser, &format!("/providers/{id}/archive")).await;
    assert!(
        [200, 302, 303].contains(&archived.status),
        "archive provider: {}",
        archived.body
    );
    let gone = browser.get(&format!("/providers/{id}/active-models")).await;
    assert_eq!(gone.status, 404, "{}", gone.body);
}

#[tokio::test]
async fn a_post_without_a_csrf_token_is_refused_and_without_a_session_redirects() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider(&harness, &mut browser, "pooled").await;

    let no_csrf = browser
        .post_form(
            &format!("/providers/{id}/active-models"),
            &[
                ("display_name", "Chat"),
                ("upstream_model", "deepseek-chat"),
                ("_csrf", ""),
            ],
        )
        .await;
    assert_eq!(no_csrf.status, 403, "{}", no_csrf.body);
    assert!(models(&list(&mut browser, id).await).is_empty());

    // A browser that never logged in gets the login redirect, not the data.
    let mut anonymous = harness.client();
    let reply = anonymous
        .get(&format!("/providers/{id}/active-models"))
        .await;
    assert_eq!(reply.status, 302);
    assert_eq!(reply.location.as_deref(), Some("/login"));
}

#[tokio::test]
async fn no_response_ever_carries_a_key_or_ciphertext() {
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let id = provider(&harness, &mut browser, "pooled").await;

    let added = add(&mut browser, id, "Chat", "deepseek-chat").await;
    let listed = browser.get(&format!("/providers/{id}/active-models")).await;
    for body in [&added.body, &listed.body] {
        assert!(!body.contains(KEY_A), "plaintext key in a response");
        assert!(!body.contains("FIXTURE"), "key fragment in a response");
        assert!(!body.contains("v1:"), "ciphertext in a response");
        assert!(!body.contains("api_key"), "a key column name in a response");
    }
}
