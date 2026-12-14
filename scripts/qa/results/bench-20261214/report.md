# Bench rsrouter vs 9Router — 2026-12-14T08:08:28.375Z

Nguồn: **recompute từ `scripts/qa/results/bench-20261214`** · samples/cell: 10 (+1 vòng warm-up, mỗi vòng đủ 6 prompt) · percentile: linear interpolation, idx = (n-1)·p/100
- `rsrouter` → `https://rsrouter.maobui.com/v1` (key từ `RSROUTER_API_KEY`)
- `9router` → `https://router.maobui.com/v1` (key từ `NINEROUTER_API_KEY`)

> `TTFT byte đầu` = ms tới **delta đầu tiên** (content *hoặc* reasoning) — so sánh được, đủ n/ô.
> `TTFT content` = ms tới byte **content** đầu tiên — **rơi mẫu** khi reasoning ăn hết `max_tokens`; giữ lại để thấy mức rơi, **không** dùng để so.
> `out tok/s` = completion_tokens ÷ toàn bộ latency (gồm cả reasoning) — so sánh được khi hai bên sinh lượng token khác nhau.

| cell | n | lỗi | TTFT byte đầu | TTFT content (rơi mẫu) | latency tổng | out tok/s | completion tok | reasoning tok | zero-content | reasoningCap | prompt_tokens | model |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `rsrouter/ds-flash/stream` | 10 | 0 | 1502 ms (p95 2671, max 2837.4, n=10) | 3218.9 ms (p95 9679.2, max 10752.1, n=8) | 4546.8 ms (p95 12544.6, max 12752.4, n=10) | 54 (p95 73.1, max 83.6, n=10) | 274.5 (p95 700, max 700, n=10) | 188.5 (p95 491.9, max 567, n=10) | 2 | 2 | 124 (p95 177, max 177, n=10) | deepseek-v4.1-flash |
| `9router/ds-flash/stream` | 10 | 0 | 2244.3 ms (p95 11003.9, max 13232.7, n=10) | 1876.8 ms (p95 8059.3, max 8594.7, n=9) | 2720 ms (p95 12848.2, max 13516.2, n=10) | 55.6 (p95 71.2, max 74.7, n=10) | 155.5 (p95 700, max 700, n=10) | 72.5 (p95 584.4, max 700, n=10) | 1 | 1 | 2965 (p95 3018, max 3018, n=10) | deepseek-v4.1-flash |
| `rsrouter/ds-pro/stream` | 10 | 0 | 1631.2 ms (p95 2664.7, max 2941.9, n=10) | 2528.4 ms (p95 8140.8, max 9781.3, n=7) | 3781.4 ms (p95 12556.3, max 13219, n=10) | 49.7 (p95 72.4, max 76, n=10) | 198.5 (p95 700, max 700, n=10) | 111 (p95 635.7, max 700, n=10) | 3 | 3 | 124 (p95 177, max 177, n=10) | deepseek-v4.1-flash |
| `9router/ds-pro/stream` | 10 | 0 | 1994.5 ms (p95 6840.6, max 8719.2, n=10) | 2000.5 ms (p95 6910.9, max 8791.6, n=10) | 3307.9 ms (p95 13116.3, max 13487.3, n=10) | 52.1 (p95 67.7, max 75.2, n=10) | 184 (p95 700, max 700, n=10) | 57 (p95 355.7, max 402, n=10) | 0 | 0 | 2965 (p95 3018, max 3018, n=10) | deepseek-v4.1-flash |
| `rsrouter/ds-flash/nonstream` | 10 | 0 | — | — | 4276.6 ms (p95 13460.2, max 13545.3, n=10) | 51 (p95 57.4, max 58.9, n=10) | 188 (p95 700, max 700, n=10) | 85 (p95 324.4, max 400, n=10) | 3 | 3 | 124 (p95 177, max 177, n=10) | deepseek-v4.1-flash |
| `9router/ds-flash/nonstream` | 10 | 0 | — | — | 3825.8 ms (p95 13935.1, max 14215, n=10) | 48 (p95 68.9, max 72.1, n=10) | 185 (p95 700, max 700, n=10) | 99 (p95 535.6, max 649, n=10) | 0 | 0 | 2965 (p95 3018, max 3018, n=10) | deepseek-v4.1-flash |
| `rsrouter/ds-pro/nonstream` | 10 | 6 | — | — | 7322.6 ms (p95 22325.9, max 24812.9, n=4) | 26.9 (p95 57.3, max 62.4, n=4) | 276 (p95 655, max 700, n=4) | 200.5 (p95 365.3, max 372, n=4) | 0 | 0 | 137.5 (p95 173.3, max 177, n=4) | deepseek-v4.1-flash |
| `9router/ds-pro/nonstream` | 10 | 0 | — | — | 4056.6 ms (p95 13556.7, max 13678.8, n=10) | 51.2 (p95 61.1, max 61.1, n=10) | 197.5 (p95 700, max 700, n=10) | 82.5 (p95 700, max 700, n=10) | 2 | 2 | 2965 (p95 3018, max 3018, n=10) | deepseek-v4.1-flash |

## So khớp theo từng prompt (mỗi prompt có 1-2 mẫu mỗi bên)

| alias/mode/prompt | n (rs/9R) | TTFT byte đầu rs vs 9R (ms) | Δ% | out tok/s rs vs 9R | Δ% |
|---|---|---|---|---|---|
| `ds-flash/stream/p1-short-vi` | 2/2 | 1583.3 vs 1430.9 | 10.7 | 25.4 vs 5.8 | 337.9 |
| `ds-flash/stream/p2-reason-math` | 2/2 | 2159.8 vs 1669.2 | 29.4 | 41.6 vs 56.8 | -26.8 |
| `ds-flash/stream/p3-code-rust` | 2/2 | 1782.8 vs 2769.7 | -35.6 | 72 vs 70.9 | 1.6 |
| `ds-flash/stream/p4-long-vi` | 2/2 | 1631.3 vs 10756.3 | -84.8 | 55.9 vs 55 | 1.6 |
| `ds-flash/stream/p5-echo-system` | 1/1 | 1455 vs 6983.2 | -79.2 | 57.3 vs 54.6 | 4.9 |
| `ds-flash/stream/p6-identity` | 1/1 | 1402.8 vs 2626.1 | -46.6 | 42.1 vs 34.1 | 23.5 |
| `ds-flash/nonstream/p1-short-vi` | 2/2 | — vs — | — | 32.5 vs 8.7 | 273.6 |
| `ds-flash/nonstream/p2-reason-math` | 2/2 | — vs — | — | 45.8 vs 46.2 | -0.9 |
| `ds-flash/nonstream/p3-code-rust` | 2/2 | — vs — | — | 54.6 vs 68.6 | -20.4 |
| `ds-flash/nonstream/p4-long-vi` | 2/2 | — vs — | — | 52 vs 50.4 | 3.2 |
| `ds-flash/nonstream/p5-echo-system` | 1/1 | — vs — | — | 55.5 vs 49.3 | 12.6 |
| `ds-flash/nonstream/p6-identity` | 1/1 | — vs — | — | 44.7 vs 40.9 | 9.3 |
| `ds-pro/stream/p1-short-vi` | 2/2 | 1593.3 vs 1523.5 | 4.6 | 15.7 vs 9.1 | 72.5 |
| `ds-pro/stream/p2-reason-math` | 2/2 | 2404.8 vs 1892.5 | 27.1 | 40.2 vs 51.8 | -22.4 |
| `ds-pro/stream/p3-code-rust` | 2/2 | 1552.2 vs 3264.9 | -52.5 | 72 vs 66.8 | 7.8 |
| `ds-pro/stream/p4-long-vi` | 2/2 | 1950.7 vs 5386 | -63.8 | 56.3 vs 53.6 | 5 |
| `ds-pro/stream/p5-echo-system` | 1/1 | 1343.4 vs 2593.8 | -48.2 | 59 vs 56.6 | 4.2 |
| `ds-pro/stream/p6-identity` | 1/1 | 1416.8 vs 2003.6 | -29.3 | 40.4 vs 24.9 | 62.2 |
| `ds-pro/nonstream/p1-short-vi` | 1/2 | — vs — | — | 25.6 vs 7.2 | 255.6 |
| `ds-pro/nonstream/p2-reason-math` | 1/2 | — vs — | — | 18.5 vs 51.5 | -64.1 |
| `ds-pro/nonstream/p3-code-rust` | 1/2 | — vs — | — | 62.4 vs 61.1 | 2.1 |
| `ds-pro/nonstream/p4-long-vi` | 1/2 | — vs — | — | 28.2 vs 51.7 | -45.5 |

## Chênh lệch prompt_tokens theo từng prompt (phát hiện chèn prompt)

| alias/mode/prompt | rsrouter (n, giá trị) | 9router (n, giá trị) | Δ median | Δ min…max | mixed |
|---|---|---|---|---|---|
| `ds-flash/stream/p1-short-vi` | 2: 105/105 | 2: 2946/2946 | 2841 | hằng số | không |
| `ds-flash/nonstream/p1-short-vi` | 2: 105/105 | 2: 2946/2946 | 2841 | hằng số | không |
| `ds-flash/stream/p2-reason-math` | 2: 177/177 | 2: 3018/3018 | 2841 | hằng số | không |
| `ds-flash/nonstream/p2-reason-math` | 2: 177/177 | 2: 3018/3018 | 2841 | hằng số | không |
| `ds-flash/stream/p3-code-rust` | 2: 123/123 | 2: 2964/2964 | 2841 | hằng số | không |
| `ds-flash/nonstream/p3-code-rust` | 2: 123/123 | 2: 2964/2964 | 2841 | hằng số | không |
| `ds-flash/stream/p4-long-vi` | 2: 152/152 | 2: 2993/2993 | 2841 | hằng số | không |
| `ds-flash/nonstream/p4-long-vi` | 2: 152/152 | 2: 2993/2993 | 2841 | hằng số | không |
| `ds-flash/stream/p5-echo-system` | 1: 125 | 1: 2966 | 2841 | hằng số | không |
| `ds-flash/nonstream/p5-echo-system` | 1: 125 | 1: 2966 | 2841 | hằng số | không |
| `ds-flash/stream/p6-identity` | 1: 64 | 1: 2905 | 2841 | hằng số | không |
| `ds-flash/nonstream/p6-identity` | 1: 64 | 1: 2905 | 2841 | hằng số | không |
| `ds-pro/stream/p1-short-vi` | 2: 105/105 | 2: 2946/2946 | 2841 | hằng số | không |
| `ds-pro/nonstream/p1-short-vi` | 1: 105 | 2: 2946/2946 | 2841 | hằng số | không |
| `ds-pro/stream/p2-reason-math` | 2: 177/177 | 2: 3018/3018 | 2841 | hằng số | không |
| `ds-pro/nonstream/p2-reason-math` | 1: 177 | 2: 3018/3018 | 2841 | hằng số | không |
| `ds-pro/stream/p3-code-rust` | 2: 123/123 | 2: 2964/2964 | 2841 | hằng số | không |
| `ds-pro/nonstream/p3-code-rust` | 1: 123 | 2: 2964/2964 | 2841 | hằng số | không |
| `ds-pro/stream/p4-long-vi` | 2: 152/152 | 2: 2993/2993 | 2841 | hằng số | không |
| `ds-pro/nonstream/p4-long-vi` | 1: 152 | 2: 2993/2993 | 2841 | hằng số | không |
| `ds-pro/stream/p5-echo-system` | 1: 125 | 1: 2966 | 2841 | hằng số | không |
| `ds-pro/stream/p6-identity` | 1: 64 | 1: 2905 | 2841 | hằng số | không |