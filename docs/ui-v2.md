# Admin UI v2 — hợp đồng prototype (stage 1)

Trạng thái: **prototype dựng xong, chờ duyệt** · Ngày: 08/12/2026 · Issue: HYP-416 (cha: HYP-415)
Tài liệu liên quan: `docs/ui.md` (spec "SỔ CÁI" — vẫn đúng về mục tiêu/typography/mật độ, thay về **cách dựng**: component lib thay CSS tự viết), `docs/spec.md §2/§9` (stack, offline).

Prototype: `design/prototype-v2/` — **mở `index.html` trực tiếp bằng trình duyệt (file://), không cần server, không cần network.**

```bash
design/prototype-v2/build.sh   # _parts/*.html → index.html + standalone.html (1 file, asset nhúng)
design/prototype-v2/check.sh   # đo AC-1..AC-4, exit 1 nếu vi phạm
```

| Tệp | Vai trò |
|---|---|
| `index.html` | 11 màn + 5 luồng, tham chiếu `vendor/*` (bản review trong repo) |
| `standalone.html` | y hệt, Bootstrap/CSS/JS nhúng inline — 1 file để gửi user mở là xem được |
| `theme.css` | **chỉ token**: `:root` + 50 custom property, override `--bs-*` của Bootstrap. 0 selector khác, 0 `!important` |
| `app.js` | 200 dòng glue: modal xác nhận, flash, mở dialog sau swap. **+ extension `mock` chỉ dùng cho prototype** |
| `vendor/` | Bootstrap 5.3.3 css+js, htmx 2.0.4 — dist dựng sẵn, không build step |

> **Ranh giới prototype ↔ sản phẩm.** `hx-ext="mock"` trên `<body>`, toàn bộ `<template data-mock>` và nhánh `window.htmx.defineExtension('mock', …)` trong `app.js` là **giả lập server**, phải bỏ ở bản thật. Mọi thứ còn lại — markup, `class`, `hx-post/get/target/swap/trigger`, `data-confirm`, `data-flash-region` — là hợp đồng Engineer phải render y nguyên. Khi bỏ mock, hành vi thật do htmx + askama lo, không cần viết thêm JS.

---

## 1. Mục tiêu

Ba câu hỏi của người vận hành (giữ nguyên từ `docs/ui.md §1`): *hôm nay tốn bao nhiêu · key nào sắp chạm hạn mức · request lúc 13:52 hỏng vì sao*.

Cái phải sửa lần này không phải màu, mà là **cơ chế**:

1. **Không tự viết CSS nữa.** Toàn bộ hình dạng đến từ dist Bootstrap; ta chỉ đổi token. Đo được: `theme.css` có 0 selector.
2. **Không tự chế JS trong markup.** 0 `onclick/onsubmit/onchange`, 0 `style=`. Mọi tương tác là `hx-*` + hết.
3. **"Bấm nút loạn" phải hết và phải chứng minh được.** Nguyên nhân cũ (đo trên `main` = `e3886b0`): 23 form POST nhưng chỉ 3 dùng `hx-post` → 20 form reload cả trang; 31 chỗ `redirect` sau khi ghi → mất scroll/vị trí; 11 handler inline + 7 `window.confirm()` → chặn JS, mất focus; dialog mở bằng `hx-trigger="load"` → nhấp nháy. v2 bỏ cả bốn.

---

## 2. Phạm vi màn

11 khối `[data-screen]` (issue yêu cầu 8 — thêm 3 vì dialog/reveal/error là trạng thái riêng, không phải màn mới):

| # | `data-screen` | Route | Nội dung |
|---|---|---|---|
| S01 | `login` | `/login` | đăng nhập, trạng thái lỗi sai mật khẩu, không topbar |
| S02 | `dashboard` | `/` | 4 số liệu chính + 3 bảng (key sắp chạm hạn mức, request gần nhất, provider đang bật) |
| S03 | `providers-list` | `/providers` | grid preset (deepseek/openrouter/commandcode/ollama) + provider đã bật; toggle + archive |
| S04 | `provider-dialog` | `/providers/dialog` | **1 dialog / provider chứa nhiều key** (HYP-405): cột kết nối + pool key + catalogue model |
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
| Dòng `theme.css` | ≤ 150 | `wc -l` = 77 |
| Handler inline | **0** `on*=` | `grep -cE 'on(click\|submit\|change\|load)=\| style="'` |
| `window.confirm()` | **0** | `grep` trên `app.js` sau khi bóc comment = 0 |
| Asset ngoài | **0** — chỉ `vendor/`, `theme.css`, `app.js` | `check.sh` quét `link/script/img/url()/@import` |
| License | chỉ MIT / Apache-2.0 / BSD / 0BSD | bảng §7 |

Token `theme.css` chia 4 nhóm: **surfaces** (nền/chữ/viền), **action** (monochrome — hành động không mang nghĩa trạng thái), **state** (chỉ nơi màu mang nghĩa, luôn kèm chữ), **components + type** (2 font hệ thống, không web font → 0 request).

Tương phản đã chọn: chữ `#1b1f24` trên nền `#f6f7f8` = 15,6:1 · chữ phụ `#55606b` = 6,2:1 (bản cũ 2,96:1) · viền control `#ccd3db` = 3,1:1 (WCAG 1.4.11) · link `#25377a` = 8,9:1 · focus ring `rgba(37,55,122,.45)`.

---

## 4. Component lib cho từng màn

Chỉ class **có trong dist Bootstrap 5.3.3**, không class tự đặt. Bảng dưới là danh sách thật rút từ `index.html`.

| Màn | Component Bootstrap dùng |
|---|---|
| S01 login | `card`, `card-body`, `form-label`, `form-control`, `form-text`, `alert alert-danger`, `btn btn-dark`, `col-12 col-md-8 col-lg-5` |
| S02 dashboard | `navbar`+`navbar-nav`+`nav-link`, `row-cols-1/2/4`, `card`+`card-header/body/footer`, `table table-sm table-hover table-group-divider`, `table-responsive`, `badge`, `alert alert-warning`, `form-text` |
| S03 providers | `card*`, `row-cols-1/2/xxl-4`, `btn btn-dark`/`btn-outline-dark`(toggle `role="switch"`)/`btn-outline-secondary`/`btn-outline-danger`, `badge`, `modal modal-dialog-scrollable modal-lg`, `btn-close`, `table` |
| S04 dialog | `modal*` + `btn-close`, `row col-lg-5/7`, `table table-sm`, `btn-group btn-group-sm`, `form-check`+`form-check-input`+`form-check-label`, `form-control-sm`, `badge` |
| S05 models | `table table-sm table-hover`, `table-responsive`, `btn-group-sm`, `btn-outline-danger`, `badge`, `d-block` |
| S06 keys | `progress`+`progress-bar` (quota), `table*`, `btn-group-sm`, `badge`, `card-footer` |
| S07 reveal | `alert alert-warning`, `input-group`+`form-control`, `btn-outline-secondary`, `form-text` |
| S08 sessions | `table*`, `btn-outline-danger btn-sm`, `badge`, `btn[disabled]` |
| S09 usage | `table table-sm table-hover table-danger` (hàng lỗi), `table-responsive`, `form-select form-select-sm`, `form-check`, `row-cols-2/3/6`, `badge`, `card*` |
| S10 settings | `card`, `form-label`+`form-control`+`form-text`, `row col-md-6`, `btn btn-dark`, `badge` |
| S11 error | `alert alert-info`, `card`, `btn btn-outline-secondary`, `badge` |
| Chung | `navbar` + `nav-link` (nav ngang, không sidebar), `container-xxl`, thang `d-flex/gap-*/mb-*/py-*` |

**Không dùng** (đã cân nhắc và loại): `dropdown`, `toast`, `spinner`, `list-group`, `offcanvas`, `accordion`, `pagination` — mỗi thứ hoặc không cần, hoặc tạo thêm một cơ chế trạng thái phải canh. Số đo: `list-group/dropdown/spinner = 0` lần trong `index.html`.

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
| Thao tác | (a) submit form `hx-post=/providers/1/keys` → pool 3 key. (b) bấm `Xoá` (`data-confirm` + `hx-trigger="confirmed"`) → dialog xác nhận của lib → `hx-post=…/keys/11/archive` → pool 1 key |
| Sau | bảng pool đổi tại chỗ, **dialog vẫn mở**, `key-pool-demo` là target duy nhất |
| Request | 1 mỗi thao tác; **0** request mở lại dialog (bản cũ mở lại dialog = thêm 2 request) |
| Component | `table` + `form` + `modal` (xác nhận) |

### F4 — rotate / revoke client key (`/keys`)

| | |
|---|---|
| Trước | hàng key `laptop` **hoạt động**, 2 nút: `Rotate`, `Thu hồi` |
| Thao tác | `data-confirm` → modal xác nhận → `hx-post=/keys/k1/rotate` \| `/keys/k1/revoke`, `hx-target=#key-row-demo`, `outerHTML` |
| Sau rotate | hàng vẫn "hoạt động", phụ chú "vừa rotate", `alert-warning` chứa **secret mới hiện đúng một lần** + nút sao chép |
| Sau revoke | badge "đã thu hồi", nút `Thu hồi` biến mất, chỉ còn `Rotate` |
| Request | **1** mỗi thao tác · **0** `window.confirm()` |
| Component | `badge` + `btn-group btn-group-sm` + `alert-warning` + `input-group` |

### F5 — archive alias (`/models`)

| | |
|---|---|
| Trước | alias `ds-flash` "phục vụ", 2 target; bảng 2 hàng |
| Thao tác | `data-confirm` → modal → `hx-post=/models/31/archive` → `hx-target=#alias-table-demo`, `outerHTML` |
| Sau | hàng biến mất (còn 1), flash xanh "đã archive", `scrollY` giữ nguyên (`card` giữ chiều cao) |
| Request | **1** |
| Component | `table table-sm` + `modal` |

**Tổng request 5 luồng: 7** (F1 1, F2 1, F3 2, F4 2, F5 1). Bản cũ: mỗi thao tác ghi = 1 POST + 1 GET redirect + render lại cả trang, và mỗi lần dialog mở lại là thêm 1–2 request.

### Cơ chế dùng chung (Engineer không được tự chế cái khác)

| Cơ chế | Hợp đồng |
|---|---|
| Xác nhận thao tác phá huỷ | `data-confirm="<câu hỏi>"` trên form hoặc button; `app.js` mở **một** `#confirm-dialog` của lib, chỉ `confirm()` không bao giờ chạy. Button mang thêm `hx-trigger="confirmed"` |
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
AC-3 · 5 luồng bấm nút              ok   F1 F2 F3 F4 F5
AC-4 · license asset                ok   Bootstrap 5.3.3 MIT ×2 · htmx 2.0.4 0BSD
Bảo mật                             ok   12 key_id công khai, 0 secret
→ TẤT CẢ ĐẠT  (exit 0)
```

Phần **tương tác** (không đo được bằng grep) kiểm bằng jsdom + htmx thật trên `index.html` và `standalone.html`, 7 thao tác:

| Thao tác | Kết quả đo |
|---|---|
| F1 toggle | 1 request · `aria-checked` true→false · nhãn Bật→Tắt · focus về `toggle-demo` · flash có chữ · scrollY 0 |
| F2 mở dialog | 1 request · modal `show` · body có nội dung form · URL không đổi |
| F3 thêm key | 1 request · pool 2→3 hàng |
| F3 xoá key | 1 request · **modal xác nhận có hiện** · pool 3→1 · **0 `window.confirm()`** |
| F4 rotate | 1 request · flash "secret mới chỉ hiện một lần" |
| F4 revoke | 1 request · badge "đã thu hồi" · nút còn 1 |
| F5 archive | 1 request · bảng 2→1 hàng · flash "đã archive alias ds-flash" |

**Giới hạn đã biết:** môi trường agent không có Chromium chạy được (`libnss3` thiếu, Playwright MCP ở namespace khác nên không mở được `file://`/localhost). Vì vậy: (a) tương tác kiểm bằng jsdom, (b) **ảnh chụp thật phải do user/CTO mở `standalone.html` xác nhận** — đây là lý do prototype được đính kèm dạng 1 file. Hình dạng thị giác (màu, khoảng cách) chưa có ai nhìn bằng mắt; phần đó thuộc buổi duyệt.

---

## 7. License asset vendor

| Tệp | Nguồn | License | Ghi chú |
|---|---|---|---|
| `vendor/bootstrap.min.css` (232.758 B) | Bootstrap 5.3.3 dist | **MIT** | header license nằm trong file |
| `vendor/bootstrap.bundle.min.js` (80.721 B) | Bootstrap 5.3.3 dist (kèm Popper) | **MIT** | header license nằm trong file |
| `vendor/htmx.min.js` (50.917 B) | htmx 2.0.4 dist | **0BSD** | trùng sha256 `e209dda5…` với `src/static/htmx.min.js` đang dùng trên `main` |
| `theme.css`, `app.js` | viết trong issue này | cùng license repo | 77 + 200 dòng |

Không có GPL/AGPL. Không đọc/copy code từ `Helicone/ai-gateway` (GPL-3.0) hay `QuantumNous/new-api` (AGPL-3.0). Source-map comment đã bóc khỏi 3 file vendor.

---

## 8. Điều Engineer phải giữ ở stage 2–4

1. `theme.css` **không được mọc thêm selector**. Cần đổi hình dạng ⇒ đổi token hoặc đổi class Bootstrap; cần selector ⇒ thiết kế sai.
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
- **AC-UI-4** Không có `onclick/onsubmit/onchange/style=` trong HTML render; `theme.css` vẫn 0 selector; 0 asset ngoài (Docker chạy không network).
- **AC-UI-5** Trạng thái rỗng/lỗi/đang tải phải có mặt ở **cả 8 màn**. Prototype mới dựng 4 chỗ, phần còn lại là việc của stage 2–4 (xem bảng dưới), nên AC này chưa đóng ở stage 1.

| Màn | Trạng thái đã dựng trong prototype | Còn phải dựng |
|---|---|---|
| S01 login | ✅ lỗi sai mật khẩu (field-level) | — |
| S02 dashboard | ❌ | rỗng (chưa có traffic): 4 số liệu = 0 + câu hướng dẫn thêm provider |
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
