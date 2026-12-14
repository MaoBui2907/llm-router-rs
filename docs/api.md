# API — proxy + admin

Base: `http://<host>:8080`. Không có prefix `/api` cho proxy (OpenAI-compatible), admin dùng path riêng.

## 1. Proxy (OpenAI-compatible)

Auth: `Authorization: Bearer sk-lr-<key_id>_<secret>`. Thiếu/sai → `401`.

### `POST /v1/chat/completions`

- Body: **pass-through nguyên văn trừ `model`** tới upstream `POST {provider.base_url}/chat/completions`. `model` client gửi là **alias**; router splice **duy nhất** giá trị đó thành `model_alias_target.upstream_model` rồi forward **nguyên byte phần còn lại** (thứ tự key, float, escape unicode, field lạ, `messages`, `stream` — xem `tests/proxy.rs::the_upstream_receives_the_client_body_byte_for_byte_except_model`). Alias trùng id upstream ⇒ **không** patch, byte y hệt client. Body không patch được (ví dụ `model` không phải string) ⇒ forward nguyên văn + `tracing::warn`, **không** trả lỗi — upstream sẽ là bên từ chối. Router chỉ **đọc** thêm `stream` để routing/log; không serialize lại body, không sửa `messages`, không chèn field.
- Header forward: mọi header của client **trừ** `host`, `authorization`, `content-length`, `user-agent`, `connection`, `keep-alive`, `transfer-encoding`, `te`, `upgrade`, `trailer`, `proxy-authenticate`, `proxy-authorization` (và **mọi** header tiền tố `proxy-`), cộng **mọi tên header được liệt kê trong giá trị `Connection`** của client (parse danh sách phân tách bằng dấu phẩy, so khớp không phân biệt hoa thường — RFC 7230 §6.1). Header mới: `User-Agent: rs-router/<CARGO_PKG_VERSION>` (hằng `ROUTER_USER_AGENT`, `src/proxy/attempts.rs` — **luôn** thay UA do client đặt; edge provider chặn theo dấu vân tay UA, xem `docs/routing.md §5`), `Authorization: Bearer <upstream key>`, `x-request-id` (uuid v7), `accept-encoding: identity` khi stream.
- Response: status + header + body upstream, không biến đổi. Header bị bỏ: hop-by-hop, `content-length`, `server`, `proxy-*`, và mọi tên nằm trong `Connection` của upstream; router giữ `x-request-id`/`x-ratelimit-*`/`x-quota-*` của chính nó.
- Stream (SSE — triển khai ở T5, HYP-309): khi body có `"stream": true` **và** upstream trả `content-type: text/event-stream` (status 2xx), router forward **từng `Bytes` frame nguyên văn** qua `Body::from_stream`; **không** đệm, **không** thêm/sửa/xoá event, **không** đổi thứ tự. Response của router mang `content-type` của upstream, thêm `cache-control: no-cache` và `x-accel-buffering: no`, và **không** có `content-length`. Request tới upstream mang `accept-encoding: identity` (stream nén sẽ phá vỡ byte-identical và tee-parser).
  - `stream: true` mà upstream trả JSON (kể cả body lỗi) → router đi đường buffered như request thường; status + body upstream vẫn forward nguyên văn.
  - Upstream trả 4xx/5xx cho một request `stream: true` (JSON, không phải SSE): status + body forward nguyên văn, `usage_log.outcome='upstream_error'`, `stream=1`.
  - Lỗi transport **giữa** stream → router cắt kết nối (không kết thúc body sạch, để client SSE biết câu trả lời chưa xong), ghi `outcome='upstream_error'`, **không** retry.
  - Client đóng **giữa** stream (trước frame kết thúc `data: [DONE]`) → ghi `usage_log` `outcome='client_closed'`; `usage` đã parse được trước khi đóng vẫn được tính tiền, chưa từng có `usage` thì `usage_source='missing'` (`docs/spec.md §7.3`). Đóng **sau** `data: [DONE]` là câu trả lời đã xong → `outcome='ok'`, không tính là ngắt stream.
  - `ttft_ms` = lúc frame đầu tiên được đưa cho client; `latency_ms` = tổng tới khi stream kết thúc.
  - `x-quota-used-micro-usd` trên response stream là cửa sổ **trước** request này (chi phí chỉ biết khi event cuối tới); số đã settle hiện trên dashboard/`quota_window` ngay sau đó.
- Timeout: `ROUTER_UPSTREAM_TIMEOUT_SECS` (mặc định 600) cho toàn bộ request; connect timeout 10 s.
- Retry: **không retry** ở MVP. POST `/v1/chat/completions` không idempotent — timeout trước byte đầu **không** chứng minh upstream chưa xử lý/trừ tiền, retry = double-charge. Chỉ thêm khi upstream có idempotency key.
  - Ngoại lệ duy nhất đã triển khai (T4, HYP-308): **connect failure** (TCP/TLS handshake chưa xong — request chưa hề được gửi đi) được thử lại **1 lần**. Đây không phải timeout, nên không có nguy cơ double-charge. Timeout vẫn **không** retry.
  - **Đã triển khai ở T10 (HYP-356), theo `docs/routing.md §5–§6`:** retry mở rộng sang target/key khác **chỉ khi** có bằng chứng upstream chưa xử lý (connect chưa xong, hoặc đã có response 4xx/5xx và chưa có byte nào tới client), trần `ROUTER_MAX_ATTEMPTS` (mặc định 5) + `ROUTER_RETRY_DEADLINE_MS` (mặc định 60000); timeout và mọi lỗi sau byte đầu vẫn **không** retry. `ROUTER_MAX_ATTEMPTS=1` tắt sạch, về đúng hành vi trước T10. Mỗi cặp `(target, key)` chỉ thử một lần cho một request khách.

Ví dụ (không stream):

```bash
curl -s http://localhost:8080/v1/chat/completions \
  -H "Authorization: Bearer $ROUTER_CLIENT_KEY" \
  -H "Content-Type: application/json" \
  -d '{"model":"ds-flash","messages":[{"role":"user","content":"ping"}]}'
```

Router thêm vào response header của mình (không đụng body):
`x-request-id`, `x-ratelimit-limit-requests`, `x-ratelimit-remaining-requests`, `x-ratelimit-reset-requests`, `x-quota-limit-micro-usd` (nếu có), `x-quota-used-micro-usd`, `x-quota-warning: 1` khi vượt ngưỡng cảnh báo.

**Usage của stream:** provider chỉ trả `usage` khi client tự đặt `stream_options.include_usage` — pass-through cấm router tự thêm field đó. Thiếu `usage` ⇒ `usage_log` có `prompt/completion/cached_tokens = NULL`, `cost_micro_usd = 0`, `usage_source='missing'`; dashboard đếm `requests_missing_usage` (view `v_usage_daily`) và hiện badge "thiếu usage". Không ước lượng bằng tokenizer.

**Cost do upstream báo (HYP-464):** khi `usage` có `cost` / `opencode.list_cost` / `opencode.allowance` / `opencode.billing_source`, router lưu chúng vào bốn cột `upstream_*` của **cùng** dòng `usage_log` (`docs/schema.md §7.4`). `cost_micro_usd` (giá alias × token) và mọi quyết định quota **không đổi**; response vẫn forward nguyên văn, router chỉ đọc thêm. Không có mấy field đó ⇒ bốn cột NULL, không phải 0. Stream: khối billing cuối cùng không rỗng trong event `usage` thắng.

### `POST /v1/systemone`

Plane **decision** — cùng một engine với `/v1/chat/completions` (HYP-408, HYP-413). HYP-413 stage 2: route, gate, key pool, retry, quota, `usage_log` là **của chat**; chỉ khác hai thứ — đường dẫn upstream và cách đọc `usage`.

- Body: `state` + `questions` (Verathos System One), `model` = **alias** của plane `decision`. Router patch **duy nhất** giá trị `model` thành `model_alias_target.upstream_model` rồi forward **nguyên byte phần còn lại** (`state`, `questions`, `images`, thứ tự key, dạng số, escape unicode — xem `tests/systemone.rs::ac2_the_upstream_body_differs_from_the_client_body_only_in_model`). Alias và upstream model trùng tên ⇒ **không** patch gì, forward y nguyên. Body không patch được (ví dụ `model` không phải string) ⇒ forward nguyên văn + `tracing::warn`, **không** trả lỗi — upstream sẽ là bên từ chối.
- Upstream: `POST {provider.base_url}/systemone` (preset `verathos` đã có `base_url=https://verathos.ai/v1`), chọn theo `plane` của target — **không** branch theo `preset_slug`.
- `POST /systemone` (không `/v1`) → `308` sang `/v1/systemone`; body chỉ được parse **một lần**, bởi handler thật.
- `stream` không tồn tại ở plane này: `"stream": true` bị bỏ qua (không forward SSE), response luôn buffered.
- Gate y hệt chat, cùng thứ tự: `401` → `429` (rpm) → `413`/`400` → `404`/`400 plane_mismatch`/`403` → quota → upstream → settle → `usage_log`. `MAX_BODY_BYTES = 10 MB` dùng chung.
- Alias của plane `llm` gọi `/v1/systemone` (và ngược lại) → **`400 plane_mismatch`**, **không** gọi upstream lần nào, **không** fallback sang plane kia. Đây là lý do `plane` phải là dữ liệu đã lưu (`model_alias.plane`), không phải suy ra từ route.
- `usage`: System One trả `usage.input_tokens` (đã bao gồm token của `images`) và **không** có completion token ⇒ `prompt_tokens = input_tokens`, `completion_tokens = 0`, `cached_tokens = 0`, `usage_source='upstream'`; giá tính theo `price_in` (ceil micro-USD, request 1 token vẫn tốn ≥ 1 micro-USD). Không có `usage` ⇒ giữ đúng quy ước cũ: token `NULL`, `cost_micro_usd = 0`, `usage_source='missing'`.
- Một request khách = **một** dòng `usage_log`, dù retry bao nhiêu lần; `attempt_count`/`attempt_trail` như chat.

```bash
curl -s http://localhost:8080/v1/systemone \
  -H "Authorization: Bearer $ROUTER_CLIENT_KEY" \
  -H "Content-Type: application/json" \
  -d '{"model":"d3-mini","state":"Khách đòi hoàn tiền…","questions":{"team":{"type":"choice","criteria":{"billing":"refunds","technical":"bugs"}}}}'
```

Response là body của Verathos, nguyên văn (`answers`, `usage`, `receipt` — kể cả `receipt.signature`; router không xác minh chữ ký, việc đó thuộc caller). Ngoài ra router thêm các header `x-request-id`/`x-ratelimit-*`/`x-quota-*` như chat.

### `GET /v1/models`

Trả các alias đang bật (provider live). Shape giống OpenAI:

```json
{"object":"list","data":[
  {"id":"ds-flash","object":"model","owned_by":"deepseek","context_window":65536,"plane":"llm"},
  {"id":"ds-pro","object":"model","owned_by":"deepseek","context_window":65536,"plane":"llm"}
]}
```

Alias bị tắt/archived hoặc provider bị tắt → không xuất hiện. `owned_by` = `provider.name`. Khi alias có nhiều target (`docs/routing.md §3`), `owned_by`/`context_window` lấy theo target live có `(priority, id)` nhỏ nhất.

`plane` (HYP-413) là **trường mới** so với bản trước: giá trị `llm` hoặc `decision`, đúng bằng `model_alias.plane` của dòng đó. Client OpenAI-compatible strict có thể bỏ qua trường lạ; client nào reject unknown field thì đây là thay đổi cần biết.

Query `?plane=` (HYP-413): mặc định `llm` (giữ đúng danh mục chat cũ). `?plane=decision` trả danh mục System One — cùng shape, chỉ khác nguồn (alias plane `decision` + provider `supports_decision=1`). Giá trị khác `llm`/`decision` → **`400 invalid_request`** kèm message `unknown plane …`, **không** trả danh sách rỗng (rỗng trông giống "chưa cấu hình gì").

### `GET /healthz`, `GET /readyz`

Không auth. `healthz`: `200 {"status":"ok"}` khi process sống, không chạm DB (dùng cho Docker HEALTHCHECK). `readyz`: `200` khi `SELECT 1` OK **và** master key đã nạp; `503` kèm `{"status":"degraded","reason":"db"|"crypto"}`.

## 2. Admin web (HTML + htmx)

Auth: cookie `router_session` (HttpOnly, SameSite=Lax). Mọi `POST` cần CSRF token (hidden input `_csrf`). Không có auth → `302 /login`; CSRF sai → `403`.

| Method | Path | Việc |
|---|---|---|
| GET | `/login` | form đăng nhập |
| POST | `/login` | tạo session, set cookie, `302 /` |
| POST | `/logout` | xoá session hiện tại |
| GET | `/` | dashboard: 14 ngày cost/token, request lỗi, badge thiếu usage, top key, trạng thái provider |
| GET | `/providers` | grid **cố định theo preset** (HYP-405): đúng 1 card mỗi `PRESETS` + 1 card mỗi row không thuộc preset; không hiện key, chỉ số key trong pool + `…last4`; `enabled` toggle inline; `?open={slug}` mở sẵn hộp thoại của card |
| GET | `/providers/dialog?preset={slug}` \| `?id={id}` | **fragment** thân `<dialog>`: cấu hình kết nối + test + pool key đầy đủ (HYP-405). Preset chưa có row ⇒ form bật/tạo row lười. Trả về không có `<html>`, để htmx đắp vào `#provider-dialog-body` |
| POST | `/providers/preset/:slug/enable` | dựng row `provider` từ preset (uid sinh ở app, `name`=slug, `base_url`/`auth_kind` theo preset) rồi bật — đây là switch của card "chưa cấu hình". Row đã có ⇒ chỉ bật. 302 → `/providers?open={slug}&ok=provider_created\|provider_toggled` |
| GET | `/providers/new`, `POST /providers` | tạo provider (key upstream nhập 1 lần, lưu mã hoá). Form có dropdown **4 preset** (`deepseek` mặc định, `openrouter`, `commandcode`, `ollama` — chỉ điền sẵn `base_url`/`auth_kind`/model gợi ý, không tạo row: `docs/providers.md`). **Key là tuỳ chọn** — `auth_kind='none'` = provider không cần auth (Ollama/LM Studio/vLLM local); form có `extra_headers_json` (name/value, thêm/xoá dòng) cho header tĩnh kiểu OpenRouter `HTTP-Referer`/`X-Title`, **từ chối** tên `Authorization` và 11 header reserved (`docs/providers.md` §4.1) |
| GET | `/providers/:id` | sửa provider; ô key trống = giữ nguyên; có giá trị = thay. Provider `auth_kind='none'`: ô key trống + nhãn "không dùng key"; tick "xoá key" để chuyển provider có key → không key |
| POST | `/providers/:id` | cập nhật |
| POST | `/providers/:id/toggle` | bật/tắt |
| POST | `/providers/:id/test` | gọi `GET {base_url}/models`; `auth_kind='bearer'` thì gửi `Authorization: Bearer`, **`'none'` thì gọi không auth** → `ok/unauthorized/unreachable/timeout` (không trả key, **không** gọi `POST /chat/completions`). Vì OpenRouter/Command Code trả `/models` 200 **không cần key**, `bearer` cần **hai** request (không auth rồi có auth) để phân biệt — ma trận ở `docs/providers.md` §4.4 |
| GET | `/providers/:id/models` | fragment HTML (htmx target) liệt kê model gọi được qua `/chat/completions`, kèm context · output tối đa · giá in/out/cached (micro-USD/1M) · modality · badge `free`/`biến động`. Query: `?free=1` lọc **server-side** chỉ model có `pricing.prompt == 0 && pricing.completion == 0`; `?page=N` phân trang 50 dòng/trang (dòng đếm luôn ghi `hiển thị N/M`, không cắt âm thầm). Header `x-provider-models-result` = `ok/unauthorized/unreachable/timeout` như `/test`; response không bao giờ chứa key. Dùng cho panel ở `/providers/:id` — form alias **không** dùng route này nữa: từ HYP-429/T3 nó lấy model đã active từ `provider_model` — xem `docs/providers.md` §3 |
| POST | `/providers/:id/archive` | archive (không xoá) |
| GET | `/providers/:id/active-models` | **JSON** (HYP-430): danh sách model đã active của provider, live-only; `?archived=1` kèm cả hàng đã gỡ. Provider không tồn tại/đã archive ⇒ `404` (không phải mảng rỗng) |
| POST | `/providers/:id/active-models` | **JSON**: active thêm một model (`display_name` ≤ 100 ký tự, `upstream_model` ≤ 200 ký tự, cả hai không rỗng sau trim). Trùng model live ⇒ `400`; hai tab ghi cùng lúc ⇒ `409 duplicate_model` (partial unique index). `201` + `{"model":{…}}` |
| POST | `/providers/:id/active-models/:model_id/toggle` | **JSON**: bật/tắt một model live. Hàng đã gỡ là trạng thái cuối ⇒ `404` |
| POST | `/providers/:id/active-models/:model_id/archive` | **JSON**: gỡ (archive, không xoá) ⇒ tên upstream được giải phóng cho lần add sau. Gỡ lần hai ⇒ `404` |
| GET | `/models` | danh sách alias + giá + provider |
| GET | `/models/new`, `POST /models` | tạo alias (alias, **mặt phẳng** `llm`/`decision`, provider, upstream model, 3 giá micro-USD/1M). `GET /models/new?plane=decision` mở form đã chọn sẵn mặt phẳng decision và provider phục vụ được nó; `?plane=<khác>` ⇒ **400** (không đoán mặt phẳng). Đổi radio mặt phẳng trên form thì danh sách provider lọc lại tại chỗ theo `data-capability` — server vẫn là cổng chặn cuối. **`upstream_model` là dropdown** model đã active của provider đang chọn (`HYP-429/T3`); POST tay một model **không active** của provider đã khai báo danh sách ⇒ **400** kèm tên model |
| GET/POST | `/models/:id` | sửa alias/giá; POST kèm target đầu tiên được phép **giữ nguyên** cặp `(provider, upstream_model)` đã lưu kể cả khi model đó đã bị tắt/gỡ (alias đang chạy vẫn phục vụ), nhưng chọn cặp **mới** thì phải active |
| POST | `/models/:id/targets`, `/models/:id/targets/:target_id` | thêm/sửa một target: cùng cổng model active như trên. Sửa target đang trỏ model đã tắt/gỡ vẫn được nếu **không đổi** cặp đó |
| POST | `/models/:id/toggle`, `/models/:id/archive` | |
| GET | `/keys` | danh sách key: label, `hint`, quota dùng/hạn mức, kỳ, rpm, hết hạn, lần dùng cuối |
| GET | `/keys/new`, `POST /keys` | tạo key → trang kết quả hiện **plaintext một lần** + nút copy; refresh không hiện lại (plaintext không nằm trong DB/URL/log) |
| GET/POST | `/keys/:id` | sửa label/quota/quota_period/rpm/expires (không xem/sửa secret) |
| POST | `/keys/:id/revoke` | thu hồi ngay (`revoked_at`, `auth_version+1`) |
| POST | `/keys/:id/rotate` | tạo secret mới, trả plaintext một lần, `auth_version+1` |
| GET | `/usage` | bảng usage_log có filter: khoảng thời gian, key, alias, outcome, `stream`, `missing usage`; phân trang cursor theo `(ts,id)`; cột: ts, key, alias, upstream model, prompt/completion/cached token, cost (giá alias), cost upstream + hạn mức + billing source/nhãn list giá (upstream báo, `—` khi không báo), status, latency, ttft |
| GET | `/usage/export.csv` | export theo filter hiện tại, stream ra file (không load hết vào RAM) |
| GET | `/settings`, `POST /settings` | `site_name`, `warn_ratio_default`, `usage_retention_days` |
| GET | `/sessions`, `POST /sessions/:id/revoke` | phiên admin đang mở (user_agent, ip, last_seen), thu hồi |

Admin panel **không** có endpoint JSON công khai; htmx dùng lại chính các route trên với header `HX-Request: true` và trả fragment HTML.

**Ngoại lệ duy nhất (HYP-430):** bốn route `/providers/:id/active-models*` trả **JSON**, không phải HTML — chúng là nền dữ liệu của lát cắt "model được active" (chưa có UI), và hai lát sau dựng fragment bằng chính các hàm trong `src/admin/provider_active_models.rs`. Auth/CSRF **giống hệt** các route admin khác: thiếu session ⇒ `302 /login`, POST thiếu/sai `_csrf` ⇒ `403`. Lỗi trả `{"error":{"code":"invalid_request|forbidden|not_found|duplicate_model|internal_error","message":"…"}}` — `internal_error` không bao giờ kèm chi tiết nội bộ. Không response nào chứa key/ciphertext upstream: view chỉ có `id`, `provider_id`, `upstream_model`, `display_name`, `enabled`, `archived_at`, `created_at`, `updated_at`.

Chi tiết hành vi của các trang vận hành:

- `/` (dashboard): **7 biểu đồ vẽ ở server bằng inline SVG** (HYP-460), không thư viện chart, không CDN, không JavaScript — bốn biểu đồ ngày (request xếp chồng thành công/lỗi, chi phí, token xếp chồng prompt/completion, lỗi + thiếu usage) đọc `v_usage_daily` và **luôn đủ 14 điểm** (ngày không có request vẽ 0), cộng ba biểu đồ phân bố (top 5 key, provider, model alias) trong **cùng cửa sổ 14 ngày** (`ts >= đầu ngày đầu cửa sổ` **và** `ts < đầu ngày mai`, nên một dòng mang `ts` tương lai không lọt vào đây trong khi biểu đồ ngày loại nó), và trạng thái provider. Mỗi thanh mang `data-day`/`data-series`/`data-value` nên test đọc lại đúng số đã vẽ; bảng thô của từng biểu đồ nằm trong `<details>` nên biểu đồ tóm tắt 5 dòng không giấu dữ liệu. Nhãn trục/ngày là **HTML**, không phải `<text>` trong SVG, để còn đọc được ở 360 px. Số liệu tổng của các thẻ KPI lấy từ chính các dòng rollup đã dùng để vẽ, nên thẻ và biểu đồ không thể lệch nhau. Có **banner cảnh báo hạn mức** khi ≥ 1 key đang hoạt động có `used/limit >= warn_ratio` hiệu lực (`docs/spec.md §4.1` bước 2); số key này lấy từ chính câu truy vấn đếm sẵn có nên không tăng số statement của trang.

  **Ba số tiền tách riêng (HYP-470).** Dashboard không còn một số "chi phí" duy nhất, vì từ `0008` mỗi request có thể mang ba số khác nhau (`docs/schema.md §9.1`): thẻ **tiền thật đã trừ** (`upstream_cost_micro_usd`, số upstream báo đã trừ balance) · thẻ **giá list** (`upstream_list_cost_micro_usd`, giá pay-per-token của cùng request) · thẻ **cost nội bộ** (`cost_micro_usd`, giá alias × token, số quota dùng để chặn). Bảng 14 ngày in ba cột đó cạnh nhau cộng cột `billing upstream` (`go 3 · go-plus 1`). Biểu đồ chi phí là **grouped ba series** (cùng nhãn với ba thẻ), không phải stacked — chúng không phải phần của một tổng.

  Quy tắc hiển thị bắt buộc: **`0` là số thật, `—` là không biết.** OpenCode Go còn trong hạn mức gói trả `usage.cost = 0` ⇒ thẻ/bảng in `0.000000` (không phải request miễn phí, mà request không bị trừ đồng nào) trong khi ô giá list của chính request đó vẫn khác 0. Upstream không gửi block billing ⇒ view giữ `NULL` ⇒ mọi chỗ in `—` kèm `title` giải thích, **không** in `0`; khi cả cửa sổ 14 ngày không có số nào thì thẻ ghi "upstream chưa báo số tiền nào" thay vì `0 USD`. Ngày upstream im lặng không vẽ thanh nào (thanh cao 0 sẽ là một phép đo giả), ngày báo 0 cũng vậy — số 0 đọc ở bảng.

  Nhãn của ba số này là **hằng dùng chung** `LABEL_UPSTREAM_COST` / `LABEL_UPSTREAM_LIST` / `LABEL_INTERNAL_COST` (`src/admin/usage.rs`) mà cả `/` lẫn `/usage` render, nên hai trang không thể gọi cùng một số bằng hai tên khác nhau.
- `/usage`: lọc theo `from`/`to` (ngày UTC `YYYY-MM-DD`), `key` (id), `alias`, `outcome` (`ok|upstream_error|client_error|client_closed|internal_error` — đúng bộ giá trị DDL; `usage_source='missing'` là filter riêng `missing=1`, **không** phải một `outcome`), `stream` (`0|1`), `missing` (`1`); sai định dạng → **400**, không im lặng trả bảng rỗng. Phân trang **cursor** `(ts, id)` giảm dần chứ không `OFFSET`, nên request mới chen vào giữa lúc đang xem không làm lặp hay mất dòng; `limit` mặc định 50, tối đa 200.
- `/usage/export.csv`: cùng bộ lọc, stream qua kênh có backpressure theo lô 1000 dòng → bộ nhớ không tăng theo số dòng; header cột trùng tên cột `usage_log` (`request_id`, `ts`, `key_label`, `alias`, `provider_name`, `upstream_model`, `outcome`, `stream`, `status_code`, `prompt_tokens`, `completion_tokens`, `cached_tokens`, `cost_micro_usd`, `latency_ms`, `ttft_ms`, `usage_source`, `upstream_cost_micro_usd`, `upstream_list_cost_micro_usd`, `upstream_allowance_micro_usd`, `upstream_billing_source`), giá trị chứa `,`/`"`/xuống dòng được quote theo RFC 4180.
- `/settings`: ba giá trị trên; validate **toàn bộ** trước khi ghi (sai → 400 + form giữ giá trị vừa nhập, không ghi gì). `warn_ratio_default` là ngưỡng cảnh báo mặc định toàn cục; ngưỡng hiệu lực của một request là **min(global, `client_key.warn_ratio_pct`)** để cảnh báo không bao giờ trễ hơn giá trị chặt hơn.
- `/sessions`: `token_hash` chỉ hiện rút gọn để làm khoá form revoke; thu hồi phiên đang dùng → xoá cookie và về `/login`.
- Số câu lệnh DB mỗi lần load là **hằng số** (không N+1): `/usage` 3 câu cho dữ liệu trang + 1 câu đọc phiên của middleware; dashboard **7** = 1 câu đọc phiên của middleware + 6 câu của trang (settings, rollup 14 ngày, top 5 key, một câu `UNION ALL` cho phân bố provider + alias, danh sách provider, counters/cảnh báo hạn mức). Đo bằng test `tests/usage_query_budget.rs` (đếm event `sqlx::query` qua `tracing`). Phép đo **pin đủ 8 connection của pool trước mỗi cửa sổ** để 3 câu `PRAGMA` của connection setup không lọt vào delta, và đặt lại mốc throttle `last_seen_at` để câu `UPDATE` (tối đa 1 lần/phút, đo theo đồng hồ thật) không rơi vào cửa sổ — chi tiết nguyên nhân flake ở chú thích đầu file test. Chạy `cargo test --test usage_query_budget -- --ignored --nocapture` để in ra đúng danh sách câu SQL của mỗi trang.
- Job dọn chạy **trong process** (không cron): mỗi 15 phút xoá `admin_session` hết hạn; retention `usage_log` chạy tối đa một lần mỗi ngày UTC theo `setting.usage_retention_days`, xoá theo lô 5000 dòng, **không** đụng `quota_window` (tổng đã chốt của kỳ vẫn còn sau khi chi tiết bị dọn).

## 3. Mã lỗi

Format lỗi proxy (đúng OpenAI để client SDK hiện có hiểu):

```json
{"error":{"message":"…","type":"…","code":"…","request_id":"0193…"}}
```

| HTTP | `code` | `type` | Khi nào |
|---|---|---|---|
| 400 | `invalid_request` | `invalid_request_error` | body không phải JSON object, thiếu `model`, sai kiểu cơ bản |
| 401 | `unauthorized` | `authentication_error` | thiếu/sai key, key không tồn tại (không phân biệt) |
| 401 | `key_revoked` | `authentication_error` | `revoked_at` non-null |
| 401 | `key_expired` | `authentication_error` | `expires_at` < now |
| 403 | `provider_disabled` | `permission_error` | provider/alias bị tắt |
| 404 | `model_not_found` | `invalid_request_error` | alias không tồn tại/archived |
| 404 | `endpoint_not_supported` | `invalid_request_error` | gọi một endpoint chưa triển khai (`/v1/embeddings`, `/v1/responses`, `/v1/completions`, `/v2/chat/completions`); **không** ghi `usage_log` vì request chưa được admit |
| 400 | `plane_mismatch` | `invalid_request_error` | alias tồn tại nhưng ở **plane khác** (`llm` gọi vào `/v1/systemone`, `decision` gọi vào `/v1/chat/completions`). Message nêu plane thật của alias. **Không** gọi upstream, **không** fallback chéo plane; có ghi `usage_log` (`outcome='client_error'`, `cost=0`, `alias=NULL` vì chưa resolve được target) |
| 400 | `invalid_request` (`unknown plane …`) | `invalid_request_error` | `GET /v1/models?plane=` nhận giá trị ngoài `llm`/`decision` |
| 413 | `payload_too_large` | `invalid_request_error` | body > 10 MB |
| 429 | `quota_exceeded` | `insufficient_quota` | `used_micro_usd >= quota_limit_micro_usd`; thêm `x-quota-*` |
| 429 | `rate_limited` | `rate_limit_error` | vượt `rpm_limit`; có `retry-after` |
| 429 | `all_keys_cooling` | `rate_limit_error` | mọi key của mọi target đang cooldown nên **không** attempt nào chạm upstream; `retry-after` = cooldown gần hết nhất (`docs/routing.md §6.1`) |
| 499 | – | – | client đóng kết nối **trước** frame kết thúc (không trả gì); chỉ ghi `usage_log.outcome='client_closed'`. Đóng sau `data: [DONE]` → `outcome='ok'` |
| 500 | `internal_error` | `server_error` | lỗi DB/crypto nội bộ |
| 502 | `upstream_unavailable` | `upstream_error` | connect/TLS thất bại, upstream trả 5xx không phải JSON lỗi, hoặc attempt cuối là lỗi cấu hình key/header |
| 502 | `upstream_error` | `upstream_error` | upstream trả JSON lỗi (status giữ nguyên nếu 4xx) |
| 504 | `upstream_timeout` | `upstream_error` | attempt cuối timeout; timeout **không** bao giờ được retry (`docs/routing.md §5.1`) |

Khi upstream trả lỗi: **status và body upstream được forward nguyên văn** (client cần thấy lý do thật); router chỉ thêm `x-request-id` và ghi `usage_log` (`outcome='upstream_error'`, `error_code` = `error.code` nếu parse được). Điều này áp dụng cho **mọi** status upstream `>= 400`, **kể cả 4xx**: 4xx mà upstream trả về là `upstream_error`, không phải `client_error` — `client_error` chỉ dành cho 4xx do chính router sinh ra (`404 model_not_found`, `403 provider_disabled`). Chỉ khi router không lấy được response upstream hợp lệ mới tự sinh lỗi `upstream_*`.

## 4. Rate limit & quota header

| Header | Ý nghĩa |
|---|---|
| `x-ratelimit-limit-requests` | `rpm_limit` của key; vắng nếu không giới hạn |
| `x-ratelimit-remaining-requests` | token bucket còn lại trong cửa sổ 60 s (in-memory) |
| `x-ratelimit-reset-requests` | giây tới khi đầy bucket |
| `x-quota-limit-micro-usd`, `x-quota-used-micro-usd` | hạn mức/đã dùng của kỳ hiện tại; vắng nếu key không có hạn mức |
| `x-quota-warning` | `1` khi `used/limit >= warn_ratio_pct` (không chặn) |
| `x-request-id` | uuid v7, khớp `usage_log.request_id` |

## 5. Ghi chú tương thích

- Chỉ hỗ trợ upstream **OpenAI-compatible**. Không translate Anthropic/Gemini native (ngoài phạm vi).
- Không hỗ trợ `/v1/embeddings`, `/v1/responses`, `/v1/completions`, `/v2/chat/completions`, tools streaming đặc thù — trả `404` với body lỗi JSON đúng format §3 (`code='endpoint_not_supported'`, `type='invalid_request_error'`, có `request_id` khớp header `x-request-id`) thay vì proxy nửa vời. Request này **không** đi qua gate và **không** ghi `usage_log`.
- `GET /v1/models` không cần quyền đặc biệt, cùng auth với chat.
