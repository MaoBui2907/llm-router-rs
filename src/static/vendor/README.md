# Vendored front-end assets

Every file here is a byte-for-byte upstream release. Nothing is patched, minified
again, or "fixed" by hand: `scripts/ci/ui-gate.mjs` re-hashes each file and fails
the build if the checksum below stops matching, so a silent local edit cannot
ride along. `src/static/htmx.min.js` is the fourth vendored file and is checked
the same way.

| File | Version | License | Upstream |
| --- | --- | --- | --- |
| `bootstrap.min.css` | 5.3.3 | MIT | https://github.com/twbs/bootstrap/releases/tag/v5.3.3 |
| `bootstrap.bundle.min.js` | 5.3.3 | MIT | https://github.com/twbs/bootstrap/releases/tag/v5.3.3 |
| `../htmx.min.js` | 2.0.4 | 0BSD | https://github.com/bigskysoftware/htmx/releases/tag/v2.0.4 |

`bootstrap.bundle.min.js` is the **bundle** build: Popper is included, which the
confirm dialog's `data-bs-*` behaviour needs. Loading `bootstrap.min.js` plus a
separate Popper would be two more files and two more versions to pin.

sha256 (checked by `scripts/ci/ui-gate.mjs`):

```
26db49828d6701fcfce37a96da6ec3f0ed481abae49c8c9969a575b064413cad  bootstrap.min.css
0833b2e9c3a26c258476c46266e6877fc75218625162e0460be9a3a098a61c6c  bootstrap.bundle.min.js
e209dda5c8235479f3166defc7750e1dbcd5a5c1808b7792fc2e6733768fb447  ../htmx.min.js
```

Bootstrap ships its MIT header inside both files. htmx 2.0.4's minified build
carries no header, which is why this table — and the hash check — exist: the
license and the provenance are recorded here instead of relying on a comment the
upstream file may not have.

## Why these files live in `src/static/` and not on a CDN

The dashboard has to work on a box with no outbound network (`docs/ui-v2.md §2`):
a CDN link would leave the router unadministerable exactly when an operator needs
it most. `ui-gate.mjs` also fails on any `href`/`src` pointing off-origin, so this
cannot regress quietly.
