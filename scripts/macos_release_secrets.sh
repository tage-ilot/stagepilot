#!/usr/bin/env bash
# Decides which macOS signing path a release build takes, from which secrets are present.
# Prints exactly one word on stdout:
#   developer-id  all six Developer ID + notarization secrets are set
#   self-signed   none of them is set and the stable StagePilot self-signed identity is configured
# Anything else fails with a plain message on stderr (exit 1). A half-configured Developer ID
# set (some present, some missing) is NEVER downgraded to the self-signed or ad-hoc path.
# Values are never printed; only secret NAMES appear in messages.
set -euo pipefail

DEVELOPER_ID_SECRETS=(
  MACOS_DEVELOPER_ID_P12_BASE64
  MACOS_DEVELOPER_ID_P12_PASSWORD
  APPLE_NOTARY_KEY_P8_BASE64
  APPLE_NOTARY_KEY_ID
  APPLE_NOTARY_ISSUER_ID
  APPLE_TEAM_ID
)
SELF_SIGNED_SECRETS=(MACOS_SIGNING_P12_BASE64 MACOS_SIGNING_P12_PASSWORD)

fail() { echo "${GITHUB_ACTIONS:+::error::}$*" >&2; exit 1; }

present=() missing=()
for name in "${DEVELOPER_ID_SECRETS[@]}"; do
  if [[ -n "${!name:-}" ]]; then present+=("$name"); else missing+=("$name"); fi
done

if ((${#present[@]} == ${#DEVELOPER_ID_SECRETS[@]})); then
  echo "developer-id"
  exit 0
fi
if ((${#present[@]} > 0)); then
  fail "The Developer ID secrets are half-configured: missing ${missing[*]} (set: ${present[*]}). Refusing to fall back to a self-signed or ad-hoc build; set all six or none."
fi

for name in "${SELF_SIGNED_SECRETS[@]}"; do
  [[ -n "${!name:-}" ]] || fail "$name is not configured and no Developer ID secrets are set; refusing an ad-hoc release."
done
echo "self-signed"
