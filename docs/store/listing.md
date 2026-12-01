# StagePilot Live: Mac App Store listing

Ready to paste into App Store Connect (macOS app "StagePilot Live", bundle `org.stagepilot.desktop`). **Nothing here has been entered.**
Hunter signs in and pastes; nobody else touches the account. Each text field below is the first code block under its heading, and
`scripts/store_listing.test.mjs` reads exactly those blocks and checks Apple's limits, the URLs, the screenshots and the icon
(`node --test scripts/store_listing.test.mjs`). Change a text here and the test shows the new length.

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
StagePilot Live helps a church production team run a service from one dashboard. It follows the service plan, counts down every song, and keeps the screens, lyrics and lights in step with the band.

Open it and look around right away. On the first launch StagePilot Live shows a built-in demo service, so you can try the dashboard, the countdown and every settings screen before you connect anything.

WHAT IT DOES

• Follows the plan. Sign in with Planning Center and StagePilot Live loads the plan for today, or the next upcoming plan, with each song and its length.

• Follows the tracks. It connects to MultiTracks Playback over your network and shows the song that is playing, the time left and what is next. An optional helper on the Playback computer lets it read the song list and exact lengths.

• Runs the screens. For every song it starts a countdown timer and can select a Look in ProPresenter. It can also add the week's songs to a ProPresenter playlist, with each song's arrangement and key.

• Auto-Presenter. While Playback plays a song, StagePilot Live shows the matching lyric slide in ProPresenter. It is off until you turn it on, and it says in plain words what it is doing or why it stopped.

• Lights. Connect to Lightkey to record a song's lighting and replay it with the song, or send timed MIDI or OSC cues to another lighting controller.

• Phone and remote access. Optionally open the dashboard on a phone or another computer. Remote Access is off until you turn it on. People you add sign in as Viewers (read only) or Operators (can control).

• Honest status. Every connection has its own card that says Connected or Not connected, each one works on its own, and StagePilot Live will not start a song's countdown if it is not sure that the plan and the tracks line up.

WHAT THE MAC APP STORE EDITION NEEDS

• ProPresenter's folder, chosen once. The App Store sandbox lets an app open only the folders you choose. Features that read ProPresenter's song library, such as adding songs to a playlist, need you to choose ProPresenter's folder one time.

• StagePilot Companion, optional and free. macOS does not let an App Store app click inside another app, so the few steps that click inside ProPresenter's window (for example importing a song that ProPresenter does not have yet) are done by StagePilot Companion, a small separate app that you download yourself from https://github.com/tage-ilot/stagepilot/releases. Without it everything else still works, and StagePilot Live says plainly when a feature needs it.

• Playback on the same network. StagePilot Live finds Playback on your local network, so the Playback computer and this Mac must be on the same network. macOS may ask whether StagePilot Live can find devices on your local network. Allow it so Playback can be found.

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

Limit 4000. For version 2.46.0 (see UNSURE 1 about the version string).

```text
First release on the Mac App Store.

New in 2.46.0:

• Auto-Presenter. While your tracks play, StagePilot Live shows the matching lyric slide on your presentation screens. It is off until you turn it on, works with 1, 2 and 4 line templates, keeps the right slide when slides were added to a song, and says in plain words what it is doing.

• A song can no longer get stuck going from your tracks to your slides. When a song cannot be done, the run goes on with every other song and the one song that needs a choice gets one clear question.

• A service song with a slightly different name can be paired with its track by hand.

• One click to allow a macOS permission on the tracks computer, instead of a trip to System Settings.

• StagePilot Live uses less processor time while it sits idle, and its memory no longer creeps up.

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

Five Mac screenshots at exactly **2560x1600** (accepted sizes: 1280x800, 1440x900, 2560x1600, 2880x1800), in the files below. Upload them in this order. All are of the demo
service ("Sunday Worship - Demo") with fake stand-ins for the other computers on `127.0.0.1`; no real person, church, address or song file is on any of them.
How they were made is in [`screens/README.md`](screens/README.md). The text after each file name is its alt text.

- `screens/01-dashboard.png`: The StagePilot Live dashboard with its five connection cards, the demo service plan with four songs, and a Now Playing panel counting down the first song, with the manual controls below.
- `screens/02-presenter-link.png`: The Presentation panel with ProPresenter and the Presenter Link connected, a countdown timer and Look chosen, and four songs ready to be added to a playlist with their key and arrangement.
- `screens/03-auto-presenter.png`: The Auto-Presenter switched on and reading "Following: Chorus 1, slide 4", with the four songs of the service listed under it.
- `screens/04-playback.png`: The Playback panel with the Playback connection and its helper both connected, and the four songs of the set with their key and length.
- `screens/05-remote.png`: The Remote Access panel connected, with a private link to copy and one Operator who can control StagePilot from a phone or another computer.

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
StagePilot Live is a control dashboard for a church production team. A real church uses it with other software on its own local network (a Planning Center service plan, MultiTracks Playback, ProPresenter, a lighting controller). None of that is needed to review it.

SIGN-IN: none. There is no account, no login and no purchase. Nothing has to be entered to start.

WHAT YOU SEE ON FIRST LAUNCH
The app starts in demo mode. It loads a built-in demo service plan, "Sunday Worship - Demo", dated today, with four songs (Battle Belongs, Holy Forever, Gratitude, Firm Foundation) and their lengths. The Services card says "Demo service plan loaded". No fake devices are pretended: the Playback, Presentation and Lighting cards read "Not connected" because no other equipment is on the network. That is expected, not an error.

HOW TO SEE IT WORK (about two minutes)
1. Dashboard (the first screen). Under Manual Controls press "Start next". The first demo song becomes "Now Playing", its time remaining counts down, and the Service Plan list marks it "CURRENT · LIVE" and the next song "UP NEXT". "Stop timer", "Reset position" and "Previous" work as they say. Nothing leaves the computer for this.
2. Click the cards at the top, one at a time, to open their settings under the cards: Services (Sign in with Planning Center, optional), Playback (Playback API or MIDI, Search and Connect for a Playback computer), Presentation (ProPresenter host, countdown timer and Look, Presenter Link, Auto-Presenter, which is a switch that is off by default), Lighting (OSC, MIDI, sACN) and Backend (port, Connection Access). The x closes a panel.
3. Backend > Connection Access: "Host" (the default) means only this Mac can open the dashboard. "Local network" and "Internet" (Remote Access, to open the dashboard from a phone) are optional and off. Do not switch them on to review.
4. Presentation > Presenter Link may show "Choose the ProPresenter folder". The sandbox lets the app open only a folder the person picks, so it asks once. It is only needed to add songs to a ProPresenter playlist. Skipping it changes nothing else.

OPTIONAL INTEGRATIONS
Planning Center, MultiTracks Playback and ProPresenter are separate products on the user's own network and are all optional and independent: the app works with any of them or none. We cannot give a reviewer a church rig, so the demo plan stands in for it.
"StagePilot Companion" is a separate, optional app, free, downloaded from GitHub and not in the App Store. It exists only because the sandbox cannot click inside another app (for example to import a song into ProPresenter). It is not needed for review. Without it the app says "The Companion is not installed" in the Presenter Link and changes nothing in ProPresenter.

WHAT YOU MAY SEE FROM macOS
- A prompt to find devices on the local network. The app looks for a Playback computer. Allow or Don't Allow: the demo works either way.
- No microphone prompt unless someone records lighting, which this review does not need.
- The app runs a small web server for its own window on port 8765, bound to this Mac only unless "Local network" or "Internet" is chosen.
- Closing the window hides it and the app keeps running. Click the Dock icon to bring the window back; Quit from the app menu stops it.

NETWORK USE
About every 6 hours while running, the app contacts the developer's server to count installations (a random installation ID, the computer's name and a rough city), and about once a week it looks up its city from its internet address. This is declared in App Privacy ("Data collected, linked to the device, not used for tracking") and in the privacy policy at https://tage-ilot.github.io/stagepilot/privacy/. Remote Access is off by default; if a person turns it on, the traffic goes through the developer's Cloudflare tunnel. Planning Center is contacted only if the person signs in to it.

The app is free and has no ads or in-app purchases. Updates come through the App Store only.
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

Checked in `desktop/src-tauri/icons/` on main (a5727cc1), icon unchanged since 2026-07-15. The test asserts the 1024 entry.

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
- Not checked here: the Xcode wrapper (`macos-appstore/`, on the Mac, not in this repository) must use this `.icns` or an asset catalog `AppIcon` with a 1024 x 1024 entry. App Store Connect rejects a build whose bundle has no 1024 icon.

## UNSURE (also in the pull request)

1. **Version string.** The task asks for "What's New for 2.46.0" and the plan says the store version is 2.46.0, but `main` is at 2.46.1-rc.3 (`tauri.conf.json`), and its CHANGELOG has 2.46.1 items. App Store Connect's version must equal the uploaded build's `CFBundleShortVersionString`. If the build is not 2.46.0 the What's New text needs a different heading.
2. **Demo mode is the default, but "fake devices" are not.** Checked in code: a fresh install has `service_source = demo` (`IntegrationModes::default`), `timer_output = simulated`, `midi_source = playback_api` and `auto_scan = true`. The plan, the countdown and Manual Controls work with nothing connected; there are no fake devices, the cards read Not connected. The notes say so. Not run in the sandboxed bundle.
3. **Local network prompt.** With `auto_scan = true` and no saved host the engine scans the local network for Playback, which should raise macOS's Local Network prompt at first launch. Not seen in a sandboxed run (none exists yet). The notes tell the reviewer to expect it.
4. **Window close behaviour.** The notes say closing the window hides it and the Dock icon brings it back (from `docs/getting-started.md`, written for the download). Not checked in the App Store build; an app review can object if a closed window cannot be reopened.
5. **"Choose the ProPresenter folder"** appears only when ProPresenter is on this Mac and no folder is chosen (`folderNeedsChoice`). The notes say "may show".
6. **Screenshots.** They are of the web window from the headless server (`stagepilot-server --demo`) in a browser at 1680 x 1050 scaled to 2560 x 1600, not of the sandboxed app on a Mac: no title bar, and the window of the App Store edition adds the folder card and the Companion card. Playback, ProPresenter and the Library Link are the repository's stand-ins (`tools/`), with small local changes that are not committed. The Remote shot comes from the test Remote manager (`--contract-diagnostics`) with its address changed to `demo.stagepilot.example`; no tunnel was started. The backend card reads v2.46.0 because they were built with `STAGEPILOT_VERSION=2.46.0`; retake them if the version differs. Song titles are the demo's own (real, public songs). The Playback shot's order section shows "No order yet"; the Auto-Presenter shot says "No cues: following by bars" for each song, because the stand-ins send no lyric cues.
7. **Trademarks and affiliation.** The description says the app is independent and not endorsed by the four companies. The repository does not say whether that is true; Hunter confirms. "Playback" and "Lightkey" appear only in the description.
8. **Companion download.** The description sends people to `https://github.com/tage-ilot/stagepilot/releases`. A StagePilot Companion DMG must be attached to a release before the app is submitted, or that sentence is wrong.
9. **GPL-3.0 and the App Store.** The repository is GPL-3.0 and the description says "free and open source". Distributing your own GPL code through the App Store is possible for the copyright holder, but Apple's terms conflict with the GPL for anyone else's contributions. Hunter or counsel confirms before submitting.
10. **Export compliance, France, the age-rating wording, the contact name and phone** are open in `mac-app-store-privacy.md` and above.
