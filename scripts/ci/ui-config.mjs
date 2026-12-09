/**
 * Shared configuration for the two static UI gates (`ui-gate.mjs` and
 * `class-rules.mjs`).
 *
 * It lives in one module because both gates have to agree on the same three
 * facts, and a copy in each file drifts: `class-rules.mjs` used to default to
 * `src/static/app.css` — a stylesheet stage 2 deleted — so the bare invocation
 * written in the AC crashed with exit 2 while the real gate (which passes
 * `--css` explicitly) was green. One source, imported by both.
 */

/**
 * Semantic hook classes that intentionally carry **no** CSS rule: the card
 * identity and its state (`provider-card`, `is-unconfigured`, `is-off`), the
 * grid and dialog mount points (`provider-grid`, `grid-summary`,
 * `provider-dialog`), and the catalogue hooks tests slice on (`model-row`,
 * `model-pick`, `is-static`). They name *what* an element is, never *how* it
 * looks, so Bootstrap does not need to know them and `theme.css` must not grow
 * selectors for them (see `theme-css-is-tokens`). A class outside this set
 * still has to resolve against Bootstrap.
 */
export const HOOK_CLASSES = new Set([
  'provider-card',
  'is-unconfigured',
  'is-off',
  'provider-grid',
  'grid-summary',
  'provider-dialog',
  'model-row',
  'model-pick',
  'is-static',
]);

/**
 * Screens whose class names are not resolved against a stylesheet yet. The list
 * may only shrink: every entry must still exist (`legacy-list-is-real`).
 */
export const LEGACY_UNSTYLED = new Set([
  'src/templates/keys/form.html',
  'src/templates/keys/list.html',
  'src/templates/keys/reveal.html',
  'src/templates/models/form.html',
  'src/templates/models/list.html',
  'src/templates/usage/list.html',
]);

/**
 * The stylesheets a page actually loads, in load order. `app.css` is gone by
 * design; these two are the whole styling surface (`no-legacy-stylesheet`,
 * `asset-load-order`).
 */
export const DEFAULT_CSS = [
  'src/static/vendor/bootstrap.min.css',
  'src/static/theme.css',
];

/** Where the templates live, relative to the repo root. */
export const TEMPLATE_DIR = 'src/templates';
