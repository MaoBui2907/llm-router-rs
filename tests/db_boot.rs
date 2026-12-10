//! AC-3 (library level): booting twice on the same database file exits cleanly
//! both times and the schema is complete (`docs/tasks.md` T1 AC-3).
//!
//! The process-level version of this AC runs the real binary twice in
//! `tests/serve.rs`; this file proves the invariant the boot path relies on and
//! checks the schema contents the way `sqlite3 $DB ".tables"` would.

use std::path::Path;
use std::time::Duration;

use llm_router::config::Config;
use llm_router::db;
use llm_router::state::AppState;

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
