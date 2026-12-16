# Schema dữ liệu — SQLite (WAL)

Nguồn chuẩn: **chuỗi migration tích luỹ** trong `migrations/` (`0001_init.sql`, `0002_provider_auth_kind.sql`,
`0003_provider_keys.sql`, `0004_provider_preset_merge.sql`, `0005_provider_capability_alias_plane.sql`,
`0006_provider_active_models.sql`, `0007_usage_upstream_cost.sql`) — **không** chỉ `0001`. Tài liệu này giải thích kiểu, index, quan hệ, và cách tính
cost/chặn quota; khi mâu thuẫn thì migration thắng.

> **Đã migrate ở `0003` (T8/HYP-354).** Provider sở hữu **nhiều** upstream key (`provider_key`) và alias
> trỏ tới **nhiều** target `(provider, upstream_model)` (`model_alias_target`). `provider.api_key_*` thành
> cột rỗng vĩnh viễn (trigger B2), `model_alias.provider_id/upstream_model/price_*` là bản mirror của target
> live nhỏ nhất `(priority, id)` (trigger B3), `usage_log` có `provider_key_id`, `provider_key_hint`,
> `model_alias_target_id`, `attempt_count`, `attempt_trail`. Chi tiết DDL + lý do: `docs/routing.md §7`;
> backfill giữ nguyên AAD cũ nên key đã lưu vẫn giải mã được mà không cần nhập lại.

## Quy ước chung

| Quy ước | Giá trị |
|---|---|
| Store | SQLite ≥ 3.45, `journal_mode=WAL`, `synchronous=NORMAL`, `busy_timeout=5000`, `foreign_keys=ON` |
| Pool | 1 connection writer (batch usage), tối đa 8 connection reader; `min_connections=1` |
| Thời gian | `INTEGER` unix **milliseconds** UTC — sortable, không cần parse text, index nhỏ |
| Tiền | `INTEGER` **micro-USD** (1 USD = 1_000_000). Không float ở bất kỳ đâu |
| Token | `INTEGER`, NULL = provider không trả usage |
| Boolean | `INTEGER` 0/1 + `CHECK (x IN (0,1))` |
| Xoá | provider/model_alias/client_key **archive/revoke**, không hard delete → `usage_log` giữ lịch sử và FK không gãy |
| Migration | `sqlx::migrate!` nhúng trong binary, chạy lúc boot, forward-only. Bảng `_sqlx_migrations` do sqlx tạo |

Bảng theo thứ tự phụ thuộc: `admin_user` → `admin_session` → `provider` → `provider_key` → `model_alias` → `model_alias_target` → `client_key` → `quota_window` → `usage_log` → `setting` (`provider_key`/`model_alias_target` thêm ở `0003`, `provider_model` thêm ở `0006` — 11 bảng + view `v_usage_daily`, xem `docs/routing.md §7`).

## 1. `admin_user`

Tài khoản dashboard. MVP seed 1 `owner` từ env (`ROUTER_BOOTSTRAP_ADMIN_EMAIL`/`_PASSWORD`) **chỉ khi bảng rỗng**.

| Cột | Kiểu | Ghi chú |
|---|---|---|
| `id` | INTEGER PK | |
| `email` | TEXT NOT NULL, `COLLATE NOCASE UNIQUE` | login name |
| `password_hash` | TEXT NOT NULL | argon2id PHC (m=19456, t=2, p=1) |
| `role` | TEXT `owner\|admin\|viewer` | `viewer` read-only; `owner` quản lý admin |
| `disabled_at` | INTEGER NULL | non-null = từ chối login |
| `failed_login_count`, `locked_until` | INTEGER | khoá 15 phút sau 5 lần sai |
| `last_login_at`, `created_at`, `updated_at` | INTEGER | |

Index: PK + unique email. Không cần thêm.

## 2. `admin_session`

Session DB-backed để thu hồi được. Cookie chỉ giữ token thô; DB giữ `sha256(token)`.

| Cột | Kiểu | Ghi chú |
|---|---|---|
| `token_hash` | TEXT PK (`WITHOUT ROWID`) | hex sha256, unique tự nhiên |
| `admin_user_id` | INTEGER FK → `admin_user(id)` ON DELETE CASCADE | |
| `csrf_token` | TEXT | per-session, kiểm tra double-submit |
| `created_at`, `last_seen_at`, `expires_at` | INTEGER | TTL mặc định 12 h, sliding `last_seen_at` |
| `user_agent`, `ip` | TEXT | hiển thị "phiên đang mở", revoke từ UI |

Index: `(expires_at)` cho job dọn phiên; `(admin_user_id)` cho "revoke all".
Job: xoá `expires_at < now` mỗi 15 phút (tokio interval trong process).

## 3. `provider`

Upstream OpenAI-compatible. Không hard-code DeepSeek: seed gợi ý trong UI, dữ liệu nằm ở bảng này.

| Cột | Kiểu | Ghi chú |
|---|---|---|
| `id` | INTEGER PK | |
| `uid` | TEXT UNIQUE | uuid v7 sinh app-side **trước** INSERT; dùng trong AAD (id autoincrement chưa biết khi mã hoá) |
| `name` | TEXT (slug) | unique **trong các hàng live** (partial index) |
| `display_name` | TEXT | |
| `base_url` | TEXT | `https://host/v1` (bỏ `/` cuối). `http` chỉ cho loopback / IP private literal / **đúng** tên `localhost`, `host.docker.internal` (**không** wildcard `*.localhost`); host công khai phải https trừ `ROUTER_ALLOW_INSECURE_UPSTREAM=1`. Bảng validate đầy đủ: `docs/providers.md` §4.2 |
| `auth_kind` | TEXT NOT NULL DEFAULT `'bearer'` | `'bearer'` (có upstream key) hoặc `'none'` (Ollama/LM Studio/vLLM local — không auth). Thêm ở `migrations/0002_provider_auth_kind.sql` bằng `ALTER TABLE ADD COLUMN` |
| `api_key_cipher` | TEXT NOT NULL | **Luôn `''` sau `0003`** — key chuyển sang `provider_key`. Cột còn lại vì `0001` khai `NOT NULL` và bỏ được nó thì phải rebuild bảng (xem đoạn dưới); trigger `provider_no_inline_key_*` chặn mọi giá trị khác rỗng |
| `api_key_last4` | TEXT NOT NULL | **Luôn `''`** sau `0003`, cùng lý do |
| `api_key_fingerprint` | TEXT NOT NULL | **Luôn `''`** sau `0003`, cùng lý do |
| `key_strategy` | TEXT NOT NULL DEFAULT `'fill_first'` | `'fill_first'` (key live nhỏ nhất `(priority, id)`) hoặc `'round_robin'` (key `last_used_at` cũ nhất). `docs/routing.md §4` |
| `key_sticky_limit` | INTEGER NOT NULL DEFAULT `3` | `round_robin` giữ key vừa dùng bao nhiêu lần liên tiếp; `CHECK BETWEEN 1 AND 100` |
| `extra_headers_json` | TEXT | header tĩnh (JSON). Giá trị secret mã hoá riêng từng value, AAD = `<uid>\|header:<tên header lowercase>` trước khi đưa vào JSON |
| `preset_slug` | TEXT NULL | **`0004`**. Slug preset mà row này đại diện (`deepseek`, `openrouter`, `commandcode`, `ollama`, `verathos`) — khớp theo `name` **hoặc** `base_url`. `NULL` = upstream tự nhập ngoài preset (đường `/providers/new` vẫn dùng, nhiều row cùng lúc được). Ghi lúc create/update **và** lúc `enable_preset` (switch trên card) bằng `providers::preset_slug_for` / `preset.slug`, nên cột không bao giờ lệch với `base_url`; bỏ sót một writer là row rơi ra ngoài partial index bên dưới |
| `supports_llm` | INTEGER NOT NULL DEFAULT `1` | **`0005`**. Provider phục vụ mặt phẳng LLM (`POST /v1/chat/completions`). `CHECK IN (0,1)` |
| `supports_decision` | INTEGER NOT NULL DEFAULT `0` | **`0005`**. Provider phục vụ mặt phẳng System One (`POST /v1/systemone`, stage 2). `CHECK IN (0,1) AND supports_llm + supports_decision >= 1` — cặp "không phục vụ gì" bị chặn ở tầng DB, không chỉ ở HTTP |
| `enabled` | INTEGER 0/1 | tắt = alias trỏ tới provider này trả `provider_disabled` |
| `archived_at` | INTEGER NULL | archive thay xoá |
| `created_at`, `updated_at` | INTEGER | |

Index: `ux_provider_name_live(name) WHERE archived_at IS NULL`; `ix_provider_live_enabled(enabled) WHERE archived_at IS NULL`;
`ux_provider_preset_live(preset_slug) WHERE preset_slug IS NOT NULL AND archived_at IS NULL` (**`0004`**).
Vì sao partial unique: cho phép tạo lại provider trùng tên sau khi archive, nhưng không cho 2 bản live trùng tên.
`ux_provider_preset_live` chặn đúng lỗi mà stage 1 (HYP-405) chỉ sửa được ở tầng UI: trước đây "Thêm provider"
hai lần cho cùng một upstream tạo **2 row** (tên khác nhau nên `ux_provider_name_live` không bắt), và grid
chỉ hiện row id nhỏ nhất — row còn lại mồ côi dù alias/usage vẫn trỏ vào. Từ `0004` mỗi preset có tối đa
**một** row live ở tầng DB.

### 3.1 Gộp row trùng preset (`0004`)

Migration `0004_provider_preset_merge.sql` chạy một lần (forward-only, như `0001`–`0003`) và làm:

1. Thêm `preset_slug`, backfill cho row **live** khớp `name` hoặc `base_url` của 4 preset (danh sách lúc
   `0004`; `0005` thêm preset thứ năm, `verathos`).
2. Row giữ = `MIN(id)` của preset; các row còn lại bị **archive**, `name` đổi thành
   `merged-<drop id>-to-<keep id>` (nhường `ux_provider_name_live`, và là dấu để bước reconcile tìm lại).
3. Re-point `provider_key`, `model_alias_target`, `model_alias.provider_id`, `usage_log.provider_id` sang
   row giữ. **Không** hard delete bảng nào; `usage_log` giữ nguyên số dòng, `provider_key_id`, cost và
   snapshot `provider_name`.
4. Dedupe trước khi re-point để không đụng `ux_provider_key_fingerprint` / `ux_mat_triple`: key trùng
   credential và target trùng `(alias, provider, model)` bị **archive**, giữ id nhỏ nhất.
5. Đặt lại `auth_kind` của row giữ theo pool key còn live (B1), và của row bị gộp sau khi archive.

`0004` **không** re-seal được ciphertext (migration SQL thuần, không có master key). Việc đó nằm ở
`src/db/reconcile.rs`, chạy trong `AppState::bootstrap_with` **sau** migrate và **trước** khi nhận request:

| Kiểu ciphertext | Trước | Sau reconcile |
|---|---|---|
| `provider_key.aad_kind='provider_uid'` (hàng backfill `0003`, key tạo qua `promote_none_to_bearer`) | bind vào uid provider cũ | re-seal sang `aad_kind='provider_key_uid'`, bind chính `provider_key.uid` — uid riêng của hàng, **không bao giờ** biến mất, nên lần gộp sau không phá lại |
| `provider.extra_headers_json` của row bị gộp | AAD `<uid row bị gộp>\|header:<tên>` | chép sang row giữ, seal bằng uid row giữ; **tên trùng** thì giữ của row giữ, chỉ log **tên** header bị bỏ (không log giá trị); bộ cũ của row archive đặt `{}` để boot 2 không chép lại |

Không mở được key nào ⇒ **boot fail-fast** (`ReconcileError::UndecryptableKey`, nêu `key_id` + `provider_id`,
không có plaintext/ciphertext), thay vì chạy với ciphertext chết rồi 401 mọi request. Boot lần 2 là no-op
(không còn key `provider_uid`, không còn row `merged-…`).

**Provider không cần auth (Ollama, LM Studio, vLLM local):** `auth_kind='none'` và **không có hàng
`provider_key`** nào. Proxy chỉ thêm `Authorization` khi `auth_kind='bearer'`; `test connectivity` cũng vậy.

Bất biến sau `0003` (cưỡng chế bằng trigger, `src/admin/provider_keys.rs` biến cùng lỗi thành 400):

| # | Bất biến | Trigger |
|---|---|---|
| B1 | `auth_kind='bearer'` ⇔ có ≥ 1 `provider_key` live-enabled | `provider_key_keep_one_live_upd/del`, `provider_bearer_needs_key`, `provider_key_insert_guard` |
| B2 | `provider` **không bao giờ** giữ key: cả 3 cột `api_key_*` rỗng | `provider_no_inline_key_ins/upd` |
| B3 | `model_alias.provider_id/upstream_model/price_*/context_window` = bản mirror của target live nhỏ nhất `(priority, id)` | `model_alias_mirror_ins/upd/del` |

Chuyển `none → bearer` cần một hàng key **ngủ** (`enabled=0`) làm bàn đạp: insert-guard cấm key live
trên provider `none`, còn bearer-guard cấm `bearer` khi chưa có key live — hai điều kiện khoá lẫn nhau
trong cùng một transaction. `provider_keys::promote_none_to_bearer` làm đúng thứ tự
insert-ngủ → flip `auth_kind` → enable trong **một** transaction.

**Vì sao không dùng NULL / không rebuild bảng:** bỏ `NOT NULL` đòi rebuild bảng (cách "chuẩn" của SQLite), mà rebuild cần `PRAGMA foreign_keys=OFF` **ngoài** transaction — trong transaction pragma đó là no-op, `defer_foreign_keys` vẫn fail ở `COMMIT` vì `model_alias`/`usage_log` trỏ tới bảng bị `DROP`, và driver SQLite của sqlx **luôn** bọc mỗi migration trong transaction (`-- no-transaction` chỉ Postgres tôn trọng). Đã đo trên SQLite 3.40: cả hai đường đều `FOREIGN KEY constraint failed`. `ALTER TABLE … ADD COLUMN` với DEFAULT hằng là thao tác O(1) metadata, hợp lệ trong transaction, không đụng FK/AUTOINCREMENT/index.

### 3.2 Hai mặt phẳng: capability provider + plane alias (`0005`)

Router phục vụ hai mặt phẳng trên **một** engine định tuyến: `llm` (`POST /v1/chat/completions`) và
`decision` (System One, `POST /v1/systemone` — stage 2/HYP-413). Hai migration fact ở §3/§4 là nền:

- **Provider** khai báo capability bằng hai cột 0/1 chứ không phải một cột TEXT chứa JSON array.
  Lý do: SQLite không có kiểu array, nên JSON trong TEXT **không** có `CHECK` nào bảo vệ nội dung
  (`{}` hay `["lmm"]` viết sai đều lọt) và mọi câu lọc theo mặt phẳng phải `json_each(...)` hoặc
  `LIKE '%decision%'` — cái sau sai ngay khi có capability tên na ná. Hai cột cho phép ràng buộc
  "ít nhất một capability" ngay ở DB và câu lọc của stage 2 là `WHERE supports_decision = 1`, dùng
  được index thường. Capability thứ ba (nếu có sau này) là một `ALTER TABLE ADD COLUMN` O(1).
- **Alias** có `plane` với đúng hai giá trị `'llm'` / `'decision'` — trùng tên với capability để câu
  kiểm tra "alias plane X chỉ trỏ provider có capability X" là một phép so chuỗi, không phải bảng ánh
  xạ thứ hai có thể lệch (`admin::models::plane_mismatch`, trả 400 nêu **cả hai** phía).
- **Preset `verathos`** là provider **chỉ decision**: `supports_llm = 0`, `supports_decision = 1`
  (backfill trong `0005` cho row đã có `preset_slug = 'verathos'`). Nó vẫn là **một card** trong grid
  như mọi preset khác — capability là badge, không phải loại card thứ hai, và không có luồng "thêm
  provider decision" riêng.

Backfill: mọi row `provider` có trước `0005` nhận `supports_llm = 1` (đó là tất cả những gì router cũ
phục vụ được — mô tả đúng, không phải lựa chọn tuỳ ý), mọi `model_alias` nhận `plane = 'llm'`.

**Rollback = snapshot, không phải down-migration.** `ux_model_alias_live` đổi `(alias)` →
`(alias, plane)` là **nới** ràng buộc: một khi đã có hai alias cùng tên khác plane, dựng lại index cũ
sẽ fail. Vì vậy `0005` nằm trong `SNAPSHOT_MIGRATIONS` (`src/db/mod.rs`) và đường lùi là bản
`backup/pre-migrate-0005-*.db` do boot ghi trước khi migrate (`§7.4`), giống `0003`/`0004`.

## 4. `model_alias`

Ánh xạ `body.model` → (provider, upstream model, giá). Mỗi alias 1 upstream model; nhiều alias có thể trỏ cùng upstream model (đây là hành vi mong muốn: nhiều tên gọi, giá riêng nếu cần).

| Cột | Kiểu | Ghi chú |
|---|---|---|
| `id` | INTEGER PK | |
| `alias` | TEXT | chuỗi client gửi; unique trong các hàng live **theo `(alias, plane)`** |
| `plane` | TEXT NOT NULL DEFAULT `'llm'` | **`0005`**. Mặt phẳng của alias: `'llm'` (`/v1/chat/completions`) hoặc `'decision'` (`/v1/systemone`, stage 2). `CHECK IN ('llm','decision')`. Đặt lúc create; **không sửa được** sau đó — đổi plane sẽ lái traffic đang chạy sang endpoint khác, muốn đổi thì tạo alias mới cùng tên ở plane kia |
| `provider_id` | INTEGER FK → `provider(id)` ON DELETE RESTRICT | không xoá provider còn alias live |
| `upstream_model` | TEXT | vd `deepseek-chat`, `deepseek-reasoner` |
| `price_in_micro_per_mtok` | INTEGER ≥0 | input **uncached**, micro-USD / 1M token |
| `price_cached_in_micro_per_mtok` | INTEGER ≥0 NULL | NULL = **không giảm giá cached** (tính theo `price_in`); `0` = cached miễn phí; >0 = giá cached riêng |
| `price_out_micro_per_mtok` | INTEGER ≥0 | completion |
| `context_window` | INTEGER NULL | advisory, hiện ở UI + `/v1/models` |
| `target_strategy` | TEXT NOT NULL DEFAULT `'fallback'` | `'fallback'` (target đầu tiên còn dùng được) hoặc `'round_robin'`. Thêm ở `0003` |
| `sticky_limit` | INTEGER NOT NULL DEFAULT `1` | `round_robin` giữ target vừa dùng bao nhiêu lần liên tiếp; `CHECK BETWEEN 1 AND 100` |
| `rotation_cursor` | INTEGER NOT NULL DEFAULT `0` | con trỏ xoay vòng của `round_robin` |
| `rotation_served` | INTEGER NOT NULL DEFAULT `0` | đã phục vụ bao nhiêu request kể từ lần đổi target gần nhất |
| `enabled`, `archived_at`, `created_at`, `updated_at` | | |

`provider_id`/`upstream_model`/`price_*`/`context_window` từ `0003` là **bản mirror** của target live nhỏ
nhất `(priority, id)` — trigger `model_alias_mirror_*` ghi đè mọi giá trị khác, nên đó là nguồn sự thật
duy nhất cho "alias này hiện trỏ đâu" ở những chỗ chưa biết target (list, `/v1/models`). Thêm/bớt target:
`docs/routing.md §7.2`.

Index: `ux_model_alias_live(alias, plane) WHERE archived_at IS NULL` (**`0005`**, trước đó là `(alias)`);
`ix_model_alias_provider(provider_id)`; `ix_model_alias_plane(plane) WHERE archived_at IS NULL` (**`0005`**).
Hai alias **cùng tên khác plane** là hợp lệ (HYP-409 cần alias OpenRouter decision bên cạnh alias LLM cùng
tên); cùng tên cùng plane vẫn bị chặn.
Giá **không** có bảng lịch sử: giá đúng tại thời điểm request được **snapshot** vào `usage_log`, nên log cũ luôn tái lập được cost (xem §7).

## 4a. `provider_key` — pool upstream credential của một provider (`0003`)

| Cột | Kiểu | Ghi chú |
|---|---|---|
| `id` | INTEGER PK | |
| `uid` | TEXT UNIQUE | uuid v7 app-side **trước** INSERT; chủ AAD của key tạo sau `0003` |
| `provider_id` | FK → `provider(id)` ON DELETE CASCADE | |
| `label` | TEXT | admin đặt ("personal", "team", "key #2") — hiện ở UI, không phải secret |
| `api_key_cipher` | TEXT NOT NULL | `v1:base64(nonce12‖ct‖tag16)` |
| `api_key_last4` | TEXT NOT NULL | UI chỉ hiện `••••last4`, **không bao giờ** plaintext/ciphertext |
| `api_key_fingerprint` | TEXT NOT NULL | `blake3(plaintext)` hex — chặn nạp trùng, không thể đảo |
| `aad_kind` | TEXT `provider_uid\|provider_key_uid` | **chỉ** chọn uid nào được đưa vào AAD; nó không thêm miền tách riêng. Hàng copy từ `provider` (backfill `0003`) giữ `'provider_uid'`, hàng tạo sau dùng `'provider_key_uid'` |
| `priority` | INTEGER | thứ tự admin đặt (`0,10,20…`); hoà thì tie-break `id` |
| `enabled` | INTEGER 0/1 | |
| `last_used_at` | INTEGER NULL | NULL = chưa dùng; `round_robin` ưu tiên NULL |
| `consecutive_use_count` | INTEGER ≥0 | phục vụ cho `key_sticky_limit` |
| `cooldown_until` | INTEGER NULL | NULL = đang dùng được |
| `backoff_level`, `consecutive_failures`, `last_error_code`, `last_error_at` | | trạng thái retry của T10 |
| `archived_at` | INTEGER NULL | archive thay xoá, để `usage_log.provider_key_id` giữ lịch sử |
| `created_at`, `updated_at` | INTEGER | |

Index: `ux_provider_key_fingerprint(provider_id, api_key_fingerprint) WHERE archived_at IS NULL` (chặn nạp
trùng cùng key vào cùng provider); `ix_provider_key_pool(provider_id, enabled, archived_at)`.

Chọn key (`docs/routing.md §4`): `fill_first` → key live-enabled nhỏ nhất `(priority, id)`; `round_robin` →
`last_used_at` cũ nhất (NULL trước), giữ nguyên key đang dùng cho tới `key_sticky_limit` lần liên tiếp.

## 4b. `model_alias_target` — alias trỏ tới N cặp `(provider, upstream_model)` (`0003`)

| Cột | Kiểu | Ghi chú |
|---|---|---|
| `id` | INTEGER PK | |
| `model_alias_id` | FK → `model_alias(id)` ON DELETE CASCADE | |
| `provider_id` | FK → `provider(id)` ON DELETE RESTRICT | không xoá provider còn target live |
| `upstream_model` | TEXT | |
| `priority` | INTEGER | nhỏ hơn = thử trước; hoà thì tie-break `id` |
| `price_in_micro_per_mtok`, `price_cached_in_micro_per_mtok`, `price_out_micro_per_mtok` | INTEGER, `CHECK BETWEEN 0 AND 1e9` | cùng ngữ nghĩa §4 |
| `context_window` | INTEGER NULL | advisory |
| `enabled` | INTEGER 0/1 | |
| `archived_at` | INTEGER NULL | archive thay xoá |
| `last_error_code`, `last_error_at` | | UI hiện "mapping này đang lỗi gì" |
| `created_at`, `updated_at` | INTEGER | |

Index: `ix_mat_alias(model_alias_id, enabled, archived_at)`; `ix_mat_provider(provider_id)`;
`ux_mat_triple(model_alias_id, provider_id, upstream_model) WHERE archived_at IS NULL`.

## 4c. `provider_model` — model được active của một provider (`0006`)

Nguồn sự thật duy nhất cho "provider này đang bật những model nào" (HYP-429/T1, HYP-430). Dialog
Models và alias form đọc cùng bảng này; **không** có bảng model thứ hai. Lát cắt này chỉ có dữ liệu +
API admin (`docs/api.md §2`), chưa có UI.

| Cột | Kiểu | Ghi chú |
|---|---|---|
| `id` | INTEGER PK | |
| `provider_id` | FK → `provider(id)` ON DELETE RESTRICT | chỉ thao tác trên provider **live** (`archived_at IS NULL`) — provider đã archive ⇒ API trả `404`, không phải danh sách rỗng |
| `upstream_model` | TEXT NOT NULL | vd `deepseek-chat`. `CHECK (length(trim(upstream_model)) > 0 AND length(upstream_model) <= 200)` |
| `display_name` | TEXT NOT NULL | tên hiển thị admin đặt. `CHECK (length(trim(display_name)) > 0 AND length(display_name) <= 100)` |
| `enabled` | INTEGER 0/1 | `CHECK IN (0,1)` |
| `archived_at` | INTEGER NULL | gỡ (archive), **không** hard delete — unique live được giải phóng nên thêm lại cùng tên vẫn được |
| `created_at`, `updated_at` | INTEGER | |

Index: `ux_provider_model_live(provider_id, upstream_model) WHERE archived_at IS NULL` (**M1**: không
có hai hàng live cùng upstream model trong một provider; hàng đã archive không tranh chỗ);
`ix_provider_model_provider(provider_id)` cho câu đọc danh sách của một provider.

`length()` của SQLite đếm **ký tự** với TEXT, nên trần 100/200 khớp đúng với `chars().count()` mà
tầng HTTP dùng (`admin::provider_active_models::validate_new_model`).

**Vì sao là bảng mới, không phải cột JSON trên `provider`:** một provider active **N** model, mỗi
model có tên hiển thị và trạng thái riêng. Cột JSON lặp lại đúng lý do `0005` từ chối `capabilities`
dạng JSON — không có `CHECK` bảo vệ nội dung, mọi câu lọc phải `json_each(...)`, và **không** có
partial unique index cho "không trùng live".

**Đường lùi (không cần snapshot).** `0006` chỉ có `CREATE TABLE` + `CREATE INDEX`: không ghi đè dòng
nào, không nới ràng buộc nào, nên nó **không** nằm trong `SNAPSHOT_MIGRATIONS` (`src/db/mod.rs`) —
snapshot sẽ không bảo vệ thứ gì mà binary cũ đọc. Hai cách quay lại, tương đương nhau:

1. chạy lại image cũ: bảng `provider_model` bị bỏ qua, mọi route cũ chạy nguyên (đã kiểm:
   `tests/migrations_0006.rs::dropping_the_new_table_is_the_documented_way_back`);
2. `DROP TABLE provider_model;` nếu muốn dọn file — không mất dòng nào của bảng khác.

Không có down-migration (nhất quán với `0002`–`0005`).

## 5. `client_key`

| Cột | Kiểu | Ghi chú |
|---|---|---|
| `id` | INTEGER PK | |
| `key_id` | TEXT UNIQUE | 12 ký tự base32, phần công khai của `sk-lr-<key_id>_<secret>`; index → lookup O(log n) |
| `label` | TEXT | tên nội bộ ("laptop", "n8n") |
| `secret_hash` | TEXT | argon2id PHC của `<secret>`; plaintext chỉ trả 1 lần |
| `hint` | TEXT | 4 ký tự cuối để nhận diện trên UI |
| `auth_version` | INTEGER default 1 | revoke/rotate/sửa quyền → +1 → vô hiệu cache verify ngay |
| `quota_period` | TEXT `day\|month` | mặc định `month` |
| `quota_limit_micro_usd` | INTEGER NULL | NULL = không giới hạn |
| `warn_ratio_pct` | INTEGER 1..100 | mặc định 80 |
| `rpm_limit` | INTEGER NULL | NULL = không giới hạn |
| `expires_at`, `revoked_at` | INTEGER NULL | |
| `last_used_at` | INTEGER | cập nhật trong batch usage |
| `created_by` | FK → `admin_user` ON DELETE SET NULL | audit |
| `created_at`, `updated_at` | | |

Index: unique `key_id`; `ix_client_key_live(revoked_at) WHERE revoked_at IS NULL` (đếm/tra key đang hoạt động).
Định dạng key: `sk-lr-` (6) + `key_id` (12 base32) + `_` (1) + `secret` (32 byte random, base64url không padding = 43 ký tự) = **62 ký tự**. Entropy phần bí mật 256 bit.

## 6. `quota_window`

Một hàng / (key, kỳ). Tạo **lazy** bằng `INSERT … ON CONFLICT DO NOTHING` ở request đầu của kỳ → không cần cron reset.

| Cột | Kiểu | Ghi chú |
|---|---|---|
| `client_key_id` | INTEGER FK → `client_key(id)` ON DELETE CASCADE | PK phần 1 |
| `period_kind` | TEXT `day\|month` | PK phần 2 — ngày 1 đầu tháng, kỳ `day` và `month` cùng `period_start` |
| `period_start` | INTEGER | PK phần 3: 00:00 UTC của ngày/đầu tháng |
| `period_end` | INTEGER | exclusive; dùng để hiển thị "reset lúc …" |
| `used_micro_usd` | INTEGER ≥0 | tăng nguyên tử trong transaction ghi usage |
| `pending_micro_usd` | INTEGER ≥0 | reservation của request **đang bay** (admission đồng bộ trước khi gọi upstream) |
| `used_tokens`, `used_requests` | INTEGER | thống kê |
| `warned_at` | INTEGER NULL | đánh dấu đã cảnh báo ngưỡng (không spam) |
| `updated_at` | INTEGER | |

Index: PK composite (`WITHOUT ROWID` — bảng nhỏ, đọc theo key); `ix_quota_window_period_end(period_end)` cho báo cáo "kỳ nào sắp kết thúc".
Bất biến: `used_micro_usd = Σ usage_log.cost_micro_usd` của key trong kỳ (test QA kiểm chứng sau N request).

## 7. `usage_log` — append-only, 1 hàng / request

| Cột | Kiểu | Ghi chú |
|---|---|---|
| `id` | INTEGER PK AUTOINCREMENT | thứ tự ghi |
| `request_id` | TEXT UNIQUE | uuid v7, trả về header `x-request-id` → trace client ↔ log |
| `ts` | INTEGER | bắt đầu request |
| `client_key_id` | FK → `client_key` ON DELETE SET NULL | NULL nếu key bị xoá cứng (không xảy ra ở MVP) |
| `key_label` | TEXT | snapshot |
| `model_alias_id`, `alias` | FK + TEXT snapshot | alias NULL khi 404 model |
| `provider_id`, `provider_name`, `upstream_model` | snapshot | |
| `status_code` | INTEGER | status trả client |
| `outcome` | TEXT `ok\|upstream_error\|client_error\|client_closed\|internal_error` | |
| `stream` | INTEGER 0/1 | |
| `prompt_tokens`, `completion_tokens`, `cached_tokens`, `total_tokens` | INTEGER NULL, bound ≤ 1e8/2e8 | NULL khi `usage_source='missing'`; CHECK trong DDL chặn tràn |
| `price_in_snapshot`, `price_cached_in_snapshot`, `price_out_snapshot` | INTEGER | micro-USD/1M token tại thời điểm request |
| `cost_micro_usd` | INTEGER ≥0 | tính theo §7.1; clamp `i64::MAX` + log `error` nếu tràn (không panic). **Đây là giá alias × token**, số quota nội bộ dùng để chặn |
| `upstream_cost_micro_usd` | INTEGER NULL ≥0 (`0007`) | `usage.cost` do upstream báo (USD đã trừ balance; `0` khi còn trong hạn mức Go). NULL = upstream không báo. Không bao giờ cộng vào `cost_micro_usd` (§7.4) |
| `upstream_list_cost_micro_usd` | INTEGER NULL ≥0 (`0007`) | `usage.opencode.list_cost` — giá list của request |
| `upstream_allowance_micro_usd` | INTEGER NULL ≥0 (`0007`) | `usage.opencode.allowance` — USD request này ăn vào hạn mức tháng của gói |
| `upstream_billing_source` | TEXT NULL (`0007`) | `usage.opencode.billing_source` (`free\|balance\|go\|go-plus\|byok` hôm nay). Lưu **nguyên văn**: không `CHECK` danh sách giá trị, để một nguồn mới của upstream không làm hỏng INSERT |
| `latency_ms` | INTEGER | tổng thời gian |
| `ttft_ms` | INTEGER NULL | stream only |
| `usage_source` | TEXT `upstream\|missing` | minh bạch: số liệu có thật hay không |
| `error_code` | TEXT | mã lỗi của mình hoặc `error.code` upstream |
| `upstream_request_id` | TEXT | `x-request-id` của upstream nếu có |
| `provider_key_id` | FK → `provider_key` ON DELETE SET NULL (`0003`) | key đã phục vụ |
| `provider_key_hint` | TEXT (`0003`) | last4 snapshot — sống sót khi key bị archive/xoá |
| `model_alias_target_id` | FK → `model_alias_target` ON DELETE SET NULL (`0003`) | target đã phục vụ |
| `attempt_count` | INTEGER DEFAULT 1, CHECK 1..20 (`0003`) | số lần thử (T10) |
| `attempt_trail` | TEXT (`0003`) | JSON ≤8 entry; NULL khi `attempt_count = 1` |
| `created_at` | INTEGER | |

Index (đều DESC trên `ts` để dashboard lấy "mới nhất" rẻ):
- `ix_usage_ts(ts DESC)` — bảng usage toàn cục;
- `ix_usage_key_ts(client_key_id, ts DESC)` — lọc theo key;
- `ix_usage_alias_ts(alias, ts DESC)` — lọc theo alias;
- `ix_usage_outcome_ts(outcome, ts DESC)` — lọc lỗi.

Không lưu nội dung prompt/response (không có cột body, không log body) → không rò dữ liệu người dùng qua dashboard/log.

Retention: `setting.usage_retention_days` (mặc định 90). Job hằng ngày xoá theo lô `DELETE FROM usage_log WHERE ts < ? LIMIT 5000` lặp tới khi hết, để không giữ lock lâu.

### 7.1 Cách tính cost (implement đúng công thức này)

```text
prompt_uncached = max(prompt_tokens - COALESCE(cached_tokens, 0), 0)
cached          = COALESCE(cached_tokens, 0)
complete        = COALESCE(completion_tokens, 0)
price_cached_in = COALESCE(price_cached_in_micro_per_mtok, price_in_micro_per_mtok)  -- NULL = không giảm giá
cost_micro_usd  = ceil_div(prompt_uncached * price_in,        1_000_000)
                + ceil_div(cached          * price_cached_in,  1_000_000)
                + ceil_div(complete        * price_out,        1_000_000)
```
- **Mọi tham số token đều `COALESCE(..., 0)`** trước khi nhân — không có chỗ nào nhân thẳng một giá trị có thể NULL.
- `price_cached_in_micro_per_mtok = NULL` → cached tính theo `price_in` (không giảm giá); `= 0` → cached **miễn phí**. Hai nghĩa khác nhau, đừng để lẫn: mặc định cột là NULL.
- Dùng `i128` khi nhân rồi mới hạ về `i64` (tránh tràn: 10M token × 1e9 micro vẫn < i128).
- Làm tròn **lên** từng thành phần (ceil) → không bao giờ ra 0 với request có token > 0 (tránh "request miễn phí" do làm tròn), sai số tối đa 3 micro-USD/request.
- `cached_tokens` lấy từ `usage.prompt_tokens_details.cached_tokens` hoặc `usage.prompt_cache_hit_tokens` (DeepSeek) — field nào có trước dùng trước.
- Nếu provider trả `cached_tokens > prompt_tokens` (dữ liệu lạ) → clamp về `prompt_tokens` và log `warn`.

### 7.2 Nguồn usage

| Trường hợp | `usage_source` | token | cost |
|---|---|---|---|
| Non-stream, provider trả `usage` | `upstream` | đầy đủ | tính |
| Stream có `stream_options.include_usage` và chunk cuối có `usage` | `upstream` | đầy đủ | tính |
| **Client ngắt sau khi đã thấy `usage`** | `upstream` | đầy đủ | tính (không vứt usage đã có) |
| Stream không có usage, hoặc client ngắt **trước khi** có usage | `missing` | NULL | 0 |
| Lỗi trước khi có response | `missing` | NULL | 0 |

Dashboard hiển thị badge **"thiếu usage"** + đếm `requests_missing_usage` để người vận hành biết quota đang được đếm thiếu.

### 7.3 Batching

`usage::Writer` nhận `UsageRecord` và lệnh quota (`settle`/`release`) qua `tokio::sync::mpsc` (capacity 4096, `try_send`; đầy hoặc writer chết → ghi thẳng đồng bộ để không mất log/quota). Writer chạy tối đa `ROUTER_USAGE_FLUSH_MS` (250 ms) hoặc 200 record; batch có lệnh chờ ack (settle/release/flush/shutdown) được ghi **ngay lập tức**:
```text
BEGIN IMMEDIATE;
  INSERT INTO usage_log (...) VALUES (...);   -- batch records
  -- lệnh quota trong cùng batch, theo thứ tự tới:
  UPDATE quota_window SET used_micro_usd = used_micro_usd + ?, pending_micro_usd = MAX(pending_micro_usd - ?, 0),
                          used_tokens = used_tokens + ?, used_requests = used_requests + 1, updated_at = ?
   WHERE client_key_id = ? AND period_kind = ? AND period_start = ?;
  UPDATE client_key SET last_used_at = ? WHERE id = ?;
  UPDATE quota_window SET warned_at = ? WHERE ... AND warned_at IS NULL;
  -- release: UPDATE quota_window SET pending_micro_usd = MAX(pending_micro_usd - ?, 0), updated_at = ? WHERE ...;
COMMIT;
```
`quota::reserve` (admission, guard 429) vẫn là `BEGIN IMMEDIATE` **đồng bộ** trước khi gọi upstream và tạo `quota_window` lazily (`ON CONFLICT DO NOTHING`); row `quota_window` vì vậy luôn tồn tại trước khi settle/release vào batch.
- `pending_micro_usd` giảm bằng đúng `est_cost` đã giữ lúc admission; dùng `MAX(..., 0)` để không âm khi ước lượng lệch.
- Nếu crash giữa chừng: `pending` chỉ phình ra, **không** chặn oan quá 1 chu kỳ; job khởi động reconcile `pending = Σ est của request còn sống` (đơn giản: reset `pending = 0` khi boot vì request cũ đã chết).

> **Triển khai thực tế (HYP-492, thay note T4/HYP-308).** `quota::settle`, `quota::release`, `client_key.last_used_at` và `quota_window.warned_at` đi qua đúng hàng đợi của `proxy::usage::Writer` và commit trong **cùng** transaction `BEGIN IMMEDIATE` với `INSERT INTO usage_log` (§7.3 ở trên). Mỗi lệnh settle/release mang một `oneshot` ack; `WindowView` được đọc trong transaction sau UPDATE và chỉ gửi trả **sau khi COMMIT**, nên:
> - Non-stream: handler enqueue `INSERT usage_log` trước rồi `settle`, và **chờ ack sau commit** mới dựng header `x-quota-used-micro-usd` / `x-quota-warning` — header vẫn phản ánh đúng chi phí của chính request này; request kế tiếp đọc `used_micro_usd` đã commit nên guard 429 không lọt.
> - Stream: finaliser (task tách rời) ghi row rồi `settle` và cũng chờ ack; client ngắt giữa stream vẫn được charge.
> - Batch có settle/release **không chờ timer 250 ms** — writer flush ngay.
> - `quota::reserve` (admission/429) và `routing::keys::select` (con trỏ round-robin) vẫn đồng bộ trong `BEGIN IMMEDIATE`; `keys::record_success` bỏ hẳn UPDATE no-op khi key đã sạch (`cooldown_until IS NULL AND backoff_level = 0 AND consecutive_failures = 0`).
> - Hàng đợi đầy hoặc writer chết → settle/release/record chạy inline trong transaction riêng; nếu ack bị rơi, settle/release thử lại inline một lần.

### 7.4 Cost/allowance do upstream báo (`0007`, HYP-464)

Bốn cột `upstream_*` là **bản ghi lời khai của upstream**, không phải số ta tính. Bất biến:

- **NULL ≠ 0.** `usage.cost = 0` là một lời khai thật ("còn trong hạn mức Go, không trừ balance") và được
  lưu `0`; upstream **không** báo thì lưu NULL. Không suy ra từ giá alias, không mặc định 0.
- **Không cộng vào quota.** `quota::settle` và guard 429 vẫn chỉ đọc `cost_micro_usd` (quyết định đã chốt):
  hai số có thể lệch nhau và đó chính là thứ `/usage` cho đối chiếu.
- **Không rewrite response.** Router chỉ *đọc thêm* `usage` (non-stream: body đã buffer; stream: event cuối
  client tự yêu cầu bằng `stream_options.include_usage`). Byte gửi client không đổi.
- **Chuyển đổi tiền tệ một lần, không float.** JSON number USD → micro-USD bằng parser thập phân
  (`cost::parse_usd_micro`, `i128`, làm tròn nửa lên ở chữ số thập phân thứ 7). Giá trị âm, chuỗi, `null`,
  object, hay tràn `i64` → NULL: một khoản âm không phải bằng chứng để ghi.
- **Stream: khối billing cuối cùng không rỗng thắng.** Một `usage` event chỉ có token không xoá cost mà
  event trước đã báo.
- **Rollback:** `ALTER TABLE ADD COLUMN` thuần metadata, không dòng nào bị ghi đè → chạy lại binary cũ là
  đường lùi, nên `0007` **không** nằm trong `SNAPSHOT_MIGRATIONS` (cùng lý do `0006`).

> **Triển khai thực tế (T5, HYP-309) — cần CTO xác nhận.** Request `stream: true` không thể settle lúc trả header: chi phí chỉ biết khi event cuối tới. Vì vậy đường stream chạy: admission giữ reservation như thường → response header `x-quota-used-micro-usd` / `x-quota-warning` phản ánh cửa sổ **trước** request này (số liệu cửa sổ trước request này (header stream không thể biết chi phí cuối)) → khi stream kết thúc (hoặc client đóng, hoặc upstream lỗi) một task `finalize` **tách rời** gọi `quota::settle` + ghi `usage_log` (`stream=1`, `ttft_ms`). Hệ quả cần biết: (a) `quota_window.used_micro_usd` chỉ nhích sau khi stream đóng, nên hai stream song song cùng key có thể cùng lọt qua guard 429 nếu tổng vượt hạn mức — chấp nhận ở MVP vì `pending_micro_usd` vẫn giữ chỗ và chặn request **mới**; (b) `stream=1` nghĩa là **client yêu cầu stream**, kể cả khi upstream trả JSON lỗi (khi đó `usage_source='missing'`); (c) lỗi transport giữa stream → `outcome='upstream_error'`, client nhận kết nối bị cắt chứ không phải body kết thúc sạch.

## 8. `setting`

Khoá–giá trị đơn giản, sửa từ UI (`/settings`).

| Cột | Kiểu | Ghi chú |
|---|---|---|
| `key` | TEXT PK (`WITHOUT ROWID`) | whitelist trong code: `site_name`, `warn_ratio_default`, `usage_retention_days`, `bootstrap_completed`, `usage_retention_last_day` |
| `value` | TEXT | lưu dạng text, parse theo whitelist (không JSON tuỳ ý → tránh bề mặt lỗi) |
| `updated_at`, `updated_by` | INTEGER / FK | audit |

Seed: xem cuối `migrations/0001_init.sql`.

`usage_retention_last_day` là **dấu nội bộ của job dọn** (`YYYY-MM-DD` UTC của lần purge gần nhất), không hiện trên UI: nhờ nó mà retention chạy tối đa **một lần mỗi ngày UTC**, restart hay nhiều tick liên tiếp cũng không purge lặp. `/settings` xoá khoá này sau khi lưu `usage_retention_days` để giá trị mới áp dụng ngay trong ngày.

## 9. View `v_usage_daily`

Tổng hợp theo `(ngày UTC, client_key, alias)`: requests, prompt/completion/cached token, cost,
`requests_missing_usage`, `requests_failed`, `avg_latency_ms`, `avg_ttft_ms`. Dashboard dùng view này
cho bốn biểu đồ ngày (bảng thô 14 dòng vẫn nằm trong `<details>`); truy vấn chi tiết vẫn đi thẳng
`usage_log` với index `(ts DESC)`.

### 9.1 Ba số tiền, và vì sao view phải mang cả ba (`0008`)

Từ `0007` mỗi row `usage_log` có thể mang **ba** số tiền, trả lời ba câu hỏi khác nhau:

| Cột | Là gì | Ai dùng |
|---|---|---|
| `upstream_cost_micro_usd` | số upstream báo **đã trừ balance** (`usage.cost`) | đối chiếu tiền thật |
| `upstream_list_cost_micro_usd` | **giá list** pay-per-token của cùng request (`opencode.list_cost`) | đối chiếu giá |
| `cost_micro_usd` | **router tự tính**: giá alias × token (snapshot lúc request) | quota, chặn 429 |

`0008` thêm ba cột `SUM` (không `COALESCE`) của số upstream vào view, cộng
`requests_upstream_reported` và sáu `requests_billing_*` (`free`, `balance`, `go`, `go-plus`, `byok`,
`other`). Mười cột mới **append vào cuối**; mười hai cột của `0001` giữ nguyên tên và thứ tự
(`tests/migrations_0008.rs` khoá bất biến này).

**NULL ≠ 0, và đó là toàn bộ lý do có migration này.** OpenCode Go còn trong hạn mức gói trả
`usage.cost = 0`: đó là **số thật** — request không bị trừ đồng nào — nhưng giá list của chính request
đó vẫn khác 0. Dashboard trước `0008` chỉ có một số `cost_micro_usd` cộng sẵn nên không thể hiện được
sự khác nhau này, và một `0` không nhãn bị đọc thành "router không tính được chi phí". Sau `0008`:

- `SUM` bỏ qua NULL và trả **NULL** khi *mọi* row của nhóm là NULL → upstream không báo gì ⇒ dashboard
  in `—`. Đây **không** phải "request miễn phí".
- `SUM` trả **0** khi có ít nhất một row báo 0 → dashboard in `0.000000`. Đây là câu trả lời thật.
- `requests_upstream_reported` là mẫu số của "upstream báo cho bao nhiêu request", để một thẻ `—`
  không bị hiểu là lỗi.

Một nguồn billing mới của upstream (chuỗi lạ) rơi vào `requests_billing_other` thay vì biến mất:
view chỉ đếm, không lọc (`0007` cố ý không `CHECK` danh sách giá trị).

**Đường lùi:** `0008` chỉ `DROP VIEW` + `CREATE VIEW` trong cùng transaction — không đọc/ghi lại một
row `usage_log` nào, không có dữ liệu riêng để mất, nên **không** nằm trong `SNAPSHOT_MIGRATIONS`.
Rollback = chạy lại image cũ (nó không đọc cột mới) hoặc chạy lại định nghĩa view của `0001`.

## 10. Toàn vẹn & vận hành

- `PRAGMA foreign_keys=ON` bắt buộc mỗi connection (sqlx: `after_connect`).
- **Trigger:** `updated_at` **không** có trigger — repository set bằng `now_ms()`, dễ test hơn. Nhưng
  schema **có** 9 trigger, tất cả để cưỡng chế bất biến B1/B2/B3 ở §3 (xem bảng ngay dưới). Đừng đọc
  câu này thành "DB không có trigger".
- Backup: `VACUUM INTO '/data/backup-<ts>.db'` hằng ngày (job trong process, giữ 7 bản) — an toàn với WAL, không cần dừng service.
- Rotate `ROUTER_MASTER_KEY`: thêm key mới dạng `v1:<id>:…` ở v1.1 (`api_key_cipher` đã có prefix version nên đổi format là tương thích tiến); lệnh `router reencrypt` đọc/ghi lại toàn bộ provider. Trước v1.1: rotate = nhập lại upstream key qua UI (giá trị cũ không đọc được nếu mất khoá).
- Ước lượng dung lượng: 1 request ≈ 180 byte → 1 triệu request ≈ 180 MB; retention 90 ngày giữ DB ở mức vài trăm MB với tải cá nhân/tổ chức nhỏ.

### 10.1 Danh sách trigger hiện có (9, do `0003`)

`grep -c '^CREATE TRIGGER' migrations/0003_provider_keys.sql` → 9. Bất biến mà mỗi cái giữ: bảng ở §3
(B1/B2/B3).

| Trigger | Loại | Bất biến |
|---|---|---|
| `provider_no_inline_key_ins` | BEFORE INSERT ON `provider` | B2 |
| `provider_no_inline_key_upd` | BEFORE UPDATE ON `provider` | B2 |
| `provider_key_insert_guard` | BEFORE INSERT ON `provider_key` | B1 (provider `none` không được có key live) |
| `provider_key_keep_one_live_upd` | BEFORE UPDATE OF `enabled, archived_at` ON `provider_key` | B1 (bearer phải còn ≥1 key live) |
| `provider_key_keep_one_live_del` | BEFORE DELETE ON `provider_key` | B1 (cùng luật, cho đường xoá) |
| `provider_bearer_needs_key` | BEFORE UPDATE OF `auth_kind` ON `provider` | B1 (`none → bearer` cần key) |
| `model_alias_mirror_ins` | AFTER INSERT ON `model_alias_target` | B3 |
| `model_alias_mirror_upd` | AFTER UPDATE OF `provider_id, upstream_model, priority, price_*, context_window, archived_at` ON `model_alias_target` | B3 |
| `model_alias_mirror_del` | AFTER DELETE ON `model_alias_target` | B3 |

Vì sao 9 chứ không phải 8 như spec §7.3: SQLite không có trigger `FOR EACH STATEMENT`, nên
`provider_key_keep_one_live` phải tách thành `_upd` + `_del` mới chặn được cả hai đường. Nội dung
bảo vệ không đổi.

### 10.2 Snapshot trước `0003` và `0004` — đường lùi bắt buộc

`0003` **di chuyển dữ liệu** (key rời `provider` sang `provider_key`, rồi `provider.api_key_*` bị xoá
về rỗng) nên nó là migration đầu tiên mà **rollback không thể chỉ là đổi image**: binary cũ đọc
`api_key_cipher = ''` và boot fail bằng `migration 3 was previously applied but is missing in the
resolved migrations`.

`0004` cùng loại: nó gộp row `provider` và re-point mọi bảng con, nên cũng không có đường "chỉ đổi image".

Vì vậy trước khi áp một migration đang chờ trong `SNAPSHOT_MIGRATIONS` (`src/db/mod.rs`,
hiện là `[3, 4, 5]`) app tự chạy `VACUUM INTO` tạo:

```
<db_dir>/backup/pre-migrate-0003-<YYYYMMDDTHHMMSS>.db      # container: /data/backup/…
<db_dir>/backup/pre-migrate-0004-<YYYYMMDDTHHMMSS>.db      # cùng lần boot đó, nếu cả hai đang chờ
```

- Chỉ tạo khi migration đó **đang chờ** áp: volume mới tinh (chưa có `_sqlx_migrations`) bỏ qua, DB đã
  migrate boot lại cũng bỏ qua. Một lần migrate = một file.
- Giữ **2** bản gần nhất của **mỗi** version (`SNAPSHOTS_KEPT`); bản cũ hơn bị xoá khi tạo bản mới.
- Ghi snapshot fail ⇒ **dừng boot**, không migrate: thà không chạy còn hơn chạy mà không có đường lùi.
- `VACUUM INTO` là cách copy nhất quán duy nhất khi DB đang chạy WAL (copy file thường mất WAL).

Đường lùi: `docker compose down` → chép `pre-migrate-<version>-<ts>.db` đè `data/router.db` (xoá kèm
`router.db-wal` / `router.db-shm`) → chạy image `sha-*` cũ. Bản snapshot là dữ liệu **trước** migration
đó, nên key cũ giải mã được bằng binary cũ; mọi thay đổi phát sinh sau lần migrate đó mất. Không có
down-migration (`docs/routing.md §7.4`). Lệnh cụ thể: `README.md` → *Rollback*.

Với `0004` cụ thể: snapshot `pre-migrate-0004-*` là DB **trước** khi gộp, tức còn đủ 2 row `openrouter`
với tên cũ và mọi key/alias/usage nguyên trạng (đã kiểm: `tests/migrations_0004.rs`,
`a_pre_migration_snapshot_restores_the_exact_previous_state`). Restore xong phải chạy image cũ, **không**
phải image mới — image mới sẽ áp lại `0004` ngay khi boot. Giới hạn: request phục vụ trong khoảng
từ lúc snapshot tới lúc restore **mất** (kể cả `usage_log` và quota đã settle của chúng); muốn giữ thì
export `/usage` CSV trước khi restore, cách đó chỉ cứu được log, không cứu quota.

