# Schema dữ liệu — SQLite (WAL)

Nguồn chuẩn: **chuỗi migration tích luỹ** trong `migrations/` (`0001_init.sql`, `0002_provider_optional_key.sql`) — **không** chỉ `0001`. Tài liệu này giải thích kiểu, index, quan hệ, và cách tính cost/chặn quota; khi mâu thuẫn thì migration thắng.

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
| Migration | `sqlx::migrate!` nhúng trong binary, chạy lúc boot, forward-only. Bảng `_sqlx_migrations` do sqlx tạo. Migration đã merge là **bất biến** (sqlx checksum) — sửa schema phải thêm file mới. Lưu ý: driver SQLite của sqlx **luôn** bọc mỗi migration trong transaction và bỏ qua `-- no-transaction`, nên migration không được dựa vào `PRAGMA foreign_keys=OFF` hay rebuild bảng có FK trỏ tới |

Bảng theo thứ tự phụ thuộc: `admin_user` → `admin_session` → `provider` → `model_alias` → `client_key` → `quota_window` → `usage_log` → `setting`.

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
| `base_url` | TEXT | `https://host/v1` (không có `/` cuối). http **chỉ** cho loopback/IP private literal/`localhost`/`host.docker.internal` (Ollama local); host công khai phải https trừ `ROUTER_ALLOW_INSECURE_UPSTREAM=1`. Bảng validate đầy đủ: `docs/providers.md` §4.2 |
| `api_key_cipher` | TEXT **NULL** | `v1:base64(nonce12‖ct‖tag16)`, AAD = `<uid>\|api_key`. **NULL = provider không cần auth** (Ollama/LM Studio/vLLM local). Nullable từ `0002_provider_optional_key.sql` |
| `api_key_last4` | TEXT **NULL** | hiển thị UI; NULL khi không có key |
| `api_key_fingerprint` | TEXT **NULL** | `blake3(plaintext)` hex — phát hiện "key đã đổi", audit; không thể đảo; NULL khi không có key |
| `extra_headers_json` | TEXT NOT NULL DEFAULT `'{}'` | header tĩnh gửi kèm mọi request upstream (JSON object `{"tên":"giá trị"}`); dùng cho provider cần attribution như OpenRouter (`HTTP-Referer`, `X-Title`); **secret thì mã hoá riêng từng value**, AAD = `<uid>\|header:<tên lowercase>` |
| `enabled` | INTEGER 0/1 | tắt = alias trỏ tới provider này trả `provider_disabled` |
| `archived_at` | INTEGER NULL | archive thay xoá |
| `created_at`, `updated_at` | INTEGER | |

Index: `ux_provider_name_live(name) WHERE archived_at IS NULL`; `ix_provider_live_enabled(enabled) WHERE archived_at IS NULL`.
Vì sao partial unique: cho phép tạo lại provider trùng tên sau khi archive, nhưng không cho 2 bản live trùng tên.

**Provider không cần auth (Ollama, LM Studio, vLLM local):** cả 3 cột key để **NULL**. NULL là
cách duy nhất biểu diễn "không có key": `seal("")` vẫn sinh envelope `v1:…` hợp lệ, nên chuỗi rỗng sẽ
buộc mọi consumer phải nhớ một quy ước ngầm thay vì đọc được từ dữ liệu. `CHECK` trên bảng bắt buộc
**cùng NULL hoặc cùng có giá trị** — không có trạng thái nửa vời. Proxy chỉ thêm `Authorization` khi
`api_key_cipher IS NOT NULL`; `test connectivity` cũng vậy.

Nullable đến từ `0002_provider_optional_key.sql`, migration này **rebuild bảng** (SQLite không có
`ALTER TABLE … DROP NOT NULL`): tạo `provider_new` → `INSERT … SELECT` → `DROP TABLE provider` →
`ALTER TABLE … RENAME` → tạo lại index. Bốn điểm đã đo, ghi lại để không ai "sửa" thành hỏng:

1. `DROP TABLE provider` fail (`FOREIGN KEY constraint failed`) khi FK đang bật, vì `model_alias` và
   `usage_log` còn trỏ tới nó.
2. `PRAGMA foreign_keys` là **no-op bên trong transaction**, mà driver SQLite của sqlx **luôn** bọc
   mỗi migration trong transaction (`sqlx-sqlite::migrate::apply()` gọi `begin()`); `-- no-transaction`
   chỉ được driver Postgres tôn trọng. Nên khai pragma trong file migration là vô nghĩa.
3. `defer_foreign_keys=ON` cũng không đủ: nó hoãn kiểm tra tới `COMMIT`, mà `COMMIT` vẫn kiểm và fail.
4. ⇒ Việc tắt/bật FK nằm ở **runner** `db::migrate`: giữ một connection, tắt `foreign_keys` **ngoài**
   transaction, chạy migrator, rồi bật lại **trước khi trả connection về pool**, để `PRAGMA
   foreign_keys` = 1 trên mọi connection sau đó. Rebuild vẫn nằm trong transaction do sqlx mở ⇒ atomic:
   lỗi giữa chừng thì rollback, không có nửa bảng. File migration vì thế **không** tự `BEGIN`/`COMMIT`
   (sẽ thành transaction lồng nhau → "cannot start a transaction within a transaction").

Ghi chú chung ở bảng Quy ước ("migration không được dựa vào `PRAGMA foreign_keys=OFF` hay rebuild bảng
có FK trỏ tới") áp cho migration **thường**; `0002` là ngoại lệ có chủ đích, được phép vì runner xử lý
FK. Migration sau này **không** được tự làm lại mẹo đó mà không sửa runner.

## 4. `model_alias`

Ánh xạ `body.model` → (provider, upstream model, giá). Mỗi alias 1 upstream model; nhiều alias có thể trỏ cùng upstream model (đây là hành vi mong muốn: nhiều tên gọi, giá riêng nếu cần).

| Cột | Kiểu | Ghi chú |
|---|---|---|
| `id` | INTEGER PK | |
| `alias` | TEXT | chuỗi client gửi; unique trong các hàng live |
| `provider_id` | INTEGER FK → `provider(id)` ON DELETE RESTRICT | không xoá provider còn alias live |
| `upstream_model` | TEXT | vd `deepseek-chat`, `deepseek-reasoner` |
| `price_in_micro_per_mtok` | INTEGER ≥0 | input **uncached**, micro-USD / 1M token |
| `price_cached_in_micro_per_mtok` | INTEGER ≥0 NULL | NULL = **không giảm giá cached** (tính theo `price_in`); `0` = cached miễn phí; >0 = giá cached riêng |
| `price_out_micro_per_mtok` | INTEGER ≥0 | completion |
| `context_window` | INTEGER NULL | advisory, hiện ở UI + `/v1/models` |
| `enabled`, `archived_at`, `created_at`, `updated_at` | | |

Index: `ux_model_alias_live(alias) WHERE archived_at IS NULL`; `ix_model_alias_provider(provider_id)`.
Giá **không** có bảng lịch sử: giá đúng tại thời điểm request được **snapshot** vào `usage_log`, nên log cũ luôn tái lập được cost (xem §7).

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
| `cost_micro_usd` | INTEGER ≥0 | tính theo §7.1; clamp `i64::MAX` + log `error` nếu tràn (không panic) |
| `latency_ms` | INTEGER | tổng thời gian |
| `ttft_ms` | INTEGER NULL | stream only |
| `usage_source` | TEXT `upstream\|missing` | minh bạch: số liệu có thật hay không |
| `error_code` | TEXT | mã lỗi của mình hoặc `error.code` upstream |
| `upstream_request_id` | TEXT | `x-request-id` của upstream nếu có |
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

`usage::Writer` nhận `UsageRecord` qua `tokio::sync::mpsc` (capacity 4096, `try_send`; đầy → ghi thẳng đồng bộ để không mất log). Writer chạy tối đa `ROUTER_USAGE_FLUSH_MS` (250 ms) hoặc 200 record:
```text
BEGIN IMMEDIATE;
  INSERT INTO usage_log (...) VALUES (...);   -- batch
  INSERT INTO quota_window (...) VALUES (...) ON CONFLICT DO NOTHING;
  UPDATE quota_window SET used_micro_usd = used_micro_usd + ?, pending_micro_usd = MAX(pending_micro_usd - ?, 0),
                          used_tokens = used_tokens + ?, used_requests = used_requests + 1, updated_at = ?
   WHERE client_key_id = ? AND period_kind = ? AND period_start = ?;
COMMIT;
```
- `pending_micro_usd` giảm bằng đúng `est_cost` đã giữ lúc admission; dùng `MAX(..., 0)` để không âm khi ước lượng lệch.
- Nếu crash giữa chừng: `pending` chỉ phình ra, **không** chặn oan quá 1 chu kỳ; job khởi động reconcile `pending = Σ est của request còn sống` (đơn giản: reset `pending = 0` khi boot vì request cũ đã chết).

## 8. `setting`

Khoá–giá trị đơn giản, sửa từ UI (`/settings`).

| Cột | Kiểu | Ghi chú |
|---|---|---|
| `key` | TEXT PK (`WITHOUT ROWID`) | whitelist trong code: `site_name`, `warn_ratio_default`, `usage_retention_days`, `bootstrap_completed` |
| `value` | TEXT | lưu dạng text, parse theo whitelist (không JSON tuỳ ý → tránh bề mặt lỗi) |
| `updated_at`, `updated_by` | INTEGER / FK | audit |

Seed: xem cuối `migrations/0001_init.sql`.

## 9. View `v_usage_daily`

Tổng hợp theo `(ngày UTC, client_key, alias)`: requests, prompt/completion/cached token, cost, `requests_missing_usage`, `requests_failed`, `avg_latency_ms`, `avg_ttft_ms`. Dashboard dùng view này cho bảng 14 ngày; truy vấn chi tiết vẫn đi thẳng `usage_log` với index `(ts DESC)`.

## 10. Toàn vẹn & vận hành

- `PRAGMA foreign_keys=ON` bắt buộc mỗi connection (sqlx: `after_connect`).
- Không có trigger: `updated_at` do repository set (`now_ms()`), dễ test hơn trigger.
- Backup: `VACUUM INTO '/data/backup-<ts>.db'` hằng ngày (job trong process, giữ 7 bản) — an toàn với WAL, không cần dừng service.
- Rotate `ROUTER_MASTER_KEY`: thêm key mới dạng `v1:<id>:…` ở v1.1 (`api_key_cipher` đã có prefix version nên đổi format là tương thích tiến); lệnh `router reencrypt` đọc/ghi lại toàn bộ provider. Trước v1.1: rotate = nhập lại upstream key qua UI (giá trị cũ không đọc được nếu mất khoá).
- Ước lượng dung lượng: 1 request ≈ 180 byte → 1 triệu request ≈ 180 MB; retention 90 ngày giữ DB ở mức vài trăm MB với tải cá nhân/tổ chức nhỏ.
