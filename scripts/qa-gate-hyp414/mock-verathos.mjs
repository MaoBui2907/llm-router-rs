// QA harness (HYP-414): mock Verathos upstream that records the EXACT raw bytes
// it receives, so AC-3 is a byte diff, not a shape comparison.
// Response fixtures come from https://verathos.ai/docs/api.md (fetched, pinned).
//
// Hard rule: never write a plaintext key anywhere. Only `last4` is recorded.
import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';

const PORT = Number(process.env.MOCK_PORT || 9400);
const OUT = process.env.MOCK_OUT || path.join(import.meta.dirname, 'out');
const MODELS_FILE = process.env.MOCK_MODELS || path.join(import.meta.dirname, 'verathos-models-pinned.json');

fs.mkdirSync(path.join(OUT, 'bodies'), { recursive: true });
const reqLog = fs.createWriteStream(path.join(OUT, 'requests.jsonl'), { flags: 'w' });
let seq = 0;

const state = { mode: 'ok', input_tokens: 52, image_tokens: null };

// Optional SSE pacing (bench only, HYP-442). Off by default: with MOCK_SSE unset
// every fixture below answers exactly as the HYP-414 byte-diff gate expects.
//   MOCK_TTFT_MS   delay before the first token frame
//   MOCK_TOKEN_MS  gap between token frames
//   MOCK_TOKENS    number of token frames before the usage frame + [DONE]
const SSE = process.env.MOCK_SSE === '1';
const PACE = {
  ttft: Number(process.env.MOCK_TTFT_MS ?? 250),
  gap: Number(process.env.MOCK_TOKEN_MS ?? 20),
  tokens: Number(process.env.MOCK_TOKENS ?? 40),
};

/// Stream a paced OpenAI-style SSE answer, `stream_options`-shaped usage last.
function streamChat(res, entry) {
  entry.responded = '200-sse';
  res.writeHead(200, {
    'content-type': 'text/event-stream',
    'cache-control': 'no-cache',
    connection: 'keep-alive',
  });
  const chunk = (delta, extra = {}) =>
    `data: ${JSON.stringify({ id: 'chatcmpl-mock-sse', object: 'chat.completion.chunk', choices: [{ index: 0, delta, finish_reason: null }], ...extra })}\n\n`;
  let open = true;
  res.on('close', () => { open = false; });
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  (async () => {
    await wait(PACE.ttft);
    for (let i = 0; i < PACE.tokens && open; i++) {
      if (i) await wait(PACE.gap);
      res.write(chunk({ content: `tok${i} ` }));
    }
    if (!open) return;
    res.write(
      chunk({}, { usage: { prompt_tokens: 11, completion_tokens: PACE.tokens, total_tokens: 11 + PACE.tokens } }),
    );
    res.write('data: [DONE]\n\n');
    res.end();
  })().catch(() => {});
}

const last4 = (s) => (typeof s === 'string' && s.length >= 4 ? s.slice(-4) : null);

function systemoneFixture(inputTokens) {
  return {
    id: '629b21f5f9f7934391d43557',
    model: 'd3-mini',
    answers: {
      team: { type: 'choice', choice: 'billing', confidence: 0.91, probabilities: { billing: 0.97, technical: 0.03 } },
      urgency: { type: 'score', score: 1.62, confidence: 0.3, legend: { '0': 'low', '1': 'normal', '2': 'high' }, probabilities: { '0': 0.06, '1': 0.26, '2': 0.68 } },
      churn: { type: 'noul', noul: 0.91 },
    },
    usage: { input_tokens: inputTokens },
    receipt: {
      receipt: {
        miner_hotkey: '5CznMockMinerHotkeyForQaOnly1111111111111111111',
        endpoint_id: 'gpu0',
        request_sha256: 'a'.repeat(64),
        answers_sha256: 'b'.repeat(64),
        input_tokens: inputTokens,
      },
      signature: 'mock-signature-' + 'c'.repeat(64),
    },
  };
}

function record(req, raw, extra) {
  const entry = {
    seq: ++seq,
    at: new Date().toISOString(),
    method: req.method,
    path: req.url,
    headers: {
      'content-type': req.headers['content-type'] || null,
      authorization: req.headers.authorization ? 'Bearer ****' + (last4(req.headers.authorization) || '') : null,
      'user-agent': req.headers['user-agent'] || null,
    },
    body_sha256: crypto.createHash('sha256').update(raw).digest('hex'),
    body_len: raw.length,
    body_file: `bodies/${seq}.bin`,
    ...extra,
  };
  fs.writeFileSync(path.join(OUT, entry.body_file), raw);
  reqLog.write(JSON.stringify(entry) + '\n');
  return entry;
}

const server = http.createServer((req, res) => {
  const chunks = [];
  req.on('data', (c) => chunks.push(c));
  req.on('end', () => {
    const raw = Buffer.concat(chunks);

    if (req.url === '/_ctl') {
      Object.assign(state, JSON.parse(raw.toString('utf8') || '{}'));
      res.writeHead(200, { 'content-type': 'application/json' });
      return res.end(JSON.stringify(state));
    }
    if (req.url === '/_state') {
      res.writeHead(200, { 'content-type': 'application/json' });
      return res.end(JSON.stringify({ state, seq }));
    }

    const auth = req.headers.authorization || '';
    const token = auth.replace(/^Bearer\s+/i, '');
    const marker = token.includes('BROKEN') ? '401' : token.includes('LIMITED') ? '429' : null;

    if (req.method === 'GET' && req.url.startsWith('/v1/models')) {
      record(req, raw, { kind: 'models' });
      res.writeHead(200, { 'content-type': 'application/json' });
      return res.end(fs.readFileSync(MODELS_FILE));
    }

    if (req.method === 'POST' && req.url === '/v1/systemone') {
      const entry = record(req, raw, { kind: 'systemone' });
      if (marker === '401') {
        entry.responded = 401;
        res.writeHead(401, { 'content-type': 'application/json' });
        return res.end(JSON.stringify({ error: { type: 'authentication_error', message: 'invalid api key' } }));
      }
      if (marker === '429') {
        entry.responded = 429;
        res.writeHead(429, { 'content-type': 'application/json', 'retry-after': '7' });
        return res.end(JSON.stringify({ error: { type: 'rate_limit_error', message: 'busy' } }));
      }
      if (state.mode === 'cut') {
        entry.responded = 'cut-after-first-byte';
        const body = Buffer.from(JSON.stringify(systemoneFixture(state.input_tokens)));
        res.writeHead(200, { 'content-type': 'application/json', 'content-length': String(body.length) });
        res.write(body.subarray(0, 20)); // first byte(s), then hard close
        return setTimeout(() => res.destroy(), 20);
      }
      entry.responded = 200;
      res.writeHead(200, { 'content-type': 'application/json' });
      return res.end(JSON.stringify(systemoneFixture(state.input_tokens)));
    }

    if (req.method === 'POST' && req.url === '/v1/chat/completions') {
      const entry = record(req, raw, { kind: 'chat' });
      if (marker === '401') {
        entry.responded = 401;
        res.writeHead(401, { 'content-type': 'application/json' });
        return res.end(JSON.stringify({ error: { type: 'authentication_error', message: 'invalid api key' } }));
      }
      if (SSE && (() => { try { return JSON.parse(raw.toString('utf8')).stream === true; } catch { return false; } })()) {
        return streamChat(res, entry);
      }
      entry.responded = 200;
      res.writeHead(200, { 'content-type': 'application/json' });
      return res.end(JSON.stringify({
        id: 'chatcmpl-mock-1', object: 'chat.completion',
        choices: [{ index: 0, message: { role: 'assistant', content: 'pong' }, finish_reason: 'stop' }],
        usage: { prompt_tokens: 11, completion_tokens: 3, total_tokens: 14 },
      }));
    }

    record(req, raw, { kind: 'other' });
    res.writeHead(404, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ error: { type: 'not_found', message: 'no route ' + req.url } }));
  });
});

server.listen(PORT, '127.0.0.1', () => console.log(`mock verathos on http://127.0.0.1:${PORT} out=${OUT}`));
