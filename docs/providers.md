# Provider presets — OpenRouter, DeepSeek, Command Code, Ollama, Verathos

Nguồn chuẩn cho preset provider ở T2 (`docs/tasks.md` §T2, AC T2.12–T2.16). Mọi con số dưới đây được
kiểm bằng request thật ngày **02/12/2026**; phần giá là dữ liệu của nhà cung cấp, **không** phải hằng
số của app.

## 1. Preset là gì (và không là gì)

Preset = **giá trị điền sẵn cho form tạo provider**, không phải provider ẩn:

- Chỉ là dữ liệu UI (`base_url` mặc định, tên hiển thị, gợi ý model, header gợi ý).
- **Không** tạo row nào cho tới khi admin bấm lưu **hoặc bật switch trên card của preset đó**
  (`POST /providers/preset/{slug}/enable`, HYP-405 — row được dựng lười từ đúng dữ liệu preset ở
  trên, không phải một preset ẩn thứ hai). Một install mới có 0 row nhưng vẫn có đủ 5 card.
- **Không** có nhánh code nào rẽ theo tên preset ở tầng proxy/routing
  (`if preset == "ollama"` ở tầng proxy/routing là lỗi review). Ánh xạ row ↔ preset chỉ để dựng
  card: `provider.name == Preset.slug`, chấm hết (`preset_slug_of_name()` trong
  `src/admin/providers.rs`); row tên khác nhận card riêng, không bị gán vào preset nào.
- Bất biến "tối đa 1 row `provider` sống cho mỗi preset" hiện **enforce ở app**. Ràng buộc ở tầng
  DB (gộp row trùng đã có từ trước) là migration 0004 — issue riêng, chưa có trong code.
- Admin sửa được mọi trường sau khi chọn preset; tạo provider **không** có trong danh sách này vẫn
  phải chạy (test bắt buộc — T2.12).
- Preset **không chứa key** và không chứa giá hard-code (xem §5).
- Từ `0004`, mỗi preset cũng là **một ô trong grid cố định** và **một slot duy nhất trong DB**
  (`provider.preset_slug` unique khi live — §2a). Vẫn **không** có nhánh code nào rẽ theo tên preset ở
  tầng proxy/routing: preset quyết định *cột dữ liệu nào được điền sẵn*, không quyết định upstream nào
  phục vụ request (guard `tests/presets.rs::no_preset_awareness_outside_the_admin_form`).

Preset **không** quyết định provider có auth hay không — điều đó do `provider.auth_kind` quyết định
(§4.1). Preset `ollama` điền sẵn `auth_kind='none'`; nếu admin đổi sang `bearer` và nhập key thì
provider đó **có** auth như mọi provider khác — đúng ý người dùng, không phải lỗi.

## 2. Sáu preset

| preset | display_name | `base_url` | `auth_kind` mặc định | capability (`0005`) | header phụ | model gợi ý (§3) | nguồn giá |
|---|---|---|---|---|---|---|---|
| `deepseek` *(mặc định)* | DeepSeek API | `https://api.deepseek.com/v1` | `bearer` | `llm` | — | `deepseek-flash`, `deepseek-v4-pro` | docs DeepSeek (peak/off-peak) |
| `openrouter` | OpenRouter | `https://openrouter.ai/api/v1` | `bearer` | `llm+decision` | `HTTP-Referer`, `X-Title` (attribution, tuỳ chọn) | tất cả (không có `supported_endpoints`) | `GET /models` → `pricing` |
| `commandcode` | Command Code | `https://api.commandcode.ai/provider/v1` | `bearer` | `llm` | — | chỉ model có `/chat/completions` | trang pricing / Studio |
| `ollama` | Ollama (local) | `http://localhost:11434/v1` | `none` | `llm` | — | admin tự nhập | tự host → giá 0 |
| `verathos` | Verathos Decide | `https://api.verathos.ai/v1` | `bearer` | **`decision`** | — | `d3-mini`, `d3-flash`, `kev-4b`, `clef-flash` (từ `GET /v1/models`) | bảng giá Verathos |
| `opencode-go` | OpenCode Go | `https://opencode.ai/inference/go/openai/v1` | `bearer` | `llm` | — | 17 model `api.chat-completions` (catalogue **không** ở `base_url`) | `cost.text.*` của catalogue (USD/1M) |

Preset `deepseek` là **mặc định** trên `/providers/new` (yêu cầu project: mặc định DeepSeek); năm preset
còn lại nằm trong cùng dropdown, không tự tạo gì. Preset cũng khai báo **capability** (`Preset.capabilities`,
`0005`): `deepseek` / `commandcode` / `ollama` / `opencode-go` là `llm`, `openrouter` là `llm+decision`, `verathos` là
`decision` — form tạo provider tick sẵn ô tương ứng, và row
dựng lười từ switch trên card ghi đúng capability của preset đó. **Mọi** `base_url` của preset phải gồm đoạn
version của nó (`/v1`, `/api/v1`, `/provider/v1`): không chỗ nào trong code ghép `/v1` hộ, mọi consumer
(`Preset::models_url()`, probe "Test kết nối", panel gợi ý model, probe từng key, và stage 2 với `/systemone`)
nối thẳng vào `base_url`. Thiếu đoạn đó thì mọi request trả 404 — Command Code cần `/provider/v1`, Verathos
cần `/v1`.

**Ngoại lệ có chủ đích: catalogue ở path khác `base_url` (`opencode-go`, HYP-441).** Chat của Go là
`POST /inference/go/openai/v1/chat/completions` nhưng catalogue là `GET /inference/go/v1/models` —
`{base_url}/models` ở đó trả **404** (đo 10/12/2026). Vì vậy `Preset` có thêm field dữ liệu
`catalogue_url` (`None` = suy ra `{base_url}/models` như cũ, đúng cho 5 preset kia). Row đã lưu tra
`preset_slug` → preset → `catalogue_url` qua `providers::catalogue_url_for`; **không** có `if slug == …`
trong probe/model panel, và guard `no_preset_awareness_outside_the_admin_form` vẫn xanh vì toàn bộ nằm
trong `src/admin/providers.rs`. Hệ quả cần biết: một row Go **tự nhập** (không qua card ⇒ `preset_slug`
NULL) sẽ đi tới `{base_url}/models` và nhận 404 — mở card `opencode-go` là đường đúng.

**Verathos (`0005`, HYP-412).** Provider **chỉ decision**: nó phục vụ System One
(`POST /v1/systemone`) và **không** nói `/chat/completions`, nên `supports_llm = 0`,
`supports_decision = 1` — bật ô LLM cho nó chỉ tạo ra alias LLM mà upstream chắc chắn 404. Base URL
**gồm** `/v1` — theo đúng quy ước chung ở trên: System One là `https://api.verathos.ai/v1/systemone`,
catalogue là `https://api.verathos.ai/v1/models` (`Preset::models_url()` ghép `/models` vào `base_url`).
Đo trên dịch vụ thật (02/12/2026, không cần key): `/v1/models` → 200, `/models` → 404, `POST /v1/systemone`
→ 401 (endpoint tồn tại, cần auth), `POST /systemone` → 404 — nên `base_url` thiếu `/v1` sẽ khiến card của
một provider khoẻ mạnh hiện "không tới được upstream" và biến probe/model panel thành 404.
`GET /v1/models` của Verathos **không cần key**, nên model hint ở đây là dữ liệu thật, không phải phỏng
đoán (`https://verathos.ai/docs/api.md`). Auth: `Authorization:
Bearer <key>` như các provider khác. Nó vẫn là **một card** trong grid, toggle/key pool y như preset
khác — capability là badge, không phải loại card hay luồng "thêm provider" thứ hai.

**OpenRouter (`0005`, HYP-409).** Preset `openrouter` là `llm+decision`: nó phục vụ **cả hai** mặt phẳng.
Mặt LLM là `POST /api/v1/chat/completions`; mặt decision là `POST /api/v1/systemone` — route **thật**,
nhưng **không** model nào quảng bá nó. Đo trực tiếp ngày **08/12/2026** (không dùng key):

| Kiểm | Kết quả | Nghĩa |
|---|---|---|
| `POST /api/v1/systemone` | `401` `"No cookie auth credentials found"` (bearer rác → `401` `"User not found."`) | Route đã đăng ký, nằm sau auth gate — **giống hệt** `/api/v1/chat/completions` |
| `POST /api/v1/random-nonsense-abc123`, `POST /api/v1/moderations` | `404` | `401` ở trên **không** phải phản hồi chung của cả host |
| `GET /api/v1/systemone` | `404` | Route **chỉ** nhận `POST` |
| `GET /api/v1/models` | `200`, 476 model; **0** model có `/api/v1/systemone` trong `endpoints` | Không auto-discover được model decision ⇒ **admin nhập tay** tên upstream model |

Vì vậy preset bật sẵn **cả hai** ô (admin bỏ tick được — capability là dữ liệu, không phải khoá), nhưng
**không** có model hint decision: `model_hints` rỗng như trước, và panel "Lấy model gợi ý" chỉ liệt kê model
chat. Ghi một dòng cảnh báo vào note của preset để admin biết vì sao ô decision đã tick mà không có gợi ý.

**Giá của plane decision phải nhập tay.** Bảng `pricing` trong `GET /api/v1/models` là giá **chat** cho từng
model; chưa có bằng chứng nào cho giá `/systemone` qua OpenRouter. Không suy giá chat sang plane decision —
admin nhập `price_in` / `price_out` của alias như mọi alias khác (§5), và đó là giá bị snapshot vào
`usage_log`. Nếu sau này có bảng giá riêng cho plane này thì mở issue mới, không đoán ở đây.

**Mặt LLM không đổi** vì thay đổi này: OpenRouter vẫn là provider `bearer`, vẫn dùng key pool, vẫn lấy model
chat từ `/models` và vẫn lọc theo `supported_endpoints` (§3).

### Bằng chứng (02/12/2026, không dùng key thật)

| Kiểm | Kết quả | Nghĩa |
|---|---|---|
| `GET https://api.deepseek.com/v1/models` | `401 authentication_error` | Endpoint OpenAI-format tồn tại; cần `Bearer` |
| `POST https://api.deepseek.com/v1/chat/completions` | `401` | Đúng method+path proxy sẽ gọi |
| `GET https://openrouter.ai/api/v1/models` | `200`, 465 model | `/models` **công khai** → xem §4.3 |
| `GET https://openrouter.ai/api/v1/chat/completions` | `401` | Chat cần `Bearer` |
| `GET https://api.commandcode.ai/provider/v1/models` | `200`, 107 model | `/models` công khai; base_url **phải** gồm `/provider/v1` |
| `POST https://api.commandcode.ai/provider/v1/chat/completions` | `401` | Chat cần `Bearer` (Provider plan) |
| `GET https://ollama.com/v1/models` | `200` | Ollama Cloud (có key) dùng `https://ollama.com/v1` |
| `GET https://opencode.ai/inference/go/v1/models` | `200`, 37 model | Catalogue Go **công khai** (không cần key) — nhưng **không** nằm dưới `base_url` |
| `GET https://opencode.ai/inference/go/openai/v1/models` | `404` | Nên `{base_url}/models` không dùng được cho Go ⇒ `Preset.catalogue_url` |
| `POST https://opencode.ai/inference/go/openai/v1/chat/completions` | `400` (không key) | Route chat tồn tại; auth là `Authorization: Bearer oc_sk_…` |

## 2a. Một preset = **một** provider; key nằm bên trong (`0004`)

Mô hình đúng: **provider là tầng kết nối, key là nhiều hàng bên trong nó**. Trước đây form "Thêm
provider" tạo một row mỗi lần bấm lưu, nên 2 key OpenRouter thành 2 row ⇒ 2 card (grid stage 1, HYP-405),
và `ux_provider_name_live` không chặn được vì hai row có tên khác nhau (`openrouter`, `openrouter-2`).

Từ migration `0004` (`docs/schema.md §3, §3.1`):

- `provider.preset_slug` nhận diện row thuộc preset nào — khớp theo `name` **hoặc** `base_url`, vì
  "cùng một upstream" nghĩa là cùng `base_url` chứ không phải cùng tên (`providers::preset_slug_for`).
  **Mọi** đường tạo/sửa row đều phải ghi cột này, không chỉ đường form: `create` (`POST /providers`),
  `update` (`POST /providers/{id}`) và `enable_preset` (`POST /providers/preset/{slug}/enable` — switch
  trên card). Bỏ một chỗ là đủ để hỏng bất biến, vì `ux_provider_preset_live` là **partial index**
  (`WHERE preset_slug IS NOT NULL`): row có `preset_slug = NULL` **không** thuộc slot của preset nào,
  nên nó không bị index chặn mà cũng không được card nhìn thấy — đúng lỗi 2 row/1 upstream quay lại
  (HYP-406 vòng review 1 bắt được ở `enable_preset`).
- Hai đường còn lại **không** mở cửa sau vào preset đã có row live: `POST /providers` với `base_url`
  của preset đã cấu hình trả **400** kèm chỉ dẫn mở card tương ứng, và `POST /providers/{id}` trỏ một
  row tự nhập vào preset đã có chủ cũng **400** (`providers::live_preset_row`). Nhờ vậy admin tạo key
  thứ hai không thể vô tình sinh row thứ hai.
- `ux_provider_preset_live` bảo đảm **tối đa một row live cho mỗi preset**. Thêm key thứ 2, thứ 3…
  cho OpenRouter là thêm hàng vào `provider_key` của **cùng** row đó — không tạo row mới.
- Dữ liệu cũ có 2 row cùng upstream được **gộp tự động** khi boot: row id nhỏ nhất giữ lại, row kia
  archive (không xoá) và mọi `provider_key` / alias / `usage_log` được re-point, key được re-seal
  (`src/db/reconcile.rs`). Không mất key, không mất dòng usage, không đứt `usage_log.provider_key_id`.
- `preset_slug = NULL` = **upstream tự nhập ngoài preset** (vLLM, LM Studio, gateway nội bộ…). Đường
  `/providers/new` vẫn tồn tại cho việc này và nhiều row NULL cùng lúc là hợp lệ — ràng buộc unique chỉ
  áp cho preset. Đây là đường duy nhất còn tạo provider "từ đầu"; sáu preset đã có card cố định, nên
  dùng nó cho một preset đã cấu hình là 400 (`create`), không phải một row thứ hai.

Hệ quả cho vận hành: muốn dùng 2 tài khoản OpenRouter, **không** tạo provider thứ hai — mở card
OpenRouter và thêm key thứ hai vào pool (`/providers` → card → dialog → "Thêm key"). Hai key đó chia sẻ
`key_strategy` của provider (`docs/routing.md §4`), đúng ý "nhiều key, một kết nối".

## 3. Model gợi ý và bảng model của provider

Preset điền sẵn danh sách **tên model** cho ô "upstream model" khi tạo alias; admin luôn nhập được tên
khác (gợi ý, không phải giới hạn).

| preset | gợi ý | nguồn |
|---|---|---|
| `deepseek` | `deepseek-flash`, `deepseek-v4-pro` | trang pricing DeepSeek: chỉ 2 tên này là hiện hành (`deepseek-v4-flash`, `deepseek-v4-flash-vision-exp` là tên cũ đã retired) |
| `openrouter` | **bảng model live** (không hard-code tên) | `GET {base_url}/models` khi bấm nút trong UI — 471 model ngày 08/12/2026, đổi liên tục nên chỉ đọc từ upstream |
| `commandcode` | **lọc theo `supported_endpoints`** | 95/107 model có `/chat/completions`; 12 model `claude-*` chỉ có `/messages` → **phải loại** (router không làm format translation Anthropic — ngoài phạm vi MVP) |
| `ollama` | **bảng model live** | `GET {base_url}/models` liệt kê model đã `ollama pull` trên máy local |
| `opencode-go` | **lọc theo `api`** | 37 model trong catalogue Go (đo 10/12/2026): chỉ giữ model có key `api.chat-completions` (16 model chỉ có nó + `minimax-m4` có thêm `messages` = **17**); 7 `responses`, 6 `messages`, 1 gemini, 3 `systemone`, 3 `embeddings` bị loại |

Quy tắc lọc (mọi preset): nếu response model có `supported_endpoints` thì chỉ giữ model chứa
`"/chat/completions"`. OpenCode Go dùng một quy ước **khác** cho cùng câu hỏi: mỗi model khai `api`
là map `{<họ API>: {base_url, …}}` (`chat-completions`, `responses`, `messages`, `systemone`,
`embeddings`, …) ⇒ chỉ model có key `chat-completions` mới gọi được qua router. Một model khai
**cả** `chat-completions` và `messages` (`minimax-m4`) vẫn giữ, vì nó gọi được qua
`/chat/completions`. OpenRouter **có** trả một field danh sách endpoint — nhưng tên nó là **`endpoints`**
(mảng chuỗi path, ví dụ `["/api/v1/chat/completions", "/api/v1/completions", …]`, có ở 476/476 model ngày
08/12/2026), **không** phải `supported_endpoints` mà code đọc. Hai field khác nhau: OpenRouter **không** trả
`supported_endpoints`, nên `provider_models::supports_chat` không thấy danh sách nào ⇒ giữ tất cả. Hành vi
đúng, nhưng lý do là *tên field khác*, **không** phải "upstream không trả field endpoint" — đọc `endpoints`
là chỗ dễ tưởng nhầm nhất khi đi tìm model decision (§2). Cùng một hàm (`provider_models::supports_chat`) dùng cho cả danh sách id lẫn bảng model, nên hai
đường không thể lệch nhau.

Bằng chứng (02/12/2026, `GET .../provider/v1/models`): 107 model, 95 có `/chat/completions`; 12 model
chỉ có `/messages` là `claude-sonnet-5-5`, `claude-sonnet-5`, `claude-sonnet-4-6`, `claude-fable-5-2`,
`claude-fable-5-1`, `claude-fable-5`, `claude-opus-5-5`, `claude-opus-5`, `claude-opus-4-8`,
`claude-opus-4-7`, `claude-haiku-5-5`, `claude-haiku-4-5-20251001`.

### 3.1 Bảng model (`GET /providers/:id/models`)

Hai chỗ in **cùng một fragment** (`src/templates/providers/models.html`), nên không có bản render thứ hai
để lệch:

- panel **Model của upstream** trên `/providers/{id}` — đây là màn admin nhìn khi nói "giao diện
  OpenRouter"; bấm nút mới gọi upstream (không tự fetch khi mở trang);
- vùng `#model-suggestions` trên form alias (`/models/new`, `/models/{id}`), cạnh nút *Lấy model gợi ý
  từ provider*.

Mỗi dòng in 7 trường, thiếu field thì `—` (**không** bịa `0`):

| Cột | Nguồn trong payload | Quy ước |
|---|---|---|
| Model | `id` + `name` | `id` là **nút** điền vào ô `upstream_model` khi trang có ô đó (form alias, `?pick=1`); ở panel `/providers/{id}` — nơi **không** có `#upstream_model` — `id` in bằng `<span class="model-pick is-static">`, không cursor pointer, không tooltip, không `onclick` chết (CTO D2) |
| Context | `context_length` (OpenRouter) · `limit.context` (Go) | nhóm nghìn bằng thin space |
| Output tối đa | `top_provider.max_completion_tokens` · `limit.output` (Go) | 7/471 model hôm nay để `null` → `—` |
| Giá in / out / cached | `pricing.prompt` / `.completion` / `.input_cache_read` (USD/**token**, `× 1e12`) · `cost.text.input.price` / `.output.price` / `.input.cache.read` (USD/**1M token**, `× 1e6`) | micro-USD/1M, in `2 500 000 (2.5)` = micro-USD + USD/1M |
| Modality | `architecture.input_modalities → output_modalities` · `modalities.input → output` (Go) | `text+image→text` |
| Badge `free` | `pricing.prompt == 0 && pricing.completion == 0` (hoặc `cost.text.*` = 0 với Go) | **không** suy từ hậu tố `:free`: 4/15 model free hôm nay không có hậu tố (`stealth/tinsel-alpha`, `google/lyria-3-pro-preview`, `google/lyria-3-clip-preview`, `openrouter/free`) |
| Badge `biến động` | `pricing.* == "-1"` | auto-router/Pareto: **không** quy đổi thành số, **không** phải free (9 model hôm nay) |

`scaledown/summarize` có `completion == 0` nhưng `prompt > 0` ⇒ **không** free (có test riêng).

Toggle **Chỉ model free** là query param `?free=1` (server-side), hoạt động cả khi tắt JS/htmx; dòng đếm
luôn ghi `hiển thị N/M` (M = số model gọi được). `free` và `pick` là hai trục độc lập: mọi link trong
fragment (toggle, `‹ Trang trước`, `Trang sau ›`, "bỏ lọc để xem tất cả") đều giữ `pick=1` — nếu một link
đánh rơi nó, cú bấm đầu tiên trên form alias sẽ biến toàn bộ nút thành chữ. 471 model không render một lượt: **50 dòng/trang**,
`?page=N`, quá trang cuối thì kẹp về trang cuối — không cắt âm thầm. Mỗi lần bấm = **một** request tới
upstream (`PROBE_TIMEOUT` 10 s); **không** cache ở lượt này.

Giá trong bảng là **tham khảo**, không phải nguồn sự thật của `model_alias`: không tự ghi vào DB, không
điền sẵn ô giá (luật §5).

### 3.2 Model đã active của provider — `provider_model` (HYP-429/T1–T2)

Bảng `provider_model` (T1, HYP-430) là danh sách **model đã active** của một provider: `display_name` +
`upstream_model` + bật/tắt + archive. Nó **không** phải bảng model thứ hai của upstream: nguồn danh sách
model vẫn là `GET {base_url}/models` (§3, `provider_models.rs`).

UI (T2, HYP-431) là dialog con **Models** trong dialog provider:

- dropdown `upstream_model` đọc catalogue upstream qua đúng `parse_models` + `supports_chat` (loại model
  không có `/chat/completions`), model đã active hiện `disabled`;
- upstream không trả được `/models` (timeout/401) **hoặc** trả `200` mà catalogue rỗng / chỉ có model
  không dùng được cho chat (`supports_chat` loại hết) ⇒ **thông báo rõ + ô nhập tay** `upstream_model`,
  admin không bị kẹt (không bao giờ vẽ `<select required>` rỗng — QA HYP-431 D1);
- toggle / gỡ ghi thẳng qua hàm T1 (`provider_active_models.rs`); route JSON `/providers/{id}/active-models…`
  của T1 **giữ nguyên**, route `/…/dialog` chỉ là bề mặt htmx trên cùng nguồn dữ liệu;
- fragment không mang key, ciphertext hay header xác thực.

## 4. `base_url`, auth và `test connectivity`

### 4.1 Auth do dữ liệu quyết định: `auth_kind`

`provider.auth_kind` là discriminator tường minh (`'bearer'` | `'none'`), thêm ở
`migrations/0002_provider_auth_kind.sql` bằng `ALTER TABLE … ADD COLUMN` (O(1), không rebuild bảng, chạy
được trong transaction của sqlx). Hai trigger `provider_auth_kind_ins/upd` giữ bất biến: `'none'` ⇒ cả 3
cột key **rỗng**; `'bearer'` ⇒ `api_key_cipher` dạng `v1:` và `last4`/`fingerprint` khác rỗng.

| `auth_kind` | 3 cột key | Gửi `Authorization` |
|---|---|---|
| `'bearer'` | cipher `v1:…`, last4/fingerprint khác rỗng | `Bearer <key đã giải mã>` |
| `'none'` | cả 3 cột **chuỗi rỗng** | **không** |

**Vì sao không dùng NULL:** bỏ `NOT NULL` đòi rebuild bảng, mà rebuild cần `PRAGMA foreign_keys=OFF`
**ngoài** transaction — trong transaction pragma đó là no-op, `defer_foreign_keys` vẫn fail ở `COMMIT` vì
`model_alias`/`usage_log` trỏ tới bảng bị `DROP`, và driver SQLite của sqlx **luôn** bọc mỗi migration
trong transaction (`-- no-transaction` chỉ Postgres tôn trọng). Đã đo trên SQLite 3.40: cả hai đường đều
`FOREIGN KEY constraint failed`. `auth_kind` chạy được trong transaction, không đụng FK/index, và
forward-compatible nếu sau này có kiểu auth khác (`oauth`, `aws_sigv4`).

**Header tĩnh không được phép override auth.** `extra_headers_json` phải **từ chối** tên header
`authorization` (và các header do router sở hữu/hop-by-hop: `host`, `content-length`, `content-type`,
`connection`, `keep-alive`, `transfer-encoding`, `te`, `upgrade`, `cookie`, `set-cookie`,
`accept-encoding`). Nếu không, một provider `auth_kind='none'` vẫn auth được bằng
`{"Authorization": "Bearer …"}` — phá đúng bất biến "không auth ⇒ không gửi auth" mà cả spec dựa vào.
`FORBIDDEN_HEADERS` trong `src/admin/providers.rs` là nguồn chuẩn; test phải khẳng định
`parse_extra_headers("Authorization: Bearer x")` là lỗi.

### 4.2 `http` cho Ollama local

Luật "https bắt buộc trừ `ROUTER_ALLOW_INSECURE_UPSTREAM=1`" khiến Ollama chỉ chạy được khi hạ chuẩn
https cho **toàn bộ** provider — đúng thứ ta muốn tránh. Chốt: cho phép `http` khi host là **địa chỉ
literal** nội bộ hoặc **đúng hai tên quy ước** dưới đây; **không** resolve DNS khi validate (nên không
mở đường DNS-rebinding); mọi host công khai vẫn bắt buộc `https`.

Hai loại tên được xử lý **khác nhau**, có chủ đích:

- **`*.localhost` được phép** (cả `localhost` và mọi tên dưới nó). RFC 6761 §6.3 quy định `.localhost`
  là special-use: resolver tuân chuẩn **luôn** trả loopback cho mọi tên trong zone này, và zone này
  không thể delegate từ DNS công khai. Nên `api.localhost` an toàn như `localhost`.
- **`host.docker.internal` chỉ đúng tên đó**, không suffix: `host.docker.internal.evil.test` bị từ chối
  (có assert trong test). Đây là tên do Docker đặt, không có cơ chế bảo vệ nào tương tự RFC 6761.

Rủi ro còn lại, ghi rõ: nếu resolver của máy chạy router **không** tuân RFC 6761 và trả một IP thật cho
`*.localhost`, thì một provider `auth_kind='bearer'` trỏ `http://x.localhost/...` sẽ gửi upstream key
qua kết nối không mã hoá. Xác suất thấp (cần resolver hỏng **và** kẻ tấn công kiểm soát tên trong
`.localhost`), nhưng đây là lý do không mở rộng allowlist theo kiểu suffix cho các tên khác.

| `base_url` | Kết quả |
|---|---|
| `https://api.deepseek.com/v1` | OK |
| `http://localhost:11434/v1` | OK (tên quy ước) |
| `http://host.docker.internal:11434/v1` | OK (tên quy ước — xem §4.3) |
| `http://127.0.0.1:11434/v1`, `http://[::1]:11434/v1` | OK (loopback literal) |
| `http://10.0.0.5:8000/v1`, `http://192.168.1.9:8000/v1`, `http://172.16.4.2:8000/v1` | OK (IP private literal) |
| `http://api.example.com/v1` | **400**, message nêu đúng tên `ROUTER_ALLOW_INSECURE_UPSTREAM` |
| như trên khi `ROUTER_ALLOW_INSECURE_UPSTREAM=1` | OK |
| `http://10.0.0.5.example.com/v1` | **400** (tên DNS, không resolve) |
| `http://host.docker.internal.evil.test/v1` | **400** (chỉ đúng tên `host.docker.internal`) |
| `http://api.localhost/v1` | OK (RFC 6761: `.localhost` là special-use, luôn loopback) |
| `ftp://…`, URL có query/fragment | 400 |
| URL có `/` cuối | OK, tự chuẩn hoá bỏ `/` cuối |

Bảng trên có **11 dòng có assert** (mỗi dòng 1 test); dòng "OK khi bật cờ" dùng lại URL `400` của dòng
trên nên không tính thêm.

### 4.3 Docker: Ollama ở host

Ollama chạy trên máy host, router chạy trong container → `localhost` trong container **không** phải máy
host. Dùng `base_url=http://host.docker.internal:11434/v1` **và** thêm vào service trong
`docker-compose.yml`:

```yaml
extra_hosts:
  - "host.docker.internal:host-gateway"   # Linux; Docker Desktop đã có sẵn
```

Hướng dẫn này nằm trong **README** (§"Ollama trên máy host"), không chỉ ở đây — người deploy đọc README
trước.

### 4.4 `test connectivity` — `/models` công khai không chứng minh key

OpenRouter và Command Code trả `/models` **200 khi không có key** (§2). Nếu test chỉ gọi `/models` **kèm**
key rồi báo `ok`, kết quả không phân biệt được hai khả năng: (a) `/models` công khai, (b) key đúng. Tiêu
chí quan sát được:

- Provider `auth_kind='none'` → gọi `GET {base_url}/models` **không** auth. `200` ⇒ `ok` (không cảnh
  báo). `401/403` ⇒ `unauthorized`. Lỗi mạng ⇒ `unreachable`; quá `PROBE_TIMEOUT` (10 s) hoặc upstream trả
  `408/504` ⇒ `timeout` — `timeout` là outcome **riêng**, không gộp vào `unreachable`, vì admin cần phân biệt
  "upstream chết" với "upstream chậm" (hai cách sửa khác nhau).
- Provider `auth_kind='bearer'` → **hai** request: (i) `GET /models` **không** auth, (ii) `GET /models`
  **kèm** `Authorization: Bearer`.
  - (i) `401` + (ii) `200` ⇒ `ok` — key đúng **và** endpoint thật sự cần auth.
  - (i) `200` + (ii) `200` ⇒ `ok` **kèm cảnh báo** `public_models`: *"provider trả /models công khai —
    không phân biệt được key đúng/sai; key chỉ được xác nhận khi gọi chat"*.
  - (ii) `401/403` ⇒ `unauthorized` (kết luận chắc chắn, không cần warning).
  - (ii) lỗi mạng ⇒ `unreachable`; (ii) `408/504` hoặc quá hạn ⇒ `timeout`.

**Không** gọi `POST /chat/completions` khi test (tốn tiền, không idempotent, có thể tạo output thật). Hai
request `GET /models` là rẻ và idempotent. Response test **không** chứa key.

## 5. Giá: nhập tay, không hard-code

`model_alias` là nơi khai giá và giá được **snapshot** vào `usage_log` (`docs/schema.md` §4, §7.1). Preset
chỉ gợi ý **model**, không điền giá — giá đổi liên tục, điền sẵn giá cũ là chặn quota sai (đúng hơn:
*không* chặn). Ngoại lệ duy nhất: `ollama` tự host → giá `0`.

| Nguồn | Cách lấy | Quy đổi sang `price_*_micro_per_mtok` |
|---|---|---|
| DeepSeek | `https://api-docs.deepseek.com/quick_start/pricing` | `USD / 1M token × 1_000_000` |
| OpenRouter | `GET /api/v1/models` → `pricing.prompt` / `.completion` / `.input_cache_read` (**USD/token**) | `usd_per_token × 1e12` |
| Command Code | trang pricing / Studio (API rate, no markup) | `USD / 1M token × 1_000_000` |
| Ollama (local) | — | `0` (vẫn đo token theo `usage` upstream trả) |

Ví dụ đã kiểm: `z-ai/glm-5.4` có `pricing.prompt = "0.0000014"` ⇒ `0.0000014 × 1e12 = 1_400_000`
micro-USD/1M token = **$1.40/1M**.

Bảng model ở §3.1 in **cùng phép quy đổi** này (`× 1e12`, làm tròn về số nguyên) để admin đọc được giá
thật trước khi nhập tay — nhưng bảng **không điền giá** và **không** ghi DB: giá của alias vẫn là giá
admin gõ. Hai trường hợp bảng không quy đổi, in nguyên trạng: `-1` → `biến động` (auto-router: không có
giá theo token để nhân), giá vượt `MAX_PRICE_MICRO_PER_MTOK` (1e9 = 1000 USD/1M) thì **chỉ hiển thị**,
không bao giờ tự ghi vào alias.

**Giới hạn đã biết (ghi rõ, không giấu):** DeepSeek công bố giá **peak/off-peak** (off-peak = nửa peak;
peak là 01:00–04:00 và 06:00–10:00 UTC, T2–T6 trừ ngày lễ TQ). `model_alias` chỉ có một bộ giá ⇒ nhập giá
**peak** (cao hơn) để không bao giờ chặn thiếu ngân sách, chấp nhận báo cost cao hơn thực tế vào giờ
off-peak. Không thêm bảng giá theo giờ trong MVP.

## 6. Quota của upstream (HYP-434)

`GET /providers/{id}/quota` (admin session, **read-only**) trả một fragment HTML
(`src/templates/providers/quota.html`) gồm **một khối provider + một khối cho từng key
đang bật** trong pool. Luôn `200` khi provider tồn tại: mọi lỗi đều thành **trạng thái
hiển thị được** bên trong fragment, không bao giờ thành 5xx.

| Trạng thái (`data-quota-status`) | Khi nào |
| --- | --- |
| `available` | đọc được số liệu (danh sách metric không rỗng) |
| `unsupported` | upstream không công bố quota qua API key / chưa có adapter / provider chưa có key khả dụng |
| `error` | có gọi upstream nhưng không đọc được: 401/403, 404, 5xx, timeout, body sai contract |

**Quyết định contract (contract-first, chốt 10/12/2026).** Mỗi adapter khai báo endpoint +
cách đọc body + mức bằng chứng; phần gọi mạng, timeout, cache và map lỗi dùng chung
(`src/admin/provider_quota/mod.rs`).

| Adapter | Upstream | Endpoint | Auth | Mức bằng chứng | Hiển thị |
| --- | --- | --- | --- | --- | --- |
| `balance` | DeepSeek | `GET {origin}/user/balance` (gốc host, **không** nằm dưới `/v1`) | bearer | verified against docs | `is_available`, `total_balance` / `granted_balance` / `topped_up_balance` theo `currency` |
| `key-usage` | OpenRouter | `GET {base_url}/key` | bearer | verified against docs | `usage`, `limit`, `limit_remaining` (fallback `effective_budget`), `limit_reset` / `resets_at`, `is_free_tier` |
| `session-only` | Command Code | **không gọi** | — | verified against real service | `unsupported` + lý do |

Ghi chú từng quyết định:

- **DeepSeek** — response mẫu từ tài liệu chính thức; key sai trả 401. Endpoint nằm ở gốc host
  nên adapter dựng URL từ `origin_of(base_url)`, không nối vào `base_url`.
- **OpenRouter** — `GET /api/v1/credits` (số dư tài khoản) **yêu cầu management key**, không
  phải key inference mà router lưu ⇒ **không dùng**. `GET /api/v1/key` mô tả chính key đang
  dùng (usage / limit / còn lại / kỳ reset) và đo được là có thật (key rác → 401, path lạ →
  404). `limit` vắng hoặc `null` ⇒ hiển thị "không giới hạn", **không** bịa số 0.
- **Command Code** — tài liệu provider chỉ liệt kê 5 endpoint (`chat/completions`, `responses`,
  `messages`, `models`, `systemone`), **không có** endpoint quota. `GET /internal/usage` có
  thật nhưng nằm sau **phiên đăng nhập**: không header → 401 `You're logged out`, và cả
  `Authorization: Bearer` lẫn `x-api-key` đều 401. Số liệu window 5 giờ / tuần / tháng chỉ xem
  được qua Studio hoặc lệnh `/usage` của CLI ⇒ adapter **không gọi upstream** và trả
  `unsupported`. Không dựng số liệu từ nguồn khác.
- Upstream chưa có adapter ⇒ `unsupported` (adapter `none`), không phải lỗi.

**Bất biến an toàn.** Plaintext key chỉ là biến cục bộ của đúng một request và chỉ dùng làm
`Authorization: Bearer`; không log, không cache, không vào view model. View model chỉ có
nhãn/giá trị/thời điểm reset; key được gọi bằng label + 4 ký tự cuối. Thông báo lỗi chỉ chứa
mã trạng thái hoặc câu chữ của ta — **không** ghép body upstream.

**Vận hành.** Timeout 8 s cho mỗi call; cache trong bộ nhớ 30 s theo `provider_uid|key_uid`
(không chứa secret) nên bấm dialog nhiều lần không gọi upstream liên tục.

**Thêm upstream mới** = thêm một file adapter trong `src/admin/provider_quota/` + một dòng
trong `quota_adapter_for` (`src/admin/providers.rs`). Fragment **không** branch theo tên
provider.

**Ngoài phạm vi.** Ngưỡng cảnh báo, lịch sử quota, billing, và việc gọi upstream bằng
management key / phiên đăng nhập.

## 7. Ánh xạ sang AC

- **T2.12** — preset chỉ là giá trị điền sẵn: 6 preset điền `base_url` + `auth_kind` + capability + model gợi ý
  (§2, §3); tạo provider ngoài danh sách preset vẫn chạy; `grep -rn preset src/proxy/` rỗng.
- **T2.13** — bảng validate `base_url` §4.2 (11 dòng assert, gồm `400`, cờ env, `*.localhost` theo RFC 6761, `host.docker.internal` đúng tên).
- **T2.14** — `test connectivity` theo ma trận §4.4 (phân biệt `ok` thật vs `/models` công khai).
- **T2.15** — lọc model gợi ý theo `supported_endpoints` cho preset `commandcode` (§3).
- **T2.16** — `extra_headers_json` từ chối `Authorization` + 11 header reserved (§4.1); test
  `parse_extra_headers("Authorization: Bearer x")` là lỗi, và provider `auth_kind='none'` không thể auth
  qua header tĩnh.
