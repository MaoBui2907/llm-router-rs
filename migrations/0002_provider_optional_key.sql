-- ---------------------------------------------------------------------------
-- HYP-304 / T2: provider không cần auth (Ollama, LM Studio, vLLM local).
--
-- `0001` khai `api_key_cipher/api_key_last4/api_key_fingerprint` là NOT NULL nên
-- không biểu diễn được provider không có upstream key. Dùng NULL chứ không dùng
-- chuỗi rỗng: `seal("")` vẫn là một envelope "có key" hợp lệ, nên `''` sẽ buộc
-- mọi consumer phải nhớ một quy ước ngầm thay vì đọc được từ dữ liệu.
--
-- SQLite không có `ALTER TABLE ... DROP NOT NULL` → phải rebuild bảng theo quy
-- trình của SQLite (tạo bảng mới → copy → drop → rename → tạo lại index).
--
-- Vì sao file này **không** tự khai `PRAGMA foreign_keys=OFF`:
--
-- * `DROP TABLE provider` fail (`FOREIGN KEY constraint failed`) khi FK đang
--   bật, vì `model_alias`/`usage_log` còn trỏ tới nó.
-- * `PRAGMA foreign_keys` là **no-op bên trong transaction**, mà sqlx 0.8 luôn
--   bọc mỗi migration trong một transaction (`sqlx-sqlite`'s `Migrate::apply`
--   gọi `self.begin()`; `-- no-transaction` chỉ được driver Postgres tôn
--   trọng). Khai pragma ở đây vì thế không có tác dụng.
-- * `defer_foreign_keys` cũng không đủ: nó hoãn kiểm tra tới COMMIT, nhưng
--   COMMIT vẫn kiểm và fail.
--
-- Nên việc tắt/bật FK nằm ở runner: `db::migrate` giữ **một** connection, tắt
-- `foreign_keys` ngoài transaction, chạy migrator, rồi bật lại trước khi trả
-- connection về pool (`PRAGMA foreign_keys` = 1 cho mọi request sau đó — test
-- `tests/migrations.rs` kiểm cả 4 connection).
--
-- Rebuild nằm trong transaction do sqlx mở, nên vẫn atomic: lỗi giữa chừng ⇒
-- rollback, không có nửa bảng. Vì vậy file này cũng **không** tự
-- `BEGIN`/`COMMIT` — làm thế sẽ thành transaction lồng nhau và SQLite trả
-- "cannot start a transaction within a transaction".
-- ---------------------------------------------------------------------------

CREATE TABLE provider_new (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    uid                 TEXT    NOT NULL UNIQUE,            -- uuid v7 sinh app-side TRƯỚC insert; dùng làm AAD (id autoincrement chưa biết khi mã hoá)
    name                TEXT    NOT NULL,                  -- slug [a-z0-9_-]{1,40}, reused only after archive
    display_name        TEXT    NOT NULL,
    base_url            TEXT    NOT NULL,                  -- e.g. https://api.deepseek.com/v1 (no trailing slash)
    api_key_cipher      TEXT,                              -- v1:base64(nonce12 || ciphertext || tag16); NULL = provider không cần auth
    api_key_last4       TEXT,                              -- shown in UI instead of plaintext; NULL = không có key
    api_key_fingerprint TEXT,                              -- blake3(plaintext) hex: change detection / audit, not reversible; NULL = không có key
    extra_headers_json  TEXT    NOT NULL DEFAULT '{}',     -- static upstream headers; secret values encrypted with AAD <uid>|header:<name>
    enabled             INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0,1)),
    archived_at         INTEGER,                           -- NULL = live; set instead of hard delete (keeps usage_log FK)
    created_at          INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL,
    -- ba cột key phải cùng NULL hoặc cùng có giá trị: không có trạng thái nửa vời
    CHECK (
        (api_key_cipher IS NULL     AND api_key_last4 IS NULL     AND api_key_fingerprint IS NULL)
     OR (api_key_cipher IS NOT NULL AND api_key_last4 IS NOT NULL AND api_key_fingerprint IS NOT NULL)
    )
);

INSERT INTO provider_new (id, uid, name, display_name, base_url, api_key_cipher,
                          api_key_last4, api_key_fingerprint, extra_headers_json,
                          enabled, archived_at, created_at, updated_at)
SELECT id, uid, name, display_name, base_url, api_key_cipher,
       api_key_last4, api_key_fingerprint, extra_headers_json,
       enabled, archived_at, created_at, updated_at
FROM provider;

DROP TABLE provider;

ALTER TABLE provider_new RENAME TO provider;

CREATE UNIQUE INDEX ux_provider_name_live ON provider(name) WHERE archived_at IS NULL;
CREATE INDEX ix_provider_live_enabled ON provider(enabled) WHERE archived_at IS NULL;
