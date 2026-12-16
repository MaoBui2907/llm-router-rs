# llm-router-rs — Spec MVP v1

Trạng thái: **chốt kỹ thuật (CTO), chờ CEO duyệt + merge** · Ngày: 02/12/2026 · Issue: HYP-304

Tài liệu liên quan: `docs/schema.md`, `migrations/0001_init.sql`, `docs/api.md`, `docs/tasks.md`.

## 1. Mục tiêu

Một LLM router **tự kiểm soát**, thay 9Router:

- Đúng model, đúng giá, **không chèn prompt**, **không rewrite body** của client.
- Có **admin dashboard** (key, quota, provider, usage) — không phải config file tay.
- Một binary Rust, một container Docker + volume SQLite. Không Postgres/Redis/Node runtime.

Không làm (MVP): semantic cache, multi-tenant/team, OAuth subscription, translation Claude/Gemini native, billing/payment, HA/cluster, web search.

## 2. Tech stack (chốt)

| Thành phần | Chọn | Lý do |
|---|---|---|
| Ngôn ngữ | Rust 2021, MSRV 1.83 | Yêu cầu project; an toàn bộ nhớ cho code proxy streaming |
| HTTP | `axum` 0.8 + `tokio` 1.x | Streaming SSE bằng `Body::from_stream`, router/handler rõ ràng, hệ sinh thái tower (timeout, trace, compression) |
| Upstream client | `reqwest` 0.12 (`rustls-tls`, `stream`) | TLS thuần Rust → image base `debian-slim`/`gcr.io/distroless`, không cần OpenSSL |
| DB | SQLite **WAL** qua `sqlx` 0.8 (`sqlite`, runtime `query_as`, **không** dùng macro compile-time) | Không cần `DATABASE_URL` lúc build → `docker build` không phụ thuộc DB; migration nhúng bằng `sqlx::migrate!` |
| Template | `askama` 0.12 (server-rendered) + **Bootstrap 5.3.3 + htmx, cả hai vendored** trong `static/vendor/` | Một binary, không có bước build frontend (không npm/node trong image), hoạt động offline, đủ cho CRUD + bảng usage |
| CSS | **Bootstrap 5.3.3 nhúng sẵn** trong `static/vendor/` + `static/theme.css` **chỉ token** (77 dòng, `:root` override `--bs-*`) | Không Tailwind CLI, không CDN, không build step; component lấy từ dist (HYP-417) |
| Auth admin | `argon2` (argon2id) + session cookie HttpOnly/SameSite=Lax + CSRF double-submit | Chuẩn OWASP, không phụ thuộc dịch vụ ngoài |
| Crypto | `aes-gcm` (AES-256-GCM), `subtle`, `zeroize` | Mã hoá upstream key at-rest, authenticated (chống sửa ciphertext) |
| Hash key client | `argon2` (argon2id) + `blake3` cho cache fingerprint | Xem §6.2 |
| Log | `tracing` + `tracing-subscriber` (JSON khi `LOG_FORMAT=json`) | Log có cấu trúc, không log body/secret |
| ID | `uuid` v7 | `request_id` sortable theo thời gian, trả về client |
| Test | `cargo test` (unit + `#[tokio::test]` integration với `wiremock` cho upstream) | Không cần provider thật để test contract |

**Loại bỏ có lý do:** SPA React/Vue (thêm node build + 2 process, không cần cho CRUD); Diesel/SeaORM (thêm macro + offline schema, sqlx đủ); Redis (một instance, quota dùng SQL nguyên tử).

### Cấu trúc module

```
src/
  main.rs            # bootstrap: config, tracing, db, migrate, router, graceful shutdown
  config.rs          # env → Config (fail-fast, kiểm tra độ dài master key)
  state.rs           # AppState: pool, http client, crypto, key cache, usage writer
  db/                # pool builder (WAL, busy_timeout), repositories theo bảng
  domain/            # provider, alias, client_key, quota, usage, admin (struct + validate)
  crypto/            # aes-gcm seal/open (AAD), argon2 hash/verify, key fingerprint cache
  proxy/
    mod.rs           # POST /v1/chat/completions, GET /v1/models
    stream.rs        # pass-through SSE, bắt usage từ chunk cuối
    usage.rs         # trích & map usage fields, tính cost
  admin/
    mod.rs           # dashboard pages, login/logout, CSRF, flash
    providers.rs models.rs keys.rs usage.rs settings.rs
  middleware/        # auth admin, auth client key, request-id, rate-limit, quota guard
  templates/*.html   # askama
  static/            # vendor/ (Bootstrap 5.3.3) + htmx.min.js (vendored) + theme.css + app.js
migrations/0001_init.sql
```
Ước lượng: ~6–8k dòng Rust, ~1.5k dòng template/CSS.

## 3. Bề mặt HTTP (tóm tắt — chi tiết ở `docs/api.md`)

**Proxy (OpenAI-compatible, auth bằng client key `Authorization: Bearer sk-lr-…`)**

| Method | Path | Ghi chú |
|---|---|---|
| POST | `/v1/chat/completions` | stream + non-stream, **body pass-through nguyên văn trừ `model`** (splice sang `upstream_model`, `docs/api.md §1`) |
| GET | `/v1/models` | trả danh sách alias đang bật, shape `{"object":"list",...}` |

**Admin web (session cookie, HTML)** — `GET/POST` cho: `/login`, `/logout`, `/` (dashboard), `/providers[/new|/:id|/:id/delete]`, `/models[...]`, `/keys[...]`, `/usage`, `/settings`. Secret của key **chỉ** hiện một lần trên trang kết quả của `POST /keys` (và `POST /keys/:id/rotate`); không có route đọc lại secret.

**Vận hành:** `GET /healthz` (liveness, không chạm DB), `GET /readyz` (SELECT 1 + kiểm tra master key đã nạp).

**Không** expose admin API JSON riêng ở MVP (form + htmx là đủ, ít bề mặt tấn công hơn).

**Provider**: admin tự tạo trên UI; **không** hard-code provider nào ngoài seed DeepSeek mặc định. 4 preset (OpenRouter, DeepSeek, Command Code, Ollama) chỉ là giá trị điền sẵn — `base_url`, `auth_kind`, header gợi ý, model gợi ý, luật `http` cho Ollama: **`docs/providers.md`**. Provider không cần upstream key (Ollama/LM Studio/vLLM local) dùng `auth_kind='none'`, 3 cột key rỗng; xem quyết định 20–21 ở §9.

## 4. Luồng request

### 4.1 Non-stream

1. `Authorization` → parse `sk-lr-<key_id>_<secret>` → tra `client_key` theo `key_id` (index unique) → xác thực argon2 (hoặc cache hit, §6.2) → kiểm tra `revoked_at`, `expires_at`, `rpm_limit`.
2. Quota guard: tính `period_start` theo `quota_period` (day/month, UTC) → `INSERT … ON CONFLICT DO NOTHING` cửa sổ → đọc `used_micro_usd`; nếu `used >= limit` → **429** `quota_exceeded` (không gọi upstream). Nếu `used >= warn_ratio` → header cảnh báo + banner trên dashboard.
3. Parse body **chỉ để lấy field `model`** (routing) bằng `serde_json::Value` trên bản copy; body gửi upstream là **đúng byte nhận được** (`Bytes`, không serialize lại). `model` không map alias → **404** `model_not_found`.
4. Gọi upstream: `POST {base_url}/chat/completions`, header của client được forward (trừ hop-by-hop + `authorization` + `host` + `content-length` + `user-agent`), thêm header tĩnh từ `provider.extra_headers_json` (đã chặn `Authorization` + 11 header reserved — `docs/providers.md` §4.1). `User-Agent` gửi upstream **luôn** là `rs-router/<CARGO_PKG_VERSION>` (`ROUTER_USER_AGENT`, `src/proxy/attempts.rs`), không bao giờ là UA của client — edge provider chặn theo dấu vân tay UA (`docs/routing.md §5`). Auth theo `provider.auth_kind`: `'bearer'` → `Authorization: Bearer <key đã giải mã>`; `'none'` (Ollama/LM Studio/vLLM local) → **không** gửi header `Authorization` nào.
5. Response: forward status + header (trừ hop-by-hop) + body nguyên văn.
6. Sau khi nhận đủ body: trích `usage` → tính cost → ghi `usage_log` (bất đồng bộ, §7.3) → cộng `used_micro_usd` nguyên tử.
7. Trả header: `x-request-id`, các header rate-limit (§8.3).

### 4.2 Stream (SSE)

1. Bước 1–4 như trên, thêm `Accept: text/event-stream` passthrough.
2. Upstream trả `200` + `content-type: text/event-stream`: proxy trả **ngay** header, rồi forward từng `bytes::Bytes` nguyên văn qua `Body::from_stream` (không buffer cả response, không parse lại để rewrite).
3. `ttft_ms` = thời điểm chunk đầu tiên tới client. Đồng thời một **tee parser** (chỉ đọc, không sửa) quét các dòng `data: {...}` để lấy `usage` nếu có (chunk cuối khi client gửi `stream_options.include_usage`).
4. Khi stream kết thúc (hoặc client ngắt): finalize `usage_log`, cộng quota, `latency_ms`.
5. Nếu upstream trả lỗi trước byte đầu tiên → trả JSON lỗi upstream nguyên văn + `usage_log.outcome='upstream_error'`; nếu lỗi giữa stream → đóng stream, ghi log, **không** retry (đã gửi byte cho client).

**Pass-through là ràng buộc cứng:** không chèn system prompt, không đổi `messages`, không thêm field vào body, không sửa chunk SSE. Test QA sẽ so byte-by-byte.

## 5. Cấu hình (env)

| Biến | Bắt buộc | Ý nghĩa |
|---|---|---|
| `ROUTER_MASTER_KEY` | ✅ | 32 byte, base64 hoặc hex 64 ký tự — khoá mã hoá upstream key at-rest |
| `ROUTER_DB_PATH` | ✅ | vd `/data/router.db` (volume) |
| `ROUTER_BIND` | – | mặc định `0.0.0.0:8080` |
| `ROUTER_BOOTSTRAP_ADMIN_EMAIL` / `ROUTER_BOOTSTRAP_ADMIN_PASSWORD` | – | chỉ dùng khi **chưa có** admin nào; log cảnh báo "hãy xoá biến này sau lần chạy đầu" (không log giá trị) |
| `ROUTER_SESSION_TTL_HOURS` | – | mặc định 12 |
| `ROUTER_UPSTREAM_TIMEOUT_SECS` | – | mặc định 600 (stream dài) |
| `ROUTER_USAGE_FLUSH_MS` | – | mặc định 250 (batching, §7.3) |
| `ROUTER_MAX_ATTEMPTS` | – | mặc định 5, phạm vi 1..20; trần số attempt cho **một** request khách. `1` = tắt mọi retry (`docs/routing.md §5.1`, §10) |
| `ROUTER_RETRY_DEADLINE_MS` | – | mặc định 60000; ngân sách thời gian cho cả chuỗi attempt, tính từ lúc nhận request |
| `LOG_FORMAT`, `RUST_LOG` | – | `json`/`text`, filter |

Thiếu `ROUTER_MASTER_KEY` hoặc sai độ dài → **exit(1)** ngay, không chạy ở chế độ plaintext. Không có secret nào trong repo, config mẫu chỉ ghi tên biến (`docker-compose.yml` dùng `.env` + `env_file`, `.env` nằm trong `.gitignore`).

## 6. Quyết định bảo mật (chốt + lý do)

### 6.1 Mã hoá upstream key at-rest — AES-256-GCM

- Lưu dạng text: `v1:<base64(nonce(12) || ciphertext || tag(16))>`; nonce random 12 byte **mỗi lần mã hoá** (không bao giờ tái sử dụng với cùng key).
- **AAD** = `<provider_uid>|<field>` (vd `0193f0a2-...|api_key`) → chống hoán vị ciphertext giữa các hàng bằng cách sửa DB. Dùng `provider.uid` (uuid v7, sinh app-side **trước** INSERT) vì `id` autoincrement chỉ biết sau khi ghi.
- Prefix version `v1` cho phép rotate: khi thêm `v2`, decrypt chọn theo prefix; re-encrypt bằng lệnh `router reencrypt` (v1.1, ghi trong `docs/schema.md`).
- Khoá chỉ nằm trong env/process memory (`zeroize` sau khi dùng); **không** log, **không** trả về UI. UI chỉ hiện `api_key_last4` + nút "thay key".
- Đánh đổi: AES-GCM một khoá chủ → mất `ROUTER_MASTER_KEY` là phải nhập lại upstream key (SQLite vẫn còn, ciphertext không đọc được). Backup khoá ngoài DB (secret manager) là trách nhiệm vận hành — ghi trong README.

### 6.2 Hash client key — argon2id + lookup theo `key_id`

- Định dạng key hiển thị client: `sk-lr-<key_id>_<secret>` với `key_id` = 12 ký tự base32 (không bí mật, unique index), `secret` = 32 byte random base64url.
- DB **chỉ** lưu `secret_hash` (PHC string argon2id: m=19456 KiB, t=2, p=1 — baseline OWASP) + `hint` (4 ký tự cuối). Plaintext trả về **đúng một lần** trong response tạo key, không lưu, không log.
- Lookup: `WHERE key_id = ?` (1 row) → verify argon2 **chỉ** khi cache miss.
- **Vì sao cache:** argon2id ~30–45 ms/request là quá đắt cho proxy. `KeyVerifyCache` (in-memory LRU, 10k entry, TTL 60 s) giữ `blake3(full_key) → (client_key_id, auth_version)`. Mỗi request **vẫn đọc 1 row `client_key`** (SQLite WAL, ~0.05 ms) để so `auth_version`: revoke/đổi quota/rotate → tăng `auth_version` → cache entry coi như miss. Vậy thu hồi key **có hiệu lực ngay**, không phải chờ TTL.
- So sánh dùng `subtle::ConstantTimeEq`; không phân biệt lỗi "key không tồn tại" và "secret sai" (cùng 401) để tránh dò key.

### 6.3 Admin auth

- Password admin: argon2id (cùng tham số), tối thiểu 12 ký tự.
- Session: random 32 byte → cookie `router_session` (HttpOnly, Secure khi `ROUTER_COOKIE_SECURE=1`, SameSite=Lax, Path=/), DB lưu `sha256(token)` → revoke được từng phiên, `expires_at` = now + TTL, sliding `last_seen_at`.
- CSRF: mọi form POST có hidden token (double-submit + so với session), thiếu/sai → 403.
- Chống brute-force: `failed_login_count` + `locked_until` (5 lần sai → khoá 15 phút, có backoff).
- Chỉ role `owner` được tạo/xoá admin khác; MVP seed 1 owner.

## 7. Quota & chi phí

### 7.1 Đơn vị quota — **credit USD (micro-USD, i64)**, không phải token

Lý do: giá khác nhau theo model và cached/uncached token; "1 triệu token" của model rẻ và model đắt không cùng giá trị → quota token không bảo vệ được ngân sách. Đánh đổi đã chấp nhận: (a) phải khai báo giá đúng khi tạo alias — giá sai ⇒ chặn sai/không chặn; (b) chi phí phụ thuộc bảng giá, nên **snapshot giá vào từng `usage_log`** để đối soát lại lịch sử; (c) vẫn lưu token để hiển thị/thống kê.

- Kiểu tiền: **INTEGER micro-USD** (1 USD = 1_000_000). Không dùng float.
- Chu kỳ: `quota_period` ∈ `day|month`, múi giờ **UTC**, `period_start` = đầu ngày/đầu tháng (unix ms). Cửa sổ tạo lazy theo request → **không cần cron**, reset tự nhiên khi sang kỳ mới. **Identity cửa sổ = `(client_key_id, period_kind, period_start)`** — phải có `period_kind`, vì ngày 1 đầu tháng thì kỳ `day` và kỳ `month` trùng `period_start`; thiếu nó sẽ dùng lại nhầm cửa sổ ngày cho kỳ tháng (trộn spend, sai `period_end`).
- Ngưỡng cảnh báo: `warn_ratio_pct` (mặc định 80). Có `warned_at` để dashboard bôi đỏ + header `x-quota-warning: 1` (không chặn).

### 7.2 Công thức cost (chốt)

```
prompt_uncached = max(prompt_tokens - cached_tokens, 0)
price_cached_in = COALESCE(price_cached_in_micro_per_mtok, price_in)  -- NULL = không giảm giá
cost_micro = ceil( prompt_uncached  * price_in        / 1_000_000 )
           + ceil( cached_tokens   * price_cached_in / 1_000_000 )
           + ceil( completion_tokens * price_out    / 1_000_000 )
```
Chi tiết + lý do làm tròn lên từng thành phần: `docs/schema.md §7.1`.
- `price_*` đơn vị **micro-USD / 1 triệu token** (khớp cách DeepSeek/OpenAI công bố giá), lưu ý: `prompt_tokens` của OpenAI **đã bao gồm** cached token → trừ ra để không tính đôi.
- `cached_tokens` = `usage.prompt_tokens_details.cached_tokens` (OpenAI) **hoặc** `usage.prompt_cache_hit_tokens` (DeepSeek, chuẩn OpenAI-compatible) — nhận cả hai key, ưu tiên key đầu.
- Không markup, không phí nền. Không đổi giá theo thời gian của log cũ (đã snapshot).

### 7.3 Ghi usage bất đồng bộ

Proxy chỉ gửi 1 message vào `mpsc` (không chờ DB). Writer task gom tối đa 200 row hoặc 250 ms → 1 transaction `INSERT` + `UPDATE quota_window` trong cùng transaction. Mất log tối đa khi crash = 1 batch (chấp nhận được cho log usage).
Khi client ngắt **giữa** stream — body bị drop **trước** khi frame kết thúc `data: [DONE]` được forward: vẫn ghi `usage_log` với `outcome='client_closed'`; nếu đã parse được `usage` trước khi ngắt → `usage_source='upstream'` + tính cost bình thường (không vứt usage đã thấy); chỉ khi chưa từng có `usage` → `usage_source='missing'`, token NULL, cost 0.
Ngược lại, client đọc tới `data: [DONE]` rồi tự đóng kết nối (không chờ upstream đóng socket — nhiều client làm vậy) **không** phải ngắt giữa stream: ghi `outcome='ok'`, giữ nguyên token/cost đã parse. `client_closed` vì thế chỉ còn nghĩa "câu trả lời bị cắt giữa đường", dùng được làm chỉ báo bất thường.

### 7.4 Giới hạn đã biết của MVP (ghi rõ, không giấu)

- **Quota admission — đồng bộ, không qua batch**: bước kiểm tra + trừ **pending** phải nằm trong **một transaction đồng bộ** (`BEGIN IMMEDIATE`) trên dòng `quota_window` của request đó, **trước** khi gọi upstream — không dựa vào writer async (250 ms batch cho nhiều request cùng lọt cửa). Ghi nhận: `pending_micro_usd += est_cost`; upstream xong → `pending -= est`, `used += actual` trong cùng transaction writer.
  - `est_cost` = `max_tokens × price_out` nếu client có gửi `max_tokens`, ngược lại dùng hạn mức còn lại (chặn khi đã cạn).
  - **Cam kết thật**: overshoot ≤ `max(0, actual − est)` của **các request đang bay**, không phải hằng số ≤ 1 request. Dashboard hiện `pending` để thấy phần đang giữ.
  - Hard cap tuyệt đối (không phụ thuộc `max_tokens`) → v1.1.
- **Stream thiếu usage**: provider chỉ trả `usage` trong stream khi client gửi `stream_options.include_usage`. Vì ràng buộc pass-through, proxy **không** tự thêm field đó; khi thiếu usage: `prompt/completion_tokens = NULL`, `cost_micro = 0`, `usage_source='missing'`, dashboard hiện badge "thiếu usage" + đếm theo key. Không ước lượng bằng tokenizer (sai và tạo cảm giác chính xác giả).
- **Tràn số**: giá bị chặn ≤ `1e9` micro/1M token và token ≤ `1e8` (CHECK trong DDL + validate khi tạo alias); nhân bằng `i128`, `cost_micro_usd` kết quả phải ≤ `i64::MAX`, vượt → clamp về `i64::MAX` + log `error` + đếm metric (không panic). Cộng dồn `quota_window` cũng dùng checked arithmetic, tràn → clamp + cảnh báo.
- Rate limit theo key dùng token bucket **in-memory** → đúng cho 1 instance (MVP chạy 1 replica; HA ngoài phạm vi).

## 8. Vận hành, Docker, quan sát

### 8.1 Docker

- Multi-stage: `rust:1.83-slim` build → `gcr.io/distroless/cc-debian12` runtime (hoặc `debian:bookworm-slim` nếu cần `curl` cho healthcheck → chọn **debian-slim + curl**, đơn giản nhất cho `HEALTHCHECK`).
- `docker compose up -d` là chạy: service `router`, port `8080`, `env_file: .env`, volume `./data:/data`, `HEALTHCHECK CMD curl -fsS http://127.0.0.1:8080/healthz || exit 1`, `restart: unless-stopped`, `stop_grace_period: 30s`.
- Non-root user, `read_only` filesystem trừ `/data`.
- Graceful shutdown: SIGTERM → ngừng nhận kết nối mới, flush usage writer, đóng stream đang mở tối đa 10 s.

### 8.2 SQLite

`PRAGMA journal_mode=WAL; synchronous=NORMAL; busy_timeout=5000; foreign_keys=ON;` pool: 1 writer + (n) reader (`SqlitePool` max 8, `min_connections=1`). HYP-483 đã đo thử nới ceiling lên 64: chờ pool giảm nhưng chuyển sang write lock, tail latency xấu hơn, throughput không tăng nên giữ 8 (`docs/bench.md` §HYP-483). Backup = copy file khi chạy (WAL → dùng `VACUUM INTO` có lịch, ghi trong README).

### 8.3 Rate-limit & header

- `rpm_limit` per client key (NULL = không giới hạn). Token bucket in-memory 60 s.
- Response header: `x-ratelimit-limit-requests`, `x-ratelimit-remaining-requests`, `x-ratelimit-reset-requests` (giây).
- Vượt → `429` `rate_limited` + `retry-after`.
- Đều là header **của mình** (không lấy từ upstream) — không ảnh hưởng body pass-through.

### 8.4 Mã lỗi (chi tiết trong `docs/api.md`)

Chuẩn OpenAI: `{"error":{"message","type","code","request_id"}}`. Error nội bộ: `unauthorized`, `quota_exceeded`, `rate_limited`, `model_not_found`, `provider_disabled`, `upstream_unavailable`, `invalid_request`, `internal_error`.

## 9. Bảng quyết định

| # | Điểm cần quyết | Chốt | Vì sao |
|---|---|---|---|
| 1 | Admin UI | axum + askama + htmx vendored, server-rendered | 1 binary, không build frontend, offline được |
| 2 | Mã hoá upstream key | AES-256-GCM, `ROUTER_MASTER_KEY`, AAD=`<provider_uid>\|<field>`, prefix `v1:` | Authenticated; chống swap ciphertext; rotate theo prefix |
| 3 | Hash client key | argon2id (m=19456, t=2, p=1), key format `sk-lr-<key_id>_<secret>`, lookup theo `key_id` | argon2 per-request quá đắt; 1 row + cache auth_version giữ revoke tức thời |
| 4 | Đơn vị quota | **micro-USD**, kỳ `day|month` UTC, warn 80% | Bảo vệ ngân sách thật; token giữ để thống kê |
| 5 | Giá | snapshot vào `usage_log`, giá theo `model_alias`, micro-USD/1M token | Đối soát lại được, không bị đổi giá quá khứ |
| 6 | Cost cached | trừ `cached_tokens` khỏi `prompt_tokens` rồi cộng theo giá cached | Không tính đôi |
| 7 | Body handling | pass-through byte-identical **trừ** giá trị `model` khi alias khác upstream id (byte surgery, `with_model`); body không patch được thì forward nguyên văn + warn | UI cho phép đặt upstream model khác alias ⇒ phải áp, nếu không mapping vô hiệu (HYP-452) |
| 8 | Thiếu usage ở stream | NULL + `usage_source='missing'`, cost 0, có badge | Không bịa số; pass-through vẫn đúng |
| 9 | Quota enforcement | **Admission đồng bộ**: kiểm tra + giữ `pending_micro_usd` trong 1 transaction `BEGIN IMMEDIATE` **trước** khi gọi upstream; writer batch chỉ hạ `pending` và cộng `used` | Không dựa vào batch 250 ms (nhiều request cùng lọt cửa); overshoot chỉ còn do ước lượng `est` thấp hơn `actual`, không phải hằng số 1 request |
| 10 | Reset quota | cửa sổ lazy theo UTC, không cron | Ít bộ phận chuyển động |
| 11 | Delete provider/alias | **archive** (`archived_at`), không hard delete | `usage_log` FK giữ lịch sử |
| 12 | Admin session | DB-backed, sha256(token), TTL 12 h + CSRF | Revoke được, không cần JWT secret |
| 13 | Rate limit | per-key RPM, in-memory bucket | 1 instance; HA ngoài phạm vi |
| 14 | Retry upstream | **Không retry** cho MVP (kể cả connect/timeout trước byte đầu) — **nới có kiểm soát ở `docs/routing.md §5.1` (HYP-352, đã code ở T10/HYP-356)**: chỉ retry khi có bằng chứng upstream chưa xử lý (connect chưa xong, hoặc đã có response 4xx/5xx **trước** byte đầu tới client), trần `ROUTER_MAX_ATTEMPTS`/`ROUTER_RETRY_DEADLINE_MS`; timeout và lỗi sau byte đầu vẫn không retry | POST không idempotent; timeout không chứng minh upstream chưa xóa → retry = double-charge. Nới khi có bằng chứng, không nới bằng niềm tin |
| 15 | License | **MIT** | Đơn giản, tương thích; không copy code AGPL/GPL |
| 16 | Migration | `sqlx::migrate!` nhúng, chạy lúc boot, forward-only | Image tự nâng schema khi deploy |
| 17 | Test upstream | `wiremock` (in-process) + fixture OpenAI/DeepSeek | Test contract không cần key thật, chạy được CI |
| 18 | Preset provider | 4 preset chỉ điền sẵn form; **không** tạo row, **không** rẽ nhánh theo tên preset ở proxy/domain; giá luôn nhập tay | Muốn thêm provider phải sửa code → sai yêu cầu; preset mà rẽ nhánh code thì thành hard-code |
| 19 | `base_url` http | Cho `http` khi host là **literal** loopback/IP private/CGNAT/link-local/ULA, hoặc `localhost`/`*.localhost` (RFC 6761 special-use, luôn loopback), hoặc **đúng** tên `host.docker.internal` (không suffix); không resolve DNS khi validate | Ollama local chạy được mà không hạ chuẩn https cho toàn hệ thống; tên DNS công khai sẽ mở đường DNS-rebinding |
| 20 | Không auth upstream | Discriminator tường minh `provider.auth_kind` (`'bearer'`\|`'none'`) + 3 cột key rỗng khi `'none'` + 2 trigger giữ bất biến; `ALTER TABLE ADD COLUMN`, **không** rebuild bảng | Rebuild bảng cần tắt FK ngoài transaction, mà sqlx SQLite luôn bọc migration trong transaction ⇒ `FOREIGN KEY constraint failed`; `auth_kind` chạy được trong transaction và mở đường cho `oauth`/`aws_sigv4` sau này |
| 21 | Header tĩnh vs auth | `extra_headers_json` **từ chối** `authorization` + 11 header reserved/hop-by-hop | Nếu không, provider `auth_kind='none'` vẫn auth được qua header tĩnh ⇒ phá bất biến "không auth ⇒ không gửi auth" |

## 10. Ngoài phạm vi nhưng đã thiết kế để mở

- **Routing 2 tầng (key pool + target pool):** đã chốt spec ở **`docs/routing.md`** (HYP-352) — `provider_key`
  (1 provider → N key, `fill_first`/`round_robin`, cooldown, backoff) + `model_alias_target` (1 alias → N
  cặp provider/model có `priority`, `fallback`/`round_robin`). Implement theo T8–T12 (`docs/tasks.md`).
- Reservation quota cứng (v1.1): thêm `reserved_micro_usd` vào `quota_window`.
- Weighted routing (`provider_key.weight` / target weight), cooldown theo `(key, model)` thay vì theo key.
- Capability-aware reorder (vision/pdf) và sticky-session theo client — 9router có, ta để v1.1.
- Rotate `ROUTER_MASTER_KEY`: prefix `v2` + lệnh `router reencrypt`.
- Export usage CSV, Prometheus `/metrics`.
