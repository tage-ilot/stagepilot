#!/bin/bash
# Source this file (it also runs standalone and prints the values). The store version and build number of the Mac App Store build,
# computed from the repository so no version is written down in this folder:
#   STAGEPILOT_VERSION            desktop/package.json "version" (must equal tauri.conf.json and desktop/src-tauri/Cargo.toml)
#   STAGEPILOT_MARKETING_VERSION  its x.y.z part: Apple's CFBundleShortVersionString accepts digits and dots only, so a pre-release
#                                 suffix ("-rc.1") is dropped here, and sign_and_export.sh refuses to export a pre-release for the store
#   STAGEPILOT_PRERELEASE         the suffix ("rc.1") or empty
#   STAGEPILOT_BUILD_NUMBER       CFBundleVersion: a plain integer that only grows. STAGEPILOT_BUILD_NUMBER from the environment wins
#                                 (to repeat a number, or to go above one already uploaded); otherwise it is the number of minutes
#                                 since 2026-01-01 00:00 UTC (about 500 000 a year, 6 digits today), so every later build is higher with
#                                 no counter file to keep, and App Store Connect's "higher than the last upload of this version" holds.
_sp_root="$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")/.." && pwd)"
_sp_ver() { sed -n 's/^[[:space:]]*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$1" | head -1; }
STAGEPILOT_VERSION="$(_sp_ver "$_sp_root/desktop/package.json")"
_sp_tauri="$(_sp_ver "$_sp_root/desktop/src-tauri/tauri.conf.json")"
_sp_cargo="$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$_sp_root/desktop/src-tauri/Cargo.toml" | head -1)"
if [[ -z "$STAGEPILOT_VERSION" || "$STAGEPILOT_VERSION" != "$_sp_tauri" || "$STAGEPILOT_VERSION" != "$_sp_cargo" ]]; then
  echo "version.sh: versions disagree: package.json='$STAGEPILOT_VERSION' tauri.conf.json='$_sp_tauri' Cargo.toml='$_sp_cargo'" >&2
  return 1 2>/dev/null || exit 1
fi
if [[ ! "$STAGEPILOT_VERSION" =~ ^([0-9]+\.[0-9]+\.[0-9]+)(-([0-9A-Za-z.-]+))?$ ]]; then
  echo "version.sh: '$STAGEPILOT_VERSION' is not x.y.z or x.y.z-suffix" >&2
  return 1 2>/dev/null || exit 1
fi
STAGEPILOT_MARKETING_VERSION="${BASH_REMATCH[1]}"
STAGEPILOT_PRERELEASE="${BASH_REMATCH[3]}"
if [[ -z "${STAGEPILOT_BUILD_NUMBER:-}" ]]; then
  STAGEPILOT_BUILD_NUMBER=$(( ( $(date -u +%s) - 1767225600 ) / 60 ))   # 1767225600 = 2026-01-01T00:00:00Z
fi
if [[ ! "$STAGEPILOT_BUILD_NUMBER" =~ ^[1-9][0-9]*$ ]]; then
  echo "version.sh: build number '$STAGEPILOT_BUILD_NUMBER' is not a plain positive integer" >&2
  return 1 2>/dev/null || exit 1
fi
export STAGEPILOT_VERSION STAGEPILOT_MARKETING_VERSION STAGEPILOT_PRERELEASE STAGEPILOT_BUILD_NUMBER
if [[ "${BASH_SOURCE[0]:-$0}" == "$0" ]]; then
  echo "version=$STAGEPILOT_VERSION marketing=$STAGEPILOT_MARKETING_VERSION prerelease=${STAGEPILOT_PRERELEASE:-none} build=$STAGEPILOT_BUILD_NUMBER"
fi
