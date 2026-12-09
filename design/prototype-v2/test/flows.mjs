#!/usr/bin/env node
/**
 * Kiểm TƯƠNG TÁC của prototype v2 (HYP-416) — phần `check.sh` không đo được.
 *
 *   node design/prototype-v2/test/flows.mjs
 *
 * `check.sh` chỉ grep được markup tĩnh. Script này chạy **htmx + Bootstrap thật**
 * (đúng 2 file trong `vendor/`) + `app.js` thật trong một DOM (jsdom), rồi bấm
 * từng nút của 5 luồng và assert trạng thái sau khi swap.
 *
 * Mỗi luồng chạy trên một DOM sạch, nên thứ tự test không ảnh hưởng kết quả.
 * `window.confirm` được stub để chứng minh nó **không bao giờ** được gọi.
 *
 * Exit 0 = tất cả PASS. Exit 1 = có assert sai (in ra luồng + kỳ vọng + thực tế).
 *
 * Cần: `npm i jsdom` (jsdom ≥ 24; repo không có node_modules, đây là dev tool,
 * không nằm trong đường build của sản phẩm và không chạy trong CI của Rust).
 */
import { JSDOM, VirtualConsole } from 'jsdom';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const HTML = readFileSync(resolve(ROOT, 'index.html'), 'utf8');
const WAIT = 250;                       // đủ cho htmx:afterRequest + bootstrap transition

/* ------------------------------------------------------------------ helpers */

/** DOM sạch + htmx/bootstrap/app.js thật. */
async function load() {
  const vc = new VirtualConsole();      // nuốt log của htmx trong lúc test
  const dom = new JSDOM(HTML, {
    url: 'file://' + resolve(ROOT, 'index.html'),
    runScripts: 'dangerously',
    resources: 'usable',
    pretendToBeVisual: true,
    virtualConsole: vc,
  });
  const w = dom.window;
  // Bắt buộc: nếu bất kỳ luồng nào gọi confirm(), cờ này bật lên và test fail.
  w.__confirmCalls = [];
  w.confirm = (msg) => { w.__confirmCalls.push(msg); return true; };
  await new Promise((r) => setTimeout(r, 900));     // chờ 3 <script> nạp xong
  if (!w.htmx || !w.bootstrap) throw new Error('htmx/bootstrap chưa nạp — kiểm vendor/');
  return { dom, w, doc: w.document };
}

const requests = (doc) =>
  Number(doc.querySelector('[data-request-log]')?.getAttribute('data-requests') || 0);

const text = (el) => (el ? el.textContent.replace(/\s+/g, ' ').trim() : '');

async function click(el, wait = WAIT) {
  if (!el) throw new Error('phần tử không tồn tại');
  el.click();
  await new Promise((r) => setTimeout(r, wait));
}

/** Bấm "Xác nhận" trong dialog của lib (nếu đang mở) rồi chờ swap. */
async function accept(doc) {
  const dialog = doc.getElementById('confirm-dialog');
  const open = dialog?.classList.contains('show');
  if (open) {
    dialog.querySelector('[data-confirm-accept]').click();
    await new Promise((r) => setTimeout(r, WAIT));
  }
  return open;
}

/* -------------------------------------------------------------------- cases */

const cases = [];
const test = (name, fn) => cases.push({ name, fn });

test('F1 toggle provider: 1 request, aria đảo, focus giữ, không reload', async () => {
  const { w, doc } = await load();
  const before = requests(doc);
  const btn = doc.querySelector('#f1 #provider-toggle-demo');
  const assert = [];
  assert.push(['aria-checked ban đầu = true', btn.getAttribute('aria-checked') === 'true']);
  await click(btn);
  const after = doc.querySelector('#provider-toggle-demo');
  assert.push(['1 request', requests(doc) - before === 1]);
  assert.push(['aria-checked → false', after.getAttribute('aria-checked') === 'false']);
  assert.push(['nhãn Bật → Tắt', text(after) === 'Tắt']);
  assert.push(['focus về đúng nút (data-focus-id)',
    doc.activeElement?.getAttribute('data-focus-id') === 'toggle-demo']);
  assert.push(['flash báo đã tắt',
    text(doc.querySelector('#f1 [data-flash-region]')) === 'Đã tắt provider deepseek.']);
  assert.push(['scroll không nhảy', w.scrollY === 0]);
  assert.push(['0 confirm()', w.__confirmCalls.length === 0]);
  w.close();
  return assert;
});

test('F2 mở dialog: 1 request, nội dung có TRƯỚC rồi dialog mới mở', async () => {
  const { w, doc } = await load();
  const before = requests(doc);
  const dialog = doc.getElementById('demo-dialog');
  const assert = [];
  assert.push(['dialog đóng lúc tải trang', !dialog.classList.contains('show')]);
  assert.push(['0 request khi tải trang', before === 0]);
  assert.push(['không có hx-trigger="load" trong trang',
    doc.querySelectorAll('[hx-trigger="load"]').length === 0]);
  await click(doc.querySelector('[data-focus-id="open-dialog"]'));
  const body = doc.getElementById('demo-dialog-body');
  assert.push(['1 request', requests(doc) - before === 1]);
  assert.push(['nội dung đã swap', body.querySelectorAll('dl,table,form').length > 0]);
  assert.push(['dialog mở sau swap', dialog.classList.contains('show')]);
  assert.push(['URL không đổi', w.location.hash === '']);
  w.close();
  return assert;
});

test('F3 thêm/xoá key: 2 request, xoá qua modal lib, không POST trước khi xác nhận', async () => {
  const { w, doc } = await load();
  const assert = [];
  const rows = () => doc.querySelectorAll('#key-pool-demo tbody tr').length;
  assert.push(['pool ban đầu 2 key', rows() === 2]);
  const before = requests(doc);

  doc.querySelector('#key-pool-demo form button[type=submit]').click();
  await new Promise((r) => setTimeout(r, WAIT));
  assert.push(['thêm key: 1 request', requests(doc) - before === 1]);
  assert.push(['pool 2 → 3 key', rows() === 3]);

  const mid = requests(doc);
  await click(doc.querySelector('#key-pool-demo button[data-confirm]'));
  const opened = doc.getElementById('confirm-dialog').classList.contains('show');
  assert.push(['modal xác nhận của lib hiện', opened]);
  assert.push(['chưa POST trước khi xác nhận', requests(doc) === mid]);

  await accept(doc);
  assert.push(['xoá: 1 request', requests(doc) - mid === 1]);
  // 3 → 2, not 3 → 1: archiving "personal" must remove exactly that row. The
  // first canned fragment answered with a fixed 1-row table and silently threw
  // away the key added a moment earlier — this assert is what caught it.
  assert.push(['pool 3 → 2 key (chỉ xoá đúng hàng vừa bấm)', rows() === 2]);
  assert.push(['hàng còn lại là "team" + key #3',
    /team/.test(text(doc.querySelector('#key-pool-demo tbody'))) &&
    /key #3/.test(text(doc.querySelector('#key-pool-demo tbody')))]);
  assert.push(['"personal" đã biến mất',
    !/personal/.test(text(doc.querySelector('#key-pool-demo tbody')))]);
  assert.push(['dialog provider vẫn mở (không mở lại)',
    requests(doc) - before === 2]);
  assert.push(['0 confirm()', w.__confirmCalls.length === 0]);
  w.close();
  return assert;
});

test('F4 rotate/revoke key: modal xác nhận, 1 request, secret hiện một lần', async () => {
  const { w, doc } = await load();
  const assert = [];
  const row = () => doc.getElementById('key-row-demo');
  assert.push(['hàng key có 2 nút', row().querySelectorAll('button').length === 2]);

  let before = requests(doc);
  await click(row().querySelector('button[data-confirm]'));
  assert.push(['rotate: modal xác nhận hiện',
    doc.getElementById('confirm-dialog').classList.contains('show')]);
  assert.push(['rotate: chưa POST trước khi xác nhận', requests(doc) === before]);
  await accept(doc);
  assert.push(['rotate: 1 request', requests(doc) - before === 1]);
  assert.push(['rotate: secret mới hiện đúng một lần',
    /chỉ hiện một lần/i.test(text(row()))]);
  assert.push(['rotate: flash trong khối F4',
    /rotate/i.test(text(doc.querySelector('[data-flow="F4-rotate-revoke-key"] [data-flash-region]')))]);

  before = requests(doc);
  await click(row().querySelector('button.btn-outline-danger'));
  const opened = doc.getElementById('confirm-dialog').classList.contains('show');
  await accept(doc);
  assert.push(['revoke: modal xác nhận hiện', opened]);
  assert.push(['revoke: 1 request', requests(doc) - before === 1]);
  assert.push(['revoke: badge → đã thu hồi', /đã thu hồi/.test(text(row()))]);
  assert.push(['revoke: nút Thu hồi biến mất', row().querySelectorAll('button').length === 1]);
  assert.push(['0 confirm()', w.__confirmCalls.length === 0]);
  w.close();
  return assert;
});

test('F5 archive alias: 1 request, hàng biến mất, flash xanh', async () => {
  const { w, doc } = await load();
  const assert = [];
  const rows = () => doc.querySelectorAll('#alias-table-demo tbody tr').length;
  assert.push(['bảng ban đầu 2 hàng', rows() === 2]);
  const before = requests(doc);
  await click(doc.querySelector('#alias-table-demo button[data-confirm]'));
  const opened = doc.getElementById('confirm-dialog').classList.contains('show');
  await accept(doc);
  assert.push(['modal xác nhận hiện', opened]);
  assert.push(['1 request', requests(doc) - before === 1]);
  assert.push(['bảng 2 → 1 hàng', rows() === 1]);
  assert.push(['flash "đã archive alias ds-flash"',
    /đã archive alias ds-flash/i.test(
      text(doc.querySelector('[data-flow="F5-archive-alias"] [data-flash-region]')))]);
  assert.push(['0 confirm()', w.__confirmCalls.length === 0]);
  w.close();
  return assert;
});

/* --------------------------------------------------------------------- run */

let failed = 0;
let checks = 0;
for (const c of cases) {
  let assert = [];
  try {
    assert = await c.fn();
  } catch (err) {
    failed += 1;
    console.log(`\n  FAIL ${c.name}\n       lỗi khi chạy: ${err.message}`);
    continue;
  }
  const bad = assert.filter(([, ok]) => !ok);
  checks += assert.length;
  if (bad.length === 0) {
    console.log(`  ok   ${c.name}  (${assert.length} assert)`);
  } else {
    failed += 1;
    console.log(`\n  FAIL ${c.name}`);
    for (const [what] of bad) console.log(`       ✗ ${what}`);
  }
}

console.log(`\n${cases.length} luồng · ${checks} assert · ${failed === 0 ? 'TẤT CẢ PASS' : failed + ' luồng FAIL'}`);
process.exit(failed === 0 ? 0 : 1);
