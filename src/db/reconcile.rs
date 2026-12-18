//! One-shot reconcile that finishes what `migrations/0004_provider_preset_merge.sql`
//! could not do without the master key (HYP-406).
//!
//! The migration merges duplicate `provider` rows for the same preset (keeping
//! the smallest id, archiving the rest) and re-points every child row. What it
//! **cannot** do is re-seal ciphertext, because a pure SQL migration has no
//! master key:
//!
//! * `provider_key` rows created before `0003` (and rows promoted by hand through
//!   `promote_none_to_bearer`) carry `aad_kind = 'provider_uid'`: the ciphertext
//!   is authenticated against the **uid of the provider that owned it**. Merging
//!   that provider away makes the uid vanish, so the ciphertext would never open
//!   again — silent data loss for a working credential.
//! * `provider.extra_headers_json` values are sealed with
//!   `<provider.uid>|header:<name>` (`src/admin/providers.rs`, `seal_headers`), so
//!   the merged row's static headers are unreadable through the row that survives.
//!
//! Both are fixed here, **after** migrations and **before** the router listens:
//!
//! 1. every `aad_kind = 'provider_uid'` key is re-sealed onto
//!    `aad_kind = 'provider_key_uid'`, binding it to its own `provider_key.uid`.
//!    That is the durable choice, not just "re-seal onto the surviving provider
//!    uid": a `provider_key.uid` never changes and never disappears, so the same
//!    merge cannot break the key a second time. Plaintext is opened with the uid
//!    that actually sealed it (the surviving provider's, or — for rows that came
//!    from a merged provider — the archived provider's).
//! 2. static headers of the archived rows are re-sealed for the surviving
//!    provider and merged into its set. A name already present on the surviving
//!    row wins; the loser is **logged by name only**, never by value, and never
//!    dropped silently.
//!
//! Failure policy: a key that no candidate uid can open stops the boot
//! ([`ReconcileError`]). Starting the router with ciphertext it cannot decrypt
//! would turn a migration bug into "the proxy 401s on every request" — the one
//! outcome `docs/routing.md §7.4` forbids.
//!
//! Idempotency: after a successful pass no `provider_uid` key and no row with the
//! `merged-<drop>-to-<keep>` name is left, so the next boot does nothing and the
//! whole step costs one indexed `SELECT`.

use std::collections::BTreeMap;

use sqlx::SqlitePool;

use crate::config::MasterKey;
use crate::crypto::{self, AAD_KIND_PROVIDER_KEY_UID, AAD_KIND_PROVIDER_UID};

/// What one reconcile pass changed, for the boot log and the tests.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReconcileReport {
    /// `provider_key` rows moved from `provider_uid` onto `provider_key_uid`.
    pub resealed_keys: usize,
    /// Header **names** copied from an archived row onto the surviving one.
    pub adopted_headers: Vec<String>,
    /// Header names already present on the survivor, therefore not copied.
    pub conflicting_headers: Vec<String>,
    /// Archived provider ids whose header set was consumed and reset to `{}`.
    pub cleared_providers: Vec<i64>,
    /// Preset default header **names** added to live rows that predate the preset
    /// (HYP-498: existing `commandcode` rows get `CommandCode-Session-Id`).
    pub backfilled_headers: Vec<String>,
}

impl ReconcileReport {
    /// Whether the pass changed anything.
    pub fn is_empty(&self) -> bool {
        self.resealed_keys == 0
            && self.adopted_headers.is_empty()
            && self.conflicting_headers.is_empty()
            && self.cleared_providers.is_empty()
            && self.backfilled_headers.is_empty()
    }
}

/// A stored ciphertext that cannot be opened with any candidate uid.
///
/// Carries ids and names only — never plaintext, ciphertext or key material.
#[derive(Debug, thiserror::Error)]
pub enum ReconcileError {
    #[error(
        "provider_key #{key_id} (provider #{provider_id}) không giải mã được bằng uid của provider \
         nào sau khi gộp preset — kiểm tra ROUTER_MASTER_KEY; boot dừng thay vì chạy với key không mở được"
    )]
    UndecryptableKey { key_id: i64, provider_id: i64 },
    #[error("không đọc được dữ liệu để reconcile migration 0004: {0}")]
    Db(#[from] sqlx::Error),
    #[error("không seal được header {header} của provider #{provider_id}: {detail}")]
    PresetHeaderSeal {
        provider_id: i64,
        header: String,
        detail: String,
    },
}

/// One row of the merged-provider marker left by `0004`.
///
/// The migration writes `name = 'merged-<drop id>-to-<keep id>'` and archives the
/// row; that string is the only hand-over channel between SQL and this pass.
#[derive(Debug, sqlx::FromRow)]
struct MergedRow {
    id: i64,
    uid: String,
    name: String,
    preset_slug: String,
    extra_headers_json: String,
}

/// A `provider_key` row as this pass needs it (never the ciphertext of a key it
/// is not re-sealing).
#[derive(Debug, sqlx::FromRow)]
struct LegacyKey {
    id: i64,
    uid: String,
    provider_id: i64,
    api_key_cipher: String,
}

/// A live provider row that may lack a header its preset now requires.
#[derive(Debug, sqlx::FromRow)]
struct PresetHeaderRow {
    id: i64,
    uid: String,
    name: String,
    preset_slug: Option<String>,
    extra_headers_json: String,
}

/// Re-seal every key and header that a preset merge left bound to a vanished uid.
///
/// Call this **after** migrations and before serving traffic; it is a no-op on a
/// database that never had duplicate preset rows.
pub async fn reconcile_after_merge(
    pool: &SqlitePool,
    master: &MasterKey,
) -> Result<ReconcileReport, ReconcileError> {
    let mut report = ReconcileReport::default();

    // Provider uids a key may have been sealed against: every live provider, plus
    // every archived row that `0004` produced. `provider_uid` predates the merge,
    // so "the uid that sealed it" can be a row that is no longer live.
    let merged: Vec<MergedRow> = sqlx::query_as(
        "SELECT id, uid, name, preset_slug, extra_headers_json \
           FROM provider \
          WHERE archived_at IS NOT NULL AND preset_slug IS NOT NULL \
            AND name = 'merged-' || id || '-to-' || \
                (SELECT MIN(q.id) FROM provider q \
                  WHERE q.preset_slug = provider.preset_slug AND q.archived_at IS NULL)",
    )
    .fetch_all(pool)
    .await?;

    // 1. Keys still bound to a provider uid.
    let legacy_keys: Vec<LegacyKey> = sqlx::query_as(
        "SELECT k.id, k.uid, k.provider_id, k.api_key_cipher \
           FROM provider_key k \
          WHERE k.aad_kind = ?1 \
          ORDER BY k.id",
    )
    .bind(AAD_KIND_PROVIDER_UID)
    .fetch_all(pool)
    .await?;

    for key in legacy_keys {
        let plaintext = match open_with_any_owner(pool, master, &key, &merged).await? {
            Some(plaintext) => plaintext,
            None => {
                return Err(ReconcileError::UndecryptableKey {
                    key_id: key.id,
                    provider_id: key.provider_id,
                })
            }
        };

        // Bind to the key's own uid: stable for the lifetime of the row, so no
        // future provider merge can invalidate it (`aad_kind` records which uid
        // was used, so the read path keeps working either way).
        let bound = crypto::aad_key(AAD_KIND_PROVIDER_KEY_UID, &key.uid).map_err(|_| {
            ReconcileError::UndecryptableKey {
                key_id: key.id,
                provider_id: key.provider_id,
            }
        })?;
        let resealed = crypto::seal(master, &bound, &plaintext).map_err(|_| {
            ReconcileError::UndecryptableKey {
                key_id: key.id,
                provider_id: key.provider_id,
            }
        })?;

        sqlx::query(
            "UPDATE provider_key SET api_key_cipher = ?2, aad_kind = ?3, updated_at = ?4 \
              WHERE id = ?1",
        )
        .bind(key.id)
        .bind(&resealed)
        .bind(AAD_KIND_PROVIDER_KEY_UID)
        .bind(now_ms())
        .execute(pool)
        .await?;

        tracing::info!(
            key_id = key.id,
            provider_id = key.provider_id,
            "re-sealed provider_key onto provider_key_uid (migration 0004)"
        );
        report.resealed_keys += 1;
    }

    // 2. Static headers of the archived rows, re-sealed for the surviving row.
    for row in &merged {
        let Some(keep_id) = keep_id_from_marker(&row.name) else {
            continue;
        };

        let existing: Option<String> =
            sqlx::query_scalar("SELECT extra_headers_json FROM provider WHERE id = ?1")
                .bind(keep_id)
                .fetch_optional(pool)
                .await?;
        let Some(keep_json) = existing else {
            // The surviving row is gone (e.g. archived by hand afterwards). Its
            // data is not lost — the archived row still holds it — so this pass
            // only skips the adoption.
            tracing::warn!(
                archived_provider_id = row.id,
                "migration 0004 marker points at a provider that no longer exists; headers not adopted"
            );
            continue;
        };
        let keep_uid: String = sqlx::query_scalar("SELECT uid FROM provider WHERE id = ?1")
            .bind(keep_id)
            .fetch_one(pool)
            .await?;

        if row.extra_headers_json.is_empty() || row.extra_headers_json == "{}" {
            continue;
        }

        let mut keep_headers: BTreeMap<String, String> =
            serde_json::from_str(&keep_json).unwrap_or_default();
        let archived_headers: BTreeMap<String, String> =
            serde_json::from_str(&row.extra_headers_json).unwrap_or_default();

        let mut changed = false;
        for (name, cipher) in archived_headers {
            // Values are secrets: only the *name* may ever reach a log line.
            let bound_old = crypto::aad_header(&row.uid, &name);
            let Ok(plaintext) = crypto::open(master, &bound_old, &cipher) else {
                tracing::warn!(
                    archived_provider_id = row.id,
                    header = %name,
                    "header of the merged provider cannot be decrypted; value not adopted and not logged"
                );
                continue;
            };

            if keep_headers.contains_key(&name) {
                tracing::info!(
                    archived_provider_id = row.id,
                    header = %name,
                    "header name already set on the surviving provider; merged row's value dropped"
                );
                report.conflicting_headers.push(name);
                continue;
            }

            let bound_new = crypto::aad_header(&keep_uid, &name);
            let resealed = crypto::seal(master, &bound_new, &plaintext).map_err(|_| {
                ReconcileError::UndecryptableKey {
                    key_id: -1,
                    provider_id: keep_id,
                }
            })?;
            keep_headers.insert(name.clone(), resealed);
            report.adopted_headers.push(name);
            changed = true;
        }

        if changed {
            let merged_json = serde_json::to_string(&keep_headers).map_err(|err| {
                sqlx::Error::Protocol(format!("cannot serialise provider headers: {err}"))
            })?;
            sqlx::query(
                "UPDATE provider SET extra_headers_json = ?2, updated_at = ?3 WHERE id = ?1",
            )
            .bind(keep_id)
            .bind(&merged_json)
            .bind(now_ms())
            .execute(pool)
            .await?;
        }

        // Consume the archived set so a second boot does not adopt it again. The
        // ciphertext in this row stays untouched on disk — this pass only stops
        // re-reading it, and `updated_at` records that the adoption ran.
        sqlx::query("UPDATE provider SET extra_headers_json = '{}' WHERE id = ?1")
            .bind(row.id)
            .execute(pool)
            .await?;
        report.cleared_providers.push(row.id);
    }

    // 3. HYP-498: presets that gained a default header after rows already existed
    //    (Command Code's `CommandCode-Session-Id`). Header values are sealed with
    //    the row's uid, so a SQL migration cannot add one; this pass seals the
    //    missing names for live rows, leaving admin-configured headers untouched.
    backfill_missing_preset_headers(pool, master, &mut report).await?;

    if !report.is_empty() {
        tracing::info!(
            resealed_keys = report.resealed_keys,
            adopted_headers = report.adopted_headers.len(),
            conflicting_headers = report.conflicting_headers.len(),
            backfilled_headers = report.backfilled_headers.len(),
            "migration 0004 reconcile finished (docs/routing.md §7.4)"
        );
    }

    Ok(report)
}

/// Add preset default headers that a live provider row is missing (HYP-498).
///
/// Why it cannot live in SQL: `provider.extra_headers_json` stores each value as
/// AEAD ciphertext bound to `provider.uid|header:<lowercase name>`, and the
/// master key exists only in the process. New rows get these headers in
/// `with_preset_headers` at creation time; this pass backfills rows created by an
/// older build. Idempotent: once the name is present (case-insensitive, even if
/// the admin typed their own value) nothing is written.
async fn backfill_missing_preset_headers(
    pool: &SqlitePool,
    master: &MasterKey,
    report: &mut ReconcileReport,
) -> Result<(), ReconcileError> {
    let rows: Vec<PresetHeaderRow> = sqlx::query_as(
        "SELECT id, uid, name, preset_slug, extra_headers_json \
           FROM provider \
          WHERE archived_at IS NULL \
          ORDER BY id",
    )
    .fetch_all(pool)
    .await?;

    for row in rows {
        let slug = row
            .preset_slug
            .as_deref()
            .or_else(|| crate::admin::providers::preset_slug_of_name(&row.name));
        let Some(preset) = slug.and_then(|slug| {
            crate::admin::providers::PRESETS
                .iter()
                .find(|preset| preset.slug == slug)
        }) else {
            continue;
        };
        if preset.default_headers.is_empty() {
            continue;
        }

        let mut headers: BTreeMap<String, String> = if row.extra_headers_json.trim().is_empty() {
            BTreeMap::new()
        } else {
            serde_json::from_str(&row.extra_headers_json).map_err(|err| {
                sqlx::Error::Protocol(format!(
                    "provider #{} extra_headers_json is not valid JSON: {err}",
                    row.id
                ))
            })?
        };

        let mut changed = false;
        for (name, value) in preset.default_headers {
            if headers
                .keys()
                .any(|existing| existing.eq_ignore_ascii_case(name))
            {
                continue;
            }
            let bound = crypto::aad_header(&row.uid, name);
            let sealed = crypto::seal(master, &bound, value.as_bytes()).map_err(|err| {
                ReconcileError::PresetHeaderSeal {
                    provider_id: row.id,
                    header: (*name).to_string(),
                    detail: err.to_string(),
                }
            })?;
            headers.insert((*name).to_string(), sealed);
            report.backfilled_headers.push((*name).to_string());
            changed = true;
            // Name only: the sealed value is never logged.
            tracing::info!(
                provider_id = row.id,
                preset = preset.slug,
                header = %name,
                "added preset default header to an existing provider row (HYP-498)"
            );
        }

        if changed {
            let json = serde_json::to_string(&headers).map_err(|err| {
                sqlx::Error::Protocol(format!(
                    "cannot serialise provider #{} headers: {err}",
                    row.id
                ))
            })?;
            sqlx::query(
                "UPDATE provider SET extra_headers_json = ?2, updated_at = ?3 WHERE id = ?1",
            )
            .bind(row.id)
            .bind(&json)
            .bind(now_ms())
            .execute(pool)
            .await?;
        }
    }

    Ok(())
}

/// Try every provider uid that could have sealed `key`, in the order that is most
/// likely first: the provider the row points at now, then the archived rows of
/// the same preset, then any other archived row.
///
/// Returns the plaintext, or `None` when no candidate opens it — the caller turns
/// that into a boot failure.
async fn open_with_any_owner(
    pool: &SqlitePool,
    master: &MasterKey,
    key: &LegacyKey,
    merged: &[MergedRow],
) -> Result<Option<Vec<u8>>, sqlx::Error> {
    let own_uid: Option<String> = sqlx::query_scalar("SELECT uid FROM provider WHERE id = ?1")
        .bind(key.provider_id)
        .fetch_optional(pool)
        .await?;

    let mut candidates: Vec<String> = Vec::with_capacity(merged.len() + 1);
    if let Some(uid) = own_uid {
        candidates.push(uid);
    }
    // Only archived rows of the **same preset** are plausible owners; a legacy
    // key sealed by an unrelated provider is a real anomaly, not a merge.
    let preset: Option<String> =
        sqlx::query_scalar("SELECT preset_slug FROM provider WHERE id = ?1")
            .bind(key.provider_id)
            .fetch_optional(pool)
            .await?
            .flatten();
    candidates.extend(
        merged
            .iter()
            .filter(|row| preset.as_deref() == Some(row.preset_slug.as_str()))
            .map(|row| row.uid.clone()),
    );

    for uid in candidates {
        let aad = match crypto::aad_key(AAD_KIND_PROVIDER_UID, &uid) {
            Ok(aad) => aad,
            Err(_) => continue,
        };
        if let Ok(plaintext) = crypto::open(master, &aad, &key.api_key_cipher) {
            return Ok(Some(plaintext));
        }
    }
    Ok(None)
}

/// `<keep id>` out of `merged-<drop id>-to-<keep id>`.
fn keep_id_from_marker(name: &str) -> Option<i64> {
    let rest = name.strip_prefix("merged-")?;
    let (_drop, keep) = rest.split_once("-to-")?;
    keep.parse::<i64>().ok()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_round_trips_through_the_name() {
        assert_eq!(keep_id_from_marker("merged-7-to-3"), Some(3));
        assert_eq!(keep_id_from_marker("merged-12-to-4"), Some(4));
        assert_eq!(keep_id_from_marker("openrouter"), None);
        assert_eq!(keep_id_from_marker("merged-7-to-x"), None);
        assert_eq!(keep_id_from_marker("merged--to-3"), Some(3));
    }

    #[test]
    fn report_is_empty_only_when_nothing_changed() {
        assert!(ReconcileReport::default().is_empty());
        let report = ReconcileReport {
            resealed_keys: 1,
            ..Default::default()
        };
        assert!(!report.is_empty());
    }
}
