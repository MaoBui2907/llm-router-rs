# Provider presets — OpenRouter, DeepSeek, Command Code, Ollama

Nguồn chuẩn cho T2 (`docs/tasks.md` §T2, AC T2.12–T2.15). Mọi con số dưới đây được kiểm bằng
request thật ngày **02/12/2026 16:35 UTC**; phần giá là dữ liệu của nhà cung cấp, **không** phải
hằng số của app.

## 1. Preset là gì (và không là gì)

Preset = **giá trị điền sẵn cho form tạo provider**, không phải provider ẩn:

- Chỉ là dữ liệu UI (`base_url` mặc định, `auth_kind`, tên hiển thị, header gợi ý, danh sách model gợi ý).
- **Không** tạo row nào cho tới khi admin bấm lưu; **không** có nhánh code nào rẽ theo tên preset
  (`if preset == "ollama"` ở tầng proxy/routing là lỗi review).
- Admin sửa được mọi trường sau khi chọn preset; tạo provider **không** có trong danh sách này vẫn
  phải chạy (test bắt buộc — T2.12).
- Preset **không chứa key** và không chứa giá hard-code (xem §4).

## 2. Bốn preset

| preset | display_name | `base_url` | `auth_kind` | header phụ | nguồn giá |
|---|---|---|---|---|---|
| `deepseek` | DeepSeek API | `https://api.deepseek.com/v1` | `bearer` | — | docs DeepSeek (peak/off-peak) |
| `openrouter` | OpenRouter | `https://openrouter.ai/api/v1` | `bearer` | `HTTP-Referer`, `X-Title` (attribution, tuỳ chọn) | `GET /models` → `pricing` |
| `commandcode` | Command Code | `https://api.commandcode.ai/provider/v1` | `bearer` | — | trang pricing / Studio |
| `ollama` | Ollama (local) | `http://localhost:11434/v1` | `none` | — | tự host → giá 0 |

Preset `deepseek` là **mặc định** trên `/providers/new` (đúng yêu cầu project: mặc định DeepSeek);
ba preset còn lại nằm trong cùng dropdown, không tự tạo gì.

### Bằng chứng (02/12/2026, không dùng key thật)

| Kiểm | Kết quả | Nghĩa |
|---|---|---|
| `GET https://api.deepseek.com/v1/models` | `401 authentication_error` | Endpoint OpenAI-format tồn tại; cần `Bearer` |
| `POST https://api.deepseek.com/v1/chat/completions` | `401` | Đúng path proxy sẽ gọi |
| `GET https://openrouter.ai/api/v1/models` | `200`, 465 model | `/models` **công khai** → `test connectivity` 200 **không** chứng minh key đúng |
| `GET https://openrouter.ai/api/v1/chat/completions` | `401` | Cần `Bearer` |
| `GET https://api.commandcode.ai/provider/v1/models` | `200`, 107 model | `/models` công khai; base_url **phải** gồm `/provider/v1` |
| `POST https://api.commandcode.ai/provider/v1/chat/completions` | `401` | Cần `Bearer` (Provider plan) |
| `GET https://ollama.com/v1/models` | `200` | Ollama Cloud (có key) dùng `https://ollama.com/v1` |

## 3. Ba điểm dễ sai — phải xử lý trong T2

### 3.1 `base_url` local dạng `http` (Ollama)

Ollama mặc định `http://localhost:11434/v1` → nếu giữ luật "https bắt buộc trừ
`ROUTER_ALLOW_INSECURE_UPSTREAM=1`" thì **Ollama không dùng được** mà không bật cờ cho toàn hệ thống
(cờ đó cũng mở luôn http cho host công khai — đúng thứ ta muốn tránh).

Luật chốt cho `base_url` (validate khi tạo/sửa provider):

| URL | Kết quả |
|---|---|
| `https://api.deepseek.com/v1` | OK |
| `http://localhost:11434/v1` | OK (loopback) |
| `http://127.0.0.1:11434/v1`, `http://[::1]:11434/v1` | OK (loopback) |
| `http://host.docker.internal:11434/v1`, `http://*.localhost:...` | OK (tên nội bộ quy ước) |
| `http://10.0.0.5:8000/v1`, `http://192.168.1.9:8000/v1`, `http://172.16.4.2:8000/v1` | OK (IP private literal) |
| `http://api.example.com/v1` | **400**, message nêu đúng tên `ROUTER_ALLOW_INSECURE_UPSTREAM` |
| như trên khi `ROUTER_ALLOW_INSECURE_UPSTREAM=1` | OK |
| `http://10.0.0.5.example.com/v1` (tên DNS trỏ private) | **400** — không resolve DNS khi validate |
| `ftp://…`, URL có query/fragment, có trailing `/` | 400 / tự chuẩn hoá bỏ `/` cuối |

Lý do: chỉ **địa chỉ literal** (loopback/RFC1918/CGNAT/link-local/ULA) và hai tên quy ước
`localhost`, `host.docker.internal` được phép http — không phân giải DNS khi validate nên không mở
đường DNS-rebinding; mọi host công khai vẫn bắt buộc https. Ollama chạy cùng máy/host Docker dùng
được ngay mà không phải hạ chuẩn toàn hệ thống.

Trong Docker, Ollama ở host: `base_url=http://host.docker.internal:11434/v1` **và** service cần
`extra_hosts: ["host.docker.internal:host-gateway"]` (Linux) — ghi trong README, không tự thêm vào
compose của người dùng.

### 3.2 `/models` công khai ⇒ `test connectivity` không chứng minh key

OpenRouter và Command Code trả `/models` **200 khi không có key**. Nếu `test connectivity` chỉ gọi
`/models` rồi báo `ok`, admin sẽ tin key đúng trong khi request chat thật trả 401.

Chốt: với `auth_kind='bearer'` mà `/models` trả 200, kết quả là `ok` **nhưng** kèm cảnh báo cố định
trong UI/response: *"provider trả /models công khai — key chỉ được kiểm khi gọi chat"*. Không thêm
request chat thật khi test connectivity (tốn tiền, không idempotent). Với `auth_kind='none'`
(Ollama) `ok` = reachable, không cảnh báo.

### 3.3 Command Code: model chỉ hỗ trợ Anthropic `/messages`

`GET https://api.commandcode.ai/provider/v1/models` trả `supported_endpoints` cho từng model:

- 95/107 model có `/chat/completions` → dùng được qua proxy OpenAI-compatible.
- 12 model (nhóm `claude-*`) **chỉ** có `/messages` → không dùng được: router không làm format
  translation Anthropic (ngoài phạm vi MVP).

⇒ Preset `commandcode` chỉ được gợi ý model có `/chat/completions` trong `supported_endpoints`.
Nếu upstream không trả `supported_endpoints` (OpenRouter, DeepSeek) → gợi ý tất cả.

## 4. Giá: nhập tay, không hard-code

`model_alias` là nơi khai giá và giá được **snapshot** vào `usage_log` (`docs/schema.md` §4, §7.1).
Preset chỉ được gợi ý **model + context window**, không điền giá — giá đổi liên tục, điền sẵn giá
cũ là chặn quota sai (đúng hơn: *không* chặn). Ngoại lệ duy nhất: `ollama` (tự host) → giá `0`.

Khi admin cần số, UI hiện link + cách quy đổi thay vì tự bịa:

| Nguồn | Cách lấy | Quy đổi sang `price_*_micro_per_mtok` |
|---|---|---|
| DeepSeek | `https://api-docs.deepseek.com/quick_start/pricing` | `USD / 1M token × 1_000_000` |
| OpenRouter | `GET /api/v1/models` → `pricing.prompt` / `.completion` / `.input_cache_read` (**USD/token**) | `usd_per_token × 1e12` |
| Command Code | trang pricing / Studio (API rate, no markup) | `USD / 1M token × 1_000_000` |
| Ollama (local) | — | `0` (đo token theo usage upstream trả) |

Ví dụ đã kiểm: `z-ai/glm-5.4` có `pricing.prompt = "0.0000014"` ⇒ `0.0000014 × 1e12 = 1_400_000`
micro-USD/1M token = **$1.40/1M**.

**Giới hạn đã biết (ghi rõ, không giấu):** DeepSeek công bố giá **peak/off-peak**; `model_alias` chỉ
có một bộ giá ⇒ nhập giá **peak** (cao hơn) để không bao giờ chặn thiếu ngân sách, chấp nhận báo
cost cao hơn thực tế vào giờ off-peak. Không thêm bảng giá theo giờ trong MVP.

## 5. Ánh xạ sang AC

- **T2.12** — preset chỉ là giá trị điền sẵn: chọn preset điền `base_url`/`auth_kind`/model gợi ý;
  tạo provider ngoài danh sách preset vẫn chạy; không có nhánh code theo tên preset ở proxy.
- **T2.13** — bảng validate `base_url` ở §3.1 (đủ 8 dòng, gồm case `400` + cờ env).
- **T2.14** — `test connectivity` theo §3.2 (cảnh báo `/models` công khai).
- **T2.15** — lọc model gợi ý theo `supported_endpoints` cho preset `commandcode` (§3.3).
