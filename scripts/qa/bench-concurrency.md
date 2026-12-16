# `bench-concurrency.mjs` — đo tải song song rsrouter vs 9Router

Harness của HYP-476. Khác `bench-compare-router.mjs` (tuần tự, 1 request một lúc): harness này mở
nhiều request **đồng thời** theo từng mức concurrency và đo throughput / latency / TTFT / error rate.

## Chạy

```bash
export RSROUTER_BASE_URL=https://rsrouter.maobui.com/v1
export RSROUTER_API_KEY=...        # chỉ nằm trong process
export NINEROUTER_BASE_URL=https://router.maobui.com/v1
export NINEROUTER_API_KEY=...

node scripts/qa/bench-concurrency.mjs --levels 1,4,8,16,32 --rounds 2 \
  --mode both --aliases ds-flash --max-tokens 32 \
  --out scripts/qa/results/bench-concurrency-20261215
```

Thiếu key → exit `2`, không gọi gì.

### Chế độ local không cần key live (HYP-486)

Khi không có key upstream thật, chạy router release cục bộ trước mock upstream độ trễ 0 và đọc các
timing nội bộ từ log JSON của router:

```bash
cargo build --release
node scripts/qa/bench-concurrency.mjs --local \
  --levels 4,8,64,128 --rounds 4 --mode both --aliases ds-flash \
  --warmup 2 --out scripts/qa/results/bench-concurrency-20261216-hyp480
```

`--local` tự dựng mock (`scripts/qa/mock-upstream-latency.mjs`), router binary với SQLite mới trong
`scripts/qa/out/bench-hyp480-<stamp>/` (đã gitignore), seed provider preset → mock URL + alias + key
hạn mức vô hạn qua form admin, rồi chạy campaign. Fixture credentials chỉ là dữ liệu test cục bộ.
Mặc định mock TTFT/token-gap/body = 0 ms, 4 token — không mô phỏng upstream thật; mục tiêu là tối đa
hoá tranh chấp nội bộ để **đo chờ DB/write-lock**. Có thể đổi bằng `--mock-ttft-ms`,
`--mock-token-ms`, `--mock-tokens`, `--mock-body-ms`.

## Tham số

| Cờ | Mặc định | Ý nghĩa |
|---|---|---|
| `--levels` | `1,4,8,16,32` | các mức concurrency, chạy tăng dần |
| `--rounds N` | `2` | số request mỗi mức = `N × concurrency` (tối thiểu `concurrency`) |
| `--mode` | `both` | `stream` \| `nonstream` \| `both` |
| `--aliases` | `ds-flash` | alias dùng cho cả hai đầu |
| `--max-tokens` | `32` | giới hạn output cố định — giảm phương sai upstream |
| `--prompt` | `c1-short-vi` | prompt cố định (`c1-short-vi`, `c2-code-rust`) |
| `--warmup N` | `1` | 1 request tuần tự mỗi endpoint mỗi (alias, mode), bỏ khỏi thống kê |
| `--timeout-ms` | `120000` | timeout mỗi request |
| `--out` | `scripts/qa/results/bench-concurrency-<date>` | thư mục ghi kết quả |
| `--only` | `rsrouter` khi `--local`, `both` khi live | chạy một endpoint (`rsrouter` \| `9router`) |
| `--local` | tắt | dùng mock upstream + router cục bộ, bật thu timing nội bộ |
| `--local-work` | `scripts/qa/out/bench-hyp480-<stamp>` | thư mục DB/log của stack local (đã gitignore) |
| `--bin` | `target/release/llm-router` | binary router cho `--local` |
| `--commit` | `git rev-parse HEAD` | ghi đè commit ghi vào `summary.json` nếu cần |

## Đầu ra

- `results.jsonl` — 1 dòng / request: endpoint, alias, mode, concurrency, status, ok, startedAt,
  latencyMs, ttftMs (byte đầu của content hoặc reasoning), prompt/completion/cached tokens, model, error.
- `summary.json` — meta lần đo + `cells[]` (mỗi endpoint × mode × concurrency: ok/total, errorRate,
  statuses, wallMs, throughputRps, stats latency/ttft, models, promptTokens, completionTokens, usageShapes,
  errorSamples).
- `report.md` — bảng markdown theo alias/mode/mức, bảng timing nội bộ và bảng tóm tắt chờ DB.
- `summary.json` (khi `--local` hoặc có log) có thêm `conditions` (thời điểm, levels, rounds,
  requests/level, mode, mock pace) và mỗi cell có `timing`: `by_field` (n, p50/p95/p99/max/mean/sum)
  cho 8 trường HYP-485 — `db_acquire_us`, `tx_begin_immediate_us`, `quota_reserve_us`,
  `quota_settle_us`, `key_select_us`, `select_client_key_us`, `select_targets_us` (microsecond,
  làm tròn lên) và `tx_busy_retries` (đếm) — kèm `logEvents`, `matchedEvents`, `totalBusyRetries`,
  `eventsWithBusyRetry`. Field **lồng nhau**, không được cộng dồn: `tx_begin_immediate_us` nằm trong
  `quota_reserve_us`/`key_select_us`; `db_acquire_us` nằm trong `tx_begin_immediate_us`.

## Thu timing nội bộ (HYP-485 → HYP-486)

Log router chạy với `LOG_FORMAT=json`; mỗi request phát một trong ba dòng `proxied request`,
`proxied request failed`, `proxied stream`. Harness lấy offset file log trước mỗi mức, gom các dòng
mới sau khi mức xong (chờ tối đa 3 s cho finaliser stream), parse đúng event khớp mode và kiểm
`matchedEvents == requests` — lệch sẽ được ghi chú ngay trong `report.md`. Warm-up và dòng finaliser
của mode trước bị bỏ qua bằng cách đặt lại offset sau warm-up.

## Giới hạn phép đo

- Upstream **live** (opencode-go) qua internet: nhiễu mạng, rate limit và tải upstream không kiểm soát được.
  Số là **quan sát trong cửa sổ đo**, không phải hằng số.
- Host chạy từ runner Multica, không phải máy người dùng; concurrency đo từ đây bị giới hạn bởi đường
  mạng của runner.
- `n` nhỏ (vài request mỗi mức) — p95/p99 ở mức c thấp chỉ là tham khảo.
- Chế độ `--local` dùng mock **độ trễ 0**: throughput tuyệt đối không so được với HYP-476 live;
  đây là upper-bound của tranh chấp nội bộ. `tx_busy_retries` có thể = 0 vì `busy_timeout=5000 ms`
  hấp thụ thời gian chờ bằng `db_acquire_us`/`tx_begin_immediate_us` thay vì trả `SQLITE_BUSY`.
- Timing phía router không đo thời gian chờ connection HTTP tới upstream; kết luận về client HTTP
  upstream chỉ trong phạm vi các bucket đo được.
- Throughput = số request ok ÷ thời gian tường của cả mức (kể cả lỗi và thời gian chờ).
- Với stream, TTFT là mốc token đầu tiên (content hoặc reasoning); non-stream không có TTFT.
- 9Router có thể chèn prompt (xem `docs/bench.md`); `promptTokens` trong summary dùng để **phát hiện**
  điều đó chứ không chỉnh sửa — body gửi đi là byte-identical giữa hai đầu.

## Bảo mật

Key chỉ đọc từ env, không có cờ dòng lệnh; mọi artefact được kiểm tra trước khi ghi, nếu key xuất hiện
script abort (exit `3`). Không ghi header request.
