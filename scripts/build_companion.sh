#!/usr/bin/env bash
# Builds "StagePilot Companion.app" (bundle id org.stagepilot.companion) and its DMG. Tauri-less on purpose: the app is a tiny
# AppKit program (crates/stagepilot-companion/macos/Shell.swift) around the Rust engine (the stagepilot-companion binary).
#
#   scripts/build_companion.sh [--out DIR] [--single-arch] [--adhoc | --identity "Developer ID Application: ..." [--keychain KC] [--notarize]]
#   scripts/build_companion.sh --dry-run          prints the plan; runs nothing, needs no macOS
#
#   (no signing option)  builds the unsigned bundle only (a Mac refuses to run an unsigned bundle you downloaded; for local work)
#   --adhoc              ad-hoc signed: runs on THIS Mac only; its Accessibility permission does not survive a rebuild
#   --identity           Developer ID signed with the Hardened Runtime (scripts/sign_macos_bundle.sh --hardened)
#   --notarize           also notarize and staple the app and the DMG (scripts/notarize_macos_release.sh --no-updater);
#                        needs APPLE_NOTARY_KEY_P8_BASE64, APPLE_NOTARY_KEY_ID, APPLE_NOTARY_ISSUER_ID in the environment
#   --single-arch        this Mac's architecture only (faster; the release is universal: arm64 + x86_64)
#
# Output: <out>/StagePilot Companion.app and <out>/StagePilot-Companion_<version>.dmg (default <out>: dist/companion).
# The release workflow attaches the DMG to the GitHub release; nothing here uploads anything.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/.." && pwd)"
CRATE="$ROOT/crates/stagepilot-companion"

OUT="$ROOT/dist/companion" IDENTITY="${STAGEPILOT_CODESIGN_IDENTITY:-}" KEYCHAIN="" ADHOC=0 NOTARIZE=0 SINGLE=0 DRY=0
APP_NAME="StagePilot Companion" APP_ID="org.stagepilot.companion" MIN_MACOS="13.0"
die() { echo "${GITHUB_ACTIONS:+::error::}$*" >&2; exit 1; }
while (($#)); do
  case "$1" in
    --out) OUT="${2:-}"; shift 2 ;;
    --identity) IDENTITY="${2:-}"; shift 2 ;;
    --keychain) KEYCHAIN="${2:-}"; shift 2 ;;
    --adhoc) ADHOC=1; shift ;;
    --notarize) NOTARIZE=1; shift ;;
    --single-arch) SINGLE=1; shift ;;
    --dry-run) DRY=1; shift ;;
    -h | --help) sed -n '2,/^set -euo/p' "${BASH_SOURCE[0]}" | sed '$d' | sed 's/^# \{0,1\}//' >&2; exit 2 ;;
    *) die "Unknown argument: $1" ;;
  esac
done

((ADHOC && ${#IDENTITY} > 0)) && die "--adhoc and --identity cannot be combined."
((NOTARIZE && ADHOC)) && die "--notarize needs a Developer ID identity, not --adhoc."
if ((NOTARIZE)); then
  [[ "$IDENTITY" == "Developer ID Application:"* ]] || die "--notarize needs --identity \"Developer ID Application: ...\" (only Developer ID builds can be notarized)."
fi
[[ -z "$IDENTITY" || "$IDENTITY" == "Developer ID Application:"* ]] || die "--identity must be a \"Developer ID Application: ...\" identity: the Companion is not an App Store app."

VERSION="$(sed -n 's/^version = "\([0-9][0-9.]*\)".*/\1/p' "$CRATE/Cargo.toml" | head -n 1)"
[[ -n "$VERSION" ]] || die "Could not read the Companion's version from $CRATE/Cargo.toml."
APP="$OUT/$APP_NAME.app"
DMG="$OUT/StagePilot-Companion_$VERSION.dmg"
if ((SINGLE)); then TARGETS=(host); else TARGETS=(aarch64-apple-darwin x86_64-apple-darwin); fi
SIGNING="none (unsigned)"
((ADHOC)) && SIGNING="ad hoc"
if [[ -n "$IDENTITY" ]]; then
  SIGNING="Developer ID, Hardened Runtime"
  if ((NOTARIZE)); then SIGNING="$SIGNING, notarized and stapled"; fi
fi

if ((DRY)); then
  cat <<PLAN
== build_companion.sh plan (dry run: nothing is executed) ==
app:      $APP   (bundle id $APP_ID, version $VERSION, macOS $MIN_MACOS or newer)
dmg:      $DMG
signing:  $SIGNING
targets:  ${TARGETS[*]}
steps:
  1. cargo build --release --locked -p stagepilot-companion [--target T]   -> the engine (lipo -create when universal)
  2. swiftc -O crates/stagepilot-companion/macos/Shell.swift [-target T-apple-macos$MIN_MACOS]   -> the app's main program (lipo -create when universal)
  3. $APP/Contents/{MacOS/$APP_NAME, Helpers/stagepilot-companion, Info.plist (version $VERSION), Resources/AppIcon.icns}
  4. sign: scripts/sign_macos_bundle.sh --app-id $APP_ID [--adhoc | --identity ... --hardened --entitlements crates/stagepilot-companion/macos/entitlements.plist]
  5. scripts/make_companion_dmg.sh (the app and a link to /Applications)
  6. [--notarize] scripts/notarize_macos_release.sh --no-updater --dmg-builder scripts/make_companion_dmg.sh
the Companion has no updater: it announces its version and StagePilot says "Update the Companion" when it is too old
PLAN
  exit 0
fi

[[ "$(uname -s)" == "Darwin" ]] || die "The Companion is built on a Mac (swiftc, lipo, codesign and hdiutil are macOS tools). Use --dry-run to read the plan."
for tool in cargo swiftc lipo codesign hdiutil; do
  command -v "$tool" >/dev/null 2>&1 || die "$tool was not found. Install Xcode's command line tools (xcode-select --install) and Rust (rustup)."
done

rm -rf "$APP" "$DMG"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Helpers" "$APP/Contents/Resources"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/stagepilot-companion-build.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

# 1. The engine.
ENGINES=() SHELLS=()
for target in "${TARGETS[@]}"; do
  if [[ "$target" == host ]]; then
    (cd "$ROOT" && cargo build --release --locked -p stagepilot-companion)
    ENGINES+=("$ROOT/target/release/stagepilot-companion")
    swift_target=""
  else
    rustup target add "$target" >/dev/null 2>&1 || true
    (cd "$ROOT" && cargo build --release --locked -p stagepilot-companion --target "$target")
    ENGINES+=("$ROOT/target/$target/release/stagepilot-companion")
    swift_target="${target%%-*}"; [[ "$swift_target" == aarch64 ]] && swift_target=arm64
  fi
  # 2. The app's main program, for the same architecture.
  out="$WORK/shell-${target%%-*}"
  if [[ -n "$swift_target" ]]; then
    swiftc -O -target "$swift_target-apple-macos$MIN_MACOS" -framework AppKit -framework ApplicationServices -framework ServiceManagement \
      -o "$out" "$CRATE/macos/Shell.swift"
  else
    swiftc -O -framework AppKit -framework ApplicationServices -framework ServiceManagement -o "$out" "$CRATE/macos/Shell.swift"
  fi
  SHELLS+=("$out")
done
if ((${#ENGINES[@]} > 1)); then
  lipo -create "${ENGINES[@]}" -output "$APP/Contents/Helpers/stagepilot-companion"
  lipo -create "${SHELLS[@]}" -output "$APP/Contents/MacOS/$APP_NAME"
else
  cp "${ENGINES[0]}" "$APP/Contents/Helpers/stagepilot-companion"
  cp "${SHELLS[0]}" "$APP/Contents/MacOS/$APP_NAME"
fi
chmod 755 "$APP/Contents/Helpers/stagepilot-companion" "$APP/Contents/MacOS/$APP_NAME"

# 3. The bundle's files.
sed "s/@VERSION@/$VERSION/g" "$CRATE/macos/Info.plist" > "$APP/Contents/Info.plist"
if [[ -f "$ROOT/desktop/src-tauri/icons/icon.icns" ]]; then
  cp "$ROOT/desktop/src-tauri/icons/icon.icns" "$APP/Contents/Resources/AppIcon.icns"
  sed -i.bak 's#<key>CFBundleName</key>#<key>CFBundleIconFile</key><string>AppIcon</string><key>CFBundleName</key>#' "$APP/Contents/Info.plist" && rm -f "$APP/Contents/Info.plist.bak"
fi
printf 'APPL????' > "$APP/Contents/PkgInfo"

# 4. Sign, inside-out, with the Companion's own identifier.
if ((ADHOC)); then
  bash "$HERE/sign_macos_bundle.sh" --app "$APP" --adhoc --app-id "$APP_ID"
elif [[ -n "$IDENTITY" ]]; then
  KC=(); [[ -z "$KEYCHAIN" ]] || KC=(--keychain "$KEYCHAIN")
  bash "$HERE/sign_macos_bundle.sh" --app "$APP" --identity "$IDENTITY" ${KC[@]+"${KC[@]}"} --hardened --entitlements "$CRATE/macos/entitlements.plist" --app-id "$APP_ID"
else
  echo "Not signed: this bundle is for looking at only (use --adhoc to run it on this Mac, --identity for a release)."
  exit 0
fi

# 5-6. The DMG, and its notarization.
bash "$HERE/make_companion_dmg.sh" "$APP" "$DMG"
if ((NOTARIZE)); then
  KC=(); [[ -z "$KEYCHAIN" ]] || KC=(--keychain "$KEYCHAIN")
  bash "$HERE/notarize_macos_release.sh" --app "$APP" --dmg "$DMG" --identity "$IDENTITY" ${KC[@]+"${KC[@]}"} --no-updater --dmg-builder "$HERE/make_companion_dmg.sh"
else
  [[ -z "$IDENTITY" ]] || codesign --force --sign "$IDENTITY" ${KEYCHAIN:+--keychain "$KEYCHAIN"} --timestamp "$DMG"
fi
echo "Built $APP and $DMG"
