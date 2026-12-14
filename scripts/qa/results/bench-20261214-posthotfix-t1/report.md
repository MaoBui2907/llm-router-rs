# Bench rsrouter vs 9Router — 2026-12-14T13:59:37.371Z

Nguồn: **recompute từ `scripts/qa/results/bench-20261214-posthotfix-t1`** · samples/cell: 10 (+1 vòng warm-up, mỗi vòng đủ 6 prompt) · percentile: linear interpolation, idx = (n-1)·p/100
- `rsrouter` → `https://rsrouter.maobui.com/v1` (key từ `RSROUTER_API_KEY`)
- `9router` → `https://router.maobui.com/v1` (key từ `NINEROUTER_API_KEY`)

> `TTFT byte đầu` = ms tới **delta đầu tiên** (content *hoặc* reasoning) — so sánh được, đủ n/ô.
> `TTFT content` = ms tới byte **content** đầu tiên — **rơi mẫu** khi reasoning ăn hết `max_tokens`; giữ lại để thấy mức rơi, **không** dùng để so.
> `out tok/s` = completion_tokens ÷ toàn bộ latency (gồm cả reasoning) — so sánh được khi hai bên sinh lượng token khác nhau.

| cell | n | lỗi | TTFT byte đầu | TTFT content (rơi mẫu) | latency tổng | out tok/s | completion tok | reasoning tok | zero-content | reasoningCap | prompt_tokens | model |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `rsrouter/ds-pro/nonstream` | 10 | 0 | — | — | 3044.9 ms (p95 8335.1, max 8613.4, n=10) | 69.8 (p95 87.7, max 87.8, n=10) | 192 (p95 700, max 700, n=10) | 128 (p95 470.1, max 507, n=10) | 3 | 3 | 124 (p95 177, max 177, n=10) | deepseek-v4.1-flash |
| `9router/ds-pro/nonstream` | 10 | 0 | — | — | 3801.3 ms (p95 13056.7, max 13846, n=10) | 44 (p95 90.3, max 101.8, n=10) | 220.5 (p95 700, max 700, n=10) | — | 1 | 1 | 152 (p95 7650.6, max 7678, n=10) | deepseek/deepseek-v4.1-flash |

## So khớp theo từng prompt (mỗi prompt có 1-2 mẫu mỗi bên)

| alias/mode/prompt | n (rs/9R) | TTFT byte đầu rs vs 9R (ms) | Δ% | out tok/s rs vs 9R | Δ% |
|---|---|---|---|---|---|
| `ds-pro/nonstream/p1-short-vi` | 2/2 | — vs — | — | 25.3 vs 18.7 | 35.3 |
| `ds-pro/nonstream/p2-reason-math` | 2/2 | — vs — | — | 58.8 vs 51.2 | 14.8 |
| `ds-pro/nonstream/p3-code-rust` | 2/2 | — vs — | — | 79.6 vs 67.4 | 18.1 |
| `ds-pro/nonstream/p4-long-vi` | 2/2 | — vs — | — | 84.4 vs 63.4 | 33.1 |
| `ds-pro/nonstream/p5-echo-system` | 1/1 | — vs — | — | 87.8 vs 61.6 | 42.5 |
| `ds-pro/nonstream/p6-identity` | 1/1 | — vs — | — | 55.7 vs 37.5 | 48.5 |

## Chênh lệch prompt_tokens theo từng prompt (phát hiện chèn prompt)

| alias/mode/prompt | rsrouter (n, giá trị) | 9router (n, giá trị) | Δ median | Δ min…max | mixed |
|---|---|---|---|---|---|
| `ds-pro/nonstream/p1-short-vi` | 2: 105/105 | 2: 105/105 | 0 | hằng số | không |
| `ds-pro/nonstream/p2-reason-math` | 2: 177/177 | 2: 177/177 | 0 | hằng số | không |
| `ds-pro/nonstream/p3-code-rust` | 2: 123/123 | 2: 123/123 | 0 | hằng số | không |
| `ds-pro/nonstream/p4-long-vi` | 2: 152/152 | 2: 152/152 | 0 | hằng số | không |
| `ds-pro/nonstream/p5-echo-system` | 1: 125 | 1: 7678 | 7553 | hằng số | không |
| `ds-pro/nonstream/p6-identity` | 1: 64 | 1: 7617 | 7553 | hằng số | không |