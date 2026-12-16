# Bench concurrency — 2026-12-16T05:34:39.388Z

Harness: `scripts/qa/bench-concurrency.mjs` · alias: ds-flash · prompt: `c1-short-vi` · max_tokens: 32 · requests/level: 4×concurrency.

Source: **local-mock** · commit: `3b967c2305aaeb16f3085c85844896f8173c78d2` · 2026-12-16T05:34:39.388Z → 2026-12-16T05:34:45.774Z
Local condition: release rsrouter binary against mock upstream (TTFT 0 ms, token gap 0 ms, 4 tokens, body 0 ms). Zero upstream latency maximizes internal contention; absolute throughput is not comparable to live-upstream HYP-476 numbers.

## ds-flash / stream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 4 | rsrouter | 16/16 | 0 | 133.89 | 119.5 | 12.9 | 50.5 | 52.8 | 4.1 | 9.5 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 8 | rsrouter | 32/32 | 0 | 201.77 | 158.6 | 43.8 | 54.3 | 55.7 | 5.3 | 11.6 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 801.25 | 319.5 | 70.3 | 102.8 | 111.8 | 40.6 | 98.8 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 128 | rsrouter | 512/512 | 0 | 966.4 | 529.8 | 114.7 | 152 | 161 | 83.3 | 125.4 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 4 | rsrouter | db_acquire_us | 16 | 61.5 | 783.8 | 2465.5 | 2886 | 236 |
| 4 | rsrouter | tx_begin_immediate_us | 16 | 136.5 | 1639 | 2695 | 2959 | 440 |
| 4 | rsrouter | quota_reserve_us | 16 | 192.5 | 1231 | 1231 | 1231 | 350.1 |
| 4 | rsrouter | quota_settle_us | 16 | 340.5 | 1492.3 | 1516.8 | 1523 | 536.8 |
| 4 | rsrouter | key_select_us | 16 | 207 | 1061.8 | 2683.5 | 3089 | 394.6 |
| 4 | rsrouter | select_client_key_us | 16 | 103 | 201.8 | 203.6 | 204 | 121.2 |
| 4 | rsrouter | select_targets_us | 16 | 118 | 3501 | 3765 | 3831 | 591.4 |
| 4 | rsrouter | tx_busy_retries | 16 | 0 | 0 | 0 | 0 | 0 |
| 8 | rsrouter | db_acquire_us | 32 | 50 | 74.3 | 83.9 | 87 | 53.9 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 156.5 | 5567.6 | 8339.3 | 8347 | 1203 |
| 8 | rsrouter | quota_reserve_us | 32 | 166.5 | 5598.9 | 8366.8 | 8377 | 1087.4 |
| 8 | rsrouter | quota_settle_us | 32 | 276.5 | 2443.3 | 3496.3 | 3504 | 647.9 |
| 8 | rsrouter | key_select_us | 32 | 189 | 1276.1 | 2723.8 | 3355 | 358.8 |
| 8 | rsrouter | select_client_key_us | 32 | 95.5 | 174.4 | 194.3 | 203 | 109.1 |
| 8 | rsrouter | select_targets_us | 32 | 93 | 191.2 | 1733.8 | 2413 | 176.6 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 4515.5 | 13405 | 16297 | 16546 | 6072 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 7601.5 | 19611.8 | 36743.4 | 56427 | 8706.7 |
| 64 | rsrouter | quota_reserve_us | 256 | 3076 | 11264.5 | 29397.3 | 55647 | 4424.4 |
| 64 | rsrouter | quota_settle_us | 256 | 8741 | 20183.3 | 26906.8 | 81555 | 10148.1 |
| 64 | rsrouter | key_select_us | 256 | 3772 | 10340 | 21650.5 | 34803 | 4560.8 |
| 64 | rsrouter | select_client_key_us | 256 | 1791 | 6311.3 | 8699.9 | 8824 | 2576.9 |
| 64 | rsrouter | select_targets_us | 256 | 1979.5 | 7017 | 8024.1 | 10402 | 2530.3 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |
| 128 | rsrouter | db_acquire_us | 512 | 19211.5 | 40065.8 | 42655.6 | 43141 | 19541.4 |
| 128 | rsrouter | tx_begin_immediate_us | 512 | 20868 | 42247.7 | 51273.4 | 94711 | 21733.4 |
| 128 | rsrouter | quota_reserve_us | 512 | 9387 | 31056.4 | 42013.6 | 85794 | 11326.3 |
| 128 | rsrouter | quota_settle_us | 512 | 30332 | 52088.9 | 64209.6 | 78583 | 29570.9 |
| 128 | rsrouter | key_select_us | 512 | 10321.5 | 16585.4 | 33067.1 | 59283 | 10736.6 |
| 128 | rsrouter | select_client_key_us | 512 | 8762.5 | 17637.8 | 28642.7 | 32720 | 8881.3 |
| 128 | rsrouter | select_targets_us | 512 | 8270 | 13956.1 | 25358.5 | 28750 | 8062.3 |
| 128 | rsrouter | tx_busy_retries | 512 | 0 | 0 | 0 | 0 | 0 |

## ds-flash / nonstream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 4 | rsrouter | 16/16 | 0 | 663.9 | 24.1 | 3.8 | 11.6 | 12.4 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 8 | rsrouter | 32/32 | 0 | 818.41 | 39.1 | 4.7 | 18.8 | 33.1 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 1152.63 | 222.1 | 44.8 | 61 | 90.6 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 128 | rsrouter | 512/512 | 0 | 1161.79 | 440.7 | 98.3 | 119.9 | 135.5 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 4 | rsrouter | db_acquire_us | 16 | 49 | 64.3 | 64.8 | 65 | 49.9 |
| 4 | rsrouter | tx_begin_immediate_us | 16 | 117.5 | 8345.5 | 8365.9 | 8371 | 1406.4 |
| 4 | rsrouter | quota_reserve_us | 16 | 159.5 | 8388.5 | 8406.5 | 8411 | 1315.1 |
| 4 | rsrouter | quota_settle_us | 16 | 247.5 | 1801 | 3065.8 | 3382 | 625.8 |
| 4 | rsrouter | key_select_us | 16 | 167 | 1223.8 | 1230.3 | 1232 | 296.9 |
| 4 | rsrouter | select_client_key_us | 16 | 72 | 163.3 | 183 | 188 | 86 |
| 4 | rsrouter | select_targets_us | 16 | 81 | 113.5 | 138.7 | 145 | 81.4 |
| 4 | rsrouter | tx_busy_retries | 16 | 0 | 0 | 0 | 0 | 0 |
| 8 | rsrouter | db_acquire_us | 32 | 49 | 73.7 | 154.3 | 189 | 55.3 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 1154.5 | 8908.8 | 10857.6 | 11507 | 1780.6 |
| 8 | rsrouter | quota_reserve_us | 32 | 156 | 3315.4 | 6937.1 | 8559 | 908.1 |
| 8 | rsrouter | quota_settle_us | 32 | 218 | 3375.4 | 24285.4 | 33662 | 1787.9 |
| 8 | rsrouter | key_select_us | 32 | 168.5 | 5621.4 | 8406.2 | 8409 | 1069.3 |
| 8 | rsrouter | select_client_key_us | 32 | 80.5 | 148.9 | 190.6 | 199 | 86.7 |
| 8 | rsrouter | select_targets_us | 32 | 84 | 121.5 | 129.8 | 131 | 83.2 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 7448 | 14290 | 16409.6 | 17055 | 7864.5 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 8458.5 | 17139.8 | 40922.4 | 133422 | 10156.9 |
| 64 | rsrouter | quota_reserve_us | 256 | 4056 | 11583.5 | 22200.1 | 128851 | 5209.7 |
| 64 | rsrouter | quota_settle_us | 256 | 11492 | 21125.3 | 34180.7 | 86330 | 12539 |
| 64 | rsrouter | key_select_us | 256 | 4414.5 | 9015.5 | 23810.7 | 36902 | 5164.7 |
| 64 | rsrouter | select_client_key_us | 256 | 3100 | 5676.8 | 7789.1 | 8354 | 3022.1 |
| 64 | rsrouter | select_targets_us | 256 | 3250 | 5618.8 | 11920.7 | 12643 | 3363.4 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |
| 128 | rsrouter | db_acquire_us | 512 | 17790 | 28228.3 | 29924.9 | 36925 | 17825.6 |
| 128 | rsrouter | tx_begin_immediate_us | 512 | 18922.5 | 31906.1 | 62667.8 | 100731 | 20085 |
| 128 | rsrouter | quota_reserve_us | 512 | 8886 | 18929.9 | 36954.7 | 63499 | 9928.3 |
| 128 | rsrouter | quota_settle_us | 512 | 26692 | 40383.3 | 49646.2 | 132142 | 26545.1 |
| 128 | rsrouter | key_select_us | 512 | 9517 | 18347.8 | 26321.8 | 91255 | 10549.1 |
| 128 | rsrouter | select_client_key_us | 512 | 7287.5 | 17750.8 | 19558.5 | 20877 | 7415.7 |
| 128 | rsrouter | select_targets_us | 512 | 7497.5 | 17734.5 | 20756.7 | 20948 | 7859.4 |
| 128 | rsrouter | tx_busy_retries | 512 | 0 | 0 | 0 | 0 | 0 |

## Internal-wait summary (DB hot-path buckets)

Top-level buckets below are disjoint (not nested with each other): `quota_reserve_us`, `quota_settle_us`, `key_select_us`, `select_client_key_us`, `select_targets_us`. `tx_begin_immediate_us` and `db_acquire_us` are nested inside reserve/key_select (and inside each other) and are excluded from the sum.

| c | mode | endpoint | ok/total | latency p50 ms | top-level wait p50 sum µs | share of p50 latency | db_acquire p50/p95 µs | reserve p95 µs | settle p95 µs | key_select p95 µs | select_client_key p95 µs | select_targets p95 µs | busy retries |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 4 | stream | rsrouter | 16/16 | 12.9 | 961.0 | 7.4% | 61.5 / 783.8 | 1231 | 1492.3 | 1061.8 | 201.8 | 3501 | 0 |
| 8 | stream | rsrouter | 32/32 | 43.8 | 820.5 | 1.9% | 50 / 74.3 | 5598.9 | 2443.3 | 1276.1 | 174.4 | 191.2 | 0 |
| 64 | stream | rsrouter | 256/256 | 70.3 | 19359.5 | 27.5% | 4515.5 / 13405 | 11264.5 | 20183.3 | 10340 | 6311.3 | 7017 | 0 |
| 128 | stream | rsrouter | 512/512 | 114.7 | 67073.0 | 58.5% | 19211.5 / 40065.8 | 31056.4 | 52088.9 | 16585.4 | 17637.8 | 13956.1 | 0 |
| 4 | nonstream | rsrouter | 16/16 | 3.8 | 727.0 | 19.1% | 49 / 64.3 | 8388.5 | 1801 | 1223.8 | 163.3 | 113.5 | 0 |
| 8 | nonstream | rsrouter | 32/32 | 4.7 | 707.0 | 15.0% | 49 / 73.7 | 3315.4 | 3375.4 | 5621.4 | 148.9 | 121.5 | 0 |
| 64 | nonstream | rsrouter | 256/256 | 44.8 | 26312.5 | 58.7% | 7448 / 14290 | 11583.5 | 21125.3 | 9015.5 | 5676.8 | 5618.8 | 0 |
| 128 | nonstream | rsrouter | 512/512 | 98.3 | 59880.0 | 60.9% | 17790 / 28228.3 | 18929.9 | 40383.3 | 18347.8 | 17750.8 | 17734.5 | 0 |

Tiered §4 conclusion and limitations: see `docs/bench.md` §HYP-480 and `docs/perf-analysis.md` §4.

