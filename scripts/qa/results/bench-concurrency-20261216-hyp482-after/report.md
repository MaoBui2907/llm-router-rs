# Bench concurrency — 2026-12-16T11:19:13.871Z

Harness: `scripts/qa/bench-concurrency.mjs` · alias: ds-flash · prompt: `c1-short-vi` · max_tokens: 32 · requests/level: 4×concurrency.

Source: **local-mock** · commit: `786bde50fad515b8fc0e1dd7bb230cee3fecceb8` · 2026-12-16T11:19:13.871Z → 2026-12-16T11:19:19.409Z
Local condition: release rsrouter binary against mock upstream (TTFT 0 ms, token gap 0 ms, 4 tokens, body 0 ms). Zero upstream latency maximizes internal contention; absolute throughput is not comparable to live-upstream HYP-476 numbers.

## ds-flash / stream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | 32/32 | 0 | 186.26 | 171.8 | 46.9 | 53.7 | 61.2 | 6.7 | 22.2 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 32 | rsrouter | 128/128 | 0 | 448.81 | 285.2 | 63.4 | 104.3 | 143.9 | 36 | 90.7 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 686.51 | 372.9 | 78.6 | 127.1 | 167.1 | 63 | 105.3 | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | db_acquire_us | 32 | 57 | 2566.7 | 4573.5 | 5071 | 397.6 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 1234.5 | 12066.4 | 42860.2 | 53806 | 3656.8 |
| 8 | rsrouter | quota_reserve_us | 32 | 752 | 12236 | 42962.8 | 53899 | 3684.5 |
| 8 | rsrouter | quota_settle_us | 32 | 1257.5 | 11638.5 | 12772 | 13175 | 2509.5 |
| 8 | rsrouter | key_select_us | 32 | 280 | 1395 | 2837.8 | 3469 | 506.9 |
| 8 | rsrouter | select_client_key_us | 32 | 2 | 3 | 7.1 | 9 | 2.4 |
| 8 | rsrouter | select_targets_us | 32 | 3 | 4 | 4 | 4 | 2.8 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 32 | rsrouter | db_acquire_us | 128 | 6182.5 | 22533.1 | 23949.1 | 24313 | 6966.2 |
| 32 | rsrouter | tx_begin_immediate_us | 128 | 8947.5 | 51391.8 | 108551.7 | 180580 | 16407.6 |
| 32 | rsrouter | quota_reserve_us | 128 | 3594 | 40316.8 | 82110.8 | 180584 | 9778.1 |
| 32 | rsrouter | quota_settle_us | 128 | 6823.5 | 65783.7 | 93387.5 | 96858 | 12065.8 |
| 32 | rsrouter | key_select_us | 128 | 3666 | 26178.4 | 77741.3 | 109727 | 7087.5 |
| 32 | rsrouter | select_client_key_us | 128 | 2 | 3 | 3 | 3 | 1.9 |
| 32 | rsrouter | select_targets_us | 128 | 2 | 3 | 4 | 4 | 2.3 |
| 32 | rsrouter | tx_busy_retries | 128 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 18818.5 | 48072.3 | 51517.1 | 52027 | 22384.3 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 25792 | 63560.5 | 121896.5 | 155025 | 30240.1 |
| 64 | rsrouter | quota_reserve_us | 256 | 9230 | 37364.5 | 94618 | 132630 | 14536.5 |
| 64 | rsrouter | quota_settle_us | 256 | 25184 | 78929 | 87784.6 | 92490 | 31727.9 |
| 64 | rsrouter | key_select_us | 256 | 12355.5 | 37505.5 | 74510.9 | 112025 | 16269 |
| 64 | rsrouter | select_client_key_us | 256 | 1.5 | 3 | 4 | 40 | 1.8 |
| 64 | rsrouter | select_targets_us | 256 | 2 | 3 | 20.5 | 86 | 2.7 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |

## ds-flash / nonstream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | 32/32 | 0 | 207.25 | 154.4 | 18.3 | 88.7 | 123.4 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 32 | rsrouter | 128/128 | 0 | 500.2 | 255.9 | 45.7 | 100.3 | 187.9 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |
| 64 | rsrouter | 256/256 | 0 | 526.1 | 486.6 | 115.7 | 179.3 | 246.2 | - | - | 11 | deepseek-chat | completion_tokens,prompt_tokens,total_tokens |

### Internal wait timings (µs, except `tx_busy_retries` count)

Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.

| c | endpoint | field | n | p50 | p95 | p99 | max | mean |
|---|---|---|---|---|---|---|---|---|
| 8 | rsrouter | db_acquire_us | 32 | 190.5 | 548.4 | 605.3 | 623 | 236.4 |
| 8 | rsrouter | tx_begin_immediate_us | 32 | 2724 | 81021.1 | 117758.6 | 133422 | 14120.3 |
| 8 | rsrouter | quota_reserve_us | 32 | 2209 | 19520.7 | 60983.2 | 79595 | 6323.8 |
| 8 | rsrouter | quota_settle_us | 32 | 3755.5 | 18640.8 | 21118.7 | 21633 | 5576.6 |
| 8 | rsrouter | key_select_us | 32 | 799 | 54767.5 | 114498.2 | 130360 | 8664.3 |
| 8 | rsrouter | select_client_key_us | 32 | 3 | 4 | 4 | 4 | 2.7 |
| 8 | rsrouter | select_targets_us | 32 | 3 | 5 | 33.3 | 46 | 4.3 |
| 8 | rsrouter | tx_busy_retries | 32 | 0 | 0 | 0 | 0 | 0 |
| 32 | rsrouter | db_acquire_us | 128 | 7390.5 | 13836.5 | 15236.4 | 21118 | 7325.2 |
| 32 | rsrouter | tx_begin_immediate_us | 128 | 11370.5 | 42810.7 | 106370.7 | 119641 | 15386 |
| 32 | rsrouter | quota_reserve_us | 128 | 4530.5 | 32250.1 | 53760.4 | 104234 | 8287.5 |
| 32 | rsrouter | quota_settle_us | 128 | 9777.5 | 58018.7 | 72992.3 | 74587 | 15552.9 |
| 32 | rsrouter | key_select_us | 128 | 4912 | 21610.2 | 101753.6 | 109687 | 8452.8 |
| 32 | rsrouter | select_client_key_us | 128 | 2 | 3 | 3.7 | 8 | 1.8 |
| 32 | rsrouter | select_targets_us | 128 | 2 | 4 | 104.7 | 187 | 4.8 |
| 32 | rsrouter | tx_busy_retries | 128 | 0 | 0 | 0 | 0 | 0 |
| 64 | rsrouter | db_acquire_us | 256 | 30978.5 | 72203 | 73905.3 | 74652 | 30967.7 |
| 64 | rsrouter | tx_begin_immediate_us | 256 | 35347.5 | 96193.3 | 165512.1 | 234680 | 41610.8 |
| 64 | rsrouter | quota_reserve_us | 256 | 14462 | 54010.8 | 99049.4 | 188883 | 19774.8 |
| 64 | rsrouter | quota_settle_us | 256 | 20605 | 34450.8 | 36680.4 | 48691 | 19556 |
| 64 | rsrouter | key_select_us | 256 | 19313.5 | 48463.8 | 116539.4 | 234334 | 22529.5 |
| 64 | rsrouter | select_client_key_us | 256 | 2 | 3 | 4 | 29 | 1.8 |
| 64 | rsrouter | select_targets_us | 256 | 2 | 4 | 18.7 | 1257 | 7.5 |
| 64 | rsrouter | tx_busy_retries | 256 | 0 | 0 | 0 | 0 | 0 |

## Internal-wait summary (DB hot-path buckets)

Top-level buckets below are disjoint (not nested with each other): `quota_reserve_us`, `quota_settle_us`, `key_select_us`, `select_client_key_us`, `select_targets_us`. `tx_begin_immediate_us` and `db_acquire_us` are nested inside reserve/key_select (and inside each other) and are excluded from the sum.

| c | mode | endpoint | ok/total | latency p50 ms | top-level wait p50 sum µs | share of p50 latency | db_acquire p50/p95 µs | reserve p95 µs | settle p95 µs | key_select p95 µs | select_client_key p95 µs | select_targets p95 µs | busy retries |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 8 | stream | rsrouter | 32/32 | 46.9 | 2294.5 | 4.9% | 57 / 2566.7 | 12236 | 11638.5 | 1395 | 3 | 4 | 0 |
| 32 | stream | rsrouter | 128/128 | 63.4 | 14087.5 | 22.2% | 6182.5 / 22533.1 | 40316.8 | 65783.7 | 26178.4 | 3 | 3 | 0 |
| 64 | stream | rsrouter | 256/256 | 78.6 | 46773.0 | 59.5% | 18818.5 / 48072.3 | 37364.5 | 78929 | 37505.5 | 3 | 3 | 0 |
| 8 | nonstream | rsrouter | 32/32 | 18.3 | 6769.5 | 37.0% | 190.5 / 548.4 | 19520.7 | 18640.8 | 54767.5 | 4 | 5 | 0 |
| 32 | nonstream | rsrouter | 128/128 | 45.7 | 19224.0 | 42.1% | 7390.5 / 13836.5 | 32250.1 | 58018.7 | 21610.2 | 3 | 4 | 0 |
| 64 | nonstream | rsrouter | 256/256 | 115.7 | 54384.5 | 47.0% | 30978.5 / 72203 | 54010.8 | 34450.8 | 48463.8 | 3 | 4 | 0 |

Tiered §4 conclusion and limitations: see `docs/bench.md` §HYP-480 and `docs/perf-analysis.md` §4.

