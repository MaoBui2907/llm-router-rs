# Bench concurrency — 2026-12-16T10:58:09.524Z

Harness: `scripts/qa/bench-concurrency.mjs` · alias: ds-flash · prompt: `c1-short-vi` · max_tokens: 32 · requests/level: 4×concurrency.

Source: **local-mock** · commit: `39dd91e9c3654dbc641e6eff2d102a086829b43e` · 2026-12-16T10:58:09.524Z → 2026-12-16T10:58:18.182Z
Local condition: release rsrouter binary against mock upstream (TTFT 0 ms, token gap 0 ms, 4 tokens, body 0 ms). Zero upstream latency maximizes internal contention; absolute throughput is not comparable to live-upstream HYP-476 numbers.

## ds-flash / stream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | 32/32 | 0 | 170.58 | 187.6 | 47.2 | 52.8 | 55.6 | 8.5 | 31.6 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 32 | rsrouter | 128/128 | 0 | 415.31 | 308.2 | 71.5 | 105.8 | 113.8 | 42.4 | 101.7 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 403.72 | 634.1 | 139.2 | 174.5 | 235.8 | 102.7 | 153.2 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 128 | rsrouter | 512/512 | 0 | 506.48 | 1010.9 | 222.5 | 316.6 | 337.7 | 216.1 | 316.5 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | db_acquire_us | 32 | 64 | 551.4 | 680.1 | 725 | 134.1 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 883.5 | 10362.1 | 19672.6 | 20093 | 1965.2 |
| 8 | rsrouter | quota_reserve_us | 32 | 481 | 2613.5 | 14874.1 | 20128 | 1457 |
| 8 | rsrouter | quota_settle_us | 32 | 537 | 3804.7 | 7502 | 8786 | 1257.5 |
| 8 | rsrouter | key_select_us | 32 | 285.5 | 2299.8 | 14126.2 | 18947 | 1117.9 |
| 8 | rsrouter | select_client_key_us | 32 | 170.5 | 8083.9 | 8167.2 | 8192 | 959 |
| 8 | rsrouter | select_targets_us | 32 | 196 | 1761.1 | 3751 | 4438 | 490.3 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 32 | rsrouter | db_acquire_us | 128 | 3754 | 14531.3 | 16162.7 | 17142 | 5487.4 |
| 32 | rsrouter | tx_begin_immediate_us | 128 | 7578.5 | 27802.3 | 62537.2 | 80297 | 10833.4 |
| 32 | rsrouter | quota_reserve_us | 128 | 3716.5 | 19902.1 | 42385.9 | 80428 | 6117.7 |
| 32 | rsrouter | quota_settle_us | 128 | 9646.5 | 23839.9 | 90600.1 | 193978 | 12429.8 |
| 32 | rsrouter | key_select_us | 128 | 3401.5 | 13489.9 | 31524.6 | 60872 | 5351.9 |
| 32 | rsrouter | select_client_key_us | 128 | 1868.5 | 8582.3 | 11700.9 | 11897 | 2848.5 |
| 32 | rsrouter | select_targets_us | 128 | 1458.5 | 7241.2 | 7549.5 | 7748 | 2243.9 |
| 32 | rsrouter | tx_busy_retries | 128 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 23562 | 38163.5 | 41012.5 | 42202 | 23242 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 26174.5 | 46343.3 | 98148.4 | 146191 | 28046 |
| 64 | rsrouter | quota_reserve_us | 256 | 12107 | 24759.3 | 65382.9 | 70802 | 13417.3 |
| 64 | rsrouter | quota_settle_us | 256 | 37107.5 | 58725.5 | 75824.7 | 130613 | 37403 |
| 64 | rsrouter | key_select_us | 256 | 14680 | 32105.5 | 79330 | 128389 | 16318.9 |
| 64 | rsrouter | select_client_key_us | 256 | 11177.5 | 21659.5 | 26930.7 | 27949 | 11549.8 |
| 64 | rsrouter | select_targets_us | 256 | 8673 | 18793.3 | 21469 | 24329 | 10012.7 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |
| 128 | rsrouter | db_acquire_us | 512 | 41010 | 86563.4 | 97045.3 | 101101 | 42189.7 |
| 128 | rsrouter | tx_begin_immediate_us | 512 | 45420.5 | 92684.7 | 110315.1 | 185926 | 47287.8 |
| 128 | rsrouter | quota_reserve_us | 512 | 20512 | 48681.5 | 71068.4 | 146233 | 22582.2 |
| 128 | rsrouter | quota_settle_us | 512 | 62984.5 | 123923.5 | 137348.6 | 154078 | 61874.4 |
| 128 | rsrouter | key_select_us | 512 | 24566.5 | 48451.8 | 59365.4 | 150979 | 25509.5 |
| 128 | rsrouter | select_client_key_us | 512 | 15638.5 | 40758.7 | 56255.1 | 57717 | 17206 |
| 128 | rsrouter | select_targets_us | 512 | 17345 | 40786.1 | 57230.3 | 58959 | 16055.8 |
| 128 | rsrouter | tx_busy_retries | 512 | 0 | 0 | 0 | 0 | 0 |

## ds-flash / nonstream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | 32/32 | 0 | 691.14 | 46.3 | 8.1 | 23.6 | 28 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 32 | rsrouter | 128/128 | 0 | 577.36 | 221.7 | 49.1 | 78.2 | 113.7 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 525.88 | 486.8 | 101.9 | 144.7 | 166.6 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 128 | rsrouter | 512/512 | 0 | 499.17 | 1025.7 | 227.1 | 330.4 | 356.3 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | db_acquire_us | 32 | 76 | 182.4 | 2723.4 | 3845 | 201.8 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 1219 | 9059.7 | 11476.9 | 12250 | 2093 |
| 8 | rsrouter | quota_reserve_us | 32 | 300.5 | 6343.2 | 11157.5 | 12316 | 1543.2 |
| 8 | rsrouter | quota_settle_us | 32 | 503 | 9323.1 | 19604.2 | 21990 | 2211.5 |
| 8 | rsrouter | key_select_us | 32 | 232.5 | 3512.3 | 7127.8 | 8719 | 941 |
| 8 | rsrouter | select_client_key_us | 32 | 133.5 | 748.3 | 1142.4 | 1148 | 212.8 |
| 8 | rsrouter | select_targets_us | 32 | 119.5 | 395.9 | 671.5 | 691 | 154 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 32 | rsrouter | db_acquire_us | 128 | 6283 | 11837.4 | 15059.4 | 16235 | 6224.7 |
| 32 | rsrouter | tx_begin_immediate_us | 128 | 7824 | 31978.9 | 79567.3 | 90062 | 12080.7 |
| 32 | rsrouter | quota_reserve_us | 128 | 3573.5 | 13365.8 | 22880 | 54324 | 4988.2 |
| 32 | rsrouter | quota_settle_us | 128 | 11128.5 | 20641.5 | 43209.6 | 65195 | 11648.9 |
| 32 | rsrouter | key_select_us | 128 | 4255 | 23181.1 | 74915 | 89484 | 7708.5 |
| 32 | rsrouter | select_client_key_us | 128 | 2458 | 11123.1 | 13076.1 | 13526 | 3209.7 |
| 32 | rsrouter | select_targets_us | 128 | 2704 | 6912.9 | 8072.4 | 8182 | 2939.3 |
| 32 | rsrouter | tx_busy_retries | 128 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 19879.5 | 32712.8 | 37019.7 | 37844 | 18606.4 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 22594.5 | 43991.3 | 68836.2 | 89779 | 23445.5 |
| 64 | rsrouter | quota_reserve_us | 256 | 9487 | 24008.5 | 48127.4 | 61146 | 10699.5 |
| 64 | rsrouter | quota_settle_us | 256 | 24260 | 49619 | 75853 | 111346 | 25882.6 |
| 64 | rsrouter | key_select_us | 256 | 12089 | 29486.3 | 53141 | 80540 | 13858.3 |
| 64 | rsrouter | select_client_key_us | 256 | 8137.5 | 22467.8 | 27651.2 | 28830 | 9534 |
| 64 | rsrouter | select_targets_us | 256 | 6136.5 | 12658.3 | 18358.9 | 25862 | 6064.8 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |
| 128 | rsrouter | db_acquire_us | 512 | 45848 | 63306.8 | 84496.9 | 100770 | 42754 |
| 128 | rsrouter | tx_begin_immediate_us | 512 | 49575.5 | 82082.4 | 106707.8 | 160435 | 48079.5 |
| 128 | rsrouter | quota_reserve_us | 512 | 22188 | 41186.9 | 68137.3 | 144778 | 23598.8 |
| 128 | rsrouter | quota_settle_us | 512 | 59075 | 98857.4 | 122330.5 | 170898 | 61801.1 |
| 128 | rsrouter | key_select_us | 512 | 24684 | 42396.4 | 62603.3 | 127476 | 25426.2 |
| 128 | rsrouter | select_client_key_us | 512 | 18144.5 | 41795.5 | 58886.9 | 60754 | 19402.3 |
| 128 | rsrouter | select_targets_us | 512 | 14650 | 31096.3 | 35860.6 | 37285 | 16608.8 |
| 128 | rsrouter | tx_busy_retries | 512 | 0 | 0 | 0 | 0 | 0 |

## Internal-wait summary (DB hot-path buckets)

Top-level buckets below are disjoint (not nested with each other): `quota_reserve_us`, `quota_settle_us`, `key_select_us`, `select_client_key_us`, `select_targets_us`. `tx_begin_immediate_us` and `db_acquire_us` are nested inside reserve/key_select (and inside each other) and are excluded from the sum.

| c | mode | endpoint | ok/total | latency p50 ms | top-level wait p50 sum µs | share of p50 latency | db_acquire p50/p95 µs | reserve p95 µs | settle p95 µs | key_select p95 µs | select_client_key p95 µs | select_targets p95 µs | busy retries |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | stream | rsrouter | 32/32 | 47.2 | 1670.0 | 3.5% | 64 / 551.4 | 2613.5 | 3804.7 | 2299.8 | 8083.9 | 1761.1 | 0 |
| 32 | stream | rsrouter | 128/128 | 71.5 | 20091.5 | 28.1% | 3754 / 14531.3 | 19902.1 | 23839.9 | 13489.9 | 8582.3 | 7241.2 | 0 |
| 64 | stream | rsrouter | 256/256 | 139.2 | 83745.0 | 60.2% | 23562 / 38163.5 | 24759.3 | 58725.5 | 32105.5 | 21659.5 | 18793.3 | 0 |
| 128 | stream | rsrouter | 512/512 | 222.5 | 141046.5 | 63.4% | 41010 / 86563.4 | 48681.5 | 123923.5 | 48451.8 | 40758.7 | 40786.1 | 0 |
| 8 | nonstream | rsrouter | 32/32 | 8.1 | 1289.0 | 15.9% | 76 / 182.4 | 6343.2 | 9323.1 | 3512.3 | 748.3 | 395.9 | 0 |
| 32 | nonstream | rsrouter | 128/128 | 49.1 | 24119.0 | 49.1% | 6283 / 11837.4 | 13365.8 | 20641.5 | 23181.1 | 11123.1 | 6912.9 | 0 |
| 64 | nonstream | rsrouter | 256/256 | 101.9 | 60110.0 | 59.0% | 19879.5 / 32712.8 | 24008.5 | 49619 | 29486.3 | 22467.8 | 12658.3 | 0 |
| 128 | nonstream | rsrouter | 512/512 | 227.1 | 138741.5 | 61.1% | 45848 / 63306.8 | 41186.9 | 98857.4 | 42396.4 | 41795.5 | 31096.3 | 0 |

Tiered §4 conclusion and limitations: see `docs/bench.md` §HYP-480 and `docs/perf-analysis.md` §4.

