#!/usr/bin/env bash
#
# Tests for `scripts/ci/image-tags.sh` (HYP-327 AC-4).
#
# These run in the CI job `workflows` *and* locally, before `.github/workflows/
# cd.yml` can run at all (`workflow_run` only triggers for a workflow that
# exists on the default branch). They need bash and git only: no docker, no
# network, no registry.
#
# Cases cover the tag scheme end to end, including the part the workflow owns:
# how `--on-main` and the `--tag` list are derived from git, which is where a
# semver tag pointing at a *different* commit must produce sha-* only.
#
#   bash scripts/ci/image-tags.test.sh
#   → "ok" lines + a summary, exit 0 when every case passed, exit 1 otherwise.
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SCRIPT="$HERE/image-tags.sh"
REPO_SLUG="MaoBui2907/llm-router-rs"
EXPECTED_IMAGE="ghcr.io/maobui2907/llm-router-rs"

# 40 hex each; the 12-char prefix is what the tag has to carry.
SHA_A="0123456789abcdef0123456789abcdef01234567"   # → sha-0123456789ab
SHA_B="fedcba9876543210fedcba9876543210fedcba98"   # → sha-fedcba987654

tmp="$(mktemp -d "${TMPDIR:-/tmp}/image-tags-test.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

checks=0
fails=0

ok() { checks=$((checks + 1)); echo "ok   — $*"; }

fail() {
  checks=$((checks + 1))
  fails=$((fails + 1))
  echo "FAIL — $*" >&2
}

# run_script <args...> → RC, OUT (stdout), ERR (stderr)
run_script() {
  RC=0
  OUT="$("$SCRIPT" "$@" 2>"$tmp/stderr")" || RC=$?
  ERR="$(cat "$tmp/stderr")"
}

# expect <description> <expected-exit> <expected-lines>
#
# Compared as a *set* of lines, not a fixed order: the tag list comes from
# `git tag --points-at`, whose ordering is not guaranteed across git versions
# (it cost one red CI run to learn that), and the order of tags on the image is
# irrelevant to the registry. What must hold is exactly one image= line, exactly
# one push= line, and the exact set of tag= lines.
expect() {
  local desc="$1" want_rc="$2" want_out="$3" got sorted_got sorted_want
  if [ "$RC" -ne "$want_rc" ]; then
    fail "$desc: expected exit $want_rc, got $RC (stderr: ${ERR:-<empty>})"
    return
  fi
  if [ "$(printf '%s\n' "$OUT" | grep -c '^image=')" -ne 1 ]; then
    fail "$desc: expected exactly one image= line, got: $OUT"
    return
  fi
  if [ "$(printf '%s\n' "$OUT" | grep -c '^push=')" -ne 1 ]; then
    fail "$desc: expected exactly one push= line, got: $OUT"
    return
  fi
  sorted_got="$(printf '%s\n' "$OUT" | LC_ALL=C sort)"
  sorted_want="$(printf '%s\n' "$want_out" | LC_ALL=C sort)"
  if [ "$sorted_got" != "$sorted_want" ]; then
    got="$OUT"
    fail "$desc: lines mismatch
--- expected (any order) ---
$want_out
--- actual ---
$got"
    return
  fi
  ok "$desc"
}

# expect_rejected <description> <args...>: exit 1, message on stderr, no stdout
expect_rejected() {
  local desc="$1"
  shift
  run_script "$@"
  if [ "$RC" -ne 1 ]; then
    fail "$desc: expected exit 1, got $RC (stdout: $OUT)"
    return
  fi
  if [ -n "$OUT" ]; then
    fail "$desc: expected empty stdout, got: $OUT"
    return
  fi
  if [ -z "$ERR" ]; then
    fail "$desc: expected a message on stderr"
    return
  fi
  ok "$desc (exit 1: $ERR)"
}

echo "== image-tags.sh =="

# --- 1. tip of main -------------------------------------------------------
run_script --repo "$REPO_SLUG" --sha "$SHA_A" --on-main true
expect "tip of origin/main → sha-<12> + main + latest, push" 0 "\
image=$EXPECTED_IMAGE
tag=sha-0123456789ab
tag=main
tag=latest
push=true"

# --- 2. ordinary branch ---------------------------------------------------
run_script --repo "$REPO_SLUG" --sha "$SHA_A" --on-main false
expect "ordinary branch → only sha-<12>, no push" 0 "\
image=$EXPECTED_IMAGE
tag=sha-0123456789ab
push=false"

# --- 3. semver tag pointing at this commit --------------------------------
run_script --repo "$REPO_SLUG" --sha "$SHA_A" --on-main false --tag v1.2.3
expect "tag v1.2.3 at this sha → sha-*, 1.2.3, 1.2 (never latest), push" 0 "\
image=$EXPECTED_IMAGE
tag=sha-0123456789ab
tag=1.2.3
tag=1.2
push=true"

# A release tag whose commit also happens to be the tip of main gets both sets.
run_script --repo "$REPO_SLUG" --sha "$SHA_A" --on-main true --tag v1.2.3
expect "tag v1.2.3 on tip of main → sha-*, main, latest, 1.2.3, 1.2" 0 "\
image=$EXPECTED_IMAGE
tag=sha-0123456789ab
tag=main
tag=latest
tag=1.2.3
tag=1.2
push=true"

# --- 4. tags that are not semver ------------------------------------------
run_script --repo "$REPO_SLUG" --sha "$SHA_A" --on-main false --tag vtest --tag v1.2
expect "non-semver tags (vtest, v1.2) → only sha-<12>, no push" 0 "\
image=$EXPECTED_IMAGE
tag=sha-0123456789ab
push=false"

run_script --repo "$REPO_SLUG" --sha "$SHA_A" --on-main false --tag v1.2.3-rc1
expect "pre-release tag v1.2.3-rc1 → only sha-<12> (not a release)" 0 "\
image=$EXPECTED_IMAGE
tag=sha-0123456789ab
push=false"

# --- 5. repository name case ----------------------------------------------
run_script --repo "MaoBui2907/LLM-Router-RS" --sha "$SHA_A" --on-main true
expect "uppercase repo → lowercase image= reference" 0 "\
image=ghcr.io/maobui2907/llm-router-rs
tag=sha-0123456789ab
tag=main
tag=latest
push=true"

# --- 6. sha- tag: exactly 12 hex characters --------------------------------
run_script --repo "$REPO_SLUG" --sha "$SHA_B" --on-main false
sha_tag="$(printf '%s\n' "$OUT" | sed -n 's/^tag=//p' | head -n1)"
if [ "$sha_tag" = "sha-fedcba987654" ]; then
  ok "sha- tag is sha-fedcba987654 (12 hex of $SHA_B)"
else
  fail "sha- tag: expected sha-fedcba987654, got '$sha_tag'"
fi
if [ "${#sha_tag}" -eq 16 ]; then
  ok "sha- tag length = 16 chars (sha- + 12 hex)"
else
  fail "sha- tag length: expected 16, got ${#sha_tag}"
fi

# Uppercase input SHA is normalised, not rejected.
run_script --repo "$REPO_SLUG" --sha "$(printf '%s' "$SHA_A" | tr '[:lower:]' '[:upper:]')" --on-main false
expect "uppercase sha input → same lowercase sha-<12>" 0 "\
image=$EXPECTED_IMAGE
tag=sha-0123456789ab
push=false"

# --- 7. bad input is rejected --------------------------------------------
expect_rejected "short sha ('abc123') rejected" --repo "$REPO_SLUG" --sha "abc123" --on-main true
expect_rejected "empty sha rejected" --repo "$REPO_SLUG" --sha "" --on-main true
expect_rejected "sha with 41 hex chars rejected" --repo "$REPO_SLUG" --sha "${SHA_A}f" --on-main true
expect_rejected "non-hex sha rejected" --repo "$REPO_SLUG" --sha "0123456789zzzzzz0123456789abcdef01234567" --on-main true
expect_rejected "empty repo rejected" --repo "" --sha "$SHA_A" --on-main true
expect_rejected "repo without owner rejected" --repo "llm-router-rs" --sha "$SHA_A" --on-main true
expect_rejected "repo with empty name rejected" --repo "MaoBui2907/" --sha "$SHA_A" --on-main true
expect_rejected "on-main other than true/false rejected" --repo "$REPO_SLUG" --sha "$SHA_A" --on-main maybe
expect_rejected "unknown flag rejected" --repo "$REPO_SLUG" --sha "$SHA_A" --on-main true --nope

echo
echo "== cd.yml's git → image-tags.sh hand-off (same commands as the workflow) =="

# A throwaway repo so the "tag points at a *different* commit" case is real git,
# not a fake: the workflow only passes tags that `git tag --points-at <sha>`
# returns, and that filter is what has to drop a stale semver tag.
gitrepo="$tmp/repo"
mkdir -p "$gitrepo"
git -C "$gitrepo" init -q --initial-branch=main .
git_commit() {
  git -C "$gitrepo" -c user.name=ci -c user.email=ci@example.invalid \
    commit -q --allow-empty -m "$1"
}
git_commit "first"
COMMIT_1="$(git -C "$gitrepo" rev-parse HEAD)"
git -C "$gitrepo" tag v1.2.3
git -C "$gitrepo" tag -a v3.4.5 -m "annotated release"
git_commit "second"
COMMIT_2="$(git -C "$gitrepo" rev-parse HEAD)"

# resolve <sha> <on-main>: exactly what cd.yml does in `resolve refs`.
resolve() {
  local sha="$1" on_main="$2" t args=()
  args=(--repo "$REPO_SLUG" --sha "$sha" --on-main "$on_main")
  while IFS= read -r t; do
    [ -n "$t" ] || continue
    args+=(--tag "$t")
  done < <(git -C "$gitrepo" tag --points-at "$sha")
  run_script "${args[@]}"
}

resolve "$COMMIT_1" false
expect "semver tags at this sha (incl. annotated) → sha-*, 1.2.3, 1.2, 3.4.5, 3.4" 0 "\
image=$EXPECTED_IMAGE
tag=sha-${COMMIT_1:0:12}
tag=1.2.3
tag=1.2
tag=3.4.5
tag=3.4
push=true"

resolve "$COMMIT_2" false
expect "newer commit with v1.2.3 pointing elsewhere → only sha-${COMMIT_2:0:12}" 0 "\
image=$EXPECTED_IMAGE
tag=sha-${COMMIT_2:0:12}
push=false"

# Tip of main is decided by comparing HEAD with origin/main, not by a branch name.
git -C "$gitrepo" update-ref refs/remotes/origin/main "$COMMIT_2"
on_main=false
if [ "$(git -C "$gitrepo" rev-parse HEAD)" = "$(git -C "$gitrepo" rev-parse refs/remotes/origin/main)" ]; then
  on_main=true
fi
resolve "$COMMIT_2" "$on_main"
expect "HEAD == origin/main → main + latest tags" 0 "\
image=$EXPECTED_IMAGE
tag=sha-${COMMIT_2:0:12}
tag=main
tag=latest
push=true"

# --- summary --------------------------------------------------------------
echo
if [ "$fails" -ne 0 ]; then
  echo "FAILED: $fails of $checks checks failed" >&2
  exit 1
fi
echo "PASSED: all $checks checks passed"
