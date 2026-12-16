#!/usr/bin/env node
/**
 * Concurrency benchmark: rsrouter vs 9Router (HYP-476).
 *
 *   node scripts/qa/bench-concurrency.mjs --levels 1,4,8,16,32 --rounds 2 \
 *     --out scripts/qa/results/bench-concurrency-20261215
 *
 * Env (names only, values never leave the process):
 *   RSROUTER_BASE_URL / RSROUTER_API_KEY
 *   NINEROUTER_BASE_URL / NINEROUTER_API_KEY
 *
 * Measures, per endpoint × mode × concurrency level:
 *   - throughput (ok requests / wall seconds)
 *   - latency median/p95/p99 (successful requests)
 *   - TTFT of first byte (stream only)
 *   - error rate and status breakdown
 *   - observed response config markers (model, usage shape, prompt_tokens)
 *
 * Fixed body / fixed prompt / fixed max_tokens so both sides receive byte-identical
 * request bodies. Short max_tokens keeps upstream variance low under load.
 *
 * Dev-only, not in CI. Keys come from env and are masked before any artefact is
 * written; the run aborts rather than write a file containing a key.
 */
import { execSync } from 'node:child_process';
import { existsSync, mkdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import {
  TIMING_FIELDS,
  parseTimingLines,
  readNewLogLines,
  seedRouter,
  startMock,
  startRouter,
  summarizeTiming,
} from './bench-local.mjs';

const args = process.argv.slice(2);
const arg = (name, fallback) => {
  const at = args.indexOf(name);
  return at >= 0 && args[at + 1] ? args[at + 1] : fallback;
};
const flag = (name) => args.includes(name);

const levels = arg('--levels', '1,4,8,16,32')
  .split(',')
  .map((s) => Number(s.trim()))
  .filter((n) => Number.isFinite(n) && n > 0);
const rounds = Number(arg('--rounds', '2')); // requests per level = rounds * concurrency
const aliases = arg('--aliases', 'ds-flash').split(',').map((s) => s.trim()).filter(Boolean);
const modeArg = arg('--mode', 'both'); // stream | nonstream | both
const modes = modeArg === 'both' ? ['stream', 'nonstream'] : [modeArg];
const maxTokens = Number(arg('--max-tokens', '32'));
const timeoutMs = Number(arg('--timeout-ms', '120000'));
const warmup = Number(arg('--warmup', '1'));
const outDir = arg('--out', join('scripts', 'qa', 'results', `bench-concurrency-${new Date().toISOString().slice(0, 10)}`));
const promptId = arg('--prompt', 'c1-short-vi');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const now = () => Number(process.hrtime.bigint()) / 1e6;

const local = flag('--local');
const only = arg('--only', local ? 'rsrouter' : 'both');
const bin = arg('--bin', join('target', 'release', 'llm-router'));
const stamp = new Date().toISOString().replace(/[:.]/g, '-');
const localWorkDir = arg('--local-work', join('scripts', 'qa', 'out', `bench-hyp480-${stamp}`));

const LIVE_ENDPOINTS = [
  {
    id: 'rsrouter',
    baseUrl: (process.env.RSROUTER_BASE_URL || 'https://rsrouter.maobui.com/v1').replace(/\/$/, ''),
    apiKey: process.env.RSROUTER_API_KEY || '',
    keyVar: 'RSROUTER_API_KEY',
  },
  {
    id: '9router',
    baseUrl: (process.env.NINEROUTER_BASE_URL || 'https://router.maobui.com/v1').replace(/\/$/, ''),
    apiKey: process.env.NINEROUTER_API_KEY || '',
    keyVar: 'NINEROUTER_API_KEY',
  },
];

const PROMPTS = {
  'c1-short-vi': 'Thủ đô của Nhật Bản là gì? Trả lời đúng một câu tiếng Việt, không thêm gì.',
  'c2-code-rust': 'Viết hàm Rust cộng hai số nguyên, chỉ trả về code, không giải thích.',
};
const prompt = PROMPTS[promptId] || PROMPTS['c1-short-vi'];

/* ------------------------------------------------- local fixture (HYP-486) */

let ENDPOINTS;
let timingLogPath = null;
let localStack = null;
let mockPace = null;

if (local) {
  if (aliases.length !== 1) {
    console.error('--local seeds exactly one alias; pass a single --aliases value');
    process.exit(2);
  }
  if (!existsSync(bin)) {
    console.error(`router binary not found: ${bin} — run cargo build --release`);
    process.exit(2);
  }
  mkdirSync(localWorkDir, { recursive: true });
  const dbPath = join(localWorkDir, 'router.db');
  for (const suffix of ['', '-wal', '-shm']) rmSync(dbPath + suffix, { force: true });
  const pace = {
    ttft: Number(arg('--mock-ttft-ms', '0')),
    token: Number(arg('--mock-token-ms', '0')),
    tokens: Number(arg('--mock-tokens', '4')),
    body: Number(arg('--mock-body-ms', '0')),
  };
  const mock = await startMock({ outDir: localWorkDir, pace });
  const routerLogPath = join(localWorkDir, 'router.log');
  const router = await startRouter({ outDir: localWorkDir, bin, dbPath, logPath: routerLogPath });
  const seeded = await seedRouter({
    routerBase: router.baseUrl,
    mockBase: mock.baseUrl,
    dbPath,
    aliasName: aliases[0],
  });
  localStack = { mock, router, pace, seeded };
  mockPace = mock.pace;
  timingLogPath = routerLogPath;
  ENDPOINTS = [
    { id: 'rsrouter', baseUrl: `${router.baseUrl}/v1`, apiKey: seeded.key, keyVar: 'LOCAL_FIXTURE_KEY' },
  ];
} else {
  ENDPOINTS =
    only === 'both' ? LIVE_ENDPOINTS : LIVE_ENDPOINTS.filter((e) => e.id === only);
}

let SECRETS = ENDPOINTS.map((e) => e.apiKey).filter((s) => s.length >= 8);
const mask = (s) => {
  let out = String(s ?? '');
  for (const k of SECRETS) out = out.split(k).join('[REDACTED]');
  return out;
};

for (const e of ENDPOINTS) {
  if (!e.apiKey) {
    console.error(`missing ${e.keyVar}`);
    process.exit(2);
  }
}

const bodyFor = (alias, mode) => ({
  model: alias,
  stream: mode === 'stream',
  max_tokens: maxTokens,
  messages: [{ role: 'user', content: prompt }],
});

/* ------------------------------------------------------------------ stats */

const stats = (values) => {
  const v = values.filter((x) => Number.isFinite(x)).sort((a, b) => a - b);
  if (!v.length) return null;
  const pct = (p) => {
    const idx = ((v.length - 1) * p) / 100;
    const lo = Math.floor(idx);
    const hi = Math.ceil(idx);
    return v[lo] + (v[hi] - v[lo]) * (idx - lo);
  };
  const sum = v.reduce((a, b) => a + b, 0);
  return {
    n: v.length,
    min: +v[0].toFixed(1),
    max: +v[v.length - 1].toFixed(1),
    mean: +(sum / v.length).toFixed(1),
    median: +pct(50).toFixed(1),
    p95: +pct(95).toFixed(1),
    p99: +pct(99).toFixed(1),
  };
};

/* ----------------------------------------------------------------- one call */

const call = async (endpoint, body) => {
  const t0 = now();
  const ac = new AbortController();
  const timer = setTimeout(() => ac.abort(), timeoutMs);
  const startedAt = Date.now();
  try {
    const res = await fetch(`${endpoint.baseUrl}/chat/completions`, {
      method: 'POST',
      headers: { 'content-type': 'application/json', authorization: `Bearer ${endpoint.apiKey}` },
      body: JSON.stringify(body),
      signal: ac.signal,
    });
    if (!body.stream) {
      const raw = await res.text();
      const latencyMs = +(now() - t0).toFixed(1);
      let json = null;
      try {
        json = JSON.parse(raw);
      } catch {
        /* keep raw for the error report */
      }
      return {
        ok: res.ok,
        status: res.status,
        startedAt,
        latencyMs,
        ttftMs: null,
        model: json?.model ?? null,
        usage: json?.usage ?? null,
        error: res.ok ? null : mask(raw).slice(0, 300),
      };
    }
    if (!res.ok) {
      const raw = await res.text();
      return {
        ok: false,
        status: res.status,
        startedAt,
        latencyMs: +(now() - t0).toFixed(1),
        ttftMs: null,
        model: null,
        usage: null,
        error: mask(raw).slice(0, 300),
      };
    }
    const reader = res.body.getReader();
    const decoder = new TextDecoder();
    let buffer = '';
    let usage = null;
    let model = null;
    let tFirstAny = null;
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });
      let nl;
      while ((nl = buffer.indexOf('\n')) >= 0) {
        const line = buffer.slice(0, nl).trim();
        buffer = buffer.slice(nl + 1);
        if (!line.startsWith('data:')) continue;
        const data = line.slice(5).trim();
        if (!data || data === '[DONE]') continue;
        let evt;
        try {
          evt = JSON.parse(data);
        } catch {
          continue;
        }
        if (evt.model && !model) model = evt.model;
        if (evt.usage) usage = evt.usage;
        const delta = evt.choices?.[0]?.delta ?? {};
        if (tFirstAny === null && (delta.content || delta.reasoning_content)) tFirstAny = now();
      }
    }
    return {
      ok: true,
      status: res.status,
      startedAt,
      latencyMs: +(now() - t0).toFixed(1),
      ttftMs: tFirstAny === null ? null : +(tFirstAny - t0).toFixed(1),
      model,
      usage,
      error: null,
    };
  } catch (e) {
    return {
      ok: false,
      status: 0,
      startedAt,
      latencyMs: +(now() - t0).toFixed(1),
      ttftMs: null,
      model: null,
      usage: null,
      error: mask(e?.name === 'AbortError' ? `timeout after ${timeoutMs}ms` : e?.message || e).slice(0, 300),
    };
  } finally {
    clearTimeout(timer);
  }
};

/* -------------------------------------------------------------- one level */

let timingLogOffset = null;

async function runLevel(endpoint, alias, mode, concurrency) {
  const total = Math.max(rounds * concurrency, concurrency);
  const body = bodyFor(alias, mode);
  const results = [];
  let next = 0;
  const logStart = timingLogPath
    ? (timingLogOffset === null ? statSync(timingLogPath).size : timingLogOffset)
    : null;
  const wallStart = now();
  const workers = Array.from({ length: Math.min(concurrency, total) }, async () => {
    for (;;) {
      const idx = next++;
      if (idx >= total) return;
      results.push(await call(endpoint, body));
    }
  });
  await Promise.all(workers);
  const wallMs = +(now() - wallStart).toFixed(1);
  let timing = null;
  if (timingLogPath) {
    // Detached stream finalisers emit `proxied stream` after the client has
    // received [DONE]; wait briefly until all lines for this level arrived.
    const deadline = Date.now() + 3000;
    let text = '';
    let offset = logStart;
    let parsed = { events: [], invalid: 0 };
    for (;;) {
      const chunk = readNewLogLines(timingLogPath, offset);
      offset = chunk.nextOffset;
      text += chunk.text;
      parsed = parseTimingLines(text);
      const matched = parsed.events.filter((e) => (mode === 'stream' ? e.stream : !e.stream));
      if (matched.length >= total || Date.now() >= deadline) break;
      await sleep(100);
    }
    timingLogOffset = offset;
    const matched = parsed.events.filter((e) => (mode === 'stream' ? e.stream : !e.stream));
    timing = {
      ...summarizeTiming(matched),
      logEvents: parsed.events.length,
      matchedEvents: matched.length,
      invalidLines: parsed.invalid,
    };
  }
  const okResults = results.filter((r) => r.ok);
  const statuses = {};
  for (const r of results) statuses[r.status] = (statuses[r.status] || 0) + 1;
  const promptTokens = okResults.map((r) => r.usage?.prompt_tokens).filter((n) => Number.isFinite(n));
  return {
    endpoint: endpoint.id,
    alias,
    mode,
    concurrency,
    requests: total,
    ok: okResults.length,
    errors: total - okResults.length,
    errorRate: +(100 * (total - okResults.length) / total).toFixed(1),
    statuses,
    wallMs,
    throughputRps: +(okResults.length / (wallMs / 1000)).toFixed(2),
    latencyMs: stats(okResults.map((r) => r.latencyMs)),
    ttftMs: stats(okResults.map((r) => r.ttftMs).filter((x) => x !== null)),
    models: [...new Set(okResults.map((r) => r.model))],
    promptTokens: stats(promptTokens),
    completionTokens: stats(okResults.map((r) => r.usage?.completion_tokens).filter((n) => Number.isFinite(n))),
    usageShapes: [...new Set(okResults.map((r) => (r.usage ? Object.keys(r.usage).sort().join(',') : null)))],
    errorSamples: [...new Set(results.filter((r) => !r.ok).map((r) => `${r.status}: ${r.error}`))].slice(0, 3),
    timing,
    samples: results.map((r) => ({
      endpoint: endpoint.id,
      alias,
      mode,
      concurrency,
      ok: r.ok,
      status: r.status,
      startedAt: r.startedAt,
      latencyMs: r.latencyMs,
      ttftMs: r.ttftMs,
      prompt_tokens: r.usage?.prompt_tokens ?? null,
      completion_tokens: r.usage?.completion_tokens ?? null,
      cached_tokens: r.usage?.prompt_tokens_details?.cached_tokens ?? null,
      model: r.model,
      error: r.error,
    })),
  };
}

/* -------------------------------------------------------------------- main */

const startedAt = new Date().toISOString();
const records = [];
for (const alias of aliases) {
  for (const mode of modes) {
    // Warm-up: one sequential request per endpoint, discarded.
    for (const ep of ENDPOINTS) {
      if (warmup > 0) await call(ep, bodyFor(alias, mode));
    }
    if (timingLogPath) {
      // Discard warm-up log lines (and any detached finaliser line) so timing
      // aggregation only sees the measured levels that follow.
      await sleep(200);
      timingLogOffset = statSync(timingLogPath).size;
    }
    for (const c of levels) {
      for (const ep of ENDPOINTS) {
        const rec = await runLevel(ep, alias, mode, c);
        const { samples, ...cell } = rec;
        records.push({ cell, samples });
        console.log(`${ep.id} ${alias} ${mode} c=${c}: ok ${rec.ok}/${rec.requests} req/s ${rec.throughputRps} lat p50 ${rec.latencyMs?.median ?? '-'} p95 ${rec.latencyMs?.p95 ?? '-'} ttft p50 ${rec.ttftMs?.median ?? '-'} err ${rec.errorRate}% timing(n=${rec.timing?.matchedEvents ?? '-'} reserve p95 ${rec.timing?.by_field.quota_reserve_us?.p95 ?? '-'} acquire p95 ${rec.timing?.by_field.db_acquire_us?.p95 ?? '-'} retries ${rec.timing?.totalBusyRetries ?? '-'})`);
      }
      await sleep(500);
    }
  }
}

if (localStack) {
  await localStack.router.stop();
  await localStack.mock.stop();
}

const finishedAt = new Date().toISOString();
const source = local ? 'local-mock' : 'live';
const gitCommit = (() => {
  try {
    return execSync('git rev-parse HEAD', { encoding: 'utf8' }).trim();
  } catch {
    return null;
  }
})();
const flatSamples = records.flatMap((r) => r.samples);
const cells = records.map((r) => r.cell);
const summary = {
  startedAt,
  finishedAt,
  source,
  commit: arg('--commit', gitCommit),
  harness: 'scripts/qa/bench-concurrency.mjs',
  percentileMethod: 'linear interpolation, idx = (n-1)·p/100',
  levels,
  rounds,
  alias: aliases,
  mode: modes,
  maxTokens,
  promptId,
  prompt,
  conditions: {
    measuredAt: startedAt,
    source,
    levels,
    requestsPerLevel: 'max(rounds * concurrency, concurrency)',
    rounds,
    modes,
    aliases,
    maxTokens,
    promptId,
    ...(localStack
      ? {
          local: {
            routerBinary: bin,
            routerProfile: 'release',
            mockUpstream: 'scripts/qa/mock-upstream-latency.mjs',
            mockPace,
            note: 'zero-latency mock upstream maximizes internal contention; absolute throughput is not comparable to live-upstream HYP-476 numbers',
          },
        }
      : {}),
  },
  endpoints: ENDPOINTS.map((e) => ({
    id: e.id,
    baseUrl: local ? 'http://127.0.0.1:<ephemeral>/v1' : e.baseUrl,
    keyVar: e.keyVar,
  })),
  cells,
};

const jsonl = flatSamples.map((s) => JSON.stringify(s)).join('\n') + '\n';

/* report */
const lines = [];
lines.push(`# Bench concurrency — ${startedAt}`);
lines.push('');
lines.push(`Harness: \`scripts/qa/bench-concurrency.mjs\` · alias: ${aliases.join(', ')} · prompt: \`${promptId}\` · max_tokens: ${maxTokens} · requests/level: ${rounds}×concurrency.`);
lines.push('');
lines.push(`Source: **${source}** · commit: \`${summary.commit ?? 'unknown'}\` · ${startedAt} → ${finishedAt}`);
if (localStack) {
  lines.push(`Local condition: release rsrouter binary against mock upstream (TTFT ${mockPace.ttftMs} ms, token gap ${mockPace.tokenMs} ms, ${mockPace.tokens} tokens, body ${mockPace.bodyMs} ms). Zero upstream latency maximizes internal contention; absolute throughput is not comparable to live-upstream HYP-476 numbers.`);
}
lines.push('');
for (const alias of aliases) {
  for (const mode of modes) {
    lines.push(`## ${alias} / ${mode}`);
    lines.push('');
    lines.push('| c | endpoint | ok/total | err% | req/s | wall ms | lat p50 | lat p95 | lat p99 | TTFT p50 | TTFT p95 | prompt_tok p50 | model | usage shape |');
    lines.push('|---|---|---|---|---|---|---|---|---|---|---|---|---|---|');
    for (const c of levels) {
      for (const ep of ENDPOINTS) {
        const r = cells.find((x) => x.alias === alias && x.mode === mode && x.concurrency === c && x.endpoint === ep.id);
        if (!r) continue;
        lines.push(`| ${c} | ${ep.id} | ${r.ok}/${r.requests} | ${r.errorRate} | ${r.throughputRps} | ${r.wallMs} | ${r.latencyMs?.median ?? '-'} | ${r.latencyMs?.p95 ?? '-'} | ${r.latencyMs?.p99 ?? '-'} | ${r.ttftMs?.median ?? '-'} | ${r.ttftMs?.p95 ?? '-'} | ${r.promptTokens?.median ?? '-'} | ${r.models.join('|') || '-'} | ${r.usageShapes.join(' ; ') || '-'} |`);
      }
    }
    lines.push('');
    const timingCells = cells.filter(
      (x) => x.alias === alias && x.mode === mode && x.timing && x.timing.by_field,
    );
    if (timingCells.length) {
      lines.push('### Internal wait timings (µs, except `tx_busy_retries` count)');
      lines.push('');
      lines.push('Nested fields are not disjoint: `quota_reserve_us` / `key_select_us` include `tx_begin_immediate_us` / `db_acquire_us`. Do not sum them.');
      lines.push('');
      lines.push('| c | endpoint | field | n | p50 | p95 | p99 | max | mean |');
      lines.push('|---|---|---|---|---|---|---|---|---|');
      for (const c of levels) {
        for (const ep of ENDPOINTS) {
          const r = cells.find(
            (x) => x.alias === alias && x.mode === mode && x.concurrency === c && x.endpoint === ep.id,
          );
          if (!r?.timing?.by_field) continue;
          for (const field of TIMING_FIELDS) {
            const st = r.timing.by_field[field];
            if (!st) continue;
            lines.push(`| ${c} | ${ep.id} | ${field} | ${st.n} | ${st.p50} | ${st.p95} | ${st.p99} | ${st.max} | ${st.mean} |`);
          }
          if (r.timing.matchedEvents !== r.requests || r.timing.logEvents !== r.requests) {
            lines.push('');
            lines.push(`> c=${c} ${ep.id}: timing log events ${r.timing.logEvents}, matched ${r.timing.matchedEvents}, requests ${r.requests}, invalid ${r.timing.invalidLines}.`);
            lines.push('');
          }
        }
      }
      lines.push('');
    }
    const errs = cells.filter((x) => x.alias === alias && x.mode === mode && x.errorSamples.length);
    if (errs.length) {
      lines.push('Error samples:');
      for (const r of errs) lines.push(`- ${r.endpoint} c=${r.concurrency}: ${r.errorSamples.join(' | ')}`);
      lines.push('');
    }
  }
}
/* internal-wait summary table + tiered conclusion pointer */
const topBuckets = [
  'quota_reserve_us',
  'quota_settle_us',
  'key_select_us',
  'select_client_key_us',
  'select_targets_us',
];
lines.push('## Internal-wait summary (DB hot-path buckets)');
lines.push('');
lines.push('Top-level buckets below are disjoint (not nested with each other): `quota_reserve_us`, `quota_settle_us`, `key_select_us`, `select_client_key_us`, `select_targets_us`. `tx_begin_immediate_us` and `db_acquire_us` are nested inside reserve/key_select (and inside each other) and are excluded from the sum.');
lines.push('');
lines.push('| c | mode | endpoint | ok/total | latency p50 ms | top-level wait p50 sum µs | share of p50 latency | db_acquire p50/p95 µs | reserve p95 µs | settle p95 µs | key_select p95 µs | select_client_key p95 µs | select_targets p95 µs | busy retries |');
lines.push('|---|---|---|---|---|---|---|---|---|---|---|---|---|---|');
for (const alias of aliases) {
  for (const mode of modes) {
    for (const c of levels) {
      for (const ep of ENDPOINTS) {
        const r = cells.find(
          (x) => x.alias === alias && x.mode === mode && x.concurrency === c && x.endpoint === ep.id,
        );
        if (!r?.timing?.by_field) continue;
        const sumP50 = topBuckets.reduce((acc, f) => acc + (r.timing.by_field[f]?.p50 ?? 0), 0);
        const latP50 = r.latencyMs?.median ?? null;
        const share = latP50 ? `${((100 * sumP50) / 1000 / latP50).toFixed(1)}%` : '-';
        const b = r.timing.by_field;
        lines.push(`| ${c} | ${mode} | ${ep.id} | ${r.ok}/${r.requests} | ${latP50 ?? '-'} | ${sumP50.toFixed(1)} | ${share} | ${b.db_acquire_us?.p50 ?? '-'} / ${b.db_acquire_us?.p95 ?? '-'} | ${b.quota_reserve_us?.p95 ?? '-'} | ${b.quota_settle_us?.p95 ?? '-'} | ${b.key_select_us?.p95 ?? '-'} | ${b.select_client_key_us?.p95 ?? '-'} | ${b.select_targets_us?.p95 ?? '-'} | ${r.timing.totalBusyRetries} |`);
      }
    }
  }
}
lines.push('');
lines.push('Tiered §4 conclusion and limitations: see `docs/bench.md` §HYP-480 and `docs/perf-analysis.md` §4.');
lines.push('');
const report = lines.join('\n') + '\n';

/* secret guard */
for (const [name, content] of [['results.jsonl', jsonl], ['summary.json', JSON.stringify(summary, null, 2)], ['report.md', report]]) {
  for (const k of SECRETS) {
    if (content.includes(k)) {
      console.error(`refusing to write ${name}: a key would have leaked`);
      process.exit(3);
    }
  }
}

mkdirSync(outDir, { recursive: true });
writeFileSync(join(outDir, 'results.jsonl'), jsonl);
writeFileSync(join(outDir, 'summary.json'), JSON.stringify(summary, null, 2) + '\n');
writeFileSync(join(outDir, 'report.md'), report);
console.log(`wrote ${outDir}`);
