# Bench rsrouter vs 9Router — 2026-12-14T08:31:13.817Z

Nguồn: **recompute từ `scripts/qa/results/probe-echo-20261214`** · samples/cell: 10 (+1 vòng warm-up, mỗi vòng đủ 6 prompt) · percentile: linear interpolation, idx = (n-1)·p/100
- `rsrouter` → `https://rsrouter.maobui.com/v1` (key từ `RSROUTER_API_KEY`)
- `9router` → `https://router.maobui.com/v1` (key từ `NINEROUTER_API_KEY`)

> `TTFT byte đầu` = ms tới **delta đầu tiên** (content *hoặc* reasoning) — so sánh được, đủ n/ô.
> `TTFT content` = ms tới byte **content** đầu tiên — **rơi mẫu** khi reasoning ăn hết `max_tokens`; giữ lại để thấy mức rơi, **không** dùng để so.
> `out tok/s` = completion_tokens ÷ toàn bộ latency (gồm cả reasoning) — so sánh được khi hai bên sinh lượng token khác nhau.

| cell | n | lỗi | TTFT byte đầu | TTFT content (rơi mẫu) | latency tổng | out tok/s | completion tok | reasoning tok | zero-content | reasoningCap | prompt_tokens | model |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `rsrouter/ds-flash/nonstream` | 3 | 0 | — | — | 8220.7 ms (p95 11233.2, max 11567.9, n=3) | 69.6 (p95 72, max 72.3, n=3) | 572 (p95 809.6, max 836, n=3) | 514 (p95 734.5, max 759, n=3) | 0 | 0 | 125 (p95 125, max 125, n=3) | deepseek-v4.1-flash |
| `9router/ds-flash/nonstream` | 3 | 0 | — | — | 5797.4 ms (p95 7498.7, max 7687.7, n=3) | 39.8 (p95 55.7, max 57.5, n=3) | 214 (p95 419.2, max 442, n=3) | 108 (p95 162, max 168, n=3) | 0 | 0 | 2966 (p95 2966, max 2966, n=3) | deepseek-v4.1-flash |
| `rsrouter/ds-pro/nonstream` | 3 | 0 | — | — | 14040.1 ms (p95 20503.7, max 21221.9, n=3) | 70.2 (p95 70.6, max 70.7, n=3) | 986 (p95 1448.6, max 1500, n=3) | 908 (p95 1440.8, max 1500, n=3) | 1 | 1 | 125 (p95 125, max 125, n=3) | deepseek-v4.1-flash |
| `9router/ds-pro/nonstream` | 3 | 0 | — | — | 6808.4 ms (p95 10123.7, max 10492.1, n=3) | 41.6 (p95 57.2, max 58.9, n=3) | 283 (p95 584.5, max 618, n=3) | 85 (p95 133.6, max 139, n=3) | 0 | 0 | 2966 (p95 2966, max 2966, n=3) | deepseek-v4.1-flash |

## So khớp theo từng prompt (mỗi prompt có 1-2 mẫu mỗi bên)

| alias/mode/prompt | n (rs/9R) | TTFT byte đầu rs vs 9R (ms) | Δ% | out tok/s rs vs 9R | Δ% |
|---|---|---|---|---|---|
| `ds-flash/nonstream/p5-echo-system` | 2/2 | — vs — | — | 70.9 vs 47.2 | 50.2 |
| `ds-flash/nonstream/p6-identity` | 1/1 | — vs — | — | 53.7 vs 39.8 | 34.9 |
| `ds-pro/nonstream/p5-echo-system` | 2/2 | — vs — | — | 70.5 vs 50.2 | 40.4 |
| `ds-pro/nonstream/p6-identity` | 1/1 | — vs — | — | 49.1 vs 18.1 | 171.3 |

## Chênh lệch prompt_tokens theo từng prompt (phát hiện chèn prompt)

| alias/mode/prompt | rsrouter (n, giá trị) | 9router (n, giá trị) | Δ median | Δ min…max | mixed |
|---|---|---|---|---|---|
| `ds-flash/nonstream/p5-echo-system` | 2: 125/125 | 2: 2966/2966 | 2841 | hằng số | không |
| `ds-flash/nonstream/p6-identity` | 1: 64 | 1: 2905 | 2841 | hằng số | không |
| `ds-pro/nonstream/p5-echo-system` | 2: 125/125 | 2: 2966/2966 | 2841 | hằng số | không |
| `ds-pro/nonstream/p6-identity` | 1: 64 | 1: 2905 | 2841 | hằng số | không |