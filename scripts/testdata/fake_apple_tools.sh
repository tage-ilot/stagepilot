#!/usr/bin/env bash
# One fake for every Apple tool the macOS release scripts call (xcrun, codesign, security, spctl,
# ditto, hdiutil, xattr, npx, uuidgen). The test (scripts/notarize_macos_release.test.mjs) copies
# it to a bin directory under each tool's name, puts that directory first on PATH, and reads
# $SHIM_LOG afterwards. It never talks to Apple. Behaviour switches (env):
#   FAKE_NOTARY      accept (default) | reject | timeout   - how `notarytool submit` ends
#   FAKE_REJECT_ON   app (default) | dmg                   - which submission is rejected/times out
#   FAKE_LOG_FAIL    1 = `notarytool log` fails
#   FAKE_NO_RUNTIME  1 = codesign reports a signature without the Hardened Runtime flag
#   FAKE_LEAK        1 = `notarytool submit` echoes the key id and issuer (the script must redact)
#   FAKE_IDENTITY    the identity name `security find-identity` lists
#   FAKE_SPCTL_RC    exit code of spctl (default 0)
tool="$(basename "$0")"
echo "$tool $*" >> "$SHIM_LOG"
meta() { echo "META $*" >> "$SHIM_LOG"; }
mode_of() { stat -c %a "$1" 2>/dev/null || stat -f %Lp "$1" 2>/dev/null; }

case "$tool" in
  xcrun)
    sub="${1:-}"; shift || true
    case "$sub" in
      notarytool)
        verb="${1:-}"; shift || true
        case "$verb" in
          submit)
            file="$1"; shift
            key="" keyid="" issuer=""
            while (($#)); do
              case "$1" in
                --key) key="$2"; shift 2 ;;
                --key-id) keyid="$2"; shift 2 ;;
                --issuer) issuer="$2"; shift 2 ;;
                *) shift ;;
              esac
            done
            label=app; [[ "$file" == *.dmg ]] && label=dmg
            if [[ -f "$key" ]]; then meta "p8 exists mode=$(mode_of "$key") path=$key"; else meta "p8 missing path=$key"; fi
            [[ "${FAKE_LEAK:-}" == 1 ]] && echo "Authenticating with key id $keyid and issuer $issuer"
            echo "Submission ID received"
            echo "  id: sub-$label-0001"
            if [[ "${FAKE_NOTARY:-accept}" != accept && "$label" == "${FAKE_REJECT_ON:-app}" ]]; then
              if [[ "$FAKE_NOTARY" == timeout ]]; then
                echo "Current status: In Progress..........Timeout"
                exit 1
              fi
              echo "Processing complete"
              echo "  id: sub-$label-0001"
              echo "  status: Invalid"
              exit 1
            fi
            echo "Processing complete"
            echo "  id: sub-$label-0001"
            echo "  status: Accepted"
            ;;
          log)
            id="$1"; out="$2"
            [[ "${FAKE_LOG_FAIL:-}" == 1 ]] && { echo "log unavailable"; exit 1; }
            cat > "$out" <<JSON
{"status":"Invalid","statusSummary":"Archive contains critical validation errors","issues":[{"severity":"error","path":"StagePilot.app/Contents/Resources/cloudflared","message":"The signature of the binary is invalid."},{"severity":"error","path":"StagePilot.app/Contents/MacOS/stagepilot-desktop","message":"The executable does not have the hardened runtime enabled."}],"jobId":"$id"}
JSON
            ;;
          *) echo "unexpected notarytool verb $verb" >&2; exit 64 ;;
        esac
        ;;
      stapler)
        verb="$1"; target="$2"
        case "$verb" in
          staple)
            if [[ -d "$target" ]]; then printf 's8ch\001ticket-for-app' > "$target/Contents/CodeResources"
            else printf '\nSTAPLED-DMG-TICKET' >> "$target"; fi
            ;;
          validate)
            if [[ -d "$target" ]]; then [[ "$(head -c4 "$target/Contents/CodeResources" 2>/dev/null)" == s8ch ]] || exit 65
            else grep -q STAPLED-DMG-TICKET "$target" || exit 65; fi
            ;;
        esac
        ;;
      *) echo "unexpected xcrun $sub" >&2; exit 64 ;;
    esac
    ;;
  codesign)
    if [[ "${1:-}" == "-d" ]]; then
      if [[ " $* " == *" -r- "* ]]; then
        echo 'designated => identifier "org.stagepilot.desktop" and anchor apple generic and certificate leaf[subject.OU] = "GGJT6738MD"' >&2
      else
        flags="0x0(none)"; [[ "${FAKE_NO_RUNTIME:-}" == 1 ]] || flags="0x10000(runtime)"
        echo "CodeDirectory v=20500 size=1 flags=$flags hashes=1" >&2
      fi
      exit 0
    fi
    for a in "$@"; do [[ "$a" == --entitlements ]] && meta "entitlements-given"; done
    exit 0
    ;;
  security)
    case "$1" in
      list-keychains) echo '    "/Users/runner/Library/Keychains/login.keychain-db"' ;;
      find-identity)
        [[ -n "${FAKE_IDENTITY:-}" ]] && printf '  1) 0123456789ABCDEF0123456789ABCDEF01234567 "%s"\n     1 identities found\n' "$FAKE_IDENTITY" ;;
    esac
    exit 0
    ;;
  spctl)
    echo "$*: accepted" >&2
    echo "source=Notarized Developer ID" >&2
    exit "${FAKE_SPCTL_RC:-0}"
    ;;
  ditto)
    out="${@: -1}"; src="${@: -2:1}"
    echo "zip of $src" > "$out"
    ;;
  hdiutil)
    case "$1" in
      attach)
        mp=""
        while (($#)); do [[ "$1" == -mountpoint ]] && mp="$2"; shift; done
        mkdir -p "$mp/StagePilot.app/Contents/MacOS"
        echo old > "$mp/StagePilot.app/Contents/MacOS/old-adhoc-app"
        ;;
      create)
        src="" out=""
        while (($#)); do
          [[ "$1" == -srcfolder ]] && src="$2"
          [[ "$1" == UDZO ]] && out="$2"
          shift
        done
        (cd "$src" && find . -type f | sort) > "$out"
        printf 'TICKET-IN-DMG=%s\n' "$([[ -f "$src/StagePilot.app/Contents/CodeResources" ]] && echo yes || echo no)" >> "$out"
        ;;
    esac
    exit 0
    ;;
  xattr) exit 0 ;;
  uuidgen) echo "11111111-2222-3333-4444-555555555555" ;;
  npx)
    archive="${@: -1}"
    if tar -tzf "$archive" 2>/dev/null | grep -q 'StagePilot.app/Contents/CodeResources'; then meta "archive-has-ticket"; else meta "archive-without-ticket"; fi
    echo "minisign signature" > "$archive.sig"
    ;;
  *) echo "fake_apple_tools: no behaviour for $tool" >&2; exit 64 ;;
esac
