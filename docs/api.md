# API — proxy + admin

Base: `http://<host>:8080`. Không có prefix `/api` cho proxy (OpenAI-compatible), admin dùng path riêng.

## 1. Proxy (OpenAI-compatible)

Auth: `Authorization: Bearer sk-lr-<key_id>_<secret>`. Thiếu/sai → `401`.

### `POST /v1/chat/completions`

- Body: **pass-through nguyên văn** tới upstream `POST {provider.base_url}/chat/completions`. Router chỉ đọc `model` (và `stream`) để routing/log; không serialize lại body, không sửa `messages`, không chèn field.
- Header forward: mọi header của client **trừ** `host`, `authorization`, `content-length`, `connection`, `keep-alive`, `transfer-encoding`, `te`, `upgrade`, `proxy-*`. Header mới: `Authorization: Bearer <upstream key>`, `x-request-id` (uuid v7), `accept-encoding: identity` khi stream.
- Response: status + header (trừ hop-by-hop và `content-length` khi stream) + body upstream, không biến đổi.
- Stream (SSE — triển khai ở T5, HYP-309): khi body có `"stream": true` **và** upstream trả `content-type: text/event-stream` (status 2xx), router forward **từng `Bytes` frame nguyên văn** qua `Body::from_stream`; **không** đệm, **không** thêm/sửa/xoá event, **không** đổi thứ tự. Response của router mang `content-type` của upstream, thêm `cache-control: no-cache` và `x-accel-buffering: no`, và **không** có `content-length`. Request tới upstream mang `accept-encoding: identity` (stream nén sẽ phá vỡ byte-identical và tee-parser).
  - `stream: true` mà upstream trả JSON (kể cả body lỗi) → router đi đường buffered như request thường; status + body upstream vẫn forward nguyên văn.
  - Lỗi transport **giữa** stream → router cắt kết nối (không kết thúc body sạch, để client SSE biết câu trả lời chưa xong), ghi `outcome='upstream_error'`, **không** retry.
  - Client đóng giữa stream → ghi `usage_log` `outcome='client_closed'`; `usage` đã parse được trước khi đóng vẫn được tính tiền, chưa từng có `usage` thì `usage_source='missing'` (`docs/spec.md §7.3`).
  - `ttft_ms` = lúc frame đầu tiên được đưa cho client; `latency_ms` = tổng tới khi stream kết thúc.
  - `x-quota-used-micro-usd` trên response stream là cửa sổ **trước** request này (chi phí chỉ biết khi event cuối tới); số đã settle hiện trên dashboard/`quota_window` ngay sau đó.
- Timeout: `ROUTER_UPSTREAM_TIMEOUT_SECS` (mặc định 600) cho toàn bộ request; connect timeout 10 s.
- Retry: **không retry** ở MVP. POST `/v1/chat/completions` không idempotent — timeout trước byte đầu **không** chứng minh upstream chưa xử lý/trừ tiền, retry = double-charge. Chỉ thêm khi upstream có idempotency key.
  - Ngoại lệ duy nhất đã triển khai (T4, HYP-308): **connect failure** (TCP/TLS handshake chưa xong — request chưa hề được gửi đi) được thử lại **1 lần**. Đây không phải timeout, nên không có nguy cơ double-charge. Timeout vẫn **không** retry.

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

### `GET /v1/models`

Trả các alias đang bật (provider live). Shape giống OpenAI:

```json
{"object":"list","data":[
  {"id":"ds-flash","object":"model","owned_by":"deepseek","context_window":65536},
  {"id":"ds-pro","object":"model","owned_by":"deepseek","context_window":65536}
]}
```

Alias bị tắt/archived hoặc provider bị tắt → không xuất hiện. `owned_by` = `provider.name`.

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
| GET | `/providers` | danh sách provider (không hiện key, chỉ `…last4`), `enabled` toggle inline |
| GET | `/providers/new`, `POST /providers` | tạo provider (key upstream nhập 1 lần, lưu mã hoá). Form có dropdown **4 preset** (`deepseek` mặc định, `openrouter`, `commandcode`, `ollama` — chỉ điền sẵn `base_url`/`auth_kind`/model gợi ý, không tạo row: `docs/providers.md`). **Key là tuỳ chọn** — `auth_kind='none'` = provider không cần auth (Ollama/LM Studio/vLLM local); form có `extra_headers_json` (name/value, thêm/xoá dòng) cho header tĩnh kiểu OpenRouter `HTTP-Referer`/`X-Title`, **từ chối** tên `Authorization` và 11 header reserved (`docs/providers.md` §4.1) |
| GET | `/providers/:id` | sửa provider; ô key trống = giữ nguyên; có giá trị = thay. Provider `auth_kind='none'`: ô key trống + nhãn "không dùng key"; tick "xoá key" để chuyển provider có key → không key |
| POST | `/providers/:id` | cập nhật |
| POST | `/providers/:id/toggle` | bật/tắt |
| POST | `/providers/:id/test` | gọi `GET {base_url}/models`; `auth_kind='bearer'` thì gửi `Authorization: Bearer`, **`'none'` thì gọi không auth** → `ok/unauthorized/unreachable/timeout` (không trả key, **không** gọi `POST /chat/completions`). Vì OpenRouter/Command Code trả `/models` 200 **không cần key**, `bearer` cần **hai** request (không auth rồi có auth) để phân biệt — ma trận ở `docs/providers.md` §4.4 |
| POST | `/providers/:id/archive` | archive (không xoá) |
| GET | `/models` | danh sách alias + giá + provider |
| GET | `/models/new`, `POST /models` | tạo alias (alias, provider, upstream model, 3 giá micro-USD/1M) |
| GET/POST | `/models/:id` | sửa alias/giá |
| POST | `/models/:id/toggle`, `/models/:id/archive` | |
| GET | `/keys` | danh sách key: label, `hint`, quota dùng/hạn mức, kỳ, rpm, hết hạn, lần dùng cuối |
| GET | `/keys/new`, `POST /keys` | tạo key → trang kết quả hiện **plaintext một lần** + nút copy; refresh không hiện lại (plaintext không nằm trong DB/URL/log) |
| GET/POST | `/keys/:id` | sửa label/quota/quota_period/rpm/expires (không xem/sửa secret) |
| POST | `/keys/:id/revoke` | thu hồi ngay (`revoked_at`, `auth_version+1`) |
| POST | `/keys/:id/rotate` | tạo secret mới, trả plaintext một lần, `auth_version+1` |
| GET | `/usage` | bảng usage_log có filter: khoảng thời gian, key, alias, outcome, `stream`, `missing usage`; phân trang cursor theo `(ts,id)`; cột: ts, key, alias, upstream model, prompt/completion/cached token, cost, status, latency, ttft |
| GET | `/usage/export.csv` | export theo filter hiện tại, stream ra file (không load hết vào RAM) |
| GET | `/settings`, `POST /settings` | `site_name`, `warn_ratio_default`, `usage_retention_days` |
| GET | `/sessions`, `POST /sessions/:id/revoke` | phiên admin đang mở (user_agent, ip, last_seen), thu hồi |

Admin panel **không** có endpoint JSON công khai; htmx dùng lại chính các route trên với header `HX-Request: true` và trả fragment HTML.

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
| 413 | `payload_too_large` | `invalid_request_error` | body > 10 MB |
| 429 | `quota_exceeded` | `insufficient_quota` | `used_micro_usd >= quota_limit_micro_usd`; thêm `x-quota-*` |
| 429 | `rate_limited` | `rate_limit_error` | vượt `rpm_limit`; có `retry-after` |
| 499 | – | – | client đóng kết nối (không trả gì); chỉ ghi `usage_log.outcome='client_closed'` |
| 500 | `internal_error` | `server_error` | lỗi DB/crypto nội bộ |
| 502 | `upstream_unavailable` | `upstream_error` | connect/TLS/timeout tới upstream, upstream trả 5xx không phải JSON lỗi |
| 502 | `upstream_error` | `upstream_error` | upstream trả JSON lỗi (status giữ nguyên nếu 4xx) |

Khi upstream trả lỗi: **status và body upstream được forward nguyên văn** (client cần thấy lý do thật); router chỉ thêm `x-request-id` và ghi `usage_log` (`outcome='upstream_error'`, `error_code` = `error.code` nếu parse được). Chỉ khi router không lấy được response upstream hợp lệ mới tự sinh lỗi `upstream_*`.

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
- Không hỗ trợ `/v1/embeddings`, `/v1/responses`, tools streaming đặc thù — trả `404` rõ ràng thay vì proxy nửa vời.
- `GET /v1/models` không cần quyền đặc biệt, cùng auth với chat.
