#!/bin/bash
# Makes StagePilot.xcodeproj from project.yml with xcodegen, with the version and build number taken from the repository (version.sh).
# The generated project is not committed. Run it again before every archive (sign_and_export.sh does).
set -euo pipefail
cd "$(dirname "$0")"
source ./version.sh
export PATH="${STAGEPILOT_TOOLS:-$HOME/stagepilot-mas/tools}/bin:$PATH"
command -v xcodegen >/dev/null || { echo "generate_project: xcodegen is not installed (brew install xcodegen, or put it in \$STAGEPILOT_TOOLS/bin)" >&2; exit 1; }
xcodegen generate --spec project.yml --quiet
echo "generate_project: StagePilot.xcodeproj for $STAGEPILOT_MARKETING_VERSION ($STAGEPILOT_BUILD_NUMBER)"
