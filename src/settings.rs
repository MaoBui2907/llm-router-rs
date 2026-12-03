//! Global, runtime-editable settings (`setting` table, `docs/schema.md §8`).
//!
//! Every value is read from SQLite **at the moment it is needed** — never cached
//! in [`crate::state::AppState`] at boot — so an operator saving `/settings` sees
//! the new behaviour on the very next request (`docs/tasks.md §T6` AC-4):
//!
//! * `site_name` is read while rendering any page ([`crate::admin::view::Base`]).
//! * `warn_ratio_default` is read on each proxied request that has a quota limit
//!   ([`effective_warn_ratio`]) and prefills the "create key" form.
//! * `usage_retention_days` is read at the start of every maintenance sweep
//!   ([`crate::maintenance`]).
//!
//! All reads fall back to the documented default when the row is missing or
//! unparsable: a corrupted setting must not break request handling, and the
//! warning threshold is advisory (it never blocks a request).

use sqlx::SqlitePool;

/// Default `site_name` (`docs/schema.md §8`).
pub const DEFAULT_SITE_NAME: &str = "llm-router";
/// Default warning threshold in percent (`docs/spec.md §7.1`).
pub const DEFAULT_WARN_RATIO_PCT: i64 = 80;
/// Default usage retention in days (`docs/schema.md §8`).
pub const DEFAULT_USAGE_RETENTION_DAYS: i64 = 90;
/// Longest accepted `site_name`, in characters.
pub const MAX_SITE_NAME_LEN: usize = 60;
/// Upper bound on `usage_retention_days`: ten years, so a typo cannot ask the
/// purge to scan a century of rows.
pub const MAX_USAGE_RETENTION_DAYS: i64 = 3_650;

pub const KEY_SITE_NAME: &str = "site_name";
pub const KEY_WARN_RATIO_DEFAULT: &str = "warn_ratio_default";
pub const KEY_USAGE_RETENTION_DAYS: &str = "usage_retention_days";

/// The three settings `/settings` exposes, with defaults applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub site_name: String,
    pub warn_ratio_pct: i64,
    pub usage_retention_days: i64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            site_name: DEFAULT_SITE_NAME.to_string(),
            warn_ratio_pct: DEFAULT_WARN_RATIO_PCT,
            usage_retention_days: DEFAULT_USAGE_RETENTION_DAYS,
        }
    }
}

/// Read all three settings in **one** query (the `/usage` page has a query
/// budget, so the settings read must not cost three).
pub async fn load(pool: &SqlitePool) -> Result<Settings, sqlx::Error> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT key, value FROM setting WHERE key IN (?1, ?2, ?3)")
            .bind(KEY_SITE_NAME)
            .bind(KEY_WARN_RATIO_DEFAULT)
            .bind(KEY_USAGE_RETENTION_DAYS)
            .fetch_all(pool)
            .await?;

    let mut settings = Settings::default();
    for (key, value) in rows {
        match key.as_str() {
            KEY_SITE_NAME => {
                if let Ok(name) = parse_site_name(&value) {
                    settings.site_name = name;
                }
            }
            KEY_WARN_RATIO_DEFAULT => {
                if let Ok(pct) = parse_warn_ratio(&value) {
                    settings.warn_ratio_pct = pct;
                }
            }
            KEY_USAGE_RETENTION_DAYS => {
                if let Ok(days) = parse_retention_days(&value) {
                    settings.usage_retention_days = days;
                }
            }
            _ => {}
        }
    }
    Ok(settings)
}

/// `warn_ratio_default`, read on the request path.
///
/// A database error is logged and replaced by [`DEFAULT_WARN_RATIO_PCT`]: the
/// warning header is advisory, so a settings read must never fail a proxied
/// request.
pub async fn warn_ratio_pct(pool: &SqlitePool) -> i64 {
    match crate::db::get_setting(pool, KEY_WARN_RATIO_DEFAULT).await {
        Ok(Some(raw)) => parse_warn_ratio(&raw).unwrap_or(DEFAULT_WARN_RATIO_PCT),
        Ok(None) => DEFAULT_WARN_RATIO_PCT,
        Err(error) => {
            tracing::warn!(error = %error, "cannot read warn_ratio_default; using the default");
            DEFAULT_WARN_RATIO_PCT
        }
    }
}

/// The threshold that actually governs `x-quota-warning` / `warned_at` for one
/// request.
///
/// `warn_ratio_default` is a **global** warning threshold and the key has its own
/// (`client_key.warn_ratio_pct`); the effective one is the **smaller** of the two,
/// so the operator's global knob always takes effect on the next request and the
/// per-key value can only warn *earlier*, never later. Warning is advisory — it
/// never blocks — so warning earlier is the safe direction.
///
/// `docs/api.md §4` documents the rule.
pub async fn effective_warn_ratio(pool: &SqlitePool, key_warn_ratio_pct: i64) -> i64 {
    let global = warn_ratio_pct(pool).await;
    key_warn_ratio_pct.min(global).clamp(1, 100)
}

/// `usage_retention_days`, read at the start of each maintenance sweep.
pub async fn usage_retention_days(pool: &SqlitePool) -> i64 {
    match crate::db::get_setting(pool, KEY_USAGE_RETENTION_DAYS).await {
        Ok(Some(raw)) => parse_retention_days(&raw).unwrap_or(DEFAULT_USAGE_RETENTION_DAYS),
        Ok(None) => DEFAULT_USAGE_RETENTION_DAYS,
        Err(error) => {
            tracing::warn!(error = %error, "cannot read usage_retention_days; using the default");
            DEFAULT_USAGE_RETENTION_DAYS
        }
    }
}

/// Validate a submitted `site_name`.
pub fn parse_site_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Tên hiển thị không được để trống.".to_string());
    }
    if trimmed.chars().count() > MAX_SITE_NAME_LEN {
        return Err(format!("Tên hiển thị tối đa {MAX_SITE_NAME_LEN} ký tự."));
    }
    Ok(trimmed.to_string())
}

/// Validate a submitted `warn_ratio_default` (percent, 1..=100).
pub fn parse_warn_ratio(raw: &str) -> Result<i64, String> {
    let value: i64 = raw
        .trim()
        .parse()
        .map_err(|_| "Ngưỡng cảnh báo phải là số nguyên từ 1 đến 100.".to_string())?;
    if !(1..=100).contains(&value) {
        return Err("Ngưỡng cảnh báo phải nằm trong khoảng 1–100%.".to_string());
    }
    Ok(value)
}

/// Validate a submitted `usage_retention_days` (1..=[`MAX_USAGE_RETENTION_DAYS`]).
pub fn parse_retention_days(raw: &str) -> Result<i64, String> {
    let value: i64 = raw
        .trim()
        .parse()
        .map_err(|_| "Số ngày lưu usage phải là số nguyên.".to_string())?;
    if !(1..=MAX_USAGE_RETENTION_DAYS).contains(&value) {
        return Err(format!(
            "Số ngày lưu usage phải nằm trong khoảng 1–{MAX_USAGE_RETENTION_DAYS}."
        ));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_documented_values() {
        let settings = Settings::default();
        assert_eq!(settings.site_name, "llm-router");
        assert_eq!(settings.warn_ratio_pct, 80);
        assert_eq!(settings.usage_retention_days, 90);
    }

    #[test]
    fn warn_ratio_validates_the_range() {
        assert_eq!(parse_warn_ratio("50").unwrap(), 50);
        assert_eq!(parse_warn_ratio(" 100 ").unwrap(), 100);
        for bad in ["0", "101", "-1", "", "abc", "1.5"] {
            assert!(parse_warn_ratio(bad).is_err(), "{bad} must be rejected");
        }
    }

    #[test]
    fn retention_days_validates_the_range() {
        assert_eq!(parse_retention_days("1").unwrap(), 1);
        assert_eq!(parse_retention_days("90").unwrap(), 90);
        for bad in ["0", "-1", "", "x", "3651"] {
            assert!(parse_retention_days(bad).is_err(), "{bad} must be rejected");
        }
    }

    #[test]
    fn site_name_is_trimmed_and_bounded() {
        assert_eq!(parse_site_name("  Router  ").unwrap(), "Router");
        assert!(parse_site_name("   ").is_err());
        assert!(parse_site_name(&"a".repeat(MAX_SITE_NAME_LEN + 1)).is_err());
    }
}
