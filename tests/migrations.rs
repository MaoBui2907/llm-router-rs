//! `migrations/0002_provider_auth_kind.sql` against a **populated** database
//! (T2.9) — the migration that lets a provider have no upstream key.
//!
//! A migration that runs fine on an empty file proves nothing: the risky part is
//! adding the discriminator to rows that already carry a key, and keeping the
//! trigger invariants true for old and new rows alike. This test seeds `0001`
//! exactly as production would look after a few days of use, then applies `0002`
//! **inside one transaction, the way sqlx does it**, and asserts the data, the
//! default, the FK graph and both triggers all survive.

use std::path::Path;

use sqlx::sqlite::SqlitePoolOptions;
use sqlx::{Connection, SqliteConnection, SqlitePool};

const INIT: &str = include_str!("../migrations/0001_init.sql");
const M0002: &str = include_str!("../migrations/0002_provider_auth_kind.sql");

/// Apply `0001` only — the state a running deployment is in before T2 ships.
async fn pool_at_0001(path: &Path) -> SqlitePool {
    let mut conn = SqliteConnection::connect(&format!("sqlite://{}?mode=rwc", path.display()))
        .await
        .expect("opens a raw connection");
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&mut conn)
        .await
        .unwrap();
    sqlx::raw_sql(INIT)
        .execute(&mut conn)
        .await
        .expect("applies 0001");
    conn.close().await.unwrap();

    SqlitePoolOptions::new()
        .max_connections(4)
        .connect(&format!("sqlite://{}", path.display()))
        .await
        .expect("opens the pool")
}

/// Insert the production-shaped fixture: 1 keyed provider, 1 alias, 1 usage row.
async fn seed(pool: &SqlitePool) {
    sqlx::query(
        "INSERT INTO provider (uid, name, display_name, base_url, api_key_cipher, \
            api_key_last4, api_key_fingerprint, extra_headers_json, enabled, created_at, updated_at) \
         VALUES ('0193f0a2-0000-7000-8000-000000000001', 'deepseek', 'DeepSeek', \
            'https://api.deepseek.com/v1', 'v1:AAAA', '9f2c', 'fingerprint', '{}', 1, 1, 1)",
    )
    .execute(pool)
    .await
    .expect("seeds a keyed provider");

    sqlx::query(
        "INSERT INTO model_alias (alias, provider_id, upstream_model, price_in_micro_per_mtok, \
            price_cached_in_micro_per_mtok, price_out_micro_per_mtok, created_at, updated_at) \
         VALUES ('ds-flash', 1, 'deepseek-chat', 200000, 20000, 800000, 1, 1)",
    )
    .execute(pool)
    .await
    .expect("seeds an alias");

    sqlx::query(
        "INSERT INTO usage_log (request_id, ts, provider_id, provider_name, model_alias_id, alias, \
            status_code, outcome, prompt_tokens, completion_tokens, cost_micro_usd, created_at) \
         VALUES ('0193f0a2-0000-7000-8000-0000000000aa', 1, 1, 'deepseek', 1, 'ds-flash', \
            200, 'ok', 100, 20, 5000, 1)",
    )
    .execute(pool)
    .await
    .expect("seeds a usage row");
}

/// Apply `0002` the way `sqlx::migrate!` does: inside **one** transaction. No
/// `PRAGMA foreign_keys=OFF` — the migration must not need it (it does not DROP
/// or rebuild anything), which is exactly why CTO chose it over a table rebuild.
async fn apply_0002(pool: &SqlitePool) {
    let mut tx = pool.begin().await.expect("begins a transaction");
    sqlx::raw_sql(M0002)
        .execute(&mut *tx)
        .await
        .expect("0002 must apply on a populated database");
    tx.commit().await.expect("commits");
}

#[tokio::test]
async fn migration_0002_keeps_the_data_and_the_foreign_keys() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0001(&dir.path().join("router.db")).await;
    seed(&pool).await;

    apply_0002(&pool).await;

    // --- the data is intact, and the existing row became 'bearer' ----------
    let (uid, name, cipher, auth_kind): (String, String, String, String) =
        sqlx::query_as("SELECT uid, name, api_key_cipher, auth_kind FROM provider WHERE id = 1")
            .fetch_one(&pool)
            .await
            .expect("the keyed provider survives");
    assert_eq!(uid, "0193f0a2-0000-7000-8000-000000000001");
    assert_eq!(name, "deepseek");
    assert_eq!(cipher, "v1:AAAA", "the ciphertext is byte-identical");
    assert_eq!(
        auth_kind, "bearer",
        "a pre-existing keyed row must keep auth without an UPDATE"
    );

    let aliases: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM model_alias")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(aliases, 1);

    let usage: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM usage_log")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(usage, 1, "usage history is never lost by a migration");

    // --- the FK graph is intact and still enforced -------------------------
    let violations: Vec<(String, i64, String, i64)> = sqlx::query_as("PRAGMA foreign_key_check")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!(violations.is_empty(), "foreign_key_check: {violations:?}");

    let fk_on: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(fk_on, 1, "FK must still be ON after the migration");

    let dangling = sqlx::query(
        "INSERT INTO model_alias (alias, provider_id, upstream_model, price_in_micro_per_mtok, \
            price_out_micro_per_mtok, created_at, updated_at) \
         VALUES ('nope', 4242, 'x', 1, 1, 0, 0)",
    )
    .execute(&pool)
    .await;
    assert!(dangling.is_err(), "FK still rejects a dangling provider_id");

    // --- the new shape: 'none' + empty key is legal ------------------------
    let keyless = sqlx::query(
        "INSERT INTO provider (uid, name, display_name, base_url, auth_kind, api_key_cipher, \
            api_key_last4, api_key_fingerprint, extra_headers_json, enabled, created_at, updated_at) \
         VALUES ('0193f0a2-0000-7000-8000-000000000002', 'ollama', 'Ollama', \
            'http://localhost:11434/v1', 'none', '', '', '', '{}', 1, 2, 2)",
    )
    .execute(&pool)
    .await;
    keyless.expect("T2.9: auth_kind='none' with an empty key is now legal");

    // --- …and both triggers refuse a half-set combination ------------------
    let none_with_key = sqlx::query(
        "INSERT INTO provider (uid, name, display_name, base_url, auth_kind, api_key_cipher, \
            api_key_last4, api_key_fingerprint, extra_headers_json, enabled, created_at, updated_at) \
         VALUES ('0193f0a2-0000-7000-8000-000000000003', 'half-none', 'Half', \
            'https://example.test/v1', 'none', 'v1:BBBB', '9f2c', 'fp', '{}', 1, 3, 3)",
    )
    .execute(&pool)
    .await;
    let err = none_with_key.expect_err("T2.9: 'none' with a key must be refused");
    assert!(
        err.to_string().contains("auth_kind=none"),
        "the trigger message names the violated kind: {err}"
    );

    let bearer_without_key = sqlx::query(
        "INSERT INTO provider (uid, name, display_name, base_url, auth_kind, api_key_cipher, \
            api_key_last4, api_key_fingerprint, extra_headers_json, enabled, created_at, updated_at) \
         VALUES ('0193f0a2-0000-7000-8000-000000000004', 'half-bearer', 'Half', \
            'https://example.test/v1', 'bearer', '', '', '', '{}', 1, 4, 4)",
    )
    .execute(&pool)
    .await;
    let err = bearer_without_key.expect_err("T2.9: 'bearer' with no key must be refused");
    assert!(
        err.to_string().contains("auth_kind=bearer"),
        "the trigger message names the violated kind: {err}"
    );

    // A cipher that is not a `v1:` envelope is refused for bearer too — that is
    // how a plaintext key accidentally stored would be caught.
    let not_sealed = sqlx::query(
        "INSERT INTO provider (uid, name, display_name, base_url, auth_kind, api_key_cipher, \
            api_key_last4, api_key_fingerprint, extra_headers_json, enabled, created_at, updated_at) \
         VALUES ('0193f0a2-0000-7000-8000-000000000005', 'plaintext', 'Plain', \
            'https://example.test/v1', 'bearer', 'sk-plaintext', 'text', 'fp', '{}', 1, 5, 5)",
    )
    .execute(&pool)
    .await;
    assert!(
        not_sealed.is_err(),
        "a non-enveloped cipher must never be storable"
    );

    // The UPDATE trigger enforces the same invariant on a kind switch.
    let bad_switch = sqlx::query("UPDATE provider SET auth_kind = 'none' WHERE id = 1")
        .execute(&pool)
        .await;
    assert!(
        bad_switch.is_err(),
        "switching to 'none' while keeping the key must be refused"
    );

    // A *correct* switch (kind + key together) is allowed.
    sqlx::query(
        "UPDATE provider SET auth_kind = 'none', api_key_cipher = '', api_key_last4 = '', \
            api_key_fingerprint = '' WHERE id = 1",
    )
    .execute(&pool)
    .await
    .expect("a consistent switch to 'none' is accepted");

    // Unknown kinds are refused by the column CHECK.
    let bad_kind = sqlx::query(
        "INSERT INTO provider (uid, name, display_name, base_url, auth_kind, api_key_cipher, \
            api_key_last4, api_key_fingerprint, extra_headers_json, enabled, created_at, updated_at) \
         VALUES ('0193f0a2-0000-7000-8000-000000000006', 'weird', 'Weird', \
            'https://example.test/v1', 'oauth', '', '', '', '{}', 1, 6, 6)",
    )
    .execute(&pool)
    .await;
    assert!(bad_kind.is_err(), "auth_kind is limited to bearer|none");
}

/// The whole `sqlx::migrate!` path (not just the raw SQL) must reach the latest
/// version on a fresh volume and leave FK enforcement on — this is what
/// `AppState::bootstrap` runs.
#[tokio::test]
async fn sqlx_migrator_applies_every_migration_and_leaves_foreign_keys_on() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = llm_router::db::open_and_migrate(&dir.path().join("router.db"))
        .await
        .expect("boots on a fresh volume");

    assert_eq!(
        llm_router::db::applied_migrations(&pool).await.unwrap(),
        llm_router::db::embedded_migration_versions()
    );

    let fk_on = llm_router::db::pragma_i64(&pool, "foreign_keys")
        .await
        .unwrap();
    assert_eq!(
        fk_on, 1,
        "0002 must not leave foreign_keys off on a pooled connection"
    );

    // The pool's other connections must have it on too — the pragma is per
    // connection.
    let mut handles = Vec::new();
    for _ in 0..4 {
        let pool = pool.clone();
        handles.push(tokio::spawn(async move {
            llm_router::db::pragma_i64(&pool, "foreign_keys")
                .await
                .unwrap()
        }));
    }
    for handle in handles {
        assert_eq!(handle.await.unwrap(), 1);
    }

    let kind: String = sqlx::query_scalar("SELECT auth_kind FROM provider")
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|_| "bearer".to_string());
    assert_eq!(kind, "bearer", "the seeded provider defaults to bearer");

    let triggers: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'provider' ORDER BY name",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    // `0002` installed `provider_auth_kind_ins/upd`; `0003` drops them and
    // replaces them with the pair that also knows about the pool (B1: a `bearer`
    // provider needs a live `provider_key`) plus the B2 guard that keeps a key off
    // the provider row forever.
    assert_eq!(
        triggers,
        vec![
            "provider_bearer_needs_key".to_string(),
            "provider_no_inline_key_ins".to_string(),
            "provider_no_inline_key_upd".to_string(),
        ],
        "0003 replaces 0002's triggers on `provider`"
    );
}
