//! `migrations/0002_provider_optional_key.sql` against a **populated** database
//! (T2.9) — the migration that lets a provider have no upstream key.
//!
//! A migration that runs fine on an empty file proves nothing: the risky part is
//! rebuilding `provider` while `model_alias` and `usage_log` reference it. This
//! test seeds `0001` exactly as production would look after a few days of use,
//! then applies `0002` and asserts the data and the FK enforcement both survive.

use std::path::Path;

use sqlx::sqlite::SqlitePoolOptions;
use sqlx::{Connection, SqliteConnection, SqlitePool};

const INIT: &str = include_str!("../migrations/0001_init.sql");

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

/// Apply `0002` the way `db::migrate` does it: one connection, FK off **outside**
/// the transaction, the script inside a transaction, FK back on afterwards.
///
/// The pragma is per connection and a no-op inside a transaction, so this is not
/// a detail the test may skip — running the script over the pool would simply
/// fail with `FOREIGN KEY constraint failed`.
async fn apply_0002(pool: &SqlitePool) {
    let mut conn = pool.acquire().await.expect("acquires a connection");
    sqlx::query("PRAGMA foreign_keys = OFF")
        .execute(&mut *conn)
        .await
        .expect("turns FK off outside the transaction");
    {
        let mut tx = conn.begin().await.expect("begins a transaction");
        sqlx::raw_sql(include_str!("../migrations/0002_provider_optional_key.sql"))
            .execute(&mut *tx)
            .await
            .expect("0002 must apply on a populated database");
        tx.commit().await.expect("commits");
    }
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&mut *conn)
        .await
        .expect("turns FK back on");
}

/// Index/table names the migration has to leave behind.
async fn provider_indexes(pool: &SqlitePool) -> Vec<String> {
    sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'provider' ORDER BY name")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn migration_0002_keeps_the_data_and_the_foreign_keys() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("router.db");
    let pool = pool_at_0001(&path).await;
    seed(&pool).await;

    apply_0002(&pool).await;

    // --- the data is intact ------------------------------------------------
    let provider: (String, String, String) =
        sqlx::query_as("SELECT uid, name, api_key_cipher FROM provider WHERE id = 1")
            .fetch_one(&pool)
            .await
            .expect("the keyed provider survives");
    assert_eq!(provider.0, "0193f0a2-0000-7000-8000-000000000001");
    assert_eq!(provider.1, "deepseek");
    assert_eq!(provider.2, "v1:AAAA", "the ciphertext is byte-identical");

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

    // --- the FK graph is intact and enforced -------------------------------
    let violations: Vec<(String, i64, String, i64)> = sqlx::query_as("PRAGMA foreign_key_check")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!(violations.is_empty(), "foreign_key_check: {violations:?}");

    let fk_on: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(fk_on, 1, "FK must still be ON for later requests");

    // ... and it really rejects a dangling reference, not just reports "on".
    let dangling = sqlx::query(
        "INSERT INTO model_alias (alias, provider_id, upstream_model, price_in_micro_per_mtok, \
            price_out_micro_per_mtok, created_at, updated_at) \
         VALUES ('nope', 4242, 'x', 1, 1, 0, 0)",
    )
    .execute(&pool)
    .await;
    assert!(dangling.is_err(), "FK still rejects a dangling provider_id");

    // Propagating an update and a delete-guard still work through the rebuild.
    let cascaded =
        sqlx::query("UPDATE model_alias SET provider_id = 9999 WHERE alias = 'ds-flash'")
            .execute(&pool)
            .await;
    assert!(cascaded.is_err(), "no orphan rows can be created");

    // --- the new NULL shape is accepted, the half-set one is not ----------
    let keyless = sqlx::query(
        "INSERT INTO provider (uid, name, display_name, base_url, api_key_cipher, api_key_last4, \
            api_key_fingerprint, extra_headers_json, enabled, created_at, updated_at) \
         VALUES ('0193f0a2-0000-7000-8000-000000000002', 'ollama', 'Ollama', \
            'http://127.0.0.1:11434/v1', NULL, NULL, NULL, '{}', 1, 2, 2)",
    )
    .execute(&pool)
    .await;
    keyless.expect("a provider with no key at all is now legal");

    let cases: [(Option<&str>, Option<&str>, Option<&str>); 3] = [
        (Some("v1:BBBB"), Some("9f2c"), None),
        (Some("v1:BBBB"), None, Some("fp")),
        (None, Some("9f2c"), Some("fp")),
    ];
    for (cipher, last4, fingerprint) in cases {
        let half = sqlx::query(
            "INSERT INTO provider (uid, name, display_name, base_url, api_key_cipher, \
                api_key_last4, api_key_fingerprint, extra_headers_json, enabled, created_at, updated_at) \
             VALUES (?1, 'half', 'Half', 'https://example.test/v1', ?2, ?3, ?4, '{}', 1, 3, 3)",
        )
        .bind(format!("uid-{cipher:?}-{last4:?}-{fingerprint:?}"))
        .bind(cipher)
        .bind(last4)
        .bind(fingerprint)
        .execute(&pool)
        .await;
        assert!(
            half.is_err(),
            "CHECK must refuse a half-set key: {cipher:?}/{last4:?}/{fingerprint:?}"
        );
    }

    // --- indexes are recreated --------------------------------------------
    let indexes = provider_indexes(&pool).await;
    assert!(
        indexes.iter().any(|name| name == "ux_provider_name_live"),
        "partial unique index must be recreated: {indexes:?}"
    );
    assert!(
        indexes
            .iter()
            .any(|name| name == "ix_provider_live_enabled"),
        "lookup index must be recreated: {indexes:?}"
    );

    // The partial unique index still blocks two live rows with one name…
    let duplicate = sqlx::query(
        "INSERT INTO provider (uid, name, display_name, base_url, api_key_cipher, api_key_last4, \
            api_key_fingerprint, extra_headers_json, enabled, created_at, updated_at) \
         VALUES ('0193f0a2-0000-7000-8000-000000000003', 'deepseek', 'DeepSeek again', \
            'https://api.deepseek.com/v1', NULL, NULL, NULL, '{}', 1, 4, 4)",
    )
    .execute(&pool)
    .await;
    assert!(duplicate.is_err(), "two live providers cannot share a name");

    // …while an archived row may reuse it (that is why the index is partial).
    sqlx::query("UPDATE provider SET archived_at = 5 WHERE id = 1")
        .execute(&pool)
        .await
        .unwrap();
    let reused = sqlx::query(
        "INSERT INTO provider (uid, name, display_name, base_url, api_key_cipher, api_key_last4, \
            api_key_fingerprint, extra_headers_json, enabled, created_at, updated_at) \
         VALUES ('0193f0a2-0000-7000-8000-000000000004', 'deepseek', 'DeepSeek v2', \
            'https://api.deepseek.com/v1', NULL, NULL, NULL, '{}', 1, 5, 5)",
    )
    .execute(&pool)
    .await;
    assert!(
        reused.is_ok(),
        "a name freed by archive can be reused: {reused:?}"
    );
}

/// The whole `sqlx::migrate!` path (not just the raw SQL) must reach version 2
/// and leave FK enforcement on — this is what `AppState::bootstrap` runs.
#[tokio::test]
async fn sqlx_migrator_applies_0002_and_leaves_foreign_keys_on() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = llm_router::db::open_and_migrate(&dir.path().join("router.db"))
        .await
        .expect("boots on a fresh volume");

    assert_eq!(
        llm_router::db::applied_migrations(&pool).await.unwrap(),
        vec![1, 2]
    );

    let fk_on = llm_router::db::pragma_i64(&pool, "foreign_keys")
        .await
        .unwrap();
    assert_eq!(
        fk_on, 1,
        "0002 must not leave foreign_keys off on a pooled connection"
    );

    // The pool's other connections must have it on too — the pragma is per
    // connection, and a rebuild is exactly the moment this gets forgotten.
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

    let columns: Vec<(String, i64)> = sqlx::query_as(
        "SELECT name, \"notnull\" FROM pragma_table_info('provider') \
          WHERE name IN ('api_key_cipher','api_key_last4','api_key_fingerprint')",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(columns.len(), 3);
    for (name, notnull) in columns {
        assert_eq!(notnull, 0, "{name} must be nullable after 0002");
    }
}
