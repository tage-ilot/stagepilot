#!/bin/bash
# Manual Mac App Store signing + local export on the MacBook: keychain, provisioning profile, archive, signed .pkg. It NEVER uploads
# (no altool, no notarytool, no Apple ID, no App Store Connect key, no `destination upload`): Hunter uploads the .pkg himself.
# Layout: ~/stagepilot-mas/{notary,tools} (certificates, keys and the profile; nothing secret is in this repository) and this repository
# checked out anywhere (the snapshot is usually ~/stagepilot-mas/sp). Output: ~/stagepilot-mas/export/StagePilot.pkg, its size and sha256.
#   macos-appstore/sign_and_export.sh
# The version comes from desktop/package.json and the build number from version.sh (read the header there). A pre-release version
# (2.47.2-rc.1) is refused unless STAGEPILOT_ALLOW_PRERELEASE=1, which is for a local proof: never upload that .pkg.
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
W="${STAGEPILOT_WORK:-$HOME/stagepilot-mas}"; N=$W/notary; L=$W/logs/massign.log
mkdir -p "$W/logs"; : > "$L"
say(){ echo "[$(date +%H:%M:%S)] $*" | tee -a "$L"; }
die(){ say "FAILED: $*"; exit 1; }
source "$HERE/version.sh" || die "version.sh"
if [[ -n "$STAGEPILOT_PRERELEASE" && "${STAGEPILOT_ALLOW_PRERELEASE:-}" != "1" ]]; then
  die "$STAGEPILOT_VERSION is a pre-release; the store takes stable versions (set STAGEPILOT_ALLOW_PRERELEASE=1 for a local proof only)"
fi
say "version $STAGEPILOT_VERSION (store version $STAGEPILOT_MARKETING_VERSION) build $STAGEPILOT_BUILD_NUMBER"
export PATH="$W/tools/bin:$PATH"
KC=$N/mas-signing.keychain-db; KCP=$(cat "$N/p12pass.txt")
APPID="3rd Party Mac Developer Application: JPL Bible Church Ministries, Inc. (GGJT6738MD)"
INSTID="3rd Party Mac Developer Installer: JPL Bible Church Ministries, Inc. (GGJT6738MD)"
cd "$N" || die "no $N"

# 1. Keychain with the two distribution identities: made once from the .cer files and the private key; reused afterwards.
if [[ -f "$KC" ]]; then security unlock-keychain -p "$KCP" "$KC" || die "unlock keychain"; fi
if ! security find-identity -v "$KC" 2>/dev/null | grep -q "$APPID" || ! security find-identity -v "$KC" 2>/dev/null | grep -q "$INSTID"; then
  say "keychain has no identities yet: building it from the certificates in $N"
  curl -sSf -m30 -o AppleWWDRCAG3.cer https://www.apple.com/certificateauthority/AppleWWDRCAG3.cer && say "wwdr fetched"
  for c in mac_app mac_installer; do
    openssl x509 -inform DER -in $c.cer -out $c.pem || die "$c.cer"
    openssl pkcs12 -export -inkey devid.key -in $c.pem -out $c.p12 -passout file:p12pass.txt -name $c && chmod 600 $c.p12
  done
  security delete-keychain "$KC" 2>/dev/null
  security create-keychain -p "$KCP" "$KC" && security set-keychain-settings -lut 86400 "$KC" && security unlock-keychain -p "$KCP" "$KC" || die "keychain"
  for c in mac_app mac_installer; do security import $c.p12 -k "$KC" -P "$KCP" -T /usr/bin/codesign -T /usr/bin/productbuild -T /usr/bin/productsign >/dev/null 2>&1 && say "imported $c"; done
  security import AppleWWDRCAG3.cer -k "$KC" >/dev/null 2>&1 && say "wwdr imported"
  security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$KCP" "$KC" >/dev/null 2>&1
fi
ORIG=$(security list-keychains -d user | tr -d '"' | tr '\n' ' '); case "$ORIG" in *mas-signing*) ;; *) security list-keychains -d user -s "$KC" $ORIG;; esac
security find-identity -v "$KC" | tee -a "$L"
security find-identity -v "$KC" | grep -q "$APPID" || die "identity '$APPID' is not in $KC"
security find-identity -v "$KC" | grep -q "$INSTID" || die "identity '$INSTID' is not in $KC"

# 2. Provisioning profile "StagePilot Mac App Store" (installed for Xcode's manual signing).
security cms -D -i StagePilot_MacAppStore.provisionprofile > prof.plist 2>/dev/null; U=$(/usr/libexec/PlistBuddy -c "Print :UUID" prof.plist 2>/dev/null)
[[ -n "$U" ]] || die "no provisioning profile in $N/StagePilot_MacAppStore.provisionprofile"
mkdir -p "$HOME/Library/MobileDevice/Provisioning Profiles" && cp StagePilot_MacAppStore.provisionprofile "$HOME/Library/MobileDevice/Provisioning Profiles/$U.provisionprofile" && say "profile installed $U"

# 3. Project (version and build number from the repository), archive, export.
"$HERE/generate_project.sh" >> "$L" 2>&1 || die "generate_project.sh (see $L)"
cd "$HERE"; rm -rf "$W/StagePilot.xcarchive" "$W/export"
xcodebuild -project StagePilot.xcodeproj -scheme StagePilot -configuration Release -destination 'generic/platform=macOS' -derivedDataPath "$W/dd" -archivePath "$W/StagePilot.xcarchive" \
  CODE_SIGN_STYLE=Manual CODE_SIGN_IDENTITY="$APPID" PROVISIONING_PROFILE_SPECIFIER="StagePilot Mac App Store" DEVELOPMENT_TEAM=GGJT6738MD OTHER_CODE_SIGN_FLAGS="--keychain $KC" \
  MARKETING_VERSION="$STAGEPILOT_MARKETING_VERSION" CURRENT_PROJECT_VERSION="$STAGEPILOT_BUILD_NUMBER" archive >> "$L" 2>&1
rc=$?; say "ARCHIVE_EXIT=$rc"; [[ $rc -eq 0 ]] || die "archive (see $L)"
cat > "$W/ExportOptionsManual.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>method</key><string>app-store-connect</string>
<key>teamID</key><string>GGJT6738MD</string>
<key>signingStyle</key><string>manual</string>
<key>signingCertificate</key><string>$APPID</string>
<key>installerSigningCertificate</key><string>$INSTID</string>
<key>provisioningProfiles</key><dict><key>org.stagepilot.desktop</key><string>StagePilot Mac App Store</string></dict>
<key>destination</key><string>export</string>
</dict></plist>
P
xcodebuild -exportArchive -archivePath "$W/StagePilot.xcarchive" -exportOptionsPlist "$W/ExportOptionsManual.plist" -exportPath "$W/export" >> "$L" 2>&1
rc=$?; say "EXPORT_EXIT=$rc"; [[ $rc -eq 0 ]] || die "export (see $L)"
PKG="$W/export/StagePilot.pkg"; [[ -f "$PKG" ]] || die "no $PKG"
say "pkg $PKG $(stat -f %z "$PKG") bytes sha256 $(shasum -a 256 "$PKG" | cut -d' ' -f1) (version $STAGEPILOT_VERSION build $STAGEPILOT_BUILD_NUMBER; not uploaded)"
