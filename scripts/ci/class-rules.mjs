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

/** Bung `{% if %}…{% else %}…{% endif %}` (lồng nhau) thành mọi biến thể. */
function expandIfs(text) {
  const tags = [...text.matchAll(TAG)];
  const open = tags.find((t) => /^if\b/.test(t[1]));
  if (!open) return [text];

  // Tìm `{% endif %}` khớp với `if` này, đếm độ sâu theo tag.
  let depth = 0;
  let closeIdx = -1;
  let elseIdx = -1;
  for (let i = tags.indexOf(open); i < tags.length; i += 1) {
    const kind = tags[i][1];
    if (/^if\b/.test(kind)) depth += 1;
    else if (kind === 'endif') {
      depth -= 1;
      if (depth === 0) {
        closeIdx = i;
        break;
      }
    } else if (kind === 'else' && depth === 1) elseIdx = i;
  }
  if (closeIdx === -1) return [text];

  const close = tags[closeIdx];
  const prefix = text.slice(0, open.index);
  const suffix = text.slice(close.index + close[0].length);
  const thenStart = open.index + open[0].length;

  // Nhánh then: từ sau `{% if %}` tới `{% else %}` (hoặc `{% endif %}`).
  const thenEnd = elseIdx === -1 ? close.index : tags[elseIdx].index;
  const thenPart = text.slice(thenStart, thenEnd);
  // Nhánh else: từ sau `{% else %}` tới `{% endif %}`. `else if` coi như then.
  const branches = [thenPart];
  if (elseIdx !== -1) {
    const elseTag = tags[elseIdx];
    branches.push(text.slice(elseTag.index + elseTag[0].length, close.index));
  }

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
  for (const m of source.matchAll(/class="([^"]*)"/g)) {
    for (const variant of expandIfs(m[1])) {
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
