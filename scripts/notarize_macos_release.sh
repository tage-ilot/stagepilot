#!/usr/bin/env bash
# Notarize and staple a Developer-ID-signed StagePilot.app and its DMG, then rebuild everything
# that embeds the app so the shipped files carry the STAPLED app.
#
#   notarize_macos_release.sh --app APP --dmg DMG --identity "Developer ID Application: ..." \
#       [--archive APP.tar.gz] [--keychain KEYCHAIN] [--dry-run]
#       [--no-updater --dmg-builder CMD]      (the StagePilot Companion: no updater archive; CMD APP DMG rebuilds the DMG)
#
# Order of operations (the plan `--dry-run` prints):
#   1. check the app is Hardened-Runtime signed        5. rebuild the updater archive from the STAPLED app
#   2. ditto-zip the app                               6. rebuild the DMG (stapled app + uninstaller)
#   3. notarytool submit --wait, app zip               7. sign the DMG with the Developer ID identity
#   4. stapler staple the app                          8. notarytool submit --wait + stapler staple, DMG
#   9. spctl on the app and the DMG, stapler validate on both
#
# Env (from repository secrets; never printed): APPLE_NOTARY_KEY_P8_BASE64, APPLE_NOTARY_KEY_ID,
# APPLE_NOTARY_ISSUER_ID. The updater re-signing needs TAURI_SIGNING_PRIVATE_KEY (and its
# password) exactly as in resign_macos_release.sh. STAGEPILOT_NOTARY_TIMEOUT overrides 30m.
#
# `--dry-run` only prints the plan and which env names are set; it calls nothing, needs no
# macOS and no secrets: `scripts/notarize_macos_release.sh --dry-run`.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

APP="" DMG="" ARCHIVE="" IDENTITY="${STAGEPILOT_CODESIGN_IDENTITY:-}" KEYCHAIN="" DRY=0 NO_UPDATER=0 DMG_BUILDER=""
TIMEOUT="${STAGEPILOT_NOTARY_TIMEOUT:-30m}"
usage() { sed -n '2,/^set -euo/p' "${BASH_SOURCE[0]}" | sed '$d' | sed 's/^# \{0,1\}//' >&2; exit 2; }
while (($#)); do
  case "$1" in
    --app) APP="${2:-}"; shift 2 ;;
    --dmg) DMG="${2:-}"; shift 2 ;;
    --archive) ARCHIVE="${2:-}"; shift 2 ;;
    --identity) IDENTITY="${2:-}"; shift 2 ;;
    --keychain) KEYCHAIN="${2:-}"; shift 2 ;;
    --dry-run) DRY=1; shift ;;
    --no-updater) NO_UPDATER=1; shift ;;
    --dmg-builder) DMG_BUILDER="${2:-}"; shift 2 ;;
    -h | --help) usage ;;
    *) echo "Unknown argument: $1" >&2; usage ;;
  esac
done

NOTARY_ENV=(APPLE_NOTARY_KEY_P8_BASE64 APPLE_NOTARY_KEY_ID APPLE_NOTARY_ISSUER_ID)

if ((DRY)); then
  : "${APP:=<path>/StagePilot.app}" "${DMG:=<path>/StagePilot.dmg}"
  : "${ARCHIVE:=<path>/StagePilot.app.tar.gz}" "${IDENTITY:=Developer ID Application: <name> (<TEAMID>)}"
  KC_ARG=""; [[ -z "$KEYCHAIN" ]] || KC_ARG=" --keychain <keychain>"
  echo "== notarize_macos_release.sh plan (dry run: nothing is executed) =="
  echo "app:      $APP"
  echo "dmg:      $DMG"
  if ((NO_UPDATER)); then echo "archive:  (none: --no-updater; the DMG is rebuilt by $DMG_BUILDER)"; else echo "archive:  $ARCHIVE"; fi
  echo "identity: $IDENTITY"
  echo "timeout:  $TIMEOUT"
  echo "secrets (names only, values are never printed):"
  for name in "${NOTARY_ENV[@]}"; do
    if [[ -n "${!name:-}" ]]; then echo "  $name: set"; else echo "  $name: MISSING (a real run stops here)"; fi
  done
  for tool in xcrun codesign ditto hdiutil spctl; do
    if command -v "$tool" >/dev/null 2>&1; then echo "  tool $tool: found"; else echo "  tool $tool: not found (a real run needs macOS)"; fi
  done
  cat <<PLAN
steps:
  1. codesign --verify --deep --strict "$APP"   (and require the Hardened Runtime flag)
  2. ditto -c -k --keepParent "$APP" <temp>/StagePilot-app.zip
  3. xcrun notarytool submit <temp>/StagePilot-app.zip --key <temp p8, mode 600> --key-id \$APPLE_NOTARY_KEY_ID --issuer \$APPLE_NOTARY_ISSUER_ID --wait --timeout $TIMEOUT
       on rejection: xcrun notarytool log <submission id> ... and print the reasons, then stop
  4. xcrun stapler staple "$APP"
  5. rebuild the updater archive from the STAPLED app: tar -czf "$ARCHIVE" ... then npx tauri signer sign "$ARCHIVE"
  6. rebuild the DMG with the stapled app + uninstaller: inject_macos_uninstaller.sh "$DMG"
  7. codesign --force --sign "$IDENTITY" --timestamp$KC_ARG "$DMG"
  8. xcrun notarytool submit "$DMG" (same flags) then xcrun stapler staple "$DMG"
  9. spctl -a -vv -t exec "$APP"
     spctl -a -vv -t open --context context:primary-signature "$DMG"
     xcrun stapler validate "$APP"; xcrun stapler validate "$DMG"
  the temp p8 and the work folder are deleted when the script exits, on success or failure
PLAN
  exit 0
fi

die() { echo "${GITHUB_ACTIONS:+::error::}$*" >&2; exit 1; }
[[ -d "$APP" ]] || die "Missing app bundle: ${APP:-<--app not given>}"
[[ -s "$DMG" ]] || die "Missing DMG: ${DMG:-<--dmg not given>}"
if ((NO_UPDATER)); then
  [[ -z "$ARCHIVE" ]] || die "--no-updater and --archive cannot be used together."
  [[ -n "$DMG_BUILDER" ]] || die "--no-updater needs --dmg-builder: the DMG must be rebuilt around the stapled app by the program that made it."
elif [[ -n "$DMG_BUILDER" ]]; then
  die "--dmg-builder is only for --no-updater."
elif [[ -z "$ARCHIVE" ]]; then
  ARCHIVE="$(find "$(dirname "$APP")" -maxdepth 1 -type f -name '*.app.tar.gz' -print -quit)"
fi
((NO_UPDATER)) || [[ -n "$ARCHIVE" ]] || die "Updater archive not found (pass --archive)."
[[ "$IDENTITY" == "Developer ID Application:"* ]] || die "--identity must be a \"Developer ID Application: ...\" identity (got a different kind; only Developer ID builds can be notarized)."
missing=()
for name in "${NOTARY_ENV[@]}"; do [[ -n "${!name:-}" ]] || missing+=("$name"); done
((${#missing[@]} == 0)) || die "Notarization secrets are not configured: ${missing[*]}. Refusing to continue without them."

umask 077
WORK="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/sp-notarize.XXXXXX")"
P8="$WORK/AuthKey.p8"
cleanup() { rm -f "$P8"; rm -rf "$WORK"; }
trap cleanup EXIT
printf '%s' "$APPLE_NOTARY_KEY_P8_BASE64" | base64 --decode > "$P8" || die "APPLE_NOTARY_KEY_P8_BASE64 is not valid base64."
[[ -s "$P8" ]] || die "APPLE_NOTARY_KEY_P8_BASE64 decoded to an empty key."
chmod 600 "$P8"

# Anything notarytool prints goes through here so a secret value can never reach the log.
redact() {
  local line
  while IFS= read -r line || [[ -n "$line" ]]; do
    for name in "${NOTARY_ENV[@]}"; do
      [[ "$name" == APPLE_NOTARY_KEY_P8_BASE64 ]] && continue
      line="${line//"${!name}"/***}"
    done
    printf '%s\n' "$line"
  done
}
NOTARY_AUTH=(--key "$P8" --key-id "$APPLE_NOTARY_KEY_ID" --issuer "$APPLE_NOTARY_ISSUER_ID")

# notarize FILE LABEL: submit, wait, and on anything but Accepted print Apple's reasons and stop.
notarize() {
  local file="$1" label="$2" rc=0 id status out
  out="$WORK/submit-$label.txt"
  echo "== notarizing $label (waiting up to $TIMEOUT) =="
  xcrun notarytool submit "$file" "${NOTARY_AUTH[@]}" --wait --timeout "$TIMEOUT" >"$out" 2>&1 || rc=$?
  redact <"$out"
  id="$(sed -n 's/^[[:space:]]*id:[[:space:]]*//p' "$out" | head -n 1)"
  status="$(sed -n 's/^[[:space:]]*status:[[:space:]]*//p' "$out" | tail -n 1)"
  if ((rc == 0)) && [[ "$status" == "Accepted" ]]; then
    echo "Apple accepted the $label."
    return 0
  fi
  echo "${GITHUB_ACTIONS:+::error::}Notarization of the $label did not succeed (status: ${status:-unknown}, exit code $rc)." >&2
  if [[ "$status" == "In Progress" ]] || grep -qiE 'timed? ?out|in progress' "$out"; then
    echo "Apple did not finish within $TIMEOUT. The submission may still complete: ${id:+submission id $id, }check it with: xcrun notarytool info <id> --key ... --key-id ... --issuer ..." >&2
  fi
  if [[ -n "$id" ]]; then
    echo "== Apple's notarization log for $label ($id) ==" >&2
    local log="$WORK/log-$label.json"
    if xcrun notarytool log "$id" "$log" "${NOTARY_AUTH[@]}" >"$WORK/log-$label.out" 2>&1 && [[ -s "$log" ]]; then
      print_rejection_reasons "$log" >&2
    else
      echo "(the log could not be fetched)" >&2
      redact <"$WORK/log-$label.out" >&2
    fi
  else
    echo "(no submission id was returned, so there is no Apple log to fetch)" >&2
  fi
  exit 1
}

print_rejection_reasons() { # log.json
  if command -v python3 >/dev/null 2>&1; then
    python3 - "$1" <<'PY' || cat "$1"
import json, sys
log = json.load(open(sys.argv[1]))
print(f"status: {log.get('status')} - {log.get('statusSummary', '')}")
for issue in log.get("issues") or []:
    print(f"- [{issue.get('severity', 'error')}] {issue.get('path', '?')}: {issue.get('message', '')}")
if not log.get("issues"):
    print("(Apple listed no individual issues)")
PY
  else
    cat "$1"
  fi
}

# 1. The app must already be signed with the Hardened Runtime, or Apple rejects it.
codesign --verify --deep --strict --verbose=2 "$APP"
APP_SIGNATURE="$(codesign -d --verbose=2 "$APP" 2>&1)"
grep -q 'flags=.*runtime' <<<"$APP_SIGNATURE" ||
  die "$APP is not signed with the Hardened Runtime; run sign_macos_bundle.sh --hardened first."

# 2-4. Notarize the app and staple the ticket into it.
ditto -c -k --keepParent "$APP" "$WORK/StagePilot-app.zip"
notarize "$WORK/StagePilot-app.zip" "app"
xcrun stapler staple "$APP"

if ((NO_UPDATER)); then
  # 5-6 (StagePilot Companion). It has no updater archive; its DMG is rebuilt around the STAPLED app by the caller's program.
  "$DMG_BUILDER" "$APP" "$DMG"
else
  # 5. The updater archive is built from the STAPLED app, then minisigned as before.
  rm -f "$ARCHIVE" "$ARCHIVE.sig"
  COPYFILE_DISABLE=1 tar -czf "$ARCHIVE" -C "$(dirname "$APP")" "$(basename "$APP")"
  (cd "$HERE/../desktop" && npx tauri signer sign "$ARCHIVE")
  [[ -s "$ARCHIVE.sig" ]] || die "Updater signature was not regenerated."

  # 6. The DMG carries the stapled app and the uninstaller.
  STAGEPILOT_SIGNED_APP="$APP" bash "$HERE/inject_macos_uninstaller.sh" "$DMG"
fi
# 7-8. The DMG is signed, notarized and stapled.
DMG_SIGN=(codesign --force --sign "$IDENTITY")
[[ -z "$KEYCHAIN" ]] || DMG_SIGN+=(--keychain "$KEYCHAIN")
"${DMG_SIGN[@]}" --timestamp "$DMG"
notarize "$DMG" "dmg"
xcrun stapler staple "$DMG"

# 9. Gatekeeper's view of both, and the stapled tickets.
spctl -a -vv -t exec "$APP"
spctl -a -vv -t open --context context:primary-signature "$DMG"
xcrun stapler validate "$APP"
xcrun stapler validate "$DMG"
if ((NO_UPDATER)); then echo "Notarized and stapled the app and the DMG."; else echo "Notarized and stapled the app and the DMG; the updater archive was rebuilt from the stapled app."; fi
