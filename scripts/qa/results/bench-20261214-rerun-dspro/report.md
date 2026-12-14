# Bench rsrouter vs 9Router — 2026-12-14T08:32:52.784Z

Samples/cell: 10 (+1 warm-up bỏ) · aliases: ds-pro · mode: nonstream
- `rsrouter` → `https://rsrouter.maobui.com/v1` (key từ `RSROUTER_API_KEY`)
- `9router` → `https://router.maobui.com/v1` (key từ `NINEROUTER_API_KEY`)

| cell | samples | lỗi | TTFT | latency tổng | out tok/s | prompt_tokens | completion_tokens | model trả về |
|---|---|---|---|---|---|---|---|---|
| `rsrouter/ds-pro/nonstream` | 10 | 0 | — | 4108.5 ms (p95 14403.1, n=10) | — | 123 (p95 177, n=10) | 185 (p95 700, n=10) | deepseek-v4.1-flash |
| `9router/ds-pro/nonstream` | 10 | 0 | — | 3911 ms (p95 14548.4, n=10) | — | 2964 (p95 3018, n=10) | 124 (p95 700, n=10) | deepseek-v4.1-flash |

## Chênh lệch prompt_tokens theo từng prompt (phát hiện chèn prompt)

| alias/mode/prompt | rsrouter | 9router | Δ | Δ ký tự output |
|---|---|---|---|---|
| `ds-pro/nonstream/p1-short-vi` | 105 | 2946 | 2841 | 0 |
| `ds-pro/nonstream/p2-reason-math` | 177 | 3018 | 2841 | 46 |
| `ds-pro/nonstream/p3-code-rust` | 123 | 2964 | 2841 | 560 |
| `ds-pro/nonstream/p4-long-vi` | 152 | 2993 | 2841 | 827 |
| `ds-pro/nonstream/p5-echo-system` | 125 | 2966 | 2841 | 190 |
| `ds-pro/nonstream/p6-identity` | 64 | 2905 | 2841 | -14 |