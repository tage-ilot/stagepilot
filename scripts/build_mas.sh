#!/usr/bin/env bash
# Builds the Mac App Store edition of StagePilot (docs/mac-app-store.md): a universal (arm64 + x86_64) StagePilot.app, sandbox-ready, with
# the bundled cloudflared signed as a child of the sandbox. Xcode (macos-appstore/) signs the main app, embeds the provisioning profile
# and archives; this script does everything before that.
#
#   scripts/build_mas.sh                  build, sign cloudflared with $CODE_SIGN_IDENTITY, stage the app in $OUT
#   scripts/build_mas.sh --adhoc          the same with an ad-hoc signature everywhere, and the sandbox applied to the main app too,
#                                         so the app can be run from the Finder to see how it behaves inside the sandbox
#   scripts/build_mas.sh --check          no build: checks that every file the build needs is there and well formed (runs anywhere)
#
# Environment: CODE_SIGN_IDENTITY (the certificate name or hash Xcode signs with, for example "Apple Distribution: ..."; required
# unless --adhoc or --check), OUT (default desktop/src-tauri/target/mas), STAGEPILOT_SKIP_CLOUDFLARED_DOWNLOAD=1 (use the cloudflared
# already staged in desktop/src-tauri/resources). The only network access is the checksummed download of cloudflared
# (scripts/stage_cloudflared.py), which is the already vendored staging; nothing else is fetched (npm and cargo use what is installed).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TAURI="$ROOT/desktop/src-tauri"
MAS="$TAURI/mas"
OUT="${OUT:-$TAURI/target/mas}"
CHILD_ID="org.stagepilot.cloudflared"
MODE="release"
case "${1:-}" in
  "") ;;
  --adhoc) MODE="adhoc" ;;
  --check) MODE="check" ;;
  *) echo "Usage: build_mas.sh [--adhoc|--check]" >&2; exit 2 ;;
esac

fail() { echo "build_mas: $*" >&2; exit 1; }

# plist_has FILE KEY: the key is in the (XML) plist. Reads the text only, so it works on every OS.
plist_has() { grep -q "<key>$2</key>" "$1"; }

check_files() {
  local f
  for f in tauri.mas.conf.json mas/entitlements.plist mas/entitlements.child.plist mas/Info.plist mas/PrivacyInfo.xcprivacy capabilities-mas/default.json; do
    [[ -s "$TAURI/$f" ]] || fail "missing $TAURI/$f"
  done
  for f in entitlements.plist entitlements.child.plist Info.plist PrivacyInfo.xcprivacy; do
    if command -v plutil >/dev/null 2>&1; then plutil -lint "$MAS/$f" >/dev/null || fail "$MAS/$f is not a valid plist"
    else python3 -c 'import plistlib,sys; plistlib.load(open(sys.argv[1],"rb"))' "$MAS/$f" || fail "$MAS/$f is not a valid plist"; fi
  done
  plist_has "$MAS/entitlements.plist" com.apple.security.app-sandbox || fail "the app entitlements have no sandbox"
  plist_has "$MAS/entitlements.child.plist" com.apple.security.inherit || fail "the child entitlements have no inherit"
  ! plist_has "$MAS/entitlements.plist" com.apple.security.automation.apple-events || fail "apple-events does not belong in the sandboxed app"
  ! plist_has "$MAS/entitlements.plist" com.apple.security.inherit || fail "inherit belongs to the child only"
  [[ -f "$ROOT/scripts/stage_cloudflared.py" ]] || fail "missing scripts/stage_cloudflared.py"
}

check_files
if [[ "$MODE" == "check" ]]; then echo "build_mas: files check out"; exit 0; fi

[[ "$(uname -s)" == "Darwin" ]] || fail "the App Store edition is built on a Mac"
IDENTITY="${CODE_SIGN_IDENTITY:-}"
if [[ "$MODE" == "adhoc" ]]; then IDENTITY="-"; fi
[[ -n "$IDENTITY" ]] || fail "CODE_SIGN_IDENTITY is not set (or use --adhoc for a local run)"
for target in aarch64-apple-darwin x86_64-apple-darwin; do
  rustup target list --installed 2>/dev/null | grep -qx "$target" || fail "rust target $target is not installed (rustup target add $target)"
done

# 1. The window (the same one for both editions; this one knows it is the App Store edition), the help book, the cloudflared that
#    goes inside (arm64 + x86_64 in one file, checksummed).
export VITE_STAGEPILOT_EDITION=mas
node "$ROOT/scripts/build_macos_help.mjs"
if [[ "${STAGEPILOT_SKIP_CLOUDFLARED_DOWNLOAD:-}" != "1" ]]; then
  python3 "$ROOT/scripts/stage_cloudflared.py" --universal
fi
[[ -x "$TAURI/resources/cloudflared" ]] || fail "desktop/src-tauri/resources/cloudflared is not staged"
lipo -archs "$TAURI/resources/cloudflared" | tr ' ' '\n' | sort | tr '\n' ' ' | grep -qx "arm64 x86_64 " \
  || fail "the staged cloudflared is not universal (arm64 x86_64)"

# 2. The app. `tauri build` builds the frontend through beforeBuildCommand (with VITE_STAGEPILOT_EDITION=mas above), compiles the
#    shell for both architectures without the updater (`--no-default-features --features mas`), and joins them.
(cd "$ROOT/desktop" && npx tauri build --target universal-apple-darwin --bundles app \
  --config src-tauri/tauri.mas.conf.json --features mas -- --no-default-features)
APP="$TAURI/target/universal-apple-darwin/release/bundle/macos/StagePilot.app"
[[ -d "$APP" ]] || fail "the build did not produce $APP"
INFO="$APP/Contents/Info.plist"

# 3. Info.plist: the direct-download edition's Apple Events text does not belong in the App Store edition.
if /usr/libexec/PlistBuddy -c "Print :NSAppleEventsUsageDescription" "$INFO" >/dev/null 2>&1; then
  /usr/libexec/PlistBuddy -c "Delete :NSAppleEventsUsageDescription" "$INFO"
fi
! /usr/libexec/PlistBuddy -c "Print :NSAppleEventsUsageDescription" "$INFO" >/dev/null 2>&1 || fail "NSAppleEventsUsageDescription is still in Info.plist"
for key in LSApplicationCategoryType ITSAppUsesNonExemptEncryption LSMinimumSystemVersion NSMicrophoneUsageDescription NSLocalNetworkUsageDescription; do
  /usr/libexec/PlistBuddy -c "Print :$key" "$INFO" >/dev/null 2>&1 || fail "Info.plist has no $key"
done
[[ -f "$APP/Contents/Resources/PrivacyInfo.xcprivacy" ]] || fail "PrivacyInfo.xcprivacy is not in the bundle"
# Nothing that updates or installs the app may be in the bundle.
! find "$APP" -iname '*updater*' | grep -q . || fail "an updater is in the bundle"

# 4. cloudflared: the one program StagePilot starts. A sandboxed app may run only a child that carries sandbox + inherit; the child is
#    signed first (inside-out), then the main app (by Xcode, or below for --adhoc).
CHILD="$APP/Contents/Resources/cloudflared"
[[ -f "$CHILD" ]] || fail "cloudflared is not in the bundle"
SIGN=(codesign --force --sign "$IDENTITY")
if [[ "$MODE" != "adhoc" ]]; then SIGN+=(--timestamp --options runtime); fi
"${SIGN[@]}" --identifier "$CHILD_ID" --entitlements "$MAS/entitlements.child.plist" "$CHILD"
codesign -d --entitlements - "$CHILD" 2>&1 | grep -q "com.apple.security.inherit" || fail "cloudflared did not get the inherit entitlement"

# 5. A local sandboxed run: the main app signed ad hoc with the sandbox, without the Keychain access group (that one needs a profile).
if [[ "$MODE" == "adhoc" ]]; then
  TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT
  cp "$MAS/entitlements.plist" "$TMP/app.plist"
  /usr/libexec/PlistBuddy -c "Delete :keychain-access-groups" "$TMP/app.plist"
  codesign --force --sign - --identifier org.stagepilot.desktop --entitlements "$TMP/app.plist" "$APP"
fi

# 6. Stage.
rm -rf "$OUT/StagePilot.app"; mkdir -p "$OUT"
ditto "$APP" "$OUT/StagePilot.app"
echo "build_mas: staged $OUT/StagePilot.app ($MODE). Xcode signs the main app with desktop/src-tauri/mas/entitlements.plist."
