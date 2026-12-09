//! Shared view helpers for the admin templates: the base layout context, the
//! nav selection, flash messages, and the constant-time token comparison used by
//! CSRF checks.
//!
//! Nothing in here can hold a secret: `Base` is handed to every template, so it
//! carries only what the layout prints — site name, admin email/role, the CSRF
//! token the forms must echo, and a flash message.

use std::collections::HashMap;

use crate::admin::AdminSession;
use crate::db;
use crate::state::AppState;

/// Which nav entry is current (`aria-current="page"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    Dashboard,
    Providers,
    Models,
    Keys,
    Usage,
    Settings,
    Sessions,
}

impl Nav {
    pub fn as_str(self) -> &'static str {
        match self {
            Nav::Dashboard => "dashboard",
            Nav::Providers => "providers",
            Nav::Models => "models",
            Nav::Keys => "keys",
            Nav::Usage => "usage",
            Nav::Settings => "settings",
            Nav::Sessions => "sessions",
        }
    }
}

/// Context every page template includes.
#[derive(Debug, Clone)]
pub struct Base {
    pub site_name: String,
    pub admin_email: String,
    pub admin_role: String,
    pub csrf: String,
    pub nav: &'static str,
    pub flash: Flash,
}

/// One banner under the topbar: its level (`ok`, `error` or empty for none) and
/// its copy. Built from `flash_from`, so the level can never be set from the URL.
#[derive(Debug, Clone, Default)]
pub struct Flash {
    /// Banner modifier appended to `.banner`; empty renders no banner.
    pub level: &'static str,
    pub text: String,
}

impl Flash {
    /// No banner. Used by render-only paths (a first GET, an htmx fragment) that
    /// have no redirect to explain.
    pub const NONE: Flash = Flash {
        level: "",
        text: String::new(),
    };

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

impl From<(&'static str, &'static str)> for Flash {
    fn from((level, text): (&'static str, &'static str)) -> Self {
        match text.is_empty() {
            true => Self::default(),
            false => Self {
                level,
                text: text.to_string(),
            },
        }
    }
}

impl Base {
    /// Build the layout context, reading `site_name` from `setting` (defaults to
    /// `llm-router` when the row is missing).
    pub async fn load(
        state: &AppState,
        session: &AdminSession,
        nav: Nav,
        flash: impl Into<Flash>,
    ) -> Self {
        let site_name = db::get_setting(&state.pool, crate::settings::KEY_SITE_NAME)
            .await
            .ok()
            .flatten()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| crate::settings::DEFAULT_SITE_NAME.to_string());

        Self {
            site_name,
            admin_email: session.email.clone(),
            admin_role: session.role.clone(),
            csrf: session.csrf_token.clone(),
            nav: nav.as_str(),
            flash: flash.into(),
        }
    }

    /// Build the layout from settings a page already loaded, so a page whose
    /// query budget is fixed (`/usage`: AC-6) does not spend an extra statement
    /// re-reading `site_name`.
    pub fn from_settings(
        settings: &crate::settings::Settings,
        session: &AdminSession,
        nav: Nav,
        flash: impl Into<Flash>,
    ) -> Self {
        Self {
            site_name: settings.site_name.clone(),
            admin_email: session.email.clone(),
            admin_role: session.role.clone(),
            csrf: session.csrf_token.clone(),
            nav: nav.as_str(),
            flash: flash.into(),
        }
    }
}

/// Turn a `?ok=`/`?err=` redirect parameter into a `(level, text)` pair.
///
/// Only codes are passed through the URL — never user data, never a secret — so
/// the message text lives in code and a crafted link cannot inject copy.
///
/// `level` is the banner modifier the template appends to `.banner`
/// (`ok` for a saved/finished action, `error` for a refusal); `level` and text
/// are both empty when the query carries no known code, so the page renders no
/// banner at all (CTO-Q1 = A, `docs/ui.md` §12).
pub fn flash_from(query: &HashMap<String, String>) -> (&'static str, &'static str) {
    let level = match (query.get("ok"), query.get("err")) {
        (Some(_), _) => "ok",
        (None, Some(_)) => "error",
        (None, None) => return ("", ""),
    };
    match flash_text(query) {
        // An unknown code is not a message: no banner, and no level to style it.
        "" => ("", ""),
        text => (level, text),
    }
}

/// The copy behind a flash code, without its banner level.
fn flash_text(query: &HashMap<String, String>) -> &'static str {
    match (
        query.get("ok").map(String::as_str),
        query.get("err").map(String::as_str),
    ) {
        (Some(code), _) => flash_ok(code).unwrap_or(""),
        (None, Some(code)) => flash_err(code).unwrap_or(""),
        _ => "",
    }
}

/// Copy for a successful write, keyed by the code the redirect used to carry.
///
/// The htmx path names the same codes through [`admin::hx_flash`], so a message
/// exists once: the redirect and the fragment cannot drift apart.
pub fn flash_ok(code: &str) -> Option<&'static str> {
    Some(match code {
        "provider_created" => "Đã tạo provider. Key upstream đã được mã hoá at-rest.",
        "provider_updated" => "Đã lưu provider.",
        "provider_toggled" => "Đã đổi trạng thái bật/tắt provider.",
        "provider_archived" => "Đã archive provider.",
        "alias_created" => "Đã tạo model alias.",
        "alias_updated" => "Đã lưu model alias.",
        "alias_toggled" => "Đã đổi trạng thái bật/tắt alias.",
        "alias_archived" => "Đã archive alias.",
        "target_added" => "Đã thêm target vào alias — nằm cuối danh sách ưu tiên.",
        "target_updated" => "Đã lưu target.",
        "target_moved" => "Đã đổi thứ tự target — áp dụng ngay cho request kế tiếp.",
        "target_toggled" => "Đã đổi trạng thái bật/tắt target.",
        "target_archived" => "Đã archive target — alias không còn gọi tới target này.",
        "key_updated" => "Đã lưu client key.",
        "key_revoked" => "Đã thu hồi client key — request tiếp theo sẽ 401.",
        "key_rotated" => "Đã rotate key — secret cũ mất hiệu lực ngay.",
        "key_created" => "Đã tạo client key.",
        "settings_saved" => "Đã lưu cài đặt — áp dụng ngay cho request kế tiếp.",
        "session_revoked" => "Đã thu hồi phiên admin.",
        _ => return None,
    })
}

/// Copy for a refused write, keyed by the code the redirect used to carry.
pub fn flash_err(code: &str) -> Option<&'static str> {
    Some(match code {
        "provider_in_use" => {
            "Không archive được: provider còn alias đang hoạt động. Archive các alias đó trước."
        }
        "provider_not_found" => "Không tìm thấy provider.",
        "alias_not_found" => "Không tìm thấy alias.",
        "alias_in_use" => "Alias đã tồn tại ở một hàng đang hoạt động.",
        "key_not_found" => "Không tìm thấy client key, hoặc key đã bị thu hồi trước đó.",
        "invalid" => "Dữ liệu gửi lên không hợp lệ — kiểm tra lại các ô được đánh dấu.",
        "settings_invalid" => "Cài đặt không hợp lệ — kiểm tra lại các ô được đánh dấu.",
        "session_not_found" => "Không tìm thấy phiên admin (có thể đã hết hạn hoặc bị thu hồi).",
        _ => return None,
    })
}

/// Constant-time-ish token comparison for CSRF values.
///
/// Length is compared first (a length leak is not a secret leak here), then all
/// bytes are folded with XOR so the loop does not exit early.
pub fn tokens_equal(expected: &str, provided: &str) -> bool {
    let (a, b) = (expected.as_bytes(), provided.as_bytes());
    if a.len() != b.len() || a.is_empty() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Format unix milliseconds as `YYYY-MM-DD HH:MM UTC` — the single timestamp
/// shape used across the dashboard (all timestamps are UTC, `docs/schema.md`).
pub fn format_ms(ms: i64) -> String {
    use chrono::{TimeZone, Utc};
    match Utc.timestamp_millis_opt(ms).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M").to_string(),
        None => "—".to_string(),
    }
}

/// Group an integer with thin thousands separators: `1234567` → `1 234 567`.
///
/// Token counts in the usage table are read at a glance; a six-digit number
/// without grouping is misread as often as not.
pub fn thousands(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if value < 0 {
        out.push('-');
    }
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push('\u{202f}');
        }
        out.push(ch);
    }
    out
}

/// Format micro-USD for display: `1_234_567` → `1.234567`.
pub fn micro_usd(value: i64) -> String {
    let sign = if value < 0 { "-" } else { "" };
    let abs = value.unsigned_abs();
    format!("{sign}{}.{:06}", abs / 1_000_000, abs % 1_000_000)
}

/// Micro-USD per 1M tokens, rendered compactly (`200_000` → `0.2`).
pub fn price_per_mtok(value: i64) -> String {
    let abs = value.unsigned_abs();
    let sign = if value < 0 { "-" } else { "" };
    let whole = abs / 1_000_000;
    let frac = abs % 1_000_000;
    if frac == 0 {
        format!("{sign}{whole}")
    } else {
        let mut rendered = format!("{sign}{whole}.{frac:06}");
        while rendered.ends_with('0') {
            rendered.pop();
        }
        rendered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flash_codes_map_to_messages_and_ignore_user_data() {
        let mut q = HashMap::new();
        assert_eq!(flash_from(&q), ("", ""));
        q.insert("ok".to_string(), "provider_created".to_string());
        let (level, text) = flash_from(&q);
        assert_eq!(level, "ok", "a saved action renders a success banner");
        assert!(text.contains("mã hoá"));
        q.clear();
        q.insert("err".to_string(), "provider_in_use".to_string());
        let (level, text) = flash_from(&q);
        assert_eq!(level, "error", "a refusal renders an error banner");
        assert!(text.contains("alias"));
        q.clear();
        q.insert("err".to_string(), "<script>alert(1)</script>".to_string());
        assert_eq!(flash_from(&q), ("", ""), "unknown codes render nothing");
    }

    #[test]
    fn tokens_equal_rejects_empty_and_mismatched() {
        assert!(tokens_equal("abc", "abc"));
        assert!(!tokens_equal("abc", "abd"));
        assert!(!tokens_equal("abc", "ab"));
        assert!(!tokens_equal("", ""));
    }

    #[test]
    fn a_flash_carries_its_level_with_its_copy() {
        let saved = Flash::from(("ok", "Đã lưu."));
        assert_eq!(saved.level, "ok");
        assert_eq!(saved.text, "Đã lưu.");
        assert!(!saved.is_empty());

        let refused = Flash::from(("error", "Provider đang được alias dùng."));
        assert_eq!(
            refused.level, "error",
            "a refusal must not look like a save"
        );

        // No copy, no banner — and no stray level either.
        assert!(Flash::from(("ok", "")).is_empty());
        assert_eq!(Flash::from(("ok", "")).level, "");
        assert!(Flash::NONE.is_empty());
    }

    #[test]
    fn thousands_groups_digits_without_locale_surprises() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_000), "1\u{202f}000");
        assert_eq!(thousands(1_234_567), "1\u{202f}234\u{202f}567");
        assert_eq!(thousands(-4_200), "-4\u{202f}200");
    }

    #[test]
    fn micro_usd_formats_six_decimals() {
        assert_eq!(micro_usd(0), "0.000000");
        assert_eq!(micro_usd(1), "0.000001");
        assert_eq!(micro_usd(1_234_567), "1.234567");
        assert_eq!(micro_usd(-2_500_000), "-2.500000");
    }

    #[test]
    fn price_per_mtok_trims_trailing_zeros() {
        assert_eq!(price_per_mtok(200_000), "0.2");
        assert_eq!(price_per_mtok(1_000_000), "1");
        assert_eq!(price_per_mtok(1_500_000), "1.5");
        assert_eq!(price_per_mtok(0), "0");
    }
}
