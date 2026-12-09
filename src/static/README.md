# Vendored static assets

`docs/spec.md §2` forbids a frontend build step, a CDN dependency or a runtime
static directory: everything here is embedded into the binary with
`include_str!` / `include_bytes!` and served from `/static/{path}`.

| File | Version | License | Source |
|---|---|---|---|
| `vendor/bootstrap.min.css` | 5.3.3 | MIT | <https://github.com/twbs/bootstrap/releases/tag/v5.3.3> |
| `vendor/bootstrap.bundle.min.js` | 5.3.3 | MIT | <https://github.com/twbs/bootstrap/releases/tag/v5.3.3> |
| `htmx.min.js` | 2.0.4 | 0BSD | <https://unpkg.com/htmx.org@2.0.4/dist/htmx.min.js> |
| `theme.css` | — | MIT (this repository) | hand-written, **`:root` tokens only** |
| `app.js` | — | MIT (this repository) | hand-written glue: confirm dialog, flash region, focus after swap |

The only stylesheet we own is `theme.css`: a `:root` block that overrides
Bootstrap's `--bs-*` variables, 0 other selectors and 0 `!important`
(`docs/ui-v2.md §3`). Every component's shape comes from the Bootstrap dist next
to it. The 2.758-line hand-written `app.css` that used to live here is gone —
HYP-417 deleted it rather than port it, and `scripts/ci/ui-gate.mjs` fails if a
stylesheet appears beside `theme.css` again.

htmx remains the **only** interaction model: every write is an `hx-post` with an
`hx-target`, and every page still works without JavaScript because the same
routes accept plain form posts. Inline `onclick`/`onsubmit`/`onchange` and
`style=` are gated to **0** in every template.
