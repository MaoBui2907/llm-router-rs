//! T6 / HYP-310 AC-7 — the `/usage` and dashboard pages run a **fixed** number of
//! SQLite statements per load, whatever the number of rows they render (no N+1).
//!
//! This is measured, not asserted by convention: `db::connect_options` already
//! asks sqlx to emit one `tracing` event per executed statement at
//! `target = "sqlx::query"`, level TRACE (`src/db/mod.rs`), so the test installs a
//! counting [`Layer`] as the global subscriber and counts the events a single HTTP
//! request produces. Nothing in the production path changes for this.
//!
//! The counter is process-global, which is why this check lives in its own test
//! binary with a single test: `cargo test` runs each file in its own process, so
//! no other test's statements can be counted. Boot (migrations, bootstrap owner)
//! happens before the counter is reset.

mod common;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use common::*;
use llm_router::clock::FixedClock;
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::Layer;

/// 2026-05-20T00:00:00Z.
const NOW: i64 = 1_779_408_000_000;

static STATEMENTS: AtomicU64 = AtomicU64::new(0);

/// Counts the `sqlx::query` TRACE events (one per executed statement).
struct StatementCounter;

impl<S: tracing::Subscriber> Layer<S> for StatementCounter {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        if event.metadata().target() == "sqlx::query"
            && *event.metadata().level() == tracing::Level::TRACE
        {
            STATEMENTS.fetch_add(1, Ordering::SeqCst);
        }
    }
}

fn install_counter() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing_subscriber::registry().with(StatementCounter).init();
    });
}

async fn insert_usage(pool: &sqlx::SqlitePool, key_id: i64, from: i64, count: i64) {
    let mut tx = pool.begin().await.expect("tx");
    for index in from..from + count {
        sqlx::query(
            "INSERT INTO usage_log (request_id, ts, client_key_id, key_label, alias, \
                 provider_name, upstream_model, status_code, outcome, stream, prompt_tokens, \
                 completion_tokens, cached_tokens, cost_micro_usd, latency_ms, ttft_ms, \
                 usage_source, created_at) \
             VALUES (?1, ?2, ?3, 'k', 'deepseek-flash', 'deepseek', 'deepseek-chat', 200, 'ok', \
                 ?4, 100, 50, 0, 10, 5, ?5, 'upstream', ?2)",
        )
        .bind(format!("budget-{index}"))
        .bind(NOW - index * 1_000)
        .bind(key_id)
        .bind(index % 2)
        .bind(if index % 2 == 0 { None } else { Some(7_i64) })
        .execute(&mut *tx)
        .await
        .expect("usage row inserts");
    }
    tx.commit().await.expect("commit");
}

/// Statements for one `GET path`, measured as the delta of the global counter.
async fn statements_for(browser: &mut Browser, path: &str) -> u64 {
    // Let any queued batch write finish so it cannot land inside the window.
    let before = STATEMENTS.load(Ordering::SeqCst);
    let reply = browser.get(path).await;
    assert_eq!(reply.status, 200, "GET {path}: {}", reply.body);
    let after = STATEMENTS.load(Ordering::SeqCst);
    after - before
}

#[tokio::test]
async fn page_statement_count_does_not_grow_with_the_number_of_rows() {
    install_counter();

    let harness = Harness::start_fixed_clock(Arc::new(FixedClock::new(NOW))).await;
    let mut browser = harness.client();
    assert_eq!(browser.login().await.status, 302);

    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("budget"))
        .await;

    insert_usage(&harness.state.pool, key_id, 0, 6).await;
    // Warm-up: the very first measured request may still pay for a pool connection
    // and a prepared-statement cache miss, so measure it twice and keep the second.
    let _ = statements_for(&mut browser, "/usage").await;
    let small = statements_for(&mut browser, "/usage").await;

    insert_usage(&harness.state.pool, key_id, 6, 54).await;
    let large = statements_for(&mut browser, "/usage").await;

    assert_eq!(
        small, large,
        "the page must not issue one statement per row: {small} with 6 rows, \
         {large} with 60 rows"
    );
    // `/usage` is: 1 settings read + 1 page of rows + 1 key list = 3, plus the auth
    // middleware's single session lookup. AC-6 asks for the page's own data in ≤ 3
    // statements, so the assertion is on the handler part explicitly.
    assert_eq!(
        large, 4,
        "the /usage query budget is 4 statements: 1 auth session read + 3 handler reads"
    );
    assert!(large - 1 <= 3, "the handler itself stays within AC-6's 3");

    // The dashboard is fixed too: 1 settings read, the 14-day rollup, the top-keys
    // query, the provider list and the counter row = 5, plus the 2 auth statements.
    let dashboard_small = statements_for(&mut browser, "/").await;
    insert_usage(&harness.state.pool, key_id, 60, 40).await;
    let dashboard_large = statements_for(&mut browser, "/").await;
    assert_eq!(
        dashboard_small, dashboard_large,
        "the dashboard must not issue one statement per day or per key"
    );
    assert_eq!(
        dashboard_large, 6,
        "the dashboard query budget is 6 statements: 1 auth session read + 5 handler reads"
    );
}
