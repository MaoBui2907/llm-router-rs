# HYP-414 — End-to-end gate for System One (verification unit)

- **Head measured**: `6ecfd1f` — PR #34 "sửa D1: form tạo alias mở đúng mặt phẳng + lọc provider". Its tree is identical to current `origin/main` `1a1d382` (merge of PR #34); `git diff --stat 6ecfd1f origin/main` is empty.
- **Previous round**: `16b86db` (PR #32) — verdict FAIL on D1. That report is superseded by this one.
- **Verathos API pinned**: `https://verathos.ai/docs/api.md` (9188 B, sha256 `eca8d8411d993367bd05c3f57f954ae1f75342851d9d0b2cc84f418ce2ecc8aa`), `GET https://api.verathos.ai/v1/models` (2201 B, sha256 `f7a5b5473db9919f9d3b96332eac1efa093384b04c6a5ec4170147cdaae4e64f`) — fetched 2026-12-08, stored as `verathos-api-pinned.md` / `verathos-models-pinned.json`. Model + price used by the alias come from that payload: `d3-mini` = 0.015 USD/1M input tokens ⇒ `price_in = 15000` micro-USD.
- **Evidence level**: **verified against spec**, not against the real service. The upstream is a local mock rebuilt from the pinned Verathos docs; no real Verathos key exists in the QA environment (see "Not covered").

## How to re-run (from a clean checkout)

```bash
cargo build --release            # at the repo root
cd scripts/qa-gate-hyp414
./run.sh          # fresh DB + mock :9400 + router :8089, admin qa-owner@example.test
./seed.sh         # providers/keys/aliases created through the real admin forms; price_in read from GET /v1/models
./api-tests.sh    # AC-2/3/4/5 + chat regression + 308
./retry.sh        # AC-6 + /usage
OLD=/path/to/binary-at-a2ca8f1/llm-router ./upgrade.sh   # AC-8
```

`mock-verathos.mjs` writes the **raw bytes** of every request to `out/bodies/N.bin` plus `out/requests.jsonl` (only key `last4`, never plaintext).

The five scripts were re-run end to end from this checkout on the head above; the commands and results below are from that run.

## The 8 AC groups

| AC | Result | Evidence |
| --- | --- | --- |
| 1. Provider UI | **PASS** | `/providers` renders **5 `li.provider-card`** / 5 `provider-card-name` / 5 `provider-card-head` (2 configured + 3 unconfigured presets) ⇒ exactly one card per provider, no duplication. `data-capability` per card: `llm` ×3, `llm+decision` ×1 (OpenRouter preset), `decision` ×1 (Verathos, plane label "Mặt phẳng Decision"). Adding a key through the **real dialog form** (`POST /providers/1/keys`, 302) leaves it at one card. Screenshots `shots/provider-{360,768,1200}.png`, `shots/dialog-{360,768,1200}.png` — all exactly 360/768/1200 px wide. |
| 2. Happy path | **PASS** | `POST /v1/systemone` with alias `d3-mini` → **200**, 776 B: `answers.team.choice=billing`, `answers.urgency.score=1.62`, `answers.churn.noul=0.91`, `receipt.receipt` + `receipt.signature` (79 chars) intact, `usage.input_tokens=52`. The alias price is read from `GET /v1/models` by `seed.sh` (0.015 USD/1M ⇒ 15000), not hard-coded. |
| 3. Pass-through invariant (byte diff) | **PASS** | Same upstream model: `sha256(client body) == sha256(bytes the upstream received)` = `4f3767267c15673f…`, `cmp` exit 0. Patched alias: only the `model` value differs (`qa-patch-dec` → `kev-4b`); prefix 1 B and tail 114 B identical. The client body carries a trailing newline, an emoji, a `\n` escape, nested list/float `2.50`, `null`, `true` and non-ASCII — all reaching the upstream verbatim. |
| 4. Accounting | **PASS** | One `usage_log` row per request: alias `d3-mini`, provider `verathos`, upstream `d3-mini`, `prompt_tokens=52` (= `usage.input_tokens`), `cost_micro_usd=1` = `ceil(52×15000/1e6)=ceil(0.78)`, `latency_ms=2`, `status_code=200`, `usage_source='upstream'`. `/usage` shows the decision rows (13 rows on page 1 of the clean run, `d3-mini` in both the Alias and Model upstream columns). Σ `usage_log.cost_micro_usd` = Σ `quota_window.used_micro_usd` → `invariant_ok=1`. Key limited to 1 micro-USD: request 1 = 200, request 2 = **429** with `x-quota-limit-micro-usd: 1` / `x-quota-used-micro-usd: 1` / `x-quota-warning: 1`. |
| 5. Cross-plane guard | **PASS** | LLM alias (`ds-flash-test`) on `/v1/systemone` → 400 `plane_mismatch`; decision alias (`d3-mini`) on `/v1/chat/completions` → 400 `plane_mismatch`. Mock `GET /_state`: `upstream_delta=0` for both. Two `client_error` rows with `error_code=plane_mismatch`, `alias` NULL, `cost=0`, `usage_source='missing'`. |
| 6. Key pool / retry | **PASS** | **a) 401** (`vk-FIXTURE-BROKEN` `…aa11` first in the pool): client **200**, `upstream_requests=2`, failing key `cooldown_until - ts = 600051 ms`, `consecutive_failures=1`, `last_error_code=key_invalid`. **b) 429** (`Retry-After: 7`, `…bb22` first): client **200**, `upstream_requests=2`, `cooldown_until - ts = 7156 ms` ⇒ Retry-After honoured, `backoff_level=1`, `last_error_code=key_rate_limited`. **c) cut after the first byte** (`mode=cut`, only `…9f2c` left in the pool): 1 client call ⇒ exactly 1 upstream request = **no retry**; the client gets **502** `upstream_unavailable` (nothing committed, per `docs/routing.md §5`), `usage_log` `outcome='upstream_error'`, `cost=0`. |
| 7. Security | **PASS** | 0 plaintext keys in `router.db`, `router.db-wal`, `router.log`, `mock.log`, provider/dialog/usage HTML, and in **all 9 PNGs** (`grep -a` per fixture key). The DB stores envelope `v1:<ciphertext>` + `api_key_last4` + fingerprint; the UI only shows `••••9f2c` / `••••bb22` / `••••aa11`. |
| 8. Rollback | **PASS** | Old binary (`main@a2ca8f1`, 4 migrations) on a fresh volume → provider + alias `legacy-alias`; new binary on the same volume ⇒ `max(version)=5`, writes `backup/pre-migrate-0005-<ts>.db` (188 K, 4 migrations, **no** `plane` column), backfills `supports_llm=1` and alias `plane=llm`; restoring the snapshot and booting the old binary again ⇒ `readyz={"status":"ok"}`, alias/provider intact. Binary log: `"running migrations"`, `"pre-migration snapshot written (docs/routing.md §7.4)"`, `"pre-migration snapshot kept"`. |

### Note on how AC-6c was measured

- The first `retry.sh` run reported **2** upstream requests for AC-6c: at that moment the 429 key (`…bb22`) was still first in the pool and its cooldown had expired, so attempt 1 took a 429 (a rejection before any completion byte — retryable) and only then fell through to `…9f2c`, which got the cut body. That is not a retry after a broken stream.
- Measured again in isolation: the other three keys were disabled through the admin form (`/providers/1/keys/{3,2,5}/toggle`, 302) so the pool held only `…9f2c` ⇒ 2 client calls = 2 upstream requests, exactly 1 per call.
- The **502** `upstream_error … thiếu usage` row on `/usage` is that AC-6c attempt, not stray data: `cost=0`, `usage_source='missing'` per `docs/schema.md:370`.

## Defects

### D1 — alias-create form could not pick a decision provider on the first attempt (major, UI) — **FIXED in PR #34**

- **Was**: clicking the `decision` radio left `select[name=provider_id]` on `deepseek` (`value=2`) with the verathos option `disabled`, and `GET /models/new?plane=decision` rendered zero decision radio checked, because `new_form` ignored the query and always used `PLANES[0]`. The first submit therefore returned **400** *"Provider 'deepseek' phục vụ LLM — không dùng được cho alias mặt phẳng Decision"*, and only the second submit succeeded.
- **Now** (`6ecfd1f`, real Chromium flow, htmx/JS as shipped):
  - `GET /models/new?plane=decision` → `input[value=decision]` **checked**, `select[name=provider_id]` preselected on `verathos — Verathos Decide · decision` (`value=1`), and the `deepseek` option `disabled` with the label "(khác mặt phẳng)".
  - Clicking the `llm` radio moves selection to `deepseek — DeepSeek API · llm` (`value=2`) and disables `verathos`; clicking back to `decision` restores verathos. Both directions filter correctly.
  - **First** submit (no retry, no DOM edit) of a fresh alias → **302**, `location: /models?ok=alias_created`, and the row appears in `/models`. The "always one 400 first" behaviour is gone.
  - Fix location: `src/admin/models.rs` (`plane_from_query` reads `?plane=`, `TargetSeed::empty_for_plane` preselects a provider of that plane) + the filter script in `src/templates/models/form.html`.
- **Screenshots**: `shots/aliasform-{360,768,1200}.png` now show decision checked + verathos preselected + deepseek disabled. `shots/defect-d1-aliasform-1200-pre-fix.png` is the previous round's evidence and is kept only as history.

### D2 — provider dialog overflows horizontally at 360 px (minor) — **WITHDRAWN, measurement was wrong**

- **What the old repro did**: it opened `/providers/dialog?preset=verathos` **directly** at a 360 px viewport and measured `document.documentElement.scrollWidth = 409`. That URL is an **htmx fragment**: no `{% extends %}`, no `<html>`/`<head>`, hence no `<meta name="viewport">` and no `.provider-dialog` wrapper. Rendered as a bare document it is not a page a user can reach, so the 409 px was a property of the fragment, not of the product.
- **Re-measured on the real flow** (`/providers` → click the preset button, which swaps the fragment into `<dialog id="provider-dialog" class="provider-dialog">`, `src/templates/providers/list.html:157`):

  | Viewport | `innerWidth` | `documentElement.scrollWidth` | dialog width | key-table client / scroll |
  | --- | --- | --- | --- | --- |
  | 360 | 360 | **360** | 326 | 240 / 639 |
  | 768 | 768 | **768** | 734 | 648 / 648 |
  | 1200 | 1200 | **1200** | 880 | 474 / 639 |

  No horizontal page overflow at any breakpoint. The wide key table scrolls inside `.table-wrap` (client 240 px, scroll 639 px) instead of pushing the page, which is the intended behaviour of `.provider-dialog { width: min(880px, calc(100vw - 32px)) }`.
- **Proof of the difference**: the same URL opened directly reports `hasMetaViewport=false`, `hasDialogWrap=false`, `hasHtmlHead=false`, `scrollWidth=430` (table 422 px at this content size; the previous round measured 409 with one fewer key row) — i.e. the old numbers are reproducible only for the bare fragment.
- **Old screenshot**: `dialog-360.png` was 409 px wide because a fragment has no page width to constrain it. It is now replaced by `shots/dialog-360.png`, captured through the real flow and **exactly 360×1998 px** (PNG IHDR checked). `shots/provider-360.png` is likewise exactly 360 px.

## Harness defects found and fixed in this PR (QA-owned, no product code)

1. `mock-verathos.mjs` defaulted `MODELS_FILE` to `verathos-models.json`, but the shipped file is `verathos-models-pinned.json` ⇒ `GET /v1/models` threw `ENOENT` and killed the mock. Fixed, and `run.sh` now fails loudly at boot if the mock does not serve `GET /v1/models`.
2. `upgrade.sh` passed `\"` inside single-quoted shell strings to `sqlite3`, which is a syntax error (`unrecognized token: "\"`) — the migration/backfill/snapshot shape lines printed empty. Fixed; the snapshot shape, backfill and migration log are now actual output. It also logs at `info` so the migration lines are captured.
3. `seed.sh` hard-coded `price_in=15000`, so AC-2's "price comes from `GET /v1/models`" was asserted, not measured. It now fetches `/v1/models` and derives `price_in` from the payload (fails if the model is absent).
4. `run.sh` stopped leftover processes with `pkill -f "release/llm-router"`. That pattern also matches any shell whose command line merely contains the binary path — including the caller of `run.sh` (e.g. a `BIN=…/target/release/llm-router ./run.sh` invocation, which killed the wrapping shell with exit 143 during this gate). Replaced with pidfiles (`out/{router,mock}.pid`) that stop only what the previous run started.
5. `retry.sh` read `/usage` immediately after the last request, but `usage_log` is written by a buffered writer (50 ms flush) — the page sometimes reported `0 dòng` for a run that had rows. The AC-4 check now polls with a bounded wait (5 s) instead of reporting the race as a defect; its stale `ac4.status` append target is also truncated per run.

## Regression

- `cargo test --release` on `6ecfd1f`: **456 passed, 0 failed**, 31 test targets (incl. doc-tests), exit 0.
- `tests/models_plane_form.rs` (new with PR #34) is the D1 regression test: **4/4 green on `6ecfd1f`**, and on `f61dde7` (before the fix) the same file **fails 3 of 4** — `create_form_honours_plane_decision_from_the_query`, `create_form_refuses_a_plane_it_does_not_have`, `create_form_ships_the_plane_switch_for_the_provider_select`. Not a false pass.
- `POST /v1/chat/completions` through an LLM alias after the decision plane was added: **200**, `prompt 11 / completion 3 / cost 6`, `usage_source='upstream'` — chat behaviour unchanged.
- `POST /systemone` (no `/v1`) → **308** `location: /v1/systemone`.
- `GET /v1/models` returns only `llm` aliases by default, `?plane=decision` returns decision aliases, `?plane=bogus` → 400 `unknown plane ...` — per `docs/api.md`.
- Data plane untouched between the previous head and this one: `git diff --name-only 16b86db..1a1d382 -- src/proxy src/routing src/cost src/usage migrations` = **0 files**, so the AC table above carries over unchanged.

## Not covered

- No **real Verathos key**: the fixture response comes from the pinned docs and a real `GET /v1/models`; the mock reproduces that shape. Not proven against the live upstream — this is "verified against spec", not "verified against the real service". A `VERATHOS_API_KEY` would close it.
- `usage_log.ttft_ms` is NULL for decision requests (non-stream) — per `docs/schema.md:302` ("stream only"); AC-4 only asks for latency, so not a defect.
- Docker image/compose not exercised (outside HYP-414 scope).

## Verdict

**PASS** — 8/8 AC groups pass on the data plane, and the one blocker from the previous round (`D1`) is fixed and re-verified through the real UI flow, first submit included. `D2` is withdrawn: it was caused by measuring an htmx fragment as if it were a page; through the real flow there is no overflow at 360/768/1200.

Remaining risk: the upstream is a spec-faithful mock, not the live Verathos service.
