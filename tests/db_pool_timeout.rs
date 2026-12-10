//! HYP-381 — `pool timed out while waiting for an open connection` on a loaded
//! test runner.
//!
//! Root cause (read from `sqlx-core 0.8.2`, not guessed):
//!
//! * `PoolOptions::connect_with` (`pool/options.rs`) computes
//!   `deadline = Instant::now() + acquire_timeout` and spends it on
//!   `try_min_connections(deadline)` **and** on a validating `acquire()`.
//! * `Inner::connect` (`pool/inner.rs`) wraps every `connect_options.connect()`
//!   in `rt::timeout(deadline_as_timeout(deadline), …)` and maps the expiry to
//!   `Error::PoolTimedOut`. `Inner::acquire` wraps the whole loop the same way.
//! * So `acquire_timeout` is a **wall-clock cap on the whole acquire, connection
//!   establishment included** — `sqlite3_open_v2`, the `PRAGMA …` string
//!   (`journal_mode=WAL` waits for the file lock up to `busy_timeout`), and the
//!   `after_connect` pragmas all burn that same budget.
//! * SQLite errors are *not* retried in the connect phase
//!   (`DatabaseError::is_transient_in_connect_phase` defaults to `false` and
//!   `sqlx-sqlite` does not override it), so this message can only come from the
//!   wall-clock cap — never from a lock error.
//!
//! With the production 5 s cap, one slow connection establishment on a busy
//! runner (22 test binaries, cold cache, a build still linking) is enough to
//! fail a test that has nothing wrong with it. Tests therefore get
//! [`PoolTuning::Test`]; production keeps [`PoolTuning::Prod`] untouched.
//!
//! The two tests below run the **same** starvation scenario against both
//! budgets: the production one must still time out (that is the contract), the
//! test one must survive it.

mod common;

use std::time::{Duration, Instant};

use llm_router::db::{self, PoolTuning};

/// Long enough to blow the production 5 s budget, short enough to stay far
/// inside the 30 s test budget.
const HOLD: Duration = Duration::from_secs(7);

/// Check out every connection of a fresh pool, release them after `hold`, and
/// let one more acquire wait for that release. Returns how long the waiting
/// acquire took.
async fn starved_acquire(tuning: PoolTuning, hold: Duration) -> Result<Duration, sqlx::Error> {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let pool = db::open_with(&dir.path().join("router.db"), tuning).await?;

    // Drain the pool: every further acquire has to wait for a permit.
    let mut held = Vec::with_capacity(db::MAX_CONNECTIONS as usize);
    for _ in 0..db::MAX_CONNECTIONS {
        held.push(pool.acquire().await?);
    }

    let releaser = tokio::spawn(async move {
        tokio::time::sleep(hold).await;
        drop(held);
    });

    let started = Instant::now();
    let result = pool.acquire().await.map(|_| started.elapsed());

    releaser.await.expect("releaser task");
    pool.close().await;
    result
}

/// The production contract is unchanged: 5 s, and the timeout still surfaces
/// as `pool timed out` — the exact message the flake reported.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_starved_pool_still_times_out_on_the_production_budget() {
    let error = starved_acquire(PoolTuning::Prod, HOLD)
        .await
        .expect_err("the production budget must not absorb a 7 s stall");

    assert!(
        matches!(error, sqlx::Error::PoolTimedOut),
        "expected PoolTimedOut, got {error:?}"
    );
    assert!(
        error.to_string().contains("pool timed out"),
        "unexpected message: {error}"
    );
}

/// The regression this issue is about: the same stall must not fail a test
/// pool. On the pre-fix code every pool used the 5 s budget, so this scenario
/// (and the real flake) ended in `PoolTimedOut`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_test_budget_absorbs_the_same_stall() {
    let waited = starved_acquire(PoolTuning::Test, HOLD)
        .await
        .expect("a test pool must survive a slow runner");

    assert!(
        waited >= HOLD,
        "the acquire returned after {waited:?}, before the pool was released"
    );
}

/// The integration harness boots through the test seam, so the 22 test binaries
/// that build a real `AppState` are covered too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_harness_boots_on_the_test_budget() {
    let harness = common::Harness::start().await;

    assert_eq!(
        harness.state.pool.options().get_acquire_timeout(),
        db::TEST_ACQUIRE_TIMEOUT,
        "the harness must not run on the production acquire budget"
    );
    assert_eq!(
        harness.state.pool.options().get_max_connections(),
        db::MAX_CONNECTIONS,
        "only the acquire budget may differ from production"
    );
}
