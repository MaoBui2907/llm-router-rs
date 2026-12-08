-- ---------------------------------------------------------------------------
-- HYP-408 stage 1 (HYP-412) — hai mặt phẳng: provider khai báo **capability**,
-- alias biết nó thuộc **plane** nào. Không có proxy ở migration này.
--
-- Bối cảnh: router chỉ có một mặt phẳng LLM (`POST /v1/chat/completions`).
-- System One là mặt phẳng thứ hai (`POST /v1/systemone`, stage 2 = HYP-413) và
-- đi đúng chuỗi client key → alias → target `(provider, upstream_model)` → key
-- pool → quota → `usage_log`. Nền dữ liệu của chuỗi đó là hai cột thêm ở đây.
--
-- # Vì sao capability là **hai cột INTEGER** chứ không phải một cột JSON array
--
-- Đã cân nhắc `capabilities TEXT` chứa JSON array (`["llm","decision"]`) và
-- chọn hai cột `supports_llm` / `supports_decision`:
--   * SQLite không có kiểu array; JSON trong cột TEXT nghĩa là **không** có
--     CHECK nào bảo vệ nội dung ("{}", `["lmm"]` viết sai đều lọt), và mọi
--     truy vấn lọc theo mặt phẳng phải viết `json_each(...)` hoặc
--     `LIKE '%decision%'` — cái sau sai ngay khi có capability tên na ná.
--   * Hai cột cho phép ràng buộc "ít nhất một capability" ngay ở tầng DB
--     (`CHECK (supports_llm = 1 OR supports_decision = 1)`), và câu lọc ở
--     stage 2 là `WHERE supports_decision = 1` — dùng được index thường.
--   * Không có capability thứ ba nào trong phạm vi MVP; nếu sau này có, thêm
--     một cột nữa là `ALTER TABLE ADD COLUMN` O(1) metadata (cùng lý do `0002`
--     chọn discriminator thay vì rebuild bảng).
--
-- # Vì sao forward-only và rollback là snapshot, không phải down-migration
--
-- `ux_model_alias_live` đổi từ `(alias)` sang `(alias, plane)`: đó là **nới**
-- ràng buộc, nên không thể tự rollback bằng cách dựng lại index cũ nếu dữ liệu
-- đã có hai alias cùng tên khác plane (index cũ sẽ từ chối tạo). Vì vậy đường
-- lùi là bản snapshot trước migrate do `migrate_with_snapshot` ghi
-- (`SNAPSHOT_MIGRATIONS` trong `src/db/mod.rs`), không phải migration ngược.
-- Cùng lý do `0002`–`0004` không rebuild bảng: sqlx 0.8 bọc mỗi migration
-- trong **một** transaction nên `PRAGMA foreign_keys=OFF` là no-op, và rebuild
-- bảng cha sẽ fail ở COMMIT vì FK con trỏ tới bảng bị DROP. Ở đây chỉ dùng
-- `ALTER TABLE ADD COLUMN`, `UPDATE`, `DROP INDEX`, `CREATE INDEX`.
--
-- # Bất biến ở tầng DB sau migration
--
--   C1  mọi `provider` có **ít nhất một** capability
--       (`supports_llm = 1 OR supports_decision = 1`), hai cột chỉ nhận 0/1.
--   C2  row cũ (trước migration này) backfill `llm` — router trước đây chỉ phục
--       vụ LLM, nên đó là mô tả đúng của chúng, không phải một lựa chọn tuỳ ý.
--       Row `preset_slug = 'verathos'` (nếu một bản build thử đã tạo) là
--       `decision` — đây là provider chỉ-decision duy nhất đã biết.
--   P1  `model_alias.plane ∈ {'llm','decision'}`, NOT NULL, default `'llm'`:
--       mọi alias đang chạy thuộc mặt phẳng LLM.
--   P2  alias live unique theo `(alias, plane)`: **hai alias cùng tên khác
--       plane là hợp lệ** (HYP-409 cần alias OpenRouter decision bên cạnh alias
--       LLM cùng tên), hai alias cùng tên cùng plane vẫn bị chặn.
-- ---------------------------------------------------------------------------

-- ---------------------------------------------------------------------------
-- 1. provider.capabilities — hai cột 0/1, không bao giờ cả hai bằng 0
--
-- DEFAULT 1/0 chính là backfill cho row cũ: `ADD COLUMN` với DEFAULT hằng là
-- thao tác O(1) metadata, và row hiện có nhận luôn giá trị mặc định đó.
-- ---------------------------------------------------------------------------
ALTER TABLE provider ADD COLUMN supports_llm INTEGER NOT NULL DEFAULT 1
    CHECK (supports_llm IN (0,1));

-- `CHECK` của cột này đọc được cột vừa thêm ở trên (SQLite cho phép), nên
-- "không có capability nào" bị chặn ngay ở tầng ghi, không chỉ ở tầng HTTP.
ALTER TABLE provider ADD COLUMN supports_decision INTEGER NOT NULL DEFAULT 0
    CHECK (supports_decision IN (0,1) AND supports_llm + supports_decision >= 1);

-- Row Verathos (nếu có) là provider **chỉ decision**: nó không nói
-- `/chat/completions`, nên để `supports_llm = 1` sẽ khiến UI mời admin tạo một
-- alias LLM mà upstream chắc chắn trả 404.
UPDATE provider
   SET supports_llm      = 0,
       supports_decision = 1,
       updated_at        = CAST(strftime('%s', 'now') AS INTEGER) * 1000
 WHERE preset_slug = 'verathos';

-- ---------------------------------------------------------------------------
-- 2. model_alias.plane — alias thuộc mặt phẳng nào
--
-- Tên giá trị trùng với capability của provider ('llm' / 'decision') để câu
-- kiểm tra "alias plane X chỉ trỏ provider có capability X" là một phép so
-- chuỗi, không phải một bảng ánh xạ thứ hai có thể lệch.
-- ---------------------------------------------------------------------------
ALTER TABLE model_alias ADD COLUMN plane TEXT NOT NULL DEFAULT 'llm'
    CHECK (plane IN ('llm','decision'));

-- ---------------------------------------------------------------------------
-- 3. Unique của alias: `(alias)` → `(alias, plane)`
--
-- Partial (chỉ hàng live) giữ nguyên như `0001_init.sql:83`: alias đã archive
-- không tranh chỗ, nên tạo lại cùng tên vẫn được.
--
-- Hệ quả ghi ở đầu file: index cũ không dựng lại được nếu đã có hai alias cùng
-- tên khác plane ⇒ rollback = restore snapshot pre-migrate, không phải
-- down-migration.
-- ---------------------------------------------------------------------------
DROP INDEX ux_model_alias_live;
CREATE UNIQUE INDEX ux_model_alias_live
    ON model_alias(alias, plane) WHERE archived_at IS NULL;

-- Index phụ cho stage 2 (`live_targets` lọc theo plane trước khi join target).
CREATE INDEX ix_model_alias_plane ON model_alias(plane) WHERE archived_at IS NULL;
