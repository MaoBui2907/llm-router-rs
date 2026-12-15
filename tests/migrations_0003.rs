//! `migrations/0003_provider_keys.sql` against a **production-shaped** database
//! (T8 AC-1, AC-2, AC-5) — the migration that moves every upstream key out of
//! `provider` into a key pool.
//!
//! Why this file exists at all: `0003` deletes the only copy of the upstream key
//! from `provider.api_key_cipher`. A migration that runs fine on an empty file
//! would prove nothing; the failure mode that matters is "the key that was
//! working yesterday no longer decrypts". So the fixture below is a deployment
//! after a few days of use (2 bearer providers, 1 keyless provider, 2 aliases, 5
//! usage rows) with keys really sealed by `crypto::seal`, and the test asserts the
//! ciphertext is byte-identical and still opens with the **old** AAD.
//!
//! `0003` is applied inside **one** transaction, the way `sqlx::migrate!` does it,
//! with `PRAGMA foreign_keys=ON` — the migration must not need a table rebuild.

use std::path::Path;

use llm_router::crypto::{self, AAD_KIND_PROVIDER_KEY_UID, AAD_KIND_PROVIDER_UID};
use llm_router::db;
use llm_router::MasterKey;
use sqlx::sqlite::SqlitePoolOptions;
use sqlx::{Connection, SqliteConnection, SqlitePool};

const INIT: &str = include_str!("../migrations/0001_init.sql");
const M0002: &str = include_str!("../migrations/0002_provider_auth_kind.sql");
const M0003: &str = include_str!("../migrations/0003_provider_keys.sql");

/// Fixture only; never a real credential.
const MASTER_KEY: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";
const KEY_DEEPSEEK: &str = "sk-upstream-FIXTURE-9f2c1b4a7d3e";
const KEY_POOL: &str = "sk-upstream-FIXTURE-SECOND-4a1d8e";

// ---------------------------------------------------------------------------
// Fixture: a running deployment on the previous schema
// ---------------------------------------------------------------------------

/// Apply `0001` + `0002` — the state a deployment is in **before** T8 ships.
async fn pool_at_0002(path: &Path) -> SqlitePool {
    let mut conn = SqliteConnection::connect(&format!("sqlite://{}?mode=rwc", path.display()))
        .await
        .expect("opens a raw connection");
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&mut conn)
        .await
        .unwrap();
    sqlx::raw_sql(INIT).execute(&mut conn).await.expect("0001");
    sqlx::raw_sql(M0002).execute(&mut conn).await.expect("0002");
    conn.close().await.unwrap();

    SqlitePoolOptions::new()
        .max_connections(4)
        .connect(&format!("sqlite://{}", path.display()))
        .await
        .expect("opens the pool")
}

/// The production-shaped fixture: 2 bearer providers (keys really sealed), 1
/// keyless provider, 2 aliases, 5 usage rows.
///
/// Returns `(provider_uid_deepseek, provider_uid_openrouter, cipher_deepseek,
/// cipher_openrouter, provider_keyless_id)`.
async fn seed(pool: &SqlitePool) -> Fixture {
    let master = MasterKey::parse(MASTER_KEY).expect("valid master key");
    let now = 1_700_000_000_000i64;

    let mut fixture = Fixture::default();
    for (index, (name, display, base_url, plaintext)) in [
        (
            "deepseek",
            "DeepSeek",
            "https://api.deepseek.com/v1",
            KEY_DEEPSEEK,
        ),
        (
            "openrouter",
            "OpenRouter",
            "https://openrouter.ai/api/v1",
            KEY_POOL,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let uid = uuid::Uuid::now_v7().to_string();
        // Sealed exactly the way `providers::create` seals it today: AAD = the
        // provider uid. That AAD is what `0003` cannot recompute (no master key in
        // a SQL migration), so the row has to remember it — `aad_kind`.
        let cipher = crypto::seal(&master, &crypto::aad(&uid, "api_key"), plaintext.as_bytes())
            .expect("seals the fixture key");
        let fingerprint = crypto::blake3_hex(plaintext);
        let last4: String = plaintext
            .chars()
            .skip(plaintext.chars().count() - 4)
            .collect();

        sqlx::query(
            "INSERT INTO provider (uid, name, display_name, base_url, api_key_cipher, \
                api_key_last4, api_key_fingerprint, extra_headers_json, auth_kind, enabled, \
                created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, '{}', 'bearer', 1, ?8, ?8)",
        )
        .bind(&uid)
        .bind(name)
        .bind(display)
        .bind(base_url)
        .bind(&cipher)
        .bind(&last4)
        .bind(&fingerprint)
        .bind(now + index as i64)
        .execute(pool)
        .await
        .expect("seeds a keyed provider");

        if index == 0 {
            fixture.deepseek_uid = uid;
            fixture.deepseek_cipher = cipher;
        } else {
            fixture.openrouter_uid = uid;
            fixture.openrouter_cipher = cipher;
        }
    }

    // The keyless provider (Ollama): auth_kind='none', every key column empty.
    sqlx::query(
        "INSERT INTO provider (uid, name, display_name, base_url, auth_kind, api_key_cipher, \
            api_key_last4, api_key_fingerprint, extra_headers_json, enabled, created_at, updated_at) \
         VALUES (?1, 'ollama', 'Ollama', 'http://localhost:11434/v1', 'none', '', '', '', '{}', \
            1, ?2, ?2)",
    )
    .bind(uuid::Uuid::now_v7().to_string())
    .bind(now + 2)
    .execute(pool)
    .await
    .expect("seeds the keyless provider");

    fixture.keyless_id = sqlx::query_scalar("SELECT id FROM provider WHERE name = 'ollama'")
        .fetch_one(pool)
        .await
        .unwrap();

    // Two aliases, each on a different provider and with different prices — the
    // backfilled targets must reproduce these numbers exactly.
    for (alias, provider_id, model, price_in, price_cached, price_out, context) in [
        (
            "ds-flash",
            1i64,
            "deepseek-chat",
            200_000i64,
            Some(20_000i64),
            800_000i64,
            Some(128_000i64),
        ),
        (
            "ds-pro",
            2i64,
            "deepseek-v4-pro",
            800_000,
            None,
            1_600_000,
            Some(64_000),
        ),
    ] {
        sqlx::query(
            "INSERT INTO model_alias (alias, provider_id, upstream_model, price_in_micro_per_mtok, \
                price_cached_in_micro_per_mtok, price_out_micro_per_mtok, context_window, \
                created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
        )
        .bind(alias)
        .bind(provider_id)
        .bind(model)
        .bind(price_in)
        .bind(price_cached)
        .bind(price_out)
        .bind(context)
        .bind(now)
        .execute(pool)
        .await
        .expect("seeds an alias");
    }

    // Five usage rows, one of them a failure — history must survive untouched.
    for (index, (status, outcome, prompt, completion, cost)) in [
        (200i64, "ok", Some(100i64), Some(20i64), 5_000i64),
        (200, "ok", Some(11), Some(3), 60),
        (200, "ok", Some(1), Some(1), 1),
        (429, "upstream_error", None, None, 0),
        (200, "ok", Some(7), Some(9), 42),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            "INSERT INTO usage_log (request_id, ts, provider_id, provider_name, model_alias_id, \
                alias, status_code, outcome, prompt_tokens, completion_tokens, cost_micro_usd, \
                created_at) \
             VALUES (?1, ?2, 1, 'deepseek', 1, 'ds-flash', ?3, ?4, ?5, ?6, ?7, ?2)",
        )
        .bind(format!("0193f0a2-0000-7000-8000-{:012}", index))
        .bind(now + index as i64)
        .bind(status)
        .bind(outcome)
        .bind(prompt)
        .bind(completion)
        .bind(cost)
        .execute(pool)
        .await
        .expect("seeds a usage row");
    }

    fixture
}

#[derive(Default, Debug)]
struct Fixture {
    deepseek_uid: String,
    deepseek_cipher: String,
    openrouter_uid: String,
    openrouter_cipher: String,
    keyless_id: i64,
}

/// One backfilled `model_alias_target`, ordered for a whole-table comparison.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
struct AliasTarget {
    alias: String,
    provider: String,
    upstream_model: String,
    price_in: i64,
    price_cached_in: Option<i64>,
    price_out: i64,
    context_window: Option<i64>,
    priority: i64,
}

/// Apply `0003` the way `sqlx::migrate!` does: **one** transaction, FK on, no
/// `PRAGMA foreign_keys=OFF` (which would be a no-op inside a transaction and is
/// why `0002` also avoids a rebuild).
async fn apply_0003(pool: &SqlitePool) {
    let mut tx = pool.begin().await.expect("begins a transaction");
    sqlx::raw_sql(M0003)
        .execute(&mut *tx)
        .await
        .expect("0003 must apply on a populated database");
    tx.commit().await.expect("commits");
}

// ---------------------------------------------------------------------------
// AC-1 — the data comes out the other side intact
// ---------------------------------------------------------------------------

#[tokio::test]
async fn migration_0003_moves_every_key_into_the_pool_and_keeps_the_aad() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("router.db");
    let pool = pool_at_0002(&path).await;
    let fixture = seed(&pool).await;

    apply_0003(&pool).await;

    // --- (1) every bearer provider has exactly one key, keyless has none -----
    let pool_rows: Vec<(i64, String, String, String, i64, String)> = sqlx::query_as(
        "SELECT provider_id, uid, label, aad_kind, priority, api_key_cipher \
           FROM provider_key ORDER BY provider_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        pool_rows.len(),
        2,
        "one key per bearer provider, none keyless"
    );
    for (provider_id, uid, label, aad_kind, priority, cipher) in &pool_rows {
        assert_eq!(label, "default");
        assert_eq!(
            aad_kind, AAD_KIND_PROVIDER_UID,
            "a copied row keeps the AAD it was sealed with — re-sealing needs the master key, \
             which a SQL migration does not have"
        );
        assert_eq!(*priority, 0, "fill_first must pick the legacy key first");
        // The ciphertext is copied byte-for-byte, not re-encrypted.
        let expected = if *provider_id == 1 {
            &fixture.deepseek_cipher
        } else {
            &fixture.openrouter_cipher
        };
        assert_eq!(cipher, expected, "ciphertext must be byte-identical");
        assert!(uid.starts_with("legacy-"), "uid: {uid}");
    }

    let keyless_keys: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM provider_key WHERE provider_id = ?1")
            .bind(fixture.keyless_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(keyless_keys, 0, "a keyless provider gets no pool row");

    // --- (2) the keys still decrypt, with the OLD AAD ------------------------
    let master = MasterKey::parse(MASTER_KEY).expect("valid master key");
    for (provider_id, uid, _, aad_kind, _, cipher) in &pool_rows {
        let provider_uid =
            sqlx::query_scalar::<_, String>("SELECT uid FROM provider WHERE id = ?1")
                .bind(provider_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        let bound = crypto::aad_key(aad_kind, &provider_uid).expect("known aad_kind");
        let plaintext = crypto::open(&master, &bound, cipher)
            .expect("AC-1: the migrated key must decrypt without re-entering it");
        let expected = if *provider_id == 1 {
            KEY_DEEPSEEK
        } else {
            KEY_POOL
        };
        assert_eq!(String::from_utf8(plaintext).unwrap(), expected);
        // Opening it with the *new* kind (the key uid) must fail — that is the
        // proof the row really records which uid owns it.
        let wrong = crypto::aad_key(AAD_KIND_PROVIDER_KEY_UID, uid).unwrap();
        assert!(
            crypto::open(&master, &wrong, cipher).is_err(),
            "a legacy row must not open under the provider-key AAD"
        );
    }

    // --- (3) provider no longer holds a key ---------------------------------
    let provider_keys: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT name, api_key_cipher, api_key_last4, api_key_fingerprint FROM provider ORDER BY id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    for (name, cipher, last4, fingerprint) in provider_keys {
        assert_eq!(cipher, "", "B2: {name} must not keep the ciphertext");
        assert_eq!(last4, "", "B2: {name} must not keep last4");
        assert_eq!(fingerprint, "", "B2: {name} must not keep the fingerprint");
    }

    // --- (4) one target per alias, matching the old provider/model/prices ----
    let targets: Vec<AliasTarget> = sqlx::query_as(
        "SELECT a.alias, p.name AS provider, t.upstream_model, \
                    t.price_in_micro_per_mtok AS price_in, \
                    t.price_cached_in_micro_per_mtok AS price_cached_in, \
                    t.price_out_micro_per_mtok AS price_out, \
                    t.context_window, t.priority \
               FROM model_alias_target t \
               JOIN model_alias a ON a.id = t.model_alias_id \
               JOIN provider p ON p.id = t.provider_id \
              ORDER BY a.alias",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        targets,
        vec![
            AliasTarget {
                alias: "ds-flash".to_string(),
                provider: "deepseek".to_string(),
                upstream_model: "deepseek-chat".to_string(),
                price_in: 200_000,
                price_cached_in: Some(20_000),
                price_out: 800_000,
                context_window: Some(128_000),
                priority: 0,
            },
            AliasTarget {
                alias: "ds-pro".to_string(),
                provider: "openrouter".to_string(),
                upstream_model: "deepseek-v4-pro".to_string(),
                price_in: 800_000,
                price_cached_in: None,
                price_out: 1_600_000,
                context_window: Some(64_000),
                priority: 0,
            },
        ],
        "each alias keeps exactly its old provider, model and three prices"
    );

    // --- (5) the mirror columns are untouched by the backfill ---------------
    let alias_rows: Vec<(String, i64, String, i64, String, i64)> = sqlx::query_as(
        "SELECT alias, provider_id, upstream_model, price_out_micro_per_mtok, target_strategy, \
                sticky_limit FROM model_alias ORDER BY alias",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        alias_rows,
        vec![
            (
                "ds-flash".to_string(),
                1,
                "deepseek-chat".to_string(),
                800_000,
                "fallback".to_string(),
                1
            ),
            (
                "ds-pro".to_string(),
                2,
                "deepseek-v4-pro".to_string(),
                1_600_000,
                "fallback".to_string(),
                1
            ),
        ],
        "defaults: fallback + sticky_limit 1; mirror still points at the only target"
    );

    // --- (6) usage history is intact and gains the documented defaults ------
    let usage: Vec<(String, i64, i64, Option<i64>)> = sqlx::query_as(
        "SELECT outcome, status_code, attempt_count, provider_key_id \
           FROM usage_log ORDER BY id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(usage.len(), 5, "no usage row may be lost");
    for (_, _, attempt_count, provider_key_id) in &usage {
        assert_eq!(*attempt_count, 1, "history had no retries");
        assert_eq!(*provider_key_id, None, "the key is unknown for old rows");
    }
    assert_eq!(usage[3].0, "upstream_error", "outcomes are preserved");

    // --- (7) FK graph intact, still enforced --------------------------------
    let violations: Vec<(String, i64, String, i64)> = sqlx::query_as("PRAGMA foreign_key_check")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!(violations.is_empty(), "foreign_key_check: {violations:?}");
    let fk_on: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(fk_on, 1, "FK must still be ON after the migration");

    // --- (8) the 0002 trigger is gone, the 0003 group is installed ----------
    let triggers: Vec<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'trigger' ORDER BY name")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(
        !triggers
            .iter()
            .any(|name| name.starts_with("provider_auth_kind")),
        "0003 replaces the 0002 triggers: {triggers:?}"
    );
    for expected in [
        "model_alias_mirror_del",
        "model_alias_mirror_ins",
        "model_alias_mirror_upd",
        "provider_bearer_needs_key",
        "provider_key_insert_guard",
        "provider_key_keep_one_live_del",
        "provider_key_keep_one_live_upd",
        "provider_no_inline_key_ins",
        "provider_no_inline_key_upd",
    ] {
        assert!(
            triggers.iter().any(|name| name == expected),
            "missing trigger {expected}: {triggers:?}"
        );
    }

    // --- (9) the new defaults are the documented ones ----------------------
    let (strategy, sticky) =
        sqlx::query_as::<_, (String, i64)>("SELECT key_strategy, key_sticky_limit FROM provider")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(strategy, "fill_first", "T8 keeps today's single key order");
    assert_eq!(sticky, 3);
}

// ---------------------------------------------------------------------------
// AC-2 — the triggers hold the invariants at the DB layer
// ---------------------------------------------------------------------------

#[tokio::test]
async fn migration_0003_triggers_refuse_the_three_broken_states() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0002(&dir.path().join("router.db")).await;
    let fixture = seed(&pool).await;
    apply_0003(&pool).await;

    // (i) disabling the last live key of a bearer provider.
    let disabled = sqlx::query("UPDATE provider_key SET enabled = 0 WHERE provider_id = 1")
        .execute(&pool)
        .await;
    let err = disabled.expect_err("B1: the last live key cannot be disabled");
    assert!(
        err.to_string().contains("key cuối cùng"),
        "the message says which rule broke: {err}"
    );

    // …and archiving it is refused the same way.
    let archived = sqlx::query("UPDATE provider_key SET archived_at = 1 WHERE provider_id = 1")
        .execute(&pool)
        .await;
    assert!(
        archived.is_err(),
        "B1: the last live key cannot be archived either"
    );

    // …and deleting it.
    let deleted = sqlx::query("DELETE FROM provider_key WHERE provider_id = 1")
        .execute(&pool)
        .await;
    assert!(deleted.is_err(), "B1: the last live key cannot be deleted");

    // A second key makes both operations legal — the guard counts siblings.
    sqlx::query(
        "INSERT INTO provider_key (uid, provider_id, label, api_key_cipher, api_key_last4, \
            api_key_fingerprint, priority, created_at, updated_at) \
         VALUES ('second', 1, 'team', 'v1:BBBB', '1d8e', 'fp-second', 10, 2, 2)",
    )
    .execute(&pool)
    .await
    .expect("a second key is legal");
    sqlx::query("UPDATE provider_key SET enabled = 0 WHERE uid = 'second'")
        .execute(&pool)
        .await
        .expect("a pool of 2 can lose one key");

    // (ii) writing a key back into `provider` — both INSERT and UPDATE.
    let write_back = sqlx::query("UPDATE provider SET api_key_cipher = 'v1:ZZZZ' WHERE id = 2")
        .execute(&pool)
        .await;
    let err = write_back.expect_err("B2: provider must never hold a cipher again");
    assert!(
        err.to_string().contains("key thuộc bảng provider_key"),
        "{err}"
    );

    let inline_insert = sqlx::query(
        "INSERT INTO provider (uid, name, display_name, base_url, auth_kind, api_key_cipher, \
            api_key_last4, api_key_fingerprint, extra_headers_json, enabled, created_at, updated_at) \
         VALUES ('inline', 'inline', 'Inline', 'https://example.test/v1', 'bearer', 'v1:AAAA', \
            '9f2c', 'fp', '{}', 1, 1, 1)",
    )
    .execute(&pool)
    .await;
    assert!(
        inline_insert.is_err(),
        "B2: a new provider row cannot carry a key inline"
    );

    // (iii) adding a live key to an `auth_kind='none'` provider.
    let key_on_keyless = sqlx::query(
        "INSERT INTO provider_key (uid, provider_id, label, api_key_cipher, api_key_last4, \
            api_key_fingerprint, created_at, updated_at) \
         VALUES ('nope', ?1, 'x', 'v1:CCCC', 'abcd', 'fp-x', 1, 1)",
    )
    .bind(fixture.keyless_id)
    .execute(&pool)
    .await;
    let err = key_on_keyless.expect_err("B1: a keyless provider cannot own a live key");
    assert!(err.to_string().contains("auth_kind=none"), "{err}");

    // Flipping to bearer without a key is the mirror-image dead state.
    let to_bearer = sqlx::query("UPDATE provider SET auth_kind = 'bearer' WHERE id = ?1")
        .bind(fixture.keyless_id)
        .execute(&pool)
        .await;
    assert!(
        to_bearer.is_err(),
        "B1: bearer with no key is refused at the DB layer"
    );

    // The documented way out of `none` still works: a sleeping key, then flip,
    // then enable — all inside one transaction.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO provider_key (uid, provider_id, label, api_key_cipher, api_key_last4, \
            api_key_fingerprint, enabled, created_at, updated_at) \
         VALUES ('promote', ?1, 'x', 'v1:DDDD', 'abcd', 'fp-promote', 0, 1, 1)",
    )
    .bind(fixture.keyless_id)
    .execute(&mut *tx)
    .await
    .expect("a sleeping key is the ticket out of 'none'");
    sqlx::query("UPDATE provider SET auth_kind = 'bearer' WHERE id = ?1")
        .bind(fixture.keyless_id)
        .execute(&mut *tx)
        .await
        .expect("bearer is legal once a key row exists");
    sqlx::query("UPDATE provider_key SET enabled = 1 WHERE uid = 'promote'")
        .execute(&mut *tx)
        .await
        .expect("enabling the ticket key completes the switch");
    tx.commit().await.expect("commit");

    let kind: String = sqlx::query_scalar("SELECT auth_kind FROM provider WHERE id = ?1")
        .bind(fixture.keyless_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(kind, "bearer", "the promotion stuck");
}

/// AC-2, fourth bullet: the `model_alias` mirror follows the smallest live target.
#[tokio::test]
async fn migration_0003_mirror_follows_the_smallest_live_target() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0002(&dir.path().join("router.db")).await;
    seed(&pool).await;
    apply_0003(&pool).await;

    let mirror = |pool: SqlitePool| async move {
        sqlx::query_as::<_, (i64, String, i64, Option<i64>)>(
            "SELECT provider_id, upstream_model, price_out_micro_per_mtok, context_window \
               FROM model_alias WHERE alias = 'ds-flash'",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };

    assert_eq!(
        mirror(pool.clone()).await,
        (1, "deepseek-chat".to_string(), 800_000, Some(128_000)),
        "the backfilled target is the mirror"
    );

    // A target with a smaller priority wins the mirror.
    sqlx::query(
        "INSERT INTO model_alias_target (model_alias_id, provider_id, upstream_model, priority, \
            price_in_micro_per_mtok, price_cached_in_micro_per_mtok, price_out_micro_per_mtok, \
            context_window, created_at, updated_at) \
         VALUES (1, 2, 'deepseek-v4-pro', -1, 1, 1, 2, 1, 9, 9)",
    )
    .execute(&pool)
    .await
    .expect("a second target is legal");
    assert_eq!(
        mirror(pool.clone()).await,
        (2, "deepseek-v4-pro".to_string(), 2, Some(1)),
        "the mirror follows (priority, id)"
    );

    // Archiving it hands the mirror back to the remaining target.
    sqlx::query(
        "UPDATE model_alias_target SET archived_at = 10 \
          WHERE model_alias_id = 1 AND priority = -1",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        mirror(pool.clone()).await,
        (1, "deepseek-chat".to_string(), 800_000, Some(128_000)),
        "archive restores the previous mirror"
    );

    // With no live target left the mirror keeps its last value (an alias with 0
    // targets is treated as unconfigured by `/v1/models` and the proxy — T9/T10).
    sqlx::query("UPDATE model_alias_target SET archived_at = 11 WHERE model_alias_id = 1")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        mirror(pool.clone()).await,
        (1, "deepseek-chat".to_string(), 800_000, Some(128_000)),
        "the mirror is never nulled by archiving the last target"
    );

    // Changing a price on the winner updates the mirror too. Alias 2 already owns
    // the backfilled target for this `(provider, model)` pair — `ux_mat_triple`
    // refuses a duplicate — so the edit targets the backfilled row.
    sqlx::query(
        "UPDATE model_alias_target SET price_out_micro_per_mtok = 999, updated_at = 12 \
          WHERE model_alias_id = 2",
    )
    .execute(&pool)
    .await
    .unwrap();
    let price: i64 = sqlx::query_scalar(
        "SELECT price_out_micro_per_mtok FROM model_alias WHERE alias = 'ds-pro'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(price, 999, "price edits on the winner reach the mirror");
}

/// AC-3 at the DB layer: the same key cannot be loaded into one provider twice.
#[tokio::test]
async fn migration_0003_rejects_a_duplicate_fingerprint_within_one_provider() {
    let dir = tempfile::TempDir::new().unwrap();
    let pool = pool_at_0002(&dir.path().join("router.db")).await;
    seed(&pool).await;
    apply_0003(&pool).await;

    let fingerprint = crypto::blake3_hex(KEY_DEEPSEEK);
    let duplicate = sqlx::query(
        "INSERT INTO provider_key (uid, provider_id, label, api_key_cipher, api_key_last4, \
            api_key_fingerprint, priority, created_at, updated_at) \
         VALUES ('dup', 1, 'copy', 'v1:DDDD', '7d3e', ?1, 20, 1, 1)",
    )
    .bind(&fingerprint)
    .execute(&pool)
    .await;
    let err = duplicate.expect_err("the same key twice in one pool must be refused");
    assert!(err.to_string().to_lowercase().contains("unique"), "{err}");

    // Another provider may hold the same key: the index is per provider.
    sqlx::query(
        "INSERT INTO provider_key (uid, provider_id, label, api_key_cipher, api_key_last4, \
            api_key_fingerprint, created_at, updated_at) \
         VALUES ('other', 2, 'same-key-different-provider', 'v1:EEEE', '7d3e', ?1, 1, 1)",
    )
    .bind(&fingerprint)
    .execute(&pool)
    .await
    .expect("the fingerprint index is scoped to the provider");

    // A third live key makes the pool survivable, so one row can be archived —
    // and archiving a live row with this fingerprint frees it for reuse. (Its
    // fingerprint is changed first: the row that held the duplicate was refused
    // outright, so the index still has no live row to free.)
    sqlx::query(
        "INSERT INTO provider_key (uid, provider_id, label, api_key_cipher, api_key_last4, \
            api_key_fingerprint, priority, created_at, updated_at) \
         VALUES ('spare', 1, 'spare', 'v1:GGGG', 'a1b2', 'fp-spare', 10, 1, 1)",
    )
    .execute(&pool)
    .await
    .expect("a third key");
    sqlx::query(
        "UPDATE provider_key SET api_key_fingerprint = 'fp-used', archived_at = 5 \
                  WHERE provider_id = 1 AND priority = 0",
    )
    .execute(&pool)
    .await
    .expect("archiving is allowed while a second live key exists");
    sqlx::query(
        "INSERT INTO provider_key (uid, provider_id, label, api_key_cipher, api_key_last4, \
            api_key_fingerprint, priority, created_at, updated_at) \
         VALUES ('reloaded', 1, 'reloaded', 'v1:FFFF', '7d3e', ?1, 30, 1, 1)",
    )
    .bind(&fingerprint)
    .execute(&pool)
    .await
    .expect("the partial index only covers live rows");
}

// ---------------------------------------------------------------------------
// AC-1 (second boot) + AC-5 (the snapshot)
// ---------------------------------------------------------------------------

/// The **real** `sqlx::migrate!` migrator of this crate, so the boot path is
/// exercised end to end — but only for the versions given. Everything up to
/// `through` is applied by the same machinery production uses (same checksums,
/// same transaction handling); `0003` is the variable under test.
fn migrator_through(through: i64) -> sqlx::migrate::Migrator {
    let mut migrator = llm_router::db::migrator();
    let kept: Vec<sqlx::migrate::Migration> = migrator
        .iter()
        .filter(|migration| migration.version <= through)
        .cloned()
        .collect();
    migrator.migrations = kept.into();
    migrator
}

/// Rewind a database to the previous release: drop the `0003` bookkeeping row and
/// re-apply the two migrations of `0003`'s "before" shape… which is exactly what
/// the snapshot is for, so the test does it the honest way instead: rebuild from
/// scratch through `0002` with the shipped migrator, then restore the data.
async fn boot_through_0002(path: &Path) -> SqlitePool {
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect(&format!("sqlite://{}?mode=rwc", path.display()))
        .await
        .expect("opens the pool");
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&pool)
        .await
        .unwrap();
    migrator_through(2)
        .run(&pool)
        .await
        .expect("applies 0001+0002 through the real migrator");
    pool
}

/// Boot the real `sqlx::migrate!` path twice on a database that is **not** empty,
/// which is the only shape that exercises the snapshot.
#[tokio::test]
async fn boot_on_an_existing_volume_snapshots_once_and_migrates_twice() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("router.db");

    // Start life on the previous release, with data.
    {
        let pool = boot_through_0002(&path).await;
        seed(&pool).await;
        assert_eq!(db::applied_migrations(&pool).await.unwrap(), vec![1, 2]);
        pool.close().await;
    }

    // First boot with 0003 available: it must snapshot before migrating. The
    // migration list is the **embedded** one, not a literal: `0004` (HYP-406) now
    // ships after it, and this test is about the snapshot, not about how many
    // migrations exist.
    let pool = db::open_and_migrate(&path).await.expect("first boot");
    assert_eq!(
        db::applied_migrations(&pool).await.unwrap(),
        db::embedded_migration_versions()
    );
    db::close(pool, std::time::Duration::from_secs(5)).await;

    let backup_dir = dir.path().join("backup");
    // `0004` is also in `SNAPSHOT_MIGRATIONS`, so the same boot snapshots both
    // versions; this test only asserts on 0003, which is what it is about.
    assert_eq!(
        db::snapshots(&backup_dir, 4).len(),
        1,
        "0004 cũng phải có snapshot trước khi migrate (HYP-406 AC-6)"
    );
    let first = db::snapshots(&backup_dir, 3);
    assert_eq!(
        first.len(),
        1,
        "AC-5: boot on an un-migrated volume writes /data/backup/pre-migrate-0003-*.db — found {first:?}"
    );

    // The snapshot is a real, openable database in the *previous* shape: that is
    // what makes rollback possible.
    let snapshot_pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&format!("sqlite://{}", first[0].display()))
        .await
        .expect("the snapshot opens");
    let version: Vec<i64> =
        sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY version")
            .fetch_all(&snapshot_pool)
            .await
            .unwrap();
    assert_eq!(version, vec![1, 2], "the snapshot is pre-0003");
    let cipher: String = sqlx::query_scalar("SELECT api_key_cipher FROM provider WHERE id = 1")
        .fetch_one(&snapshot_pool)
        .await
        .unwrap();
    assert!(
        cipher.starts_with("v1:"),
        "the snapshot still holds the key — this is the rollback path (§7.4)"
    );
    snapshot_pool.close().await;

    // Second boot: nothing pending, so nothing is written.
    let pool = db::open_and_migrate(&path).await.expect("second boot");
    assert_eq!(
        db::applied_migrations(&pool).await.unwrap(),
        db::embedded_migration_versions(),
        "AC-1: booting twice is a no-op"
    );
    db::close(pool, std::time::Duration::from_secs(5)).await;
    assert_eq!(
        db::snapshots(&backup_dir, 3).len(),
        1,
        "AC-5: a second boot must not write another snapshot"
    );

    // A fresh volume has nothing to lose, so it must not litter a backup
    // directory either.
    let fresh_dir = tempfile::TempDir::new().unwrap();
    let fresh_path = fresh_dir.path().join("router.db");
    let pool = db::open_and_migrate(&fresh_path).await.expect("fresh boot");
    db::close(pool, std::time::Duration::from_secs(5)).await;
    assert!(
        !fresh_dir.path().join("backup").exists(),
        "a brand-new database must not produce a snapshot"
    );
}

/// Only the last two snapshots of one migration are kept (`§7.4`).
#[tokio::test]
async fn snapshots_are_pruned_to_the_newest_two() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("router.db");
    let pool = pool_at_0002(&path).await;
    seed(&pool).await;

    let backup_dir = dir.path().join("backup");
    // Three snapshots of 0003 written at three distinct times — exactly what
    // three boots with a pending migration would leave behind if the prune were
    // missing.
    // 2023-11-14T22:13:20Z, 22:15:00Z, 22:16:40Z.
    for stamp in [1_700_000_000_000i64, 1_700_000_100_000, 1_700_000_200_000] {
        db::snapshot_before_migration(&pool, &path, 3, stamp)
            .await
            .expect("snapshot");
    }
    let kept = db::snapshots(&backup_dir, 3);
    assert_eq!(kept.len(), 2, "kept: {kept:?}");
    let newest = kept
        .last()
        .unwrap()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    assert!(
        newest.contains("20231114T221640"),
        "the newest snapshot survives: {newest}"
    );
    let oldest = kept
        .first()
        .unwrap()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    assert!(
        oldest.contains("20231114T221500"),
        "the oldest of the three was pruned: {oldest}"
    );

    // A snapshot of another version is not touched by the prune.
    db::snapshot_before_migration(&pool, &path, 4, 1_700_000_300_000)
        .await
        .expect("snapshot of version 4");
    assert_eq!(db::snapshots(&backup_dir, 3).len(), 2);
    assert_eq!(db::snapshots(&backup_dir, 4).len(), 1);
    pool.close().await;
}

/// Two snapshots in the same second must not collide on the timestamp name
/// (`VACUUM INTO` refuses an existing target → boot used to exit 1), and the
/// suffixed name must still sort after the plain one so prune keeps the newest.
#[tokio::test]
async fn snapshots_in_the_same_second_get_distinct_sortable_names() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("router.db");
    let pool = pool_at_0002(&path).await;
    seed(&pool).await;

    let backup_dir = dir.path().join("backup");
    const NOW_MS: i64 = 1_700_000_000_000;

    db::snapshot_before_migration(&pool, &path, 3, NOW_MS)
        .await
        .expect("first snapshot in the second");
    db::snapshot_before_migration(&pool, &path, 3, NOW_MS)
        .await
        .expect("second snapshot in the same second must not collide");

    let kept = db::snapshots(&backup_dir, 3);
    assert_eq!(kept.len(), 2, "kept: {kept:?}");
    let names: Vec<String> = kept
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    assert!(
        names
            .iter()
            .all(|n| n.starts_with("pre-migrate-0003-") && n.ends_with(".db")),
        "both snapshots keep the prefix: {names:?}"
    );
    assert!(names[0] < names[1], "second sorts after first: {names:?}");
    assert!(
        names.iter().all(|n| n.contains("20231114T221320")),
        "same stamp for both: {names:?}"
    );

    // A third in the same second is fine too, and prune keeps the newest two.
    db::snapshot_before_migration(&pool, &path, 3, NOW_MS)
        .await
        .expect("third snapshot in the same second");
    let kept = db::snapshots(&backup_dir, 3);
    assert_eq!(kept.len(), 2, "kept: {kept:?}");
    let third_names: Vec<String> = kept
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    assert_eq!(
        third_names[0], names[1],
        "oldest of three pruned: {third_names:?}"
    );
    assert!(
        third_names[1].ends_with("_02.db"),
        "third sorts after the previous two: {third_names:?}"
    );
    pool.close().await;
}
