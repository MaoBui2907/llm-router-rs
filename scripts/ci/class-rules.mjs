#!/usr/bin/env node
/**
 * Đo `class` dùng trong template ↔ rule có trong stylesheet trang thật sự nạp
 * (HYP-398; default sửa ở fix round HYP-420).
 *
 *   node scripts/ci/class-rules.mjs [--css <file>]... [--allow a,b] [<template> ...]
 *
 * Gọi **trần** (không tham số) là hợp lệ và dùng đúng cấu hình `ui-gate.mjs`
 * dùng: `--css vendor/bootstrap.min.css --css theme.css`, mọi template dưới
 * `src/templates` trừ `LEGACY_UNSTYLED`, và bộ `HOOK_CLASSES` được miễn. Trước
 * đây default là `src/static/app.css` — file stage 2 đã xoá — nên lệnh trần
 * crash exit 2 trong khi gate thật vẫn xanh; default giờ lấy từ `ui-config.mjs`
 * để hai script không thể lệch nhau.
 *
 * Với mỗi template, trích mọi token trong `class="…"`:
 *   - bung các nhánh askama `{% if %}…{% else %}…{% endif %}` bên trong attribute
 *     thành từng biến thể, để class chỉ xuất hiện ở một nhánh vẫn được tính;
 *   - bỏ token chứa `{{ }}` / `{% %}` (class động — không đo được bằng văn bản);
 *   - bỏ token bắt đầu bằng `:` (askama không sinh ra) và các giá trị rỗng.
 *
 * CSS: bóc comment, lấy mọi selector thường (kể cả bên trong `@media`/`@supports`),
 * thu `.tên-class`. So khớp đúng tên, nên `.badge.ok` cho ra cả `badge` và `ok`.
 *
 * Exit 0 = không class nào thiếu rule. Exit 1 = có class thiếu (in danh sách).
 */
import { readFileSync, existsSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';

import { DEFAULT_CSS, HOOK_CLASSES, LEGACY_UNSTYLED, TEMPLATE_DIR } from './ui-config.mjs';

function stripCssComments(css) {
  return css.replace(/\/\*[\s\S]*?\*\//g, '');
}

/** Mọi class name có selector `.x` trong CSS. */
function cssClasses(css) {
  const out = new Set();
  const src = stripCssComments(css);
  // Bỏ at-rule prelude (`@media …{`), giữ selector của rule thường.
  const withoutAtRules = src.replace(/@[a-zA-Z-]+[^{;]*\{/g, '{');
  // Mỗi khối: phần trước `{` của rule thường. Duyệt theo từng `{` để lấy prelude.
  let depth = 0;
  let buf = '';
  for (const ch of withoutAtRules) {
    if (ch === '{') {
      if (depth >= 0) {
        for (const m of buf.matchAll(/\.(-?[A-Za-z_][\w-]*)/g)) out.add(m[1]);
      }
      depth += 1;
      buf = '';
    } else if (ch === '}') {
      depth -= 1;
      buf = '';
    } else {
      buf += ch;
    }
  }
  return out;
}

const TAG = /\{%-?\s*(if\b[^%]*|else\s+if\b[^%]*|else|endif)\s*-?%\}/g;

/**
 * Bung `{% if %}…{% else %}…{% endif %}` (lồng nhau) thành mọi biến thể.
 *
 * Chuỗi `{% else if X %}` được coi là **một ranh giới nhánh mới** (tương đương
 * `{% else %}{% if X %}`), nên một cây `if / else if / else if / else` cho ra 4
 * biến thể chứ không phải 2 — bỏ sót nhánh sẽ khiến class chỉ có trong nhánh
 * `else if` bị coi là "không dùng" (hoặc ngược lại).
 */
function expandIfs(text) {
  const tags = [...text.matchAll(TAG)];
  const open = tags.find((t) => /^if\b/.test(t[1]));
  if (!open) return [text];

  // Tìm `{% endif %}` khớp, đếm độ sâu; ghi lại MỌI ranh giới nhánh ở mức 1.
  let depth = 0;
  let closeIdx = -1;
  const boundaries = [];
  for (let i = tags.indexOf(open); i < tags.length; i += 1) {
    const kind = tags[i][1];
    if (/^if\b/.test(kind)) depth += 1;
    else if (kind === 'endif') {
      depth -= 1;
      if (depth === 0) {
        closeIdx = i;
        break;
      }
    } else if (depth === 1 && (kind === 'else' || /^else\s+if\b/.test(kind))) {
      boundaries.push(i);
    }
  }
  if (closeIdx === -1) return [text];

  const close = tags[closeIdx];
  const prefix = text.slice(0, open.index);
  const suffix = text.slice(close.index + close[0].length);

  // Chia phần giữa `{% if %}` và `{% endif %}` thành từng nhánh tại mỗi ranh giới.
  const branches = [];
  let cursor = open.index + open[0].length;
  for (const b of boundaries) {
    branches.push(text.slice(cursor, tags[b].index));
    cursor = tags[b].index + tags[b][0].length;
  }
  branches.push(text.slice(cursor, close.index));

  const results = [];
  for (const branch of branches) {
    for (const expanded of expandIfs(branch)) {
      for (const rest of expandIfs(suffix)) results.push(prefix + expanded + rest);
    }
  }
  return results;
}

/** Mọi class token (tĩnh) trong một template. */
/**
 * Mọi giá trị `class="…"` trong template, đọc bằng scanner chứ không bằng regex
 * `class="([^"]*)"`.
 *
 * Lý do: một attribute có thể chứa dấu `"` **bên trong** tag askama
 * (`class="alert alert-{% if level == "ok" %}success{% endif %}"`). Regex đơn giản
 * dừng ở dấu `"` đầu tiên trong `{% %}`, rồi tự nhận nhầm phần còn lại thành một
 * `class="…"` mới — đúng lỗi làm gate báo class rác `if`, `kind`, `level`.
 */
function classValues(source) {
  const out = [];
  let i = 0;
  while ((i = source.indexOf('class=', i)) >= 0) {
    let j = i + 'class='.length;
    while (source[j] === ' ') j += 1;
    const quote = source[j];
    if (quote !== '"' && quote !== "'") {
      i = j;
      continue;
    }
    j += 1;
    let value = '';
    while (j < source.length) {
      const ch = source[j];
      if (ch === '{' && (source[j + 1] === '%' || source[j + 1] === '{')) {
        const close = source[j + 1] === '%' ? '%}' : '}}';
        const end = source.indexOf(close, j + 2);
        if (end < 0) break;
        value += source.slice(j, end + 2);
        j = end + 2;
        continue;
      }
      if (ch === quote) break;
      value += ch;
      j += 1;
    }
    out.push(value);
    i = j + 1;
  }
  return out;
}

function templateClasses(source) {
  const out = new Map(); // class -> tổng số lần gặp
  for (const value of classValues(source)) {
    // `{% block x %}…{% endblock %}` trong attribute: giá trị mặc định chính là
    // nội dung khối, nên bỏ hai tag đó và giữ phần giữa.
    const stripped = value.replace(/\{%-?\s*(block\b[^%]*|endblock)\s*-?%\}/g, '');
    for (const variant of expandIfs(stripped)) {
      // Sau khi bung nhánh: xoá mọi phần động còn lại (`{{ kind }}`, `{% block %}`)
      // bằng một sentinel, để token dính phần động bị bỏ — và **không** sinh ra
      // token rác từ chính tên biến bên trong (`kind`, `level`).
      const staticOnly = variant
        .replace(/\{\{[\s\S]*?\}\}/g, '\u0000')
        .replace(/\{%[\s\S]*?%\}/g, '\u0000');
      for (const token of staticOnly.split(/\s+/)) {
        const t = token.trim();
        if (!t) continue;
        if (t.includes('\u0000')) continue;
        if (t.includes('{{') || t.includes('{%') || t.includes('}}') || t.includes('%}')) continue;
        if (!/^-?[A-Za-z_][\w-]*$/.test(t)) continue;
        out.set(t, (out.get(t) ?? 0) + 1);
      }
    }
  }
  return out;
}

const args = process.argv.slice(2);
// Repeatable: a template is checked against every stylesheet the page loads
// (Bootstrap dist + the project's own classes). The union is what a class may
// resolve to. No `--css` at all means "the stylesheets the page really loads"
// (`DEFAULT_CSS`), never the deleted `app.css`.
const cssPaths = [];
const templates = [];
// `--allow a,b,c` — semantic hook classes with no CSS rule by design (the card
// identity/state classes and mount points tests and `app.js` grab). They name
// what an element *is*, never how it looks; `ui-gate.mjs` passes the set, and a
// bare run defaults to the same closed set.
let allowGiven = false;
const allowed = new Set();
for (let i = 0; i < args.length; i += 1) {
  if (args[i] === '--css') {
    cssPaths.push(args[i + 1]);
    i += 1;
  } else if (args[i] === '--allow') {
    allowGiven = true;
    for (const name of (args[i + 1] ?? '').split(',')) if (name) allowed.add(name);
    i += 1;
  } else {
    templates.push(args[i]);
  }
}
if (!allowGiven) for (const name of HOOK_CLASSES) allowed.add(name);

if (cssPaths.length === 0) {
  for (const candidate of DEFAULT_CSS) if (existsSync(candidate)) cssPaths.push(candidate);
}
if (cssPaths.length === 0) {
  console.error(
    `class-rules: không tìm thấy stylesheet nào (${DEFAULT_CSS.join(', ')}) — chạy từ gốc repo?`,
  );
  process.exit(2);
}
for (const cssPath of cssPaths) {
  if (!existsSync(cssPath)) {
    console.error(`class-rules: không đọc được stylesheet ${cssPath}`);
    process.exit(2);
  }
}

if (templates.length === 0) {
  // Bare invocation: every template the gate checks, i.e. all of them except the
  // screens whose class names have no stylesheet to resolve against yet.
  const walk = (dir) => {
    const out = [];
    for (const entry of readdirSync(dir)) {
      const full = join(dir, entry);
      if (statSync(full).isDirectory()) out.push(...walk(full));
      else out.push(full.split('\\').join('/'));
    }
    return out.sort();
  };
  if (existsSync(TEMPLATE_DIR)) {
    for (const file of walk(TEMPLATE_DIR)) {
      if (!LEGACY_UNSTYLED.has(file)) templates.push(file);
    }
  }
}
if (templates.length === 0) {
  console.error('usage: node scripts/ci/class-rules.mjs [--css <file>]... [--allow a,b] <template> [...]');
  process.exit(2);
}

const known = new Set();
for (const cssPath of cssPaths) {
  const classes = cssClasses(readFileSync(cssPath, 'utf8'));
  console.log(`css: ${cssPath} (${classes.size} class có rule)`);
  for (const cls of classes.keys()) known.add(cls);
}
let missingTotal = 0;
for (const file of templates) {
  const classes = templateClasses(readFileSync(file, 'utf8'));
  const missing = [...classes.keys()].filter((c) => !known.has(c) && !allowed.has(c)).sort();
  missingTotal += missing.length;
  console.log(
    `${file}: ${classes.size} class tĩnh · thiếu rule: ${missing.length}` +
      (missing.length ? ` → ${missing.join(', ')}` : ''),
  );
}
console.log(`TỔNG class thiếu rule: ${missingTotal}`);
process.exit(missingTotal === 0 ? 0 : 1);
