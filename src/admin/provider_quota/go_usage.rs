//! Adapter dạng **meter theo cửa sổ hạn mức** của một gói thuê bao: một call duy
//! nhất, endpoint là sibling của version prefix chat (không nằm dưới `base_url`),
//! body chứa ba meter cố định — 5 giờ, tuần, tháng — mỗi meter là % đã dùng cộng
//! mốc reset (HYP-463, `docs/providers.md §6`).
//!
//! Contract (mức bằng chứng: **route verified against real service; body verified
//! against docs** — hai mức khác nhau, xem `docs/providers.md §6`):
//!
//! ```text
//! GET {origin}/inference/go/v1/usage
//! 200 {"usage": {"rolling": {"status": "ok", "percent": 30,
//!                            "resetsAt": "2026-11-21T15:00:00.000Z"},
//!                "weekly":  {"status": "rate-limited", "percent": 100,
//!                            "resetsAt": "2026-11-23T00:00:00.000Z"},
//!                "monthly": {"status": "ok", "percent": 50,
//!                            "resetsAt": "2026-12-01T00:00:00.000Z"}}}
//! 401 {"type": "error", "error": {"type": "AuthError", "message": "Unauthorized"}}
//! 403 {"type": "error", "error": {"type": "EntitlementError", "message": "..."}}
//! ```
//!
//! **Route** đo trên dịch vụ thật 13/12/2026: không header → `401 AuthError`; key
//! ngoài gói → `403 EntitlementError` ⇒ route tồn tại và chặn bằng đúng
//! `Authorization: Bearer` của key chat trong pool (không cần key Console riêng).
//! **Body** 2xx lấy từ trang docs chính thức (đối chiếu 13/12/2026), chưa ai đọc
//! 200 bằng một key thật trong gói ⇒ shape body là mức "verified against docs".
//!
//! Endpoint **không** phải `{base_url}/usage`: `base_url` của row là mặt phẳng chat
//! (`…/inference/go/openai/v1`, hoặc `…/inference/go/anthropic/v1` cho plane
//! messages) còn usage là `…/inference/go/v1/usage`. Vì vậy URL dựng từ
//! [`origin_of`] cộng path cố định, không nối vào `base_url`.
//!
//! Bất biến: body thiếu meter nào thì **lỗi**, không suy ra 0 cho meter đó; meter
//! `rate-limited` vẫn hiện (trạng thái đi kèm giá trị, không thay giá trị).

use super::{format_amount, number_of, origin_of, QuotaAdapter, QuotaMetric, QuotaOutcome};

/// Ba meter của contract, theo đúng thứ tự hiển thị: (khoá trong body, nhãn).
const METERS: [(&str, &str); 3] = [
    ("rolling", "Hạn mức 5 giờ (rolling)"),
    ("weekly", "Hạn mức tuần (weekly)"),
    ("monthly", "Hạn mức tháng (monthly)"),
];

pub struct Adapter;

impl QuotaAdapter for Adapter {
    fn id(&self) -> &'static str {
        "go-usage"
    }

    fn evidence(&self) -> &'static str {
        "route verified against real service; body verified against docs"
    }

    fn endpoint(&self, base_url: &str) -> Result<String, String> {
        // Usage nằm cạnh version prefix của chat, không nằm dưới nó.
        Ok(format!("{}/inference/go/v1/usage", origin_of(base_url)?))
    }

    /// `403` = key này không thuộc gói ⇒ nói đúng chuyện đó, và đó là trạng thái
    /// `unsupported` chứ không phải lỗi hạ tầng. `401` vẫn đi map chung.
    fn refusal_outcome(&self, status: u16) -> Option<QuotaOutcome> {
        match status {
            403 => Some(QuotaOutcome::Unsupported(
                "Gói Go không bao gồm key này (upstream trả HTTP 403).".to_string(),
            )),
            _ => None,
        }
    }

    fn parse(&self, body: &serde_json::Value) -> Result<Vec<QuotaMetric>, String> {
        let usage = body
            .get("usage")
            .ok_or_else(|| "Upstream không trả trường usage.".to_string())?;

        let mut metrics = Vec::with_capacity(METERS.len());
        for (key, label) in METERS {
            let meter = usage
                .get(key)
                .ok_or_else(|| format!("Upstream không trả meter `{key}`."))?;
            // Không có `percent` thì không có số: không bịa 0.
            let percent = number_of(meter.get("percent"))
                .ok_or_else(|| format!("Meter `{key}` thiếu percent."))?;

            let mut value = format!("{}%", format_amount(percent));
            if let Some(status) = status_token(meter) {
                // `ok` là mặc định, chỉ trạng thái khác mới đáng hiện.
                if !status.eq_ignore_ascii_case("ok") {
                    value.push_str(" · ");
                    value.push_str(&status);
                }
            }

            let metric = QuotaMetric::new(label, value).with_percent(percent);
            metrics.push(match text_of(meter.get("resetsAt")) {
                Some(reset) => metric.with_reset(reset),
                None => metric,
            });
        }
        Ok(metrics)
    }
}

/// `resetsAt` là chuỗi ISO 8601; chỉ nhận chuỗi khác rỗng.
fn text_of(value: Option<&serde_json::Value>) -> Option<String> {
    value
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// `status` là token ngắn (`ok` / `rate-limited`). Cắt về bộ ký tự an toàn để
/// không có chuỗi lạ nào từ body đi thẳng vào fragment.
fn status_token(meter: &serde_json::Value) -> Option<String> {
    let raw = meter.get("status").and_then(|value| value.as_str())?.trim();
    let token: String = raw
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_')
        .take(32)
        .collect();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> serde_json::Value {
        serde_json::from_str(include_str!(
            "../../../tests/fixtures/opencode_go_usage.json"
        ))
        .expect("fixture is valid JSON")
    }

    #[test]
    fn endpoint_replaces_the_chat_plane_with_the_usage_plane() {
        assert_eq!(
            Adapter
                .endpoint("https://upstream.example.test/inference/go/openai/v1")
                .unwrap(),
            "https://upstream.example.test/inference/go/v1/usage"
        );
        // Same origin for the messages plane and for a bare version prefix.
        assert_eq!(
            Adapter
                .endpoint("https://upstream.example.test/inference/go/anthropic/v1")
                .unwrap(),
            "https://upstream.example.test/inference/go/v1/usage"
        );
        assert_eq!(
            Adapter.endpoint("http://127.0.0.1:8080/").unwrap(),
            "http://127.0.0.1:8080/inference/go/v1/usage"
        );
        assert!(Adapter.endpoint("not a url").is_err());
    }

    #[test]
    fn the_three_meters_become_three_metrics_with_their_own_reset() {
        let metrics = Adapter.parse(&fixture()).unwrap();
        let pairs: Vec<(&str, &str)> = metrics
            .iter()
            .map(|metric| (metric.label.as_str(), metric.value.as_str()))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("Hạn mức 5 giờ (rolling)", "30%"),
                // A meter that is used up still shows its number.
                ("Hạn mức tuần (weekly)", "100% · rate-limited"),
                ("Hạn mức tháng (monthly)", "50%"),
            ]
        );
        assert_eq!(metrics[0].reset_at, "2026-11-21T15:00:00.000Z");
        assert_eq!(metrics[1].reset_at, "2026-11-23T00:00:00.000Z");
        assert_eq!(metrics[2].reset_at, "2026-12-01T00:00:00.000Z");
    }

    #[test]
    fn percents_may_arrive_as_strings_and_keep_their_decimals() {
        let body = serde_json::json!({"usage": {
            "rolling": {"status": "ok", "percent": "12.5"},
            "weekly": {"percent": 0},
            "monthly": {"status": "ok", "percent": 99.75}
        }});
        let metrics = Adapter.parse(&body).unwrap();
        assert_eq!(metrics[0].value, "12.50%");
        assert_eq!(metrics[1].value, "0%");
        assert_eq!(metrics[2].value, "99.75%");
        // No `resetsAt` published ⇒ no reset line, not an invented timestamp.
        assert!(metrics.iter().all(|metric| metric.reset_at.is_empty()));
    }

    #[test]
    fn a_body_missing_a_meter_is_an_error_not_a_fake_zero() {
        let missing_weekly = serde_json::json!({"usage": {
            "rolling": {"status": "ok", "percent": 10},
            "monthly": {"status": "ok", "percent": 10}
        }});
        assert!(Adapter.parse(&missing_weekly).is_err());
        assert!(Adapter.parse(&serde_json::json!({"usage": {}})).is_err());
        assert!(Adapter.parse(&serde_json::json!({"data": {}})).is_err());
    }

    #[test]
    fn a_meter_without_a_percent_is_an_error() {
        let body = serde_json::json!({"usage": {
            "rolling": {"status": "ok"},
            "weekly": {"status": "ok", "percent": 10},
            "monthly": {"status": "ok", "percent": 10}
        }});
        assert!(Adapter.parse(&body).is_err());
    }

    #[test]
    fn a_key_outside_the_subscription_is_unsupported_not_an_error() {
        let outcome = Adapter
            .refusal_outcome(403)
            .expect("403 has its own meaning");
        assert_eq!(outcome.status(), "unsupported");
        assert!(outcome.message().contains("Gói Go"));
        // 401 (bad/missing key) keeps the shared mapping.
        assert!(Adapter.refusal_outcome(401).is_none());
        assert!(Adapter.refusal_outcome(500).is_none());
    }

    #[test]
    fn an_unknown_status_token_cannot_inject_html() {
        let body = serde_json::json!({"usage": {
            "rolling": {"status": "<b>x</b>", "percent": 1},
            "weekly": {"status": "ok", "percent": 2},
            "monthly": {"status": "ok", "percent": 3}
        }});
        let metrics = Adapter.parse(&body).unwrap();
        assert!(!metrics[0].value.contains('<'), "{}", metrics[0].value);
        assert!(metrics[0].value.starts_with("1%"));
    }
}
