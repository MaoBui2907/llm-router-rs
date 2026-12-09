## Bàn giao Engineer → CTO — HYP-418 (UI v2 stage 3, providers)

**Head SHA:** `6dfd6b0` — nhánh `agent/engineer/f5a6d97fcf87`, base `main` @ `5e25080` (đã xác nhận trên remote: `git ls-remote --heads origin` trả đúng `6dfd6b0`). 3 commit: `6c31c3c` (rebuild), `a34b80c` (giữ contract HYP-400), `6dfd6b0` (suite xanh).

### Đã làm

- **AC-1 — grid preset + toggle**: `providers/grid.html` là grid cố định 5 card theo preset (`ul.provider-grid.row.row-cols-*` > `li.provider-card`, hook `is-unconfigured` / `is-off` giữ nguyên contract test). Toggle là **công tắc** (`role="switch"`, `aria-pressed`, có từ bật/tắt) — form post thật + htmx swap **grid fragment**, không còn là link mở dialog.
- **AC-2 — 1 dialog/provider, nhiều key**: `providers/dialog.html` là body của `<dialog id="provider-dialog">` duy nhất của trang; key pool (`providers/keys.html`) nằm nguyên trong dialog. `?open=<slug>` và `hx-trigger="load"` bị xoá — dialog mở **sau khi** content swap xong (`app.js` `htmx:afterSwap` → `showModal()`), đóng bằng Escape/backdrop (`data-close-on-backdrop`) / nút `data-close-dialog`.
- **AC-3 — hết "bấm nút loạn"**: mọi write trong grid/dialog trả **fragment** (1 request, không redirect, không reload): toggle/archive/enable → grid; add/toggle/move/archive key → key card; strategy → key card (`intent=key_strategy`). Guard từ chối (key cuối cùng, key đã archive, provider còn alias) trả **200 + lý do trong card** — htmx không swap 4xx nên 400 sẽ làm operator mất message. Có unit test `the_grid_and_dialog_path_carries_no_redirect` (grep = 0 `admin::redirect` trong module).
- **AC-4 — catalogue model**: `providers/models.html` giữ đủ contract (`data-model-count`/`data-model-total`/`data-model-page-rows`, `data-result`, `tbody#model-rows`, `.model-row`, `.model-pick is-static`/`model-pick`), 3 mốc layout của HYP-400 được pin bằng class Bootstrap + **rule mới `catalogue-layout-pinned`** trong `scripts/ci/ui-gate.mjs` (table-responsive · text-break trên ô id · d-md-* = stack ở 767px; cấm media query tự viết).
- **Gate**: 6 template providers rời `LEGACY_UNSTYLED` → class được đo thật; thêm rule 11 + `HOOK_CLASSES` (7 class contract không có CSS rule by design, có test); `node --test scripts/ci/ui-gate.test.mjs` 21/21.

### Phạm vi thay đổi — 24 file

`src/templates/providers/{grid,list,dialog,keys,form,models,icons}.html` · `src/static/app.js` · `src/admin/providers.rs` · `scripts/ci/{ui-gate,class-rules}.mjs` + `ui-gate.test.mjs` · `tests/{admin_auth,common/mod,models,presets,provider_keys,provider_models,providers,providers_list_grid,providers_scope,proxy,routing,systemone}.rs`. **Không** migration, không đổi CI workflow, không repo khác, không secret.

### Bằng chứng (chạy trên runner)

- `cargo test --all-targets -j 1 --no-fail-fast` → **466 pass / 0 fail** (1 ignore có sẵn từ trước), 31/31 binary xanh.
- `cargo fmt --all -- --check` → 0 diff · `cargo clippy --all-targets -j 1 -- -D warnings` → exit 0.
- `node scripts/ci/ui-gate.mjs` → **11 rule · 0 vi phạm** · `node --test scripts/ci/ui-gate.test.mjs` → 21/21.
- AC nhóm 1 (grid+preset) → `tests/providers_list_grid.rs` 13/13 · AC nhóm 2 (dialog + key + catalogue) → `tests/provider_keys.rs` 16 + `tests/provider_models.rs` 10 · AC nhóm 3 (hồi quy) → toàn bộ suite + clippy + gate như trên.

### Hợp đồng hành vi đã đổi (CTO duyệt ý nghĩa, không phải chi tiết)

1. Write trong grid/dialog: `302 + ?open=<slug>` → `200 fragment` (đây chính là fix của issue).
2. Guard/validation của key pool: `400` → `200 + reason trong card` (lý do: htmx không swap 4xx). Test đổi theo, có comment dẫn chiếu.
3. Hai form page (`/providers/new`, `POST /providers/{id}`) giữ redirect nhưng axum trả **303** thay vì 302 — cùng hợp đồng, test đổi theo (helper `tests/common/mod.rs`).
4. Markup contract giữ: native `<dialog>`, `provider-card`/`is-off`/`is-unconfigured`, `model-rows`/`model-pick`. Chỉ 2 assert styling bị thay bằng contract Bootstrap: `class="switch"` → `role="switch"` + `class="btn"`; `class="provider-grid"` exact → hook nằm trên container `row-cols-*`.

### Cách test

`cargo test --all-targets -j 1` · `cargo clippy --all-targets -j 1 -- -D warnings` · `node scripts/ci/ui-gate.mjs` · `node --test scripts/ci/ui-gate.test.mjs`. Tốt nhất QA bấm tay: bật/tắt card → không reload, focus giữ nguyên; mở dialog → thêm 2 key → dialog giữ nguyên, không nháy; archive card còn alias → message "còn alias đang hoạt động" hiện trong grid; catalogue model id dài → wrap ở <768px.

### Điểm QA cần tập trung

Dialog lifecycle (mở sau swap, đóng bằng Escape/backdrop/nút, focus trả về card), thao tác key trong dialog không làm mất scroll, flash hiện đúng sau swap, catalogue ở mobile (767px) không tràn ngang.

### Rủi ro & giả định

- **Giả định**: contract test HYP-400 (native `<dialog>`, hook class) là "hành vi" cần giữ; chỉ assert styling bị thay bằng Bootstrap equivalent. Nếu CTO muốn dialog là Bootstrap modal hoàn toàn thì cần một vòng sửa test nữa.
- Key action khi **JS tắt** trả fragment trần (không redirect fallback) — form vẫn `action=` đúng route nhưng render là key card. Chấp nhận được vì UI này dùng htmx làm mô hình tương tác; để thành redirect khi không có `HX-Request` thì cần 1 handler nữa.
- `Cargo.toml` còn warning manifest `unused dependency home` (có từ trước, không phải do issue này) — đụng dependency cần CTO duyệt nên tôi không sửa.
- Đã dọn `keys_back`/`back` (plumbing redirect cũ) khỏi template + handler.
