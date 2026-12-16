//! HYP-483 — the widened pool really opens `MAX_CONNECTIONS` usable slots, and
//! every one of them carries the per-connection pragmas the runtime contract
//! promises (`src/db/mod.rs`).
//!
//! `after_connect` runs once per connection, not once per pool: a regression
//! that sets a pragma only on the connection that built the pool would leave the
//! other 63 slots on SQLite defaults. This test holds all slots at once, so the
//! pool is forced to grow to its ceiling, and reads the pragmas on each slot.

use std::sync::Arc;
use std::time::Duration;

use llm_router::db::{self, PoolTuning, BUSY_TIMEOUT_MS, MAX_CONNECTIONS};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_pool_slot_is_usable_and_carries_the_connection_pragmas() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let pool = db::open_with(&dir.path().join("router.db"), PoolTuning::Test)
        .await
        .expect("open");

    assert_eq!(
        pool.options().get_max_connections(),
        MAX_CONNECTIONS,
        "the builder must use MAX_CONNECTIONS, not a hard-coded ceiling"
    );

    let target = MAX_CONNECTIONS as usize;
    // Both barriers have the full slot count as party: the first only completes
    // once every task holds a connection (pool reached its ceiling), the second
    // lets all tasks release together.
    let held = Arc::new(tokio::sync::Barrier::new(target));
    let release = Arc::new(tokio::sync::Barrier::new(target));

    let mut handles = Vec::with_capacity(target);
    for _ in 0..target {
        let pool = pool.clone();
        let held = held.clone();
        let release = release.clone();
        handles.push(tokio::spawn(async move {
            let mut conn = pool.acquire().await.expect("acquires a pool slot");
            held.wait().await;
            let journal: String = sqlx::query_scalar("PRAGMA journal_mode")
                .fetch_one(&mut *conn)
                .await
                .expect("journal_mode");
            let synchronous: i64 = sqlx::query_scalar("PRAGMA synchronous")
                .fetch_one(&mut *conn)
                .await
                .expect("synchronous");
            let busy_timeout: i64 = sqlx::query_scalar("PRAGMA busy_timeout")
                .fetch_one(&mut *conn)
                .await
                .expect("busy_timeout");
            let foreign_keys: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
                .fetch_one(&mut *conn)
                .await
                .expect("foreign_keys");
            // A slot is only usable if it can actually run work after the pragmas.
            sqlx::query("SELECT 1")
                .execute(&mut *conn)
                .await
                .expect("runs a query on the slot");
            release.wait().await;
            (
                journal.to_lowercase(),
                synchronous,
                busy_timeout,
                foreign_keys,
            )
        }));
    }

    for handle in handles {
        let (journal, synchronous, busy_timeout, foreign_keys) =
            handle.await.expect("slot task completes");
        assert_eq!(journal, "wal", "every slot must be in WAL mode");
        assert_eq!(synchronous, 1, "every slot must use synchronous=NORMAL");
        assert_eq!(
            busy_timeout as u64, BUSY_TIMEOUT_MS,
            "every slot must keep busy_timeout={BUSY_TIMEOUT_MS} ms"
        );
        assert_eq!(foreign_keys, 1, "every slot must enforce foreign keys");
    }

    assert_eq!(
        pool.size(),
        MAX_CONNECTIONS,
        "the pool must have opened every slot"
    );
    db::close(pool, Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pool_ceiling_holds_an_extra_acquire_until_a_slot_is_released() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let pool = db::open_with(&dir.path().join("router.db"), PoolTuning::Test)
        .await
        .expect("open");

    let mut held = Vec::with_capacity(MAX_CONNECTIONS as usize);
    for _ in 0..MAX_CONNECTIONS {
        held.push(pool.acquire().await.expect("acquires a pool slot"));
    }

    // With all slots checked out the next acquire must wait for a release, not
    // silently open a connection beyond the ceiling.
    let extra = tokio::time::timeout(Duration::from_millis(200), pool.acquire()).await;
    assert!(
        extra.is_err(),
        "acquire must wait while {MAX_CONNECTIONS} slots are held"
    );

    drop(held.pop());
    let mut conn = tokio::time::timeout(Duration::from_secs(5), pool.acquire())
        .await
        .expect("acquire completes after a release")
        .expect("released slot is usable");
    sqlx::query("SELECT 1")
        .execute(&mut *conn)
        .await
        .expect("query on the released slot");
    drop(conn);

    db::close(pool, Duration::from_secs(5)).await;
}
