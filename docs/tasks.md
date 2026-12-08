# Phân rã task — Router v1

Mỗi task = **1 issue, 1 PR** merge vào `main`, có acceptance criteria kiểm chứng được (lệnh + kết quả). Chuỗi tuần tự vì cùng một repo non trẻ, dùng chung `Cargo.toml`, `src/main.rs` (router registration) và `migrations/` → chạy song song sẽ conflict. Trạng thái: HYP-305 `todo`, HYP-306…HYP-311 `backlog`; thứ tự thực thi giữ bằng `stage` 1→7 của platform (mỗi issue 1 stage, stage trước xong mới promote stage sau — xem `## Sub-issue Creation`), **không** dùng `blocked-by` vì platform từ chối quan hệ block giữa cha và con.

Parent: **HYP-304**. Không có task Designer trong MVP: dashboard là bảng + form, layout/states đã chốt trong `docs/spec.md §3` và `docs/api.md §2`; Designer vào khi cần màn hình mới (v1.1).

| # | Task | Assignee | Depends on | Deliverable |
|---|---|---|---|---|
| T1 | Nền tảng: config, DB, crypto, Docker, health | Engineer | HYP-304 (spec duyệt) | `docker compose up` chạy, migrations + crypto có test |
| T2 | Admin auth + provider/alias CRUD (mã hoá key at-rest) | Engineer | T1 | CRUD qua UI, key chỉ lưu ciphertext |
| T3 | Client key + quota + rate limit | Engineer | T2 | Tạo/revoke key, chặn quota/rpm, cost đúng công thức |
| T4 | Proxy non-stream + `/v1/models` + usage log | Engineer | T3 | Pass-through bytes, log đủ trường |
| T5 | Proxy SSE streaming + ttft | Engineer | T4 | Stream nguyên văn, ttft/usage, client-close |
| T6 | Dashboard usage/quota/settings + export CSV | Engineer | T5 | Bảng usage, filter, export, settings |
| T7 | QA gate end-to-end trên Docker | QA | T6 | Verdict PASS/FAIL từng AC + bằng chứng |
| PR | Mở PR tổng kết + báo CEO merge | CTO | T7 | PR link, head SHA, bằng chứng |

---

## T1 — Nền tảng

**Phạm vi:** cargo workspace một crate; `config.rs` đọc env fail-fast; `db/` pool (WAL/busy_timeout/foreign_keys qua `after_connect`); `sqlx::migrate!` với `migrations/0001_init.sql`; `crypto/` (aes-gcm seal/open có AAD, argon2 hash/verify, `KeyVerifyCache`); `GET /healthz`, `GET /readyz`; `Dockerfile` multi-stage + `docker-compose.yml` + `.env.example` (chỉ tên biến); graceful shutdown; `LICENSE` (MIT); CI `cargo fmt --check`/`clippy -D warnings`/`test`.

**AC (kiểm chứng được):**
1. `cargo build --release && cargo clippy --all-targets -- -D warnings && cargo test` → exit 0.
2. Thiếu `ROUTER_MASTER_KEY` hoặc độ dài ≠ 32 byte → process exit 1, stderr nêu tên biến; có test `#[test]`.
3. Boot 2 lần trên cùng DB file → exit 0 cả hai (migration idempotent); `sqlite3 $DB ".tables"` có đủ 8 bảng + `v_usage_daily`.
4. `docker compose up -d` trên volume rỗng → `curl -fsS localhost:8080/healthz` = 200 và `/readyz` = 200 trong ≤ 10 s; `docker inspect` thấy `HEALTHCHECK` healthy.
5. Test crypto: seal→open roundtrip đúng; AAD khác → open lỗi; 2 lần seal cùng plaintext cho ciphertext khác nhau (nonce ngẫu nhiên).
6. `git grep -nE '(sk-[A-Za-z0-9]{20,}|ghp_|AKIA)'` không có kết quả ngoài fixture test giả.

## T2 — Admin auth + provider/alias CRUD

**Phạm vi:** login/logout, session DB + cookie + CSRF + lockout; `admin` module + askama templates + htmx vendored + `app.css`; CRUD provider (key upstream nhập 1 lần → mã hoá, **key tuỳ chọn**), header tĩnh `extra_headers_json`, **preset 4 provider**, toggle, archive, test connectivity; CRUD model_alias với 3 giá.

**Thay đổi phạm vi (CEO chốt, provider sắp dùng: OpenRouter, DeepSeek, Command Code, Ollama):**
- **Preset 4 provider** (`deepseek` mặc định, `openrouter`, `commandcode`, `ollama`) — chi tiết `base_url`, `auth_kind`, header gợi ý, model gợi ý, luật validate `http` cho Ollama: **`docs/providers.md`**. Preset chỉ là giá trị điền sẵn cho form, không tạo row, không nhánh code theo tên preset.
- **Ollama không có upstream key** → discriminator `provider.auth_kind` (`'bearer'` | `'none'`) qua `migrations/0002_provider_auth_kind.sql` (`ALTER TABLE ADD COLUMN`) + 2 trigger giữ bất biến “`none` ⇒ 3 cột key rỗng”, “`bearer` ⇒ cipher `v1:` + last4/fingerprint khác rỗng”. `POST /providers` không bắt buộc key; `test connectivity` và proxy không gửi `Authorization` khi `'none'`. **Không** dùng NULL + **không** rebuild bảng: sqlx SQLite luôn bọc migration trong transaction nên `PRAGMA foreign_keys=OFF` là no-op và rebuild fail ở COMMIT — xem `docs/schema.md` §3.
- **OpenRouter cần header tĩnh** → `extra_headers_json` (đã có trong schema) phải có form UI: thêm/xoá dòng name/value, value secret mã hoá per-value AAD `<uid>|header:<tên lowercase>`; **từ chối** `Authorization` + 11 header reserved.
- **Không hard-code provider**: DeepSeek vẫn là seed mặc định duy nhất; OpenRouter/Command Code/Ollama chỉ là dòng dữ liệu người dùng tạo.

**AC:**
1. Login sai 5 lần → `locked_until` set, login đúng vẫn bị chặn tới hết hạn (test tích hợp).
2. POST form không có/không đúng `_csrf` → 403.
3. Tạo provider qua UI → `SELECT api_key_cipher FROM provider` bắt đầu `v1:` và **không** chứa plaintext; HTML `/providers` chỉ có 4 ký tự cuối.
4. Sửa provider để trống ô key → `api_key_cipher` không đổi; nhập key mới → ciphertext đổi, `last4` đổi.
5. Archive provider còn alias live → 400 + message rõ; archive sau khi archive alias → OK.
6. `POST /providers/:id/test` trả `ok|unauthorized|unreachable|timeout`, không trả key.
7. `GET /providers` và `/models` không chứa chuỗi `ROUTER_MASTER_KEY`/plaintext key (test grep HTML body).
8. **Provider không key (Ollama)**: tạo provider để trống ô key → `auth_kind='none'`, cả 3 cột key **rỗng**, form lưu thành công, `GET /providers` và trang detail không lỗi; tick “xoá key” chuyển provider có key → không key → 3 cột rỗng + `auth_kind='none'`.
9. **Migration 0002 an toàn**: chạy `0001` + seed 1 provider có key + 1 alias + 1 usage_log, rồi `0002` → dữ liệu còn nguyên, `PRAGMA foreign_key_check` rỗng, FK còn enforce, insert `none` + key rỗng OK, insert `none` mà còn key bị trigger chặn, `bearer` mà key rỗng bị chặn.
10. **Test connectivity không auth**: provider không key trỏ wiremock trả 200 → `ok`; wiremock assert request **không** có header `Authorization`. Provider có key → có `Authorization: Bearer …`.
11. **Header tĩnh**: provider có `extra_headers_json = {"HTTP-Referer":"https://x","X-Title":"y"}` → request test/proxy mang **đủ** 2 header; value secret không xuất hiện plaintext trong DB (ciphertext `v1:`) và không lộ trong HTML.
12. **Preset chỉ là giá trị điền sẵn** (`docs/providers.md` §1, §2, §3): `GET /providers/new` có dropdown 4 preset; chọn `deepseek` → form điền `base_url=https://api.deepseek.com/v1` + gợi ý model `deepseek-flash`/`deepseek-v4-pro`; chọn `ollama` → `base_url=http://localhost:11434/v1`, `auth_kind='none'`, ô key để trống. `POST /providers` với provider **không** thuộc danh sách preset vẫn lưu được. `grep -rn preset src/proxy/` rỗng.
13. **Validate `base_url`** (`docs/providers.md` §4.2): **11 dòng assert**, một test mỗi dòng — `https` OK; `http://localhost:11434/v1`, `http://api.localhost/v1` (RFC 6761: `.localhost` special-use, luôn loopback), `http://host.docker.internal:11434/v1`, `http://127.0.0.1:11434/v1`, `http://[::1]:11434/v1`, `http://10.0.0.5:8000/v1`, `http://192.168.1.9:8000/v1`, `http://172.16.4.2:8000/v1` OK; `http://api.example.com/v1` → `400` message nêu tên `ROUTER_ALLOW_INSECURE_UPSTREAM` (và OK khi bật cờ); `http://10.0.0.5.example.com/v1` → `400` (không resolve DNS); `http://host.docker.internal.evil.test/v1` → `400` (chỉ đúng tên `host.docker.internal`, không suffix); `ftp://…` và URL có query/fragment → `400`; trailing `/` tự bỏ.
14. **`test connectivity` phân biệt được `/models` công khai** (`docs/providers.md` §4.4): có key → (i) `/models` không auth `401` + (ii) có auth `200` → `ok` **không** cảnh báo; (i) `200` + (ii) `200` → `ok` **kèm** cảnh báo `public_models`; (ii) `401` → `unauthorized`; lỗi mạng → `unreachable`; quá hạn → `timeout`. Không key → 1 request không auth, `ok` không cảnh báo. Không có request `POST /chat/completions` nào khi test.
15. **Lọc model gợi ý theo `supported_endpoints`** (`docs/providers.md` §3): wiremock `/models` trả 3 model, 1 model chỉ có `/messages` → danh sách gợi ý của preset `commandcode` còn 2 model; model không có `supported_endpoints` (OpenRouter/DeepSeek) → giữ tất cả.
16. **Header tĩnh không override auth** (`docs/providers.md` §4.1): `parse_extra_headers("Authorization: Bearer x")` là **lỗi**; từ chối cả 11 header reserved; provider `auth_kind='none'` **không** auth được qua header tĩnh (wiremock: request không có `Authorization`).

## T3 — Client key + quota + rate limit

**Phạm vi:** tạo key (plaintext 1 lần), revoke, rotate, sửa quota/kỳ/rpm/expires; middleware auth client key với cache; quota window lazy; guard chặn; token bucket; công thức cost.

**AC:**
1. Tạo key → response chứa `sk-lr-<12>_<43>`; DB chỉ có PHC argon2 (`$argon2id$`); request lại `/keys/new` hoặc reload không trả plaintext lần nữa.
2. Revoke → request kế tiếp (cùng giây) 401 `key_revoked` (chứng minh cache verify bị vô hiệu qua `auth_version`).
3. `expires_at` quá khứ → 401 `key_expired`.
4. `quota_period=day` → lần request đầu tạo `quota_window` với `period_start` = 00:00 UTC hôm nay; giả lập sang ngày mới (inject clock) → hàng mới.
5. `used_micro_usd >= quota_limit_micro_usd` → 429 `quota_exceeded`, wiremock assert **0** request upstream.
6. `rpm_limit=2` → request 3 trong 60 s → 429 `rate_limited` + `retry-after`; header `x-ratelimit-*` đúng số.
7. Bảng test cost (≥8 case: cached 0/khác 0, cached>prompt clamp, 0 token, làm tròn ceil) khớp `docs/schema.md §7.1`; `used_micro_usd` sau N request = Σ cost (±0).
8. `quota_period` đổi `day`→`month` khi đã có cửa sổ: ngày 1 đầu tháng tạo **2 hàng khác nhau** (`period_kind='day'` và `'month'`, cùng `period_start`) — chứng minh không dùng nhầm cửa sổ, `period_end` mỗi hàng đúng loại kỳ.
9. Admission đồng bộ: 2 request đồng thời khi còn 1 slot → đúng 1 nhận, 1 `429`; `pending_micro_usd > 0` trong lúc bay, về `0` sau khi xong; wiremock thấy đúng 1 request upstream.
10. Tràn số: alias ở **giá lớn nhất schema cho phép** (`price_out = 1e9` micro-USD/1M token) + `completion_tokens = 1e8` (trần DDL) → `cost_micro_usd = 1e11` chính xác (tính bằng i128 trung gian), **không** panic; nhánh clamp `i64::MAX` được cover bằng unit test với input vượt DDL (`cost::case_10`, có log `error`) vì input hợp lệ không thể chạm ngưỡng đó; tạo alias giá `> 1e9` bị từ chối bởi CHECK.

## T4 — Proxy non-stream + `/v1/models` + usage log

**Phạm vi:** `POST /v1/chat/completions` non-stream, `GET /v1/models`, mapping alias→provider, forward header/status/body, usage writer batching, `usage_log` + cộng quota.

**AC:**
1. Test wiremock: body nhận được ở upstream **bằng bytes** body client gửi (so `Vec<u8>`), kể cả key lạ/unicode.
2. Header `authorization` được thay bằng key upstream; `host` không forward; header khác (`x-custom`) forward nguyên.
3. Status + body + header upstream forward nguyên văn; response có `x-request-id` và `x-quota-*`.
4. Alias không tồn tại → 404 `model_not_found`, không gọi upstream.
5. Sau 1 request: `usage_log` có 1 hàng đủ trường (ts, key, alias, upstream_model, prompt/completion/cached, cost, status, latency); `quota_window.used_micro_usd` = cost.
6. `/v1/models` chỉ trả alias `enabled=1` + provider live.
7. Log stdout (JSON) không chứa nội dung `messages` (test bắt stdout khi chạy request có marker string, assert không xuất hiện).

## T5 — Proxy SSE streaming + ttft

**Phạm vi:** forward SSE theo chunk, tee-parser usage, ttft, client-close handling, retry policy.

**AC:**
1. Fixture SSE của wiremock → client nhận **đúng chuỗi byte** (so toàn bộ body stream); không thêm/xoá event, không đổi thứ tự.
2. Chunk đầu tới client trước khi upstream kết thúc (wiremock delay 200 ms giữa chunk): `ttft_ms` < `latency_ms`, cả hai > 0.
3. Chunk cuối có `usage` → `usage_source='upstream'`, token/cost đúng.
4. Không có usage → `usage_source='missing'`, token NULL, cost 0; dashboard `requests_missing_usage` tăng.
5. Client đóng kết nối giữa stream → `usage_log` vẫn có hàng `outcome='client_closed'` (test drop future).
6. Lỗi upstream trước byte đầu → status lỗi + `outcome='upstream_error'`; không retry sau khi đã gửi byte (test đếm request upstream).

## T6 — Dashboard usage/quota/settings + CSV

**Phạm vi:** `/`, `/usage` (filter + cursor pagination), `/usage/export.csv`, `/settings`, `/sessions`, hiển thị quota/badge.

**AC:**
1. `/` hiển thị cost 14 ngày lấy từ `v_usage_daily`, badge "thiếu usage", top 5 key theo cost.
2. `/usage` filter (khoảng thời gian/key/alias/outcome/missing) + phân trang cursor: trang 2 không lặp/không mất hàng (test 250 hàng).
3. CSV export dùng đúng filter, header cột đúng, có `request_id`; export 10k hàng không OOM (stream).
4. `/settings` sửa `usage_retention_days`/`warn_ratio_default` → có hiệu lực ngay cho request kế tiếp (không restart).
5. Không trang HTML nào chứa plaintext upstream key / client secret (grep toàn bộ output của 8 trang).
6. Số query DB cho 1 trang `/usage` ≤ 3 (đếm bằng `tracing` hoặc middleware test) — không N+1.

## T7 — QA gate end-to-end

**Phạm vi:** nghiệm thu độc lập (không dùng lại test/output của Engineer). Môi trường: `docker compose up` volume rỗng, upstream = wiremock local, không dùng provider thật, không dùng key thật.

**AC / ma trận bắt buộc:**
1. Đối chiếu **từng** mục 1–7 trong phạm vi MVP (`docs/spec.md`), ghi PASS/FAIL + lệnh + output ngắn.
2. Pass-through: so hash body/stream với fixture; khẳng định không rewrite.
3. Quota: chặn đúng, ngưỡng cảnh báo, và admission **đồng bộ**: bắn 2 request đồng thời khi còn 1 slot → đúng 1 request được nhận, request kia `429 quota_exceeded` (chứng minh `pending_micro_usd` được giữ trước khi gọi upstream); `pending` trả về 0 sau khi cả hai xong.
4. Revoke key có hiệu lực tức thời (không cần restart, không chờ TTL).
5. Cost: 3 case (non-stream, stream có usage, cached token) khớp công thức tính tay.
6. Docker: `docker compose up` từ volume rỗng → healthy; `docker compose down && up` giữ nguyên dữ liệu.
7. Không secret: grep repo + grep log container + `sqlite3 .dump | grep -i 'sk-'` không thấy plaintext key (client secret cũng không).
8. **Preset 4 provider** (`docs/providers.md`): tạo được provider từ cả 4 preset qua UI (DeepSeek mặc định / OpenRouter / Command Code / Ollama); provider Ollama lưu `auth_kind='none'` không key và `test connectivity` gọi `/models` không kèm `Authorization`; `http://localhost:11434/v1` tạo được còn `http://api.example.com/v1` bị `400`; tạo provider ngoài danh sách preset vẫn chạy. Dùng wiremock, **không** gọi provider thật.
9. Báo cáo có verdict cuối `PASS`/`FAIL`; FAIL phải nêu danh sách lỗi tái hiện được (lệnh + kỳ vọng vs thực tế).

## PR (CTO)

Gom bằng chứng T1–T7, mở PR (title chứa `HYP-304`), mô tả: phạm vi, danh sách file chính, bảng AC ↔ bằng chứng, rủi ro đã biết (§7.4 spec), hướng dẫn `docker compose up` cho reviewer, đề nghị CEO merge.

---

# Giai đoạn 2 — Routing 2 tầng (HYP-352)

Spec đã chốt: **`docs/routing.md`**. Chuỗi dưới đây tuần tự: T8 (schema + key CRUD) → T9 (target CRUD)
→ T10 (routing engine) → T11 (QA gate) → T12 (PR). Mỗi task 1 issue, 1 PR, cùng chạm `migrations/`,
`src/proxy/` và template nên **không** chạy song song.

| # | Task | Assignee | Depends on | Deliverable |
|---|---|---|---|---|
| T8 | Schema `0003` + key pool CRUD | Engineer | HYP-352 (spec duyệt) | `provider_key` có thật, backfill đúng, UI key list/add/test |
| T9 | Alias nhiều target + CRUD | Engineer | T8 | `model_alias_target`, form nhiều target có thứ tự |
| T10 | Routing engine: strategy + cooldown + retry matrix | Engineer | T9 | proxy thử key/target theo spec, `attempt_trail` |
| T11 | QA gate routing | QA | T10 | verdict PASS/FAIL từng AC |
| T12 | PR tổng kết | CTO | T11 | PR link + head SHA + bằng chứng |

## T8 — Schema `0003` + key pool CRUD

**Phạm vi:** `migrations/0003_provider_keys.sql` theo `docs/routing.md §7` (3 bảng + ALTER + backfill +
trigger), `src/crypto/mod.rs` thêm AAD cho `provider_key`, `src/admin/providers.rs` + template cho danh
sách key (thêm/bật/tắt/đổi thứ tự/xoá/test), snapshot DB trước khi migrate (`VACUUM INTO`).

**AC (kiểm chứng được):**
1. `cargo test --test migrations_0003` chạy trên DB **production-shaped** (2 provider bearer, 1 provider
   `none`, 2 alias, 5 usage row) → sau `0003`: mỗi provider bearer có đúng 1 `provider_key`, plaintext
   giải mã được với AAD cũ (`aad_kind='provider_uid'`), `provider.api_key_*` rỗng, mỗi alias có đúng 1
   target khớp provider/model/giá cũ; boot lần 2 exit 0.
2. Trigger: xoá/tắt key cuối cùng của provider bearer → `RAISE(ABORT)`; thêm key vào provider
   `auth_kind='none'` → abort; ghi `provider.api_key_cipher` → abort; sửa `priority` target → mirror
   `model_alias` đổi theo (test SQL trực tiếp, không qua HTTP).
3. `provider_key` trùng `api_key_fingerprint` trong cùng provider → bị từ chối 400 kèm thông báo.
4. Thêm key qua UI: hiện `last4` sau khi lưu, không bao giờ trả plaintext trong HTML/JSON (test assert
   body không chứa key đã nhập); `aad_kind` của key mới = `provider_key_uid`.
5. Snapshot: boot với migration chưa áp dụng tạo `/data/backup/pre-migrate-0003-*.db`; boot lần 2 không
   tạo thêm.
6. `git grep -nE 'api_key_cipher' src/` không còn đường đọc key từ bảng `provider`.

## T9 — Alias nhiều target

**Phạm vi:** CRUD target (`src/admin/models.rs` + template), mirror trigger đã có ở T8, `/v1/models`
lấy `owned_by`/`context_window` từ target nhỏ nhất.

**AC:**
1. Tạo alias với 3 target (2 provider khác nhau) qua UI → lưu đúng thứ tự `priority`; đổi thứ tự bằng
   ↑/↓ → thứ tự trong DB và trong `/v1/models` đổi theo.
2. Alias 0 target live → không lưu được (400 + thông báo), alias cũ 1 target vẫn sửa được bình thường.
3. `target_strategy='round_robin'` + `sticky_limit` lưu được; giá trị ngoài 1..100 bị từ chối.
4. `ux_mat_triple`: thêm trùng `(alias, provider, model)` → từ chối.
5. `/v1/models` shape không đổi (test so khớp JSON schema cũ).

## T10 — Routing engine

**Phạm vi:** `src/routing/` (classify lỗi, select key, chọn target), `src/proxy/mod.rs` vòng attempt,
`usage_log` nhận cột mới, `/settings` không đổi.

**AC:**
1. `fill_first`: wiremock 401 ở key priority 0 → tự chuyển key priority 10, key 0 có `cooldown_until`
   ~600 s; request kế tiếp **không** chạm key 0; sau khi hết cooldown (đồng hồ inject) key 0 được dùng lại.
2. `round_robin` key: 10 request với 3 key, `sticky_limit=1` → phân bố 4/3/3, không lặp liên tiếp
   (test đọc `last_used_at`/`consecutive_use_count` trong DB, không đọc RAM).
3. Alias `fallback`: target 1 trả 404 → sang target 2 và **không** thử key thứ 2 của target 1 (đếm
   request ở wiremock).
4. Alias `round_robin` + `sticky_limit=2`: 4 request → 2 target × 2 request, cursor bền qua restart
   (tạo lại `AppState`, đọc `rotation_cursor`).
5. 429 có `retry-after: 7` → cooldown ≥ 7 s và response client mang `retry-after` nhỏ nhất của lần lỗi.
6. Timeout **không** retry (wiremock delay > timeout → đúng 1 request tới upstream, client nhận 504);
   lỗi sau frame SSE đầu → không retry, kết nối bị cắt.
7. Trần: `ROUTER_MAX_ATTEMPTS=2` với 3 key lỗi → đúng 2 request ở upstream, `attempt_count=2`,
   `attempt_trail` có 1 entry (không chứa header/body/key).
8. Hết đường vì mọi key cooldown → `429 all_keys_cooling`, không có request nào tới upstream.
9. Bất biến quota/cost: 1 request trải 3 attempt → đúng **1** hàng `usage_log`, `used_requests` +1,
   `cost_micro_usd` theo giá của target thắng (test 2 target giá khác nhau).
10. `ROUTER_MAX_ATTEMPTS=1` → hành vi y hệt hiện tại (không retry); toàn bộ test cũ vẫn xanh.
11. `cargo clippy --all-targets -- -D warnings && cargo test` exit 0.

## T11 — QA gate routing

**Phạm vi:** nghiệm thu độc lập trên `docker compose up` + wiremock; **không** dùng lại output của
Engineer.

**AC / ma trận bắt buộc:**
1. Đối chiếu từng AC của T8/T9/T10 + từng mục §3–§8 của `docs/routing.md`: PASS/FAIL kèm lệnh + output.
2. Migration trên volume có dữ liệu thật (seed bằng app bản trước): key cũ vẫn hoạt động sau nâng cấp
   mà **không** cần nhập lại (chứng minh AAD cũ), alias cũ route đúng.
3. Không rò secret: grep HTML của mọi trang provider/alias/usage + `sqlite3 .dump | grep -i 'v1:'` →
   chỉ ciphertext; log container không chứa key/header.
4. Failover thật: key 1 trả 401 → request vẫn 200 từ key 2; `usage_log.provider_key_id` trỏ key 2.
5. `docker compose down && up` giữ nguyên cooldown/cursor (state trong DB, không mất khi restart).
6. Verdict cuối `PASS`/`FAIL`; FAIL nêu danh sách lỗi tái hiện được.

## T12 — PR

Gom bằng chứng T8–T11, mở PR (title chứa `HYP-352`), mô tả: phạm vi, file chính, bảng AC ↔ bằng chứng,
kế hoạch rollback (`docs/routing.md §7.4`), rủi ro (§12), hướng dẫn reviewer thử failover bằng wiremock,
đề nghị CEO merge.

---

# Luật bằng chứng: local vs CI (HYP-401)

Đo được: run Engineer HYP-398 mất **115 phút**, trong đó **83 phút là chờ** (3 vòng
`for i in $(seq 1 60); sleep 20` = 50 phút, 2 vòng `gh pr checks --watch` = 28 phút) và ~36 phút
cargo thật. Phần lớn thời gian đó không tạo ra bằng chứng nào mới — nó chỉ lặp lại việc CI đã làm,
trên một máy chậm hơn, không có cache ấm, và **không** phải thứ reviewer tin.

Luật dưới đây chia việc kiểm thành hai tầng và nói rõ tầng nào là bằng chứng.

## 1. Local — chỉ những gì nhanh và bắt lỗi ngay

Bắt buộc trước khi push:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --test <file-bị-ảnh-hưởng>     # đúng file integration test liên quan
```

- **`fmt` + `clippy` luôn chạy đủ** — hai lệnh này tính bằng giây tới ~2 phút và là gate thật
  (`-D warnings`). Không có lý do gì để CI phát hiện một warning mà local đã thấy.
- **Test local chạy đúng file bị ảnh hưởng**, không chạy cả bộ: sửa `src/admin/providers.rs` thì
  `cargo test --test providers --test provider_keys`; sửa proxy thì `--test proxy --test streaming`.
- **Không build `--release` local để "verify"**: profile đó không phải thứ PR ship. `cd.yml` build
  đúng Dockerfile, đó mới là phép kiểm compile release.
- **Không `docker compose up` để tự verify** trước khi bàn giao: image được build sau merge, bước
  kiểm tay nằm trong [`docs/ci.md § Lớp kiểm đã bỏ`](ci.md) và chạy sau deploy.

## 2. CI — toàn bộ bộ test, và là bằng chứng duy nhất được tính

- `cargo test --all-targets` (369 test / 25 file integration + unit) chạy **chỉ trên CI**. Máy
  runner ấm cache làm việc này nhanh hơn và song song với các job khác; chạy lại local chỉ tốn
  thời gian run mà không thêm thông tin.
- **Bằng chứng bàn giao = URL CI xanh cho đúng head SHA**, không phải log local. Một comment
  "test local pass" không được tính là AC đạt, vì nó không chứng minh được commit nào đã được kiểm.
- Nếu CI đỏ: đọc log job, sửa, push — **không** chạy lại toàn bộ suite local để đoán.

## 3. Chờ CI bằng wakeup, không bằng `sleep`

**Cấm** trong foreground: `gh pr checks --watch`, `gh run watch`, `for … sleep`, `until … sleep`.
Đó chính là 78 phút trong run HYP-398, và mọi tool call kiểu này đều có nguy cơ treo tới khi
watchdog cắt run (xem mục chống treo run trong `AGENTS.md`).

Đúng: push xong thì **kết thúc turn**, để platform đánh thức lại khi CI xong:

```bash
multica issue wakeup create <issue-id> --until-pr checks --expires-in 6h
```

Điều kiện `--until-pr checks` cần PR đã được **link vào issue** (title/body chứa mã issue, hoặc
`multica issue pull-requests link <issue-id> <pr-url>`). Run sau đọc kết quả CI và báo PASS/FAIL —
đó là run có bằng chứng, không phải run push.

Ngoại lệ duy nhất: khi comment/AC **yêu cầu rõ** kết quả CI trong cùng turn, gom thành **một**
lệnh blocking (`gh pr checks <pr> --watch`) thay vì nhiều vòng poll.


