# `scripts/issue-gate.mjs` — cổng ghi trạng thái theo verdict review

Wrapper mỏng quanh `multica issue status`: nó đọc comment của issue, tìm verdict
review gần nhất, và chỉ ghi trạng thái khi verdict đó là PASS của reviewer. Mục
đích là bỏ hẳn đường "ghi tay `done` sau khi CTO PASS", vốn đã hai lần đóng issue
khi verdict gần nhất là FAIL (HYP-139, HYP-145).

## `done` = PR xanh + head khớp verdict

Đây là luật của cổng, không phải điều cần nhớ (HYP-465):

> Muốn ghi `done`, **cả hai** phải đúng: (1) verdict gần nhất là PASS của
> reviewer, và (2) PR có head đúng `Head SHA:` mà verdict ghi đang **xanh**.

Lý do có điều kiện thứ hai: HYP-464 / PR #59 được gate ghi `done` lúc 00:34:55
trong khi job `fmt + clippy + test` còn đang chạy, và job đó chết lúc 00:35:56
với `error[E0599]` (`src/cost.rs:621`, `str::from_utf8` không hợp lệ trên Rust
1.83 mà CI pin). Verdict QA và verdict CTO đều PASS trên đúng head đó — cả hai
chỉ kiểm bằng toolchain local (1.100.1), không ai đọc kết quả CI trên GitHub.
Kết quả: issue `done` nhưng PR đỏ, chưa merge; CEO phải trả issue về
`in_progress`.

Cổng **không** dùng `gh pr list` của repo hiện tại: nó chạy trong workdir của
 từng agent, nên repo theo `cwd` có thể là repo khác hẳn issue đang xét. Thay vào
đó nó lấy **link PR nêu trong comment** của issue
(`https://github.com/<owner>/<repo>/pull/<n>`), khử trùng lặp, mới nhất trước, và
đọc tối đa 5 PR bằng `gh pr view <n> --repo <owner>/<repo> --json number,headRefOid,statusCheckRollup,mergeStateStatus,state,url`
(một lần gọi cho mỗi PR, chỉ đọc, không lệnh `gh` nào ghi lên GitHub). `--pr <n|url>`
chỉ đúng PR cần kiểm và bỏ hẳn bước dò — dùng khi một comment nêu nhiều link, hoặc
khi link PR không nằm trong comment. Chặn khi:

| Trạng thái | `CI→` | Vì sao chặn |
|---|---|---|
| Một check `FAILURE` / `TIMED_OUT` / `CANCELLED` / `ACTION_REQUIRED` / `ERROR` | `RED` | head này đỏ, `done` là sai |
| Còn check chưa `COMPLETED`, hoặc `state` là `PENDING`/`EXPECTED` | `PENDING` | CI chưa có kết quả — đúng lúc HYP-464 bị ghi `done` |
| PR không có check nào trên head đó | `NO_CHECKS` | chưa ai kiểm head này, không phải "xanh" |
| Không có PR nào được nêu trong comment | `NO_PR_LINK` | không có gì để đọc CI; dán link PR, `--pr`, hoặc `--no-ci` |
| Các PR đã kiểm không có head đúng `Head SHA:` | `NO_PR` | verdict duyệt một head không có bằng chứng CI (stderr in cả head của từng PR đã kiểm) |
| Không xác định được head: verdict không ghi `Head SHA:` | `NO_HEAD` | verdict chưa từng ghim head nó duyệt — không có gì để đối chiếu, và cổng **không** mượn head của comment khác |

`mergeStateStatus` **được in ra nhưng không chặn** (quyết định của CTO trong plan
HYP-465): để nó chặn thì cổng phụ thuộc thời điểm merge queue (`BEHIND`,
`BLOCKED` đổi liên tục), trong khi điều kiện nghiệm thu chỉ nói CI + head khớp.
Đừng "sửa" thành chặn khi chưa có quyết định mới.

`Head SHA:` lấy từ **duy nhất chính comment verdict** (đó là head được duyệt).
Không có fallback sang comment bàn giao: verdict không ghi head thì cổng trả
`NO_HEAD` và từ chối (D1 của vòng review HYP-465). Mượn head của comment do người
khác viết rồi ghi `done` chính là hình dạng HYP-464 lùi một tầng — một PASS được
áp lên head mà nó chưa từng nêu. Head so theo tiền tố, nên `Head SHA: 0f51ce0`
khớp `headRefOid` đầy đủ.

Cổng CI **chỉ áp cho status cần verdict**: `done`, và mọi status khi có
`--require-verdict`. `in_review` (bàn giao, chưa ai review) và `in_progress`
(gửi trả để sửa) phải ghi được kể cả khi CI đỏ — đó chính là hai đường dùng để
*đi tới* một head xanh.

`--no-ci` bỏ qua bước này **một cách tường minh** (repo không có CI/PR), in cảnh
báo ra cả stdout và stderr, và không gọi `gh`. Nó không phải mặc định, và lý do
bỏ qua không được ghi vào output của lần chạy sau.

## Dùng

```bash
node scripts/issue-gate.mjs <status> --issue <issue-id> [--dry-run] [--allow-qa] [--no-ci] [--pr <n|url>] [--require-verdict]
```

`status` ∈ `done | in_progress | in_review | blocked | cancelled`. Script gọi
`$MULTICA_CLI_PATH` (không rơi về `multica` trên PATH khi biến này có giá trị),
và chỉ dùng `--output json`. Lệnh `gh` lấy từ `$ISSUE_GATE_GH` khi biến này có
giá trị (test dùng để không bao giờ chạm `gh` thật).

**Verdict là điều kiện bắt buộc cho `done`.** Với status khác, verdict vẫn được
đọc và in ra (dòng đầu vẫn là `PASS→allow` / `FAIL→allow`), nhưng cổng cho qua —
vì workflow cần ghi `in_review` **trước khi** có verdict nào (bàn giao) và
`in_progress` **sau** một FAIL (gửi trả để sửa). Chặn hai đường đó sẽ làm cổng
tự khoá workflow. `--require-verdict` áp luật verdict (và luật CI đi kèm) cho mọi
status khi cần chặt hơn.

| Exit | Nghĩa | Có ghi trạng thái? |
|---|---|---|
| `0` | Qua cổng: verdict gần nhất là PASS của reviewer **và** PR xanh/khớp head (hoặc `--no-ci`), hoặc status không bắt buộc verdict; đã ghi — hoặc `--dry-run` | có, đúng **một** lần (trừ `--dry-run`) |
| `1` | Bị chặn: chưa có verdict / verdict gần nhất là FAIL / người viết không phải reviewer / CI đỏ, chưa xong, không có PR/không có link PR / không đọc được CI vì `gh` thiếu, chưa đăng nhập hoặc lỗi mạng | **không** — lý do in ra stderr |
| `2` | Không kết luận được: sai tham số, đọc comment lỗi/JSON hỏng, JSON của `gh` hỏng, hoặc platform từ chối lệnh ghi (`Request conflict`, `workflow_step_moved`) | không retry |

## Ai là reviewer hợp lệ

Verdict chỉ được tính khi `author_id` là:

- CTO `b66756f8-9fea-4c67-8c5a-b63fa0de101b`
- CEO `40648c92-8a5b-4b0d-b29e-5689ce73bed7`

Verdict `## QA — PASS` / `## QA — FAIL` của agent QA
(`6cd8ed40-40fc-4231-be2a-adaae79e74d4`) chỉ được tính khi chạy với `--allow-qa`.

Comment của Engineer/QA tự viết `## Duyệt CTO — PASS` **không** mở được cổng —
đây chính là lớp chống sự cố HYP-139. Vì vậy khi bị chặn với lý do
`verdict không phải của reviewer`, việc cần làm là xin CTO verdict thật, không
phải sửa script.

## Verdict được nhận diện thế nào

Một dòng **bắt đầu** bằng heading chứa nhãn + kết luận:

```
## Duyệt CTO — PASS
## Duyệt CTO — FAIL
### **Duyệt CTO - FAIL**      ← vẫn nhận: ###, in đậm, gạch ngang ngắn
## QA — PASS                  ← chỉ khi có --allow-qa
```

Nhắc tới verdict trong câu văn hoặc trích dẫn (`> ## Duyệt CTO — FAIL`) không
được tính. Với mỗi comment, verdict ở dòng khớp đầu tiên là verdict của comment
đó; giữa các comment, `created_at` lớn nhất thắng (cùng thời điểm thì comment
xuất hiện sau trong response thắng).

## Vì sao đọc cả reply, không chỉ root

Reviewer trả lời verdict ngay trong thread bàn giao — HYP-354 là ví dụ:
`## Duyệt CTO — FAIL` là *reply* của comment bàn giao, không phải comment gốc.
Đọc `--roots-only` sẽ không thấy verdict nào và cổng khoá vĩnh viễn. Script đọc
bằng `--full` (list mặc định còn *fold* thread đã resolve về root + kết luận, đủ
để nuốt mất một verdict nằm giữa thread).

Hệ quả cần biết: script chỉ thấy những gì CLI trả về. Nếu một issue có lịch sử
comment bị CLI cắt bớt, cổng đánh giá trên phần đọc được — hãy dùng `--dry-run`
khi nghi ngờ, nó in ra đúng verdict mà cổng đang dựa vào.

## Verdict bị bỏ qua

Khi `--allow-qa` không bật, verdict `## QA — …` là verdict **bị loại**: chúng vẫn
được nhắc bằng một dòng `bỏ qua: …` để người đọc biết cổng đã thấy và không dùng
chúng. Dòng đó trỏ vào đúng verdict bị loại **cuối cùng**, không bao giờ trỏ lại
verdict đang được dùng — ca bình thường là QA kết luận trước rồi CTO kết luận
sau, nên lấy "verdict cuối của danh sách" sẽ trỏ nhầm vào chính CTO PASS.

## Test

```bash
node --test scripts/issue-gate.test.mjs
```

69 case, không cần mạng và không gọi `multica`/`gh` thật: cả hai CLI được thay
bằng shim bash trên `PATH` ghi lại argv + trả fixture JSON (shim `gh` trả fixture
theo từng số PR). Bất biến quan trọng nhất mà test khoá: **khi bị chặn thì
`issue status` không được gọi một lần nào**, và khi platform từ chối thì chỉ có
đúng một lần thử.

Ca hồi quy của HYP-465 dựng lại đúng sự cố HYP-464: verdict PASS của CTO trên
đúng `Head SHA:` của PR, `statusCheckRollup` có một check `FAILURE` ⇒ cổng phải
`exit 1` và không ghi `done`. Các ca cạnh đó: check `IN_PROGRESS`, rollup rỗng,
PR head lệch verdict (stderr in cả hai SHA), không có link PR
(`NO_PR_LINK`), `--pr` chỉ đúng PR, giới hạn 5 PR, `mergeStateStatus: DIRTY` chỉ
báo không chặn, `--no-ci` (kể cả `--no-ci` + verdict FAIL: vẫn `exit 1` —
`--no-ci` không làm yếu luật verdict), `in_review` và `in_progress` khi CI đỏ
(phải qua, không gọi `gh`), verdict PASS **không** ghi `Head SHA:` ⇒ `NO_HEAD`
(`exit 1`, không ghi, không gọi `gh` — đây là D1 của vòng review đầu),
`--require-verdict` áp CI cho status khác, `Head SHA` ngắn, và ba dạng lỗi `gh`
(exit ≠ 0 ⇒ `exit 1`, JSON hỏng ⇒ `exit 2`). CI chạy job `issue-gate` trong
`.github/workflows/ci.yml`.
