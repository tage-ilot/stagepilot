# Releasing StagePilot

The tag-triggered `.github/workflows/release-macos.yml` is the coordinated
Windows x64, Intel macOS, and Apple Silicon macOS release pipeline. Its
historical filename is retained to avoid creating a competing pipeline. It
publishes `latest.json` only after every referenced updater artifact and
signature is available.

The macOS release has two signing paths, chosen by which secrets exist (see
[macOS Developer ID signing and notarization](#macos-developer-id-signing-and-notarization)):
the Developer ID path (Hardened Runtime, notarized and stapled app and DMG) and the older
self-signed path without notarization. See also
[macOS ad-hoc signing](macos-adhoc-signing.md) for the self-signed identity.

## macOS Developer ID signing and notarization

The macOS build signs `StagePilot.app` with `Developer ID Application: JPL Bible Church Ministries,
Inc. (GGJT6738MD)`, the Hardened Runtime and a secure timestamp, has Apple notarize the app and the DMG,
and staples the tickets, so a download opens with no Gatekeeper warning and the signature identity is
stable. The steps live in `scripts/resign_macos_release.sh` (keychain import, path choice),
`scripts/sign_macos_bundle.sh --hardened --entitlements desktop/src-tauri/entitlements.plist`
(inside-out signing: `cloudflared` and any other helper binary first, then the app) and
`scripts/notarize_macos_release.sh` (zip, submit, staple, rebuild the updater archive from the
STAPLED app and minisign it, rebuild the DMG with the stapled app and the uninstaller, sign, notarize and
staple the DMG, then `spctl` and `stapler validate` on both).

**Secrets** (repository or `stagepilot-control-plane` environment; never printed, never committed):

| Secret | What it is |
| --- | --- |
| `MACOS_DEVELOPER_ID_P12_BASE64` | base64 of the `.p12` with the Developer ID Application certificate and its private key (include the Developer ID intermediate if `codesign` cannot build the chain) |
| `MACOS_DEVELOPER_ID_P12_PASSWORD` | the `.p12` password |
| `APPLE_NOTARY_KEY_P8_BASE64` | base64 of the App Store Connect API key `AuthKey_XXXX.p8` (Developer access or higher) |
| `APPLE_NOTARY_KEY_ID` | that key's Key ID |
| `APPLE_NOTARY_ISSUER_ID` | the issuer ID shown on the App Store Connect API keys page |
| `APPLE_TEAM_ID` | `GGJT6738MD` |

`scripts/macos_release_secrets.sh` picks the path and the build log names it
(`== macOS signing path: developer-id ... ==`). All six set: Developer ID. None set: the self-signed
path with `MACOS_SIGNING_P12_BASE64` / `MACOS_SIGNING_P12_PASSWORD` as before. Some set and some
missing: the build fails and names the missing secrets; it never drops to self-signed or ad-hoc.
`TAURI_SIGNING_PRIVATE_KEY` (the updater minisign key) is needed on both paths.

**Entitlements.** `desktop/src-tauri/entitlements.plist` holds exactly
`com.apple.security.device.audio-input` (microphone, recording lights) and
`com.apple.security.automation.apple-events` (`osascript` control of ProPresenter); `Info.plist` has the
matching `NSMicrophoneUsageDescription` and `NSAppleEventsUsageDescription`. Add nothing (JIT, unsigned
memory, disabled library validation) unless a test of the app under the Hardened Runtime shows it is
needed. The final-artifact check (`STAGEPILOT_EXPECT_DEVELOPER_ID=1`) requires the runtime flag, a
designated requirement anchored in Apple's CA and pinned to the team, and a valid stapled ticket.

**Test recipe on the MacBook** (needs the Xcode command line tools, the Developer ID certificate in the
login keychain and the three notary variables exported from the files, never typed into a shell history):

```sh
scripts/notarize_macos_release.sh --dry-run          # prints the plan and which secret names are set; calls nothing
scripts/sign_macos_bundle.sh --app StagePilot.app --identity "Developer ID Application: ..." \
    --hardened --entitlements desktop/src-tauri/entitlements.plist
scripts/notarize_macos_release.sh --app StagePilot.app --dmg StagePilot.dmg \
    --archive StagePilot.app.tar.gz --identity "Developer ID Application: ..."
spctl -a -vv -t exec StagePilot.app && xcrun stapler validate StagePilot.app
codesign --verify --deep --strict --verbose=2 StagePilot.app
```

The notarize step needs `APPLE_NOTARY_KEY_P8_BASE64`, `APPLE_NOTARY_KEY_ID`, `APPLE_NOTARY_ISSUER_ID` and
`TAURI_SIGNING_PRIVATE_KEY` in the environment. It waits up to 30 minutes per submission
(`STAGEPILOT_NOTARY_TIMEOUT` changes that); on a rejection it prints Apple's reasons from
`notarytool log`. The script tests (`npm --prefix desktop run release:test`) use a fake `xcrun`, `codesign`,
`security` and `spctl` and make no Apple call.

**Cutover.** The first notarized release changes the app's code identity, so existing installs ask again
once for the keychain, microphone and local network permissions after the update (the Library Link helper
and ProPresenter grants are separate and stay). Do not ship it the week of a service. The updater
(minisign) keeps working. A notarized, stapled app keeps the quarantine flag Gatekeeper put on it; the
app clears its own quarantine flag only when its bundle has no stapled ticket.

## Release channel

StagePilot ships from `tage-ilot/stagepilot` with plain `X.Y.Z` versions (for example
`2.41.0`). There is one channel: every install checks GitHub
`releases/latest/download/latest.json`, not a control-plane broker. The base config and
both release overlays select that endpoint, and no `STAGEPILOT_RELEASE_TOKEN` or broker
deployment is required. Never embed a GitHub PAT in Tauri, frontend code, or an artifact.

Read the current latest with `gh release view --repo tage-ilot/stagepilot --json tagName,isDraft,assets`
before choosing a new, unused version. A failed release still occupies its tag, so
the next release uses a higher version; tags are never moved or reused.

## One-time updater key setup

Generate the long-term key outside the repository. This prompts for a password:

```powershell
New-Item -ItemType Directory -Force "$env:USERPROFILE\.tauri"
npm --prefix desktop exec -- tauri signer generate -w "$env:USERPROFILE\.tauri\stagepilot-updater.key"
```

Copy the complete contents of `stagepilot-updater.key.pub`—not its path—into
`desktop/src-tauri/tauri.conf.json` as `plugins.updater.pubkey`, replacing
`STAGEPILOT_UPDATER_PUBLIC_KEY_REQUIRED`.

Keep `stagepilot-updater.key` and its password in a secure offline backup.
Never commit them. Losing the key prevents installed updater-enabled copies
from accepting future updates.

Configure GitHub without printing either secret:

```powershell
gh secret set TAURI_SIGNING_PRIVATE_KEY --repo tage-ilot/stagepilot < "$env:USERPROFILE\.tauri\stagepilot-updater.key"
gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD --repo tage-ilot/stagepilot
```

The second command prompts securely. The release fails before building if
either secret is absent. The private key is never passed to frontend code.

## Publication

1. Update versions in the Tauri config, the desktop Cargo manifest and lockfile, and the
   desktop and frontend packages (`node scripts/set-release-version.mjs X.Y.Z` does it all;
   the Rust crates take the version from `tauri.conf.json` at build time).
2. Update `CHANGELOG.md`.
   Before a release, re-vendor the Lightkey helper with the **tested** helper release
   (`node scripts/vendor-lightkey-helper.mjs vX.Y.Z`; it verifies every file against the release's
   `SHA256SUMS` and rewrites `crates/stagepilot-lights/assets/lightkey-helper/`). The Lighting
   section's install box serves exactly those files, so the vendored version is the helper version
   every Lighting Mac set up from this build gets. Commit the changed files. (The script refuses a helper
   release that cannot update itself: the bundled helper carries the self-update code, so the release
   to vendor has to carry it too. Port `lightkey_api.py`'s update block to `huntrw6/lightkey-api` first.)
3. **Sign the helpers (release machine only).** StagePilot sends its bundled helpers to Macs that run an
   older one, and a helper installs only what the project signed. In the release clone, before
   validating:

   ```sh
   node scripts/sign_helpers.mjs --key ~/.config/stagepilot-signing/helper-signing.pem
   ```

   It refuses any key whose public half is not the pinned one (`Evky97ydM5zWJ02p6Wc7RguEHMglX3WRxiPrege4Op8=`),
   rewrites `SHA256SUMS` for each helper folder (every file in it, so the version is covered) and writes
   `SHA256SUMS.sig` (base64 of the 64-byte Ed25519 signature of those exact bytes) next to it. The six files:

   ```text
   crates/stagepilot-playback/assets/playback-helper/SHA256SUMS
   crates/stagepilot-playback/assets/playback-helper/SHA256SUMS.sig
   crates/stagepilot-lights/assets/lightkey-helper/SHA256SUMS
   crates/stagepilot-lights/assets/lightkey-helper/SHA256SUMS.sig
   crates/stagepilot-propresenter/assets/propresenter-link/SHA256SUMS
   crates/stagepilot-propresenter/assets/propresenter-link/SHA256SUMS.sig
   ```

   Commit them in the release commit. A signature is deterministic, so a release whose helper files did
   not change leaves these four files as they were. `node scripts/sign_helpers.mjs --verify` checks the
   committed bundles (no private key needed); step 4's `validate_versions.mjs vX.Y.Z` runs the same
   check and refuses a release whose helpers are unsigned, signed by another key, or changed after
   they were signed. Pull-request CI does not need the private key and does not check signatures
   (`SHA256SUMS.sig` is empty in a working tree). A contributor who changes a helper file runs
   `node scripts/sign_helpers.mjs --sums-only` to refresh `SHA256SUMS`; a test fails while it is stale.
   The private key never leaves the release machine and is never committed.
4. Run:

   ```powershell
   node scripts/validate_versions.mjs vX.Y.Z
   npm --prefix frontend run lint
   npm --prefix frontend run typecheck
   npm --prefix frontend test -- --run
   npm --prefix frontend run build
   cargo fmt --manifest-path desktop/src-tauri/Cargo.toml --check
   cargo clippy --manifest-path desktop/src-tauri/Cargo.toml --all-targets -- -D warnings
   cargo test --manifest-path desktop/src-tauri/Cargo.toml
   cargo check --manifest-path desktop/src-tauri/Cargo.toml
   ```

5. Commit and push reviewed source.
6. Tag the exact version and push it:

   ```powershell
   git tag -a vX.Y.Z -m "StagePilot X.Y.Z"
   git push origin main
   git push origin vX.Y.Z
   ```

7. Watch **Release StagePilot**. It validates configuration and tests, builds
   native `darwin-aarch64`, `darwin-x86_64`, and `windows-x86_64` artifacts,
   verifies the final `.app`, DMG, and updater archive by starting their packaged
   backends, keeps the release draft, generates and validates `latest.json`,
   uploads user-facing installers and updater payloads, uploads `latest.json`
   last, then publishes the release. Standalone `.sig` files remain internal
   build inputs because their contents are embedded in `latest.json`.

### Release candidates and the Latest channel

Tags with a pre-release suffix (`vX.Y.Z-rc.N`, `-beta.N`, `-alpha.N`) are built exactly
like stable tags and published by `scripts/publish_release.mjs` as GitHub
**pre-releases**: `prerelease: true`, never `make_latest`. GitHub's
`/releases/latest` ignores drafts and pre-releases, so
`.../releases/latest/download/latest.json` (the updater endpoint compiled into every
installed app) keeps pointing at the last stable release and an rc cannot be offered by
the in-app updater. Plain `vX.Y.Z` tags are published and marked Latest. See
`docs/creating-a-release.md` for the rc procedure, the unsigned
**Rust installer CI** workflow and rollback (delete the pre-release; production is
untouched).

Never substitute a checksum for a Tauri signature. The macOS updater payload is
`.app.tar.gz`, not the `.dmg`.

## Bootstrap and two-update test

Use three new versions: bootstrap X.Y.0, then X.Y.1 and X.Y.2. Manually install
and approve X.Y.0. Confirm no button while current. Publish X.Y.1, confirm the
button is beside the logo, cancel once to prove no download starts, then accept
and observe unattended progress/relaunch. Verify version, button disappearance,
success message, visibility, focus, window geometry, maximized/fullscreen
state, and quarantine/signing output. Repeat with X.Y.2.

Record results on both Intel and Apple Silicon Macs. The workflow cannot prove
Gatekeeper behavior without this hardware test.

## Lesson: regular CI and the release path must run the same validation

`v2.42.0-rc.2` failed "Validate application" on all three builds while regular CI was green
on the same commit, because the release workflows ran a different command sequence than CI
(a macOS-only Tauri overlay needing a sidecar the Rust build does not have, an Intel
timing-dependent test, a POSIX-only call that failed type checking on Windows). The release
validation is now one script, `scripts/validate_application.sh`, called by
`ci.yml`, `release-macos.yml`, `release-windows.yml`, `create-release.ps1` and the no-tag dry run
`release-validate.yml`. Every pull request runs it on macOS and Windows, so no separate dry run is needed before a tag.
