//! Tầng adapter đọc **quota của upstream** (HYP-434, `docs/providers.md §6`).
//!
//! Một adapter trả lời đúng ba câu hỏi cho một upstream:
//!
//! 1. endpoint quota nằm ở đâu so với `provider.base_url` (và các call nối tiếp
//!    nếu upstream cần nhiều bước);
//! 2. body JSON 2xx của endpoint đó chứa những "metric" nào (nhãn / giá trị /
//!    thời điểm reset);
//! 3. upstream đó có đọc được quota bằng **API key** hay không.
//!
//! Mọi thứ còn lại — timeout, cache ngắn hạn, map lỗi 401/403/404/5xx/timeout sang
//! một trạng thái hiển thị được — là chung và nằm ở [`fetch`]. Nhờ vậy thêm một
//! upstream mới chỉ cần thêm **một** adapter (một file trong thư mục này) cộng một
//! dòng chọn adapter ở `src/admin/providers.rs`; UI không biết tên upstream nào.
//!
//! Bất biến an toàn:
//!
//! * plaintext key upstream chỉ sống trong biến cục bộ của đúng một request và chỉ
//!   được dùng làm `Authorization: Bearer` — không log, không cache, không đưa vào
//!   view model hay fragment;
//! * không có lỗi nào đưa body upstream vào thông báo: thông báo chỉ gồm mã trạng
//!   thái hoặc câu chữ cố định của ta;
//! * adapter nào không dùng được bằng API key thì **không gọi upstream** và trả
//!   [`QuotaOutcome::Unsupported`] — tuyệt đối không bịa số liệu.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub mod alpha_billing;
pub mod balance;
pub mod go_usage;
pub mod key_usage;

/// Trần thời gian cho **một** call đọc quota. Ngắn hơn hẳn budget upstream của
/// proxy: bấm dialog quota không được treo dashboard.
pub const QUOTA_TIMEOUT: Duration = Duration::from_secs(8);

/// Tuổi thọ của một kết quả đã đọc. Bấm dialog nhiều lần liên tiếp không gọi
/// upstream liên tục; số liệu quota cũng không cần tươi từng giây.
pub const CACHE_TTL: Duration = Duration::from_secs(30);

/// Ngưỡng "gần hạn mức" của thanh tiến trình: từ **80 %** trở lên đổi màu cảnh
/// báo, từ **100 %** trở lên là vượt hạn mức. Một hằng chung cho mọi adapter:
/// upstream công bố hạn mức nhưng không công bố ngưỡng, và provider không có
/// trường cấu hình ngưỡng (khác `warn_ratio_pct` của client key — bên đó admin tự
/// đặt cho từng key).
pub const NEAR_LIMIT_PERCENT: u32 = 80;

/// Một dòng số liệu hiển thị được: nhãn, giá trị đã format sẵn, thời điểm reset
/// (rỗng = upstream không công bố), và — khi metric có **mẫu số thật** — phần
/// trăm đã dùng để vẽ thanh tiến trình (HYP-468).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaMetric {
    pub label: String,
    pub value: String,
    pub reset_at: String,
    /// Phần trăm đã dùng theo đơn vị **1/100 %** (basis point), hoặc `None` khi
    /// metric không có mẫu số (số dư tiền, "không giới hạn", nhãn gói…). Số
    /// nguyên thay vì `f64` để `QuotaMetric` vẫn so sánh được (`Eq`) và ngưỡng
    /// màu là so sánh số nguyên, không phải so dấu phẩy động.
    percent_bp: Option<u32>,
}

impl QuotaMetric {
    pub fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            reset_at: String::new(),
            percent_bp: None,
        }
    }

    pub fn with_reset(mut self, reset_at: impl Into<String>) -> Self {
        self.reset_at = reset_at.into();
        self
    }

    /// Gắn phần trăm đã dùng do **upstream công bố** (vd meter `percent` của gói
    /// thuê bao). `NaN`/vô cực/âm là body hỏng ⇒ không có thanh, không bịa 0 %.
    /// Giá trị > 100 được giữ nguyên ở đây: nó là chuyện thật (đã vượt hạn mức),
    /// chỉ riêng độ rộng thanh là bị kẹp ở [`QuotaMetric::bar_percent`].
    pub fn with_percent(mut self, percent: f64) -> Self {
        self.percent_bp = basis_points(percent);
        self
    }

    /// Gắn phần trăm đã dùng tính từ `used / limit` (vd `used/cap` của một
    /// window, `usage/limit` của một key). `limit` 0/âm/không hữu hạn ⇒ metric
    /// **không** có thanh: không có mẫu số thì không có tỉ lệ.
    pub fn with_ratio(mut self, used: f64, limit: f64) -> Self {
        if limit.is_finite() && limit > 0.0 && used.is_finite() && used >= 0.0 {
            self.percent_bp = basis_points(used / limit * 100.0);
        }
        self
    }

    /// `false` ⇒ template không vẽ thanh, chỉ hiện chữ như trước HYP-468.
    pub fn has_percent(&self) -> bool {
        self.percent_bp.is_some()
    }

    /// Số nguyên % cho `aria-valuenow` và độ rộng thanh: luôn trong `0..=100`.
    /// Con số **thật** (kể cả 137 %) vẫn nằm trong [`QuotaMetric::value`] — kẹp
    /// độ rộng không được phép giấu việc đã vượt hạn mức.
    pub fn bar_percent(&self) -> u32 {
        match self.percent_bp {
            Some(bp) => (bp / 100).min(100),
            None => 0,
        }
    }

    pub fn is_over_limit(&self) -> bool {
        self.percent_bp.is_some_and(|bp| bp >= 100 * 100)
    }

    pub fn is_near_limit(&self) -> bool {
        self.percent_bp
            .is_some_and(|bp| bp >= NEAR_LIMIT_PERCENT * 100)
    }

    /// Phần class thêm vào `.progress-bar` (rỗng = bình thường). Chỉ dùng token
    /// Bootstrap có sẵn như `keys/table.html`, không thêm CSS mới.
    pub fn bar_tone(&self) -> &'static str {
        if self.is_over_limit() {
            " bg-danger"
        } else if self.is_near_limit() {
            " bg-warning"
        } else {
            ""
        }
    }
}

/// `f64` % → basis point, từ chối mọi giá trị không phải số thực hữu hạn ≥ 0.
fn basis_points(percent: f64) -> Option<u32> {
    if !percent.is_finite() || percent < 0.0 {
        return None;
    }
    let bp = (percent * 100.0).round();
    // Trần hợp lý: 42 949 672 % — cao hơn thế là body rác, không phải số liệu.
    if bp >= f64::from(u32::MAX) {
        return None;
    }
    Some(bp as u32)
}

/// Kết quả đọc quota của **một** đối tượng (provider hoặc một key trong pool).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuotaOutcome {
    /// Đọc được: danh sách metric (không rỗng).
    Available(Vec<QuotaMetric>),
    /// Upstream không công bố quota qua API key (hoặc chưa có adapter).
    Unsupported(String),
    /// Có gọi upstream nhưng không đọc được: 401/403/404/5xx/timeout/body hỏng.
    Failed(String),
}

impl QuotaOutcome {
    /// `available` / `unsupported` / `error` — giá trị của `data-quota-status`.
    pub fn status(&self) -> &'static str {
        match self {
            QuotaOutcome::Available(_) => "available",
            QuotaOutcome::Unsupported(_) => "unsupported",
            QuotaOutcome::Failed(_) => "error",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            QuotaOutcome::Available(_) => "",
            QuotaOutcome::Unsupported(message) | QuotaOutcome::Failed(message) => message,
        }
    }

    pub fn metrics(&self) -> &[QuotaMetric] {
        match self {
            QuotaOutcome::Available(metrics) => metrics,
            _ => &[],
        }
    }
}

/// Adapter cho một upstream. Chỉ là **shape** (endpoint + cách đọc body), không
/// phải logic gọi mạng — phần đó dùng chung ở [`fetch`].
pub trait QuotaAdapter: Send + Sync {
    /// Định danh máy đọc được, đưa vào `data-quota-adapter`.
    fn id(&self) -> &'static str;

    /// Mức bằng chứng của contract (`docs/providers.md §6`): "verified against
    /// docs" / "verified against real service" / "stub only".
    fn evidence(&self) -> &'static str;

    /// URL quota tuyệt đối, dựng từ `provider.base_url`.
    fn endpoint(&self, base_url: &str) -> Result<String, String>;

    /// Đọc body JSON 2xx thành metric. Trả `Err` khi body không đúng contract.
    fn parse(&self, body: &serde_json::Value) -> Result<Vec<QuotaMetric>, String>;

    /// URL của call kế tiếp trong chuỗi, dựng từ body các call trước. `Ok(None)` =
    /// adapter chỉ cần một call (mặc định). Adapter nhiều call chỉ cần khai báo
    /// thêm hàm này cộng [`QuotaAdapter::parse_all`].
    fn follow_up(
        &self,
        _base_url: &str,
        _prior: &[serde_json::Value],
    ) -> Result<Option<String>, String> {
        Ok(None)
    }

    /// Headers nhận diện bổ sung (không chứa secret) gửi kèm **mọi** call của
    /// chuỗi. Mặc định rỗng; adapter nào cần đúng bộ header của client chính
    /// thức (vd upstream phân biệt CLI theo header) thì khai báo ở đây. Giá trị
    /// được dựng một lần cho cả chuỗi để các bước chia sẻ cùng một session id.
    fn extra_headers(&self) -> Vec<(&'static str, String)> {
        Vec::new()
    }

    /// Metric đọc từ **toàn bộ** body theo thứ tự call. Mặc định: adapter một call.
    fn parse_all(&self, bodies: &[serde_json::Value]) -> Result<Vec<QuotaMetric>, String> {
        match bodies.first() {
            Some(body) => self.parse(body),
            None => Err("Upstream không trả body nào.".to_string()),
        }
    }

    /// Map một mã **từ chối** của upstream sang trạng thái hiển thị riêng của
    /// adapter. `None` = dùng map chung [`describe_status`].
    ///
    /// Cần hook này khi một mã có nghĩa riêng với upstream đó (vd `403` = key
    /// không thuộc gói ⇒ `unsupported`, không phải lỗi đọc số). Upstream không có
    /// quy ước riêng thì không khai báo gì — map chung vẫn đúng.
    fn refusal_outcome(&self, _status: u16) -> Option<QuotaOutcome> {
        None
    }

    /// `false` khi upstream chỉ cho đọc quota bằng phiên đăng nhập tương tác —
    /// khi đó adapter **không** gọi upstream.
    fn usable_with_api_key(&self) -> bool {
        true
    }

    /// Lý do hiển thị khi [`QuotaAdapter::usable_with_api_key`] là `false`.
    fn unsupported_reason(&self) -> String {
        "Upstream không công bố quota qua API key.".to_string()
    }
}

/// `scheme://host[:port]` của `base_url` — cho endpoint nằm ngoài version prefix
/// (vd balance của tài khoản nằm ở gốc host chứ không phải dưới `/v1`).
pub fn origin_of(base_url: &str) -> Result<String, String> {
    let url = reqwest::Url::parse(base_url.trim())
        .map_err(|_| "base_url của provider không phải URL hợp lệ".to_string())?;
    let host = url
        .host_str()
        .ok_or_else(|| "base_url của provider không có host".to_string())?;
    match url.port() {
        Some(port) => Ok(format!("{}://{host}:{port}", url.scheme())),
        None => Ok(format!("{}://{host}", url.scheme())),
    }
}

/// Nối một path vào `base_url` (bỏ dấu `/` thừa ở cả hai đầu).
pub fn join_base(base_url: &str, path: &str) -> Result<String, String> {
    // Chỉ để chắc base_url parse được; đường dẫn của provider được giữ nguyên.
    reqwest::Url::parse(base_url.trim())
        .map_err(|_| "base_url của provider không phải URL hợp lệ".to_string())?;
    Ok(format!(
        "{}/{}",
        base_url.trim().trim_end_matches('/'),
        path.trim_start_matches('/')
    ))
}

/// Đọc một số từ JSON: chấp nhận cả `12.5` lẫn `"12.5"` (nhiều upstream trả số
/// dưới dạng chuỗi để giữ độ chính xác thập phân).
pub fn number_of(value: Option<&serde_json::Value>) -> Option<f64> {
    match value? {
        serde_json::Value::Number(number) => number.as_f64(),
        serde_json::Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// Format một số tiền/quota về dạng đọc được, không làm tròn mất phần lẻ có nghĩa.
pub fn format_amount(value: f64) -> String {
    let rounded = (value * 100.0).round() / 100.0;
    if rounded.fract() == 0.0 {
        format!("{rounded:.0}")
    } else {
        format!("{rounded:.2}")
    }
}

/// Cache trong bộ nhớ (theo tiến trình): `cache_key` → (thời điểm đọc, kết quả).
///
/// Giá trị cache **không chứa secret** — chỉ có metric hoặc câu thông báo.
fn cache() -> &'static Mutex<HashMap<String, (Instant, QuotaOutcome)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, QuotaOutcome)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Kết quả còn hạn cho `cache_key`, nếu có.
pub fn cached_outcome(cache_key: &str) -> Option<QuotaOutcome> {
    let guard = cache().lock().ok()?;
    let (stored_at, outcome) = guard.get(cache_key)?;
    if stored_at.elapsed() < CACHE_TTL {
        Some(outcome.clone())
    } else {
        None
    }
}

fn store_outcome(cache_key: &str, outcome: &QuotaOutcome) {
    if let Ok(mut guard) = cache().lock() {
        guard.insert(cache_key.to_string(), (Instant::now(), outcome.clone()));
    }
}

/// Xoá cache — chỉ để test kiểm chứng nhánh "gọi upstream thật".
pub fn clear_cache() {
    if let Ok(mut guard) = cache().lock() {
        guard.clear();
    }
}

/// Một thông báo cho từng nhóm mã trạng thái. Không bao giờ ghép body upstream.
pub fn describe_status(status: u16) -> String {
    match status {
        401 | 403 => format!("Upstream từ chối key (HTTP {status})."),
        404 => format!("Endpoint quota không tồn tại (HTTP {status})."),
        500..=599 => format!("Upstream đang lỗi (HTTP {status})."),
        other => format!("Upstream trả HTTP {other}."),
    }
}

fn describe_transport(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        format!(
            "Upstream không phản hồi trong {} s.",
            QUOTA_TIMEOUT.as_secs()
        )
    } else if err.is_connect() {
        "Không kết nối được tới upstream.".to_string()
    } else {
        "Lỗi khi gọi upstream.".to_string()
    }
}

/// Trần số call của một chuỗi adapter — chặn một `follow_up` viết sai gây vòng lặp.
const MAX_CALLS: usize = 8;

/// Đọc quota của một credential.
///
/// `api_key` là plaintext chỉ tồn tại trong biến cục bộ của request gọi hàm này;
/// nó chỉ được dùng làm `Authorization: Bearer` và không đi vào log hay cache.
/// `cache_key` phải là định danh ổn định của credential (vd `provider_uid|key_uid`).
pub async fn fetch(
    adapter: &dyn QuotaAdapter,
    http: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    cache_key: &str,
) -> QuotaOutcome {
    if !adapter.usable_with_api_key() {
        // Không gọi upstream: biết trước là không đọc được bằng API key.
        return QuotaOutcome::Unsupported(adapter.unsupported_reason());
    }

    if let Some(hit) = cached_outcome(cache_key) {
        return hit;
    }

    let outcome = read_chain(adapter, http, base_url, api_key).await;
    store_outcome(cache_key, &outcome);
    outcome
}

/// Chạy chuỗi call của adapter trong **một** budget [`QUOTA_TIMEOUT`] chung:
/// ba call không được phép thành 3 × 8 s.
async fn read_chain(
    adapter: &dyn QuotaAdapter,
    http: &reqwest::Client,
    base_url: &str,
    api_key: &str,
) -> QuotaOutcome {
    let deadline = Instant::now() + QUOTA_TIMEOUT;
    let extra_headers = adapter.extra_headers();
    let mut bodies: Vec<serde_json::Value> = Vec::new();
    let mut next = adapter.endpoint(base_url);

    loop {
        let url = match next {
            Ok(url) => url,
            Err(message) => return QuotaOutcome::Failed(message),
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return QuotaOutcome::Failed(format!(
                "Upstream không phản hồi trong {} s.",
                QUOTA_TIMEOUT.as_secs()
            ));
        }

        let mut request = http
            .get(&url)
            .timeout(remaining)
            .header(reqwest::header::ACCEPT, "application/json")
            .bearer_auth(api_key);
        for (name, value) in &extra_headers {
            request = request.header(*name, value.as_str());
        }
        let response = request.send().await;

        let body = match response {
            Ok(response) => {
                let status = response.status();
                if !status.is_success() {
                    tracing::warn!(
                        adapter = adapter.id(),
                        status = status.as_u16(),
                        "quota read refused by upstream"
                    );
                    // A status the adapter gives its own meaning (vd "key không
                    // thuộc gói") wins over the generic mapping.
                    return match adapter.refusal_outcome(status.as_u16()) {
                        Some(outcome) => outcome,
                        None => QuotaOutcome::Failed(describe_status(status.as_u16())),
                    };
                }
                match response.json::<serde_json::Value>().await {
                    Ok(body) => body,
                    Err(_) => {
                        return QuotaOutcome::Failed(
                            "Upstream trả body không phải JSON hợp lệ.".to_string(),
                        )
                    }
                }
            }
            Err(err) => {
                tracing::warn!(
                    adapter = adapter.id(),
                    "quota read failed at transport level"
                );
                return QuotaOutcome::Failed(describe_transport(&err));
            }
        };
        bodies.push(body);

        if bodies.len() >= MAX_CALLS {
            break;
        }
        next = match adapter.follow_up(base_url, &bodies) {
            Ok(Some(url)) => Ok(url),
            Ok(None) => break,
            Err(message) => return QuotaOutcome::Failed(message),
        };
    }

    match adapter.parse_all(&bodies) {
        Ok(metrics) if !metrics.is_empty() => QuotaOutcome::Available(metrics),
        Ok(_) => QuotaOutcome::Failed("Upstream trả 200 nhưng không có số liệu quota.".to_string()),
        Err(message) => QuotaOutcome::Failed(message),
    }
}

/// Một khối hiển thị trong fragment: provider hoặc một key trong pool.
#[derive(Debug, Clone)]
pub struct QuotaBlock {
    /// `provider` hoặc `key`.
    pub scope: &'static str,
    pub title: String,
    pub status: &'static str,
    pub message: String,
    pub metrics: Vec<QuotaMetric>,
}

impl QuotaBlock {
    pub fn new(scope: &'static str, title: impl Into<String>, outcome: &QuotaOutcome) -> Self {
        Self {
            scope,
            title: title.into(),
            status: outcome.status(),
            message: outcome.message().to_string(),
            metrics: outcome.metrics().to_vec(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_keeps_the_port_and_drops_the_path() {
        assert_eq!(
            origin_of("https://api.example.test/v1").unwrap(),
            "https://api.example.test"
        );
        assert_eq!(
            origin_of("http://127.0.0.1:8080/v1/").unwrap(),
            "http://127.0.0.1:8080"
        );
        assert!(origin_of("not a url").is_err());
    }

    #[test]
    fn join_base_normalises_slashes() {
        assert_eq!(
            join_base("https://api.example.test/api/v1/", "/key").unwrap(),
            "https://api.example.test/api/v1/key"
        );
    }

    #[test]
    fn numbers_accept_strings_and_numbers() {
        let body = serde_json::json!({"a": 12.5, "b": "110.00", "c": null});
        assert_eq!(number_of(body.get("a")), Some(12.5));
        assert_eq!(number_of(body.get("b")), Some(110.0));
        assert_eq!(number_of(body.get("c")), None);
        assert_eq!(number_of(body.get("missing")), None);
    }

    #[test]
    fn amounts_keep_two_decimals_only_when_needed() {
        assert_eq!(format_amount(110.0), "110");
        assert_eq!(format_amount(74.5), "74.50");
        assert_eq!(format_amount(0.125), "0.13");
    }

    #[test]
    fn statuses_map_to_three_displayable_states() {
        assert_eq!(QuotaOutcome::Available(vec![]).status(), "available");
        assert_eq!(
            QuotaOutcome::Unsupported("x".into()).status(),
            "unsupported"
        );
        assert_eq!(QuotaOutcome::Failed("x".into()).status(), "error");
    }

    fn metric_with(value: &str) -> QuotaMetric {
        QuotaMetric::new("Hạn mức", value)
    }

    #[test]
    fn a_metric_without_a_denominator_never_draws_a_bar() {
        assert!(!metric_with("không giới hạn").has_percent());
        assert!(!metric_with("110").has_percent());
        assert_eq!(metric_with("110").bar_percent(), 0);
        // No denominator on purpose: a bar would invent a proportion.
        assert_eq!(metric_with("110").bar_tone(), "");
    }

    #[test]
    fn percent_is_kept_as_integer_basis_points() {
        assert_eq!(metric_with("30%").with_percent(30.0).bar_percent(), 30);
        assert_eq!(
            metric_with("12.50%").with_percent(12.5).bar_percent(),
            12,
            "thanh tiến trình làm tròn xuống, không phóng đại mức đã dùng"
        );
        assert_eq!(metric_with("0%").with_percent(0.0).bar_percent(), 0);
        assert!(metric_with("0%").with_percent(0.0).has_percent());
    }

    #[test]
    fn a_percent_above_one_hundred_keeps_the_number_and_clamps_the_bar() {
        let metric = metric_with("137%").with_percent(137.0);
        assert_eq!(metric.bar_percent(), 100, "độ rộng bị kẹp");
        assert_eq!(metric.value, "137%", "số thật vẫn hiện");
        assert_eq!(metric.bar_tone(), " bg-danger");
    }

    #[test]
    fn tone_thresholds_are_normal_near_and_over() {
        assert_eq!(metric_with("79%").with_percent(79.0).bar_tone(), "");
        assert_eq!(
            metric_with("80%").with_percent(80.0).bar_tone(),
            " bg-warning"
        );
        assert_eq!(
            metric_with("99.99%").with_percent(99.99).bar_tone(),
            " bg-warning"
        );
        assert_eq!(
            metric_with("100%").with_percent(100.0).bar_tone(),
            " bg-danger"
        );
    }

    #[test]
    fn a_ratio_needs_a_usable_denominator() {
        assert_eq!(metric_with("3/10").with_ratio(3.0, 10.0).bar_percent(), 30);
        for (used, limit) in [(3.0, 0.0), (3.0, -1.0), (f64::NAN, 10.0), (-1.0, 10.0)] {
            let metric = metric_with("x").with_ratio(used, limit);
            assert!(!metric.has_percent(), "{used}/{limit} không có tỉ lệ");
        }
    }

    #[test]
    fn a_broken_percent_is_no_percent_not_zero() {
        for percent in [f64::NAN, f64::INFINITY, -1.0] {
            let metric = metric_with("x").with_percent(percent);
            assert!(!metric.has_percent(), "{percent}");
        }
    }

    #[test]
    fn error_text_never_needs_the_upstream_body() {
        assert!(describe_status(401).contains("401"));
        assert!(describe_status(404).contains("404"));
        assert!(describe_status(503).contains("503"));
        assert!(describe_status(418).contains("418"));
    }
}
