#!/usr/bin/env node
// Latency probe (HYP-442): what does the router add on top of the upstream?
//
// Two targets, same mock upstream, same pacing:
//   direct — client → mock                (floor: what the provider costs)
//   router — client → router → mock       (the number the user actually sees)
// The difference is the router's own cost. Absolute mock numbers mean nothing;
// the delta does, and it is what a benchmark of "faster than 9router" needs.
//
// Measures TTFT (first byte) and total stream time, sequentially (noise floor)
// and at concurrency 10 / 50 (the load the brief asks about). Also samples the
// router process's CPU time and RSS out of /proc, which is the only way to get
// "chi phí vận hành" without docker on the runner.
//
// Usage: node scripts/bench/latency-probe.mjs --key <client key> [--router-pid N]
//   --repeat 3  --seq 20  --conc 10,50  --model ds-flash-test
// Raw results are written to scripts/bench/out/<timestamp>.json.
import fs from 'node:fs';
import path from 'node:path';

const arg = (name, def) => {
  const i = process.argv.indexOf('--' + name);
  return i > 0 ? process.argv[i + 1] : def;
};

const ROUTER = arg('router', 'http://127.0.0.1:8089');
const MOCK = arg('mock', 'http://127.0.0.1:9400');
const KEY = arg('key', process.env.BENCH_KEY || '');
const MODEL = arg('model', 'ds-flash-test');
const REPEAT = Number(arg('repeat', 3));
const SEQ = Number(arg('seq', 20));
const CONC = arg('conc', '10,50').split(',').map(Number).filter((n) => n > 0);
const ROUTER_PID = arg('router-pid', '');
const OUT = arg('out', path.join(import.meta.dirname, 'out'));

if (!KEY) {
  console.error('missing --key (client key from /keys/reveal)');
  process.exit(2);
}

const BODY = JSON.stringify({
  model: MODEL,
  stream: true,
  messages: [{ role: 'user', content: 'ping' }],
});

/// One streaming request. Returns ttft/total in ms. Throws on a non-200 or a
/// stream without its terminating `[DONE]` — a silent failure would otherwise
/// look like a very fast request.
async function once(base) {
  const t0 = performance.now();
  const res = await fetch(base + '/v1/chat/completions', {
    method: 'POST',
    headers: { 'content-type': 'application/json', authorization: `Bearer ${KEY}` },
    body: BODY,
  });
  if (res.status !== 200) {
    throw new Error(`${base} answered ${res.status}: ${(await res.text()).slice(0, 200)}`);
  }
  const decoder = new TextDecoder();
  let ttft = null;
  let bytes = 0;
  let text = '';
  for await (const chunk of res.body) {
    if (ttft === null) ttft = performance.now() - t0;
    bytes += chunk.byteLength;
    text += decoder.decode(chunk, { stream: true });
  }
  if (!text.includes('[DONE]')) throw new Error(`${base} stream ended without [DONE]`);
  return { ttft, total: performance.now() - t0, bytes };
}

const pct = (sorted, p) => sorted[Math.min(sorted.length - 1, Math.floor((p / 100) * sorted.length))];
const round = (n) => (n === null ? null : Math.round(n * 10) / 10);

function summarize(samples) {
  const ttft = samples.map((s) => s.ttft).sort((a, b) => a - b);
  const total = samples.map((s) => s.total).sort((a, b) => a - b);
  return {
    n: samples.length,
    ttft_p50: round(pct(ttft, 50)),
    ttft_p95: round(pct(ttft, 95)),
    total_p50: round(pct(total, 50)),
    total_p95: round(pct(total, 95)),
    bytes: samples[0]?.bytes ?? null,
  };
}

/// CPU (utime+stime) in ms and RSS in kB of the router process, from /proc.
function procSample(pid) {
  if (!pid) return null;
  try {
    const stat = fs.readFileSync(`/proc/${pid}/stat`, 'utf8');
    // Fields after the parenthesised comm; index 11 and 12 of the tail are
    // utime/stime, 21 is rss (pages).
    const tail = stat.slice(stat.lastIndexOf(')') + 2).split(' ');
    const cpu_ms = (Number(tail[11]) + Number(tail[12])) * (1000 / 100); // USER_HZ=100
    const rss_kb = Number(tail[21]) * 4;
    return { cpu_ms: Math.round(cpu_ms), rss_kb };
  } catch {
    return null;
  }
}

async function measure(base, concurrency) {
  if (concurrency === 1) {
    const samples = [];
    for (let i = 0; i < SEQ; i++) samples.push(await once(base));
    return summarize(samples);
  }
  const samples = await Promise.all(Array.from({ length: concurrency }, () => once(base)));
  return summarize(samples);
}

const results = {
  at: new Date().toISOString(),
  env: {
    host_cpus: (await import('node:os')).cpus().length,
    node: process.version,
    uptime_load: (await import('node:os')).loadavg(),
  },
  config: { model: MODEL, repeat: REPEAT, seq: SEQ, conc: CONC },
  runs: [],
};

const targets = [
  ['direct', MOCK],
  ['router', ROUTER],
];

for (let run = 1; run <= REPEAT; run++) {
  // Warm-up: one request per target, discarded. Keeps first-request connect +
  // mock JIT out of the numbers (and out of the router's per-request CPU).
  for (const [, base] of targets) await once(base);

  const before = procSample(ROUTER_PID);
  const rows = [];
  for (const [name, base] of targets) {
    rows.push({ target: name, load: 'sequential', ...(await measure(base, 1)) });
    for (const c of CONC) {
      rows.push({ target: name, load: `concurrency-${c}`, ...(await measure(base, c)) });
    }
  }
  const after = procSample(ROUTER_PID);

  const routerRows = rows.filter((r) => r.target === 'router');
  const requests =
    routerRows.find((r) => r.load === 'sequential').n + CONC.reduce((sum, c) => sum + c, 0);
  results.runs.push({
    run,
    rows,
    router_process: before && after
      ? {
          cpu_ms_total: after.cpu_ms - before.cpu_ms,
          cpu_ms_per_request: round((after.cpu_ms - before.cpu_ms) / requests),
          rss_kb_after: after.rss_kb,
          requests,
        }
      : null,
  });
}

fs.mkdirSync(OUT, { recursive: true });
const file = path.join(OUT, `${results.at.replace(/[:.]/g, '-')}.json`);
fs.writeFileSync(file, JSON.stringify(results, null, 2));

// Human-readable: per-load delta of router vs direct, per run.
const fmt = (v) => (v === null || v === undefined ? '  -  ' : String(v).padStart(7));
console.log(`model=${MODEL} seq=${SEQ} conc=${CONC.join('/')} repeat=${REPEAT}`);
console.log('run  load             target  ttft_p50 ttft_p95 total_p50 total_p95');
for (const run of results.runs) {
  for (const row of run.rows) {
    console.log(
      `${String(run.run).padEnd(4)} ${row.load.padEnd(16)} ${row.target.padEnd(7)} ${fmt(row.ttft_p50)} ${fmt(row.ttft_p95)} ${fmt(row.total_p50)} ${fmt(row.total_p95)}`,
    );
  }
  if (run.router_process) {
    const p = run.router_process;
    console.log(
      `     router process: cpu ${p.cpu_ms_per_request} ms/request, rss ${Math.round(p.rss_kb_after / 1024)} MB after ${p.requests} requests`,
    );
  }
}
console.log(`raw: ${file}`);
