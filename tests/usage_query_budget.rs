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
//!
//! ## Why the measurement needs barriers (HYP-340)
//!
//! A bare `after - before` delta over every `sqlx::query` event is not a
//! measurement of the page: it also catches work that merely *happens to be in
//! flight*. Two such sources were observed to make this test fail ~3% of runs
//! (most visibly under parallel `cargo test`, where the machine is loaded) while
//! the page's own budget never moved:
//!
//! 1. **A connection opened inside the window.** Every new pooled connection
//!    runs `PRAGMA journal_mode`/`synchronous` from `SqliteConnectOptions` plus
//!    the two `after_connect` pragmas (`PRAGMA foreign_keys`, `PRAGMA
//!    busy_timeout`, `src/db/mod.rs`) — 3 statements that are connection *setup*,
//!    not request work. With `min_connections = 1` and lazy growth, that open can
//!    land between `before` and `after`. [`pin_pool`] opens every connection slot
//!    before the window so it cannot.
//! 2. **The throttled `last_seen_at` write.** `require_admin` slides
//!    `admin_session.last_seen_at` at most once per [`LAST_SEEN_REFRESH_MS`] (60 s,
//!    measured against the *real* clock, not the harness `FixedClock`). When a
//!    loaded machine lets more than a minute pass between login and the measured
//!    request, that `UPDATE` legitimately fires inside the window. It is not part
//!    of the page budget, so [`hold_session_throttle`] moves the throttle marker
//!    to now immediately before each window; the throttle then provably cannot
//!    fire, while an *unthrottled* write would still be counted.
//!
//! Setup statements are counted separately instead of being silently dropped: if
//! [`pin_pool`] ever fails to keep the pool stable, the assertion says so by name
//! rather than showing a mysterious `+3`.

mod common;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use common::*;
use llm_router::clock::FixedClock;
use llm_router::db::MAX_CONNECTIONS;
use sqlx::SqlitePool;
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::Layer;

/// 2026-05-20T00:00:00Z.
const NOW: i64 = 1_779_408_000_000;

/// Overall statements `require_admin` can legitimately add to every admin page:
/// the session read. The sliding `last_seen_at` write is throttled to one per
/// minute (`src/admin/mod.rs`, `LAST_SEEN_REFRESH_MS`) and is held off by
/// [`hold_session_throttle`] rather than counted.
const AUTH_STATEMENTS: u64 = 1;

/// Request-path statements in the current window.
static STATEMENTS: AtomicU64 = AtomicU64::new(0);
/// Connection-setup statements (`PRAGMA …`) in the current window.
static SETUP_STATEMENTS: AtomicU64 = AtomicU64::new(0);
/// SQL text of each counted request-path statement, in order. Only filled while
/// the evidence test runs ([`collect_sql`]); the budget test leaves it empty so a
/// long CI run does not accumulate strings.
static SQL_TEXT: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
/// Whether [`SQL_TEXT`] should be filled.
static RECORD_SQL: AtomicU64 = AtomicU64::new(0);

/// Counts `sqlx::query` TRACE events (one per executed statement), splitting the
/// connection-setup pragmas from the request path.
struct StatementCounter;

impl<S: tracing::Subscriber> Layer<S> for StatementCounter {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        if event.metadata().target() != "sqlx::query"
            || *event.metadata().level() != tracing::Level::TRACE
        {
            return;
        }
        let mut summary = String::new();
        let mut sql = String::new();
        event.record(&mut SummaryVisitor {
            summary: &mut summary,
            sql: &mut sql,
        });
        // sqlx logs the first four words of the SQL as `summary` on every
        // statement; setup is exactly the pragmas the pool applies on connect.
        if summary.starts_with("PRAGMA") {
            SETUP_STATEMENTS.fetch_add(1, Ordering::SeqCst);
            return;
        }
        STATEMENTS.fetch_add(1, Ordering::SeqCst);
        if RECORD_SQL.load(Ordering::SeqCst) == 1 {
            // sqlx logs the SQL one-line summary in `summary` and the full text in
            // `db.statement` only once it was truncated; keep whichever is present.
            let text = if sql.trim().is_empty() {
                summary.trim().to_string()
            } else {
                sql.trim().replace('\n', " ")
            };
            SQL_TEXT.lock().expect("sql log").push(text);
        }
    }
}

/// Pulls `summary` (first four SQL words) and `db.statement` (formatted SQL, only
/// present when truncation happened) out of an event.
struct SummaryVisitor<'a> {
    summary: &'a mut String,
    sql: &'a mut String,
}

impl tracing::field::Visit for SummaryVisitor<'_> {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        match field.name() {
            "summary" => self.summary.push_str(value),
            "db.statement" => self.sql.push_str(value),
            _ => {}
        }
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "summary" => self.summary.push_str(&format!("{value:?}")),
            "db.statement" => self.sql.push_str(&format!("{value:?}")),
            _ => {}
        }
    }
}

/// Held by whichever test is running: the counter and the SQL log are
/// process-global, so two tests in this binary must never overlap. `cargo test`
/// runs one test per binary normally, but `--include-ignored` selects both.
static EXCLUSIVE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn install_counter() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing_subscriber::registry().with(StatementCounter).init();
    });
}

/// Open every connection slot of the pool and release it straight back.
///
/// Each task holds its connection until all [`MAX_CONNECTIONS`] were acquired at
/// once, so the pool has to grow to its ceiling; releasing them afterwards leaves
/// `MAX_CONNECTIONS` **idle** connections in the pool, and `idle_timeout` is 600 s
/// (`src/db/mod.rs`), so none is reaped mid-test. A later request then borrows an
/// idle connection instead of opening a new one — which is what keeps connection
/// setup out of the measured window.
///
/// Returns the pool size it left behind; the caller asserts on it.
async fn pin_pool(pool: &SqlitePool) -> u32 {
    let target = MAX_CONNECTIONS as usize;
    if pool.size() as usize >= target {
        return pool.size();
    }

    // All tasks must hold a connection at the same time, otherwise the pool could
    // release one before the next acquire and never reach the ceiling.
    let barrier = Arc::new(tokio::sync::Barrier::new(target));
    let mut handles = Vec::with_capacity(target);
    for _ in 0..target {
        let pool = pool.clone();
        let barrier = barrier.clone();
        handles.push(tokio::spawn(async move {
            let conn = pool.acquire().await.expect("pins a pool connection");
            barrier.wait().await;
            drop(conn);
        }));
    }
    for handle in handles {
        handle.await.expect("pin task completes");
    }

    pool.size()
}

/// Move the sliding-session throttle marker to "now", so the throttled
/// `UPDATE admin_session SET last_seen_at` cannot fire inside the next window.
///
/// `require_admin` compares `last_seen_at` against the **real** clock
/// (`src/admin/mod.rs:283`); the harness runs on a `FixedClock`, so the row was
/// written by whichever clock created the session. Refreshing it here makes the
/// throttle deterministic without weakening what the test measures: an update
/// that is *not* throttled would still be counted.
async fn hold_session_throttle(pool: &SqlitePool) {
    sqlx::query("UPDATE admin_session SET last_seen_at = ?1")
        .bind(llm_router::state::now_ms())
        .execute(pool)
        .await
        .expect("refreshes the session throttle marker");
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

/// Statements for one `GET path`, measured as the delta of the global counters.
///
/// Both barriers run before `before` is read, so whatever they cost cannot be
/// attributed to the page.
async fn statements_for(harness: &Harness, browser: &mut Browser, path: &str) -> u64 {
    let pool = &harness.state.pool;
    let pinned = pin_pool(pool).await;
    assert_eq!(
        pinned, MAX_CONNECTIONS,
        "the pool must be pinned before measuring: a connection opened inside the \
         window would be counted as request statements"
    );
    hold_session_throttle(pool).await;

    // The barriers above run real statements; drop them from the evidence log so
    // it holds exactly the window's SQL.
    SQL_TEXT.lock().expect("sql log").clear();

    let before = STATEMENTS.load(Ordering::SeqCst);
    let setup_before = SETUP_STATEMENTS.load(Ordering::SeqCst);

    let reply = browser.get(path).await;
    assert_eq!(reply.status, 200, "GET {path}: {}", reply.body);

    let after = STATEMENTS.load(Ordering::SeqCst);
    let setup_after = SETUP_STATEMENTS.load(Ordering::SeqCst);
    assert_eq!(
        setup_after, setup_before,
        "a pooled connection was opened inside the GET {path} window — 3 setup \
         pragmas landed in the measurement; pin the pool before reading the counter"
    );

    after - before
}

#[tokio::test]
async fn page_statement_count_does_not_grow_with_the_number_of_rows() {
    let _exclusive = EXCLUSIVE.lock().await;
    install_counter();

    let harness = Harness::start_fixed_clock(Arc::new(FixedClock::new(NOW))).await;
    let mut browser = harness.client();
    assert_eq!(browser.login().await.status, 302);

    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("budget"))
        .await;

    insert_usage(&harness.state.pool, key_id, 0, 6).await;
    // The same load twice: a budget that only holds on the first request (a lazy
    // connection, a one-shot cache) is not a budget.
    let small = statements_for(&harness, &mut browser, "/usage").await;
    let small_again = statements_for(&harness, &mut browser, "/usage").await;
    assert_eq!(
        small, small_again,
        "two identical loads of /usage must issue the same number of statements"
    );

    insert_usage(&harness.state.pool, key_id, 6, 54).await;
    let large = statements_for(&harness, &mut browser, "/usage").await;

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
    assert!(
        large - AUTH_STATEMENTS <= 3,
        "the handler itself stays within AC-6's 3"
    );

    // The dashboard is fixed too: 1 settings read, the 14-day rollup, the top-keys
    // query, the provider/alias distribution, the provider list and the counter row
    // = 6, plus the 1 auth statement. The distribution query (HYP-460) is one
    // `UNION ALL` for both charts, not one statement per series — that is why it is
    // a constant +1 and not a proportional one.
    let dashboard_small = statements_for(&harness, &mut browser, "/").await;
    insert_usage(&harness.state.pool, key_id, 60, 40).await;
    let dashboard_large = statements_for(&harness, &mut browser, "/").await;
    assert_eq!(
        dashboard_small, dashboard_large,
        "the dashboard must not issue one statement per day or per key"
    );
    assert_eq!(
        dashboard_large, 7,
        "the dashboard query budget is 7 statements: 1 auth session read + 6 handler reads"
    );
}

/// Evidence, not a gate: prints the exact statements one `GET /` and one
/// `GET /usage` issue, so a reviewer can read the budget instead of trusting a
/// count. Ignored by default because it asserts nothing.
///
/// ```text
/// cargo test --test usage_query_budget -- --ignored --nocapture
/// ```
#[tokio::test]
#[ignore = "evidence: prints the statements, asserts nothing"]
async fn prints_the_statements_each_page_issues() {
    let _exclusive = EXCLUSIVE.lock().await;
    install_counter();

    let harness = Harness::start_fixed_clock(Arc::new(FixedClock::new(NOW))).await;
    let mut browser = harness.client();
    assert_eq!(browser.login().await.status, 302);

    let (_, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("budget"))
        .await;
    insert_usage(&harness.state.pool, key_id, 0, 5).await;

    RECORD_SQL.store(1, Ordering::SeqCst);
    for path in ["/usage", "/"] {
        let statements = statements_for(&harness, &mut browser, path).await;
        assert_eq!(statements as usize, SQL_TEXT.lock().expect("sql log").len());
        println!("\n=== GET {path}: {statements} statements");
        for (index, sql) in SQL_TEXT.lock().expect("sql log").iter().enumerate() {
            println!("  {}. {}", index + 1, sql);
        }
    }
    RECORD_SQL.store(0, Ordering::SeqCst);
}
