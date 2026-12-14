//! Adapter dạng **usage/limit của chính credential**: endpoint nằm dưới
//! `base_url` và mô tả key đang dùng (đã dùng / hạn mức / còn lại / kỳ reset).
//!
//! Contract (mức bằng chứng: **verified against docs**, đối chiếu OpenAPI của
//! upstream ngày 10/12/2026 — xem `docs/providers.md §6`). Tên upstream không
//! xuất hiện trong file này: có một guard quét nội dung file dưới `src/` và chỉ
//! cho phép nhắc tên nhà cung cấp ở tầng form quản trị.
//!
//! ```text
//! GET {base_url}/key
//! 200 {"data": {"label": "sk-or-v1-au7...890",
//!               "usage": 25.5,
//!               "limit": 100,
//!               "limit_remaining": 74.5,
//!               "limit_reset": "monthly",
//!               "is_free_tier": false,
//!               "effective_budget": {"limit_usd": 50, "remaining_usd": 17.5,
//!                                     "spend_usd": 32.5,
//!                                     "reset_interval": "weekly",
//!                                     "resets_at": "2026-10-12T00:00:00.000Z"}}}
//! ```
//!
//! Đo trên dịch vụ thật: `GET {base_url}/key` → 401 khi key rác, còn một path lạ
//! → 404, tức route có thật và nằm sau auth gate. `limit`/`limit_remaining` có thể
//! vắng mặt (key không giới hạn) — khi đó adapter nói "không giới hạn" thay vì
//! bịa số 0.

use super::{format_amount, join_base, number_of, QuotaAdapter, QuotaMetric};

pub struct Adapter;

impl QuotaAdapter for Adapter {
    fn id(&self) -> &'static str {
        "key-usage"
    }

    fn evidence(&self) -> &'static str {
        "verified against docs"
    }

    fn endpoint(&self, base_url: &str) -> Result<String, String> {
        join_base(base_url, "/key")
    }

    fn parse(&self, body: &serde_json::Value) -> Result<Vec<QuotaMetric>, String> {
        let data = body
            .get("data")
            .ok_or_else(|| "Upstream không trả trường data.".to_string())?;

        let budget = data.get("effective_budget");
        let usage = number_of(data.get("usage"))
            .or_else(|| number_of(budget.and_then(|b| b.get("spend_usd"))));
        let limit = number_of(data.get("limit"))
            .or_else(|| number_of(budget.and_then(|b| b.get("limit_usd"))));
        let remaining = number_of(data.get("limit_remaining"))
            .or_else(|| number_of(budget.and_then(|b| b.get("remaining_usd"))));

        let reset = data
            .get("limit_reset")
            .and_then(|value| value.as_str())
            .map(str::to_string)
            .or_else(|| {
                budget
                    .and_then(|b| b.get("resets_at"))
                    .and_then(|value| value.as_str())
                    .map(str::to_string)
            })
            .unwrap_or_default();

        let mut metrics = Vec::new();
        // `limit` present but null (or a budget block) means "no ceiling". A data
        // object with none of usage/limit/budget is simply not the contract, so
        // it must not be reported as an unlimited key.
        let has_limit_field = data.get("limit").is_some() || budget.is_some();
        match remaining {
            Some(remaining) => {
                metrics.push(QuotaMetric::new("Credit còn lại", format_amount(remaining)));
            }
            None if limit.is_some() => {
                // The ceiling is published but the remainder is not.
            }
            None if has_limit_field => {
                metrics.push(QuotaMetric::new("Credit còn lại", "không giới hạn"));
            }
            None => {}
        }
        if let Some(limit) = limit {
            metrics.push(QuotaMetric::new("Hạn mức", format_amount(limit)));
        }
        if let Some(usage) = usage {
            // `Đã dùng` is the only metric in this block with both parts of the
            // ratio (usage / limit), so it is the one that carries the bar. A
            // key without `limit` keeps its plain number, no invented 0 %.
            let mut used = QuotaMetric::new("Đã dùng", format_amount(usage));
            if let Some(limit) = limit {
                used = used.with_ratio(usage, limit);
            }
            metrics.push(used);
        }
        if !reset.is_empty() {
            // Kỳ reset là thông tin của cả khối, nên gắn vào metric cuối cùng.
            if let Some(last) = metrics.last_mut() {
                last.reset_at = reset;
            }
        }
        if data.get("is_free_tier").and_then(|value| value.as_bool()) == Some(true) {
            metrics.push(QuotaMetric::new("Bậc", "free tier"));
        }

        if metrics.is_empty() {
            return Err("Upstream không trả số liệu usage/limit.".to_string());
        }
        Ok(metrics)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_hangs_off_the_versioned_base_url() {
        assert_eq!(
            Adapter.endpoint("https://api.example.test/api/v1").unwrap(),
            "https://api.example.test/api/v1/key"
        );
    }

    #[test]
    fn parses_the_documented_example() {
        let body = serde_json::json!({"data": {
            "usage": 25.5,
            "limit": 100,
            "limit_remaining": 74.5,
            "limit_reset": "monthly",
            "is_free_tier": false
        }});
        let metrics = Adapter.parse(&body).unwrap();
        assert_eq!(metrics[0].label, "Credit còn lại");
        assert_eq!(metrics[0].value, "74.50");
        assert_eq!(metrics[1].label, "Hạn mức");
        assert_eq!(metrics[1].value, "100");
        assert_eq!(metrics[2].label, "Đã dùng");
        assert_eq!(metrics[2].value, "25.50");
        assert_eq!(metrics[2].reset_at, "monthly");
    }

    #[test]
    fn an_unlimited_key_says_so_instead_of_showing_zero() {
        let body = serde_json::json!({"data": {"usage": 3.25, "limit": null}});
        let metrics = Adapter.parse(&body).unwrap();
        assert_eq!(metrics[0].label, "Credit còn lại");
        assert_eq!(metrics[0].value, "không giới hạn");
        assert_eq!(metrics[1].label, "Đã dùng");
    }

    #[test]
    fn falls_back_to_the_effective_budget() {
        let body = serde_json::json!({"data": {"effective_budget": {
            "limit_usd": 50, "remaining_usd": 17.5, "spend_usd": 32.5,
            "reset_interval": "weekly", "resets_at": "2026-10-12T00:00:00.000Z"
        }}});
        let metrics = Adapter.parse(&body).unwrap();
        assert_eq!(metrics[0].value, "17.50");
        assert_eq!(metrics[1].value, "50");
        assert_eq!(metrics[2].value, "32.50");
        assert_eq!(metrics[2].reset_at, "2026-10-12T00:00:00.000Z");
    }

    #[test]
    fn a_body_without_data_is_an_error() {
        assert!(Adapter.parse(&serde_json::json!({"error": "x"})).is_err());
        assert!(Adapter.parse(&serde_json::json!({"data": {}})).is_err());
    }
}
