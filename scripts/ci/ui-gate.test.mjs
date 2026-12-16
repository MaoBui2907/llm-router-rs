// Tests for `scripts/ci/ui-gate.mjs` — one test per rule, each proving the rule
// **fires** when the tree is wrong and stays quiet when it is right.
//
//   node --test scripts/ci/ui-gate.test.mjs
//
// Every test runs against a throwaway fixture tree, never against the real repo:
// a rule that only ever sees a clean tree is indistinguishable from a rule that
// does nothing. The fixture is the smallest tree that satisfies all 10 rules;
// each test breaks exactly one thing and asserts the matching rule reports it.

import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { spawnSync } from 'node:child_process';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { HOOK_CLASSES, LEGACY_UNSTYLED, RULES, THEME_CSS_LINE_BUDGET, runGate } from './ui-gate.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const roots = [];

function write(root, file, body) {
  const full = join(root, file);
  mkdirSync(dirname(full), { recursive: true });
  writeFileSync(full, body);
  return full;
}

const BASE_HTML = `<!doctype html>
<html><head>
  <link rel="stylesheet" href="/static/vendor/bootstrap.min.css">
  <link rel="stylesheet" href="/static/theme.css">
</head><body>
  <div class="{% block container_class %}container{% endblock %}">{% block content %}{% endblock %}</div>
  <script src="/static/htmx.min.js" defer></script>
  <script src="/static/vendor/bootstrap.bundle.min.js" defer></script>
  <script src="/static/app.js" defer></script>
</body></html>
`;

/** Minimal tree that passes every rule. */
function fixture() {
  const root = mkdtempSync(join(tmpdir(), 'ui-gate-'));
  roots.push(root);

  write(root, 'src/templates/base.html', BASE_HTML);
  write(
    root,
    'src/templates/dashboard.html',
    '{% extends "base.html" %}{% block content %}<div class="card"></div>{% endblock %}',
  );

  // Legacy screens still on the old class names: they exist and are listed, which
  // is all `legacy-list-is-real` asks. Their classes are not resolved yet.
  for (const file of LEGACY_UNSTYLED) write(root, file, '<div class="card"></div>\n');

  // The catalogue the stage-3 rule reads (AC-4): the three layout guarantees.
  write(
    root,
    'src/templates/providers/models.html',
    '<div class="table-responsive"><table class="table">' +
      '<tr><td class="text-break">vendor/model:free</td>' +
      '<td class="d-none d-md-table-cell">1</td></tr></table></div>\n',
  );

  write(root, 'src/static/theme.css', ':root {\n  --bs-body-bg: #fff;\n}\n');
  write(root, 'src/static/app.js', 'export {};\n');
  write(root, 'src/static/htmx.min.js', 'var htmx = 1;\n');
  write(
    root,
    'src/static/vendor/bootstrap.min.css',
    '.container { width: 100%; }\n.card { }\n.table { }\n.table-responsive { }\n' +
      '.text-break { }\n.d-none { }\n.d-md-table-cell { }\n',
  );
  write(root, 'src/static/vendor/bootstrap.bundle.min.js', '/*! Bootstrap v5.3.3 — MIT */\n');

  // README pins the three vendored files by hash; produced the same way the real
  // README is, so the fixture exercises the real comparison.
  const hash = (file) => createHash('sha256').update(readFileSync(join(root, file))).digest('hex');
  write(
    root,
    'src/static/vendor/README.md',
    [
      '# fixture',
      '',
      '```',
      `${hash('src/static/vendor/bootstrap.min.css')}  bootstrap.min.css`,
      `${hash('src/static/vendor/bootstrap.bundle.min.js')}  bootstrap.bundle.min.js`,
      `${hash('src/static/htmx.min.js')}  ../htmx.min.js`,
      '```',
      '',
    ].join('\n'),
  );

  // The class rule shells out to the real script; give the fixture a copy —
  // plus `ui-config.mjs`, which `class-rules.mjs` imports for its defaults
  // (HYP-420 fix round: the defaults now come from the shared config).
  mkdirSync(join(root, 'scripts/ci'), { recursive: true });
  cpSync(join(HERE, 'class-rules.mjs'), join(root, 'scripts/ci/class-rules.mjs'));
  cpSync(join(HERE, 'ui-config.mjs'), join(root, 'scripts/ci/ui-config.mjs'));

  return root;
}

after(() => {
  for (const root of roots) rmSync(root, { recursive: true, force: true });
});

const failing = (result) => result.errors.map((error) => error.rule);

test('fixture sạch: mọi rule pass', () => {
  const result = runGate(fixture());
  assert.deepEqual(result.errors, []);
  assert.equal(result.ok, true);
  assert.equal(result.checks, RULES.length);
  assert.equal(result.checks, 11);
});

test('inline handler trong template đã migrate → no-inline-handlers', () => {
  const root = fixture();
  write(root, 'src/templates/dashboard.html', '<button onclick="boom()">x</button>\n');
  assert.ok(failing(runGate(root)).includes('no-inline-handlers'));
});

test('inline style= bị chặn', () => {
  const root = fixture();
  write(root, 'src/templates/dashboard.html', '<div style="color:red">x</div>\n');
  assert.ok(failing(runGate(root)).includes('no-inline-handlers'));
});

// The rebuild's whole point is that the behaviour moved out of the markup, so a
// legacy screen may not keep *any* handler either — there is no budget to grow
// into any more (HYP-417 removed the 11 that `LEGACY_INLINE_HANDLERS` counted).
test('màn legacy cũng không được có handler → no-inline-handlers', () => {
  const root = fixture();
  const file = [...LEGACY_UNSTYLED][0];
  write(root, file, '<button onclick="go()">x</button>\n');
  assert.ok(failing(runGate(root)).includes('no-inline-handlers'));
});

test('danh sách legacy trỏ vào file không tồn tại → legacy-list-is-real', () => {
  const root = fixture();
  const file = [...LEGACY_UNSTYLED][0];
  rmSync(join(root, file));
  assert.ok(failing(runGate(root)).includes('legacy-list-is-real'));
});

test('app.css quay lại → no-legacy-stylesheet', () => {
  const root = fixture();
  write(root, 'src/static/app.css', '.card { display: flex; }\n');
  assert.ok(failing(runGate(root)).includes('no-legacy-stylesheet'));
});

test('theme.css có selector ngoài :root → theme-css-is-tokens', () => {
  const root = fixture();
  write(root, 'src/static/theme.css', ':root { --bs-body-bg: #fff; }\n.btn { color: red; }\n');
  assert.ok(failing(runGate(root)).includes('theme-css-is-tokens'));
});

test('theme.css: ngoại lệ dialog đã ghi tên (HYP-444) không bị chặn', () => {
  const root = fixture();
  write(
    root,
    'src/static/theme.css',
    ':root { --bs-body-bg: #fff; }\ndialog.provider-dialog { padding: 0; }\n',
  );
  assert.ok(!failing(runGate(root)).includes('theme-css-is-tokens'));
});

test('theme.css: selector mới ngoài danh sách ngoại lệ vẫn bị chặn', () => {
  const root = fixture();
  write(
    root,
    'src/static/theme.css',
    ':root { --bs-body-bg: #fff; }\n.provider-card { padding: 0; }\n',
  );
  assert.ok(failing(runGate(root)).includes('theme-css-is-tokens'));
});

// HYP-453: Bootstrap compiles the focus ring and checked state as literals, so
// the CTO allowed four form selectors (the fourth is the checkbox/radio focus
// ring, which `:checked` alone did not cover). They must pass; a fifth must fail.
test('theme.css: 4 selector form đã ghi tên (HYP-453) không bị chặn', () => {
  const root = fixture();
  write(
    root,
    'src/static/theme.css',
    ':root { --bs-body-bg: #fff; }\n' +
      '.form-control:focus,\n.form-select:focus { border-color: var(--bs-primary); }\n' +
      '.form-check-input:checked { background-color: var(--bs-primary); }\n' +
      '.form-check-input:focus { border-color: var(--bs-primary); }\n',
  );
  assert.ok(!failing(runGate(root)).includes('theme-css-is-tokens'));
});

test('theme.css: selector .btn-dark đã ghi tên (HYP-479) không bị chặn', () => {
  const root = fixture();
  write(
    root,
    'src/static/theme.css',
    ':root { --bs-body-bg: #161a20; }\n' +
      '.btn-dark { --bs-btn-bg: var(--bs-primary); --bs-btn-color: var(--lr-on-primary); }\n',
  );
  assert.ok(!failing(runGate(root)).includes('theme-css-is-tokens'));
});

test('theme.css: selector .btn-outline-secondary / .btn-outline-danger đã ghi tên (HYP-479) không bị chặn', () => {
  const root = fixture();
  write(
    root,
    'src/static/theme.css',
    ':root { --bs-body-bg: #161a20; }\n' +
      '.btn-outline-secondary { --bs-btn-color: var(--lr-outline-color); }\n' +
      '.btn-outline-danger { --bs-btn-color: var(--lr-danger-outline-color); }\n',
  );
  assert.ok(!failing(runGate(root)).includes('theme-css-is-tokens'));
});

test('ngân sách dòng theme.css của HYP-479 là 270', () => {
  assert.equal(THEME_CSS_LINE_BUDGET, 270);
});

test('theme.css: selector form thứ năm vẫn bị chặn', () => {
  const root = fixture();
  write(
    root,
    'src/static/theme.css',
    ':root { --bs-body-bg: #fff; }\n.form-check-input:hover { outline: 0; }\n',
  );
  assert.ok(failing(runGate(root)).includes('theme-css-is-tokens'));
});

test('theme.css dùng !important → theme-css-is-tokens', () => {
  const root = fixture();
  write(root, 'src/static/theme.css', ':root { --bs-body-bg: #fff !important; }\n');
  assert.ok(failing(runGate(root)).includes('theme-css-is-tokens'));
});

test('theme.css vượt ngân sách dòng → theme-css-is-tokens', () => {
  const root = fixture();
  const filler = `:root {\n${'  /* pad */\n'.repeat(THEME_CSS_LINE_BUDGET)}\n}\n`;
  write(root, 'src/static/theme.css', filler);
  assert.ok(failing(runGate(root)).includes('theme-css-is-tokens'));
});

test('stylesheet tự viết mới → no-new-stylesheet', () => {
  const root = fixture();
  write(root, 'src/static/extra.css', '.x { }\n');
  assert.ok(failing(runGate(root)).includes('no-new-stylesheet'));
});

test('asset trỏ ra ngoài origin → no-off-origin-assets', () => {
  const root = fixture();
  write(
    root,
    'src/templates/base.html',
    BASE_HTML.replace('/static/theme.css', 'https://cdn.example/theme.css'),
  );
  assert.ok(failing(runGate(root)).includes('no-off-origin-assets'));
});

test('file vendor bị sửa tay → vendored-bytes-pinned', () => {
  const root = fixture();
  write(
    root,
    'src/static/vendor/bootstrap.min.css',
    '.container { width: 100%; }\n.card { color: red; }\n',
  );
  assert.ok(failing(runGate(root)).includes('vendored-bytes-pinned'));
});

test('file vendor chưa pin hash → vendored-bytes-pinned', () => {
  const root = fixture();
  const readme = join(root, 'src/static/vendor/README.md');
  const lines = readFileSync(readme, 'utf8').split('\n');
  writeFileSync(
    readme,
    lines.filter((line) => !line.includes('bootstrap.bundle.min.js')).join('\n'),
  );
  assert.ok(failing(runGate(root)).includes('vendored-bytes-pinned'));
});

test('còn mock extension của prototype → no-prototype-mock', () => {
  const root = fixture();
  write(root, 'src/templates/dashboard.html', '<div hx-ext="mock"></div>\n');
  assert.ok(failing(runGate(root)).includes('no-prototype-mock'));
});

test('sai thứ tự load asset → asset-load-order', () => {
  const root = fixture();
  write(
    root,
    'src/templates/base.html',
    BASE_HTML.replace(
      '  <link rel="stylesheet" href="/static/vendor/bootstrap.min.css">\n  <link rel="stylesheet" href="/static/theme.css">',
      '  <link rel="stylesheet" href="/static/theme.css">\n  <link rel="stylesheet" href="/static/vendor/bootstrap.min.css">',
    ),
  );
  assert.ok(failing(runGate(root)).includes('asset-load-order'));
});

test('class không có rule ở Bootstrap/theme.css → classes-have-rules', () => {
  const root = fixture();
  write(root, 'src/templates/dashboard.html', '<div class="card khong-ton-tai"></div>\n');
  assert.ok(failing(runGate(root)).includes('classes-have-rules'));
});

test('class hook (contract, không styling) được miễn — nhưng chỉ đúng bộ đó', () => {
  const root = fixture();
  // The card hooks are how tests slice the grid; they have no rule by design.
  write(
    root,
    'src/templates/dashboard.html',
    '<ul class="provider-grid"><li class="provider-card is-off">x</li></ul>\n',
  );
  assert.ok(!failing(runGate(root)).includes('classes-have-rules'));
  assert.ok(HOOK_CLASSES.has('is-off'));
  // …and the exemption is the closed set: `is-archived` is not on it.
  write(root, 'src/templates/dashboard.html', '<li class="is-archived">x</li>\n');
  assert.ok(failing(runGate(root)).includes('classes-have-rules'));
});

test('catalogue mất table-responsive → catalogue-layout-pinned', () => {
  const root = fixture();
  write(
    root,
    'src/templates/providers/models.html',
    '<table><tr><td class="text-break">m</td><td class="d-md-table-cell">1</td></tr></table>\n',
  );
  assert.ok(failing(runGate(root)).includes('catalogue-layout-pinned'));
});

test('ô model không wrap → catalogue-layout-pinned', () => {
  const root = fixture();
  write(
    root,
    'src/templates/providers/models.html',
    '<div class="table-responsive"><table><tr><td class="text-nowrap">vendor/model:free</td>' +
      '<td class="d-md-table-cell">1</td></tr></table></div>\n',
  );
  assert.ok(failing(runGate(root)).includes('catalogue-layout-pinned'));
});

test('mốc stack 767px bị bỏ hoặc thay bằng @media → catalogue-layout-pinned', () => {
  const root = fixture();
  write(
    root,
    'src/templates/providers/models.html',
    '<div class="table-responsive"><table><tr><td class="text-break">m</td></tr></table></div>' +
      '<style>@media (max-width: 767px) { td { display: none; } }</style>\n',
  );
  assert.ok(failing(runGate(root)).includes('catalogue-layout-pinned'));
});

test('CLI: exit 0 khi sạch, exit 1 khi vi phạm', () => {
  const script = join(HERE, 'ui-gate.mjs');
  const clean = spawnSync(process.execPath, [script, '--root', fixture()], { encoding: 'utf8' });
  assert.equal(clean.status, 0, clean.stdout + clean.stderr);

  const dirty = fixture();
  write(dirty, 'src/static/extra.css', '.x { }\n');
  const broken = spawnSync(process.execPath, [script, '--root', dirty], { encoding: 'utf8' });
  assert.equal(broken.status, 1);
  assert.match(broken.stdout, /FAIL no-new-stylesheet/);
});
