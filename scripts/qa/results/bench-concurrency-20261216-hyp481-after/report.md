# Bench concurrency — 2026-12-16T10:58:19.028Z

Harness: `scripts/qa/bench-concurrency.mjs` · alias: ds-flash · prompt: `c1-short-vi` · max_tokens: 32 · requests/level: 4×concurrency.

Source: **local-mock** · commit: `6f669a7b945cb49b70ee81e633f17d71fda42515` · 2026-12-16T10:58:19.028Z → 2026-12-16T10:58:27.956Z
Local condition: release rsrouter binary against mock upstream (TTFT 0 ms, token gap 0 ms, 4 tokens, body 0 ms). Zero upstream latency maximizes internal contention; absolute throughput is not comparable to live-upstream HYP-476 numbers.

## ds-flash / stream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | 32/32 | 0 | 174.29 | 183.6 | 46.8 | 60.4 | 72.3 | 6.8 | 32.4 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 32 | rsrouter | 128/128 | 0 | 439.11 | 291.5 | 62.1 | 100.2 | 151.9 | 39 | 89.6 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 472.59 | 541.7 | 105.8 | 168.4 | 240.2 | 94.8 | 168.4 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 128 | rsrouter | 512/512 | 0 | 498.64 | 1026.8 | 223.4 | 291.1 | 381 | 216 | 260.8 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | db_acquire_us | 32 | 64.5 | 2832.3 | 6830.5 | 7173 | 478.7 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 228.5 | 25915.5 | 52388.9 | 60292 | 4439 |
| 8 | rsrouter | quota_reserve_us | 32 | 961 | 12655.9 | 47568.9 | 60499 | 3688.8 |
| 8 | rsrouter | quota_settle_us | 32 | 884 | 5951 | 8704 | 9506 | 1942 |
| 8 | rsrouter | key_select_us | 32 | 300 | 1699.6 | 24074 | 33981 | 1454.1 |
| 8 | rsrouter | select_client_key_us | 32 | 162.5 | 1032.1 | 1609.2 | 1674 | 292.1 |
| 8 | rsrouter | select_targets_us | 32 | 178.5 | 1083.8 | 1558.9 | 1712 | 336.4 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 32 | rsrouter | db_acquire_us | 128 | 4012.5 | 12594.6 | 15186.4 | 16230 | 4504.5 |
| 32 | rsrouter | tx_begin_immediate_us | 128 | 7790 | 49869.7 | 106670 | 181288 | 13927.1 |
| 32 | rsrouter | quota_reserve_us | 128 | 2790 | 31690.5 | 99510.4 | 181359 | 8135.4 |
| 32 | rsrouter | quota_settle_us | 128 | 6428.5 | 135008.9 | 150449.1 | 152748 | 25369.4 |
| 32 | rsrouter | key_select_us | 128 | 3587.5 | 23448.5 | 57541.3 | 79538 | 6305 |
| 32 | rsrouter | select_client_key_us | 128 | 1595 | 8599.1 | 12970.8 | 14743 | 2665 |
| 32 | rsrouter | select_targets_us | 128 | 1343 | 5130.1 | 6934.4 | 12179 | 1811.2 |
| 32 | rsrouter | tx_busy_retries | 128 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 20698 | 33095.5 | 36556.3 | 37658 | 18184 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 23524.5 | 72104.3 | 189320.9 | 340103 | 29488.9 |
| 64 | rsrouter | quota_reserve_us | 256 | 9564.5 | 33790.5 | 158605.9 | 330021 | 14741.8 |
| 64 | rsrouter | quota_settle_us | 256 | 19228.5 | 39443.5 | 53810.4 | 59210 | 19810 |
| 64 | rsrouter | key_select_us | 256 | 13353.5 | 35759.5 | 72484.7 | 233966 | 15466.6 |
| 64 | rsrouter | select_client_key_us | 256 | 8226.5 | 17759 | 18989.6 | 32193 | 8829 |
| 64 | rsrouter | select_targets_us | 256 | 5447 | 12240.5 | 15180.6 | 17808 | 6118.2 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |
| 128 | rsrouter | db_acquire_us | 512 | 62791 | 99679.6 | 114441.6 | 116693 | 61210.8 |
| 128 | rsrouter | tx_begin_immediate_us | 512 | 71816 | 118788.1 | 194725.9 | 660477 | 71524.7 |
| 128 | rsrouter | quota_reserve_us | 512 | 30342.5 | 60279.4 | 137309.4 | 655536 | 34039.3 |
| 128 | rsrouter | quota_settle_us | 512 | 80404 | 171345.9 | 184469.1 | 204770 | 84483.5 |
| 128 | rsrouter | key_select_us | 512 | 38928 | 67666.5 | 112627.4 | 214258 | 39010.6 |
| 128 | rsrouter | select_client_key_us | 512 | 35316.5 | 59811.3 | 63757.8 | 66074 | 32540.9 |
| 128 | rsrouter | select_targets_us | 512 | 19033.5 | 49447.7 | 63538.1 | 66366 | 21835.7 |
| 128 | rsrouter | tx_busy_retries | 512 | 0 | 0 | 0 | 0 | 0 |

## ds-flash / nonstream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | 32/32 | 0 | 374.27 | 85.5 | 8.2 | 43.2 | 76.8 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 32 | rsrouter | 128/128 | 0 | 474.07 | 270 | 39.5 | 97.4 | 158.2 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 612 | 418.3 | 90.3 | 145.8 | 175.8 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 128 | rsrouter | 512/512 | 0 | 469.85 | 1089.7 | 233.6 | 414.7 | 427.6 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | db_acquire_us | 32 | 55.5 | 204.7 | 301.7 | 329 | 84.7 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 1226.5 | 34408.8 | 71184.8 | 79016 | 7805.9 |
| 8 | rsrouter | quota_reserve_us | 32 | 1259 | 34479.9 | 71273.4 | 79108 | 6710.6 |
| 8 | rsrouter | quota_settle_us | 32 | 1372 | 8073 | 9013 | 9102 | 2175.1 |
| 8 | rsrouter | key_select_us | 32 | 215 | 8473.5 | 15497.8 | 18639 | 1458 |
| 8 | rsrouter | select_client_key_us | 32 | 134 | 466.5 | 590.6 | 612 | 188.5 |
| 8 | rsrouter | select_targets_us | 32 | 98 | 331.4 | 839.2 | 988 | 141.9 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 32 | rsrouter | db_acquire_us | 128 | 5036.5 | 10218.8 | 11438 | 13802 | 5026.4 |
| 32 | rsrouter | tx_begin_immediate_us | 128 | 7251 | 58830.1 | 80905.7 | 182277 | 13101.4 |
| 32 | rsrouter | quota_reserve_us | 128 | 2647.5 | 10910.6 | 57761.7 | 59011 | 5021.5 |
| 32 | rsrouter | quota_settle_us | 128 | 7250 | 22040.2 | 79613.2 | 84333 | 10276 |
| 32 | rsrouter | key_select_us | 128 | 3869.5 | 45188.7 | 75227.5 | 180078 | 8525.1 |
| 32 | rsrouter | select_client_key_us | 128 | 1509 | 6711.5 | 7942.6 | 8057 | 2451.3 |
| 32 | rsrouter | select_targets_us | 128 | 1426.5 | 5767.8 | 6978.8 | 7157 | 2046.7 |
| 32 | rsrouter | tx_busy_retries | 128 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 16997.5 | 28213.3 | 29610.5 | 31545 | 17494.1 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 22305.5 | 60560.3 | 118376.7 | 270435 | 26740.9 |
| 64 | rsrouter | quota_reserve_us | 256 | 9121 | 38427 | 75629.8 | 118705 | 13207.9 |
| 64 | rsrouter | quota_settle_us | 256 | 18210.5 | 55783.3 | 65700 | 67085 | 21734.4 |
| 64 | rsrouter | key_select_us | 256 | 10385.5 | 39492.8 | 65339.5 | 187392 | 14097.6 |
| 64 | rsrouter | select_client_key_us | 256 | 8878 | 16918.3 | 19238.8 | 19345 | 8886.5 |
| 64 | rsrouter | select_targets_us | 256 | 7115.5 | 16137.5 | 19235.7 | 19353 | 7551.2 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |
| 128 | rsrouter | db_acquire_us | 512 | 36131 | 81038.9 | 100984.7 | 119924 | 41079.6 |
| 128 | rsrouter | tx_begin_immediate_us | 512 | 41858 | 102954.4 | 187092 | 742311 | 50653.1 |
| 128 | rsrouter | quota_reserve_us | 512 | 16928.5 | 61439 | 115422.8 | 742472 | 25682.3 |
| 128 | rsrouter | quota_settle_us | 512 | 49368 | 234864.7 | 248686 | 255577 | 86851.5 |
| 128 | rsrouter | key_select_us | 512 | 25722 | 50408.3 | 92547.3 | 206436 | 26357.3 |
| 128 | rsrouter | select_client_key_us | 512 | 12198.5 | 47826 | 49482.2 | 50994 | 18952.5 |
| 128 | rsrouter | select_targets_us | 512 | 11525 | 30252.8 | 36759 | 42742 | 12611.1 |
| 128 | rsrouter | tx_busy_retries | 512 | 0 | 0 | 0 | 0 | 0 |

## Internal-wait summary (DB hot-path buckets)

Top-level buckets below are disjoint (not nested with each other): `quota_reserve_us`, `quota_settle_us`, `key_select_us`, `select_client_key_us`, `select_targets_us`. `tx_begin_immediate_us` and `db_acquire_us` are nested inside reserve/key_select (and inside each other) and are excluded from the sum.

| c | mode | endpoint | ok/total | latency p50 ms | top-level wait p50 sum µs | share of p50 latency | db_acquire p50/p95 µs | reserve p95 µs | settle p95 µs | key_select p95 µs | select_client_key p95 µs | select_targets p95 µs | busy retries |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | stream | rsrouter | 32/32 | 46.8 | 2486.0 | 5.3% | 64.5 / 2832.3 | 12655.9 | 5951 | 1699.6 | 1032.1 | 1083.8 | 0 |
| 32 | stream | rsrouter | 128/128 | 62.1 | 15744.0 | 25.4% | 4012.5 / 12594.6 | 31690.5 | 135008.9 | 23448.5 | 8599.1 | 5130.1 | 0 |
| 64 | stream | rsrouter | 256/256 | 105.8 | 55820.0 | 52.8% | 20698 / 33095.5 | 33790.5 | 39443.5 | 35759.5 | 17759 | 12240.5 | 0 |
| 128 | stream | rsrouter | 512/512 | 223.4 | 204024.5 | 91.3% | 62791 / 99679.6 | 60279.4 | 171345.9 | 67666.5 | 59811.3 | 49447.7 | 0 |
| 8 | nonstream | rsrouter | 32/32 | 8.2 | 3078.0 | 37.5% | 55.5 / 204.7 | 34479.9 | 8073 | 8473.5 | 466.5 | 331.4 | 0 |
| 32 | nonstream | rsrouter | 128/128 | 39.5 | 16702.5 | 42.3% | 5036.5 / 10218.8 | 10910.6 | 22040.2 | 45188.7 | 6711.5 | 5767.8 | 0 |
| 64 | nonstream | rsrouter | 256/256 | 90.3 | 53710.5 | 59.5% | 16997.5 / 28213.3 | 38427 | 55783.3 | 39492.8 | 16918.3 | 16137.5 | 0 |
| 128 | nonstream | rsrouter | 512/512 | 233.6 | 115742.0 | 49.5% | 36131 / 81038.9 | 61439 | 234864.7 | 50408.3 | 47826 | 30252.8 | 0 |

Tiered §4 conclusion and limitations: see `docs/bench.md` §HYP-480 and `docs/perf-analysis.md` §4.

