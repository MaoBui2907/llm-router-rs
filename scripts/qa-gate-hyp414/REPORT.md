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
| 1. UI provider | **PASS** | `/providers` = đúng 5 card, 5 provider (1 card/provider); verathos `data-capability="decision"` + nhãn "Mặt phẳng Decision"; 4 provider LLM giữ `llm`. Bật qua dialog + thêm key qua form dialog thật ⇒ `provider_key` id 5 `qa-ui-key-1` hint `77aa`, card vẫn 1. Ảnh `shots/provider-{360,768,1200}.png`, `shots/dialog-{360,768,1200}.png`. |
| 2. Happy path | **PASS** | `POST /v1/systemone` với alias `d3-mini` → **200**, 776 B: `answers.team.choice=billing`, `answers.urgency.score=1.62`, `answers.churn.noul=0.91`, `receipt.receipt` + `receipt.signature` (79 ký tự) nguyên vẹn, `usage.input_tokens=52`. Giá alias lấy từ `GET /v1/models` (0.015 USD/1M ⇒ 15000). |
| 3. Bất biến pass-through (byte diff) | **PASS** | Alias cùng tên upstream: `sha256(client body) == sha256(bytes upstream nhận)` = `4f3767267c15673f…`, `cmp` exit 0. Alias đổi model: chỉ đúng span giá trị `model` khác (`qa-patch-dec` → `kev-4b`), prefix 1 B và tail 114 B **giống tuyệt đối**. Body client có newline + emoji + `\n` escape + nested list/float `2.50` + `null` + `true` + non-ASCII — tất cả tới upstream nguyên văn. |
| 4. Accounting | **PASS** | `usage_log` đúng 1 hàng/request: alias `d3-mini`, provider `verathos`, upstream `d3-mini`, `prompt_tokens=52` (= `usage.input_tokens`), `cost_micro_usd=1` = `ceil(52×15000/1e6)=ceil(0.78)`, `latency_ms` 2–20, `status_code=200`, `usage_source='upstream'`. `/usage` hiện hàng đó (cột: key, alias, model upstream, prompt, cost 0.000001, 200 ok). `quota_window.used_micro_usd` = Σ `usage_log.cost_micro_usd` → **INVARIANT_OK**. Key hạn mức 1 micro-USD: request 1 = 200, request 2 = **429** kèm `x-quota-limit-micro-usd: 1` / `x-quota-used-micro-usd: 1` / `x-quota-warning: 1` — chặn đúng như chat. |
| 5. Chống route chéo | **PASS** | Alias LLM (`ds-flash-test`) gọi `/v1/systemone` → 400 `plane_mismatch`; alias decision (`d3-mini`) gọi `/v1/chat/completions` → 400 `plane_mismatch`. `GET /_state` của mock: `upstream_delta=0` cho cả hai. `usage_log` 2 hàng `client_error`, `error_code=plane_mismatch`, `alias` NULL, `cost=0`, `usage_source='missing'` — đúng quy ước hiện hành. |
| 6. Key pool/retry | **PASS** | 401 (`vk-FIXTURE-BROKEN`): 200 cho client, `upstream_requests=2`, key hỏng `cooldown_until` +600 s, `consecutive_failures=1`, `last_error_code=key_invalid`. 429 (`Retry-After: 7`): 200, `upstream_requests=2`, cooldown key ≈ **+7.1 s** (tôn trọng Retry-After), `backoff_level=1`, `error=key_rate_limited`. Đứt sau byte đầu (mock `mode=cut`): **502** `upstream_unavailable`, `upstream_requests=1` — **không** retry. |
| 7. Bảo mật | **PASS** | 0 plaintext key trong `router.db`, `router.db-wal`, `router.log`, `mock.log`, HTML dialog/provider/usage, và trong **cả 9 ảnh PNG** (`grep -a` từng key fixture). DB lưu envelope `v1:<ciphertext>` + `api_key_last4` + fingerprint; UI chỉ hiện `••••77aa`/`••••9f2c`. Không có ảnh/log nào lộ secret. |
| 8. Rollback | **PASS** | Bật binary cũ (`main@a2ca8f1`, 4 migration) trên volume mới → tạo provider + alias `legacy-alias`; bật binary mới ⇒ `max(version)=5`, sinh `backup/pre-migrate-0005-20261208T203711.db` (188 K, 4 migration, **không** có cột `plane`), backfill `supports_llm=1`, alias `plane=llm`. Khôi phục snapshot + chạy lại binary cũ ⇒ `readyz={"status":"ok"}`, alias/provider còn nguyên. |

## Regression

- `cargo test --release` trên head `16b86db`: **449 passed, 0 failed**, 30 test binary, exit 0. Không có suite fail.
- `POST /v1/chat/completions` qua alias LLM sau khi thêm decision plane: **200**, `prompt 11 / completion 3 / cost 6`, `usage_source='upstream'` — chat không đổi hành vi.
- `POST /systemone` (không `/v1`) → **308** `location: /v1/systemone`.
- `GET /v1/models` mặc định chỉ trả plane `llm`; `?plane=decision` trả alias decision; `?plane=bogus` → 400 `unknown plane ...` — đúng `docs/api.md`.

## Defect

### D1 — form tạo alias không chọn được provider decision (major, UI)

- **Tái hiện**: mở `/models/new` → radio "Mặt phẳng" chọn `decision` → select `#provider_id` **vẫn** disable option verathos, vẫn giữ `deepseek … llm`, và **không** có handler client-side (`onchange`/`hx-*` rỗng).
- **Mong đợi**: đổi plane ⇒ select cập nhật theo `data-capability` (hoặc render lại qua htmx), hoặc server nhận `?plane=decision`.
- **Thực tế**: `src/templates/models/form.html:104-107` render `disabled` theo biến `plane` của server; `src/admin/models.rs:1051` (`new_form`) luôn seed `PLANES[0]` = `llm`; `?plane=decision` không được đọc (`plane_decision_checked=false`). Người dùng bấm "Tạo alias" ⇒ 400 "Provider 'deepseek' phục vụ LLM …" và **không có cách nào chọn verathos trong UI**; phải POST tay hoặc sửa DOM.
- **Ảnh hưởng**: AC-1/AC-2 đi qua đường UI; alias quyết định chỉ tạo được bằng HTTP trực tiếp. Bộ test hiện tại không bắt được vì `tests/common/mod.rs:701 create_alias_on()` POST thẳng form với `plane=decision`, không render/chọn từ UI.
- **Mức độ**: major (không phải blocker — API + dữ liệu đúng, chỉ đường UI hỏng).

## Chưa kiểm được

- Không có **key Verathos thật**: response fixture lấy từ tài liệu + `GET /v1/models` thật, mock tái tạo đúng shape. Chưa chứng minh với upstream thật (mức "verified against spec", không phải "verified against the real service") — cần `VERATHOS_API_KEY` để đóng nốt.
- `usage_log.ttft_ms` NULL cho decision (non-stream) — đúng `docs/schema.md:302` ("stream only"), nhưng AC-4 chỉ yêu cầu "latency" nên không tính là defect.
- Không kiểm Docker image/compose (ngoài scope HYP-414).
