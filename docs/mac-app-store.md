# StagePilot on the Mac App Store

This page describes the parts of the Mac App Store edition that are not StagePilot itself. The sandbox, entitlements and
build of the store app are described by the App Store build work; this page starts with the one piece that cannot live in it.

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
`check_access`, `screen_is_free`, `select_library`, `search_import`, `playlist_add`. It never runs a script or a command it is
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
