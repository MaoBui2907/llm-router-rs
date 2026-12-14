#!/usr/bin/env node
// SQLite write-path latency bench (HYP-474).
//
// Question it answers, with numbers instead of guesses: does the SQLite write
// path that runs on EVERY proxied request (quota admission, key stamp, quota
// settle, batched `usage_log`) add measurable latency on top of the upstream?
//
// Method — everything is a difference against a fixed-latency upstream, because
// an absolute latency number from a local mock means nothing:
//
//   direct        client → mock                     (floor: what the upstream costs)
//   a-default     client → router → mock, ROUTER_USAGE_FLUSH_MS=250 (shipped default)
//   b-flush1      same, ROUTER_USAGE_FLUSH_MS=1     (one commit per usage row: the
//                                                    WORST case for log volume)
//   c-contended   a-default + another writer holding the SQLite write lock 25% of
//                                                    the time (write contention)
//   d-held-lock   a-default + another writer holding the lock for 6 s — one second
//                                                    past `BUSY_TIMEOUT_MS = 5000`
//                                                    (`src/db/mod.rs:26`), i.e. the
//                                                    HYP-473 failure window
//
// Per run, for both streaming and non-streaming requests:
//   * sequential requests (noise floor) and one concurrent burst;
//   * ttft + total p50/p95, status codes, error bodies;
//   * router CPU time out of /proc (ms per request);
//   * `usage_log` row count + WAL bytes (proof the write path really ran);
//   * counts of the write-path log lines (`database is locked`, poisoned-pool
//     `cannot start a transaction within a transaction`, retries).
//
// A stream's ts are the honest decomposition: everything before the first frame
// is the pre-upstream path (admission + key stamp), the tail after it is settle +
// usage enqueue. Non-stream is the case where settle runs *before* the response.
//
// Usage:
//   node scripts/qa/usage-write-latency-probe.mjs --bin target/release/llm-router
//   --seq 200 --seq-ns 100 --conc 50 --warmup 10 --hold-seq 3
// Output: scripts/qa/out/sqlite-write-latency/<stamp>/{results.json,router-*.log}
// Re-measure only the statement costs on a database an earlier run produced:
//   node scripts/qa/usage-write-latency-probe.mjs --statements-from <db> --out <dir>
// Nothing secret is written: the one client key this script creates is generated
// by the router itself and only ever lives in this process's memory.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';

const HERE = import.meta.dirname;
const ROOT = path.resolve(HERE, '..', '..');

const argv = process.argv.slice(2);
const arg = (name, def) => {
  const i = argv.indexOf('--' + name);
  return i >= 0 ? argv[i + 1] : def;
};
const sleepSync = (ms) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);

// ---------------------------------------------------------------------------
// helper mode: hold the SQLite write lock, for the contention runs. It is a
// separate process on purpose — holding a lock inside the measuring process
// would block the event loop that is doing the measuring.
// ---------------------------------------------------------------------------
if (arg('hold-lock', '')) {
  const db = new DatabaseSync(arg('hold-lock'));
  db.exec('PRAGMA busy_timeout = 0');
  const holdMs = Number(arg('hold-ms', 250));
  const gapMs = Number(arg('gap-ms', 750));
  const until = Date.now() + Number(arg('duration-ms', 60000));
  let cycles = 0;
  while (Date.now() < until) {
    try {
      db.exec('BEGIN IMMEDIATE');
      sleepSync(holdMs);
      db.exec('ROLLBACK');
      cycles += 1;
    } catch {
      // Losing the race to the router is the normal case; just retry.
    }
    sleepSync(gapMs);
  }
  console.log(JSON.stringify({ lock_cycles: cycles, hold_ms: holdMs, gap_ms: gapMs }));
  process.exit(0);
}

const BIN = path.resolve(arg('bin', path.join(ROOT, 'target', 'release', 'llm-router')));
const SEQ = Number(arg('seq', 200));
const SEQ_NS = Number(arg('seq-ns', 100));
const CONC = Number(arg('conc', 50));
const WARMUP = Number(arg('warmup', 10));
const HOLD_SEQ = Number(arg('hold-seq', 3));
const MOCK_PORT = Number(arg('mock-port', 9401));
const ROUTER_PORT = Number(arg('router-port', 8089));
const STAMP = new Date().toISOString().replace(/[:.]/g, '-');
const OUT = path.resolve(arg('out', path.join(HERE, 'out', 'sqlite-write-latency', STAMP)));
const ROUTER = `http://127.0.0.1:${ROUTER_PORT}`;
const MOCK = `http://127.0.0.1:${MOCK_PORT}`;

const ADMIN_EMAIL = 'bench-owner@example.test';
const ADMIN_PASSWORD = 'bench-fixture-password-123';
const MASTER_KEY = 'MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=';

fs.mkdirSync(OUT, { recursive: true });
const log = (...parts) => console.log(...parts);

// ---------------------------------------------------------------------------
// mock upstream
// ---------------------------------------------------------------------------
let mock;
async function startMock() {
  mock = spawn(process.execPath, [path.join(HERE, 'mock-upstream-latency.mjs')], {
    env: { ...process.env, MOCK_PORT: String(MOCK_PORT) },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  const logFile = fs.createWriteStream(path.join(OUT, 'mock.log'));
  mock.stdout.pipe(logFile);
  mock.stderr.pipe(logFile);
  await waitFor(`http://127.0.0.1:${MOCK_PORT}/healthz`, 15000, 'mock upstream');
}

async function stopMock() {
  if (!mock || mock.exitCode !== null) return;
  mock.kill('SIGTERM');
  await waitExit(mock, 5000);
}

// ---------------------------------------------------------------------------
// router lifecycle
// ---------------------------------------------------------------------------
let router = null;
let routerLogPath = '';

function startRouter(name, dbPath, extraEnv) {
  routerLogPath = path.join(OUT, `router-${name}.log`);
  const out = fs.createWriteStream(routerLogPath);
  // The child's stdout/stderr are piped into this file and the exit handler below
  // writes one last line; a second run reuses the name, so a late write must not
  // become an unhandled stream error.
  out.on('error', () => {});
  router = spawn(BIN, [], {
    env: {
      ...process.env,
      ROUTER_MASTER_KEY: MASTER_KEY,
      ROUTER_DB_PATH: dbPath,
      ROUTER_BIND: `127.0.0.1:${ROUTER_PORT}`,
      ROUTER_BOOTSTRAP_ADMIN_EMAIL: ADMIN_EMAIL,
      ROUTER_BOOTSTRAP_ADMIN_PASSWORD: ADMIN_PASSWORD,
      ROUTER_ALLOW_INSECURE_UPSTREAM: '1',
      ROUTER_COOKIE_SECURE: '0',
      LOG_FORMAT: 'json',
      // `debug` on the db module is what prints a retry; the rest stays at info.
      RUST_LOG: 'info,llm_router::db=debug',
      ...extraEnv,
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  router.stdout.pipe(out);
  router.stderr.pipe(out);
  router.on('exit', (code) => {
    if (out.writable) out.write(`\n[probe] router exited code=${code}\n`);
  });
}

async function stopRouter() {
  if (!router || router.exitCode !== null) return;
  router.kill('SIGTERM');
  await waitExit(router, 15000);
  router = null;
}

// ---------------------------------------------------------------------------
// tiny HTTP helpers (cookie jar + admin forms, the same routes the browser posts)
// ---------------------------------------------------------------------------
function makeJar() {
  const cookies = new Map();
  return {
    header: () => [...cookies].map(([k, v]) => `${k}=${v}`).join('; '),
    absorb(response) {
      for (const raw of response.headers.getSetCookie?.() ?? []) {
        const pair = raw.split(';')[0];
        const eq = pair.indexOf('=');
        if (eq > 0) cookies.set(pair.slice(0, eq), pair.slice(eq + 1));
      }
    },
  };
}

async function request(url, { jar, method = 'GET', form, redirect = 'manual' } = {}) {
  const headers = {};
  if (jar && jar.header()) headers.cookie = jar.header();
  let body;
  if (form) {
    headers['content-type'] = 'application/x-www-form-urlencoded';
    body = new URLSearchParams(form).toString();
  }
  const response = await fetch(url, { method, headers, body, redirect });
  if (jar) jar.absorb(response);
  return response;
}

const csrf = (html) => {
  const match = /name="_csrf" value="([^"]*)"/.exec(html);
  if (!match) throw new Error('no _csrf in admin page');
  return match[1];
};

// ---------------------------------------------------------------------------
// seeding: exactly what the UI posts, on a fresh database
// ---------------------------------------------------------------------------
function openReadOnly(dbPath) {
  return new DatabaseSync(dbPath, { readOnly: true });
}

async function seed(dbPath) {
  const jar = makeJar();
  const login = await request(`${ROUTER}/login`, { jar });
  await request(`${ROUTER}/login`, {
    jar,
    method: 'POST',
    form: { _csrf: csrf(await login.text()), email: ADMIN_EMAIL, password: ADMIN_PASSWORD },
  });

  // deepseek preset → one LLM provider, then point it at the mock.
  const dialog = await request(`${ROUTER}/providers/dialog?preset=deepseek`, { jar });
  const enable = await request(`${ROUTER}/providers/preset/deepseek/enable`, {
    jar,
    method: 'POST',
    form: {
      _csrf: csrf(await dialog.text()),
      label: 'bench-upstream',
      api_key: 'sk-FIXTURE-bench-upstream',
    },
  });
  if (enable.status >= 400 && enable.status !== 303 && enable.status !== 302) {
    throw new Error(`enable deepseek preset failed: ${enable.status} ${(await enable.text()).slice(0, 200)}`);
  }

  const providerId = (() => {
    const db = openReadOnly(dbPath);
    try {
      const row = db.prepare("SELECT id FROM provider WHERE name = 'deepseek' ORDER BY id LIMIT 1").get();
      return row?.id;
    } finally {
      db.close();
    }
  })();
  if (!providerId) throw new Error('provider row missing after enabling the preset');

  const edit = await request(`${ROUTER}/providers/${providerId}`, { jar });
  await request(`${ROUTER}/providers/${providerId}`, {
    jar,
    method: 'POST',
    form: {
      _csrf: csrf(await edit.text()),
      name: 'deepseek',
      display_name: 'DeepSeek API',
      base_url: `${MOCK}/v1`,
      capabilities_posted: '1',
      supports_llm: '1',
      api_key: '',
      extra_headers: '',
    },
  });

  // One alias at explicit prices: the bench measures latency, so cost must not
  // depend on a catalogue fetch.
  const models = await request(`${ROUTER}/models/new`, { jar });
  const created = await request(`${ROUTER}/models`, {
    jar,
    method: 'POST',
    form: {
      _csrf: csrf(await models.text()),
      alias: 'bench-stream',
      plane: 'llm',
      target_strategy: 'fallback',
      sticky_limit: '1',
      provider_id: String(providerId),
      upstream_model: 'deepseek-chat',
      price_in: '200000',
      price_cached_in: '',
      price_out: '800000',
      context_window: '16384',
    },
  });
  if (created.status >= 400) throw new Error(`alias create failed: ${created.status}`);

  // One unlimited client key: quota writes still happen (admission + settle),
  // but a limit cannot turn the bench into a 429 measurement.
  const keyNew = await request(`${ROUTER}/keys/new`, { jar });
  const keyCreated = await request(`${ROUTER}/keys`, {
    jar,
    method: 'POST',
    form: {
      _csrf: csrf(await keyNew.text()),
      label: 'bench-latency',
      quota_period: 'month',
      quota_limit: '',
      warn_ratio_pct: '80',
      rpm_limit: '',
      expires_at: '',
    },
  });
  const location = keyCreated.headers.get('location');
  if (!location) throw new Error(`client key not created (status ${keyCreated.status})`);

  const reveal = await request(`${ROUTER}${location}`, { jar });
  const key = /value="([^"]*)" readonly/.exec(await reveal.text())?.[1];
  if (!key) throw new Error('client key plaintext not found on the reveal page');
  return { key };
}

// ---------------------------------------------------------------------------
// measurement
// ---------------------------------------------------------------------------
const BODY = JSON.stringify({
  model: 'bench-stream',
  stream: true,
  messages: [{ role: 'user', content: 'ping' }],
});
const BODY_NS = JSON.stringify({
  model: 'bench-stream',
  stream: false,
  messages: [{ role: 'user', content: 'ping' }],
});

/** One request; returns ms timings. A failed request records its status + body. */
async function once(base, { key, stream }) {
  const t0 = performance.now();
  let ttft = null;
  try {
    const response = await fetch(`${base}/v1/chat/completions`, {
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        ...(key ? { authorization: `Bearer ${key}` } : {}),
      },
      body: stream ? BODY : BODY_NS,
    });
    if (!response.ok) {
      const text = await response.text();
      return {
        status: response.status,
        ttft_ms: null,
        total_ms: performance.now() - t0,
        error: text.slice(0, 220),
      };
    }
    let text = '';
    for await (const chunk of response.body) {
      if (ttft === null) ttft = performance.now() - t0;
      text += Buffer.from(chunk).toString('utf8');
    }
    if (stream && !text.includes('[DONE]')) {
      return { status: 'no-done', ttft_ms: ttft, total_ms: performance.now() - t0, error: 'stream ended without [DONE]' };
    }
    return { status: response.status, ttft_ms: ttft, total_ms: performance.now() - t0 };
  } catch (error) {
    return { status: 'fetch-error', ttft_ms: ttft, total_ms: performance.now() - t0, error: String(error).slice(0, 220) };
  }
}

async function sequential(base, options, count) {
  const samples = [];
  for (let i = 0; i < count; i++) samples.push(await once(base, options));
  return samples;
}

async function burst(base, options, count) {
  return Promise.all(Array.from({ length: count }, () => once(base, options)));
}

const pct = (sorted, p) => sorted[Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1))];
const round = (n) => (n === null || n === undefined ? null : Math.round(n * 100) / 100);

function summarize(samples) {
  const ok = samples.filter((s) => s.status === 200);
  const bad = samples.filter((s) => s.status !== 200);
  const totals = ok.map((s) => s.total_ms).sort((a, b) => a - b);
  const ttfts = ok.map((s) => s.ttft_ms).filter((v) => v !== null).sort((a, b) => a - b);
  return {
    n: samples.length,
    ok: ok.length,
    failed: bad.length,
    statuses: [...new Set(samples.map((s) => s.status))],
    ttft_p50: round(ttfts.length ? pct(ttfts, 50) : null),
    ttft_p95: round(ttfts.length ? pct(ttfts, 95) : null),
    total_p50: round(totals.length ? pct(totals, 50) : null),
    total_p95: round(totals.length ? pct(totals, 95) : null),
    // The one failure shape HYP-473 was: 500 after ~5 s of waiting on the lock.
    failed_after_5s: bad.filter((s) => s.total_ms >= 4900).length,
    errors: [...new Set(bad.map((s) => `${s.status}: ${s.error ?? ''}`))].slice(0, 4),
  };
}

/** utime+stime of a pid in ms (USER_HZ = 100 on Linux). */
function cpuMs(pid) {
  try {
    const stat = fs.readFileSync(`/proc/${pid}/stat`, 'utf8');
    const tail = stat.slice(stat.lastIndexOf(')') + 2).split(' ');
    return (Number(tail[11]) + Number(tail[12])) * 10;
  } catch {
    return null;
  }
}

function dbCounts(dbPath) {
  const out = { usage_log_rows: null, wal_bytes: 0 };
  try {
    const db = openReadOnly(dbPath);
    try {
      out.usage_log_rows = db.prepare('SELECT COUNT(*) AS n FROM usage_log').get().n;
      out.quota_window_rows = db.prepare('SELECT COUNT(*) AS n FROM quota_window').get().n;
    } finally {
      db.close();
    }
  } catch {
    // The DB may still be locked mid-write; a missing count is reported as null.
  }
  for (const suffix of ['-wal']) {
    try {
      out.wal_bytes = fs.statSync(dbPath + suffix).size;
    } catch {
      out.wal_bytes = 0;
    }
  }
  return out;
}

/** Count the write-path evidence lines the router actually logged. */
function logEvidence(logPath) {
  const counts = {
    busy: 0,
    poisoned: 0,
    retry: 0,
    internal_500: 0,
    usage_batch_error: 0,
  };
  let text = '';
  try {
    text = fs.readFileSync(logPath, 'utf8');
  } catch {
    return counts;
  }
  for (const line of text.split('\n')) {
    if (!line) continue;
    if (line.includes('database is locked')) counts.busy += 1;
    if (line.includes('cannot start a transaction within a transaction')) counts.poisoned += 1;
    if (line.includes('BEGIN IMMEDIATE failed')) counts.retry += 1;
    if (line.includes('"status":500') || line.includes('internal router error')) counts.internal_500 += 1;
    if (line.includes('usage batch') || line.includes('usage_log row')) counts.usage_batch_error += 1;
  }
  return counts;
}

// ---------------------------------------------------------------------------
// one full run: fresh DB → boot → seed → measure
// ---------------------------------------------------------------------------
async function run({ name, flushMs = null, contention = null, seq = SEQ, seqNs = SEQ_NS, conc = CONC }) {
  const dbPath = path.join(OUT, `${name}.db`);
  for (const suffix of ['', '-wal', '-shm']) fs.rmSync(dbPath + suffix, { force: true });

  log(`\n=== ${name} ===`);
  startRouter(
    name,
    dbPath,
    flushMs === null ? {} : { ROUTER_USAGE_FLUSH_MS: String(flushMs) },
  );
  try {
    await waitFor(`${ROUTER}/readyz`, 30000, `router (${name})`);
    const { key } = await seed(dbPath);

    const cpuBefore = cpuMs(router.pid);
    const holder =
      contention === null
        ? null
        : spawn(
            process.execPath,
            [
              import.meta.filename,
              '--hold-lock',
              dbPath,
              '--hold-ms',
              String(contention.hold),
              '--gap-ms',
              String(contention.gap),
              '--duration-ms',
              '60000',
            ],
            { stdio: ['ignore', 'pipe', 'pipe'] },
          );
    if (holder) {
      holder.stdout.on('data', (d) => fs.appendFileSync(path.join(OUT, `${name}-holder.log`), d));
      holder.stderr.on('data', (d) => fs.appendFileSync(path.join(OUT, `${name}-holder.log`), d));
    }

    const options = { key };
    for (let i = 0; i < WARMUP; i++) await once(ROUTER, { ...options, stream: i % 2 === 0 });

    const streamSeq = await sequential(ROUTER, { ...options, stream: true }, seq);
    const streamBurst = await burst(ROUTER, { ...options, stream: true }, conc);
    // Non-stream is where `quota::settle` sits *before* the response is returned.
    const nonStreamSeq = await sequential(ROUTER, { ...options, stream: false }, seqNs);

    const cpuAfter = cpuMs(router.pid);
    if (holder && holder.exitCode === null) holder.kill('SIGKILL');

    return {
      name,
      flush_ms: flushMs,
      contention,
      db: dbPath,
      stream_seq: summarize(streamSeq),
      stream_burst: summarize(streamBurst),
      nonstream_seq: summarize(nonStreamSeq),
      router_cpu_ms: cpuBefore === null || cpuAfter === null ? null : round(cpuAfter - cpuBefore),
      router_cpu_ms_per_request:
        cpuBefore === null || cpuAfter === null
          ? null
          : round((cpuAfter - cpuBefore) / (seq + conc + seqNs + WARMUP)),
      db_counts: dbCounts(dbPath),
      log: logEvidence(routerLogPath),
    };
  } finally {
    await stopRouter();
  }
}

/** Baseline: the same requests, straight to the mock, with nothing in between. */
async function runDirect() {
  log('\n=== direct (mock only) ===');
  const streamSeq = await sequential(MOCK, { key: null, stream: true }, SEQ);
  const streamBurst = await burst(MOCK, { key: null, stream: true }, CONC);
  const nonStreamSeq = await sequential(MOCK, { key: null, stream: false }, SEQ_NS);
  return {
    name: 'direct',
    stream_seq: summarize(streamSeq),
    stream_burst: summarize(streamBurst),
    nonstream_seq: summarize(nonStreamSeq),
  };
}

// ---------------------------------------------------------------------------
// statement cost inside the same DB file (µs per transaction)
//
// This is the second half of Q1: the end-to-end delta says *how much* the request
// pays, this says *which statement* it pays for. It runs the shapes the request
// path runs — admission, key stamp, settle, one usage row — against a copy of the
// database the runs just produced.
// ---------------------------------------------------------------------------
function statementBench(sourceDb) {
  const copy = path.join(OUT, 'statements.db');
  for (const suffix of ['', '-wal', '-shm']) fs.rmSync(copy + suffix, { force: true });
  fs.copyFileSync(sourceDb, copy);

  const db = new DatabaseSync(copy);
  db.exec('PRAGMA journal_mode = WAL');
  db.exec('PRAGMA synchronous = NORMAL');
  db.exec('PRAGMA busy_timeout = 5000');
  const now = Date.now();

  const insertUsage = db.prepare(`INSERT INTO usage_log (
      request_id, ts, client_key_id, key_label, model_alias_id, alias,
      provider_id, provider_name, upstream_model, status_code, outcome, stream,
      prompt_tokens, completion_tokens, cached_tokens, total_tokens,
      price_in_snapshot, price_cached_in_snapshot, price_out_snapshot,
      cost_micro_usd, latency_ms, ttft_ms, usage_source, error_code,
      upstream_request_id, created_at,
      model_alias_target_id, provider_key_id, provider_key_hint,
      attempt_count, attempt_trail,
      upstream_cost_micro_usd, upstream_list_cost_micro_usd,
      upstream_allowance_micro_usd, upstream_billing_source
    ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);

  const bindUsage = (i, tag = 0) => [
    `bench-${now}-${tag}-${i}`, now, 1, 'bench-latency', 1, 'bench-stream',
    1, 'deepseek', 'deepseek-chat', 200, 'ok', 1,
    11, 20, null, 31,
    200000, null, 800000,
    18, 540, 250, 'upstream', null,
    null, now,
    1, 1, 'k3133',
    1, null,
    null, null,
    null, null,
  ];

  const window = db.prepare('SELECT used_micro_usd FROM quota_window LIMIT 1').get();
  const hasWindow = Boolean(window);

  const shapes = [
    {
      name: 'admission (BEGIN IMMEDIATE + window upsert + read + reserve + COMMIT)',
      run: (i) => {
        db.exec('BEGIN IMMEDIATE');
        db.prepare(
          `INSERT INTO quota_window (client_key_id, period_kind, period_start, period_end, updated_at)
           VALUES (?, ?, ?, ?, ?) ON CONFLICT (client_key_id, period_kind, period_start) DO NOTHING`,
        ).run(1, 'month', 1, 2, now + i);
        db.prepare('SELECT used_micro_usd, pending_micro_usd FROM quota_window WHERE client_key_id = 1').get();
        db.exec('COMMIT');
      },
    },
    {
      name: 'key stamp (BEGIN IMMEDIATE + UPDATE provider_key + COMMIT)',
      run: (i) => {
        db.exec('BEGIN IMMEDIATE');
        db.prepare('UPDATE provider_key SET last_used_at = ? WHERE id = 1').run(now + i);
        db.exec('COMMIT');
      },
    },
    {
      name: 'settle (UPDATE quota_window + UPDATE client_key + SELECT, autocommit)',
      run: (i) => {
        db.prepare(
          `UPDATE quota_window
              SET used_micro_usd = used_micro_usd + 1,
                  pending_micro_usd = MAX(pending_micro_usd - 1, 0),
                  used_tokens = used_tokens + 31,
                  used_requests = used_requests + 1,
                  updated_at = ?
            WHERE client_key_id = 1`,
        ).run(now + i);
        db.prepare('UPDATE client_key SET last_used_at = ? WHERE id = 1').run(now + i);
        db.prepare('SELECT period_end, used_micro_usd FROM quota_window WHERE client_key_id = 1').get();
      },
    },
    {
      name: 'usage row, one transaction per row (flush_ms=1 shape)',
      run: (i) => {
        db.exec('BEGIN IMMEDIATE');
        insertUsage.run(...bindUsage(i, 3));
        db.exec('COMMIT');
      },
    },
    {
      name: 'usage batch, 50 rows in one transaction (default shape)',
      run: (i) => {
        db.exec('BEGIN IMMEDIATE');
        for (let k = 0; k < 50; k++) insertUsage.run(...bindUsage(`${i}-${k}`, 4));
        db.exec('COMMIT');
      },
    },
    {
      // `BATCH_MAX` (src/proxy/usage.rs:47): the longest a default batch can hold
      // the write lock, which is the ceiling on "does log volume cost latency".
      name: 'usage batch, 200 rows in one transaction (BATCH_MAX)',
      run: (i) => {
        db.exec('BEGIN IMMEDIATE');
        for (let k = 0; k < 200; k++) insertUsage.run(...bindUsage(`${i}-${k}`, 5));
        db.exec('COMMIT');
      },
    },
  ];

  const result = [];
  for (const shape of shapes) {
    const samples = [];
    for (let i = 0; i < 200; i++) {
      const t0 = performance.now();
      try {
        shape.run(i);
      } catch (error) {
        result.push({ name: shape.name, error: String(error).slice(0, 160) });
        break;
      }
      samples.push((performance.now() - t0) * 1000); // µs
    }
    if (!samples.length) continue;
    samples.sort((a, b) => a - b);
    result.push({
      name: shape.name,
      n: samples.length,
      p50_us: Math.round(pct(samples, 50)),
      p95_us: Math.round(pct(samples, 95)),
    });
  }
  db.close();
  return { window_row_present: hasWindow, shapes: result };
}

// ---------------------------------------------------------------------------
// plumbing
// ---------------------------------------------------------------------------
function waitExit(emitter, timeoutMs) {
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, timeoutMs);
    emitter.once('exit', () => {
      clearTimeout(timer);
      resolve();
    });
  });
}

async function waitFor(url, timeoutMs, what) {
  const deadline = Date.now() + timeoutMs;
  let last = '';
  while (Date.now() < deadline) {
    try {
      const response = await fetch(url, { signal: AbortSignal.timeout(2000) });
      if (response.ok) return;
      last = `status ${response.status}`;
    } catch (error) {
      last = String(error).slice(0, 120);
    }
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error(`${what} did not become ready at ${url} (${last})`);
}

function delta(run, base, mode, field) {
  const value = run?.[mode]?.[field];
  const floor = base?.[mode]?.[field];
  if (value === null || value === undefined || floor === null || floor === undefined) return null;
  return round(value - floor);
}

async function main() {
  // Statements-only: re-measure the per-statement costs on a database an earlier
  // run produced, without redoing the (minutes-long) request matrix.
  const statementsFrom = arg('statements-from', '');
  if (statementsFrom) {
    const statements = statementBench(path.resolve(statementsFrom));
    fs.writeFileSync(path.join(OUT, 'statements.json'), JSON.stringify(statements, null, 2));
    for (const shape of statements.shapes) {
      log(`${shape.p50_us ?? '?'} / ${shape.p95_us ?? '?'} µs  ${shape.name}${shape.error ? ` [${shape.error}]` : ''}`);
    }
    log(`statements: ${path.join(OUT, 'statements.json')}`);
    return;
  }

  if (!fs.existsSync(BIN)) throw new Error(`router binary not found: ${BIN} — run cargo build --release`);
  log(`bin ${BIN}`);
  log(`out ${OUT}`);

  await startMock();

  const direct = await runDirect();
  const results = [];
  results.push(await run({ name: 'a-default', flushMs: null }));
  results.push(await run({ name: 'b-flush1', flushMs: 1 }));
  results.push(
    await run({
      name: 'c-contended',
      flushMs: null,
      contention: { hold: 250, gap: 750 },
      seq: Math.min(SEQ, 60),
      seqNs: Math.min(SEQ_NS, 30),
      conc: 20,
    }),
  );
  results.push(
    await run({
      name: 'd-held-lock',
      flushMs: null,
      contention: { hold: 6000, gap: 500 },
      seq: HOLD_SEQ,
      seqNs: 0,
      conc: 0,
      warmup: 1,
    }),
  );

  const statements = statementBench(path.join(OUT, 'a-default.db'));

  const report = { generated_at: new Date().toISOString(), bin: BIN, seq: SEQ, seq_ns: SEQ_NS, conc: CONC, direct, results, statements };
  fs.writeFileSync(path.join(OUT, 'results.json'), JSON.stringify(report, null, 2));

  // --- the table that goes into the handoff -------------------------------
  const rows = [];
  const push = (name, mode, subset, r) => {
    const row = { run: name, mode, load: subset };
    for (const field of ['ttft_p50', 'ttft_p95', 'total_p50', 'total_p95', 'ok', 'failed', 'failed_after_5s']) {
      row[field] = r?.[`${mode === 'stream' ? 'stream' : 'nonstream'}_${subset}`]?.[field] ?? null;
    }
    rows.push(row);
  };
  push('direct', 'stream', 'seq', direct);
  push('direct', 'stream', 'burst', direct);
  push('direct', 'nonstream', 'seq', direct);
  for (const r of results) {
    push(r.name, 'stream', 'seq', r);
    push(r.name, 'stream', 'burst', r);
    push(r.name, 'nonstream', 'seq', r);
  }
  fs.writeFileSync(path.join(OUT, 'table.json'), JSON.stringify({ rows, results, direct, statements }, null, 2));

  for (const r of results) {
    log(`\n--- ${r.name} (flush_ms=${r.flush_ms ?? 'default'}) ---`);
    log('  stream seq  ', JSON.stringify(r.stream_seq));
    log('  stream burst', JSON.stringify(r.stream_burst));
    log('  nonstream   ', JSON.stringify(r.nonstream_seq));
    log(
      '  overhead vs direct (ms): ttft p50',
      delta(r, direct, 'stream_seq', 'ttft_p50'),
      '| total p50',
      delta(r, direct, 'stream_seq', 'total_p50'),
      '| nonstream p50',
      delta(r, direct, 'nonstream_seq', 'total_p50'),
    );
    log('  cpu ms/request', r.router_cpu_ms_per_request, '| db', JSON.stringify(r.db_counts), '| log', JSON.stringify(r.log));
  }
  log('\n--- direct ---');
  log(JSON.stringify(direct, null, 2));
  log('\n--- statements (µs, node:sqlite 3.x, same file + pragmas) ---');
  for (const shape of statements.shapes) log(`  ${shape.p50_us ?? '?'} / ${shape.p95_us ?? '?'} µs  ${shape.name}`);

  await stopMock();
  log(`\nresults: ${path.join(OUT, 'results.json')}`);
}

main()
  .then(async () => {
    await stopRouter().catch(() => {});
    await stopMock().catch(() => {});
    process.exit(0);
  })
  .catch(async (error) => {
    console.error('probe failed:', error);
    await stopRouter().catch(() => {});
    await stopMock().catch(() => {});
    process.exit(1);
  });
