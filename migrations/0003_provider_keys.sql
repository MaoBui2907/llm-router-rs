-- ---------------------------------------------------------------------------
-- HYP-354 / T8 — key pool theo provider + alias nhiều target.
--
-- Spec: `docs/routing.md §7.1–§7.3` (DDL), `§7.4` (đường lùi), `docs/tasks.md §T8`.
--
-- Vì sao migration này vẫn KHÔNG rebuild bảng (cùng lý do `0002`): sqlx 0.8 bọc
-- mọi migration trong một transaction, nên `PRAGMA foreign_keys=OFF` là no-op và
-- rebuild bảng cha (`provider`, `model_alias`) sẽ fail ở COMMIT vì FK con trỏ
-- tới bảng bị DROP. Vì vậy chỉ dùng: `CREATE TABLE`, `ALTER TABLE ADD COLUMN`,
-- `INSERT … SELECT`, `UPDATE`, `DROP TRIGGER`, `CREATE TRIGGER`, `CREATE INDEX`.
-- `provider.api_key_*` giữ kiểu NOT NULL (thành cột rỗng, không đọc nữa) — đó là
-- hệ quả của ràng buộc trên, đã ghi ở `docs/schema.md §3`.
--
-- Bất biến ở tầng DB sau migration (docs/routing.md §2):
--   B1  auth_kind='bearer' ⇔ provider có ≥1 provider_key live & enabled;
--       auth_kind='none'   ⇔ provider không có provider_key nào.
--   B2  provider KHÔNG giữ key: 3 cột api_key_* luôn rỗng và bị trigger chặn ghi.
--   B3  model_alias.provider_id/upstream_model/price_*/context_window là bản
--       mirror của target live nhỏ nhất `(priority, id)` — do trigger giữ.
--
-- `aad_kind` là cột bắt buộc: hàng copy từ `provider` được mã hoá với AAD
-- `<provider.uid>|api_key`, key tạo sau bằng `<provider_key.uid>|api_key`.
-- Migration thuần SQL không có master key nên KHÔNG thể re-seal; ghi lại AAD đã
-- dùng là cách duy nhất vừa an toàn vừa không cần bước "chạy app để migrate".
-- ---------------------------------------------------------------------------

-- ---------------------------------------------------------------------------
-- 1. provider_key — pool upstream credential của một provider
-- ---------------------------------------------------------------------------
CREATE TABLE provider_key (
    id                    INTEGER PRIMARY KEY AUTOINCREMENT,
    uid                   TEXT    NOT NULL UNIQUE,      -- uuid v7 app-side; chủ AAD của key tạo sau 0003
    provider_id           INTEGER NOT NULL REFERENCES provider(id) ON DELETE CASCADE,
    label                 TEXT    NOT NULL,             -- "personal", "team", "key #2" — admin đặt
    api_key_cipher        TEXT    NOT NULL,             -- v1:base64(nonce12 ‖ ct ‖ tag16)
    api_key_last4         TEXT    NOT NULL,
    api_key_fingerprint   TEXT    NOT NULL,             -- blake3(plaintext) hex
    aad_kind              TEXT    NOT NULL DEFAULT 'provider_key_uid'
        CHECK (aad_kind IN ('provider_uid','provider_key_uid')),
    priority              INTEGER NOT NULL DEFAULT 0,   -- thứ tự admin đặt (0,10,20…); hoà thì tie-break id
    enabled               INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0,1)),
    last_used_at          INTEGER,                      -- NULL = chưa dùng (round-robin ưu tiên NULL)
    consecutive_use_count INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_use_count >= 0),
    cooldown_until        INTEGER,                      -- NULL = đang dùng được
    backoff_level         INTEGER NOT NULL DEFAULT 0 CHECK (backoff_level BETWEEN 0 AND 15),
    consecutive_failures  INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_failures >= 0),
    last_error_code       TEXT,
    last_error_at         INTEGER,
    archived_at           INTEGER,                      -- NULL = live; archive thay hard delete
    created_at            INTEGER NOT NULL,
    updated_at            INTEGER NOT NULL
);

-- Chặn nạp trùng cùng một key vào cùng provider (T8 AC-3, lỗi 400 ở tầng HTTP).
CREATE UNIQUE INDEX ux_provider_key_fingerprint
    ON provider_key(provider_id, api_key_fingerprint) WHERE archived_at IS NULL;
CREATE INDEX ix_provider_key_pool
    ON provider_key(provider_id, enabled, archived_at);

-- ---------------------------------------------------------------------------
-- 2. model_alias_target — alias trỏ tới N cặp (provider, upstream_model)
-- ---------------------------------------------------------------------------
CREATE TABLE model_alias_target (
    id                             INTEGER PRIMARY KEY AUTOINCREMENT,
    model_alias_id                 INTEGER NOT NULL REFERENCES model_alias(id) ON DELETE CASCADE,
    provider_id                    INTEGER NOT NULL REFERENCES provider(id) ON DELETE RESTRICT,
    upstream_model                 TEXT    NOT NULL,
    priority                       INTEGER NOT NULL DEFAULT 0,
    price_in_micro_per_mtok        INTEGER NOT NULL
        CHECK (price_in_micro_per_mtok BETWEEN 0 AND 1000000000),
    price_cached_in_micro_per_mtok INTEGER
        CHECK (price_cached_in_micro_per_mtok BETWEEN 0 AND 1000000000),
    price_out_micro_per_mtok       INTEGER NOT NULL
        CHECK (price_out_micro_per_mtok BETWEEN 0 AND 1000000000),
    context_window                 INTEGER,
    enabled                        INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0,1)),
    archived_at                    INTEGER,
    last_error_code                TEXT,                -- chỉ để UI hiện "mapping này đang lỗi gì"
    last_error_at                  INTEGER,
    created_at                     INTEGER NOT NULL,
    updated_at                     INTEGER NOT NULL
);
CREATE INDEX ix_mat_alias    ON model_alias_target(model_alias_id, enabled, archived_at);
CREATE INDEX ix_mat_provider ON model_alias_target(provider_id);
CREATE UNIQUE INDEX ux_mat_triple
    ON model_alias_target(model_alias_id, provider_id, upstream_model) WHERE archived_at IS NULL;

-- ---------------------------------------------------------------------------
-- 3. Cột mới trên bảng hiện có (O(1) metadata, hợp lệ trong transaction)
-- ---------------------------------------------------------------------------
ALTER TABLE provider ADD COLUMN key_strategy TEXT NOT NULL DEFAULT 'fill_first'
    CHECK (key_strategy IN ('fill_first','round_robin'));
ALTER TABLE provider ADD COLUMN key_sticky_limit INTEGER NOT NULL DEFAULT 3
    CHECK (key_sticky_limit BETWEEN 1 AND 100);

ALTER TABLE model_alias ADD COLUMN target_strategy TEXT NOT NULL DEFAULT 'fallback'
    CHECK (target_strategy IN ('fallback','round_robin'));
ALTER TABLE model_alias ADD COLUMN sticky_limit INTEGER NOT NULL DEFAULT 1
    CHECK (sticky_limit BETWEEN 1 AND 100);
ALTER TABLE model_alias ADD COLUMN rotation_cursor INTEGER NOT NULL DEFAULT 0;
ALTER TABLE model_alias ADD COLUMN rotation_served INTEGER NOT NULL DEFAULT 0;

ALTER TABLE usage_log ADD COLUMN provider_key_id
    INTEGER REFERENCES provider_key(id) ON DELETE SET NULL;
ALTER TABLE usage_log ADD COLUMN provider_key_hint TEXT;   -- last4 snapshot, sống sót khi key bị archive
ALTER TABLE usage_log ADD COLUMN model_alias_target_id
    INTEGER REFERENCES model_alias_target(id) ON DELETE SET NULL;
ALTER TABLE usage_log ADD COLUMN attempt_count INTEGER NOT NULL DEFAULT 1
    CHECK (attempt_count BETWEEN 1 AND 20);
ALTER TABLE usage_log ADD COLUMN attempt_trail TEXT;       -- JSON ≤8 entry; NULL khi attempt_count = 1

-- ---------------------------------------------------------------------------
-- 4. Backfill dữ liệu đang chạy
-- ---------------------------------------------------------------------------

-- (a) Hai trigger của 0002 giữ bất biến "bearer ⇒ 3 cột key khác rỗng", bất biến
--     này không còn đúng sau khi key chuyển sang provider_key.
DROP TRIGGER provider_auth_kind_ins;
DROP TRIGGER provider_auth_kind_upd;

-- (b) Mỗi provider bearer hiện có → đúng 1 key, giữ NGUYÊN ciphertext + AAD cũ
--     (`aad_kind='provider_uid'`), priority 0 → `fill_first` chọn đúng key đó.
INSERT INTO provider_key (uid, provider_id, label, api_key_cipher, api_key_last4,
                          api_key_fingerprint, aad_kind, priority, enabled,
                          created_at, updated_at)
SELECT 'legacy-' || p.id, p.id, 'default', p.api_key_cipher, p.api_key_last4,
       p.api_key_fingerprint, 'provider_uid', 0, 1, p.created_at, p.updated_at
  FROM provider p
 WHERE p.auth_kind = 'bearer' AND p.api_key_cipher <> '';

-- (c) Key chỉ còn nằm ở provider_key (B2). Chuỗi rỗng, KHÔNG NULL: cột NOT NULL
--     không bỏ được trong transaction (xem đầu file).
UPDATE provider
   SET api_key_cipher = '', api_key_last4 = '', api_key_fingerprint = ''
 WHERE auth_kind = 'bearer';

-- (d) Mỗi alias hiện có → đúng 1 target giữ nguyên provider/model/giá cũ.
INSERT INTO model_alias_target (model_alias_id, provider_id, upstream_model,
    price_in_micro_per_mtok, price_cached_in_micro_per_mtok, price_out_micro_per_mtok,
    context_window, enabled, created_at, updated_at)
SELECT id, provider_id, upstream_model, price_in_micro_per_mtok,
       price_cached_in_micro_per_mtok, price_out_micro_per_mtok,
       context_window, enabled, created_at, updated_at
  FROM model_alias;

-- ---------------------------------------------------------------------------
-- 5. Trigger giữ bất biến ở tầng DB (không phụ thuộc code)
-- ---------------------------------------------------------------------------

-- B2 — không ai ghi key trở lại bảng provider (hai nguồn secret là rủi ro thật).
CREATE TRIGGER provider_no_inline_key_ins BEFORE INSERT ON provider
BEGIN
    SELECT CASE
        WHEN NEW.api_key_cipher <> '' OR NEW.api_key_last4 <> '' OR NEW.api_key_fingerprint <> ''
        THEN RAISE(ABORT, 'provider không giữ key inline — key thuộc bảng provider_key')
    END;
END;

CREATE TRIGGER provider_no_inline_key_upd BEFORE UPDATE ON provider
BEGIN
    SELECT CASE
        WHEN NEW.api_key_cipher <> '' OR NEW.api_key_last4 <> '' OR NEW.api_key_fingerprint <> ''
        THEN RAISE(ABORT, 'provider không giữ key inline — key thuộc bảng provider_key')
    END;
END;

-- B1 (chiều insert) — provider không auth không được sở hữu key **live**.
-- Cố ý chỉ chặn `enabled = 1`: một key "ngủ" (enabled 0) là primitive duy nhất để
-- đưa provider `none` sang `bearer`, vì hai trigger trong §7.3 khoá lẫn nhau —
-- xem ghi chú ngay dưới `provider_bearer_needs_key`. Đường đi hợp lệ nằm trong
-- một transaction (`provider_keys::promote_none_to_bearer`): insert key ngủ →
-- `UPDATE provider SET auth_kind='bearer'` → bật key.
CREATE TRIGGER provider_key_insert_guard BEFORE INSERT ON provider_key
BEGIN
    SELECT CASE
        WHEN (SELECT auth_kind FROM provider WHERE id = NEW.provider_id) = 'none'
         AND NEW.enabled = 1
        THEN RAISE(ABORT, 'provider auth_kind=none không được có provider_key live')
    END;
END;

-- B1 (chiều bớt key) — provider bearer phải còn ≥1 key live-enabled khác key bị
-- tắt/archive. Điều kiện đọc auth_kind HIỆN TẠI của provider, nên đường "chuyển
-- provider sang không dùng key" hợp lệ khi làm trong một transaction:
-- `UPDATE provider SET auth_kind='none'` trước, rồi xoá toàn bộ key.
CREATE TRIGGER provider_key_keep_one_live_upd
BEFORE UPDATE OF enabled, archived_at ON provider_key
WHEN (SELECT auth_kind FROM provider WHERE id = OLD.provider_id) = 'bearer'
 AND (OLD.enabled = 1 AND OLD.archived_at IS NULL)
 AND (NEW.enabled = 0 OR NEW.archived_at IS NOT NULL)
BEGIN
    SELECT CASE
        WHEN NOT EXISTS (SELECT 1 FROM provider_key k
                          WHERE k.provider_id = OLD.provider_id
                            AND k.id <> OLD.id
                            AND k.enabled = 1 AND k.archived_at IS NULL)
        THEN RAISE(ABORT, 'không tắt/archive được key cuối cùng của provider bearer')
    END;
END;

CREATE TRIGGER provider_key_keep_one_live_del
BEFORE DELETE ON provider_key
WHEN (SELECT auth_kind FROM provider WHERE id = OLD.provider_id) = 'bearer'
 AND (OLD.enabled = 1 AND OLD.archived_at IS NULL)
BEGIN
    SELECT CASE
        WHEN NOT EXISTS (SELECT 1 FROM provider_key k
                          WHERE k.provider_id = OLD.provider_id
                            AND k.id <> OLD.id
                            AND k.enabled = 1 AND k.archived_at IS NULL)
        THEN RAISE(ABORT, 'không xoá được key cuối cùng của provider bearer')
    END;
END;

-- B1 (chiều đổi auth_kind) — bật bearer khi chưa có key nào còn sống là trạng thái chết.
--
-- Vì sao đếm **hàng key còn sống** (`archived_at IS NULL`) chứ không chỉ key
-- `enabled = 1` như bảng trong `docs/routing.md §7.3`: `provider_key_insert_guard`
-- cấm tạo key live cho provider `none`, còn trigger này cấm đổi sang `bearer` khi
-- chưa có key live — hai điều kiện đó khoá lẫn nhau, không có thứ tự nào thoả cả
-- hai trong cùng một transaction. Cho phép một hàng key **ngủ** (enabled 0) làm
-- bàn đạp thì cả hai bất biến vẫn đúng ở biên transaction, và trạng thái trung
-- gian chỉ tồn tại bên trong transaction của `promote_none_to_bearer`.
-- Hệ quả còn lại: `bearer` + toàn bộ key `enabled = 0` là trạng thái chỉ tạo được
-- bằng SQL tay; proxy trả lỗi cấu hình (`provider chưa có key khả dụng`) thay vì
-- gửi request không auth — xem `src/proxy/mod.rs`.
CREATE TRIGGER provider_bearer_needs_key BEFORE UPDATE OF auth_kind ON provider
WHEN NEW.auth_kind = 'bearer' AND OLD.auth_kind <> 'bearer'
BEGIN
    SELECT CASE
        WHEN NOT EXISTS (SELECT 1 FROM provider_key k
                          WHERE k.provider_id = NEW.id AND k.archived_at IS NULL)
        THEN RAISE(ABORT, 'chuyển auth_kind sang bearer cần ít nhất 1 key')
    END;
END;

-- B3 — mirror model_alias ← target live nhỏ nhất `(priority, id)`.
-- Alias không còn target live nào thì mirror giữ nguyên giá trị cũ (alias được
-- coi là chưa cấu hình; /v1/models và proxy xử lý như 0 target — T9/T10).
CREATE TRIGGER model_alias_mirror_ins AFTER INSERT ON model_alias_target
BEGIN
    UPDATE model_alias
       SET provider_id     = (SELECT t.provider_id FROM model_alias_target t
                               WHERE t.model_alias_id = NEW.model_alias_id AND t.archived_at IS NULL
                               ORDER BY t.priority, t.id LIMIT 1),
           upstream_model  = (SELECT t.upstream_model FROM model_alias_target t
                               WHERE t.model_alias_id = NEW.model_alias_id AND t.archived_at IS NULL
                               ORDER BY t.priority, t.id LIMIT 1),
           price_in_micro_per_mtok = (SELECT t.price_in_micro_per_mtok FROM model_alias_target t
                               WHERE t.model_alias_id = NEW.model_alias_id AND t.archived_at IS NULL
                               ORDER BY t.priority, t.id LIMIT 1),
           price_cached_in_micro_per_mtok = (SELECT t.price_cached_in_micro_per_mtok FROM model_alias_target t
                               WHERE t.model_alias_id = NEW.model_alias_id AND t.archived_at IS NULL
                               ORDER BY t.priority, t.id LIMIT 1),
           price_out_micro_per_mtok = (SELECT t.price_out_micro_per_mtok FROM model_alias_target t
                               WHERE t.model_alias_id = NEW.model_alias_id AND t.archived_at IS NULL
                               ORDER BY t.priority, t.id LIMIT 1),
           context_window  = (SELECT t.context_window FROM model_alias_target t
                               WHERE t.model_alias_id = NEW.model_alias_id AND t.archived_at IS NULL
                               ORDER BY t.priority, t.id LIMIT 1),
           updated_at      = NEW.updated_at
     WHERE id = NEW.model_alias_id
       AND EXISTS (SELECT 1 FROM model_alias_target t
                    WHERE t.model_alias_id = NEW.model_alias_id AND t.archived_at IS NULL);
END;

CREATE TRIGGER model_alias_mirror_upd
AFTER UPDATE OF provider_id, upstream_model, priority, price_in_micro_per_mtok,
                price_cached_in_micro_per_mtok, price_out_micro_per_mtok,
                context_window, archived_at
ON model_alias_target
BEGIN
    UPDATE model_alias
       SET provider_id     = (SELECT t.provider_id FROM model_alias_target t
                               WHERE t.model_alias_id = NEW.model_alias_id AND t.archived_at IS NULL
                               ORDER BY t.priority, t.id LIMIT 1),
           upstream_model  = (SELECT t.upstream_model FROM model_alias_target t
                               WHERE t.model_alias_id = NEW.model_alias_id AND t.archived_at IS NULL
                               ORDER BY t.priority, t.id LIMIT 1),
           price_in_micro_per_mtok = (SELECT t.price_in_micro_per_mtok FROM model_alias_target t
                               WHERE t.model_alias_id = NEW.model_alias_id AND t.archived_at IS NULL
                               ORDER BY t.priority, t.id LIMIT 1),
           price_cached_in_micro_per_mtok = (SELECT t.price_cached_in_micro_per_mtok FROM model_alias_target t
                               WHERE t.model_alias_id = NEW.model_alias_id AND t.archived_at IS NULL
                               ORDER BY t.priority, t.id LIMIT 1),
           price_out_micro_per_mtok = (SELECT t.price_out_micro_per_mtok FROM model_alias_target t
                               WHERE t.model_alias_id = NEW.model_alias_id AND t.archived_at IS NULL
                               ORDER BY t.priority, t.id LIMIT 1),
           context_window  = (SELECT t.context_window FROM model_alias_target t
                               WHERE t.model_alias_id = NEW.model_alias_id AND t.archived_at IS NULL
                               ORDER BY t.priority, t.id LIMIT 1),
           updated_at      = NEW.updated_at
     WHERE id = NEW.model_alias_id
       AND EXISTS (SELECT 1 FROM model_alias_target t
                    WHERE t.model_alias_id = NEW.model_alias_id AND t.archived_at IS NULL);
END;

CREATE TRIGGER model_alias_mirror_del AFTER DELETE ON model_alias_target
BEGIN
    UPDATE model_alias
       SET provider_id     = (SELECT t.provider_id FROM model_alias_target t
                               WHERE t.model_alias_id = OLD.model_alias_id AND t.archived_at IS NULL
                               ORDER BY t.priority, t.id LIMIT 1),
           upstream_model  = (SELECT t.upstream_model FROM model_alias_target t
                               WHERE t.model_alias_id = OLD.model_alias_id AND t.archived_at IS NULL
                               ORDER BY t.priority, t.id LIMIT 1),
           price_in_micro_per_mtok = (SELECT t.price_in_micro_per_mtok FROM model_alias_target t
                               WHERE t.model_alias_id = OLD.model_alias_id AND t.archived_at IS NULL
                               ORDER BY t.priority, t.id LIMIT 1),
           price_cached_in_micro_per_mtok = (SELECT t.price_cached_in_micro_per_mtok FROM model_alias_target t
                               WHERE t.model_alias_id = OLD.model_alias_id AND t.archived_at IS NULL
                               ORDER BY t.priority, t.id LIMIT 1),
           price_out_micro_per_mtok = (SELECT t.price_out_micro_per_mtok FROM model_alias_target t
                               WHERE t.model_alias_id = OLD.model_alias_id AND t.archived_at IS NULL
                               ORDER BY t.priority, t.id LIMIT 1),
           context_window  = (SELECT t.context_window FROM model_alias_target t
                               WHERE t.model_alias_id = OLD.model_alias_id AND t.archived_at IS NULL
                               ORDER BY t.priority, t.id LIMIT 1),
           updated_at      = OLD.updated_at
     WHERE id = OLD.model_alias_id
       AND EXISTS (SELECT 1 FROM model_alias_target t
                    WHERE t.model_alias_id = OLD.model_alias_id AND t.archived_at IS NULL);
END;
