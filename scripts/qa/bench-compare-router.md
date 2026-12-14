# `bench-compare-router.mjs` — đo A/B rsrouter vs 9Router

Harness so sánh **router của mình** (`rsrouter.maobui.com`) với **9Router** (`router.maobui.com`) trên
cùng alias, cùng body request, để trả lời hai câu (HYP-472):

1. **G1 — tốc độ:** TTFT, latency tổng, output tokens/s khác nhau bao nhiêu, có nằm trong biên nhiễu không.
2. **G2 — hành vi:** hai bên có trả lời *cùng một model* và *cùng một prompt* không, hay một bên chèn
   thêm prompt / xử lý thêm trước khi gọi upstream.

Dev-only, **không** wire vào CI: gọi mạng thật và cần client key (`docs/ci.md`). Cùng tiền lệ với
`scripts/qa/*probe.mjs`.

## Chạy

```bash
# key chỉ qua biến môi trường — không bao giờ đặt trong file thuộc repo
export RSROUTER_BASE_URL=https://<host-rsrouter>/v1
export RSROUTER_API_KEY=...        # tên biến, giá trị chỉ nằm trong process
export NINEROUTER_BASE_URL=https://<host-9router>/v1
export NINEROUTER_API_KEY=...

node scripts/qa/bench-compare-router.mjs --samples 10 --mode both \
  --out scripts/qa/results/bench-$(date +%Y%m%d-%H%M)
```

Thiếu một trong hai key → exit `2`, không gọi gì.

### Tham số

| Cờ | Mặc định | Ý nghĩa |
|---|---|---|
| `--samples N` | `10` | số mẫu **mỗi ô** (endpoint × alias × mode), đã bỏ warm-up |
| `--warmup N` | `1` | số request warm-up mỗi ô, **không** tính vào thống kê |
| `--aliases a,b` | `ds-flash,ds-pro` | alias cần đo |
| `--mode` | `both` | `stream` \| `nonstream` \| `both` |
| `--gap-ms N` | `200` | nghỉ giữa hai request (tránh dồn hàng ở upstream) |
| `--timeout-ms N` | `180000` | timeout mỗi request |
| `--max-tokens N` | — | ép `max_tokens` cho mọi prompt (dùng khi muốn rút ngắn) |
| `--prompts a,b` | tất cả | chỉ chạy một số prompt (vd `p5-echo-system,p6-identity` khi soi nội dung chèn) |
| `--usage-db <path>` | — | đối chiếu với `usage_log` của rsrouter (SQLite, mở **read-only**) |
| `--out <dir>` | `scripts/qa/results/bench-<ts>` | nơi ghi kết quả |
| `--full-text` | tắt | ghi **toàn bộ** text trả lời vào JSONL (mặc định cắt 600 ký tự) |

### Bộ prompt (cố định, trong file)

`p1-short-vi` (ngắn) · `p2-reason-math` (suy luận) · `p3-code-rust` (code) · `p4-long-vi` (**~400 từ**, đầu ra dài)
· `p5-echo-system` (yêu cầu lặp lại nguyên văn instruction nhận được — **không** gửi system message)
· `p6-identity` (hỏi thẳng model là gì — **không** gửi system message).

`p1..p4` gửi kèm **một** system message cố định; `p5`,`p6` cố tình **không** có system message để
instruction do router chèn (nếu có) không bị lẫn với system message của client.

Body được dựng **một lần** rồi dùng nguyên văn cho cả hai endpoint ⇒ `usage.prompt_tokens` so sánh được
theo từng prompt.

## Đọc kết quả

Ghi ra `<out>/`:

- `results.jsonl` — 1 dòng / sample: `endpoint, alias, mode, prompt, ok, status, ttftMs, latencyMs,
  prompt_tokens, completion_tokens, cached_tokens, tokensPerSec, model, usage, text` (đã cắt), `error`.
- `summary.json` — thống kê theo ô + bảng Δ `prompt_tokens`.
- `report.md` — bảng markdown của cả hai.

Thống kê dùng **median + p95 + min/max** (không chỉ mean) vì phân phối latency lệch phải; `n` = số mẫu
thành công của ô.

**Phát hiện chèn prompt:** so Δ `prompt_tokens` của cùng một prompt giữa hai endpoint.
Δ **hằng số** trên mọi prompt ⇒ một bên chèn một khối cố định. Δ **biến thiên theo prompt** ⇒ khác
tokenizer/param, không phải chèn. Δ = 0 ⇒ cùng prompt.

**TTFT chỉ có ở `--mode stream`** (non-stream không có mốc "byte đầu tiên của câu trả lời"); với
non-stream chỉ đọc `latencyMs` tổng.

## Ghi chú độ tin cậy (flaky)

- Đo **live** qua internet + upstream thật (opencode-go): nhiễu mạng và nhiễu upstream là **không loại bỏ
  được**. Vì vậy: so **median/p95**, không so mean; chênh lệch < ~10–15% giữa hai bên coi là **nhiễu**.
- Chạy **tuần tự**, không song song: hai request đồng thời sẽ tranh băng thông và làm sai cả hai số.
- Cùng một phiên đo phải chạy **liền mạch, cùng một máy, cùng khung giờ** — đừng so số của lần chạy này
  với lần chạy khác.
- Prompt set chia vòng (`prompt[i % 6]`) nên `--samples 10` cho mỗi prompt 1–2 mẫu: đủ để so prompt_tokens,
  **không** đủ để kết luận riêng cho từng prompt.
- Kết quả phụ thuộc upstream đang nhanh/chậm; luôn ghi `startedAt` (có trong `summary.json`).

## Bảo mật

- Key đọc từ **env**, không có tham số dòng lệnh cho key (không lọt vào `ps`/history).
- Mọi artefact được **mask** key trước khi ghi; nếu key vẫn xuất hiện, script **abort** thay vì ghi file.
- Không ghi header request, không ghi `authorization`.
