# llm-router admin — Spec thiết kế v2 ("SỔ CÁI")

Trạng thái: **chờ CTO duyệt gate thiết kế** · Ngày: 03/12/2026 · Issue: HYP-348 (cha: HYP-347)
Tài liệu liên quan: `docs/spec.md §2` (stack, không build step), `src/static/app.css` (hiện trạng), `design/prototype/` (bản dựng tĩnh để review).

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
| Màu & trạng thái | 1/4 | 20 token nhưng 19 mã màu hard-code ngoài `:root`; mỗi trạng thái một tông khác nhau, không có nghĩa hệ thống |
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
| 12 | 20 token nhưng 19 mã màu hard-code | **Đúng** | `#fff`, `#c7cedb`, `#9aa3b2`, `#fafbfd`, `#f0dcb4`, `#f0c9c9`, `#ccd9f2`, `#bfe0cc`, `#b42318`, `#8a5a00`, `#7d1a1a`, `#6b4600`, `#1f3a70`, `#145532`, `rgba(255,255,255,.14/.08)` |

**Một đính chính về số cột** (không đổi kết luận, nhưng phải đúng số để Engineer không gộp nhầm): số `<th>` CTO nêu đều **cao hơn đúng 1** — vì `grep -c '<th'` khớp cả `<thead>`. Số thật (đã đếm `<th scope>` trong template):

| Trang | CTO nêu | Thật | Sau khi thiết kế lại |
|---|---|---|---|
| `/usage` | 13 | **12** | 11 (gộp Status vào cột Kết quả) |
| `/keys` | 11 | **10** | 8 (gộp Key công khai + Lần dùng cuối vào ô nhãn) |
| `/models` | 10 | **9** | 8 (Context xuống `.cell-sub`, bỏ cột trống cuối) |
| `/providers` | 9 | **8** | 7 (gộp Header phụ vào `Key upstream`, gộp slug vào tên) |
| `/sessions` | 8 | **7** | 7 (gộp tài khoản+role+"phiên này"; UA xuống `.cell-sub` trong cột "Thiết bị") |
| `/` (3 bảng cộng lại) | 18 | **15** | 15 — **không giảm**: vấn đề của dashboard không phải số cột mà là không có điểm neo thị giác |

Ghi chú quan trọng: **giảm số cột không phải mục tiêu**. Với người vận hành, 11 cột usage là hợp lý. Vấn đề là cột nào cũng được đối xử như nhau — nên thứ tự bên dưới giữ gần đủ cột, chỉ gộp những cặp luôn đọc cùng nhau.

### 2.5 Phát hiện mới (ngoài 12 điểm)

1. **Inline JS còn nằm trong Rust, không chỉ template.** `src/admin/providers.rs:1256-1278` (`render_model_suggestions`) sinh `onclick=...` bằng `format!`. Nếu Engineer chỉ sửa `src/templates/**` thì vẫn còn 1 `onclick` và 2 thuộc tính `data-model-count` / `data-result` do Rust sinh. Phạm vi việc phải ghi rõ tệp này.
2. **`onchange` điều hướng ở `providers/form.html:37`** (`window.location='/providers/new?preset='+…`) là bẫy bàn phím: dùng ↑/↓ trong `<select>` sẽ nhảy trang trước khi chọn xong, và mất toàn bộ dữ liệu đã nhập mà không hỏi. Đây là lỗi tương tác, không phải lỗi "code inline xấu".
3. **Form dài không có mốc.** `providers/form.html` có nhiều fieldset nhưng nút submit + banner lỗi chỉ ở đáy/đỉnh: sửa sai 1 ô ở giữa phải cuộn 2 chiều. Cần lỗi tại chỗ (`aria-describedby` + `.error-text`) và nút Lưu kẹp trong fieldset cuối.
4. **`/usage` không phân biệt "chưa có traffic" với "lọc không khớp".** Hai chuỗi khác nhau (`Chưa có request nào trong 14 ngày` / `Không có request nào khớp bộ lọc`) nhưng cùng một khối `.empty` không gợi ý hành động. Trạng thái "lọc không khớp" phải kèm nút **Xoá bộ lọc**.
5. **Phân trang chỉ có tiến.** `usage/list.html` chỉ render "Trang tiếp" khi có `next_cursor`; không có "Trang trước", không có vị trí trong danh sách. Tra ngược thời gian phải nhập lại bộ lọc. Giữ cursor (không đổi backend) nhưng hiển thị `trang n` + nút Quay lại đầu.
6. **Key reveal không copy được.** Secret ~70 ký tự nằm trong `<input readonly>` ⇒ bị cắt ngang, không thấy tail, không có nút copy, không có dạng `.env`. Đây là bước dễ sai nhất của luồng tạo key.
7. **Bảng `keys` trả lời sai câu hỏi chính.** Câu hỏi là "key nào sắp chạm hạn mức" nhưng quota chỉ là số trần + phần trăm chữ. Cần thanh đo (native `<progress>`) để so sánh bằng mắt trong 1 giây — dữ liệu đã có sẵn (`used_percent`), không cần query mới.
8. **`main` cap 1080px ngược nhu cầu.** `app.css:116`. Trang cần rộng (bảng) bị chặn ở 1080; trang không cần rộng (form) bị kéo 1080 rồi input lại `max-width: 520px` ⇒ nửa card trống. Cap phải theo loại nội dung.

### 2.6 Những gì đang đúng — không được "cải tiến" hỏng

- **HTML đúng ngữ nghĩa**: `table` + `th` + `label` gắn input, `<fieldset>` nhóm. Không có `div` giả bảng.
- **Không framework, không build step** (`docs/spec.md §2`): vendored htmx, 1 file CSS, `include_str!`. Thiết kế mới giữ nguyên: **1 file CSS, 0 JS mới bắt buộc**.
- **Server-rendered, submit thường**: form hoạt động khi JS tắt. Phải giữ.
- **htmx chỉ dùng 1 chỗ** (`providers/list.html:53-56`, nút Test) — không mở rộng.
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
│ CHI PHÍ 14 NGÀY                                              │   .eyebrow 12px, --ink-3
│ $3.421869                                                    │   .stat-value.primary 40px mono, KHÔNG màu
│ 728 request · 2.1% lỗi                                       │   .stat-sub 13px
├────────────────────┬────────────────────┬────────────────────┤
│ TOKEN              │ ĐANG GIỮ CHỖ       │ THIẾU USAGE        │   3 ô cùng baseline
│ 4 512 907          │ 0.004100           │ 3                  │
│ prompt+comp        │ pending            │ upstream           │
├──────────────────────────────────────────────────────────────┤
│ THEO NGÀY                                                    │   bảng: head sticky, hàng 32px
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

**Màu của hướng A không hoàn toàn đơn sắc**: link tím `#43309e` (9,74:1) + focus `#5b3eb8` (7,43:1) là **màu chức năng**, không phải trang trí; và 3 tông trạng thái. Tổng 6 màu có nghĩa — thay cho 20 token + 19 mã hard-code hiện tại.

---

## 4. Design system — token

Toàn bộ nằm trong `:root` của `design/prototype/prototype.css`, sẽ chuyển vào đầu `src/static/app.css`. **Không mã màu nào được viết ngoài `:root`** (trừ `#fff` trong `dialog::backdrop` và 2 pseudo-element của `progress` — có ghi chú tại chỗ).

### 4.1 Màu — light

| Token | Giá trị | Dùng cho | Tương phản đo được |
|---|---|---|---|
| `--canvas` | `#f1f1ec` | nền trang | — |
| `--paper` | `#ffffff` | mặt bảng, input, dialog | — |
| `--paper-2` | `#f7f7f3` | head bảng, khối phụ | — |
| `--hover` | `#ecece5` | hover hàng/nút phụ | — |
| `--ink` | `#14161a` | chữ chính, số liệu | **18,11:1** trên paper · 15,99:1 trên canvas |
| `--ink-2` | `#3a3f47` | chữ phụ, nhãn | 10,60:1 · 9,35:1 |
| `--ink-3` | `#575d66` | mô tả, đơn vị, `hint` | 6,64:1 · 5,27:1 |
| `--rule` | `#d7d7cd` | đường kẻ trang trí (không mang nghĩa) | 1,45:1 — chỉ dùng cho viền khối |
| `--rule-strong` | `#8a8c83` | **viền control** (input, nút phụ, checkbox) | **3,41:1** ✅ WCAG 1.4.11 |
| `--accent` | `#14161a` | nền nút chính (= mực) | chữ trắng trên nó 18,11:1 |
| `--link` | `#43309e` | link trong nội dung | **9,74:1** · 8,60:1 trên canvas |
| `--link-hover` | `#3f2a93` | hover link | 11,30:1 |
| `--focus` | `#5b3eb8` | vòng focus 2px | **7,43:1** · 6,56:1 trên canvas |
| `--ok` / `--ok-tint` | `#1c6b45` / `#e4f0e7` | trạng thái tốt | **5,53:1** |
| `--warn` / `--warn-tint` | `#7a4e00` / `#f7ebd5` | cảnh báo, quota gần chạm | **6,10:1** |
| `--danger` / `--danger-tint` | `#9e2020` / `#f8e7e7` | lỗi, thu hồi | **6,55:1** |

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

Đo bằng: DevTools → Rendering → `prefers-color-scheme: dark`, hoặc `browser_emulate_media`. Đã kiểm: nền `#16181c`, chữ `#e8e8e2`, banner warn `#33270e`/`#e8b44a` — đúng như bảng.

### 4.3 Typography

| Token | Cỡ / line-height | Nơi dùng |
|---|---|---|
| `--fs-11` | 11px / 1.4 | đơn vị trong `th` (`.th-unit`), `sr-only` không tính |
| `--fs-12` | 12px / 1.45 | nhãn in hoa `.eyebrow`, badge, `caption`, `hint` nhỏ |
| `--fs-13` | 13px / 1.5 | chữ phụ trong ô, `dt`, mã `mono` trong bảng |
| `--fs-14` | 14px / 1.55 | **thân bài mặc định**, ô bảng, input, nút |
| `--fs-16` | 16px / 1.5 | nhãn field (`label`), `.lede` |
| `--fs-20` | 20px / 1.3 | `h2` khối, tên trang phụ |
| `--fs-24` | 24px / 1.25 | `h1` trang (`/providers`…) |
| `--fs-40` | 40px / 1.05 | **duy nhất** số liệu chính của dashboard |

- Font: `-apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif` (giữ nguyên hiện tại — không tải font ngoài, không build step).
- Mono: `ui-monospace, SFMono-Regular, "SF Mono", Menlo, Consolas, "Liberation Mono", monospace`; áp kèm `font-variant-numeric: tabular-nums`.
- `h1` không in hoa, weight 600, không letter-spacing. `th` **không** in hoa: 12px, weight 600, `color: --ink-2` (10,60:1), không letter-spacing. Đây là đảo ngược có chủ đích so với hiện tại — tiêu đề bảng phải nhẹ hơn dữ liệu để dữ liệu là thứ nổi.
- Mọi con số: class `.num` (canh phải) + `.mono`. `.num` một mình cũng phải bật `tabular-nums` để nếu quên `.mono` vẫn thẳng cột.

### 4.4 Spacing

`--s-1 4px`, `--s-2 8px`, `--s-3 12px`, `--s-4 16px`, `--s-5 20px`, `--s-6 24px`, `--s-8 32px`, `--s-10 40px`, `--s-14 56px`; `--gutter 24px`, `--container 1400px`, `--container-form 760px`.

Nhịp dọc giữa các khối trang: `--s-8` (32px). Trong khối: `--s-4`. Không có giá trị lẻ ngoài thang.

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

| Component | Selector gốc | Trạng thái phải có | Tương tác |
|---|---|---|---|
| Bỏ qua điều hướng | `.skip-link` | ẩn / focus | Tab đầu tiên hiện ra, nhảy tới `#main` |
| Topbar | `.topbar`, `.nav-group`, `.topbar-meta` | thường / link `aria-current="page"` / focus / hẹp (2 dòng, nav cuộn ngang) | — |
| Tiêu đề trang | `.page-head`, `.eyebrow`, `h1`, `.lede` | thường / có mô tả / có nút hành động bên phải | — |
| Dải số liệu | `.stat-strip`, `.stat`, `.stat-value`, `.stat-label`, `.stat-sub` | 1 số chính (40px) / 3 số phụ / có phụ đề xu hướng / rỗng (`—`) | — |
| Bảng | `.table-wrap` > `.table-scroll` > `table.table-dense` | thường / dense (14px→13px hàng) / head sticky / hàng lỗi `.row-error` / ô chính `.cell-primary` + `.cell-sub` / cuộn ngang có `role="region"` + `tabindex="0"` + `aria-label` | focus hàng (nếu có link) |
| Badge trạng thái | `.badge` + `.ok`/`.warn`/`.danger`/`.accent`/`.neutral` | 5 nghĩa, mỗi cái có **chữ** + `.badge-dot` (trang trí, `aria-hidden`) | — |
| Nhãn mô tả | `.tag` | thường | **Không dùng `.badge` cho nhãn mô tả** (vd `SSE`) — đây là chỗ hiện tại trộn lẫn |
| Banner | `.banner` + `.ok`/`.info`/`.warn`/`.error` + `role="status"`/`role="alert"` | 4 mức; luôn có icon chữ `!`/`i`/`✓` **và** tiêu đề ngắn | không tự ẩn |
| Field | `.field`, `.field.invalid`, `.error-text`, `.hint`, `.input-suffix` | thường / focus / invalid (`aria-invalid="true"` + `aria-describedby`) / disabled / readonly | viền invalid = `--danger` + chữ lỗi, không chỉ đổi màu viền |
| Nút | `.button` + `.secondary`/`.danger`/`.danger-solid`/`.tiny`/`.link`/`.is-loading` | thường / hover / active / focus / disabled / loading (chữ "Đang lưu…" + `aria-busy`) | min-height 34px, padding ngang 14px |
| Bộ lọc | `.filters`, `.filter-grid`, `.filter-actions` | thường / đang lọc (đếm `n bộ lọc`) / nút Xoá bộ lọc | khối `--paper-2` + viền trên/dưới, tách hẳn khỏi bảng |
| Tóm tắt kết quả | `.summary` | có/không | "412 request · tổng $0,4129" trên đầu bảng |
| Quota | `.quota`, `progress.quota-bar`, `.quota-meta` | <70% (mực) / 70–89% (warn) / ≥90% (danger) / không giới hạn (không render bar, hiện `—`) | `<progress value max>` + `aria-label`; số % luôn kèm chữ |
| Empty | `.empty` (+ `.empty-steps`) | 2 loại: **chưa có dữ liệu** (kèm 3 bước gợi ý) / **lọc không khớp** (kèm nút Xoá bộ lọc) | — |
| Phân trang | `.pager` | có trang tiếp / hết / không có gì | "Trang n" + "Trang tiếp" + "Về đầu" (giữ cursor) |
| Secret một lần | `.secret-once`, `.code-block` | hiện / (không có trạng thái ẩn — bản ghi không lưu plaintext) | chỉ đọc, chọn được, có nút Copy (xem CTO-Q2) |
| Danh sách định nghĩa | `.dl` | 1 cột (mặc định) / 2 cột khi container rộng | `dt` nhãn trên, `dd` giá trị dưới — **không dùng cột cứng** |
| Dialog xác nhận | `dialog.confirm` | đóng / mở / focus trap | CTO-Q2 |
| Gradient-free code | `.code-block` | thường | `pre` + `overflow-x: auto` |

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

Quy ước chung cho cả 13 màn:

- `<main id="main">` — đích của `.skip-link`.
- Mọi trang (trừ `login`) có `.topbar` + `.page-head`. `login` và `error` dùng layout riêng nhưng **vẫn có brand** (xem §6.13).
- `h1` = một dòng, không in hoa, `--fs-24` (trang thường) hoặc `--fs-20` (dashboard, vì dashboard có số liệu 40px phải nổi hơn tiêu đề).
- Không trang nào có quá **1** vùng `--container` (1400px). Form giới hạn bằng `--container-form` (760px) **bên trong** khung đó.

### 6.1 `GET /login` — `login.html`

Đăng nhập admin. Người dùng thật mở trang này ~1 lần/tháng ⇒ không cần đẹp, cần **không doạ người**.

```
┌───────────────────────────── canvas --f1f1ec ─────────────────────────────┐
│                                                                           │
│                    ┌──────── paper, 380px, radius 2 ────────┐             │
│                    │ llm-router · admin                     │  brand nhỏ  │
│                    │ Đăng nhập                              │  h1 20px    │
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

**Mọi số trên đều đã có trong `DashboardTemplate`** (`src/admin/dashboard.rs:109-131`): `total_cost`, `total_requests`, `total_tokens`, `total_missing`, `total_failed`, `pending`, `keys_live`, `keys_over_warn`, `keys_with_quota`, `aliases_live`, `providers_enabled`, `warn_ratio_pct`. Thiết kế này **không cần query mới** (`tests/usage_query_budget.rs`).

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

```
PROVIDER                                                      [+ Thêm provider]
7 provider · 2 tắt                    ← .lede

┌ .table-wrap ───────────────────────────────────────────────────────────────────────┐
│ PROVIDER          BASE URL                    KEY UPSTREAM  ALIAS BT  TRẠNG THÁI   │
│ deepseek (main)   https://api.deepseek.com    …a91f         2         bật           │
│   · header phụ: 0 ···························                          [Test][Sửa] │
│ my-gateway        https://gw.local/v1         không dùng key 0        tắt   [Bật]   │
└────────────────────────────────────────────────────────────────────────────────────┘
```

- `TRẠNG THÁI`: chỉ 2 giá trị `bật` (`badge ok`) / `tắt` (`badge neutral`). Badge `không dùng key` chuyển thành **chữ phụ trong cột tên** (`.cell-sub`) — nó là mô tả, không phải trạng thái. Đây là sửa lỗi "5 badge cùng tông".
- Nút Test giữ nguyên `hx-post` / `hx-vals` / `hx-target` / `hx-swap`; vùng kết quả `#probe-{{ p.id }}` chuyển vào **dưới hàng**, full-width, style `.probe-result` — kết quả dài (`không lấy được danh sách model · …`) hiện đang nhét trong ô bảng làm hàng cao 3 dòng.
- Badge nguy hiểm của probe giữ `data-result` (test `presets.rs:557` assert `data-model-count`, `:597` assert chuỗi lỗi).
- Base URL: hiện đủ, `word-break` cho domain dài; hành động gom vào 1 ô bên phải, dùng `.button.tiny` — **bỏ** `confirm()` ở đây (xem 6.4).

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

### 6.5 `GET /models` — `models/list.html`
Trường thật: Alias · Provider · Model upstream · Input / 1M · Cached / 1M · Output / 1M · Context · Trạng thái.

```
MODEL ALIAS                                                          [+ Thêm model alias]
9 alias · 7 đang phục vụ · 2 tắt

┌ bảng ──────────────────────────────────────────────────────────────────────────────────┐
│ ALIAS        PROVIDER   MODEL UPSTREAM   INPUT/1M  CACHED/1M  OUTPUT/1M  CONTEXT  TT   │
│ ds-flash     deepseek   deepseek-chat    $0,20     —          $0,80      65 536   phục │
│ · ····················································                      vụ  [Sửa]│
│ ds-pro       deepseek   deepseek-v4-pro  $0,55     $0,055     $2,19      64 000   phục │
│                                                                                  vụ   │
└───────────────────────────────────────────────────────────────────────────────────────┘
```

- Nhãn cột có `.th-unit` (`/1M token`, `USD`) ở dòng phụ 11px — hết cảnh `Input / 1M` chen trong 1 dòng.
- Trạng thái: `phục vụ` (`.badge.ok`) / `tắt` (`.badge.neutral`). Chuỗi `phục vụ` **là chuỗi test** — không đổi thành `bật`.
- Bỏ `hint` lặp dưới từng ô giá (đã có `.th-unit`).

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
│   #model-suggestions  →  ┌ vùng cuộn 180px ────────────────────────┐       │
│                          │ 12 model dùng được qua /chat/completions │       │
│                          │ [deepseek-chat] [deepseek-reasoner] …    │       │
│                          └──────────────────────────────────────────┘       │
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
- `#model-suggestions` là **target htmx** — id này phải giữ (nút ở `models/form.html:54` gọi `/providers/{id}/models`). Nút này đang có `onclick` dài → xem CTO-Q2.
- `.model-hints` (do `providers.rs:1264-1272` sinh) được style thành **vùng cuộn riêng** `max-height: 180px; overflow-y: auto`: danh sách model DeepSeek dài, hiện đẩy nút Lưu xuống rất xa.
- Giữ nguyên chữ lỗi `input vượt mức tối đa … micro-USD / 1M token (1.000 USD).` (test `models` bám `vượt mức tối đa`) và hai chuỗi `— (bằng giá input)`, `0 (miễn phí)` ở bảng list.

### 6.7 `GET /keys` — `keys/list.html`
Cột thật: Nhãn · Key (công khai) · Kỳ / hạn mức · Đã dùng · Request · Rate limit · Hạn dùng · Lần dùng cuối · Trạng thái · (hành động).

```
CLIENT KEY                                                      [+ Tạo client key]
7 key · 6 còn hiệu lực · 1 sắp chạm hạn mức

┌─────────────────────────────────────────────────────────────────────────────────────┐
│ KEY      │ KỲ / HẠN MỨC           │ ĐÃ DÙNG │ REQ   │ RATE LIMIT  │ HẠN DÙNG │ TT  │
├─────────────────────────────────────────────────────────────────────────────────────┤
│ laptop   │ tháng · ▓▓▓▓▓▓▓▓▓░ 92% │ 28 ngày │ 3 120 │ 60 req/phút │ 31/12    │ bật │
│   · sk-…a91f · dùng 5 phút trước                                                    │
│ n8n      │ tháng · ▓▓▓░░░░░░░ 31% │ 28 ngày │ 1 402 │ 60 req/phút │ 31/12    │ bật │
│   · sk-…7c02 · dùng 2 giờ trước                                                     │
│ test-old │ — không đặt hạn mức    │ —       │ 0     │ —           │ 20/11    │ đã  │
│   · sk-…11de · không giới hạn · hết hạn 20/11 · đã thu hồi                          │
└─────────────────────────────────────────────────────────────────────────────────────┘
```

- `HẠN MỨC` = `<progress>` + `92%` (dữ liệu `used_percent` / `quota_usd_micro` đã có sẵn ⇒ **không thêm query**). Ngưỡng: ≥ ngưỡng cảnh báo của key ⇒ `warn`; ≥90% ⇒ `danger`; không đặt hạn mức ⇒ `—` + chữ "không đặt hạn mức", không render thanh.
- Gộp 2 cột cũ (`Key (công khai)`, `Lần dùng cuối`) vào `.cell-sub` dưới nhãn ⇒ 10 → 8 cột. `Rate limit` ở lại vì hay phải so sánh (`60 req/phút` là chuỗi test ở trang chi tiết).
- `TRẠNG THÁI`: `bật` (ok) / `đã thu hồi` (neutral) / `hết hạn` (neutral). **Hết hạn không dùng `danger`** — nó là chuyện bình thường; `danger` để dành cho hành động thu hồi.
- Thu hồi: giữ `onsubmit="return confirm()"` nếu CTO không duyệt Q2; nếu duyệt thì `<dialog class="confirm">`. Dù cách nào cũng phải nói rõ hậu quả: "Client đang dùng key này sẽ nhận 401 ngay."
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
│  sk-8f2c1a…(70 ký tự)…b9de            [ Sao chép ]                        │
│  ↑ mono 14px, break-all, chọn được toàn bộ, KHÔNG nằm trong <input>        │
└───────────────────────────────────────────────────────────────────────────┘

Dùng trong client:
┌ .code-block ──────────────────────────────────────────────────────────────┐
│ export OPENAI_API_KEY=sk-8f2c…                                            │
│ export OPENAI_BASE_URL=http://10.42.0.33:8080/v1                          │
└───────────────────────────────────────────────────────────────────────────┘

Ghi chú này sẽ không hiện lại.  [ Tôi đã lưu key ]  ← nút chính, về /keys
```

- Secret chuyển từ `<input readonly>` sang `<code class="secret-once">` ⇒ thấy được đầu/cuối, chọn được, `word-break: break-all`.
- Nút "Sao chép" cần JS 4 dòng (`navigator.clipboard.writeText`) — CTO-Q2. Nếu không có JS: giữ `.code-block` + hướng dẫn "chọn và Ctrl+C" (vẫn tốt hơn input hiện tại).
- `.code-block` chứa `.env` snippet: **không** chứa secret trong text của tài liệu/test, chỉ render từ biến template.
- Id `plaintext-key` phải giữ (test `client_keys.rs:196`).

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
│ THỜI ĐIỂM        KEY    ALIAS     MODEL UPSTREAM     PROMPT  COMPL  CACHED │
│                                                       token   token  token  │
│ CHI PHÍ  KẾT QUẢ            LATENCY  TTFT                                  │
├───────────────────────────────────────────────────────────────────────────┤
│ 03/12 13:58      laptop ds-flash  deepseek-chat SSE   1 245   318   1 024  │
│ $0,000502  200 ok            1 412 ms  296 ms                             │
│ 03/12 13:52 ⚠    laptop ds-flash  deepseek-chat       —       —     —      │
│ —          502 upstream_error 30 001 ms  —            ← .row-error        │
│ 03/12 13:39      laptop ds-flash  deepseek-chat SSE   —       —     —      │
│ —          200 ok · thiếu usage  2 208 ms  711 ms                         │
└───────────────────────────────────────────────────────────────────────────┘
trang 1 · 100 dòng/trang      [ Về đầu ]  [ Trang tiếp → ]
```

- **11 cột**: gộp `Status` + `Outcome` thành `KẾT QUẢ` (mã HTTP + badge). Đây là cặp luôn đọc cùng nhau.
- `th` có dòng phụ `.th-unit` (`token`) — thay vì nhồi `(token)` vào nhãn.
- `CHI PHÍ` canh phải, mono, 6 chữ số thập phân (test assert `1.234567`, `3.000000`).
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
│ 403                                 ← .stat-value 40px, --ink-3            │
│ Không có quyền vào trang này        ← h1 20px                             │
│ Tài khoản mao@local cần quyền owner.                                      │
│                                                                           │
│ [ Về tổng quan ]  [ Đăng xuất ]                                           │
└───────────────────────────────────────────────────────────────────────────┘
```

- **Extend `base.html`** (đúng điểm 7 của CTO) HOẶC giữ standalone nhưng thêm: `<meta name="referrer" content="same-origin">`, brand, link về `/`. Khuyến nghị: extend `base.html` với `nav = Nav::None` để topbar render không có `aria-current` — chỉ 1 template, không sửa Rust.
- Ràng buộc: `base.html` đọc `base.csrf` trong form logout ⇒ `ErrorTemplate` phải có session. Nếu lỗi xảy ra khi **chưa** có session (401), `/logout` không dùng được ⇒ phương án an toàn hơn: standalone + brand + link về `/`, không cần CSRF. **Chọn phương án này** để không đụng Rust.

### 6.14 `S15` — component inventory (chỉ trong prototype)

Không phải màn thật. Một trang liệt kê **mọi component × mọi trạng thái** để CTO/QA đối chiếu và để Engineer copy markup. Nằm trong `design/prototype/index.html`, khối `[data-screen="components"]`.

---

## 7. Responsive

Breakpoint: **1200 / 1024 / 768 / 480**. Hiện tại chỉ có 768/480 ⇒ khoảng 769–1024 (laptop 13" ở scale 125%) không được xử lý, là chỗ `.dl` và bảng vỡ.

| Vùng | ≥1200 | 1024–1199 | 768–1023 | ≤767 | ≤479 |
|---|---|---|---|---|---|
| `.topbar` | 1 dòng: brand · nav · meta · logout | nav co, meta giữ | 2 dòng: nav xuống dòng riêng, cuộn ngang | 2 dòng, ẩn `.who` | 1 nút menu? **Không** — giữ nav cuộn ngang, không thêm JS |
| `main` | 1400px | 100% − 32px | 100% − 24px | 100% − 24px | 100% − 20px |
| `.stat-strip` | 4 cột | 4 cột | 2 cột | 2 cột | 1 cột (số 40px → 32px) |
| `.grid-2` / `.grid-3` | 2 / 3 cột | 2 / 2 cột | 1 cột | 1 cột | 1 cột |
| Bảng | đủ cột | đủ cột | cuộn ngang trong `.table-scroll` | cuộn ngang | cuộn ngang + cột đầu sticky |
| `.dl` | 2 cột (nếu container ≥520px) | 2 cột | 1 cột | 1 cột | 1 cột |
| `.filters` | 1 hàng 5 ô | 2 hàng | 2 hàng | 1 cột | 1 cột, nút full-width |
| `.quota-bar` | 160px | 160px | 120px | 100% | 100% |
| Nút trong bảng | inline | inline | inline | xuống dòng (`.cell-actions`) | full-width, xếp dọc |

Đã kiểm bằng trình duyệt ở 1440 / 768 / 390: **`document.body.scrollWidth == innerWidth` ở cả 3** (không có cuộn ngang cấp trang); bảng lớn hơn khung thì cuộn **bên trong** `.table-scroll` (768px: khung 734, nội dung 1011).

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

Cách kiểm nhanh cho Engineer/QA:

```js
// dán vào console trên từng trang
[...document.querySelectorAll('body *')].filter(el => {
  const r = el.getBoundingClientRect();
  return r.width > 0 && r.right > innerWidth + 1 &&
    !el.closest('[style*="overflow"], .table-scroll');
}).length                       // phải = 0
document.querySelectorAll('table:not(:has(caption))').length   // phải = 0
```

Tab qua toàn trang: mọi phần tử focus được phải có vòng `2px` nhìn thấy (đã kiểm trên prototype: nav link, nút topbar, nút trang, nút nguy hiểm nhỏ, link trong bảng — cả 5 đều `2px solid #5b3eb8`).

---

## 9. Hợp đồng — những gì KHÔNG được đổi

Đây là danh sách test hiện có bám vào markup/copy. Mọi mục dưới đây **phải còn nguyên sau khi làm lại giao diện**. Danh sách này là đầu vào cho `cargo test` của Engineer, không phải gợi ý.

### 9.1 Class / attribute / id

| Chuỗi | Ở đâu | Ghi chú |
|---|---|---|
| `--accent` trong `app.css` | `tests/admin_auth.rs:384` | tên token phải tồn tại; giá trị đổi được |
| `.banner.error` (class `banner error`) | `tests/client_keys.rs:193` | giữ 2 class này, đúng thứ tự |
| `id="plaintext-key"` | `client_keys.rs:196` | |
| `data-quota-banner` | `dashboard_usage.rs:1521,1530,1542` | thuộc tính trên banner quota |
| `data-request-id="…"` | `dashboard_usage.rs` | trên `<tr>` của usage |
| `data-model-count="2"`, `data-result` | `presets.rs:557,597` | **sinh từ `providers.rs`** |
| `hx-post` / `hx-vals` / `hx-target` / `hx-swap` + `#probe-{id}` | `presets.rs` | nút Test provider |
| `<option value="day" selected>` | `client_keys.rs:410` | **khớp nguyên chuỗi**: không thêm attr vào `<option>`, đúng 1 space trước `selected` |
| `<option value="{slug}" selected>` | `presets.rs:139`, `:706` | cùng quy tắc |
| `<select name="preset">` + `<option …>Label</option>` | `presets.rs` parse regex | không đổi cấu trúc select |

### 9.2 Chuỗi hiển thị (copy)

| Chuỗi | Test |
|---|---|
| `Tổng quan` | `admin_auth.rs` |
| `Email hoặc mật khẩu không đúng` | `admin_auth.rs:127` |
| `tạm khoá` | `admin_auth.rs:182` |
| `3.000000`, `1.234567` (6 chữ số thập phân) | `dashboard_usage.rs` |
| `4 500`, `1 000` (**thin space** U+202F, không phải space thường) | `dashboard_usage.rs` |
| `900 ms` (số + space + `ms`) | `dashboard_usage.rs` |
| `request upstream không trả usage` | `dashboard_usage.rs` |
| `Chưa có request nào trong 14 ngày` | `dashboard_usage.rs` |
| `Không có request nào khớp bộ lọc` | `dashboard_usage.rs` |
| `>ok<` | `dashboard_usage.rs` |
| `phiên này` | `dashboard_usage.rs` |
| `Router nội bộ` | `dashboard_usage.rs` |
| `Client key còn hiệu lực` | `dashboard_usage.rs` |
| `1 client key` (trong banner quota) | `dashboard_usage.rs:1547` |
| `Số ngày lưu usage`, `1–100` (en dash) | `dashboard_usage.rs` |
| `Tên mới` | `dashboard_usage.rs` |
| `5.000000 USD`, `60 req/phút` | `client_keys.rs:403,404` |
| `đã bị thu hồi` | `client_keys.rs:254` |
| `n8n` | `client_keys.rs` |
| `deepseek-flash`, `deepseek-v4-pro`, `deepseek-chat`, `usage-a` | `presets.rs`, `models.rs` |
| `auth_kind='none'` / `không dùng key` | `presets.rs` |
| `provider trả /models công khai`, `key chỉ được kiểm khi gọi chat`, `401/403`, `không phản hồi kịp`, `không lấy được danh sách model` | `presets.rs` |
| `— (bằng giá input)`, `0 (miễn phí)` | `models.rs` |
| `đã tồn tại` | `models.rs` |
| `vượt mức tối đa` (chữ thường) | `models.rs` |
| `phục vụ` | `models.rs` |
| `key_revoked`, `key_expired`, `unauthorized` | `client_keys.rs` |
| **không** được chứa `sk-upstream-`, `Bearer ` | `dashboard_usage.rs:1407` (trang `/usage`) |

### 9.3 Nếu buộc phải đổi copy

Chỉ 3 chỗ tôi đề nghị đổi, và đều **không** nằm trong danh sách trên:

| Hiện tại | Đề nghị | Vì sao |
|---|---|---|
| `badge` trơn cho `tắt`, `đã thu hồi`, `hết hạn` | `.badge.neutral` | hiện trùng tông với `bật` |
| `Phụ` / cột trống ở cuối bảng | `Hành động` (`sr-only` cho `<th>`) | cột hành động không có tên cho screen reader |
| `banner info` cho flash thành công | `banner ok` | "Đã lưu" màu xanh dương thông tin là sai nghĩa — **cần CTO-Q1** vì phải sửa `src/admin/view.rs` + call site |

---

## 10. Việc Engineer phải làm (checklist theo tệp)

Thứ tự có chủ đích: token trước, component sau, màn cuối; test chạy sau mỗi nhóm.

**Bước 1 — token (không đổi markup)**
- [ ] `src/static/app.css`: thay khối `:root` bằng bảng §4.1; thêm `@media (prefers-color-scheme: dark)` §4.2; `color-scheme: light dark`.
- [ ] Xoá 19 mã màu hard-code ngoài `:root` (danh sách ở §2.4 dòng 12), thay bằng token.
- [ ] Giữ nguyên tên `--accent` (test).
- [ ] `cargo test` → phải xanh trước khi sang bước 2 (CSS chỉ bị test ở 1 assert).

**Bước 2 — component CSS (không đổi markup)**
- [ ] `.skip-link`, `.sr-only`, `main#main`.
- [ ] Bảng: `.table-wrap`/`.table-scroll` (thead sticky, `.table-dense`, `.row-error`, `.cell-primary`, `.cell-sub`, `.th-unit`, `.num`, `.mono`).
- [ ] `.badge.*` + `.tag`, `.banner.*`, `.button.*`, `.field.*`, `.stat-strip`, `.quota` + `progress.quota-bar`, `.empty`/`.empty-steps`, `.pager`, `.dl` (1 cột), `.summary`, `.filters`.
- [ ] Media query 1200/1024/768/480 theo §7 + `prefers-reduced-motion` + `prefers-contrast`.

**Bước 3 — template (markup)**
- [ ] `base.html`: `main id="main"`, `.skip-link`, topbar mới, `role` cho banner flash.
- [ ] `login.html`, `error.html` (§6.1, §6.13 — error thêm brand + referrer + link về `/`).
- [ ] `dashboard.html` (§6.2).
- [ ] `providers/list.html`, `providers/form.html` (§6.3, §6.4) — **giữ hx-***.
- [ ] `models/list.html`, `models/form.html` (§6.5, §6.6) — thêm trạng thái rỗng 3 bước.
- [ ] `keys/list.html`, `keys/form.html`, `keys/reveal.html` (§6.7–6.9) — **giữ `<option value="day" selected>`**.
- [ ] `usage/list.html` (§6.10) — gộp Status vào Kết quả, 2 trạng thái rỗng, sticky head, pager.
- [ ] `settings/form.html`, `sessions/list.html` (§6.11, §6.12).
- [ ] `macros.html`: `badge_bat_tat` dùng `.badge.ok`/`.badge.neutral`.

**Bước 4 — Rust (chỉ khi CTO duyệt, xem §12)**
- [ ] `src/admin/providers.rs:1256-1278`: class `button tiny secondary` cho model hints; giữ `data-model`, `type="button"`.
- [ ] `src/admin/view.rs`: helper echo USD (`micro → $x,xx`) cho §6.6; helper `used_percent` → class ngưỡng cho §6.7 (nếu chưa có).
- [ ] KHÔNG đụng route, KHÔNG thêm query (bảng usage có budget query — `tests/usage_query_budget.rs`).

**Bước 5 — kiểm**
- [ ] `cargo test` (toàn bộ) xanh.
- [ ] `cargo clippy -- -D warnings`, `cargo fmt --check`.
- [ ] 3 độ rộng 390/768/1440: script §8 trả 0, `table:not(:has(caption))` trả 0.
- [ ] Tab qua 13 màn: mọi focus có vòng 2px.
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

## 12. Cần CTO quyết (4 câu)

| # | Câu hỏi | Phương án A (khuyến nghị) | Phương án B | Chênh lệch |
|---|---|---|---|---|
| **Q1** | Flash thành công hiện render `banner info` (xanh dương = "thông tin"), trong khi nó là "Đã lưu". Prototype dùng `banner ok`. Sửa được không? | Đổi `flash_from()` trả `(level, text)`; `base.html` đọc level. ~15 dòng, chạm `src/admin/view.rs` + 5 tệp handler (`providers.rs`, `models.rs`, `keys.rs`, `settings.rs`, `usage.rs`) | Giữ `banner info` | A đúng nghĩa nhưng **vượt phạm vi "chỉ template + view.rs"**. B zero-risk nhưng để lại lỗi nghĩa. **Nếu B: prototype S03/S04 coi như sai, Engineer dùng `.banner info`** |
| **Q2** | Cho phép JS nhỏ (~14 dòng, không framework, không CDN) để: `<dialog>` xác nhận thu hồi (thay `onsubmit="confirm()"`), nút Copy ở màn reveal, điền model-hints? | Cho phép, 1 tệp `static/app.js` mới (hoặc inline trong `base.html`), vẫn 0 build step | Không JS: giữ `confirm()`, dùng `.code-block` để chọn tay, giữ `onclick` ở model hints | Không có A: 6 chỗ `confirm()` vẫn là inline handler (điểm 8 của CTO chỉ sửa được một nửa), màn reveal vẫn khó copy. Không có B: vẫn còn JS inline, nhưng **không phải viết thêm gì** |
| **Q3** | Gộp toàn bộ vào `src/static/app.css` (1 file, ~1300 dòng) hay thêm file mới? | Gộp 1 file. Whitelist static chỉ phục vụ `app.css` + `htmx.min.js`, thêm file phải sửa Rust | Thêm `app2.css` + sửa whitelist | A: diff lớn nhưng 0 rủi ro serve. B: diff nhỏ, 1 chỗ đụng logic static — cần test riêng |
| **Q4** | `error.html` extend `base.html` (cần session để có CSRF cho form logout) hay standalone có brand? | Standalone + brand + `referrer` + link về `/` (0 dòng Rust) | Extend `base.html`, `ErrorTemplate` phải mang session/csrf | A an toàn cho lỗi 401 (chưa có session). B đẹp hơn nhưng có thể panic/500 khi render lỗi 401 |

Ngoài 4 câu trên, tôi **không** đề xuất thêm: không màn hình mới, không tính năng mới, không đổi route, không đổi schema.

---

## 13. Bàn giao

| Mục | Ở đâu |
|---|---|
| Spec này | `docs/ui.md` |
| Prototype (15 khối màn) | `design/prototype/index.html` |
| Design system (CSS đầy đủ) | `design/prototype/prototype.css` |
| Danh sách chỗ phải sửa | §10 |
| Danh sách không được đổi | §9 |
| 4 câu cần quyết | §12 |

Sau khi CTO duyệt §3 (hướng) + trả lời Q1–Q4, Designer chốt spec (sửa lại phần nào bị Q1/Q2 ảnh hưởng), rồi mới chuyển Engineer. Nếu CTO chọn hướng B (§3.2), §4–§8 phải làm lại bảng màu và kiểm lại 12 cặp tương phản — phần §9, §10 vẫn giữ nguyên.
