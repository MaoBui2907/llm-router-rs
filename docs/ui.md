# llm-router admin — Spec thiết kế v2 ("SỔ CÁI")

Trạng thái: **đã duyệt qua 2 vòng review CTO** (Q1–Q5 đều đã chốt) · Ngày: 03/12/2026 · Issue: HYP-348 (cha: HYP-347)
Tài liệu liên quan: `docs/spec.md §2` (stack, không build step), `docs/ui-v2.md` (hợp đồng component lib — **thay cách dựng** của tài liệu này), `design/prototype/` (bản dựng tĩnh để review).

> **Đã thay một phần bởi HYP-415/HYP-417.** Tài liệu này vẫn đúng về *mục tiêu, typography, mật độ, ngưỡng tương phản*. Cái đã sai là **cách dựng**: toàn bộ CSS tự viết (`.page-head`, `.badge`, `.table-dense`, `.filters`, `.quota`, `.pager`, …) đã bị **xoá** — xem §5.1 và `docs/ui-v2.md §4`. Bảng dưới đây giữ nguyên để đọc lịch sử, đừng dùng làm hợp đồng markup cho màn mới.

Bản dựng kèm theo — **mở trực tiếp bằng trình duyệt, không cần server**:

| Tệp | Nội dung |
|---|---|
| `design/prototype/index.html` | 15 khối `[data-screen]`, mỗi khối một màn, markup đúng hình dạng askama sẽ render |
| `design/prototype/prototype.css` | toàn bộ token + component của hướng "SỔ CÁI" |

Prototype là **hợp đồng thị giác**, không phải code sản phẩm: không có JS framework, không CDN, không `style=` inline, chạy offline.

---

## 1. Mục tiêu

Dashboard này **không phải sản phẩm cho người dùng cuối**. Nó là bảng điều khiển cho **một người vận hành duy nhất** (chủ router), mở vài lần mỗi ngày để trả lời 4 câu hỏi, theo đúng thứ tự tần suất:

1. *Hôm nay tốn bao nhiêu tiền, key nào sắp chạm hạn mức?* — mở `/`, nhìn 5 giây rồi thoát.
2. *Key này còn quota không, có bị chặn không?* — `/keys`.
3. *Thêm/sửa provider và alias giá* — `/providers`, `/models` (thao tác dài, ít lần).
4. *Request lúc 13:52 hỏng vì sao?* — `/usage`, tra cứu, cần đọc được nhiều cột cùng lúc.

Từ đó suy ra 3 ưu tiên thiết kế, và mọi lựa chọn dưới đây phục vụ chúng:

- **P1 — Quét nhanh (glance).** Số liệu chính phải đọc được trong 1 lần nhìn: đúng cỡ, đúng hàng, không màu mè.
- **P2 — Mật độ có kiểm soát.** Bảng usage nhiều cột là hợp lý với người vận hành; cái sai hiện tại không phải "nhiều cột" mà là **không có cột nào được ưu tiên**.
- **P3 — Ít bất ngờ.** Không animation, không card bay, không toast tự biến mất. Thao tác phá huỷ (thu hồi key) phải hỏi lại bằng chữ.

Không thuộc phạm vi: dark mode mặc định (chỉ `prefers-color-scheme`), multi-tenant, trang marketing, onboarding tour.

---

## 2. Hiện trạng — đánh giá

### 2.1 Kết luận thẳng

**Không phải "xấu vì thiếu style" — xấu vì (a) hệ phân cấp thị giác bị đảo, (b) các đường kẻ không tồn tại về mặt thị giác, (c) màu được dùng để trang trí ở chỗ cần trạng thái và ngược lại.**

Ba câu cụ thể:

- `src/static/app.css:180` — đường kẻ giữa các hàng là `--line-soft: #eef1f5` trên `--paper: #ffffff` = **1,13:1**. Dưới ngưỡng nhìn thấy của màn hình thường. Bảng 12 cột vì thế đọc như một khối chữ liền, mắt không có phao để bám hàng.
- `src/static/app.css:184-190` — `th` nền `var(--canvas)` (#f6f7f9) trên paper = **1,07:1**, chữ 12px in hoa. Header vừa không tách khỏi thân bảng, vừa chiếm ưu tiên thị giác cao hơn dữ liệu (in hoa + letter-spacing) — đúng thứ cần ngược lại.
- `src/static/app.css:306-310` — focus ring `outline: 2px solid var(--accent-soft)` (#eaeffa) trên paper = **1,15:1**, trên canvas = 1,07:1. Tức là **không tồn tại**; người dùng bàn phím không biết mình đang ở đâu.

Ba lỗi này giải thích phần lớn cảm giác "xấu" mà không cần tới chuyện font hay màu.

### 2.2 Điểm theo 5 tiêu chí

| Tiêu chí | Điểm | Vì sao |
|---|---|---|
| Phân cấp thị giác | 1/4 | `h1` và giá trị số liệu gần cùng cỡ; mọi `.card` cùng trọng lượng; tiêu đề bảng nặng hơn dữ liệu |
| Mật độ & bố cục | 1/4 | `main` cap 1080px trong khi bảng cần 1400px; `.dl` cột cứng 180px bị ép trong card 3 cột |
| Màu & trạng thái | 1/4 | 19 token nhưng **23 literal màu** ngoài `:root` (21 hex = 14 giá trị, + 2 `rgba`); mỗi trạng thái một tông khác nhau, không có nghĩa hệ thống |
| Trạng thái tương tác | 1/4 | Không có hover rõ, focus vô hình, không có `disabled`, loading chỉ có chữ trong `button` |
| Tiếp cận (a11y) | 1/4 | 2 cặp màu fail 4.5:1, viền control 1,29:1 (fail 3:1 của WCAG 1.4.11), form không có `aria-invalid`/`aria-describedby` |
| **Tổng** | **5/20** | Chữa được, không phải viết lại kiến trúc: HTML đã đúng ngữ nghĩa (`table`/`th`/`label`), CSS chỉ ~600 dòng, không framework |

### 2.3 Từng trang

| Trang | Giữ | Hỏng | Vì sao |
|---|---|---|---|
| `/` dashboard | Thứ tự khối (quota → số liệu → theo ngày → top key → cấu hình → provider) | 6 khối cùng trọng lượng; 4 số liệu chính không nổi; `.dl` 180px trong card 3 cột | Không có "một điểm nhìn đầu tiên"; mắt phải đọc hết mới biết hôm nay tốn bao nhiêu |
| `/providers` | Cột + hành động tại chỗ (Test / Sửa / Bật-tắt) | Base URL chiếm nửa bảng; badge bật/tắt cùng tông với `SSE`, `tắt`, `không dùng key` | Mọi badge giống nhau ⇒ không phân biệt được "trạng thái vận hành" với "nhãn mô tả" |
| `/providers/{id}` (form) | Fieldset nhóm, `datalist` model | `onchange` điều hướng khi chọn preset; lỗi không gắn vào field; nút Lưu nằm xa field cuối | Form dài 2 màn hình mà không có mốc; lỗi chỉ hiện ở banner trên cùng ⇒ phải cuộn lên tìm |
| `/models` | Bảng giá 3 cột (input/cached/output) | Rỗng thì chỉ một câu; bảng 9 cột dồn về trái | Trạng thái rỗng là màn hình đầu tiên người mới thấy — đang là ngõ cụt |
| `/models/{id}` (form) | Fieldset giá + gợi ý model từ provider | 3 ô giá không có đơn vị tại chỗ; `hint` dài dưới mỗi ô | Người nhập phải nhớ "micro-USD/1M token" từ tài liệu |
| `/keys` | Bảng có quota + hành động Thu hồi/Gia hạn/Xoá | `onsubmit="return confirm()"`; quota là số trần, không có thanh; 10 cột | Câu hỏi số 2 ("key này còn quota không") phải đọc chữ thay vì nhìn |
| `/keys/{id}` (form) | Kiểu nhập micro-USD + echo USD | Lỗi ràng buộc hiện dưới đáy; đơn vị `req/phút` chỉ có trong bảng | Dễ lưu sai bậc độ lớn 1000× |
| `/keys/{id}?created=1` (reveal) | Cảnh báo "chỉ hiện một lần" đúng nội dung | Secret nằm trong `input[readonly]` — không thấy đầu/cuối, không có nút copy, không có `.env` | Bước dễ hỏng nhất của toàn bộ luồng key lại là bước sơ sài nhất |
| `/usage` | Bộ lọc đủ (key/alias/status/từ-đến/thiếu usage) + `data-request-id` | 12 cột không cột nào ưu tiên; filter bar lẫn vào nền trang; không phân biệt "chưa có traffic" và "lọc không khớp"; chỉ có "Trang tiếp" | Trang tra cứu mà không đọc được theo hàng |
| `/settings` | Nhóm rõ (router / usage / key) | Form và khối chỉ-đọc cùng một dạng card | Không biết cái nào sửa được |
| `/sessions` | Có `phiên này` | UA dài phá cột; `phiên này` chỉ là badge màu | — |
| `error.html` | Thông điệp tiếng Việt | Không có topbar/brand; không có `referrer`; không nói đây là app nào | 401/500 để người dùng lạc khỏi ngữ cảnh |
| `login.html` | Nội dung đúng | Form lọt thỏm trong 1080px; lỗi đặt trên form không liên kết | — |

### 2.4 Đối chiếu 12 điểm CTO nêu

| # | CTO nêu | Kết luận | Bằng chứng / đính chính |
|---|---|---|---|
| 1 | `.filters` nền `--surface` — không thấy nó là filter bar | **Đúng** | `app.css:526-528`, `background: var(--surface)` ≈ cùng màu paper |
| 2 | `--ink-faint #8a919e` fail 4.5:1 | **Đúng, nặng hơn** | 2,96:1 trên canvas, 3,17:1 trên paper. Nhưng còn nặng hơn: **viền control** `--line #dfe3ea` = 1,29:1, fail luôn 3:1 của **WCAG 1.4.11** (ranh giới control) — CTO chưa nêu |
| 3 | Focus ring `--accent-soft` quá nhạt | **Đúng, nặng hơn** | `app.css:306-310`: 1,15:1 trên paper. Không phải "nhạt" mà vô hình |
| 4 | `th` in hoa + 12px, header đọc như chú thích | **Đúng** | `app.css:184-190`. Thêm: nền header 1,07:1 với paper nên cũng không tách khối |
| 5 | Số liệu dashboard cùng cỡ `td` | **Đúng** | `app.css:150+` không có rule `.metric`/`.stat`; số liệu dùng `font-size` kế thừa 14px |
| 6 | Mọi trang một kiểu `card` | **Đúng** | `.card` + `.narrow` là 2 biến thể duy nhất; bảng, form, khối chỉ-đọc, số liệu đều bọc `.card` |
| 7 | `error.html` không extend `base.html` | **Đúng** | `src/templates/error.html` standalone: không topbar, không brand, thiếu `referrer: same-origin` |
| 8 | 6 template có `onsubmit`/`onclick` inline | **Đúng, nhưng thiếu** | 6 tệp template + **inline JS sinh từ Rust**: `src/admin/providers.rs:1270` (`onclick="document.getElementById('upstream_model').value=…"`). Tức là "chỉ sửa template" **không đủ** để bỏ hết inline JS |
| 9 | Badge 5 nghĩa dùng chung một tông | **Đúng** | `badge ok` / `badge` / `badge danger` / `badge warn` + `.tag` dùng lẫn cho trạng thái vận hành và nhãn mô tả (vd `SSE`) |
| 10 | `.dl` cột cứng 180px | **Đúng, và tệ hơn** | `app.css:477-479`. Ở `main` 1080px, card `.grid-3` rộng ~336px ⇒ cột value còn **~96px**: giá trị `$3.421869 USD` xuống 3 dòng giữa số |
| 11 | 5 media query không phủ hết | **Đúng** | 768/480 lo phần lớn; khoảng 769–1024 (laptop 13" scale 125%) không có điều chỉnh nào |
| 12 | 20 token nhưng 19 mã màu hard-code | **Đúng hướng, sai số** — đo lại: **19 token**, **23 literal** ngoài `:root` = 21 lần hex (14 giá trị) + 2 lần `rgba(255,255,255,…)` | `#fff`, `#c7cedb`, `#9aa3b2`, `#fafbfd`, `#f0dcb4`, `#f0c9c9`, `#ccd9f2`, `#bfe0cc`, `#b42318`, `#8a5a00`, `#7d1a1a`, `#6b4600`, `#1f3a70`, `#145532`, `rgba(255,255,255,.14/.08)` |

**Một đính chính về số cột** (không đổi kết luận, nhưng phải đúng số để Engineer không gộp nhầm): số `<th>` CTO nêu đều **cao hơn đúng 1** — vì `grep -c '<th'` khớp cả `<thead>`. Số thật (đã đếm `<th scope>` trong template):

| Trang | CTO nêu | Thật | Sau khi thiết kế lại |
|---|---|---|---|
| `/usage` | 13 | **12** | **11** — gộp Status (200/502) vào cột Kết quả vì hai cột luôn đọc cùng nhau; số cột còn lại giữ nguyên |
| `/keys` | 11 | **10** | **8** — gộp `key_id` + lần dùng cuối vào ô nhãn (`.cell-sub`); thêm thanh quota vào cột Hạn mức (đã có `used_percent`, không query mới) |
| `/models` | 10 | **9** | **9 — KHÔNG giảm.** Định làm 8 bằng cách đẩy Context xuống `.cell-sub`, nhưng CTO đúng: `models/list.html:28` đang render Context và đẩy xuống là mất thông tin. Chỉ thay `<th>` cuối (trống) bằng `Hành động` (`sr-only`) |
| `/providers` | 9 | **8** | **7** — gộp "Header phụ" vào ô `Key upstream`; slug xuống `.cell-sub` dưới tên hiển thị |
| `/sessions` | 8 | **7** | **7** — gộp tài khoản + role + "phiên này"; UA xuống `.cell-sub` trong cột "Thiết bị" |
| `/` (3 bảng cộng lại) | 18 | **15** | **15 — không giảm.** Vấn đề của dashboard không phải số cột mà là không có điểm neo thị giác |

Ghi chú quan trọng: **giảm số cột không phải mục tiêu**. Với người vận hành, 11 cột usage là hợp lý. Vấn đề là cột nào cũng được đối xử như nhau — nên chỉ gộp những cặp **luôn đọc cùng nhau**, và không bao giờ bỏ một cột đang mang dữ liệu (bài học từ MAJOR-3: Context của model alias).

Đối chiếu prototype (đếm `<th scope>` bằng script, không đếm bằng mắt):

| Trang | Template thật | Prototype | Khớp? |
|---|---|---|---|
| `/usage` | 12 | 11 | ✅ |
| `/models` | 9 | 9 | ✅ (Context giữ nguyên) |
| `/providers` | 8 | 7 | ✅ |
| `/keys` | 10 | 8 | ✅ |
| `/sessions` | 7 | 7 | ✅ |
| `/` | 15 | 15 | ✅ |

### 2.5 Phát hiện mới (ngoài 12 điểm)

1. **Inline JS còn nằm trong Rust, không chỉ template.** `src/admin/providers.rs` từng có `render_model_suggestions` sinh `onclick=...` bằng `format!`. **Đã trả xong ở HYP-400**: fragment nay là `src/templates/providers/models.html` (askama escape id/name), `onclick` còn đúng 1 dòng trong template, không còn `format!` dựng HTML.
2. **`onchange` điều hướng ở `providers/form.html:37`** (`window.location='/providers/new?preset='+…`) là bẫy bàn phím: dùng ↑/↓ trong `<select>` sẽ nhảy trang trước khi chọn xong, và mất toàn bộ dữ liệu đã nhập mà không hỏi. Đây là lỗi tương tác, không phải lỗi "code inline xấu".
3. **Form dài không có mốc.** `providers/form.html` có nhiều fieldset nhưng nút submit + banner lỗi chỉ ở đáy/đỉnh: sửa sai 1 ô ở giữa phải cuộn 2 chiều. Cần lỗi tại chỗ (`aria-describedby` + `.error-text`) và nút Lưu kẹp trong fieldset cuối.
4. **`/usage` không phân biệt "chưa có traffic" với "lọc không khớp".** Hai chuỗi khác nhau (`Chưa có request nào trong 14 ngày` / `Không có request nào khớp bộ lọc`) nhưng cùng một khối `.empty` không gợi ý hành động. Trạng thái "lọc không khớp" phải kèm nút **Xoá bộ lọc**.
5. **Phân trang chỉ có tiến.** `usage/list.html` chỉ render "Trang tiếp" khi có `next_cursor`; không có "Trang trước", không có vị trí trong danh sách. Tra ngược thời gian phải nhập lại bộ lọc. Giữ cursor (không đổi backend) nhưng hiển thị `trang n` + nút Quay lại đầu.
6. **Key reveal không copy được.** Secret **62 ký tự** (`src/client_key.rs:7`: `sk-lr-` + 12 base32 + `_` + 43 base64url) nằm trong `<input readonly>` ⇒ trên màn hẹp bị cắt ngang, không thấy tail, không có nút copy, không có dạng `.env`. Đây là bước dễ sai nhất của luồng tạo key.
7. **Bảng `keys` trả lời sai câu hỏi chính.** Câu hỏi là "key nào sắp chạm hạn mức" nhưng quota chỉ là số trần + phần trăm chữ. Cần thanh đo (native `<progress>`) để so sánh bằng mắt trong 1 giây — dữ liệu đã có sẵn (`used_percent`), không cần query mới.
8. **`main` cap 1080px ngược nhu cầu.** `app.css:116`. Trang cần rộng (bảng) bị chặn ở 1080; trang không cần rộng (form) bị kéo 1080 rồi input lại `max-width: 520px` ⇒ nửa card trống. Cap phải theo loại nội dung.

### 2.6 Những gì đang đúng — không được "cải tiến" hỏng

- **HTML đúng ngữ nghĩa**: `table` + `th` + `label` gắn input, `<fieldset>` nhóm. Không có `div` giả bảng.
- **Không framework, không build step** (`docs/spec.md §2`): vendored htmx, 1 file CSS, `include_str!`. Thiết kế mới giữ nguyên: **1 file CSS, 0 JS mới bắt buộc**.
- **Server-rendered, submit thường**: form hoạt động khi JS tắt. Phải giữ.
- **htmx dùng đúng 3 chỗ, không mở rộng**: `providers/list.html` (nút `Test kết nối` của card, target `#probe-{id}`), `providers/keys.html` (test từng key trong pool, target `#key-probe-{id}`), và `providers/list.html` (HYP-405 — `hx-get` fragment của card, target `#provider-dialog-body`). Cả ba là *một request lấy HTML về đắp vào một chỗ* — không phải JS của app, không framework, không build step; form vẫn submit thường khi JS tắt (`href` của card trỏ `/providers/{id}` hoặc `/providers/new?preset=…`).
- **Nội dung tiếng Việt cụ thể, có dấu**: "Request thiếu usage", "phiên này", "vượt mức tối đa"… Đây là tài sản; nhiều test bám vào, và nó đúng hơn thuật ngữ tiếng Anh chung chung.

---

## 3. Hai hướng thiết kế

### 3.1 Hướng A — **SỔ CÁI** (kế toán/control room, đơn sắc)

**Ý tưởng**: dashboard là một cuốn sổ cái. Nền giấy ấm, mực gần đen, đường kẻ mảnh nhưng **có thật** (~3:1), chữ số monospaced canh phải. Màu **chỉ** dùng cho 3 thứ: trạng thái (ok/warn/danger), link, focus. Không gradient, không bóng đổ, không card bo tròn.

- Palette: `--canvas #f1f1ec` (giấy ngà), `--paper #fff`, `--ink #14161a`, nhấn = **chính màu mực** (nút đen chữ trắng ⇒ nút chính nổi bật bằng tương phản, không bằng màu).
- Typography: system UI cho nhãn/mô tả; **mono cho mọi con số** (`font-variant-numeric: tabular-nums`) để cột số thẳng hàng dọc.
- Đường kẻ: hairline 1px `#d7d7cd`; hàng bảng ngăn bằng `#d7d7cd` 1,45:1 — **đủ nhìn, không tạo lưới nặng**. Phân tách khối bằng **khoảng trắng + đường kẻ ngang toàn khổ**, không bằng khung.
- Nhịp: 4px scale, `--radius: 2px`.
- Cảm giác: *"một tài liệu kỹ thuật được in ra"*.

```
┌──────────────────────────────────────────────────────────────┐
│ llm-router · Tổng quan Provider Model Key Usage              │   topbar: 56px, 1 hairline dưới
│                                     mao@local · Đăng xuất    │
├──────────────────────────────────────────────────────────────┤
│ 1 client key sắp chạm hạn mức                                │   banner warn: 3px viền trái
│                                                              │
│ CHI PHÍ 14 NGÀY                                              │   .eyebrow --fs-11, --ink-3
│ $3.421869                                                    │   .stat-value.primary --fs-40 mono, KHÔNG màu
│ 728 request · 2.1% lỗi                                       │   .stat-sub --fs-12
├────────────────────┬────────────────────┬────────────────────┤
│ TOKEN              │ ĐANG GIỮ CHỖ       │ THIẾU USAGE        │   3 ô cùng baseline
│ 4 512 907          │ 0.004100           │ 3                  │
│ prompt+comp        │ pending            │ upstream           │
├──────────────────────────────────────────────────────────────┤
│ THEO NGÀY                                                    │   bảng: head sticky, hàng 30px
│ NGÀY      REQ  PROMPT   CHI PHÍ    THIẾU                     │
│ 03/12     62   301 442  0.312440   0                         │
└──────────────────────────────────────────────────────────────┘
```

**Điểm mạnh**: đọc được 4 giờ sáng, mỏi mắt vẫn đúng; in ra vẫn đúng; không bao giờ lỗi thời về thẩm mỹ; a11y dễ đạt (đơn sắc ⇒ chỉ cần 3 màu trạng thái đạt 4.5:1); 0 phụ thuộc mới.
**Điểm yếu**: ít "wow"; nếu sau này thêm người dùng thứ hai không quen đọc số, sẽ thấy khô.

### 3.2 Hướng B — **BẢNG HIỆU** (signal board, tối, màu theo trạng thái)

**Ý tưởng**: nền tối như bảng hiệu sân bay. Mỗi trạng thái có màu riêng (ok xanh lá, warn hổ phách, danger đỏ) phủ cả hàng, số liệu lớn trên card tối, quota hiển thị bằng vòng cung. Đậm tính "monitoring".

- Palette: `--canvas #0f1115`, card `#181c22`, chữ `#e6e8ec`, nhấn `#7aa2ff`; trạng thái bão hoà cao.
- Typography: bảng số cỡ lớn, nhãn in hoa nhỏ, theo phong cách Grafana.
- Hàng lỗi được tô nền đỏ mờ toàn hàng, cell số dùng màu theo ngưỡng (quota > 80% ⇒ hổ phách).
- Cảm giác: *"màn hình điều khiển trực ca"*.

**Điểm mạnh**: trạng thái bất thường nhảy vào mắt ngay; nhìn "xịn", phù hợp ảnh chụp giới thiệu.
**Điểm yếu**: (1) nền tối + chữ sáng ở 14px, đọc 30 dòng số liệu mỗi ngày mỏi hơn nền sáng và **nhạy với phản chiếu/ánh sáng phòng** — đây là công cụ làm việc ban ngày, không phải NOC 24/7; (2) **màu là kênh thông tin chính** ⇒ fail WCAG 1.4.1 nếu không kèm chữ, mà kèm chữ thì lợi thế màu mất một nửa; (3) 6 tông màu trạng thái × 2 chế độ = 12 cặp cần kiểm tương phản, gấp đôi công QA; (4) chữ trên nền tối ở cỡ nhỏ render mảnh hơn (subpixel) ⇒ 12px mono khó đọc.

### 3.3 Chọn hướng A — và vì sao

Người dùng là **một người, dùng công cụ để ra quyết định về tiền**, mở vài lần/ngày trong môi trường sáng. Hướng B tối ưu cho "phát hiện bất thường khi đang không nhìn màn hình" — nhưng app này **không có ai trực màn hình**; cảnh báo đã có đường khác (quota banner). Còn hướng A tối ưu cho đúng việc thật: **đọc số và so sánh**.

Quan trọng hơn: A **giữ được** phần đã đúng của code hiện tại (1 file CSS, không JS, HTML ngữ nghĩa) và chỉ sửa hệ phân cấp — nên rủi ro triển khai thấp. B đòi thêm chế độ tối mặc định + bảng màu mới, tức là **mở rộng phạm vi** so với brief.

Đánh đổi đã chấp nhận:

| Đánh đổi | Chấp nhận vì |
|---|---|
| Không có dark mode mặc định | Vẫn có `prefers-color-scheme: dark` (kiểm bằng mắt + đo, xem §4.2) — ai thích tối thì hệ điều hành lo |
| Trạng thái chỉ 3 màu + chữ | Không bao giờ phụ thuộc màu; badge luôn có chữ đi kèm |
| Nút chính màu đen (không "thương hiệu") | Tương phản 18:1, không cần bảng màu thứ hai để duy trì |
| Bảng vẫn nhiều cột | Gộp 3 cặp luôn đọc cùng nhau, giữ phần còn lại; mật độ là yêu cầu, không phải lỗi |

**Màu của hướng A không hoàn toàn đơn sắc**: link tím `#43309e` (9,74:1) + focus `#5b3eb8` (7,43:1) là **màu chức năng**, không phải trang trí; và 3 tông trạng thái. Tổng 6 màu có nghĩa — thay cho 19 token + 23 literal màu của hiện tại.

---

## 4. Design system — token

Toàn bộ nằm trong `:root` của `design/prototype/prototype.css`, sẽ chuyển vào đầu `src/static/app.css`. **Không mã màu nào được viết ngoài `:root`**, với đúng 2 ngoại lệ có ghi chú tại chỗ: `dialog::backdrop` (`rgb(0 0 0 / 45%)`) và nút `.danger-solid:hover` (`#7d1919` — chỉ tồn tại vì không có token hover cho danger; nếu Engineer muốn sạch tuyệt đối thì thêm `--danger-hover`).

Đếm lại bằng `python3` trên `prototype.css`, ngoài 2 khối `:root`: **7 hit** hex — 3 hit là `.proto-nav` (thanh chuyển màn của chính prototype, **bị xoá** khi gộp vào `app.css`), 4 hit còn lại là `#ffffff` (2 lần trong `.danger-solid`) và `#7d1919` (hover). Sau khi bỏ `.proto-nav` thì `app.css` chỉ còn **4 mã màu ngoài `:root`** — không phải "19 hard-code" như bản spec trước nói về file hiện tại.

### 4.1 Màu — light

| Token | Giá trị | Dùng cho | Tương phản đo được |
|---|---|---|---|
| `--canvas` | `#f1f1ec` | nền trang | — |
| `--paper` | `#ffffff` | mặt bảng, input, dialog | — |
| `--paper-2` | `#f7f7f3` | head bảng, khối phụ | — |
| `--hover` | `#ecece5` | hover hàng/nút phụ | — |
| `--ink` | `#14161a` | chữ chính, số liệu | **18,11:1** trên paper · 15,99:1 trên canvas |
| `--ink-2` | `#3a3f47` | chữ phụ, nhãn | 10,60:1 · 9,35:1 |
| `--ink-3` | `#575d66` | mô tả, đơn vị, `hint` | 6,64:1 trên paper · 5,86:1 trên canvas |
| `--rule` | `#d7d7cd` | đường kẻ trang trí (không mang nghĩa) | 1,45:1 — chỉ dùng cho viền khối |
| `--rule-strong` | `#8a8c83` | **viền control** (input, nút phụ, checkbox) | **3,41:1** trên paper · 3,01:1 trên canvas ✅ WCAG 1.4.11 |
| `--accent` | `#14161a` | nền nút chính (= mực) | chữ trắng trên nó 18,11:1 |
| `--accent-ink` | `#ffffff` | chữ trên nền nút chính | 18,11:1 |
| `--accent-hover` | `#2c3138` | nền nút chính khi hover | 13,10:1 với `--accent-ink` |
| `--ink-invert` | `#ffffff` | alias đọc được của `--accent-ink` cho nền tối | — |
| `--link` | `#43309e` | link trong nội dung | **9,74:1** · 8,60:1 trên canvas |
| `--link-hover` | `#3f2a93` | hover link | 10,69:1 |
| `--focus` | `#5b3eb8` | vòng focus 2px | **7,43:1** · 6,56:1 trên canvas |
| `--ok` / `--ok-tint` | `#1c6b45` / `#e4f0e7` | trạng thái tốt | **5,53:1** |
| `--warn` / `--warn-tint` | `#7a4e00` / `#f7ebd5` | cảnh báo, quota gần chạm | **6,10:1** |
| `--danger` / `--danger-tint` | `#9e2020` / `#f8e7e7` | lỗi, thu hồi | **6,55:1** |

Trong `.danger-solid:hover` có một mã hard-code `#7d1919` (đậm hơn `--danger`) — nếu muốn 0 ngoại lệ thì thêm `--danger-hover`; tôi giữ nó vì `.danger-solid` là nút phá huỷ duy nhất trên toàn app.

Bốn token phi-màu còn lại trong `:root`, đừng bỏ sót khi port:

| Token | Giá trị | Dùng cho |
|---|---|---|
| `--hair` | `1px` | độ dày mọi đường kẻ — để đổi sang 2px ở `prefers-contrast: more` chỉ sửa một chỗ |
| `--sans` | `-apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "Helvetica Neue", Arial, "Noto Sans", sans-serif` | font thân bài (thêm `"Noto Sans"` so với hiện tại — máy Linux/Android không có Segoe UI) |
| `--mono` | `ui-monospace, SFMono-Regular, "SF Mono", Menlo, Consolas, "Liberation Mono", monospace` | số, mã, key |
| `--radius-pill` | `999px` | chỉ `.badge`/`.tag` |

Đã bỏ hẳn: `--ink-faint`, `--accent-soft`, `--line`, `--line-soft`, `--surface`. Lý do: chúng tồn tại để làm "nhạt" — mà chính cái nhạt đó fail a11y và là nguồn gốc của cảm giác bợt.

Quy ước **bắt buộc**:

- Màu **không bao giờ** là kênh thông tin duy nhất. Mỗi badge/banner/bảng có ít nhất một từ: `ok`, `lỗi`, `thiếu usage`, `sắp chạm`, `đã thu hồi`.
- `--rule` không dùng làm viền control. Control dùng `--rule-strong`.
- Không dùng màu nhấn cho khối lớn; nút chính = `--accent` (mực).

### 4.2 Màu — dark (`@media (prefers-color-scheme: dark)`)

| Token | Giá trị | Tương phản |
|---|---|---|
| `--canvas` | `#16181c` | — |
| `--paper` | `#1d2025` | — |
| `--paper-2` / `--hover` | `#23262c` / `#2b2f36` | — |
| `--ink` | `#e8e8e2` | 14,45:1 canvas · 13,28:1 paper |
| `--ink-2` | `#c3c6cb` | 9,54:1 paper |
| `--ink-3` | `#a3a8af` | 6,83:1 paper |
| `--rule` / `--rule-strong` | `#34383f` / `#666d77` | 3,13:1 paper (control) |
| `--link` / `--focus` | `#b2a4ff` | 7,50:1 paper · 8,16:1 canvas |
| `--ok` / tint | `#6fd3a0` / `#17301f` | 7,78:1 |
| `--warn` / tint | `#e8b44a` / `#33270e` | 7,69:1 |
| `--danger` / tint | `#f08a8a` / `#3a1b1b` | 6,44:1 |
| nút chính | nền `#e8e8e2`, chữ `#16181c` | 14,45:1 |
| danger-solid | nền `#f08a8a`, chữ `#16181c` | 7,37:1 |

Thêm `color-scheme: light dark` trên `:root` để control gốc (checkbox, select popup, scrollbar) theo đúng chế độ.

### 4.2.1 Đo lại toàn bộ tương phản bằng script (đừng tin bảng)

Bảng trên là **kết quả của script dưới đây**, không phải số chép tay. Chạy lại sau mỗi lần đổi màu — bản trước của spec có 2 số sai chép tay, và đó là lý do CTO bác.

```bash
python3 - <<'EOF'
import re
css=open('design/prototype/prototype.css',encoding='utf-8').read()
roots=[m.start() for m in re.finditer(r':root\s*\{', css)]
def read_root(i):
    a=roots[i]; b=css.index('}',a); d={}
    for m in re.finditer(r'(--[a-z0-9-]+):\s*([^;]+);', css[a:b]): d[m.group(1)]=m.group(2).strip()
    return d
light, dark = read_root(0), read_root(1)
def h2r(h):
    h=h.strip()[1:]; h=''.join(c*2 for c in h) if len(h)==3 else h
    return tuple(int(h[i:i+2],16) for i in (0,2,4))
def lum(c):
    f=lambda x: x/12.92 if x<=0.03928 else ((x+0.055)/1.055)**2.4
    r,g,b=[f(v/255) for v in c]; return .2126*r+.7152*g+.0722*b
def cr(a,b):
    la,lb=lum(h2r(a)),lum(h2r(b)); hi,lo=max(la,lb),min(la,lb); return (hi+.05)/(lo+.05)
PAIRS=[('--ink','--paper'),('--ink','--canvas'),('--ink-2','--paper'),('--ink-2','--canvas'),
 ('--ink-3','--paper'),('--ink-3','--canvas'),('--link','--paper'),('--link','--canvas'),
 ('--link-hover','--paper'),('--focus','--paper'),('--focus','--canvas'),
 ('--rule-strong','--paper'),('--rule-strong','--canvas'),('--ok','--ok-tint'),
 ('--warn','--warn-tint'),('--danger','--danger-tint'),('--accent-ink','--accent'),
 ('--accent-ink','--accent-hover'),('--ok','--paper'),('--warn','--paper'),
 ('--danger','--paper'),('--ok','--canvas'),('--warn','--canvas'),('--danger','--canvas'),
 ('--ink','--paper-2'),('--ink-2','--paper-2'),('--ink-3','--paper-2')]
for name,src in (('LIGHT',light),('DARK',dark)):
    for fg,bg in PAIRS:
        v=cr(src[fg],src[bg])
        thr=3.0 if ('focus' in fg or 'rule-strong' in fg) else 4.5
        print(f"{'OK ' if v>=thr else 'FAIL'} {name:5s} {fg:15s} on {bg:12s} {v:6.2f}:1 (>{thr})")
EOF
```

Kết quả lần đo này: **54/54 cặp đạt** (27 cặp × 2 chế độ). Cặp thấp nhất là `--rule-strong` trên `--canvas` = 3,01:1 — vừa đủ ngưỡng 3:1 của WCAG 1.4.11 cho ranh giới control, và đó là lý do `--rule-strong` là **giá trị tối thiểu**, không được làm nhạt hơn.

Đo dark mode thật trong trình duyệt: DevTools → Rendering → `prefers-color-scheme: dark`. Đã xác nhận `--canvas` = `rgb(22, 24, 28)` = `#16181c`, `--ink` = `rgb(232, 232, 226)` = `#e8e8e2`, `--paper` = `rgb(29, 32, 37)` = `#1d2025`, banner warn = `#33270e` / `#e8b44a`.

### 4.3 Typography

| Token | Cỡ / line-height | Nơi dùng |
|---|---|---|
| `--fs-11` | 11px / 1.4 | `.eyebrow`, `.th-unit`, `badge`, `legend` fieldset |
| `--fs-12` | 12px / 1.45 | `caption`, `.footnote`, `.hint`, `.cell-sub`, `.input-suffix`, nút `.tiny` |
| `--fs-13` | 13px / 1.5 | `label`, `button`, ô bảng dense, `.mono` trong bảng |
| `--fs-14` | 14px / 1.55 | **thân bài mặc định**, ô bảng, `.lede`, `h3` |
| `--fs-15` | 15px / 1.55 | khối văn xuôi: `.banner-body`, `.empty-text` |
| `--fs-17` | 17px / 1.3 | `h2` / tiêu đề card |
| `--fs-24` | 24px / 1.15 | `h1` — **mọi** trang, kể cả dashboard |
| `--fs-40` | 40px / 1.05 | **duy nhất** số liệu chính của dashboard |

**Tám bậc, không hơn.** Bản trước của spec có `--fs-16` và `--fs-20` mà prototype không định nghĩa, lại thiếu `--fs-15`/`--fs-17` mà prototype dùng — Engineer đọc spec sẽ gõ token không tồn tại (CTO MAJOR-1). Đã sửa: danh sách trên **khớp đúng** 8 dòng `--fs-*` trong `prototype.css`, và `h1` dùng `--fs-24` ở mọi màn (trước đây spec nói `--fs-24` còn CSS ghi `--fs-26`).

- Font: `-apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif` (giữ nguyên hiện tại — không tải font ngoài, không build step).
- Mono: `ui-monospace, SFMono-Regular, "SF Mono", Menlo, Consolas, "Liberation Mono", monospace`; áp kèm `font-variant-numeric: tabular-nums`.
- `h1` không in hoa, weight 600, không letter-spacing. `th` **không** in hoa: 12px, weight 600, `color: --ink-2` (10,60:1), không letter-spacing. Đây là đảo ngược có chủ đích so với hiện tại — tiêu đề bảng phải nhẹ hơn dữ liệu để dữ liệu là thứ nổi.
- Mọi con số: class `.num` (canh phải) + `.mono`. `.num` một mình cũng phải bật `tabular-nums` để nếu quên `.mono` vẫn thẳng cột.
- Dưới 768px có **đúng hai** override cỡ chữ, không hơn: `--fs-24: 21px` (h1) và `--fs-40: 30px` (số liệu dashboard). Tất cả bậc còn lại giữ nguyên — thu nhỏ toàn bộ thang là cách nhanh nhất để chữ 11px thành không đọc được.
- Đếm thật trong `prototype.css`: 8 dòng `--fs-*`, dùng lần lượt **16 / 22 / 14 / 8 / 1 / 2 / 3 / 1** lần (tổng 67 chỗ). Không bậc nào chết.
- **Không còn `font-size` viết tay nào.** Lần soát này tìm ra 9 chỗ viết số tuyệt đối (`10px`, `10.5px`, `12.5px`, `9px`) và 2 chỗ scale bằng `em` (`.mono` 0.93em, `code` 0.88em) — tất cả đã bỏ: `th-unit`/`.tag` → `--fs-11`, `textarea`/`.code-block` → `--fs-13`, `td.mono` bỏ hẳn override, `.mono`/`code`/`kbd`/`samp` → `inherit`. Còn lại **5 chỗ `font-size: inherit`** (đó là reset, không phải bậc mới). Chạy `grep -n 'font-size:' design/prototype/prototype.css | grep -v 'var(--fs'` phải chỉ ra đúng 5 dòng `inherit` — nếu ra số khác là đã có người thêm bậc thứ 9.

### 4.4 Spacing

| Token | Giá trị | Dùng cho |
|---|---|---|
| `--sp-1` | 4px | khoảng giữa nhãn và input, gap trong `.cell-actions` |
| `--sp-2` | 8px | gap giữa các nút, padding ô dense |
| `--sp-3` | 12px | padding ô bảng thường, gap `.field` |
| `--sp-4` | 16px | padding card, gap giữa field trong fieldset |
| `--sp-5` | 20px | padding trong `.card` |
| `--sp-6` | 24px | `--gutter` (lề ngang trang) |
| `--sp-8` | 32px | nhịp dọc giữa các `section` |
| `--sp-10` | 40px | khoảng trước footer/khối cuối |
| `--sp-14` | 56px | padding đáy `main` |

Đo: `--gutter: var(--sp-6)` = 24px, `--container: 1400px`, `--container-form: 760px` (dùng cho `.container.form-screen`, 4 màn form).

Nhịp dọc giữa các khối trang: `--sp-8` (32px). Trong khối: `--sp-4`. Không có giá trị lẻ ngoài thang.

**Tên token là `--sp-N`, không phải `--s-N`.** Bản trước của spec ghi `--s-N` trong khi CSS dùng `--sp-N` 139 lần — Engineer copy từ spec sẽ ra biến không tồn tại (CTO MAJOR-1). Đã đổi spec theo code, vì code mới là thứ đã được kiểm bằng trình duyệt.

### 4.5 Hình khối, viền, chuyển động

- `--radius: 2px` (input, nút, dialog). `--radius-pill: 999px` chỉ cho `.badge`/`.tag`.
- **Không `box-shadow`, không gradient.** Phân tách bằng đường kẻ + khoảng trắng. (Ngoại lệ duy nhất: `dialog::backdrop`.)
- `--dur-1: 90ms`, `--dur-2: 160ms`, `--ease: cubic-bezier(.2,.7,.3,1)`. Chỉ chuyển `background-color`, `color`, `border-color`, `opacity`.
- `@media (prefers-reduced-motion: reduce)` ⇒ `--dur-1/--dur-2: 1ms`, `scroll-behavior: auto`.
- `@media (prefers-contrast: more)` ⇒ `--rule: --rule-strong`, viền dày 2px cho control.

### 4.6 Bảng đối chiếu token cũ → mới (để không sót chỗ nào)

| Cũ | Mới | Ghi chú |
|---|---|---|
| `--canvas` | `--canvas` | đổi giá trị |
| `--paper` | `--paper` | giữ |
| `--surface` | **xoá** → `--paper-2` / `--hover` | `.filters` dùng `--paper-2` |
| `--ink` | `--ink` | giữ tên |
| `--ink-soft` | `--ink-2` + `--ink-3` | tách 2 bậc |
| `--ink-faint` | **xoá** → `--ink-3` | fail 4.5:1 |
| `--line` | `--rule` (trang trí) / `--rule-strong` (control) | phải chọn theo ngữ cảnh |
| `--line-soft` | **xoá** → `--rule` | 1,13:1 không nhìn thấy |
| `--accent` | `--accent` | **giữ tên** (test `admin_auth.rs:384` bám vào chuỗi `--accent`), đổi giá trị sang mực |
| `--accent-soft` | **xoá** | focus dùng `--focus` |
| `--danger` | `--danger` | giữ tên |
| `--ok`/`--warn`/`--danger` (chỉ chữ) | thêm `*-tint` | nền badge/banner |

---

## 5. Component & trạng thái

### 5.1 Danh mục

> **Lịch sử, không phải hợp đồng hiện hành.** Bảng dưới đây là danh mục của design system **tự viết** (`src/static/app.css`, 2.758 dòng) đã bị xoá ở HYP-417. Ba màn dựng lại đầu tiên (login, dashboard, sessions, settings, error) dùng **component của dist Bootstrap 5.3.3** — danh sách class chính xác theo từng màn nằm ở `docs/ui-v2.md §4`. Các màn providers/models/keys/usage còn render class cũ cho tới stage 3–4 (HYP-418, HYP-419); `scripts/ci/ui-gate.mjs` liệt kê chúng trong `LEGACY_UNSTYLED` và **không cho danh sách đó dài thêm**.

| Component | Selector gốc | Trạng thái phải có | Tương tác |
|---|---|---|---|
| Bỏ qua điều hướng | `.skip-link` | ẩn / focus | Tab đầu tiên hiện ra, nhảy tới `#main` |
| Topbar | `.topbar`, `.nav-group`, `.topbar-meta` | thường / link `aria-current="page"` / focus / hẹp (2 dòng, nav cuộn ngang) | — |
| Tiêu đề trang | `.page-head`, `.eyebrow`, `h1`, `.lede` | thường / có mô tả / có nút hành động bên phải | — |
| Dải số liệu | `.stat-strip`, `.stat`, `.stat-value`, `.stat-label`, `.stat-sub` | 1 số chính (40px) / 3 số phụ / có phụ đề xu hướng / rỗng (`—`) | — |
| Bảng | `.table-wrap` > `.table-scroll` > `table.table-dense`, thêm `.table-sticky-first` (cột đầu dính) và `.table-sub-wrap` (cột đầu có bề ngang tối thiểu ở ≤768px, §7.1) | thường / dense (**hàng 30px**, chữ vẫn `--fs-14`) / head sticky / hàng lỗi `.row-error` / ô chính `.cell-primary` + `.cell-sub` / cuộn ngang có `role="region"` + `tabindex="0"` + `aria-label` | focus hàng (nếu có link) |
| Badge trạng thái | `.badge` + `.ok`/`.warn`/`.danger`/`.accent`/`.neutral` | 5 nghĩa, mỗi cái có **chữ** + `.badge-dot` (trang trí, `aria-hidden`) | — |
| Nhãn mô tả | `.tag` | thường | **Không dùng `.badge` cho nhãn mô tả** (vd `SSE`) — đây là chỗ hiện tại trộn lẫn |
| Ô hành động | `.cell-actions` | 1 nút / 2–3 nút / hẹp (wrap xuống dòng) | `display:flex; justify-content:flex-end; flex-wrap:wrap; gap:--sp-2` — **không** dùng `.actions` trong `<td>` (`.actions` dùng cho header trang) |
| Tổng bảng | `tr.table-total` trong `<tfoot>` | có / không | chữ `--ink` weight 600 + viền trên `--rule-strong`; `<th scope="row">` cho ô đầu |
| Kết quả probe | `.probe-result` + `.is-ok`/`.is-warn`/`.is-error` | 4 kết quả (Ok / Unauthorized / Unreachable / Timeout) / rỗng | khối dưới hàng provider, id `probe-{id}`, `role="status"`, là `hx-target`. Giữ `data-result="…"` trên phần tử gốc **nhưng đừng vì thế mà tưởng có test bắt nó**: không test nào assert `data-result` (đã grep — CTO MAJOR-4). Giữ để không mất dữ liệu debug; thứ **có** test là `data-model-count=` (`presets.rs:557`) và chuỗi `không lấy được danh sách model` (`presets.rs:597`) |
| Banner | `.banner` + `.ok`/`.info`/`.warn`/`.error` + `role="status"`/`role="alert"` | 4 mức; luôn có icon chữ `!`/`i`/`✓` **và** tiêu đề ngắn | không tự ẩn |
| Field | `.field`, `.field.invalid`, `.error-text`, `.hint`, `.input-suffix` (+`.is-warn`) | thường / focus / invalid (`aria-invalid="true"` + `aria-describedby`) / disabled / readonly | viền invalid = `--danger` + chữ lỗi, không chỉ đổi màu viền. `.input-suffix` là dòng echo **chỉ đọc** dưới input số: `<span>≈</span><output>5.000000 USD</output><span>· 1 USD = 1.000.000 micro-USD</span>` — server render, không JS |
| Nút | `.button` + `.secondary`/`.danger`/`.danger-solid`/`.tiny`/`.link`/`.is-loading` | thường / hover / active / focus / disabled / loading (chữ "Đang lưu…" + `aria-busy`) | **min-height 32px, padding ngang `--sp-3` (12px)** — đúng `prototype.css:1171-1172`, không phải 34/14 |
| Bộ lọc | `.filters`, `.filter-grid`, `.filter-actions` | thường / đang lọc (đếm `n bộ lọc`) / nút Xoá bộ lọc | khối `--paper-2` + viền trên/dưới, tách hẳn khỏi bảng. Tên class là `.filter-actions` (số ít) — prototype cũ ghi `.filters-actions`, đã sửa; CSS giữ alias để không vỡ nếu ai đó đã gõ |
| Tóm tắt kết quả | `.summary` | có/không | "412 request · tổng $0,4129" trên đầu bảng |
| Quota | `.quota`, `progress.quota-bar`, `.quota-meta` | `< ngưỡng cảnh báo` (mực) / `từ ngưỡng cảnh báo đến < 100` (`.warn`) / `used_percent() >= 100` (`.danger`) / không giới hạn (không render bar, hiện `—`) | `<progress value max>` + `aria-label`; số % luôn kèm chữ. **Ngưỡng cảnh báo là số cấu hình được**, không phải mốc cố định: `src/settings.rs:22` `DEFAULT_WARN_RATIO_PCT = 80`, mỗi key có `warn_ratio_pct` riêng (`src/admin/keys.rs:228`), ép `1..=100`. Đừng hard-code 70/90 — bậc `>= 100` là `danger` theo **CTO-Q5** (§12.1.1) |
| Empty | `.empty` (+ `.empty-steps`) | 2 loại: **chưa có dữ liệu** (kèm 3 bước gợi ý) / **lọc không khớp** (kèm nút Xoá bộ lọc) | — |
| Phân trang | `.pager` | có trang tiếp / hết / không có gì | "Trang n" + "Trang tiếp" + "Về đầu" (giữ cursor) |
| Secret một lần | `.secret-once`, `.code-block` | hiện / (không có trạng thái ẩn — bản ghi không lưu plaintext) | chỉ đọc; `user-select:all` để Ctrl/Cmd+A chọn trọn. **KHÔNG nút Copy** — CTO-Q2 = B, không thêm JS (§12.1) |
| Danh sách định nghĩa | `.dl` | 1 cột (mặc định) / 2 cột khi container rộng | `dt` nhãn trên, `dd` giá trị dưới — **không dùng cột cứng** |
| Khối code | `.code-block` | thường | `pre` + `overflow-x: auto` |
| Form hẹp | `.container.form-screen` | — | `max-width: var(--container-form)` = 760px; áp cho 4 màn form (provider, model, key, settings) |

### 5.2 HTML chuẩn cho từng component

Bản đầy đủ nằm trong `design/prototype/index.html` khối **S15 — component inventory** (mọi component × mọi trạng thái trên một trang). Dưới đây là dạng rút gọn để đối chiếu nhanh.

**Nút**

```html
<button class="button" type="submit">Lưu</button>
<button class="button secondary" type="submit">Huỷ</button>
<button class="button danger" type="button">Thu hồi</button>
<button class="button danger-solid" type="submit">Thu hồi key</button>
<button class="button tiny secondary" type="button">Test kết nối</button>
<button class="button link" type="submit">Đăng xuất</button>
<button class="button" type="submit" aria-busy="true" disabled>Đang lưu…</button>
```

**Badge / tag**

```html
<span class="badge ok"><span class="badge-dot" aria-hidden="true"></span>ok</span>
<span class="badge warn">sắp chạm</span>
<span class="badge danger">lỗi upstream</span>
<span class="badge neutral">đã thu hồi</span>
<span class="tag">SSE</span>
```

> **Cảnh báo cho Engineer**: test `dashboard_usage.rs` assert chuỗi `">ok<"`. `.badge-dot` là `<span>` rỗng nên chuỗi vẫn còn `></span>ok<`. Sau khi sửa **phải chạy lại test**, không suy luận.

**Bảng**

```html
<div class="table-wrap">
  <div class="table-scroll" role="region" aria-label="Request gần đây" tabindex="0">
    <table class="table-dense">
      <caption class="sr-only">Request trong 14 ngày, mới nhất trước</caption>
      <colgroup>…</colgroup>
      <thead>
        <tr>
          <th scope="col">Thời điểm</th>
          <th scope="col" class="num">Prompt<span class="th-unit">token</span></th>
        </tr>
      </thead>
      <tbody>
        <tr data-request-id="019a1b2c-0001">…</tr>
        <tr class="row-error">…</tr>
      </tbody>
    </table>
  </div>
</div>
```

`<caption class="sr-only">` là **bắt buộc** cho mọi bảng dữ liệu (hiện tại 0 bảng có caption). `<colgroup>` chỉ để khoá độ rộng 5 cột số của `/usage` — không dùng cho bảng khác.

**Field**

```html
<div class="field invalid">
  <label for="base_url">Base URL</label>
  <input id="base_url" name="base_url" type="url" value="…"
         aria-invalid="true" aria-describedby="base_url-hint base_url-err">
  <span class="hint" id="base_url-hint">Phải bắt đầu bằng http:// hoặc https://</span>
  <span class="error-text" id="base_url-err">base_url không phải URL hợp lệ.</span>
</div>
```

Quy ước: `aria-describedby` **luôn** trỏ tới hint; khi lỗi thì trỏ thêm id của `.error-text`. Không đặt lỗi trong banner đầu trang (trừ lỗi không gắn được field nào).

**Banner**

```html
<div class="banner warn" role="alert" data-quota-banner>
  <strong>1 client key sắp chạm hạn mức.</strong>
  <p>laptop — 92% hạn mức tháng. <a href="/keys">Xem key</a></p>
</div>
```

`role="alert"` chỉ cho `.error` và `.warn` (cần ngắt); `.ok`/`.info` dùng `role="status"`.

**Quota**

```html
<div class="quota">
  <progress class="quota-bar warn" value="92" max="100"
            aria-label="Hạn mức tháng của key laptop: 92%"></progress>
  <span class="quota-meta"><strong>92%</strong> · còn $0,41 / $5,00</span>
</div>
```

Native `<progress>` ⇒ có semantics `progressbar` miễn phí, style bằng `::-webkit-progress-*` / `::-moz-progress-bar`, **không cần `style=` inline** (đây là lý do bỏ `div.quota-fill` cũ).

**Empty (2 loại, khác nhau về nội dung và hành động)**

```html
<!-- chưa có dữ liệu -->
<div class="empty">
  <p><strong>Chưa có request nào trong 14 ngày.</strong></p>
  <p>Để có dòng đầu tiên:</p>
  <ol class="empty-steps">
    <li>Thêm một <a href="/providers/new">provider</a> và dán key upstream.</li>
    <li>Thêm <a href="/models/new">model alias</a> trỏ tới model của provider.</li>
    <li>Tạo <a href="/keys/new">client key</a>, rồi gọi router bằng key đó.</li>
  </ol>
</div>

<!-- lọc không khớp -->
<div class="empty">
  <p><strong>Không có request nào khớp bộ lọc.</strong></p>
  <p><a class="button secondary" href="/usage">Xoá bộ lọc</a></p>
</div>
```

Hai chuỗi in đậm ở trên **là chuỗi test bám vào** — không được đổi.

---

## 6. Từng màn

Quy ước chung cho cả 15 màn (13 màn thật + S15 inventory + trạng thái rỗng của S05/S11):

- `<main id="main">` — đích của `.skip-link`.
- Mọi trang (trừ `login`) có `.topbar` + `.page-head`. `login` và `error` dùng layout riêng nhưng **vẫn có brand** (xem §6.13).
- `h1` = một dòng, không in hoa, `--fs-24` trên **mọi** màn kể cả dashboard. Số liệu 40px vẫn nổi hơn tiêu đề vì nó nằm trong `.stat-value.primary` và được đặt trên cùng — không cần hạ `h1` xuống.
- Không trang nào có quá **1** vùng `--container` (1400px). Bốn màn form (`provider-form`, `model-form`, `key-form`, `settings`) dùng `.container.form-screen` ⇒ `max-width: var(--container-form)` = 760px, đúng độ rộng đọc của một cột form.

### 6.1 `GET /login` — `login.html`

Đăng nhập admin. Người dùng thật mở trang này ~1 lần/tháng ⇒ không cần đẹp, cần **không doạ người**.

```
┌───────────────────────────── canvas --f1f1ec ─────────────────────────────┐
│                                                                           │
│                    ┌──────── paper, 380px, radius 2 ────────┐             │
│                    │ llm-router · admin                     │  brand nhỏ  │
│                    │ Đăng nhập                              │  h1 24px    │
│                    │                                        │             │
│                    │ ┌ banner error ────────────────────┐   │  (khi sai)  │
│                    │ │ ! Email hoặc mật khẩu không đúng │   │             │
│                    │ └──────────────────────────────────┘   │             │
│                    │ Email  [ mao@local                ]    │             │
│                    │ Mật khẩu [ ••••••••            ]       │             │
│                    │ [ Đăng nhập ]                          │  nút full   │
│                    │ Sau nhiều lần sai, tài khoản bị tạm khoá. │  hint 12px │
│                    └────────────────────────────────────────┘             │
└───────────────────────────────────────────────────────────────────────────┘
```

Đổi so với hiện tại: card 380px căn giữa (không lọt thỏm trong 1080px); lỗi là `.banner error` với `role="alert"`; input `autocomplete="username"` / `"current-password"`; nút submit full-width; `<label>` cho từng input (hiện đã có). **Không** thêm logo đồ hoạ, không thêm ảnh nền.

### 6.2 `GET /` — `dashboard.html`

Trả lời câu hỏi số 1 trong 5 giây. **Thứ tự khối hiện tại là đúng, giữ nguyên** (quota → số liệu → theo ngày → top key → cấu hình → provider).

```
S02 · Tổng quan
14 NGÀY GẦN NHẤT · TỚI 03/12/2026 14:00 UTC          ← .eyebrow
Tổng quan                                            ← h1 24px (không phải 40px — 40px để cho số)
Chi phí và token tính từ v_usage_daily. …            ← .lede
                                          [Usage chi tiết] [Export CSV]

┌ banner warn  role=alert  data-quota-banner ─────────────────────────────────┐
│ !  1 client key đã chạm ngưỡng cảnh báo hạn mức của kỳ hiện tại.            │
│    Ngưỡng hiệu lực = min(ngưỡng key, warn_ratio_default = 80%).             │
│    Request vẫn được phục vụ; vượt 100% mới trả 429 quota_exceeded.          │
│    → Xem key trong Client key                                               │
└─────────────────────────────────────────────────────────────────────────────┘

┌ .stat-strip ────────────────────────────────────────────────────────────────┐
│ CHI PHÍ 14 NGÀY          │ TOKEN          │ ĐANG GIỮ CHỖ  │ THIẾU USAGE    │
│ 3.421869 USD  ← 40px     │ 4 512 907      │ 0.004100 USD  │ 3              │
│ 728 request · 2.1% lỗi   │ prompt 3 891   │ pending,      │ 3 request      │
│                          │ 204 · compl.   │ chưa settle   │ không có usage │
└─────────────────────────────────────────────────────────────────────────────┘

THEO NGÀY                                    Múi giờ UTC · 14 dòng
NGÀY        REQUEST  PROMPT     COMPLETION  CHI PHÍ     THIẾU USAGE  LỖI
2026-12-03  62       301 442    48 902      0.312440    0            1
2026-12-01  88       401 998    66 118      0.402107    2            3
…

TOP 5 KEY THEO CHI PHÍ                                    Xem toàn bộ usage →
KEY         REQUEST  CHI PHÍ
laptop      318      1.482301
  sk-lr-4f9a…
n8n-prod    204      1.104882

CẤU HÌNH ĐANG CHẠY   ← .dl 1 cột hoặc dl ngang, KHÔNG dùng cột cứng 180px
Router nội bộ · 2 provider bật · 9 alias đang phục vụ · 30 ngày lưu usage

PROVIDER                                     ← 5 cột, gộp key-state vào ô tên
PROVIDER          BASE URL                    ALIAS  TRẠNG THÁI  CẬP NHẬT
deepseek (main)   https://api.deepseek.com    2      bật         02/12 14:20
  · key upstream: …a91f
```

**Mọi số trên đều đã có trong `DashboardTemplate`** (`src/admin/dashboard.rs`): `total_cost`, `total_requests`, `total_tokens`, `total_missing`, `total_failed`, `pending`, `keys_live`, `keys_over_warn`, `keys_with_quota`, `aliases_live`, `providers_enabled`, `warn_ratio_pct`. Thiết kế này **không cần query mới** (`tests/usage_query_budget.rs`).

**Ba ô tiền, không phải một (HYP-470).** Bản đang chạy có **6** ô KPI (thêm 2 ô tiền so với `.stat-strip` 4 ô ở trên), vì một request có thể mang ba số khác nhau (`docs/schema.md §9.1`):

```
┌ .stat-strip ──────────────────────────────────────────────────────────────────────┐
│ TIỀN THẬT ĐÃ TRỪ  │ GIÁ LIST        │ COST NỘI BỘ     │ TOKEN │ GIỮ CHỖ │ THIẾU │
│ 0.000000 USD      │ 0.500000 USD    │ 3.421869 USD    │ 4 512 │ 0.0041  │ 3     │
│ 1 request upstream│ để đối chiếu,   │ 728 request ·   │ 907   │ USD     │       │
│ báo số · billing: │ KHÔNG trừ vào   │ 2.1% lỗi · số   │       │         │       │
│ go 1              │ hạn mức nội bộ  │ quota chặn 429  │       │         │       │
└──────────────────────────────────────────────────────────────────────────────────┘
```

Quy tắc bắt buộc cho cả 3 ô và bảng "theo ngày" (nay có 3 cột tiền + `Billing upstream`):

- **`0` là số thật, `—` là không biết.** Go còn trong hạn mức trả `usage.cost = 0` → in `0.000000`; upstream không gửi block billing → in `—` kèm `title` giải thích. Khi cả 14 ngày không có số nào, ô ghi *"upstream chưa báo số tiền nào"*, **không** ghi `0 USD`.
- Biểu đồ chi phí là **grouped ba series** (nhãn = đúng ba nhãn trên), **không** stacked — chúng trả lời ba câu khác nhau, không phải phần của một tổng.
- Nhãn là hằng dùng chung trong `src/admin/usage.rs` (`LABEL_UPSTREAM_COST` / `LABEL_UPSTREAM_LIST` / `LABEL_INTERNAL_COST`), render ở cả `/` và `/usage` — không viết tay lại ở template.

Ba thứ **cố tình không làm**, vì cần dữ liệu chưa có:

- Không có "↑ 12% so 7 ngày trước" — cần truy vấn thêm.
- Không có thanh hạn mức trong bảng "Top 5 key" — `TopKeyView` chỉ có `label`/`cost`/`requests`; thanh hạn mức chỉ ở `/keys` và trong banner.
- Không có cột `CACHED` ở bảng theo ngày — `v_usage_daily` không có cached token theo ngày.

Đổi so với hiện tại:

1. **Số liệu rời khỏi `table` và khỏi `.card`** → `.stat-strip`: 4 ô, hairline dọc giữa, ô đầu dùng `.stat-value.primary` 40px. Đây là điểm neo thị giác duy nhất của trang; mọi thứ khác nhỏ hơn nó.
2. **`.dl` bỏ cột cứng 180px** (nguồn gốc lỗi "$ xuống dòng giữa số" trong card 3 cột): chuyển sang nhãn-trên/giá-trị-dưới, hoặc `dl` ngang 2 cột **chỉ khi** container ≥ 520px.
3. Số trong bảng: `0.312440` (6 chữ số, khớp test `3.000000`) canh phải mono. Token dùng thin space `301 442` (khớp test `4 500`). Header có `.th-unit` thay vì nhồi `(USD)` vào nhãn.
4. Bảng provider gộp `Key upstream` + `Header phụ` vào `.cell-sub` dưới tên → 5 cột (bằng hiện tại), nhưng cột `Base URL` được phép `word-break` thay vì đẩy bảng rộng.
5. Dòng tổng `tfoot` của bảng Top 5 dùng `.table-total`, không in đậm toàn dòng.

Bắt buộc giữ: `data-quota-banner`, chuỗi `<strong>1 client key</strong>`, `Router nội bộ` (giá trị setting), nút/link `Export CSV` (`/usage/export.csv` là route có thật). `phiên này` **không** xuất hiện ở trang này.

### 6.3 `GET /providers` — `providers/list.html`

Danh sách provider là **grid card**, không phải bảng (HYP-399). Bảng 8 cột cũ bị
thay hoàn toàn; thứ tự thông tin trên card đọc từ trên xuống theo đúng thứ người
vận hành cần: đây là upstream nào → nó trỏ đi đâu → pool key/alias còn sống
không → bật hay tắt, và vào cấu hình ở đâu.

**Grid là *tập cố định*, không phải danh sách row (HYP-405).** Mỗi phần tử của
`PRESETS` (`src/admin/providers.rs`) có **đúng một card**, có row hay chưa. Lý do:
provider là *tầng kết nối*, key là *nhiều bên trong* — hai key OpenRouter là một
kết nối, nên phải là một card. Trước HYP-405 grid render một card cho mỗi row
`provider`, nên hai key OpenRouter ra hai card và người dùng phải đoán cái nào
đang chạy.

```
PROVIDER
4 provider hỗ trợ · bật/tắt ngay trên card, cấu hình trong hộp thoại  ← .grid-summary

┌ .provider-card ───────────────────────┐ ┌ .provider-card.is-off ───────────────┐
│ ⌘  OpenRouter              (o) bật    │ │ ⌘  my-gateway            ( ) tắt      │
│    openrouter                         │ │    my-gateway                        │
│ https://openrouter.ai/api/v1          │ │ https://gw.local/v1                  │
│ ────────────────────────────────────  │ │ ──────────────────────────────────── │
│ Key upstream             2 key bearer │ │ Key upstream       không dùng key …  │
│ Alias đang bật                       2 │ │ Alias đang bật                    0  │
│ Header phụ  HTTP-Referer, X-Title     │ │ Header phụ                        —  │
│ ────────────────────────────────────  │ │ ──────────────────────────────────── │
│ [bật]  cập nhật 07/12 14:20           │ │ [tắt]  cập nhật 02/12 09:04          │
│              [Test kết nối] [Archive] │ │              [Test kết nối] [Archive] │
│ ┌ #probe-{id} role=status ──────────┐ │ │ ┌ #probe-{id} role=status ──────────┐ │
└───────────────────────────────────────┘ └───────────────────────────────────────┘
┌ .provider-card.is-unconfigured ───────────────────────────────────────────────┐
│ ⌘  Ollama (local)                    ( ) chưa cấu hình                        │
│    ollama        http://localhost:11434/v1 · không dùng key                   │
│    Bấm để cấu hình — card này chưa có kết nối nào.       ← .provider-card-hint│
└───────────────────────────────────────────────────────────────────────────────┘
```

**Ba trạng thái card, phân biệt bằng chữ chứ không chỉ màu:**

| trạng thái | khi nào | class | switch |
|---|---|---|---|
| chưa cấu hình | không có row `provider` sống nào cho preset | `.is-unconfigured` | `aria-pressed="false"`, form `POST /providers/preset/{slug}/enable` |
| tắt | có row, `enabled = 0` | `.is-off` | `aria-pressed="false"`, form `POST /providers/{id}/toggle` |
| bật | có row, `enabled = 1` | — | `aria-pressed="true"`, form `POST /providers/{id}/toggle` |

**Toggle trên card "chưa cấu hình" = tạo row lười.** `POST /providers/preset/{slug}/enable`
dựng row `provider` từ preset (uid sinh ở app, `name` = slug, `base_url` +
`auth_kind` theo preset), bật luôn, rồi 302 về `?open={slug}&ok=provider_created`.
Không có migration, không seed sẵn: một install mới vẫn chỉ có 0 row nhưng **4
card**. Bất biến "tối đa 1 row sống mỗi preset" hiện **enforce ở app** (`ux_provider_name_live`
ở `0001_init.sql` chỉ chặn trùng `name`); gộp row trùng đã có từ trước là
migration 0004 — **HYP-406**, ngoài phạm vi issue này.

**Ánh xạ row ↔ preset = `provider.name` so với `Preset.slug`, không gì khác**
(`preset_slug_of_name()`). Tên viết hoa/khoảng trắng được chuẩn hoá; `openrouter-2`
hay `my-gateway` **không** thuộc preset nào và nhận card riêng ở cuối grid — ẩn
một provider đang chạy sẽ ẩn luôn traffic thật. Không có nhánh code nào rẽ theo
tên preset ở tầng proxy.

**"Thêm provider" rời page-head (HYP-405).** Grid cố định đã phủ hết provider hỗ
trợ, nên nút primary đó chỉ còn dùng cho upstream tự khai; nó hạ thành link
footnote dưới grid. Route `/providers/new` và form tạo tay **giữ nguyên**.

**Grid.** `.provider-grid` = `repeat(auto-fill, minmax(300px, 1fr))` làm baseline,
nhưng số cột được chốt tường minh theo breakpoint §7: 4 cột ≥1200, 3 cột
1024–1199, 2 cột 768–1023, 1 cột ≤767. `gap` `--sp-4`. Card là `<li>` trong
`<ul class="provider-grid">` — không phải `<div>`, vì danh sách provider là một
danh sách.

**Thứ tự thông tin trên card** (không đổi thứ tự này khi sửa CSS):

1. `.provider-card-head` — icon 32px (`aria-hidden`, trang trí) · `display_name`
   (`--fs-17`, 650) · slug `.mono` `--fs-12` `--ink-3` · góc phải là toggle.
2. `.provider-card-url` — `base_url` `.mono` `--fs-12` `--ink-2`,
   `overflow-wrap: anywhere` + `word-break: break-all` cho domain dài.
3. `.provider-card-meta` — `dl` 3 dòng nhãn-trái/giá-trị-phải:
   `Key upstream` (`masked_key()` + `auth_label()`), `Alias đang bật`
   (`live_aliases`), `Header phụ` (`header_names()`).
4. `.provider-card-foot` — badge `bật`/`tắt` · `cập nhật <updated_display()>` ·
   `Test kết nối` + `Archive` (wrap xuống dòng riêng khi hẹp).
5. `#probe-{id}` — full-width dưới footer, `role="status"`, `.probe-result`.

### 6.3.1 Hộp thoại cấu hình — `GET /providers/dialog`

Click vào card mở **một `<dialog>` native ngay tại chỗ** (HYP-405): không điều
hướng trang, không CDN, không framework mới. Đây là chỗ duy nhất trong app dùng
htmx cho việc *không phải* một ô kết quả — vẫn đúng tinh thần "một request lấy
HTML về đắp vào một chỗ", chỉ khác là chỗ đó là thân hộp thoại.

```html
<!-- trong providers/list.html, một lần cho cả trang -->
<dialog id="provider-dialog" class="provider-dialog">
  <div id="provider-dialog-body"
       hx-on::after-swap="document.getElementById('provider-dialog').showModal()"></div>
</dialog>
```

- Card mang `hx-get="/providers/dialog?preset={slug}"` (hoặc `?id={id}` cho
  provider tự khai) · `hx-target="#provider-dialog-body"` ·
  `hx-push-url="false"` — **URL không đổi**, đó là yêu cầu "in-place".
  `href` fallback trỏ `/providers/{id}` nên tắt JS vẫn vào được trang đầy đủ.
- **Handler phải là `hx-on::after-swap`, không phải `hx-on:htmx:afterSwap`.**
  Trình phân tích HTML hạ tên thuộc tính về chữ thường, nên htmx nhận
  `htmx:afterswap` — một event không bao giờ xảy ra, và fragment rơi vào
  `<dialog>` đang đóng: click trông như không có gì xảy ra. htmx 2 phát cả
  `htmx:afterSwap` lẫn alias `htmx:after-swap`, nên dạng kebab-case mới đúng.
  Xác nhận bằng browser thật (Playwright), không bằng đọc template.
- `?open={slug}` trên `/providers` làm hộp thoại tự mở (`hx-trigger="load"`), nên
  mọi POST từ trong hộp thoại redirect về đây và người dùng thấy lại đúng chỗ
  mình vừa thao tác. Vì vậy form key mang thêm `<input type="hidden" name="back"
  value="{slug}">`.
- Fragment trả về **chỉ là thân hộp thoại**, không có `<html>`: header
  (`.modal-header` với tên + slug + badge bật/tắt, nút đóng `.btn-close`), rồi
  **một cột**: pool key đầy đủ + strategy + form thêm key. Không còn cột "Kết nối"
  (HYP-462).
- HYP-462 — **hộp thoại chỉ nói về key và strategy**: không base URL/URL, không
  `auth_kind`, tên header phụ, số alias, số key — kể cả dạng badge, subtitle hay
  `hidden input`. Địa chỉ upstream chỉ còn ở trang cấu hình đầy đủ
  (`GET /providers/{id}`, nơi nó được sửa). Form strategy trong card post **đúng
  hai field** (`intent=key_strategy`, `key_strategy`, `key_sticky_limit`) — nên
  `POST /providers/{id}` xử lý intent đó **trước** khi validate form provider và
  chỉ ghi hai cột strategy.
- Preset chưa cấu hình: banner + form `POST /providers/preset/{slug}/enable` ngay
  trong hộp thoại (không in giá trị preset mặc định).
- Preset đã cấu hình: **pool key đầy đủ** chiếm toàn chiều rộng — hộp thoại
  `{% include "providers/keys.html" %}` nên thêm/sửa/tắt/xoá/di chuyển key và đổi
  strategy đều làm được tại chỗ.
- `.provider-dialog::backdrop` dùng `--ink-1` alpha; `Esc` đóng theo hành vi
  native của `<dialog>`. **Click ra ngoài (backdrop) phải tự nối**, vì spec chỉ
  đóng `<dialog>` khi `Esc` hoặc `close()` tường minh: template đặt
  `onclick="if (event.target === this) { this.close(); }"` trên chính `<dialog>`
  — event target chỉ bằng `<dialog>` khi click trúng backdrop, còn click trong
  card thì target là phần tử con nên bị bỏ qua. Đo bằng browser thật: click
  backdrop đóng, click trong nội dung không đóng.

### 6.3.2 Card và switch

**Toggle là switch thật.** Một `<form method="post" action="/providers/{id}/toggle">`
+ `_csrf`, submit bằng `<button class="switch" aria-pressed="true|false"
aria-label="Bật/tắt provider {name}">` chứa `.switch-track` (knob) và
`.switch-label` (`bật`/`tắt`). Không JS, không checkbox ẩn nhãn. Trạng thái
không bao giờ chỉ là màu: knob đổi vị trí **và** chữ đổi, `aria-pressed` nói cho
screen reader, card đang tắt mang thêm `.provider-card.is-off` (hairline
`dashed`). `:focus-visible` dùng ring chung của `app.css` — switch không được đặt
`outline: none`.

**Toàn card click được.** `<a class="provider-card-link" href="/providers/{id}">`
rỗng, phủ bằng `.provider-card-link::after { position: absolute; inset: 0 }`
trên `.provider-card { position: relative }`. Toggle và cụm nút nằm trên lớp
`z-index: 1` để không bị phủ. **Không** bọc card trong `<a>`: card chứa `<form>`,
và `<form>` trong `<a>` là HTML không hợp lệ. Link có `.sr-only` "Cấu hình
provider …" nên screen reader vẫn đọc được đích.

**Icon.** Macro `provider_icon(name)` trong `src/templates/providers/icons.html`,
gọi bằng `{% call icons::provider_icon(p.name) %}` (askama 0.12 chỉ có
`{% call %}` cho macro, không có `{{ macro() }}`). `match` theo slug: 4 preset ở
`src/admin/providers.rs` (`deepseek`, `openrouter`, `commandcode`, `ollama`) +
nhánh generic. Mọi icon là hình học tự vẽ, `stroke="currentColor"`,
`width/height="32"`, `aria-hidden="true"`, `focusable="false"`; **không** logo
thương hiệu, không wordmark, không asset copy từ repo nào, không CDN, không icon
font.

**Giữ nguyên hợp đồng** (đổi vỏ, không đổi hành vi): `POST /providers/{id}/toggle`
(403 khi thiếu `_csrf`, 302 → `/providers?ok=provider_toggled`; từ HYP-405 là
`/providers?open={slug}&ok=provider_toggled` khi row thuộc một preset, để hộp
thoại của card mở lại đúng chỗ),
`POST /providers/{id}/test` (`hx-post` + `hx-vals` `_csrf` + `hx-target="#probe-{id}"`
+ `hx-swap="innerHTML"`), `POST /providers/{id}/archive` (form + `confirm()`),
mọi `name=`/`action=`/`method=`, `{{ base.csrf }}` trên trang, `data-model-count`
và chuỗi `không lấy được danh sách model` trong vùng probe.

**Không rò secret.** Card chỉ render `masked_key()` (số key trong pool), `auth_label()`
(chữ), `header_names()` (tên header). Không plaintext key, không ciphertext `v1:`,
không fingerprint, không giá trị header. Test pin: `tests/providers_list_grid.rs`.

**Responsive.** Số cột chốt theo đúng breakpoint §7, không phó cho `auto-fill`:
≥1200: **4 cột** · 1024–1199: **3** · 768–1023: **2** · ≤767: **1 cột** full-width.
`.provider-grid` có baseline `repeat(auto-fill, minmax(300px, 1fr))` để khoảng hẹp
lạ tự rơi về cột đơn, rồi 3 `@media` chốt số cột (`repeat(4|3|2, minmax(0, 1fr))`)
— `minmax(0, …)` để card không bị đẩy tràn khi `base_url` dài. Lý do không để
`auto-fill` một mình: đo thật trên trang đang chạy, `auto-fill` cho 4 cột mãi từ
1296px và 3 cột từ 964px, lệch hẳn bảng §7 và nên không so sánh được với
`.grid-2`/`.grid-3`.

**Vùng probe phải wrap trong card — đây là chỗ từng hỏng (B1).** Kết quả Test là
một `.badge`, mà `.badge` là `white-space: nowrap` từ 481px trở lên (rule bẻ chữ
chỉ có trong `@media (max-width: 480px)`). Câu do server sinh khi probe lỗi —
`upstream từ chối key (401/403) · HTTP 401 (không auth: 401) · 1400 ms` — rộng
~400px, trong khi card chỉ 276–326px. Bảng cũ che lỗi này bằng
`.table-wrap { overflow: auto }`: câu dài cuộn **trong** khung bảng. Grid không có
scroller, nên trước khi sửa, đúng câu đó vẽ đè sang card bên cạnh và đẩy
`document.scrollWidth` lên **853** ở 768px, **1361** ở 1200px.

Vì vậy `.provider-card .probe-result` có `min-width: 0`, và con trực tiếp
(`> .badge`, `> .footnote`) có `max-width: 100%` + `white-space: normal` +
`overflow-wrap: anywhere`; badge canh `flex-start` để chấm tròn nằm ở dòng đầu
chứ không trôi vào giữa câu 3 dòng. Card **không** cần `overflow: hidden` (sẽ cắt
chữ) và không cần scroller riêng. Pin: `tests/providers_list_grid.rs` →
`a_long_probe_answer_is_contained_by_its_card`.

Số đo trên binary đang chạy (Playwright, `main` = 1352px ở ≥1440). **Cột đo trên
trang tĩnh; `scrollWidth` đo sau khi bấm `Test kết nối` trên cả 6 card** — đo
trang rỗng là đo đúng thứ vừa bị dời xuống footer, và đó chính là cách B1 lọt
qua lần bàn giao trước:

| `innerWidth` | 360 | 480 | 767 | 768 | 900 | 1023 | 1024 | 1199 | 1200 | 1440 |
|---|---|---|---|---|---|---|---|---|---|---|
| cột | 1 | 1 | 1 | 2 | 2 | 2 | 3 | 3 | 4 | 4 |
| `scrollWidth` (sau khi Test) | 360 | 480 | 767 | 768 | 900 | 1023 | 1024 | 1199 | 1200 | 1440 |

`scrollWidth == innerWidth` ở cả 10 mốc, **kể cả khi mọi card đã có kết quả probe
dài** ⇒ không tràn ngang ở bất kỳ bề rộng nào. Chữ trong vùng probe không vượt
quá mép card ở cả 10 bề rộng đo (`badgeRight − probeRight` = **−13…−305px**; sát
nhất là 360/768/900/1024/1199/1200/1440px với −13px, tức badge chạm đúng
`padding` của card chứ không lấn ra ngoài; 767px rộng nhất −305px vì
`max-width: 100%` chỉ chặn trần chứ không kéo dài badge). Ở 360px card 328px,
`base_url` và slug wrap trong card, không có `min-width` cứng nào.

**Trạng thái key trên card** (thay 3 cột `KEY UPSTREAM`/`HEADER PHỤ`/`ALIAS` của bảng):

- `masked_key()` giữ nguyên nguồn: `—` khi provider keyless, `1 key`/`n key` khi có
  pool, `không có key khả dụng` khi pool rỗng.
- `auth_label()` in ngay sau, `--ink-3`, không phải badge: nó là mô tả, không phải
  trạng thái (bài học "5 badge cùng tông" của design v2).
- `TRẠNG THÁI` chỉ còn 2 giá trị `bật` (`badge ok`) / `tắt` (`badge neutral`), và
  nay nằm cạnh switch — switch là control, badge là nhãn đọc nhanh.
- Test vẫn `hx-post` vào `#probe-{id}` full-width dưới footer card, không nhét
  trong ô bảng (kết quả dài `không lấy được danh sách model · …` từng làm hàng cao
  3 dòng).
- Base URL hiện đủ, wrap trong card; hành động gom về footer, `.button.tiny`.

### 6.3.3 Hộp thoại con "Models" — active model của provider (HYP-429/T2, HYP-431)

HYP-444 đưa nút **Models** ra **card provider** ở `/providers` (cùng hàng với Cấu hình / Quota,
cùng cỡ `btn-sm`; card chưa có row thì nút `disabled` kèm lý do, không phát request 404) và bỏ nút
này khỏi dialog cấu hình. Trên card, nút **Models**
(`data-focus-id="models-{slug}"`, `hx-get="/providers/{id}/active-models/dialog"`,
`hx-target="#provider-models-dialog"`, `hx-swap="outerHTML"`) **thay chính placeholder**
`<dialog id="provider-models-dialog">` rỗng ở **cấp trang** (cạnh `#provider-dialog`, `list.html`)
bằng fragment `providers/active_models.html`, rồi mở **`<dialog>` native thứ hai** đó bằng `showModal()` — nên nó
nằm trong top layer, bấm được bằng chuột thật (đã đo bằng browser:
`elementFromPoint` tại tâm hộp thoại trả về chính nó). Nút **Add** mở tiếp `<dialog>` thứ ba
(`#provider-model-form-dialog`) theo cùng cơ chế; `data-open-on-swap` trong `app.js`
là chỗ duy nhất gọi `showModal()` sau swap. Không có phần tử mount trung gian nào: mọi thao tác
(mở, add, toggle, gỡ) đều `outerHTML` vào `#provider-models-dialog`.

Cả hai dialog Models và Add dùng đúng khuôn modal của dialog cấu hình — `dialog.provider-dialog` →
`.modal-dialog` → `.modal-content` → `.modal-header` / `.modal-body` / `.modal-footer`, `<form>`
nằm **trong** `.modal-body`, nút submit ở `.modal-footer` (gắn bằng `form="provider-model-form"`).
Vỏ `<dialog>` lấy kích thước/khoảng cách ngoài từ block `dialog.provider-dialog` trong
`theme.css` — ngoại lệ **duy nhất** được ghi tên trong `scripts/ci/ui-gate.mjs` của luật
"theme.css chỉ có token": `<dialog>` của UA không có rule `width` nào, nên trước đây bảng model
làm hộp thoại nở quá viewport (lỗi layout HYP-444).

- Fragment là **thân hộp thoại**, không có `<html>`: `providers/active_models.html`
  (danh sách + empty state) và `providers/active_models_form.html` (form Add).
- Route: `GET|POST /providers/{id}/active-models/dialog`,
  `POST …/dialog/{model_id}/toggle`, `POST …/dialog/{model_id}/archive`. Chúng **dùng
  lại** hàm T1 của HYP-430 (`provider_active_models.rs`) và **không** đụng các route
  JSON `/providers/{id}/active-models…` — hai bề mặt, một nguồn dữ liệu (`provider_model`).
- Dropdown `upstream_model` lấy từ catalogue upstream `GET {base_url}/models`
  (`provider_models.rs`), **không** tạo bảng model thứ hai; model đã active bị `disabled`.
- **Không có dropdown dùng được** thì fragment hiện câu báo rõ lý do và thay dropdown bằng ô nhập tay
  `#active_model_upstream_manual` — admin không bị kẹt. Cả hai ca đều rơi vào nhánh này: upstream
  **không trả được** `/models` (timeout / 401 / không tới được), **và** upstream trả `200` mà
  `data: []` hoặc chỉ có model không dùng được cho chat (bị `supports_chat` loại hết) — không bao giờ
  vẽ `<select required>` rỗng (QA HYP-431 D1).
- Lỗi nghiệp vụ (trùng, rỗng, catalogue lỗi) trả **HTTP 200 + thông báo trong fragment**
  (giữ nguyên giá trị đã nhập, form mở lại); provider không tồn tại/đã archive vẫn 404,
  thiếu CSRF 403, mất session thì redirect `/login`.
- **Hành vi đã biết:** provider bị archive **khi dialog Models đang mở** ⇒ request kế tiếp trả `404`
  và htmx không swap câu trả lời khác 2xx, nên dialog đứng yên và **không** hiện thông báo (không phải
  500, không mất dữ liệu; operator đóng dialog rồi tải lại trang).
- Fragment **không** chứa key, ciphertext, `api_key` hay header xác thực (test
  `no_fragment_ever_carries_a_key_or_ciphertext`).

### 6.4 `GET|POST /providers/{id}` — `providers/form.html`
**Trường thật của form** (`providers/form.html`): Preset · Tên (slug) · Tên hiển thị · Base URL · Key upstream (+ ô "Xoá key") · Header phụ. Bật/tắt provider **không** ở form này — nằm ở `/providers`.

```
SỬA PROVIDER · deepseek (main)                     ← h1 + .lede
┌ banner warn  role=alert ──────────────────────────────────────────────────┐
│ Provider đang tắt nhưng còn 2 alias đang trỏ vào nó.                      │
└───────────────────────────────────────────────────────────────────────────┘

┌ fieldset: Preset ─────────────────────────────────────────────────────────┐
│ Preset [ custom ▾ ]                            [ Áp dụng preset ]         │
│ .hint: Chọn preset rồi bấm Áp dụng — form sẽ tải lại với giá trị mẫu.      │
└───────────────────────────────────────────────────────────────────────────┘
┌ fieldset: Nhận dạng ──────────────────────────────────────────────────────┐
│ Tên (slug)      [ deepseek-main        ]  .hint: dùng trong URL, không dấu │
│ Tên hiển thị    [ DeepSeek (main)      ]                                    │
└───────────────────────────────────────────────────────────────────────────┘
┌ fieldset: Kết nối ────────────────────────────────────────────────────────┐
│ Base URL  ⚠ [ https://api.deepseek.co                    ]                 │
│             error-text: base_url không phải URL hợp lệ.                    │
│ Key upstream [ ••••••••••••••  ]  .hint: 4 ký tự cuối đang lưu: …a91f      │
│               .hint: bỏ trống = giữ nguyên key hiện tại                    │
│               ☐ Xoá key upstream đang lưu                                  │
│ Header phụ  [ (mỗi dòng: Key: Value)                    ] textarea 3 dòng   │
└───────────────────────────────────────────────────────────────────────────┘
┌ fieldset ─────────────────────────────────────────────────────────────────┐
│                                          [ Huỷ ]  [ Lưu thay đổi ]        │
└───────────────────────────────────────────────────────────────────────────┘
```

Thay đổi:

1. `onchange` điều hướng (`providers/form.html:37`) → nút **"Áp dụng preset"** cạnh select. Đây là sửa lỗi tương tác: dùng ↑/↓ trong `<select>` hiện tại sẽ nhảy trang giữa lúc chọn và mất dữ liệu đã nhập, không hỏi.
2. Nút Lưu nằm **trong fieldset cuối**, không trôi sau mọi thứ; banner lỗi vẫn ở trên với `role="alert"` + link `#base_url`.
3. `.error-text` gắn bằng `aria-describedby` ngay dưới field lỗi (hiện tại lỗi nằm rời phía trên).
4. Key upstream: thêm `.hint` nói rõ đang lưu 4 ký tự cuối (`…a91f`) — hiện người dùng không biết key nào đang lưu.

#### 6.4.1 Panel **Model của upstream** (HYP-400, dưới card Upstream keys)

Chỉ có ở trang provider **đã tồn tại** (`is_new == false`) — provider chưa lưu thì chưa có `id` để gọi
`/models`. Panel **không** tự fetch khi mở trang (mỗi lần gọi là một request tới upstream, tối đa 10 s):

```
┌ card: Model của upstream ────────────────── .section-note: lấy từ /v1/models ┐
│ Context, output tối đa, giá in/out/cached và model nào đang free.           │
│ [ Lấy danh sách model ]   .hint: mỗi lần bấm là một request tới upstream   │
│ #provider-models  → (rỗng cho tới khi bấm)                                  │
└─────────────────────────────────────────────────────────────────────────────┘
```

`#provider-models` là **htmx target**; nút là `<a href="/providers/{id}/models">` + `hx-get` (cùng
endpoint), nên tắt JS thì trình duyệt chỉ hiện fragment — **không** có nhánh "chỉ dùng được khi có JS".
`#provider-models:empty { display: none }` giữ panel không vẽ hộp rỗng trước lần bấm đầu.

Nội dung fragment (dùng chung với §6.6) là bảng 7 cột từ **768px** trở lên, và **card 2 dòng** dưới 768px (CTO chốt trong luồng "Đo đơn vị"):

```
│ Model / Context / Output tối đa / Giá in / Giá out / Giá cached / Modality   │  ← >=768px
│ <button>vendor/model-a</button> Name  [free]                                 │
│ Context: 1 048 576 · Output tối đa: 943 718 · Giá in: 0 (0) · …            │  ← <768px
```

Lý do card ở mobile: bảng 7 cột ở 360px tràn ngang — đúng lỗi HYP-399 B1. Không có `min-width` cứng
nào trong fragment; mỗi ô là `overflow-wrap: anywhere`.

**Bẫy đã đo được (HYP-400):** grid/flex item mặc định `min-width: auto`, nên id `vendor/model:free` dài
kéo track rộng hơn container rồi `overflow-x: hidden` của `.model-rows` **cắt** cột cuối (31/50 dòng,
tới 70px); và vì `.model-pick` là `<button>` nên rule toàn cục `button { white-space: nowrap }` giữ id
trên một dòng không ngắt được (205px chữ trong ô 161px) — bẫy này chỉ còn ở form alias, nơi id vẫn là
`<button>`; ở panel `/providers/{id}` id là `<span class="model-pick is-static">` từ HYP-400 D2 nên
không còn chịu rule đó, nhưng `white-space: normal` vẫn đặt tường minh để hai mount không lệch. Sửa bằng `min-width: 0` cho mọi ô +
`white-space: normal` cho id/tên/ô số — **không** nới ngưỡng lên 1024px: đã ép thử bảng 7 cột ở
viewport 768px, 0 ô bị cắt, hàng cao nhất 67px. Hai bất biến này được chốt bằng test đọc CSS phục vụ
(`tests/provider_models.rs`), gỡ fix là test đỏ.

Dòng đầu của fragment: `hiển thị 50/472 model dùng được qua /chat/completions · trang 1/10` và toggle
`Chỉ model free` / `Bỏ lọc free` (link thật `?free=1`). Số đếm **luôn** nói rõ N/M — không cắt âm thầm
(472 model OpenRouter hôm 08/12/2026, 50 dòng/trang).

### 6.5 `GET /models` — `models/list.html`
Trường thật: Alias · Provider · Model upstream · Input / 1M · Cached / 1M · Output / 1M · Context · Trạng thái.

**Định dạng số ở bảng này là bất thường — đừng "cải thiện" nó.** `view::price_per_mtok` (`src/admin/view.rs:190`) trả `0.2` / `0.55` / `0.8` — **không** `$`, **không** dấu phẩy thập phân, **không** thin space; và `context_display()` (`src/admin/models.rs:89`) là `to_string()` thuần nên ra `65536`, không phải `65 536`. Test bám đúng chuỗi thô đó: `tests/models.rs:120-125` assert `contains("0.2")`, `contains("0.02")`, `contains("0.8")`, `contains("65536")`. Viết `$0,20` hay `65 536` là **đỏ test ngay**. Nếu muốn đẹp hơn thì thêm đơn vị ở `<th>` (`.th-unit` "USD/1M" và "token") — **không** đổi nội dung ô.

```
MODEL ALIAS                                                          [+ Thêm model alias]
9 alias · 7 đang phục vụ · 2 tắt

┌ bảng ──────────────────────────────────────────────────────────────────────────────────┐
│ ALIAS        PROVIDER   MODEL UPSTREAM   Input/1M  Cached/1M  Output/1M  Context  TT   │
│ ds-flash     deepseek   deepseek-chat    0.2       — (bằng     0.8       65536    phục │
│ · ···········································giá input)                    vụ   │
│ ds-pro       deepseek   deepseek-v4-pro  0.55      0.14       2.19      64000    phục │
│                                                                                  vụ   │
└───────────────────────────────────────────────────────────────────────────────────────┘
```

- Nhãn cột có `.th-unit` (`/1M token`, `USD`) ở dòng phụ 11px — hết cảnh `Input / 1M` chen trong 1 dòng.
- Trạng thái: `phục vụ` (`.badge.ok`) / `tắt` (`.badge.neutral`). Chuỗi `phục vụ` **là chuỗi test** — không đổi thành `bật`.
- Bỏ `hint` lặp dưới từng ô giá (đã có `.th-unit`).
- Ô Cached **không** được rút gọn thành `—`: giá trị thật là `— (bằng giá input)` (`src/admin/models.rs:75`), và `0 (miễn phí)` khi giá cached = 0 (`:76`). Cả hai là chuỗi test (`tests/models.rs:166,170`). Nếu thấy dài, cho phép xuống 2 dòng trong ô — **không** đổi chữ.

**Trạng thái rỗng** — màn đầu tiên của người vừa cài, hiện là ngõ cụt một câu:

```
┌ .empty ───────────────────────────────────────────────────────────────────────────────┐
│ Chưa có model alias nào.                                                              │
│ Client chỉ gọi được alias, không gọi thẳng model upstream. Để có alias đầu tiên:       │
│  1. Thêm một provider và dán key upstream.                            → /providers/new  │
│  2. Ở provider đó bấm "Test kết nối" để xem danh sách model lấy được.                  │
│  3. Quay lại đây, thêm alias trỏ tới một model trong danh sách đó.                     │
│ [ + Thêm model alias ]                                                                │
└───────────────────────────────────────────────────────────────────────────────────────┘
```

### 6.6 `GET|POST /models/{id}` — `models/form.html`
**Trường thật**: Alias · Provider (select) · Model upstream (+ nút "Lấy model gợi ý từ provider" → `#model-suggestions`) · Context window · Input · Input cached · Output (3 ô micro-USD). Không có ô "bật" — bật/tắt nằm ở `/models`.

```
THÊM MODEL ALIAS

┌ fieldset: Ánh xạ ──────────────────────────────────────────────────────────┐
│ Alias          [ ds-flash          ]  .hint: client gửi trong field model  │
│ Provider       [ deepseek (main) ▾ ]                                       │
│ Model upstream [ deepseek-chat                              ]              │
│   [ Lấy model gợi ý từ provider ]                                          │
│   #model-suggestions  →  ┌ hiển thị 50/472 model · [Chỉ model free] ──┐  │
│                          │ MODEL         CONTEXT  OUTPUT   GIÁ IN  …  │  │
│                          │ deepseek-chat 65 536   8 192    200 000 …  │  │
│                          │ vendor/model-x  1 048 576  943 718  0 (0) … │  │
│                          └ [‹ Trước] trang 1/10 [Sau ›] ───────────────┘  │
│ Context window [ 65536 ]  .hint: để trống = không khai báo                 │
└────────────────────────────────────────────────────────────────────────────┘
┌ fieldset: Giá (micro-USD / 1M token) ──────────────────────────────────────┐
│                    INPUT        INPUT CACHED     OUTPUT                    │
│ micro-USD          [ 200000 ]   [ (trống)     ]  [ 800000 ]                │
│ ≈ USD              $0,20        theo giá input   $0,80                     │
│ .hint: 1 USD = 1.000.000 micro-USD · cached trống = tính theo giá input    │
└────────────────────────────────────────────────────────────────────────────┘
┌ fieldset ──────────────────────────────────────────────────────────────────┐
│                                          [ Huỷ ]  [ Lưu model alias ]     │
└────────────────────────────────────────────────────────────────────────────┘
```

- Dòng **"≈ USD"** là echo chỉ đọc (không phải input) ⇒ hết lỗi gõ sai bậc 1.000×. Cần helper format trong `src/admin/view.rs` (trong phạm vi cho phép).
- `#model-suggestions` là **target htmx** — id này phải giữ (nút trong `models/form.html` gọi `/providers/{id}/models`). Nội dung là **cùng fragment** với panel ở `/providers/{id}` (§6.4.1): bảng 7 cột / card 2 dòng, toggle `?free=1` lọc server-side, pager `?page=N` 50 dòng/trang, dòng đếm `hiển thị N/M`.
- Contract cũ vẫn giữ: `data-model-count` trên phần tử gốc của fragment (test cũ bám), chuỗi `không lấy được danh sách model · …` khi lỗi, `data-result="ok|unauthorized|unreachable|timeout"`, và **không** rò key. `data-model-count` nay là số model **sau** lọc free (bằng `data-model-total` khi không lọc); số dòng in ra ở trang hiện tại là `data-model-page-rows`.
- `.model-hints` (chip tên model) **không còn được sinh**: `render_model_suggestions` trong Rust đã xoá, markup nay đến từ `src/templates/providers/models.html` — trả món nợ "HTML dựng bằng `format!`" ở đầu tài liệu này.
- Không thêm `<script>` mới: nút điền model dùng `onclick` một dòng trên `data-model` (pattern cũ); toggle và pager là `<a href>` thật nên vẫn dùng được khi tắt JS.
- **Nút điền model chỉ tồn tại nơi có ô để điền** (CTO D2): form alias gọi `/providers/{id}/models?pick=1` ⇒ `id` là `<button class="model-pick">`; panel ở `/providers/{id}` gọi **không** kèm `pick` ⇒ `id` là `<span class="model-pick is-static">`. Trước đây cả hai in `<button>` với `onclick` tìm `#upstream_model`, nên ở panel — màn chính của AC-1 — nút có tooltip "Điền model này vào ô Model upstream", con trỏ pointer và tab stop nhưng bấm **không làm gì**. `.is-static` bỏ cursor pointer, hover và underline.
- Giữ nguyên chữ lỗi `{field} vượt mức tối đa {MAX} micro-USD / 1M token (1.000 USD).` — sinh ở `src/admin/models.rs:213` và `:238`. Assert thật nằm ở **`tests/quota.rs:600`**, không phải `tests/models.rs` (bản trước của spec dẫn sai — CTO MAJOR-4). Giữ cả hai chuỗi `— (bằng giá input)`, `0 (miễn phí)` ở bảng list (`tests/models.rs:166,170`).

### 6.7 `GET /keys` — `keys/list.html`
Cột thật: Nhãn · Key (công khai) · Kỳ / hạn mức · Đã dùng · Request · Rate limit · Hạn dùng · Lần dùng cuối · Trạng thái · (hành động).

```
CLIENT KEY                                                                      [+ Tạo client key]
7 key · 6 còn hiệu lực · 1 gần hạn mức · 1 vượt hạn mức

┌──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┐
│ KEY          │ KỲ / HẠN MỨC          │ ĐÃ DÙNG          │ REQUEST │ RATE LIMIT     │ HẠN DÙNG              │ TRẠNG THÁI   │ HÀNH ĐỘNG        │
├──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┤
│ laptop       │ Tháng · 10.000000 USD │ 41% · 4.104220   │ 318     │ 60 req/phút    │ 2027-03-01 00:00 UTC  │ hoạt động    │ Rotate · Thu hồi │
│  · sk-lr-4f9a…a91f · dùng 5 phút trước                                                                                                       │
│ n8n-prod     │ Tháng · 5.000000 USD  │ 84% · 4.204100   │ 204     │ 60 req/phút    │ 2027-03-01 00:00 UTC  │ gần hạn mức  │ Rotate · Thu hồi │
│  · sk-lr-b71c…7c02 · dùng 2 giờ trước · cảnh báo ở 80%                                                                                       │
│ ci-eval      │ Ngày · 1.000000 USD   │ 100% · 1.000000  │ 121     │ 30 req/phút    │ 2026-12-20 00:00 UTC  │ vượt hạn mức │ Rotate · Thu hồi │
│  · sk-lr-2d5e…11de · dùng 18 giây trước                                                                                                      │
│ scratch      │ Ngày · 0.500000 USD   │ 4% · 0.021240    │ 22      │ không giới hạn │ — · đã thu hồi        │ đã thu hồi   │ —                │
│  · sk-lr-55aa…91f0 · dùng 9 ngày trước                                                                                                       │
└──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┘
```

- `KỲ / HẠN MỨC` = `Period::label()` (`Ngày`/`Tháng`, `src/quota/mod.rs:48`) + `quota_display()` = `{micro_usd(limit)} USD` → **`5.000000 USD`**, không phải `5 USD` (`client_keys.rs:403` assert đúng 6 chữ số thập phân). `RATE LIMIT` = `rpm_display()` → **`60 req/phút`** (`client_keys.rs:404`) hoặc `không giới hạn`.
- `DÙNG` = `<progress class="quota-bar">` + `%` + `used_display()` (cũng 6 chữ số). Dữ liệu `used_percent` / `used_micro_usd` **đã có sẵn** ⇒ **không thêm query**. Không đặt hạn mức ⇒ `—` + chữ "không giới hạn", **không render thanh**.
- Màu thanh: dưới ngưỡng cảnh báo ⇒ mặc định; từ ngưỡng cảnh báo đến `< 100` ⇒ `.warn`; **`used_percent() >= 100` ⇒ `.danger`**.
- Gộp 2 cột cũ (`Key (công khai)`, `Lần dùng cuối`) vào `.cell-sub` dưới nhãn ⇒ 10 → **8 cột**, đúng 8 `<th>` của prototype: KEY · KỲ / HẠN MỨC · ĐÃ DÙNG · REQUEST · RATE LIMIT · HẠN DÙNG · TRẠNG THÁI · (HÀNH ĐỘNG, `<span class="sr-only">`). `Rate limit` ở lại vì hay phải so sánh.
- `TRẠNG THÁI` — **4 nhãn, đúng chữ đang render**: `hoạt động` (`.badge.ok`) / `gần hạn mức` (`.badge.warn`) / **`vượt hạn mức` (`.badge.danger`)** / `đã thu hồi`, `hết hạn` (`.badge` neutral). Ngưỡng tách `gần` và `vượt` là **`used_percent() >= 100`** — **CTO đã duyệt ở §12.1.1**. **`hết hạn` không dùng `danger`** — nó là chuyện bình thường; `danger` để dành cho key đã bị chặn thật hoặc hành động thu hồi.
- Thu hồi/Rotate: **Q2 = B đã chốt — giữ nguyên `onsubmit="return confirm()"`, KHÔNG có `<dialog>`**. Nội dung confirm phải nói rõ hậu quả: "Client đang dùng key này sẽ nhận 401 ngay."
- **Không** hiện plaintext hay hash — test `client_keys.rs:105-109` assert điều này; ô Key chỉ có `public_id()`.

### 6.8 `GET|POST /keys/{id}` — `keys/form.html`
**Trường thật**: Nhãn · Kỳ hạn mức (select: ngày/tuần/tháng) · Hạn mức (micro-USD) · Ngưỡng cảnh báo (%) · Giới hạn request/phút · Hạn dùng (UTC).

```
TẠO CLIENT KEY

┌ fieldset: Nhận dạng ───────────────────────────────────────────────────────┐
│ Nhãn [ laptop ]   .hint: để bạn nhận ra key trong usage log (≤80 ký tự)    │
└────────────────────────────────────────────────────────────────────────────┘
┌ fieldset: Hạn mức ─────────────────────────────────────────────────────────┐
│ Hạn mức (micro-USD) [ 5000000 ]   ≈ $5,00                                  │
│   .hint: 1 USD = 1.000.000 micro-USD · để trống = không giới hạn            │
│ Kỳ hạn mức [ ngày ▾ ]        ← <option value="day" selected> giữ nguyên     │
│ Ngưỡng cảnh báo (%) [ 80 ]   .hint: vượt ngưỡng thì response có header      │
│                                    x-quota-warning, request vẫn được phục vụ│
│ Giới hạn request/phút [ 60 ] .hint: để trống = không giới hạn               │
│ Hạn dùng (UTC) [ 2026-12-31 ] .hint: để trống = không hết hạn               │
└────────────────────────────────────────────────────────────────────────────┘
┌ fieldset ──────────────────────────────────────────────────────────────────┐
│                                               [ Huỷ ]  [ Tạo key ]        │
└────────────────────────────────────────────────────────────────────────────┘
```

- `.input-suffix` (echo `≈ $5,00`) dưới ô micro-USD — chống sai bậc 1.000×.
- `<option value="day" selected>` **khớp nguyên chuỗi** với test (`client_keys.rs:410`): không thêm class/attr vào `<option>`, đúng một dấu cách trước `selected`.
- Trang sửa một key đã thu hồi: `.banner warn` "Key này đã bị thu hồi." (test bám `đã bị thu hồi`).

### 6.9 `GET /keys/{id}?created=1` — `keys/reveal.html`

**Màn quan trọng nhất của luồng key** — hiện tại là màn yếu nhất.

```
┌ banner ok role=status ─────────────────────────────────────────────────────┐
│ Đã tạo client key "laptop".                                               │
│ Đây là lần duy nhất key hiện đầy đủ — router chỉ lưu hash (argon2).       │
└───────────────────────────────────────────────────────────────────────────┘

┌ .secret-once ─────────────────────────────────────────────────────────────┐
│  ┌──────────────────────────────────────────────────────────────────────┐ │
│  │ sk-lr-4f9a2c7e1b8d_…(62 ký tự)…4y                                    │ │
│  └──────────────────────────────────────────────────────────────────────┘ │
│  ↑ <input readonly> --fs-13, chọn được toàn bộ key                        │
└───────────────────────────────────────────────────────────────────────────┘

Dùng trong client:
┌ .code-block ──────────────────────────────────────────────────────────────┐
│ export OPENAI_API_KEY=sk-8f2c…                                            │
│ export OPENAI_BASE_URL=http://10.42.0.33:8080/v1                          │
└───────────────────────────────────────────────────────────────────────────┘

Ghi chú này sẽ không hiện lại.  [ Tôi đã lưu key ]  ← nút chính, về /keys
```

**Secret PHẢI vẫn là `<input readonly>`.** Bản trước của spec đề nghị đổi sang `<code class="secret-once">` — đó là lỗi nặng nhất của bản trước (CTO MAJOR-1): `tests/common/mod.rs:711::input_value_by_id` là tìm-chuỗi `id="plaintext-key"` → `value="…"`, không phải HTML parser. `<code>` không có attribute `value` ⇒ helper trả `None` ⇒ `.expect("the reveal page carries the plaintext exactly once")` panic trong `create_key()`, và `create_key()` được gọi ở **55 chỗ** trên 6 file test. Đổi như bản trước là hỏng 55 test, không phải 1. Hợp đồng đầy đủ ở §9.1.

Vậy "đẹp hơn" phải đạt **mà không** đổi phần tử:

- `<input id="plaintext-key" … value="{{ plaintext }}" readonly>` giữ **nguyên** thứ tự `id` trước, `value` sau, cùng một tag. Chỉ được: đổi `class`, thêm attribute **sau** `value`, và bọc ngoài bằng `<div class="secret-once">`.
- `.secret-once` giờ là **wrapper**: nền `--paper-2`, viền trái 3px `--warn`, **padding `--sp-3` (12px)** — đúng bằng `.secret-once` trong `prototype.css`, không phải `--sp-4` như bản trước của spec ghi; bên trong `input` được style `border:0; background:transparent; font-family:var(--mono); font-size:var(--fs-13); width:100%; user-select:all`. Nhìn như một khối thông báo chứ không như form field, nhưng DOM vẫn là input.
- Hiển thị: input **hiện đủ** secret (không cắt bớt) — cắt bớt là mất key. Key là **62 ký tự** (`src/client_key.rs:7`).
- **`<input>` KHÔNG xuống dòng — đừng viết spec như thể nó làm được.** `overflow-wrap:anywhere` và `word-break:break-all` (khai báo trong `prototype.css` cho cả `.secret-once` lẫn `input` bên trong) **không áp dụng cho form control**; đây là giới hạn của `<input>`, không phải lỗi CSS. Đo trong Chromium thật với key đúng 62 ký tự (text width 500px):

  | Bề rộng | `clientWidth` của input | Chiều cao | Kết quả |
  |---|---|---|---|
  | 1440 / 1024 / 768 | 1282 / 964 / 708 | **19,5px** | hiện **trọn** key, không cuộn |
  | 480 / 390 | 420 / 330 | **19,5px** | **cuộn ngang** trong ô, không xuống dòng |

  Chiều cao đứng yên 19,5px ở mọi bề rộng là bằng chứng không có wrap. Hành vi này đủ dùng: `user-select: all` để Ctrl/Cmd+A chọn trọn key (đo được `selLen = 62`), rồi Ctrl/Cmd+C.
- **QA: KHÔNG test "key tự xuống dòng".** `<input>` không làm được điều đó; test đó sẽ đỏ vô căn cứ và đổ lỗi sai cho Engineer. Thứ QA nên test: ở 390px input **cuộn được**, và `setSelectionRange(0, key.length)` chọn đủ 62 ký tự.
- Nút "Sao chép": **CTO-Q2** đã chốt **B — không thêm JS**. Nên không có nút; thay bằng `.hint` "Bấm vào ô rồi Ctrl/Cmd+C". Một nút `disabled` còn tệ hơn không có nút.
- `.code-block` chứa `.env` snippet: **không** chứa secret trong text của tài liệu/test, chỉ render từ biến template.
- Tuyệt đối **không** đặt chuỗi `id="plaintext-key"` ở bất kỳ đâu khác trong trang (comment HTML, `<code>`, `aria-describedby`) — helper khớp chuỗi **đầu tiên** và sẽ đọc `value="` của tag khác. Prototype S09 có ghi chú tại chỗ đúng vì lý do này.

### 6.10 `GET /usage` — `usage/list.html`

Trang tra cứu. **Đây là nơi mật độ là yêu cầu**, nên thay đổi không phải "làm thoáng" mà là **làm có thứ tự**.

```
USAGE
12 480 request · tổng $48,1029 · 30 ngày lưu       ← .summary

┌ .filters  (khối --paper-2, viền trên+dưới, KHÔNG phải card) ───────────────┐
│ Từ ngày [ 17/11 ]  Đến ngày [ 03/12 ]  Key [ tất cả ▾ ]  Alias [ tất cả ▾ ]│
│ Status [ tất cả ▾ ]  ☐ Chỉ request thiếu usage                            │
│                                              [ Xoá bộ lọc ] [ Lọc ]        │
└───────────────────────────────────────────────────────────────────────────┘

┌ .table-scroll  role=region aria-label  tabindex=0  max-height 70vh ────────┐
│ THỜI ĐIỂM        KEY    ALIAS     PROVIDER   MODEL UPSTREAM    KẾT QUẢ       │
│                                                              LATENCY     TTFT  │
├───────────────────────────────────────────────────────────────────────────┤
│ 03/12 13:58      laptop ds-flash  deepseek   deepseek-chat SSE              │
│                              200 ok            1 412 ms  296 ms             │
│ 03/12 13:52 ⚠    laptop ds-flash  deepseek   deepseek-chat                  │
│                              502 upstream_error 30 001 ms  —  ← .row-error  │
│ 03/12 13:39      laptop ds-flash  deepseek   deepseek-chat SSE              │
│                              200 ok · thiếu usage  2 208 ms  711 ms         │
└───────────────────────────────────────────────────────────────────────────┘
trang 1 · 100 dòng/trang      [ Về đầu ]  [ Trang tiếp → ]
```

- **8 cột** (HYP-491): `THỜI ĐIỂM · KEY · ALIAS · PROVIDER · MODEL UPSTREAM · KẾT QUẢ · LATENCY · TTFT`, đúng thứ tự đó. `colspan` của hàng sentinel/kết thúc là **8**.
- `KẾT QUẢ` gộp `Status` + `Outcome` thành một ô (mã HTTP + badge). Đây là cặp luôn đọc cùng nhau.
- **Mọi thông tin khác nằm trong dialog chi tiết của dòng** (`GET /usage/{request_id}/dialog`, §6.10.1): token Prompt/Completion/Cached, `cost_micro_usd` nội bộ, chi phí upstream báo đã trừ + list price + nguồn billing, hạn mức request này, Request ID, số lần thử + bảng các lần thử thất bại, ghi chú thiếu usage.
- Chi phí nội bộ trong dialog canh phải, mono, 6 chữ số thập phân (test assert `1.234567`, `3.000000`).
- `.row-error`: viền trái 3px `--danger` + nền `--danger-tint` rất nhạt (không tô đỏ chữ).
- Hàng `ok` im lặng; chỉ 2 badge có nghĩa: `ok`, `thiếu usage` (warn), `upstream_error` (danger). Badge `ok` **vẫn phải render** (test `>ok<`).
- `data-request-id` giữ trên `<tr>` (test).
- Latency/TTFT: render `1 412 ms` (thin space), `900 ms` khi đúng 900 — test assert `"900 ms"`.
- Head sticky: `thead th { position: sticky; top: 0 }` trong `.table-scroll` (đã kiểm: dính đúng ở `scrollTop` bất kỳ).
- Kết quả rỗng: 2 trạng thái khác nhau (§5.2). Test assert cả 2 chuỗi.
- **Không** render bất kỳ header `Authorization`/`Bearer` nào trên trang này (test `dashboard_usage.rs:1407` assert `!body.contains("Bearer ")`).
- Nút `Export CSV` (`/usage/export.csv`, route có thật) nằm trong `.toolbar` cạnh `h1`; nó phải **mang theo bộ lọc hiện tại** (query string), và phải là `<a>` chứ không phải `<button>` trong form lọc (tránh submit nhầm).

### 6.11 `GET|POST /settings` — `settings/form.html`
**Trường thật**: Tên hiển thị (site name) · Ngưỡng cảnh báo quota mặc định (%) · Giữ usage log bao nhiêu ngày.

```
CÀI ĐẶT

┌ fieldset: Router ──────────────────────────────────────────────────────────┐
│ Tên hiển thị (site name) [ Router nội bộ ]                                 │
│ .hint: hiện ở tiêu đề tab và thanh trên của dashboard                      │
└────────────────────────────────────────────────────────────────────────────┘
┌ fieldset: Quota & lưu trữ ─────────────────────────────────────────────────┐
│ Ngưỡng cảnh báo quota mặc định (%) [ 80 ]                                  │
│   .hint: dùng cho key không đặt ngưỡng riêng; key đặt riêng thì lấy ngưỡng  │
│          nhỏ hơn. Vượt ngưỡng: response có header x-quota-warning,          │
│          request vẫn được phục vụ.                                         │
│ Giữ usage log bao nhiêu ngày [ 30 ]                                        │
│   .hint: job dọn chạy trong tiến trình, mỗi ngày một lần, xoá theo lô       │
│          5.000 dòng; không đụng quota_window.                              │
└────────────────────────────────────────────────────────────────────────────┘
┌ fieldset ──────────────────────────────────────────────────────────────────┐
│                                     [ Hoàn tác ]  [ Lưu cài đặt ]         │
└────────────────────────────────────────────────────────────────────────────┘

JOB NỀN  (chỉ đọc — không có nút Lưu)          ← nền --paper-2, không viền, không nút
┌ .dl ───────────────────────────────────────────────────────────────────────┐
│ Dọn phiên admin hết hạn   Mỗi 15 phút, xoá admin_session quá expires_at.    │
│ Dọn usage log             Mỗi ngày (UTC), xoá usage_log cũ hơn 30 ngày.    │
│ Không cần cron            Cả hai chạy trong chính tiến trình router.        │
└────────────────────────────────────────────────────────────────────────────┘
```

Điểm chính: **tách rõ phần sửa được và phần chỉ đọc**. Hiện tại cả hai cùng một `.card` có viền ⇒ người dùng đi tìm nút Lưu ở khối không thể có nút Lưu.

Bắt buộc giữ: `Router nội bộ` (giá trị), `Số ngày lưu usage` / `Giữ usage log bao nhiêu ngày`, `1–100` (en dash U+2013, không phải hyphen).

**Lưu ý cho Engineer**: form này đã có `.error-text` + `role="alert"` đúng chuẩn — đừng "cải tiến" thành banner đầu trang. Chỉ cần thêm `aria-invalid` + `aria-describedby` khi có lỗi.

### 6.12 `GET /sessions` — `sessions/list.html`

```
PHIÊN ĐĂNG NHẬP
2 phiên đang mở

┌ bảng ──────────────────────────────────────────────────────────────────────┐
│ TÀI KHOẢN            THIẾT BỊ    IP        ĐĂNG NHẬP  DÙNG GẦN NHẤT  HẠN │
│ mao@local · owner · phiên này  10.42.0.1  03/12 08:12  5 phút trước  14:12│
│   Chrome 131 / macOS ··················  [ Thu hồi ]                       │
│ mao@local · owner          10.42.0.7  02/12 21:04  1 ngày trước  09:04    │
│   Safari 18 / iOS ·····················  [ Thu hồi ]                       │
└───────────────────────────────────────────────────────────────────────────┘
```

- Gộp `tài khoản + role + phiên này` vào 1 ô (badge `accent` cho `phiên này` **kèm chữ**, không chỉ màu).
- User agent xuống `.cell-sub` với `max-width` + `overflow-wrap` — không kéo bảng rộng.
- Phiên hiện tại: nút Thu hồi **disabled** + `.hint` "Đây là phiên bạn đang dùng."

### 6.13 `error.html` — mọi lỗi render

```
┌──────────────────────────── canvas ───────────────────────────────────────┐
│ llm-router · admin                             ← brand, 12px, --ink-3     │
│                                                                           │
│ 403                                 ← .stat-value 40px (--fs-40), --ink-3  │
│ Không có quyền vào trang này        ← h1 24px (--fs-24)                  │
│ Tài khoản mao@local cần quyền owner.                                      │
│                                                                           │
│ [ Về tổng quan ]                  ← GET, không cần CSRF                │
└───────────────────────────────────────────────────────────────────────────┘
```

**Chốt: standalone, không extend `base.html`** (CTO-Q4 = A).

Lý do loại phương án extend: `base.html` render form logout và đọc `base.csrf`; `ErrorTemplate` vì thế sẽ cần một session hợp lệ để render trang lỗi. Chính trường hợp hay gặp nhất — 401 khi chưa đăng nhập, hoặc session hết hạn — lại là lúc **không có** CSRF, nên render trang lỗi có thể panic/500. Một trang lỗi không được phép hỏng vì lỗi.

Vậy `error.html` giữ standalone, và thêm đúng 3 thứ:

1. `<meta name="referrer" content="same-origin">` trong `<head>` (hiện thiếu).
2. Brand `llm-router · admin` — 12px, `--ink-3`, góc trên trái. Người dùng phải biết mình vẫn đang ở đúng app.
3. Một link `<a href="/">Về tổng quan</a>` dạng `.button link` — **không** phải `<form>` POST, vì `/` là GET và không cần CSRF.

Không cần `[ Đăng xuất ]` trên trang lỗi: nếu session còn thì topbar đã có; nếu session mất thì bấm cũng chỉ ra 401 lần nữa.

### 6.14 `S15` — component inventory (chỉ trong prototype)

Không phải màn thật. Một trang liệt kê **mọi component × mọi trạng thái** để CTO/QA đối chiếu và để Engineer copy markup. Nằm trong `design/prototype/index.html`, khối `[data-screen="components"]`.

---

## 7. Responsive

Breakpoint: **1200 / 1024 / 768 / 480**. Hiện tại chỉ có 768/480 ⇒ khoảng 769–1024 (laptop 13" ở scale 125%) không được xử lý, là chỗ `.dl` và bảng vỡ.

| Vùng | ≥1200 | 1024–1199 | 768–1023 | ≤767 | ≤479 |
|---|---|---|---|---|---|
| `.topbar` | 1 dòng: brand · nav · meta · logout | nav co, meta giữ | 2 dòng: nav xuống dòng riêng, cuộn ngang | 2 dòng, ẩn `.who` | 1 nút menu? **Không** — giữ nav cuộn ngang, không thêm JS |
| `main` | 1400px | 100% − 32px | 100% − 24px | 100% − 24px | 100% − 20px |
| `.stat-strip` | 4 cột | 4 cột | 2 cột | 2 cột | 1 cột (số chính `--fs-40` 40px → 30px) |
| `.grid-2` / `.grid-3` | 2 / 3 cột | 2 / 2 cột | 1 cột | 1 cột | 1 cột |
| `.provider-grid` (§6.3) | 4 cột | 3 cột | 2 cột | 1 cột | 1 cột |
| Bảng | đủ cột | đủ cột | cuộn ngang trong `.table-scroll` | cuộn ngang | cuộn ngang + cột đầu sticky; bảng nào có dòng phụ dài ở cột đầu thì thêm `.table-sub-wrap` ⇒ `min-width: 190px` cho tới 768px (§7.1) |
| `h1` | 24px | 24px | 24px | 24px | 21px (`--fs-24`) |
| `.dl` | 2 cột (nếu container ≥520px) | 2 cột | 1 cột | 1 cột | 1 cột |
| `.filters` | 1 hàng 5 ô | 2 hàng | 2 hàng | 1 cột | 1 cột, nút full-width |
| `.quota-bar` | 160px | 160px | 120px | 100% | 100% |
| Nút trong bảng | inline | inline | inline | xuống dòng (`.cell-actions`) | full-width, xếp dọc |

### 7.1 Cột đầu bảng ở ≤768px — `.table-sub-wrap { min-width: 190px }`

`table-sticky-first` giữ cột đầu dính khi cuộn ngang, nhưng `table-layout: auto` **không** cho cột đó bề ngang tối thiểu: ở viewport 390px cột đầu của **bảng client key** bị ép còn **70px**, nên `.cell-sub` (`sk-lr-4f9a…a91f · dùng 5 phút trước`, font mono) xuống **6 dòng** (có hàng 7), hàng cao **160px**. Không mất dữ liệu — bảng vẫn cuộn ngang, trang không tràn — nhưng đọc rất mệt.

Cách sửa là **một class quang minh**, không phải selector "thông minh":

```css
@media (max-width: 768px) {
  .table-sub-wrap td:first-child { min-width: 190px; }
}
```

`<table class="table-sticky-first table-sub-wrap">` — **chỉ bảng client key** mang class này, vì chỉ nó có dòng phụ dài ở cột đầu. Không dùng `:has()`: đã thử và nó kéo cả **sessions** rộng thêm 38px trong khi sessions vốn đã 1 dòng ⇒ thêm cuộn ngang mà **không sửa gì**. Class tường minh cũng không phụ thuộc phiên bản trình duyệt.

**Vì sao dừng ở 768px** (CTO chốt). Ở ≤768px bảng này **vốn đã cuộn ngang**, nên floor không tạo ra loại cuộn mới mà chỉ đổi 6 dòng → 2 dòng. Từ **798px** trở lên bảng **vừa**, nên floor sẽ **đẻ ra** cuộn ngang để đổi lấy nothing ⇒ không áp. Đo thật, `.table-wrap` (`clientWidth` khung vs `scrollWidth` nội dung):

| Viewport | khung | nội dung (không floor) | đã cuộn sẵn? | có floor | phát sinh cuộn mới? |
|---|---|---|---|---|---|
| 390 | 356 | 722 | có, 366px | 842 | không |
| 480 | **446** | **722** | **có, 276px** | 842 | không |
| 600 | 566 | 764 | có, 198px | 884 | không |
| 767 | 733 | 764 | có, 31px | 884 | không |
| **768** | **734** | **764** | **có, 30px** | 884 | không |
| **769** | **735** | **764** | có, 29px | *884 (không áp)* | — rule dừng ở 768 |
| 790 | 756 | 764 | có, 8px | *884 (không áp)* | — rule dừng ở 768 |
| 797 | 763 | 764 | có, 1px | *884 (không áp)* | — rule dừng ở 768 |
| **798** | **764** | **764** | **không — vừa (0px)** | *884 nếu áp* | **có, +18px** ⇒ không áp |
| **800** | **766** | **766** | **không — vừa** | *884 nếu áp* | **có, +18px** ⇒ không áp |
| 900 | **866** | **866** | **không — vừa** | *884 nếu áp* | **có, +18px** ⇒ không áp |
| 1024 | 990 | 990 | không | 990 (áp cũng không đổi cuộn) | không |

Dải **769–797** là vùng hẹp **còn tràn** (769: 29px; 780: 18px; 790: 8px; 796: 2px; 797: 1px). Từ **798px** bảng vừa (798: 764/764; 799: 765/765; 800: 766/766; 1024: 990/990; 1440: 1350/1350) — **không** phải "900px là mốc duy nhất" như bản trước viết sai. Ở dải vừa, ép `min-width: 190px` đẩy nội dung lên **884** ⇒ **+18px cuộn ngang** để đổi lấy nothing, nên **không** áp.

**Dải chấp nhận (CTO chốt, ghi rõ để QA không bắt lỗi):**

| Dải viewport | Bảng | `.cell-sub` cột đầu | Tên key (`.cell-primary`) | Hàng | Trạng thái |
|---|---|---|---|---|---|
| ≤768 | cuộn ngang | 2 dòng | 1 dòng | **90–129px** | đã sửa bằng floor |
| **769–831** | cuộn 1–29px (769–797) / vừa (798–831) | **6–7 dòng** | **2 dòng** | **159–182px** | lỗi cũ còn lại, **CTO chấp nhận** |
| **832–880** | vừa | 6 → 3 dòng | 1 dòng | **160 → 123px** | chấp nhận |
| 900+ | vừa | 3 → 1 dòng | 1 dòng | **111 → 66px** | bình thường |

**Trần hàng 182px — thủ phạm là `.cell-primary`, không phải `.cell-sub`:** ở 769–831px cột đầu chỉ rộng **70–84px**, nên `n8n-prod` (8 ký tự, `design/prototype/index.html:783`) **tự xuống 2 dòng** (`.cell-sub` lúc đó đã 6–7 dòng, cộng thêm 1 dòng của tên ⇒ hàng 182px thay vì 160px). Từ **832px** cột đầu đạt 85px thì tên vừa 1 dòng, hàng về **160px**. Đo từng px: 831 → tên 2 dòng / hàng 182px; **832 → tên 1 dòng / hàng 160px**.

QA **không** assert số dòng `.cell-sub` trong dải 769–880px, **không** coi hàng cao **182px** ở dải 769–831px là lỗi (đó là tên key xuống 2 dòng, không phải `.cell-sub`), và **không** coi hàng cao 160px ở dải 832–880px là lỗi. Mọi số trong ba bảng trên đo ở Chromium thật bằng `Emulation.setDeviceMetricsOverride` (Playwright không set được viewport <800px bằng cách thường), đọc **cả 5 hàng** của bảng key chứ không chỉ hàng đầu.

**CTO đã quyết: không** thêm `min-width` cho cột đầu ở dải 769–831px để ép tên về 1 dòng — ở 769–797 bảng vốn đã cuộn nên ép chỉ tăng cuộn mà không sửa gì; ở 798–831 bảng đang vừa (764/764) nên floor sẽ **đẻ ra** cuộn ngang, đúng lý do bác floor quá 768px. Tên key xuống 2 dòng ở cột 70px là chấp nhận được; điều bắt buộc là **ghi đúng số** để QA không bắt oan.

Đo ở **viewport 390px thật** (`Emulation.setDeviceMetricsOverride`, không ép `width` phần tử), `.table-wrap` clientWidth = **356px**:

| `min-width` cột đầu | cột đầu | `.cell-sub` | hàng | `.table-scroll` scrollWidth |
|---|---|---|---|---|
| không đặt | **70px** | **6 dòng** (max 7) | 160px | 722px |
| 180px | 180px | 2 dòng | 129px | 832px |
| **190px (đang dùng)** | **190px** | **2 dòng** | **129px** | **842px** |
| 200px | 200px | 2 dòng | 129px | 852px |

Hàng "không đặt" khớp **đúng** số CTO đo độc lập (70px, 6 dòng, 160px, `scrollWidth` 722) ⇒ phép đo tái lập được. 180px là ngưỡng **tối thiểu** đã đạt 2 dòng; chọn **190px** để có 10px dự phòng vì `.cell-sub` là dữ liệu thật (`dùng 12 phút trước`, `chưa dùng lần nào`) — đã đo cả 4 chuỗi ở 180/190/200, tất cả **2 dòng**. **Trang không tràn ngang ở mọi mốc** (`documentElement.scrollWidth` = `innerWidth`).

Bốn bảng `table-sticky-first` ở 390px sau khi sửa — **không bảng nào khác đổi**:

| Bảng | cột đầu | dòng phụ | `.table-scroll` | |
|---|---|---|---|---|
| **keys** (có `.table-sub-wrap`) | 70 → **190px** | 6-7 → **2 dòng** | 722 → **842px** | mục tiêu |
| usage log | **79px** | không có | **885px** | không đổi — khớp §8.1 |
| sessions | **152px** | 1 dòng | **684px** | không đổi |
| inventory | **83px** | không có | **370px** | không đổi |

Ở 1024px cột đầu keys = 172px (2 dòng), 1440px = 307px (1 dòng) — không có vấn đề.

**QA:** test ở **viewport 390px và 768px thật** (không ép width phần tử) và assert `.cell-sub` cột đầu **≤3 dòng**; đừng assert số px cố định của cột (phụ thuộc font), đừng assert bề ngang bảng usage thay đổi, và **đừng** kỳ vọng rule chạy ở 769px+.

**Mức bằng chứng — đọc kỹ trước khi trích dẫn:** đây là số **đo bằng DevTools/console trong trình duyệt thật** (Playwright trên Chromium), không phải ảnh chụp và không phải log cam kết trong CI. Nếu QA muốn tái lập, chạy đoạn script ở §8.1 — cùng script đã sinh ra các số dưới đây.

| Viewport | `body.scrollWidth` | `innerWidth` | Phần tử tràn ra ngoài `overflow-x` | Bảng usage: khung / nội dung | Có cuộn trong? |
|---|---|---|---|---|---|
| 1440 | 1440 | 1440 | 0 | 1350 / 1350 | không — vừa |
| 1024 | 1024 | 1024 | 0 | 990 / 990 | không — vừa |
| 768 | 768 | 768 | 0 | 734 / 885 | **có**, trong `.table-scroll` |
| 480 | 480 | 480 | 0 | 446 / 885 | **có** |
| 390 | 390 | 390 | 0 | 356 / 885 | **có** |

(Đo lại toàn bộ sau vòng sửa này: `nội dung` = **885px**, không phải 1011 như bảng cũ. Nguyên nhân đo được, không phải suy đoán: cột **Latency/TTFT** không còn chứa chữ `ms` trong `<th>` nữa (`ms` đã chuyển vào trong ô, đúng `src/admin/usage.rs:398`), và `thead th` bỏ `letter-spacing` + `text-transform: uppercase`. Cột rộng nhất ở 768px là "Kết quả" = 131px (`200 ok`). Trang vẫn không cuộn ngang ở cả 5 mốc.)

Quy tắc: **không bao giờ** để trang cuộn ngang. Nếu nội dung rộng hơn, phần tử đó phải nằm trong `overflow-x: auto` có `role="region"` + `tabindex="0"` + `aria-label` để bàn phím cuộn được.

---

## 8. Accessibility — checklist có số đo

Đo bằng DevTools (contrast picker) hoặc script; mọi con số dưới đây đã tính theo WCAG 2.1 relative luminance.

| # | Yêu cầu | Ngưỡng | Hiện tại | Sau |
|---|---|---|---|---|
| 1 | Chữ thường trên nền | ≥4,5:1 | `--ink-faint` 2,96:1 ❌ | `--ink-3` 6,64:1 ✅ |
| 2 | Ranh giới control (input/checkbox/nút phụ) | ≥3:1 (1.4.11) | `--line` 1,29:1 ❌ | `--rule-strong` 3,41:1 ✅ |
| 3 | Vòng focus | ≥3:1 và dày ≥2px | `--accent-soft` 1,15:1 ❌ | `--focus` 7,43:1, 2px ✅ |
| 4 | Không dùng màu làm kênh duy nhất (1.4.1) | — | badge `ok`/`bật` khác nhau chỉ bằng tông | mọi trạng thái có **từ** ✅ |
| 5 | `th` có `scope` | bắt buộc | có ✅ | giữ |
| 6 | Bảng có `caption` | nên có | 0/6 bảng ❌ | 6/6 (`sr-only`) ✅ |
| 7 | Vùng cuộn được bằng bàn phím (2.1.1) | bắt buộc | `.table-wrap` cuộn được nhưng không focus được ❌ | `tabindex="0"` + `role="region"` + `aria-label` ✅ |
| 8 | Link bỏ qua điều hướng (2.4.1) | bắt buộc | không có ❌ | `.skip-link` → `#main` ✅ |
| 9 | Lỗi form gắn với field (3.3.1) | bắt buộc | lỗi ở banner rời ❌ | `.field.invalid` + `aria-invalid` + `aria-describedby` ✅ |
| 10 | Thông báo trạng thái được đọc | bắt buộc | `.banner` không có `role` ❌ | `role="status"` / `role="alert"` ✅ |
| 11 | `lang` đúng | bắt buộc | `lang="vi"` ✅ | giữ |
| 12 | Thứ tự tab = thứ tự thị giác | bắt buộc | ✅ | giữ (không `tabindex` dương) |
| 13 | Không phụ thuộc hover để biết trạng thái | bắt buộc | ✅ | giữ |
| 14 | `prefers-reduced-motion` | nên có | không xử lý ❌ | tắt transition ✅ |
| 15 | `prefers-contrast: more` | nên có | không ❌ | đường kẻ đậm hơn ✅ |
| 16 | Zoom 200% không mất nội dung (1.4.4) | bắt buộc | 768px: không tràn trang ✅ | giữ (đã kiểm 390px) |

### 8.1 Kiểm bằng script, không bằng mắt

`table:not(:has(caption))` dùng `:has()` — cần Chrome 105+/Safari 15.4+/Firefox 121+; trên trình duyệt cũ hơn thì đếm tay bằng `querySelectorAll('table')` so với `querySelectorAll('table caption')`.

```js
// dán vào console trên từng trang
[...document.querySelectorAll('body *')].filter(el => {
  const r = el.getBoundingClientRect();
  return r.width > 0 && r.right > innerWidth + 1 &&
    !el.closest('[style*="overflow"], .table-scroll');
}).length                       // phải = 0
document.querySelectorAll('table:not(:has(caption))').length   // phải = 0
```

Đo vòng focus (mức bằng chứng: DevTools console trên prototype, 5 loại phần tử):

```js
['.topbar nav a','.topbar button.link','.page-head .button','.tiny.danger','table a'].map(s => {
  const el = document.querySelector(s); el.focus();
  const cs = getComputedStyle(el);
  return [s, cs.outlineWidth, cs.outlineStyle, cs.outlineColor, cs.outlineOffset, el.matches(':focus-visible')];
});
// cả 5 dòng phải là: 2px solid rgb(91, 62, 184) 2px true
```

`.tiny.danger` và `table a` có `:focus-visible` = `true` khi gọi `.focus()` bằng script — trong dùng thật nó chỉ hiện với bàn phím. Đó là hành vi đúng, không phải lỗi.

---

## 9. Hợp đồng — những gì KHÔNG được đổi

**Phần này sinh bằng máy, không chép tay.** Tập dưới đây là *toàn bộ* literal mà các test admin so bằng `.contains(...)` trên HTML trả về. Chạy lại để kiểm:

```bash
python3 - <<'EOF'
import re,glob,os
ADMIN={'admin_auth.rs','admin_boot.rs','client_keys.rs','dashboard_usage.rs',
       'models.rs','presets.rs','providers.rs','providers_scope.rs'}
pat=re.compile(r'(\w*(?:body|html|page))\s*\.contains\(\s*r?#?"((?:[^"\\]|\\.)*)"')
for f in sorted(glob.glob('tests/*.rs')):
    if os.path.basename(f) not in ADMIN: continue
    for n,line in enumerate(open(f,encoding='utf-8').read().split('\n'),1):
        for m in pat.finditer(line):
            print(f'{os.path.basename(f)}:{n}', repr(m.group(2)))
EOF
```

Script in ra **107 dòng**, ứng với **90 literal khác nhau** sau khi bỏ trùng. §9.2–§9.6 dưới đây là đúng 90 literal đó — đã kiểm bằng cách chạy script rồi so từng literal với spec: **0 thiếu**.

CTO bác bản trước là đúng: bản đó chép tay và **sai/thiếu 5 mục** — thiếu assert dạng số (`4<U+202F>500`, `1<U+202F>000`), thiếu `65536`, thiếu `>tắt<`, thiếu `5.000000 USD` / `60 req/phút`, và ghi sai chỗ dùng `plaintext-key` (không phải `client_keys.rs:196` — đó là assert *âm* "không có key nào được tạo", chỗ thật là `tests/common/mod.rs:711`).

**Quy tắc:** nếu một literal trong bảng này không còn xuất hiện **nguyên văn** trong HTML, test tương ứng fail. Không có ngoại lệ "chỉ đổi CSS".

### 9.1 `input_value_by_id` — hợp đồng nguy hiểm nhất (CTO MAJOR-1)

`tests/common/mod.rs:711`:

```rust
pub fn input_value_by_id(html: &str, id: &str) -> Option<String> {
    let marker = format!("id=\"{id}\"");
    let start = html.find(&marker)?;      // (1) tìm chuỗi id="…" ĐẦU TIÊN
    let rest = &html[start..];
    let value_at = rest.find("value=\"")? + "value=\"".len();  // (2) rồi lấy value=" ĐẦU TIÊN phía sau
    let rest = &rest[value_at..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}
```

Đây **không** phải HTML parser. Nó là tìm-chuỗi. Hệ quả, cả 4 điều đều bắt buộc:

| # | Bắt buộc | Vì sao |
|---|---|---|
| 1 | Phần tử mang id **phải là `<input>`** có attribute `value="…"` | helper chỉ biết đọc attribute `value=`; `<span>`, `<code>`, `<textarea>` nội dung text đều trả `None` → `.expect()` panic |
| 2 | `value="` phải nằm **sau** `id="…"` trên cùng một tag | nếu đặt `value` trước `id`, helper lấy value của **input kế tiếp** trong trang |
| 3 | **Không** được có `value="` nào chen giữa `id="plaintext-key"` và value thật | — |
| 4 | **Không** được viết `id="plaintext-key"` trong comment/`<code>`/`aria-describedby` phía trước | helper khớp chuỗi **đầu tiên**, kể cả trong comment HTML, rồi đọc `value="` của một tag khác |

Blast radius: `create_key()` (`tests/common/mod.rs:497`) dùng helper này, và `create_key()` được gọi ở **55 chỗ** trên 6 file test (`dashboard_usage.rs` 17, `proxy.rs` 21, `quota.rs` 8, `client_keys.rs` 5, `streaming.rs` 2, `usage_query_budget.rs` 2). Đổi `keys/reveal.html` sang `div`/`span`/`code`, hoặc thêm một comment có chứa `id="plaintext-key"` phía trên, là **hỏng 55 test** — không phải 1.

Markup đúng, y nguyên như hiện tại (`src/templates/keys/reveal.html:22`):

```html
<label for="plaintext-key">Authorization: Bearer</label>
<input id="plaintext-key" class="mono" type="text" value="{{ plaintext }}" readonly
       autocomplete="off" spellcheck="false" aria-describedby="reveal-hint">
```

Được phép: đổi `class`, thêm attribute **sau** `value`, bọc input trong `<div class="secret-once">`. Không được phép: đổi thứ tự hai attribute, đổi thẻ, thêm bất kỳ chuỗi `id="plaintext-key"` nào khác trong trang.

Kiểm bằng script, đừng kiểm bằng mắt:

```bash
python3 - <<'EOF'
import re
html=open('src/templates/keys/reveal.html',encoding='utf-8').read()
marker='id="plaintext-key"'
print('occurrences:', html.count(marker))          # phải == 1
i=html.find(marker); nxt=html[i:].find('value="')  # phải tìm thấy
print('next value= offset:', nxt, '→', html[i+nxt:i+nxt+60])
EOF
```

### 9.2 Trạng thái & mã lỗi — chữ thường, không dấu, đúng từng byte

| Literal (đúng từng byte) | Số assert | Nơi assert |
|---|---|---|
| `>ok<` | 1 | dashboard_usage.rs:328 |
| `>tắt<` | 1 | models.rs:261 |
| `tắt` | 1 | models.rs:261 |
| `key_revoked` | 1 | client_keys.rs:247 |
| `key_expired` | 1 | client_keys.rs:343 |
| `unauthorized` | 2 | client_keys.rs:369, client_keys.rs:381 |
| `provider đang tắt` | 1 | models.rs:279 |
| `phục vụ` | 1 | models.rs:126 |
| `đã bị thu hồi` | 1 | client_keys.rs:254 |
| `đã tồn tại` | 1 | models.rs:211 |
| `alias đang hoạt động` | 1 | providers.rs:211 |
| `kết nối OK` | 1 | providers.rs:291 |
| `mâu thuẫn` | 1 | providers_scope.rs:193 |
| `không phản hồi kịp` | 1 | presets.rs:517 |
| `không lấy được danh sách model` | 1 | presets.rs:597 |
| `không dùng key` | 1 | presets.rs:146 |
| `auth_kind='none'` | 1 | presets.rs:146 |
| `401/403` | 1 | presets.rs:445 |
| `provider trả /models công khai` | 2 | presets.rs:347, presets.rs:404 |
| `key chỉ được kiểm khi gọi chat` | 2 | presets.rs:352, presets.rs:468 |
| `archive` | 1 | models.rs:385 |

### 9.3 Số & định dạng — dấu phân cách là **U+202F NARROW NO-BREAK SPACE**, không phải space

| Literal (đúng từng byte) | Số assert | Nơi assert |
|---|---|---|
| `4 500` | 1 | dashboard_usage.rs:233 |
| `1 000` | 1 | dashboard_usage.rs:323 |
| `1.234567` | 1 | dashboard_usage.rs:324 |
| `3.000000` | 1 | dashboard_usage.rs:228 |
| `900 ms` | 1 | dashboard_usage.rs:325 |
| `65536` | 1 | models.rs:125 |
| `0.2` | 1 | models.rs:120 |
| `0.02` | 1 | models.rs:123 |
| `0.8` | 1 | models.rs:124 |
| `1–100` | 1 | dashboard_usage.rs:1048 |

### 9.4 Chuỗi copy bắt buộc

| Literal (đúng từng byte) | Số assert | Nơi assert |
|---|---|---|
| `Tổng quan` | 2 | admin_auth.rs:86, admin_boot.rs:187 |
| `Email hoặc mật khẩu không đúng` | 2 | admin_auth.rs:127, admin_auth.rs:131 |
| `tạm khoá` | 1 | admin_auth.rs:182 |
| `Provider` | 1 | dashboard_usage.rs:287 |
| `Router nội bộ` | 2 | dashboard_usage.rs:904, dashboard_usage.rs:913 |
| `Client key còn hiệu lực` | 1 | dashboard_usage.rs:288 |
| `1 client key` | 1 | dashboard_usage.rs:1547 |
| `Số ngày lưu usage` | 1 | dashboard_usage.rs:1053 |
| `Tên mới` | 1 | dashboard_usage.rs:1058 |
| `phiên này` | 1 | dashboard_usage.rs:1107 |
| `request upstream không trả usage` | 1 | dashboard_usage.rs:238 |
| `Chưa có request nào trong 14 ngày` | 1 | dashboard_usage.rs:283 |
| `Không có request nào khớp bộ lọc` | 1 | dashboard_usage.rs:441 |
| `— (bằng giá input)` | 1 | models.rs:166 |
| `0 (miễn phí)` | 1 | models.rs:170 |
| `Giá output` | 1 | models.rs:325 |
| `5.000000 USD` | 1 | client_keys.rs:403 |
| `60 req/phút` | 1 | client_keys.rs:404 |
| `htmx` | 1 | admin_auth.rs:388 |

### 9.5 Attribute / id / class — cấu trúc markup

| Literal (đúng từng byte) | Số assert | Nơi assert |
|---|---|---|
| `--accent` | 1 | admin_auth.rs:384 |
| `plaintext-key` (assert **âm**: trang lỗi không được có) | 1 | client_keys.rs:196 — dùng thật thì xem §9.1 |
| `data-quota-banner` | 3 | dashboard_usage.rs:1521, dashboard_usage.rs:1530, dashboard_usage.rs:1542 |
| `data-model-count=` | 1 | presets.rs:557 (HYP-400 thêm 8 assert cùng thuộc tính trong `provider_models.rs`, gồm `a_model_id_is_clickable_only_where_the_field_it_fills_exists` cho D2 và `an_above_ceiling_price_is_printed_and_never_written_into_the_form` cho D3) |
| `banner error` | 1 | client_keys.rs:193 |
| `<option value="day" selected>` | 1 | client_keys.rs:410 |
| `value="custom" selected` | 1 | presets.rs:706 |
| `value="5000000"` | 1 | client_keys.rs:407 |
| `value="60"` | 1 | client_keys.rs:408 |
| `value="65"` | 1 | dashboard_usage.rs:908 |
| `value="30"` | 1 | dashboard_usage.rs:909 |
| `name="remove_key"` | 3 | providers_scope.rs:138, providers_scope.rs:174, providers_scope.rs:86 |
| `sk-upstream-` | 1 | dashboard_usage.rs:1407 |
| `Bearer ` | 1 | dashboard_usage.rs:1411 |
| `<img src=x` | 1 | presets.rs:632 |
| `&lt;img` | 1 | presets.rs:636 |
| `…7d3e` | 1 | providers_scope.rs:172 |
| `v1:` | 2 | providers.rs:70, providers_scope.rs:412 |
| `$argon2id$` | 2 | admin_boot.rs:190, providers.rs:544 |
| `FIXTURE` | 2 | providers.rs:535, providers.rs:68 |
| `ROUTER_MASTER_KEY` | 1 | providers.rs:537 |
| `ROUTER_ALLOW_INSECURE_UPSTREAM` | 1 | providers.rs:710 |
| `127.0.0.1` | 1 | providers.rs:385 |
| `HTTP-Referer` | 1 | providers_scope.rs:410 |

### 9.6 Dữ liệu fixture — chỉ để hiểu test, KHÔNG phải copy UI

| Literal (đúng từng byte) | Số assert | Nơi assert |
|---|---|---|
| `n8n` | 1 | client_keys.rs:402 |
| `laptop` | 1 | client_keys.rs:117 |
| `deepseek` | 1 | providers.rs:255 |
| `deepseek-chat` | 3 | dashboard_usage.rs:326, models.rs:118, presets.rs:719 |
| `deepseek-flash` | 2 | presets.rs:719, presets.rs:83 |
| `deepseek-v4-pro` | 1 | presets.rs:83 |
| `ds-flash` | 2 | models.rs:117, models.rs:469 |
| `usage-a` | 1 | dashboard_usage.rs:327 |
| `gpt-5.4` | 1 | presets.rs:562 |
| `mystery-model` | 1 | presets.rs:562 |
| `claude-opus-5` | 1 | presets.rs:567 |
| `ollama` | 1 | providers_scope.rs:81 |
| `my-own-gateway` | 1 | presets.rs:197 |
| `7d3e` | 1 | providers.rs:66 |
| `"alias,with,commas"` | 1 | dashboard_usage.rs:809 |
| `"csv,quoted""key"` | 1 | dashboard_usage.rs:804 |
### 9.7 Bốn chỗ tôi đề nghị đổi — **không** chỗ nào nằm trong 90 literal test; chỗ 4 **CTO đã duyệt** (§12.1.1)

| Hiện tại | Đề nghị | Vì sao |
|---|---|---|
| `<span class="badge">tắt</span>` (badge trơn) | `.badge.neutral` | hiện trùng tông với badge bật — nhưng `>tắt<` phải còn (test) nên **giữ đúng chữ `tắt`** |
| cột cuối không có `<th>` | `<th scope="col"><span class="sr-only">Hành động</span></th>` | screen reader đang đọc một cột không tên |
| `banner info` cho flash "Đã lưu" | `banner ok` | xanh dương thông tin sai nghĩa cho một việc đã xong — **CTO-Q1**, phải sửa `src/admin/view.rs` |
| `<span class="badge warn">gần hạn mức</span>` cho **mọi** key có warning, kể cả key đã chạm 100% | thêm `{% if k.used_percent() >= 100 %}` → `<span class="badge danger">vượt hạn mức</span>` | Đây là **thêm một trạng thái hiển thị**, không phải thêm tính năng: `used_percent()` đã có trong template context, **không query mới**, **không đổi `src/*.rs`**. Nó đổi hành vi nhìn thấy nên tôi đã trình riêng ⇒ **CTO đã duyệt** ở vòng 2, xem §12.1.1 — Engineer cứ làm, không phải hỏi lại. Lý do đề nghị: key đã bị chặn (`429 quota_exceeded`, `src/proxy/mod.rs:311`) mà UI vẫn báo "gần" là nói dối. |

### 9.8 Điều KHÔNG có trong test nhưng vẫn phải giữ

- `/usage` **không** được chứa `Bearer ` hay `sk-upstream-` (`dashboard_usage.rs:1407,1411`) — đã có trong §9.5, nhắc lại vì đây là ràng buộc bảo mật chứ không phải thẩm mỹ: đổi layout không được làm lộ cột.
- `<progress class="quota-bar">` là phần tử mới, **không** thay `<div class="quota-fill">` bằng inline `style` (CSP + test style-free).
- Mọi `<table>` mới **phải** có `<caption>`; mọi `<th>` phải có `scope`. Không test nào bắt, nhưng đây là tiêu chí nghiệm thu §11.
- `thiếu usage` (badge warn cạnh `ok` khi `missing_usage`) — **đã grep toàn bộ `tests/*.rs`: không test nào assert chuỗi này.** Vẫn giữ, vì nó là từ duy nhất phân biệt "upstream trả `usage` với 0 token" và "upstream không trả `usage`". Brief CTO mục 3.3 nêu tên nó, nên đây là quyết định thiết kế, không phải hợp đồng test — và spec phải nói rõ điều đó thay vì im lặng.
- `gần hạn mức` / `vượt hạn mức`: `gần hạn mức` là chuỗi đang render (`keys/list.html:54`) nhưng **cũng không test nào assert**; `vượt hạn mức` là badge **mới** — **CTO đã duyệt** (§12.1.1), Engineer thêm được ngay. Vẫn không test nào assert hai chuỗi này, nên QA phải tự thêm case (§12.1.1).
- `data-result=` trên khối `.probe-result`: **không test nào assert** (xem §9.5). Giữ để debug, đừng coi là hợp đồng.

## 10. Việc Engineer phải làm (checklist theo tệp)

> **Checklist này đã bị thay bởi HYP-415/HYP-417.** Các bước dưới đây dựng design system **tự viết** — không còn là cách làm hiện hành. Việc thật hiện nay chia theo stage, xem `docs/ui-v2.md`: HYP-417 (nền tảng + 4 màn nhẹ, xong) · HYP-418 (providers) · HYP-419 (keys/models/usage) · HYP-420 (QA). Giữ đoạn này để đọc lịch sử lý do.

Thứ tự có chủ đích: token trước, component sau, màn cuối; test chạy sau mỗi nhóm.

**Bước 1 — token (không đổi markup)**
- [ ] `src/static/app.css`: thay khối `:root` bằng bảng §4.1; thêm `@media (prefers-color-scheme: dark)` §4.2; `color-scheme: light dark`.
- [ ] Xoá **23 literal màu** ngoài `:root` (21 hex + 2 `rgba`, danh sách đầy đủ ở §2.4 dòng 12), thay bằng token. Kiểm lại sau khi xong: `grep -o '#[0-9a-fA-F]\{3,8\}' src/static/app.css` — mọi hit phải nằm trong khối `:root` (trừ 2 `:root` light/dark).
- [ ] Giữ nguyên tên `--accent` (test).
- [ ] `cargo test` → phải xanh trước khi sang bước 2 (CSS chỉ bị test ở 1 assert).

**Bước 1.5 — ĐỌC KỸ tệp test trước khi sửa bất kỳ template nào**

Đây là bước CTO nói bản trước thiếu (AC-6). Không có bước này thì Engineer sửa template xong sẽ thấy 55 test đỏ mà không hiểu vì sao.

- [ ] Đọc `tests/common/mod.rs:711-719` — `input_value_by_id()` là **tìm-chuỗi**, không phải HTML parser. Hợp đồng đầy đủ ở §9.1.
- [ ] Đọc `tests/common/mod.rs:490-508` — `create_key()` gọi helper đó. `grep -rc '\.create_key(' tests/*.rs` = **55** trên 6 tệp; đây là blast radius.
- [ ] Nếu (và chỉ nếu) phải đổi `keys/reveal.html`: chạy probe ở §9.1 **trước** và **sau** khi sửa, in ra `occurrences: 1` và `next value= offset: <số dương>`.
- [ ] Ghi vào PR: "đã kiểm hợp đồng `plaintext-key`, probe trả 1/offset dương".

**Bước 2 — component CSS (không đổi markup)**
- [ ] `.skip-link`, `.sr-only`, `main#main`.
- [ ] Bảng: `.table-wrap`/`.table-scroll` (thead sticky, `.table-dense`, `.row-error`, `.cell-primary`, `.cell-sub`, `.th-unit`, `.num`, `.mono`).
- [ ] Bảng có cột đầu dính: `.table-sticky-first` (đã có trong CSS hiện tại — giữ nguyên), và **thêm mới** `.table-sub-wrap td:first-child { min-width: 190px }` **nằm trong `@media (max-width: 768px)`** (không phải 479px). Lý do + số đo: §7.1. Chỉ bảng client key mang class này.
- [ ] `.badge.*` + `.tag`, `.banner.*`, `.button.*`, `.field.*`, `.stat-strip`, `.quota` + `progress.quota-bar`, `.empty`/`.empty-steps`, `.pager`, `.dl` (1 cột), `.summary`, `.filters`.
- [ ] Media query 1200/1024/768/480 theo §7 + `prefers-reduced-motion` + `prefers-contrast`.

**Bước 3 — template (markup)**
- [ ] `base.html`: `main id="main"`, `.skip-link`, topbar mới, `role` cho banner flash.
- [ ] `login.html`, `error.html` (§6.1, §6.13 — error thêm brand + referrer + link về `/`).
- [ ] `dashboard.html` (§6.2).
- [ ] `providers/list.html`, `providers/form.html` (§6.3, §6.4) — **giữ hx-***.
- [ ] `models/list.html`, `models/form.html` (§6.5, §6.6) — thêm trạng thái rỗng 3 bước.
- [ ] `keys/list.html`, `keys/form.html`, `keys/reveal.html` (§6.7–6.9) — **giữ `<option value="day" selected>`** đúng nguyên chuỗi (một space, không attribute thêm).
- [ ] `keys/list.html`: bảng key dùng `<table class="table-sticky-first table-sub-wrap">` — **chỉ bảng này**, không thêm `.table-sub-wrap` cho bảng khác (§7.1).
- [ ] `keys/reveal.html`: giữ `<input id="plaintext-key" … value="{{ plaintext }}" readonly>` **nguyên thứ tự attribute**; chỉ đổi `class` + bọc `<div class="secret-once">`. Xem §9.1 — đây là thứ dễ phá nhất trong toàn bộ task.
- [ ] `usage/list.html` (§6.10) — gộp Status vào Kết quả, 2 trạng thái rỗng, sticky head, pager.
- [ ] `settings/form.html`, `sessions/list.html` (§6.11, §6.12).
- [ ] `macros.html`: `badge_bat_tat` dùng `.badge.ok`/`.badge.neutral`.

**Bước 4 — Rust (chỉ khi CTO duyệt, xem §12)**
- [ ] `src/admin/providers.rs:1256-1278`: class `button tiny secondary` cho model hints; giữ `data-model`, `type="button"`.
- [ ] `src/admin/view.rs`: helper echo micro-USD → USD cho `.input-suffix` §6.6/§6.8; helper `used_percent` → class ngưỡng cho §6.7 (nếu chưa có).
- [ ] `src/admin/view.rs`: `flash_from()` trả `(level, text)` — **CTO-Q1 đã duyệt A**. Sửa ~15 dòng + 5 call site, làm thành **commit riêng** để dễ revert.
- [ ] **Không** thêm JS mới (CTO-Q2 = B): giữ `confirm()` trong `models/list.html`, `providers/list.html`; giữ `onclick=` sinh từ `providers.rs:1274`. Nghĩa là §6.3/§6.4/§6.9 trong spec mô tả `dialog.confirm` và nút Copy là **đích đến sau này**, không phải việc của task này — Engineer làm phần còn lại, giữ nguyên hành vi JS hiện tại.
- [ ] KHÔNG đụng route, KHÔNG thêm query (bảng usage có budget query — `tests/usage_query_budget.rs`).

**Bước 5 — kiểm**
- [ ] `cargo test` (toàn bộ) xanh.
- [ ] `cargo clippy -- -D warnings`, `cargo fmt --check`.
- [ ] 3 độ rộng 390/768/1440: script §8.1 trả 0, `table:not(:has(caption))` trả 0.
- [ ] Tab qua 15 màn prototype: mọi focus có vòng 2px.
- [ ] Ảnh chụp 5 màn chính (dashboard, usage, keys, provider form, reveal) đính vào PR — **không** có key/quota thật.

---

## 11. Rủi ro

| Rủi ro | Mức | Giảm thiểu |
|---|---|---|
| Test bám markup bị vỡ khi đổi template | **Cao** | §9 là danh sách đóng; chạy `cargo test` sau **từng** nhóm template, không làm 17 tệp một lần |
| `<option value="day" selected>` vỡ do thêm class/attr | **Cao** | Không thêm gì vào `<option>`; nếu cần style thì dùng `select` cha |
| `.badge-dot` làm mất chuỗi `>ok<` | Trung bình | Đã kiểm: chuỗi vẫn còn; nhưng bắt buộc chạy test, không suy luận |
| `progress` inline-style bị chặn bởi CSP | Thấp | Không dùng `style=`, chỉ `::-webkit-progress-*`/`::-moz-progress-bar` |
| Font hệ thống khác nhau giữa máy ⇒ bảng lệch | Thấp | `tabular-nums` + `colgroup` khoá cột số |
| Thêm 1 file CSS mới bị whitelist static chặn | Trung bình | **Không thêm file**: gộp vào `app.css` (CTO-Q3) |
| Dark mode không được test ⇒ lệch màu về sau | Thấp | Đã đo 12 cặp; ghi vào §4.2 để lần sau khỏi đoán |

---

## 12. CTO đã chốt

Bốn câu hỏi của bản trước đã được CTO trả lời trong lượt duyệt FAIL. Spec và prototype đã sửa theo **đúng** các quyết định dưới đây; Engineer không cần hỏi lại.

| # | Quyết định | Hệ quả cho Engineer |
|---|---|---|
| **Q1** | **A** — `flash_from()` trả `(level, text)` | Sửa `src/admin/view.rs` + 5 call site, **commit riêng**. Flash "Đã lưu" render `.banner ok`. Lỗi vẫn `.banner error` (`client_keys.rs:193`). |
| **Q2** | **B** — **không** thêm JS mới | Giữ `confirm()` và `onclick=` hiện tại. **Không** làm `dialog.confirm`, **không** làm nút Copy ở màn reveal. Prototype đã sửa: không còn nút `disabled`, chỉ còn `.hint` hướng dẫn Ctrl/Cmd+C. |
| **Q3** | **A** — gộp 1 tệp `src/static/app.css` | Không thêm file CSS, không đụng whitelist `src/admin/mod.rs:628`. |
| **Q4** | **A** — `error.html` standalone + brand + referrer + link về `/` | Xem §6.13. Không extend `base.html`. |

Hướng thiết kế **A "SỔ CÁI" được duyệt** — §3, §4, §5, §7, §8 giữ nguyên, không phải làm lại.

### 12.1 Việc còn lại

**Việc của Designer: hết.** BLOCKER-1, MAJOR-1…5, toàn bộ MINOR vòng 1 và 3 mục vòng 2 đã sửa. **Không còn câu hỏi mở.**

### 12.1.1 Q5 — CTO đã duyệt: **thêm trạng thái `vượt hạn mức`**

CTO chốt ở vòng duyệt 2. Engineer làm đúng bảng sau:

| `used_percent()` | Badge | Class |
|---|---|---|
| `>= 100` | `vượt hạn mức` | `.badge.danger` |
| từ ngưỡng cảnh báo … `< 100` | `gần hạn mức` | `.badge.warn` |
| dưới ngưỡng cảnh báo | `hoạt động` | `.badge.ok` |
| `revoked` / `expired` | `đã thu hồi` / `hết hạn` | `.badge` (neutral) |

Lý do CTO duyệt: `src/admin/keys.rs:234-243` gộp **hai** trạng thái khác nhau vào một cờ `warning` ("sắp chạm" và "đã chạm"); `src/quota/mod.rs:271` chặn thật khi `used >= limit` và `src/proxy/mod.rs:311` trả `429 quota_exceeded`. Dán nhãn "gần hạn mức" lên một key **đã chết** là sai nghĩa, không phải khác gu.

Giá: 3 dòng template (`{% if k.used_percent() >= 100 %}`). **Không** query mới, **không** đổi `src/*.rs`. `git grep 'gần hạn mức\|vượt hạn mức' -- tests/` = **0 hit** → không phá test nào.

**QA thêm 2 case** (HYP-350): key `used_percent = 100` phải ra `vượt hạn mức` + `.badge.danger`; key `used_percent = 85` phải ra `gần hạn mức` + `.badge.warn`.

Prototype đã vẽ sẵn cả hai: dòng `ci-eval` (100%) dùng `vượt hạn mức`/`danger`, dòng `n8n-prod` (84%) dùng `gần hạn mức`/`warn`.

### 12.2 Ngoài phạm vi — không làm trong task này

- `dialog.confirm` thay `confirm()` (Q2 = B).
- Nút Copy dùng `navigator.clipboard` (Q2 = B) — cần JS + có thể cần cả `app.js` + whitelist.
- Dark mode **mặc định** (vẫn theo `prefers-color-scheme`, không thêm nút chuyển tay) — cần lưu preference, tức là JS/cookie.
- Sửa `error.html` thành trang có topbar đầy đủ (Q4 = A).
- Bất kỳ query mới nào cho dashboard (§6.2 đã cắt 3 thứ để không phát sinh query).

## 13. Bàn giao

| Mục | Ở đâu |
|---|---|
| Spec này | `docs/ui.md` |
| Prototype (15 khối `[data-screen]`) | `design/prototype/index.html` |
| Design system (CSS đầy đủ, 50 token) | `design/prototype/prototype.css` |
| Việc phải làm, theo tệp | §10 |
| Hợp đồng không được đổi (90 literal) | §9 |
| Quyết định đã chốt | §12 |

**Trạng thái:** hướng A "SỔ CÁI" đã được CTO duyệt; BLOCKER-1 + MAJOR-1…5 + MINOR đã sửa trong bản này; trả `in_review` để CTO chấm lại toàn bộ (không chỉ phần đã sửa).

**Thứ tự đọc cho Engineer:** §9.1 (hợp đồng `plaintext-key`) → §10 bước 1.5 → §4 (token) → §5 (component) → §6 (màn của mình) → §10 checklist.

**Ba thứ dễ phá nhất, đọc trước khi gõ dòng nào:**

1. `keys/reveal.html` — `id="plaintext-key"` phải là `<input>` và `value=` phải đứng ngay sau `id=`. Sai ⇒ 55 test đỏ. (§9.1)
2. `<option value="day" selected>` — nguyên chuỗi, một space. (§9.5)
3. `" ms"` nằm **trong** ô latency, không phải trong `<th>` — `src/admin/usage.rs:398` render `format!("{} ms", …)`. (§9.3)

**Nếu QA phát hiện lệch thiết kế:** xác định trước đó là lỗi triển khai hay spec sai, rồi báo lại Designer. Đừng tự sửa spec tại chỗ.
