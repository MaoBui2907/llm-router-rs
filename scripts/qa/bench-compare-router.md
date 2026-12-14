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
| `--warmup N` | `1` | số **vòng** warm-up mỗi ô; 1 vòng = **đủ 6 prompt** (mỗi prompt được làm nóng), không tính vào thống kê |
| `--aliases a,b` | `ds-flash,ds-pro` | alias cần đo |
| `--mode` | `both` | `stream` \| `nonstream` \| `both` |
| `--gap-ms N` | `200` | nghỉ giữa hai request (tránh dồn hàng ở upstream) |
| `--timeout-ms N` | `180000` | timeout mỗi request |
| `--max-tokens N` | — | ép `max_tokens` cho mọi prompt (dùng khi muốn rút ngắn) |
| `--prompts a,b` | tất cả | chỉ chạy một số prompt (vd `p5-echo-system,p6-identity` khi soi nội dung chèn) |
| `--usage-db <path>` | — | đối chiếu với `usage_log` của rsrouter (SQLite, mở **read-only**): lọc `ts >= mốc bắt đầu bài đo` tính bằng **unix ms** (cột `usage_log.ts` là ms — `migrations/0001_init.sql:125`), tách theo `alias`+`stream`; in ra `rowsFromDb` / `rowsOutsideWindow` / `byCell` và bảng so harness ↔ DB (`comparedToHarness`). Không phân biệt được request của bài đo với traffic khác cùng alias trong cùng cửa sổ |
| `--out <dir>` | `--recompute`: **thư mục nguồn**; live: `scripts/qa/results/bench-<ts>` | nơi ghi kết quả (khi `--recompute` mà không có `--out` thì ghi **tại chỗ**, không tạo thư mục mới) |
| `--full-text` | tắt | ghi **toàn bộ** text trả lời vào JSONL (mặc định cắt 600 ký tự) |
| `--recompute <dir[,dir]>` | — | **không gọi mạng**: tính lại `summary.json` + `report.md` từ `results.jsonl` đã commit (raw data **không** bị ghi lại) |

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

- `results.jsonl` — 1 dòng / sample: `endpoint, alias, mode, prompt, ok, status, ttftMs, ttftAnyMs, latencyMs,
  prompt_tokens, completion_tokens, cached_tokens, reasoning_tokens, max_tokens_cap, endToEndTps, genTps,
  hitReasoningCap, model, usage, text` (đã cắt), `error`.
- `summary.json` — thống kê theo ô, bảng `paired` (so khớp từng prompt) + bảng Δ `prompt_tokens` + `usageDbCheck`.
- `report.md` — bảng markdown của cả hai.

### Đại lượng nào so sánh được (quan trọng)

Bản đầu của harness có ba lỗi đo đã bị QA bắt (`docs/bench.md §G1`); đừng lặp lại:

| đại lượng | dùng để so? | lý do |
|---|---|---|
| `ttftAnyMs` → **TTFT byte đầu** | **có** | delta đầu tiên (content *hoặc* reasoning); có ở 10/10 mẫu stream |
| `ttftMs` → TTFT content | **không** | `null` khi reasoning ăn hết `max_tokens` ⇒ rơi mẫu, đẩy median lệch |
| `endToEndTps` = completion ÷ **toàn bộ** latency | **có** | hai bên sinh khác lượng token vẫn so được |
| `genTps` = completion ÷ (latency − ttftAny) | tham khảo | chỉ có khi có byte đầu |
| `latencyMs` một mình | **không** | phụ thuộc lượng output; luôn in kèm `completion_tokens` |

Thống kê: **median + p95 + min/max**, percentile nội suy tuyến tính (`idx = (n−1)·p/100`) — nearest-rank
làm `p95 == max` với mọi `n ≤ 20`, tức không phải p95. `n` là **per-stat** (in kèm từng ô).

**Phát hiện chèn prompt:** so Δ `prompt_tokens` của cùng một prompt giữa hai endpoint.
Δ **hằng số** trên mọi prompt ⇒ một bên chèn một khối cố định. Δ **biến thiên theo prompt** ⇒ khác
tokenizer/param, không phải chèn. Δ = 0 ⇒ cùng prompt.

**TTFT chỉ có ở `--mode stream`** (non-stream không có mốc "byte đầu tiên của câu trả lời"); với
non-stream chỉ đọc `latencyMs` tổng — và chỉ so khi lượng output tương đương, tốt nhất là dùng `endToEndTps`.

### Tính lại từ dữ liệu đã commit

```bash
node scripts/qa/bench-compare-router.mjs --recompute scripts/qa/results/bench-20261214
# nhiều thư mục (KHÔNG có --out) → mỗi thư mục được tính lại từ raw của CHÍNH NÓ và ghi tại chỗ:
node scripts/qa/bench-compare-router.mjs --recompute scripts/qa/results/bench-20261214,scripts/qa/results/probe-echo-20261214
# nhiều thư mục + --out <dir>  → gộp tất cả vào một bảng tổng tại <dir> (không ghi vào thư mục nguồn)
node scripts/qa/bench-compare-router.mjs --recompute dir1,dir2 --out /tmp/merged
```

Không cần key, không gọi mạng, **không** ghi lại `results.jsonl` (đó là bằng chứng).

**QA Q-17:** trước đây `--recompute dir1,dir2` gộp **mọi** thư mục rồi ghi vào `dir1`, tức là thay bằng chứng của lần
chạy `dir1` (80 mẫu) bằng bảng gộp 212 mẫu — mất `startedAt`/phạm vi mẫu của lần đo đó. Nay: nhiều dir **không** `--out`
thì mỗi dir ghi bảng của **chính nó**; muốn bảng gộp thì phải nói rõ bằng `--out`.

Cam kết chính xác (Q-13 — bản trước hứa "byte-identical" chung chung, sai): sau `--recompute`,

- **toàn bộ số tính ra** (cells, paired, `promptTokenDelta`, `usageDbCheck`) trùng khớp từng số với bản đã commit;
- `startedAt` **và** `source` giữ nguyên giá trị đã commit — chúng mô tả **lần chạy sinh ra dữ liệu**, không phải ai
  viết file aggregate (Q-15: hai thư mục post-hotfix từng bị lần recompute trung gian ghi đè);
- ⇒ `summary.json` + `report.md` tái sinh **byte-identical**; `git status` phải trống sau khi chạy. Chỉ khi bạn vừa đổi
  **cách tính** thì `git diff` mới có số khác — đó mới là thay đổi phương pháp thật.

Dùng khi tranh luận một con số: sửa cách tính rồi `--recompute` lại chính raw data cũ, thay vì chạy lại bài đo.

### Kiểm chứng đường `--usage-db` không cần DB thật

Dựng fixture từ **chính** `migrations/0001_init.sql` (mốc thời gian **ms**), gồm: 5 dòng trong cửa sổ bài đo, 5 dòng
ngoài cửa sổ với số liệu vô lý (TTFT 30 000 ms / latency 60 000 ms), 3 dòng alias khác cùng cửa sổ. Kỳ vọng:
`rowsFromDb` **8**, `rowsOutsideWindow` **5**, `byCell["ds-flash/stream"]` **5** dòng median TTFT **1810** — nếu cửa sổ sai
đơn vị (giây vs ms) thì `rowsFromDb` sẽ là **13** và median bị kéo lên. Đây là repro đã dùng để bắt lỗi Q-8:

```bash
node --input-type=module -e '
import { readFileSync, rmSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
const p="/tmp/usage-fixture.db"; rmSync(p,{force:true});
const db=new DatabaseSync(p); db.exec(readFileSync("migrations/0001_init.sql","utf8"));
const W=Date.parse("2026-12-14T09:07:53.936Z"), O=Date.parse("2026-01-01T00:00:00Z");
const ins=db.prepare("INSERT INTO usage_log (request_id,ts,alias,stream,prompt_tokens,completion_tokens,latency_ms,ttft_ms,created_at) VALUES (?,?,?,?,?,?,?,?,?)");
for(let i=0;i<5;i++) ins.run(`b${i}`,W+i*1000,"ds-flash",1,64,120,3300+i*10,1800+i*5,W);
for(let i=0;i<5;i++) ins.run(`o${i}`,O+i*1000,"ds-flash",1,64,120,60000,30000,O);
for(let i=0;i<3;i++) ins.run(`p${i}`,W+100+i*1000,"ds-pro",0,123,150,9000,null,W);
db.close(); console.log("fixture ready");'
node scripts/qa/bench-compare-router.mjs --recompute scripts/qa/results/bench-20261214 \
  --usage-db /tmp/usage-fixture.db --out /tmp/usage-check   # rồi đọc usageDbCheck trong /tmp/usage-check/summary.json
```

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
