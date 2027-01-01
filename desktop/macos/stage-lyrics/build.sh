#!/bin/bash
# build.sh OUT_PATH [x86_64|arm64] : builds the stage lyrics helper. Needs only the Xcode command line tools.
set -euo pipefail
cd "$(dirname "$0")"
out=${1:?usage: build.sh OUT_PATH [ARCH]}; arch=${2:-$(uname -m)}
clang -arch "$arch" -mmacosx-version-min=12.0 -O2 -fobjc-arc -Wall -Wextra -Wno-unused-parameter -c text.m lyrics.m -Ivendor -Ivendor/Syphon
clang -arch "$arch" -mmacosx-version-min=12.0 -O2 -fobjc-arc -w -include vendor/Syphon/Syphon_Prefix.pch -Ivendor -Ivendor/Syphon -o "$out" text.o lyrics.o vendor/Syphon/*.m vendor/Syphon/*.c \
  -framework Cocoa -framework Metal -framework QuartzCore -framework CoreText -framework IOSurface
rm -f text.o lyrics.o
