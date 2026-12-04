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
    pub flash: String,
}

impl Base {
    /// Build the layout context, reading `site_name` from `setting` (defaults to
    /// `llm-router` when the row is missing).
    pub async fn load(state: &AppState, session: &AdminSession, nav: Nav, flash: String) -> Self {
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
            flash,
        }
    }

    /// Build the layout from settings a page already loaded, so a page whose
    /// query budget is fixed (`/usage`: AC-6) does not spend an extra statement
    /// re-reading `site_name`.
    pub fn from_settings(
        settings: &crate::settings::Settings,
        session: &AdminSession,
        nav: Nav,
        flash: String,
    ) -> Self {
        Self {
            site_name: settings.site_name.clone(),
            admin_email: session.email.clone(),
            admin_role: session.role.clone(),
            csrf: session.csrf_token.clone(),
            nav: nav.as_str(),
            flash,
        }
    }
}

/// Turn a `?ok=`/`?err=` redirect parameter into a flash message.
///
/// Only codes are passed through the URL — never user data, never a secret — so
/// the message text lives in code and a crafted link cannot inject copy.
pub fn flash_from(query: &HashMap<String, String>) -> &'static str {
    match (
        query.get("ok").map(String::as_str),
        query.get("err").map(String::as_str),
    ) {
        (Some(code), _) => match code {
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
            "key_created" => "Đã tạo client key.",
            "settings_saved" => "Đã lưu cài đặt — áp dụng ngay cho request kế tiếp.",
            "session_revoked" => "Đã thu hồi phiên admin.",
            _ => "",
        },
        (None, Some(code)) => match code {
            "provider_in_use" => {
                "Không archive được: provider còn alias đang hoạt động. Archive các alias đó trước."
            }
            "provider_not_found" => "Không tìm thấy provider.",
            "alias_not_found" => "Không tìm thấy alias.",
            "alias_in_use" => "Alias đã tồn tại ở một hàng đang hoạt động.",
            "key_not_found" => "Không tìm thấy client key, hoặc key đã bị thu hồi trước đó.",
            "invalid" => "Dữ liệu gửi lên không hợp lệ — kiểm tra lại các ô được đánh dấu.",
            "settings_invalid" => "Cài đặt không hợp lệ — kiểm tra lại các ô được đánh dấu.",
            "session_not_found" => {
                "Không tìm thấy phiên admin (có thể đã hết hạn hoặc bị thu hồi)."
            }
            _ => "",
        },
        _ => "",
    }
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
        assert_eq!(flash_from(&q), "");
        q.insert("ok".to_string(), "provider_created".to_string());
        assert!(flash_from(&q).contains("mã hoá"));
        q.clear();
        q.insert("err".to_string(), "provider_in_use".to_string());
        assert!(flash_from(&q).contains("alias"));
        q.clear();
        q.insert("err".to_string(), "<script>alert(1)</script>".to_string());
        assert_eq!(flash_from(&q), "", "unknown codes render nothing");
    }

    #[test]
    fn tokens_equal_rejects_empty_and_mismatched() {
        assert!(tokens_equal("abc", "abc"));
        assert!(!tokens_equal("abc", "abd"));
        assert!(!tokens_equal("abc", "ab"));
        assert!(!tokens_equal("", ""));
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
