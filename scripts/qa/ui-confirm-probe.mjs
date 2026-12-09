#!/usr/bin/env node
/**
 * Browser probe for the HYP-420 fix round — proves the blocker is gone and that
 * the confirm still works everywhere else.
 *
 *   node scripts/qa/ui-confirm-probe.mjs [--base http://127.0.0.1:8099] [--shots <dir>]
 *
 * Env: `ROUTER_BOOTSTRAP_ADMIN_EMAIL`, `ROUTER_BOOTSTRAP_ADMIN_PASSWORD` of a
 * **throwaway** router (fresh DB), and optionally `PLAYWRIGHT_MODULE` (absolute
 * path to an installed `playwright` package) when it is not resolvable from the
 * repo. Dev-only: the runtime image has no node and this script is not wired
 * into CI (`docs/ci.md`).
 *
 * What it asserts, with a real mouse (Playwright hit-tests like a user):
 *
 *   1. **Flow 3 (the blocker).** With `#provider-dialog` open — a modal
 *      `<dialog>`, i.e. in the browser's top layer — pressing "Xoá" on a key row
 *      opens `#confirm-dialog`, the accept button is the top-most element at its
 *      own centre (`elementFromPoint`), a real click on it archives the key, the
 *      pool shrinks by one **and the dialog stays open**. Before the fix the
 *      confirm was a Bootstrap `.modal` (z-index 1055, normal layer): painted
 *      under the provider dialog, invisible and unclickable.
 *   2. **Confirm outside a dialog still works** (the provider card's `Archive`
 *      on the grid), so the fix did not trade one broken case for another.
 *   3. **No full-page reload** on any of those clicks: a marker set on `window`
 *      survives, and each click issues exactly one mutation request.
 *
 * Known unrelated wart the setup has to step around (reported separately, not
 * fixed here): enabling a preset from inside the dialog answers into
 * `#providers-grid`, and `htmx:afterSwap`'s `detail.elt` is then the *target*,
 * not the submitting form — so `app.js` does not see the request as coming from
 * the dialog and leaves the stale dialog open. The probe closes it with Escape
 * and reopens it.
 */
import { createRequire } from 'node:module';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

const args = process.argv.slice(2);
const arg = (name, fallback) => {
  const at = args.indexOf(name);
  return at >= 0 && args[at + 1] ? args[at + 1] : fallback;
};
const base = arg('--base', 'http://127.0.0.1:8099').replace(/\/$/, '');
const shots = arg('--shots', 'shots');
const email = process.env.ROUTER_BOOTSTRAP_ADMIN_EMAIL;
const password = process.env.ROUTER_BOOTSTRAP_ADMIN_PASSWORD;
if (!email || !password) {
  console.error('set ROUTER_BOOTSTRAP_ADMIN_EMAIL / ROUTER_BOOTSTRAP_ADMIN_PASSWORD');
  process.exit(2);
}
mkdirSync(shots, { recursive: true });

const results = [];
const check = (name, ok, detail) => {
  results.push({ name, ok, detail });
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}${detail ? ` — ${detail}` : ''}`);
};

const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
const requests = [];
page.on('request', (r) => requests.push(`${r.method()} ${r.url().replace(base, '')}`));
const pageErrors = [];
page.on('pageerror', (e) => pageErrors.push(String(e)));
const mutations = () => requests.filter((r) => r.startsWith('POST'));

try {
  // ---------------------------------------------------------------- login
  await page.goto(`${base}/login`);
  await page.fill('#email', email);
  await page.fill('#password', password);
  await Promise.all([page.waitForURL(`${base}/`), page.click('button[type=submit]')]);
  check('login', page.url() === `${base}/`, page.url());

  // ------------------------------------------- provider + two keys, in dialog
  await page.goto(`${base}/providers`);
  await page.click('a[data-open-dialog="deepseek"]');
  await page.waitForSelector('#provider-dialog[open]');
  await page.fill('#preset_key_label', 'probe-key-1');
  await page.fill('#preset_api_key', 'sk-probe-FIXTURE-0001');
  await page.click('#provider-dialog-body button[type=submit].btn-primary');
  await page.waitForSelector('li[data-provider-card="deepseek"][data-state="on"]');
  // See the file header: the enable answer does not close the dialog by itself.
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.getElementById('provider-dialog').open);

  await page.click('a[data-open-dialog="deepseek"]');
  await page.waitForSelector('#provider-dialog[open] #provider-keys-table');
  await page.fill('#key_label', 'probe-key-2');
  await page.fill('#key_api_key', 'sk-probe-FIXTURE-0002');
  await page.click('#provider-dialog-body form[action$="/keys"] button[type=submit].btn-primary');
  await page.waitForFunction(
    () => document.querySelectorAll('#provider-dialog-body #provider-keys-table tbody tr').length === 2,
  );
  check('two keys in one dialog', true, 'pool = 2');
  await page.screenshot({ path: join(shots, 'flow3-1-two-keys-in-dialog.png') });

  // ---------------------------------------------- flow 3: the blocker case
  await page.evaluate(() => {
    window.__probeMarker = 'alive';
  });
  requests.length = 0;
  await page
    .locator('#provider-dialog-body #provider-keys-table tbody tr')
    .first()
    .locator('button.btn-outline-danger')
    .click();
  await page.waitForSelector('#confirm-dialog[open]', { timeout: 5000 });
  check('confirm opens from inside #provider-dialog', true);

  const hit = await page.evaluate(() => {
    const btn = document.querySelector('#confirm-dialog [data-confirm-accept]');
    const r = btn.getBoundingClientRect();
    const top = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
    return {
      onTop: !!top && !!top.closest('#confirm-dialog'),
      topTag: top ? top.tagName : null,
      topClass: top ? String(top.className) : null,
      text: btn.textContent.trim(),
      providerDialogOpen: document.getElementById('provider-dialog').open,
    };
  });
  check(
    'accept button is the top-most element at its centre (hit-test)',
    hit.onTop,
    `elementFromPoint → ${hit.topTag}.${hit.topClass}`,
  );
  await page.screenshot({ path: join(shots, 'flow3-2-confirm-above-dialog.png') });

  const before = requests.length;
  await page.click('#confirm-dialog [data-confirm-accept]', { timeout: 5000 });
  await page.waitForFunction(
    () => document.querySelectorAll('#provider-dialog-body #provider-keys-table tbody tr').length === 1,
    { timeout: 10000 },
  );
  const after = requests.slice(before);
  const state = await page.evaluate(() => ({
    rows: document.querySelectorAll('#provider-dialog-body #provider-keys-table tbody tr').length,
    dialogOpen: document.getElementById('provider-dialog').open,
    confirmOpen: document.getElementById('confirm-dialog').open,
    marker: window.__probeMarker,
    scrollY: window.scrollY,
  }));
  check('key archived from inside the dialog', state.rows === 1, `pool 2 → ${state.rows}`);
  check('provider dialog stays open', state.dialogOpen === true);
  check('confirm closed after accept', state.confirmOpen === false);
  check('no full-page reload', state.marker === 'alive');
  check(
    'exactly one mutation for the archive',
    after.filter((r) => r.includes('/archive')).length === 1,
    after.join(' | '),
  );
  await page.screenshot({ path: join(shots, 'flow3-3-after-archive.png') });

  // ---------------------------------- confirm outside a dialog still works
  await page.goto(`${base}/providers`);
  await page.evaluate(() => {
    window.__probeMarker = 'alive';
  });
  requests.length = 0;
  await page
    .locator('li[data-provider-card="deepseek"] form[action$="/archive"] button')
    .click();
  await page.waitForSelector('#confirm-dialog[open]', { timeout: 5000 });
  const hitOutside = await page.evaluate(() => {
    const btn = document.querySelector('#confirm-dialog [data-confirm-accept]');
    const r = btn.getBoundingClientRect();
    const top = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
    return !!top && !!top.closest('#confirm-dialog');
  });
  check('confirm outside any dialog is clickable', hitOutside);
  await page.screenshot({ path: join(shots, 'confirm-outside-dialog.png') });
  await page.click('#confirm-dialog [data-confirm-accept]');
  await page.waitForFunction(
    () => !document.querySelector('li[data-provider-card="deepseek"] form[action$="/archive"]'),
    { timeout: 10000 },
  );
  const outside = await page.evaluate(() => ({
    marker: window.__probeMarker,
    confirmOpen: document.getElementById('confirm-dialog').open,
  }));
  check('provider archive did not reload the page', outside.marker === 'alive');
  check('confirm closed after the outside accept', outside.confirmOpen === false);
  check(
    'exactly one mutation for the provider archive',
    requests.filter((r) => r.includes('/archive')).length === 1,
    mutations().join(' | '),
  );
  await page.screenshot({ path: join(shots, 'after-provider-archive.png') });

  check('no page error', pageErrors.length === 0, pageErrors.join(' | '));
} finally {
  await browser.close();
}

const failed = results.filter((r) => !r.ok);
console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
process.exit(failed.length === 0 ? 0 : 1);
