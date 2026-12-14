# Bench rsrouter vs 9Router — 2026-12-14T08:31:05.594Z

Samples/cell: 3 (+0 warm-up bỏ) · aliases: ds-flash, ds-pro · mode: nonstream
- `rsrouter` → `https://rsrouter.maobui.com/v1` (key từ `RSROUTER_API_KEY`)
- `9router` → `https://router.maobui.com/v1` (key từ `NINEROUTER_API_KEY`)

| cell | samples | lỗi | TTFT | latency tổng | out tok/s | prompt_tokens | completion_tokens | model trả về |
|---|---|---|---|---|---|---|---|---|
| `rsrouter/ds-flash/nonstream` | 3 | 0 | — | 8220.7 ms (p95 11567.9, n=3) | — | 125 (p95 125, n=3) | 572 (p95 836, n=3) | deepseek-v4.1-flash |
| `9router/ds-flash/nonstream` | 3 | 0 | — | 5797.4 ms (p95 7687.7, n=3) | — | 2966 (p95 2966, n=3) | 214 (p95 442, n=3) | deepseek-v4.1-flash |
| `rsrouter/ds-pro/nonstream` | 3 | 0 | — | 14040.1 ms (p95 21221.9, n=3) | — | 125 (p95 125, n=3) | 986 (p95 1500, n=3) | deepseek-v4.1-flash |
| `9router/ds-pro/nonstream` | 3 | 0 | — | 6808.4 ms (p95 10492.1, n=3) | — | 2966 (p95 2966, n=3) | 283 (p95 618, n=3) | deepseek-v4.1-flash |

## Chênh lệch prompt_tokens theo từng prompt (phát hiện chèn prompt)

| alias/mode/prompt | rsrouter | 9router | Δ | Δ ký tự output |
|---|---|---|---|---|
| `ds-flash/nonstream/p5-echo-system` | 125 | 2966 | 2841 | 620 |
| `ds-flash/nonstream/p6-identity` | 64 | 2905 | 2841 | 45 |
| `ds-pro/nonstream/p5-echo-system` | 125 | 2966 | 2841 | 331 |
| `ds-pro/nonstream/p6-identity` | 64 | 2905 | 2841 | 13 |