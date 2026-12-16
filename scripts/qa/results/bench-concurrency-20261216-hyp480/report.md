# Bench concurrency — 2026-12-16T05:28:17.286Z

Harness: `scripts/qa/bench-concurrency.mjs` · alias: ds-flash · prompt: `c1-short-vi` · max_tokens: 32 · requests/level: 4×concurrency.

Source: **local-mock** · commit: `c53705e671024d78e6b45a43c1eedbefb5a69138` · 2026-12-16T05:28:17.286Z → 2026-12-16T05:28:23.815Z
Local condition: release rsrouter binary against mock upstream (TTFT 0 ms, token gap 0 ms, 4 tokens, body 0 ms). Zero upstream latency maximizes internal contention; absolute throughput is not comparable to live-upstream HYP-476 numbers.

## ds-flash / stream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 4 | rsrouter | 16/16 | 0 | 125.69 | 127.3 | 33.5 | 51.9 | 53.3 | 5.2 | 18.8 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 8 | rsrouter | 32/32 | 0 | 201.13 | 159.1 | 43.9 | 53.4 | 61.1 | 5.6 | 13.8 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 669.46 | 382.4 | 80.9 | 115.4 | 139.4 | 40.9 | 109 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 128 | rsrouter | 512/512 | 0 | 998.83 | 512.6 | 115.7 | 139.3 | 150.8 | 82.3 | 123.4 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 4 | rsrouter | db_acquire_us | 16 | 66 | 619.3 | 1927.8 | 2255 | 198.6 |
| 4 | rsrouter | tx_begin_immediate_us | 16 | 164 | 3441.5 | 3764.3 | 3845 | 776.8 |
| 4 | rsrouter | quota_reserve_us | 16 | 242.5 | 3364.3 | 3427.3 | 3443 | 892.6 |
| 4 | rsrouter | quota_settle_us | 16 | 345 | 4297 | 6063.4 | 6505 | 1040.5 |
| 4 | rsrouter | key_select_us | 16 | 229 | 1638.5 | 2618.9 | 2864 | 497.7 |
| 4 | rsrouter | select_client_key_us | 16 | 126.5 | 1097.3 | 3161.8 | 3678 | 356.9 |
| 4 | rsrouter | select_targets_us | 16 | 110.5 | 2841.8 | 3565.9 | 3747 | 551.8 |
| 4 | rsrouter | tx_busy_retries | 16 | 0 | 0 | 0 | 0 | 0 |
| 8 | rsrouter | db_acquire_us | 32 | 51.5 | 74.3 | 78.8 | 80 | 53.9 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 672.5 | 8353 | 9114.8 | 9457 | 1825.1 |
| 8 | rsrouter | quota_reserve_us | 32 | 196.5 | 5622.6 | 8428 | 8441 | 1379.6 |
| 8 | rsrouter | quota_settle_us | 32 | 307 | 1408 | 6304.4 | 8502 | 812.3 |
| 8 | rsrouter | key_select_us | 32 | 199 | 2299.3 | 6860.7 | 8415 | 687 |
| 8 | rsrouter | select_client_key_us | 32 | 99 | 180.8 | 189.7 | 190 | 108.1 |
| 8 | rsrouter | select_targets_us | 32 | 99.5 | 1373.1 | 2811.5 | 2858 | 272.1 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 7180.5 | 16010.3 | 45000.7 | 46114 | 8871.7 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 8555.5 | 46323 | 74682.5 | 93233 | 12212.8 |
| 64 | rsrouter | quota_reserve_us | 256 | 3370.5 | 14098.3 | 58332.6 | 82228 | 5495.1 |
| 64 | rsrouter | quota_settle_us | 256 | 11871 | 45176.3 | 54481 | 181993 | 13812 |
| 64 | rsrouter | key_select_us | 256 | 4461 | 19291.3 | 42194.4 | 88438 | 7070.2 |
| 64 | rsrouter | select_client_key_us | 256 | 2441.5 | 9867 | 14489.8 | 36448 | 3354.1 |
| 64 | rsrouter | select_targets_us | 256 | 1673.5 | 5917.3 | 9521.5 | 38370 | 2540.3 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |
| 128 | rsrouter | db_acquire_us | 512 | 17853 | 26335.3 | 43705.8 | 44030 | 17691.7 |
| 128 | rsrouter | tx_begin_immediate_us | 512 | 19448.5 | 35876.8 | 46057.2 | 117566 | 19758.2 |
| 128 | rsrouter | quota_reserve_us | 512 | 8630.5 | 16635.5 | 36856.4 | 111442 | 9827.6 |
| 128 | rsrouter | quota_settle_us | 512 | 29516 | 50053.3 | 59816.6 | 127460 | 28575.8 |
| 128 | rsrouter | key_select_us | 512 | 10265.5 | 15392.9 | 36237.4 | 85248 | 10221.1 |
| 128 | rsrouter | select_client_key_us | 512 | 7931 | 13688.3 | 35075.2 | 36868 | 8250.4 |
| 128 | rsrouter | select_targets_us | 512 | 7242.5 | 14293.8 | 16043.4 | 35792 | 7948.8 |
| 128 | rsrouter | tx_busy_retries | 512 | 0 | 0 | 0 | 0 | 0 |

## ds-flash / nonstream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 4 | rsrouter | 16/16 | 0 | 903.95 | 17.7 | 3.3 | 7.9 | 10.6 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 8 | rsrouter | 32/32 | 0 | 761.9 | 42 | 6.2 | 20.5 | 28 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 1138.79 | 224.8 | 43 | 58.7 | 85.3 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 128 | rsrouter | 512/512 | 0 | 1171.89 | 436.9 | 101.9 | 118 | 142.5 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 4 | rsrouter | db_acquire_us | 16 | 48.5 | 63.5 | 64.7 | 65 | 50.7 |
| 4 | rsrouter | tx_begin_immediate_us | 16 | 131 | 4569.5 | 7618.7 | 8381 | 1162.7 |
| 4 | rsrouter | quota_reserve_us | 16 | 164 | 4617.3 | 7656.2 | 8416 | 1069.8 |
| 4 | rsrouter | quota_settle_us | 16 | 225 | 1279.5 | 1280.7 | 1281 | 417 |
| 4 | rsrouter | key_select_us | 16 | 158 | 1227.3 | 1227.8 | 1228 | 292.6 |
| 4 | rsrouter | select_client_key_us | 16 | 83 | 119.5 | 151.9 | 160 | 87.2 |
| 4 | rsrouter | select_targets_us | 16 | 79 | 134.5 | 135.7 | 136 | 82.9 |
| 4 | rsrouter | tx_busy_retries | 16 | 0 | 0 | 0 | 0 | 0 |
| 8 | rsrouter | db_acquire_us | 32 | 54 | 78.6 | 91.5 | 93 | 54.8 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 145.5 | 5590.1 | 16047.9 | 19509 | 1678.8 |
| 8 | rsrouter | quota_reserve_us | 32 | 160 | 5620.9 | 15346.7 | 18473 | 1376.5 |
| 8 | rsrouter | quota_settle_us | 32 | 799.5 | 6267.5 | 14147 | 16689 | 1755.8 |
| 8 | rsrouter | key_select_us | 32 | 169.5 | 2173.1 | 3367.3 | 3393 | 494.5 |
| 8 | rsrouter | select_client_key_us | 32 | 79.5 | 178.9 | 216 | 225 | 92.6 |
| 8 | rsrouter | select_targets_us | 32 | 85 | 155.2 | 184.9 | 192 | 90.1 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 7260 | 15303.3 | 18117.5 | 19051 | 7556.4 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 8749.5 | 18894.8 | 39226.6 | 55711 | 9743.7 |
| 64 | rsrouter | quota_reserve_us | 256 | 3814 | 11947.3 | 36496.5 | 55745 | 4973.7 |
| 64 | rsrouter | quota_settle_us | 256 | 10818.5 | 22279.8 | 35880 | 59813 | 11744 |
| 64 | rsrouter | key_select_us | 256 | 4490.5 | 12394.8 | 20741.7 | 33565 | 5025.9 |
| 64 | rsrouter | select_client_key_us | 256 | 2470 | 5567.5 | 6268.8 | 6559 | 2728.2 |
| 64 | rsrouter | select_targets_us | 256 | 2868.5 | 5604.5 | 13418.8 | 14273 | 3189 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |
| 128 | rsrouter | db_acquire_us | 512 | 17429.5 | 30335.5 | 31173.4 | 33391 | 17589.3 |
| 128 | rsrouter | tx_begin_immediate_us | 512 | 18574.5 | 31807.7 | 43928.4 | 94457 | 19546.9 |
| 128 | rsrouter | quota_reserve_us | 512 | 8789 | 19377.3 | 28420.7 | 87417 | 9594.4 |
| 128 | rsrouter | quota_settle_us | 512 | 26534 | 42380.8 | 48655.5 | 96292 | 26795.4 |
| 128 | rsrouter | key_select_us | 512 | 9933.5 | 19644.5 | 28013.9 | 45474 | 10259 |
| 128 | rsrouter | select_client_key_us | 512 | 6999.5 | 13200.8 | 20068.1 | 20705 | 6805.1 |
| 128 | rsrouter | select_targets_us | 512 | 7302 | 18824.5 | 21073.1 | 21196 | 7998 |
| 128 | rsrouter | tx_busy_retries | 512 | 0 | 0 | 0 | 0 | 0 |

