# `scripts/issue-gate.mjs` — cổng ghi trạng thái theo verdict review

Wrapper mỏng quanh `multica issue status`: nó đọc comment của issue, tìm verdict
review gần nhất, và chỉ ghi trạng thái khi verdict đó là PASS của reviewer. Mục
đích là bỏ hẳn đường "ghi tay `done` sau khi CTO PASS", vốn đã hai lần đóng issue
khi verdict gần nhất là FAIL (HYP-139, HYP-145).

## Dùng

```bash
node scripts/issue-gate.mjs <status> --issue <issue-id> [--dry-run] [--allow-qa] [--require-verdict]
```

`status` ∈ `done | in_progress | in_review | blocked | cancelled`. Script gọi
`$MULTICA_CLI_PATH` (không rơi về `multica` trên PATH khi biến này có giá trị),
và chỉ dùng `--output json`.

**Verdict là điều kiện bắt buộc cho `done`.** Với status khác, verdict vẫn được
đọc và in ra (dòng đầu vẫn là `PASS→allow` / `FAIL→allow`), nhưng cổng cho qua —
vì workflow cần ghi `in_review` **trước khi** có verdict nào (bàn giao) và
`in_progress` **sau** một FAIL (gửi trả để sửa). Chặn hai đường đó sẽ làm cổng
tự khoá workflow. `--require-verdict` áp luật verdict cho mọi status khi cần
chặt hơn.

| Exit | Nghĩa | Có ghi trạng thái? |
|---|---|---|
| `0` | Qua cổng: verdict gần nhất là PASS của reviewer, hoặc status không bắt buộc verdict; đã ghi — hoặc `--dry-run` | có, đúng **một** lần (trừ `--dry-run`) |
| `1` | Bị chặn: chưa có verdict / verdict gần nhất là FAIL / người viết không phải reviewer | **không** — lý do in ra stderr |
| `2` | Không kết luận được: sai tham số, đọc comment lỗi/JSON hỏng, hoặc platform từ chối lệnh ghi (`Request conflict`, `workflow_step_moved`) | không retry |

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

36 case, không cần mạng và không gọi `multica` thật: CLI được thay bằng shim
bash trên `PATH` ghi lại argv + trả fixture JSON. Bất biến quan trọng nhất mà
test khoá: **khi bị chặn thì `issue status` không được gọi một lần nào**, và khi
platform từ chối thì chỉ có đúng một lần thử. CI chạy job `issue-gate` trong
`.github/workflows/ci.yml`.
