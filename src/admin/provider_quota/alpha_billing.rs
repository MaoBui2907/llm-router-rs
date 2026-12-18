//! Adapter dạng **billing credits + rate window** của một tổ chức: ba call tuần tự,
//! call sau dùng `orgId` đọc được ở call trước (HYP-445, `docs/providers.md §6`).
//!
//! Contract (mức bằng chứng: **route probe verified against real service; body
//! verified against reference client sample** — xem `docs/providers.md §6`.
//! Ba path dưới đây đo được là có thật trên host thật: không header →
//! `401 Invalid 'Authorization' header or token.`, path lạ → `404`):
//!
//! ```text
//! GET {origin}/alpha/whoami?limits=1               → {"org": {"id": "..."}} | {"org": null}
//! GET {origin}/alpha/billing/credits[?orgId=]      → {"credits": {"monthlyCredits": 12.5,
//!                                                     "purchasedCredits": 5, "freeCredits": 2},
//!                                                   "windowLimits": {"fiveHour": {...},
//!                                                                    "weekly": {...}}}
//! GET {origin}/alpha/billing/subscriptions[?orgId=] → {"data": {"planId": "...",
//!                                                       "currentPeriodEnd": "..."}}
//! ```
//!
//! `orgId` chỉ được thêm khi `whoami` trả `org.id`; tài khoản cá nhân trả
//! `{"org": null}` và billing vẫn đọc được với URL không có query (HYP-477).
//! Header gửi kèm mô phỏng bộ nhận diện CLI chính thức (UA `cli`, version, môi
//! trường production, surface cli, project slug, session id dùng chung cả chuỗi).
//!
//! Mỗi window là `{used, cap, resetAt, exceeded}`. Cap chỉ lấy từ `windowLimits` do
//! upstream tự khai: **không** có bảng plan → cap hard-code, `planId` chỉ là nhãn.
//! Field nào vắng thì không có metric đó — không suy ra số 0. `resetAt` có thể là
//! chuỗi ISO hoặc số Unix (giây/mili giây); số `0` được coi là "không có reset".
//!
//! Endpoint nằm ở **gốc host** (`/alpha/...`, không dưới version prefix của
//! `base_url`) nên URL dựng từ `origin_of(base_url)`.
//!
//! Tên upstream không xuất hiện trong file này: có một guard quét nội dung file
//! dưới `src/` và chỉ cho phép nhắc tên nhà cung cấp ở tầng form quản trị.

use super::{format_amount, number_of, origin_of, QuotaAdapter, QuotaMetric};

pub struct Adapter;

impl QuotaAdapter for Adapter {
    fn id(&self) -> &'static str {
        "alpha-billing"
    }

    fn evidence(&self) -> &'static str {
        "route probe verified; body stub only"
    }

    fn endpoint(&self, base_url: &str) -> Result<String, String> {
        Ok(format!("{}/alpha/whoami?limits=1", origin_of(base_url)?))
    }

    fn extra_headers(&self) -> Vec<(&'static str, String)> {
        // Bộ header của command-code CLI 1.96.1 (tham chiếu 9Router MIT v0.6.3,
        // `open-sse/shared/commandCodeHeaders.js`). Session id UUID dựng một lần
        // cho cả chuỗi nên ba call cùng một phiên.
        vec![
            ("User-Agent", "cli".to_string()),
            ("x-command-code-version", "1.96.1".to_string()),
            ("x-cli-environment", "production".to_string()),
            ("x-cli-surface", "cli".to_string()),
            ("x-taste-learning", "false".to_string()),
            ("x-project-slug", "llm-router".to_string()),
            ("x-session-id", uuid::Uuid::now_v7().to_string()),
        ]
    }

    fn follow_up(
        &self,
        base_url: &str,
        prior: &[serde_json::Value],
    ) -> Result<Option<String>, String> {
        let Some(whoami) = prior.first() else {
            return Ok(None);
        };
        let path = match prior.len() {
            1 => "/alpha/billing/credits",
            2 => "/alpha/billing/subscriptions",
            _ => return Ok(None),
        };
        let org_id = whoami
            .get("org")
            .and_then(|org| org.get("id"))
            .and_then(text_of);
        Ok(Some(with_org(
            &origin_of(base_url)?,
            path,
            org_id.as_deref(),
        )?))
    }

    fn parse(&self, _body: &serde_json::Value) -> Result<Vec<QuotaMetric>, String> {
        // Adapter nhiều call: metric đọc từ cả chuỗi ở `parse_all`.
        Err("Adapter này đọc cả chuỗi body qua parse_all.".to_string())
    }

    fn parse_all(&self, bodies: &[serde_json::Value]) -> Result<Vec<QuotaMetric>, String> {
        let credits_body = bodies
            .get(1)
            .ok_or_else(|| "Upstream không trả body billing/credits.".to_string())?;
        let credits = credits_body
            .get("credits")
            .ok_or_else(|| "Upstream không trả trường `credits`.".to_string())?;

        let mut metrics = Vec::new();
        for (label, key) in [
            ("Credit tháng", "monthlyCredits"),
            ("Credit đã mua", "purchasedCredits"),
            ("Credit miễn phí", "freeCredits"),
        ] {
            if let Some(value) = number_of(credits.get(key)) {
                metrics.push(QuotaMetric::new(label, format_amount(value)));
            }
        }

        for (label, key) in [("Window 5 giờ", "fiveHour"), ("Window tuần", "weekly")] {
            let Some(window) = credits_body
                .get("windowLimits")
                .and_then(|limits| limits.get(key))
            else {
                continue;
            };
            // Cả `used` lẫn `cap` vắng ⇒ window không có số liệu, không bịa 0/0.
            let (Some(used), Some(cap)) =
                (number_of(window.get("used")), number_of(window.get("cap")))
            else {
                continue;
            };
            let mut metric = QuotaMetric::new(
                label,
                format!("{}/{}", format_amount(used), format_amount(cap)),
            )
            // `used/cap` is a real ratio, so this window gets a bar. A window
            // without `cap` never reaches here (no denominator ⇒ no metric).
            .with_ratio(used, cap);
            if let Some(reset) = window.get("resetAt").and_then(reset_of) {
                metric = metric.with_reset(reset);
            }
            metrics.push(metric);
        }

        if let Some(subscription) = bodies.get(2).and_then(|body| body.get("data")) {
            if let Some(plan) = subscription.get("planId").and_then(text_of) {
                let mut metric = QuotaMetric::new("Gói", plan);
                if let Some(end) = subscription.get("currentPeriodEnd").and_then(reset_of) {
                    metric = metric.with_reset(end);
                }
                metrics.push(metric);
            }
        }

        Ok(metrics)
    }
}

/// `{origin}{path}` kèm `?orgId=...` **chỉ khi** tài khoản có org; org id được
/// percent-encode (`space` → `%20`, không phải `+`). Tài khoản cá nhân
/// (`org: null`) gọi thẳng path không query (HYP-477).
fn with_org(origin: &str, path: &str, org_id: Option<&str>) -> Result<String, String> {
    let plain = format!("{origin}{path}");
    reqwest::Url::parse(&plain)
        .map_err(|_| "base_url của provider không phải URL hợp lệ".to_string())?;
    match org_id {
        Some(org_id) => {
            let encoded =
                percent_encoding::utf8_percent_encode(org_id, percent_encoding::NON_ALPHANUMERIC);
            Ok(format!("{plain}?orgId={encoded}"))
        }
        None => Ok(plain),
    }
}

fn text_of(value: &serde_json::Value) -> Option<String> {
    value
        .as_str()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

/// `resetAt` của upstream: chuỗi ISO giữ nguyên văn; số Unix (giây hoặc mili
/// giây) hoặc chuỗi toàn chữ số đổi sang UTC ISO-8601. `0` / rỗng = không có
/// reset (không hiển thị mốc 1970).
fn reset_of(value: &serde_json::Value) -> Option<String> {
    let raw = match value {
        serde_json::Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().filter(|n| n.is_finite()).map(|n| n as i64))?,
        serde_json::Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return None;
            }
            if trimmed.chars().all(|ch| ch.is_ascii_digit()) {
                trimmed.parse::<i64>().ok()?
            } else {
                return Some(trimmed.to_string());
            }
        }
        _ => return None,
    };
    if raw <= 0 {
        return None;
    }
    let millis = if raw < 1_000_000_000_000 {
        raw.checked_mul(1000)?
    } else {
        raw
    };
    let at = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(millis)?;
    Some(at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credits_fixture() -> serde_json::Value {
        serde_json::json!({
            "credits": {"monthlyCredits": 12.5, "purchasedCredits": 5, "freeCredits": 2},
            "windowLimits": {
                "fiveHour": {"used": 3, "cap": 10, "resetAt": "2026-12-10T20:00:00Z"},
                "weekly": {"used": "8.5", "cap": 70}
            }
        })
    }

    #[test]
    fn whoami_lives_at_the_host_root() {
        assert_eq!(
            Adapter
                .endpoint("https://api.example.test/provider/v1")
                .unwrap(),
            "https://api.example.test/alpha/whoami?limits=1"
        );
    }

    #[test]
    fn the_second_call_carries_the_org_id_from_the_first_body() {
        let whoami = serde_json::json!({"org": {"id": "org 42/1"}});
        let url = Adapter
            .follow_up("https://api.example.test/v1", &[whoami])
            .unwrap()
            .expect("a second call");
        assert_eq!(
            url,
            "https://api.example.test/alpha/billing/credits?orgId=org%2042%2F1"
        );
        let whoami = serde_json::json!({"org": {"id": "o"}});
        let third = Adapter
            .follow_up(
                "https://api.example.test/v1",
                &[whoami.clone(), credits_fixture()],
            )
            .unwrap()
            .expect("a third call");
        assert_eq!(
            third,
            "https://api.example.test/alpha/billing/subscriptions?orgId=o"
        );
        // After three bodies the chain ends — no fourth call is invented.
        assert_eq!(
            Adapter
                .follow_up(
                    "https://api.example.test/v1",
                    &[whoami, credits_fixture(), serde_json::json!({})]
                )
                .unwrap(),
            None
        );
    }

    #[test]
    fn a_personal_body_without_org_id_keeps_the_billing_calls_unscoped() {
        for whoami in [
            serde_json::json!({"org": {}}),
            serde_json::json!({"org": null}),
            serde_json::json!({"user": {"id": "u"}}),
        ] {
            assert_eq!(
                Adapter
                    .follow_up("https://api.example.test/v1", std::slice::from_ref(&whoami))
                    .unwrap(),
                Some("https://api.example.test/alpha/billing/credits".to_string())
            );
            let subs = Adapter
                .follow_up(
                    "https://api.example.test/v1",
                    &[whoami, serde_json::json!({})],
                )
                .unwrap();
            assert_eq!(
                subs,
                Some("https://api.example.test/alpha/billing/subscriptions".to_string())
            );
        }
        // A malformed base URL is still an error, never a guess.
        assert!(Adapter
            .follow_up("not a url", &[serde_json::json!({"org": null})])
            .is_err());
    }

    #[test]
    fn reset_at_accepts_iso_strings_and_unix_numbers_but_not_zero() {
        assert_eq!(
            reset_of(&serde_json::json!("2026-12-10T20:00:00Z")).as_deref(),
            Some("2026-12-10T20:00:00Z")
        );
        assert_eq!(
            reset_of(&serde_json::json!(1792683377745i64)).as_deref(),
            Some("2026-10-22T15:36:17.745Z")
        );
        assert_eq!(
            reset_of(&serde_json::json!(1792683377i64)).as_deref(),
            Some("2026-10-22T15:36:17.000Z")
        );
        assert_eq!(
            reset_of(&serde_json::json!("1792683377745")).as_deref(),
            Some("2026-10-22T15:36:17.745Z")
        );
        assert_eq!(reset_of(&serde_json::json!(0)), None);
        assert_eq!(reset_of(&serde_json::json!("")), None);
    }

    #[test]
    fn metrics_are_read_from_the_credits_and_subscription_bodies() {
        let metrics = Adapter
            .parse_all(&[
                serde_json::json!({"org": {"id": "o"}}),
                credits_fixture(),
                serde_json::json!({"data": {"planId": "individual-pro", "currentPeriodEnd": "2027-01-01T00:00:00Z"}}),
            ])
            .unwrap();
        let pairs: Vec<(&str, &str)> = metrics
            .iter()
            .map(|metric| (metric.label.as_str(), metric.value.as_str()))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("Credit tháng", "12.50"),
                ("Credit đã mua", "5"),
                ("Credit miễn phí", "2"),
                ("Window 5 giờ", "3/10"),
                ("Window tuần", "8.50/70"),
                ("Gói", "individual-pro"),
            ]
        );
        assert_eq!(metrics[3].reset_at, "2026-12-10T20:00:00Z");
        assert_eq!(metrics[5].reset_at, "2027-01-01T00:00:00Z");
    }

    #[test]
    fn a_window_without_numbers_is_skipped_not_rendered_as_zero() {
        let metrics = Adapter
            .parse_all(&[
                serde_json::json!({}),
                serde_json::json!({"credits": {}, "windowLimits": {"fiveHour": {"used": 4}}}),
                serde_json::json!({}),
            ])
            .unwrap();
        assert!(metrics.is_empty(), "{metrics:?}");
    }

    #[test]
    fn a_body_without_credits_is_an_error_not_a_fake_zero() {
        assert!(Adapter
            .parse_all(&[
                serde_json::json!({}),
                serde_json::json!({"unexpected": true})
            ])
            .is_err());
        assert!(Adapter.parse_all(&[]).is_err());
    }
}
