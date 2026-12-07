#!/usr/bin/env bash
#
# Container image references for the new commit (HYP-327 D3).
#
# The whole tag scheme lives here — pure bash, no docker, no network, no git —
# so it can be tested before `.github/workflows/cd.yml` ever runs. `cd.yml` is
# triggered by `push` to `main` (or a `v*` tag), and GitHub reads the workflow
# files from the pushed commit, so anything decidable in advance is decided and
# tested here rather than in the workflow.
#
# The workflow computes the two git facts and passes them in:
#   --on-main true|false    HEAD is exactly origin/main (tip of the main branch)
#   --tag <name>            a tag that points at this exact commit (repeatable)
# or, in one step, it hands the repository over and this script derives both:
#   --git-dir <path>        `git -C <path>` resolves HEAD, origin/main and tags
# The branch name of the push is deliberately *not* used to decide "on main":
# that is a fact about the commit graph, and a tag push at the tip of main must
# still resolve as `on main` for the semver tag path.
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
     : image-tags.sh --repo <owner/name> --sha <40-hex> --git-dir <path>
EOF
}

die() {
  echo "image-tags: $*" >&2
  exit 1
}

repo=""
sha=""
on_main=""
on_main_set=false
git_dir=""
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
      on_main_set=true
      shift 2
      ;;
    --git-dir)
      [ "$#" -ge 2 ] || { usage; die "--git-dir needs a value"; }
      git_dir="$2"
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
  true|false|'') ;;
  *) die "--on-main must be 'true' or 'false', got: '$on_main'" ;;
esac

# --- git mode ---------------------------------------------------------------
# Resolving the two facts from a repository lives here, not in the workflow: it
# is the part with real edge cases (annotated tags, tags on other commits, a
# missing origin/main), and in the workflow it could only be exercised after the
# merge. `git tag --points-at` alone is not enough — it does not list annotated
# tags on every git version, and a release tag is usually annotated — so every
# tag ref is peeled as well.
tags_pointing_at() {
  local dir="$1" commit="$2" t
  {
    git -C "$dir" tag --points-at "$commit"
    while IFS= read -r t; do
      [ -n "$t" ] || continue
      if [ "$(git -C "$dir" rev-list -n 1 "refs/tags/$t" 2>/dev/null)" = "$commit" ]; then
        printf '%s\n' "$t"
      fi
    done < <(git -C "$dir" tag --list)
  } | sort -u
}

if [ -n "$git_dir" ]; then
  [ "$on_main_set" = false ] || die "--git-dir and --on-main are mutually exclusive"
  [ "${#tags[@]}" -eq 0 ] || die "--git-dir and --tag are mutually exclusive"
  command -v git >/dev/null 2>&1 || die "--git-dir needs git on PATH"
  [ -d "$git_dir" ] || die "--git-dir is not a directory: '$git_dir'"

  head_sha="$(git -C "$git_dir" rev-parse --verify HEAD 2>/dev/null)" \
    || die "no HEAD in --git-dir '$git_dir'"
  [ "$head_sha" = "$sha" ] \
    || die "HEAD in '$git_dir' is $head_sha, not --sha $sha"

  # "Tip of main" is a fact about the commit graph, not about a branch name.
  on_main=false
  if base_sha="$(git -C "$git_dir" rev-parse --verify --quiet origin/main)"; then
    if [ "$head_sha" = "$base_sha" ]; then
      on_main=true
    fi
  fi

  while IFS= read -r t; do
    [ -n "$t" ] || continue
    tags+=("$t")
  done < <(tags_pointing_at "$git_dir" "$sha")
fi

if [ -z "$git_dir" ] && [ "$on_main_set" = false ]; then
  usage
  die "one of --on-main or --git-dir is required"
fi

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
