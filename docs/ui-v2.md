# Admin UI v2 — hợp đồng prototype (stage 1)

Trạng thái: **prototype dựng xong, chờ duyệt** · Ngày: 08/12/2026 · Issue: HYP-416 (cha: HYP-415)
Tài liệu liên quan: `docs/ui.md` (spec "SỔ CÁI" — vẫn đúng về mục tiêu/typography/mật độ, thay về **cách dựng**: component lib thay CSS tự viết), `docs/spec.md §2/§9` (stack, offline).

Prototype: `design/prototype-v2/` — **mở `index.html` trực tiếp bằng trình duyệt (file://), không cần server, không cần network.**

```bash
design/prototype-v2/build.sh                      # _parts/*.html → index.html + standalone.html
design/prototype-v2/check.sh                      # đo AC-1..AC-4 tĩnh, exit 1 nếu vi phạm
node design/prototype-v2/test/flows.mjs           # đo TƯƠNG TÁC 5 luồng (jsdom + htmx thật)
```

| Tệp | Vai trò |
|---|---|
| `index.html` | 11 màn + 5 luồng, tham chiếu `vendor/*` (bản review trong repo) |
| `standalone.html` | y hệt, Bootstrap/CSS/JS nhúng inline — 1 file để gửi user mở là xem được |
| `theme.css` | **chỉ token**: `:root` + 50 custom property, override `--bs-*` của Bootstrap. 0 selector khác, 0 `!important` |
| `app.js` | 221 dòng glue: modal xác nhận, flash, mở dialog sau swap, focus sau swap. **+ extension `mock` chỉ dùng cho prototype** |
| `vendor/` | Bootstrap 5.3.3 css+js, htmx 2.0.4 — dist dựng sẵn, không build step |
| `test/flows.mjs` | harness tương tác: jsdom + `vendor/htmx.min.js` + `vendor/bootstrap.bundle.min.js` + `app.js` thật, 5 luồng / 43 assert. Cần `npm i jsdom`; **không** nằm trong đường build sản phẩm, không chạy trong CI Rust |

> **Ranh giới prototype ↔ sản phẩm.** `hx-ext="mock"` trên `<body>`, toàn bộ `<template data-mock>` và nhánh `window.htmx.defineExtension('mock', …)` trong `app.js` là **giả lập server**, phải bỏ ở bản thật. Mọi thứ còn lại — markup, `class`, `hx-post/get/target/swap/trigger`, `data-confirm`, `data-flash-region` — là hợp đồng Engineer phải render y nguyên. Khi bỏ mock, hành vi thật do htmx + askama lo, không cần viết thêm JS.

---

## 1. Mục tiêu

Ba câu hỏi của người vận hành (giữ nguyên từ `docs/ui.md §1`): *hôm nay tốn bao nhiêu · key nào sắp chạm hạn mức · request lúc 13:52 hỏng vì sao*.

Cái phải sửa lần này không phải màu, mà là **cơ chế**:

1. **Không tự viết CSS nữa.** Toàn bộ hình dạng đến từ dist Bootstrap; ta chỉ đổi token. Đo được: `theme.css` của bản thật chỉ có `:root` + đúng 11 selector ngoại lệ **ghi tên trong `scripts/ci/ui-gate.mjs`** (3 block dialog HYP-444, 4 selector form HYP-453, 1 block usage table HYP-454, 3 block nút HYP-479: `.btn-dark`, `.btn-outline-secondary`, `.btn-outline-danger`); prototype vẫn 0 selector.
2. **Không tự chế JS trong markup.** 0 `onclick/onsubmit/onchange`, 0 `style=`. Mọi tương tác là `hx-*` + hết.
3. **"Bấm nút loạn" phải hết và phải chứng minh được.** Nguyên nhân cũ (đo trên `main` = `e3886b0`): 23 form POST nhưng chỉ 3 dùng `hx-post` → 20 form reload cả trang; 31 chỗ `redirect` sau khi ghi → mất scroll/vị trí; 11 handler inline + 7 `window.confirm()` → chặn JS, mất focus; dialog mở bằng `hx-trigger="load"` → nhấp nháy. v2 bỏ cả bốn.

---

## 2. Phạm vi màn

11 khối `[data-screen]` (issue yêu cầu 8 — thêm 3 vì dialog/reveal/error là trạng thái riêng, không phải màn mới):

| # | `data-screen` | Route | Nội dung |
|---|---|---|---|
| S01 | `login` | `/login` | đăng nhập, trạng thái lỗi sai mật khẩu, không topbar |
| S02 | `dashboard` | `/` | 4 số liệu chính + 4 biểu đồ ngày (request, chi phí, token, lỗi/thiếu usage) + 3 biểu đồ phân bố (top 5 key, provider, model alias) + cấu hình hiện tại + provider đang bật; mỗi biểu đồ có bảng thô trong `<details>` |
| S03 | `providers-list` | `/providers` | grid preset (deepseek/openrouter/commandcode/ollama) + provider đã bật; toggle + archive |
| S04 | `provider-dialog` | `/providers/dialog` | **1 dialog / provider chứa nhiều key** (HYP-405): pool key đầy đủ + strategy + thêm key; không cột kết nối, không base URL, không đếm key/alias (HYP-462) |
| S05 | `models-list` | `/models` | alias → nhiều target, giá theo upstream, archive |
| S06 | `keys-list` | `/keys` | quota bằng `progress`, rotate/revoke/thu hồi |
| S07 | `key-reveal` | `/keys/{id}?created=1` | secret hiện **đúng một lần**, `input-group` + cảnh báo |
| S08 | `sessions` | `/sessions` | phiên đăng nhập, nút của phiên hiện tại `disabled` |
| S09 | `usage-list` | `/usage` | 12 cột, `table-sm` + `table-responsive`, số 12 chữ số wrap được |
| S10 | `settings` | `/settings` | 3 giá trị toàn cục, lỗi gắn tại field |
| S11 | `error` | `error.html` | 404/500, có brand + lối về |

Không thêm route, không thêm feature, không đổi nhãn tiếng Việt hiện có.

---

## 3. Luật CSS — ngưỡng đo được

| Luật | Ngưỡng | Cách đo |
|---|---|---|
| Selector tự viết | **0** (chỉ `:root`) | `check.sh` bóc comment, liệt kê prelude `{` → phải đúng `[':root']` |
| Khai báo ngoài token | **0** — mọi dòng trong `:root` phải là `--tên: giá trị;` | như trên |
| `!important` | **0** | `grep -c '!important' theme.css` |
| Dòng `theme.css` | ≤ 150 | `wc -l` = 81 |
| Handler inline | **0** `on*=` | `grep -cE 'on(click\|submit\|change\|load)=\| style="'` |
| `window.confirm()` | **0** | `grep` trên `app.js` sau khi bóc comment = 0 |
| Asset ngoài | **0** — chỉ `vendor/`, `theme.css`, `app.js` | `check.sh` quét `link/script/img/url()/@import` |
| License | chỉ MIT / Apache-2.0 / BSD / 0BSD | bảng §7 |

Token `theme.css` chia 4 nhóm: **surfaces** (nền/chữ/viền), **action** (monochrome — hành động không mang nghĩa trạng thái), **state** (chỉ nơi màu mang nghĩa, luôn kèm chữ), **components + type** (2 font hệ thống, không web font → 0 request).

**Dark mode là mặc định (HYP-479 — không có toggle).** App chỉ có **một theme tối duy nhất**: cả 3 shell (`base.html`, `login.html`, `error.html`) render `<html lang="vi" data-bs-theme="dark">` + `<meta name="color-scheme" content="dark">`; `theme.css` khai báo token tối trong `:root`. Không có nút chuyển sáng/tối, không lưu preference, không sửa `app.js`, không thêm bảng/DB/config. Markup không còn literal nền sáng (`bg-white` → `bg-body-secondary`) và badge thương hiệu dùng `text-bg-primary` để không chìm vào nền tối; thanh tiến độ có chữ ở `/keys` dùng `text-bg-warning` / `text-bg-danger` để chữ đạt tương phản. Token tối (đo trên nền `#161a20` / canvas `#0f1115`):

| Nhóm | Token | Giá trị | Tương phản |
|---|---|---|---|
| Surfaces | `--bs-body-bg` / `--bs-body-bg-rgb` | `#161a20` / `22, 26, 32` | nền card/table/form |
| Surfaces | `--bs-tertiary-bg` / `--bs-tertiary-bg-rgb` | `#0f1115` / `15, 17, 21` | canvas (`bg-body-tertiary`) |
| Surfaces | `--bs-secondary-bg` / `--bs-secondary-bg-rgb` | `#1b2028` / `27, 32, 40` | navbar, modal, card header |
| Surfaces | `--bs-body-color` | `#e6e9ee` | 14,4:1 trên body-bg · 15,5:1 trên canvas |
| Surfaces | `--bs-secondary-color` | `#9aa4b2` | 6,9:1 trên body-bg · 7,5:1 trên canvas |
| Surfaces | `--bs-tertiary-color` | `#8490a1` | 5,4:1 trên body-bg · 5,8:1 trên canvas |
| Surfaces | `--bs-border-color` | `#657186` | 3,5:1 / 3,8:1 (WCAG 1.4.11) |
| Đường viền phụ | `--bs-modal-bg`, `--bs-table-striped-bg` | `#1b2028` | modal / hàng kẻ |
| Action | `--bs-primary` / `--bs-primary-rgb` | `#2f6fdd` / `47, 111, 221` | chữ trắng 4,7:1; 3,7:1 trên body-bg |
| Action | `--lr-on-primary` / `--lr-primary-hover` / `--lr-primary-active` | `#fff` / `#2a64c8` / `#1e4fa6` | chỉ dùng trong `.btn-dark` (token, 0 literal) |
| Action | `--lr-outline-color` / `--lr-outline-border` / `--lr-outline-hover-bg` / `--lr-outline-active-bg` | `#c5cedb` / `#7f8b9c` / `#2a3341` / `#343f50` | nút `.btn-outline-secondary`: chữ 11,0:1; viền 5,1:1 |
| Action | `--lr-danger-outline-color` / `--lr-danger-outline-border` / `--lr-danger-outline-hover-bg` / `--lr-danger-outline-active-bg` | `#ea868f` / `#d95c69` / `#c93241` / `#a02431` | nút `.btn-outline-danger`: chữ 6,9:1; viền 4,7:1 |
| Link | `--bs-link-color-rgb` / `--bs-link-hover-color-rgb` | `110, 168, 254` / `139, 185, 254` | 7,2:1 / 8,7:1 trên body-bg |
| Link | `--bs-focus-ring-color` | `rgba(79, 140, 255, .55)` | vòng focus trên nền tối |
| State | `--bs-success-text-emphasis` / `-bg-subtle` / `-border-subtle` | `#75b798` / `#051b11` / `#0f5132` | 7,7:1 |
| State | `--bs-warning-text-emphasis` / `-bg-subtle` / `-border-subtle` | `#ffda6a` / `#332701` / `#997404` | 10,8:1 |
| State | `--bs-danger-text-emphasis` / `-bg-subtle` / `-border-subtle` | `#ea868f` / `#2c0b0e` / `#842029` | 7,2:1 |
| State | `--bs-info-text-emphasis` / `-bg-subtle` / `-border-subtle` | `#6edff6` / `#032830` / `#087990` | 10,0:1 |
| Components | `--bs-progress-bar-bg` / `--bs-code-color` / `--bs-navbar-color` / `--bs-navbar-active-color` | `#4f8cff` / `#e685b5` / `#aeb7c4` / `#f2f4f7` | thanh tiến độ, code, navbar |

**Ranh giới của `:root` (HYP-453 — đọc trước khi thêm token).** Bootstrap khai token của **từng component trên chính component đó** (`.card`, `.modal`, `.badge`, `.table`, `.progress`, `.navbar`), nên một dòng `--bs-card-border-color: …` trong `:root` **không bao giờ thắng** — cascade dừng ở component. Muốn đổi thì đổi **token nguồn** mà component đọc (`--bs-border-color-translucent`, `--bs-border-radius`, `--bs-modal-*` — bản thật khai đủ họ `--bs-modal-*` trong `:root` vì `<dialog>` của mình không có `.modal`). Còn lại Bootstrap biên dịch **literal**: `.btn-primary` = `#0d6efd` (nên **hành động chính dùng `btn-dark`**, đúng như prototype, `docs/ui-v2.md §4`) và focus ring / checked của form (`#86b7fe`, `rgba(13,110,253,.25)`, `#0d6efd`) — nhóm sau được CTO mở **4 selector** trong `THEME_CSS_ALLOWED_SELECTORS` (HYP-453: `.form-control:focus`, `.form-select:focus`, `.form-check-input:checked`, `.form-check-input:focus` — cái cuối là focus ring của checkbox/radio, `:checked` không che được), mỗi block chỉ đọc `--bs-primary` / `--bs-focus-ring-*`, 0 literal, 0 `!important`. Bản thật hiện có **10 khối ngoài `:root`** (3 block dialog + 3 block form/4 selector + 1 block usage table + 3 block nút `.btn-dark`/`.btn-outline-secondary`/`.btn-outline-danger` HYP-479) / **11 selector đã ghi tên**; ngân sách dòng `≤ 270` (HYP-479 nới từ 185 cho bộ token tối + token/block nút) — thêm selector ngoài danh sách vẫn là vi phạm gate.

Tương phản đã chọn (đo trên nền `#161a20`): chữ `#e6e9ee` = 14,3:1 · chữ phụ `#9aa4b2` = 6,9:1 · viền control `#657186` = 3,5:1 (WCAG 1.4.11) · link `#6ea8fe` = 7,2:1 · link hover `#8bb9fe` = 8,7:1 · focus ring `rgba(79,140,255,.55)`. Probe Playwright đo lại toàn bộ chữ/nút trên 11 màn × desktop 1200px + mobile 360px: 0 lỗi, thấp nhất 4,53:1.

---

## 4. Component lib cho từng màn

Chỉ class **có trong dist Bootstrap 5.3.3**, không class tự đặt. Bảng dưới sinh **trực tiếp từ `index.html`** (mọi token trong `class="…"`, trừ thang khoảng cách `mb-*/gap-*/p-*` và khung nav dùng chung) nên Engineer render đúng từng chữ — không có dạng ghép kiểu `card-header/body/footer` hay `row-cols-1/2/4`.

| Màn | Class Bootstrap dùng (literal, đúng như trong `index.html`) |
|---|---|
| **S01** login | `alert` · `alert-danger` · `align-items-center` · `badge` · `bg-body` · `btn` · `btn-dark` · `card` · `card-body` · `col-12` · `col-lg-5` · `col-md-8` · `d-flex` · `form-control` · `form-label` · `form-text` · `fw-semibold` · `h4` · `invalid-feedback` · `is-invalid` · `justify-content-center` · `rounded-1` · `row` · `shadow-sm` · `small` · `text-bg-dark` · `text-body-secondary` · `text-danger` · `text-uppercase` |
| **S02** dashboard | `alert` · `alert-warning` · `align-items-baseline` · `align-items-center` · `align-items-start` · `align-middle` · `badge` · `bg-body` · `bg-white` · `border-bottom` · `border-top` · `btn` · `btn-outline-secondary` · `btn-sm` · `card` · `card-body` · `card-footer` · `card-header` · `col` · `col-12` · `col-5` · `col-7` · `col-xl-5` · `col-xl-6` · `col-xl-7` · `d-block` · `d-flex` · `display-6` · `flex-column` · `flex-grow-1` · `flex-row` · `flex-shrink-0` · `flex-wrap` · `font-monospace` · `form-text` · `fs-6` · `fw-normal` · `fw-semibold` · `gap-1` · `gap-2` · `h-100` · `h3` · `h6` · `invisible` · `justify-content-between` · `lh-1` · `list-unstyled` · `me-auto` · `ms-3` · `mt-1` · `mt-2` · `pt-3` · `rounded-1` · `row` · `row-cols-1` · `row-cols-md-2` · `row-cols-xl-4` · `small` · `table` · `table-group-divider` · `table-hover` · `table-responsive` · `table-sm` · `text-bg-danger` · `text-bg-dark` · `text-bg-secondary` · `text-bg-success` · `text-bg-warning` · `text-body` · `text-body-secondary` · `text-body-tertiary` · `text-break` · `text-danger` · `text-end` · `text-primary` · `text-secondary` · `text-success` · `text-truncate` · `text-uppercase` · `text-warning` · `w-100` |
| **S03** providers | `align-items-center` · `align-items-start` · `badge` · `bg-body` · `bg-white` · `border-bottom` · `border-opacity-50` · `border-secondary` · `btn` · `btn-close` · `btn-dark` · `btn-outline-danger` · `btn-outline-dark` · `btn-outline-secondary` · `btn-sm` · `card` · `card-body` · `card-footer` · `col` · `col-5` · `col-7` · `d-flex` · `fade` · `flex-row` · `flex-shrink-0` · `font-monospace` · `fw-normal` · `fw-semibold` · `h-100` · `h3` · `h5` · `justify-content-between` · `me-auto` · `modal` · `modal-body` · `modal-content` · `modal-dialog` · `modal-dialog-scrollable` · `modal-header` · `modal-lg` · `modal-title` · `ms-3` · `rounded-1` · `row` · `row-cols-1` · `row-cols-lg-2` · `row-cols-xxl-4` · `small` · `text-bg-dark` · `text-bg-secondary` · `text-bg-success` · `text-body` · `text-body-secondary` · `text-truncate` · `text-uppercase` |
| **S04** dialog provider | `align-items-center` · `align-items-end` · `align-middle` · `badge` · `bg-body` · `btn` · `btn-close` · `btn-dark` · `btn-group` · `btn-group-sm` · `btn-outline-danger` · `btn-outline-secondary` · `btn-sm` · `card` · `card-body` · `card-footer` · `card-header` · `col` · `col-12` · `col-5` · `col-7` · `col-lg-5` · `col-lg-7` · `d-flex` · `font-monospace` · `form-check` · `form-check-input` · `form-check-label` · `form-control` · `form-control-sm` · `form-label` · `form-text` · `fw-normal` · `fw-semibold` · `h5` · `h6` · `justify-content-between` · `justify-content-end` · `ms-auto` · `row` · `row-cols-1` · `row-cols-md-2` · `row-cols-md-3` · `small` · `table` · `table-responsive` · `table-sm` · `text-bg-secondary` · `text-bg-success` · `text-body-secondary` · `text-break` · `text-danger` · `text-end` · `text-uppercase` · `visually-hidden` · `w-100` |
| **S05** models/alias | `align-items-center` · `align-items-start` · `align-middle` · `badge` · `bg-body` · `bg-white` · `border-bottom` · `btn` · `btn-dark` · `btn-group` · `btn-group-sm` · `btn-outline-danger` · `btn-outline-secondary` · `btn-sm` · `card` · `card-body` · `card-footer` · `d-block` · `d-flex` · `flex-row` · `font-monospace` · `fw-semibold` · `h3` · `justify-content-between` · `me-auto` · `ms-3` · `rounded-1` · `small` · `table` · `table-hover` · `table-responsive` · `table-sm` · `text-bg-dark` · `text-bg-secondary` · `text-bg-success` · `text-bg-warning` · `text-body` · `text-body-secondary` · `text-center` · `text-end` · `text-uppercase` · `visually-hidden` |
| **S06** keys | `align-items-center` · `align-items-start` · `align-middle` · `badge` · `bg-body` · `bg-warning` · `bg-white` · `border-bottom` · `btn` · `btn-dark` · `btn-group` · `btn-group-sm` · `btn-outline-danger` · `btn-outline-secondary` · `btn-sm` · `card` · `card-footer` · `d-block` · `d-flex` · `flex-grow-1` · `flex-row` · `font-monospace` · `fw-semibold` · `h3` · `justify-content-between` · `me-auto` · `ms-3` · `progress` · `progress-bar` · `rounded-1` · `small` · `table` · `table-hover` · `table-responsive` · `table-sm` · `text-bg-dark` · `text-bg-secondary` · `text-bg-success` · `text-bg-warning` · `text-body` · `text-body-secondary` · `text-end` · `text-nowrap` · `text-uppercase` · `visually-hidden` |
| **S07** key reveal | `alert` · `alert-warning` · `align-items-start` · `bg-body` · `bg-body-tertiary` · `border` · `btn` · `btn-outline-secondary` · `btn-sm` · `card` · `card-body` · `card-header` · `d-flex` · `font-monospace` · `form-control` · `form-label` · `form-text` · `h3` · `h6` · `input-group` · `justify-content-between` · `overflow-auto` · `rounded` · `small` · `text-body-secondary` · `text-uppercase` |
| **S08** sessions | `align-items-center` · `align-items-start` · `align-middle` · `badge` · `bg-body` · `bg-white` · `border-bottom` · `btn` · `btn-outline-danger` · `btn-outline-secondary` · `btn-sm` · `card` · `d-block` · `d-flex` · `flex-row` · `font-monospace` · `fw-semibold` · `h3` · `justify-content-between` · `me-auto` · `ms-3` · `rounded-1` · `small` · `table` · `table-hover` · `table-responsive` · `table-sm` · `text-bg-dark` · `text-bg-success` · `text-body` · `text-body-secondary` · `text-break` · `text-end` · `text-uppercase` · `visually-hidden` |
| **S09** usage | `align-items-center` · `align-items-start` · `align-middle` · `badge` · `bg-body` · `bg-white` · `border-bottom` · `btn` · `btn-dark` · `btn-outline-secondary` · `btn-sm` · `card` · `card-body` · `card-footer` · `card-header` · `d-flex` · `flex-row` · `font-monospace` · `form-check` · `form-check-input` · `form-check-label` · `form-control` · `form-control-sm` · `form-label` · `form-select` · `form-select-sm` · `fw-semibold` · `h3` · `h6` · `justify-content-between` · `me-auto` · `ms-3` · `rounded-1` · `row` · `row-cols-2` · `row-cols-md-3` · `row-cols-xl-6` · `small` · `table` · `table-danger` · `table-hover` · `table-responsive` · `table-sm` · `text-bg-danger` · `text-bg-dark` · `text-bg-secondary` · `text-bg-success` · `text-bg-warning` · `text-body` · `text-body-secondary` · `text-center` · `text-end` · `text-uppercase` |
| **S10** settings | `align-items-center` · `align-items-start` · `badge` · `bg-body` · `bg-white` · `border-bottom` · `border-top` · `btn` · `btn-dark` · `btn-outline-secondary` · `btn-sm` · `card` · `card-body` · `card-footer` · `card-header` · `col-12` · `col-4` · `col-8` · `col-md-6` · `d-flex` · `flex-row` · `form-control` · `form-label` · `form-text` · `fw-normal` · `fw-semibold` · `h3` · `h6` · `invalid-feedback` · `is-invalid` · `justify-content-between` · `me-auto` · `ms-3` · `rounded-1` · `row` · `small` · `text-bg-dark` · `text-body` · `text-body-secondary` · `text-danger` · `text-uppercase` |
| **S11** error | `alert` · `alert-info` · `align-items-center` · `badge` · `bg-body` · `btn` · `btn-dark` · `btn-outline-secondary` · `btn-sm` · `card` · `card-body` · `col-12` · `col-lg-6` · `col-md-8` · `d-flex` · `fw-semibold` · `h4` · `justify-content-center` · `rounded-1` · `row` · `small` · `text-bg-dark` · `text-body-secondary` · `text-uppercase` |
| **F1–F5** 5 luồng | `alert` · `alert-info` · `alert-warning` · `align-items-center` · `align-items-end` · `align-items-start` · `align-middle` · `align-self-start` · `badge` · `border` · `btn` · `btn-close` · `btn-danger` · `btn-dark` · `btn-group` · `btn-group-sm` · `btn-outline-danger` · `btn-outline-dark` · `btn-outline-secondary` · `btn-sm` · `card` · `card-body` · `card-footer` · `card-header` · `col` · `col-12` · `col-5` · `col-7` · `col-lg-5` · `col-lg-7` · `d-block` · `d-flex` · `fade` · `font-monospace` · `form-control` · `form-control-sm` · `form-label` · `fw-normal` · `fw-semibold` · `h-100` · `h3` · `h5` · `h6` · `input-group` · `justify-content-between` · `modal` · `modal-body` · `modal-content` · `modal-dialog` · `modal-dialog-centered` · `modal-dialog-scrollable` · `modal-footer` · `modal-header` · `modal-lg` · `modal-title` · `ms-auto` · `rounded` · `row` · `row-cols-1` · `row-cols-md-3` · `row-cols-xl-2` · `small` · `table` · `table-responsive` · `table-sm` · `text-bg-dark` · `text-bg-secondary` · `text-bg-success` · `text-body-secondary` · `text-break` · `text-end` · `text-uppercase` · `w-100` |

Khung dùng chung ở mọi màn có nav: `navbar navbar-expand navbar-brand navbar-nav nav-item nav-link flex-row me-auto ms-3 small active` + `container-xxl` / `container`.

Thang khoảng cách thật đã dùng (dist Bootstrap, không tự đặt): `g-2 g-3 g-4` · `gap-1 gap-2 gap-3` · `mb-0 mb-1 mb-2 mb-3 mb-4` · `mt-2 mt-3 mt-4` · `mx-auto` · `p-2 p-3 p-4` · `pb-2 pb-4 pb-5` · `pt-3` · `px-3` · `py-1 py-4 py-5` · grid `row` `col` `col-4` `col-5` `col-7` `col-8` `col-12` `col-md-6` `col-md-8` `col-lg-5` `col-lg-6` `col-lg-7` `col-xl-5` `col-xl-7`.

**Không dùng** (đã cân nhắc và loại): `dropdown`, `toast`, `spinner`, `list-group`, `offcanvas`, `accordion`, `pagination` — mỗi thứ hoặc không cần, hoặc tạo thêm một cơ chế trạng thái phải canh. Số đo: `list-group`/`dropdown`/`spinner` = **0** lần trong `index.html`.

---

## 5. Năm luồng "bấm nút" — trước/sau

Mỗi luồng nằm trong một `[data-flow]` ở cuối prototype, **bấm được thật** ngay trên trang. Cột "request" là số request của cả luồng (bộ đếm ở thanh trên cùng).

### F1 — toggle provider (`/providers`)

| | |
|---|---|
| Trước | provider `deepseek` **bật**: badge xanh "bật", nút `Bật` (`role="switch"`, `aria-checked="true"`) |
| Thao tác | submit form `hx-post=/providers/1/toggle`, `hx-target=#provider-toggle-demo`, `hx-swap=outerHTML` |
| Sau | nút thành `Tắt`, `aria-checked="false"`, badge "tắt", flash xanh trong `card-body`, **focus trở lại đúng nút** (`data-focus-id`), `scrollY` không đổi |
| Request | **1** (bản cũ: reload cả trang + `?open=…&ok=…`) |
| Component | `btn` + `form` + `badge` |

### F2 — mở dialog provider (`/providers/dialog`)

| | |
|---|---|
| Trước | dialog đóng, **không request nào khi tải trang** (đã bỏ `hx-trigger="load"`) |
| Thao tác | `hx-get=/providers/dialog?preset=deepseek` → `hx-target=#demo-dialog-body` → `hx-swap=innerHTML` |
| Sau | `htmx:afterSwap` **mới** gọi `bootstrap.Modal.show()` — nội dung có trước, dialog mở sau ⇒ không nhấp nháy. Đóng bằng `Esc` / `×` / nền |
| Request | **1** |
| Component | `modal` + `modal-dialog-scrollable`; trạng thái mở/đóng chỉ ở `app.js` (một chỗ) |

### F3 — thêm / xoá key trong dialog

| | |
|---|---|
| Trước | pool 2 key; form thêm key ở chân bảng |
| Thao tác | (a) submit form `hx-post=/providers/1/keys` → pool 3 key. (b) bấm `Xoá` trên hàng `personal` (`data-confirm` + `hx-trigger="confirmed"`) → dialog xác nhận của lib → `hx-post=…/keys/11/archive` → **pool 3 → 2 key** (chỉ hàng vừa bấm biến mất) |
| Sau | bảng pool đổi tại chỗ, **dialog vẫn mở**, `key-pool-demo` là target duy nhất. Fragment archive chỉ bỏ đúng hàng đó — không trả về bảng cố định, vì bảng đã đổi sau khi thêm key |
| Request | 1 mỗi thao tác; **0** request mở lại dialog (bản cũ mở lại dialog = thêm 2 request) |
| Component | `table` + `form` + native `<dialog>` (xác nhận, top layer) |

### F4 — rotate / revoke client key (`/keys`)

| | |
|---|---|
| Trước | hàng key `laptop` **hoạt động**, 2 nút: `Rotate`, `Thu hồi` |
| Thao tác | `data-confirm` → dialog xác nhận (native, top layer) → `hx-post=/keys/k1/rotate` \| `/keys/k1/revoke`, `hx-target=#key-row-demo`, `outerHTML` |
| Sau rotate | hàng vẫn "hoạt động", phụ chú "vừa rotate", `alert-warning` chứa **secret mới hiện đúng một lần** + nút sao chép |
| Sau revoke | badge "đã thu hồi", nút `Thu hồi` biến mất, chỉ còn `Rotate` |
| Request | **1** mỗi thao tác · **0** `window.confirm()` |
| Component | `badge` + `btn-group btn-group-sm` + `alert-warning` + `input-group` |

### F5 — archive alias (`/models`)

| | |
|---|---|
| Trước | alias `ds-flash` "phục vụ", 2 target; bảng 2 hàng |
| Thao tác | `data-confirm` → dialog xác nhận (native, top layer) → `hx-post=/models/31/archive` → `hx-target=#alias-table-demo`, `outerHTML` |
| Sau | hàng biến mất (còn 1), flash xanh "đã archive", `scrollY` giữ nguyên (`card` giữ chiều cao) |
| Request | **1** |
| Component | `table table-sm` + `modal` |

**Tổng request 5 luồng: 7** (F1 1, F2 1, F3 2, F4 2, F5 1). Bản cũ: mỗi thao tác ghi = 1 POST + 1 GET redirect + render lại cả trang, và mỗi lần dialog mở lại là thêm 1–2 request.

### F6 — dialog con **Models** trong dialog provider (HYP-429/T2, HYP-431)

Ngoài 5 luồng của stage 1. Cùng cơ chế, không thêm cơ chế mới:

| | |
|---|---|
| Trước | dialog provider đang mở (provider **đã cấu hình**), chưa có model active |
| Thao tác | nút **Models** trên **card provider** (HYP-444 — cùng hàng Cấu hình/Quota, `btn-sm`; card chưa cấu hình thì `disabled`) `hx-get=/providers/{id}/active-models/dialog` → `hx-target=#provider-models-dialog` → `hx-swap=outerHTML` (thay placeholder `<dialog id="provider-models-dialog">` rỗng ở **cấp trang**, cạnh `#provider-dialog`); `app.js` `showModal()` dialog vừa swap qua `data-open-on-swap` |
| Sau | `<dialog>` thứ hai nằm trong top layer **trên** `#provider-dialog` (native `showModal()` — đúng hợp đồng "dialog mở sau xếp chồng lên trên"), empty state `chưa active model nào` |
| Add | nút **Add** mở `<dialog>` thứ ba `#provider-model-form-dialog`: `display_name` + dropdown `upstream_model` lấy từ `GET {base_url}/models` (model đã active bị `disabled`) |
| Sau add | bảng active đổi tại chỗ, **form dialog đóng**, cả hai dialog ngoài vẫn mở, **không reload trang** |
| Không có dropdown dùng được | fragment báo rõ lý do + ô nhập tay `#active_model_upstream_manual`. Cả hai ca: upstream **không trả được** `/models` (timeout / 401 / không tới được) **và** upstream trả `200` nhưng `data: []` hoặc chỉ có model không dùng được cho chat (`supports_chat` loại hết) — không bao giờ vẽ `<select required>` rỗng (QA HYP-431 D1) |
| Request | 1 mỗi thao tác (toggle / gỡ qua `#confirm-dialog` cùng cơ chế `data-confirm` + `hx-trigger="confirmed"`) |
| Lỗi | lỗi nghiệp vụ trả **200 + thông báo trong fragment** (giữ giá trị đã nhập); provider không tồn tại 404, thiếu CSRF 403, mất session → `/login` |
| 404 giữa chừng (hành vi đã biết) | provider bị archive **khi dialog Models đang mở** ⇒ request kế tiếp trả `404`, htmx **không** swap câu trả lời khác 2xx nên dialog đứng yên và **không** hiện thông báo. Không phải 500, không mất dữ liệu; operator đóng dialog rồi tải lại trang. Chưa xử lý bằng flash/`HX-Retarget` — nếu cần thì là task riêng |

### Cơ chế dùng chung (Engineer không được tự chế cái khác)

| Cơ chế | Hợp đồng |
|---|---|
| Xác nhận thao tác phá huỷ | `data-confirm="<câu hỏi>"` trên form hoặc button; `app.js` mở **một** `#confirm-dialog` — **native `<dialog>` + `showModal()`**, không phải Bootstrap `.modal` — chỉ `confirm()` không bao giờ chạy. Button mang thêm `hx-trigger="confirmed"`. Native dialog là bắt buộc: `#provider-dialog` là modal `<dialog>` nằm ở **top layer**, nên một Bootstrap modal (z-index 1055, layer thường) mở từ trong nó sẽ bị che và không bấm được (blocker HYP-420). Dialog mở sau sẽ xếp chồng lên trên trong top layer |
| Thông báo kết quả | `<div data-flash-region aria-live="polite">` đặt trong `card-body` của khối vừa thao tác; fragment trả về mang `data-flash="<câu>"` (hoặc `hx-flash`) |
| Giữ focus sau swap | `data-focus-id="<id ổn định>"` trên phần tử sẽ bị thay; `app.js` focus lại sau `htmx:afterSwap` |
| Mở dialog | Swap nội dung vào `.modal` trước, `htmx:afterSwap` mới `show()`. **Không** `hx-trigger="load"`, không `data-bs-toggle` + fetch song song |
| CSRF | double-submit: `<input type="hidden" name="_csrf">` trong mọi form, và `hx-vals='{"_csrf":"…"}'` cho button không nằm trong form |

---

## 6. AC của stage 1 — đo bằng `check.sh`

```
$ design/prototype-v2/check.sh
AC-1 · không tải gì từ ngoài        ok   0 asset ngoài · standalone 0 tham chiếu
AC-1 · phủ màn                      ok   11 màn data-screen
AC-2 · 0 CSS tự viết ngoài token    ok   theme.css chỉ :root, 50 token, 0 !important
AC-2 · 0 cơ chế JS trong markup     ok   0 on*= · 0 style= · 0 confirm()
AC-2 · §4 class literal             ok   130 class trong 12 dòng bảng, 0 dạng ghép
AC-3 · 5 luồng bấm nút              ok   F1 F2 F3 F4 F5
AC-4 · license asset                ok   Bootstrap 5.3.3 MIT ×2 · htmx 2.0.4 0BSD
Bảo mật                             ok   12 key_id công khai, 0 secret
→ TẤT CẢ ĐẠT  (exit 0)
```

Phần **tương tác** (grep không đo được) do `test/flows.mjs` đo — jsdom + `vendor/htmx.min.js` + `vendor/bootstrap.bundle.min.js` + `app.js` thật, mỗi luồng một DOM sạch:

```
$ node design/prototype-v2/test/flows.mjs
  ok   F1 toggle provider: 1 request, aria đảo, focus giữ, không reload   (8 assert)
  ok   F2 mở dialog: 1 request, nội dung có TRƯỚC rồi dialog mới mở      (7 assert)
  ok   F3 thêm/xoá key: 2 request, xoá qua modal lib, không POST trước  (11 assert)
  ok   F4 rotate/revoke key: modal xác nhận, 1 request, secret một lần  (11 assert)
  ok   F5 archive alias: 1 request, hàng biến mất, flash xanh            (6 assert)
  5 luồng · 43 assert · TẤT CẢ PASS  (exit 0)
```

Harness bắt được lỗi thật, không phải assert rỗng — ba lần nó bắt lỗi thật trong chính vòng này:

1. bỏ `data-focus-id` khỏi nút toggle → FAIL đúng 1 assert (`focus về đúng nút`);
2. chèn một `window.confirm()` vào `app.js` → FAIL 4/5 luồng ở assert `0 confirm()`;
3. fragment archive trả về bảng cố định 1 hàng → FAIL `pool 3 → 2 key` (bug thật: xoá 1 key làm mất luôn key vừa thêm). Sửa `app.js` để fragment archive **bỏ đúng hàng vừa bấm từ DOM sống**, và assert được siết thành 3 điều kiện (còn 2 hàng, `team` + `key #3` còn, `personal` mất).

**Giới hạn đã biết:** môi trường agent không có Chromium chạy được (`libnss3` thiếu, Playwright MCP ở namespace khác nên không mở được `file://`/localhost). Vì vậy: (a) tương tác kiểm bằng jsdom, (b) **ảnh chụp thật phải do user/CTO mở `standalone.html` xác nhận** — đây là lý do prototype được đính kèm dạng 1 file. Hình dạng thị giác (màu, khoảng cách) chưa có ai nhìn bằng mắt; phần đó thuộc buổi duyệt.

---

## 7. License asset vendor

| Tệp | Nguồn | License | Ghi chú |
|---|---|---|---|
| `vendor/bootstrap.min.css` (232.758 B) | Bootstrap 5.3.3 dist | **MIT** | header license nằm trong file |
| `vendor/bootstrap.bundle.min.js` (80.721 B) | Bootstrap 5.3.3 dist (kèm Popper) | **MIT** | header license nằm trong file |
| `vendor/htmx.min.js` (50.917 B) | htmx 2.0.4 dist | **0BSD** | trùng sha256 `e209dda5…` với `src/static/htmx.min.js` đang dùng trên `main` |
| `theme.css`, `app.js` | viết trong issue này | cùng license repo | 77 + 221 dòng |

Không có GPL/AGPL. Không đọc/copy code từ `Helicone/ai-gateway` (GPL-3.0) hay `QuantumNous/new-api` (AGPL-3.0). Source-map comment đã bóc khỏi 3 file vendor.

---

## 8. Điều Engineer phải giữ ở stage 2–4

1. `theme.css` **không được mọc thêm selector** ngoài danh sách ngoại lệ có tên trong `scripts/ci/ui-gate.mjs` (hiện là 11 selector / 10 khối ngoài `:root`: 3 block dialog, 3 block form/4 selector, 1 block usage table, 3 block nút `.btn-dark`/`.btn-outline-secondary`/`.btn-outline-danger`). Cần đổi hình dạng ⇒ đổi token hoặc đổi class Bootstrap; cần selector mới ⇒ báo CTO, đừng tự thêm. Theme là **tối mặc định, không toggle** (HYP-479) — đừng thêm lại nhánh sáng/preference.
2. `scripts/ci/class-rules.mjs` hiện so class trong template với `app.css`. Sang v2 phải đổi đích sang **dist Bootstrap + `theme.css`**: class Bootstrap không có trong `app.css` sẽ làm script báo thiếu. Đây là việc của stage 2, không phải của prototype.
3. `tests/admin_auth.rs:384` đang assert `app.css` chứa `--accent`. Đổi sang `theme.css` + token mới thì test này phải sửa cùng lúc, không để đỏ.
4. Bỏ `hx-ext="mock"` khỏi `<body>`, xoá khối `<template data-mock>` và nhánh `defineExtension('mock')`. Giữ nguyên mọi `hx-*`, `data-confirm`, `data-flash-region`, `data-focus-id`.
5. Không thêm `hx-trigger="load"`, không `window.confirm()`, không `onclick=`, không `style=`. Nếu một luồng cần cơ chế mới ⇒ báo lại, đừng tự chế.

---

## 9. UI acceptance criteria (dùng cho stage 5 — HYP-420)

Một màn chỉ được coi là đạt khi tất cả đúng:

- **AC-UI-1** Markup render ra **khớp prototype** về thành phần: đúng component, đúng thứ tự khối, đúng nhãn tiếng Việt. So bằng mắt trên 2 ảnh chụp (prototype ↔ bản thật) hoặc diff cấu trúc `class`+`data-*`.
- **AC-UI-2** Mọi thao tác ghi: **1 request**, không reload trang (`document` không được tải lại — kiểm bằng network log + một biến JS sống sót), scroll không nhảy, focus trở lại phần tử vừa bấm.
- **AC-UI-3** Mọi thao tác phá huỷ đi qua **modal của lib**, 0 lần `window.confirm()` (stub `window.confirm` và assert không được gọi).
- **AC-UI-4** Không có `onclick/onsubmit/onchange/style=` trong HTML render; `theme.css` chỉ có `:root` + ngoại lệ có tên trong gate; 0 asset ngoài (Docker chạy không network).
- **AC-UI-5** Trạng thái rỗng/lỗi/đang tải phải có mặt ở **cả 8 màn**. Prototype mới dựng 4 chỗ, phần còn lại là việc của stage 2–4 (xem bảng dưới), nên AC này chưa đóng ở stage 1.

| Màn | Trạng thái đã dựng trong prototype | Còn phải dựng |
|---|---|---|
| S01 login | ✅ lỗi sai mật khẩu (field-level) | — |
| S02 dashboard | ✅ | rỗng (chưa có traffic): 4 số liệu = 0, cả khối biểu đồ thay bằng "Chưa có request nào trong 14 ngày" + nút tạo client key; có traffic nhưng một chỉ số rỗng (ví dụ chưa phát sinh chi phí) thì **riêng biểu đồ đó** hiện câu giải thích thay vì vẽ trục rỗng; ma trận đầy đủ ở `tests/dashboard_usage.rs` |
| S03 providers | ✅ badge `chưa có target` | rỗng (chưa bật provider nào) |
| S04 dialog | ✅ cột kết nối + pool 3 key + catalogue | rỗng (provider mới chưa có key) |
| S05 models | ✅ "Chưa có model alias nào" | — |
| S06 keys | ❌ | rỗng (chưa tạo key) + key bị chặn do hết quota |
| S07 reveal | ✅ cảnh báo "chỉ hiện một lần" | — |
| S08 sessions | ❌ | rỗng (chỉ còn phiên hiện tại) |
| S09 usage | ✅ "Không có request nào khớp bộ lọc" + hàng lỗi `table-danger` | đang tải |
| S10 settings | ✅ lỗi gắn tại field (`is-invalid` + `invalid-feedback`) | — |
| S11 error | ✅ 404 có brand + lối về | 500 |
- **AC-UI-6** Bàn phím: mọi control có label, `Tab` tới được, focus ring thấy được, `Esc` đóng dialog, nút `disabled` của phiên hiện tại không bấm được.
