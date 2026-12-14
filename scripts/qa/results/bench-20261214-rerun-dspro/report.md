# Bench rsrouter vs 9Router — 2026-12-14T08:32:58.102Z

Nguồn: **recompute từ `scripts/qa/results/bench-20261214-rerun-dspro`** · samples/cell: 10 (+1 vòng warm-up, mỗi vòng đủ 6 prompt) · percentile: linear interpolation, idx = (n-1)·p/100
- `rsrouter` → `https://rsrouter.maobui.com/v1` (key từ `RSROUTER_API_KEY`)
- `9router` → `https://router.maobui.com/v1` (key từ `NINEROUTER_API_KEY`)

> `TTFT byte đầu` = ms tới **delta đầu tiên** (content *hoặc* reasoning) — so sánh được, đủ n/ô.
> `TTFT content` = ms tới byte **content** đầu tiên — **rơi mẫu** khi reasoning ăn hết `max_tokens`; giữ lại để thấy mức rơi, **không** dùng để so.
> `out tok/s` = completion_tokens ÷ toàn bộ latency (gồm cả reasoning) — so sánh được khi hai bên sinh lượng token khác nhau.

| cell | n | lỗi | TTFT byte đầu | TTFT content (rơi mẫu) | latency tổng | out tok/s | completion tok | reasoning tok | zero-content | reasoningCap | prompt_tokens | model |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `rsrouter/ds-pro/nonstream` | 10 | 0 | — | — | 5549.9 ms (p95 14009.9, max 14403.1, n=10) | 47.3 (p95 56.5, max 57.2, n=10) | 292.5 (p95 700, max 700, n=10) | 225 (p95 621.3, max 700, n=10) | 3 | 3 | 124 (p95 177, max 177, n=10) | deepseek-v4.1-flash |
| `9router/ds-pro/nonstream` | 10 | 0 | — | — | 3988.6 ms (p95 13702.1, max 14548.4, n=10) | 37.4 (p95 55.7, max 56, n=10) | 143.5 (p95 700, max 700, n=10) | 42.5 (p95 375.5, max 416, n=10) | 0 | 0 | 2965 (p95 3018, max 3018, n=10) | deepseek-v4.1-flash |

## So khớp theo từng prompt (mỗi prompt có 1-2 mẫu mỗi bên)

| alias/mode/prompt | n (rs/9R) | TTFT byte đầu rs vs 9R (ms) | Δ% | out tok/s rs vs 9R | Δ% |
|---|---|---|---|---|---|
| `ds-pro/nonstream/p1-short-vi` | 2/2 | — vs — | — | 20.8 vs 6.4 | 225 |
| `ds-pro/nonstream/p2-reason-math` | 2/2 | — vs — | — | 40.4 vs 34.8 | 16.1 |
| `ds-pro/nonstream/p3-code-rust` | 2/2 | — vs — | — | 56.4 vs 52.2 | 8 |
| `ds-pro/nonstream/p4-long-vi` | 2/2 | — vs — | — | 50.2 vs 51.7 | -2.9 |
| `ds-pro/nonstream/p5-echo-system` | 1/1 | — vs — | — | 49 vs 35.6 | 37.6 |
| `ds-pro/nonstream/p6-identity` | 1/1 | — vs — | — | 33.1 vs 22.8 | 45.2 |

## Chênh lệch prompt_tokens theo từng prompt (phát hiện chèn prompt)

| alias/mode/prompt | rsrouter (n, giá trị) | 9router (n, giá trị) | Δ median | Δ min…max | mixed |
|---|---|---|---|---|---|
| `ds-pro/nonstream/p1-short-vi` | 2: 105/105 | 2: 2946/2946 | 2841 | hằng số | không |
| `ds-pro/nonstream/p2-reason-math` | 2: 177/177 | 2: 3018/3018 | 2841 | hằng số | không |
| `ds-pro/nonstream/p3-code-rust` | 2: 123/123 | 2: 2964/2964 | 2841 | hằng số | không |
| `ds-pro/nonstream/p4-long-vi` | 2: 152/152 | 2: 2993/2993 | 2841 | hằng số | không |
| `ds-pro/nonstream/p5-echo-system` | 1: 125 | 1: 2966 | 2841 | hằng số | không |
| `ds-pro/nonstream/p6-identity` | 1: 64 | 1: 2905 | 2841 | hằng số | không |