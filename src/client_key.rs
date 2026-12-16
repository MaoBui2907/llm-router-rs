//! Client keys — creation format, parsing and per-request authentication
//! (`docs/schema.md §5`, `docs/spec.md §6.2`).
//!
//! Key format (`docs/schema.md §5`), 62 characters:
//!
//! ```text
//! sk-lr-<key_id: 12 base32>_<secret: 32 random bytes, base64url, no padding = 43>
//! ```
//!
//! `key_id` is the lookup handle (unique index, public), `<secret>` is the only
//! secret: it is shown **once** and stored as an argon2id PHC string. Revoking,
//! rotating or editing bumps `auth_version`, which is part of every cache lookup
//! so a warm argon2 verdict can never outlive the row it was made for.

use sqlx::SqlitePool;

use crate::crypto::{self, CryptoError};
use crate::quota::Period;
use crate::state::AppState;

/// Fixed prefix of every client key.
pub const KEY_PREFIX: &str = "sk-lr-";
/// Public lookup part, base32.
pub const KEY_ID_LEN: usize = 12;
/// Secret length: 32 random bytes as base64url without padding.
pub const SECRET_LEN: usize = 43;
/// Total key length asserted by the schema (`6 + 12 + 1 + 43`).
pub const KEY_LEN: usize = 62;

/// Lowercase RFC 4648 base32 alphabet — no `-` or `_`, so the single `_`
/// separator in the key is unambiguous.
const BASE32: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// A freshly generated key. `full` is the only value that is never stored.
#[derive(Clone)]
pub struct GeneratedKey {
    /// `sk-lr-<key_id>_<secret>` — handed to the operator once.
    pub full: String,
    pub key_id: String,
    pub secret: String,
    /// Last 4 characters of the secret, for identification in the UI.
    pub hint: String,
    /// argon2id PHC of `secret`.
    pub secret_hash: String,
}

impl std::fmt::Debug for GeneratedKey {
    /// Never let the plaintext key reach a log line through `{:?}`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GeneratedKey")
            .field("key_id", &self.key_id)
            .field("hint", &self.hint)
            .finish_non_exhaustive()
    }
}

/// Generate a new key: 60 bits of public `key_id` entropy and 256 bits of secret.
pub fn generate() -> Result<GeneratedKey, CryptoError> {
    let key_id = random_key_id();
    generate_with_key_id(key_id)
}

/// Rotate: a fresh 256-bit secret under the **existing** public `key_id`
/// (`docs/schema.md §5` — the key_id is the lookup handle, the secret is what
/// changes). The caller must bump `auth_version` in the same statement.
pub fn rotate(key_id: &str) -> Result<GeneratedKey, CryptoError> {
    if key_id.len() != KEY_ID_LEN || !key_id.bytes().all(|b| BASE32.contains(&b)) {
        return Err(CryptoError::BadEnvelope("key_id không hợp lệ"));
    }
    generate_with_key_id(key_id.to_string())
}

fn generate_with_key_id(key_id: String) -> Result<GeneratedKey, CryptoError> {
    let secret = crypto::random_token();
    debug_assert_eq!(secret.len(), SECRET_LEN);
    // The PHC is computed before the row is touched, so the plaintext never has to
    // be held anywhere else.
    let secret_hash = crypto::hash_secret(&secret)?;

    Ok(GeneratedKey {
        full: format!("{KEY_PREFIX}{key_id}_{secret}"),
        hint: hint_of(&secret),
        key_id,
        secret,
        secret_hash,
    })
}

/// Twelve base32 characters = 60 bits of entropy, drawn from `OsRng`.
fn random_key_id() -> String {
    let mut bytes = [0u8; KEY_ID_LEN + 1];
    crypto::random_bytes(&mut bytes);
    bytes
        .iter()
        .take(KEY_ID_LEN)
        .map(|byte| BASE32[usize::from(*byte) & 0b1_1111] as char)
        .collect()
}

fn hint_of(secret: &str) -> String {
    let tail: String = secret
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    tail
}

/// The two halves of a presented key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyParts<'a> {
    pub key_id: &'a str,
    pub secret: &'a str,
}

/// Parse `sk-lr-<key_id>_<secret>`.
///
/// Strict on purpose: wrong prefix, wrong lengths, stray characters or a second
/// `_` all return `None` so a malformed key never reaches SQL or argon2.
pub fn parse(raw: &str) -> Option<KeyParts<'_>> {
    let body = raw.trim().strip_prefix(KEY_PREFIX)?;
    if body.len() != KEY_ID_LEN + 1 + SECRET_LEN {
        return None;
    }
    let (key_id, rest) = body.split_at(KEY_ID_LEN);
    let secret = rest.strip_prefix('_')?;
    if !key_id.bytes().all(|b| BASE32.contains(&b)) {
        return None;
    }
    if !secret
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    Some(KeyParts { key_id, secret })
}

/// Extract a bearer token from an `Authorization` header value.
pub fn bearer(header: Option<&str>) -> Option<&str> {
    let value = header?.trim();
    let token = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))?
        .trim();
    (!token.is_empty()).then_some(token)
}

/// Why a client request was rejected (`docs/api.md §1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthError {
    /// No `Authorization` header, or not a bearer credential.
    MissingKey,
    /// Unknown `key_id`, or the secret does not verify.
    Unauthorized,
    /// `revoked_at` is set.
    Revoked,
    /// `expires_at` is in the past.
    Expired,
}

impl AuthError {
    /// Stable machine code for the OpenAI-shaped error body.
    pub fn code(self) -> &'static str {
        match self {
            // `docs/api.md §3`: one code for "no key" and "wrong key", so a caller
            // cannot probe which keys exist.
            AuthError::MissingKey | AuthError::Unauthorized => "unauthorized",
            AuthError::Revoked => "key_revoked",
            AuthError::Expired => "key_expired",
        }
    }

    /// Client-facing message — never reveals which half of the key was wrong.
    pub fn message(self) -> &'static str {
        match self {
            AuthError::MissingKey => "missing bearer credential",
            AuthError::Unauthorized => "invalid API key",
            AuthError::Revoked => "this API key has been revoked",
            AuthError::Expired => "this API key has expired",
        }
    }
}

/// The `client_key` row every proxy request is authorised against.
#[derive(Clone)]
pub struct KeyRow {
    pub id: i64,
    pub key_id: String,
    pub label: String,
    /// argon2id PHC of the secret — never logged, never rendered.
    secret_hash: String,
    pub auth_version: i64,
    pub quota_period: Period,
    pub quota_limit_micro_usd: Option<i64>,
    pub warn_ratio_pct: i64,
    pub rpm_limit: Option<i64>,
    pub expires_at: Option<i64>,
    pub revoked_at: Option<i64>,
}

impl KeyRow {
    /// Explicit quota limit, or `None` for an unlimited key.
    pub fn quota_limit(&self) -> Option<i64> {
        self.quota_limit_micro_usd
    }

    /// The stored argon2id PHC — only [`authenticate`] needs it.
    fn secret_hash(&self) -> &str {
        &self.secret_hash
    }
}

impl std::fmt::Debug for KeyRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyRow")
            .field("id", &self.id)
            .field("key_id", &self.key_id)
            .field("label", &self.label)
            .field("auth_version", &self.auth_version)
            .field("quota_period", &self.quota_period)
            .field("quota_limit_micro_usd", &self.quota_limit_micro_usd)
            .field("rpm_limit", &self.rpm_limit)
            .field("expires_at", &self.expires_at)
            .field("revoked_at", &self.revoked_at)
            .finish_non_exhaustive()
    }
}

#[derive(sqlx::FromRow)]
struct KeyRecord {
    id: i64,
    key_id: String,
    label: String,
    secret_hash: String,
    auth_version: i64,
    quota_period: String,
    quota_limit_micro_usd: Option<i64>,
    warn_ratio_pct: i64,
    rpm_limit: Option<i64>,
    expires_at: Option<i64>,
    revoked_at: Option<i64>,
}

/// Load the row for `key_id`, through the in-process hot cache (HYP-487).
///
/// Admin writes to `client_key` invalidate the entry immediately; a direct SQL
/// edit is visible within [`crate::hot_cache::DEFAULT_TTL`]. Unknown key ids are
/// never cached.
pub async fn find_by_key_id(
    state: &AppState,
    key_id: &str,
) -> Result<Option<KeyRow>, sqlx::Error> {
    // HYP-485: wall time of the client-key lookup on the request log. A cache hit
    // returns without touching the pool, so this bucket drops under load.
    crate::timing::timed(
        crate::timing::Wait::SelectClientKey,
        find_by_key_id_inner(state, key_id),
    )
    .await
}

async fn find_by_key_id_inner(
    state: &AppState,
    key_id: &str,
) -> Result<Option<KeyRow>, sqlx::Error> {
    if let Some(row) = state.hot_cache.key_row(key_id) {
        return Ok(Some(row));
    }
    let record: Option<KeyRecord> = sqlx::query_as(
        "SELECT id, key_id, label, secret_hash, auth_version, quota_period,
                quota_limit_micro_usd, warn_ratio_pct, rpm_limit, expires_at, revoked_at
           FROM client_key WHERE key_id = ?1",
    )
    .bind(key_id)
    .fetch_optional(&state.pool)
    .await?;
    let row = record.map(KeyRecord::into_row);
    if let Some(row) = &row {
        state.hot_cache.put_key_row(key_id, row.clone());
    }
    Ok(row)
}

impl KeyRecord {
    fn into_row(self) -> KeyRow {
        KeyRow {
            id: self.id,
            key_id: self.key_id,
            label: self.label,
            secret_hash: self.secret_hash,
            auth_version: self.auth_version,
            quota_period: Period::parse(&self.quota_period).unwrap_or_default(),
            quota_limit_micro_usd: self.quota_limit_micro_usd,
            warn_ratio_pct: self.warn_ratio_pct,
            rpm_limit: self.rpm_limit,
            expires_at: self.expires_at,
            revoked_at: self.revoked_at,
        }
    }
}

/// A PHC string used to burn the same CPU when the `key_id` is unknown, so an
/// attacker cannot tell "no such key" from "wrong secret" by latency.
fn dummy_hash() -> &'static str {
    use std::sync::OnceLock;
    static DUMMY: OnceLock<String> = OnceLock::new();
    DUMMY.get_or_init(|| crypto::hash_secret("sk-lr-000000000000_dummy").unwrap_or_default())
}

/// Authenticate a proxied request (`docs/spec.md §6.2`).
///
/// Order matters: the row is always read (so auth_version is authoritative), the
/// secret is verified through the `auth_version`-scoped cache, and only then are
/// `revoked_at` / `expires_at` checked — a revoked key must answer
/// `key_revoked`, not `unauthorized`, even while its argon2 verdict is cached.
pub async fn authenticate(
    state: &AppState,
    authorization: Option<&str>,
    now_ms: i64,
) -> Result<KeyRow, AuthError> {
    let token = bearer(authorization).ok_or(AuthError::MissingKey)?;
    let parts = parse(token).ok_or(AuthError::Unauthorized)?;

    let Some(row) = find_by_key_id(state, parts.key_id)
        .await
        .map_err(|error| {
            tracing::error!(error = %error, "client_key lookup failed");
            AuthError::Unauthorized
        })?
    else {
        // Equalise the timing of "unknown key_id" with "wrong secret".
        let _ = crypto::verify_secret(dummy_hash(), parts.secret);
        return Err(AuthError::Unauthorized);
    };

    let verified = state.key_cache.verify_cached_for_version(
        token,
        row.secret_hash(),
        row.auth_version,
        parts.secret,
    );
    if !verified {
        return Err(AuthError::Unauthorized);
    }

    if row.revoked_at.is_some() {
        return Err(AuthError::Revoked);
    }
    if let Some(expires_at) = row.expires_at {
        if expires_at <= now_ms {
            return Err(AuthError::Expired);
        }
    }
    Ok(row)
}
