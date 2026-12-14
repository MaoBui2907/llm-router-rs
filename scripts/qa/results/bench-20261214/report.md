# Bench rsrouter vs 9Router — 2026-12-14T08:08:23.239Z

Samples/cell: 10 (+1 warm-up bỏ) · aliases: ds-flash, ds-pro · mode: both
- `rsrouter` → `https://rsrouter.maobui.com/v1` (key từ `RSROUTER_API_KEY`)
- `9router` → `https://router.maobui.com/v1` (key từ `NINEROUTER_API_KEY`)

| cell | samples | lỗi | TTFT | latency tổng | out tok/s | prompt_tokens | completion_tokens | model trả về |
|---|---|---|---|---|---|---|---|---|
| `rsrouter/ds-flash/stream` | 10 | 0 | 2788.8 ms (p95 10752.1, n=8) | 4310.9 ms (p95 12752.4, n=10) | 349.9 (p95 1880.9, n=8) | 123 (p95 177, n=10) | 149 (p95 700, n=10) | deepseek-v4.1-flash |
| `9router/ds-flash/stream` | 10 | 0 | 1876.8 ms (p95 8594.7, n=9) | 2687.6 ms (p95 13516.2, n=10) | 203.7 (p95 6269.6, n=9) | 2964 (p95 3018, n=10) | 131 (p95 700, n=10) | deepseek-v4.1-flash |
| `rsrouter/ds-pro/stream` | 10 | 0 | 2528.4 ms (p95 9781.3, n=7) | 3711.2 ms (p95 13219, n=10) | 213.1 (p95 510.6, n=7) | 123 (p95 177, n=10) | 145 (p95 700, n=10) | deepseek-v4.1-flash |
| `9router/ds-pro/stream` | 10 | 0 | 1990 ms (p95 8791.6, n=10) | 2593.9 ms (p95 13487.3, n=10) | 153.7 (p95 1424.6, n=10) | 2964 (p95 3018, n=10) | 133 (p95 700, n=10) | deepseek-v4.1-flash |
| `rsrouter/ds-flash/nonstream` | 10 | 0 | — | 4239.9 ms (p95 13545.3, n=10) | — | 123 (p95 177, n=10) | 154 (p95 700, n=10) | deepseek-v4.1-flash |
| `9router/ds-flash/nonstream` | 10 | 0 | — | 2843.5 ms (p95 14215, n=10) | — | 2964 (p95 3018, n=10) | 133 (p95 700, n=10) | deepseek-v4.1-flash |
| `rsrouter/ds-pro/nonstream` | 10 | 6 | — | 6412 ms (p95 24812.9, n=4) | — | 123 (p95 177, n=4) | 152 (p95 700, n=4) | deepseek-v4.1-flash |
| `9router/ds-pro/nonstream` | 10 | 0 | — | 3839 ms (p95 13678.8, n=10) | — | 2964 (p95 3018, n=10) | 134 (p95 700, n=10) | deepseek-v4.1-flash |

## Chênh lệch prompt_tokens theo từng prompt (phát hiện chèn prompt)

| alias/mode/prompt | rsrouter | 9router | Δ | Δ ký tự output |
|---|---|---|---|---|
| `ds-flash/stream/p1-short-vi` | 105 | 2946 | 2841 | 0 |
| `ds-flash/nonstream/p1-short-vi` | 105 | 2946 | 2841 | 0 |
| `ds-flash/stream/p2-reason-math` | 177 | 3018 | 2841 | 20 |
| `ds-flash/nonstream/p2-reason-math` | 177 | 3018 | 2841 | -27 |
| `ds-flash/stream/p3-code-rust` | 123 | 2964 | 2841 | 34 |
| `ds-flash/nonstream/p3-code-rust` | 123 | 2964 | 2841 | -190 |
| `ds-flash/stream/p4-long-vi` | 152 | 2993 | 2841 | -158 |
| `ds-flash/nonstream/p4-long-vi` | 152 | 2993 | 2841 | -1227 |
| `ds-flash/stream/p5-echo-system` | 125 | 2966 | 2841 | 102 |
| `ds-flash/nonstream/p5-echo-system` | 125 | 2966 | 2841 | 290 |
| `ds-flash/stream/p6-identity` | 64 | 2905 | 2841 | 18 |
| `ds-flash/nonstream/p6-identity` | 64 | 2905 | 2841 | 123 |
| `ds-pro/stream/p1-short-vi` | 105 | 2946 | 2841 | 0 |
| `ds-pro/nonstream/p1-short-vi` | 105 | 2946 | 2841 | 0 |
| `ds-pro/stream/p2-reason-math` | 177 | 3018 | 2841 | -49 |
| `ds-pro/nonstream/p2-reason-math` | 177 | 3018 | 2841 | -54 |
| `ds-pro/stream/p3-code-rust` | 123 | 2964 | 2841 | 165 |
| `ds-pro/nonstream/p3-code-rust` | 123 | 2964 | 2841 | 434 |
| `ds-pro/stream/p4-long-vi` | 152 | 2993 | 2841 | 1460 |
| `ds-pro/nonstream/p4-long-vi` | 152 | 2993 | 2841 | -1015 |
| `ds-pro/stream/p5-echo-system` | 125 | 2966 | 2841 | 418 |
| `ds-pro/stream/p6-identity` | 64 | 2905 | 2841 | 39 |