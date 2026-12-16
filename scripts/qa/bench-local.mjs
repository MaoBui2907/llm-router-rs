#!/usr/bin/env node
// Local, reproducible support for the HYP-480b load campaign (HYP-486).
//
// Two job groups, both dev-only and kept out of the product code:
//   1. Parse/aggregate the eight internal wait-time fields HYP-485 emits on the
//      router's JSON request logs (`proxied request`, `proxied request failed`,
//      `proxied stream`).
//   2. Boot a throwaway local rsrouter binary against `mock-upstream-latency.mjs`
//      and seed one provider + alias + unlimited client key through the admin
//      UI forms, so the load can be run without live endpoint keys or logs.
//
// The fixture credentials below are generated test fixtures (same constants the
// repo's own tests use), never real secrets.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';

export const TIMING_FIELDS = [
  'db_acquire_us',
  'tx_begin_immediate_us',
  'quota_reserve_us',
  'quota_settle_us',
  'key_select_us',
  'select_client_key_us',
  'select_targets_us',
  'tx_busy_retries',
];

const TIMING_EVENTS = new Set(['proxied request', 'proxied request failed', 'proxied stream']);

/** Parse all timing-bearing JSON log lines in a text chunk. */
export function parseTimingLines(text) {
  const events = [];
  let invalid = 0;
  for (const raw of text.split('\n')) {
    const line = raw.trim();
    if (!line.startsWith('{')) continue;
    let record;
    try {
      record = JSON.parse(line);
    } catch {
      continue;
    }
    const fields = record?.fields;
    if (!fields || typeof fields !== 'object') continue;
    const event = fields.message;
    if (!TIMING_EVENTS.has(event)) continue;
    const timings = {};
    for (const field of TIMING_FIELDS) {
      const value = fields[field];
      if (typeof value === 'number' && Number.isFinite(value)) timings[field] = value;
    }
    if (Object.keys(timings).length !== TIMING_FIELDS.length) {
      invalid += 1;
      continue;
    }
    events.push({
      event,
      timestamp: record.timestamp ?? null,
      requestId: fields.request_id ?? null,
      stream: fields.stream === true,
      status: typeof fields.status === 'number' ? fields.status : null,
      timings,
    });
  }
  return { events, invalid };
}

const round = (n, digits = 1) => (Number.isFinite(n) ? +n.toFixed(digits) : null);

const stats = (values) => {
  if (!values.length) return null;
  const v = values.slice().sort((a, b) => a - b);
  const pct = (p) => {
    const idx = ((v.length - 1) * p) / 100;
    const lo = Math.floor(idx);
    const hi = Math.ceil(idx);
    return v[lo] + (v[hi] - v[lo]) * (idx - lo);
  };
  const sum = v.reduce((a, b) => a + b, 0);
  return {
    n: v.length,
    min: round(v[0]),
    p50: round(pct(50)),
    mean: round(sum / v.length),
    p95: round(pct(95)),
    p99: round(pct(99)),
    max: round(v[v.length - 1]),
    sum: round(sum),
  };
};

/** Aggregate the eight timing fields over a set of parsed events. */
export function summarizeTiming(events) {
  const byField = {};
  for (const field of TIMING_FIELDS) {
    byField[field] = stats(events.map((e) => e.timings[field]));
  }
  const retries = events.map((e) => e.timings.tx_busy_retries);
  return {
    events: events.length,
    eventsWithBusyRetry: retries.filter((n) => n > 0).length,
    totalBusyRetries: retries.reduce((a, b) => a + b, 0),
    by_field: byField,
  };
}

/** Read complete newline-terminated lines from `offset`, returning the next offset. */
export function readNewLogLines(logPath, offset) {
  if (!logPath) return { text: '', nextOffset: offset };
  let stat;
  try {
    stat = fs.statSync(logPath);
  } catch {
    return { text: '', nextOffset: offset };
  }
  const start = offset === null || offset === undefined ? stat.size : offset;
  if (stat.size <= start) return { text: '', nextOffset: start };
  const fd = fs.openSync(logPath, 'r');
  try {
    const buffer = Buffer.alloc(stat.size - start);
    fs.readSync(fd, buffer, 0, buffer.length, start);
    const nl = buffer.lastIndexOf(0x0a);
    if (nl < 0) return { text: '', nextOffset: start };
    return {
      text: buffer.subarray(0, nl + 1).toString('utf8'),
      nextOffset: start + nl + 1,
    };
  } finally {
    fs.closeSync(fd);
  }
}

/* -------------------------------------------------------------------------- */
/* local stack: mock upstream + router binary + admin-form seed               */
/* -------------------------------------------------------------------------- */

const CHILDREN = new Set();
process.on('exit', () => {
  for (const child of CHILDREN) {
    try {
      child.kill('SIGKILL');
    } catch {
      /* already gone */
    }
  }
});

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export async function waitFor(url, timeoutMs, what) {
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
    await sleep(150);
  }
  throw new Error(`${what} did not become ready at ${url} (${last})`);
}

export function stopChild(child, timeoutMs = 5000) {
  if (!child || child.exitCode !== null) return Promise.resolve();
  return new Promise((resolve) => {
    const timer = setTimeout(() => {
      try {
        child.kill('SIGKILL');
      } catch {
        /* gone */
      }
      resolve();
    }, timeoutMs);
    child.once('exit', () => {
      clearTimeout(timer);
      resolve();
    });
    try {
      child.kill('SIGTERM');
    } catch {
      clearTimeout(timer);
      resolve();
    }
  });
}

const freePort = () =>
  new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const port = server.address().port;
      server.close(() => resolve(port));
    });
  });

export async function startMock({ outDir, pace = {} }) {
  const port = await freePort();
  const env = {
    ...process.env,
    MOCK_PORT: String(port),
    MOCK_TTFT_MS: String(pace.ttft ?? 0),
    MOCK_TOKEN_MS: String(pace.token ?? 0),
    MOCK_TOKENS: String(pace.tokens ?? 4),
    MOCK_BODY_MS: String(pace.body ?? 0),
  };
  const script = path.join(import.meta.dirname, 'mock-upstream-latency.mjs');
  const child = spawn(process.execPath, [script], { env, stdio: ['ignore', 'pipe', 'pipe'] });
  CHILDREN.add(child);
  const logPath = path.join(outDir, 'mock.log');
  const out = fs.createWriteStream(logPath);
  out.on('error', () => {});
  child.stdout.pipe(out);
  child.stderr.pipe(out);
  child.on('exit', () => CHILDREN.delete(child));
  const baseUrl = `http://127.0.0.1:${port}`;
  await waitFor(`${baseUrl}/healthz`, 15000, 'mock upstream');
  return {
    child,
    port,
    baseUrl,
    logPath,
    pace: {
      ttftMs: Number(env.MOCK_TTFT_MS),
      tokenMs: Number(env.MOCK_TOKEN_MS),
      tokens: Number(env.MOCK_TOKENS),
      bodyMs: Number(env.MOCK_BODY_MS),
    },
    stop: () => stopChild(child),
  };
}

export async function startRouter({ outDir, bin, dbPath, logPath }) {
  const port = await freePort();
  const out = fs.createWriteStream(logPath, { flags: 'w' });
  out.on('error', () => {});
  const child = spawn(bin, [], {
    env: {
      ...process.env,
      ROUTER_MASTER_KEY: 'MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=',
      ROUTER_DB_PATH: dbPath,
      ROUTER_BIND: `127.0.0.1:${port}`,
      ROUTER_BOOTSTRAP_ADMIN_EMAIL: 'bench-owner@example.test',
      ROUTER_BOOTSTRAP_ADMIN_PASSWORD: 'bench-fixture-password-123',
      ROUTER_ALLOW_INSECURE_UPSTREAM: '1',
      ROUTER_COOKIE_SECURE: '0',
      LOG_FORMAT: 'json',
      RUST_LOG: 'info,llm_router::db=debug',
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  CHILDREN.add(child);
  child.stdout.pipe(out);
  child.stderr.pipe(out);
  child.on('exit', () => CHILDREN.delete(child));
  const baseUrl = `http://127.0.0.1:${port}`;
  await waitFor(`${baseUrl}/readyz`, 30000, 'local router');
  return {
    child,
    port,
    baseUrl,
    logPath,
    stop: () => stopChild(child, 10000),
  };
}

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

async function adminRequest(url, { jar, method = 'GET', form, redirect = 'manual' } = {}) {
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

/** Seed provider→mock, alias `aliasName`, and one unlimited client key via admin forms. */
export async function seedRouter({ routerBase, mockBase, dbPath, aliasName = 'ds-flash' }) {
  const jar = makeJar();
  const adminEmail = 'bench-owner@example.test';
  const adminPassword = 'bench-fixture-password-123';
  const login = await adminRequest(`${routerBase}/login`, { jar });
  await adminRequest(`${routerBase}/login`, {
    jar,
    method: 'POST',
    form: { _csrf: csrf(await login.text()), email: adminEmail, password: adminPassword },
  });

  const dialog = await adminRequest(`${routerBase}/providers/dialog?preset=deepseek`, { jar });
  const enable = await adminRequest(`${routerBase}/providers/preset/deepseek/enable`, {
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

  let providerId;
  {
    const db = new DatabaseSync(dbPath, { readOnly: true });
    try {
      providerId = db.prepare("SELECT id FROM provider WHERE name = 'deepseek' ORDER BY id LIMIT 1").get()?.id;
    } finally {
      db.close();
    }
  }
  if (!providerId) throw new Error('provider row missing after enabling the preset');

  const edit = await adminRequest(`${routerBase}/providers/${providerId}`, { jar });
  const edited = await adminRequest(`${routerBase}/providers/${providerId}`, {
    jar,
    method: 'POST',
    form: {
      _csrf: csrf(await edit.text()),
      name: 'deepseek',
      display_name: 'DeepSeek API',
      base_url: `${mockBase}/v1`,
      capabilities_posted: '1',
      supports_llm: '1',
      api_key: '',
      extra_headers: '',
    },
  });
  if (edited.status >= 400 && edited.status !== 303 && edited.status !== 302) {
    throw new Error(`provider edit failed: ${edited.status} ${(await edited.text()).slice(0, 200)}`);
  }

  const models = await adminRequest(`${routerBase}/models/new`, { jar });
  const created = await adminRequest(`${routerBase}/models`, {
    jar,
    method: 'POST',
    form: {
      _csrf: csrf(await models.text()),
      alias: aliasName,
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
  if (created.status >= 400) {
    throw new Error(`alias create failed: ${created.status} ${(await created.text()).slice(0, 200)}`);
  }

  const keyNew = await adminRequest(`${routerBase}/keys/new`, { jar });
  const keyCreated = await adminRequest(`${routerBase}/keys`, {
    jar,
    method: 'POST',
    form: {
      _csrf: csrf(await keyNew.text()),
      label: 'bench-hyp480',
      quota_period: 'month',
      quota_limit: '',
      warn_ratio_pct: '80',
      rpm_limit: '',
      expires_at: '',
    },
  });
  const location = keyCreated.headers.get('location');
  if (!location) throw new Error(`client key not created (status ${keyCreated.status})`);
  const reveal = await adminRequest(`${routerBase}${location}`, { jar });
  const key = /value="([^"]*)" readonly/.exec(await reveal.text())?.[1];
  if (!key) throw new Error('client key plaintext not found on the reveal page');
  return { key, providerId, aliasName };
}
