#!/usr/bin/env node
/**
 * Đo `class` dùng trong template ↔ rule có trong `src/static/app.css` (HYP-398).
 *
 *   node scripts/ci/class-rules.mjs [--css <file>] <template> [<template> ...]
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
import { readFileSync } from 'node:fs';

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
function templateClasses(source) {
  const out = new Map(); // class -> tổng số lần gặp
  for (const m of source.matchAll(/class="([^']*?|[^"]*)"/g)) {
    // `{% block x %}…{% endblock %}` trong attribute: giá trị mặc định chính là
    // nội dung khối, nên bỏ hai tag đó và giữ phần giữa.
    const stripped = m[1].replace(/\{%-?\s*(block\b[^%]*|endblock)\s*-?%\}/g, '');
    for (const variant of expandIfs(stripped)) {
      for (const token of variant.split(/\s+/)) {
        const t = token.trim();
        if (!t) continue;
        if (t.includes('{{') || t.includes('{%') || t.includes('}}') || t.includes('%}')) continue;
        if (!/^-?[A-Za-z_][\w-]*$/.test(t)) continue;
        out.set(t, (out.get(t) ?? 0) + 1);
      }
    }
  }
  return out;
}

const args = process.argv.slice(2);
let cssPath = 'src/static/app.css';
const templates = [];
for (let i = 0; i < args.length; i += 1) {
  if (args[i] === '--css') {
    cssPath = args[i + 1];
    i += 1;
  } else {
    templates.push(args[i]);
  }
}
if (templates.length === 0) {
  console.error('usage: node scripts/ci/class-rules.mjs [--css <file>] <template> [...]');
  process.exit(2);
}

const known = cssClasses(readFileSync(cssPath, 'utf8'));
let missingTotal = 0;
console.log(`css: ${cssPath} (${known.size} class có rule)`);
for (const file of templates) {
  const classes = templateClasses(readFileSync(file, 'utf8'));
  const missing = [...classes.keys()].filter((c) => !known.has(c)).sort();
  missingTotal += missing.length;
  console.log(
    `${file}: ${classes.size} class tĩnh · thiếu rule: ${missing.length}` +
      (missing.length ? ` → ${missing.join(', ')}` : ''),
  );
}
console.log(`TỔNG class thiếu rule: ${missingTotal}`);
process.exit(missingTotal === 0 ? 0 : 1);
