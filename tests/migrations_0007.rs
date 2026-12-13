//! `migrations/0007_usage_upstream_cost.sql` trên một database **đang phục vụ**
//! (HYP-464, tách từ HYP-461).
//!
//! Migration này chỉ `ALTER TABLE usage_log ADD COLUMN` bốn cột nullable để giữ
//! lại cost/allowance/billing_source mà chính upstream báo. File này giữ những
//! bất biến mà "chạy được trên DB rỗng" không chứng minh được:
//!   * nó chạy **trong một transaction với `foreign_keys = ON`** (đúng cách
//!     `sqlx::migrate!` bọc) trên `usage_log` đã có dữ liệu — tức không rebuild
//!     bảng (rebuild `usage_log` sẽ fail ở COMMIT vì FK con trỏ tới nó);
//!   * **không backfill**: mọi row cũ nhận NULL ở cả bốn cột. NULL = upstream
//!     không báo, khác hẳn `0` = "báo là 0" (request trong hạn mức Go);
//!   * `CHECK >= 0` thật sự chặn ở tầng DB, còn `billing_source` **không** bị
//!     giới hạn danh sách giá trị (một nguồn mới không được làm mất row);
//!   * đường lùi là "binary cũ bỏ qua cột thừa" / `DROP COLUMN`, **không** phải
//!     snapshot — nên nó không nằm trong `SNAPSHOT_MIGRATIONS` (như `0006`).

use std::path::Path;

use llm_router::db;
use sqlx::sqlite::SqlitePoolOptions;
use sqlx::{Connection, SqliteConnection, SqlitePool};

const M0007: &str = include_str!("../migrations/0007_usage_upstream_cost.sql");

const NOW: i64 = 1_700_000_000_000;

/// The four columns `0007` adds. Deliberately listed instead of a `LIKE
/// 'upstream_%'` filter: `usage_log` already has `upstream_model` and
/// `upstream_request_id` from `0001`, which are not part of this migration.
const ADDED: [&str; 4] = [
    "upstream_cost_micro_usd",
    "upstream_list_cost_micro_usd",
    "upstream_allowance_micro_usd",
    "upstream_billing_source",
];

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

/// A database at `0006` — the shape a live install has the moment before `0007`.
async fn pool_at_0006(path: &Path) -> SqlitePool {
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect(&format!("sqlite://{}?mode=rwc", path.display()))
        .await
        .expect("opens the pool");
    migrator_through(6)
        .run(&pool)
        .await
        .expect("applies 0001-0006 through the real migrator");
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&pool)
        .await
        .expect("FK on");
    pool
}

/// Apply `0007` inside **one** transaction, FK on — the wrapper `sqlx::migrate!`
/// uses. A migration that rebuilt `usage_log` would fail here.
async fn apply_0007(pool: &SqlitePool) {
    let mut conn = pool.acquire().await.expect("acquire");
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *conn)
        .await
        .unwrap();
    let outcome = sqlx::raw_sql(M0007).execute(&mut *conn).await;
    match outcome {
        Ok(_) => {
            sqlx::query("COMMIT").execute(&mut *conn).await.unwrap();
        }
        Err(error) => {
            let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
            panic!("0007 must apply inside one transaction: {error}");
        }
    }
}

async fn insert_usage(pool: &SqlitePool, request_id: &str, prompt: i64, cost: i64) {
    sqlx::query(
        "INSERT INTO usage_log (request_id, ts, key_label, alias, provider_name, upstream_model, \
            status_code, outcome, stream, prompt_tokens, completion_tokens, total_tokens, \
            cost_micro_usd, latency_ms, usage_source, created_at) \
         VALUES (?1, ?2, 'ci-key', 'ds-flash', 'deepseek', 'deepseek-chat', 200, 'ok', 0, \
            ?3, 4, ?3 + 4, ?4, 120, 'upstream', ?2)",
    )
    .bind(request_id)
    .bind(NOW)
    .bind(prompt)
    .bind(cost)
    .execute(pool)
    .await
    .expect("seeds a usage row");
}

async fn usage_columns(pool: &SqlitePool) -> Vec<String> {
    sqlx::query_scalar("SELECT name FROM pragma_table_info('usage_log') ORDER BY cid")
        .fetch_all(pool)
        .await
        .expect("reads usage_log columns")
}

/// Every cell of every `usage_log` row, quoted, joined — comparable before and
/// after the migration because the caller passes the *old* column list both
/// times.
async fn fingerprint(pool: &SqlitePool, columns: &[String]) -> Vec<String> {
    let expression = columns
        .iter()
        .map(|column| format!("quote(\"{column}\")"))
        .collect::<Vec<_>>()
        .join("||'|'||");
    sqlx::query_scalar(&format!("SELECT {expression} FROM usage_log ORDER BY id"))
        .fetch_all(pool)
        .await
        .expect("reads the pre-existing rows")
}

#[tokio::test]
async fn it_applies_in_one_transaction_and_backfills_nothing() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0006(&dir.path().join("router.db")).await;

    insert_usage(&pool, "req-before-1", 1_000, 250).await;
    insert_usage(&pool, "req-before-2", 0, 0).await;

    let old_columns = usage_columns(&pool).await;
    for column in ADDED {
        assert!(
            !old_columns.contains(&column.to_string()),
            "0007 must be the migration that introduces {column}"
        );
    }
    let before = fingerprint(&pool, &old_columns).await;
    assert_eq!(before.len(), 2, "the fixture really has rows to protect");

    apply_0007(&pool).await;

    // Existing rows survive byte for byte …
    assert_eq!(
        fingerprint(&pool, &old_columns).await,
        before,
        "0007 must not touch a single existing cell"
    );

    // … and every one of them got NULL, never a zero-filled guess (U1).
    let nulls: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM usage_log WHERE upstream_cost_micro_usd IS NULL \
           AND upstream_list_cost_micro_usd IS NULL AND upstream_allowance_micro_usd IS NULL \
           AND upstream_billing_source IS NULL",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(nulls, 2, "NULL means 'upstream did not report', not 0");

    // The old free-text/derived columns keep working through the FK-bearing
    // connection (nothing disabled enforcement to get here).
    let fk_on = db::pragma_i64(&pool, "foreign_keys").await.unwrap();
    assert_eq!(fk_on, 1, "FK must still be ON after the migration");
}

#[tokio::test]
async fn the_four_columns_are_nullable_and_typed_as_documented() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0006(&dir.path().join("router.db")).await;
    apply_0007(&pool).await;

    let added: Vec<(String, String, i64, Option<String>)> = sqlx::query_as(
        "SELECT name, type, \"notnull\", dflt_value FROM pragma_table_info('usage_log') \
         WHERE name IN ('upstream_cost_micro_usd', 'upstream_list_cost_micro_usd', \
                        'upstream_allowance_micro_usd', 'upstream_billing_source') \
         ORDER BY cid",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        added
            .iter()
            .map(|(name, ty, not_null, _)| (name.as_str(), ty.as_str(), *not_null))
            .collect::<Vec<_>>(),
        vec![
            ("upstream_cost_micro_usd", "INTEGER", 0),
            ("upstream_list_cost_micro_usd", "INTEGER", 0),
            ("upstream_allowance_micro_usd", "INTEGER", 0),
            ("upstream_billing_source", "TEXT", 0),
        ],
        "money is INTEGER micro-USD, the source is TEXT, all nullable"
    );
    for (name, _, _, default) in &added {
        assert!(
            default
                .as_deref() // `NULL` (explicit DEFAULT NULL) or absent — both fine
                .map(|value| value.eq_ignore_ascii_case("null"))
                .unwrap_or(true),
            "{name} must default to NULL so old rows are 'not reported'"
        );
    }

    // The migration is additive metadata: no snapshot needed, same argument as 0006.
    assert!(
        !db::SNAPSHOT_MIGRATIONS.contains(&7),
        "0007 rewrites nothing, so it must not force a pre-migration snapshot"
    );
}

#[tokio::test]
async fn zero_from_the_upstream_is_stored_and_stays_distinct_from_null() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0006(&dir.path().join("router.db")).await;
    apply_0007(&pool).await;

    // Request inside the Go allowance: the upstream reports cost 0 and a
    // non-zero allowance. That is a real report and must survive as 0.
    insert_usage(&pool, "req-go", 900, 40).await;
    sqlx::query(
        "UPDATE usage_log SET upstream_cost_micro_usd = 0, upstream_list_cost_micro_usd = 123, \
            upstream_allowance_micro_usd = 45, upstream_billing_source = 'go' \
         WHERE request_id = 'req-go'",
    )
    .execute(&pool)
    .await
    .unwrap();

    // A provider that reports no billing block stays NULL.
    insert_usage(&pool, "req-plain", 10, 3).await;

    let (go_cost, go_allowance, go_source): (Option<i64>, Option<i64>, Option<String>) =
        sqlx::query_as(
            "SELECT upstream_cost_micro_usd, upstream_allowance_micro_usd, upstream_billing_source \
             FROM usage_log WHERE request_id = 'req-go'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(go_cost, Some(0), "0 USD charged is a fact, not 'missing'");
    assert_eq!(go_allowance, Some(45));
    assert_eq!(go_source.as_deref(), Some("go"));

    let plain: Option<i64> = sqlx::query_scalar(
        "SELECT upstream_cost_micro_usd FROM usage_log WHERE request_id = 'req-plain'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(plain, None, "not reported stays NULL");
}

#[tokio::test]
async fn the_money_check_rejects_negatives_but_the_source_accepts_new_values() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0006(&dir.path().join("router.db")).await;
    apply_0007(&pool).await;
    insert_usage(&pool, "req-check", 5, 1).await;

    let negative = sqlx::query(
        "UPDATE usage_log SET upstream_cost_micro_usd = -1 WHERE request_id = 'req-check'",
    )
    .execute(&pool)
    .await;
    assert!(negative.is_err(), "a negative charge must be rejected (U2)");

    // U3: a billing source we have never seen is stored verbatim — a strict
    // allow-list here would turn a new upstream value into a lost usage row.
    let unknown = sqlx::query(
        "UPDATE usage_log SET upstream_billing_source = 'go-teams' WHERE request_id = 'req-check'",
    )
    .execute(&pool)
    .await;
    assert!(
        unknown.is_ok(),
        "an unknown billing_source must not fail the row"
    );
    let stored: Option<String> = sqlx::query_scalar(
        "SELECT upstream_billing_source FROM usage_log WHERE request_id = 'req-check'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored.as_deref(), Some("go-teams"));
}

#[tokio::test]
async fn dropping_the_new_columns_is_the_documented_way_back() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0006(&dir.path().join("router.db")).await;
    insert_usage(&pool, "req-rollback", 42, 7).await;
    let old_columns = usage_columns(&pool).await;
    let before = fingerprint(&pool, &old_columns).await;

    apply_0007(&pool).await;
    sqlx::query(
        "UPDATE usage_log SET upstream_cost_micro_usd = 0, upstream_billing_source = 'free'",
    )
    .execute(&pool)
    .await
    .unwrap();

    for column in ADDED {
        sqlx::query(&format!("ALTER TABLE usage_log DROP COLUMN {column}"))
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("dropping {column} must be possible: {error}"));
    }

    assert_eq!(
        usage_columns(&pool).await,
        old_columns,
        "the table is back to the 0006 shape"
    );
    // The old shape is what the previous binary reads, and it lost nothing.
    let restored: Vec<String> = sqlx::query_scalar(
        "SELECT quote(request_id)||'|'||quote(cost_micro_usd) FROM usage_log ORDER BY id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(restored.len(), before.len(), "no row disappeared");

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
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM usage_log")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(count, 1);
    conn.close().await.unwrap();
}
