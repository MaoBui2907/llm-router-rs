# Bench concurrency — 2026-12-16T11:14:09.749Z

Harness: `scripts/qa/bench-concurrency.mjs` · alias: ds-flash · prompt: `c1-short-vi` · max_tokens: 32 · requests/level: 4×concurrency.

Source: **local-mock** · commit: `6f669a7b945cb49b70ee81e633f17d71fda42515` · 2026-12-16T11:14:09.749Z → 2026-12-16T11:14:17.829Z
Local condition: release rsrouter binary against mock upstream (TTFT 0 ms, token gap 0 ms, 4 tokens, body 0 ms). Zero upstream latency maximizes internal contention; absolute throughput is not comparable to live-upstream HYP-476 numbers.

## ds-flash / stream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | 32/32 | 0 | 170.3 | 187.9 | 47.1 | 55 | 64 | 6.9 | 29 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 32 | rsrouter | 128/128 | 0 | 404.55 | 316.4 | 65.7 | 108.8 | 158.6 | 45.5 | 90.9 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 363.17 | 704.9 | 113.8 | 330.4 | 396.6 | 92.7 | 330.3 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | db_acquire_us | 32 | 100.5 | 4394.2 | 8259.8 | 8426 | 679.2 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 1255 | 13761.2 | 30242.3 | 35508 | 3824 |
| 8 | rsrouter | quota_reserve_us | 32 | 1186 | 13128.2 | 30290.7 | 35539 | 3158.5 |
| 8 | rsrouter | quota_settle_us | 32 | 833 | 6017.2 | 8901.4 | 9190 | 1745.1 |
| 8 | rsrouter | key_select_us | 32 | 301.5 | 6914.1 | 11142.1 | 11498 | 1323.5 |
| 8 | rsrouter | select_client_key_us | 32 | 137 | 4379.3 | 9453.9 | 9598 | 736 |
| 8 | rsrouter | select_targets_us | 32 | 155 | 790.4 | 1121.1 | 1237 | 284.9 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 32 | rsrouter | db_acquire_us | 128 | 3956 | 12071.8 | 17490.7 | 18498 | 4730.3 |
| 32 | rsrouter | tx_begin_immediate_us | 128 | 7550.5 | 55002.4 | 120349 | 136650 | 14364.5 |
| 32 | rsrouter | quota_reserve_us | 128 | 2537.5 | 31836.4 | 76756.7 | 131373 | 7373.9 |
| 32 | rsrouter | quota_settle_us | 128 | 8247.5 | 682268.1 | 691832.3 | 691949 | 80983.4 |
| 32 | rsrouter | key_select_us | 128 | 3375.5 | 22304.6 | 76268.2 | 132492 | 7603.6 |
| 32 | rsrouter | select_client_key_us | 128 | 1510.5 | 9119.1 | 10542.5 | 11103 | 2675.7 |
| 32 | rsrouter | select_targets_us | 128 | 1295 | 4636.1 | 9847.5 | 13017 | 1782.1 |
| 32 | rsrouter | tx_busy_retries | 128 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 20581.5 | 42611 | 47077.5 | 221235 | 21951.2 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 24382.5 | 85419.8 | 337926.6 | 629943 | 38450 |
| 64 | rsrouter | quota_reserve_us | 256 | 9060 | 41307.5 | 331308 | 630003 | 22800.3 |
| 64 | rsrouter | quota_settle_us | 256 | 21475 | 46454.5 | 49386.8 | 50543 | 22035.4 |
| 64 | rsrouter | key_select_us | 256 | 13972.5 | 33703 | 93119.5 | 229334 | 17076 |
| 64 | rsrouter | select_client_key_us | 256 | 12004.5 | 212922.5 | 213723.3 | 213950 | 51837.3 |
| 64 | rsrouter | select_targets_us | 256 | 5396 | 15728.3 | 30654.5 | 213387 | 8000.5 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |

## ds-flash / nonstream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | 32/32 | 0 | 360.77 | 88.7 | 17.3 | 45.9 | 60 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 32 | rsrouter | 128/128 | 0 | 97.58 | 1311.7 | 266.9 | 693.9 | 712.4 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 461.01 | 555.3 | 88.3 | 279.2 | 344.2 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | db_acquire_us | 32 | 90.5 | 407.9 | 634.6 | 709 | 132.9 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 1484.5 | 13808.3 | 43991 | 55470 | 4880.2 |
| 8 | rsrouter | quota_reserve_us | 32 | 1337.5 | 13951.2 | 44145.5 | 55649 | 4560.8 |
| 8 | rsrouter | quota_settle_us | 32 | 3884 | 24119.8 | 25458.9 | 25963 | 8058 |
| 8 | rsrouter | key_select_us | 32 | 293 | 2777.2 | 7035.5 | 8668 | 926.8 |
| 8 | rsrouter | select_client_key_us | 32 | 161 | 927.5 | 4934.8 | 6602 | 470.4 |
| 8 | rsrouter | select_targets_us | 32 | 159 | 669 | 705.7 | 710 | 235.9 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 32 | rsrouter | db_acquire_us | 128 | 1887.5 | 7033.5 | 7661.8 | 8572 | 2455.2 |
| 32 | rsrouter | tx_begin_immediate_us | 128 | 5709.5 | 31959.5 | 79752.8 | 104133 | 9592.4 |
| 32 | rsrouter | quota_reserve_us | 128 | 2075 | 29890 | 79821.1 | 104364 | 6760.7 |
| 32 | rsrouter | quota_settle_us | 128 | 216272 | 654906.3 | 657966.6 | 665099 | 234207 |
| 32 | rsrouter | key_select_us | 128 | 1813 | 15047.1 | 22470.9 | 28420 | 3549.7 |
| 32 | rsrouter | select_client_key_us | 128 | 643.5 | 3920.6 | 4070.8 | 5084 | 1036.3 |
| 32 | rsrouter | select_targets_us | 128 | 756 | 2364.1 | 2937.4 | 5357 | 970.4 |
| 32 | rsrouter | tx_busy_retries | 128 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 14467 | 32179.3 | 35139.3 | 175835 | 15439.4 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 16962 | 76471.3 | 238452.1 | 529413 | 28494.1 |
| 64 | rsrouter | quota_reserve_us | 256 | 6356.5 | 58245.5 | 231396.3 | 529483 | 16992.1 |
| 64 | rsrouter | quota_settle_us | 256 | 14834.5 | 48255.3 | 56774.1 | 58641 | 18561.2 |
| 64 | rsrouter | key_select_us | 256 | 9336 | 24602.3 | 60170.5 | 175975 | 12659.1 |
| 64 | rsrouter | select_client_key_us | 256 | 10372 | 171651.5 | 171927.4 | 171996 | 32585.9 |
| 64 | rsrouter | select_targets_us | 256 | 3372 | 17058.5 | 171908.6 | 172037 | 11300.7 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |

## Internal-wait summary (DB hot-path buckets)

Top-level buckets below are disjoint (not nested with each other): `quota_reserve_us`, `quota_settle_us`, `key_select_us`, `select_client_key_us`, `select_targets_us`. `tx_begin_immediate_us` and `db_acquire_us` are nested inside reserve/key_select (and inside each other) and are excluded from the sum.

| c | mode | endpoint | ok/total | latency p50 ms | top-level wait p50 sum µs | share of p50 latency | db_acquire p50/p95 µs | reserve p95 µs | settle p95 µs | key_select p95 µs | select_client_key p95 µs | select_targets p95 µs | busy retries |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | stream | rsrouter | 32/32 | 47.1 | 2612.5 | 5.5% | 100.5 / 4394.2 | 13128.2 | 6017.2 | 6914.1 | 4379.3 | 790.4 | 0 |
| 32 | stream | rsrouter | 128/128 | 65.7 | 16966.0 | 25.8% | 3956 / 12071.8 | 31836.4 | 682268.1 | 22304.6 | 9119.1 | 4636.1 | 0 |
| 64 | stream | rsrouter | 256/256 | 113.8 | 61908.0 | 54.4% | 20581.5 / 42611 | 41307.5 | 46454.5 | 33703 | 212922.5 | 15728.3 | 0 |
| 8 | nonstream | rsrouter | 32/32 | 17.3 | 5834.5 | 33.7% | 90.5 / 407.9 | 13951.2 | 24119.8 | 2777.2 | 927.5 | 669 | 0 |
| 32 | nonstream | rsrouter | 128/128 | 266.9 | 221559.5 | 83.0% | 1887.5 / 7033.5 | 29890 | 654906.3 | 15047.1 | 3920.6 | 2364.1 | 0 |
| 64 | nonstream | rsrouter | 256/256 | 88.3 | 44271.0 | 50.1% | 14467 / 32179.3 | 58245.5 | 48255.3 | 24602.3 | 171651.5 | 17058.5 | 0 |

Tiered §4 conclusion and limitations: see `docs/bench.md` §HYP-480 and `docs/perf-analysis.md` §4.

