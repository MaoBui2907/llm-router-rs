//! AC-3 (library level): booting twice on the same database file exits cleanly
//! both times and the schema is complete (`docs/tasks.md` T1 AC-3).
//!
//! The process-level version of this AC runs the real binary twice in
//! `tests/serve.rs`; this file proves the invariant the boot path relies on and
//! checks the schema contents the way `sqlite3 $DB ".tables"` would.

use std::path::Path;
use std::time::Duration;

mod common;

use common::{Harness, KeyFields, UPSTREAM_KEY};
use llm_router::config::Config;
use llm_router::db;
use llm_router::state::AppState;
use wiremock::matchers::{header_exists, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// 32 bytes, base64 (spec §5 accepts base64 or 64 hex chars).
const MASTER_KEY: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";

async fn boot(db_path: &Path) -> AppState {
    let mut env = std::collections::HashMap::new();
    env.insert("ROUTER_MASTER_KEY".to_string(), MASTER_KEY.to_string());
    env.insert("ROUTER_DB_PATH".to_string(), db_path.display().to_string());
    let config = Config::load(&env).expect("valid config");
    AppState::bootstrap(config).await.expect("boots")
}

#[tokio::test]
async fn second_boot_on_the_same_file_succeeds() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("router.db");

    let first = boot(&path).await;
    let tables_first = db::tables(&first.pool).await.unwrap();
    db::close(first.pool.clone(), Duration::from_secs(5)).await;

    let second = boot(&path).await;
    let tables_second = db::tables(&second.pool).await.unwrap();
    let migrations = db::applied_migrations(&second.pool).await.unwrap();

    assert_eq!(tables_first, tables_second, "schema is stable across boots");
    assert_eq!(
        migrations,
        db::embedded_migration_versions(),
        "migration runs once, then is a no-op"
    );

    db::close(second.pool.clone(), Duration::from_secs(5)).await;
}

#[tokio::test]
async fn schema_has_ten_tables_plus_the_daily_view() {
    let dir = tempfile::TempDir::new().unwrap();
    let state = boot(&dir.path().join("router.db")).await;

    // 8 tables through `0002`, plus `provider_key` and `model_alias_target` from
    // `0003`, plus `provider_model` from `0006` (`docs/schema.md §3`, `§4b`).
    let tables = db::tables(&state.pool).await.unwrap();
    assert_eq!(tables.len(), 11, "11 tables per schema: {tables:?}");
    for expected in db::EXPECTED_TABLES {
        assert!(
            tables.iter().any(|t| t == expected),
            "missing table {expected} in {tables:?}"
        );
    }

    let views = db::views(&state.pool).await.unwrap();
    assert_eq!(views, vec!["v_usage_daily".to_string()]);

    db::close(state.pool.clone(), Duration::from_secs(5)).await;
}

#[tokio::test]
async fn db_boot_creates_the_file_and_its_directory() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("nested/dir/router.db");

    let state = boot(&path).await;
    assert!(path.exists(), "database file created");
    db::close(state.pool.clone(), Duration::from_secs(5)).await;
}

#[tokio::test]
async fn readyz_probes_match_a_healthy_boot() {
    let dir = tempfile::TempDir::new().unwrap();
    let state = boot(&dir.path().join("router.db")).await;

    assert!(state.db_ready().await);
    assert!(state.master_key_loaded());

    db::close(state.pool.clone(), Duration::from_secs(5)).await;
    assert!(!state.db_ready().await, "closed pool is not ready");
}

/// HYP-498: rows created before the `commandcode` preset gained its required
/// `CommandCode-Session-Id` header are backfilled at boot in
/// `reconcile.rs` — pure SQL cannot seal a header (the AAD binds it to the
/// provider uid and the master key lives only in the process). Simulate a
/// pre-fix row by stripping its sealed header, restart, and prove the proxied
/// chat request now carries the header. A second restart must be idempotent.
#[tokio::test]
async fn boot_backfills_commandcode_session_header_on_existing_rows() {
    let upstream = MockServer::start().await;
    let ok_body = r#"{"id":"chatcmpl-1","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"pong"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":10,"total_tokens":20,"prompt_tokens_details":{"cached_tokens":0}}}"#;
    Mock::given(method("POST"))
        .and(path("/provider/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(400).set_body_raw(
            r#"{"success":false,"error":{"code":"SESSION_ID_REQUIRED","message":"session_id_required"}}"#,
            "application/json",
        ))
        .mount(&upstream)
        .await;
    Mock::given(method("POST"))
        .and(path("/provider/v1/chat/completions"))
        .and(header_exists("CommandCode-Session-Id"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ok_body, "application/json"))
        .with_priority(1)
        .mount(&upstream)
        .await;

    let mut harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider(
            &mut browser,
            "commandcode",
            &format!("{}/provider/v1", upstream.uri()),
            UPSTREAM_KEY,
        )
        .await;
    let alias = harness
        .create_alias(
            &mut browser,
            "cc-boot",
            provider_id,
            "deepseek/deepseek-v4.1-flash",
            200_000,
            Some(50_000),
            800_000,
        )
        .await;
    assert_eq!(alias.status, 303, "alias create: {}", alias.body);
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    // Emulate a row created by a build before HYP-498: no session header at all.
    sqlx::query("UPDATE provider SET extra_headers_json = '{}' WHERE id = ?1")
        .bind(provider_id)
        .execute(&harness.state.pool)
        .await
        .unwrap();
    let body = r#"{"model":"cc-boot","messages":[{"role":"user","content":"ping"}]}"#;
    let before = harness
        .client()
        .post_json("/v1/chat/completions", body, Some(&key))
        .await;
    assert_eq!(
        before.status, 400,
        "stripped row is rejected by the session gate: {}",
        before.body
    );
    assert!(
        before.body.contains("session_id_required"),
        "{}",
        before.body
    );

    harness.restart().await;
    let sealed: String =
        sqlx::query_scalar("SELECT extra_headers_json FROM provider WHERE id = ?1")
            .bind(provider_id)
            .fetch_one(&harness.state.pool)
            .await
            .unwrap();
    let headers: std::collections::BTreeMap<String, String> =
        serde_json::from_str(&sealed).unwrap();
    let cipher = headers
        .get("CommandCode-Session-Id")
        .expect("boot backfilled the missing preset header");
    assert!(cipher.starts_with("v1:"), "sealed at rest: {cipher}");
    assert!(
        !sealed.contains("{session}"),
        "placeholder is not stored in the clear: {sealed}"
    );

    let after = harness
        .client()
        .post_json("/v1/chat/completions", body, Some(&key))
        .await;
    assert_eq!(
        after.status, 200,
        "after backfill the chat request passes the session gate: {}",
        after.body
    );
    let requests = upstream.received_requests().await.unwrap_or_default();
    let last = requests.last().expect("the upstream saw the request");
    let session = last
        .headers
        .get("commandcode-session-id")
        .expect("the backfilled header reached the upstream")
        .to_str()
        .unwrap();
    assert_eq!(session.len(), 32, "32-char hex: {session}");
    assert!(session.chars().all(|c| c.is_ascii_hexdigit()));

    // Idempotent: another boot leaves the sealed ciphertext untouched.
    harness.restart().await;
    let sealed_again: String =
        sqlx::query_scalar("SELECT extra_headers_json FROM provider WHERE id = ?1")
            .bind(provider_id)
            .fetch_one(&harness.state.pool)
            .await
            .unwrap();
    assert_eq!(sealed, sealed_again, "second boot must not re-seal/rewrite");
}
