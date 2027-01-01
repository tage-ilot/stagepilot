#!/usr/bin/env bash
# Build only the direct-download Mac helper, for the native Tauri build's architecture.
# With --bundle, pass the resource mapping on top of the ordinary Tauri config.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SOURCE="$ROOT/desktop/macos/stage-lyrics"
OUT="$ROOT/desktop/src-tauri/resources/gliding-lyrics"
if [[ "$(uname -s)" != Darwin ]]; then
  echo 'Gliding lyrics packaging requires macOS.' >&2
  exit 1
fi
ARCH="$(uname -m)"
case "$ARCH" in arm64|x86_64) ;; *) echo "Unsupported macOS architecture: $ARCH" >&2; exit 1 ;; esac
if [[ $# -ne 0 && ( $# -ne 2 || "$1" != --bundle ) ]]; then
  echo 'Usage: stage_macos_lyrics.sh [--bundle TAURI_CONFIG]' >&2
  exit 2
fi
EXTRA=()
if [[ -f "$SOURCE/build.sh" ]]; then
  mkdir -p "$OUT"
  rm -f "$OUT/stagepilot-stage" "$OUT/Syphon.LICENSE"
  bash "$SOURCE/build.sh" "$OUT/stagepilot-stage" "$ARCH"
  test -x "$OUT/stagepilot-stage"
  test "$(lipo -archs "$OUT/stagepilot-stage")" = "$ARCH"
  codesign --force --sign - --options runtime --identifier org.stagepilot.helper.stagepilot-stage "$OUT/stagepilot-stage"
  test -s "$SOURCE/Syphon.LICENSE"
  cp "$SOURCE/Syphon.LICENSE" "$OUT/Syphon.LICENSE"
  EXTRA=(--config '{"bundle":{"resources":{"resources/gliding-lyrics/stagepilot-stage":"stagepilot-stage","resources/gliding-lyrics/Syphon.LICENSE":"ThirdPartyNotices/Syphon.LICENSE"}}}')
else
  echo 'Gliding lyrics helper source is not in this checkout; building without it.' >&2
fi
if [[ $# -eq 2 ]]; then
  cd "$ROOT/desktop"
  exec ./node_modules/.bin/tauri build --config "$2" ${EXTRA[@]+"${EXTRA[@]}"}
fi
