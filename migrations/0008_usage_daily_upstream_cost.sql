-- ---------------------------------------------------------------------------
-- HYP-470 — `v_usage_daily` mang thêm ba số tiền **do upstream báo** và số row
-- theo `upstream_billing_source`, để dashboard không phải cộng tay ở tầng
-- Rust/HTML và không tốn thêm statement (ngân sách truy vấn của `/` là 7).
--
-- Bối cảnh: `0007` đã lưu `upstream_cost_micro_usd` (USD đã trừ balance),
-- `upstream_list_cost_micro_usd` (giá list), `upstream_allowance_micro_usd`
-- (USD ăn vào hạn mức gói) và `upstream_billing_source` vào `usage_log`, và
-- `/usage` đã hiện chúng. Nhưng view rollup của dashboard (`0001`) chỉ có
-- `SUM(cost_micro_usd)` — nên trang `/` **về mặt code** không thể hiện số
-- upstream báo, dù log đã có. Một con số `0` duy nhất trên dashboard bị đọc
-- thành "request này miễn phí" trong khi tiền thật (0, còn trong hạn mức gói)
-- và giá list (khác 0) là hai chuyện khác nhau.
--
-- # Vì sao DROP + CREATE VIEW, không phải ALTER
--
-- SQLite không có `ALTER VIEW`: muốn thêm cột vào view phải tạo lại nó. View
-- không giữ dữ liệu, không index, không FK trỏ tới nó, và `DROP VIEW` +
-- `CREATE VIEW` trong cùng một transaction là atomic — không có khoảng thời
-- gian nào view cũ/mới cùng tồn tại hay view biến mất. Không dòng `usage_log`
-- nào bị đọc-ghi lại, nên **không** cần snapshot trước migration: đường lùi là
-- chạy lại binary cũ (nó không đọc cột mới) hoặc chạy lại định nghĩa `0001`.
-- Vì vậy `0008` **không** nằm trong `SNAPSHOT_MIGRATIONS` (`src/db/mod.rs`).
--
-- # Bất biến sau migration
--
--   V1  Mọi cột cũ của `0001` giữ nguyên tên, thứ tự, kiểu và nghĩa: bốn cột
--       đầu và `cost_micro_usd` vẫn là `SUM(cost_micro_usd)` (giá alias ×
--       token, số quota nội bộ dùng để chặn), rồi `requests_missing_usage`,
--       `requests_failed`, `avg_latency_ms`, `avg_ttft_ms`. Không cột nào bị
--       đổi nghĩa, đổi chỗ hay bị bỏ — cột mới chỉ được **thêm vào cuối**,
--       nên `SELECT *` của code cũ vẫn đọc đúng từng cột như trước.
--   V2  Ba cột tiền upstream là `SUM(...)` **không** bọc `COALESCE`: `SUM` bỏ
--       qua NULL và trả NULL khi *mọi* row của nhóm là NULL. NULL = upstream
--       không báo (nhóm không có row nào báo), khác hẳn `0` = "báo là 0" —
--       đúng ca OpenCode Go còn trong hạn mức. Dashboard in `—` cho NULL.
--   V3  `requests_upstream_reported` đếm số row có **ít nhất một** trong ba số
--       tiền; nó là mẫu số của "upstream báo cho bao nhiêu request".
--   V4  Sáu cột `requests_billing_*` đếm row theo `upstream_billing_source`
--       (`0007` cố ý không `CHECK` danh sách giá trị). Một nguồn mới của
--       upstream rơi vào `requests_billing_other` thay vì biến mất — view chỉ
--       đếm, không lọc, không làm hỏng rollup.
--   V5  View vẫn gom theo `(day, client_key_id, alias)`; dashboard cộng tiếp
--       các nhóm trong một câu `SELECT` duy nhất, nên số statement của `/`
--       không đổi (7, xem `tests/usage_query_budget.rs`).
-- ---------------------------------------------------------------------------

DROP VIEW IF EXISTS v_usage_daily;

CREATE VIEW v_usage_daily AS
SELECT date(ts / 1000, 'unixepoch')       AS day,
       client_key_id,
       alias,
       COUNT(*)                           AS requests,
       COALESCE(SUM(prompt_tokens), 0)    AS prompt_tokens,
       COALESCE(SUM(completion_tokens),0) AS completion_tokens,
       COALESCE(SUM(cached_tokens), 0)    AS cached_tokens,
       SUM(cost_micro_usd)                AS cost_micro_usd,
       SUM(CASE WHEN usage_source = 'missing' THEN 1 ELSE 0 END) AS requests_missing_usage,
       SUM(CASE WHEN outcome <> 'ok' THEN 1 ELSE 0 END)          AS requests_failed,
       CAST(AVG(latency_ms) AS INTEGER)   AS avg_latency_ms,
       CAST(AVG(ttft_ms) AS INTEGER)      AS avg_ttft_ms,
       -- Từ đây là cột mới của `0008`. Ba số tiền upstream để NULL khi nhóm
       -- không có row nào báo (`SUM` bỏ qua NULL, trả NULL khi tất cả NULL).
       SUM(upstream_cost_micro_usd)       AS upstream_cost_micro_usd,
       SUM(upstream_list_cost_micro_usd)  AS upstream_list_cost_micro_usd,
       SUM(upstream_allowance_micro_usd)  AS upstream_allowance_micro_usd,
       SUM(CASE WHEN upstream_cost_micro_usd IS NOT NULL
                  OR upstream_list_cost_micro_usd IS NOT NULL
                  OR upstream_allowance_micro_usd IS NOT NULL
                THEN 1 ELSE 0 END)        AS requests_upstream_reported,
       SUM(CASE WHEN upstream_billing_source = 'free'    THEN 1 ELSE 0 END)
                                          AS requests_billing_free,
       SUM(CASE WHEN upstream_billing_source = 'balance' THEN 1 ELSE 0 END)
                                          AS requests_billing_balance,
       SUM(CASE WHEN upstream_billing_source = 'go'      THEN 1 ELSE 0 END)
                                          AS requests_billing_go,
       SUM(CASE WHEN upstream_billing_source = 'go-plus' THEN 1 ELSE 0 END)
                                          AS requests_billing_go_plus,
       SUM(CASE WHEN upstream_billing_source = 'byok'    THEN 1 ELSE 0 END)
                                          AS requests_billing_byok,
       SUM(CASE WHEN upstream_billing_source IS NOT NULL
                 AND upstream_billing_source NOT IN ('free', 'balance', 'go', 'go-plus', 'byok')
                THEN 1 ELSE 0 END)        AS requests_billing_other
FROM usage_log
GROUP BY day, client_key_id, alias;
