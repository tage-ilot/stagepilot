# Security model

StagePilot will handle vendor credentials and control production systems. The
current foundation minimizes its network and desktop permissions, but it has not
completed a production security review.

## Current defaults

- The server binds to `127.0.0.1:8765` unless LAN dashboard access is explicitly enabled.
- Browser dashboard access requires a PIN by default. LAN access cannot be switched
  on while the PIN is still the factory one (`1234`).
- The server answers only to names that are this computer's own (see "The name in the
  address").
- Demo mode is enabled and needs no external credentials.
- Local environment and configuration files are ignored by Git.
- The Tauri window receives only `core:default`; shell execution and broad file
  system capabilities are not granted.
- The Tauri content security policy limits connections to the local server and
  local Vite development server.
- The server runs inside the desktop process (no separate backend executable), so the
  shell supervises it directly; see `desktop-packaging.md`.

- VerseVision is served at `/versevision/` by the same server, behind the same PIN and Origin check, and is refused (404) on the Remote Access address; its Bible keys are kept in an owner-only file under the settings folder (`versevision.md`).

Loopback binding reduces exposure but is not authentication. Another process
running as the same user may still be able to call a local service.

## The name in the address

Every request to the main listener is checked before any handler, WebSockets included: the name it was sent to (the
`Host` header) must be one that cannot come from public DNS. Anything else gets a short `403` in plain text. Accepted, with
any port:

- loopback: `localhost`, names ending in `.localhost` (the desktop window's own host among them), `127.0.0.0/8`, `::1`;
- private and link-local addresses (`10/8`, `172.16/12`, `192.168/16`, `169.254/16`, `fc00::/7`, `fe80::/10`);
- names without a dot (`stage-mac`);
- this computer's own host name, and its first part (on a Mac also the Bonjour name) with `.local`. A changed name is found
  within half a minute; and
- the exact names and addresses in `STAGEPILOT_ALLOWED_HOSTS` (`configuration.md`), for a name in your own DNS, a VPN
  address such as `100.64.0.10`, or a public address used inside your network.

More than one `Host`, or a second name in the request line, is refused. A request with no `Host` at all names nothing and is
passed on: browsers always send one. The check comes in addition to the PIN, the Origin check and the bearer of an AI
app, and replaces none of them. The remote listener is separate: it listens on loopback for the tunnel only and has its own rules
(below).

## The dashboard PIN

- A new PIN has at least 6 characters and is not the factory one, one repeated character or a plain run (`123456`,
  `987654`).
- LAN access cannot be switched **on** while the PIN is the factory one, whether or not a PIN is asked for at that moment
  (`409` with the reason; the settings page asks for a new PIN first).
- Nothing changes by an update: a shorter or factory PIN that is in use goes on working, and LAN access that is on stays on.
  While it is on with the factory PIN, the header status and its list say **Choose a new dashboard PIN** until there is one.
- Five wrong PINs from one address lock that address for 30 seconds, then longer; 30 from anywhere in ten minutes lock
  everybody for five minutes. The desktop window is never locked.

## Credential rules

- Never commit real credentials, paste them into issues, or use them in tests.
- Never put secrets in URLs, exception messages, event payloads, public state,
  WebSocket messages, analytics, or diagnostic exports.
- Accept a secret in a dedicated write-only input path and return only whether
  it is configured.
- Redact by field allow-list before structured logging; do not rely solely on
  matching known key names after serialization.
- Use the operating system's credential store when persistent secret storage is
  implemented. A plain JSON settings file is not an acceptable final store.
- Rotate a credential immediately if it may have entered Git history or logs.

The tracked `.env.example` contains empty placeholders only. An untracked `.env`
is convenient for development, not a production secret vault.

## Remote access

Remote and LAN access are disabled by default. The general settings panel offers
an explicit LAN mode for trusted private production networks. Browser access is
protected by an HTTP-only session cookie after PIN verification; API and
WebSocket requests are rejected until authentication succeeds. The PIN is
stored as a salted PBKDF2 hash and is never returned by the settings API.
Protection can be disabled explicitly.

LAN mode still has no TLS, so every device on that network must be treated as
trusted and the PIN must not be reused for another account or service. Do not
enable it on public Wi-Fi or expose its port to the internet.

**Remote sign-in** (email and password, only on the remote listener) counts wrong passwords for five minutes: 5 from one caller,
20 for one account from all callers together, 600 in all. A right password is not counted, and a caller that is out of attempts uses up nobody
else's. The caller is the address Cloudflare's connector reports, believed only from this computer itself, where the
connector runs; an IPv6 /64 is one caller, and requests without a single valid address share one place. It is a fairness key, never a
credential, and is kept only as a hash. The table cannot grow beyond the 600 counted attempts. What remains: the
limit for one account also holds its owner while it is used up, for at most five minutes. Other accounts, open sessions, the
local network and the desktop window are not affected. The body of a sign-in must arrive within
5 seconds, so slow requests give their connection place back.

Web AI apps (claude.ai, ChatGPT) are the one exception, off by default and only through Remote Access: see `agent-api.md`, "Connect Claude on the web or ChatGPT". It opens a short, exact list of paths (OAuth 2.1 with PKCE S256, `/mcp`) to the internet without a login, each with its own body cap and rate limit, and lets a signed-in remote Operator (never a Viewer) cut off an AI and decide a request that waits from the phone. Everything else is as described here.

**Allow MCP actions (AG-9).** An AI that is connected to StagePilot (Agent Access, `agent-api.md`) changes nothing unless a person switches on **Allow MCP actions**, in StagePilot configuration under Model context protocol access. It is off by default and only a person can change it (a dashboard PIN session or the desktop app's per-launch secret; an agent Bearer is refused on the whole `agent-admin` namespace, and the route is a 404 through Remote Access). While it is on, setup requests from an AI run at once and nobody approves them first. Say plainly what that gives up: **a prompt-injected AI (a hostile email, a poisoned song title or plan note it read) can cause setup changes immediately.** What still limits it: the setup-only tool surface (no timer, triggers, live lights or layers, credentials, Remote Access, PIN, users, installs, updates, diagnostics, files or commands); every step checked against the live state again just before it runs (a changed world stops it, nothing is written); the executor's own guards (timer idle, nothing live, ProPresenter's screen clear); one request at a time; at most 20 queued per access; every request, every approval by the switch and every change of the switch in the audit log and the request's event log; and turning the switch off, which stops anything not yet started at its next step. **Revoke MCP Access** ends every access and web connection at once and makes one new access (the new code is shown once, never logged or stored in the clear). It never changes the switch.

**Verses and sermon points through VerseVision (AG-11).** With **Allow MCP actions** on, an AI can ask VerseVision's own engine, inside StagePilot's process, to write NEW presentation files into the ProPresenter library of the computer StagePilot runs on, and to add them to a playlist section. It cannot reach VerseVision's page (a Bearer on `/versevision/` is still refused, and the page stays local-network only), it shows, triggers and starts nothing, it never replaces or changes an existing presentation, and each import is in VerseVision's history where a person can undo it. It waits while the timer runs, a song plays or ProPresenter's screen shows something. What the AI writes is checked plain text (no line breaks, markup or hidden characters), and a Bible key is never read by these tools or shown in any answer, log, audit row or history entry.

Internet-facing access is otherwise unsupported. Before listening beyond a trusted LAN,
the project needs an explicit threat model and tested controls for:

- user and device authentication;
- authorization for control actions versus read-only state;
- TLS termination and certificate management;
- strict allowed origins and WebSocket origin checks;
- rate limits and bounded request sizes;
- firewall and network-segmentation guidance; and
- log, error, and settings response review for sensitive data.

CORS controls which browser origins may read responses; it does not protect an
API from non-browser clients and must not be presented as access control.

## External data and control actions

Planning Center titles, song names, MIDI labels, ProPresenter timer names, and
plugin messages are untrusted data. Validate lengths and types, render text
without HTML injection, and avoid interpolating values into shell commands or
paths.

Control actions should be typed, authenticated when remote access exists, safe
at index boundaries, and protected against accidental duplicate delivery. A
zero-duration song must never start a timer. Network calls require timeouts and
bounded retries so a malicious or broken peer cannot exhaust workers forever.

## Desktop packaging

Release packaging is described in `desktop-packaging.md` and `macos-adhoc-signing.md`;
it must keep defining and testing:

- server lifecycle supervision;
- per-platform code signing and notarization;
- update signature verification and rollback behavior;
- minimum Tauri capability permissions;
- a production content security policy without development origins; and
- clean failure behavior for port conflicts and stale child processes.

Do not add Tauri shell or unrestricted process permissions merely to make a
development command convenient. Introduce the narrowest permission with a clear
call site and review it as a security-sensitive change.

## Reporting a vulnerability

Do not publish exploit details or secrets in a public issue. Until a dedicated
private reporting address is documented, submit a redacted request asking a
maintainer for a private contact channel.

**Pictures, videos and notes from an AI (AG-11).** With **Allow MCP actions** on, an AI can send single pictures, videos and plain-text notes to a staging folder (`versevision/agent-uploads/`, owner-only, files named by random id) and ask VerseVision's engine to put them into a NEW presentation, copying the files into ProPresenter's `Media/Assets` (never overwriting). The AI never names a path; zip files, folders, PDF and Word files and web pages are refused by content, so there is no archive to expand and no path to walk. Staged bytes are never executed, served back or readable by any tool; names are reduced to plain file names and shown as text only; caps: 100 MB per file (25 MB in MCP pieces), 20 files and 250 MB held, 24 hours; every piece counts against the access's call limit; Revoke MCP Access, revoking an access and switching Allow MCP actions off delete the files and stop a running import at its next check. An import is refused while the timer runs or the screen is not clear and writes only files; a video that needs converting is converted by `ffmpeg` or `avconvert` only as VerseVision runs them (own timeout, no input from the AI beyond the staged file).

**Lights from an AI (AG-12).** With **Allow MCP actions** on, an AI can edit what StagePilot has saved for the lights: the hand-made cue rows of a song, the pads, and the MIDI channel and note length. It can never fire, test, record, replay or release anything, scan for the Lighting computer, install the helper, or change the lighting connection (Lighting on or off, the method, the output, the OSC address and port, the Lightkey link and its Replay switch). The steps never open the MIDI or OSC output and never call Lightkey; a test keeps fake outputs that record every send and shows they stay empty, and an AI's Bearer is refused (401) on every `/api/v1/lights/**` route. Recorded looks, effects and loudness are out of its reach. It writes only while the timer is stopped and Lighting is not recording or replaying, only from a reading that is still current, and only after a copy of the old value is kept for 30 days so a later step can put it back. What remains: cue rows an AI saves are played later, when a person starts the show, like any other row, so a prompt-injected AI could save a row that does something unwanted at that time. The saved copy and the Lighting screen (where a person can see and delete the row) are the defence. Details and the route table: `agent-api.md`, "Lights".

**Song order from an AI (AG-13).** With **Allow MCP actions** on, an AI can change the saved pairs, skips, setlist choice and Library Link order, and reorder, add to and update lengths in a Planning Center plan it names by id and date. It cannot delete anything in Planning Center (the client has no delete call; a test reads the source), and sends nothing to Playback. It can write one marked Playback line (`[StagePilot]`, in an empty description or in a note in an existing category) and set an item's key to a key its arrangement already has, on that plan's own items only, never a song, arrangement, key record or note category; when it changes a key that was already set, it must tell you, and `restore_planning_center_plan_items` puts it back. Each Planning Center request checks again that the timer is stopped, nothing plays and the switch is still on. Copies of what it replaced are kept 30 days and put back by `restore_song_order` and `restore_planning_center_plan_items`; added items are listed for a person to remove.

**Connection settings from an AI (AG-14).** With **Allow MCP actions** on, an AI can change the saved settings of Planning Center, ProPresenter, Playback (and its Library Link address), the MIDI input and the time zone, from a fixed list of keys per connection. An address it sets must be a private network IP or a `.local` name, because a saved connection can hold a key that StagePilot sends to that address; anything else is refused and never saved, so no stored key can be sent to a new outside address through it. It can never change a credential, password, PIN, token or key, run a test, scan or install, change Remote Access or Agent Access, or change the Lighting connection (saving that reconnects and releases lights). A test lists every route that configures a connection and fails when one is unclassified, another proves an AI's Bearer is refused on each, and canary credentials never appear in an answer, preview, audit row, log, saved copy or fake service traffic. Copies of what it replaced are kept 30 days and put back by `restore_connection_settings`. What remains: a prompt-injected AI can point a connection at another device on the same private network, which would then receive that connection's requests and stored key; the saved copy, the Allow MCP actions switch and the settings page are the defence.
