//! `migrations/0008_usage_daily_upstream_cost.sql` trên một database **đang phục vụ**
//! (HYP-470).
//!
//! Migration này **tạo lại** view `v_usage_daily` (định nghĩa gốc ở `0001`) để
//! rollup của dashboard mang thêm ba số tiền upstream báo và số row theo
//! `upstream_billing_source`. File này giữ những bất biến mà "chạy được trên DB
//! rỗng" không chứng minh được:
//!   * `DROP VIEW` + `CREATE VIEW` chạy **trong một transaction với
//!     `foreign_keys = ON`** trên `usage_log` đã có dữ liệu — không dòng nào bị
//!     đọc-ghi lại, không FK nào bị đụng;
//!   * **V1**: mọi cột cũ của view giữ nguyên tên và nghĩa (`cost_micro_usd` vẫn
//!     là giá alias × token);
//!   * **V2**: `SUM` không bọc `COALESCE` — nhóm mà upstream không báo giữ NULL,
//!     khác hẳn `0` là "báo là 0" (request trong hạn mức OpenCode Go);
//!   * **V3/V4**: đếm row theo từng `upstream_billing_source`, nguồn lạ rơi vào
//!     `requests_billing_other` thay vì biến mất;
//!   * đường lùi là chạy lại binary cũ / dựng lại định nghĩa `0001`, **không**
//!     phải snapshot — nên `0008` không nằm trong `SNAPSHOT_MIGRATIONS`.

use std::path::Path;

use llm_router::db;
use sqlx::sqlite::SqlitePoolOptions;
use sqlx::{Connection, SqliteConnection, SqlitePool};

const M0008: &str = include_str!("../migrations/0008_usage_daily_upstream_cost.sql");

/// Định nghĩa view **trước** `0008` (nguyên văn `migrations/0001_init.sql`), dùng
/// cho test đường lùi: tạo lại nó phải cho ra đúng view cũ.
const VIEW_0001: &str = "
CREATE VIEW v_usage_daily AS
SELECT date(ts / 1000, 'unixepoch')       AS day,
       client_key_id,
       alias,
       COUNT(*)                           AS requests,
       COALESCE(SUM(prompt_tokens), 0)    AS prompt_tokens,
       COALESCE(SUM(completion_tokens),0) AS completion_tokens,
       COALESCE(SUM(cached_tokens), 0)    AS cached_tokens,
       SUM(cost_micro_usd)                AS cost_micro_usd,
       SUM(CASE WHEN usage_source = 'missing' THEN 1 ELSE 0 END) AS requests_missing_usage,
       SUM(CASE WHEN outcome <> 'ok' THEN 1 ELSE 0 END)          AS requests_failed,
       CAST(AVG(latency_ms) AS INTEGER)   AS avg_latency_ms,
       CAST(AVG(ttft_ms) AS INTEGER)      AS avg_ttft_ms
FROM usage_log
GROUP BY day, client_key_id, alias;";

/// Cột upstream mà `0008` thêm vào view, theo đúng thứ tự trong `CREATE VIEW`.
const ADDED: [&str; 10] = [
    "upstream_cost_micro_usd",
    "upstream_list_cost_micro_usd",
    "upstream_allowance_micro_usd",
    "requests_upstream_reported",
    "requests_billing_free",
    "requests_billing_balance",
    "requests_billing_go",
    "requests_billing_go_plus",
    "requests_billing_byok",
    "requests_billing_other",
];

const NOW: i64 = 1_700_000_000_000;

/// Migrator thật, cắt sau version `through`.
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

/// Database ở `0007` — hình dạng một máy đang chạy ngay trước `0008`.
async fn pool_at_0007(path: &Path) -> SqlitePool {
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect(&format!("sqlite://{}?mode=rwc", path.display()))
        .await
        .expect("opens the pool");
    migrator_through(7)
        .run(&pool)
        .await
        .expect("applies 0001-0007 through the real migrator");
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&pool)
        .await
        .expect("FK on");
    pool
}

/// Áp `0008` trong **một** transaction, FK on — đúng cách `sqlx::migrate!` bọc.
async fn apply_0008(pool: &SqlitePool) {
    let mut conn = pool.acquire().await.expect("acquire");
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *conn)
        .await
        .unwrap();
    let outcome = sqlx::raw_sql(M0008).execute(&mut *conn).await;
    match outcome {
        Ok(_) => {
            sqlx::query("COMMIT").execute(&mut *conn).await.unwrap();
        }
        Err(error) => {
            let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
            panic!("0008 must apply inside one transaction: {error}");
        }
    }
}

/// Một row `usage_log`, kèm bốn cột upstream của `0007`.
struct Seed<'a> {
    request_id: &'a str,
    alias: &'a str,
    cost: i64,
    upstream_cost: Option<i64>,
    list_cost: Option<i64>,
    allowance: Option<i64>,
    billing_source: Option<&'a str>,
}

impl<'a> Seed<'a> {
    /// Row "upstream không báo gì" (provider không trả billing block).
    fn plain(request_id: &'a str, alias: &'a str, cost: i64) -> Self {
        Self {
            request_id,
            alias,
            cost,
            upstream_cost: None,
            list_cost: None,
            allowance: None,
            billing_source: None,
        }
    }

    /// Row có billing block của upstream.
    fn reported(
        request_id: &'a str,
        alias: &'a str,
        cost: i64,
        upstream_cost: i64,
        list_cost: i64,
        source: &'a str,
    ) -> Self {
        Self {
            upstream_cost: Some(upstream_cost),
            list_cost: Some(list_cost),
            allowance: Some(upstream_cost),
            billing_source: Some(source),
            ..Self::plain(request_id, alias, cost)
        }
    }
}

async fn insert(pool: &SqlitePool, seed: Seed<'_>) {
    sqlx::query(
        "INSERT INTO usage_log (request_id, ts, key_label, alias, provider_name, upstream_model, \
            status_code, outcome, stream, prompt_tokens, completion_tokens, total_tokens, \
            cost_micro_usd, latency_ms, usage_source, created_at, upstream_cost_micro_usd, \
            upstream_list_cost_micro_usd, upstream_allowance_micro_usd, upstream_billing_source) \
         VALUES (?1, ?2, 'ci-key', ?3, 'opencode', 'opencode/gpt-5', 200, 'ok', 0, 100, 4, 104, \
            ?4, 120, 'upstream', ?2, ?5, ?6, ?7, ?8)",
    )
    .bind(seed.request_id)
    .bind(NOW)
    .bind(seed.alias)
    .bind(seed.cost)
    .bind(seed.upstream_cost)
    .bind(seed.list_cost)
    .bind(seed.allowance)
    .bind(seed.billing_source)
    .execute(pool)
    .await
    .expect("seeds a usage row");
}

/// Cột của view, theo thứ tự `CREATE VIEW` khai báo.
async fn view_columns(pool: &SqlitePool) -> Vec<String> {
    sqlx::query_scalar("SELECT name FROM pragma_table_info('v_usage_daily') ORDER BY cid")
        .fetch_all(pool)
        .await
        .expect("reads the view's columns")
}

/// Toàn bộ `usage_log` (mọi cột của `0007`) đã quote — so sánh trước/sau để
/// chứng minh migration không sửa một ô nào.
async fn usage_fingerprint(pool: &SqlitePool) -> Vec<String> {
    let columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('usage_log') ORDER BY cid")
            .fetch_all(pool)
            .await
            .expect("reads usage_log columns");
    let expression = columns
        .iter()
        .map(|column| format!("quote(\"{column}\")"))
        .collect::<Vec<_>>()
        .join("||'|'||");
    sqlx::query_scalar(&format!("SELECT {expression} FROM usage_log ORDER BY id"))
        .fetch_all(pool)
        .await
        .expect("reads the rows")
}

#[tokio::test]
async fn it_applies_in_one_transaction_without_touching_a_usage_row() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0007(&dir.path().join("router.db")).await;

    insert(
        &pool,
        Seed::reported("req-go-1", "opencode-go", 40, 0, 123, "go"),
    )
    .await;
    insert(&pool, Seed::plain("req-plain", "opencode-go", 7)).await;

    let before_view = view_columns(&pool).await;
    for column in ADDED {
        assert!(
            !before_view.contains(&column.to_string()),
            "0008 must be the migration that introduces {column}"
        );
    }
    let before_rows = usage_fingerprint(&pool).await;
    assert_eq!(before_rows.len(), 2, "the fixture really has rows");

    apply_0008(&pool).await;

    // Không dòng nào bị sửa, không cột nào của bảng bị đổi.
    assert_eq!(
        usage_fingerprint(&pool).await,
        before_rows,
        "0008 recreates a view; it must not rewrite a single usage row"
    );

    // Cột cũ giữ nguyên thứ tự/tên — V1.
    let after_view = view_columns(&pool).await;
    assert_eq!(
        &after_view[..before_view.len()],
        before_view.as_slice(),
        "the 0001 columns keep their names and order"
    );
    assert_eq!(
        &after_view[before_view.len()..],
        ADDED.as_slice(),
        "the upstream columns are appended in documented order"
    );

    // View mới đọc được ngay, và FK vẫn bật trên connection vừa migrate.
    let requests: i64 =
        sqlx::query_scalar("SELECT CAST(SUM(requests) AS INTEGER) FROM v_usage_daily")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(requests, 2);
    assert_eq!(
        db::pragma_i64(&pool, "foreign_keys").await.unwrap(),
        1,
        "FK must still be ON after the migration"
    );
}

#[tokio::test]
async fn a_group_where_the_upstream_reported_nothing_stays_null_not_zero() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0007(&dir.path().join("router.db")).await;

    // Hai alias: một bên không có billing block nào, một bên báo cost = 0 thật
    // (request còn trong hạn mức OpenCode Go) — V2.
    insert(&pool, Seed::plain("req-silent", "silent-alias", 11)).await;
    insert(
        &pool,
        Seed::reported("req-in-allowance", "go-alias", 12, 0, 500, "go"),
    )
    .await;

    apply_0008(&pool).await;

    let (cost, list, allowance, reported): (Option<i64>, Option<i64>, Option<i64>, i64) =
        sqlx::query_as(
            "SELECT upstream_cost_micro_usd, upstream_list_cost_micro_usd, \
                upstream_allowance_micro_usd, requests_upstream_reported \
           FROM v_usage_daily WHERE alias = 'silent-alias'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        cost, None,
        "no report stays NULL — the UI prints an em dash"
    );
    assert_eq!(list, None);
    assert_eq!(allowance, None);
    assert_eq!(reported, 0);

    let (cost, list, reported): (Option<i64>, Option<i64>, i64) = sqlx::query_as(
        "SELECT upstream_cost_micro_usd, upstream_list_cost_micro_usd, \
            requests_upstream_reported FROM v_usage_daily WHERE alias = 'go-alias'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(cost, Some(0), "0 USD charged is a fact, not 'missing'");
    assert_eq!(list, Some(500), "the list price survives next to the 0");
    assert_eq!(reported, 1);

    // Cột nội bộ không bị đổi nghĩa: vẫn là giá alias × token.
    let internal: i64 =
        sqlx::query_scalar("SELECT cost_micro_usd FROM v_usage_daily WHERE alias = 'go-alias'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(internal, 12);
}

#[tokio::test]
async fn rows_are_counted_per_billing_source_and_unknown_sources_still_count() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0007(&dir.path().join("router.db")).await;

    insert(&pool, Seed::reported("r-go-1", "go-alias", 1, 0, 10, "go")).await;
    insert(&pool, Seed::reported("r-go-2", "go-alias", 2, 0, 20, "go")).await;
    insert(
        &pool,
        Seed::reported("r-go-plus", "go-alias", 3, 900, 950, "go-plus"),
    )
    .await;
    insert(&pool, Seed::reported("r-free", "go-alias", 4, 5, 6, "free")).await;
    insert(
        &pool,
        Seed::reported("r-balance", "go-alias", 5, 70, 80, "balance"),
    )
    .await;
    insert(&pool, Seed::reported("r-byok", "go-alias", 6, 7, 8, "byok")).await;
    // Nguồn mới upstream chưa từng báo: vẫn phải được đếm, không làm hỏng view.
    insert(
        &pool,
        Seed::reported("r-new-source", "go-alias", 7, 9, 9, "go-teams"),
    )
    .await;
    insert(&pool, Seed::plain("r-silent", "go-alias", 8)).await;

    apply_0008(&pool).await;

    let counts: Vec<i64> = sqlx::query_as::<_, (i64, i64, i64, i64, i64, i64, i64)>(
        "SELECT requests_billing_free, requests_billing_balance, requests_billing_go, \
                requests_billing_go_plus, requests_billing_byok, requests_billing_other, \
                requests_upstream_reported \
           FROM v_usage_daily WHERE alias = 'go-alias'",
    )
    .fetch_one(&pool)
    .await
    .map(|row| vec![row.0, row.1, row.2, row.3, row.4, row.5, row.6])
    .unwrap();
    assert_eq!(
        counts,
        vec![1, 1, 2, 1, 1, 1, 7],
        "free/balance/go/go-plus/byok/other + reported = 7 rows that said something"
    );

    // Tổng các nguồn đã biết + other = số row upstream reported, và cộng tiền
    // vẫn đúng theo từng cột (không cộng lẫn ba loại tiền).
    let (cost, list, allowance): (Option<i64>, Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT upstream_cost_micro_usd, upstream_list_cost_micro_usd, \
            upstream_allowance_micro_usd FROM v_usage_daily WHERE alias = 'go-alias'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    // Số cộng tay đã rút gọn (clippy `identity_op` không cho `0 + …` trong test).
    assert_eq!(cost, Some(900 + 5 + 70 + 7 + 9));
    assert_eq!(list, Some(10 + 20 + 950 + 6 + 80 + 8 + 9));
    assert_eq!(allowance, Some(900 + 5 + 70 + 7 + 9));
}

#[tokio::test]
async fn the_way_back_is_recreating_the_0001_view_not_a_snapshot() {
    let dir = tempfile::TempDir::new().unwrap();
    let db_path = dir.path().join("router.db");
    let pool = pool_at_0007(&db_path).await;
    insert(&pool, Seed::reported("req-rb", "go-alias", 3, 0, 9, "go")).await;
    let before_rows = usage_fingerprint(&pool).await;

    apply_0008(&pool).await;
    let new_view = view_columns(&pool).await;

    // Rollback = drop view mới + dựng lại định nghĩa 0001 (không đụng usage_log).
    sqlx::query("DROP VIEW v_usage_daily")
        .execute(&pool)
        .await
        .expect("the view drops cleanly");
    sqlx::raw_sql(VIEW_0001)
        .execute(&pool)
        .await
        .expect("the 0001 definition recreates the old view");
    assert_ne!(view_columns(&pool).await, new_view);
    assert!(!view_columns(&pool)
        .await
        .contains(&"upstream_cost_micro_usd".to_string()));
    let requests: i64 =
        sqlx::query_scalar("SELECT CAST(SUM(requests) AS INTEGER) FROM v_usage_daily")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(requests, 1, "the old view still reads the same rows");
    assert_eq!(
        usage_fingerprint(&pool).await,
        before_rows,
        "rollback loses no usage row"
    );

    // `0008` chỉ tạo lại view: không ghi đè dòng nào nên không cần snapshot.
    assert!(
        !db::SNAPSHOT_MIGRATIONS.contains(&8),
        "0008 rewrites nothing, so it must not force a pre-migration snapshot"
    );
    let kind: String = sqlx::query_scalar(
        "SELECT type FROM sqlite_master WHERE name = 'v_usage_daily' AND type = 'view'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kind, "view", "v_usage_daily stays a view, never a table");

    // Connection vẫn dùng được sau khi drop/create view.
    let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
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

#[tokio::test]
async fn a_fresh_boot_reaches_the_new_view_through_the_real_migrator() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = db::open_and_migrate(&dir.path().join("router.db"))
        .await
        .expect("boots on a fresh volume");

    let columns = view_columns(&pool).await;
    for column in ADDED {
        assert!(
            columns.contains(&column.to_string()),
            "a fresh install must already have {column}: {columns:?}"
        );
    }
    assert!(
        db::applied_migrations(&pool).await.unwrap().contains(&8),
        "0008 is part of the embedded set"
    );
}
