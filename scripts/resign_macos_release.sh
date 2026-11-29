#!/usr/bin/env bash
# After `tauri build` (ad-hoc), re-sign StagePilot.app with a stable identity, then rebuild the
# pieces that embed it: the updater archive (+ fresh minisign signature) and the DMG.
# Never falls back to ad-hoc: a missing secret fails the build. Two paths, chosen by which
# secrets are configured (scripts/macos_release_secrets.sh; a half-configured set fails):
#
#   developer-id  Developer ID Application identity, Hardened Runtime + entitlements, then
#                 notarization and stapling (scripts/notarize_macos_release.sh).
#   self-signed   the stable "StagePilot Beta Code Signing" identity, no Hardened Runtime, no
#                 notarization (the path every release before the Developer ID cutover used).
#
# Env: developer-id: MACOS_DEVELOPER_ID_P12_BASE64, MACOS_DEVELOPER_ID_P12_PASSWORD,
#        APPLE_NOTARY_KEY_P8_BASE64, APPLE_NOTARY_KEY_ID, APPLE_NOTARY_ISSUER_ID, APPLE_TEAM_ID
#      self-signed:  MACOS_SIGNING_P12_BASE64, MACOS_SIGNING_P12_PASSWORD
#      both:         TAURI_SIGNING_PRIVATE_KEY, TAURI_SIGNING_PRIVATE_KEY_PASSWORD (updater minisign key).
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BUNDLE="${1:-$HERE/../desktop/src-tauri/target/release/bundle}"
SIGNING_PATH="$(bash "$HERE/macos_release_secrets.sh")"
: "${TAURI_SIGNING_PRIVATE_KEY:?TAURI_SIGNING_PRIVATE_KEY is not configured.}"
if [[ "$SIGNING_PATH" == "developer-id" ]]; then
  echo "== macOS signing path: developer-id (Developer ID Application, Hardened Runtime, notarization + stapling) =="
  P12_BASE64="$MACOS_DEVELOPER_ID_P12_BASE64"
  P12_PASSWORD="$MACOS_DEVELOPER_ID_P12_PASSWORD"
else
  echo "== macOS signing path: self-signed (stable StagePilot identity, no Hardened Runtime, no notarization) =="
  P12_BASE64="$MACOS_SIGNING_P12_BASE64"
  P12_PASSWORD="$MACOS_SIGNING_P12_PASSWORD"
fi

APP="$BUNDLE/macos/StagePilot.app"
[[ -d "$APP" ]] || { echo "Missing $APP" >&2; exit 1; }
WORK="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/sp-resign.XXXXXX")"
KC="$WORK/signing.keychain-db"
KCPASS="$(uuidgen)"
echo "::add-mask::$KCPASS"
ORIG_KEYCHAINS="$(security list-keychains -d user | tr -d '"' | tr '\n' ' ')"
cleanup() {
  # shellcheck disable=SC2086
  security list-keychains -d user -s $ORIG_KEYCHAINS 2>/dev/null || true
  security delete-keychain "$KC" 2>/dev/null || true
  rm -rf "$WORK"
}
trap cleanup EXIT

printf '%s' "$P12_BASE64" | base64 --decode > "$WORK/id.p12"
security create-keychain -p "$KCPASS" "$KC"
security set-keychain-settings -lut 3600 "$KC"
security unlock-keychain -p "$KCPASS" "$KC"
security import "$WORK/id.p12" -k "$KC" -P "$P12_PASSWORD" -T /usr/bin/codesign >/dev/null
security set-key-partition-list -S apple-tool:,apple: -s -k "$KCPASS" "$KC" >/dev/null
# shellcheck disable=SC2086
security list-keychains -d user -s "$KC" $ORIG_KEYCHAINS
rm -f "$WORK/id.p12"

if [[ "$SIGNING_PATH" == "developer-id" ]]; then
  # The identity must be a Developer ID Application certificate of OUR team; anything else
  # (a wrong-team or self-signed certificate in the .p12) fails here, before signing. No -v:
  # the intermediate certificate may be absent from the runner, and codesign then says so itself.
  IDENTITY="$(security find-identity -p codesigning "$KC" |
    sed -n 's/^[[:space:]]*[0-9]*) [0-9A-Fa-f]* "\(Developer ID Application: .* ('"$APPLE_TEAM_ID"')\)".*/\1/p' | head -n 1)"
  [[ -n "$IDENTITY" ]] || {
    echo "No valid \"Developer ID Application: ... ($APPLE_TEAM_ID)\" identity found in the imported certificate." >&2
    exit 1
  }
  echo "Signing identity: $IDENTITY"
  bash "$HERE/sign_macos_bundle.sh" --app "$APP" --identity "$IDENTITY" --keychain "$KC" \
    --hardened --entitlements "$HERE/../desktop/src-tauri/entitlements.plist"
  ARCHIVE="$(find "$BUNDLE/macos" -maxdepth 1 -type f -name '*.app.tar.gz' -print -quit)"
  [[ -n "$ARCHIVE" ]] || { echo "Updater archive not found." >&2; exit 1; }
  for dmg in "$BUNDLE"/dmg/*.dmg; do
    bash "$HERE/notarize_macos_release.sh" --app "$APP" --dmg "$dmg" --archive "$ARCHIVE" \
      --identity "$IDENTITY" --keychain "$KC"
  done
  echo "Signed with Developer ID, notarized and stapled the app, updater archive and DMG."
  exit 0
fi

IDENTITY="StagePilot Beta Code Signing"
security find-identity -p codesigning "$KC" | grep -q "$IDENTITY" || { echo "Signing identity not found after import." >&2; exit 1; }

bash "$HERE/sign_macos_bundle.sh" --app "$APP" --identity "$IDENTITY" --keychain "$KC"

# Updater archive: same layout Tauri produces (StagePilot.app at the archive root).
ARCHIVE="$(find "$BUNDLE/macos" -maxdepth 1 -type f -name '*.app.tar.gz' -print -quit)"
[[ -n "$ARCHIVE" ]] || { echo "Updater archive not found." >&2; exit 1; }
rm -f "$ARCHIVE" "$ARCHIVE.sig"
COPYFILE_DISABLE=1 tar -czf "$ARCHIVE" -C "$BUNDLE/macos" StagePilot.app
(cd "$HERE/../desktop" && npx tauri signer sign "$ARCHIVE")
[[ -s "$ARCHIVE.sig" ]] || { echo "Updater signature was not regenerated." >&2; exit 1; }

# DMG: repack the signed app together with the uninstaller.
for dmg in "$BUNDLE"/dmg/*.dmg; do
  STAGEPILOT_SIGNED_APP="$APP" bash "$HERE/inject_macos_uninstaller.sh" "$dmg"
done
echo "Re-signed app, updater archive and DMG with the stable StagePilot identity."
