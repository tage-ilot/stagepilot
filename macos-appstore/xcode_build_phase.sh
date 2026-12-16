#!/bin/bash
# Xcode "Run Script" phase of the StagePilot (Mac App Store) target.
# Builds the Rust + web app with Tauri (universal, `mas` config) and copies the result over the stub bundle
# Xcode made, BEFORE Xcode signs it. Signing, entitlements, provisioning, archive and upload stay Xcode's.
set -euo pipefail
ROOT="$(cd "$SRCROOT/.." && pwd)"
TOOLS="${STAGEPILOT_TOOLS:-$HOME/stagepilot-mas/tools}"   # rustup/cargo/node installed in the user folder
export RUSTUP_HOME="${RUSTUP_HOME:-$TOOLS/rustup}" CARGO_HOME="${CARGO_HOME:-$TOOLS/cargo}"
export PATH="$TOOLS/bin:$CARGO_HOME/bin:$TOOLS/node/bin:$PATH"
cd "$ROOT/desktop"
# The repo's own App Store build (universal, `mas` flavor, cloudflared staged and ad-hoc signed as a sandbox child).
# Xcode re-signs everything afterwards with the real identity and the profile.
bash "$ROOT/scripts/build_mas.sh" --adhoc
SRC="$ROOT/desktop/src-tauri/target/mas/StagePilot.app"
[[ -d "$SRC" ]] || { echo "error: $SRC not found" >&2; exit 1; }
# The version Xcode will put on the app (project build settings, from version.sh) must be the version of the app that was just built,
# and the build number a plain integer: a stale generated project cannot ship a wrong version.
source "$SRCROOT/version.sh"
BUILT="$(/usr/libexec/PlistBuddy -c "Print :CFBundleShortVersionString" "$SRC/Contents/Info.plist")"
[[ "$BUILT" == "$STAGEPILOT_VERSION" ]] || { echo "error: the built app says $BUILT, the repository says $STAGEPILOT_VERSION" >&2; exit 1; }
[[ "${MARKETING_VERSION:-}" == "$STAGEPILOT_MARKETING_VERSION" ]] || { echo "error: Xcode's MARKETING_VERSION is '${MARKETING_VERSION:-}', the repository's is $STAGEPILOT_MARKETING_VERSION (run macos-appstore/generate_project.sh)" >&2; exit 1; }
[[ "${CURRENT_PROJECT_VERSION:-}" =~ ^[1-9][0-9]*$ ]] || { echo "error: CURRENT_PROJECT_VERSION '${CURRENT_PROJECT_VERSION:-}' is not a plain integer" >&2; exit 1; }
DST="$TARGET_BUILD_DIR/$FULL_PRODUCT_NAME"
rm -rf "$DST/Contents/MacOS" "$DST/Contents/Resources"
mkdir -p "$DST/Contents"
rsync -a "$SRC/Contents/MacOS" "$SRC/Contents/Resources" "$DST/Contents/"
# keep Xcode's Info.plist (version/build/team come from the project) and add the executable name Tauri used
/usr/libexec/PlistBuddy -c "Set :CFBundleExecutable stagepilot-desktop" "$DST/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Add :NSLocalNetworkUsageDescription string StagePilot looks for Playback on your local network so it can follow your service." "$DST/Contents/Info.plist" 2>/dev/null || true
/usr/libexec/PlistBuddy -c "Add :NSMicrophoneUsageDescription string StagePilot measures how loud the room is while you record lights. It never saves audio." "$DST/Contents/Info.plist" 2>/dev/null || true
/usr/libexec/PlistBuddy -c "Add :CFBundleHelpBookFolder string StagePilot.help" "$DST/Contents/Info.plist" 2>/dev/null || true
/usr/libexec/PlistBuddy -c "Add :CFBundleHelpBookName string org.stagepilot.desktop.help" "$DST/Contents/Info.plist" 2>/dev/null || true
# Keys of the Tauri bundle that Xcode's stub Info.plist does not have: without CFBundleIconFile the app has no icon (App Store Connect
# rejects a macOS build without one) and without NSHighResolutionCapable the window is drawn at 1x on a Retina screen.
SRC_INFO="$SRC/Contents/Info.plist"; DST_INFO="$DST/Contents/Info.plist"
for key in CFBundleIconFile CFBundleDisplayName; do
  v="$(/usr/libexec/PlistBuddy -c "Print :$key" "$SRC_INFO" 2>/dev/null || true)"
  if [[ -n "$v" ]]; then /usr/libexec/PlistBuddy -c "Add :$key string $v" "$DST_INFO" 2>/dev/null || /usr/libexec/PlistBuddy -c "Set :$key $v" "$DST_INFO"; fi
done
/usr/libexec/PlistBuddy -c "Add :NSHighResolutionCapable bool true" "$DST_INFO" 2>/dev/null || /usr/libexec/PlistBuddy -c "Set :NSHighResolutionCapable true" "$DST_INFO"
ICON="$(/usr/libexec/PlistBuddy -c "Print :CFBundleIconFile" "$DST_INFO" 2>/dev/null || true)"
[[ -n "$ICON" && ( -f "$DST/Contents/Resources/$ICON" || -f "$DST/Contents/Resources/$ICON.icns" ) ]] || { echo "error: the bundle has no CFBundleIconFile that exists in Resources" >&2; exit 1; }
# sign the bundled tunnel program as a sandbox child (inherit); the main app is signed by Xcode afterwards
if [[ -f "$DST/Contents/Resources/cloudflared" && -n "${EXPANDED_CODE_SIGN_IDENTITY:-}" ]]; then
  /usr/bin/codesign --force --sign "$EXPANDED_CODE_SIGN_IDENTITY" --entitlements "$ROOT/desktop/src-tauri/mas/entitlements.child.plist" --options runtime "$DST/Contents/Resources/cloudflared" || true
fi
echo "StagePilot app staged into $DST"
