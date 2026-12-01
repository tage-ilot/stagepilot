# Mac App Store screenshots

Five PNGs at exactly 2560 x 1600 (RGB, no alpha), in the order the store shows them. Alt text for each is in
[`../listing.md`](../listing.md) ("Screenshots"); `scripts/store_listing.test.mjs` checks the size and colour type.

## How they were made

Nothing of a church was used. Every screen is the demo service ("Sunday Worship - Demo") with stand-ins from `tools/` on this machine's own `127.0.0.1`.

```sh
cd frontend && npm ci && npm run build                       # Node 22
STAGEPILOT_VERSION=2.46.0 cargo build -p stagepilot-server   # the Backend card reads v2.46.0
# the demo backend with the built window (`--web-root` or STAGEPILOT_WEB_ROOT)
stagepilot-server --demo --port N --web-root frontend/dist
# the stand-ins for Playback, its Library Link and ProPresenter (docs/preview-live-link.md)
python3 tools/preview_propresenter_link.py --port M --stagepilot 127.0.0.1:N --api-port 1025 --playback-port 8080
```

Browser: Chrome through DevTools, viewport 1680 x 1050 at device scale factor 2560 / 1680, scroll bars hidden, `Page.captureScreenshot`; converted to RGB with Pillow.

| File | Where | State |
| --- | --- | --- |
| `01-dashboard.png` | the first screen | "Start next" pressed about 35 s before, with ProPresenter's timer stand-in answering |
| `02-presenter-link.png` | Presentation panel, Presenter Link open | the stand-in ProPresenter and a "Ready" Presenter Link, playlist chosen, 4 songs |
| `03-auto-presenter.png` | Presentation panel, Auto-Presenter open | switched on, the stand-in Playback playing the first song: "Following: ..." |
| `04-playback.png` | Playback panel | Playback API and Library Link (paired, version 0.5.1) connected |
| `05-remote.png` | Backend panel, Remote access | the test Remote manager (`--contract-diagnostics`): connected, one Operator `volunteer@example.com` |

## What differs from a real run (see UNSURE 6 in `listing.md`)

- A browser window, not the sandboxed app: no title bar, no "Choose the ProPresenter folder" card, no Companion card.
- Small changes to the stand-ins were needed and are not committed: the ProPresenter stand-in answered the timer writes (it only knows songs), the made-up folder held one file per song, the Playback stand-in selected a song of the plan and announced today's setlist, and the Remote stand-in's address was changed to `demo.stagepilot.example`.
- The stand-ins send no lyric cues, so the Auto-Presenter says "No cues: following by bars" for each song.
- The song titles are the demo plan's own.

Retake them after any change to the window's layout or wording.
