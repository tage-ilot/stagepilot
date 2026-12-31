#!/usr/bin/env bash
# Before target/ is cached: removes everything built from this workspace (libraries, test binaries, fingerprints) and keeps the compiled
# dependencies. A new checkout rebuilds the workspace crates anyway, and without them the caches of all platforms fit GitHub's limit for the
# repository, so they no longer push each other out.
set -euo pipefail

target="${1:-target/debug}"
[ -d "$target/deps" ] || { echo "nothing to prune in $target"; exit 0; }

echo "before: $(du -sh "$target" | cut -f1)"
rm -rf "$target/incremental" "$target/examples"
find "$target" -maxdepth 1 -type f -delete
hash='????????????????'
cargo metadata --no-deps --format-version 1 |
  jq -r '.packages[] | .name, .targets[].name' | tr -d '\r' | sort -u |
  while IFS= read -r name; do
    under="${name//-/_}"
    # The patterns are meant to expand: 16 characters are the hash cargo adds to a name.
    # shellcheck disable=SC2086
    rm -rf "$target/.fingerprint/$name"-$hash "$target/build/$name"-$hash \
      "$target/deps/$under"-$hash "$target/deps/$under"-$hash.* "$target/deps/lib$under"-$hash.*
  done
echo "after: $(du -sh "$target" | cut -f1)"
