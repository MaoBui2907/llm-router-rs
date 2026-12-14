#!/usr/bin/env node
// Fixed-latency upstream for the SQLite write-path bench (HYP-474).
//
// The bench needs an upstream whose answers take the SAME time on every call, so
// that the difference between "client → mock" and "client → router → mock" is the
// router's own work and nothing else. Every fixture here is OpenAI-shaped because
// that is what `docs/spec.md §7.2` parses for usage.
//
// Two knobs, both env, both deterministic:
//   MOCK_TTFT_MS   delay before the first SSE frame (default 250)
//   MOCK_TOKEN_MS  gap between token frames        (default 15)
//   MOCK_TOKENS    token frames before the usage frame (default 20)
//   MOCK_BODY_MS   delay before a non-stream body  (default 300)
// So a stream costs ~ TTFT + TOKENS × TOKEN_MS and a non-stream ~ BODY_MS.
//
// Usage: MOCK_PORT=9401 node scripts/qa/mock-upstream-latency.mjs
// Inspect: GET /_state → {requests, stream, nonstream, aborted}
// No fixture credential is read and nothing is written to disk.
import http from 'node:http';

const PORT = Number(process.env.MOCK_PORT || 9401);
const PACE = {
  ttft: Number(process.env.MOCK_TTFT_MS ?? 250),
  gap: Number(process.env.MOCK_TOKEN_MS ?? 15),
  tokens: Number(process.env.MOCK_TOKENS ?? 20),
  body: Number(process.env.MOCK_BODY_MS ?? 300),
};

// Token counters the router bills on. Small and constant: the bench measures
// latency, not cost, but `usage_log` still needs real numbers to insert.
const USAGE = { prompt_tokens: 11, completion_tokens: PACE.tokens, total_tokens: 11 + PACE.tokens };

const state = { requests: 0, stream: 0, nonstream: 0, aborted: 0, startedAt: Date.now() };

const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Paced OpenAI-style SSE: token frames, then the usage frame, then [DONE]. */
async function streamChat(res) {
  res.writeHead(200, {
    'content-type': 'text/event-stream',
    'cache-control': 'no-cache',
    connection: 'keep-alive',
  });
  let open = true;
  res.on('close', () => {
    open = false;
  });
  const frame = (delta, extra = {}) =>
    `data: ${JSON.stringify({
      id: 'chatcmpl-mock-latency',
      object: 'chat.completion.chunk',
      created: 1_700_000_000,
      model: 'deepseek-chat',
      choices: [{ index: 0, delta, finish_reason: null }],
      ...extra,
    })}\n\n`;

  await wait(PACE.ttft);
  for (let i = 0; i < PACE.tokens && open; i++) {
    if (i) await wait(PACE.gap);
    if (!open) break;
    res.write(frame({ content: `tok${i} ` }));
  }
  if (!open) {
    state.aborted += 1;
    return;
  }
  res.write(frame({}, { usage: USAGE }));
  res.write('data: [DONE]\n\n');
  res.end();
}

/** Non-stream answer: one JSON body after `MOCK_BODY_MS`. */
async function bodyChat(res) {
  await wait(PACE.body);
  const payload = {
    id: 'chatcmpl-mock-latency',
    object: 'chat.completion',
    created: 1_700_000_000,
    model: 'deepseek-chat',
    choices: [
      {
        index: 0,
        message: { role: 'assistant', content: 'pong' },
        finish_reason: 'stop',
      },
    ],
    usage: USAGE,
  };
  const text = JSON.stringify(payload);
  res.writeHead(200, { 'content-type': 'application/json', 'content-length': Buffer.byteLength(text) });
  res.end(text);
}

const server = http.createServer(async (req, res) => {
  const url = new URL(req.url, 'http://mock.invalid');

  if (req.method === 'GET' && url.pathname === '/_state') {
    const text = JSON.stringify({ ...state, uptime_ms: Date.now() - state.startedAt });
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(text);
    return;
  }

  if (req.method === 'GET' && (url.pathname === '/healthz' || url.pathname === '/readyz')) {
    res.writeHead(200, { 'content-type': 'text/plain' });
    res.end('ok');
    return;
  }

  // The provider presets ask for a catalogue when they are enabled. One model is
  // enough: the bench creates its alias explicitly, with explicit prices.
  if (req.method === 'GET' && (url.pathname === '/v1/models' || url.pathname === '/models')) {
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(
      JSON.stringify({
        object: 'list',
        data: [
          {
            id: 'deepseek-chat',
            object: 'model',
            owned_by: 'mock',
            price: { usd_per_million_input_tokens: 0.2, usd_per_million_output_tokens: 0.8 },
          },
        ],
      }),
    );
    return;
  }

  if (req.method === 'POST' && /\/chat\/completions$/.test(url.pathname)) {
    // Drain the body before answering: a router that is still writing must not be
    // measured against an upstream that answered early.
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    let body = {};
    try {
      body = JSON.parse(Buffer.concat(chunks).toString('utf8') || '{}');
    } catch {
      body = {};
    }
    state.requests += 1;
    if (body.stream === true) {
      state.stream += 1;
      await streamChat(res);
    } else {
      state.nonstream += 1;
      await bodyChat(res);
    }
    return;
  }

  res.writeHead(404, { 'content-type': 'application/json' });
  res.end(JSON.stringify({ error: { message: `mock: no route for ${req.method} ${url.pathname}` } }));
});

server.listen(PORT, '127.0.0.1', () => {
  console.log(
    JSON.stringify({
      mock: 'listening',
      port: PORT,
      ttft_ms: PACE.ttft,
      token_ms: PACE.gap,
      tokens: PACE.tokens,
      body_ms: PACE.body,
      stream_ms: PACE.ttft + PACE.gap * Math.max(0, PACE.tokens - 1),
    }),
  );
});

for (const signal of ['SIGINT', 'SIGTERM']) {
  process.on(signal, () => server.close(() => process.exit(0)));
}
