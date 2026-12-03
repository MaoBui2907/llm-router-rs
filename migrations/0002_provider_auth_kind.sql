-- ---------------------------------------------------------------------------
-- HYP-304 / T2: provider không cần auth (Ollama, LM Studio, vLLM local).
--
-- `0001` khai `api_key_cipher/api_key_last4/api_key_fingerprint` là NOT NULL nên
-- không biểu diễn được provider không có upstream key.
--
-- Vì sao KHÔNG rebuild bảng (dù đó là cách "chuẩn" của SQLite để bỏ NOT NULL):
--   * Rebuild cần `PRAGMA foreign_keys=OFF` **ngoài** transaction. Trong
--     transaction pragma đó là no-op, và `defer_foreign_keys=ON` vẫn fail ở
--     COMMIT vì `model_alias.provider_id` (NOT NULL) + `usage_log.provider_id`
--     trỏ tới bảng bị DROP. Đã đo trên SQLite 3.40: cả hai đường đều
--     `FOREIGN KEY constraint failed`.
--   * `sqlx` 0.8.2 có parse `-- no-transaction` nhưng driver SQLite **không
--     dùng** cờ đó: `sqlx-sqlite::migrate::apply()` luôn `begin()` một
--     transaction. Nên không thể tắt FK trong lúc migration chạy.
--
-- Vì vậy giữ nguyên 3 cột NOT NULL và thêm một discriminator tường minh
-- `auth_kind` ('bearer' | 'none'). Provider không auth lưu chuỗi rỗng ở cả 3
-- cột key; hai trigger dưới đây giữ bất biến "khớp nhau" ở cả INSERT và UPDATE,
-- để không tồn tại trạng thái nửa vời (kind='none' mà vẫn còn key, hoặc ngược
-- lại). Cách này: (a) chạy được trong transaction của sqlx, (b) không DROP bảng
-- nên không đụng FK/AUTOINCREMENT/index, (c) forward-compatible nếu sau này có
-- kiểu auth khác (`oauth`, `aws_sigv4`) — chỉ cần nới CHECK.
--
-- `ALTER TABLE ADD COLUMN` với DEFAULT hằng là thao tác O(1) metadata, không
-- rewrite bảng, và hợp lệ trong transaction.
-- ---------------------------------------------------------------------------

ALTER TABLE provider ADD COLUMN auth_kind TEXT NOT NULL DEFAULT 'bearer'
    CHECK (auth_kind IN ('bearer','none'));

-- INSERT: chặn trạng thái nửa vời ngay từ đầu.
CREATE TRIGGER provider_auth_kind_ins BEFORE INSERT ON provider
BEGIN
    SELECT CASE
        WHEN NEW.auth_kind = 'none'
             AND (NEW.api_key_cipher <> '' OR NEW.api_key_last4 <> '' OR NEW.api_key_fingerprint <> '')
        THEN RAISE(ABORT, 'auth_kind=none yêu cầu api_key_cipher/api_key_last4/api_key_fingerprint rỗng')
        WHEN NEW.auth_kind = 'bearer'
             AND (NEW.api_key_cipher NOT LIKE 'v1:%' OR NEW.api_key_last4 = '' OR NEW.api_key_fingerprint = '')
        THEN RAISE(ABORT, 'auth_kind=bearer yêu cầu api_key_cipher dạng v1:... và last4/fingerprint khác rỗng')
    END;
END;

-- UPDATE: cùng bất biến, để không "chuyển kiểu" nửa vời (ví dụ đổi auth_kind
-- sang 'bearer' mà quên nhập key).
CREATE TRIGGER provider_auth_kind_upd BEFORE UPDATE ON provider
BEGIN
    SELECT CASE
        WHEN NEW.auth_kind = 'none'
             AND (NEW.api_key_cipher <> '' OR NEW.api_key_last4 <> '' OR NEW.api_key_fingerprint <> '')
        THEN RAISE(ABORT, 'auth_kind=none yêu cầu api_key_cipher/api_key_last4/api_key_fingerprint rỗng')
        WHEN NEW.auth_kind = 'bearer'
             AND (NEW.api_key_cipher NOT LIKE 'v1:%' OR NEW.api_key_last4 = '' OR NEW.api_key_fingerprint = '')
        THEN RAISE(ABORT, 'auth_kind=bearer yêu cầu api_key_cipher dạng v1:... và last4/fingerprint khác rỗng')
    END;
END;
