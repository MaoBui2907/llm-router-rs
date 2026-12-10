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
import os from 'node:os';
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
const ROUTER_PID = resolvePid(arg('router-pid', ''));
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

/// The pid recorded by run.sh is the `timeout` wrapper, not the router; walk one
/// level down so CPU/RSS describe the router process itself.
function resolvePid(pid) {
  if (!pid) return '';
  try {
    const stat = fs.readFileSync(`/proc/${pid}/stat`, 'utf8');
    const comm = stat.slice(stat.indexOf('(') + 1, stat.lastIndexOf(')'));
    if (comm !== 'timeout') return pid;
    const children = fs.readFileSync(`/proc/${pid}/task/${pid}/children`, 'utf8').trim().split(/\s+/);
    return children[0] || pid;
  } catch {
    return pid;
  }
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

const median = (values) => {
  const sorted = [...values].sort((a, b) => a - b);
  return sorted[Math.floor(sorted.length / 2)];
};

/// Sequential, interleaved: one request straight to the mock, then the same
/// request through the router, repeated n times. Pairing is what makes the
/// result usable on a shared runner — a slow second on the box hits both halves
/// of every pair, so the median paired delta survives noise that moves two
/// separate medians apart.
async function paired(n) {
  const direct = [];
  const router = [];
  for (let i = 0; i < n; i++) {
    direct.push(await once(MOCK));
    router.push(await once(ROUTER));
  }
  return {
    load: 'sequential-paired',
    n,
    direct: summarize(direct),
    router: summarize(router),
    delta_ttft_p50: round(median(router.map((r, i) => r.ttft - direct[i].ttft))),
    delta_total_p50: round(median(router.map((r, i) => r.total - direct[i].total))),
  };
}

/// One wave of `c` simultaneous requests against one target.
async function wave(base, c) {
  const samples = await Promise.all(Array.from({ length: c }, () => once(base)));
  return summarize(samples);
}

const results = {
  at: new Date().toISOString(),
  env: {
    host_cpus: os.cpus().length,
    node: process.version,
    loadavg: os.loadavg().map((n) => Math.round(n * 100) / 100),
    mem_total_mb: Math.round(os.totalmem() / 1048576),
  },
  config: { model: MODEL, repeat: REPEAT, seq: SEQ, conc: CONC },
  runs: [],
};

for (let run = 1; run <= REPEAT; run++) {
  // Warm-up: one request per target, discarded. Keeps connect + JIT out of the
  // numbers (and out of the router's per-request CPU).
  await once(MOCK);
  await once(ROUTER);

  const before = procSample(ROUTER_PID);
  const sequential = await paired(SEQ);
  const waves = [];
  for (const c of CONC) {
    waves.push({ load: `concurrency-${c}`, direct: await wave(MOCK, c), router: await wave(ROUTER, c) });
  }
  const after = procSample(ROUTER_PID);

  // Router CPU only accrues on requests that go through the router; the direct
  // calls drive the mock, not the router process. Keep both counts explicit.
  const requestsRouter = SEQ + CONC.reduce((sum, c) => sum + c, 0);
  const requestsTotal = requestsRouter * 2;
  results.runs.push({
    run,
    sequential,
    waves,
    router_process:
      before && after
        ? {
            cpu_ms_total: after.cpu_ms - before.cpu_ms,
            cpu_ms_per_router_request: round((after.cpu_ms - before.cpu_ms) / requestsRouter),
            rss_mb_after: Math.round(after.rss_kb / 1024),
            requests_router: requestsRouter,
            requests_total: requestsTotal,
          }
        : null,
  });
}

fs.mkdirSync(OUT, { recursive: true });
const file = path.join(OUT, `${results.at.replace(/[:.]/g, '-')}.json`);
fs.writeFileSync(file, JSON.stringify(results, null, 2));

const fmt = (v) => (v === null || v === undefined ? '  -  ' : String(v).padStart(8));
const line = (target, s) =>
  `  ${target.padEnd(7)} ttft p50/p95 ${fmt(s.ttft_p50)}${fmt(s.ttft_p95)}  total p50/p95 ${fmt(s.total_p50)}${fmt(s.total_p95)}`;
console.log(`model=${MODEL} paired=${SEQ} conc=${CONC.join('/')} repeat=${REPEAT} cpus=${results.env.host_cpus}`);
for (const run of results.runs) {
  const s = run.sequential;
  console.log(`run ${run.run} [sequential, ${s.n} interleaved pairs]`);
  console.log(line('direct', s.direct));
  console.log(line('router', s.router));
  console.log(`  router − direct: ttft p50 ${fmt(s.delta_ttft_p50)}  total p50 ${fmt(s.delta_total_p50)}  (ms)`);
  for (const w of run.waves) {
    console.log(`run ${run.run} [${w.load}]`);
    console.log(line('direct', w.direct));
    console.log(line('router', w.router));
    console.log(
      `  router − direct: ttft p50 ${fmt(round(w.router.ttft_p50 - w.direct.ttft_p50))}  total p50 ${fmt(round(w.router.total_p50 - w.direct.total_p50))}  (ms)`,
    );
  }
  if (run.router_process) {
    const p = run.router_process;
    console.log(
      `  router process: cpu ${p.cpu_ms_per_router_request} ms/router-request over ${p.requests_router} router requests (${p.requests_total} total), rss ${p.rss_mb_after} MB`,
    );
  }
}
console.log(`raw: ${file}`);
