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
 *   - bung `{% if %}` trong **thân** form để field chỉ có ở một nhánh (ví dụ
 *     input `delta` của nút ↑/↓ trong key pool) vẫn được tính;
 *   - `{{ … }}` → `<var>` để id động không tạo khác biệt giả;
 *   - attribute theo thứ tự cố định, `name=` sắp xếp theo alphabet.
 *
 * `name=` được đọc từ **thân** form (`input` / `select` / `textarea` / `button`),
 * không phải từ thẻ `<form>`: trong toàn bộ `src/templates` không thẻ `<form>`
 * nào có attribute `name=`, nên đọc thẻ mở sẽ khiến `names=[]` luôn rỗng và phép
 * so thành vô nghĩa (đúng lỗi CTO bắt ở B2).
 *
 * Exit 0 = 0 khác biệt. Exit 1 = có khác biệt (in ra từng dòng trước/sau).
 */
import { execFileSync } from 'node:child_process';

const FIELDS = ['action', 'method'];
const CONTROLS = /<(input|select|textarea|button)\b([^>]*)>/g;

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
  // Lấy cả thân form; body có thể lồng `{% if %}` nhưng form thì không lồng nhau
  // (đã kiểm 12 file template: depth luôn về 0, không form nào nằm trong form).
  for (const m of html.matchAll(/<form\b([^>]*)>([\s\S]*?)<\/form>/g)) {
    const rawHead = m[1];
    const body = m[2];
    // Field của form = **hợp** các field trong mọi nhánh `{% if %}` của body.
    // Bóc tag template thay vì bung nhánh: `settings/form.html` có 9 khối if
    // lồng nhau, bung nhánh sẽ nổ 2^9 dòng giả. Hợp vẫn bắt được mọi thay đổi
    // thật: đổi tên, thêm, hoặc bỏ một field ở bất kỳ nhánh nào đều đổi tập.
    const flatBody = body.replace(/\{%[\s\S]*?%\}/g, '');
    const names = [];
    for (const c of flatBody.matchAll(CONTROLS)) {
      const attrs = parseAttrs(c[2]);
      // `name="{{ … }}"` vẫn ghi nhận dạng <var>, để đổi tên field là lộ ngay.
      if ('name' in attrs && attrs.name !== '') names.push(`${c[1].toLowerCase()}:${attrs.name}`);
    }
    // Bung `{% if %}` nằm trong attribute rồi parse lại từng biến thể.
    for (const attrText of expandIfs(rawHead)) {
      const attrs = parseAttrs(attrText);
      const parts = FIELDS.map((f) => `${f}=${attrs[f] ?? '-'}`);
      out.push(`${parts.join(' ')} names=[${names.sort().join(',')}]`);
    }
  }
  return out;
}

function parseAttrs(text) {
  const attrs = {};
  for (const a of text.matchAll(/([A-Za-z_:][-A-Za-z0-9_:.]*)\s*=\s*"([^"]*)"/g)) {
    attrs[a[1].toLowerCase()] = a[2].replace(/\{\{[^}]*\}\}/g, '<var>').trim();
  }
  return attrs;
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
      forms(text).forEach((row, idx) => {
        rows.push(`${p} #${idx + 1} ${row}`);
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
