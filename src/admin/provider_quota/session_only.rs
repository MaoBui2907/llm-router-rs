//! Adapter cho upstream **không công bố quota qua API key**.
//!
//! Upstream này có số liệu quota (các window 5 giờ / tuần / tháng kèm thời điểm
//! reset), nhưng chỉ đọc được bằng **phiên đăng nhập tương tác** (Studio / CLI),
//! không phải bằng API key mà router lưu. Bằng chứng (mức: **verified against real
//! service**, đo ngày 10/12/2026 — xem `docs/providers.md §6`):
//!
//! * trang API chính thức chỉ liệt kê 5 endpoint của provider surface
//!   (`chat/completions`, `responses`, `messages`, `models`, `systemone`) — không
//!   có endpoint usage/quota;
//! * `GET {origin}/internal/usage` **có thật** (một path lạ trả 404 "not a
//!   registered API route", còn path này trả 401) nhưng trả
//!   `401 {"code":"UNAUTHORIZED","message":"You're logged out. Please refresh and
//!   login."}` cho cả request không header lẫn request có `Authorization: Bearer`
//!   hay `x-api-key` — tức nó nằm sau phiên đăng nhập, không phải sau API key;
//! * tài liệu "Usage Limits" nói rõ số liệu các window chỉ xem được qua lệnh
//!   `/usage` của CLI và qua Studio.
//!
//! Vì vậy adapter này **không gọi upstream** và trả
//! [`QuotaOutcome::Unsupported`](super::QuotaOutcome::Unsupported) kèm lý do. Tuyệt
//! đối không dựng số liệu từ bất kỳ nguồn nào khác: một con số bịa ra trong dialog
//! quota còn tệ hơn là nói "chưa hỗ trợ".
//!
//! Tên upstream không xuất hiện trong file này: có một guard quét nội dung file
//! dưới `src/` và chỉ cho phép nhắc tên nhà cung cấp ở tầng form quản trị.

use super::{QuotaAdapter, QuotaMetric};

pub struct Adapter;

impl QuotaAdapter for Adapter {
    fn id(&self) -> &'static str {
        "session-only"
    }

    fn evidence(&self) -> &'static str {
        "verified against real service"
    }

    fn endpoint(&self, _base_url: &str) -> Result<String, String> {
        // Không bao giờ tới đây: `usable_with_api_key()` đã chặn trước.
        Err("Adapter này không gọi upstream.".to_string())
    }

    fn parse(&self, _body: &serde_json::Value) -> Result<Vec<QuotaMetric>, String> {
        Err("Adapter này không đọc body upstream.".to_string())
    }

    fn usable_with_api_key(&self) -> bool {
        false
    }

    fn unsupported_reason(&self) -> String {
        "Upstream chỉ cho xem quota (window 5 giờ / tuần / tháng) qua phiên đăng nhập \
         Studio hoặc lệnh /usage của CLI — không có endpoint quota dùng được bằng API key. \
         Xem docs/providers.md §6."
            .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_calls_upstream_and_says_why() {
        assert!(!Adapter.usable_with_api_key());
        assert!(Adapter
            .endpoint("https://api.example.test/provider/v1")
            .is_err());
        let reason = Adapter.unsupported_reason();
        assert!(reason.contains("API key"), "{reason}");
    }
}
