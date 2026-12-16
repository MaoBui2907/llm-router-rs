#!/usr/bin/env node
/**
 * Browser probe for HYP-479 — dark mode is the admin default.
 *
 *   node scripts/qa/ui-dark-probe.mjs [--base http://127.0.0.1:8099] [--shots out/dark]
 *
 * Env: `ROUTER_BOOTSTRAP_ADMIN_EMAIL` / `ROUTER_BOOTSTRAP_ADMIN_PASSWORD` of a
 * **throwaway** router (fresh DB), and optionally `PLAYWRIGHT_MODULE` (absolute
 * path to an installed `playwright` package) when it is not resolvable from the
 * repo. Dev-only, exactly like the other `scripts/qa/ui-*.mjs` probes: not wired
 * into CI and the runtime image has no node.
 *
 * First visit has no stored preference (`colorScheme: no-preference`). For every
 * main admin screen the probe measures the **computed** result in Chromium:
 *
 *   1. `<html data-bs-theme="dark">` and computed `color-scheme` includes dark;
 *   2. body background luminance is dark, and no visible element paints a
 *      near-white background (stricter than eye-balling the screenshot: any
 *      leftover light patch fails with its selector + box);
 *   3. every visible text node reaches WCAG AA contrast against the effective
 *      background it is painted on (4.5:1 normal, 3:1 large; text with
 *      `aria-hidden` / `.visually-hidden` is excluded as decoration);
 *   4. screenshots of each screen are saved for QA/CTO review.
 *
 * Exit code 0 = all checks and contrast measures pass, 1 = at least one fails.
 */
import { createRequire } from 'node:module';
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

const args = process.argv.slice(2);
const arg = (name, fallback) => {
  const at = args.indexOf(name);
  return at >= 0 && args[at + 1] ? args[at + 1] : fallback;
};
const base = arg('--base', 'http://127.0.0.1:8099').replace(/\/$/, '');
const shots = arg('--shots', 'scripts/qa/out/dark');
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

/** Runs in the page: returns computed theme facts, white patches, contrast rows. */
function auditPage() {
  const parseColor = (value) => {
    const m = String(value).match(/rgba?\(([^)]+)\)/);
    if (!m) return null;
    const parts = m[1].split(/[, /]+/).map((part) => parseFloat(part));
    return { r: parts[0], g: parts[1], b: parts[2], a: parts.length > 3 ? parts[3] : 1 };
  };
  const srgb = (v) => {
    const c = v / 255;
    return c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
  };
  const lum = ({ r, g, b }) => 0.2126 * srgb(r) + 0.7152 * srgb(g) + 0.0722 * srgb(b);
  const contrast = (a, b) => {
    const la = lum(a);
    const lb = lum(b);
    return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
  };
  const over = (fg, bg) => {
    const a = fg.a ?? 1;
    if (a >= 0.999) return { r: fg.r, g: fg.g, b: fg.b, a: 1 };
    return {
      r: fg.r * a + bg.r * (1 - a),
      g: fg.g * a + bg.g * (1 - a),
      b: fg.b * a + bg.b * (1 - a),
      a: 1,
    };
  };
  const describe = (el) => {
    const tag = el.tagName.toLowerCase();
    const id = el.id ? `#${el.id}` : '';
    const cls =
      typeof el.className === 'string' && el.className.trim()
        ? `.${el.className.trim().split(/\s+/).slice(0, 4).join('.')}`
        : '';
    return `${tag}${id}${cls}`;
  };
  const visible = (el) => {
    const r = el.getBoundingClientRect();
    if (r.width < 1 || r.height < 1) return false;
    const s = getComputedStyle(el);
    return s.display !== 'none' && s.visibility !== 'hidden' && parseFloat(s.opacity || '1') > 0.01;
  };
  const effectiveBg = (el) => {
    let node = el;
    let out = null;
    while (node && node.nodeType === 1) {
      const bg = parseColor(getComputedStyle(node).backgroundColor);
      if (bg && bg.a > 0) {
        out = out ? over(out, bg) : bg;
        if (out.a >= 0.999) return out;
      }
      node = node.parentElement;
    }
    const body = parseColor(getComputedStyle(document.body).backgroundColor) || {
      r: 15,
      g: 17,
      b: 21,
      a: 1,
    };
    return over(out || body, body);
  };

  const html = document.documentElement;
  const body = document.body;
  const bodyBg = parseColor(getComputedStyle(body).backgroundColor);
  const htmlBg = parseColor(getComputedStyle(html).backgroundColor);
  const canvas = bodyBg && bodyBg.a > 0 ? bodyBg : htmlBg || { r: 255, g: 255, b: 255, a: 1 };

  const whitePatches = [];
  for (const el of body.querySelectorAll('*')) {
    const s = getComputedStyle(el);
    const bg = parseColor(s.backgroundColor);
    if (!bg || bg.a < 0.5) continue;
    if (lum(bg) < 0.8) continue;
    if (!visible(el)) continue;
    const r = el.getBoundingClientRect();
    if (r.width * r.height < 400) continue; // tiny swatch isn't a screen patch
    whitePatches.push({
      selector: describe(el),
      background: s.backgroundColor,
      box: `${Math.round(r.width)}x${Math.round(r.height)}`,
    });
  }

  const contrastRows = [];
  const seen = new Set();
  const walker = document.createTreeWalker(body, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const text = node.textContent.replace(/\s+/g, ' ').trim();
    if (!text || text.length < 1) continue;
    const el = node.parentElement;
    if (!el || seen.has(el)) continue;
    seen.add(el);
    if (['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'OPTION'].includes(el.tagName)) continue;
    if (el.closest('[aria-hidden="true"], .visually-hidden, .sr-only')) continue;
    if (!visible(el)) continue;
    const s = getComputedStyle(el);
    const fg = parseColor(s.color);
    if (!fg || fg.a < 0.05) continue;
    const bg = effectiveBg(el);
    const fgComposited = over(fg, bg);
    const ratio = contrast(fgComposited, bg);
    const fontSize = parseFloat(s.fontSize);
    const weight = parseInt(s.fontWeight, 10) || 400;
    const large = fontSize >= 24 || (fontSize >= 18.66 && weight >= 700);
    const required = large ? 3 : 4.5;
    contrastRows.push({
      selector: describe(el),
      text: text.slice(0, 60),
      ratio: Number(ratio.toFixed(2)),
      required,
      color: s.color,
      background: `rgb(${Math.round(bg.r)}, ${Math.round(bg.g)}, ${Math.round(bg.b)})`,
      fontSize,
      ok: ratio >= required,
    });
  }
  const failures = contrastRows.filter((row) => !row.ok);
  const minRatio = contrastRows.length
    ? contrastRows.reduce((min, row) => Math.min(min, row.ratio / row.required), Infinity)
    : 0;
  return {
    bsTheme: html.getAttribute('data-bs-theme'),
    colorScheme: getComputedStyle(html).colorScheme,
    canvas: `rgb(${Math.round(canvas.r)}, ${Math.round(canvas.g)}, ${Math.round(canvas.b)})`,
    canvasLuminance: Number(lum(canvas).toFixed(4)),
    whitePatches,
    contrastTotal: contrastRows.length,
    contrastFailures: failures.slice(0, 40),
    contrastFailureCount: failures.length,
    worst: contrastRows
      .slice()
      .sort((a, b) => a.ratio / a.required - b.ratio / b.required)
      .slice(0, 3)
      .map((row) => `${row.ratio}:1 (${row.required}) ${row.selector} "${row.text}"`),
    minRatio: Number.isFinite(minRatio) ? Number(minRatio.toFixed(2)) : 0,
  };
}

const browser = await chromium.launch();
const report = { base, generatedAt: new Date().toISOString(), screens: [] };
const viewports = [
  ['desktop', { width: 1200, height: 900 }],
  ['mobile', { width: 360, height: 800 }],
];

async function runViewport(viewportName, viewport) {
  // A fresh context per viewport = no stored preference (`no-preference`), so
  // both runs prove the same first-visit default.
  const context = await browser.newContext({ viewport, colorScheme: 'no-preference' });
  const page = await context.newPage();
  const pageErrors = [];
  page.on('pageerror', (e) => pageErrors.push(String(e)));

  async function audit(label, path) {
    const response = await page.goto(`${base}${path}`, { waitUntil: 'load' });
    const status = response?.status() ?? 0;
    const data = await page.evaluate(auditPage);
    const file = join(shots, `${label}-${viewportName}.png`);
    await page.screenshot({ path: file, fullPage: true });
    report.screens.push({
      label,
      viewport: viewportName,
      size: `${viewport.width}x${viewport.height}`,
      path,
      status,
      screenshot: file,
      ...data,
    });

    const tag = `${label} [${viewportName} ${viewport.width}px]`;
    const themeOk =
      data.bsTheme === 'dark' &&
      /dark/.test(data.colorScheme) &&
      data.canvasLuminance < 0.15;
    check(
      `${tag}: mở mặc định ở theme tối`,
      themeOk,
      `data-bs-theme=${data.bsTheme}, color-scheme=${data.colorScheme}, canvas=${data.canvas} (L=${data.canvasLuminance})`,
    );
    check(
      `${tag}: không còn mảng nền sáng`,
      data.whitePatches.length === 0,
      data.whitePatches.length
        ? data.whitePatches
            .slice(0, 5)
            .map((p) => `${p.selector} ${p.background} ${p.box}`)
            .join('; ')
        : '0 mảng nền sáng',
    );
    check(
      `${tag}: chữ đạt tương phản WCAG AA`,
      data.contrastFailureCount === 0,
      `${data.contrastTotal} nút chữ, ${data.contrastFailureCount} lỗi; thấp nhất: ${data.worst.join(' | ')}` +
        (data.contrastFailureCount
          ? ` — lỗi: ${data.contrastFailures
              .slice(0, 8)
              .map((f) => `${f.selector} "${f.text}" ${f.ratio}:1 < ${f.required}`)
              .join('; ')}`
          : ''),
    );
    check(
      `${tag}: HTTP ${status === 200 || status === 404 ? 'đúng' : 'lỗi'}`,
      status === 200 || status === 404,
      String(status),
    );
  }

  try {
    // 1. /login before any session (also screenshot the logged-out shell).
    await audit('login', '/login');

    await page.fill('#email', email);
    await page.fill('#password', password);
    await Promise.all([
      page.waitForURL(`${base}/`),
      page.click('form[action="/login"] button[type=submit]'),
    ]);

    for (const [label, path] of [
      ['dashboard', '/'],
      ['providers', '/providers'],
      ['provider-new', '/providers/new'],
      ['models', '/models'],
      ['model-new', '/models/new'],
      ['keys', '/keys'],
      ['key-new', '/keys/new'],
      ['usage', '/usage'],
      ['settings', '/settings'],
      ['not-found', '/khong-ton-tai'],
    ]) {
      await audit(label, path);
    }

    check(
      `không có page error [${viewportName}]`,
      pageErrors.length === 0,
      pageErrors.slice(0, 3).join(' | '),
    );
  } finally {
    await context.close();
  }
}

try {
  for (const [name, viewport] of viewports) {
    await runViewport(name, viewport);
  }
} finally {
  writeFileSync(join(shots, 'report.json'), JSON.stringify(report, null, 2));
  await browser.close();
}

const failed = results.filter((r) => !r.ok);
console.log(`\n${results.length - failed.length}/${results.length} kiểm tra đạt · report: ${join(shots, 'report.json')}`);
process.exit(failed.length ? 1 : 0);
