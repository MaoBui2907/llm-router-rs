# Phân tích hiệu năng: rsrouter vs 9Router (HYP-476)

Tài liệu này là phần **đọc code và giải thích chênh lệch** của HYP-476. Số đo đầy đủ, bảng latency và cách tái lập
ở `docs/bench.md` §“HYP-476 — benchmark tải song song 15/12/2026”; harness ở `scripts/qa/bench-concurrency.mjs`,
cách chạy ở `scripts/qa/bench-concurrency.md`, dữ liệu thô ở:

- `scripts/qa/results/bench-concurrency-20261215/` (c = 1,4,8,16,32; 2 round/level)
- `scripts/qa/results/bench-concurrency-20261215-c64/` (c = 64; 1 round/level)
- `scripts/qa/results/bench-concurrency-20261216-hyp480/` (HYP-480: local mock + timing nội bộ, c = 4,8,64,128; 4 round/level, 1632 request — xem `docs/bench.md` §HYP-480)
- `scripts/qa/results/bench-concurrency-20261216-hyp483/` (HYP-483: A/B `MAX_CONNECTIONS` 8 vs 64 trên local mock, c = 8,32,64,128; 4 round/level, 1856 request/chiến dịch — xem `docs/bench.md` §HYP-483)

9Router được đọc đối chiếu ở checkout read-only `decolua/9router` commit `44e0aa4`, **không copy code** sang repo
này. Không sửa `src/**`, `migrations/**` hay `.github/**` trong issue này.

## 1. Cấu hình quan sát được trong cửa sổ đo

Cùng một request body (`c1-short-vi`, không system message, `max_tokens=32`, alias `ds-flash`) gửi hai bên:

| tín hiệu từ response | rsrouter | 9Router | ghi chú |
|---|---|---|---|
| `model` trả về | `deepseek-v4.1-flash` 372/372 mẫu | `deepseek-v4.1-flash` 372/372 mẫu | **không đổi giữa cửa sổ** (khác HYP-472 §P1) |
| `prompt_tokens` | **64** mọi mẫu | **2905** mọi mẫu | Δ hằng **+2841**, không có mẫu lệch |
| `cached_tokens` (nếu có) | `0` mọi mẫu | `896` ở hầu hết mẫu (1 mẫu nonstream c=32 là 0) | chỉ ~31 % khối chèn được cache |
| `completion_tokens` | **32** mọi mẫu (chạm `max_tokens`) | median **14** (4–32) | 9Router trả lời ngắn hơn do prompt chèn |
| dạng `usage` | có `cost`, `opencode`; không có `cached_tokens`/`reasoning_tokens` | có `cached_tokens`, `reasoning_tokens`; không có `cost`/`opencode` | giữ nguyên suốt lần chạy |
| lỗi | 0/372 | 0/372 | 744/744 HTTP 200 toàn bộ |

Hai bên được user xác nhận cấu hình giống nhau; phần chênh `prompt_tokens` là hành vi thực tế của dịch vụ đang chạy
(9Router có pipeline chèn system prompt) chứ không phải do đổi cấu hình giữa lần đo. Vì vậy bài đo là **so sánh
end-to-end đúng hai dịch vụ đang dùng**, không phải so “router trần” khi đã tắt mọi tính năng.

## 2. Kết quả cần giải thích

Tóm tắt từ `docs/bench.md` (số chi tiết và p50/p95/p99 ở đó):

- c = 1–4: hai bên gần ngang nhau (chênh trong nhiễu; nonstream c=4 rsrouter −7,7 %).
- Từ c = 8: rsrouter dẫn throughput; c = 32 stream **4,48 vs 3,19 req/s (+40,4 %)**, nonstream **5,20 vs 3,83 (+35,8 %)**.
- c = 64: stream **7,41 vs 3,66 (+102,5 %)**, nonstream **14,88 vs 5,56 (+167,6 %)**; p99 stream **7,2 s vs 14,2 s**.
- rsrouter đồng thời sinh nhiều token hoàn tất hơn (completion 32 vs median 14).

## 3. Đối chiếu hot path

Mức bằng chứng được ghi rõ:

- **[Đo được]** — có số trong `results.jsonl`/`summary.json` của lần chạy.
- **[Code verified]** — đường code trong repo này hoặc 9Router đọc trực tiếp.
- **[Giả thuyết chưa đo]** — suy luận từ code + số đo, chưa có profiling CPU/heap/lock hai phía.

### 3.1. Runtime và HTTP stack

**rsrouter [Code verified].** Rust + axum/hyper + Tokio nhiều worker. Mỗi request đi qua một đường cố định:
xác thực key → rate limit → parse body → resolve alias (`src/proxy/mod.rs:237`) → `live_targets`
(`src/proxy/mod.rs:314`, SQL ở `src/routing/targets.rs:96-117`) → `quota::reserve` (`src/proxy/mod.rs:359`) →
upstream → stream/response → `quota::settle` (`src/proxy/mod.rs:548`) → ghi `usage_log` batched
(`src/proxy/mod.rs:825`). DNS/HTTP/stream native, không có lớp JS nào trên hot path.

**9Router [Code verified].** Next.js route handler `src/app/api/v1/chat/completions/route.js` gọi `handleChat`
(`src/sse/handlers/chat.js`). Mỗi request còn đi qua:

- `resolveSessionIdentity` (`src/sse/handlers/chat.js:82`)
- `getComboModels` (`src/sse/handlers/chat.js:138`), `getModelInfo` (`src/sse/handlers/chat.js:222`)
- `getProviderCredentials` (`src/sse/handlers/chat.js:308`, `src/sse/services/auth.js:39`)
- `handleChatCore` (`src/sse/handlers/chat.js:344`, `open-sse/handlers/chatCore.js`)

JS request handling chạy trên **một event loop chính** của Node (không có worker pool cho routing/stream transform);
các thao tác đọc/ghi SQLite bằng driver native đồng bộ (`src/lib/db/driver.js:87-98`, ưu tiên better-sqlite3/node:sqlite,
fallback `sql.js` WASM) chặn event loop trong lúc chạy. `getProviderCredentials` còn tuần tự hóa toàn bộ bước chọn
account bằng `selectionMutex` cấp module (`src/sse/services/auth.js:19,69-71`).

**Liên hệ số đo [Giả thuyết chưa đo].** Ở c=1 hai bên tương đương vì latency upstream DeepSeek (3–7 s/request) áp
đảo. Khi nhiều request in-flight, event loop đơn + serialize chọn credential + các lớp wrapper JS của 9Router dễ
tạo hàng đợi và nở p95/p99; rsrouter xử lý song song bằng Tokio và giữ client HTTP native. Chưa có CPU profile hai
bên nên chưa thể định lượng phần nào trong khoảng cách +40 %/+102 % là do event loop, phần nào do DB, phần nào do
prompt dài hơn — xem §5.

### 3.2. Body, prompt và SSE

**rsrouter [Code verified].**

- Body: nếu `upstream_model` trùng `model` client gửi thì `body.clone()` gửi nguyên byte; nếu alias trỏ model khác
  thì chỉ patch field `model` (`src/proxy/attempts.rs:882-896`). Không chèn/rewrite message.
- SSE: `src/proxy/stream.rs:4,260-266` chuyển tiếp từng `Bytes` frame của reqwest vào `Body::from_stream`, không
  parse/transform từng chunk ở JS; chỉ tee để đọc usage.

**9Router [Code verified].**

- Pipeline chèn system prompt nằm ở `open-sse/handlers/chatCore.js:308-333`
  (`applyReaAllow`, `injectCaveman`, `injectPonytail`, `injectCustomPrompt`; các injector trong
  `open-sse/rtk/caveman.js`, `open-sse/rtk/ponytail.js`, `open-sse/rtk/customPrompt.js`).
- Stream luôn được bọc qua `TransformStream` JS có logger/usage parser
  (`open-sse/handlers/chatCore/streamingHandler.js:20-75`; nhánh passthrough vẫn dùng
  `createPassthroughStreamWithLogger`).

**Liên hệ số đo [Đo được + Code verified].** Cùng body nhưng 9Router bị đội **+2841 prompt_tokens/request** (64 → 2905;
chỉ 896 token cached) và model trả lời ngắn hơn (median 14 vs 32). Đây là khác biệt workload **đã chứng minh**, và là
lời giải thích trực tiếp cho một phần chênh latency/throughput ở c thấp-trung bình: 9Router bắt upstream xử lý prompt
lớn hơn nhiều và model bị đổi hành vi; rsrouter pass-through đúng request client. Stream wrapper JS của 9Router là
một lớp xử lý chunk trên event loop so với Rust byte-forward của rsrouter.

### 3.3. Kết nối upstream (keep-alive / pool)

**rsrouter [Code verified].** Một `reqwest::Client` chia sẻ toàn process, dựng một lần trong `AppState`
(`src/state.rs:117-123`) với `connect_timeout = 10s` và timeout upstream từ config; các request dùng chung pool
connection/keep-alive của hyper. Chưa set tường minh `pool_max_idle_per_host`/TCP keepalive.

**9Router [Code verified].** Không phải điểm yếu rõ ràng: 9Router dùng undici `Agent`/`ProxyAgent` riêng có
`keepAliveTimeout`/`keepAliveMaxTimeout`, cache dispatcher theo key (`open-sse/utils/proxyFetch.js:307-330`), chọn
happy-eyeballs và TLS curve; executor opencode còn có nhánh `directFetch` / wreq TLS
(`open-sse/executors/opencode.js:464-476`). Có thể nói 9Router **đã có** keep-alive tinh chỉnh; không có bằng chứng
từ lần đo này cho thấy nó là điểm nghẽn chính. Đây là yếu tố cần loại trừ bằng profiling chứ không phải nguyên nhân
đã chứng minh.

### 3.4. SQLite, quota và ghi log trên hot path

**rsrouter [Code verified].**

- Mở DB: WAL, `synchronous=NORMAL`, `busy_timeout=5000`, `foreign_keys=ON`, `max_connections=8`,
  `min_connections=1`, `idle_timeout=600s` (`src/db/mod.rs:110-160`).
- Việc đọc: xác thực key vẫn `SELECT` theo key id (`src/client_key.rs:249-275`), xác minh argon2 được cache theo
  `auth_version` (`src/client_key.rs:306-334`); alias/target đọc SQL mỗi request (`src/routing/targets.rs:85-134`).
- Việc ghi: `quota::reserve` mở `BEGIN IMMEDIATE` và ghi `quota_window` **đồng bộ trước khi gọi upstream**
  (`src/proxy/mod.rs:378`; `src/quota/mod.rs:186-235`); response xong `quota::settle` cập nhật `quota_window`
  (+ đọc lại window, có thể update warning/last_used) **đồng bộ** (`src/proxy/mod.rs:577`; `src/quota/mod.rs:356-431`).
- `usage_log` thì đã được batch: writer task gom tối đa `BATCH_MAX = 200` dòng hoặc `ROUTER_USAGE_FLUSH_MS`
  (mặc định 250 ms) vào một `BEGIN IMMEDIATE` (`src/proxy/usage.rs:47,208-262`); queue đầy mới fallback ghi inline.
- Hệ quả: mỗi request vẫn có 2 lượt ghi SQLite đồng bộ (reserve + settle) tranh write lock; pool 8 connection.
  Đây là **điểm nghẽn tiềm năng của chính rsrouter** khi concurrency lớn hơn nhiều, dù lần đo này c=64 vẫn không lỗi.

**9Router [Code verified].**

- PRAGMA: WAL, `synchronous=NORMAL`, `temp_store=MEMORY`, `mmap_size=30MB`, **`cache_size=-64000` (64 MiB)**,
  `foreign_keys=ON`, `busy_timeout=5000` (`src/lib/db/schema.js`). Lưu ý 9Router có cache SQLite lớn hơn cấu hình
  mặc định của rsrouter — đây là lợi thế của 9Router, không phải nguyên nhân nó chậm.
- Mỗi request đọc settings/alias/combo/connection/API key từ SQLite đồng bộ: `getSettings` →
  `SELECT data FROM settings` (`src/lib/db/repos/settingsRepo.js:121-123`), `getModelAliases`
  (`src/lib/db/repos/aliasRepo.js:10-12`), `getComboByName` (`src/lib/db/repos/combosRepo.js:29-33`),
  `validateApiKey` (`src/lib/db/repos/apiKeysRepo.js:102-107`), chọn credential dưới `selectionMutex`.
- `saveRequestUsage` ghi **một transaction cho mỗi request** gồm: `SELECT` dedup, `INSERT usageHistory`,
  `SELECT` + `INSERT ... ON CONFLICT` `usageDaily`, `SELECT` + upsert `_meta totalRequestsLifetime`
  (`src/lib/db/repos/usageRepo.js:268-343`). Request-detail có buffer riêng (mặc định tắt observability;
  `src/lib/db/repos/requestDetailsRepo.js:10-30,90+`).
- Driver SQLite là native sync trên event loop (hoặc `sql.js` WASM chậm nếu native fail; `src/lib/db/driver.js:87-98`).

**Liên hệ số đo [Đo được — HYP-480].** Ở tải cao, 9Router cộng thêm nhiều truy vấn đọc đồng bộ + một transaction ghi
mỗi request + mutex chọn credential, tất cả chạy trên một event loop; đây là lời giải thích hợp lý cho p95/p99 nở
mạnh và throughput chững ở c=32/64. Về phía rsrouter, HYP-480 đo trực tiếp bằng timing nội bộ trên mock độ trễ 0
(xem `docs/bench.md` §HYP-480 và §4 dưới): từ c=64, chờ pool/write-lock chiếm phần lớn latency p50, với
`quota_reserve`/`quota_settle`/`key_select` và hai SELECT đọc là các bucket lớn nhất. `usage_log` đã ra khỏi hot
path nhưng **reserve + settle vẫn đồng bộ**, và đây là chỗ có bằng chứng đo được.

### 3.5. Tổng hợp ánh xạ số đo ↔ code

| quan sát | giải thích code | mức bằng chứng |
|---|---|---|
| c=1–4 tương đương, chênh trong nhiễu | latency upstream 3–7 s chiếm phần lớn thời gian; khác biệt proxy nhỏ | Đo được |
| 9Router +2841 prompt_tokens, completion median 14 vs 32 | pipeline chèn system prompt (`chatCore.js:308-333`); rsrouter chỉ patch model/không rewrite (`attempts.rs:882-896`) | Đo được + Code verified |
| rsrouter dẫn throughput từ c=8, mạnh nhất c=64 (+102 % stream, +168 % nonstream) | Rust Tokio đa luồng + pool reqwest chia sẻ vs Next.js/Node một event loop + wrapper JS; rsrouter batch `usage_log` (200 dòng) vs 9Router transaction ghi usage từng request; 9Router đọc settings/alias/credential mỗi request dưới mutex | Code verified + Đo được; **nguyên nhân định lượng: Giả thuyết chưa đo** |
| 9Router p99 tăng vọt ở c=32/64 (14–16 s) | node event loop/DB sync/mutex gây queueing; hoặc backpressure upstream do prompt lớn hơn | Giả thuyết chưa đo (chưa tách được khỏi workload) |
| rsrouter 0 lỗi ở 744/744 request | hot path không thấy lỗi trong cửa sổ này; quota write sync vẫn là rủi ro tiềm năng khi vượt c=64 | Đo được; rủi ro còn lại: Code verified |
| keep-alive/upstream pool | cả hai đều có keep-alive; 9Router còn tinh chỉnh undici Agent, nên không phải nguyên nhân chính đã chứng minh | Code verified (loại trừ giả thuyết đơn giản) |
| c=64/128: chờ DB/pool nội bộ chiếm 58–61 % latency p50 (nonstream), `db_acquire_us` p50 17,8–19,2 ms ở c=128 | `quota::reserve`/`quota::settle` ghi đồng bộ + `keys::select` `BEGIN IMMEDIATE` + 2 SELECT đọc trên pool `max_connections=8`, `busy_timeout=5000` | Đo được (local mock độ trễ 0; xem HYP-480) |

## 4. Đề xuất tối ưu cho rsrouter (xếp theo tác động ước tính, không sửa code trong HYP-476)

> **Cập nhật HYP-480 (16/12/2026):** bốn mục 1–4 đã được đo bằng timing nội bộ HYP-485 ở c=4,8,64,128
> (`scripts/qa/results/bench-concurrency-20261216-hyp480/`, phân tích ở `docs/bench.md` §HYP-480). Lần đo chạy
> local với router release `c53705e` trước mock độ trễ 0 (không có key live ở runner), nên là **upper-bound tranh
> chấp nội bộ**, không phải số live; kết luận dưới đây dựa trên các bucket đo được, không suy diễn throughput.
>
> **Cập nhật HYP-481 (16/12/2026, trước/sau HYP-492):** mục 1 đã được thử bằng code (HYP-492, merge `6f669a7`:
> bỏ write no-op `keys::record_success` + gom `quota::settle`/`release` vào write-behind writer cùng transaction
> `INSERT usage_log`, có ack) và đo lại trên 2 chiến dịch local mock 0 ms cùng máy 4 CPU
> (`scripts/qa/results/bench-concurrency-20261216-hyp481-{before,after}/`, phân tích ở `docs/bench.md` §HYP-481).
> Kết quả: giảm p50 ở c=32–64 nhưng **không** cải thiện ở c=128; xem chi tiết trong mục 1 dưới đây.

1. **Cao — giảm chi phí ghi đồng bộ của quota trên mỗi request. `[Đã làm phần lớn — HYP-492; kết quả trước/sau HYP-481: p50 giảm ở c=32–64, chưa giảm ở c=128]`**
   Trước tối ưu, `reserve` + `settle` là hai lượt ghi SQLite đồng bộ/request (`src/proxy/mod.rs:378,577`;
   `src/quota/mod.rs:186-235,356-431`), cạnh tranh write lock và pool 8 connection. Số đo HYP-480 ở c=128:
   `quota_reserve_us` p50/p95 = **8,9/18,9 ms** (nonstream) và **9,4/31,1 ms** (stream);
   `quota_settle_us` p50/p95 = **26,7/40,4 ms** (nonstream) và **30,3/52,1 ms** (stream); riêng hai bucket này
   cộng lại đã ~35,6 ms (nonstream) / ~39,7 ms (stream) p50.
   **Đã tối ưu (HYP-492, merge `6f669a7`):** bỏ write no-op `keys::record_success` (key sạch không còn
   `UPDATE provider_key`) và gom `quota::settle`/`release` + `last_used_at`/`warned_at` vào write-behind writer
   cùng transaction `BEGIN IMMEDIATE` với `INSERT usage_log`, chờ ack sau commit để giữ nguyên header
   `x-quota-*` và guard 429; `quota::reserve` vẫn đồng bộ `BEGIN IMMEDIATE` trước khi gọi upstream.
   **Kết quả trước/sau (HYP-481: before `39dd91e` → after `6f669a7`, local mock 0 ms, cùng máy 4 CPU, harness
   không đổi; chi tiết bảng + tỷ lệ % ở `docs/bench.md` §HYP-481):**
   - c=32: `quota_settle_us` p50 nonstream 11,1→7,25 ms (**−34,9 %**) / stream 9,65→6,43 ms (**−33,4 %**);
     `quota_reserve_us` p50 −25,9 % / −24,9 %; latency p50 49,1→39,5 ms (−19,6 %, nonstream), 71,5→62,1 ms
     (−13,1 %, stream).
   - c=64: `quota_settle_us` p50 nonstream 24,3→18,2 ms (**−24,9 %**) / stream 37,1→19,2 ms (**−48,2 %**);
     `db_acquire_us` p50 −14,5 % / −12,2 %; latency p50 101,9→90,3 ms (−11,4 %, nonstream) / 139,2→105,8 ms
     (−24,0 %, stream); throughput +16,4 % (nonstream) / +17,1 % (stream).
   - **c=128: chưa cải thiện.** Nonstream `quota_settle_us` p50 59,1→49,4 ms (−16,4 %) nhưng p95 98,9→234,9 ms
     (+137,6 %), latency p50 227,1→233,6 ms (+2,9 %), latency p95 330,4→414,7 ms (+25,5 %), throughput −5,9 %.
     Stream `quota_reserve_us`/`quota_settle_us`/`db_acquire_us` p50 +27,7…+53,1 %, latency p50 222,5→223,4 ms
     (ngang), throughput −1,5 %, tỷ lệ 5 bucket top-level p50 trên latency p50 63,4 %→91,3 %.
   - **p95 nhìn chung xấu đi** (chỉ 4/20 cặp field×c có p95 thấp hơn ở mỗi mode); c=8 nhiễu (n=32/cell, quá nhỏ
     để batch gộp nhiều request). **Không regression về đúng đắn:** 1856/1856 HTTP 200, `matchedEvents == requests`,
     `tx_busy_retries = 0`, 0 lỗi `database is locked`/`SQLITE_BUSY` trên cả 2 chiến dịch.
   - **Giới hạn:** mock 0 ms là upper bound nội bộ (không so được live, số tuyệt đối cũng không so trực tiếp HYP-480
     vì khác số CPU); mỗi nhánh chạy 1 lần nên chênh lệch nhỏ (<~10–15 %) có thể là nhiễu. Giả thuyết cho
     c=128/tail (chưa chứng minh): writer một connection + mỗi settle chờ ack phải flush ngay nên thành điểm
     tuần tự hoá ở tải cao.
   - **Phần còn lại sau tối ưu (số đo cùng lần HYP-481, đối chiếu thêm HYP-482/HYP-483 đã merge):** `keys::select`
     vẫn `BEGIN IMMEDIATE` mỗi request (`key_select_us` p50 10–39 ms ở c=64/128, gần bằng `quota_reserve_us`;
     `record_success` chỉ bỏ được UPDATE khi key sạch), `quota::reserve` vẫn sync là write-lock thứ hai/request, và
     `usage_log` vẫn là write nhiều nhất (1 dòng/request, gộp trong batch writer). Hai SELECT đọc (client
     key/targets) ở lần HYP-481 còn chờ pool 8–35 ms / 5–19 ms ở c=64/128 nhưng **HYP-482 đã giải quyết** bằng cache
     in-process (merge `786bde5`; đo lại `select_client_key_us`/`select_targets_us` còn 1,5–3 µs / 3–5 µs ở
     c=8/32/64 — đóng hướng mục 2), còn **HYP-483 đã đo và revert** việc nới `MAX_CONNECTIONS` 8 → 64 (chờ chuyển
     sang write lock, p95/p99 xấu hơn — giữ pool 8). Hướng còn lại của mục 1 là giảm số transaction ghi trên hot
     path (`keys::select` + `quota::reserve` vẫn sync = 2 write-lock/request); HYP-484 (HTTP client upstream) không
     có bằng chứng là nghẽn. Nếu muốn tối ưu tiếp c=128: xem xét ack settle không ép flush từng waiter (gộp nhiều
     waiter một batch) và đo lại với ≥3 lần lặp/nhánh (báo median p50/p95).
2. **Trung bình — giảm truy vấn đọc trên hot path. `[Đã đo lại HYP-482 (16/12/2026) — cache hiệu quả, đóng hướng này]`**
   Cache row client key (kèm `auth_version`), alias + target list theo TTL/invalidation để bỏ các `SELECT` mỗi
   request (`src/client_key.rs:249-275`, `src/routing/targets.rs:85-134`). Số đo HYP-480 ở c=128:
   `select_client_key_us` p50/p95 = **7,3/17,8 ms** (nonstream), **8,8/17,6 ms** (stream);
   `select_targets_us` p50/p95 = **7,5/17,7 ms** (nonstream), **8,3/14,0 ms** (stream); ở c=64 p95 là
   5,7–7,0 ms. Hai timing này bao gồm cả thời gian acquire connection đọc (không nằm trong `db_acquire_us`), nên
   bỏ được hai round-trip pool/request sẽ giảm áp lực pool rõ rệt; cần đo lại sau khi sửa pool để tách phần query
   thuần.

   **Kết quả HYP-482** (cache HYP-482a merge `786bde5`, baseline `6f669a7`, cùng harness local mock c=8/32/64,
   raw tại `scripts/qa/results/bench-concurrency-20261216-hyp482-{before,after}/`, chi tiết
   `docs/bench.md` §HYP-482): `select_client_key_us` p50/p95 giảm từ 0,14–12,0 ms / 0,93–212,9 ms xuống
   **1,5–3 µs / 3–4 µs**; `select_targets_us` từ 0,16–5,4 ms / 0,67–17,1 ms xuống **2–3 µs / 3–5 µs** trên mọi
   cell stream/nonstream c=8/32/64 — giảm 3–4 bậc độ lớn, hai round-trip đọc đã ra khỏi critical path. Phần chờ nội
   bộ còn lại vẫn là `db_acquire_us` / `quota_reserve_us` / `quota_settle_us` (pool + ghi quota), thuộc mục 1/3.
   Lưu ý run đơn trên runner dùng chung có nhiễu lớn nên throughput/latency end-to-end không dùng để quy kết nhân
   quả. **Khuyến nghị: giữ cache, đóng mục 2 — không cần thêm tối ưu SELECT trên hot path; dồn sang quota write
   path (mục 1) và pool/writer (mục 3).**
3. **Trung bình/thấp — tuning SQLite/pool. `[Có bằng chứng — đáng làm phần pool/writer; riêng mmap_size/cache_size chưa chứng minh]`**
   `db_acquire_us` p50 tăng từ ~0,05 ms ở c=8 lên **4,5–7,4 ms** ở c=64 và **17,8–19,2 ms** ở c=128; p95 ở c=128 là
   **28,2–40,1 ms** trên pool `max_connections=8` (`src/db/mod.rs:28,142-143`). `tx_begin_immediate_us` cũng tăng
   tương ứng (p95 31,9–42,2 ms ở c=128) trong khi `tx_busy_retries` = 0 — `busy_timeout=5000` (`src/db/mod.rs:118`)
   biến tranh chấp thành thời gian chờ chứ không thành lỗi/retry. Hướng có bằng chứng: tách/điều phối writer
   connection, tăng hoặc tách pool đọc/ghi, tránh giữ connection qua transaction dài (`src/db/mod.rs:419-480`), rồi
   đo lại `db_acquire_us`/`tx_begin_immediate_us`. `mmap_size`/`cache_size` (9Router dùng 30 MB/64 MiB —
   `src/lib/db/schema.js`) vẫn là giả thuyết chưa tách riêng trong lần đo này.
   **Cập nhật HYP-483 (16/12/2026):** đã đo A/B `MAX_CONNECTIONS` 8 → 64 (`docs/bench.md` §HYP-483,
   `scripts/qa/results/bench-concurrency-20261216-hyp483/`). `db_acquire_us` p95 giảm mạnh (nonstream c=64
   72,4 → 8,9 ms) nhưng chờ chuyển sang `tx_begin_immediate_us` p95 (stream c=64 116,3 → 847,9 ms,
   nonstream c=64 93,4 → 824,2 ms), throughput không tăng và p95/p99 xấu hơn ở c ≥ 32 — đã revert về 8.
   Tách writer connection không giải quyết giới hạn một writer lock của SQLite; ưu tiên vẫn là giảm transaction
   ghi/request (mục 1). `temp_store=MEMORY`/`mmap_size`/`cache_size` chỉ screening sơ bộ, không có thắng ổn định
   nên giữ mặc định.
4. **Thấp — tuning HTTP client upstream. `[Không có bằng chứng — bác bỏ ưu tiên ở vòng này]`**
   Mọi bucket timing nội bộ đo được đều tập trung ở DB/pool; ở c=128 (nonstream) tổng 5 bucket top-level chiếm
   **60,9 %** latency p50 (59 880 µs / 98,3 ms), và không có bucket nào đo thời gian chờ connection HTTP tới
   upstream. Chưa có bằng chứng `pool_max_idle_per_host`/TCP keepalive/HTTP2 (`src/state.rs:117-123`) là nghẽn,
   nên **bác bỏ việc ưu tiên sửa mục này** trước 1–3; nếu vẫn muốn xét, cần thêm instrumentation thời gian chờ
   connection/upstream với upstream thật trước khi kết luận.
5. **Không phải tối ưu code — tách phép đo thuần proxy.** Nếu muốn con số overhead router không lẫn prompt chèn,
   tắt injection phía 9Router (thao tác cấu hình ngoài repo) rồi chạy lại cùng harness với n≥30 mẫu/ô và soak
   15–30 phút; ghi CPU/lock/connection cả hai bên để chuyển các giả thuyết §3 sang bằng chứng định lượng.

## 5. Giới hạn của kết luận

- **Black-box, live upstream:** không có CPU/heap/lock/connection metrics của hai dịch vụ; chưa pin được workload
  thuần vì 9Router vẫn chèn +2841 prompt token và trả completion ngắn hơn.
- **n nhỏ:** c=1 (2 request/ô), c=4 (8 request/ô); p95/p99 ở các ô này nhiễu. c=32/64 có 64 request/ô nhưng c=64 chạy
  một round ở cửa sổ riêng sau lần chính.
- **Một alias/prompt:** chỉ `ds-flash`, prompt ngắn `c1-short-vi`, `max_tokens=32`; chưa đo prompt dài/code-heavy,
  stream dài, nhiều alias đồng thời hay soak dài.
- **HYP-480 là phép đo local, không phải live:** mock upstream độ trễ 0 + SQLite mới/trống trên runner 14 CPU; là
  upper-bound tranh chấp nội bộ, không dùng để so throughput với HYP-476. c=4/8 chỉ có 16/32 request/cell nên
  p95/p99 ở các mức đó nhiễu; `quota_settle_us` của stream chạy trong finaliser sau `[DONE]`, nên tỷ lệ "DB wait /
  latency" của stream là mức chiếm tài nguyên/chờ gián tiếp, không hoàn toàn trên đường trả response. Timing chưa
  tách thời gian acquire pool của read query khỏi thời gian chạy câu SELECT, và chưa đo thời gian chờ connection
  HTTP upstream.
- **HYP-483 đo trên host chia sẻ:** hai chiến dịch A/B chạy nối tiếp (10:08:34–10:09:13Z, 16/12/2026) trên runner
  cgroup 3 CPU/4 GiB nhưng chịu tải host ngoài container (`/proc/loadavg` ~14,7–15,8), nên throughput tuyệt đối
  (~100–222 req/s) thấp hơn HYP-480 và chỉ nên so cặp before/after cạnh nhau; 1856 request/chiến dịch, 0 lỗi,
  `tx_busy_retries = 0`. Cột `commit` trong `report.md`/`summary.json` là HEAD worktree lúc chạy (`f7d795b`),
  không phải commit build binary (`before` = `f9629d8`, `after` = `b6a8229`, revert ở `a93f2ad`).
- Vì vậy các % trong `docs/bench.md` là **quan sát trong cửa sổ đo**, không phải hằng số; kết luận nhân quả ở §3
  được đánh dấu rõ mức bằng chứng và cần profiling để xác nhận.
