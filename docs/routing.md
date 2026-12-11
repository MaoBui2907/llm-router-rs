# Routing — key pool theo provider + target pool theo alias

Trạng thái: **spec chốt kỹ thuật (CTO), chờ user/CEO duyệt** · Ngày: 04/12/2026 · Issue: HYP-352

Tài liệu liên quan: `docs/schema.md` (DDL hiện hành), `docs/api.md` (§1 retry, §3 mã lỗi),
`docs/providers.md` (§4 auth), `docs/tasks.md` (T8–T12), `docs/ui.md` (token/layout — **không sửa**
trong issue này, xem §11).

Issue này **chỉ là spec**: không sửa `src/`, không thêm `migrations/`. DDL dưới đây là bản nháp để
Engineer đưa vào `migrations/0003_*.sql` ở T8, có test migration riêng.

## 1. Yêu cầu gốc và ba câu hỏi đã chốt

Yêu cầu (user Mao Bui, comment 04/12/2026):

> 1 provider nhiều key; tạo alias thì trỏ đến nhiều provider chứ không phụ thuộc vào key; alias cũng có
> cơ chế gọi round-robin hoặc fallback tuần tự; user gọi alias → gọi provider → provider route đến key
> tuỳ strategy. Có sắp xếp thứ tự key trong provider và provider trong alias. Đọc code 9router để lấy
> cái hay.

Ba câu hỏi treo ở mô tả issue:

| # | Câu hỏi | Chốt | Căn cứ |
|---|---|---|---|
| Q1 | "Giống 9router" tới đâu — có được đọc code 9router? | **Được đọc code 9router để học hành vi; KHÔNG copy code** | User yêu cầu đọc rõ ràng (04/12), ghi đè ràng buộc cũ "không đọc 9Router" trong project description. 9router là **MIT** (`decolua/9router/LICENSE` dòng 1–3) nên đọc hợp lệ. Ta viết lại bằng Rust theo **hành vi**, không port mã JS, không thêm dependency `node`/9router |
| Q2 | Fallback theo alias hay theo provider? | **Hai tầng độc lập**: alias → danh sách target `(provider, upstream_model)` có thứ tự + strategy; provider → danh sách key có thứ tự + strategy | User chốt nguyên văn "alias ... trỏ đến nhiều provider ... provider thì route đến key tuỳ strategy". Khớp shape của 9router: `combos.models[]` (`open-sse/services/combo.js:231` `getRotatedModels`) là tầng alias, `providerConnections.priority` (`src/lib/db/schema.js:41`) là tầng key |
| Q3 | Retry có tính tiền/latency nhiều lần không? | **1 hàng `usage_log` / request khách** (bất biến quota giữ nguyên) + `attempt_count` + `attempt_trail` JSON (≤8 entry). Lần thử thất bại **không** tính cost, **không** trừ quota | Bất biến `quota_window.used_micro_usd = Σ usage_log.cost_micro_usd` (`docs/schema.md §6`) chỉ giữ được nếu 1 request = 1 hàng. Lần thất bại (401/402/403/404/429/5xx/connect) không sinh completion nên upstream không tính token; chi tiết + rủi ro ở §8 |

## 2. Mô hình 3 tầng

```
client  --model="ds-flash"-->  ALIAS (model_alias)
                                 │  target_strategy: fallback | round_robin
                                 │  sticky_limit (số request giữ 1 target khi round_robin)
                                 ▼  danh sách target, thứ tự (priority, id)
                             TARGET (model_alias_target)  = (provider, upstream_model, giá)
                                 │  kế thừa key_strategy của provider
                                 ▼  danh sách key, thứ tự (priority, id)
                              KEY (provider_key)  = 1 upstream credential
                                 │  cooldown_until / backoff_level / last_used_at
                                 ▼
              upstream  {base_url}/chat/completions   (plane=llm)
                        {base_url}/systemone          (plane=decision)
```

Thuật ngữ dùng trong toàn bộ tài liệu:

| Thuật ngữ | Nghĩa |
|---|---|
| **alias** | Chuỗi client gửi ở `body.model`. Unique trong các hàng live **theo `(alias, plane)`** từ `0005` — hai alias cùng tên khác plane là hợp lệ |
| **plane** | Mặt phẳng của alias: `llm` (`/v1/chat/completions`) hoặc `decision` (`/v1/systemone`, stage 2). Alias chỉ trỏ provider phục vụ đúng plane đó (`0005`). Plane là **dữ liệu đã lưu**, không suy ra từ route — nhờ vậy một request chéo plane bị từ chối (`400 plane_mismatch`) thay vì âm thầm đi sai đường |
| **target** | Một cặp `(provider, upstream_model)` + giá riêng, thuộc 1 alias |
| **key** | Một upstream credential thuộc 1 provider (key pool) |
| **attempt** | Một lần gọi HTTP tới `(target, key)`. Một request khách = 1..`ROUTER_MAX_ATTEMPTS` attempt |
| **cooldown** | Khoảng thời gian một key bị loại khỏi vòng chọn sau lỗi; hết hạn tự quay lại, không cần admin bật tay |

Bất biến cốt lõi:

- **B1** — `provider.auth_kind='bearer'` ⇔ provider có **≥1** `provider_key` live & enabled.
  `auth_kind='none'` ⇔ **0** hàng `provider_key` live.
- **B2** — Provider **không** còn giữ key. `provider.api_key_cipher/_last4/_fingerprint` bị **xoá rỗng**
  ở `0003` và bị trigger cấm ghi lại (xem §7.3).
- **B3** — Alias có ≥1 target live trước khi được bật. Mirror `model_alias.provider_id/upstream_model/
  price_*` luôn bằng target live có `(priority, id)` nhỏ nhất — do trigger giữ, không do code.
- **B4** — 1 request khách = 1 hàng `usage_log` = 1 lần trừ quota; `attempt_count ≥ 2` chỉ là chẩn đoán.

## 3. Tầng alias — chọn target

`model_alias.target_strategy`:

| Strategy | Thứ tự thử | Ghi chú |
|---|---|---|
| `fallback` *(mặc định)* | luôn bắt đầu từ target `(priority, id)` nhỏ nhất, đi tăng dần | "thứ tự fallback" user yêu cầu; ổn định, dễ đoán, tốt cho prompt cache |
| `round_robin` | bắt đầu tại `rotation_cursor`, đi vòng theo cùng thứ tự | `sticky_limit` request liên tiếp ở cùng 1 target rồi mới nhảy; cursor bền trong DB nên restart không mất công bằng |

- `rotation_cursor`, `rotation_served` nằm trên hàng `model_alias`, cập nhật bằng **một** câu
  `UPDATE … RETURNING` (SQLite ≥ 3.35) để đọc–sửa–ghi là nguyên tử, không cần mutex in-process.
  Đây là điểm sửa so với 9router: `comboRotationState` là `Map` trong RAM (`open-sse/services/combo.js:111`)
  → restart là mất, nhiều process là lệch. Ta giữ state trong DB (1 hàng nhỏ, ghi 1 lần/request).
- `sticky_limit` mặc định **1** (round-robin thuần). Đặt >1 khi client gửi cùng prefix liên tục và
  muốn giữ prompt-cache: đổi target = mất cache hit của provider cũ.
- Mọi target đều được thử **tối đa một lần** trong một request. Hết target ⇒ trả lỗi cuối cùng (§6).
- Target bị `enabled=0`/`archived_at` hoặc provider `enabled=0`/archived ⇒ **bỏ qua, không tính là
  attempt** (không gọi upstream, không cooldown). Nếu **không còn** target nào dùng được ⇒ `403
  provider_disabled` như hiện tại (`src/proxy/mod.rs:274-296`).

### 3.1 Model phải active mới gán được vào target (HYP-429/T3)

`provider_model` (`0006`) là nguồn sự thật duy nhất cho "provider này đang bật model nào". Alias
form và API admin cùng đọc nó:

- Form alias chỉ liệt kê model `archived_at IS NULL AND enabled = 1` của **provider đang chọn** trong
  form đó; đổi provider thì danh sách model lọc lại (`data-model-select`). Model đang gắn vào target mà
  bị tắt/gỡ vẫn hiện thành option riêng (đánh dấu *không còn active*) để form không tự đổi model.
- Server chặn ở `create`/`update` alias và `add`/`update` target: `upstream_model` phải là cặp
  `(provider_id, upstream_model)` đang live **và** `enabled` ⇒ nếu không thì `400` kèm tên model, không
  đoán model thay operator. UI chỉ là gợi ý; đây mới là cổng.
- **Alias đang chạy không bị sửa ngầm.** Gỡ/tắt một model **không** xoá, không đổi `upstream_model`,
  không đổi giá của target nào. Alias là snapshot sống: đổi ngầm sẽ đổi giá và định tuyến của traffic
  đang chạy. Target đó vẫn phục vụ bình thường và form hiện cảnh báo *model chưa active*; admin tự
  quyết định đổi sang model đang active. Lý do duy nhất được phép giữ cặp không còn active là **giữ
  nguyên cặp đã lưu** (sửa giá, sticky_limit… vẫn được) — chọn cặp **mới** thì phải active.
- **Đường lùi cho provider chưa khai báo:** provider chưa có hàng nào trong `provider_model` (tạo
  trước HYP-429) vẫn nhận `upstream_model` tự do như cũ — không có migration dữ liệu nào biến hàng
  nghìn alias đang chạy thành không hợp lệ. Ngay khi admin active model đầu tiên trong dialog Models,
  danh sách đó thành cổng; gỡ nốt model cuối **không** mở lại free-text (đã khai báo = "không model
  nào active" là quyết định, không phải thiếu thông tin).

## 4. Tầng provider — chọn key

`provider.key_strategy` (mỗi provider một lựa chọn, mặc định `fill_first`):

| Strategy | Chọn key | State dùng |
|---|---|---|
| `fill_first` *(mặc định)* | key live, enabled, **không cooldown**, `(priority, id)` nhỏ nhất | chỉ `cooldown_until` |
| `round_robin` | key live, enabled, **không cooldown**, `last_used_at` cũ nhất (NULL trước), hoà → `priority` | `last_used_at`, `consecutive_use_count` |

- `round_robin` giữ `sticky_limit` (`provider.key_sticky_limit`, mặc định **3**, cùng mặc định với
  9router `settingsRepo.js:14` `stickyRoundRobinLimit: 3`): giữ key vừa dùng khi
  `consecutive_use_count < sticky_limit`, hết mức thì nhảy sang key `last_used_at` cũ nhất.
- Đọc + ghi state trong **một** transaction `BEGIN IMMEDIATE` ngắn (chỉ 1 `SELECT` + 1 `UPDATE` trên
  vài hàng): SQLite serialize writer nên hai request song song không chọn cùng một key rồi cùng nhảy —
  đây là điều 9router phải giải bằng `selectionMutex` in-process (`src/sse/services/auth.js:10`).
  Ghi state vào DB cũng làm round-robin đúng sau restart.
- Thứ tự key do admin đặt bằng `priority` (UI nút lên/xuống ghi lại dãy 0,10,20… trong 1 transaction).
  Không unique index trên `priority` để đổi chỗ không cần giá trị tạm; hoà thì tie-break `id`.
- Hết key dùng được trong provider (tất cả cooldown/hết hạn/không enabled) ⇒ coi như **target này lỗi**
  ⇒ sang target kế tiếp. Không gọi upstream.
- Provider `auth_kind='none'` không có key: gọi upstream **không** kèm `Authorization`, và "chọn key"
  là no-op — vẫn đúng 1 attempt.

## 5. Phân loại lỗi và cooldown

Nguồn tham chiếu hành vi: `open-sse/config/errorConfig.js` (`ERROR_RULES`, `BACKOFF_CONFIG`) và
`open-sse/services/accountFallback.js` (`shouldFallback` vs `requestScoped`). Ta giữ **phân biệt hai
câu hỏi** đó vì nó là điểm hay nhất của 9router: *key có lỗi không?* khác với *request này có đi được ở
target này không?*.

| Class | Điều kiện | Cooldown key | Thử key kế tiếp? | Sang target kế tiếp? |
|---|---|---|---|---|
| `key_invalid` | 401 | 600 s | có | có |
| `key_forbidden` | 402; 403 **có body là JSON lỗi của provider** (key bị chặn thật) | 600 s (402: 1800 s) | có | có |
| `key_rate_limited` | 429 | `2 s × 2^(level-1)`, trần 300 s; có `Retry-After` thì dùng, trần 1800 s; `backoff_level` +1, trần 15 | có | có |
| `model_unsupported` | 404, 406 | **không** (key khoẻ, mapping sai) | **không** — cùng provider + model sẽ lỗi y hệt | có |
| `request_invalid` | 400, 413, 415, 422 | **không** | **không** | có (chỉ khi còn target + còn budget) |
| `upstream_fault` | 500, 502, 503, 504; **403 mà body không phải JSON lỗi của provider** (WAF/Cloudflare, ví dụ `error code: 1010`) | 60 s; 403 edge: **không** (key không liên quan) | có | có |
| `connect_failed` | TCP/TLS/DNS chưa xong | 30 s | có | có |
| `aborted` | timeout, read error giữa chừng, stream đứt | **không** | **không** | **không** — trả lỗi cho client |
| `config` | key không giải mã được / header tĩnh hỏng | 3600 s + `consecutive_failures` (UI báo admin) | có | có |

Quy tắc an toàn (ràng buộc cứng, test bắt buộc — xem §6 và `docs/api.md §1`):

- **403 chỉ khoá key khi provider tự nói key bị chặn.** `classify::classify_response` tách 403 có body JSON
  lỗi của provider (`key_forbidden`, 600 s) khỏi 403 của edge/WAF (`upstream_fault`, không cooldown): một
  client lạ `User-Agent` từng bị Cloudflare trả 403 và khoá key duy nhất 600 s, khiến **mọi** client nhận
  `429 all_keys_cooling` (HYP-450).
- **Upstream chỉ thấy `User-Agent` của router** (`rs-router/<version>`), không bao giờ UA do client đặt:
  edge provider chặn theo dấu vân tay UA, nên UA của một SDK không được phép làm hỏng provider cho người khác.

- **Không retry khi không chứng minh được upstream chưa xử lý.** Trả lời HTTP ≥ 400, hoặc connect
  chưa xong ⇒ chưa có completion ⇒ retry không double-charge. **Timeout và lỗi đọc giữa chừng** thì
  *không* chứng minh được ⇒ không retry (giữ nguyên quyết định 14 của `docs/spec.md §9`; quyết định này
  được nới đúng một mức ở §5.1).
- **Không retry sau byte đầu tiên đã tới client.** Với SSE: attempt "committed" ngay khi ta bắt đầu
  forward frame đầu; từ đó lỗi chỉ đóng kết nối + ghi `outcome='upstream_error'`. Với buffered: commit
  là lúc ghi response.
- **Không thử lại cùng cặp `(target, key)`** trong một request (kể cả `connect_failed` — lần trước đã
  thử đúng cặp đó rồi; khác với hiện tại `src/proxy/mod.rs:887` retry cùng provider 1 lần).
- **Trần số attempt**: `ROUTER_MAX_ATTEMPTS` (mặc định **5**), và `ROUTER_RETRY_DEADLINE_MS` (mặc định
  **60000**) tính từ lúc nhận request — hết hạn thì dừng, trả lỗi cuối. Hai biến này chỉ nêu **tên**;
  giá trị nạp từ env như các biến khác (`docs/spec.md §2`).
- `Retry-After` của upstream chỉ ảnh hưởng **cooldown của key**, không bắt client chờ.

### 5.1 Nới quyết định 14 trong đúng một phạm vi

`docs/spec.md §9` quyết định 14 cấm retry vì "timeout không chứng minh upstream chưa xử lý". Spec này
giữ nguyên tinh thần đó và chỉ cho retry khi **có bằng chứng ngược lại**:

| Bằng chứng | Cho retry? |
|---|---|
| Connect/TLS/DNS chưa xong (request chưa gửi) | có |
| Upstream trả 401/402/403/404/406/429 (từ chối trước khi sinh completion) | có |
| Upstream trả 400/413/415/422 (validate body) | có |
| Upstream trả 5xx | có — **lý do**: đã có response, provider không sinh completion; 9router cũng retry nhóm này. Rủi ro provider tính tiền cho 5xx được ghi ở §12 |
| Timeout / đọc lỗi sau khi đã gửi request | **không** |
| Bất kỳ lỗi sau byte đầu tới client | **không** |

Đây là thay đổi **có chủ ý** so với hiện trạng (`docs/api.md §1`: "Retry: không retry"), nên
`docs/api.md` được sửa trong cùng PR này (§11). Nếu user muốn bảo thủ hơn, chỉ cần đặt
`ROUTER_MAX_ATTEMPTS=1` — mọi đường retry tắt, hành vi về đúng như hiện tại.

## 6. Trình tự một request (thuật toán)

```
1. auth client key → quota admission (reserve; est = max price_out của các target live)  [không đổi]
2. targets = live targets của alias, theo (priority, id)
   nếu target_strategy = round_robin: xoay vòng danh sách theo (rotation_cursor, sticky)
3. attempts = []            # trail
   for target in targets:                      # tối đa 1 lần/target
     for key in select_keys(target):           # §4, tối đa 1 lần/key
        nếu attempts ≥ ROUTER_MAX_ATTEMPTS hoặc quá ROUTER_RETRY_DEADLINE_MS → break 2
        gọi upstream (body nguyên văn, timeout riêng từng attempt)
        nếu 2xx → commit: stream/buffered, settle quota bằng giá của **target thắng**
        classify lỗi (§5) → ghi cooldown cho key, push attempt vào trail
        nếu class ∈ {aborted} → trả lỗi ngay
        nếu class = model_unsupported → break  (sang target kế, bỏ key còn lại)
4. hết đường → trả mã lỗi cuối cùng (§6.1), release reservation, ghi usage_log outcome tương ứng
```

### 6.1 Ánh xạ khi hết đường

| Tình huống | Trả client | `usage_log.outcome` | `error_code` |
|---|---|---|---|
| Không có target live | `403 provider_disabled` (giữ nguyên hiện tại) | `client_error` | `provider_disabled` |
| Tất cả key của tất cả target đang cooldown (không attempt nào chạm upstream) | `429` + `retry-after` = cooldown gần nhất hết hạn | `upstream_error` | `all_keys_cooling` |
| Attempt cuối là 429 | giữ `429` + truyền `retry-after` nhỏ nhất của lần đó | `upstream_error` | `rate_limit_exceeded` |
| Attempt cuối là connect/timeout | `502` (connect) / `504` (timeout) | `upstream_error` | `upstream_unavailable` / `upstream_timeout` |
| Attempt cuối là 4xx | pass-through status + body upstream như hiện tại | `upstream_error` | `upstream.error.code` |
| Attempt cuối là 5xx không phải JSON | `502` như hiện tại (`src/proxy/mod.rs:923-935`) | `upstream_error` | `upstream_unavailable` |

Khi hết đường, `usage_log` ghi target/key của **attempt cuối** (để đối soát), `attempt_count = N`.

## 7. Schema — nháp `migrations/0003_provider_keys.sql`

Nguyên tắc đã học từ `0002` (đo thực tế, xem comment đầu file đó): **không rebuild bảng** trong
transaction của sqlx; chỉ `CREATE TABLE`, `ALTER TABLE ADD COLUMN` (DEFAULT hằng), `INSERT … SELECT`,
`DROP TRIGGER`, `CREATE TRIGGER`. Bản nháp dưới đây giữ đúng nguyên tắc đó.

### 7.1 Ba bảng mới

```sql
CREATE TABLE provider_key (
    id                    INTEGER PRIMARY KEY AUTOINCREMENT,
    uid                   TEXT    NOT NULL UNIQUE,   -- uuid v7 app-side; chủ AAD cho key tạo sau 0003
    provider_id           INTEGER NOT NULL REFERENCES provider(id) ON DELETE CASCADE,
    label                 TEXT    NOT NULL,          -- "personal", "team", "key #2" — do admin đặt
    api_key_cipher        TEXT    NOT NULL,          -- v1:base64(nonce12‖ct‖tag16)
    api_key_last4         TEXT    NOT NULL,
    api_key_fingerprint   TEXT    NOT NULL,          -- blake3(plaintext) hex
    aad_kind              TEXT    NOT NULL DEFAULT 'provider_key_uid'
        CHECK (aad_kind IN ('provider_uid','provider_key_uid')),
    priority              INTEGER NOT NULL DEFAULT 0,
    enabled               INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0,1)),
    last_used_at          INTEGER,
    consecutive_use_count INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_use_count >= 0),
    cooldown_until        INTEGER,                   -- NULL = đang dùng được
    backoff_level         INTEGER NOT NULL DEFAULT 0 CHECK (backoff_level BETWEEN 0 AND 15),
    consecutive_failures  INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_failures >= 0),
    last_error_code       TEXT,
    last_error_at         INTEGER,
    archived_at           INTEGER,
    created_at            INTEGER NOT NULL,
    updated_at            INTEGER NOT NULL
);
CREATE UNIQUE INDEX ux_provider_key_fingerprint
    ON provider_key(provider_id, api_key_fingerprint) WHERE archived_at IS NULL;  -- chặn nạp trùng key
CREATE INDEX ix_provider_key_pool
    ON provider_key(provider_id, enabled, archived_at);

CREATE TABLE model_alias_target (
    id                            INTEGER PRIMARY KEY AUTOINCREMENT,
    model_alias_id                INTEGER NOT NULL REFERENCES model_alias(id) ON DELETE CASCADE,
    provider_id                   INTEGER NOT NULL REFERENCES provider(id) ON DELETE RESTRICT,
    upstream_model                TEXT    NOT NULL,
    priority                      INTEGER NOT NULL DEFAULT 0,
    price_in_micro_per_mtok       INTEGER NOT NULL CHECK (price_in_micro_per_mtok  BETWEEN 0 AND 1000000000),
    price_cached_in_micro_per_mtok INTEGER CHECK (price_cached_in_micro_per_mtok BETWEEN 0 AND 1000000000),
    price_out_micro_per_mtok      INTEGER NOT NULL CHECK (price_out_micro_per_mtok BETWEEN 0 AND 1000000000),
    context_window                INTEGER,
    enabled                       INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0,1)),
    archived_at                   INTEGER,
    last_error_code               TEXT,              -- chỉ để UI hiện "mapping này đang lỗi gì"
    last_error_at                 INTEGER,
    created_at                    INTEGER NOT NULL,
    updated_at                    INTEGER NOT NULL
);
CREATE INDEX ix_mat_alias    ON model_alias_target(model_alias_id, enabled, archived_at);
CREATE INDEX ix_mat_provider ON model_alias_target(provider_id);
CREATE UNIQUE INDEX ux_mat_triple
    ON model_alias_target(model_alias_id, provider_id, upstream_model) WHERE archived_at IS NULL;
```

`aad_kind` là chỗ **bắt buộc** phải có: `provider_key.api_key_cipher` của hàng copy từ `provider` được
mã hoá với AAD `<provider_uid>|api_key` (`src/crypto/mod.rs:60`), còn key mới dùng
`<provider_key_uid>|api_key`. Migration thuần SQL **không** giải mã được (không có master key), nên
không thể re-seal trong migration. Ghi lại AAD đã dùng là cách duy nhất vừa an toàn vừa không cần
bước "chạy app để migrate". `src/crypto/mod.rs` thêm hàm `aad_key(kind, uid)`; hàng
`aad_kind='provider_uid'` chỉ đọc được, khi admin **nhập lại key** thì re-seal sang `provider_key_uid`
(và đổi `aad_kind`) — tự nâng cấp theo nhu cầu, không cần job.

### 7.2 Cột thêm vào bảng hiện có (`ALTER TABLE ADD COLUMN`, O(1))

```sql
ALTER TABLE provider ADD COLUMN key_strategy      TEXT    NOT NULL DEFAULT 'fill_first'
    CHECK (key_strategy IN ('fill_first','round_robin'));
ALTER TABLE provider ADD COLUMN key_sticky_limit  INTEGER NOT NULL DEFAULT 3
    CHECK (key_sticky_limit BETWEEN 1 AND 100);

ALTER TABLE model_alias ADD COLUMN target_strategy TEXT NOT NULL DEFAULT 'fallback'
    CHECK (target_strategy IN ('fallback','round_robin'));
ALTER TABLE model_alias ADD COLUMN sticky_limit    INTEGER NOT NULL DEFAULT 1
    CHECK (sticky_limit BETWEEN 1 AND 100);
ALTER TABLE model_alias ADD COLUMN rotation_cursor INTEGER NOT NULL DEFAULT 0;
ALTER TABLE model_alias ADD COLUMN rotation_served INTEGER NOT NULL DEFAULT 0;

ALTER TABLE usage_log ADD COLUMN provider_key_id        INTEGER REFERENCES provider_key(id) ON DELETE SET NULL;
ALTER TABLE usage_log ADD COLUMN provider_key_hint      TEXT;      -- last4 snapshot, sống sót khi key bị archive
ALTER TABLE usage_log ADD COLUMN model_alias_target_id  INTEGER REFERENCES model_alias_target(id) ON DELETE SET NULL;
ALTER TABLE usage_log ADD COLUMN attempt_count          INTEGER NOT NULL DEFAULT 1
    CHECK (attempt_count BETWEEN 1 AND 20);
ALTER TABLE usage_log ADD COLUMN attempt_trail          TEXT;      -- JSON ≤8 entry; NULL khi attempt_count = 1
```

`usage_log.attempt_trail` shape (chỉ lần **thất bại**, không chứa body/header/key):

```json
[{"n":1,"target_id":7,"provider":"deepseek","key_hint":"a1b2","model":"deepseek-chat",
  "status":429,"class":"key_rate_limited","latency_ms":134,"cooldown_ms":4000}]
```

### 7.3 Backfill + trigger (giữ bất biến ở tầng DB)

```sql
-- (a) bỏ trigger của 0002: bất biến "bearer ⇒ 3 cột key khác rỗng" không còn đúng
DROP TRIGGER provider_auth_kind_ins;
DROP TRIGGER provider_auth_kind_upd;

-- (b) mỗi provider bearer hiện có → đúng 1 key, AAD cũ, priority 0
INSERT INTO provider_key (uid, provider_id, label, api_key_cipher, api_key_last4,
                          api_key_fingerprint, aad_kind, priority, enabled, created_at, updated_at)
SELECT 'legacy-' || p.id, p.id, 'default', p.api_key_cipher, p.api_key_last4,
       p.api_key_fingerprint, 'provider_uid', 0, 1, p.created_at, p.updated_at
  FROM provider p
 WHERE p.auth_kind = 'bearer' AND p.api_key_cipher <> '';

-- (c) key chỉ nằm ở provider_key (B2) — chuỗi rỗng, KHÔNG NULL (cột NOT NULL, không rebuild)
UPDATE provider
   SET api_key_cipher = '', api_key_last4 = '', api_key_fingerprint = ''
 WHERE auth_kind = 'bearer';

-- (d) mỗi alias hiện có → đúng 1 target giữ nguyên provider/model/giá
INSERT INTO model_alias_target (model_alias_id, provider_id, upstream_model,
    price_in_micro_per_mtok, price_cached_in_micro_per_mtok, price_out_micro_per_mtok,
    context_window, enabled, created_at, updated_at)
SELECT id, provider_id, upstream_model, price_in_micro_per_mtok,
       price_cached_in_micro_per_mtok, price_out_micro_per_mtok,
       context_window, enabled, created_at, updated_at
  FROM model_alias;
```

Trigger thay thế (bất biến ở tầng DB, không phụ thuộc code — cùng phong cách `0002`):

| Trigger | Bất biến |
|---|---|
| `provider_no_inline_key_ins` / `_upd` | `NEW.api_key_cipher = '' AND api_key_last4 = '' AND api_key_fingerprint = ''` — không ai ghi key trở lại bảng `provider` |
| `provider_key_insert_guard` | `provider.auth_kind='none'` ⇒ không được có key live. `bearer` ⇒ key đầu tiên bật lên thì hợp lệ luôn |
| `provider_key_keep_one_live` (BEFORE UPDATE OF enabled, archived_at / BEFORE DELETE) | provider `bearer` phải còn **≥1** key live-enabled khác `OLD.id` |
| `provider_bearer_needs_key` (BEFORE UPDATE OF auth_kind ON provider) | đổi sang `bearer` khi chưa có key live ⇒ `RAISE(ABORT)` |
| `model_alias_mirror_ins/upd/del` (AFTER INSERT / AFTER UPDATE OF `provider_id, upstream_model, priority, price_*, context_window, archived_at` / AFTER DELETE ON `model_alias_target`) | mirror `model_alias.provider_id/upstream_model/price_*/context_window` = target live nhỏ nhất `(priority,id)`; alias không còn target live thì giữ mirror cũ (alias đang bị coi là chưa cấu hình — `/v1/models` và proxy xử lý như 0 target) |

Bốn trigger đầu thay đúng vai trò hai trigger của `0002`; `auth_kind` vẫn là discriminator duy nhất cho
"có gửi `Authorization` hay không".

### 7.4 Đường lùi (rollback)
Forward-only như mọi migration hiện có ⇒ rollback = **khôi phục snapshot + image cũ**, không có
down-migration:

1. Trước khi chạy `0003`, app tạo snapshot: `VACUUM INTO '/data/backup/pre-migrate-0003-<ts>.db'`
   (giữ 2 bản gần nhất, xoá bản cũ hơn). Bước này là **deliverable của T8**, không phải thao tác tay.
2. Rollback: `docker compose down` → chép snapshot về `data/router.db` → chạy image cũ.
3. Vì `(c)` xoá ciphertext cũ khỏi `provider`, rollback **không** có đường "chỉ đổi image"; đây là
   đánh đổi có chủ ý để không tồn tại 2 nguồn secret. Ghi rõ trong `README` + `docs/schema.md`.

### 7.5 Bằng chứng: bản nháp DDL đã chạy được (04/12/2026)

DDL §7.1–§7.3 (kèm 5 trigger ở §7.3 và trigger mirror `ins/upd/del`) đã được chạy thật trên
**SQLite 3.40.1**, `PRAGMA foreign_keys=ON`, trên một fixture "production-shaped" dựng từ
`0001`+`0002` (1 provider `bearer` có key, 1 provider `none`, 1 alias, 1 usage row):

| Kiểm | Kết quả |
|---|---|
| `0003` chạy trong transaction (không `DROP TABLE`/rebuild) | OK — không lỗi FK |
| Backfill | `provider_key` = 1 hàng/provider bearer, `aad_kind='provider_uid'`, cipher giữ nguyên; `provider.api_key_*` rỗng; `model_alias_target` = 1 hàng/alias khớp giá cũ |
| Tắt key cuối của provider bearer | `RAISE(ABORT)` — bất biến B1 giữ |
| Ghi `provider.api_key_cipher` | `RAISE(ABORT)` — B2 giữ |
| Thêm key cho provider `auth_kind='none'` | `RAISE(ABORT)` — B1 giữ |
| Thêm target `priority=-1` cho alias có target `priority=0` | mirror đổi sang target mới; archive target đó → mirror về target còn lại; xoá hết target → mirror giữ nguyên (B3) |
| Round-robin `sticky_limit=2` trên 3 target | chuỗi chọn `0,0,1,1,2,2` — đúng sticky |

Lệnh tái lập thuộc T8 (`tests/migrations_0003.rs`), không phải script tay — spec này chỉ chứng minh
DDL **khả thi trong transaction của sqlx**, không phải đã áp dụng.

## 8. Cost, quota, usage khi có retry

| Việc | Chốt |
|---|---|
| Số hàng `usage_log` | **1 / request khách** (giữ bất biến §6 `docs/schema.md`) |
| Cost | chỉ tính cho attempt **thắng** (hoặc 0 nếu hết đường). Lần thất bại không có `usage` ⇒ không có cơ sở tính tiền |
| `quota_window.used_requests` | +1 **mỗi request khách**, không phải mỗi attempt |
| Reservation | `est_cost` dùng `max(price_out)` **trên tất cả target live** của alias (không phải giá target đầu) ⇒ fallback sang target đắt hơn không làm overshoot |
| Settle | dùng giá của **target thắng** (`usage_log.price_*_snapshot` đã snapshot) |
| `x-quota-*` header | không đổi hành vi hiện tại (T5: số của cửa sổ trước với stream) |
| Chẩn đoán | `attempt_count` + `attempt_trail` (§7.1) + `tracing::warn!` mỗi attempt thất bại với `request_id`, `target_id`, `key_id`, `class` — **không** log body/header/key |

## 9. `/v1/models` và tính tương thích API

- `GET /v1/models` giữ nguyên shape; `owned_by` = provider của target live nhỏ nhất; `context_window`
  lấy từ target đó. Không thêm field mới (client OpenAI-compatible có thể strict).
- Request/response body của `/v1/chat/completions` **không đổi**: pass-through nguyên văn vẫn là ràng
  buộc cứng. Retry gửi **cùng bytes** đã buffer (`Bytes` clone — như `src/proxy/mod.rs:972`).
- Header `x-request-id` giữ nguyên 1 giá trị cho cả chuỗi attempt (client coi là 1 request).

## 10. Cấu hình mới (chỉ nêu tên biến)

| Tên | Mặc định | Nghĩa |
|---|---|---|
| `ROUTER_MAX_ATTEMPTS` | `5` | Trần số attempt cho 1 request khách (1 = tắt retry hoàn toàn) |
| `ROUTER_RETRY_DEADLINE_MS` | `60000` | Trần thời gian thử lại tính từ lúc nhận request |

Không thêm env cho cooldown: hằng số nằm trong code (`src/routing/classify.rs`) + bảng §5 để test đọc
được; admin không cần chỉnh.

## 11. UI (phạm vi cho T8/T9) — **không sửa `docs/ui.md` ở issue này**

Hai bề mặt mới, dùng lại token/layout đã có (`docs/ui.md`):

1. **Provider detail — "Upstream keys"** (thay ô 1 key ở `src/templates/providers/form.html:80-104`):
   bảng key (label, `••••last4`, priority ↑/↓, strategy radio `fill_first`/`round_robin` + sticky,
   cooldown còn lại, lỗi cuối, bật/tắt, xoá), form thêm key (nhập 1 lần, sau đó chỉ hiện last4),
   nút "Test" theo từng key. Không bao giờ trả plaintext; `input type=password` + `autocomplete=new-password`.
2. **Alias form — "Targets"** (thay 1 cụm provider/model/giá): danh sách target có thứ tự (provider,
   model, 3 giá, context window, bật/tắt, ↑/↓), radio strategy + sticky, chặn lưu khi 0 target.

Cả hai tuân `docs/ui.md` §7.1 (bảng responsive) và các trạng thái empty/error đã có. Việc hợp nhất mô tả
này vào `docs/ui.md` thuộc issue redesign UI đang mở (HYP-353), không phải issue này.

## 12. Rủi ro đã biết

| Rủi ro | Mức | Xử lý |
|---|---|---|
| Provider tính tiền cho 5xx (ta retry ⇒ có thể trả 2 lần cho 1 request) | thấp, nhưng không chứng minh được | retry 5xx **mặc định bật** vì đã có response; tắt được bằng `ROUTER_MAX_ATTEMPTS=1`; `attempt_trail` cho phép đối soát |
| Round-robin làm mất prompt-cache | trung bình | mặc định `fallback` + `fill_first`; `sticky_limit` cho phép giữ target/key |
| 2 nguồn secret nếu ai đó ghi lại `provider.api_key_*` | không | trigger `provider_no_inline_key_*` chặn ở DB; QA grep + test migration |
| Migration 0003 sai ⇒ mất key | cao nếu không test | test migration trên DB "production-shaped" (có key, alias, usage) + snapshot trước migrate (§7.4); T8 AC bắt buộc |
| `consecutive_failures` phình do key chết hẳn | thấp | admin thấy badge + last_error; `cooldown 3600s` với class `config` |
| Cooldown per-key (không per-model) ⇒ một model 429 làm mất key cho model khác | trung bình, giống 9router cũ một phần | ghi nhận; 9router lock theo model — ta để v1.1 (`docs/spec.md §10`) |

## 13. Acceptance criteria của spec này (HYP-352)

1. Mỗi yêu cầu của user ánh xạ được vào một mục: key pool (§4, §7.1), alias nhiều provider (§3,
   §7.1), strategy hai tầng (§3, §4), thứ tự key/target (§3, §4).
2. Ba câu hỏi treo có quyết định + căn cứ (§1), trong đó Q1 nêu rõ đọc 9router là hợp lệ (MIT) và
   **không** copy code.
3. DDL nháp chạy được trong transaction của sqlx — không `DROP TABLE`, không rebuild; backfill giữ
   nguyên dữ liệu; rollback có đường cụ thể (§7.4).
4. Retry chỉ xảy ra khi chứng minh được upstream chưa xử lý; có bảng phân loại + trần attempt (§5, §6).
5. Cost/quota không đổi bất biến: 1 request = 1 hàng `usage_log` = 1 lần trừ quota (§8).
6. Không có secret trong tài liệu: chỉ tên biến, không giá trị (§10).
7. Tách được thành các task implement có AC kiểm chứng (T8–T12 trong `docs/tasks.md`).

## 14. Không làm trong issue này / MVP

- Không sửa `src/`, không thêm `migrations/`, không sửa `docs/ui.md` (HYP-353 đang mở).
- Không làm: weighted routing (`weight`), cooldown theo `(key, model)`, capability-based reorder
  (`detectRequiredCapabilities`/`reorderByCapabilities`, `open-sse/services/combo.js:86`),
  "peek SSE rỗng rồi failover" (`open-sse/services/emptyFailover.js`), sticky session theo client
  (`getStickyComboModel`, `open-sse/services/systemoneRouter.js:170`). Tất cả là v1.1+; ghi vào
  `docs/spec.md §10`.
