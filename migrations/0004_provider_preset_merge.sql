-- ---------------------------------------------------------------------------
-- HYP-406 / HYP-404 stage 2 — mỗi preset là MỘT provider: gộp row trùng preset.
--
-- Bối cảnh: trước stage 1, "Thêm provider" tạo 1 row cho mỗi lần lưu, nên một
-- người dùng có 2 key OpenRouter sẽ có 2 row `provider` live cùng tên. Stage 1
-- đã render grid theo preset (`src/admin/providers.rs`, `build_cards`), nhưng
-- dữ liệu cũ vẫn còn 2 row: card chỉ hiện row id nhỏ nhất, row còn lại mồ côi
-- (mất khỏi UI, alias/usage vẫn trỏ vào). Migration này gộp chúng **không mất
-- dữ liệu**.
--
-- Đây là migration SQL thuần nên **không có master key** ở đây: mọi việc cần
-- giải mã (re-seal `provider_key` đang bind uid provider cũ, chép header đã seal
-- của row bị gộp sang row giữ) nằm ở bước reconcile lúc boot
-- (`src/db/reconcile.rs`, gọi từ `AppState::bootstrap_with`), chạy **sau**
-- migration này và fail-fast nếu không mở được ciphertext.
--
-- Vì sao không rebuild bảng: như `0002`/`0003` — sqlx 0.8 bọc mỗi migration
-- trong một transaction nên `PRAGMA foreign_keys=OFF` là no-op và rebuild bảng
-- cha sẽ fail ở COMMIT. Ở đây chỉ dùng `ALTER TABLE ADD COLUMN`, `CREATE TABLE`
-- (bảng tạm của chính migration), `INSERT … SELECT`, `UPDATE`, `DROP/CREATE
-- TRIGGER`, `CREATE INDEX`.
--
-- Forward-only: sqlx ghi version vào `_sqlx_migrations` nên boot lần 2 không
-- chạy lại file này (idempotency ở mức "migration chạy đúng một lần", như
-- `0001`–`0003`). Snapshot trước migrate do `migrate_with_snapshot` lo
-- (`SNAPSHOT_MIGRATIONS` trong `src/db/mod.rs`) — đó là đường rollback.
--
-- Bất biến ở tầng DB **sau** migration:
--   P1  `provider.preset_slug` ≠ NULL ⇔ row live khớp 1 trong 4 preset
--       (`deepseek`, `openrouter`, `commandcode`, `ollama`), khớp theo `name`
--       hoặc theo `base_url`. NULL = upstream tự nhập ngoài preset (đường
--       `/providers/new` vẫn dùng).
--   P2  mỗi `preset_slug` có **tối đa 1 row live** (unique index, partial trên
--       `archived_at IS NULL`) ⇒ `/providers` chỉ còn 1 card/preset.
--   P3  không hard delete: row bị gộp chỉ `archived_at` + đổi `name` để nhường
--       `ux_provider_name_live`; `provider_key`/`model_alias`/`usage_log` giữ
--       nguyên số dòng.
-- ---------------------------------------------------------------------------

-- ---------------------------------------------------------------------------
-- 1. `provider.preset_slug` — cột nhận diện preset, thay cho việc so `name`
--
-- NULL là giá trị hợp lệ và có nghĩa (upstream tự nhập), nên KHÔNG có
-- DEFAULT: một row mới không khớp preset phải để NULL, không phải ''.
-- ---------------------------------------------------------------------------
ALTER TABLE provider ADD COLUMN preset_slug TEXT;

-- Backfill: row khớp preset khi **name** là slug preset HOẶC **base_url** trùng
-- base_url của preset.
--
-- Vì sao không chỉ so `name`: `ux_provider_name_live` (`0001_init.sql:55`) cấm
-- hai row live cùng tên, nên dữ liệu cũ thật sự trùng preset luôn có tên khác
-- nhau (`openrouter`, `openrouter-2`, …) — so tên không bao giờ bắt được đúng
-- trường hợp issue này sinh ra để sửa. `base_url` mới là thứ quyết định "cùng
-- một upstream": hai row cùng trỏ `https://openrouter.ai/api/v1` chính là một
-- provider theo mô hình "provider = tầng kết nối, key nằm bên trong".
--
-- Chuẩn hoá giống `validate_base_url`: `trim` + bỏ `/` cuối + `lower`, để
-- `https://api.deepseek.com/v1/` không lọt khỏi đúng preset của nó.
-- Row live không khớp cả hai điều kiện ở lại `preset_slug = NULL` = upstream tự
-- nhập (đường `/providers/new` vẫn dùng); migration **không** gộp những row đó.
UPDATE provider
   SET preset_slug = CASE
        WHEN lower(trim(name)) IN ('deepseek','openrouter','commandcode','ollama')
            THEN lower(trim(name))
        WHEN lower(rtrim(trim(base_url), '/')) = 'https://api.deepseek.com/v1'    THEN 'deepseek'
        WHEN lower(rtrim(trim(base_url), '/')) = 'https://openrouter.ai/api/v1'   THEN 'openrouter'
        WHEN lower(rtrim(trim(base_url), '/')) = 'https://api.commandcode.ai/provider/v1' THEN 'commandcode'
        WHEN lower(rtrim(trim(base_url), '/')) = 'http://localhost:11434/v1'      THEN 'ollama'
       END
 WHERE archived_at IS NULL
   AND (lower(trim(name)) IN ('deepseek','openrouter','commandcode','ollama')
        OR lower(rtrim(trim(base_url), '/')) IN ('https://api.deepseek.com/v1',
                                                 'https://openrouter.ai/api/v1',
                                                 'https://api.commandcode.ai/provider/v1',
                                                 'http://localhost:11434/v1'));

-- ---------------------------------------------------------------------------
-- 2. Bảng tạm: row nào bị gộp vào row nào
--
-- "Row giữ = id nhỏ nhất" để lựa chọn là tất định và không phụ thuộc thứ tự
-- quét. Bảng này bị DROP ở cuối file — nó chỉ tồn tại trong transaction của
-- migration, nên không đổi số bảng của schema (`tests/db_boot.rs`).
-- ---------------------------------------------------------------------------
CREATE TABLE _m0004_merge_map (
    drop_id INTEGER NOT NULL PRIMARY KEY,   -- row bị gộp (archive, KHÔNG delete)
    keep_id INTEGER NOT NULL                -- row giữ (id nhỏ nhất của preset)
);

INSERT INTO _m0004_merge_map (drop_id, keep_id)
SELECT p.id,
       (SELECT MIN(q.id) FROM provider q
         WHERE q.preset_slug = p.preset_slug AND q.archived_at IS NULL)
  FROM provider p
 WHERE p.preset_slug IS NOT NULL
   AND p.archived_at IS NULL
   AND p.id <> (SELECT MIN(q.id) FROM provider q
                 WHERE q.preset_slug = p.preset_slug AND q.archived_at IS NULL);

-- ---------------------------------------------------------------------------
-- 3. Trigger B1 tạm gỡ
--
-- `provider_key_keep_one_live_upd` chặn "archive key live cuối cùng của provider
-- bearer". Bước 4 archive đúng một key như vậy khi hai row giữ **cùng một
-- credential** (cùng fingerprint) — provider bị gộp sẽ đóng lại với 0 key live.
-- Gỡ trong lúc gộp rồi dựng lại y nguyên ở bước 8, nên bất biến B1 vẫn giữ ở
-- biên transaction. Trigger này là `BEFORE UPDATE OF enabled, archived_at`, nên
-- riêng việc đổi `provider_id` (bước 4) không kích hoạt nó.
-- ---------------------------------------------------------------------------
DROP TRIGGER provider_key_keep_one_live_upd;

-- ---------------------------------------------------------------------------
-- 4. Re-point dữ liệu con sang row giữ
--
-- Thứ tự có chủ ý: **move trước, dedupe sau**, để các va chạm unique phát sinh
-- từ chính lần gộp (không phải từ dữ liệu cũ — `0003` đã chặn trùng trong cùng
-- một provider) đều nhìn thấy được trong một câu UPDATE toàn cục.
-- ---------------------------------------------------------------------------

-- (a) Dedupe **trước** khi move, tính theo nhóm preset.
--
-- Thứ tự này là bắt buộc, không phải phong cách: unique index được kiểm trên
-- từng hàng khi UPDATE chạy, nên re-point trước sẽ đụng
-- `ux_provider_key_fingerprint(provider_id, api_key_fingerprint)` / `ux_mat_triple`
-- ngay giữa đường và migration fail. Dedupe trước thì mọi lần move sau đó đều
-- không thể va chạm.
--
-- Nhóm = "mọi row cùng trỏ tới một row giữ": `keep_of(p)` = row giữ của `p`
-- (row bị gộp → `keep_id` của nó trong map; row giữ → chính nó).
--
-- provider_key: hai row cùng preset có thể chứa **cùng một** credential. Giữ
-- hàng id nhỏ nhất, archive hàng còn lại (KHÔNG delete) ⇒ không mất key nào
-- đang phục vụ, và bản ghi cũ vẫn còn để đối chiếu/rollback.
UPDATE provider_key
   SET archived_at = CAST(strftime('%s', 'now') AS INTEGER) * 1000,
       updated_at  = CAST(strftime('%s', 'now') AS INTEGER) * 1000
 WHERE archived_at IS NULL
   AND EXISTS (
        SELECT 1
          FROM provider_key k2
         WHERE k2.archived_at IS NULL
           AND k2.id < provider_key.id
           AND k2.api_key_fingerprint = provider_key.api_key_fingerprint
           AND COALESCE((SELECT m.keep_id FROM _m0004_merge_map m
                          WHERE m.drop_id = k2.provider_id),
                        k2.provider_id)
             = COALESCE((SELECT m.keep_id FROM _m0004_merge_map m
                          WHERE m.drop_id = provider_key.provider_id),
                        provider_key.provider_id));

-- model_alias_target: target trùng `(alias, upstream_model)` trong cùng nhóm
-- bị archive, giữ id nhỏ nhất. Bản bị archive **không** xoá: nó là dấu vết
-- cấu hình cũ và là đường rollback.
UPDATE model_alias_target
   SET archived_at = CAST(strftime('%s', 'now') AS INTEGER) * 1000,
       updated_at  = CAST(strftime('%s', 'now') AS INTEGER) * 1000
 WHERE archived_at IS NULL
   AND EXISTS (
        SELECT 1
          FROM model_alias_target t2
         WHERE t2.archived_at IS NULL
           AND t2.id < model_alias_target.id
           AND t2.model_alias_id = model_alias_target.model_alias_id
           AND t2.upstream_model = model_alias_target.upstream_model
           AND COALESCE((SELECT m.keep_id FROM _m0004_merge_map m
                          WHERE m.drop_id = t2.provider_id),
                        t2.provider_id)
             = COALESCE((SELECT m.keep_id FROM _m0004_merge_map m
                          WHERE m.drop_id = model_alias_target.provider_id),
                        model_alias_target.provider_id));

-- (b) provider_key: giữ nguyên ciphertext, `aad_kind`, priority, enabled, lịch
--     sử dùng. `usage_log.provider_key_id` không bị chạm ⇒ lịch sử request
--     không đứt và không có dòng nào bị NULL thêm.
UPDATE provider_key
   SET provider_id = (SELECT m.keep_id FROM _m0004_merge_map m
                       WHERE m.drop_id = provider_key.provider_id),
       updated_at  = CAST(strftime('%s', 'now') AS INTEGER) * 1000
 WHERE provider_id IN (SELECT drop_id FROM _m0004_merge_map);

-- (c) model_alias_target: re-point (đã dedupe trước nên không thể va chạm).
UPDATE model_alias_target
   SET provider_id = (SELECT m.keep_id FROM _m0004_merge_map m
                       WHERE m.drop_id = model_alias_target.provider_id),
       updated_at  = CAST(strftime('%s', 'now') AS INTEGER) * 1000
 WHERE provider_id IN (SELECT drop_id FROM _m0004_merge_map);

-- (d) model_alias.provider_id — cột mirror (B3), phải theo row giữ. Trigger
--     mirror của `0003` chỉ bám bảng target, nên cập nhật trực tiếp ở đây; alias
--     không còn target live nào cũng phải rời FK khỏi row sắp archive, nếu không
--     `ON DELETE RESTRICT`/UI sẽ trỏ vào provider đã archive.
UPDATE model_alias
   SET provider_id = (SELECT m.keep_id FROM _m0004_merge_map m
                       WHERE m.drop_id = model_alias.provider_id),
       updated_at  = CAST(strftime('%s', 'now') AS INTEGER) * 1000
 WHERE provider_id IN (SELECT drop_id FROM _m0004_merge_map);

-- (e) usage_log: giữ nguyên **số dòng**, `cost_micro_usd`, token, `provider_name`
--     snapshot (snapshot là lịch sử tại thời điểm request, không sửa). Chỉ con
--     trỏ FK `provider_id` sang row giữ.
UPDATE usage_log
   SET provider_id = (SELECT m.keep_id FROM _m0004_merge_map m
                       WHERE m.drop_id = usage_log.provider_id)
 WHERE provider_id IN (SELECT drop_id FROM _m0004_merge_map);

-- ---------------------------------------------------------------------------
-- 5. B1 sau khi gộp: `auth_kind` của row giữ theo đúng pool key còn live
--
-- Hai row cùng preset có thể lệch auth (ví dụ `ollama` row `none` là row giữ,
-- row `bearer` bị gộp). Sau bước 4, row giữ có thể vừa `none` vừa sở hữu key
-- live — trạng thái B1 cấm. Đặt lại đúng một lần, trước khi archive row kia.
-- `provider_bearer_needs_key` cho phép vì key live đã nằm sẵn trên row giữ.
-- ---------------------------------------------------------------------------
UPDATE provider
   SET auth_kind  = CASE WHEN EXISTS (SELECT 1 FROM provider_key k
                                       WHERE k.provider_id = provider.id
                                         AND k.archived_at IS NULL)
                         THEN 'bearer' ELSE 'none' END,
       updated_at = CAST(strftime('%s', 'now') AS INTEGER) * 1000
 WHERE id IN (SELECT keep_id FROM _m0004_merge_map)
   AND auth_kind <> CASE WHEN EXISTS (SELECT 1 FROM provider_key k
                                       WHERE k.provider_id = provider.id
                                         AND k.archived_at IS NULL)
                         THEN 'bearer' ELSE 'none' END;

-- ---------------------------------------------------------------------------
-- 6. Archive row bị gộp (KHÔNG delete)
--
--  * `archived_at` đặt trước tiên về mặt ngữ nghĩa: nó làm row rời
--    `ux_provider_name_live` và mọi truy vấn `archived_at IS NULL`.
--  * `name` đổi thành `merged-<drop id>-to-<keep id>`: nhường unique cho row
--    giữ, và là **dấu duy nhất** bước reconcile (`src/db/reconcile.rs`) dùng để
--    nhận ra row bị gộp — nên không cần thêm bảng audit nào (schema giữ 10
--    bảng, `tests/db_boot.rs`). Marker tự kiểm được bằng SQL: row phải đang
--    archive, có `preset_slug`, và trỏ đúng `MIN(id)` live của preset đó, nên
--    một provider tên `merged-…` do admin tự đặt không lọt vào đường reconcile.
--  * `preset_slug` giữ nguyên (row đã archive nên unique index partial bỏ qua):
--    cần cho reconcile biết row này thuộc preset nào.
--  * `extra_headers_json` **không** bị xoá: ciphertext vẫn mở được bằng chính
--    `uid` của row này, reconcile chép bản đã re-seal sang row giữ.
-- ---------------------------------------------------------------------------
UPDATE provider
   SET archived_at = CAST(strftime('%s', 'now') AS INTEGER) * 1000,
       updated_at  = CAST(strftime('%s', 'now') AS INTEGER) * 1000,
       name        = 'merged-' || id || '-to-' || (SELECT m.keep_id
                                                     FROM _m0004_merge_map m
                                                    WHERE m.drop_id = provider.id),
       auth_kind   = CASE WHEN EXISTS (SELECT 1 FROM provider_key k
                                        WHERE k.provider_id = provider.id
                                          AND k.archived_at IS NULL)
                          THEN 'bearer' ELSE 'none' END
 WHERE id IN (SELECT drop_id FROM _m0004_merge_map);

-- ---------------------------------------------------------------------------
-- 7. Dựng lại trigger B1 đã gỡ ở bước 3 (nguyên văn `0003`)
-- ---------------------------------------------------------------------------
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

-- ---------------------------------------------------------------------------
-- 8. P2 — mỗi preset tối đa 1 row live
--
-- Partial unique: NULL (upstream tự nhập) được phép nhiều, và row đã archive
-- không tranh chỗ ⇒ vẫn tạo lại được preset sau khi archive, đúng mô hình
-- "archive thay delete" của `ux_provider_name_live`.
-- ---------------------------------------------------------------------------
CREATE UNIQUE INDEX ux_provider_preset_live
    ON provider(preset_slug) WHERE preset_slug IS NOT NULL AND archived_at IS NULL;

-- ---------------------------------------------------------------------------
-- 9. Dọn bảng tạm
-- ---------------------------------------------------------------------------
DROP TABLE _m0004_merge_map;
