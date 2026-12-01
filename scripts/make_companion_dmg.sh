#!/usr/bin/env bash
# Makes the StagePilot Companion's DMG from a (signed, and later stapled) StagePilot Companion.app:
#   make_companion_dmg.sh <path-to-StagePilot Companion.app> <path-to-output.dmg>
# The DMG holds the app and a link to /Applications, nothing else (no installer, no uninstaller: dragging the app to the
# Trash removes it; the Companion's own data folder is named in docs/mac-app-store.md).
# Used by build_companion.sh, and by notarize_macos_release.sh --no-updater --dmg-builder to rebuild the DMG around the STAPLED app.
set -euo pipefail
(($# == 2)) || { echo "Usage: $0 <StagePilot Companion.app> <output.dmg>" >&2; exit 2; }
APP="$1" DMG="$2"
[[ -d "$APP" ]] || { echo "Missing app bundle: $APP" >&2; exit 1; }
STAGE="$(mktemp -d "${TMPDIR:-/tmp}/stagepilot-companion-dmg.XXXXXX")"
trap 'rm -rf "$STAGE"' EXIT
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
# Subtractive only: a quarantine flag or resource fork from the build machine must not be baked into the payload.
if command -v xattr >/dev/null 2>&1; then xattr -cr "$STAGE" || echo "warning: could not clear extended attributes on the DMG payload" >&2; fi
rm -f "$DMG"
hdiutil create -volname "StagePilot Companion" -srcfolder "$STAGE" -ov -format UDZO "$DMG" -quiet
echo "Made $DMG"
