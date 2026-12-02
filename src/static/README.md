# Vendored static assets

`docs/spec.md §2` forbids a frontend build step, a CDN dependency or a runtime
static directory: everything here is embedded into the binary with
`include_str!` / `include_bytes!` and served from `/static/{path}`.

| File | Version | License | Source |
|---|---|---|---|
| `htmx.min.js` | 2.0.4 | 0BSD | <https://unpkg.com/htmx.org@2.0.4/dist/htmx.min.js> |
| `app.css` | — | MIT (this repository) | hand-written, design tokens only |

htmx is used for two progressive enhancements (inline provider connectivity test
and the enabled toggle). Every page works without JavaScript: the same routes
accept plain form posts.
