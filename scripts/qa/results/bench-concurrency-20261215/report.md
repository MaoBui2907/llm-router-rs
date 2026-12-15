# Bench concurrency — 2026-12-15T13:19:36.582Z

Harness: `scripts/qa/bench-concurrency.mjs` · alias: ds-flash · prompt: `c1-short-vi` · max_tokens: 32 · requests/level: 2×concurrency.

## ds-flash / stream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | rsrouter | 2/2 | 0 | 0.31 | 6511.9 | 3255.9 | 3668.6 | 3705.2 | 2869 | 3245.2 | 64 | deepseek-v4.1-flash | completion_tokens,completion_tokens_details,cost,opencode,prompt_tokens,prompt_tokens_details,total_tokens |
| 1 | 9router | 2/2 | 0 | 0.26 | 7734.9 | 3867.4 | 4232.3 | 4264.7 | 3777.2 | 4147.5 | 2905 | deepseek-v4.1-flash | cached_tokens,completion_tokens,completion_tokens_details,prompt_tokens,prompt_tokens_details,reasoning_tokens,total_tokens |
| 4 | rsrouter | 8/8 | 0 | 0.83 | 9638.5 | 3714.8 | 7038.8 | 7632.3 | 3261.7 | 6680.1 | 64 | deepseek-v4.1-flash | completion_tokens,completion_tokens_details,cost,opencode,prompt_tokens,prompt_tokens_details,total_tokens |
| 4 | 9router | 8/8 | 0 | 0.8 | 10053.2 | 4167.1 | 6260 | 6538.2 | 4089.4 | 6042.1 | 2905 | deepseek-v4.1-flash | cached_tokens,completion_tokens,completion_tokens_details,prompt_tokens,prompt_tokens_details,reasoning_tokens,total_tokens |
| 8 | rsrouter | 16/16 | 0 | 1.42 | 11295.7 | 4329.9 | 6522 | 6560.1 | 3867.4 | 6135.5 | 64 | deepseek-v4.1-flash | completion_tokens,completion_tokens_details,cost,opencode,prompt_tokens,prompt_tokens_details,total_tokens |
| 8 | 9router | 16/16 | 0 | 1.09 | 14655.3 | 5452.7 | 10394.8 | 11100.3 | 5352.9 | 10302.8 | 2905 | deepseek-v4.1-flash | cached_tokens,completion_tokens,completion_tokens_details,prompt_tokens,prompt_tokens_details,reasoning_tokens,total_tokens |
| 16 | rsrouter | 32/32 | 0 | 2.73 | 11721.1 | 4992.4 | 7178.2 | 7388.2 | 4511.2 | 6832.2 | 64 | deepseek-v4.1-flash | completion_tokens,completion_tokens_details,cost,opencode,prompt_tokens,prompt_tokens_details,total_tokens |
| 16 | 9router | 32/32 | 0 | 2.19 | 14642 | 4800.7 | 7492.3 | 8815.2 | 4663.5 | 7422.4 | 2905 | deepseek-v4.1-flash | cached_tokens,completion_tokens,completion_tokens_details,prompt_tokens,prompt_tokens_details,reasoning_tokens,total_tokens |
| 32 | rsrouter | 64/64 | 0 | 4.48 | 14271.9 | 3447.4 | 5860.2 | 8109.2 | 2997.5 | 5429.8 | 64 | deepseek-v4.1-flash | completion_tokens,completion_tokens_details,cost,opencode,prompt_tokens,prompt_tokens_details,total_tokens |
| 32 | 9router | 64/64 | 0 | 3.19 | 20063.7 | 6967.4 | 11690.5 | 16204.6 | 6870.4 | 11570.4 | 2905 | deepseek-v4.1-flash | cached_tokens,completion_tokens,completion_tokens_details,prompt_tokens,prompt_tokens_details,reasoning_tokens,total_tokens |

## ds-flash / nonstream

| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | rsrouter | 2/2 | 0 | 0.22 | 9301.6 | 4650.8 | 4979.2 | 5008.4 | - | - | 64 | deepseek-v4.1-flash | completion_tokens,completion_tokens_details,cost,opencode,prompt_tokens,prompt_tokens_details,total_tokens |
| 1 | 9router | 2/2 | 0 | 0.22 | 8908.1 | 4454.1 | 5790.6 | 5909.4 | - | - | 2905 | deepseek-v4.1-flash | completion_tokens,completion_tokens_details,prompt_tokens,prompt_tokens_details,total_tokens |
| 4 | rsrouter | 8/8 | 0 | 0.72 | 11034.5 | 4010.7 | 6032.7 | 6399.3 | - | - | 64 | deepseek-v4.1-flash | completion_tokens,completion_tokens_details,cost,opencode,prompt_tokens,prompt_tokens_details,total_tokens |
| 4 | 9router | 8/8 | 0 | 0.78 | 10193.3 | 4488 | 6187.1 | 6251.1 | - | - | 2905 | deepseek-v4.1-flash | completion_tokens,completion_tokens_details,prompt_tokens,prompt_tokens_details,total_tokens |
| 8 | rsrouter | 16/16 | 0 | 1.8 | 8908.8 | 3729.7 | 4422.9 | 4498.4 | - | - | 64 | deepseek-v4.1-flash | completion_tokens,completion_tokens_details,cost,opencode,prompt_tokens,prompt_tokens_details,total_tokens |
| 8 | 9router | 16/16 | 0 | 1.32 | 12119.2 | 4343.4 | 6689.9 | 7464.8 | - | - | 2905 | deepseek-v4.1-flash | completion_tokens,completion_tokens_details,prompt_tokens,prompt_tokens_details,total_tokens |
| 16 | rsrouter | 32/32 | 0 | 2.45 | 13037.5 | 5582 | 8175.9 | 8764.4 | - | - | 64 | deepseek-v4.1-flash | completion_tokens,completion_tokens_details,cost,opencode,prompt_tokens,prompt_tokens_details,total_tokens |
| 16 | 9router | 32/32 | 0 | 1.73 | 18529.7 | 4138.7 | 6359 | 14840.1 | - | - | 2905 | deepseek-v4.1-flash | completion_tokens,completion_tokens_details,prompt_tokens,prompt_tokens_details,total_tokens |
| 32 | rsrouter | 64/64 | 0 | 5.2 | 12295.9 | 4635.4 | 6664.4 | 9010 | - | - | 64 | deepseek-v4.1-flash | completion_tokens,completion_tokens_details,cost,opencode,prompt_tokens,prompt_tokens_details,total_tokens |
| 32 | 9router | 64/64 | 0 | 3.83 | 16704.1 | 6858.9 | 8768.1 | 9851.9 | - | - | 2905 | deepseek-v4.1-flash | completion_tokens,completion_tokens_details,prompt_tokens,prompt_tokens_details,total_tokens |

