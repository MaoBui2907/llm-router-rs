//! `migrations/0005_provider_capability_alias_plane.sql` against a database that
//! was already serving LLM traffic (HYP-412 AC-1…AC-5).
//!
//! The failure this file guards against is not "the migration did not run" — it is
//! a **wrong plane**: every row that existed before `0005` serves the LLM plane
//! (that is all the router could do), the `verathos` row serves only System One,
//! and the unique index must now allow one alias name per plane without allowing
//! the same name twice on one plane. Stage 2 (HYP-413) reads exactly these
//! columns, so they are asserted by reading the database, not by asserting the SQL
//! text ran.
//!
//! The migration is applied the way `sqlx::migrate!` applies it: **one**
//! transaction with `PRAGMA foreign_keys = ON`.

use std::path::Path;

use llm_router::db;
use sqlx::sqlite::SqlitePoolOptions;
use sqlx::{Connection, SqliteConnection, SqlitePool};

const INIT: &str = include_str!("../migrations/0001_init.sql");
const M0002: &str = include_str!("../migrations/0002_provider_auth_kind.sql");
const M0003: &str = include_str!("../migrations/0003_provider_keys.sql");
const M0004: &str = include_str!("../migrations/0004_provider_preset_merge.sql");
const M0005: &str = include_str!("../migrations/0005_provider_capability_alias_plane.sql");

/// A database that ran `0001`–`0004`, i.e. the shape a live install has the
/// moment before `0005` is applied.
async fn pool_at_0004(path: &Path) -> SqlitePool {
    let mut conn = SqliteConnection::connect(&format!("sqlite://{}?mode=rwc", path.display()))
        .await
        .expect("opens a raw connection");
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&mut conn)
        .await
        .unwrap();
    sqlx::raw_sql(INIT).execute(&mut conn).await.expect("0001");
    sqlx::raw_sql(M0002).execute(&mut conn).await.expect("0002");
    sqlx::raw_sql(M0003).execute(&mut conn).await.expect("0003");
    sqlx::raw_sql(M0004).execute(&mut conn).await.expect("0004");
    conn.close().await.unwrap();

    // **One** connection on purpose (HYP-440). Every test in this file touches its
    // scratch database strictly sequentially, so extra connections buy nothing —
    // and they cost correctness: sqlx hands statements to whichever connection is
    // free, and SQLite caches the schema per connection. A `DROP INDEX` on one
    // connection followed by a `CREATE` on another was answered with stale
    // "index ... already exists" on ~45% of runs (it made this file's DDL test
    // pass for the wrong reason and then fail on the restore). One connection sees
    // its own DDL, which is what these tests assert on.
    SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&format!("sqlite://{}", path.display()))
        .await
        .expect("opens the pool")
}

/// Apply `0005` inside **one** transaction, FK on — the wrapper `sqlx::migrate!`
/// uses. If the migration needed a table rebuild (`PRAGMA foreign_keys=OFF` as a
/// no-op inside a transaction) this is where it would fail.
async fn apply_0005(pool: &SqlitePool) {
    let mut conn = pool.acquire().await.expect("acquire");
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *conn)
        .await
        .unwrap();
    let outcome = sqlx::raw_sql(M0005).execute(&mut *conn).await;
    match outcome {
        Ok(_) => {
            sqlx::query("COMMIT").execute(&mut *conn).await.unwrap();
        }
        Err(error) => {
            let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
            panic!("0005 must apply inside one transaction: {error}");
        }
    }
}

const NOW: i64 = 1_700_000_000_000;

/// The real embedded migrator, cut off after `through` — so checksums and the
/// single-transaction wrapping are the production ones.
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

/// Give a provider a preset slug the way the admin form does (`provider.preset_slug`).
async fn stamp_preset(pool: &SqlitePool, provider_id: i64, slug: &str) {
    sqlx::query("UPDATE provider SET preset_slug = ?2 WHERE id = ?1")
        .bind(provider_id)
        .bind(slug)
        .execute(pool)
        .await
        .expect("stamps preset_slug");
}

/// Seed an alias **before** `0005` — the pre-migration shape has no `plane`.
async fn insert_alias(pool: &SqlitePool, alias: &str, provider_id: i64) -> i64 {
    let done = sqlx::query(
        "INSERT INTO model_alias (alias, provider_id, upstream_model, price_in_micro_per_mtok, \
            price_cached_in_micro_per_mtok, price_out_micro_per_mtok, context_window, enabled, \
            created_at, updated_at) \
         VALUES (?1, ?2, 'deepseek-chat', 200000, NULL, 800000, NULL, 1, ?3, ?3)",
    )
    .bind(alias)
    .bind(provider_id)
    .bind(NOW)
    .execute(pool)
    .await
    .expect("seeds a model_alias");
    done.last_insert_rowid()
}

/// Seed an alias on an explicit plane (only valid after `0005`).
async fn insert_alias_on(pool: &SqlitePool, alias: &str, plane: &str, provider_id: i64) -> i64 {
    let done = sqlx::query(
        "INSERT INTO model_alias (alias, plane, provider_id, upstream_model, \
            price_in_micro_per_mtok, price_cached_in_micro_per_mtok, price_out_micro_per_mtok, \
            context_window, enabled, created_at, updated_at) \
         VALUES (?1, ?4, ?2, 'deepseek-chat', 200000, NULL, 800000, NULL, 1, ?3, ?3)",
    )
    .bind(alias)
    .bind(provider_id)
    .bind(NOW)
    .bind(plane)
    .execute(pool)
    .await
    .expect("seeds a model_alias");
    done.last_insert_rowid()
}

// ---------------------------------------------------------------------------
// AC-1 — the two columns exist, no table was added, old rows are `llm`
// ---------------------------------------------------------------------------

#[tokio::test]
async fn old_rows_become_llm_and_the_verathos_row_becomes_decision() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0004(&dir.path().join("router.db")).await;

    let deepseek = insert_provider(&pool, "deepseek", "https://api.deepseek.com/v1", NOW).await;
    stamp_preset(&pool, deepseek, "deepseek").await;
    let _custom = insert_provider(&pool, "internal", "http://vllm.internal:8000/v1", NOW).await;
    // A row a trial build created for the decision plane; `0004` has no notion of
    // capability, so all it leaves behind is the slug.
    let verathos = insert_provider(&pool, "verathos", "https://api.verathos.ai/v1", NOW).await;
    stamp_preset(&pool, verathos, "verathos").await;

    let alias = insert_alias(&pool, "ds-flash", deepseek).await;

    apply_0005(&pool).await;

    let rows: Vec<(String, i64, i64)> =
        sqlx::query_as("SELECT name, supports_llm, supports_decision FROM provider ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        rows,
        vec![
            ("deepseek".to_string(), 1, 0),
            ("internal".to_string(), 1, 0),
            // Decision-only: the upstream does not speak `/chat/completions`, so
            // leaving `supports_llm = 1` would invite an LLM alias that can only
            // ever 404. This is the one row the migration rewrites.
            ("verathos".to_string(), 0, 1),
        ],
        "every pre-existing row is LLM, except the known decision-only preset"
    );

    let plane: String = sqlx::query_scalar("SELECT plane FROM model_alias WHERE id = ?1")
        .bind(alias)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(plane, "llm", "an alias that already serves is an LLM alias");

    // AC-1: still exactly the ten tables `0001`–`0003` created — `0005` only adds
    // columns and indexes. (`provider_model` arrives later, in `0006`, so this
    // database does not have it.)
    let tables = db::tables(&pool).await.unwrap();
    assert_eq!(tables.len(), 10, "no table added: {tables:?}");
    for expected in db::EXPECTED_TABLES {
        if expected == "provider_model" {
            continue;
        }
        assert!(tables.iter().any(|t| t == expected), "missing {expected}");
    }
}

#[tokio::test]
async fn the_columns_carry_their_declared_constraints() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0004(&dir.path().join("router.db")).await;
    let provider_id = insert_provider(&pool, "deepseek", "https://api.deepseek.com/v1", NOW).await;
    apply_0005(&pool).await;

    // C1: a provider that serves nothing is refused by the DB, not only by the
    // HTTP layer — otherwise stage 2 could compute an empty target list.
    let neither =
        sqlx::query("UPDATE provider SET supports_llm = 0, supports_decision = 0 WHERE id = ?1")
            .bind(provider_id)
            .execute(&pool)
            .await;
    assert!(neither.is_err(), "both capabilities off must be refused");

    // A value that is not 0/1 is refused too (a tri-state would break the
    // `WHERE supports_decision = 1` filter stage 2 uses).
    let junk = sqlx::query("UPDATE provider SET supports_decision = 2 WHERE id = ?1")
        .bind(provider_id)
        .execute(&pool)
        .await;
    assert!(junk.is_err(), "capability columns are 0/1 only");

    // P1: the plane of an alias is one of the two known planes.
    let alias = insert_alias(&pool, "ds-flash", provider_id).await;
    let bad_plane = sqlx::query("UPDATE model_alias SET plane = 'embedding' WHERE id = ?1")
        .bind(alias)
        .execute(&pool)
        .await;
    assert!(bad_plane.is_err(), "plane is constrained to llm/decision");

    // The row still holds values the CHECK accepts.
    let ok = sqlx::query("UPDATE provider SET supports_decision = 1 WHERE id = ?1")
        .bind(provider_id)
        .execute(&pool)
        .await;
    assert!(ok.is_ok(), "llm+decision is a legal pair");
}

// ---------------------------------------------------------------------------
// AC-2 — unique is `(alias, plane)`, not `(alias)`
// ---------------------------------------------------------------------------

#[tokio::test]
async fn two_aliases_may_share_a_name_on_different_planes() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0004(&dir.path().join("router.db")).await;
    let llm_provider = insert_provider(&pool, "deepseek", "https://api.deepseek.com/v1", NOW).await;
    let decision_provider =
        insert_provider(&pool, "verathos", "https://api.verathos.ai/v1", NOW).await;
    apply_0005(&pool).await;

    let llm_alias = insert_alias_on(&pool, "flash", "llm", llm_provider).await;
    // The exact call that the pre-0005 index would have refused.
    let decision_alias = insert_alias_on(&pool, "flash", "decision", decision_provider).await;
    assert_ne!(llm_alias, decision_alias);

    let live: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM model_alias WHERE alias = 'flash' AND archived_at IS NULL",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(live, 2, "one name, two planes, both live");

    // The old index would have refused that. Restoring it is exactly the rollback
    // the migration header rules out once this data exists.
    sqlx::query("DROP INDEX ux_model_alias_live")
        .execute(&pool)
        .await
        .unwrap();
    let rebuild = sqlx::query(
        "CREATE UNIQUE INDEX ux_model_alias_live ON model_alias(alias) \
         WHERE archived_at IS NULL",
    )
    .execute(&pool)
    .await;
    let refusal = rebuild.expect_err(
        "the pre-0005 index cannot be restored on this data — the snapshot is the way back",
    );
    // …and it must refuse for the *right* reason: the data violates the old
    // index, not "the name is taken" (that stale-cache answer made this test
    // pass for the wrong reason before HYP-440).
    assert!(
        refusal.to_string().contains("UNIQUE constraint failed"),
        "the old index refuses the data, not the name: {refusal}"
    );

    // Put the real index back so the rest of the assertions run on the shipped
    // schema.
    sqlx::query(
        "CREATE UNIQUE INDEX ux_model_alias_live ON model_alias(alias, plane) \
         WHERE archived_at IS NULL",
    )
    .execute(&pool)
    .await
    .unwrap();
    let _ = llm_alias;
}

#[tokio::test]
async fn the_same_name_on_the_same_plane_is_still_refused() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0004(&dir.path().join("router.db")).await;
    let provider = insert_provider(&pool, "deepseek", "https://api.deepseek.com/v1", NOW).await;
    apply_0005(&pool).await;

    insert_alias(&pool, "ds-flash", provider).await;
    let duplicate = sqlx::query(
        "INSERT INTO model_alias (alias, provider_id, upstream_model, price_in_micro_per_mtok, \
            price_out_micro_per_mtok, enabled, created_at, updated_at) \
         VALUES ('ds-flash', ?1, 'deepseek-chat', 1, 1, 1, ?2, ?2)",
    )
    .bind(provider)
    .bind(NOW)
    .execute(&pool)
    .await;
    assert!(
        duplicate.is_err(),
        "two live aliases, same name, same plane: still a unique violation"
    );

    // Archiving the first frees the name — the index stays partial, as in `0001`.
    let archived = sqlx::query(
        "UPDATE model_alias SET archived_at = ?1 WHERE alias = 'ds-flash' AND archived_at IS NULL",
    )
    .bind(NOW)
    .execute(&pool)
    .await;
    assert_eq!(
        archived.unwrap().rows_affected(),
        1,
        "the live row is archived"
    );
    let retried = sqlx::query(
        "INSERT INTO model_alias (alias, provider_id, upstream_model, price_in_micro_per_mtok, \
            price_out_micro_per_mtok, enabled, created_at, updated_at) \
         VALUES ('ds-flash', ?1, 'deepseek-chat', 1, 1, 1, ?2, ?2)",
    )
    .bind(provider)
    .bind(NOW)
    .execute(&pool)
    .await;
    assert!(
        retried.is_ok(),
        "an archived alias does not hold the name: {:?}",
        retried.err()
    );
}

// ---------------------------------------------------------------------------
// AC-5 — the snapshot, not a down-migration, is the rollback
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_boot_that_applies_0005_snapshots_first_and_a_second_boot_is_a_no_op() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("router.db");

    assert!(
        db::SNAPSHOT_MIGRATIONS.contains(&5),
        "AC-5: 0005 rewrites data and widens a unique index, so boot must snapshot first"
    );

    // A live install sits at `0004` with migration history already recorded;
    // `open_and_migrate` on that volume is the boot that has `0005` pending.
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect(&format!("sqlite://{}?mode=rwc", path.display()))
        .await
        .expect("opens the pool");
    migrator_through(4)
        .run(&pool)
        .await
        .expect("applies 0001-0004 through the real migrator");
    db::close(pool, std::time::Duration::from_secs(5)).await;

    let pool = db::open_and_migrate(&path).await.expect("first boot");
    assert_eq!(
        db::applied_migrations(&pool).await.unwrap(),
        db::embedded_migration_versions(),
        "every embedded migration is applied, including 0005"
    );
    db::close(pool, std::time::Duration::from_secs(5)).await;

    let backup_dir = dir.path().join("backup");
    assert_eq!(
        db::snapshots(&backup_dir, 5).len(),
        1,
        "exactly one pre-migrate-0005 snapshot"
    );

    // Second boot on the now-current schema writes no second snapshot and fails
    // nothing (`_sqlx_migrations` carries the version).
    let pool = db::open_and_migrate(&path).await.expect("second boot");
    db::close(pool, std::time::Duration::from_secs(5)).await;
    assert_eq!(
        db::snapshots(&backup_dir, 5).len(),
        1,
        "a no-op boot does not snapshot again"
    );
}

#[tokio::test]
async fn a_pre_migration_snapshot_still_opens_on_the_old_schema() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("router.db");
    let pool = pool_at_0004(&path).await;
    let provider = insert_provider(&pool, "deepseek", "https://api.deepseek.com/v1", NOW).await;
    insert_alias(&pool, "ds-flash", provider).await;

    let backup_dir = db::snapshot_before_migration(&pool, &path, 5, NOW)
        .await
        .expect("snapshot");
    let snapshot = db::snapshots(&backup_dir, 5).remove(0);

    apply_0005(&pool).await;
    db::close(pool, std::time::Duration::from_secs(5)).await;

    // The copy is a database without `plane` — the shape the previous binary
    // expects, which is what makes it a rollback and not just a file.
    let restored = SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&format!("sqlite://{}", snapshot.display()))
        .await
        .expect("the snapshot opens");
    let alias: String = sqlx::query_scalar("SELECT alias FROM model_alias")
        .fetch_one(&restored)
        .await
        .unwrap();
    assert_eq!(alias, "ds-flash");
    let has_plane: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pragma_table_info('model_alias') WHERE name = 'plane'",
    )
    .fetch_one(&restored)
    .await
    .unwrap();
    assert_eq!(has_plane, 0, "the snapshot predates the new column");
    db::close(restored, std::time::Duration::from_secs(5)).await;
}
