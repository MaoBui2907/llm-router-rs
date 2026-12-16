# Bench concurrency — 2026-12-16T07:48:09.909Z

Harness: `scripts/qa/bench-concurrency.mjs` · alias: ds-flash · prompt: `c1-short-vi` · max_tokens: 32 · requests/level: 4×concurrency.

Source: **local-mock** · commit: `f9629d8b934e804a616949f111e9c401e0a843fc` · 2026-12-16T07:48:09.909Z → 2026-12-16T07:48:16.543Z
Local condition: release rsrouter binary against mock upstream (TTFT 0 ms, token gap 0 ms, 4 tokens, body 0 ms). Zero upstream latency maximizes internal contention; absolute throughput is not comparable to live-upstream HYP-476 numbers.

## ds-flash / stream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | 32/32 | 0 | 190.59 | 167.9 | 44.8 | 53.5 | 65.6 | 5.3 | 38.2 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 32 | rsrouter | 128/128 | 0 | 567.88 | 225.4 | 49.5 | 84.7 | 90.7 | 15.1 | 84.7 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 883.67 | 289.7 | 69.6 | 92.2 | 105.9 | 36.2 | 56.8 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 128 | rsrouter | 512/512 | 0 | 892.92 | 573.4 | 125.8 | 184.5 | 210.3 | 105.5 | 165.1 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | db_acquire_us | 32 | 58.5 | 160.9 | 3961.8 | 5669 | 241.7 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 148.5 | 11515.8 | 42834 | 53768 | 2935.8 |
| 8 | rsrouter | quota_reserve_us | 32 | 189.5 | 10235.4 | 42921.9 | 53841 | 2768.6 |
| 8 | rsrouter | quota_settle_us | 32 | 342.5 | 1404.2 | 1446.1 | 1461 | 453.6 |
| 8 | rsrouter | key_select_us | 32 | 206 | 1239.7 | 4710.2 | 6263 | 497 |
| 8 | rsrouter | select_client_key_us | 32 | 144 | 3362.8 | 7221.1 | 7298 | 576.2 |
| 8 | rsrouter | select_targets_us | 32 | 113.5 | 502.8 | 772.7 | 787 | 183.6 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 32 | rsrouter | db_acquire_us | 128 | 828.5 | 4938.5 | 29092.9 | 29457 | 2245.9 |
| 32 | rsrouter | tx_begin_immediate_us | 128 | 2550.5 | 30865.6 | 35378 | 37819 | 4773.2 |
| 32 | rsrouter | quota_reserve_us | 128 | 1232 | 4843 | 34050.3 | 34852 | 2540.5 |
| 32 | rsrouter | quota_settle_us | 128 | 1625 | 8458.1 | 18929.7 | 27939 | 3002.9 |
| 32 | rsrouter | key_select_us | 128 | 1151 | 9195 | 29426.6 | 31766 | 2460.5 |
| 32 | rsrouter | select_client_key_us | 128 | 176 | 2723.5 | 28611.2 | 28698 | 1675.9 |
| 32 | rsrouter | select_targets_us | 128 | 222 | 1621.1 | 2425.2 | 28389 | 743.3 |
| 32 | rsrouter | tx_busy_retries | 128 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 6046.5 | 13931.5 | 16364.4 | 16964 | 6973 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 7086 | 17451 | 31176.2 | 60829 | 9121.2 |
| 64 | rsrouter | quota_reserve_us | 256 | 3206.5 | 8366 | 19409.1 | 56622 | 4059.3 |
| 64 | rsrouter | quota_settle_us | 256 | 10849.5 | 25875 | 41397.1 | 83079 | 12752.1 |
| 64 | rsrouter | key_select_us | 256 | 4034.5 | 13288.5 | 21095.1 | 36163 | 5520.1 |
| 64 | rsrouter | select_client_key_us | 256 | 3004 | 7557.5 | 10826.7 | 13140 | 3376.5 |
| 64 | rsrouter | select_targets_us | 256 | 2700 | 9724.8 | 14449 | 14684 | 3039.3 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |
| 128 | rsrouter | db_acquire_us | 512 | 23812.5 | 55664.3 | 60187.7 | 61903 | 24706.1 |
| 128 | rsrouter | tx_begin_immediate_us | 512 | 25655.5 | 59254.2 | 71813.8 | 91258 | 27475.4 |
| 128 | rsrouter | quota_reserve_us | 512 | 11172 | 26730.1 | 48441.4 | 62721 | 12816.5 |
| 128 | rsrouter | quota_settle_us | 512 | 31919.5 | 54556.9 | 73270.8 | 171970 | 31855.4 |
| 128 | rsrouter | key_select_us | 512 | 13215 | 32404.8 | 47459.5 | 88010 | 15014.7 |
| 128 | rsrouter | select_client_key_us | 512 | 9416.5 | 20525.2 | 23970.9 | 44118 | 10122.8 |
| 128 | rsrouter | select_targets_us | 512 | 8589.5 | 18574.8 | 22936.7 | 43827 | 8915.2 |
| 128 | rsrouter | tx_busy_retries | 512 | 0 | 0 | 0 | 0 | 0 |

## ds-flash / nonstream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | 32/32 | 0 | 903.95 | 35.4 | 5.8 | 12.9 | 18.6 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 32 | rsrouter | 128/128 | 0 | 1267.33 | 101 | 20.7 | 32.2 | 64.2 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 1063.12 | 240.8 | 46.4 | 64.5 | 95.8 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 128 | rsrouter | 512/512 | 0 | 1112.8 | 460.1 | 101.5 | 130.5 | 153.6 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | db_acquire_us | 32 | 59 | 90.3 | 95.8 | 97 | 60.1 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 1184 | 9482.5 | 15674.4 | 18456 | 2213.6 |
| 8 | rsrouter | quota_reserve_us | 32 | 182.5 | 2227 | 6849.5 | 8410 | 763.5 |
| 8 | rsrouter | quota_settle_us | 32 | 273 | 5680.8 | 9201 | 9529 | 1545.3 |
| 8 | rsrouter | key_select_us | 32 | 204 | 8466.4 | 15408.6 | 18512 | 1673.1 |
| 8 | rsrouter | select_client_key_us | 32 | 78 | 137.2 | 179.9 | 188 | 84.8 |
| 8 | rsrouter | select_targets_us | 32 | 83 | 127.7 | 142.7 | 148 | 87.1 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 32 | rsrouter | db_acquire_us | 128 | 2844 | 4849.9 | 5278.9 | 5303 | 2860.3 |
| 32 | rsrouter | tx_begin_immediate_us | 128 | 4238 | 10954 | 21039.9 | 21325 | 4934.9 |
| 32 | rsrouter | quota_reserve_us | 128 | 1730 | 7725 | 20072.3 | 20152 | 2664 |
| 32 | rsrouter | quota_settle_us | 128 | 4570.5 | 11497.9 | 32805.9 | 55519 | 5610.1 |
| 32 | rsrouter | key_select_us | 128 | 2041.5 | 5633.8 | 9761.9 | 10317 | 2486.6 |
| 32 | rsrouter | select_client_key_us | 128 | 1228.5 | 2207.1 | 2942.3 | 3129 | 1248.8 |
| 32 | rsrouter | select_targets_us | 128 | 1117.5 | 2193.7 | 2644.5 | 2914 | 1200.7 |
| 32 | rsrouter | tx_busy_retries | 128 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 8109.5 | 12284.3 | 12996.5 | 13306 | 7916.8 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 8846 | 16336.3 | 49209.8 | 87990 | 10008.7 |
| 64 | rsrouter | quota_reserve_us | 256 | 4159 | 7177.5 | 16397.5 | 39672 | 4590.6 |
| 64 | rsrouter | quota_settle_us | 256 | 12479.5 | 22217 | 32450 | 63982 | 13221.9 |
| 64 | rsrouter | key_select_us | 256 | 4646 | 8314.3 | 43962.5 | 84949 | 5740.9 |
| 64 | rsrouter | select_client_key_us | 256 | 3323.5 | 6479 | 7077.1 | 7232 | 3171.3 |
| 64 | rsrouter | select_targets_us | 256 | 3280 | 6298.8 | 6554.3 | 7055 | 3246.4 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |
| 128 | rsrouter | db_acquire_us | 512 | 19830.5 | 37495.1 | 43057.9 | 43637 | 20456.7 |
| 128 | rsrouter | tx_begin_immediate_us | 512 | 21469.5 | 42453.8 | 51892.8 | 80871 | 22842.1 |
| 128 | rsrouter | quota_reserve_us | 512 | 9364 | 21824.8 | 41322.6 | 69986 | 10656.2 |
| 128 | rsrouter | quota_settle_us | 512 | 27397.5 | 45328.9 | 55258 | 86989 | 27370 |
| 128 | rsrouter | key_select_us | 512 | 11309.5 | 28481.1 | 31528.2 | 69158 | 12516.1 |
| 128 | rsrouter | select_client_key_us | 512 | 6169.5 | 18646.7 | 20043.1 | 29090 | 7348.4 |
| 128 | rsrouter | select_targets_us | 512 | 6476.5 | 19589.9 | 28348 | 29067 | 7884.4 |
| 128 | rsrouter | tx_busy_retries | 512 | 0 | 0 | 0 | 0 | 0 |

## Internal-wait summary (DB hot-path buckets)

Top-level buckets below are disjoint (not nested with each other): `quota_reserve_us`, `quota_settle_us`, `key_select_us`, `select_client_key_us`, `select_targets_us`. `tx_begin_immediate_us` and `db_acquire_us` are nested inside reserve/key_select (and inside each other) and are excluded from the sum.

| c | mode | endpoint | ok/total | latency p50 ms | top-level wait p50 sum µs | share of p50 latency | db_acquire p50/p95 µs | reserve p95 µs | settle p95 µs | key_select p95 µs | select_client_key p95 µs | select_targets p95 µs | busy retries |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | stream | rsrouter | 32/32 | 44.8 | 995.5 | 2.2% | 58.5 / 160.9 | 10235.4 | 1404.2 | 1239.7 | 3362.8 | 502.8 | 0 |
| 32 | stream | rsrouter | 128/128 | 49.5 | 4406.0 | 8.9% | 828.5 / 4938.5 | 4843 | 8458.1 | 9195 | 2723.5 | 1621.1 | 0 |
| 64 | stream | rsrouter | 256/256 | 69.6 | 23794.5 | 34.2% | 6046.5 / 13931.5 | 8366 | 25875 | 13288.5 | 7557.5 | 9724.8 | 0 |
| 128 | stream | rsrouter | 512/512 | 125.8 | 74312.5 | 59.1% | 23812.5 / 55664.3 | 26730.1 | 54556.9 | 32404.8 | 20525.2 | 18574.8 | 0 |
| 8 | nonstream | rsrouter | 32/32 | 5.8 | 820.5 | 14.1% | 59 / 90.3 | 2227 | 5680.8 | 8466.4 | 137.2 | 127.7 | 0 |
| 32 | nonstream | rsrouter | 128/128 | 20.7 | 10688.0 | 51.6% | 2844 / 4849.9 | 7725 | 11497.9 | 5633.8 | 2207.1 | 2193.7 | 0 |
| 64 | nonstream | rsrouter | 256/256 | 46.4 | 27888.0 | 60.1% | 8109.5 / 12284.3 | 7177.5 | 22217 | 8314.3 | 6479 | 6298.8 | 0 |
| 128 | nonstream | rsrouter | 512/512 | 101.5 | 60717.0 | 59.8% | 19830.5 / 37495.1 | 21824.8 | 45328.9 | 28481.1 | 18646.7 | 19589.9 | 0 |

Tiered §4 conclusion and limitations: see `docs/bench.md` §HYP-480 and `docs/perf-analysis.md` §4.

