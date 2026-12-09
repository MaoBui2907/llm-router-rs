Brings the HYP-414 end-to-end gate harness into `main` so the acceptance run is reproducible by anyone. **No product code** — only `scripts/qa-gate-hyp414/**`.

## What is in it

| File | Purpose |
| --- | --- |
| `REPORT.md` | verdict + the 8 AC-group table, measured on `6ecfd1f` |
| `run.sh` | fresh DB + mock upstream `:9400` + router `:8089` |
| `seed.sh` | providers/keys/aliases created through the real admin forms; `price_in` derived from `GET /v1/models` |
| `api-tests.sh` | AC-2/3/4/5 + chat regression + 308 |
| `retry.sh` | AC-6 key-pool/retry matrix + `/usage` |
| `upgrade.sh` | AC-8 migrate-and-roll-back against an older binary |
| `mock-verathos.mjs` | upstream shaped from the pinned Verathos spec; records raw request bytes |
| `verathos-api-pinned.md`, `verathos-models-pinned.json` | pinned spec + model/price snapshot (sha256 in `REPORT.md`) |
| `shots/*.png` | UI at 360/768/1200 px |

## Report state at this head

- Head measured: `6ecfd1f` (PR #34). Tree-identical to `main` `1a1d382`, `git diff --stat 6ecfd1f origin/main` empty.
- **D1** (alias form could not select a decision provider on the first attempt) — **fixed in PR #34**, re-verified through the real UI flow: `?plane=decision` renders the decision radio checked and verathos preselected, the radio switch filters both ways, and the **first** submit returns 302 `/models?ok=alias_created`. `tests/models_plane_form` is green here and **red on `f61dde7`** (3 of 4 fail) — the test is not a false pass.
- **D2** ("provider dialog overflows at 360 px") — **withdrawn**. The old repro opened `/providers/dialog?preset=…` as a standalone document; it is an htmx fragment (no `<html>`/`<head>`, no viewport meta, no `.provider-dialog` wrapper), so it has no page width to constrain it. Through the real `/providers` → dialog flow `scrollWidth == innerWidth` at 360/768/1200 (dialog 326/734/880 px, key table scrolls inside `.table-wrap`). Screenshots regenerated through the real flow; `dialog-360.png` is now exactly 360 px wide.

## Harness defects fixed here (found by re-running from a clean checkout)

1. `mock-verathos.mjs` defaulted to `verathos-models.json` (not shipped) → `GET /v1/models` threw and killed the mock. `run.sh` now refuses to continue if the catalogue is not served.
2. `upgrade.sh` passed `\"` inside single-quoted `sqlite3` arguments → syntax error, every migration-shape/backfill line printed empty. Fixed, and it now logs at `info` so the migration lines are captured.
3. `seed.sh` hard-coded `price_in=15000`, so AC-2's "price comes from `GET /v1/models`" was asserted rather than measured. It now derives the price from that endpoint.
4. `run.sh` stopped leftovers with `pkill -f "release/llm-router"`, which also matches any shell whose command line contains the path — it killed the caller during this gate (exit 143). Replaced with pidfiles.
5. `retry.sh` read `/usage` before the buffered usage writer (50 ms flush) had written; it now polls with a bounded wait.

## Verification

- `run.sh` → `seed.sh` → `api-tests.sh` → `retry.sh` → `upgrade.sh` all exit 0 from a clean checkout on `1a1d382`.
- Secret hygiene: 0 plaintext keys or passwords in `data/`, `out/`, logs and the 9 screenshots; DB holds only `v1:<ciphertext>` + `last4`.
- Evidence level: **verified against spec**, not the live Verathos service (no real key in the QA environment).

---

**Prepared by QA for CTO.** A QA role limit says the PR belongs to CTO, so this body is
stored here and the branch is pushed, ready for a one-command open:

```bash
gh pr create --base main --head agent/qa/hyp-421-harness \
  --title "HYP-421 — QA gate harness for HYP-414 vào main (verdict PASS trên head 6ecfd1f)" \
  --body-file scripts/qa-gate-hyp414/PR-BODY.md
```
