# macos-appstore: the Xcode wrapper for the Mac App Store build

Wraps `scripts/build_mas.sh` (the repository's own App Store build, see `docs/mac-app-store.md`) in a signed Xcode target: bundle
`org.stagepilot.desktop`, team `GGJT6738MD`, `desktop/src-tauri/mas/entitlements.plist`, the bundled cloudflared signed as a sandbox
child (`entitlements.child.plist`). It never uploads anything.

| File | What it does |
|---|---|
| `version.sh` | Store version = `desktop/package.json` (must equal `tauri.conf.json` and `desktop/src-tauri/Cargo.toml`); build number = a plain integer: `$STAGEPILOT_BUILD_NUMBER` if set, else the minutes since 2026-01-01 00:00 UTC, so it only grows and needs no counter file. No version is written in this folder. |
| `generate_project.sh` | `xcodegen` makes `StagePilot.xcodeproj` from `project.yml` with those two values (the project is not committed). |
| `xcode_build_phase.sh` | The Run Script phase: runs `scripts/build_mas.sh --adhoc`, puts the result in the bundle, carries the icon (`CFBundleIconFile`) and `NSHighResolutionCapable` over from the Tauri bundle (Xcode's stub `Info.plist` has neither), and stops the build if the built app's version, Xcode's version or the build number disagree with `version.sh` or the icon file is not in the bundle. |
| `sign_and_export.sh` | Manual signing with the two distribution identities and the profile "StagePilot Mac App Store", archive, export `~/stagepilot-mas/export/StagePilot.pkg`, print its size and sha256. Refuses a pre-release version unless `STAGEPILOT_ALLOW_PRERELEASE=1` (a local proof; never upload that `.pkg`). |

Before an upload: the version in `desktop/package.json` is the stable one (for example `2.48.0`), the `.pkg` was made from that commit, and
the build number is higher than every build of that version already in App Store Connect (set `STAGEPILOT_BUILD_NUMBER` if not).
