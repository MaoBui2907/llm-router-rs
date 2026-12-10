#!/usr/bin/env node
/**
 * Probe for HYP-435 — the quota button on a provider card and what the dialog
 * says once the fragment has landed in it.
 *
 *   node scripts/qa/ui-quota-dialog-probe.mjs [--base http://127.0.0.1:8099] [--provider-id 1]
 *
 * Env: `ROUTER_BOOTSTRAP_ADMIN_EMAIL` / `ROUTER_BOOTSTRAP_ADMIN_PASSWORD` of a
 * **throwaway** router (fresh DB), and `JSDOM_MODULE` (absolute path to an
 * installed `jsdom` package) when it is not resolvable from the repo.
 *
 * Dev-only, exactly like `ui-confirm-probe.mjs`: nothing here is wired into CI
 * and the runtime image has no node. What it does is run the **shipped**
 * `src/static/app.js` against the **real** fragment the server answers, inside
 * a DOM — so the assertions are about the code that ships, not about a copy.
 *
 * It is not a browser: it proves the derivation and the markup contract, not
 * painting. A real-browser pass over the same four checks is still the stronger
 * evidence and should be run when a browser is available.
 *
 * What it asserts:
 *
 *   1. every card on `/providers` carries exactly one quota button;
 *   2. a card whose **every** key failed opens a dialog that says so at dialog
 *      level (`role="alert"`) and whose provider block no longer reads as
 *      `available` — the HYP-434 review constraint this issue inherited;
 *   3. an unsupported provider shows the fragment's own reason verbatim, never
 *      a blank line;
 *   4. a card with no row yet opens the same dialog with a readable sentence and
 *      fires no request;
 *   5. the summary is idempotent — a second `afterSwap` cannot stack a banner;
 *   6. the same fragment with the two decorative classes stripped (what
 *      HYP-436 does to `quota.html`) still gets the dialog-level banner.
 */
import { createRequire } from 'node:module';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const require = createRequire(import.meta.url);
const { JSDOM } = require(process.env.JSDOM_MODULE || 'jsdom');

const root = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const appJs = readFileSync(join(root, 'src/static/app.js'), 'utf8');

const args = process.argv.slice(2);
const arg = (name, fallback) => {
  const at = args.indexOf(name);
  return at >= 0 && args[at + 1] ? args[at + 1] : fallback;
};
const base = arg('--base', 'http://127.0.0.1:8099').replace(/\/$/, '');
const email = process.env.ROUTER_BOOTSTRAP_ADMIN_EMAIL;
const password = process.env.ROUTER_BOOTSTRAP_ADMIN_PASSWORD;
if (!email || !password) {
  console.error('set ROUTER_BOOTSTRAP_ADMIN_EMAIL / ROUTER_BOOTSTRAP_ADMIN_PASSWORD');
  process.exit(2);
}

const results = [];
const check = (name, ok, detail) => {
  results.push({ name, ok });
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}${detail ? ` — ${detail}` : ''}`);
};

/* ------------------------------------------------------------ tiny client */
const jar = new Map();
const cookieHeader = () => [...jar].map(([k, v]) => `${k}=${v}`).join('; ');

async function request(path, init = {}) {
  const headers = new Headers(init.headers || {});
  if (jar.size) headers.set('cookie', cookieHeader());
  const response = await fetch(base + path, { ...init, headers, redirect: 'manual' });
  for (const cookie of response.headers.getSetCookie?.() ?? []) {
    const [pair] = cookie.split(';');
    const at = pair.indexOf('=');
    jar.set(pair.slice(0, at).trim(), pair.slice(at + 1).trim());
  }
  return response;
}

const csrfOf = (html) => html.match(/name="_csrf"\s+value="([^"]+)"/)?.[1] ?? '';

async function login() {
  const page = await (await request('/login')).text();
  await request('/login', {
    method: 'POST',
    headers: { 'content-type': 'application/x-www-form-urlencoded' },
    body: new URLSearchParams({ email, password, _csrf: csrfOf(page) }),
  });
}

/* ------------------------------------------------- a page app.js can run in */
function pageWith(fragment) {
  const dom = new JSDOM(
    `<!doctype html><html><body>
       <button type="button" data-open-quota="probe" data-quota-unconfigured
               data-focus-id="quota-probe">Quota</button>
       <dialog id="provider-dialog" data-close-on-backdrop>
         <div id="provider-dialog-body">${fragment}</div>
       </dialog>
     </body></html>`,
    { runScripts: 'outside-only', url: base + '/providers' },
  );
  const { window } = dom;
  // jsdom has no top layer and no `<dialog>` methods: give it the two app.js
  // calls so the probe exercises the real handler instead of crashing on a
  // missing browser API. The shipped code is unchanged.
  window.HTMLDialogElement.prototype.showModal = function () {
    this.setAttribute('open', '');
  };
  window.HTMLDialogElement.prototype.close = function () {
    this.removeAttribute('open');
  };
  // app.js only reaches for these two globals from handlers we do not exercise.
  window.htmx = { trigger() {}, ajax() {} };
  window.bootstrap = { Modal: { getOrCreateInstance: () => ({ show() {} }), getInstance: () => null } };
  window.eval(appJs);
  return window;
}

function swap(window) {
  const body = window.document.getElementById('provider-dialog-body');
  window.document.body.dispatchEvent(
    new window.CustomEvent('htmx:afterSwap', { detail: { target: body, elt: null } }),
  );
  return body;
}

/* ------------------------------------------------------------------- probe */
await login();

const providers = await (await request('/providers')).text();
const grid = new JSDOM(providers);
const cards = [...grid.window.document.querySelectorAll('li.provider-card')];
const buttons = [...grid.window.document.querySelectorAll('[data-open-quota]')];
check(
  'every card carries exactly one quota button',
  cards.length > 0 && buttons.length === cards.length,
  `${cards.length} cards, ${buttons.length} buttons`,
);
check(
  'a card with no row does not ask for a quota endpoint',
  [...grid.window.document.querySelectorAll('[data-quota-unconfigured]')].every(
    (node) => !node.hasAttribute('hx-get'),
  ),
);

const providerId = arg('--provider-id', '');
const configured = cards
  .map((card) => card.querySelector('[data-open-quota][hx-get]'))
  .filter(Boolean)
  .map((node) => node.getAttribute('hx-get'));
const quotaPath = providerId ? `/providers/${providerId}/quota` : configured[0];
if (!quotaPath) {
  console.error('no configured card on this router — create one first (or pass --provider-id)');
  process.exit(2);
}

const fragment = await (await request(quotaPath)).text();
const keyBlocks = (fragment.match(/data-quota-scope="key"/g) ?? []).length;
const failedKeys = (fragment.match(/data-quota-scope="key" data-quota-status="error"/g) ?? []).length;

// 2. every key failed → a readable error at dialog level, provider block neutralised.
if (keyBlocks > 0 && failedKeys === keyBlocks) {
  const window = pageWith(fragment);
  const body = swap(window);
  const summary = body.querySelector('[data-quota-dialog-summary]');
  const provider = body.querySelector('section[data-quota-scope="provider"]');
  check('every key failed → dialog-level summary', Boolean(summary), summary?.textContent ?? '');
  check('that summary is announced', summary?.getAttribute('role') === 'alert');
  check(
    'the provider block no longer reads as available',
    provider?.getAttribute('data-quota-status') === 'error',
    provider?.getAttribute('data-quota-status') ?? '',
  );
  check(
    'the provider block explains itself',
    Boolean(body.querySelector('[data-quota-derived-note]')),
    body.querySelector('[data-quota-derived-note]')?.textContent ?? '',
  );
  check(
    'the fragment root carries the derived status',
    body.querySelector('[data-quota-provider]')?.getAttribute('data-quota-dialog-status') === 'error',
  );
  // 5. a second swap of the same content must not stack a second banner.
  swap(window);
  check(
    'the summary is idempotent',
    body.querySelectorAll('[data-quota-dialog-summary]').length === 1,
  );
} else {
  console.log(`skip every-key-failed case (${failedKeys}/${keyBlocks} key blocks failed)`);
}

// 3. unsupported → the fragment's own reason, verbatim, never a blank line.
if (fragment.includes('data-quota-status="unsupported"')) {
  const window = pageWith(fragment);
  const body = swap(window);
  const summary = body.querySelector('[data-quota-dialog-summary]');
  const reason = body.querySelector('[data-quota-message]')?.textContent?.trim() ?? '';
  check('unsupported → a dialog-level reason', Boolean(summary) && summary.textContent.trim().length > 0);
  check('the reason is the fragment sentence, not a blank line', summary?.textContent === reason, reason);
} else {
  console.log('skip unsupported case (this provider is supported)');
}

// 4. a card with no row yet → same dialog, readable sentence, no request.
{
  const window = pageWith('');
  const button = window.document.querySelector('[data-quota-unconfigured]');
  button.dispatchEvent(new window.MouseEvent('click', { bubbles: true }));
  const body = window.document.getElementById('provider-dialog-body');
  const text = body.textContent ?? '';
  check('unconfigured card fills the dialog', text.includes('chưa được cấu hình'), text.trim().slice(0, 120));
  check(
    'unconfigured card opens the page dialog',
    window.document.getElementById('provider-dialog').hasAttribute('open'),
  );
  check(
    'unconfigured card says it is not a quota read',
    body.querySelector('[data-quota-provider]')?.getAttribute('data-quota-dialog-status') === 'unconfigured',
  );
}

// 6. QA's repro, kept as a regression check (blocker of the first review).
// HYP-436 removes the two decorative classes from `quota.html` and keeps every
// `data-quota-*`. With the classes stripped from the **real** fragment the
// dialog must still say so at dialog level: before the fix the root lookup
// returned null, `summarizeQuota` returned silently, no banner appeared and the
// provider block kept reading `available` above a list of failed keys.
if (keyBlocks > 0 && failedKeys === keyBlocks) {
  const stripped = fragment.replace(/\s*provider-quota/g, '').replace(/\s*quota-block/g, '');
  check(
    'the stripped fragment really lost both classes',
    !stripped.includes('provider-quota') && !stripped.includes('quota-block'),
  );
  const window = pageWith(stripped);
  const body = swap(window);
  const summary = body.querySelector('[data-quota-dialog-summary]');
  const provider = body.querySelector('section[data-quota-scope="provider"]');
  check(
    'classes stripped → the banner is still there',
    summary?.getAttribute('role') === 'alert',
    summary?.textContent ?? 'NONE',
  );
  check(
    'classes stripped → the provider block is still downgraded',
    provider?.getAttribute('data-quota-status') === 'error',
    provider?.getAttribute('data-quota-status') ?? '',
  );
  check(
    'classes stripped → the root still carries the derived status',
    body.querySelector('[data-quota-provider]')?.getAttribute('data-quota-dialog-status') === 'error',
  );
} else {
  console.log('skip class-stripped case (not an every-key-failed provider)');
}

const failed = results.filter((result) => !result.ok);
console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
process.exit(failed.length === 0 ? 0 : 1);
