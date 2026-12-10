//! Adapter dạng **balance theo tài khoản**: endpoint nằm ở gốc host (không nằm
//! dưới version prefix của `base_url`) và trả về danh sách số dư theo loại tiền.
//!
//! Contract (mức bằng chứng: **verified against docs**, đối chiếu trang API
//! chính thức ngày 10/12/2026 — xem `docs/providers.md §6`):
//!
//! ```text
//! GET {origin}/user/balance
//! 200 {"is_available": true,
//!      "balance_infos": [{"currency": "CNY",
//!                         "total_balance": "110.00",
//!                         "granted_balance": "10.00",
//!                         "topped_up_balance": "100.00"}]}
//! ```
//!
//! Endpoint nằm ở gốc host: với `base_url = https://api.deepseek.com/v1` thì URL
//! quota là `https://api.deepseek.com/user/balance` (đo trên dịch vụ thật: có auth
//! gate, trả 401 khi key sai).

use super::{format_amount, number_of, origin_of, QuotaAdapter, QuotaMetric};

/// Adapter không giữ trạng thái — mọi thứ nó cần đều nằm trong tham số.
pub struct Adapter;

impl QuotaAdapter for Adapter {
    fn id(&self) -> &'static str {
        "balance"
    }

    fn evidence(&self) -> &'static str {
        "verified against docs"
    }

    fn endpoint(&self, base_url: &str) -> Result<String, String> {
        Ok(format!("{}/user/balance", origin_of(base_url)?))
    }

    fn parse(&self, body: &serde_json::Value) -> Result<Vec<QuotaMetric>, String> {
        let infos = body
            .get("balance_infos")
            .and_then(|value| value.as_array())
            .ok_or_else(|| "Upstream không trả balance_infos.".to_string())?;

        let mut metrics = Vec::new();
        if let Some(available) = body.get("is_available").and_then(|value| value.as_bool()) {
            metrics.push(QuotaMetric::new(
                "Khả dụng",
                if available { "có" } else { "không" },
            ));
        }

        for info in infos {
            let currency = info
                .get("currency")
                .and_then(|value| value.as_str())
                .unwrap_or("?");
            let Some(total) = number_of(info.get("total_balance")) else {
                continue;
            };
            metrics.push(QuotaMetric::new(
                format!("Số dư còn lại ({currency})"),
                format_amount(total),
            ));
            if let Some(granted) = number_of(info.get("granted_balance")) {
                metrics.push(QuotaMetric::new(
                    format!("Trong đó được tặng ({currency})"),
                    format_amount(granted),
                ));
            }
            if let Some(topped_up) = number_of(info.get("topped_up_balance")) {
                metrics.push(QuotaMetric::new(
                    format!("Trong đó đã nạp ({currency})"),
                    format_amount(topped_up),
                ));
            }
        }

        if metrics.is_empty() {
            return Err("Upstream trả balance_infos rỗng hoặc sai định dạng.".to_string());
        }
        Ok(metrics)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_is_built_from_the_origin_not_the_version_prefix() {
        assert_eq!(
            Adapter.endpoint("https://api.deepseek.com/v1").unwrap(),
            "https://api.deepseek.com/user/balance"
        );
    }

    #[test]
    fn parses_the_documented_example() {
        let body = serde_json::json!({
            "is_available": true,
            "balance_infos": [{
                "currency": "CNY",
                "total_balance": "110.00",
                "granted_balance": "10.00",
                "topped_up_balance": "100.00"
            }]
        });
        let metrics = Adapter.parse(&body).unwrap();
        assert_eq!(metrics[0].label, "Khả dụng");
        assert_eq!(metrics[0].value, "có");
        assert_eq!(metrics[1].label, "Số dư còn lại (CNY)");
        assert_eq!(metrics[1].value, "110");
        assert_eq!(metrics[2].value, "10");
        assert_eq!(metrics[3].value, "100");
    }

    #[test]
    fn a_body_without_balance_infos_is_an_error_not_a_fake_zero() {
        assert!(Adapter
            .parse(&serde_json::json!({"is_available": true}))
            .is_err());
        assert!(Adapter
            .parse(&serde_json::json!({"balance_infos": []}))
            .is_err());
    }
}
