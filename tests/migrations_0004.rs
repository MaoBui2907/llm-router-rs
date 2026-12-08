//! `migrations/0004_provider_preset_merge.sql` + `src/db/reconcile.rs` against a
//! **production-shaped** database (HYP-406 AC-1…AC-6).
//!
//! Why this file exists: `0004` merges duplicate `provider` rows for one preset.
//! The failure that matters is not "the rows are still there" — it is **silent
//! data loss**: a key that worked yesterday no longer decrypts, an alias points at
//! an archived row, or `usage_log` loses rows/cost because a hard delete looked
//! convenient. So the fixture below is a deployment that ran before stage 1:
//! two `openrouter` rows under different names (the UI only blocked *identical*
//! names), keys sealed both ways (`aad_kind` `provider_uid` and
//! `provider_key_uid`), sealed static headers on both rows, one alias pointing at
//! the second row, and usage rows carrying `provider_key_id` for both.
//!
//! Everything is checked by reading the resulting database, not by asserting that
//! the SQL ran.

use std::path::Path;

use llm_router::crypto::{self, AAD_KIND_PROVIDER_KEY_UID, AAD_KIND_PROVIDER_UID};
use llm_router::db;
use llm_router::MasterKey;
use sqlx::sqlite::SqlitePoolOptions;
use sqlx::{Connection, SqliteConnection, SqlitePool};

const INIT: &str = include_str!("../migrations/0001_init.sql");
const M0002: &str = include_str!("../migrations/0002_provider_auth_kind.sql");
const M0003: &str = include_str!("../migrations/0003_provider_keys.sql");
const M0004: &str = include_str!("../migrations/0004_provider_preset_merge.sql");

/// Fixture only; never a real credential.
const MASTER_KEY: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";

const KEY_ROUTER_A: &str = "sk-openrouter-FIXTURE-AAAA-1111";
const KEY_ROUTER_B: &str = "sk-openrouter-FIXTURE-BBBB-2222";
/// Same credential as `KEY_ROUTER_A`, loaded into the second row by hand — the one
/// case where merging two live rows collides on `ux_provider_key_fingerprint`.
const KEY_ROUTER_DUP: &str = "sk-openrouter-FIXTURE-AAAA-1111";
const KEY_DEEPSEEK: &str = "sk-deepseek-FIXTURE-CCCC-3333";
/// A second, distinct credential on the row that gets merged, created with
/// `aad_kind='provider_key_uid'` (the post-`0003` shape) so the test covers both
/// AAD kinds surviving the merge.
const KEY_ROUTER_B2: &str = "sk-openrouter-FIXTURE-DDDD-4444";

/// The state a deployment is in **before** `0004`: `0001`–`0003` applied.
async fn pool_at_0003(path: &Path) -> SqlitePool {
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
    conn.close().await.unwrap();

    SqlitePoolOptions::new()
        .max_connections(4)
        .connect(&format!("sqlite://{}", path.display()))
        .await
        .expect("opens the pool")
}

/// Apply `0004` exactly the way `sqlx::migrate!` does: **one** transaction, FK on.
async fn apply_0004(pool: &SqlitePool) {
    let mut conn = pool.acquire().await.expect("acquire");
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *conn)
        .await
        .unwrap();
    let outcome = sqlx::raw_sql(M0004).execute(&mut *conn).await;
    match outcome {
        Ok(_) => {
            sqlx::query("COMMIT").execute(&mut *conn).await.unwrap();
        }
        Err(error) => {
            let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
            panic!("0004 must apply inside one transaction: {error}");
        }
    }
}

#[derive(Debug, Default)]
struct Fixture {
    /// Live `openrouter` row that survives (smallest id).
    keep_id: i64,
    /// Live `openrouter` row merged into `keep_id`.
    drop_id: i64,
    deepseek_id: i64,
    /// `provider_key` ids, for the `usage_log.provider_key_id` assertion.
    key_a: i64,
    key_b: i64,
    key_deepseek: i64,
    /// Sealed header values, kept to prove they are not lost and not readable
    /// from the surviving provider's uid without re-sealing.
    drop_header_cipher: String,
    keep_header_cipher: String,
}

/// Production-shaped fixture: two `openrouter` rows, distinct names, same
/// `base_url`, keys sealed both ways, sealed headers on both, one alias on the
/// merged row, usage rows on both.
async fn seed(pool: &SqlitePool) -> Fixture {
    let master = MasterKey::parse(MASTER_KEY).expect("valid master key");
    let now = 1_700_000_000_000i64;
    let mut fixture = Fixture::default();

    // Row 1 — the survivor: name == preset slug, one legacy key (`provider_uid`),
    // one sealed header.
    let uid_a = uuid::Uuid::now_v7().to_string();
    let keep_header_plain = "https://router.example";
    let keep_header_cipher = crypto::seal(
        &master,
        &crypto::aad_header(&uid_a, "HTTP-Referer"),
        keep_header_plain.as_bytes(),
    )
    .unwrap();
    let keep_json = serde_json::json!({ "HTTP-Referer": keep_header_cipher.clone() }).to_string();

    fixture.keep_id = insert_provider(
        pool,
        &uid_a,
        "openrouter",
        "OpenRouter",
        "https://openrouter.ai/api/v1",
        "bearer",
        &keep_json,
        now,
    )
    .await;

    // Row 2 — the row the old UI created next: a **different** name for the same
    // upstream (`ux_provider_name_live` only blocks identical names), its own uid,
    // its own key and its own sealed header.
    let uid_b = uuid::Uuid::now_v7().to_string();
    let drop_header_plain = "llm-router-fleet";
    let drop_header_cipher = crypto::seal(
        &master,
        &crypto::aad_header(&uid_b, "X-Title"),
        drop_header_plain.as_bytes(),
    )
    .unwrap();
    let drop_json = serde_json::json!({ "X-Title": drop_header_cipher.clone() }).to_string();

    fixture.drop_id = insert_provider(
        pool,
        &uid_b,
        "openrouter-2",
        "OpenRouter (second)",
        "https://openrouter.ai/api/v1",
        "bearer",
        &drop_json,
        now + 1,
    )
    .await;
    fixture.drop_header_cipher = drop_header_cipher;
    fixture.keep_header_cipher = keep_header_cipher;

    // A third provider that must be untouched: DeepSeek with its own legacy key.
    let uid_c = uuid::Uuid::now_v7().to_string();
    fixture.deepseek_id = insert_provider(
        pool,
        &uid_c,
        "deepseek",
        "DeepSeek API",
        "https://api.deepseek.com/v1",
        "bearer",
        "{}",
        now + 2,
    )
    .await;

    // Keys: row 1 and DeepSeek carry `aad_kind='provider_uid'` (the legacy shape
    // `0003` backfilled); row 2 carries both a `provider_uid` key and a
    // `provider_key_uid` key, plus a duplicate of row 1's credential.
    fixture.key_a = insert_key(
        pool,
        "k-router-a",
        fixture.keep_id,
        "personal",
        &master,
        &uid_a,
        AAD_KIND_PROVIDER_UID,
        KEY_ROUTER_A,
        now,
    )
    .await;
    fixture.key_b = insert_key(
        pool,
        "k-router-b",
        fixture.drop_id,
        "team",
        &master,
        &uid_b,
        AAD_KIND_PROVIDER_UID,
        KEY_ROUTER_B,
        now + 1,
    )
    .await;
    // The second row's own-uid key (created after `0003` by the dashboard).
    insert_key(
        pool,
        "k-router-b2",
        fixture.drop_id,
        "own-uid",
        &master,
        "k-router-b2",
        AAD_KIND_PROVIDER_KEY_UID,
        KEY_ROUTER_B2,
        now + 2,
    )
    .await;
    // The same credential as row 1, in the row being merged away.
    insert_key(
        pool,
        "k-router-dup",
        fixture.drop_id,
        "duplicate",
        &master,
        &uid_b,
        AAD_KIND_PROVIDER_UID,
        KEY_ROUTER_DUP,
        now + 3,
    )
    .await;
    fixture.key_deepseek = insert_key(
        pool,
        "k-deepseek",
        fixture.deepseek_id,
        "default",
        &master,
        &uid_c,
        AAD_KIND_PROVIDER_UID,
        KEY_DEEPSEEK,
        now + 4,
    )
    .await;

    // One alias on the row that disappears — the alias must survive and point at
    // the survivor.
    sqlx::query(
        "INSERT INTO model_alias (alias, provider_id, upstream_model, price_in_micro_per_mtok, \
            price_cached_in_micro_per_mtok, price_out_micro_per_mtok, context_window, \
            created_at, updated_at) \
         VALUES ('or-gpt', ?1, 'openai/gpt-x', 300, 30, 600, 128000, ?2, ?2)",
    )
    .bind(fixture.drop_id)
    .bind(now)
    .execute(pool)
    .await
    .expect("seeds an alias on the merged row");
    let alias_id: i64 = sqlx::query_scalar("SELECT id FROM model_alias WHERE alias = 'or-gpt'")
        .fetch_one(pool)
        .await
        .unwrap();

    // Two targets for that alias: one on each duplicate row, so the merge collides
    // on `ux_mat_triple` and the migration must dedupe, not abort.
    for (provider_id, model, price) in [
        (fixture.drop_id, "openai/gpt-x", 300i64),
        (fixture.keep_id, "openai/gpt-x", 300),
    ] {
        sqlx::query(
            "INSERT INTO model_alias_target (model_alias_id, provider_id, upstream_model, \
                price_in_micro_per_mtok, price_cached_in_micro_per_mtok, \
                price_out_micro_per_mtok, context_window, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, 30, 600, 128000, ?5, ?5)",
        )
        .bind(alias_id)
        .bind(provider_id)
        .bind(model)
        .bind(price)
        .bind(now)
        .execute(pool)
        .await
        .expect("seeds a target");
    }

    // Usage history: 3 rows, one per key, cost in micro-USD. `provider_key_id` must
    // survive the merge for every one of them.
    for (index, (provider_id, key_id, cost)) in [
        (fixture.keep_id, fixture.key_a, 1_500i64),
        (fixture.drop_id, fixture.key_b, 2_500),
        (fixture.deepseek_id, fixture.key_deepseek, 7_000),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            "INSERT INTO usage_log (request_id, ts, provider_id, provider_name, alias, \
                status_code, outcome, prompt_tokens, completion_tokens, cost_micro_usd, \
                provider_key_id, provider_key_hint, usage_source, created_at) \
             VALUES (?1, ?2, ?3, 'openrouter', 'or-gpt', 200, 'ok', 1000, 200, ?4, ?5, \
                '1111', 'upstream', ?2)",
        )
        .bind(format!("0193f0a2-0000-7000-8000-{:012}", index))
        .bind(now + index as i64)
        .bind(provider_id)
        .bind(cost)
        .bind(key_id)
        .execute(pool)
        .await
        .expect("seeds a usage row");
    }

    fixture
}

#[allow(clippy::too_many_arguments)]
async fn insert_provider(
    pool: &SqlitePool,
    uid: &str,
    name: &str,
    display_name: &str,
    base_url: &str,
    auth_kind: &str,
    extra_headers_json: &str,
    now: i64,
) -> i64 {
    let done = sqlx::query(
        "INSERT INTO provider (uid, name, display_name, base_url, auth_kind, api_key_cipher, \
            api_key_last4, api_key_fingerprint, extra_headers_json, enabled, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, '', '', '', ?6, 1, ?7, ?7)",
    )
    .bind(uid)
    .bind(name)
    .bind(display_name)
    .bind(base_url)
    .bind(auth_kind)
    .bind(extra_headers_json)
    .bind(now)
    .execute(pool)
    .await
    .expect("seeds a provider");
    // Not `SELECT last_insert_rowid()`: that value is per **connection**, and a
    // pool may hand the SELECT to a different one than the INSERT.
    done.last_insert_rowid()
}

#[allow(clippy::too_many_arguments)]
async fn insert_key(
    pool: &SqlitePool,
    uid: &str,
    provider_id: i64,
    label: &str,
    master: &MasterKey,
    aad_uid: &str,
    aad_kind: &str,
    plaintext: &str,
    now: i64,
) -> i64 {
    let aad = crypto::aad(aad_uid, "api_key");
    let cipher = crypto::seal(master, &aad, plaintext.as_bytes()).expect("seals the key");
    let last4: String = plaintext
        .chars()
        .skip(plaintext.chars().count() - 4)
        .collect();
    let done = sqlx::query(
        "INSERT INTO provider_key (uid, provider_id, label, api_key_cipher, api_key_last4, \
            api_key_fingerprint, aad_kind, priority, enabled, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, 1, ?8, ?8)",
    )
    .bind(uid)
    .bind(provider_id)
    .bind(label)
    .bind(&cipher)
    .bind(&last4)
    .bind(crypto::blake3_hex(plaintext))
    .bind(aad_kind)
    .bind(now)
    .execute(pool)
    .await
    .expect("seeds a provider_key");
    done.last_insert_rowid()
}

/// Snapshot of what must be preserved, taken **before** migrating.
#[derive(Debug, PartialEq, Eq)]
struct Snapshot {
    keys: i64,
    aliases: i64,
    usage_rows: i64,
    total_cost: i64,
    usage_with_key: i64,
}

async fn snapshot(pool: &SqlitePool) -> Snapshot {
    Snapshot {
        keys: sqlx::query_scalar("SELECT COUNT(*) FROM provider_key")
            .fetch_one(pool)
            .await
            .unwrap(),
        aliases: sqlx::query_scalar("SELECT COUNT(*) FROM model_alias")
            .fetch_one(pool)
            .await
            .unwrap(),
        usage_rows: sqlx::query_scalar("SELECT COUNT(*) FROM usage_log")
            .fetch_one(pool)
            .await
            .unwrap(),
        total_cost: sqlx::query_scalar("SELECT SUM(cost_micro_usd) FROM usage_log")
            .fetch_one(pool)
            .await
            .unwrap(),
        usage_with_key: sqlx::query_scalar(
            "SELECT COUNT(*) FROM usage_log WHERE provider_key_id IS NOT NULL",
        )
        .fetch_one(pool)
        .await
        .unwrap(),
    }
}

fn master() -> MasterKey {
    MasterKey::parse(MASTER_KEY).expect("valid fixture master key")
}

/// Boot through the **real** `sqlx::migrate!` migrator, so checksums and the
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

async fn boot_through_0003(path: &Path) -> SqlitePool {
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect(&format!("sqlite://{}?mode=rwc", path.display()))
        .await
        .expect("opens the pool");
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&pool)
        .await
        .unwrap();
    migrator_through(3)
        .run(&pool)
        .await
        .expect("applies 0001-0003 through the real migrator");
    pool
}

// ---------------------------------------------------------------------------
// AC-1 + AC-3 + AC-4: one live row per preset, nothing lost, nothing deleted
// ---------------------------------------------------------------------------

#[tokio::test]
async fn migration_0004_merges_duplicate_preset_rows_without_losing_data() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("router.db");
    let pool = pool_at_0003(&path).await;
    let fixture = seed(&pool).await;
    let before = snapshot(&pool).await;

    apply_0004(&pool).await;

    // --- AC-1: exactly one live `openrouter` row. -------------------------
    let live_openrouter: Vec<(i64, String, Option<String>, String)> = sqlx::query_as(
        "SELECT id, name, preset_slug, auth_kind FROM provider \
          WHERE preset_slug = 'openrouter' AND archived_at IS NULL",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        live_openrouter.len(),
        1,
        "AC-1: một preset chỉ còn một row live, thấy {:?}",
        live_openrouter
    );
    assert_eq!(
        live_openrouter[0].0, fixture.keep_id,
        "row giữ = id nhỏ nhất"
    );
    assert_eq!(live_openrouter[0].2.as_deref(), Some("openrouter"));

    // --- AC-1: every key still exists, none deleted. ----------------------
    let keys_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM provider_key")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        keys_after, before.keys,
        "AC-1: không mất key nào — kể cả key trùng credential (archive, không delete)"
    );

    // The duplicate credential is archived, not deleted, and stays queryable.
    let dup_archived: Option<i64> =
        sqlx::query_scalar("SELECT archived_at FROM provider_key WHERE uid = 'k-router-dup'")
            .fetch_optional(&pool)
            .await
            .unwrap()
            .flatten();
    assert!(
        dup_archived.is_some(),
        "AC-3: key trùng fingerprint bị archive (không hard delete)"
    );

    // --- AC-1: the alias is alive and points at the survivor. -------------
    let alias_provider: i64 =
        sqlx::query_scalar("SELECT provider_id FROM model_alias WHERE alias = 'or-gpt'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        alias_provider, fixture.keep_id,
        "AC-1: alias trỏ row bị gộp phải được re-point sang row giữ"
    );
    let targets_live: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM model_alias_target t \
           JOIN model_alias a ON a.id = t.model_alias_id \
          WHERE a.alias = 'or-gpt' AND t.archived_at IS NULL",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        targets_live, 1,
        "AC-1: hai target trùng (alias, provider, model) sau gộp ⇒ đúng 1 target live"
    );

    // --- AC-1: usage_log keeps every row, every key reference, total cost. --
    let after = snapshot(&pool).await;
    assert_eq!(
        after.usage_rows, before.usage_rows,
        "AC-1: usage_log nguyên số dòng"
    );
    assert_eq!(
        after.total_cost, before.total_cost,
        "AC-1: tổng cost không đổi — không dòng nào bị xoá/ghi lại"
    );
    assert_eq!(
        after.usage_with_key, before.usage_with_key,
        "AC-1: không dòng usage nào bị NULL thêm ở provider_key_id"
    );
    assert_eq!(after.aliases, before.aliases, "AC-1: alias nguyên số dòng");

    // The usage rows that pointed at the merged provider now point at the
    // survivor, and their key ids are untouched.
    let usage_providers: Vec<i64> =
        sqlx::query_scalar("SELECT provider_id FROM usage_log ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(
        !usage_providers.contains(&fixture.drop_id),
        "AC-1: usage không còn trỏ provider đã archive: {usage_providers:?}"
    );
    let key_ids: Vec<Option<i64>> =
        sqlx::query_scalar("SELECT provider_key_id FROM usage_log ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        key_ids,
        vec![
            Some(fixture.key_a),
            Some(fixture.key_b),
            Some(fixture.key_deepseek)
        ],
        "AC-1: provider_key_id của mọi dòng usage giữ nguyên"
    );

    // --- AC-3: the merged row is archived, not deleted. ------------------
    let (archived, merged_name, drop_auth): (Option<i64>, String, String) =
        sqlx::query_as("SELECT archived_at, name, auth_kind FROM provider WHERE id = ?1")
            .bind(fixture.drop_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        archived.is_some(),
        "AC-3: row bị gộp ở trạng thái archive để còn đường rollback"
    );
    assert_eq!(
        merged_name,
        format!("merged-{}-to-{}", fixture.drop_id, fixture.keep_id),
        "AC-3: name nhường unique và mang dấu migration cho bước reconcile"
    );
    assert_eq!(
        drop_auth, "none",
        "AC-3/B1: row đã archive không còn key live ⇒ auth_kind phải là 'none'"
    );

    // --- AC-4: preset_slug unique among live rows, NULL for custom. ------
    let preset_slug: Option<String> =
        sqlx::query_scalar("SELECT preset_slug FROM provider WHERE id = ?1")
            .bind(fixture.deepseek_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        preset_slug.as_deref(),
        Some("deepseek"),
        "AC-4: row deepseek nhận đúng preset_slug"
    );

    // The partial unique index really blocks a second live row for a preset.
    let clash = sqlx::query(
        "INSERT INTO provider (uid, name, display_name, base_url, auth_kind, api_key_cipher, \
            api_key_last4, api_key_fingerprint, extra_headers_json, enabled, created_at, \
            updated_at, preset_slug) \
         VALUES ('u-clash', 'openrouter-3', 'Third', 'https://openrouter.ai/api/v1', 'none', \
            '', '', '', '{}', 1, 1, 1, 'openrouter')",
    )
    .execute(&pool)
    .await;
    assert!(
        clash.is_err(),
        "AC-4: ux_provider_preset_live phải chặn row live thứ hai của cùng preset"
    );

    // ...but a custom upstream (preset_slug NULL) is still allowed, more than one.
    for name in ["my-vllm", "my-lmstudio"] {
        sqlx::query(
            "INSERT INTO provider (uid, name, display_name, base_url, auth_kind, \
                api_key_cipher, api_key_last4, api_key_fingerprint, extra_headers_json, \
                enabled, created_at, updated_at) \
             VALUES (?1, ?2, 'Custom', 'https://custom.example/v1', 'none', '', '', '', '{}', \
                1, 1, 1)",
        )
        .bind(format!("u-{name}"))
        .bind(name)
        .execute(&pool)
        .await
        .expect("upstream tự nhập (preset_slug NULL) vẫn tạo được nhiều row");
    }

    // Schema is intact: no temporary table left behind, FK graph clean.
    let tables = db::tables(&pool).await.unwrap();
    assert!(
        !tables.iter().any(|t| t.starts_with("_m0004")),
        "bảng tạm của migration phải bị dọn: {tables:?}"
    );
    let fk_violations: Vec<(String, i64, String, i64)> = sqlx::query_as("PRAGMA foreign_key_check")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!(
        fk_violations.is_empty(),
        "FK gãy sau gộp: {fk_violations:?}"
    );
}

// ---------------------------------------------------------------------------
// AC-2: every key still decrypts after the merge, through the boot reconcile
// ---------------------------------------------------------------------------

#[tokio::test]
async fn reconcile_reseals_every_key_so_it_still_decrypts() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("router.db");
    let pool = pool_at_0003(&path).await;
    let fixture = seed(&pool).await;
    apply_0004(&pool).await;

    let report = db::reconcile::reconcile_after_merge(&pool, &master())
        .await
        .expect("reconcile must succeed on a healthy fixture");
    assert_eq!(
        report.resealed_keys, 4,
        "AC-2: 4 key mang aad_kind='provider_uid' (A, B, dup, deepseek) phải được re-seal"
    );

    // AC-2: every live key decrypts to its original plaintext, and every row now
    // binds to its own uid so a future merge cannot break it again.
    let rows: Vec<(i64, String, String, String)> =
        sqlx::query_as("SELECT id, uid, aad_kind, api_key_cipher FROM provider_key ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();

    let expected = [
        ("k-router-a", KEY_ROUTER_A),
        ("k-router-b", KEY_ROUTER_B),
        ("k-router-b2", KEY_ROUTER_B2),
        ("k-router-dup", KEY_ROUTER_A),
        ("k-deepseek", KEY_DEEPSEEK),
    ];
    let mut checked = 0;
    for (id, uid, aad_kind, cipher) in &rows {
        assert_eq!(
            aad_kind, AAD_KIND_PROVIDER_KEY_UID,
            "AC-2: sau reconcile không còn key nào bind vào uid provider"
        );
        let plaintext = crypto::open(&master(), &crypto::aad(uid, "api_key"), cipher)
            .unwrap_or_else(|err| panic!("AC-2: key #{id} ({uid}) không giải mã được: {err}"));
        let plaintext = String::from_utf8(plaintext).unwrap();
        let (_, want) = expected
            .iter()
            .find(|(row_uid, _)| row_uid == uid)
            .unwrap_or_else(|| panic!("unexpected key uid {uid}"));
        assert_eq!(
            &plaintext, want,
            "AC-2: key #{id} giải mã ra đúng plaintext"
        );
        checked += 1;
    }
    assert_eq!(checked, 5, "AC-2: mọi key còn sống đều được kiểm");

    // AC-2: the survivor's pool is usable — the encrypted keys of the merged row
    // moved over and still open with the survivor's uid chain.
    let live_keys: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM provider_key WHERE provider_id = ?1 AND archived_at IS NULL",
    )
    .bind(fixture.keep_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        live_keys, 3,
        "AC-2: row giữ nhận đủ 3 key live (A + B + B's own-uid key), dup bị archive"
    );

    // AC-3: headers of the merged row were adopted and are readable through the
    // survivor's uid, while the survivor's own header survived untouched.
    let survivor_json: String =
        sqlx::query_scalar("SELECT extra_headers_json FROM provider WHERE id = ?1")
            .bind(fixture.keep_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let headers: std::collections::BTreeMap<String, String> =
        serde_json::from_str(&survivor_json).unwrap();
    assert_eq!(
        headers.len(),
        2,
        "AC-3: header của row bị gộp được chép sang (tên, không phải giá trị): {headers:?}"
    );
    assert!(
        report.adopted_headers.contains(&"X-Title".to_string()),
        "AC-3: tên header chép được phải nằm trong report: {:?}",
        report.adopted_headers
    );
    let survivor_uid: String = sqlx::query_scalar("SELECT uid FROM provider WHERE id = ?1")
        .bind(fixture.keep_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let adopted = crypto::open(
        &master(),
        &crypto::aad_header(&survivor_uid, "X-Title"),
        &headers["X-Title"],
    )
    .expect("AC-3: header chép sang phải mở được bằng uid row giữ");
    assert_eq!(String::from_utf8(adopted).unwrap(), "llm-router-fleet");
    assert_ne!(
        headers["X-Title"], fixture.drop_header_cipher,
        "AC-3: header phải được seal lại, không chép ciphertext của uid cũ"
    );

    // The archived row's set is consumed so a second boot cannot adopt it twice.
    let archived_json: String =
        sqlx::query_scalar("SELECT extra_headers_json FROM provider WHERE id = ?1")
            .bind(fixture.drop_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        archived_json, "{}",
        "AC-3: bộ header cũ bị dọn sau khi chép"
    );
    assert!(
        report.cleared_providers.contains(&fixture.drop_id),
        "AC-3: report phải nêu row đã chép header: {:?}",
        report.cleared_providers
    );
    assert!(
        !fixture.keep_header_cipher.is_empty() && headers.contains_key("HTTP-Referer"),
        "AC-3: header của row giữ không bị mất"
    );
}

// ---------------------------------------------------------------------------
// AC-3 (idempotency): a second boot / reconcile changes nothing
// ---------------------------------------------------------------------------

#[tokio::test]
async fn reconcile_is_a_no_op_on_the_second_boot() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("router.db");
    let pool = pool_at_0003(&path).await;
    seed(&pool).await;
    apply_0004(&pool).await;

    let first = db::reconcile::reconcile_after_merge(&pool, &master())
        .await
        .expect("first reconcile");
    assert!(!first.is_empty(), "lần đầu phải có việc để làm");

    let second = db::reconcile::reconcile_after_merge(&pool, &master())
        .await
        .expect("second reconcile");
    assert!(
        second.is_empty(),
        "boot lần 2 không được đổi gì (idempotent): {second:?}"
    );
}

// ---------------------------------------------------------------------------
// Fail-fast: a key that cannot be opened stops the boot
// ---------------------------------------------------------------------------

#[tokio::test]
async fn reconcile_refuses_to_boot_when_a_key_cannot_be_opened() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("router.db");
    let pool = pool_at_0003(&path).await;
    seed(&pool).await;
    apply_0004(&pool).await;

    // Wrong master key ⇒ no candidate uid opens the ciphertext. Booting with
    // ciphertext it cannot decrypt would look healthy and 401 every request.
    let wrong = MasterKey::new([7u8; 32]);
    let error = db::reconcile::reconcile_after_merge(&pool, &wrong)
        .await
        .expect_err("boot phải fail-fast khi key không mở được");
    let message = error.to_string();
    assert!(
        message.contains("không giải mã được"),
        "thông điệp lỗi phải nói rõ không giải mã được: {message}"
    );
    assert!(
        !message.contains(KEY_ROUTER_A) && !message.contains(KEY_DEEPSEEK),
        "thông điệp lỗi không được chứa plaintext key: {message}"
    );
    assert!(
        !message.contains("v1:"),
        "thông điệp lỗi không được chứa ciphertext: {message}"
    );
}

// ---------------------------------------------------------------------------
// AC-5 (mutation check): the test must be red without the migration
// ---------------------------------------------------------------------------

#[tokio::test]
async fn without_migration_0004_the_duplicate_rows_are_still_two() {
    // Same fixture, no `0004`. If this ever passes with a single live row, the
    // fixture stopped reproducing the bug the issue exists to fix and the tests
    // above would be proving nothing.
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("router.db");
    let pool = pool_at_0003(&path).await;
    seed(&pool).await;

    let live = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM provider WHERE name LIKE 'openrouter%' AND archived_at IS NULL",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        live, 2,
        "mutation check: trên code cũ phải còn 2 row openrouter — nếu không, fixture hỏng"
    );

    let preset_column: Result<String, sqlx::Error> =
        sqlx::query_scalar("SELECT preset_slug FROM provider LIMIT 1")
            .fetch_one(&pool)
            .await;
    assert!(
        preset_column.is_err(),
        "mutation check: cột preset_slug chỉ tồn tại sau 0004"
    );
}

// ---------------------------------------------------------------------------
// AC-6: rollback via the pre-migration snapshot
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_pre_migration_snapshot_restores_the_exact_previous_state() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("router.db");
    let pool = boot_through_0003(&path).await;
    seed(&pool).await;
    let before = snapshot(&pool).await;
    let providers_before: Vec<(i64, String, Option<i64>)> =
        sqlx::query_as("SELECT id, name, archived_at FROM provider ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();

    // What `migrate_with_snapshot` does before a data-rewriting migration.
    assert!(
        db::SNAPSHOT_MIGRATIONS.contains(&4),
        "AC-6: 0004 nằm trong SNAPSHOT_MIGRATIONS nên boot tự tạo bản lưu trước migrate"
    );
    let backup_dir = db::snapshot_before_migration(&pool, &path, 4, 1_700_000_000_000)
        .await
        .expect("snapshot");
    assert_eq!(
        db::snapshots(&backup_dir, 4).len(),
        1,
        "AC-6: có đúng một snapshot pre-migrate-0004-*.db"
    );

    // Now migrate forward.
    apply_0004(&pool).await;
    db::reconcile::reconcile_after_merge(&pool, &master())
        .await
        .expect("reconcile");
    let after = snapshot(&pool).await;
    assert_eq!(after.keys, before.keys);

    // Rollback: restore the snapshot file over the live database.
    let snapshot_file = db::snapshots(&backup_dir, 4).remove(0);
    db::close(pool, std::time::Duration::from_secs(5)).await;
    std::fs::copy(&snapshot_file, &path).expect("restore the snapshot");

    let restored = SqlitePoolOptions::new()
        .max_connections(2)
        .connect(&format!("sqlite://{}", path.display()))
        .await
        .expect("restored database opens");
    let restored_snapshot = snapshot(&restored).await;
    assert_eq!(
        restored_snapshot, before,
        "AC-6: restore snapshot đưa DB về đúng số liệu trước migrate"
    );
    let providers_after: Vec<(i64, String, Option<i64>)> =
        sqlx::query_as("SELECT id, name, archived_at FROM provider ORDER BY id")
            .fetch_all(&restored)
            .await
            .unwrap();
    assert_eq!(
        providers_after, providers_before,
        "AC-6: hai row openrouter trở lại đúng tên/id/trạng thái cũ"
    );
    let preset_column: Result<String, sqlx::Error> =
        sqlx::query_scalar("SELECT preset_slug FROM provider LIMIT 1")
            .fetch_one(&restored)
            .await;
    assert!(
        preset_column.is_err(),
        "AC-6: schema sau restore không còn cột của 0004"
    );

    // The restored database still holds the key ciphertext it had before.
    let sealed: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM provider_key WHERE api_key_cipher LIKE 'v1:%'")
            .fetch_one(&restored)
            .await
            .unwrap();
    assert_eq!(sealed, 5, "AC-6: mọi ciphertext còn nguyên sau restore");
    restored.close().await;
}

// ---------------------------------------------------------------------------
// The migration is idempotent at the schema level: running it twice cannot
// silently double-merge, because the second run has nothing left to merge.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_database_with_no_duplicates_is_left_alone() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("router.db");
    let pool = pool_at_0003(&path).await;

    // One clean row per preset + one custom upstream, no duplicates.
    let now = 1_700_000_000_000i64;
    let uid = uuid::Uuid::now_v7().to_string();
    insert_provider(
        &pool,
        &uid,
        "deepseek",
        "DeepSeek API",
        "https://api.deepseek.com/v1",
        "none",
        "{}",
        now,
    )
    .await;
    insert_provider(
        &pool,
        "u-custom",
        "my-custom",
        "Custom",
        "https://custom.example/v1",
        "none",
        "{}",
        now,
    )
    .await;

    apply_0004(&pool).await;

    let archived: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM provider WHERE archived_at IS NOT NULL")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(archived, 0, "không có row trùng ⇒ không archive gì");
    let preset: Option<String> =
        sqlx::query_scalar("SELECT preset_slug FROM provider WHERE name = 'deepseek'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(preset.as_deref(), Some("deepseek"));
    let custom: Option<String> =
        sqlx::query_scalar("SELECT preset_slug FROM provider WHERE name = 'my-custom'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(custom, None, "upstream tự nhập giữ preset_slug NULL");
}
