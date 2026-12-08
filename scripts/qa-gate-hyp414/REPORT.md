# HYP-414 — Gate nghiệm thu end-to-end System One (verification unit)

- **Head kiểm**: `16b86db` — `test(proxy): archived-LLM-alias case now expects 400 plane_mismatch (HYP-413 AC-4)`, đầu PR #32 (CTO đã review PASS ở HYP-413).
- **Chưa merge `main`**: `origin/main` = `fee2cb8` (chỉ có stage 1 / PR #31). Toàn bộ bằng chứng dưới đây đo trên worktree của `16b86db`, **không** phải trên `main`.
- **Verathos API đã pin**: `https://verathos.ai/docs/api.md` (9188 B, sha256 `eca8d841…`), `GET https://api.verathos.ai/v1/models` (sha256 `f7a5b547…`) — tải 2026-12-08, lưu tại `verathos-api-pinned.md` / `verathos-models-pinned.json`. Model + giá dùng cho alias lấy từ đó: `d3-mini` = 0.015 USD/1M token input ⇒ `price_in = 15000` micro-USD.
- **Mức bằng chứng**: mock upstream tự dựng theo shape tài liệu Verathos (không phải tài khoản Verathos thật). Không có key Verathos thật trong môi trường QA — xem "Chưa kiểm được".

## Cách chạy lại

```bash
cd scripts/qa-gate-hyp414
./run.sh          # DB mới + mock :9400 + router :8089, admin qa-owner@example.test
./seed.sh         # provider/key/alias dựng bằng đúng form admin POST của UI
./api-tests.sh    # AC-2/3/4/5 + regression chat + 308
./retry.sh        # AC-6 + /usage
./upgrade.sh      # AC-8 (cần binary cũ: worktree tại main@a2ca8f1)
```

`mock-verathos.mjs` ghi **raw bytes** từng request vào `out/bodies/N.bin` + `out/requests.jsonl` (chỉ `last4` của key, không bao giờ plaintext).

## Đối chiếu 8 nhóm AC

| AC | Kết quả | Bằng chứng |
| --- | --- | --- |
| 1. UI provider | **PASS** | `/providers` render **5 card / 5 provider-card-name / 5 provider-card-head** (2 provider đã cấu hình + 3 preset chưa cấu hình) ⇒ **1 card cho mỗi provider**, không nhân đôi. Verathos = **1** card, `data-capability="decision"`, nhãn "Mặt phẳng Decision"; 4 card còn lại giữ `llm`. Bật qua dialog preset + thêm key qua **form dialog thật** (`POST /providers/1/keys`, 302) ⇒ `provider_key` id 5 `qa-ui-key-1` hint `77aa`, card vẫn 1. Ảnh `shots/provider-{360,768,1200}.png`, `shots/dialog-{360,768,1200}.png`. |
| 2. Happy path | **PASS** | `POST /v1/systemone` với alias `d3-mini` → **200**, 776 B: `answers.team.choice=billing`, `answers.urgency.score=1.62`, `answers.churn.noul=0.91`, `receipt.receipt` + `receipt.signature` (79 ký tự) nguyên vẹn, `usage.input_tokens=52`. Giá alias lấy từ `GET /v1/models` (0.015 USD/1M ⇒ 15000). |
| 3. Bất biến pass-through (byte diff) | **PASS** | Alias cùng tên upstream: `sha256(client body) == sha256(bytes upstream nhận)` = `4f3767267c15673f…`, `cmp` exit 0. Alias đổi model: chỉ đúng span giá trị `model` khác (`qa-patch-dec` → `kev-4b`), prefix 1 B và tail 114 B **giống tuyệt đối**. Body client có newline + emoji + `\n` escape + nested list/float `2.50` + `null` + `true` + non-ASCII — tất cả tới upstream nguyên văn. |
| 4. Accounting | **PASS** | `usage_log` đúng 1 hàng/request: alias `d3-mini`, provider `verathos`, upstream `d3-mini`, `prompt_tokens=52` (= `usage.input_tokens`), `cost_micro_usd=1` = `ceil(52×15000/1e6)=ceil(0.78)`, `latency_ms` 2–20, `status_code=200`, `usage_source='upstream'`. `/usage` hiện hàng đó (cột: key, alias, model upstream, prompt, cost 0.000001, 200 ok). `quota_window.used_micro_usd` = Σ `usage_log.cost_micro_usd` → **INVARIANT_OK**. Key hạn mức 1 micro-USD: request 1 = 200, request 2 = **429** kèm `x-quota-limit-micro-usd: 1` / `x-quota-used-micro-usd: 1` / `x-quota-warning: 1` — chặn đúng như chat. |
| 5. Chống route chéo | **PASS** | Alias LLM (`ds-flash-test`) gọi `/v1/systemone` → 400 `plane_mismatch`; alias decision (`d3-mini`) gọi `/v1/chat/completions` → 400 `plane_mismatch`. `GET /_state` của mock: `upstream_delta=0` cho cả hai. `usage_log` 2 hàng `client_error`, `error_code=plane_mismatch`, `alias` NULL, `cost=0`, `usage_source='missing'` — đúng quy ước hiện hành. |
| 6. Key pool/retry | **PASS** | **a) 401** (`vk-FIXTURE-BROKEN` `…aa11` lên đầu pool): client **200**, `upstream_requests=2` (1 lần key hỏng + 1 lần key kế), key hỏng `cooldown_until - ts = 600012 ms` ≈ 10 phút, `consecutive_failures=1`, `last_error_code=key_invalid`. **b) 429** (`Retry-After: 7`, key `…bb22` lên đầu): client **200**, `upstream_requests=2`, `cooldown_until - ts = 6907 ms` ⇒ **tôn trọng Retry-After**, `backoff_level=1`, `last_error_code=key_rate_limited`. **c) đứt sau byte đầu** (`mode=cut`, chỉ để lại key `…9f2c` trong pool): 2 client call ⇒ **đúng 2** upstream request (`seq 11→13`, cả hai `****9f2c`) = **1 request/call, không retry**; client nhận **502** `upstream_unavailable` (buffered chưa commit nên đúng `docs/routing.md §5`), `usage_log` `outcome='upstream_error'`, `cost=0`. |
| 7. Bảo mật | **PASS** | 0 plaintext key trong `router.db`, `router.db-wal`, `router.log`, `mock.log`, HTML dialog/provider/usage, và trong **cả 9 ảnh PNG** (`grep -a` từng key fixture). DB lưu envelope `v1:<ciphertext>` + `api_key_last4` + fingerprint; UI chỉ hiện `••••77aa`/`••••9f2c`. Không có ảnh/log nào lộ secret. |
| 8. Rollback | **PASS** | Bật binary cũ (`main@a2ca8f1`, 4 migration) trên volume mới → tạo provider + alias `legacy-alias`; bật binary mới ⇒ `max(version)=5`, sinh `backup/pre-migrate-0005-20261208T203711.db` (188 K, 4 migration, **không** có cột `plane`), backfill `supports_llm=1`, alias `plane=llm`. Khôi phục snapshot + chạy lại binary cũ ⇒ `readyz={"status":"ok"}`, alias/provider còn nguyên. |

### Ghi chú cách đo AC-6 (quan trọng khi đọc lại log)

- Lần chạy `retry.sh` đầu tiên cho AC-6c ra **2** upstream request: lúc đó key 429 (`…bb22`) vẫn đứng đầu pool và đang cooldown **đã hết**, nên attempt 1 ăn 429 (lỗi "từ chối trước khi sinh completion" — được phép retry) rồi mới sang key `…9f2c` gặp body bị cắt. Đó **không** phải retry sau khi đứt.
- Đo lại tách bạch: tắt 3 key còn lại qua form admin (`/providers/1/keys/{3,2,5}/toggle`, 302) ⇒ pool chỉ còn `…9f2c` ⇒ 2 client call = 2 upstream request, đúng 1/call.
- Hàng **502** `upstream_error … thiếu usage` thấy trên `/usage` (20:31, 23 ms) chính là attempt `mode=cut` ở AC-6c — không phải dữ liệu lạc, và `cost=0`, `usage_source='missing'` đúng quy ước (`docs/schema.md:370`).

## Regression

- `cargo test --release` trên head `16b86db`: **449 passed, 0 failed**, 30 test binary, exit 0. Không có suite fail.
- `POST /v1/chat/completions` qua alias LLM sau khi thêm decision plane: **200**, `prompt 11 / completion 3 / cost 6`, `usage_source='upstream'` — chat không đổi hành vi.
- `POST /systemone` (không `/v1`) → **308** `location: /v1/systemone`.
- `GET /v1/models` mặc định chỉ trả plane `llm`; `?plane=decision` trả alias decision; `?plane=bogus` → 400 `unknown plane ...` — đúng `docs/api.md`.

## Defect

### D1 — form tạo alias không chọn được provider decision ở lần đầu (major, UI)

- **Tái hiện (Chromium thật, `/models/new`)**: click radio "decision" (Playwright `click()`, không phải sửa DOM) → `input[name=plane][value=decision].checked = true`, nhưng `select[name=provider_id]`: `value` **vẫn = 2 (deepseek · llm)**, option verathos **`disabled = true`**, `disabledCount = 1`. Không có handler client-side: `grep -n 'hx-\|onchange\|addEventListener' src/templates/models/form.html` ⇒ **rỗng** (không có htmx/JS nào ử form này).
- **Mong đợi**: đổi plane ⇒ select cập nhật theo `data-capability` (mỗi `<option>` đã có sẵn `data-capability`), hoặc server nhận `?plane=decision` để render thẳng.
- **Thực tế**: `src/templates/models/form.html:105` render `{% if !p.supports_plane(plane) %}disabled{% endif %}` theo biến `plane` **của server**; `src/admin/models.rs:1051 new_form` không nhận query (`State` + `Extension` only) và luôn truyền `PLANES[0]` = `llm` (`:1063`) ⇒ `GET /models/new?plane=decision` trả 200 nhưng **0** radio `decision` checked (đo được).
- **Hệ quả**: người dùng bấm "Tạo alias" ⇒ **400** *"Provider 'deepseek' phục vụ LLM — không dùng được cho alias mặt phẳng Decision (System One)"*. Form render lại **đúng** lúc này (plane=decision, verathos bật, deepseek `disabled`), nhưng `selected` vẫn ghim vào option disabled ⇒ phải tự đổi provider rồi submit lần 2 mới thành công (đã đo: submit lần 2 với `provider_id=1` ⇒ **302 `/models?ok=alias_created`**, DB có `qa-ui-dec-defect3` plane `decision`). Tức luồng UI **luôn cần 1 lần submit hỏng** trước — không phải "không làm được" mà là luồng chính sai.
- **Vì sao bộ test không bắt**: `tests/common/mod.rs:701 create_alias_on()` POST thẳng form với `plane=decision` đã set sẵn, không đi qua bước render/chọn của UI ⇒ 449 test xanh không chứng minh được luồng UI này.
- **Ảnh**: `shots/aliasform-{360,768,1200}.png` (trạng thái mặc định llm), `shots/defect-d1-aliasform-1200.png` (decision checked + verathos vẫn bị disable).
- **Mức độ**: **major** — data-plane và API đúng, nhưng luồng UI chính của tính năng mới hỏng; cần sửa trước khi coi MVP "có UI" là xong.

### D2 — dialog provider tràn ngang ở 360 px (minor, UI)

- **Tái hiện**: `/providers/dialog?preset=verathos` ở viewport 360 → `window.innerWidth=360` nhưng `document.documentElement.scrollWidth=409` (+49 px). Phần tử tràn: `table` (rộng 401 px) trong dialog.
- **Mong đợi**: không tràn ngang (bảng key co lại hoặc cho phép scroll trong khung) — ảnh chụp 360 phải rộng đúng 360.
- **Thực tế**: ảnh `shots/dialog-360.png` rộng **409 px** (bằng chứng byte-level: PNG IHDR width = 409), hai trang kia đúng 360/768.
- **Mức độ**: minor (không chặn chức năng; đọc được trên mobile vẫn phải cuộn ngang).

## Chưa kiểm được

- Không có **key Verathos thật**: response fixture lấy từ tài liệu + `GET /v1/models` thật, mock tái tạo đúng shape. Chưa chứng minh với upstream thật (mức "verified against spec", không phải "verified against the real service") — cần `VERATHOS_API_KEY` để đóng nốt.
- `usage_log.ttft_ms` NULL cho decision (non-stream) — đúng `docs/schema.md:302` ("stream only"), nhưng AC-4 chỉ yêu cầu "latency" nên không tính là defect.
- Không kiểm Docker image/compose (ngoài scope HYP-414).

## Verdict

**FAIL** — 8/8 nhóm AC đạt trên data-plane, nhưng còn **1 defect major ở UI (`D1`)** nằm đúng trên luồng chính của tính năng (tạo alias mặt phẳng decision qua form).

Điều kiện để PASS lại: sửa `D1` (đổi plane ⇒ select provider cập nhật theo `data-capability`, hoặc `new_form` nhận `?plane=decision`), thêm test UI/render cho luồng này, rồi chạy lại `scripts/qa-gate-hyp414/*.sh` trên head mới. `D2` (tràn ngang 360) là minor, có thể gộp cùng lượt sửa.
