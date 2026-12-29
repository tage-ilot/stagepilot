# Privacy: what data leaves the computer

This is the evidence behind the [privacy policy](privacy/index.html) and the
[App Store privacy answers](mac-app-store-privacy.md). It was written from the code, not from the
docs. Read at `main` (`f2c7652c`) and at the Mac App Store branch `feat/mas-build-flavor`
(`18e1e2cf`, PR #438, not merged yet). When code changes, re-check the rows below before changing
the policy page.

Two flavors:

- **direct**: the signed download from GitHub releases (updates itself).
- **mas**: the sandboxed "StagePilot Live" build for the Mac App Store (no updater). In this
  branch the only code differences that touch data are: the updater is compiled out, the
  automatic helper update is off, and Start-at-login is unavailable. **Nothing about the
  check-in, the city lookup, Remote Access, the Bible service or "Send logs" is different in
  `mas`.**

Status words: **default on** = happens without the person doing anything; **opt-in** = needs the
person to turn something on or press a button.

## Summary

| # | Flow | Goes to | Default | Person can switch it off | direct | mas |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | Control-plane enrolment and 6-hourly check-in | StagePilot control plane (Cloudflare Worker) | **default on** | **No** (no setting, no environment variable) | yes | yes |
| 2 | Weekly city lookup | db-ip.com | **default on** | Only with environment variable `STAGEPILOT_DISABLE_IP_LOOKUP=1` | yes | yes |
| 3 | Remote Access (tunnel) | Control plane, then Cloudflare | opt-in (off by default) | Yes (the switch) | yes | yes |
| 4 | Planning Center | api.planningcenteronline.com (and the sign-in relay on the control plane) | opt-in (person signs in) | Yes (Disconnect) | yes | yes |
| 5 | Shared Bible service (VerseVision) | Control plane, then a Bible provider | opt-in (person uses the VerseVision page) | Yes (use own keys, or do not use the page) | yes | yes |
| 6 | "Send logs to developer" | Control plane (R2 storage) | opt-in (button) | Yes (do not press it) | yes | yes |
| 7 | Update check | github.com | default on | **No** | yes | **no** (compiled out) |
| 8 | ProPresenter, Playback, Lightkey, lights, MIDI, OSC, helpers | Computers on the same network | opt-in (person enters or finds the address) | Yes | yes | yes |
| 9 | Microphone | stays on the computer | opt-in (person starts a recording) | Yes (do not record; macOS permission) | yes | yes |
| 10 | Crash or analytics reporting | nothing | n/a | n/a | none | none |

## 1. Control-plane enrolment and check-in (the "I exist" signal)

- **What is sent.**
  - Once, `POST /v1/installations/enroll` with `{nonce, deviceName}`: `nonce` is a random UUID made
    on the computer (`bootstrap.rs` `ensure_enrolled`, line ~469); `deviceName` is the computer's
    **host name** (`desktop.rs` `local_device_name`, line 110), control characters stripped, at
    most 253 characters. On a Mac this is often something like "Pat's MacBook Pro", so it can
    contain a person's name.
  - Then at start and **every 6 hours** (`LIGHTWEIGHT_CHECKIN_INTERVAL_SECONDS`, `desktop.rs`
    line 25; the loop is `desktop.rs` lines 369-408): `GET /v1/installations/<installation id>/status`
    with a bearer credential and two query parameters, `deviceName` (the same host name) and
    `location` (the city text from flow 2, when there is one) (`beta_control.rs` lines 395-410).
    It is sent again straight away when the city text changes.
  - Not sent: no version, no operating system, no user-agent (the HTTP client sets none,
    `http.rs` lines 224-229), no Planning Center data, no settings, no song names. The request
    carries a TLS connection, so the control plane's host (Cloudflare) necessarily sees the
    computer's public IP address.
- **Where.** `https://stagepilot-beta-control-plane.stagepilot-illuminary-beta.workers.dev`
  (`bootstrap.rs` line 17), a Cloudflare Worker with one Durable Object, run by the
  developer.
- **When.** At start and every 6 hours while StagePilot runs, **whether or not Remote Access is
  on** (`desktop.rs` line 367: "UNCONDITIONALLY (independent of Remote Access)"). Failures are
  silent and retried at the next interval.
- **Why.** The beta fleet page (how many installs, which city) and to give each computer an
  identity. That identity is also what flows 3, 5 and 6 use to prove who is asking.
- **What the Worker keeps** per installation (`control-plane/src/index.ts` `interface Installation`,
  lines 66-135): random installation id, generated hostname `sp-<id>.illuminary.studio`,
  `deviceName` (host name), `reportedLocation` (city text), `lastCity` / `lastRegion` /
  `lastCountry` (Cloudflare's own location guess for the connection, from `request.cf`, lines
  2673-2686; the IP address is not stored), `createdAt`, `updatedAt`, `lastSeenAt` (rewritten at
  most every 10 minutes), phase/generation/tunnel fields, rate-limit windows, an optional label
  the developer types, and Bible usage counters (flow 5).
  For the one-time enrolment limit (3 new installs per network per 24 hours) the Worker keeps a
  keyed HMAC hash of the source IP (IPv6 reduced to /64), never the address, for 24 hours
  (`docs/remote-control-plane.md`, "Durable identity and ownership").
- **Kept how long.**
  - A new installation is **revoked 48 hours after creation** unless the developer pinned it
    (`DEFAULT_INSTALLATION_TTL_HOURS`, line 281). Revoking removes tunnel and DNS and makes the
    credential stop working; it marks the record archived. It does **not** delete the record.
  - The automatic **deletion** (`purge`, `TEST_PURGE_OFFLINE_HOURS = 48`, line 289) only applies
    to **test** installations (a known test network or a known test host name). Ordinary
    installations "are always kept, however long they are offline" (`docs/remote-control-plane.md`,
    purge section). **So for an ordinary person's computer the record stays until the developer
    deletes it by hand. UNSURE: there is no deletion route a person can call, and no written
    retention period. See the questions at the end.**
- **Needs the person to turn something on.** No.
- **Can it be switched off.** No setting and no environment variable switches off the check-in
  (searched: `rg DISABLE` finds only `STAGEPILOT_DISABLE_IP_LOOKUP`). The only way to stop it is to
  block the host name in the firewall, or to not run StagePilot.
- **Stored on the computer.** The credential in the OS keychain (service
  `org.stagepilot.desktop.remote`, `native_credentials.rs` line 13; on macOS one vault item);
  non-secret recovery metadata (installation id, hostname, port, nonce) in StagePilot's settings
  folder.
- **Edge case.** The city is also known to the Worker from Cloudflare's guess on every check-in
  (`recordRequestGeo`). So even with flow 2 switched off, a city, region and country are still
  stored per installation. Switching off flow 2 alone does not stop location reaching the control
  plane; only stopping the check-in does.

## 2. Weekly city lookup (db-ip.com)

- **What is sent.** `GET https://api.db-ip.com/v2/free/self` (`ip_location.rs` line 17). No key,
  no account, no StagePilot identifier, no query. db-ip.com sees the computer's public IP
  address (it must, to answer) and replies with that address and the place it belongs to. The app
  keeps **only the formatted city text** (for example `Rancho Mirage, CA`, at most 80
  characters); the address in the answer is never parsed, stored, sent or logged
  (`ip_location.rs` header comment and `lookup_city`).
- **When.** On a running app, when no city is stored or the stored one is older than 7 days
  (`REFRESH_AFTER_SECS`, line 21). After a failure it waits at least an hour and at most 4 failures
  a day. It runs on its own task, right after the first check-in, for the **production app only**
  (`launch.rs` lines 225 and 232).
- **Why.** So the fleet page shows a city.
- **Kept.** On the computer, in `location.json` (city text and timestamps), until StagePilot's
  settings folder is deleted. db-ip.com's own retention is theirs (UNSURE: not read; see
  <https://db-ip.com/privacy>).
- **Needs the person to turn something on.** No (default on).
- **Can it be switched off.** Only with the environment variable `STAGEPILOT_DISABLE_IP_LOOKUP=1`
  (`1`, `true` or `yes`; `ip_location.rs` lines 20-40). **There is no setting in the window.** A
  sandboxed Mac app started from the Finder does not read a person's shell environment, so on
  `mas` the variable is not usable by a normal person in practice (UNSURE: not tried on a Mac).
  `DesktopOptions.ip_lookup_disabled` (`desktop.rs` line 87) is an existing override but is only
  set by tests.

## 3. Remote Access (Cloudflare tunnel and Worker provisioning)

- **Default.** Off. Nothing below happens until the person turns Remote Access on
  (`docs/security.md`, "Remote access"; `desktop.rs` line 410: provisioning only when
  `feature.intent().enabled`).
- **What is sent when on.** To the Worker, with the installation credential: `POST .../provision`
  (body: the new `generation` UUID, plus `deviceName` and `location`), `POST .../reconcile`,
  `POST .../disable`, `POST .../revoke`, `POST .../reenroll` ("Regenerate Remote link"),
  `GET .../status` (`beta_control.rs`, `bootstrap.rs`). The Worker creates a named Cloudflare
  tunnel and one DNS record `sp-<installation id>.illuminary.studio`, then returns the tunnel's run
  token to that installation only.
- **The tunnel.** The bundled `cloudflared` (started with `--no-autoupdate`, token passed in its
  environment, `connector.rs` lines 120-190) makes an outbound connection to Cloudflare. A phone or
  browser that opens the person's Remote address talks to Cloudflare, which forwards the traffic
  through the tunnel to a loopback port on the person's computer. **Cloudflare therefore sees and
  carries all Remote Access traffic** (the dashboard pages, API calls, session cookies, the
  PIN-protected sign-in). StagePilot's own Worker is not in that path. Cloudflare's rules for
  that are its own.
- **Kept.** Tunnel and DNS record exist only while Remote Access is on; "disable" deletes both
  (`docs/remote-control-plane.md`, "Finite beta guardrails"). The installation record from flow 1
  remains.
- **Switch off.** The Remote Access switch in the window. It removes the local token first, then
  asks the Worker to delete the tunnel and DNS record.

## 4. Planning Center

- **Where.** `https://api.planningcenteronline.com/` (`client.rs` line 29) and the sign-in page
  `https://api.planningcenteronline.com/oauth/authorize` (opened in the person's browser).
- **Scope.** OAuth with the single scope `services` (`oauth.rs` line 32). Endpoints read: service
  types, plans, plan times, plan items under `services/v2/` (`client.rs` lines 31, 621-666). **The
  only write** is `PATCH .../plans/<plan>/items/<item>` setting a song item's `length`, and only
  after the person confirms "Update Planning Center" (`client.rs` lines 1005-1020;
  `docs/playback-api.md` line 519).
- **The sign-in relay.** StagePilot's OAuth client secret is kept on the control plane, so the
  sign-in goes through it: `POST /v1/planning-center/oauth/flow`, `/token` and `/refresh`
  (`oauth.rs` lines 380-424). The Worker receives the one-time authorization code, the PKCE
  verifier or the refresh token, adds the secret, calls Planning Center's token endpoint and
  returns the answer (`index.ts` `pcoOauthExchange`, lines 1717-1782). **It stores none of these**
  (only a 60-second per-network rate counter keyed by a hash of the IP). The tokens are in the
  Worker's memory for the length of the request. UNSURE: Cloudflare's own Worker logs (flow 1,
  UNSURE 3) might record the URL of these requests, which carries no token (they are in the
  body).
- **User-agent.** Requests to Planning Center carry `StagePilot/<version> (https://github.com/tage-ilot/stagepilot)`
  (`models.rs` line 54), so Planning Center sees the app version.
- **Kept on the computer.** Access and refresh tokens in the OS keychain (service `StagePilot`,
  account `planning-center-oauth`; an older personal-access-token path uses account
  `planning-center-secret`; `settings.rs` lines 31-33). Never in `settings.json`.
  A downloaded plan is cached in the settings folder (`plan_cache.rs`).
- **Needs the person to turn on.** Yes: signing in to Planning Center.
- **Switch off.** Disconnect (`/api/v1/planning-center/oauth/disconnect`) deletes the stored
  tokens. The person can also revoke StagePilot in Planning Center.

## 5. Shared Bible service (VerseVision)

- **What is sent.** VerseVision is a page inside StagePilot (`/versevision/` on the local port).
  When the person uses it with no Bible keys of their own, the verse **reference and Bible
  version they asked for** (at most 500 characters, at most 40 verses per request,
  `bible.ts` lines 34 and 37) go to the control plane
  `POST /v1/installations/<id>/bible/passage` with the installation credential. The Worker fetches
  the text from the provider (API.Bible, YouVersion or ESV, `bible.ts` lines 45-49) with the
  developer's key. The installation also sends `bible/reserve` / `slot` counters.
- **Kept.** Per installation: two counters (hour and day windows, in the installation record) used
  for limits (`index.ts` lines 1855-1900). Passage text is cached in Cloudflare's cache for up to 30
  days, keyed by the reference and version, not by installation (the ESV text is never cached).
  No passage text or key is logged (`bible.ts` header). The pastor's notes and sermon text stay on
  the computer; only the reference leaves.
- **Needs the person to turn on.** Yes: opening and using the VerseVision page. It requires an
  enrolment (flow 1).
- **Switch off.** Do not use the page, or type their own Bible keys on VerseVision's Config page
  (they go to a local owner-only file, `keys/keys.env`, and VerseVision then calls the Bible
  provider itself).

## 6. "Send logs to developer"

- **What is sent.** A diagnostic bundle (`desktop/src-tauri/src/lib.rs` lines 886-905): app
  version, operating system name, architecture, an optional front-end error text, the backend log
  (newest first, trimmed to fit the 2 MB cap, `DIAGNOSTIC_BUNDLE_MAX_BYTES`, `lib.rs` line 877), plus the last Playback scan result and
  recent Playback log lines (`diagnostics.rs` `with_playback_section`). Sent to
  `POST /v1/installations/<id>/diagnostics` on the control plane, with the installation credential.
  **UNSURE:** the logs can contain song titles, Planning Center plan names, local network
  addresses and ProPresenter or Playback library paths. Which of these are redacted was not
  verified line by line (`diagnostics.rs`; `docs/security.md` asks for allow-list redaction).
- **When.** Only when the person presses "Send logs to developer" (error screen, crash-loop
  dialog, backend setup panel). Needs an enrolment (flow 1); otherwise it says it cannot.
- **Kept.** In an R2 bucket (`stagepilot-beta-diagnostics`) under the installation id for **30
  days** (`DIAGNOSTICS_RETENTION_DAYS`, `index.ts` line 339). The deletion is lazy: it runs on the
  next upload, not on a timer, so a bundle can stay longer if nobody uploads (comment at lines
  2355-2361). Cap 8 GiB, 2 MB per bundle, 6 uploads an hour per installation.
- **Switch off.** Do not press the button. There is also "Copy log", which copies to the clipboard
  only.

## 7. Update check (direct only)

- **What.** `GET https://github.com/tage-ilot/stagepilot/releases/latest/download/latest.json`
  (`desktop/src-tauri/tauri.conf.json`, `tauri.macos.conf.json`, `tauri.release.conf.json`: `plugins.updater.endpoints`). If the person agrees, the update file is
  downloaded from the same GitHub release. GitHub sees the computer's public IP address and the
  request. UNSURE: whether Tauri's updater adds the current version or target to the request
  headers (the endpoint has no `{{current_version}}` placeholder; not checked in the plugin).
- **When.** About 5 seconds after start, then every 6 hours and when the window gets focus after
  6 hours (`useUpdater.ts` lines 61-62, 130-135).
- **Switch off.** No setting. In `mas` the whole updater is compiled out (`lib.rs` line 36 refuses
  a build that has both) and the App Store does the updating.

## 8. Everything on the local network

ProPresenter (HTTP API), MultiTracks Playback (and its Library Link helper), Lightkey and the
lighting computer, MIDI, OSC, and the helper installers StagePilot hands to other computers all talk
**to addresses on the same network only**. StagePilot checks that these addresses are private
(`crates/stagepilot-propresenter/src/link/helper.rs` `private_target`, line 131, refuses public addresses). Nothing goes to the
internet. The automatic helper update pushes signed helper code to another computer on the network
in `direct`; it is off in `mas` (`docs/mac-app-store.md`). MultiTracks has an online MCP service
that StagePilot's setup notes mention (`docs/multitracks-client-registration.md`), but the app
itself has no call to it (searched: no `multitracks.com` in `crates/`, `desktop/`, `frontend/src/`).
Remote Access serves the same dashboard from the computer, so a person's phone sees the same data
the window shows.

## 9. Microphone

Only when the person records lights for a song that has no Playback waveform, or opens the input
picker. The app measures loudness numbers from the audio input, keeps those numbers with the song's
light settings on the computer and **never saves or sends audio** (`NSMicrophoneUsageDescription`:
"It never saves audio"; `docs/lights.md` lines 1352-1430). macOS asks permission. In `mas` this uses
`com.apple.security.device.audio-input`.

## 10. Crash and diagnostic upload, analytics

None automatic. Searched the Rust code, the front end and `package.json` for analytics, crash
reporting, telemetry and advertising SDKs: none. The window's content security policy only allows
connections to itself and to `127.0.0.1` (`tauri.conf.json` line 31), and it loads no external fonts
or images. The only upload of logs is flow 6, by button.

## What stays on the computer

| What | Where | Notes |
| --- | --- | --- |
| Settings (hosts, ports, song order, light settings, learned order, cached plan) | `settings.json` in StagePilot's folder (`~/Library/Application Support/StagePilot` direct; the app's container in `mas`) | Never holds passwords or tokens |
| Planning Center tokens, helper keys, control-plane credential | OS keychain (Keychain on macOS, Credential Manager on Windows) | `settings.rs` lines 31-37, `native_credentials.rs` |
| Remote Access sign-in records | `identity.sqlite3` in the settings folder | Local; while wrong passwords are counted also a hash of the caller's network address, dropped at the first sign-in after five minutes (the dashboard PIN is stored as a salted PBKDF2 hash, `docs/security.md`) |
| City text, enrolment metadata | `location.json`, enrolment files | Flows 1-2 |
| Logs | `stagepilot-backend.log` + two older copies, 5 MB each (`lib.rs` line 47) | Local; sent only by flow 6 |
| VerseVision files, own Bible keys | `versevision/` folder, keys owner-only | Local |
| Recordings of loudness | with the song's light settings | Numbers only |
| Habit journal and preferences (the AI features) | `agent.sqlite` next to the settings file | What: one row per step you did on the dashboard or decided on when an AI asked for something (the kind of step, the service type id, weekday, time of day, up to six words of the plan's title, and a few allow-listed settings: playlist id, header name, setlist id, Auto-Presenter on or off, length category id), plus preferences you or an AI saved. Never song titles, emails, access codes, files, or anything an AI wrote in a request. Why: so an AI can ask what you usually do. How long: 400 days, at most 20,000 rows. Stays here: never sent anywhere, left out of "Send logs to developer", of exports and of the saved settings. Delete: switch **Allow persistent local context** off in MCP Preferences to stop learning (there is no screen to list or forget what was learned in this version; the admin routes `DELETE /api/v1/agent-admin/habits` and `.../habits/{id}` still do), or delete the file with the other settings. Learning is on once any AI access exists and off before. |
| Web AI apps (claude.ai, ChatGPT): clients, grants, codes | `agent.sqlite` next to the settings file | What: for each app that registered, the name it gave itself (up to 80 characters, text only) and the redirect address it asked to return to; for each connection you allowed, which person allowed it, what it may do, when, and a hash of its tokens; short-lived records of connection requests (ten minutes) and one-time codes (one minute, kept a day to notice a replay). Never a token, code or secret in readable form. Why: so an app can connect and be cut off. How long: unused app registrations go after an hour, a connection's refresh token after 30 days, requests and codes as above. Stays here: never sent anywhere except to the app you allowed, in answer to its own requests; left out of "Send logs to developer". Delete: press **Revoke MCP Access** in MCP Preferences (it ends every connection at once). Off until you switch on web AI apps. |

Uninstalling does not remove these (`docs/versevision.md`). A person deletes the settings folder to
remove them.

## Decision for `mas` (the App Store build), 2026-11-29

Hunter decided **not** to gate the check-in or the city lookup behind Remote Access and not to change
the code. `mas` makes the same check-in (flow 1) and weekly city lookup (flow 2) as `direct`, whether
or not Remote Access is on. The store answer therefore **declares it** instead of avoiding it:

- **Not "Data Not Collected".** Flow 1 sends a per-installation record (a random id, the computer's
  host name, the city text, a last-seen time) and the server also sees the connection's IP address
  and keeps Cloudflare's city, region and country guess for it. Apple counts that as collected.
- **Declared as:** Identifiers > Device ID; Location > Coarse Location; Other Data (the host name, which
  can hold a person's name); purpose Analytics (and App Functionality for the Remote Access address);
  **linked**, **not used for tracking**. Opt-in items: Diagnostics > Other Diagnostic Data (and
  Other User Content, UNSURE) for "Send logs", Usage Data > Product Interaction for the shared Bible
  service. Planning Center is not listed (flow 4). The answers are in `mac-app-store-privacy.md`, the
  matching privacy manifest is `desktop/src-tauri/mas/PrivacyInfo.xcprivacy`.
- **What the check-in does not send** (read in `desktop.rs`, `beta_control.rs`, `http.rs`): no app
  version, no operating system, no user-agent. (The policy says so; if someone wants version counts
  later, that is a new field and a policy change.)

Still possible later, none done: stop storing Cloudflare's location guess and the host name
(`index.ts` `recordRequestGeo`, `beta_control.rs` lines 395-410, `bootstrap.rs` line 469); a written
retention rule for ordinary installations (`sweepExpired`); turn off Workers request logging
(`wrangler.toml` line 77). Each is a Worker deploy or a change to what the direct download reports.

## UNSURE list

1. **Retention of ordinary installations** (`control-plane/src/index.ts`, sweep lines 738-960 and
   `docs/remote-control-plane.md` purge section): no deletion for non-test installs. Is that
   intended for the public store build?
2. **Host name content** (`desktop.rs` line 110): may contain a person's name. Treated as a
   personal identifier in the policy.
3. **Cloudflare request logs** (`control-plane/wrangler.toml` line 77): Workers Logs may keep the
   request URL (so `deviceName` and `location`) and Cloudflare's metadata. Retention is
   Cloudflare's setting and was not checked.
4. **db-ip.com retention** and **GitHub's** request logging: theirs, not read.
5. **Tauri updater request headers** (flow 7): whether version/target is added. Not checked in the
   plugin source.
6. **Diagnostic bundle contents** (flow 6): song and plan names, paths and local addresses may be
   in the logs. Redaction not verified line by line.
7. ~~`mas` privacy manifest said diagnostics are not linked.~~ Fixed with the declaration above: the manifest
   now lists the data types of the answers file, all linked.
8. **Environment variable on a Finder-launched sandboxed app** (flow 2): believed not usable, not
   tried on a Mac. It no longer matters for the declaration: the lookup is declared, not switched off.
9. **Critical alerts and approval requests.** The Worker has routes for them
   (`POST .../alerts`, `.../approval-requests`, `index.ts` lines 1069-1106) and the Rust client has
   `request_approval` (`beta_control.rs` line 319), but no caller was found in the app
   (`rg request_approval` finds only tests; `AlertSender` has no production sender). If one is
   added later it would store an alert or reason text per installation. Treated as unused.
10. **Third-party Bible providers' own retention** (API.Bible, YouVersion, Crossway ESV): theirs.
11. **Export compliance** is a legal self-classification, see the answers file.
