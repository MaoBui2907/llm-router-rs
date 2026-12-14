//! HYP-473 — the request path must not die on SQLite lock contention.
//!
//! Every proxied request writes three times: quota admission, the key stamp and
//! the batched `usage_log` writer, each inside `BEGIN IMMEDIATE`. A writer that
//! holds the lock past `busy_timeout` used to turn all of them into
//! `500 internal_error` (`database is locked`), and a transaction that was left
//! open on a pooled connection turned the *next* request into
//! `cannot start a transaction within a transaction`.
//!
//! The test drives the real router over TCP, with one task deliberately holding
//! the write lock for 8 s (`BUSY_TIMEOUT_MS` is 5 s), which is the shape of the
//! production failure: contention longer than one busy-timeout window.
//!
//! `tests/sqlite_lock.rs` is the regression gate for both halves of the fix —
//! bounded retry while the lock is held, and no connection handed back to the
//! pool inside a transaction.

mod common;

use std::time::Duration;

use common::*;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PRICE_IN: i64 = 200_000;
const PRICE_CACHED: i64 = 50_000;
const PRICE_OUT: i64 = 800_000;

/// How long a competing writer keeps the lock. Twice `BUSY_TIMEOUT_MS` (5 s), so one
/// `BEGIN IMMEDIATE` cannot wait it out and the retry is what saves the request.
const HOG_HOLD: Duration = Duration::from_millis(8_000);

/// Concurrent requests: more than the 8 pool slots, so acquire and the write lock
/// are both under pressure.
const CONCURRENT: usize = 16;

fn completion_body() -> String {
    serde_json::json!({
        "id": "chatcmpl-1",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": "pong" },
            "finish_reason": "stop",
        }],
        "usage": { "prompt_tokens": 10, "completion_tokens": 10, "total_tokens": 20 },
    })
    .to_string()
}

async fn upstream() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(completion_body(), "application/json")
                .set_delay(Duration::from_millis(20)),
        )
        .mount(&server)
        .await;
    server
}

fn chat_body(alias: &str) -> String {
    format!(r#"{{"model":"{alias}","messages":[{{"role":"user","content":"ping"}}]}}"#)
}

/// Hold the database write lock for [`HOG_HOLD`], then let go.
async fn hold_the_write_lock(pool: &sqlx::SqlitePool) -> tokio::task::JoinHandle<()> {
    let mut conn = pool.acquire().await.expect("the hog gets a connection");
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *conn)
        .await
        .expect("the hog takes the write lock");
    tokio::spawn(async move {
        tokio::time::sleep(HOG_HOLD).await;
        sqlx::query("COMMIT")
            .execute(&mut *conn)
            .await
            .expect("the hog commits");
    })
}

/// Open every pool slot *before* the lock is taken.
///
/// A connection is established lazily, and establishing it runs
/// `PRAGMA journal_mode=WAL`, which itself waits for the file lock. Without this
/// warm-up a burst of requests spends its wait on connection setup and never
/// reaches the write transaction the test is about.
async fn warm_the_pool(pool: &sqlx::SqlitePool) {
    let slots = llm_router::db::MAX_CONNECTIONS as usize;
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(slots));
    let mut handles = Vec::with_capacity(slots);
    for _ in 0..slots {
        let pool = pool.clone();
        let barrier = barrier.clone();
        handles.push(tokio::spawn(async move {
            let conn = pool.acquire().await.expect("opens a pool slot");
            barrier.wait().await;
            drop(conn);
        }));
    }
    for handle in handles {
        handle.await.expect("the warm-up task completes");
    }
    assert_eq!(pool.size() as usize, slots, "every slot is established");
}

/// Every pooled connection must be outside a transaction: opening one on a
/// connection that still holds a transaction is exactly the
/// `cannot start a transaction within a transaction` the hotfix removed.
async fn assert_no_connection_leaks_a_transaction(pool: &sqlx::SqlitePool) {
    let mut conns = Vec::new();
    for _ in 0..llm_router::db::MAX_CONNECTIONS {
        conns.push(
            pool.acquire()
                .await
                .expect("acquires every pool slot after the burst"),
        );
    }
    for conn in &mut conns {
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut **conn)
            .await
            .expect("a pooled connection is left inside a transaction");
        sqlx::query("COMMIT")
            .execute(&mut **conn)
            .await
            .expect("commit on the probed connection");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_requests_survive_a_writer_holding_the_lock_past_the_busy_timeout() {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_test_writer()
        .try_init();
    let server = upstream().await;
    let harness = Harness::start().await;
    let mut browser = harness.admin().await;

    let provider_id = harness
        .create_provider(
            &mut browser,
            "mock",
            &format!("{}/v1", server.uri()),
            UPSTREAM_KEY,
        )
        .await;
    for alias in ["ds-flash", "ds-pro"] {
        let reply = harness
            .create_alias(
                &mut browser,
                alias,
                provider_id,
                "mock-model",
                PRICE_IN,
                Some(PRICE_CACHED),
                PRICE_OUT,
            )
            .await;
        assert_eq!(reply.status, 303, "alias create: {}", reply.body);
    }
    let (key, key_row_id) = harness
        .create_key(&mut browser, &KeyFields::default().label("hotfix"))
        .await;

    warm_the_pool(&harness.state.pool).await;

    // The competing writer takes the lock first, so every request below meets a
    // lock that outlives one busy-timeout window.
    let hog = hold_the_write_lock(&harness.state.pool).await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    let http = reqwest::Client::new();
    let url = format!("{}/v1/chat/completions", harness.base);
    let mut set = tokio::task::JoinSet::new();
    for index in 0..CONCURRENT {
        let http = http.clone();
        let url = url.clone();
        let key = key.clone();
        let alias = if index % 2 == 0 { "ds-flash" } else { "ds-pro" }.to_string();
        set.spawn(async move {
            let started = std::time::Instant::now();
            let response = http
                .post(&url)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .header(reqwest::header::AUTHORIZATION, format!("Bearer {key}"))
                .body(chat_body(&alias))
                .send()
                .await
                .expect("the request reaches the router");
            let status = response.status().as_u16();
            let body = response.text().await.unwrap_or_default();
            (alias, status, body, started.elapsed())
        });
    }

    let mut failures = Vec::new();
    while let Some(joined) = set.join_next().await {
        let (alias, status, body, elapsed) = joined.expect("the task completes");
        println!("{alias}: {status} after {elapsed:?}");
        if status != 200
            || body.contains("database is locked")
            || body.contains("cannot start a transaction within a transaction")
        {
            failures.push(format!("{alias}: {status} {body}"));
        }
    }
    hog.await.expect("the hog finishes");

    assert!(
        failures.is_empty(),
        "{} of {CONCURRENT} concurrent requests failed on the write lock:\n{:#?}",
        failures.len(),
        failures
    );

    // The whole request path ran, not just the retry: one usage row per request
    // and one charge per request in the admission window.
    let rows = harness.usage_rows().await;
    assert_eq!(rows.len(), CONCURRENT, "one usage_log row per request");
    let window = harness
        .window(key_row_id, "month")
        .await
        .expect("the admission window exists");
    assert_eq!(window.used_requests, CONCURRENT as i64);
    assert_eq!(
        window.pending_micro_usd, 0,
        "every reservation was released"
    );

    harness.state.flush_usage().await;
    assert_no_connection_leaks_a_transaction(&harness.state.pool).await;
}

/// The driver-level half of the incident: a `BEGIN IMMEDIATE` that gives up on a
/// busy database must not hand a connection still holding a transaction back to the
/// pool (`cannot start a transaction within a transaction`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn begin_immediate_retries_and_leaves_no_transaction_behind() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let pool = llm_router::db::open_with(
        &dir.path().join("router.db"),
        llm_router::db::PoolTuning::Test,
    )
    .await
    .expect("open");

    let mut hog = pool.acquire().await.expect("hog");
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *hog)
        .await
        .expect("hog begins");

    // Twelve waiters queue on the lock; the hog lets go only after their first
    // busy timeout expired, so every waiter has to retry.
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..12 {
        let pool = pool.clone();
        set.spawn(async move {
            let mut conn = llm_router::db::begin_immediate(&pool)
                .await
                .expect("a waiter gets the write lock");
            sqlx::query("ROLLBACK")
                .execute(&mut *conn)
                .await
                .expect("rollback");
        });
    }
    // Past one busy timeout (5 s), so every waiter has to retry.
    tokio::time::sleep(Duration::from_millis(6_000)).await;
    sqlx::query("COMMIT")
        .execute(&mut *hog)
        .await
        .expect("hog commits");
    drop(hog);

    while let Some(joined) = set.join_next().await {
        joined.expect("waiter completes");
    }
    assert_no_connection_leaks_a_transaction(&pool).await;
}
