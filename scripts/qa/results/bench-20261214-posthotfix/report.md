# Bench rsrouter vs 9Router — 2026-12-14T14:05:07.258Z

Nguồn: **recompute từ `scripts/qa/results/bench-20261214-posthotfix`** · samples/cell: 10 (+1 vòng warm-up, mỗi vòng đủ 6 prompt) · percentile: linear interpolation, idx = (n-1)·p/100
- `rsrouter` → `https://rsrouter.maobui.com/v1` (key từ `RSROUTER_API_KEY`)
- `9router` → `https://router.maobui.com/v1` (key từ `NINEROUTER_API_KEY`)

> `TTFT byte đầu` = ms tới **delta đầu tiên** (content *hoặc* reasoning) — so sánh được, đủ n/ô.
> `TTFT content` = ms tới byte **content** đầu tiên — **rơi mẫu** khi reasoning ăn hết `max_tokens`; giữ lại để thấy mức rơi, **không** dùng để so.
> `out tok/s` = completion_tokens ÷ toàn bộ latency (gồm cả reasoning) — so sánh được khi hai bên sinh lượng token khác nhau.

| cell | n | lỗi | TTFT byte đầu | TTFT content (rơi mẫu) | latency tổng | out tok/s | completion tok | reasoning tok | zero-content | reasoningCap | prompt_tokens | model |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `rsrouter/ds-flash/stream` | 10 | 0 | 1519.6 ms (p95 2043.6, max 2071.4, n=10) | 2314.2 ms (p95 8059.8, max 8733.5, n=7) | 2853.1 ms (p95 8884.2, max 9029.8, n=10) | 69.1 (p95 102.2, max 102.4, n=10) | 178.5 (p95 700, max 700, n=10) | 90.5 (p95 572, max 653, n=10) | 3 | 3 | 124 (p95 177, max 177, n=10) | deepseek-v4.1-flash |
| `9router/ds-flash/stream` | 10 | 0 | 3042.4 ms (p95 8776.6, max 10160.3, n=10) | 3059.7 ms (p95 8809.3, max 10167.8, n=10) | 3756.3 ms (p95 9999.8, max 10322.1, n=10) | 67.7 (p95 84.5, max 89.8, n=10) | 203.5 (p95 700, max 700, n=10) | — | 0 | 0 | 152 (p95 7650.6, max 7678, n=10) | deepseek/deepseek-v4.1-flash |
| `rsrouter/ds-pro/stream` | 10 | 0 | 1448.3 ms (p95 3007.5, max 3334.4, n=10) | 1846.6 ms (p95 7025.9, max 8103.3, n=7) | 2898.3 ms (p95 8679.1, max 8768.8, n=10) | 68 (p95 100.3, max 110.3, n=10) | 293 (p95 700, max 700, n=10) | 201 (p95 527.6, max 632, n=10) | 3 | 3 | 124 (p95 177, max 177, n=10) | deepseek-v4.1-flash |
| `9router/ds-pro/stream` | 10 | 0 | 2236.8 ms (p95 7824.6, max 7977.8, n=10) | 2244.2 ms (p95 7842, max 7986.2, n=10) | 2538.3 ms (p95 9061.9, max 9690.9, n=10) | 59.5 (p95 100.9, max 104.1, n=10) | 209.5 (p95 700, max 700, n=10) | 23 (p95 23, max 23, n=1) | 0 | 0 | 164.5 (p95 7650.6, max 7678, n=10) | deepseek/deepseek-v4.1-flash,deepseek-v4.1-flash |
| `rsrouter/ds-flash/nonstream` | 10 | 0 | — | — | 2391.7 ms (p95 8162.9, max 8253.9, n=10) | 82.4 (p95 94, max 94.2, n=10) | 212.5 (p95 700, max 700, n=10) | 118 (p95 414.9, max 427, n=10) | 1 | 1 | 124 (p95 177, max 177, n=10) | deepseek-v4.1-flash |
| `9router/ds-flash/nonstream` | 10 | 0 | — | — | 3767.3 ms (p95 8127.2, max 8756.2, n=10) | 75.4 (p95 110.9, max 123.8, n=10) | 179.5 (p95 700, max 700, n=10) | — | 0 | 0 | 152 (p95 7650.6, max 7678, n=10) | deepseek/deepseek-v4.1-flash |
| `rsrouter/ds-pro/nonstream` | 10 | 0 | — | — | 4386.4 ms (p95 8942, max 9491.9, n=10) | 64.2 (p95 103.5, max 117.3, n=10) | 225.5 (p95 700, max 700, n=10) | 113 (p95 485.4, max 525, n=10) | 2 | 2 | 124 (p95 177, max 177, n=10) | deepseek-v4.1-flash |
| `9router/ds-pro/nonstream` | 10 | 0 | — | — | 3257 ms (p95 18859.9, max 26210.2, n=10) | 73.3 (p95 95.8, max 99.3, n=10) | 204.5 (p95 700, max 700, n=10) | — | 3 | 3 | 152 (p95 7650.6, max 7678, n=10) | deepseek/deepseek-v4.1-flash |

## So khớp theo từng prompt (mỗi prompt có 1-2 mẫu mỗi bên)

| alias/mode/prompt | n (rs/9R) | TTFT byte đầu rs vs 9R (ms) | Δ% | out tok/s rs vs 9R | Δ% |
|---|---|---|---|---|---|
| `ds-flash/stream/p1-short-vi` | 2/2 | 1888.6 vs 1531.2 | 23.3 | 20.9 vs 36.7 | -43.1 |
| `ds-flash/stream/p2-reason-math` | 2/2 | 1738.6 vs 2345.6 | -25.9 | 53.1 vs 58.1 | -8.6 |
| `ds-flash/stream/p3-code-rust` | 2/2 | 1331.3 vs 2971.7 | -55.2 | 91.3 vs 74.9 | 21.9 |
| `ds-flash/stream/p4-long-vi` | 2/2 | 1650.2 vs 5833 | -71.7 | 79 vs 81.3 | -2.8 |
| `ds-flash/stream/p5-echo-system` | 1/1 | 1135.4 vs 3217.6 | -64.7 | 102 vs 63.7 | 60.1 |
| `ds-flash/stream/p6-identity` | 1/1 | 1402.1 vs 10160.3 | -86.2 | 49.2 vs 9.7 | 407.2 |
| `ds-flash/nonstream/p1-short-vi` | 2/2 | — vs — | — | 22.5 vs 18.8 | 19.7 |
| `ds-flash/nonstream/p2-reason-math` | 2/2 | — vs — | — | 79.7 vs 56.5 | 41.1 |
| `ds-flash/nonstream/p3-code-rust` | 2/2 | — vs — | — | 89.3 vs 107.2 | -16.7 |
| `ds-flash/nonstream/p4-long-vi` | 2/2 | — vs — | — | 85.9 vs 87.5 | -1.8 |
| `ds-flash/nonstream/p5-echo-system` | 1/1 | — vs — | — | 80.5 vs 33.4 | 141 |
| `ds-flash/nonstream/p6-identity` | 1/1 | — vs — | — | 53.8 vs 70.8 | -24 |
| `ds-pro/stream/p1-short-vi` | 2/2 | 1451 vs 2093.1 | -30.7 | 30.3 vs 25.1 | 20.7 |
| `ds-pro/stream/p2-reason-math` | 2/2 | 1191.1 vs 4711.3 | -74.7 | 75.5 vs 53.8 | 40.3 |
| `ds-pro/stream/p3-code-rust` | 2/2 | 2271.8 vs 3570.2 | -36.4 | 86.7 vs 71.9 | 20.6 |
| `ds-pro/stream/p4-long-vi` | 2/2 | 1547.5 vs 6443.9 | -76 | 80.8 vs 84.6 | -4.5 |
| `ds-pro/stream/p5-echo-system` | 1/1 | 2608 vs 2374.1 | 9.9 | 72.9 vs 91.7 | -20.5 |
| `ds-pro/stream/p6-identity` | 1/1 | 1071.7 vs 1390.7 | -22.9 | 55.3 vs 46.7 | 18.4 |
| `ds-pro/nonstream/p1-short-vi` | 2/2 | — vs — | — | 12.3 vs 30.2 | -59.3 |
| `ds-pro/nonstream/p2-reason-math` | 2/2 | — vs — | — | 36.2 vs 43.2 | -16.2 |
| `ds-pro/nonstream/p3-code-rust` | 2/2 | — vs — | — | 102 vs 87.1 | 17.1 |
| `ds-pro/nonstream/p4-long-vi` | 2/2 | — vs — | — | 84.7 vs 72.5 | 16.8 |
| `ds-pro/nonstream/p5-echo-system` | 1/1 | — vs — | — | 74.6 vs 99.3 | -24.9 |
| `ds-pro/nonstream/p6-identity` | 1/1 | — vs — | — | 42.7 vs 72.6 | -41.2 |

## Chênh lệch prompt_tokens theo từng prompt (phát hiện chèn prompt)

| alias/mode/prompt | rsrouter (n, giá trị) | 9router (n, giá trị) | Δ median | Δ min…max | mixed |
|---|---|---|---|---|---|
| `ds-flash/stream/p1-short-vi` | 2: 105/105 | 2: 105/105 | 0 | hằng số | không |
| `ds-flash/nonstream/p1-short-vi` | 2: 105/105 | 2: 105/105 | 0 | hằng số | không |
| `ds-flash/stream/p2-reason-math` | 2: 177/177 | 2: 177/177 | 0 | hằng số | không |
| `ds-flash/nonstream/p2-reason-math` | 2: 177/177 | 2: 177/177 | 0 | hằng số | không |
| `ds-flash/stream/p3-code-rust` | 2: 123/123 | 2: 123/123 | 0 | hằng số | không |
| `ds-flash/nonstream/p3-code-rust` | 2: 123/123 | 2: 123/123 | 0 | hằng số | không |
| `ds-flash/stream/p4-long-vi` | 2: 152/152 | 2: 152/152 | 0 | hằng số | không |
| `ds-flash/nonstream/p4-long-vi` | 2: 152/152 | 2: 152/152 | 0 | hằng số | không |
| `ds-flash/stream/p5-echo-system` | 1: 125 | 1: 7678 | 7553 | hằng số | không |
| `ds-flash/nonstream/p5-echo-system` | 1: 125 | 1: 7678 | 7553 | hằng số | không |
| `ds-flash/stream/p6-identity` | 1: 64 | 1: 7617 | 7553 | hằng số | không |
| `ds-flash/nonstream/p6-identity` | 1: 64 | 1: 7617 | 7553 | hằng số | không |
| `ds-pro/stream/p1-short-vi` | 2: 105/105 | 2: 105/105 | 0 | hằng số | không |
| `ds-pro/nonstream/p1-short-vi` | 2: 105/105 | 2: 105/105 | 0 | hằng số | không |
| `ds-pro/stream/p2-reason-math` | 2: 177/177 | 2: 177/177 | 0 | hằng số | không |
| `ds-pro/nonstream/p2-reason-math` | 2: 177/177 | 2: 177/177 | 0 | hằng số | không |
| `ds-pro/stream/p3-code-rust` | 2: 123/123 | 2: 123/2964 | 1420.5 | 0…2841 | **CÓ** ⚠ |
| `ds-pro/nonstream/p3-code-rust` | 2: 123/123 | 2: 123/123 | 0 | hằng số | không |
| `ds-pro/stream/p4-long-vi` | 2: 152/152 | 2: 152/152 | 0 | hằng số | không |
| `ds-pro/nonstream/p4-long-vi` | 2: 152/152 | 2: 152/152 | 0 | hằng số | không |
| `ds-pro/stream/p5-echo-system` | 1: 125 | 1: 7678 | 7553 | hằng số | không |
| `ds-pro/nonstream/p5-echo-system` | 1: 125 | 1: 7678 | 7553 | hằng số | không |
| `ds-pro/stream/p6-identity` | 1: 64 | 1: 7617 | 7553 | hằng số | không |
| `ds-pro/nonstream/p6-identity` | 1: 64 | 1: 7617 | 7553 | hằng số | không |