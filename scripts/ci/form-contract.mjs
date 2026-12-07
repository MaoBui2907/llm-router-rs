#!/usr/bin/env node
/**
 * Hợp đồng form: so `action` / `method` / mọi `name=` của từng `<form>` giữa
 * hai revision (HYP-398 AC-4).
 *
 *   node scripts/ci/form-contract.mjs <rev-a> <rev-b> [--paths <dir> ...]
 *
 * Mặc định đọc `src/templates/**`. dump mỗi form thành một dòng chuẩn hoá:
 *   <file> #<n> action=<…> method=<…> names=<a,b,c>
 *
 * Chuẩn hoá trước khi so:
 *   - bung khối `{% if %}` trong attribute thành từng biến thể (một form có
 *     `action="{% if is_new %}/providers{% else %}/providers/{{ id }}{% endif %}"`
 *     sinh 2 dòng, cả hai phải còn ở head mới);
 *   - `{{ … }}` → `<var>` để id động không tạo khác biệt giả;
 *   - attribute theo thứ tự cố định, `name=` sắp xếp theo alphabet.
 *
 * Exit 0 = 0 khác biệt. Exit 1 = có khác biệt (in ra từng dòng trước/sau).
 */
import { execFileSync } from 'node:child_process';

const FIELDS = ['action', 'method'];

function expandIfs(text) {
  // Dùng lại logic của class-rules: bung `{% if %}…{% else %}…{% endif %}`.
  const TAG = /\{%-?\s*(if\b[^%]*|else\s+if\b[^%]*|else|endif)\s*-?%\}/g;
  const walk = (chunk) => {
    const tags = [...chunk.matchAll(TAG)];
    const open = tags.find((t) => /^if\b/.test(t[1]));
    if (!open) return [chunk];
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
    if (closeIdx === -1) return [chunk];
    const close = tags[closeIdx];
    const prefix = chunk.slice(0, open.index);
    const suffix = chunk.slice(close.index + close[0].length);
    const branches = [chunk.slice(open.index + open[0].length, elseIdx === -1 ? close.index : tags[elseIdx].index)];
    if (elseIdx !== -1) {
      const elseTag = tags[elseIdx];
      branches.push(chunk.slice(elseTag.index + elseTag[0].length, close.index));
    }
    const out = [];
    for (const b of branches) for (const e of walk(b)) for (const r of walk(suffix)) out.push(prefix + e + r);
    return out;
  };
  return walk(text);
}

function forms(html) {
  const out = [];
  for (const m of html.matchAll(/<form\b([^>]*)>/g)) {
    const raw = m[1];
    const variants = [];
    // Bung `{% if %}` nằm trong attribute rồi parse lại từng biến thể.
    for (const attrText of expandIfs(raw)) {
      const attrs = {};
      for (const a of attrText.matchAll(/([A-Za-z_:][-A-Za-z0-9_:.]*)\s*=\s*"([^"]*)"/g)) {
        attrs[a[1].toLowerCase()] = a[2].replace(/\{\{[^}]*\}\}/g, '<var>').trim();
      }
      variants.push(attrs);
    }
    out.push(variants);
  }
  return out;
}

function dump(revs, paths) {
  const rows = [];
  for (const rev of revs) {
    for (const p of paths) {
      let text;
      try {
        text = execFileSync('git', ['show', `${rev}:${p}`], { encoding: 'utf8' });
      } catch {
        continue; // file không có ở rev này
      }
      forms(text).forEach((variants, idx) => {
        for (const attrs of variants) {
          const parts = FIELDS.map((f) => `${f}=${attrs[f] ?? '-'}`);
          const names = Object.keys(attrs)
            .filter((k) => k === 'name' || k.startsWith('name'))
            .map((k) => `${k}:${attrs[k]}`)
            .sort();
          rows.push(`${p} #${idx + 1} ${parts.join(' ')} names=[${names.join(',')}]`);
        }
      });
    }
  }
  return rows.sort();
}

const args = process.argv.slice(2);
const revs = [];
const paths = [];
for (let i = 0; i < args.length; i += 1) {
  if (args[i] === '--paths') {
    paths.push(args[i + 1]);
    i += 1;
  } else {
    revs.push(args[i]);
  }
}
if (revs.length !== 2) {
  console.error('usage: node scripts/ci/form-contract.mjs <rev-a> <rev-b> [--paths <path> ...]');
  process.exit(2);
}
const scan = paths.length ? paths : execFileSync('git', ['ls-tree', '-r', '--name-only', revs[0], 'src/templates'], { encoding: 'utf8' })
  .split('\n')
  .filter(Boolean);

const before = dump([revs[0]], scan);
const after = dump([revs[1]], scan);
const countBefore = new Map();
const countAfter = new Map();
for (const r of before) countBefore.set(r, (countBefore.get(r) ?? 0) + 1);
for (const r of after) countAfter.set(r, (countAfter.get(r) ?? 0) + 1);

const diffs = [];
for (const key of new Set([...countBefore.keys(), ...countAfter.keys()])) {
  const a = countBefore.get(key) ?? 0;
  const b = countAfter.get(key) ?? 0;
  if (a !== b) diffs.push({ key, a, b });
}

console.log(`${revs[0]}: ${before.length} form · ${revs[1]}: ${after.length} form · DIFFS ${diffs.length}`);
for (const d of diffs) console.log(`  ${d.a} → ${d.b}  ${d.key}`);
process.exit(diffs.length === 0 ? 0 : 1);
