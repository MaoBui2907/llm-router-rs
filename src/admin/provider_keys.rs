//! Key pool của một provider — `provider_key` (`docs/routing.md §4`, `§7.1`,
//! `docs/tasks.md §T8`).
//!
//! Mỗi provider sở hữu **N** upstream credential; tầng routing (T10) chọn một key
//! theo `provider.key_strategy`. T8 chỉ dựng dữ liệu + CRUD, nên mọi thứ ở đây là
//! "ghi/đọc đúng hàng", chưa có logic chọn key.
//!
//! Ba bất biến module này chịu trách nhiệm (song song với trigger trong
//! `migrations/0003_provider_keys.sql`, vì trigger cho ra thông báo khó đọc và
//! không map được sang HTTP 400):
//!
//! * **B1** — `auth_kind='bearer'` ⇔ provider còn ≥1 key live-enabled;
//!   `auth_kind='none'` ⇔ không có key nào. Xoá/tắt key cuối cùng là **400** kèm
//!   hướng dẫn, không phải lỗi SQL.
//! * **B2** — key chỉ nằm ở `provider_key`; bảng `provider` giữ 3 cột `api_key_*`
//!   rỗng (cột NOT NULL không bỏ được trong transaction của sqlx — xem đầu
//!   `0003_provider_keys.sql`).
//! * **AAD** — key tạo sau `0003` được niêm phong với AAD
//!   `<provider_key.uid>|api_key` và ghi `aad_kind='provider_key_uid'`; hàng
//!   backfill từ `provider` giữ AAD cũ (`aad_kind='provider_uid'`) nên key cũ
//!   **vẫn chạy mà không cần nhập lại** (T8 AC-1).
//!
//! Không hàm nào ở đây trả plaintext ra ngoài biên: `masked()` chỉ trả 4 ký tự
//! cuối, và plaintext chỉ tồn tại trong biến cục bộ của một request POST.

use crate::admin::AdminError;
use crate::crypto::{self, AAD_KIND_PROVIDER_KEY_UID, AAD_KIND_PROVIDER_UID};
use crate::state::{now_ms, AppState};
use sqlx::FromRow;
use uuid::Uuid;

/// Priority step used when the admin reorders keys (↑/↓). Gaps let one move
/// rewrite a neighbour without renumbering the whole pool, and they match the
/// order the UI displays.
pub const PRIORITY_STEP: i64 = 10;

/// Upper bound for one provider's pool. Not a routing limit — a guard so a form
/// loop or a script cannot turn one provider into an unbounded scanning target.
pub const MAX_KEYS_PER_PROVIDER: i64 = 50;

/// Label upper bound, characters.
pub const MAX_LABEL_LEN: usize = 40;

/// One `provider_key` row, as the dashboard reads it. Deliberately carries the
/// **last four** characters only: the ciphertext never leaves the query layer.
#[derive(Debug, Clone, FromRow)]
pub struct ProviderKey {
    pub id: i64,
    pub uid: String,
    pub provider_id: i64,
    pub label: String,
    pub api_key_last4: String,
    pub api_key_fingerprint: String,
    pub aad_kind: String,
    pub priority: i64,
    pub enabled: i64,
    pub last_used_at: Option<i64>,
    pub consecutive_use_count: i64,
    pub cooldown_until: Option<i64>,
    pub backoff_level: i64,
    pub consecutive_failures: i64,
    pub last_error_code: Option<String>,
    pub last_error_at: Option<i64>,
    pub archived_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl ProviderKey {
    /// What the UI may show. Never the plaintext, never the ciphertext.
    pub fn masked(&self) -> String {
        format!("••••{}", self.api_key_last4)
    }

    pub fn enabled(&self) -> bool {
        self.enabled == 1
    }

    /// Leftover cooldown in whole seconds at `now`, or `None` when the key is
    /// selectable. Read-only: cooldown expiry needs no write (T10 owns selection).
    pub fn cooldown_remaining_secs(&self, now: i64) -> Option<i64> {
        match self.cooldown_until {
            Some(until) if until > now => Some((until - now).div_euclid(1_000)),
            _ => None,
        }
    }

    /// Whether this row still carries the pre-`0003` AAD. Such a key works, but it
    /// is bound to the provider uid — re-entering it upgrades the row.
    pub fn is_legacy_aad(&self) -> bool {
        self.aad_kind == AAD_KIND_PROVIDER_UID
    }

    pub fn created_display(&self) -> String {
        crate::admin::view::format_ms(self.created_at)
    }

    pub fn last_used_display(&self) -> String {
        match self.last_used_at {
            Some(ts) => crate::admin::view::format_ms(ts),
            None => "chưa dùng".to_string(),
        }
    }

    /// Short, secret-free status line for the key table.
    pub fn status_text(&self, now: i64) -> String {
        match self.cooldown_remaining_secs(now) {
            Some(secs) => format!("cooldown {}s", secs.max(1)),
            None if !self.enabled() => "tắt".to_string(),
            None if self.consecutive_failures > 0 => {
                format!("{} lỗi liên tiếp", self.consecutive_failures)
            }
            None => "sẵn sàng".to_string(),
        }
    }
}

/// A validated "add key" form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewKeyInput {
    pub label: String,
    pub api_key: String,
}

/// Trim and validate the add-key form. An empty key is refused: the provider-level
/// form already owns the "provider without a key" case (`auth_kind='none'`), and a
/// blank pool entry would be a row that can never authenticate.
pub fn validate_new_key(label: &str, api_key: &str) -> Result<NewKeyInput, String> {
    let key = api_key.trim();
    if key.is_empty() {
        return Err("Key không được để trống — bỏ trống nghĩa là không thêm key nào.".to_string());
    }
    // A pasted whole header line is the most common mistake; refuse it loudly
    // instead of sealing `Bearer ` into the pool and failing at request time.
    if key.to_ascii_lowercase().starts_with("bearer ") {
        return Err("Chỉ nhập key, không nhập cả header: bỏ tiền tố 'Bearer ' ở đầu.".to_string());
    }
    if key.chars().any(|c| c.is_control()) {
        return Err("Key chứa ký tự điều khiển — kiểm tra lại khi copy/paste.".to_string());
    }
    let label = label.trim();
    let label = if label.is_empty() { "key" } else { label };
    if label.chars().count() > MAX_LABEL_LEN {
        return Err(format!("Nhãn tối đa {MAX_LABEL_LEN} ký tự."));
    }
    if label.chars().any(|c| c.is_control()) {
        return Err("Nhãn chứa ký tự điều khiển.".to_string());
    }
    Ok(NewKeyInput {
        label: label.to_string(),
        api_key: key.to_string(),
    })
}

/// Last four characters, for display only. Char-based so a multi-byte paste
/// cannot panic on a byte slice.
pub fn tail4(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    let start = chars.len().saturating_sub(4);
    chars[start..].iter().collect()
}

/// Live (enabled, non-archived) keys of a provider, in routing order
/// `(priority, id)` — the order the UI shows and T10 iterates.
pub async fn list_keys(
    state: &AppState,
    provider_id: i64,
    include_archived: bool,
) -> Result<Vec<ProviderKey>, sqlx::Error> {
    let filter = if include_archived {
        "provider_id = ?1"
    } else {
        "provider_id = ?1 AND archived_at IS NULL"
    };
    sqlx::query_as::<_, ProviderKey>(&format!(
        "SELECT id, uid, provider_id, label, api_key_last4, api_key_fingerprint, aad_kind, \
                priority, enabled, last_used_at, consecutive_use_count, cooldown_until, \
                backoff_level, consecutive_failures, last_error_code, last_error_at, \
                archived_at, created_at, updated_at \
           FROM provider_key WHERE {filter} ORDER BY priority, id"
    ))
    .bind(provider_id)
    .fetch_all(&state.pool)
    .await
}

/// One key of one provider — the scoping is in the WHERE clause so a key id from
/// another provider cannot be acted on through this provider's URL.
pub async fn load_key(
    state: &AppState,
    provider_id: i64,
    key_id: i64,
) -> Result<ProviderKey, sqlx::Error> {
    sqlx::query_as::<_, ProviderKey>(
        "SELECT id, uid, provider_id, label, api_key_last4, api_key_fingerprint, aad_kind, \
                priority, enabled, last_used_at, consecutive_use_count, cooldown_until, \
                backoff_level, consecutive_failures, last_error_code, last_error_at, \
                archived_at, created_at, updated_at \
           FROM provider_key WHERE id = ?1 AND provider_id = ?2",
    )
    .bind(key_id)
    .bind(provider_id)
    .fetch_one(&state.pool)
    .await
}

/// Number of live-enabled keys of a provider (B1's counting rule).
pub async fn live_key_count(state: &AppState, provider_id: i64) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM provider_key \
          WHERE provider_id = ?1 AND enabled = 1 AND archived_at IS NULL",
    )
    .bind(provider_id)
    .fetch_one(&state.pool)
    .await
}

/// Whether a provider still has a key with this fingerprint (T8 AC-3).
async fn fingerprint_exists(
    state: &AppState,
    provider_id: i64,
    fingerprint: &str,
) -> Result<bool, sqlx::Error> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM provider_key \
          WHERE provider_id = ?1 AND api_key_fingerprint = ?2 AND archived_at IS NULL",
    )
    .bind(provider_id)
    .bind(fingerprint)
    .fetch_one(&state.pool)
    .await?;
    Ok(count > 0)
}

/// Add a key to a provider's pool.
///
/// The plaintext is sealed exactly once, with AAD `<new provider_key.uid>|api_key`
/// — the provider's own uid is **not** involved, so rotating one key of a pool
/// cannot invalidate its siblings.
///
/// Errors, in the order a user hits them: duplicate key in this provider (400,
/// AC-3), keyless provider (400, B1), pool full (400).
pub async fn add_key(
    state: &AppState,
    provider: &crate::admin::providers::ProviderRow,
    input: &NewKeyInput,
) -> Result<i64, AdminError> {
    if provider.auth_kind == "none" {
        return Err(AdminError::BadRequest(
            "Provider này đang ở chế độ không dùng key (auth_kind='none'). \
             Nhập key ở trang sửa provider trước — provider sẽ tự chuyển sang bearer."
                .to_string(),
        ));
    }
    insert_key(state, provider.id, input, true).await
}

/// Seal and insert one pool row. The caller owns the B1 decision (`enabled`).
///
/// Split out of [`add_key`] so the two promotion paths — "add a key to a bearer
/// provider" and "turn a keyless provider into a bearer one" — share the
/// duplicate check, the capacity guard and the sealing, and differ only in the
/// transaction they are wrapped in (`crate::admin::providers`).
async fn insert_key(
    state: &AppState,
    provider_id: i64,
    input: &NewKeyInput,
    enabled: bool,
) -> Result<i64, AdminError> {
    let fingerprint = crypto::blake3_hex(&input.api_key);
    if fingerprint_exists(state, provider_id, &fingerprint).await? {
        return Err(AdminError::BadRequest(
            "Provider này đã có key trùng (cùng fingerprint) trong pool — không thêm lần nữa."
                .to_string(),
        ));
    }

    let existing = live_key_count(state, provider_id).await?;
    if existing >= MAX_KEYS_PER_PROVIDER {
        return Err(AdminError::BadRequest(format!(
            "Provider đã có {existing} key — trần {MAX_KEYS_PER_PROVIDER} key/provider. \
             Xoá bớt key không dùng trước khi thêm."
        )));
    }

    // Next priority goes to the end of the pool; `fill_first` then tries it last,
    // which is what "append" means to an admin.
    let next_priority: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(priority), -?1) + ?1 FROM provider_key \
          WHERE provider_id = ?2 AND archived_at IS NULL",
    )
    .bind(PRIORITY_STEP)
    .bind(provider_id)
    .fetch_one(&state.pool)
    .await?;

    let uid = Uuid::now_v7().to_string();
    let bound = crypto::aad_key(AAD_KIND_PROVIDER_KEY_UID, &uid)
        .map_err(|e| AdminError::Internal(format!("cannot build the key AAD: {e}")))?;
    let cipher = crypto::seal(&state.master_key, &bound, input.api_key.as_bytes())
        .map_err(|e| AdminError::Internal(format!("cannot seal the upstream key: {e}")))?;
    let now = now_ms();

    let result = sqlx::query(
        "INSERT INTO provider_key \
            (uid, provider_id, label, api_key_cipher, api_key_last4, api_key_fingerprint, \
             aad_kind, priority, enabled, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
    )
    .bind(&uid)
    .bind(provider_id)
    .bind(&input.label)
    .bind(&cipher)
    .bind(tail4(&input.api_key))
    .bind(&fingerprint)
    .bind(AAD_KIND_PROVIDER_KEY_UID)
    .bind(next_priority)
    .bind(i64::from(enabled))
    .bind(now)
    .execute(&state.pool)
    .await;

    match result {
        Ok(done) => {
            tracing::info!(
                provider_id,
                key_id = done.last_insert_rowid(),
                "provider key added"
            );
            Ok(done.last_insert_rowid())
        }
        // The unique index is the second line of defence: two tabs racing on the
        // same key end up as a 400, not a 500.
        Err(err) if is_unique_violation(&err) => Err(AdminError::BadRequest(
            "Provider này đã có key trùng trong pool.".to_string(),
        )),
        Err(err) => Err(err.into()),
    }
}

/// Turn a keyless provider into a bearer one and install its first key.
///
/// The DB triggers make this order mandatory and it is spread over one
/// transaction (`migrations/0003_provider_keys.sql` explains why the two guards
/// cannot both hold on their own `README`-style invariant):
///
/// 1. insert the key **disabled** — a live key is refused while the provider is
///    still `auth_kind='none'`;
/// 2. `UPDATE provider SET auth_kind='bearer'` — refused unless a key row exists;
/// 3. enable the key.
///
/// A crash between any two steps rolls all three back, so neither "bearer with no
/// key" nor "key on a keyless provider" is ever observable outside.
pub async fn promote_none_to_bearer(
    state: &AppState,
    provider_id: i64,
    provider_uid: &str,
    plaintext: &str,
) -> Result<i64, AdminError> {
    let input = NewKeyInput {
        label: "default".to_string(),
        api_key: plaintext.to_string(),
    };
    let fingerprint = crypto::blake3_hex(&input.api_key);
    let now = now_ms();
    let uid = Uuid::now_v7().to_string();
    let aad = crypto::aad_key(AAD_KIND_PROVIDER_KEY_UID, &uid)
        .map_err(|e| AdminError::Internal(format!("cannot build the key AAD: {e}")))?;
    let cipher = crypto::seal(&state.master_key, &aad, input.api_key.as_bytes())
        .map_err(|e| AdminError::Internal(format!("cannot seal the upstream key: {e}")))?;

    let mut tx = state.pool.begin().await?;
    // (1) a sleeping key is legal on a keyless provider (see the trigger notes).
    sqlx::query(
        "INSERT INTO provider_key \
            (uid, provider_id, label, api_key_cipher, api_key_last4, api_key_fingerprint, \
             aad_kind, priority, enabled, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, 0, ?8, ?8)",
    )
    .bind(&uid)
    .bind(provider_id)
    .bind(&input.label)
    .bind(&cipher)
    .bind(tail4(&input.api_key))
    .bind(&fingerprint)
    .bind(AAD_KIND_PROVIDER_KEY_UID)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|err| match err {
        sqlx::Error::Database(db) if db.message().to_ascii_lowercase().contains("unique") => {
            AdminError::BadRequest(
                "Provider này đã có key trùng (cùng fingerprint) trong pool — không thêm lần nữa."
                    .to_string(),
            )
        }
        other => other.into(),
    })?;

    // (2) now the provider may claim to authenticate.
    sqlx::query("UPDATE provider SET auth_kind = 'bearer', updated_at = ?2 WHERE id = ?1")
        .bind(provider_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;

    // (3) …, and the key becomes selectable.
    sqlx::query("UPDATE provider_key SET enabled = 1 WHERE uid = ?1")
        .bind(&uid)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    state.hot_cache.invalidate_routing();
    tracing::info!(
        provider_id,
        provider_uid,
        key_uid = %uid,
        "keyless provider promoted to bearer with its first key"
    );
    let key_id: i64 = sqlx::query_scalar("SELECT id FROM provider_key WHERE uid = ?1")
        .bind(&uid)
        .fetch_one(&state.pool)
        .await?;
    Ok(key_id)
}

/// Make `plaintext` the provider's only usable credential.
///
/// "Replace" on the provider form means "this is the key now": every live key in
/// the pool is archived inside the same transaction as the new one is inserted,
/// so there is never a moment with zero live keys (B1) and never a moment with
/// two answers to "which key does this provider use". Rows stay on disk so
/// `usage_log.provider_key_id` keeps its history.
pub async fn replace_pool(
    state: &AppState,
    provider: &crate::admin::providers::ProviderRow,
    plaintext: &str,
) -> Result<i64, AdminError> {
    let input = NewKeyInput {
        label: "default".to_string(),
        api_key: plaintext.to_string(),
    };
    let uid = Uuid::now_v7().to_string();
    let aad = crypto::aad_key(AAD_KIND_PROVIDER_KEY_UID, &uid)
        .map_err(|e| AdminError::Internal(format!("cannot build the key AAD: {e}")))?;
    let cipher = crypto::seal(&state.master_key, &aad, input.api_key.as_bytes())
        .map_err(|e| AdminError::Internal(format!("cannot seal the upstream key: {e}")))?;
    let fingerprint = crypto::blake3_hex(&input.api_key);
    let now = now_ms();

    // Seal first (cheap), then take the write transaction: a crypto failure must
    // not leave the pool archived with no replacement.
    //
    // Order inside the transaction is insert-then-archive, not the other way
    // round: `provider_key_keep_one_live_upd` refuses to archive the *last* live
    // key of a `bearer` provider, so an existing single-key pool would abort a
    // "archive all, then insert" sequence. Inserting first means the invariant
    // never even transiently breaks.
    let mut tx = state.pool.begin().await?;
    let inserted = sqlx::query(
        "INSERT INTO provider_key \
            (uid, provider_id, label, api_key_cipher, api_key_last4, api_key_fingerprint, \
             aad_kind, priority, enabled, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, 1, ?8, ?8)",
    )
    .bind(&uid)
    .bind(provider.id)
    .bind(&input.label)
    .bind(&cipher)
    .bind(tail4(&input.api_key))
    .bind(&fingerprint)
    .bind(AAD_KIND_PROVIDER_KEY_UID)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|err| match err {
        sqlx::Error::Database(db) if db.message().to_ascii_lowercase().contains("unique") => {
            AdminError::BadRequest(
                "Key này đã có trong pool của provider — không cần thay.".to_string(),
            )
        }
        other => AdminError::from(other),
    })?;
    // Everything that was live before this call is now superseded — the row just
    // inserted is excluded by id.
    sqlx::query(
        "UPDATE provider_key SET archived_at = ?3, updated_at = ?3 \
          WHERE provider_id = ?1 AND id <> ?2 AND archived_at IS NULL",
    )
    .bind(provider.id)
    .bind(inserted.last_insert_rowid())
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    tracing::info!(
        provider_id = provider.id,
        provider = %provider.name,
        key_uid = %uid,
        "provider key pool replaced"
    );
    let key_id: i64 = sqlx::query_scalar("SELECT id FROM provider_key WHERE uid = ?1")
        .bind(&uid)
        .fetch_one(&state.pool)
        .await?;
    Ok(key_id)
}

/// Make the provider keyless: archive the whole pool, then flip `auth_kind`.
///
/// Order matters for the same reason as [`promote_none_to_bearer`] — the key-last
/// guard counts the provider's *current* kind, so flipping first is what makes
/// "archive everything" legal inside one transaction.
pub async fn demote_to_none(
    state: &AppState,
    provider: &crate::admin::providers::ProviderRow,
) -> Result<(), AdminError> {
    let now = now_ms();
    let mut tx = state.pool.begin().await?;
    sqlx::query("UPDATE provider SET auth_kind = 'none', updated_at = ?2 WHERE id = ?1")
        .bind(provider.id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE provider_key SET archived_at = ?2, enabled = 0, updated_at = ?2 \
          WHERE provider_id = ?1 AND archived_at IS NULL",
    )
    .bind(provider.id)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    state.hot_cache.invalidate_routing();
    tracing::info!(
        provider_id = provider.id,
        provider = %provider.name,
        "provider became keyless; its pool was archived"
    );
    Ok(())
}

/// Flip `enabled` on one key, refusing to take a bearer provider's pool to zero
/// (B1) and refusing an archived row altogether.
///
/// Archived keys are terminal: [`archive_key`] deletes nothing so `usage_log`
/// keeps its `provider_key_id`, but the row must never come back to life. The UI
/// cannot reach a toggle for an archived row (the template lists live rows only),
/// so this guard is about the invariant, not about a button: a hand-written POST
/// used to flip `enabled` back to 1 while `archived_at` stayed set — a row that is
/// present in the table, listed nowhere, and selectable by nothing.
pub async fn toggle_key(
    state: &AppState,
    provider: &crate::admin::providers::ProviderRow,
    key_id: i64,
) -> Result<(), AdminError> {
    let key = load_key(state, provider.id, key_id).await?;
    if key.archived_at.is_some() {
        return Err(AdminError::NotFound(
            "Key này đã bị archive — không bật/tắt được nữa. Thêm key mới nếu cần \
             credential khác."
                .to_string(),
        ));
    }
    if key.enabled()
        && provider.auth_kind == "bearer"
        && live_key_count(state, provider.id).await? <= 1
    {
        return Err(AdminError::BadRequest(
            "Đây là key bật cuối cùng của một provider bearer. Tắt nó sẽ làm provider không còn \
             credential nào — thêm key khác, hoặc chuyển provider sang 'không dùng key' trước."
                .to_string(),
        ));
    }

    sqlx::query("UPDATE provider_key SET enabled = 1 - enabled, updated_at = ?2 WHERE id = ?1")
        .bind(key_id)
        .bind(now_ms())
        .execute(&state.pool)
        .await?;
    Ok(())
}

/// Move one key one slot up (`delta = -1`) or down (`delta = +1`) in the pool.
///
/// Rewrites only the two swapped rows' priorities, inside one transaction, so the
/// pool order is never observable half-applied. A no-op at either end of the list
/// (the button is disabled in the UI, but a stale tab can still post it).
pub async fn move_key(
    state: &AppState,
    provider_id: i64,
    key_id: i64,
    delta: i64,
) -> Result<(), AdminError> {
    let keys = list_keys(state, provider_id, false).await?;
    let Some(index) = keys.iter().position(|key| key.id == key_id) else {
        return Err(AdminError::NotFound(
            "Key không tồn tại trong provider này.".to_string(),
        ));
    };
    let target = index as i64 + delta;
    if target < 0 || target as usize >= keys.len() {
        return Ok(());
    }
    let other = &keys[target as usize];
    let this = &keys[index];

    let mut tx = state.pool.begin().await?;
    sqlx::query("UPDATE provider_key SET priority = ?2, updated_at = ?3 WHERE id = ?1")
        .bind(this.id)
        .bind(other.priority)
        .bind(now_ms())
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE provider_key SET priority = ?2, updated_at = ?3 WHERE id = ?1")
        .bind(other.id)
        .bind(this.priority)
        .bind(now_ms())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Archive one key of the pool (`archived_at`), refusing the last live-enabled
/// key of a bearer provider (B1). Archive, not delete: `usage_log.provider_key_id`
/// keeps pointing at the row that earned the cost.
pub async fn archive_key(
    state: &AppState,
    provider: &crate::admin::providers::ProviderRow,
    key_id: i64,
) -> Result<(), AdminError> {
    let key = load_key(state, provider.id, key_id).await?;
    if key.archived_at.is_some() {
        return Err(AdminError::NotFound(
            "Key này đã bị archive trước đó.".to_string(),
        ));
    }
    if provider.auth_kind == "bearer"
        && key.enabled()
        && live_key_count(state, provider.id).await? <= 1
    {
        return Err(AdminError::BadRequest(
            "Đây là key bật cuối cùng của một provider bearer — archive nó sẽ làm provider không \
             còn credential nào. Thêm key khác, hoặc chuyển provider sang 'không dùng key' trước."
                .to_string(),
        ));
    }

    sqlx::query("UPDATE provider_key SET archived_at = ?2, updated_at = ?2 WHERE id = ?1")
        .bind(key_id)
        .bind(now_ms())
        .execute(&state.pool)
        .await?;
    tracing::info!(provider_id = provider.id, key_id, "provider key archived");
    Ok(())
}

/// One selectable key **plus** its ciphertext. The ciphertext is needed exactly
/// at use time (probe, proxy) and never reaches a template.
#[derive(Debug, Clone, FromRow)]
pub struct UsableKey {
    pub id: i64,
    pub uid: String,
    pub aad_kind: String,
    pub api_key_cipher: String,
    pub api_key_last4: String,
}

impl UsableKey {
    pub fn open(&self, state: &AppState, provider_uid: &str) -> Result<String, String> {
        open_cipher(
            state,
            self.id,
            provider_uid,
            &self.uid,
            &self.aad_kind,
            &self.api_key_cipher,
        )
    }
}

/// The key `fill_first` would pick: live, enabled, `(priority, id)` smallest.
///
/// T8 keeps today's single-attempt behaviour, so this is the only selector in the
/// codebase; T10 replaces it with the full strategy/cooldown matrix and this
/// function becomes the `fill_first` branch.
pub async fn select_fill_first(
    state: &AppState,
    provider_id: i64,
) -> Result<Option<UsableKey>, sqlx::Error> {
    sqlx::query_as::<_, UsableKey>(
        "SELECT id, uid, aad_kind, api_key_cipher, api_key_last4 \
           FROM provider_key \
          WHERE provider_id = ?1 AND enabled = 1 AND archived_at IS NULL \
          ORDER BY priority, id LIMIT 1",
    )
    .bind(provider_id)
    .fetch_optional(&state.pool)
    .await
}

/// Open the plaintext of one pool key, honouring its recorded `aad_kind`.
///
/// Single place that decides which uid a ciphertext was sealed with — the probe
/// and (from T10) the proxy both go through here.
pub fn open_cipher(
    state: &AppState,
    key_id: i64,
    provider_uid: &str,
    key_uid: &str,
    aad_kind: &str,
    cipher: &str,
) -> Result<String, String> {
    let uid = match aad_kind {
        AAD_KIND_PROVIDER_UID => provider_uid,
        AAD_KIND_PROVIDER_KEY_UID => key_uid,
        other => {
            tracing::error!(key_id, aad_kind = other, "unknown provider_key.aad_kind");
            return Err("key đã lưu có aad_kind không hợp lệ".to_string());
        }
    };
    let bound = crypto::aad_key(aad_kind, uid)
        .map_err(|_| "key đã lưu có aad_kind không hợp lệ".to_string())?;
    let bytes = crypto::open(&state.master_key, &bound, cipher).map_err(|err| {
        tracing::error!(
            key_id,
            error = %err,
            "cannot decrypt the stored provider key (wrong ROUTER_MASTER_KEY, or the row was \
             copied between providers)"
        );
        "không giải mã được key đã lưu".to_string()
    })?;
    String::from_utf8(bytes).map_err(|err| {
        tracing::error!(key_id, error = %err, "stored provider key is not UTF-8");
        "không giải mã được key đã lưu".to_string()
    })
}

/// Open a [`ProviderKey`] row that was read without its ciphertext (the dashboard
/// never selects it). Tests and the migration proof use it; the proxy uses
/// [`UsableKey::open`].
pub fn open_key(
    state: &AppState,
    provider_uid: &str,
    key: &ProviderKey,
    cipher: &str,
) -> Result<String, String> {
    open_cipher(state, key.id, provider_uid, &key.uid, &key.aad_kind, cipher)
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .map(|db| db.message().to_ascii_lowercase().contains("unique"))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_key_is_trimmed_and_labelled() {
        let input = validate_new_key("  personal ", "  sk-abc1234  ").unwrap();
        assert_eq!(input.label, "personal");
        assert_eq!(input.api_key, "sk-abc1234");

        // An empty label is allowed and gets the default.
        assert_eq!(validate_new_key("", "sk-1").unwrap().label, "key");
    }

    #[test]
    fn new_key_rejects_the_three_paste_mistakes() {
        assert!(validate_new_key("x", "   ").is_err(), "empty key");
        assert!(
            validate_new_key("x", "Bearer sk-abc").is_err(),
            "whole header pasted"
        );
        assert!(
            validate_new_key("x", "bearer sk-abc").is_err(),
            "lowercase header pasted"
        );
        assert!(
            validate_new_key("x", "sk-ab\u{0}c").is_err(),
            "control character"
        );
        assert!(
            validate_new_key(&"l".repeat(MAX_LABEL_LEN + 1), "sk-1").is_err(),
            "label too long"
        );
    }

    #[test]
    fn tail4_handles_short_and_multibyte_keys() {
        assert_eq!(tail4("sk-upstream-FIXTURE-9f2c1b4a7d3e"), "7d3e");
        assert_eq!(tail4("ab"), "ab");
        assert_eq!(tail4(""), "");
        // 2-byte characters: a byte slice would panic here, chars do not.
        assert_eq!(tail4("ключ"), "ключ", "4 chars is already the whole tail");
        assert_eq!(tail4("ключник"), "чник");
    }

    #[test]
    fn masked_never_contains_the_ciphertext() {
        let key = ProviderKey {
            id: 1,
            uid: "u".into(),
            provider_id: 1,
            label: "l".into(),
            api_key_last4: "7d3e".into(),
            api_key_fingerprint: "f".into(),
            aad_kind: AAD_KIND_PROVIDER_UID.into(),
            priority: 0,
            enabled: 1,
            last_used_at: None,
            consecutive_use_count: 0,
            cooldown_until: None,
            backoff_level: 0,
            consecutive_failures: 0,
            last_error_code: None,
            last_error_at: None,
            archived_at: None,
            created_at: 1,
            updated_at: 1,
        };
        assert_eq!(key.masked(), "••••7d3e");
        assert!(key.is_legacy_aad());
        assert_eq!(key.status_text(1_000), "sẵn sàng");
    }

    #[test]
    fn status_text_prefers_cooldown_then_off_then_failures() {
        let mut key = ProviderKey {
            id: 1,
            uid: "u".into(),
            provider_id: 1,
            label: "l".into(),
            api_key_last4: "abcd".into(),
            api_key_fingerprint: "f".into(),
            aad_kind: AAD_KIND_PROVIDER_KEY_UID.into(),
            priority: 0,
            enabled: 1,
            last_used_at: None,
            consecutive_use_count: 0,
            cooldown_until: Some(10_000),
            backoff_level: 0,
            consecutive_failures: 0,
            last_error_code: None,
            last_error_at: None,
            archived_at: None,
            created_at: 1,
            updated_at: 1,
        };
        assert_eq!(key.status_text(7_000), "cooldown 3s");
        // Cooldown in the past is not a status any more.
        assert_eq!(key.status_text(11_000), "sẵn sàng");

        key.cooldown_until = None;
        key.enabled = 0;
        assert_eq!(key.status_text(1), "tắt");

        key.enabled = 1;
        key.consecutive_failures = 2;
        assert_eq!(key.status_text(1), "2 lỗi liên tiếp");
    }
}
