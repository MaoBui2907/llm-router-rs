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
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const args = process.argv.slice(2);
const arg = (name, fallback) => {
  const at = args.indexOf(name);
  return at >= 0 && args[at + 1] ? args[at + 1] : fallback;
};
const flag = (name) => args.includes(name);

const ENDPOINTS = [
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

const SECRETS = ENDPOINTS.map((e) => e.apiKey).filter((s) => s.length >= 8);
const mask = (s) => {
  let out = String(s ?? '');
  for (const k of SECRETS) out = out.split(k).join('[REDACTED]');
  return out;
};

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

const PROMPTS = {
  'c1-short-vi': 'Thủ đô của Nhật Bản là gì? Trả lời đúng một câu tiếng Việt, không thêm gì.',
  'c2-code-rust': 'Viết hàm Rust cộng hai số nguyên, chỉ trả về code, không giải thích.',
};
const prompt = PROMPTS[promptId] || PROMPTS['c1-short-vi'];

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

async function runLevel(endpoint, alias, mode, concurrency) {
  const total = Math.max(rounds * concurrency, concurrency);
  const body = bodyFor(alias, mode);
  const results = [];
  let next = 0;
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
    for (const c of levels) {
      for (const ep of ENDPOINTS) {
        const rec = await runLevel(ep, alias, mode, c);
        const { samples, ...cell } = rec;
        records.push({ cell, samples });
        console.log(`${ep.id} ${alias} ${mode} c=${c}: ok ${rec.ok}/${rec.requests} req/s ${rec.throughputRps} lat p50 ${rec.latencyMs?.median ?? '-'} p95 ${rec.latencyMs?.p95 ?? '-'} ttft p50 ${rec.ttftMs?.median ?? '-'} err ${rec.errorRate}%`);
      }
      await sleep(500);
    }
  }
}

const flatSamples = records.flatMap((r) => r.samples);
const cells = records.map((r) => r.cell);
const summary = {
  startedAt,
  finishedAt: new Date().toISOString(),
  source: 'live',
  harness: 'scripts/qa/bench-concurrency.mjs',
  percentileMethod: 'linear interpolation, idx = (n-1)·p/100',
  levels,
  rounds,
  alias: aliases,
  mode: modes,
  maxTokens,
  promptId,
  prompt,
  endpoints: ENDPOINTS.map((e) => ({ id: e.id, baseUrl: e.baseUrl, keyVar: e.keyVar })),
  cells,
};

const jsonl = flatSamples.map((s) => JSON.stringify(s)).join('\n') + '\n';

/* report */
const lines = [];
lines.push(`# Bench concurrency — ${startedAt}`);
lines.push('');
lines.push(`Harness: \`scripts/qa/bench-concurrency.mjs\` · alias: ${aliases.join(', ')} · prompt: \`${promptId}\` · max_tokens: ${maxTokens} · requests/level: ${rounds}×concurrency.`);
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
    const errs = cells.filter((x) => x.alias === alias && x.mode === mode && x.errorSamples.length);
    if (errs.length) {
      lines.push('Error samples:');
      for (const r of errs) lines.push(`- ${r.endpoint} c=${r.concurrency}: ${r.errorSamples.join(' | ')}`);
      lines.push('');
    }
  }
}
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
