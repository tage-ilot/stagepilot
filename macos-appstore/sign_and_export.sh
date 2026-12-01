#!/bin/bash
# Manual Mac App Store signing + export on the MacBook (keychain, profile, archive, export .pkg). Paths assume ~/stagepilot-mas/{notary,tools,sp}.
# Certificates/keys/profile live in ~/stagepilot-mas/notary (see docs/mac-app-store.md); nothing secret is in this file.
W=$HOME/stagepilot-mas; N=$W/notary; L=$W/logs/massign.log; : > $L
say(){ echo "[$(date +%H:%M:%S)] $*" >> $L; }
KC=$N/mas-signing.keychain-db; KCP=$(cat $N/p12pass.txt)
cd $N
curl -sSf -m30 -o AppleWWDRCAG3.cer https://www.apple.com/certificateauthority/AppleWWDRCAG3.cer && say "wwdr fetched"
for c in mac_app mac_installer; do
  openssl x509 -inform DER -in $c.cer -out $c.pem
  openssl pkcs12 -export -inkey devid.key -in $c.pem -out $c.p12 -passout file:p12pass.txt -name $c && chmod 600 $c.p12
done
security delete-keychain $KC 2>/dev/null
security create-keychain -p "$KCP" $KC && security set-keychain-settings -lut 86400 $KC && security unlock-keychain -p "$KCP" $KC
for c in mac_app mac_installer; do security import $c.p12 -k $KC -P "$KCP" -T /usr/bin/codesign -T /usr/bin/productbuild -T /usr/bin/productsign >/dev/null 2>&1 && say "imported $c"; done
security import AppleWWDRCAG3.cer -k $KC >/dev/null 2>&1 && say "wwdr imported"
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$KCP" $KC >/dev/null 2>&1
ORIG=$(security list-keychains -d user | tr -d '"' | tr '\n' ' '); case "$ORIG" in *mas-signing*) ;; *) security list-keychains -d user -s $KC $ORIG;; esac
security find-identity -v $KC >> $L 2>&1
# profile
security cms -D -i StagePilot_MacAppStore.provisionprofile > prof.plist 2>/dev/null; U=$(/usr/libexec/PlistBuddy -c "Print :UUID" prof.plist 2>/dev/null); say "uuid=$U"
mkdir -p "$HOME/Library/MobileDevice/Provisioning Profiles" && cp StagePilot_MacAppStore.provisionprofile "$HOME/Library/MobileDevice/Provisioning Profiles/$U.provisionprofile" && say "profile installed $U"
APPID="3rd Party Mac Developer Application: JPL Bible Church Ministries, Inc. (GGJT6738MD)"
cd $W/sp/macos-appstore; rm -rf $W/StagePilot.xcarchive $W/export
xcodebuild -project StagePilot.xcodeproj -scheme StagePilot -configuration Release -destination 'generic/platform=macOS' -derivedDataPath $W/dd -archivePath $W/StagePilot.xcarchive \
  CODE_SIGN_STYLE=Manual CODE_SIGN_IDENTITY="$APPID" PROVISIONING_PROFILE_SPECIFIER="StagePilot Mac App Store" DEVELOPMENT_TEAM=GGJT6738MD OTHER_CODE_SIGN_FLAGS="--keychain $KC" archive >> $L 2>&1
say "ARCHIVE_EXIT=$?"
cat > $W/ExportOptionsManual.plist <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>method</key><string>app-store-connect</string>
<key>teamID</key><string>GGJT6738MD</string>
<key>signingStyle</key><string>manual</string>
<key>signingCertificate</key><string>3rd Party Mac Developer Application: JPL Bible Church Ministries, Inc. (GGJT6738MD)</string>
<key>installerSigningCertificate</key><string>3rd Party Mac Developer Installer: JPL Bible Church Ministries, Inc. (GGJT6738MD)</string>
<key>provisioningProfiles</key><dict><key>org.stagepilot.desktop</key><string>StagePilot Mac App Store</string></dict>
<key>destination</key><string>export</string>
</dict></plist>
P
xcodebuild -exportArchive -archivePath $W/StagePilot.xcarchive -exportOptionsPlist $W/ExportOptionsManual.plist -exportPath $W/export >> $L 2>&1
say "EXPORT_EXIT=$?"
ls -la $W/export >> $L 2>&1
