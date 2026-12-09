-- ---------------------------------------------------------------------------
-- HYP-429/T1 (HYP-430) — "model được active" của một provider.
--
-- Bối cảnh: admin muốn quy định provider nào đang bật những model nào, ngay
-- trong dialog provider, để danh sách model dùng cho cấu hình alias chỉ gồm
-- model đã được active. Trước migration này khái niệm đó **không tồn tại** ở
-- DB: alias trỏ thẳng `(provider, upstream_model)` tự do. Đây là lát cắt nền
-- dữ liệu + API (không UI); hai lát sau (dialog Models, alias form) dùng chung
-- bảng này làm nguồn sự thật duy nhất.
--
-- # Vì sao là bảng mới chứ không phải cột trên `provider`
--
-- Một provider active **N** model, mỗi model có tên hiển thị riêng và trạng
-- thái bật/tắt riêng. Một cột JSON trong `provider` sẽ lặp lại đúng lý do
-- `0005` từ chối `capabilities` dạng JSON: SQLite không có kiểu array, không có
-- `CHECK` nào bảo vệ nội dung, và mọi câu hỏi "provider này đang active model
-- nào" phải `json_each(...)`. Bảng con cho phép unique live theo
-- `(provider_id, upstream_model)` bằng partial index — thứ JSON không làm được.
--
-- # Vì sao chỉ có `CREATE TABLE` / `CREATE INDEX`
--
-- sqlx 0.8 bọc **mỗi** migration trong một transaction, nên `PRAGMA
-- foreign_keys = OFF` là no-op và rebuild bảng cha sẽ fail ở COMMIT vì FK con
-- trỏ tới bảng bị DROP (xem đầu `0003_provider_keys.sql` / `0005`). Migration
-- này **không** đụng bảng nào đang có: chỉ thêm bảng mới và index của nó.
-- Vì vậy nó cũng **không** nằm trong `SNAPSHOT_MIGRATIONS` (`src/db/mod.rs`):
-- không có dữ liệu nào bị ghi đè, không có ràng buộc nào bị nới, và đường lùi
-- là "chạy lại binary cũ" (bảng thừa bị bỏ qua) hoặc `DROP TABLE provider_model`
-- — xem `docs/schema.md §4b`.
--
-- # Bất biến ở tầng DB sau migration
--
--   M1  một provider không có hai hàng **live** cùng `upstream_model`
--       (`ux_provider_model_live`, partial theo `archived_at IS NULL`) — hàng đã
--       archive không tranh chỗ, nên thêm lại model đã gỡ vẫn được.
--   M2  `display_name` và `upstream_model` không rỗng (sau `trim`) và không dài
--       quá 100 / 200 ký tự — `length()` của SQLite đếm **ký tự** với TEXT, nên
--       khớp đúng với `chars().count()` mà tầng HTTP dùng.
--   M3  `enabled` chỉ nhận 0/1; `archived_at` là đường gỡ (không hard delete)
--       để alias/usage đang trỏ tới không mất lịch sử.
-- ---------------------------------------------------------------------------

CREATE TABLE provider_model (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    provider_id    INTEGER NOT NULL REFERENCES provider(id) ON DELETE RESTRICT,
    upstream_model TEXT    NOT NULL
        CHECK (length(trim(upstream_model)) > 0 AND length(upstream_model) <= 200),
    display_name   TEXT    NOT NULL
        CHECK (length(trim(display_name)) > 0 AND length(display_name) <= 100),
    enabled        INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0,1)),
    archived_at    INTEGER,                            -- NULL = live; set thay vì hard delete
    created_at     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL
);

-- M1: unique **trong các hàng live**, cùng khuôn mẫu với `ux_provider_name_live`
-- và `ux_model_alias_live`.
CREATE UNIQUE INDEX ux_provider_model_live
    ON provider_model(provider_id, upstream_model) WHERE archived_at IS NULL;

-- Đọc danh sách model của một provider (dialog Models, alias form).
CREATE INDEX ix_provider_model_provider ON provider_model(provider_id);
