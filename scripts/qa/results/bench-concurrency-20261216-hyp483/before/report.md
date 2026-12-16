# Bench concurrency — 2026-12-16T10:08:35.802Z

Harness: `scripts/qa/bench-concurrency.mjs` · alias: ds-flash · prompt: `c1-short-vi` · max_tokens: 32 · requests/level: 4×concurrency.

Source: **local-mock** · commit: `f7d795b852bd547bbd90fdce915f51533fc84847` · 2026-12-16T10:08:35.802Z → 2026-12-16T10:08:50.924Z
Local condition: release rsrouter binary against mock upstream (TTFT 0 ms, token gap 0 ms, 4 tokens, body 0 ms). Zero upstream latency maximizes internal contention; absolute throughput is not comparable to live-upstream HYP-476 numbers.

## ds-flash / stream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | 32/32 | 0 | 102.7 | 311.6 | 73.2 | 95.6 | 146.1 | 41.4 | 93.2 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 32 | rsrouter | 128/128 | 0 | 141.75 | 903 | 198.8 | 330.7 | 353.1 | 177.8 | 330.5 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 162.84 | 1572.1 | 355.9 | 553 | 587.5 | 355.7 | 552.8 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 128 | rsrouter | 512/512 | 0 | 200.23 | 2557.1 | 600.3 | 813.2 | 851.8 | 597.3 | 813.1 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | db_acquire_us | 32 | 131 | 1305.3 | 11677.4 | 16213 | 769.7 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 583.5 | 22843.1 | 80987.8 | 105856 | 7710.3 |
| 8 | rsrouter | quota_reserve_us | 32 | 1382.5 | 22098.8 | 81476.8 | 106505 | 6854.8 |
| 8 | rsrouter | quota_settle_us | 32 | 3533 | 24541 | 25565.4 | 25682 | 6252.4 |
| 8 | rsrouter | key_select_us | 32 | 404.5 | 14417.3 | 25274.8 | 28956 | 2624.4 |
| 8 | rsrouter | select_client_key_us | 32 | 585.5 | 12360.1 | 16326.5 | 17568 | 2725.2 |
| 8 | rsrouter | select_targets_us | 32 | 355.5 | 3243.4 | 13250.2 | 17212 | 1144.3 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 32 | rsrouter | db_acquire_us | 128 | 1019.5 | 10756.5 | 18000.7 | 18540 | 2862.9 |
| 32 | rsrouter | tx_begin_immediate_us | 128 | 3077 | 32646.2 | 42491.9 | 96300 | 7546.2 |
| 32 | rsrouter | quota_reserve_us | 128 | 1765.5 | 19802.6 | 34483.2 | 40101 | 4161.2 |
| 32 | rsrouter | quota_settle_us | 128 | 2927.5 | 24340.8 | 32153.1 | 47994 | 7424.3 |
| 32 | rsrouter | key_select_us | 128 | 1029.5 | 15842 | 38573.7 | 92357 | 4446.9 |
| 32 | rsrouter | select_client_key_us | 128 | 814.5 | 5636.9 | 8501.6 | 8961 | 1511.7 |
| 32 | rsrouter | select_targets_us | 128 | 505.5 | 6224.3 | 9294.1 | 11755 | 1487.3 |
| 32 | rsrouter | tx_busy_retries | 128 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 7875 | 104497 | 118228.7 | 120582 | 26310.6 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 18069.5 | 116307.3 | 165105 | 258457 | 35772.4 |
| 64 | rsrouter | quota_reserve_us | 256 | 9537 | 64673 | 99331.6 | 184138 | 17634.1 |
| 64 | rsrouter | quota_settle_us | 256 | 16266 | 121185.3 | 152133.3 | 215228 | 38075.4 |
| 64 | rsrouter | key_select_us | 256 | 9985.5 | 76207.5 | 87236.3 | 234547 | 21187.2 |
| 64 | rsrouter | select_client_key_us | 256 | 4698 | 35921.5 | 40445.1 | 54092 | 10787.5 |
| 64 | rsrouter | select_targets_us | 256 | 4329 | 40508.3 | 85258.7 | 87305 | 12281.6 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |
| 128 | rsrouter | db_acquire_us | 512 | 89489 | 191372.6 | 278234.5 | 326073 | 101851.7 |
| 128 | rsrouter | tx_begin_immediate_us | 512 | 101976 | 232489.4 | 320097.6 | 432286 | 115009.9 |
| 128 | rsrouter | quota_reserve_us | 512 | 41095.5 | 103325.3 | 164580.5 | 333994 | 50505.2 |
| 128 | rsrouter | quota_settle_us | 512 | 144865 | 373445 | 381180.5 | 450278 | 155414 |
| 128 | rsrouter | key_select_us | 512 | 58632.5 | 161911.9 | 243015.9 | 299833 | 67296.1 |
| 128 | rsrouter | select_client_key_us | 512 | 46143.5 | 169658.1 | 235069.6 | 240110 | 59553.3 |
| 128 | rsrouter | select_targets_us | 512 | 41510 | 98330.3 | 134234 | 161794 | 49023.2 |
| 128 | rsrouter | tx_busy_retries | 512 | 0 | 0 | 0 | 0 | 0 |

## ds-flash / nonstream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | 32/32 | 0 | 204.21 | 156.7 | 32.2 | 81.2 | 99.4 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 32 | rsrouter | 128/128 | 0 | 173.23 | 738.9 | 147.4 | 204.3 | 311.7 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 222.2 | 1152.1 | 256.9 | 371.8 | 451.5 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 128 | rsrouter | 512/512 | 0 | 192.55 | 2659.1 | 581.7 | 985.2 | 1034 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | db_acquire_us | 32 | 568 | 2836.7 | 6430.5 | 8036 | 994.1 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 3758 | 29563.3 | 54723.4 | 62342 | 8832.4 |
| 8 | rsrouter | quota_reserve_us | 32 | 2482.5 | 20535.5 | 49778.6 | 62749 | 6244.6 |
| 8 | rsrouter | quota_settle_us | 32 | 2293 | 15132.3 | 47718 | 59565 | 5212.8 |
| 8 | rsrouter | key_select_us | 32 | 1263 | 15765.6 | 33331.4 | 38575 | 3822.4 |
| 8 | rsrouter | select_client_key_us | 32 | 505.5 | 1844.2 | 7013.4 | 9211 | 874.3 |
| 8 | rsrouter | select_targets_us | 32 | 511.5 | 2158.1 | 2765.7 | 2775 | 699.8 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 32 | rsrouter | db_acquire_us | 128 | 21210.5 | 40231.8 | 45695.3 | 47120 | 20233.6 |
| 32 | rsrouter | tx_begin_immediate_us | 128 | 27188.5 | 86097.4 | 225040.3 | 548499 | 38371.2 |
| 32 | rsrouter | quota_reserve_us | 128 | 12960 | 57309.4 | 178753.9 | 230106 | 19965.4 |
| 32 | rsrouter | quota_settle_us | 128 | 23270 | 56309.3 | 62780.6 | 75348 | 25150.2 |
| 32 | rsrouter | key_select_us | 128 | 13943 | 44357.2 | 75214.9 | 542386 | 20271.2 |
| 32 | rsrouter | select_client_key_us | 128 | 9365 | 21330.1 | 24639.1 | 26253 | 9508 |
| 32 | rsrouter | select_targets_us | 128 | 5844 | 18284.5 | 22249.7 | 35154 | 7480.9 |
| 32 | rsrouter | tx_busy_retries | 128 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 33779.5 | 72352 | 76221.2 | 79703 | 37163.2 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 40801 | 93390.3 | 150384 | 161473 | 47395.4 |
| 64 | rsrouter | quota_reserve_us | 256 | 20089.5 | 55308 | 123603.3 | 161600 | 25272 |
| 64 | rsrouter | quota_settle_us | 256 | 57913.5 | 113701 | 133598.4 | 212325 | 62715.5 |
| 64 | rsrouter | key_select_us | 256 | 18936 | 58144.5 | 101401.1 | 127194 | 24974.6 |
| 64 | rsrouter | select_client_key_us | 256 | 13189 | 41199 | 44764.8 | 51207 | 16006 |
| 64 | rsrouter | select_targets_us | 256 | 15866 | 46351.3 | 53281.9 | 54239 | 18985.1 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |
| 128 | rsrouter | db_acquire_us | 512 | 84065.5 | 188817.3 | 223855.2 | 227156 | 90494.5 |
| 128 | rsrouter | tx_begin_immediate_us | 512 | 95096 | 205296.3 | 263813.6 | 415917 | 99992.2 |
| 128 | rsrouter | quota_reserve_us | 512 | 42628 | 111920.1 | 150028.1 | 348138 | 50576.1 |
| 128 | rsrouter | quota_settle_us | 512 | 102692.5 | 263644.8 | 301872.1 | 746239 | 105228.3 |
| 128 | rsrouter | key_select_us | 512 | 48066.5 | 110561.7 | 154482.8 | 212025 | 51875.9 |
| 128 | rsrouter | select_client_key_us | 512 | 26899 | 88019 | 108367.9 | 120101 | 34457.4 |
| 128 | rsrouter | select_targets_us | 512 | 31814 | 106239 | 116812.9 | 127807 | 39992 |
| 128 | rsrouter | tx_busy_retries | 512 | 0 | 0 | 0 | 0 | 0 |

## Internal-wait summary (DB hot-path buckets)

Top-level buckets below are disjoint (not nested with each other): `quota_reserve_us`, `quota_settle_us`, `key_select_us`, `select_client_key_us`, `select_targets_us`. `tx_begin_immediate_us` and `db_acquire_us` are nested inside reserve/key_select (and inside each other) and are excluded from the sum.

| c | mode | endpoint | ok/total | latency p50 ms | top-level wait p50 sum µs | share of p50 latency | db_acquire p50/p95 µs | reserve p95 µs | settle p95 µs | key_select p95 µs | select_client_key p95 µs | select_targets p95 µs | busy retries |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | stream | rsrouter | 32/32 | 73.2 | 6261.0 | 8.6% | 131 / 1305.3 | 22098.8 | 24541 | 14417.3 | 12360.1 | 3243.4 | 0 |
| 32 | stream | rsrouter | 128/128 | 198.8 | 7042.5 | 3.5% | 1019.5 / 10756.5 | 19802.6 | 24340.8 | 15842 | 5636.9 | 6224.3 | 0 |
| 64 | stream | rsrouter | 256/256 | 355.9 | 44815.5 | 12.6% | 7875 / 104497 | 64673 | 121185.3 | 76207.5 | 35921.5 | 40508.3 | 0 |
| 128 | stream | rsrouter | 512/512 | 600.3 | 332246.5 | 55.3% | 89489 / 191372.6 | 103325.3 | 373445 | 161911.9 | 169658.1 | 98330.3 | 0 |
| 8 | nonstream | rsrouter | 32/32 | 32.2 | 7055.5 | 21.9% | 568 / 2836.7 | 20535.5 | 15132.3 | 15765.6 | 1844.2 | 2158.1 | 0 |
| 32 | nonstream | rsrouter | 128/128 | 147.4 | 65382.0 | 44.4% | 21210.5 / 40231.8 | 57309.4 | 56309.3 | 44357.2 | 21330.1 | 18284.5 | 0 |
| 64 | nonstream | rsrouter | 256/256 | 256.9 | 125994.0 | 49.0% | 33779.5 / 72352 | 55308 | 113701 | 58144.5 | 41199 | 46351.3 | 0 |
| 128 | nonstream | rsrouter | 512/512 | 581.7 | 252100.0 | 43.3% | 84065.5 / 188817.3 | 111920.1 | 263644.8 | 110561.7 | 88019 | 106239 | 0 |

Tiered §4 conclusion and limitations: see `docs/bench.md` §HYP-480 and `docs/perf-analysis.md` §4.

