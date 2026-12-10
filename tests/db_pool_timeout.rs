//! HYP-381 — the `pool timed out` flake, pinned as a regression test.
//!
//! ## What the flake actually is
//!
//! `sqlx` 0.8 (`sqlx-core/src/pool/inner.rs::acquire`) wraps the **whole**
//! acquire loop — waiting for a permit *and* establishing a new connection — in
//! `rt::timeout(acquire_timeout)`, and maps the elapsed case to
//! `Error::PoolTimedOut` ("pool timed out while waiting for an open connection").
//! Connection establishment includes `sqlite3_open`, `PRAGMA journal_mode = WAL`
//! (which needs an exclusive lock and waits up to `busy_timeout = 5000 ms`) and
//! the `after_connect` pragmas, so on a loaded runner a single acquire can
//! legitimately need more than the production 5 s budget. The failure names
//! neither the statement nor the database, which is why it reads like a product
//! regression and is not one.
//!
//! ## What these tests pin
//!
//! 1. A **test** pool must survive an acquire that waits longer than the
//!    production budget. On the code before the fix (`open_and_migrate` on the
//!    production 5 s budget) this fails with `pool timed out`.
//! 2. The **production** pool must still time out after its 5 s budget, so the
//!    fix cannot be mistaken for a change of the runtime contract.
//!
//! Both use only APIs that exist before and after the fix, so the "fails before,
//! passes after" comparison is a plain `git` revert of `src/`.

use std::time::{Duration, Instant};

use llm_router::db;
use sqlx::pool::PoolConnection;
use sqlx::{Sqlite, SqlitePool};

/// The production acquire budget (`db::ACQUIRE_TIMEOUT`).
const PROD_BUDGET: Duration = Duration::from_secs(5);
/// How long the blocked acquire is kept waiting: longer than the production
/// budget, far shorter than the test one (30 s).
const STALL: Duration = Duration::from_secs(8);

/// Hold every connection the pool may open, so the next `acquire()` has to wait
/// for a permit instead of connecting.
async fn exhaust(pool: &SqlitePool) -> Vec<PoolConnection<Sqlite>> {
    let mut held = Vec::new();
    for _ in 0..db::MAX_CONNECTIONS {
        held.push(pool.acquire().await.expect("connection"));
    }
    assert_eq!(held.len(), db::MAX_CONNECTIONS as usize);
    held
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_test_pool_survives_an_acquire_that_waits_longer_than_the_production_budget() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = db::open_and_migrate(&dir.path().join("router.db"))
        .await
        .expect("boots");

    let mut held = exhaust(&pool).await;

    let waiter = {
        let pool = pool.clone();
        tokio::spawn(async move { pool.acquire().await.map(|conn| drop(conn)) })
    };

    // The acquire has now been waiting for longer than production would allow.
    tokio::time::sleep(STALL).await;
    drop(held.pop());

    let result = waiter.await.expect("waiter task");
    assert!(
        result.is_ok(),
        "an acquire that waited {}s must still succeed on a test pool: {:?}",
        STALL.as_secs(),
        result.err()
    );

    db::close(pool, Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_production_pool_still_times_out_after_its_five_second_budget() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = db::open(&dir.path().join("router.db"))
        .await
        .expect("opens");

    let held = exhaust(&pool).await;

    let started = Instant::now();
    let error = pool
        .acquire()
        .await
        .expect_err("an exhausted production pool must give up, not wait forever");
    let elapsed = started.elapsed();

    assert!(
        matches!(error, sqlx::Error::PoolTimedOut),
        "production must keep reporting PoolTimedOut, got {error:?}"
    );
    assert!(
        error.to_string().contains("pool timed out"),
        "the message the flake is known by, got: {error}"
    );
    assert!(
        elapsed >= PROD_BUDGET - Duration::from_millis(500),
        "production must wait its 5 s budget, waited {elapsed:?}"
    );
    assert!(
        elapsed < STALL,
        "production must not inherit the test budget, waited {elapsed:?}"
    );

    drop(held);
    db::close(pool, Duration::from_secs(5)).await;
}
