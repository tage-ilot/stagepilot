# StagePilot Live: Mac App Store listing

Ready to paste into App Store Connect (macOS app "StagePilot Live", bundle `org.stagepilot.desktop`), for the build **2.48.0** (the next stable). **Nothing here has been entered.**
Hunter signs in and pastes; nobody else touches the account. Each text field below is the first code block under its heading, and
`scripts/store_listing.test.mjs` reads exactly those blocks and checks Apple's limits, the URLs, the screenshots, the icon, the version named
here against `desktop/package.json` (see "Version" below), and that no AI product is named (`node --test scripts/store_listing.test.mjs`).
Change a text here and the test shows the new length.

Privacy answers, export compliance and the age rating come from [`../mac-app-store-privacy.md`](../mac-app-store-privacy.md); how the
App Store edition differs from the download is in [`../mac-app-store.md`](../mac-app-store.md). Items marked **UNSURE** are listed again at the end.

## App Information

### Name

Limit 30. "StagePilot" alone is taken by another developer, so the store name differs from the app's own name on purpose.

```text
StagePilot Live
```

### Subtitle

Limit 30.

```text
Follow your service plan live
```

### Category

Primary **Productivity**. Secondary: **none** (leave it empty).

### Price

**Free.** No in-app purchases, no subscriptions.

### Copyright

```text
2026 JPL Church
```

## Version Information

### Promotional text

Limit 170. Can be changed without a new build.

```text
One dashboard for your production team: follow the service plan, count down every song on your screens, and bring in lyrics and lights. Try the built-in demo first.
```

### Description

Limit 4000. Plain text (the store shows no formatting). The third-party product names appear only here, as statements of what the app works with.

```text
StagePilot Live helps a church production team run a service from one dashboard. It follows the service plan, counts down every song, and sends cues to the screens, lyrics and lights you connect.

On the first launch StagePilot Live shows a built-in demo service, so you can try the dashboard, the countdown and every settings screen before you connect anything.

WHAT IT DOES

• Follows the plan. Sign in with Planning Center and StagePilot Live loads the plan for today, or the next upcoming plan, with each song and its length.

• Follows the tracks. It connects to MultiTracks Playback over your network and shows the song that is playing, the time left and what is next. An optional helper on the Playback computer lets it read the song list and exact lengths.

• Runs the screens. For every song it starts a countdown timer and can select a Look in ProPresenter. It can also add the week's songs to a ProPresenter playlist, with each song's arrangement and key.

• Auto-Presenter. While Playback plays a song, StagePilot Live shows the matching lyric slide in ProPresenter. It is off until you turn it on and needs the Playback helper and the ProPresenter link. It follows a song only by Playback's own lyric cues: a song without usable cues is not followed, and it says why.

• Lights. Connect to Lightkey to record a song's lighting and replay it with the song, or send OSC or MIDI cues to another lighting controller.

• Phone and remote access. Optionally open the dashboard on a phone or another computer. By default only this Mac can open it, and Remote Access is off until you turn it on. People you add sign in as Viewers (read only) or Operators (can control).

• AI assistants, only if you want them. You can let an AI assistant that you run yourself look at the service plan, your connections and recent activity. Nothing is connected until you press Copy prompt under Model context protocol access and paste the prompt into your assistant. It cannot change anything until you turn on Allow MCP actions, a switch that is off until you switch it on. Revoke MCP Access cuts off every assistant at once.

• Honest status. Every connection has its own card that says Connected or Not connected, and StagePilot Live will not start a song's countdown if it is not sure the plan and the tracks line up.

WHAT IS DIFFERENT IN THE MAC APP STORE EDITION

• ProPresenter's folder, chosen once. The App Store sandbox lets an app open only folders you choose, so features that read ProPresenter's song library, such as adding songs to a playlist, need you to choose its folder one time.

• StagePilot Companion, optional and free. macOS does not let an App Store app click inside another app, so the few steps that need it (for example importing a song ProPresenter does not have yet) are done by StagePilot Companion, a small separate app that you download yourself from https://github.com/tage-ilot/stagepilot/releases. Without it everything else works, and StagePilot Live says when a feature needs it.

• Playback on the same network. StagePilot Live finds Playback on your local network, so the Playback computer and this Mac must be on the same network. macOS may ask whether StagePilot Live can find devices on your local network: allow it so Playback can be found.

• No start at login: open StagePilot Live when you need it.

• Helpers on other computers are updated by running their setup command again.

• Updates come from the App Store.

PRIVACY

No ads, no tracking, no purchases. StagePilot Live contacts its developer's server about every 6 hours to count installations. It sends a random installation ID, your computer's name and a rough city. Full details: https://tage-ilot.github.io/stagepilot/privacy/

StagePilot is free and open source: https://github.com/tage-ilot/stagepilot

Planning Center, MultiTracks, Playback, ProPresenter and Lightkey are trademarks of their owners. StagePilot Live is independent software and is not made, endorsed or sponsored by them.
```

### Keywords

Limit 100 characters, comma separated, no space after a comma. No product names of other companies, and none of the words already in the name.

```text
church,worship,service,setlist,countdown,timer,lyrics,lights,production,stage,cue,band,tracks,plan
```

### What's New in This Version

Limit 4000. For version 2.48.0 (the version named here must equal `desktop/package.json` once that is the stable 2.48.0: the test checks it).

```text
First release on the Mac App Store.

New in 2.48.0:

• AI assistants, only if you want them. Under Model context protocol access in StagePilot configuration, press Copy prompt and paste the prompt into an AI assistant that you run yourself. It can then look at your service plan, your connections and recent activity. Nothing is connected until you do this.

• Allow MCP actions is a new switch, off until you turn it on. While it is off an assistant can only look. While it is on, what your assistant asks for (for example choose a service plan, reload it, turn Auto-Presenter on or off, choose a song list for your tracks, add songs to your presentation playlist) happens at once, without asking you first. Keep it off unless you trust the assistant.

• Revoke MCP Access cuts off every assistant at once. It asks first, then gives you one new access to paste into your assistant.

• StagePilot remembers, on this computer only, how you usually set up a service, so your assistant can suggest it. Nothing is sent anywhere. The switch Allow persistent local context turns this off.

• AI apps on the web can connect through Remote Access only if you switch Remote Access and web AI apps on, and you choose Allow or Refuse for each app.

In the App Store edition, updates come from the App Store, and you choose the presentation software's song folder once. A free companion app, downloaded separately, adds the few features that need to click inside another app.
```

### URLs

| Field | Value |
| --- | --- |
| Support URL | `https://tage-ilot.github.io/stagepilot/privacy/support.html` |
| Marketing URL | `https://tage-ilot.github.io/stagepilot/` |
| Privacy Policy URL | `https://tage-ilot.github.io/stagepilot/privacy/` |

GitHub Pages must be switched on (Settings > Pages > Deploy from a branch > `main` > `/docs`) before submitting. Open all three first.

### Screenshots

Six Mac screenshots at exactly **2560x1600** (accepted sizes: 1280x800, 1440x900, 2560x1600, 2880x1800; Apple allows up to 10), in the files below. Upload them in this order. All are of the demo
service ("Sunday Worship — Demo") with fake stand-ins for the other computers on `127.0.0.1`; no real person, church, address, PIN or song file is on any of them.
How they were made is in [`screens/README.md`](screens/README.md). The text after each file name is its alt text.

- `screens/01-dashboard.png`: The StagePilot Live dashboard with its five connection cards, the demo service plan with four songs, and a Now Playing panel counting down the first song, with the manual controls below.
- `screens/02-presenter-link.png`: The Presentation panel with ProPresenter and the Presenter Link connected, a countdown timer and Look chosen, a playlist and section chosen, and four songs ready to be added with their key and arrangement.
- `screens/03-auto-presenter.png`: The Auto-Presenter switched on and reading "Following: Chorus 1, slide 4" while the first song plays, with the four songs of the service listed under it and whether each can be followed.
- `screens/04-playback.png`: The Playback panel with the Playback connection and its helper both connected, the four songs of the set with their key and length, and the Song order section.
- `screens/05-remote.png`: The Remote Access panel connected, with a private link to copy and two people who can sign in as Operators from a phone or another computer.
- `screens/06-agent-access.png`: The Model context protocol access settings: Copy prompt, the Allow MCP actions switch (off), and MCP Preferences open with Allow persistent local context, Allow agentic routines (off) and the Revoke MCP Access button.

## App Review

### Sign-in required

**No.** Leave "Sign-in required" unchecked. No demo account exists or is needed.

### Contact information

| Field | Value |
| --- | --- |
| First name | REVIEW-CONTACT-TODO |
| Last name | REVIEW-CONTACT-TODO |
| Phone number | REVIEW-PHONE-TODO (App Store Connect requires one) |
| Email | jplmediaarts@gmail.com |

### Review notes

Limit 4000. Paste as is.

```text
StagePilot Live is a control dashboard for a church production team. A real church uses it with other software on its own network. None of that is needed to review it.

SIGN-IN: none. No account, no login, no purchase.

FIRST LAUNCH
The app starts in demo mode with a built-in demo service plan, "Sunday Worship — Demo", dated today, with four songs (Battle Belongs, Holy Forever, Gratitude, Firm Foundation). The Services card says "Demo service plan loaded". The Playback, Presentation and Lighting cards read "Not connected" because no other equipment is on the network. That is expected, not an error.

HOW TO SEE IT WORK (two minutes)
1. On the Dashboard, under Manual Controls, press "Start next". The first demo song becomes "Now Playing", its time remaining counts down, and the Service Plan marks it "CURRENT · LIVE" and the next song "UP NEXT". "Stop timer", "Reset position" and "Previous" work as they say. Nothing leaves the computer.
2. Click the cards at the top to open their settings; the x closes a panel.
3. Backend > Connection Access: "Host" (the default) means only this Mac can open the dashboard. "Local network" and "Internet" (Remote Access) are optional and off. Do not switch them on to review.
4. Presentation > Presenter Link may show "Choose the ProPresenter folder" (the sandbox opens only a folder the person picks). Skipping it changes nothing else.

AUTO-PRESENTER (Presentation panel): a switch, off by default. It shows a lyric slide in ProPresenter while Playback plays a song, and needs the Presenter Link, Playback's helper and lyric cues. Not needed for review.

AI ACCESS: "Model context protocol access" in the Backend panel. Optional, new in 2.48.0, off until the owner uses it.
MCP (Model Context Protocol) is an open standard that lets software the owner runs ask an app questions. StagePilot Live contains no AI and contacts none. Nothing is connected until the owner presses "Copy prompt": that makes a private access code (90 days, copied to the clipboard, never shown) and a prompt to paste into an AI assistant of their choice. The assistant then reaches http://127.0.0.1:8765/mcp on this Mac only (401 without the code), or from the internet only if the owner also turns on Remote Access and web AI apps, both off. It can read the plan, timer, connections and recent activity. It cannot change anything unless the owner turns on "Allow MCP actions", which is OFF by default and can be turned on only by the person at the app, never by an assistant. "MCP Preferences" holds "Revoke MCP Access" (asks first, then cuts off every assistant and web connection at once), "Allow persistent local context" (on: remembers on this Mac only how the owner sets up a service) and "Allow agentic routines" (off). A reviewer needs no assistant and need not press it.

OPTIONAL INTEGRATIONS
Planning Center, MultiTracks Playback and ProPresenter are separate, optional products; the demo plan stands in for them. "StagePilot Companion" is a separate, optional, free app from GitHub (not in the App Store) for the steps that click inside ProPresenter's window, which the sandbox does not allow. Not needed for review; without it the app says "The Companion is not installed" and changes nothing in ProPresenter.

FROM macOS
A prompt to find devices on the local network (the app looks for Playback): allow or not, the demo works either way. A small web server for the app's own window on port 8765, this Mac only unless "Local network" or "Internet" is chosen. Closing the window hides it; the Dock icon brings it back. No start at login.

NETWORK USE
About every 6 hours the app contacts the developer's server to count installations (a random installation ID, the computer's name, a rough city); about weekly it looks up its city from its internet address. Declared in App Privacy. Remote Access is off by default; if turned on, traffic goes through the developer's Cloudflare tunnel. Planning Center is contacted only if the person signs in.
```

### Encryption (export compliance)

Answers and the reason are in [`../mac-app-store-privacy.md`](../mac-app-store-privacy.md) ("Export compliance"): uses encryption **yes**, exempt **no**, standard
algorithms only. `ITSAppUsesNonExemptEncryption` is `true` in the bundle. A legal decision for JPL Bible Church Ministries, Inc. (France, annual BIS report): **UNSURE, Hunter confirms**.

### App Privacy

"Yes, we collect data from this app" (not "Data Not Collected"). Device ID, Coarse Location and Other Data (computer name), all linked, none used for tracking, for analytics;
opt-in Diagnostics, Other User Content and Product Interaction. The full table is in [`../mac-app-store-privacy.md`](../mac-app-store-privacy.md).

### Age rating

All answers are None or No, which gives **4+**. The questionnaire's wording changes from time to time (**UNSURE**: match each line to the live form).

| Group | Question | Answer |
| --- | --- | --- |
| In-app controls | Parental controls | No |
| In-app controls | Age assurance | No |
| Capabilities | Unrestricted web access | No |
| Capabilities | User-generated content | No |
| Capabilities | Messaging and chat | No |
| Capabilities | Advertising | No |
| Medical or wellness | Medical or treatment information | None |
| Medical or wellness | Health or wellness topics | No |
| Sexuality or nudity | Profanity or crude humor | None |
| Sexuality or nudity | Horror or fear themes | None |
| Sexuality or nudity | Alcohol, tobacco or drug use or references | None |
| Sexuality or nudity | Mature or suggestive themes | None |
| Sexuality or nudity | Sexual content or nudity | None |
| Sexuality or nudity | Graphic sexual content and nudity | None |
| Violence | Cartoon or fantasy violence | None |
| Violence | Realistic violence | None |
| Violence | Prolonged graphic or sadistic realistic violence | None |
| Violence | Guns or other weapons | None |
| Chance-based activities | Gambling (real money) | No |
| Chance-based activities | Simulated gambling | None |
| Chance-based activities | Contests | None |
| Chance-based activities | Loot boxes | No |

## App icon check

Checked in `desktop/src-tauri/icons/` on main (f4883d97, 2026-12-15); the icon is unchanged since 2026-07-15 (commit 8b472881). The test asserts the 1024 entry.

- `icon.icns` (469,337 bytes) is a complete macOS icon: every size of an `.iconset` is present, 16, 32, 128, 256 and 512 points at 1x and 2x.

  | Entry | Size in pixels | Used for | Format |
  | --- | --- | --- | --- |
  | `is32` + `s8mk` | 16 x 16 | 16 pt @1x | legacy RGB + 8-bit mask |
  | `il32` + `l8mk` | 32 x 32 | 32 pt @1x | legacy RGB + 8-bit mask |
  | `ic07` | 128 x 128 | 128 pt @1x | PNG, RGBA |
  | `ic08` | 256 x 256 | 256 pt @1x | PNG, RGBA |
  | `ic09` | 512 x 512 | 512 pt @1x | PNG, RGBA |
  | `ic10` | **1024 x 1024** | **512 pt @2x** (the store's 1024 icon) | PNG, RGBA |
  | `ic11` | 32 x 32 | 16 pt @2x | PNG, RGBA |
  | `ic12` | 64 x 64 | 32 pt @2x | PNG, RGBA |
  | `ic13` | 256 x 256 | 128 pt @2x | PNG, RGBA |
  | `ic14` | 512 x 512 | 256 pt @2x | PNG, RGBA |

- The 1024 x 1024 entry is 8-bit RGBA with a real alpha channel: about 7.7 % of the pixels are fully transparent (the corners outside the rounded square), 3 % are partly transparent (the soft edge and the baked drop shadow) and the rest are opaque. A macOS app icon is allowed to be rounded and to carry transparency, so this is not a problem (the iOS rule "no alpha" does not apply to a Mac app).
- It is a pixel-art airplane over blue, in a white rounded square with a drop shadow. The artwork fills about 97 % of the canvas (opaque area 17 to 1007 px across, 9 to 1016 px down), larger than Apple's macOS icon grid (about 824 px of 1024 with room for the shadow), so in the Dock it will look slightly bigger than other apps. The shadow touches the bottom edge of the canvas. Neither blocks submission.
- About 70 % of the 1024 image is made of exact 2 x 2 pixel blocks: it is the 512 pixel artwork enlarged, not a drawing made at 1024. It is crisp because it is pixel art.
- `icon.png` is 512 x 512 and is not the master. `icon.ico` (Windows) holds 16, 24, 32, 48, 64 and 256.
- The Xcode wrapper (`macos-appstore/`, PR #443) puts `CFBundleIconFile = icon.icns` into the app's `Info.plist` (Xcode's own plist has no such key); on 2026-12-15 the exported `.pkg` of that PR was opened and the app inside has the key and the 469,337 byte `icon.icns` in `Resources`. App Store Connect's own check of the icon was not run (nothing is uploaded).

## UNSURE (also in the pull request, under "Needs Hunter")

Only Hunter can answer these; everything the repository could answer is in the text above.

1. **Companion download.** The description and the review notes send people to `https://github.com/tage-ilot/stagepilot/releases` for StagePilot Companion. No release has a Companion file today (v2.47.2-rc.1 has the two DMGs, the app archives and the Windows setup only). Attach the Companion DMG to a release before submitting, or that sentence is wrong.
2. **Version.** The text is for **2.48.0**. Cut 2.48.0 first: `desktop/package.json` must say `2.48.0` when the build is made, and `scripts/store_listing.test.mjs` fails once it is a stable version that differs from the one named here. The wrapper refuses to export a pre-release for the store.
3. **What App Review will make of the AI access.** The app serves a local `/mcp` address and a person can paste a prompt into an AI assistant. It is opt-in and every action is off until **Allow MCP actions** is on, and it is described in the review notes, but Apple's reaction is unknown. Decide whether to keep it in the first submission.
4. **Naming Claude or ChatGPT.** The store text does not name any AI product (the test enforces it). Say so if you want them named (they are named in the repository's docs).
5. **Privacy answers and the AI features.** `mac-app-store-privacy.md` and the privacy page do not mention the AI features. What they keep (`agent.sqlite`, on the Mac, listed in `privacy-data-inventory.md`) is not sent anywhere, so the App Privacy answers may be right as they are, but nobody has decided that.
6. **No stdio bridge in the App Store build.** `bin/stagepilot-mcp.mjs` (for assistants that only speak over a command) is not in the App Store bundle; assistants that connect by address work. The listing does not promise the bridge.
7. **Screenshots.** They are of the web window from the headless engine with stand-ins (no title bar, none of the App Store edition's folder and Companion cards). The Playback shot shows "No order yet" and the Auto-Presenter shot says two of the four songs are "Not in the ProPresenter playlist", because the stand-ins cannot import a song. Retake them from the sandboxed app on the Mac before submitting if you want real ones.
8. **Demo mode, folder card, local-network prompt, closing the window.** Checked in code and the engine was run in the sandbox, but the sandboxed window was not clicked through, so the prompt and the "Choose the ProPresenter folder" card (it appears only when ProPresenter is on this Mac and no folder is chosen) are unseen.
9. **Trademarks and affiliation.** The description says the app is independent and not endorsed by the companies it names. The repository does not say whether that is true. "Playback" and "Lightkey" appear only in the description.
10. **GPL-3.0 and the App Store.** `LICENSE` is GPL-3.0 but the workspace `Cargo.toml` says `license = "MIT"`. The description says "free and open source". Distributing your own code through the App Store is possible for the copyright holder, but Apple's terms conflict with the GPL for anyone else's contributions. Confirm the licence and the wording.
11. **Export compliance, France, the age-rating wording, the review contact name and phone** are open in `mac-app-store-privacy.md` and above.
