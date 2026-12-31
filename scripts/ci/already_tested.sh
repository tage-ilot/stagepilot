#!/usr/bin/env bash
# Decides what a CI run still has to test. Writes two outputs:
#
#   skip=true     this exact commit already passed this workflow on its pull request (or a manual run), so a push to main that only moves
#                 main to it tests nothing twice.
#   native=false  the push is a release commit that changes nothing but versions, the changelog and helper signatures: its parent was
#                 tested on macOS and Windows, and the release workflow validates the tag there again before it publishes.
#
# Anything that cannot be read or proven means: run everything. A pull request run tests the merge of the branch into main. When main is
# then moved forward to the branch's head, that merge and the head are the same files, so the result holds for main too. A merge commit is
# another commit: it has no run yet and is tested.
#
#   already_tested.sh WORKFLOW_FILE [CACHE_KEY_PREFIX...]
#
# With cache key prefixes, a push is skipped only while main has a cache for each and the files that name the cache did not change: only a
# run on main can save a cache that every branch may use.
#
# Environment: GH_TOKEN, GITHUB_REPOSITORY, GITHUB_SHA, GITHUB_EVENT_NAME, GITHUB_OUTPUT; BEFORE and MESSAGE from the push event.
set -uo pipefail

workflow="${1:?usage: already_tested.sh WORKFLOW_FILE [CACHE_KEY_PREFIX...]}"
shift
repo="${GITHUB_REPOSITORY:?}"
sha="${GITHUB_SHA:?}"
skip=false
native=true

finish() {
  echo "skip=$skip native=$native: $1"
  printf 'skip=%s\nnative=%s\n' "$skip" "$native" >> "${GITHUB_OUTPUT:?}"
  exit 0
}

[ "${GITHUB_EVENT_NAME:-}" = push ] || finish "not a push, everything runs"

# The files this push changes; empty when they cannot be read, or when there are too many to be listed.
before="${BEFORE:-}"
changed=""
if [[ "$before" =~ ^[0-9a-f]{40}$ ]] && [[ ! "$before" =~ ^0+$ ]]; then
  changed="$(gh api "repos/$repo/compare/$before...$sha" --jq 'if .status == "ahead" and (.files | length) < 300 then .files[].filename else empty end' 2>/dev/null)" || changed=""
fi
[ -n "$changed" ] || finish "the changed files are not known, everything runs"

title="${MESSAGE:-}"
title="${title%%$'\n'*}"
release_files='^(CHANGELOG\.md|(frontend|desktop)/package(-lock)?\.json|desktop/src-tauri/(Cargo\.(toml|lock)|tauri\.conf\.json)|crates/stagepilot-[a-z]+/assets/[a-z-]+/SHA256SUMS(\.sig)?)$'
if [[ "$title" =~ ^Release\ StagePilot\ v[0-9]+\.[0-9]+\.[0-9]+(-(alpha|beta|rc)\.[0-9]+)?$ ]] &&
  ! grep -qvE "$release_files" <<< "$changed"; then
  native=false
  finish "a release commit, macOS and Windows are left to the release workflow"
fi

passed="$(gh api "repos/$repo/actions/workflows/$workflow/runs?head_sha=$sha&status=success&per_page=50" \
  --jq "[.workflow_runs[] | select((.event == \"pull_request\" or .event == \"workflow_dispatch\") and .head_sha == \"$sha\" and .head_repository.full_name == \"$repo\")] | length" 2>/dev/null)" || passed=""
[[ "$passed" =~ ^[1-9][0-9]*$ ]] || finish "no green run for this commit yet"

if [ $# -gt 0 ]; then
  if grep -qE '^(Cargo\.(toml|lock)|\.cargo/config\.toml|rust-toolchain\.toml)$' <<< "$changed"; then
    finish "the cache key changed, main has to save new caches"
  fi
  for prefix in "$@"; do
    count="$(gh api "repos/$repo/actions/caches?ref=refs/heads/main&key=$prefix" --jq .total_count 2>/dev/null)" || count=""
    [[ "$count" =~ ^[1-9][0-9]*$ ]] || finish "main has no cache $prefix*, this run saves one"
  done
fi

skip=true
finish "this commit already passed $workflow"
