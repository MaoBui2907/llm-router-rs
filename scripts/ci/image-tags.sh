#!/usr/bin/env bash
#
# Container image references for the new commit (HYP-327 D3).
#
# The whole tag scheme lives here — pure bash, no docker, no network, no git —
# so it can be tested before `.github/workflows/cd.yml` ever runs. `cd.yml` is
# triggered by `workflow_run`, which only fires for a workflow that exists on the
# default branch, so post-merge is the first moment the workflow itself can be
# exercised; everything decidable in advance has to be decided here.
#
# The workflow computes the two git facts and passes them in:
#   --on-main true|false    HEAD is exactly origin/main (tip of the main branch)
#   --tag <name>            a tag that `git tag --points-at <sha>` says points at
#                           this exact commit (repeatable)
# `workflow_run.head_branch` is deliberately *not* used to tell a branch push
# from a tag push: its semantics for tag runs are not reliable enough.
#
# stdout, one KEY=value per line:
#   image=ghcr.io/<owner>/<name>     lowercase, always
#   tag=<tag>                        one line per tag, in publish order
#   push=true|false                  false when this ref is not a release ref
#
# exit 1 with a message on stderr for bad input (sha not 40 hex, empty repo, …).
set -euo pipefail

usage() {
  cat >&2 <<'EOF'
usage: image-tags.sh --repo <owner/name> --sha <40-hex> --on-main true|false [--tag <name>]...
EOF
}

die() {
  echo "image-tags: $*" >&2
  exit 1
}

repo=""
sha=""
on_main=""
tags=()

while [ "$#" -gt 0 ]; do
  case "$1" in
    --repo)
      [ "$#" -ge 2 ] || { usage; die "--repo needs a value"; }
      repo="$2"
      shift 2
      ;;
    --sha)
      [ "$#" -ge 2 ] || { usage; die "--sha needs a value"; }
      sha="$2"
      shift 2
      ;;
    --on-main)
      [ "$#" -ge 2 ] || { usage; die "--on-main needs a value"; }
      on_main="$2"
      shift 2
      ;;
    --tag)
      [ "$#" -ge 2 ] || { usage; die "--tag needs a value"; }
      tags+=("$2")
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      usage
      die "unknown argument: $1"
      ;;
  esac
done

# --- input validation -------------------------------------------------------
[ -n "$repo" ] || die "--repo is required (owner/name)"
case "$repo" in
  */*) ;;
  *) die "--repo must be <owner>/<name>, got: '$repo'" ;;
esac
owner="${repo%%/*}"
name="${repo#*/}"
[ -n "$owner" ] || die "--repo has an empty owner: '$repo'"
[ -n "$name" ] || die "--repo has an empty name: '$repo'"

[ -n "$sha" ] || die "--sha is required (40 hex characters)"
if ! printf '%s' "$sha" | grep -Eq '^[0-9a-fA-F]{40}$'; then
  die "--sha must be 40 hex characters, got: '$sha'"
fi
sha="$(printf '%s' "$sha" | tr '[:upper:]' '[:lower:]')"

case "$on_main" in
  true|false) ;;
  *) die "--on-main must be 'true' or 'false', got: '$on_main'" ;;
esac

# --- image reference --------------------------------------------------------
# OCI repository names are lowercase: GitHub's owner/name keep their case, so
# the ref would be rejected (or silently mismatched) without this.
image="ghcr.io/$(printf '%s/%s' "$owner" "$name" | tr '[:upper:]' '[:lower:]')"

# --- tags -------------------------------------------------------------------
# Always: the immutable per-commit tag, first 12 hex of the SHA. Short enough to
# type in a rollback, long enough to stay unique in practice; the full SHA still
# lands in the `org.opencontainers.image.revision` label for exact pinning.
short="${sha:0:12}"
out_tags=("sha-$short")
release=false

add_tag() {
  local t="$1" existing
  for existing in ${out_tags[@]+"${out_tags[@]}"}; do
    [ "$existing" = "$t" ] && return 0
  done
  out_tags+=("$t")
}

if [ "$on_main" = true ]; then
  # Moving tags: only for the tip of main, the one commit that is "current".
  add_tag main
  add_tag latest
  release=true
fi

# Release tags: an exact vX.Y.Z pointing at this commit gets the semver tags.
# Two components (`v1.2`) and anything else (`vtest`, `v1.2.3-rc1`) are not
# releases here: they fall through to the sha-* tag only. A tagged build never
# gets `latest` — that stays reserved for the moving main tag.
semver_re='^v([0-9]+)\.([0-9]+)\.([0-9]+)$'
for t in ${tags[@]+"${tags[@]}"}; do
  if [[ $t =~ $semver_re ]]; then
    major="${BASH_REMATCH[1]}"
    minor="${BASH_REMATCH[2]}"
    patch="${BASH_REMATCH[3]}"
    add_tag "$major.$minor.$patch"
    add_tag "$major.$minor"
    release=true
  fi
done

# --- output -----------------------------------------------------------------
printf 'image=%s\n' "$image"
for t in "${out_tags[@]}"; do
  printf 'tag=%s\n' "$t"
done
# A release ref is pushable; anything else (a branch that is not main, a
# non-semver tag) resolves to the sha-* tag only and is *not* pushed, so a
# stray branch push cannot burn the 500 MB GHCR storage quota.
if [ "$release" = true ]; then
  printf 'push=true\n'
else
  printf 'push=false\n'
fi
