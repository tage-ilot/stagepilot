# StagePilot on the Mac App Store

The Mac App Store edition is the same StagePilot (same window, same engine, same version number) built as a **flavor**: the cargo
feature `mas` of the desktop crate, the Tauri overlay `desktop/src-tauri/tauri.mas.conf.json`, and the window built with
`VITE_STAGEPILOT_EDITION=mas`. It runs inside the App Sandbox. The direct-download edition (Developer ID, notarized, in-app updater) is
what `cargo build` and `npm run build:mac` give with the feature off: nothing in it changes.

## What differs, and why

| | Direct download | Mac App Store |
|---|---|---|
| Sandbox | no | **yes** (`mas/entitlements.plist`) |
| Updates | in-app updater (Tauri plugin) | **the App Store**. The updater plugin, its permission and its window are compiled out (`--no-default-features`); `macos_install.rs` (quarantine, drag to Applications) is not compiled |
| ProPresenter's folder | `~/Documents/ProPresenter`, or a path in `settings.json` | **the folder the person chooses**, kept as a security-scoped bookmark. `Presenter Link > Choose the ProPresenter folder` |
| Songs added to ProPresenter by clicking its screen (osascript, Accessibility) | in the app | **not in this app**: the sandbox cannot get Accessibility. It moves to the StagePilot Companion (a separate, non-sandboxed app). Until it is installed the Presenter Link says so in plain words and changes nothing in ProPresenter |
| Helpers on other computers | files handed out by the setup command, and sent by the automatic helper update | files handed out by the setup command (**served from the bundle**, nothing downloaded at run time); the **automatic helper update that pushes code to another computer is off** (`LiveEnvironment::auto_update`), the helper is updated by running the setup command again |
| Start at login (Remote restart recovery) | LaunchAgent | not available (a LaunchAgent is outside the sandbox); turning Remote on still works and `set_remote_autostart` is a quiet no-op |
| First run | settings in `~/.config/StagePilot` | an empty container; **Settings > Import settings from the direct-download StagePilot** copies the old settings (see below) |
| `NSAppleEventsUsageDescription` | yes | **no** (no Apple Events are sent) |

Anything else is the same: Planning Center, Playback, MIDI (CoreMIDI needs no entitlement), OSC / Lightkey UDP, the lights, Remote
(the bundled cloudflared), the dashboards on port 8765, the local-network and microphone prompts.

## Build

On a Mac with Xcode, Rust (both `aarch64-apple-darwin` and `x86_64-apple-darwin` targets), Node 22 and the frontend / desktop
dependencies installed (`npm ci` in `frontend/` and `desktop/`):

```sh
CODE_SIGN_IDENTITY="Apple Distribution: ..." scripts/build_mas.sh    # universal app staged in desktop/src-tauri/target/mas/StagePilot.app
scripts/build_mas.sh --adhoc                                         # the same, ad hoc signed WITH the sandbox, to run from the Finder
scripts/build_mas.sh --check                                         # no build: the files and plists the build needs (runs anywhere; CI does)
```

`build_mas.sh` builds the help book, stages one **universal** cloudflared (`scripts/stage_cloudflared.py --universal`: the checksummed
download, the only network access), runs `tauri build --target universal-apple-darwin --features mas -- --no-default-features`
(which also builds the frontend with `VITE_STAGEPILOT_EDITION=mas`), removes the direct edition's `NSAppleEventsUsageDescription` from
the staged `Info.plist`, checks that the privacy manifest and the required keys are in the bundle and that no updater is, and **signs
cloudflared first** with `mas/entitlements.child.plist` (sandbox + inherit). Xcode (the wrapper in `macos-appstore/`) then signs the
main app with `mas/entitlements.plist`, embeds the provisioning profile and archives.

The two flavors must both compile; CI checks both (`cargo check` default, `cargo check --no-default-features --features mas`, and the
tests of each). Building `mas` with the updater feature on is a compile error.

## Entitlements (`desktop/src-tauri/mas/entitlements.plist`)

`app-sandbox`; `network.client` (Planning Center, tunnel, helpers, ProPresenter and Playback APIs, OSC); `network.server` (port 8765 and
OSC in); `device.audio-input` (the loudness reading while lights are recorded); `files.user-selected.read-write` (the folders the person
chooses: ProPresenter's, and the old settings); `files.bookmarks.app-scope` (ProPresenter's folder again at the next start);
`keychain-access-groups` = `$(AppIdentifierPrefix)org.stagepilot.desktop` (the app's own access group; Xcode fills in the prefix and adds the
application identifier and team from the profile). There is no `automation.apple-events`. The child file has exactly `app-sandbox` and
`inherit`.

## Privacy manifest (`mas/PrivacyInfo.xcprivacy`)

No tracking, no tracking domains. Collected data, all linked to the installation and none for tracking (the same list as the answers in
`docs/mac-app-store-privacy.md`): `DeviceID`, `CoarseLocation` and `OtherDataTypes` (the check-in: installation ID, computer name, city; for
analytics, and app functionality for the Remote address), and, only when the person uses the feature, `OtherDiagnosticData` and
`OtherUserContent` (*Send logs to developer*) and `ProductInteraction` (the shared Bible service). Required-reason APIs actually used (found with Apple's list; checked in the Rust sources):

* **File timestamp** (`C617.1` for StagePilot's own files in its container, `3B52.1` for the files the person gave access to):
  `crates/stagepilot-propresenter/src/link/local.rs` (the library listing and the song index: `mtime`), `.../link/add_songs/apply.rs`
  (newest copy of a song), `crates/stagepilot-lights/src/lightkey_recording.rs` (recordings, in the container),
  `crates/stagepilot-server/src/static_files.rs` (the ETag of the window's files, inside the app bundle).
* **System boot time** (`35F9.1`, measuring elapsed time on this device): Rust's `std::time::Instant`, which on macOS reads the monotonic
  uptime clock, used throughout the engine for timeouts and timers (for example `crates/stagepilot-server/src/helper_update.rs`,
  `embedded.rs`, `propresenter_link.rs`, `desktop/src-tauri/src/pco_oauth.rs`). Not for fingerprinting; nothing leaves the device.
* **Disk space** and **user defaults**: no call in StagePilot's Rust code or in its macOS dependency tree (`statvfs`, `NSURLVolume...`,
  `NSUserDefaults` are not used), so nothing is declared. Xcode's *Generate Privacy Report* on the archive is the final check (see
  "Not proven without a sandboxed run").

## Export compliance

`ITSAppUsesNonExemptEncryption` is **`true`** in `mas/Info.plist`, not `false`. The `false` answer is for apps whose encryption is only
what the operating system provides (URLSession, CryptoKit). StagePilot bundles its own implementations: **rustls with ring** in the engine (HTTPS
to Planning Center, Ed25519 verification of the helper bundles, HMAC-SHA256 of the helper requests) and the **Go TLS / QUIC stack of
cloudflared** (the Remote tunnel). Both implement standard protocols and algorithms only (TLS, QUIC, HMAC, SHA-256, Ed25519), nothing
proprietary and nothing for anything but protecting the person's own traffic. In App Store Connect the answer is therefore: *uses
encryption: yes; qualifies for the exemptions of Category 5 Part 2: no (it is not limited to the OS); standard protocols only /
mass-market*, which is a self-classification (5D992.c) with the annual self-classification report to BIS; distribution in France needs the
declaration or the storefront left out. That is a business and legal choice, so it is for the account holder to confirm before the first
submission; if it turns out to be exempt, set the key to `false` here and nothing else changes.

## ProPresenter's folder

`link/folder_scope.rs` (in `stagepilot-propresenter`) is the one resolver. In the App Store edition it never uses the default
`~/Documents/ProPresenter` (inside the sandbox that is an empty folder of StagePilot's own) nor any path from an imported `settings.json`:
only the bookmark in `propresenter.link.data_folder_bookmark`. **Choose the ProPresenter folder** opens the system's open dialog (Tauri
dialog plugin, `mas_choose_propresenter_folder`), the shell makes the security-scoped bookmark (`src/mas_bookmark.rs`, `NSURL`), and the
window saves both with `PUT /api/v1/propresenter-link/folder` (a route that exists only in this edition). The Link resolves the bookmark when
it starts and **starts and stops access around every read and write** of the folder (`Folder::scoped`). The status carries
`folder_access`: `not_chosen`, `chosen` (shows the folder), `lost` (macOS no longer opens it: moved, deleted, disk gone). Everything that reads ProPresenter's
library goes through `LocalHost`, whose folder comes from that resolver.

## Importing the direct-download settings

The sandbox cannot see the old app's files, and StagePilot never looks. **Settings > Import settings from the direct-download
StagePilot** opens an open dialog; the person chooses the folder (the old app keeps `settings.json` in the hidden folder
`~/.config/StagePilot`: Command-Shift-G, type `~/.config/StagePilot`; the home folder, `Library/Application Support/StagePilot` and
`Library/Application Support/org.stagepilot.desktop` are understood too) or `settings.json` itself. Only then
`stagepilot_core::import_direct` reads it: `settings.json` (checked with the loader StagePilot starts with, so a file that would not load is refused and nothing
changes), `presenter-follow-bindings.json`, `playback-pairs.json`, `playback-keys.json` when they are beside it. What was in the container
is moved to `before-import-<seconds>/`, never deleted. **Not copied:** passwords and keys (the Keychain is not shared across the sandbox:
enter them again), the Remote identity (two installs must never share one), logs. The engine is stopped while the files are copied and
started again; the window reloads.

## cloudflared

The bundled cloudflared is started exactly as before (`crates/stagepilot-remote`, token in the child's environment, `--no-autoupdate`, metrics
on 127.0.0.1). A sandboxed app may run only a child that carries `app-sandbox` + `inherit`, so `build_mas.sh` signs it first with
`mas/entitlements.child.plist`. The headless engine tests prove the spawn and the state machine with a fake; that the real binary starts
inside the sandbox and the tunnel connects can only be shown by the sandboxed app.

## Not proven without a sandboxed run on a Mac

The folder bookmark across a restart and after the folder is moved; the Keychain access group; the signed cloudflared starting and the
tunnel connecting; MIDI, OSC and Playback discovery under the sandbox; the local-network and microphone prompts; Planning Center's sign-in
callback on 127.0.0.1; the import dialog reading a folder outside the container; Xcode's privacy report and App Store validation.
The bookmark round-trip unit test (`mas_bookmark.rs`) runs on the Apple Silicon CI Mac; on the Intel one macOS refuses a bookmark to the unsigned test binary (error 256), so the test accepts that refusal there and only a signed Intel run proves it.
