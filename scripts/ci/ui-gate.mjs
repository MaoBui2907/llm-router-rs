#!/usr/bin/env node
// ui-gate.mjs — static contract for the component-library UI (`docs/ui-v2.md`).
//
// The prototype (HYP-416) is the source of truth for *markup*; this gate is what
// keeps the real build from drifting back into the hand-written-CSS design the
// rebuild replaced. Every rule below is a claim the issue's AC-1 makes, and each
// one is cheap: no browser, no network, no build.
//
//   node scripts/ci/ui-gate.mjs [--root <dir>]
//
// Exit 0 = every rule holds. Exit 1 = at least one violation, printed with the
// file and the reason. Exit 2 = bad invocation.
//
// `LEGACY_UNSTYLED` is the only place the old design is still tolerated, and only
// for the **class** rule: those screens have not been rebuilt yet (stage 3 is
// providers, stage 4 is keys/models/usage), so their custom class names have no
// stylesheet to resolve against. They may not gain an inline handler, and each
// one must leave this list — and get its classes checked — in the stage that
// rebuilds it.

import { createHash } from 'node:crypto';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { join, relative } from 'node:path';
import { pathToFileURL } from 'node:url';

import { DEFAULT_CSS, HOOK_CLASSES, LEGACY_UNSTYLED } from './ui-config.mjs';

/**
 * Screens stages 3–4 rebuild. Their classes are checked once they migrate.
 * Re-exported (not redefined) so `ui-gate.test.mjs` and `class-rules.mjs` read
 * the same set — see `ui-config.mjs` for why one copy is the point.
 */
export { HOOK_CLASSES, LEGACY_UNSTYLED };

/**
 * `theme.css` is tokens only — a file that stays readable in one screen.
 * 150 → 175 in HYP-453 (three form-control selectors); 175 → 185 in the same
 * issue when the CTO approved the checkbox/radio focus ring as a fourth;
 * 185 → 270 in HYP-479 for the dark-by-default token palette and the named
 * button exceptions. The next widening needs a new decision.
 */
export const THEME_CSS_LINE_BUDGET = 270;

/**
 * The named exceptions to "`theme.css` is `:root` only". Anything not listed
 * here is still a violation — a new selector must be added to this list on
 * purpose, with the reason written down.
 *
 * HYP-444: a native `<dialog>` has no width rule and UA padding/border, so the
 * shell of both `/providers` dialogs needs blocks of its own.
 * HYP-453: Bootstrap compiles the form focus ring and the checked state as
 * literals (`#86b7fe`, `rgba(13,110,253,.25)`, `#0d6efd`), so no `:root` token
 * reaches them. These four blocks read tokens only — the fourth is the
 * checkbox/radio focus ring, which `:checked` alone did not cover.
 * HYP-454: `table[data-usage-table]` opts the `/usage` log table out of scroll
 * anchoring, without which the lazy-load sentinel re-fires by itself and one
 * scroll loads the whole history.
 * HYP-479: button exceptions. Bootstrap compiles `.btn-dark` as literal
 * `#212529`, and the two outline modifiers used by the templates
 * (`.btn-outline-secondary` `#6c757d`, `.btn-outline-danger` `#dc3545`), so no
 * `:root` token reaches them and in the dark default they sank below 4.5:1
 * (the probe measured 3.49–4.03:1). The blocks read tokens only; no literal
 * colour, no `!important`. A new selector needs a new decision.
 */
export const THEME_CSS_ALLOWED_SELECTORS = new Set([
  'dialog.provider-dialog',
  'dialog.provider-dialog.modal-shell',
  'dialog.provider-dialog > .modal-dialog',
  '.form-control:focus',
  '.form-select:focus',
  '.form-check-input:checked',
  '.form-check-input:focus',
  'table[data-usage-table]',
  '.btn-dark',
  '.btn-outline-secondary',
  '.btn-outline-danger',
]);

/** The four vendored runtime files, relative to the repo root. */
const VENDORED = [
  'src/static/vendor/bootstrap.min.css',
  'src/static/vendor/bootstrap.bundle.min.js',
  'src/static/htmx.min.js',
];

/** The only scripts/stylesheets we own. */
const OWN_ASSETS = new Set(['theme.css', 'app.js', 'htmx.min.js']);

const HANDLER_RE =
  /\son(?:click|submit|change|input|load|error|keyup|keydown|focus|blur|mouseover|mouseout|reset|select|toggle)\s*=/gi;
const INLINE_STYLE_RE = /\sstyle\s*=\s*["']/i;
const OFF_ORIGIN_ATTR_RE = /(?:href|src)\s*=\s*["'](?:https?:)?\/\//i;
const OFF_ORIGIN_CSS_RE = /(?:url\(\s*['"]?(?:https?:)?\/\/|@import\s+(?:url\(\s*)?['"]?(?:https?:)?\/\/)/i;

function walk(dir) {
  const out = [];
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) out.push(...walk(full));
    else out.push(full);
  }
  return out.sort();
}

const slash = (value) => value.split('\\').join('/');

function templatesOf(root) {
  return walk(join(root, 'src/templates')).map((file) => slash(relative(root, file)));
}

function sha256(file) {
  return createHash('sha256').update(readFileSync(file)).digest('hex');
}

/** Số dòng thật: không đếm hàng rỗng sinh ra từ newline cuối file. */
function countLines(source) {
  const withoutTrailing = source.endsWith('\n') ? source.slice(0, -1) : source;
  return withoutTrailing.split('\n').length;
}

function exists(file) {
  try {
    readFileSync(file);
    return true;
  } catch {
    return false;
  }
}

/**
 * One rule: (root) → array of { detail } violations.
 *
 * Every rule reads only files under `root`, so the test can point it at a
 * fixture tree instead of the real repo (`ui-gate.test.mjs`).
 */
export const RULES = [
  {
    id: 'no-inline-handlers',
    why: 'không có onclick/onsubmit/onchange/style= ở bất kỳ template nào (AC-1)',
    run(root) {
      const errors = [];
      for (const file of templatesOf(root)) {
        const source = readFileSync(join(root, file), 'utf8');
        // `hx-on::…` is htmx's own attribute, not a DOM handler; it is allowed.
        const handlers = [...source.matchAll(HANDLER_RE)].filter(
          (match) => !/hx-on:/i.test(source.slice(Math.max(0, match.index - 6), match.index)),
        );
        if (handlers.length > 0) {
          errors.push({
            file,
            detail: `${handlers.length} inline handler(s) — chuyển sang data-*/hx-* + app.js`,
          });
        }
        if (INLINE_STYLE_RE.test(source)) {
          errors.push({ file, detail: 'inline style="…" — dùng utility class của Bootstrap' });
        }
      }
      return errors;
    },
  },

  {
    id: 'no-legacy-stylesheet',
    why: 'app.css đã bị xoá: chỉ còn Bootstrap + theme.css token (AC-1)',
    run(root) {
      return exists(join(root, 'src/static/app.css'))
        ? [
            {
              file: 'src/static/app.css',
              detail: 'stylesheet tự viết quay lại — component + token thay cho nó',
            },
          ]
        : [];
    },
  },

  {
    id: 'theme-css-is-tokens',
    why: `theme.css chỉ có :root token (+ ngoại lệ có tên trong THEME_CSS_ALLOWED_SELECTORS), 0 !important, ≤${THEME_CSS_LINE_BUDGET} dòng (AC-1)`,
    run(root) {
      const file = 'src/static/theme.css';
      const source = readFileSync(join(root, file), 'utf8');
      const errors = [];
      if (source.includes('!important')) {
        errors.push({ file, detail: 'chứa !important' });
      }
      const lines = countLines(source);
      if (lines > THEME_CSS_LINE_BUDGET) {
        errors.push({ file, detail: `${lines} dòng > ngân sách ${THEME_CSS_LINE_BUDGET}` });
      }
      const stripped = source.replace(/\/\*[\s\S]*?\*\//g, '');
      for (const match of stripped.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
        const selectors = match[1]
          .split(',')
          .map((value) => value.trim())
          .filter(Boolean);
        const bad = selectors.filter(
          (selector) =>
            selector !== ':root' && !THEME_CSS_ALLOWED_SELECTORS.has(selector),
        );
        if (bad.length > 0) {
          errors.push({ file, detail: `selector ngoài :root → ${bad.join(', ')}` });
        }
      }
      if (!stripped.includes(':root')) {
        errors.push({ file, detail: 'không có khối :root' });
      }
      return errors;
    },
  },

  {
    id: 'no-new-stylesheet',
    why: 'không có file CSS/JS tự viết mới ngoài theme.css/app.js (AC-1)',
    run(root) {
      const dir = join(root, 'src/static');
      return readdirSync(dir)
        .filter((name) => {
          const full = join(dir, name);
          if (!statSync(full).isFile()) return false;
          if (!/\.(?:css|js)$/.test(name)) return false;
          return !OWN_ASSETS.has(name);
        })
        .map((name) => ({
          file: `src/static/${name}`,
          detail: 'stylesheet/script tự viết mới — dùng Bootstrap + theme.css + app.js',
        }));
    },
  },

  {
    id: 'no-off-origin-assets',
    why: 'dashboard chạy được không cần mạng: không CDN, không @import từ xa (AC-1)',
    run(root) {
      const errors = [];
      for (const file of templatesOf(root)) {
        if (OFF_ORIGIN_ATTR_RE.test(readFileSync(join(root, file), 'utf8'))) {
          errors.push({ file, detail: 'href/src trỏ ra ngoài origin' });
        }
      }
      for (const file of ['src/static/theme.css', 'src/static/app.js']) {
        if (OFF_ORIGIN_CSS_RE.test(readFileSync(join(root, file), 'utf8'))) {
          errors.push({ file, detail: 'url()/@import trỏ ra ngoài origin' });
        }
      }
      return errors;
    },
  },

  {
    id: 'vendored-bytes-pinned',
    why: 'file vendor đúng byte upstream, hash khớp README (provenance + license)',
    run(root) {
      const errors = [];
      const readme = 'src/static/vendor/README.md';
      const source = readFileSync(join(root, readme), 'utf8');
      const pinned = new Map();
      for (const match of source.matchAll(/^([0-9a-f]{64})\s+(\S+)$/gm)) {
        pinned.set(match[2], match[1]);
      }
      if (pinned.size === 0) {
        errors.push({ file: readme, detail: 'không có khối sha256 để đối chiếu' });
      }
      const base = 'src/static/vendor';
      for (const [name, hash] of pinned) {
        const target = slash(new URL(name, `file:///${base}/`).pathname).replace(/^\//, '');
        if (!exists(join(root, target))) {
          errors.push({ file: target, detail: 'README ghi hash nhưng file không tồn tại' });
          continue;
        }
        const actual = sha256(join(root, target));
        if (actual !== hash) {
          errors.push({ file: target, detail: `sha256 ${actual} ≠ README ${hash}` });
        }
      }
      for (const file of VENDORED) {
        const name = slash(relative(base, file));
        if (!pinned.has(name) && !pinned.has(`../${slash(relative('src/static', file))}`)) {
          errors.push({ file, detail: 'file vendor chưa được pin hash trong README' });
        }
      }
      return errors;
    },
  },

  {
    id: 'no-prototype-mock',
    why: 'mock layer của prototype không được vào bản thật (docs/ui-v2.md §3)',
    run(root) {
      return templatesOf(root)
        .filter((file) => {
          const source = readFileSync(join(root, file), 'utf8');
          return /hx-ext\s*=\s*["']mock["']/.test(source) || /<template[^>]*data-mock/.test(source);
        })
        .map((file) => ({ file, detail: 'còn mock htmx của prototype' }));
    },
  },

  {
    id: 'asset-load-order',
    why: 'base.html load Bootstrap → theme.css; htmx → bundle → app.js',
    run(root) {
      const file = 'src/templates/base.html';
      const source = readFileSync(join(root, file), 'utf8');
      const errors = [];
      const ordered = (needles) => {
        let cursor = -1;
        for (const needle of needles) {
          const at = source.indexOf(needle);
          if (at < 0) {
            errors.push({ file, detail: `thiếu ${needle}` });
          } else if (at < cursor) {
            errors.push({ file, detail: `${needle} sai thứ tự` });
          } else {
            cursor = at;
          }
        }
      };
      ordered(['/static/vendor/bootstrap.min.css', '/static/theme.css']);
      ordered([
        '/static/htmx.min.js',
        '/static/vendor/bootstrap.bundle.min.js',
        '/static/app.js',
      ]);
      return errors;
    },
  },

  {
    id: 'classes-have-rules',
    why: 'mọi class tĩnh trong template đã migrate phải có rule ở Bootstrap (AC-1)',
    run(root) {
      const script = join(root, 'scripts/ci/class-rules.mjs');
      const css = [];
      for (const candidate of DEFAULT_CSS) {
        if (exists(join(root, candidate))) css.push('--css', candidate);
      }
      const templates = templatesOf(root).filter((file) => !LEGACY_UNSTYLED.has(file));
      if (templates.length === 0) return [];
      const allow = ['--allow', [...HOOK_CLASSES].join(',')];
      const result = spawnSync(process.execPath, [script, ...css, ...allow, ...templates], {
        cwd: root,
        encoding: 'utf8',
      });
      if (result.status === 0) return [];
      const output = `${result.stdout ?? ''}${result.stderr ?? ''}`
        .split('\n')
        .filter((line) => /thiếu rule|missing|error/i.test(line))
        .join(' | ');
      return [
        {
          file: 'scripts/ci/class-rules.mjs',
          detail: output || `class-rules.mjs thoát với mã ${result.status}`,
        },
      ];
    },
  },

  {
    id: 'catalogue-layout-pinned',
    why:
      'HYP-418 AC-4: catalogue phải co được dưới min-content (table-responsive), id model dài wrap ' +
      '(text-break trên ô model) và ô phụ ẩn dưới md = 767px (d-md-*), đúng 3 mốc HYP-400 đã mất ' +
      'chỗ bám khi app.css bị xoá',
    run(root) {
      const file = 'src/templates/providers/models.html';
      if (!exists(join(root, file))) return [];
      const source = readFileSync(join(root, file), 'utf8');
      const errors = [];
      // 1. `.table-wrap { overflow:auto }` của HYP-400 → `.table-responsive` của
      //    Bootstrap: ô bảng co được dưới min-content và cuộn ngang thay vì đẩy
      //    cả trang rộng ra.
      if (!/class="[^"]*table-responsive/.test(source)) {
        errors.push({ file, detail: 'thiếu `table-responsive` — bảng không co được dưới min-content' });
      }
      // 2. `white-space: normal` cho `.model-pick` → `text-break` trên ô model, để
      //    `vendor/model:free` wrap thay vì đẩy tràn cột.
      if (!/<td class="text-break">/.test(source)) {
        errors.push({ file, detail: 'ô model thiếu `class="text-break"` — id dài sẽ đẩy tràn cột' });
      }
      if (/<td class="text-break text-nowrap"/.test(source)) {
        errors.push({ file, detail: 'ô model vừa `text-break` vừa `text-nowrap` — wrap bị vô hiệu' });
      }
      // 3. `@media (max-width: 767px)` của HYP-400 → class `d-md-*` (Bootstrap md =
      //    768px, tức ≤767.98px là dưới mốc): mốc stack không được trôi và không
      //    được quay lại bằng media query tự viết.
      if (!/d-md-table-cell/.test(source)) {
        errors.push({ file, detail: 'thiếu `d-md-table-cell` — mốc stack 767px (md) không còn được pin' });
      }
      if (/@media/.test(source)) {
        errors.push({ file, detail: 'media query tự viết quay lại — dùng breakpoint của Bootstrap' });
      }
      return errors;
    },
  },

  {
    id: 'legacy-list-is-real',
    why: 'mỗi màn legacy còn trong danh sách phải thật sự còn (danh sách chỉ được ngắn đi)',
    run(root) {
      return [...LEGACY_UNSTYLED]
        .filter((file) => !exists(join(root, file)))
        .map((file) => ({
          file,
          detail: 'liệt kê là legacy nhưng không còn tồn tại — xoá khỏi danh sách',
        }));
    },
  },
];

/** Run every rule against `root`; returns `{ ok, errors, checks }`. */
export function runGate(root) {
  const errors = [];
  let checks = 0;
  for (const rule of RULES) {
    const found = rule.run(root);
    errors.push(...found.map((error) => ({ rule: rule.id, why: rule.why, ...error })));
    checks += 1;
  }
  return { ok: errors.length === 0, errors, checks };
}

function main(argv) {
  let root = process.cwd();
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === '--root') {
      root = argv[i + 1];
      i += 1;
    } else {
      console.error(`unknown argument: ${argv[i]}`);
      return 2;
    }
  }
  const { ok, errors, checks } = runGate(root);
  console.log(`ui-gate: ${checks} rule · ${errors.length} vi phạm`);
  for (const rule of RULES) {
    const hits = errors.filter((error) => error.rule === rule.id);
    console.log(`${hits.length === 0 ? 'ok  ' : 'FAIL'} ${rule.id} — ${rule.why}`);
    for (const hit of hits) console.log(`       ${hit.file}: ${hit.detail}`);
  }
  return ok ? 0 : 1;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  process.exit(main(process.argv.slice(2)));
}
