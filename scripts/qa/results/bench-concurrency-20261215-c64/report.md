# Bench concurrency — 2026-12-15T13:24:37.091Z

Harness: `scripts/qa/bench-concurrency.mjs` · alias: ds-flash · prompt: `c1-short-vi` · max_tokens: 32 · requests/level: 1×concurrency.

## ds-flash / stream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 64 | rsrouter | 64/64 | 0 | 7.41 | 8631.7 | 4226.8 | 5638.7 | 7222.6 | 3821.2 | 5486.8 | 64 | deepseek-v4.1-flash | completion_tokens,completion_tokens_details,cost,opencode,prompt_tokens,prompt_tokens_details,total_tokens |
| 64 | 9router | 64/64 | 0 | 3.66 | 17471.2 | 4343.5 | 6926.7 | 14221.6 | 4222.6 | 6790.8 | 2905 | deepseek-v4.1-flash | cached_tokens,completion_tokens,completion_tokens_details,prompt_tokens,prompt_tokens_details,reasoning_tokens,total_tokens |

## ds-flash / nonstream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 64 | rsrouter | 64/64 | 0 | 14.88 | 4300.6 | 3447.5 | 4042.4 | 4298.1 | - | - | 64 | deepseek-v4.1-flash | completion_tokens,completion_tokens_details,cost,opencode,prompt_tokens,prompt_tokens_details,total_tokens |
| 64 | 9router | 64/64 | 0 | 5.56 | 11504.7 | 4841.8 | 5706.6 | 8704.3 | - | - | 2905 | deepseek-v4.1-flash | completion_tokens,completion_tokens_details,prompt_tokens,prompt_tokens_details,total_tokens |

