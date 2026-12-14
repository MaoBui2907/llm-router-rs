-- ---------------------------------------------------------------------------
-- HYP-464 (HYP-461B) — cost/allowance/billing_source do **upstream** báo vào
-- `usage_log`, cạnh `cost_micro_usd` (giá alias) đã có.
--
-- Bối cảnh: upstream OpenCode Go trả ngay trong `usage` của response inference
-- những con số mà router đang bỏ đi:
--
--   usage.cost                      USD đã trừ balance (0 khi còn trong hạn mức Go)
--   usage.opencode.list_cost        giá list của request
--   usage.opencode.allowance        USD request này ăn vào hạn mức tháng
--   usage.opencode.billing_source   free | balance | go | go-plus | byok
--
-- `cost_micro_usd` **không** đổi: nó là giá alias × token (`docs/schema.md §7.1`)
-- và quota nội bộ vẫn chạy theo nó. Bốn cột ở đây là *upstream báo gì*, để
-- dashboard đối chiếu được "mình tính" với "họ tính" mà không phải suy đoán.
--
-- # Vì sao chỉ `ALTER TABLE ADD COLUMN` (không rebuild `usage_log`)
--
-- Thêm cột nullable KHÔNG cần dựng lại bảng: đây là thao tác metadata O(1),
-- `sqlx` 0.8 bọc mỗi migration trong **một** transaction (nên `PRAGMA
-- foreign_keys=OFF` là no-op), và rebuild một bảng có 4 index lẫn FK con trỏ
-- tới nó sẽ fail ngay ở COMMIT — cùng lý do `0002`/`0005` chọn `ALTER TABLE`
-- thay vì rebuild (xem đầu `0003`/`0005`). Vì vậy migration này cũng **không**
-- nằm trong `SNAPSHOT_MIGRATIONS` (`src/db/mod.rs`): không dòng nào bị ghi đè,
-- không ràng buộc nào bị nới, đường lùi là "chạy lại binary cũ" — binary cũ
-- đơn giản không đọc bốn cột thừa.
--
-- # Bất biến sau migration
--
--   U1  mọi row có trước migration này nhận NULL ở cả bốn cột: NULL nghĩa là
--       **upstream không báo**, khác hẳn `0` ("báo là 0" — đúng trường hợp
--       request Go còn trong hạn mức). Không backfill, không suy từ giá alias.
--   U2  ba cột tiền là INTEGER micro-USD (1 USD = 1_000_000) và không âm —
--       `CHECK` chặn số âm ở tầng ghi, không chỉ ở tầng Rust.
--   U3  `upstream_billing_source` **không** có `CHECK` danh sách giá trị: một
--       nguồn billing mới của upstream phải được ghi lại như nó tới, không được
--       làm hỏng cả INSERT (một row bị SQLite từ chối là một row usage bị mất).
--       Độ dài được chặn ở tầng Rust (`cost::MAX_BILLING_SOURCE_CHARS`).
--   U4  `cost_micro_usd` vẫn là giá alias × token; bốn cột này không bao giờ
--       được cộng vào nó, không được đọc bởi `quota::settle`.
-- ---------------------------------------------------------------------------

ALTER TABLE usage_log ADD COLUMN upstream_cost_micro_usd INTEGER DEFAULT NULL
    CHECK (upstream_cost_micro_usd IS NULL OR upstream_cost_micro_usd >= 0);

ALTER TABLE usage_log ADD COLUMN upstream_list_cost_micro_usd INTEGER DEFAULT NULL
    CHECK (upstream_list_cost_micro_usd IS NULL OR upstream_list_cost_micro_usd >= 0);

ALTER TABLE usage_log ADD COLUMN upstream_allowance_micro_usd INTEGER DEFAULT NULL
    CHECK (upstream_allowance_micro_usd IS NULL OR upstream_allowance_micro_usd >= 0);

ALTER TABLE usage_log ADD COLUMN upstream_billing_source TEXT DEFAULT NULL;
