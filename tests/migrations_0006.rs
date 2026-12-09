//! `migrations/0006_provider_active_models.sql` trên một database **đang phục vụ**
//! (HYP-430).
//!
//! Migration này chỉ thêm bảng `provider_model` + 2 index: không đụng bảng nào
//! đang có, không ghi đè dòng nào. Điều file này giữ không phải "migration đã
//! chạy" mà là:
//!   * nó chạy được **trong một transaction với `foreign_keys = ON`** (đúng cách
//!     `sqlx::migrate!` bọc) trên DB đã có dữ liệu — tức không rebuild bảng cha;
//!   * dữ liệu cũ (provider, alias, key, usage) **không đổi một byte**;
//!   * các bất biến ở tầng DB (M1 unique live, M2 CHECK độ dài, M3 0/1, FK) thật
//!     sự chặn, không chỉ ở tầng HTTP;
//!   * đường lùi của nó là "binary cũ bỏ qua bảng thừa" / `DROP TABLE
//!     provider_model`, **không** phải snapshot — nên nó không nằm trong
//!     `SNAPSHOT_MIGRATIONS`.

use std::path::Path;

use llm_router::db;
use sqlx::sqlite::SqlitePoolOptions;
use sqlx::{Connection, SqliteConnection, SqlitePool};

const M0006: &str = include_str!("../migrations/0006_provider_active_models.sql");

const NOW: i64 = 1_700_000_000_000;

/// The real embedded migrator, cut off after `through`.
fn migrator_through(through: i64) -> sqlx::migrate::Migrator {
    let mut migrator = db::migrator();
    let kept: Vec<sqlx::migrate::Migration> = migrator
        .iter()
        .filter(|migration| migration.version <= through)
        .cloned()
        .collect();
    migrator.migrations = kept.into();
    migrator
}

/// A database at `0005` — the shape a live install has the moment before `0006`.
async fn pool_at_0005(path: &Path) -> SqlitePool {
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect(&format!("sqlite://{}?mode=rwc", path.display()))
        .await
        .expect("opens the pool");
    migrator_through(5)
        .run(&pool)
        .await
        .expect("applies 0001-0005 through the real migrator");
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&pool)
        .await
        .expect("FK on");
    pool
}

/// Apply `0006` inside **one** transaction, FK on — the wrapper `sqlx::migrate!`
/// uses. A migration that needed a table rebuild would fail here.
async fn apply_0006(pool: &SqlitePool) {
    let mut conn = pool.acquire().await.expect("acquire");
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *conn)
        .await
        .unwrap();
    let outcome = sqlx::raw_sql(M0006).execute(&mut *conn).await;
    match outcome {
        Ok(_) => {
            sqlx::query("COMMIT").execute(&mut *conn).await.unwrap();
        }
        Err(error) => {
            let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
            panic!("0006 must apply inside one transaction: {error}");
        }
    }
}

async fn insert_provider(pool: &SqlitePool, name: &str, base_url: &str, now: i64) -> i64 {
    let done = sqlx::query(
        "INSERT INTO provider (uid, name, display_name, base_url, auth_kind, api_key_cipher, \
            api_key_last4, api_key_fingerprint, extra_headers_json, enabled, created_at, updated_at) \
         VALUES (?1, ?2, ?2, ?3, 'none', '', '', '', '{}', 1, ?4, ?4)",
    )
    .bind(uuid::Uuid::now_v7().to_string())
    .bind(name)
    .bind(base_url)
    .bind(now)
    .execute(pool)
    .await
    .expect("seeds a provider");
    done.last_insert_rowid()
}

async fn insert_alias(pool: &SqlitePool, alias: &str, provider_id: i64) -> i64 {
    let done = sqlx::query(
        "INSERT INTO model_alias (alias, provider_id, upstream_model, price_in_micro_per_mtok, \
            price_out_micro_per_mtok, enabled, created_at, updated_at) \
         VALUES (?1, ?2, 'deepseek-chat', 200000, 800000, 1, ?3, ?3)",
    )
    .bind(alias)
    .bind(provider_id)
    .bind(NOW)
    .execute(pool)
    .await
    .expect("seeds an alias");
    done.last_insert_rowid()
}

async fn insert_model(
    pool: &SqlitePool,
    provider_id: i64,
    upstream_model: &str,
    display_name: &str,
    archived_at: Option<i64>,
) -> Result<i64, sqlx::Error> {
    let done = sqlx::query(
        "INSERT INTO provider_model \
            (provider_id, upstream_model, display_name, enabled, archived_at, created_at, updated_at) \
         VALUES (?1, ?2, ?3, 1, ?4, ?5, ?5)",
    )
    .bind(provider_id)
    .bind(upstream_model)
    .bind(display_name)
    .bind(archived_at)
    .bind(NOW)
    .execute(pool)
    .await?;
    Ok(done.last_insert_rowid())
}

/// Everything `0006` must leave untouched, as one comparable snapshot.
async fn fingerprint(pool: &SqlitePool) -> Vec<(String, String, String)> {
    sqlx::query_as::<_, (String, String, String)>(
        "SELECT 'provider' AS t, name AS k, printf('%d|%s|%s', id, base_url, auth_kind) AS v \
           FROM provider \
         UNION ALL \
         SELECT 'model_alias', alias, printf('%d|%s|%s', provider_id, upstream_model, plane) \
           FROM model_alias \
         UNION ALL \
         SELECT 'provider_key', label, printf('%d|%s', provider_id, api_key_last4) \
           FROM provider_key \
         ORDER BY t, k",
    )
    .fetch_all(pool)
    .await
    .expect("reads the pre-existing rows")
}

#[tokio::test]
async fn it_applies_in_one_transaction_and_leaves_existing_data_untouched() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0005(&dir.path().join("router.db")).await;

    let deepseek = insert_provider(&pool, "deepseek", "https://api.deepseek.com/v1", NOW).await;
    let internal = insert_provider(&pool, "internal", "http://vllm.internal:8000/v1", NOW).await;
    insert_alias(&pool, "ds-flash", deepseek).await;
    insert_alias(&pool, "ds-pro", internal).await;

    let before = fingerprint(&pool).await;
    assert!(!before.is_empty(), "the fixture really has rows to protect");

    apply_0006(&pool).await;

    assert_eq!(
        fingerprint(&pool).await,
        before,
        "0006 must not touch a single existing row"
    );

    // The new table has exactly the columns the API reads.
    let mut columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('provider_model') ORDER BY cid")
            .fetch_all(&pool)
            .await
            .unwrap();
    columns.sort();
    assert_eq!(
        columns,
        vec![
            "archived_at".to_string(),
            "created_at".to_string(),
            "display_name".to_string(),
            "enabled".to_string(),
            "id".to_string(),
            "provider_id".to_string(),
            "updated_at".to_string(),
            "upstream_model".to_string(),
        ]
    );

    // …and the two indexes it promises.
    let mut indexes: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'provider_model' \
         AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    indexes.sort();
    assert_eq!(
        indexes,
        vec![
            "ix_provider_model_provider".to_string(),
            "ux_provider_model_live".to_string(),
        ]
    );

    // Every table the binary expects now exists, `provider_model` included.
    let tables = db::tables(&pool).await.unwrap();
    for expected in db::EXPECTED_TABLES {
        assert!(tables.iter().any(|t| t == expected), "missing {expected}");
    }
}

#[tokio::test]
async fn the_unique_index_only_covers_live_rows() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0005(&dir.path().join("router.db")).await;
    let provider = insert_provider(&pool, "deepseek", "https://api.deepseek.com/v1", NOW).await;
    apply_0006(&pool).await;

    insert_model(&pool, provider, "deepseek-chat", "Chat", None)
        .await
        .expect("first live model");

    // M1: a second **live** row with the same upstream model is refused.
    let duplicate = insert_model(&pool, provider, "deepseek-chat", "Chat khác", None).await;
    assert!(duplicate.is_err(), "two live rows with one upstream model");

    // The same name on **another** provider is a different model.
    let other = insert_provider(&pool, "internal", "http://vllm.internal:8000/v1", NOW).await;
    insert_model(&pool, other, "deepseek-chat", "Chat", None)
        .await
        .expect("another provider may activate the same upstream model");

    // An archived row does not hold the name, so re-adding is legal.
    insert_model(&pool, provider, "deepseek-reasoner", "Reasoner", Some(NOW))
        .await
        .expect("an archived row");
    insert_model(&pool, provider, "deepseek-reasoner", "Reasoner mới", None)
        .await
        .expect("re-adding an archived name is legal");
}

#[tokio::test]
async fn the_checks_refuse_empty_oversized_and_non_boolean_values() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0005(&dir.path().join("router.db")).await;
    let provider = insert_provider(&pool, "deepseek", "https://api.deepseek.com/v1", NOW).await;
    apply_0006(&pool).await;

    // M2 — empty (or whitespace-only) fields are refused by the DB too, so a bug
    // in the HTTP validation cannot write a blank row.
    assert!(
        insert_model(&pool, provider, "deepseek-chat", "   ", None)
            .await
            .is_err(),
        "blank display_name"
    );
    assert!(
        insert_model(&pool, provider, "  ", "Chat", None)
            .await
            .is_err(),
        "blank upstream_model"
    );

    // M2 — the ceilings are counted in characters, not bytes.
    let long_name = "à".repeat(100);
    insert_model(&pool, provider, "ok-100", &long_name, None)
        .await
        .expect("100 characters is the ceiling, not over it");
    let too_long_name = "à".repeat(101);
    assert!(
        insert_model(&pool, provider, "too-long-name", &too_long_name, None)
            .await
            .is_err(),
        "101 characters of display_name"
    );
    let long_upstream = "m".repeat(200);
    insert_model(&pool, provider, &long_upstream, "Chat", None)
        .await
        .expect("200 characters of upstream_model is allowed");
    let too_long_upstream = "m".repeat(201);
    assert!(
        insert_model(&pool, provider, &too_long_upstream, "Chat", None)
            .await
            .is_err(),
        "201 characters of upstream_model"
    );

    // M3 — `enabled` is 0/1 only.
    let tri_state = sqlx::query(
        "INSERT INTO provider_model \
            (provider_id, upstream_model, display_name, enabled, created_at, updated_at) \
         VALUES (?1, 'x', 'X', 2, ?2, ?2)",
    )
    .bind(provider)
    .bind(NOW)
    .execute(&pool)
    .await;
    assert!(tri_state.is_err(), "enabled is 0/1 only");
}

#[tokio::test]
async fn a_dangling_provider_id_is_refused_by_the_foreign_key() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0005(&dir.path().join("router.db")).await;
    apply_0006(&pool).await;

    let dangling = insert_model(&pool, 999_999, "deepseek-chat", "Chat", None).await;
    let err = dangling.expect_err("FK to provider must reject a dangling id");
    assert!(
        err.to_string().to_lowercase().contains("foreign key"),
        "{err}"
    );
}

#[tokio::test]
async fn boot_applies_0006_once_and_it_needs_no_snapshot() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("router.db");

    {
        let pool = pool_at_0005(&path).await;
        insert_provider(&pool, "deepseek", "https://api.deepseek.com/v1", NOW).await;
        db::close(pool, std::time::Duration::from_secs(5)).await;
    }

    // The upgrade path a live install takes: boot on a `0005` volume.
    let pool = db::open_and_migrate(&path).await.expect("first boot");
    assert_eq!(
        db::applied_migrations(&pool).await.unwrap(),
        db::embedded_migration_versions(),
        "every embedded migration is applied, including 0006"
    );
    db::close(pool, std::time::Duration::from_secs(5)).await;

    // `0006` is additive, so it must NOT ask for a pre-migration snapshot.
    assert!(
        !db::SNAPSHOT_MIGRATIONS.contains(&6),
        "0006 rewrites nothing: a snapshot would protect nothing the old binary reads"
    );
    assert!(
        db::snapshots(&dir.path().join("backup"), 6).is_empty(),
        "no pre-migrate-0006 snapshot is written"
    );

    // Second boot is a no-op.
    let pool = db::open_and_migrate(&path).await.expect("second boot");
    assert_eq!(
        db::applied_migrations(&pool).await.unwrap(),
        db::embedded_migration_versions()
    );
    db::close(pool, std::time::Duration::from_secs(5)).await;
}

#[tokio::test]
async fn dropping_the_new_table_is_the_documented_way_back() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0005(&dir.path().join("router.db")).await;
    let provider = insert_provider(&pool, "deepseek", "https://api.deepseek.com/v1", NOW).await;
    insert_alias(&pool, "ds-flash", provider).await;
    let before = fingerprint(&pool).await;

    apply_0006(&pool).await;
    insert_model(&pool, provider, "deepseek-chat", "Chat", None)
        .await
        .unwrap();

    // Rollback of an additive migration = drop what it added. The previous
    // binary ignores the table anyway, so this is only needed to keep the file
    // tidy; either way no pre-existing row is lost.
    sqlx::query("DROP TABLE provider_model")
        .execute(&pool)
        .await
        .expect("the additive table can be dropped");
    assert_eq!(fingerprint(&pool).await, before, "rollback loses nothing");

    // The connection is still usable afterwards (FK enforcement was not disturbed).
    let mut conn = SqliteConnection::connect(&format!(
        "sqlite://{}",
        dir.path().join("router.db").display()
    ))
    .await
    .unwrap();
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&mut conn)
        .await
        .unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM provider")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(count, 1);
    conn.close().await.unwrap();
}
