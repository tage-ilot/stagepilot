# Mac App Store screenshots

Six PNGs at exactly 2560 x 1600 (RGB, no alpha), in the order the store shows them (Apple allows up to 10). Alt text for each is in
[`../listing.md`](../listing.md) ("Screenshots"); `scripts/store_listing.test.mjs` checks the file names, the size and the colour type.

Retaken on 2026-12-15 from `main` at f4883d97 (the 2.47.2-rc.1 engine plus Agent Access, with the version string set to the next stable, 2.48.0).

## How they were made

Nothing of a church was used. Every screen is the demo service ("Sunday Worship — Demo") with stand-ins from `tools/` on this machine's own `127.0.0.1`.

```sh
cd frontend && npm ci && STAGEPILOT_VERSION=2.48.0 npm run build    # Node 22; the window
STAGEPILOT_VERSION=2.48.0 cargo build -p stagepilot-server           # the Backend card reads v2.48.0
# the demo backend with the built window (HOME is an empty folder: nothing real is read or written)
HOME=$SCRATCH/home stagepilot-server --demo --port N --web-root frontend/dist
# the stand-ins for Playback, its Library Link and ProPresenter (docs/preview-live-link.md)
python3 tools/preview_propresenter_link.py --port M --stagepilot 127.0.0.1:N --api-port 21025 --playback-port 28080 --library-port 8780
```

Browser: headless Chromium through Playwright, viewport 1680 x 1050 at device scale factor 2560 / 1680, scroll bars hidden, a page screenshot;
converted to RGB with Pillow.

| File | Where | State |
| --- | --- | --- |
| `01-dashboard.png` | the first screen | "Start next" pressed about 35 s before, with ProPresenter's timer stand-in answering |
| `02-presenter-link.png` | Presentation panel, Presenter Link open | the stand-in ProPresenter and a "Ready" Presenter Link (the preview's "Another computer: Ready" state), playlist *Sunday Morning Service*, section *Closing*, 4 songs, Auto-Presenter off |
| `03-auto-presenter.png` | Presentation panel, Auto-Presenter open | switched on, the first song playing in the stand-in Playback for about 100 s: "Following: Chorus 1, slide 4" |
| `04-playback.png` | Playback panel | Playback API and Library Link (paired with the stand-in, version 0.5.3) connected |
| `05-remote.png` | Backend panel, Remote access | the test Remote manager (`--contract-diagnostics`, after a PIN session): connected, two Operators at `example.com` |
| `06-agent-access.png` | Backend panel, Model context protocol access | the same engine after a PIN session: **Allow MCP actions** off, **MCP Preferences** open |

## What changed since the first set (2026-12-01, 2.46.0)

- Every shot now reads v2.48.0 in the Backend card and today's date; the first set said v2.46.0.
- **New: `06-agent-access.png`** (Agent Access / MCP). `05-remote.png` now has two Operators, so the red "Last Operator protection" warning is gone.
- `03-auto-presenter.png`: the first set said "No cues: following by bars" under each song, because Auto-Presenter used to fall back to an even split. It follows by Playback lyric cues only now, so the stand-in Library Link was given synthetic lyric cues for this shot.
- The Access PIN line (it prints the default PIN) is scrolled out of `05` and `06`.

## What differs from a real run (see UNSURE 7 in `listing.md`)

- A browser window, not the sandboxed app: no title bar, no "Choose the ProPresenter folder" card, no Companion card.
- Small changes to the stand-ins were needed and are **not committed** (a copy of `tools/` was edited): the ProPresenter stand-in answers the timer writes and remembers the timer's duration (it only knows songs), the Library Link stand-in sends one Lyrics Bus cue per section of each song, and a small script drives the Playback stand-in (select a song, play).
- The stand-ins cannot import a song (no Mac here), so in `03` two songs say "Not in the ProPresenter playlist" and `04` says "No order yet". They are what the app says in that state.
- The Remote address is the test manager's `https://contract.stagepilot.example`; no tunnel was started.
- The song titles are the demo plan's own and the stand-ins' (real, public songs). The e-mail addresses are `@example.com`; the passwords typed to make the Operators were random and are not stored.

Retake them after any change to the window's layout or wording, and from the sandboxed app on a Mac if real screenshots are wanted before submitting.
