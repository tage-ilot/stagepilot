#!/usr/bin/env bash
# Re-sign a Tauri-built StagePilot.app with a STABLE identity, inside-out, with fixed
# identifiers, so the designated requirement is identical on every build:
#   self-signed:   identifier "org.stagepilot.desktop" and certificate root = H"<cert hash>"
#   Developer ID:  identifier "org.stagepilot.desktop" and anchor apple generic and ... team OU
# macOS Local Network (TCC) and Keychain ACL approvals follow the designated requirement,
# so they then survive updates. No --deep. Usage:
#   sign_macos_bundle.sh --app APP --identity NAME --keychain KEYCHAIN        (self-signed, no Hardened Runtime)
#   sign_macos_bundle.sh --app APP --identity "Developer ID Application: ..." [--keychain KC] \
#       --hardened --entitlements FILE                                         (Hardened Runtime + secure timestamp)
#   sign_macos_bundle.sh --app APP --adhoc          (fork PR builds only)
#   --app-id ID   the bundle identifier to sign with (default org.stagepilot.desktop; the StagePilot Companion
#                 passes org.stagepilot.companion, so it gets its own stable designated requirement)
set -euo pipefail

APP="" IDENTITY="" KEYCHAIN="" ADHOC=0 HARDENED=0 ENTITLEMENTS="" APP_ID="org.stagepilot.desktop"
while (($#)); do
  case "$1" in
    --app) APP="${2:-}"; shift 2 ;;
    --identity) IDENTITY="${2:-}"; shift 2 ;;
    --keychain) KEYCHAIN="${2:-}"; shift 2 ;;
    --adhoc) ADHOC=1; shift ;;
    --hardened) HARDENED=1; shift ;;
    --entitlements) ENTITLEMENTS="${2:-}"; shift 2 ;;
    --app-id) APP_ID="${2:-}"; shift 2 ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done
[[ -d "$APP" ]] || { echo "Missing app bundle: $APP" >&2; exit 1; }
[[ "$APP_ID" =~ ^[A-Za-z0-9.-]+$ ]] || { echo "--app-id is not a bundle identifier: $APP_ID" >&2; exit 1; }
if ((ADHOC && HARDENED)); then
  echo "--hardened needs a real identity; it cannot be combined with --adhoc." >&2; exit 1
fi
if ((HARDENED)); then
  [[ -n "$IDENTITY" ]] || { echo "--identity is required with --hardened." >&2; exit 1; }
  [[ -n "$ENTITLEMENTS" ]] || { echo "--entitlements is required with --hardened (the app needs the microphone and Apple Events grants)." >&2; exit 1; }
  [[ -f "$ENTITLEMENTS" ]] || { echo "Missing entitlements file: $ENTITLEMENTS" >&2; exit 1; }
elif [[ -n "$ENTITLEMENTS" ]]; then
  echo "--entitlements only applies together with --hardened." >&2; exit 1
fi

if ((ADHOC)); then
  SIGN=(codesign --force --sign - --timestamp=none)
elif ((HARDENED)); then
  SIGN=(codesign --force --sign "$IDENTITY")
  [[ -z "$KEYCHAIN" ]] || SIGN+=(--keychain "$KEYCHAIN")
  SIGN+=(--options runtime --timestamp)
else
  [[ -n "$IDENTITY" && -n "$KEYCHAIN" ]] || { echo "--identity and --keychain are required (no silent ad-hoc fallback)." >&2; exit 1; }
  SIGN=(codesign --force --sign "$IDENTITY" --keychain "$KEYCHAIN" --timestamp=none)
fi

CLOUDFLARED_ID="org.stagepilot.cloudflared"

sign_one() { # file identifier
  [[ -f "$1" ]] || return 0
  "${SIGN[@]}" --identifier "$2" "$1"
}

is_macho() { # file -> true for a Mach-O or universal binary (magic bytes)
  case "$(LC_ALL=C od -An -tx1 -N4 "$1" 2>/dev/null | tr -d ' \n')" in
    cffaedfe | cefaedfe | feedfacf | feedface | cafebabe | bebafeca) return 0 ;;
    *) return 1 ;;
  esac
}

main_executable() { # CFBundleExecutable from the XML Info.plist
  tr -d '\n' < "$APP/Contents/Info.plist" |
    sed -n 's/.*<key>CFBundleExecutable<\/key>[[:space:]]*<string>\([^<]*\)<\/string>.*/\1/p'
}

# Inside-out: the helper binaries first, then the bundle itself.
sign_one "$APP/Contents/Resources/cloudflared" "$CLOUDFLARED_ID"
STAGE_LYRICS="$APP/Contents/Resources/stagepilot-stage"
if [[ -x "$STAGE_LYRICS" ]]; then
  "${SIGN[@]}" --options runtime --identifier org.stagepilot.helper.stagepilot-stage "$STAGE_LYRICS"
fi
if ((HARDENED)); then
  # Notarization rejects any unsigned or non-runtime Mach-O anywhere in the bundle, so every
  # other helper binary gets the same treatment (deepest paths first).
  MAIN="$(main_executable)"
  while IFS= read -r helper; do
    [[ "$helper" == "$APP/Contents/Resources/cloudflared" ]] && continue
    [[ "$helper" == "$STAGE_LYRICS" ]] && continue
    [[ -n "$MAIN" && "$helper" == "$APP/Contents/MacOS/$MAIN" ]] && continue
    is_macho "$helper" || continue
    sign_one "$helper" "org.stagepilot.helper.$(basename "$helper")"
  done < <(find "$APP/Contents" -type f ! -path '*/_CodeSignature/*' | awk '{print length($0) "\t" $0}' | sort -rn | cut -f2-)
  "${SIGN[@]}" --identifier "$APP_ID" --entitlements "$ENTITLEMENTS" "$APP"
else
  "${SIGN[@]}" --identifier "$APP_ID" "$APP"
fi

codesign --verify --deep --strict --verbose=2 "$APP"
if ((HARDENED)); then
  APP_SIGNATURE="$(codesign -d --verbose=2 "$APP" 2>&1)"
  grep -q 'flags=.*runtime' <<<"$APP_SIGNATURE" || {
    echo "The signed app does not carry the Hardened Runtime flag." >&2; exit 1
  }
  echo "Hardened Runtime: on (secure timestamp, entitlements from $(basename "$ENTITLEMENTS"))"
fi
echo "== designated requirements =="
codesign -d -r- "$APP" 2>&1 | grep -E '^designated' || true
