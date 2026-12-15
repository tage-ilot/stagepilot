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

## StagePilot Companion

**What and why.** A sandboxed app cannot hold macOS's Accessibility permission, and the Presenter Link's click-through steps
(`crates/stagepilot-propresenter/src/link/screen.rs`: the Search import, adding a song to a playlist through ProPresenter's own
screen, choosing the Playback library, the Accessibility check) need it. They run in **StagePilot Companion**, a small separate
app (bundle id `org.stagepilot.companion`) that is **not** sandboxed and **not** in the App Store. It is Developer ID signed
with the Hardened Runtime and notarized with the same pipeline as StagePilot, and is installed once from a DMG on the GitHub
release. The direct-download StagePilot does not need it: it clicks through ProPresenter itself, as before.

| | Direct download | Mac App Store |
| --- | --- | --- |
| Who drives ProPresenter's screen | StagePilot (`osascript`, `MacScreen`) | StagePilot Companion (`CompanionScreen` asks it) |
| Who needs the Accessibility permission | StagePilot | StagePilot Companion |
| Selected by | default | the `mas` cargo feature of `stagepilot-propresenter` (forwarded by `stagepilot-server`'s `mas`), or `STAGEPILOT_EDITION=mas` in the environment |

**The person's steps.** Install the Companion from the release's DMG (drag it to Applications) and open it. Its window shows
a pairing code **once**: copy it into StagePilot, Presenter Link, **Pair the Companion**. Press **Ask macOS to allow it** in the
Companion's window (the real macOS prompt for Accessibility; the first import also makes macOS ask for Automation). Switch on
**Start StagePilot Companion when I log in** if wanted (macOS asks for approval in Login Items). StagePilot shows the state in
plain words, never as a dead end, and the songs ProPresenter already has are still added without it:

| StagePilot says | Meaning | Next step shown |
| --- | --- | --- |
| The Companion is not installed | no pairing code saved | Install the Companion, Pair the Companion |
| The Companion is not running | paired, nothing answers | open StagePilot Companion |
| The Companion needs pairing | it refused the saved code | type the newest code |
| Update the Companion | its version is older than `MIN_COMPANION_VERSION` | the release link |
| The Companion needs permission | macOS has not allowed it | its own window has the button |
| The Companion is ready | all of it works | Forget the Companion (unpair) |

**How they talk.** The Companion listens on `127.0.0.1:<port>` only (the port is chosen at random the first time and kept, so a
pairing survives a restart). The pairing code is `<port>-<key>`: the key is 32 random bytes from the system, kept in the
Companion's own keychain item (service `org.stagepilot.companion`) and shown once in its window; StagePilot keeps the code in
its own keychain item, never in `settings.json`, and never answers, logs or diagnoses it. Every request is signed:
`HMAC-SHA256(key, METHOD \n path \n time \n nonce \n SHA-256(body))` in the headers `X-SPC-Time`, `X-SPC-Nonce`, `X-SPC-Sig`
(the same HMAC the Playback Library helper uses, plus a one-use nonce). A wrong signature, a time more than a minute from the
Companion's clock, a repeated nonce, a `Host` that is not loopback and a body over 16 KB are refused with a plain answer and
nothing is done. The only routes are `GET /health` (name, version, whether a key exists; nothing secret) and `POST /v1/` +
`check_access`, `screen_is_free`, `select_library`, `search_import`, `playlist_add`, `playlist_move`, `select_item`. It never runs a script or a command it is
sent: the scripts are the ones bundled in `stagepilot-propresenter` (`assets/gui`), started by the same `MacScreen` the direct
edition uses, and every value passes the Presenter Link's own checks (`validate_*` in `link/companion.rs`) first. One screen job
at a time.

**Build and release.**

```
scripts/build_companion.sh --dry-run                       # the plan, on any computer
scripts/build_companion.sh --adhoc --single-arch           # a bundle for this Mac only, to try it (Accessibility does not survive a rebuild)
scripts/build_companion.sh --identity "Developer ID Application: ..." --notarize     # the release DMG (needs the Apple notary secrets)
```

The app is an AppKit program (`crates/stagepilot-companion/macos/Shell.swift`, no Tauri, no web view) around the Rust engine
(`stagepilot-companion`) that it starts as its child, so macOS credits the Companion app with whatever the engine's scripts
control. The script signs with `scripts/sign_macos_bundle.sh --hardened --app-id org.stagepilot.companion` and notarizes with
`scripts/notarize_macos_release.sh --no-updater`, then leaves `dist/companion/StagePilot-Companion_<version>.dmg` to attach to the
GitHub release (nothing uploads it). The Companion has **no updater** in this version: it announces its version in `check_access`
and `/health`, and StagePilot says **Update the Companion** when it is older than `MIN_COMPANION_VERSION` (raised in
`link/companion.rs` whenever StagePilot needs a newer wire or script). Its own data (the port, the scripts it writes) is in
`~/Library/Application Support/StagePilot Companion`; removing the app and that folder removes it.
