# macOS signing

This page describes the **self-signed** release path: it is used when the Developer ID secrets are
not configured (see [Releasing StagePilot](releasing-stagepilot.md#macos-developer-id-signing-and-notarization)
for the Developer ID path with Hardened Runtime and notarization, which has none of the warnings below).
With the self-signed path there is no Apple Developer ID or notarization, so
Gatekeeper shows its first-launch warning for a downloaded app: right-click
**Open** or approve StagePilot under **System Settings → Privacy & Security** once.

The goal of the signing setup is narrower: approvals that macOS ties to the app's identity
(Local Network, Keychain access) must survive updates.

## Stable signing identity

Release builds are re-signed after `tauri build` by `scripts/resign_macos_release.sh` with a
free, self-created code-signing certificate ("StagePilot Beta Code Signing", public
certificate: `docs/stagepilot-signing-cert.crt`, SHA-1
`78:E4:F3:FA:D1:52:19:6A:9D:C3:58:62:9F:7F:36:C5:C4:B5:7B:74`, valid to 2041). Code is signed
inside-out with fixed identifiers (no `--deep`, no Hardened Runtime): the bundled
`org.stagepilot.cloudflared`, then the app `org.stagepilot.desktop`. The designated
requirement becomes

    identifier "org.stagepilot.desktop" and certificate root = H"78e4f3fa..."

and is identical across builds (a self-signed leaf is its own root), so Local Network and
Keychain approvals follow the app across updates. The updater archive is rebuilt from the
re-signed bundle and given a fresh minisign signature; the DMG is repacked the same way.

The private key lives only in the `MACOS_SIGNING_P12_BASE64` / `MACOS_SIGNING_P12_PASSWORD`
repository secrets plus an owner-only offline backup; losing it costs one more round of
prompts. `scripts/macos_signing_stability.sh` (CI: "macOS signing stability") builds two
different bundles and fails on any requirement or identifier drift.

Tauri is configured with `signingIdentity: "-"`, `hardenedRuntime: false` and
`minimumSystemVersion: "12.0"` (`desktop/src-tauri/tauri.macos.conf.json`); the identity
above is applied afterwards. Updater signatures are independent: they authenticate updates
inside StagePilot and are required whatever the Apple signing is.

## Final-artifact verification

`scripts/verify_macos_release_bundle.sh` verifies the actual `.app`, DMG and `.app.tar.gz`
updater payload. For each format it:

1. checks the expected Intel or Apple Silicon architecture;
2. verifies the application bundle recursively with `codesign`, and in release builds pins the
   designated requirement above;
3. rejects the Hardened Runtime flag, any separate backend executable or Python runtime files,
   and a missing bundled frontend or `cloudflared`;
4. checks the Help Book is registered and searchable;
5. verifies the executable does not require newer than macOS 12.0; and
6. (without `--no-launch`) starts the app on an isolated port and requires `/api/v1/health`,
   a dashboard login, `/api/v1/state` and the bundled frontend to answer.

The release workflow runs the three static checks on native Intel and Apple Silicon runners,
then launches the app once with `scripts/smoke_rust_app.mjs` before collecting assets.

The application log is `~/Library/Logs/org.stagepilot.desktop/stagepilot-backend.log`.
StagePilot keeps two rotated previous logs, rotates at 5 MiB and prunes old files at start to
stay under 100 MB.

## One-time prompts

macOS sees a new identity once. After the first update to the stable identity, click once
each: **Allow** for Local Network (press Search), **Always Allow** for the Keychain
password prompt (Planning Center), and approve any "App Management" or background-item
prompt. Later updates should show none.

| Prompt | Status |
| --- | --- |
| Login Keychain password (saved secrets) | Once per new identity for each of the two vault items (one for the backend, one for the desktop shell); reads are minimized (none when Planning Center is not configured, one per launch otherwise). See *One keychain item per process*. |
| Local Network access | Granted per executable; with a single executable and a stable identity it survives updates. Scan now detects and explains a refusal; see `playback-api.md`. |
| Gatekeeper first open | Unavoidable without Developer ID. Right-click **Open** once. |

### One keychain item per process

On the Mac, StagePilot keeps its saved secrets in one keychain item per process instead of one per
secret, because macOS asks again for every item the first time a new build touches it. The backend
uses the item `vault` under the service `StagePilot` (the Planning Center secret and sign-in, the
Playback Library Link key and the ProPresenter Link key); the desktop shell uses its own item
`vault` under `org.stagepilot.desktop.remote` (the remote-access credentials). Each is a small
JSON object of account to secret, read once per launch and written whole when a secret changes.
The first time an account is needed, its old per-account item is read once (one prompt, only for
items that exist) and copied into the vault; the copy is read back and compared before it counts.
**The old items are left in place and never deleted automatically**, so an older StagePilot still
finds them after a rollback. That older app sees the value the old item had when it was copied, not
a token saved or removed later: a secret saved, replaced or removed in the new app changes the
vault only. A secret removed in the new app stays in its old item until you delete it in Keychain
Access, and the vault records the removal so it does not come back. A vault that cannot be read as
JSON is never overwritten: saved secrets are still read from the old items, and saving or removing
one fails with the usual "could not be saved" message until the item is fixed or deleted in
Keychain Access. While a keychain prompt is open, other requests to the same item wait for it.
Windows and Linux keep one item per account.

### While a prompt waits

After an update the new build has a new code signature, so macOS may ask for Keychain access (and
the microphone) again. StagePilot does not wait for the dialog: it starts, serves the dashboard and
runs Playback, ProPresenter, MIDI and lights while the dialog is open, even on a locked screen.
Only the feature that needs the answer shows it. Planning Center reads \"Waiting for keychain
access\" (or \"Keychain access was refused or failed\" after **Deny**), tries again every 30 s and
when you sign in or save again, and connects on its own as soon as you click **Always Allow**; no
restart is needed: when the keychain answers, the Planning Center plugin is started again (if its
first start had failed), so `/api/v1/health` and `plugins.planning_center.status` go back to ok
instead of keeping the startup error. A refused or unanswered microphone only leaves out loudness (the Lighting strip
says so); lights still record. Stored secrets are never deleted because a prompt failed.

Other native calls that could wait, and why they cannot hold anything up: the audio input list and
open run on blocking threads with a 1.5 s or 2 s wait; the Remote credential broker serves each
request on its own thread (at most 8 at once) and the Remote status route answers within 3 s; MIDI
port listing (CoreMIDI, WinMM, ALSA) shows no permission prompt and already runs on a blocking
thread, so it is left as is.

## Future Developer ID releases

The Developer ID release flavor (a real Developer ID Application identity, Hardened Runtime, secure
timestamps, two entitlements and Apple notarization) is implemented by `scripts/sign_macos_bundle.sh
--hardened` and `scripts/notarize_macos_release.sh`; it is documented in
[Releasing StagePilot](releasing-stagepilot.md#macos-developer-id-signing-and-notarization). Only a real
notarization run proves Apple accepts it.
