# Bench concurrency — 2026-12-16T08:38:06.865Z

Harness: `scripts/qa/bench-concurrency.mjs` · alias: ds-flash · prompt: `c1-short-vi` · max_tokens: 32 · requests/level: 4×concurrency.

Source: **local-mock** · commit: `f9629d8b934e804a616949f111e9c401e0a843fc` · 2026-12-16T08:38:06.865Z → 2026-12-16T08:38:26.579Z
Local condition: release rsrouter binary against mock upstream (TTFT 0 ms, token gap 0 ms, 4 tokens, body 0 ms). Zero upstream latency maximizes internal contention; absolute throughput is not comparable to live-upstream HYP-476 numbers.

## ds-flash / stream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | 32/32 | 0 | 43.3 | 739.1 | 159.2 | 296.7 | 329.4 | 133.8 | 266.4 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 32 | rsrouter | 128/128 | 0 | 137.19 | 933 | 186.4 | 355.7 | 696.2 | 162.7 | 314.5 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 132.09 | 1938.1 | 425 | 685.3 | 741.4 | 424.8 | 685.1 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 128 | rsrouter | 512/512 | 0 | 137.58 | 3721.6 | 813.9 | 1118.9 | 1333 | 813.3 | 1118.8 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | db_acquire_us | 32 | 241.5 | 3883.3 | 4986.6 | 5442 | 832.7 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 1054 | 13367.5 | 18522.7 | 20414 | 3337.6 |
| 8 | rsrouter | quota_reserve_us | 32 | 413 | 11504 | 13682.3 | 14483 | 2965.8 |
| 8 | rsrouter | quota_settle_us | 32 | 4751 | 43452.2 | 52834.3 | 57028 | 11343.9 |
| 8 | rsrouter | key_select_us | 32 | 513.5 | 17242.5 | 23441.4 | 24062 | 2898.7 |
| 8 | rsrouter | select_client_key_us | 32 | 1562.5 | 12460.4 | 20067 | 23415 | 3791.4 |
| 8 | rsrouter | select_targets_us | 32 | 675.5 | 4366.7 | 6340.3 | 7097 | 1426.8 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 32 | rsrouter | db_acquire_us | 128 | 9849 | 47204.1 | 61162.7 | 74497 | 17688.3 |
| 32 | rsrouter | tx_begin_immediate_us | 128 | 22020 | 100398.2 | 564034.8 | 674131 | 41654.6 |
| 32 | rsrouter | quota_reserve_us | 128 | 8946 | 77220.6 | 512464.8 | 652296 | 26070.6 |
| 32 | rsrouter | quota_settle_us | 128 | 26755 | 76244.8 | 93081.2 | 105648 | 30520.6 |
| 32 | rsrouter | key_select_us | 128 | 9360.5 | 44871.2 | 77318.5 | 233921 | 17997.7 |
| 32 | rsrouter | select_client_key_us | 128 | 3828 | 35005.8 | 37407.2 | 51077 | 9057.3 |
| 32 | rsrouter | select_targets_us | 128 | 2323.5 | 17334 | 38155.9 | 42953 | 5641.1 |
| 32 | rsrouter | tx_busy_retries | 128 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 25519.5 | 83547.5 | 86969.5 | 94732 | 34440.1 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 39495.5 | 118594 | 183974.7 | 242792 | 48986.9 |
| 64 | rsrouter | quota_reserve_us | 256 | 18371 | 67424.3 | 169559.3 | 218946 | 26616.2 |
| 64 | rsrouter | quota_settle_us | 256 | 40612 | 117560.8 | 137906.8 | 197180 | 52123.1 |
| 64 | rsrouter | key_select_us | 256 | 17592.5 | 73006.3 | 124840.4 | 142448 | 26538.4 |
| 64 | rsrouter | select_client_key_us | 256 | 7972.5 | 49270.5 | 60174.8 | 60884 | 14161 |
| 64 | rsrouter | select_targets_us | 256 | 9475.5 | 36410.8 | 41436.5 | 48002 | 14496.6 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |
| 128 | rsrouter | db_acquire_us | 512 | 150316.5 | 301616.7 | 312892.2 | 315744 | 160968.2 |
| 128 | rsrouter | tx_begin_immediate_us | 512 | 168629 | 333084.2 | 638723.2 | 1028972 | 188350.8 |
| 128 | rsrouter | quota_reserve_us | 512 | 69106.5 | 187536.3 | 433916.4 | 886501 | 84496.3 |
| 128 | rsrouter | quota_settle_us | 512 | 193981 | 366712.5 | 428010.5 | 525306 | 197808.1 |
| 128 | rsrouter | key_select_us | 512 | 95238.5 | 189353.8 | 276782.2 | 865367 | 108204.1 |
| 128 | rsrouter | select_client_key_us | 512 | 57185.5 | 169082.7 | 193281.6 | 198676 | 70142.2 |
| 128 | rsrouter | select_targets_us | 512 | 46533 | 107489.5 | 126371.7 | 238181 | 51889.9 |
| 128 | rsrouter | tx_busy_retries | 512 | 0 | 0 | 0 | 0 | 0 |

## ds-flash / nonstream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | 32/32 | 0 | 101.78 | 314.4 | 80.9 | 116 | 117.2 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 32 | rsrouter | 128/128 | 0 | 163.68 | 782 | 150.9 | 248.6 | 314.8 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 129.72 | 1973.5 | 405.9 | 581.9 | 659.1 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 128 | rsrouter | 512/512 | 0 | 142.53 | 3592.2 | 864 | 1379.1 | 1453.8 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | db_acquire_us | 32 | 427 | 7038.2 | 10329.4 | 10334 | 1748.5 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 1537.5 | 30433.7 | 43536.9 | 44080 | 6316.6 |
| 8 | rsrouter | quota_reserve_us | 32 | 1608.5 | 12412.3 | 13654.7 | 13735 | 3125.8 |
| 8 | rsrouter | quota_settle_us | 32 | 1739 | 20913.1 | 23416.9 | 23858 | 5801.1 |
| 8 | rsrouter | key_select_us | 32 | 494 | 24207.3 | 39535.8 | 41655 | 4772 |
| 8 | rsrouter | select_client_key_us | 32 | 778.5 | 25889.8 | 28396 | 29521 | 5300.7 |
| 8 | rsrouter | select_targets_us | 32 | 524 | 12379.3 | 15886.9 | 16607 | 2774.7 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 32 | rsrouter | db_acquire_us | 128 | 9655.5 | 50466.5 | 54871.3 | 57720 | 15931.7 |
| 32 | rsrouter | tx_begin_immediate_us | 128 | 17903 | 84049 | 141359 | 152668 | 31957.3 |
| 32 | rsrouter | quota_reserve_us | 128 | 8099 | 71691.6 | 135334.3 | 146757 | 21313.9 |
| 32 | rsrouter | quota_settle_us | 128 | 17971.5 | 62664.1 | 125781.6 | 204114 | 24772.2 |
| 32 | rsrouter | key_select_us | 128 | 6897 | 44178.5 | 81063.2 | 85316 | 12350.8 |
| 32 | rsrouter | select_client_key_us | 128 | 3217.5 | 30042.9 | 40525.2 | 40852 | 8709.2 |
| 32 | rsrouter | select_targets_us | 128 | 2873 | 12916.4 | 42910.8 | 48911 | 5165.6 |
| 32 | rsrouter | tx_busy_retries | 128 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 42667.5 | 99208.5 | 107684.2 | 116318 | 49672.1 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 62579 | 143451.5 | 292589.3 | 688584 | 71342.8 |
| 64 | rsrouter | quota_reserve_us | 256 | 21109 | 84069.3 | 210034.1 | 387037 | 34619.1 |
| 64 | rsrouter | quota_settle_us | 256 | 94697.5 | 178762.3 | 249152.2 | 274145 | 91054.9 |
| 64 | rsrouter | key_select_us | 256 | 31810 | 89512.5 | 142331.1 | 691790 | 42118.3 |
| 64 | rsrouter | select_client_key_us | 256 | 13623.5 | 53219.3 | 70625 | 74122 | 21258.3 |
| 64 | rsrouter | select_targets_us | 256 | 16948.5 | 53864 | 71479.7 | 73632 | 22730.3 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |
| 128 | rsrouter | db_acquire_us | 512 | 77575 | 298975.5 | 341495.7 | 374788 | 96179.2 |
| 128 | rsrouter | tx_begin_immediate_us | 512 | 90238 | 335582.7 | 396566.6 | 568814 | 113382.8 |
| 128 | rsrouter | quota_reserve_us | 512 | 34360.5 | 232521.3 | 286094.6 | 491857 | 53024.9 |
| 128 | rsrouter | quota_settle_us | 512 | 97807.5 | 317929 | 435229.6 | 500162 | 114430 |
| 128 | rsrouter | key_select_us | 512 | 49644 | 226185 | 251949.7 | 542217 | 64406.2 |
| 128 | rsrouter | select_client_key_us | 512 | 41556 | 145702.8 | 228834.1 | 246190 | 47671.7 |
| 128 | rsrouter | select_targets_us | 512 | 29629.5 | 134128.8 | 148561.7 | 151166 | 40016.7 |
| 128 | rsrouter | tx_busy_retries | 512 | 0 | 0 | 0 | 0 | 0 |

## Internal-wait summary (DB hot-path buckets)

Top-level buckets below are disjoint (not nested with each other): `quota_reserve_us`, `quota_settle_us`, `key_select_us`, `select_client_key_us`, `select_targets_us`. `tx_begin_immediate_us` and `db_acquire_us` are nested inside reserve/key_select (and inside each other) and are excluded from the sum.

| c | mode | endpoint | ok/total | latency p50 ms | top-level wait p50 sum µs | share of p50 latency | db_acquire p50/p95 µs | reserve p95 µs | settle p95 µs | key_select p95 µs | select_client_key p95 µs | select_targets p95 µs | busy retries |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | stream | rsrouter | 32/32 | 159.2 | 7915.5 | 5.0% | 241.5 / 3883.3 | 11504 | 43452.2 | 17242.5 | 12460.4 | 4366.7 | 0 |
| 32 | stream | rsrouter | 128/128 | 186.4 | 51213.0 | 27.5% | 9849 / 47204.1 | 77220.6 | 76244.8 | 44871.2 | 35005.8 | 17334 | 0 |
| 64 | stream | rsrouter | 256/256 | 425 | 94023.5 | 22.1% | 25519.5 / 83547.5 | 67424.3 | 117560.8 | 73006.3 | 49270.5 | 36410.8 | 0 |
| 128 | stream | rsrouter | 512/512 | 813.9 | 462044.5 | 56.8% | 150316.5 / 301616.7 | 187536.3 | 366712.5 | 189353.8 | 169082.7 | 107489.5 | 0 |
| 8 | nonstream | rsrouter | 32/32 | 80.9 | 5144.0 | 6.4% | 427 / 7038.2 | 12412.3 | 20913.1 | 24207.3 | 25889.8 | 12379.3 | 0 |
| 32 | nonstream | rsrouter | 128/128 | 150.9 | 39058.0 | 25.9% | 9655.5 / 50466.5 | 71691.6 | 62664.1 | 44178.5 | 30042.9 | 12916.4 | 0 |
| 64 | nonstream | rsrouter | 256/256 | 405.9 | 178188.5 | 43.9% | 42667.5 / 99208.5 | 84069.3 | 178762.3 | 89512.5 | 53219.3 | 53864 | 0 |
| 128 | nonstream | rsrouter | 512/512 | 864 | 252997.5 | 29.3% | 77575 / 298975.5 | 232521.3 | 317929 | 226185 | 145702.8 | 134128.8 | 0 |

Tiered §4 conclusion and limitations: see `docs/bench.md` §HYP-480 and `docs/perf-analysis.md` §4.

