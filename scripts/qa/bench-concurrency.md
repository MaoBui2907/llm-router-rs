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

## Đầu ra

- `results.jsonl` — 1 dòng / request: endpoint, alias, mode, concurrency, status, ok, startedAt,
  latencyMs, ttftMs (byte đầu của content hoặc reasoning), prompt/completion/cached tokens, model, error.
- `summary.json` — meta lần đo + `cells[]` (mỗi endpoint × mode × concurrency: ok/total, errorRate,
  statuses, wallMs, throughputRps, stats latency/ttft, models, promptTokens, completionTokens, usageShapes,
  errorSamples).
- `report.md` — bảng markdown theo alias/mode/mức.

## Giới hạn phép đo

- Upstream **live** (opencode-go) qua internet: nhiễu mạng, rate limit và tải upstream không kiểm soát được.
  Số là **quan sát trong cửa sổ đo**, không phải hằng số.
- Host chạy từ runner Multica, không phải máy người dùng; concurrency đo từ đây bị giới hạn bởi đường
  mạng của runner.
- `n` nhỏ (vài request mỗi mức) — p95/p99 ở mức c thấp chỉ là tham khảo.
- Throughput = số request ok ÷ thời gian tường của cả mức (kể cả lỗi và thời gian chờ).
- Với stream, TTFT là mốc token đầu tiên (content hoặc reasoning); non-stream không có TTFT.
- 9Router có thể chèn prompt (xem `docs/bench.md`); `promptTokens` trong summary dùng để **phát hiện**
  điều đó chứ không chỉnh sửa — body gửi đi là byte-identical giữa hai đầu.

## Bảo mật

Key chỉ đọc từ env, không có cờ dòng lệnh; mọi artefact được kiểm tra trước khi ghi, nếu key xuất hiện
script abort (exit `3`). Không ghi header request.
