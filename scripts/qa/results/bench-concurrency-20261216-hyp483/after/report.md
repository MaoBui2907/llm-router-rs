# Bench concurrency — 2026-12-16T10:08:53.013Z

Harness: `scripts/qa/bench-concurrency.mjs` · alias: ds-flash · prompt: `c1-short-vi` · max_tokens: 32 · requests/level: 4×concurrency.

Source: **local-mock** · commit: `f7d795b852bd547bbd90fdce915f51533fc84847` · 2026-12-16T10:08:53.013Z → 2026-12-16T10:09:13.806Z
Local condition: release rsrouter binary against mock upstream (TTFT 0 ms, token gap 0 ms, 4 tokens, body 0 ms). Zero upstream latency maximizes internal contention; absolute throughput is not comparable to live-upstream HYP-476 numbers.

## ds-flash / stream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | 32/32 | 0 | 104.51 | 306.2 | 71.8 | 106.1 | 110.4 | 38.8 | 99.7 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 32 | rsrouter | 128/128 | 0 | 135.61 | 943.9 | 122.4 | 584.9 | 897.7 | 98 | 535.1 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 114.57 | 2234.5 | 267.1 | 1111.9 | 1361.6 | 252.2 | 1111.8 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 128 | rsrouter | 512/512 | 0 | 105.52 | 4852.1 | 853 | 2046.3 | 2579 | 852.9 | 2044.8 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | db_acquire_us | 32 | 274.5 | 3214.1 | 15680.7 | 20783 | 1334.8 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 1439 | 10742.6 | 18199.3 | 20900 | 3235.3 |
| 8 | rsrouter | quota_reserve_us | 32 | 1370.5 | 6729.1 | 18459.7 | 23713 | 2810 |
| 8 | rsrouter | quota_settle_us | 32 | 1905.5 | 10609.1 | 13480.6 | 14512 | 3079.6 |
| 8 | rsrouter | key_select_us | 32 | 829.5 | 8847.3 | 11492.1 | 11990 | 2379.1 |
| 8 | rsrouter | select_client_key_us | 32 | 708.5 | 4277 | 6880.3 | 7526 | 1187.8 |
| 8 | rsrouter | select_targets_us | 32 | 460 | 3019.9 | 9849.4 | 12769 | 1225.6 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 32 | rsrouter | db_acquire_us | 128 | 258 | 5784.1 | 117264 | 159840 | 4786.1 |
| 32 | rsrouter | tx_begin_immediate_us | 128 | 11440 | 408834.3 | 719433.1 | 750199 | 73653.7 |
| 32 | rsrouter | quota_reserve_us | 128 | 8692 | 310708.5 | 720019.2 | 750478 | 57561.8 |
| 32 | rsrouter | quota_settle_us | 128 | 9136 | 100816.3 | 237788.6 | 825018 | 30259 |
| 32 | rsrouter | key_select_us | 128 | 1338.5 | 117903.3 | 377164.7 | 550021 | 19172.2 |
| 32 | rsrouter | select_client_key_us | 128 | 1325.5 | 83820.7 | 150264.1 | 154535 | 12450.4 |
| 32 | rsrouter | select_targets_us | 128 | 881.5 | 18357.2 | 74724.4 | 78353 | 4140.3 |
| 32 | rsrouter | tx_busy_retries | 128 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 1614 | 24098 | 41125.1 | 55367 | 4811.3 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 79385.5 | 847890 | 1116853.4 | 1683238 | 167276.6 |
| 64 | rsrouter | quota_reserve_us | 256 | 21436.5 | 576394.3 | 1101789.9 | 1683353 | 118801.4 |
| 64 | rsrouter | quota_settle_us | 256 | 25258.5 | 467744.5 | 914129 | 1054335 | 82414.1 |
| 64 | rsrouter | key_select_us | 256 | 5573 | 238801.8 | 814994.8 | 1059195 | 54424.1 |
| 64 | rsrouter | select_client_key_us | 256 | 1676.5 | 36402.3 | 56337.3 | 58337 | 5622.4 |
| 64 | rsrouter | select_targets_us | 256 | 1080 | 10599.5 | 19586.2 | 28075 | 2749.1 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |
| 128 | rsrouter | db_acquire_us | 512 | 41446.5 | 191091.5 | 245758.1 | 258531 | 63839.1 |
| 128 | rsrouter | tx_begin_immediate_us | 512 | 157852.5 | 1320452.3 | 1877651 | 4164066 | 335976.7 |
| 128 | rsrouter | quota_reserve_us | 512 | 66616 | 1151308.9 | 1877714.6 | 4159210 | 221135.2 |
| 128 | rsrouter | quota_settle_us | 512 | 123860.5 | 597318 | 1470703.9 | 2404053 | 180966.4 |
| 128 | rsrouter | key_select_us | 512 | 61379.5 | 584734.2 | 1254508.2 | 1655419 | 122033.6 |
| 128 | rsrouter | select_client_key_us | 512 | 10781.5 | 100202.4 | 131307.8 | 139170 | 27627.3 |
| 128 | rsrouter | select_targets_us | 512 | 8031.5 | 65335.4 | 72890.8 | 111193 | 22924.8 |
| 128 | rsrouter | tx_busy_retries | 512 | 0 | 0 | 0 | 0 | 0 |

## ds-flash / nonstream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | 32/32 | 0 | 147.26 | 217.3 | 41.9 | 104.8 | 178.3 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 32 | rsrouter | 128/128 | 0 | 118.95 | 1076.1 | 101.5 | 294.8 | 919.7 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 137.6 | 1860.4 | 328 | 1136.8 | 1461.4 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 128 | rsrouter | 512/512 | 0 | 143.98 | 3556.1 | 548.7 | 1270.9 | 1694 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | db_acquire_us | 32 | 227.5 | 3381 | 4798.8 | 4902 | 818.1 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 5350.5 | 29790 | 51086.2 | 58445 | 9531.9 |
| 8 | rsrouter | quota_reserve_us | 32 | 2584 | 27957.7 | 51152.2 | 58347 | 6852 |
| 8 | rsrouter | quota_settle_us | 32 | 2657 | 26250.2 | 56000.2 | 63726 | 7251.6 |
| 8 | rsrouter | key_select_us | 32 | 2492 | 16501.1 | 24325.1 | 26089 | 4698.1 |
| 8 | rsrouter | select_client_key_us | 32 | 473.5 | 4100.1 | 5155.9 | 5164 | 984.2 |
| 8 | rsrouter | select_targets_us | 32 | 377 | 3230.2 | 6352.9 | 7485 | 843.9 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 32 | rsrouter | db_acquire_us | 128 | 411 | 3409.2 | 4892.2 | 5966 | 778.8 |
| 32 | rsrouter | tx_begin_immediate_us | 128 | 19862 | 208658.9 | 882351.9 | 1037679 | 63449.1 |
| 32 | rsrouter | quota_reserve_us | 128 | 6589 | 136644.7 | 709749.3 | 1036711 | 44529.6 |
| 32 | rsrouter | quota_settle_us | 128 | 4314 | 65747.6 | 121430.6 | 133420 | 13549.7 |
| 32 | rsrouter | key_select_us | 128 | 1944.5 | 83910.9 | 185423.7 | 936405 | 21140.2 |
| 32 | rsrouter | select_client_key_us | 128 | 734 | 4080.9 | 9388.7 | 10140 | 1305.2 |
| 32 | rsrouter | select_targets_us | 128 | 588 | 4746.1 | 7124.9 | 7660 | 1207.1 |
| 32 | rsrouter | tx_busy_retries | 128 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 854 | 8945 | 20986.5 | 32658 | 2290.1 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 58294.5 | 824204.5 | 1117344.4 | 1448394 | 152778.7 |
| 64 | rsrouter | quota_reserve_us | 256 | 20990.5 | 700937.5 | 1056190.6 | 1445717 | 122554.5 |
| 64 | rsrouter | quota_settle_us | 256 | 12519.5 | 205917 | 902720.2 | 993499 | 51067.9 |
| 64 | rsrouter | key_select_us | 256 | 3746.5 | 135168.8 | 543065.1 | 1149692 | 36297 |
| 64 | rsrouter | select_client_key_us | 256 | 1895 | 16411.3 | 23983.5 | 26019 | 3968.6 |
| 64 | rsrouter | select_targets_us | 256 | 1173 | 8954.8 | 19541.9 | 32203 | 2562.5 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |
| 128 | rsrouter | db_acquire_us | 512 | 26077 | 88989.8 | 98618.5 | 103031 | 32814.7 |
| 128 | rsrouter | tx_begin_immediate_us | 512 | 80033.5 | 634911.8 | 1094542.3 | 1446150 | 156728.1 |
| 128 | rsrouter | quota_reserve_us | 512 | 35075 | 435235 | 1040262 | 1446339 | 97239.9 |
| 128 | rsrouter | quota_settle_us | 512 | 64996.5 | 422736.1 | 1014421.4 | 1304681 | 118711.9 |
| 128 | rsrouter | key_select_us | 512 | 28136.5 | 262373.8 | 741576.8 | 1069957 | 65281 |
| 128 | rsrouter | select_client_key_us | 512 | 7374 | 47634.1 | 50723.1 | 65396 | 12678.7 |
| 128 | rsrouter | select_targets_us | 512 | 8362 | 38382.9 | 57013.4 | 66162 | 11721.5 |
| 128 | rsrouter | tx_busy_retries | 512 | 0 | 0 | 0 | 0 | 0 |

## Internal-wait summary (DB hot-path buckets)

Top-level buckets below are disjoint (not nested with each other): `quota_reserve_us`, `quota_settle_us`, `key_select_us`, `select_client_key_us`, `select_targets_us`. `tx_begin_immediate_us` and `db_acquire_us` are nested inside reserve/key_select (and inside each other) and are excluded from the sum.

| c | mode | endpoint | ok/total | latency p50 ms | top-level wait p50 sum µs | share of p50 latency | db_acquire p50/p95 µs | reserve p95 µs | settle p95 µs | key_select p95 µs | select_client_key p95 µs | select_targets p95 µs | busy retries |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | stream | rsrouter | 32/32 | 71.8 | 5274.0 | 7.3% | 274.5 / 3214.1 | 6729.1 | 10609.1 | 8847.3 | 4277 | 3019.9 | 0 |
| 32 | stream | rsrouter | 128/128 | 122.4 | 21373.5 | 17.5% | 258 / 5784.1 | 310708.5 | 100816.3 | 117903.3 | 83820.7 | 18357.2 | 0 |
| 64 | stream | rsrouter | 256/256 | 267.1 | 55024.5 | 20.6% | 1614 / 24098 | 576394.3 | 467744.5 | 238801.8 | 36402.3 | 10599.5 | 0 |
| 128 | stream | rsrouter | 512/512 | 853 | 270669.0 | 31.7% | 41446.5 / 191091.5 | 1151308.9 | 597318 | 584734.2 | 100202.4 | 65335.4 | 0 |
| 8 | nonstream | rsrouter | 32/32 | 41.9 | 8583.5 | 20.5% | 227.5 / 3381 | 27957.7 | 26250.2 | 16501.1 | 4100.1 | 3230.2 | 0 |
| 32 | nonstream | rsrouter | 128/128 | 101.5 | 14169.5 | 14.0% | 411 / 3409.2 | 136644.7 | 65747.6 | 83910.9 | 4080.9 | 4746.1 | 0 |
| 64 | nonstream | rsrouter | 256/256 | 328 | 40324.5 | 12.3% | 854 / 8945 | 700937.5 | 205917 | 135168.8 | 16411.3 | 8954.8 | 0 |
| 128 | nonstream | rsrouter | 512/512 | 548.7 | 143944.0 | 26.2% | 26077 / 88989.8 | 435235 | 422736.1 | 262373.8 | 47634.1 | 38382.9 | 0 |

Tiered §4 conclusion and limitations: see `docs/bench.md` §HYP-480 and `docs/perf-analysis.md` §4.

