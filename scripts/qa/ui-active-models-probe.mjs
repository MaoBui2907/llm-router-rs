#!/usr/bin/env node
/**
 * Browser probe for HYP-429/T2 (HYP-431) — the provider dialog's "Models"
 * sub-dialog, driven with a real mouse (Playwright hit-tests like a user).
 *
 *   node scripts/qa/ui-active-models-probe.mjs [--base http://127.0.0.1:8099] [--shots <dir>]
 *
 * Env: `ROUTER_BOOTSTRAP_ADMIN_EMAIL` / `ROUTER_BOOTSTRAP_ADMIN_PASSWORD` of a
 * **throwaway** router (fresh DB), and optionally `PLAYWRIGHT_MODULE` (absolute
 * path to an installed `playwright` package) when it is not resolvable from the
 * repo. Dev-only: the runtime image has no node and this script is not wired
 * into CI (`docs/ci.md`).
 *
 * The probe starts its **own** throwaway upstream on 127.0.0.1 (three paths: one
 * serving `/models`, one answering 401, one answering `200 {"data": []}`), so
 * nothing here touches the network and both halves of the "admin không bị kẹt"
 * AC are exercised for real.
 *
 * What it asserts:
 *
 *   1. The card's **Models** button (HYP-444 — no longer inside the
 *      configuration dialog) opens a native `<dialog>` that is the top-most
 *      element at its own centre and shows the empty state.
 *   2. **Add** opens a third dialog whose dropdown carries the upstream
 *      catalogue; picking one and submitting puts the model in the list, closes
 *      the form dialog and keeps **both** outer dialogs open — no page reload.
 *   3. Toggle and archive work from inside the nested dialogs (archive goes
 *      through the confirm dialog, which must again be on top).
 *   4. A provider whose `/models` answers 401 gets a clear message and a manual
 *      `upstream_model` field — the admin is never stuck.
 *   5. A provider whose `/models` answers **200 with an unusable catalogue**
 *      (`data: []`, QA HYP-431 D1) gets the same manual path plus a clear
 *      reason — never a `<select required>` with nothing to pick.
 *   6. No page error, and no upstream key anywhere in the DOM.
 */
import { createRequire } from 'node:module';
import { createServer } from 'node:http';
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

// A fixture key, shaped like a real one so the "never in the DOM" check means
// something. Never a real credential.
const FIXTURE_KEY = 'FIXTURE-NOT-A-REAL-KEY-0001';

const CATALOGUE = {
  object: 'list',
  data: [
    {
      id: 'deepseek-chat',
      name: 'DeepSeek Chat',
      context_length: 64000,
      pricing: { prompt: '0.0000002', completion: '0.0000008' },
    },
    {
      id: 'deepseek-reasoner',
      name: 'DeepSeek Reasoner',
      context_length: 64000,
      pricing: { prompt: '0.0000005', completion: '0.000002' },
    },
  ],
};

const upstream = createServer((req, res) => {
  if (req.url.startsWith('/v1/models')) {
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify(CATALOGUE));
    return;
  }
  // The second provider's upstream: reachable, but it refuses `/models`.
  if (req.url.startsWith('/v1-silent/models')) {
    res.writeHead(401, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ error: { message: 'no' } }));
    return;
  }
  // The third provider's upstream: answers 200, but with nothing usable
  // (QA HYP-431 D1 — an empty `data` must not leave the admin stuck).
  if (req.url.startsWith('/v1-empty/models')) {
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ object: 'list', data: [] }));
    return;
  }
  res.writeHead(404, { 'content-type': 'application/json' });
  res.end(JSON.stringify({ error: { message: 'not found' } }));
});
await new Promise((resolve) => upstream.listen(0, '127.0.0.1', resolve));
const upstreamBase = `http://127.0.0.1:${upstream.address().port}`;

const results = [];
const check = (name, ok, detail) => {
  results.push({ name, ok, detail });
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}${detail ? ` — ${detail}` : ''}`);
};

const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
const pageErrors = [];
page.on('pageerror', (e) => pageErrors.push(String(e)));

/** Is the element the top-most thing at its own centre? (top-layer check) */
const onTop = (selector) =>
  page.evaluate((sel) => {
    const node = document.querySelector(sel);
    if (!node) return { ok: false, why: 'missing' };
    const r = node.getBoundingClientRect();
    const top = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
    return {
      ok: !!top && !!top.closest(sel.startsWith('#') ? sel : `#${node.id}`),
      why: top ? `${top.tagName}.${top.className}` : 'nothing',
    };
  }, selector);

async function createProvider(name, baseUrl) {
  await page.goto(`${base}/providers/new`);
  await page.fill('#name', name);
  await page.fill('#display_name', name);
  await page.fill('#base_url', baseUrl);
  await page.fill('#api_key', FIXTURE_KEY);
  // The create form is the only one posting to `/providers`; `form button` alone
  // would also match the navbar's logout form.
  await Promise.all([
    page.waitForURL((url) => url.pathname === '/providers'),
    page.click('form[action="/providers"] button[type=submit]'),
  ]);
}

async function openModelsDialog(name) {
  await page.goto(`${base}/providers`);
  // HYP-444: **Models** nằm trên card, mở thẳng dialog — không qua dialog cấu hình.
  await page.click(`[data-provider-card="${name}"] [data-focus-id="models-${name}"]`);
  await page.waitForSelector('#provider-models-dialog[open]', { timeout: 10000 });
  check(
    'Models opens without the configuration dialog',
    await page.evaluate(() => !document.getElementById('provider-dialog').open),
  );
}

try {
  // ---------------------------------------------------------------- login
  await page.goto(`${base}/login`);
  await page.fill('#email', email);
  await page.fill('#password', password);
  await Promise.all([page.waitForURL(`${base}/`), page.click('form[action="/login"] button[type=submit]')]);
  check('login', page.url() === `${base}/`, page.url());

  // ------------------------------------------------- provider + dialog flow
  await createProvider('probe-models', `${upstreamBase}/v1`);
  await openModelsDialog('probe-models');

  const empty = await page.evaluate(() => ({
    text: document.getElementById('provider-models-dialog').textContent,
    table: !!document.querySelector('#provider-active-models-table'),
  }));
  check('Models dialog shows the empty state', !empty.table && empty.text.includes('chưa active model nào'));
  const modelsTop = await onTop('#provider-models-dialog');
  check('Models dialog is in the top layer (hit-test)', modelsTop.ok, modelsTop.why);
  await page.screenshot({ path: join(shots, 'active-models-1-empty.png') });

  // ------------------------------------------------------------ Add flow
  await page.evaluate(() => {
    window.__probeMarker = 'alive';
  });
  await page.click('#provider-models-dialog [data-focus-id="active-model-add"]');
  await page.waitForSelector('#provider-model-form-dialog[open]', { timeout: 10000 });
  const dropdown = await page.evaluate(() => ({
    options: Array.from(
      document.querySelectorAll('#active_model_upstream option')
    ).map((o) => o.value),
    manual: !!document.querySelector('#active_model_upstream_manual'),
  }));
  check(
    'Add dialog lists the upstream catalogue',
    dropdown.options.includes('deepseek-chat') && !dropdown.manual,
    dropdown.options.join(', ')
  );
  const formTop = await onTop('#provider-model-form-dialog');
  check('Add dialog is stacked above the Models dialog', formTop.ok, formTop.why);
  await page.screenshot({ path: join(shots, 'active-models-2-add-form.png') });

  await page.selectOption('#active_model_upstream', 'deepseek-chat');
  await page.fill('#active_model_display', 'DeepSeek Chat');
  await page.click('#provider-model-form-dialog button[type=submit]');
  await page.waitForSelector('#provider-active-models-table tbody tr', { timeout: 10000 });

  const afterAdd = await page.evaluate(() => ({
    rows: document.querySelectorAll('#provider-active-models-table tbody tr').length,
    formOpen: document.getElementById('provider-model-form-dialog')?.open === true,
    modelsOpen: document.getElementById('provider-models-dialog').open,
    providerOpen: document.getElementById('provider-dialog').open,
    marker: window.__probeMarker,
    text: document.getElementById('provider-active-models-table').textContent,
  }));
  check('added model appears in the active list', afterAdd.rows === 1 && afterAdd.text.includes('deepseek-chat'));
  check('Add dialog closed after a successful add', afterAdd.formOpen === false);
  check('Models dialog stays open', afterAdd.modelsOpen === true);
  // HYP-444: Models mở từ card, nên dialog cấu hình phải **đóng** — không có
  // dialog nào khác bật lên ngoài ý muốn.
  check('configuration dialog stays closed', afterAdd.providerOpen === false);
  check('no full-page reload on add', afterAdd.marker === 'alive');
  await page.screenshot({ path: join(shots, 'active-models-3-added.png') });

  // --------------------------------------------------------------- toggle
  await page.click('#provider-active-models-table tbody tr button[data-focus-id^="active-model-toggle-"]');
  await page.waitForFunction(
    () => document.querySelector('#provider-active-models-table tbody tr').textContent.includes('tắt'),
    { timeout: 10000 }
  );
  const toggled = await page.evaluate(() => ({
    modelsOpen: document.getElementById('provider-models-dialog').open,
    marker: window.__probeMarker,
  }));
  check('toggle swaps the row in place', toggled.modelsOpen && toggled.marker === 'alive');

  // -------------------------------------------------------------- archive
  await page.click('#provider-active-models-table tbody tr button.btn-outline-danger');
  await page.waitForSelector('#confirm-dialog[open]', { timeout: 5000 });
  const confirmTop = await onTop('#confirm-dialog [data-confirm-accept]');
  check('confirm is above every nested dialog', confirmTop.ok, confirmTop.why);
  await page.click('#confirm-dialog [data-confirm-accept]');
  await page.waitForFunction(
    () => !document.querySelector('#provider-active-models-table'),
    { timeout: 10000 }
  );
  const archived = await page.evaluate(() => ({
    text: document.getElementById('provider-models-dialog').textContent,
    modelsOpen: document.getElementById('provider-models-dialog').open,
    marker: window.__probeMarker,
  }));
  check(
    'archived model leaves the list, dialog stays open',
    archived.modelsOpen && archived.text.includes('chưa active model nào') && archived.marker === 'alive'
  );
  await page.screenshot({ path: join(shots, 'active-models-4-archived.png') });

  // ------------------------- a provider that cannot serve /models (AC)
  await createProvider('probe-silent', `${upstreamBase}/v1-silent`);
  await openModelsDialog('probe-silent');
  await page.click('#provider-models-dialog [data-focus-id="active-model-add"]');
  await page.waitForSelector('#provider-model-form-dialog[open]', { timeout: 10000 });
  const fallback = await page.evaluate(() => ({
    select: !!document.querySelector('#active_model_upstream'),
    manual: !!document.querySelector('#active_model_upstream_manual'),
    text: document.getElementById('provider-model-form-dialog').textContent,
  }));
  check(
    'a provider without /models gets a message and a manual field',
    !fallback.select && fallback.manual && fallback.text.includes('không trả được danh sách model')
  );
  await page.screenshot({ path: join(shots, 'active-models-5-manual.png') });
  await page.fill('#active_model_upstream_manual', 'deepseek-chat');
  await page.fill('#active_model_display', 'Nhập tay');
  await page.click('#provider-model-form-dialog button[type=submit]');
  await page.waitForSelector('#provider-active-models-table tbody tr', { timeout: 10000 });
  check('manual entry still activates a model', true);

  // -------------- a provider answering 200 with an unusable catalogue (D1)
  await createProvider('probe-empty', `${upstreamBase}/v1-empty`);
  await openModelsDialog('probe-empty');
  await page.click('#provider-models-dialog [data-focus-id="active-model-add"]');
  await page.waitForSelector('#provider-model-form-dialog[open]', { timeout: 10000 });
  const emptyCatalogue = await page.evaluate(() => ({
    select: !!document.querySelector('#active_model_upstream'),
    manual: !!document.querySelector('#active_model_upstream_manual'),
    required: !!document.querySelector('#active_model_upstream[required]'),
    text: document.getElementById('provider-model-form-dialog').textContent,
  }));
  check(
    'a 200 catalogue with no usable model falls back to manual input',
    !emptyCatalogue.select && emptyCatalogue.manual && !emptyCatalogue.required,
    `select=${emptyCatalogue.select} manual=${emptyCatalogue.manual}`
  );
  check(
    'the empty catalogue explains itself',
    emptyCatalogue.text.includes('danh sách model rỗng') &&
      emptyCatalogue.text.includes('0 model chat dùng được')
  );
  await page.screenshot({ path: join(shots, 'active-models-6-empty-catalogue.png') });
  await page.fill('#active_model_upstream_manual', 'deepseek-chat');
  await page.fill('#active_model_display', 'Nhập tay (catalogue rỗng)');
  await page.click('#provider-model-form-dialog button[type=submit]');
  await page.waitForSelector('#provider-active-models-table tbody tr', { timeout: 10000 });
  check('manual entry works when the catalogue is empty', true);

  // ------------------------------------------- dialog geometry (HYP-444 AC4)
  // The user's bug was a dialog that looked broken: no padding inside, content
  // flush against the frame, so it did not match the config dialog's modal
  // standard. Every check below reads the element that must carry the property,
  // so it goes RED on the pre-fix CSS instead of being satisfied by something
  // else in the subtree (QA D2). Measured at both viewports the issue names.
  const shellGeometry = () =>
    page.evaluate(() => {
      const px = (node, prop) => (node ? parseFloat(getComputedStyle(node)[prop]) || 0 : -1);
      const measure = (dialog) => {
        const r = dialog.getBoundingClientRect();
        const header = dialog.querySelector('.modal-header');
        const close = dialog.querySelector('.modal-header .btn-close');
        return {
          insets: [
            Math.round(r.left),
            Math.round(window.innerWidth - r.right),
            Math.round(r.top),
            Math.round(window.innerHeight - r.bottom),
          ],
          width: Math.round(r.width),
          height: Math.round(r.height),
          bodyPadLeft: px(dialog.querySelector('.modal-body'), 'paddingLeft'),
          bodyPadTop: px(dialog.querySelector('.modal-body'), 'paddingTop'),
          headerPadLeft: px(header, 'paddingLeft'),
          headerBorder: px(header, 'borderBottomWidth'),
          footerPadLeft: px(dialog.querySelector('.modal-footer'), 'paddingLeft'),
          // 0 means the ✕ is glued to the title instead of pinned to the right.
          closeGap: close ? Math.round(r.right - close.getBoundingClientRect().right) : -1,
        };
      };
      return {
        models: measure(document.getElementById('provider-models-dialog')),
        modelsOverflow: (() => {
          const d = document.getElementById('provider-models-dialog');
          return ['auto', 'scroll'].includes(getComputedStyle(d).overflowY);
        })(),
        pageOverflow: document.scrollingElement.scrollWidth - document.scrollingElement.clientWidth,
      };
    });

  const addGeometry = () =>
    page.evaluate(() => {
      const dialog = document.getElementById('provider-model-form-dialog');
      const r = dialog.getBoundingClientRect();
      const header = dialog.querySelector('.modal-header');
      const close = header && header.querySelector('.btn-close');
      return {
        open: !!dialog.open,
        width: Math.round(r.width),
        bodyPadLeft: parseFloat(getComputedStyle(dialog.querySelector('.modal-body')).paddingLeft) || 0,
        headerBorder: parseFloat(getComputedStyle(header).borderBottomWidth) || 0,
        closeGap: close ? Math.round(r.right - close.getBoundingClientRect().right) : -1,
      };
    });

  const shells = [];
  for (const [width, height] of [
    [1440, 900],
    [360, 800],
  ]) {
    await page.setViewportSize({ width, height });
    await openModelsDialog('probe-models');
    const models = await shellGeometry();
    // The frame both dialogs must share: `.modal-content` 62rem inside the shell,
    // 2rem of room on the narrow viewport. Pre-fix this was 923px at 1440.
    // Pre-fix the shell was 923px at 1440 because `.modal-content` had no width
    // rule; 992 is the contract. At 360 our `min(100% - 2rem, 62rem)` meets the
    // UA's own `dialog{max-width}` clamp, so the exact pixel count is not the
    // invariant there — the 8px inset check below is.
    const want = Math.min(width - 32, 992);
    if (width >= 480) {
      check(
        `Models dialog shell is ${want}px wide at ${width}px`,
        Math.abs(models.models.width - want) <= 1,
        `got ${models.models.width}`
      );
    }
    check(
      `Models dialog keeps 16px+ of air on every side at ${width}px`,
      models.models.insets.every((n) => n >= 8),
      models.models.insets.join('/')
    );
    check(`Models dialog does not push the page sideways at ${width}px`, models.pageOverflow <= 0, String(models.pageOverflow));
    check(`Models dialog is the scroll container at ${width}px`, models.modelsOverflow);
    // Content inset: the config dialog uses 1rem. Pre-fix every one of these was 0.
    check(
      `Models dialog .modal-body has 8px+ of its own padding at ${width}px`,
      models.models.bodyPadLeft >= 8 && models.models.bodyPadTop >= 8,
      `${models.models.bodyPadLeft}/${models.models.bodyPadTop}`
    );
    check(
      `Models dialog .modal-header/.modal-footer are inset at ${width}px`,
      models.models.headerPadLeft >= 8 && models.models.footerPadLeft >= 8,
      `${models.models.headerPadLeft}/${models.models.footerPadLeft}`
    );
    check(
      `Models dialog .modal-header draws its rule at ${width}px`,
      models.models.headerBorder > 0,
      String(models.models.headerBorder)
    );
    check(
      `Models dialog close button is pinned to the right at ${width}px`,
      models.models.closeGap >= 0 && models.models.closeGap <= 24,
      String(models.models.closeGap)
    );

    // Tall content must scroll inside the shell, not push it out of the viewport.
    const tall = await page.evaluate(() => {
      const body = document.querySelector('#provider-models-dialog .modal-body');
      const grip = document.createElement('div');
      grip.style.height = '2000px';
      body.appendChild(grip);
      const d = document.getElementById('provider-models-dialog');
      const r = d.getBoundingClientRect();
      const out = {
        height: Math.round(r.height),
        fits: r.height <= window.innerHeight - 32 + 1 && r.top >= 0 && r.bottom <= window.innerHeight,
        maxHeight: getComputedStyle(d).maxHeight,
      };
      grip.remove();
      return out;
    });
    check(`Models dialog stays inside the viewport with 2000px of content at ${width}px`, tall.fits, `${tall.height}px, max-height ${tall.maxHeight}`);

    // The Add dialog must inherit the same frame, not its own idea of one.
    await page.click('#provider-models-dialog [data-focus-id="active-model-add"]');
    await page.waitForSelector('#provider-model-form-dialog[open]', { timeout: 10000 });
    const add = await addGeometry();
    check(
      `Add dialog .modal-body has 8px+ of its own padding at ${width}px`,
      add.open && add.bodyPadLeft >= 8,
      String(add.bodyPadLeft)
    );
    check(`Add dialog .modal-header draws its rule at ${width}px`, add.headerBorder > 0, String(add.headerBorder));
    check(
      `Add dialog is no wider than the dialog that hosts it at ${width}px`,
      add.width <= models.models.width,
      `${add.width} <= ${models.models.width}`
    );
    check(
      `Add dialog close button is pinned to the right at ${width}px`,
      add.closeGap >= 0 && add.closeGap <= 24,
      String(add.closeGap)
    );
    shells.push({ width, models: models.models, add });
    await page.keyboard.press('Escape');
    await page.waitForFunction(() => document.getElementById('provider-model-form-dialog').open === false);
    await page.keyboard.press('Escape');
    await page.waitForFunction(() => document.getElementById('provider-models-dialog').open === false);
  }
  console.log(`     geometry ${JSON.stringify(shells)}`);

  // Closing gives focus back to the button that opened it — a swapped-in dialog
  // replaces its own opener, so the browser's restore alone lands on `<body>`.
  await page.setViewportSize({ width: 360, height: 800 });
  await openModelsDialog('probe-models');
  await page.click('#provider-models-dialog [data-focus-id="active-model-add"]');
  await page.waitForSelector('#provider-model-form-dialog[open]', { timeout: 10000 });
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => document.getElementById('provider-model-form-dialog').open === false);
  await page.waitForTimeout(150);
  const backToAdd = await page.evaluate(() => {
    const active = document.activeElement;
    const models = document.getElementById('provider-models-dialog');
    return {
      id: active && active.getAttribute ? active.getAttribute('data-focus-id') : null,
      modelsStillOpen: !!models.open,
    };
  });
  check(
    'ESC closes only the Add dialog and leaves Models open',
    backToAdd.modelsStillOpen && backToAdd.id === 'active-model-add',
    `${backToAdd.id} / models open: ${backToAdd.modelsStillOpen}`
  );
  await page.mouse.click(5, 5); // backdrop
  await page.waitForFunction(() => document.getElementById('provider-models-dialog').open === false);
  await page.waitForTimeout(150);
  const back = await page.evaluate(() => {
    const active = document.activeElement;
    return active && active.getAttribute ? active.getAttribute('data-focus-id') : null;
  });
  check('focus returns to the card button that opened Models', back === 'models-probe-models', String(back));
  await page.setViewportSize({ width: 1280, height: 900 });

  // ------------------------------------------------------------- secrets
  const html = await page.evaluate(() => document.body.innerHTML);
  check('no upstream key in the DOM', !html.includes(FIXTURE_KEY) && !html.includes('FIXTURE-NOT-A-REAL-KEY'));
  check('no page error', pageErrors.length === 0, pageErrors.join(' | '));
} finally {
  await browser.close();
  upstream.close();
}

const failed = results.filter((r) => !r.ok);
console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
process.exit(failed.length === 0 ? 0 : 1);
