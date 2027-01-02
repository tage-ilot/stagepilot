# ProPresenter integration

StagePilot controls one reusable ProPresenter timer through ProPresenter's local HTTP API. When a song cue arrives, StagePilot stops the timer, configures it as a Countdown Timer with the song duration, resets it, verifies the saved duration, and then starts it.

## Required ProPresenter setup

1. Open ProPresenter **Settings → Network** and enable the API.
2. Note the configured API port. StagePilot defaults to `1025` but does not assume that value.
3. Create a countdown timer named `Song Countdown`, or select another detected countdown timer in StagePilot.
4. Link the timer to the desired ProPresenter stage layout.

## StagePilot configuration

The production setup panel persistently stores:

- Host
- API port (the port of ProPresenter's network API; saved as `port`)
- Timer name
- Request timeout (kept and sent back unchanged: the Presentation panel does not show or edit it; the backend still checks it, and `STAGEPILOT_PROPRESENTER_TIMEOUT_SECONDS` overrides it)
- Connection test
- Timer rediscovery

Save the connection settings in the panel. Saving automatically enables real
ProPresenter output and connects right away, with no restart; no simulated
output choice is shown in the production panel. Switching between simulated and
real output is refused while the timer is running. Environment overrides remain available for
development or unattended startup:

```dotenv
STAGEPILOT_TIMER_OUTPUT=propresenter
STAGEPILOT_PROPRESENTER_HOST=127.0.0.1
STAGEPILOT_PROPRESENTER_PORT=1025
STAGEPILOT_PROPRESENTER_TIMER_NAME=Song Countdown
STAGEPILOT_PROPRESENTER_TIMEOUT_SECONDS=3
STAGEPILOT_PROPRESENTER_RECONNECT_INITIAL_SECONDS=1
STAGEPILOT_PROPRESENTER_RECONNECT_MAX_SECONDS=30
STAGEPILOT_PROPRESENTER_HEALTH_CHECK_SECONDS=10
```

## Connection status

ProPresenter is checked every few seconds (`STAGEPILOT_PROPRESENTER_HEALTH_CHECK_SECONDS`
while a timer is running, the reconnect interval otherwise). A connection event is published
only when the status or its detail changes; an unchanged check just refreshes "last checked".
In the event stream (`recent_events`, also in `GET /api/v1/state`) the newest `connection.changed`
entry per source replaces the older one, separately for connected and not-connected
statuses, so the last time ProPresenter was properly connected stays visible after a
disconnect.

## ProPresenter Link

(In the app this is called the **Presenter Link**.) The Presenter Link is how StagePilot reaches the **files and the screen of the ProPresenter computer**: it reads the
song files (to find which MultiTracks song each one is), adds new files to a library named `Playback`, and, on a Mac, drives
ProPresenter's own Search window to import a song. What it is used for is [Adding Playback songs to a playlist](#adding-playback-songs-to-a-playlist)
below. It is optional: with no Presenter Link StagePilot works as before.

**Which connection (no switch, the saved ProPresenter computer decides).** The link is used while the ProPresenter output is
in use and a ProPresenter host is saved (`propresenter.host`). If that host is this computer (`127.0.0.1`, `localhost`, `::1`,
or one of this computer's own addresses) the link is **Local**: StagePilot reads and writes the ProPresenter folder itself, and
there is nothing to install, no key and no setup. Any other address is **Helper**: a small signed program on the
ProPresenter computer (the Presenter Link, port 8790) does it. While no ProPresenter host is saved nothing is asked, ever.

**Folder.** `~/Documents/ProPresenter` by default; `propresenter.link.data_folder` (a full path, optional, nothing secret) points
elsewhere. Every path is relative to it: `..`, absolute paths and links leading out of the folder are refused. Only `*.pro`
files are listed, and a file may be up to 40 MB. Files are only ever **created** (never replaced, renamed or deleted), only
in the library `Playback` (a library folder of another name can be created, never `Songs`), through a temporary file, fsync,
rename and a SHA-256 check. A song's MultiTracks number is read from its file by a small streaming reader (no whole-file load,
cached by path, size and time). The screen steps (check access, import a song through Search, select a library row) are
scripts bundled with StagePilot (`crates/stagepilot-propresenter/assets/gui`); values are passed to them as arguments, never
built into script text. Import needs a Mac with Accessibility permission for the program that runs the scripts, and says in
plain words when it cannot.

**Status.** `GET /api/v1/propresenter-link/status[?check=1]` answers
`{mode: "local"|"helper"|null, state, message, version?, bundled_version, can_import, import_blocker?, libraries, playback_library_exists, data_folder?, computer_address?, paired, updater, stale, update?}`.
`state` is `ready`, `not_installed`, `outdated` (works, an update is available), `needs_command` (the helper does not know this
StagePilot's key: run the setup command again), `not_answering`, `checking` or `waiting`. It is read when a ProPresenter host is saved and
at most every 30 seconds while a window asks (the Check button waits 2 seconds, 10 after a refusal); a helper that goes quiet
keeps its last good answer for a minute, marked `stale`. The state never changes the header's Ready / Check system verdict.

**Waiting for macOS (this computer only).** The first look at ProPresenter's folder (`~/Documents`) and the Accessibility check can
make macOS ask the person for permission, and macOS holds the read until they answer. So the look on this computer has a hard
limit of 8 seconds: when it is over, the status answers `state: "waiting"` with the message *macOS may be asking for permission
on this computer. Answer the prompt, then press Connect again.* (`import_blocker` is left out, `can_import` is `false`, no libraries
are listed) and never keeps the request or the status lock waiting. It is not remembered as asked: the next call looks again, and
joins the look that is still waiting for the person instead of starting another. The panel shows the pill `Presenter Link: Waiting
for macOS`. Another computer's helper (and the bundled helper's own checks) are not changed by this.

**Setup (Helper only).** `POST /api/v1/propresenter-link/helper-install` opens a 30-minute session and answers a command
to paste into Terminal on the ProPresenter computer; `DELETE` closes it. The command fetches `/propresenter-helper/<token>/install.sh`
and `/propresenter-helper/<token>/files/<name>` (a 128-bit token, private network sources only, never through the remote tunnel);
the installer checks every file against `SHA256SUMS`, installs a LaunchAgent (`io.stagepilot.propresenter-link`, in
`~/Library/Application Support/ProPresenterLink`), reads the key from a private temporary file (never a command line), and
answers only the StagePilot computer's address it was given. The session ends when the helper answers a signed request. StagePilot
makes the key once, keeps it in the credential store under its own name, and never shows or logs it. When the saved host is this
computer the route answers `409` with `code: "not_needed"` and one plain sentence.

**Helper requests.** Every request except the bare `GET /health` carries `X-PPL-Time` and `X-PPL-Sig`
(hex HMAC-SHA256 of `METHOD\n<path+query>\n<time>`, and for `PUT`/`POST` also `\n<SHA-256 of the body>`), within 120 seconds;
ten bad signatures from one address lock it for a minute (`429`). Endpoints: `GET /health`, `GET /index`,
`GET /libraries/<name>/files`, `GET /libraries/<name>/files/<file>`, `PUT /libraries/Playback/files/<file>` (create-only,
`X-Sha256`), `POST /libraries/<name>`, `POST /import {id, name, playlist}`, `POST /select-library {name}`, `POST /update`, `POST /restart`.
**It cannot run out of files (helper 0.1.8).** Like the Library Link: it raises its open-file limit at start (to 10240, or what macOS allows: 4096, then 2048; a new install also asks launchd for 4096), closes a connection that sends nothing for 60 s, keeps at most 200 connections open (the oldest idle one is closed first, never one at work), and every 30 s a watchdog looks at the open files: above 60 % of the limit it closes idle connections older than 10 s, and if more than 85 % are still open it restarts itself (it stops accepting, gives requests at work up to 5 s, exits, and launchd starts it again; at most 3 times an hour, after that it stays up and says so). Why it restarted is kept in `restart-state.json` next to `config.json` (mode 600) and shows in the next `/health`. The signed `/health` answer carries `"restart": 1` (the bare one too) and `"resources": {"open_files", "file_limit", "connections", "uptime_s", "restarts_24h", "last_restart": {"at", "reason"} | null}` (counts and words only; `restart_held: true` is added while the hourly limit holds a restart back). **`POST /restart`** (empty body, signed exactly like `POST /update`, from the local network only) answers `202 {"restarting": true}` and the helper exits 0 about half a second later so launchd starts it again; `401` unsigned or badly signed, `409 {"error": "busy", "message"}` while a song is being added or a screen script runs, `429` within 30 s of another accepted restart. A helper older than this answers `404`. The same helper-resources code is in all three helpers (a test keeps the copies equal). The helper updates itself like the Library Link's and the Lightkey helper's: StagePilot sends the signed bundle once nothing
plays and no timer runs (`helper_auto_update` turns it off). This helper is a copy of the Library Link's design with its own
code and key; the two helpers are independent. Without a Mac or the Accessibility permission, the files still work and
`can_import` is `false`.

To try it without ProPresenter: `python3 tools/fake_propresenter_link.py --port 18790 --key-file key.txt --allow-client 127.0.0.1 --allow-loopback`
runs the real helper on a temporary folder with the screen replaced; `tools/fake_propresenter_api.py` stands in for ProPresenter's
own HTTP API (libraries and playlists) for the later arrangement work.

### The StagePilot Companion (Mac App Store edition)

In the Mac App Store edition StagePilot is sandboxed and cannot click through ProPresenter's screen, so the screen steps of this
page (the Search import, Add to playlist, choosing the Playback library) are asked of **StagePilot Companion**, a small separate
app installed once. Everything else on this page is unchanged, and the direct-download StagePilot still does the clicking itself.
`GET /api/v1/propresenter-link/status` then carries a `companion` object (`state`: `not_installed`, `not_answering`,
`needs_pairing`, `outdated`, `needs_access`, `ready`; `message`; `version`; `minimum_version`; `install_url`), left out in every
other edition; `POST /api/v1/propresenter-link/companion {code}` pairs (the code is kept only when the Companion accepts it) and
`DELETE` forgets it. The Companion's state never changes the header's verdict. Details: [mac-app-store.md](mac-app-store.md).

## Adding songs to a playlist

**Live mode** (Configuration > Playback) does this import by itself when the setlist in Playback changes: see `docs/playback-api.md`, "Live
mode". A song that a person's import takes from the Songs library with `Full` because Playback's setlist does not have it is named in the
preview (`not_in_setlist`) before you confirm the import. Live mode never adds such a song.

StagePilot can put the songs of the service into one ProPresenter playlist, at a section you choose. The button is **Import songs to ProPresenter**
in the **Presenter Link** section of the **ProPresenter (Presentation) panel**; it is **not** in the Playback panel any more. The list
has two sources, and it is ONE list:

- **Playback has given the songs** (the Playback Library Link answers with fresh data and the loaded plan is paired with a Playback setlist):
  the songs in Playback's setlist order, each **with the key Playback plays it in, its mtID and the order Playback plays**. This needs
  the Playback Library Link (for the songs, their sections, their keys and their MultiTracks numbers), the Presenter Link (for the files;
  **Ready**) and ProPresenter's own network setting (its API, port 1025).
- **No Playback data yet:** the upcoming plan's **Planning Center song names**; each card has a small **Planning Center** chip (the
  section says nothing more about where the list comes from). These need only the Presenter Link. Each name is looked up **by its title in ProPresenter's Songs
  library** and added to the playlist **as it is**: no copy, no import, no arrangement and no key change. A name ProPresenter does not
  have is marked **Not in ProPresenter** (a grey dashed card), cannot be selected, and says that Playback data is needed to import it.

The list changes by itself from one source to the other when Playback gives the songs or loses them; a song you turned off stays off.
Nothing happens unless a person presses the one button; it makes the preview and, when nothing in the preview is blocked, imports the songs.

**What pressing Import songs to ProPresenter does.** (The section itself says as little as it can: only what you must act on. This is the
explanation it leaves out.) It imports the songs, their arrangements and their keys into the chosen playlist: nothing in ProPresenter
changes until you press it. The playlist is written whole, so what is in it afterwards is what the preview showed; that is expected and the
section does not warn about it. Planning Center names go in **as they are** in ProPresenter: no copy, no new arrangement, no key change.

**What happens, song by song.**

1. The song is found in ProPresenter by its **MultiTracks number** (Playback's `content_id`, which is also the number inside the
   song file ProPresenter has), never by its title. (The one exception is a Planning Center name with no Playback data: it is a request
   by `titles`, and each title must be the name of exactly one file of the Songs library, compared like a file name, ignoring case,
   dots and spacing. That song is `as_is`: it goes into the playlist as it is, with the arrangement its own file has selected; it is
   never imported, copied or edited, and when the Songs library lacks it or has two of that name the song is blocked or needs a choice.)
2. When ProPresenter does not have it, it is **imported through ProPresenter's own Search** (Mac with Accessibility permission;
   the song is named after its title without dots and slashes, because ProPresenter cuts a name at the first dot). The import is
   asked not to touch any playlist; StagePilot does the playlist itself. After it, StagePilot checks that the new file really is
   the song that was asked for; if not it stops with `wrong_song` and adds nothing for that song. **Nothing is typed blind:** the
   screen script checks, before every key it sends, that ProPresenter is the front app and that the field meant to get the key
   has the keyboard; after typing the song number it reads the Search field back and after typing the name it reads the Name
   field back, and each must hold exactly what was typed (the Import dialog's other fields must still hold what they held, and
   its Library must still read Songs). Anything else stops the script with `ERR|type the song number|...` (at most 40 characters
   of what the field held), Cancel is pressed, the panel is closed and nothing more is typed. StagePilot also reads the playlist
   before and after the import step: the song is imported with Playlist "None", so its item count must be the same, and a
   difference is listed in the result.
3. A **copy** is made in the library named **Playback** (made when it is not there): `<Song> (n).pro`, with an `n` one
   more than the highest one known for the song: no file in any library has it, ProPresenter's own list of the Playback library does not have it, and it is
   in no song StagePilot remembers and no playlist backup (see "A file name is used once" below). The
   copy keeps **all of the song's own arrangements** (the people running ProPresenter can still change the section order by
   hand), adds one named `Playback` made from the sections Playback plays (repeats stay separate entries; "Count Off" is the
   song's blank-named group) and selects it. A section is matched to a group first by laying the names alongside the song's own
   `Full` arrangement, then by the one group with that name; several groups of one name when they say the same thing.
   **A section no group has blocks that song. A section that fits more than one group (which Interlude is repeated, which blank
   "Count Off" group) is guessed and the song goes on**: the Nth use of a name (counting every use in Playback's list, from the
   first) takes the Nth group of that name, taken in the order the song's own `Full` arrangement first plays them when `Full`
   plays every one of them, else in the song's group order. When Playback uses the name more often than the song has groups:
   with exactly **one** use too many the extra use takes the **last** group again (A, B, B); with **two or more** too many the
   groups go **round and round** (A, B, A, B, A, like "Bridge 1, Bridge 2, Bridge 1, Bridge 2"). Every guess is listed, with the
   rule that picked it (`guessed`, `guesses` in the preview and in the result) as *Interlude (3rd use) uses the 2nd "Interlude"
   group: check it in ProPresenter.* and, after the import, as a short *Check in ProPresenter:* note under the song. A guess
   never blocks, needs no tick and does not stop the button; if it is wrong the person fixes the arrangement in
   ProPresenter by hand. Every id inside the copy is new (consistently), its dates are now, its name is unchanged and everything StagePilot does not know about in the
   file is copied as it was, byte for byte.
   **When the song has Playback lyric cues that fit the file, the `Playback` arrangement is built from the cues, not from the names**
   (a name does not say which of several same-named groups is meant: The Christ And Cornerstone's two Bridge groups came out as the
   first one twice, and 8 cues had no slide). A cue names its slide, a slide is in one group, so the arrangement is the groups in the
   order the cues play them: a group cued again after another, or from its first slide again, is a repeat (an entry of its own), a
   group no cue uses is left out, and so is a group no Playback section is named after (a cut Intro whose cues Playback kept). Count
   Off is always the first entry. The preview says so (*The copy's arrangement is built from Playback's lyric cues, not from the
   section names: N entries ...*). Without cues, or with cues that do not fit the file's slides, the names decide as before.
   The cues are read as the Auto-Presenter reads them (see [Where the timing comes from](#where-the-timing-comes-from)): with a repeated
   section both times, and with the same slide for every number. Copies made before version 2.48.4 took the numbers as they are, so a
   slide Playback does not count could put a stray entry in the middle and wrong sections at the end. The Auto-Presenter still shows the
   right lyrics on such a copy. For the better arrangement add the song again: a new copy is made (the old one no longer counts as
   *already plays*), and the old item can be taken out of the playlist.
4. If a copy that **already plays what Playback plays now, in the same key** is in the Playback library, it is used and nothing
   new is made. When several files in `Songs` carry the number, the one with a `Full` arrangement whose groups match is used;
   when more than one qualifies StagePilot first applies **one rule, no guessing**: if the song's title (Playback's title when
   Playback has data, else the plan title; compared in lower case, trimmed, with single spaces) is exactly the file name without
   `.pro` of EXACTLY ONE of them, that file is used, and the preview says so (*Used "Firm Foundation (Live)": its name matches the
   Playback title.*; `chosen_by` is `title`). *Firm Foundation (Live).pro* and *Firm Foundation.pro* for the song "Firm Foundation"
   gives *Firm Foundation.pro*; with the song "Firm Foundation (Live)" it gives the other. Two or no names equal to the title (for
   example *Firm Foundation (Live).pro* and *Firm Foundation (Studio).pro*) leave the song `needs_choice` (*Two files are this song.
   Pick one.*), and the person **picks the file on the card** (below). A picked file is used when it is one of the song's files; if
   it cannot make the arrangement (a section has no group of that name) the song is `blocked` for THAT file in the usual words and
   no other file is used instead, so the person sees why and picks the other.
4b. **Screen steps never run while the screen is locked, and a screen reason is said once.** Before the first screen step of a job
   (the import, selecting the Playback library, adding a copy on screen) and again before every song, StagePilot asks the
   ProPresenter computer whether its screen is locked (`CGSSessionScreenIsLocked`; a host that cannot tell never blocks). Locked:
   nothing is tried on screen and the step, the job message, each waiting song (`code screen_locked`) and its `do_this` all say
   *The screen of the ProPresenter computer is locked. Unlock it, then press Try again.* The outcome is `screen_blocked` (not
   `needs_library_open`); copies already made are kept and songs done before the lock stay in the playlist. The same one
   classification names *ProPresenter has no open window; open ProPresenter's main window (Window > ProPresenter) and press Try
   again.* (`no_window`: the script's "main window did not open" while the screen is NOT locked) and a missing Accessibility
   permission (`no_access`, the permission check's own words). `preview` carries a `screen_unlocked` check in `preflight` for every
   song that needs a screen step (an import, a copy, a reused copy ProPresenter has not opened).
5. **Screen steps never run while ProPresenter is showing something.** Before any step that types or clicks in ProPresenter (the
   import through Search, selecting the Playback library) and again right before each one, StagePilot asks ProPresenter's
   `GET /v1/status/layers`. If `slide`, `media`, `announcements`, `props` or `messages` is on, nothing is typed or clicked: the
   job stops with `live_on_screen` (*ProPresenter is showing something on screen (slides). Clear it or wait, then press Try
   again.*, naming the layers), the playlist is not written, files already made are kept and **Try again** is safe. A camera
   input (`video_input`) and `audio` are ignored (a camera is often on). `GET /v1/presentation/active` is not used: it stays set
   after a Clear. An answer that cannot be read counts as live, and the message says so. The check is in the engine, so the same
   code protects this computer and another computer's helper.
6. ProPresenter loads a new file **lazily**: StagePilot waits up to 30 seconds (looking every 2) for the copy to get an id in
   ProPresenter's Playback library, selects that library on screen once after 10 seconds (Mac), and if the id is still missing
   answers `needs_library_open`: **Open the Playback library in ProPresenter once, then press Try again.** Nothing is written to
   the playlist in that case. Try again is a new preview and apply: files made before are reused, so it is safe to repeat. With something on screen that step is not made: copies that
   ProPresenter lists without an id go straight to the add on its screen, which allows a background while nobody uses the computer.
7. Then the playlist is written **once**, as a whole: every item that was there is sent back exactly as it was read (id, name,
   kind, hidden and PCO flags, header colour, duration), the new songs are inserted at the place, the indexes renumbered. A
   song item names the Playback-library entry (its id twice, its name without ` - [ Playback ]`) and `Playback` as the
   arrangement. About 10 seconds later the playlist is read back and every difference from the plan (order, names, kinds,
   durations, the arrangement of each new song) is listed. A song whose copy is already in the playlist is not added twice.

**A file name is used once.** ProPresenter keeps a song it has opened in memory by its file name, and still lists copies that were
removed from the folder, until it restarts. A new file with the name of a removed one is then played as the OLD one: its old arrangement,
under its old presentation uuid. So a new copy gets a number above every number known for the song (a lower free one can be a copy that was removed), and before the playlist is written StagePilot compares the
uuid ProPresenter lists the copy with to the uuid in the file it wrote. When they differ the copy is made once more under a new name. When
that does not help, the song is not added (`old_copy_open`) and says: *ProPresenter still plays an older copy of "Song (2)" that it has in
memory. Restart ProPresenter, then add the song again.* The rows are compared once more when the playlist is read back. A copy that
ProPresenter has another version of is not used again either; if the playlist still has its row, take it out by hand. Letter case does not
count, and a file somebody duplicated in Finder (two files with one uuid) is left alone.

**A song paired by hand.** A plan song whose name differs from Playback's can be paired with the Playback song by a person (the Song order section of the Playback configuration, \"Pairing a song of another name by hand\" in `docs/playback-api.md`). Such a pair is an exact pair for everything above: the song is found in ProPresenter by the **Playback song's** MultiTracks number and its sections and key are Playback's, and the Auto-Presenter follows it like any other song (it finds the copy by that number too). Only the name differs: the Playback title still decides the title rule in step 4 (it is the name the file in ProPresenter carries), but a copy StagePilot **makes** for it, and with it the playlist entry, is named after the **plan song** (`wanted.plan_name`: `Our Name For It (1)` rather than `Battle Belongs (1)`), and the song's row in the preview shows the plan song's name. A copy that already plays what Playback plays is used as it is and keeps the name it has.

**Where.** `after_header: "<name>"` is the end of that header's section (before the next header, or the end of the list); `end`
is after the last item. A header that does not exist, or that appears twice, blocks the change.

**The key.** Playback's key is written into the copy (`music.user` and its text) as ordinary data. **ProPresenter does not show
a key for these songs, so nobody should expect to see it there**; StagePilot shows Playback's key in its own window. A key
whose text StagePilot does not know (`Eb`, `F#`, `Bb`, `Am`, `C♯ minor` are known) leaves the song's own key alone and the
preview says so.

**Song information in the copy (original key, album, artist, notes, CCLI).** When a copy is made, StagePilot fills the song
information the source file leaves blank, and the preview lists each field with where its value comes from (`from Playback`,
`from MultiTracks file`, `from Planning Center`) and what stays blank. One rule decides every field, and the preview and the
copy use the same code:

1. a value the song file already has (the MultiTracks import) always stays;
2. else Playback's value is written;
3. else, for the CCLI facts only, the paired Planning Center song's value is written (read only; StagePilot never writes to
   Planning Center), and the preview says to check it;
4. else the field stays blank.

Planning Center never overwrites anything. When it says something else than the value that is used, the preview names it
(`Planning Center has a different CCLI number (X); the MultiTracks file's (Y) is used.`).

| Field | In the `.pro` | From |
|---|---|---|
| Original key | `music.original` (23.1 and 23.3) | Playback's original key |
| Album | `ccli.album` (14.8) | Playback |
| Artist | `ccli.artist_credits` (14.2) | Playback |
| Notes | `notes` (7): one line `[StagePilot] Key Eb (original G) \| 72 BPM \| Meter 4/4 \| Arrangement Default` (ProPresenter has no tempo field, so this is the only home for it) | Playback; a blank field is filled, StagePilot's own earlier single line is renewed, a person's text is never touched |
| CCLI number | `ccli.song_number` (14.6) | the file, else Planning Center's `ccli_number` |
| Author | `ccli.author` (14.1) | the file, else Planning Center's `author` |
| Publisher | `ccli.publisher` (14.4) | the file, else Planning Center's copyright line without its year |
| Copyright year | `ccli.copyright_year` (14.5) | the file, else the year in Planning Center's copyright line |

`ccli.display` (whether ProPresenter shows the copyright on the screen and reports the song to CCLI), the song title, the
artwork, `category` and `music_key` are never read or changed: they stay exactly as the base file has them. The copy has the
same fields as the song it is made from, plus only the blanks that were filled.

**Check a CCLI number that comes from Planning Center.** A wrong number can file a wrong usage report with CCLI when
ProPresenter's CCLI reporting is on. The preview says `CCLI number from Planning Center: check it.` for every number taken from
Planning Center. The paired Planning Center song is the loaded plan's own song, else the song Playback links to; a song with no
pair, or one Planning Center cannot answer for, gets no Planning Center facts and the preview says which.

The "No change needed" match is unchanged: it compares sections and key only, so a copy that is already there is not made
again because this information would differ. A changed song still gets a new numbered copy. Text from Playback and Planning
Center is cleaned (no control or direction characters, one line, a length limit). The field numbers come from the community
`presentation.proto`; the real file has not been looked at (see the PR for what a rig look must confirm).

**What it never does.** It never deletes, renames or overwrites a file or a playlist item; it never edits a file in `Songs`
(only ProPresenter's own import adds one there); it touches only the Playback library folder, the Songs library (through
ProPresenter's import) and **one** named playlist. It does not delete playlists (ProPresenter has no such call). When the
playlist write is refused (a `404` makes ProPresenter drop the whole write), nothing in the playlist changed and the answer
says so and names the backup. The playlist step uses the same explanation as the result, including why the screen could not
be used if the fallback was blocked. A refused write can also name older playlist entries with no usable presentation ID or
whose presentation returns `404`; it does not try to add or remove those entries.
When that `404` happens StagePilot asks `GET /v1/presentation/<uuid>` for each song of the run that was in the write (a copy made
or reused, or a song that goes in as it is: its row is then looked for in the Songs library, not Playback). If none answers `404`
but one answers `403` (MultiTracks has not authorised it yet), that song is left out, the others are written again, and its row says
`not_authorised`: *open the song once in ProPresenter, then press Try again; the other songs were added.* StagePilot cannot make
MultiTracks authorise a song. ProPresenter lists a fresh Playback file before it has opened it and answers `404` for
it; such a copy is named in the answer as `not_opened` (its row shows `! Not opened`, the same warning look as `! Not loaded`) and
the message becomes one sentence: *ProPresenter has "Alpha (1)" in its Playback library but has not opened it yet, so it cannot go
in the playlist from here. In ProPresenter click the Playback library, right-click "Alpha (1)", choose Add to > "Sunday", then
press Try again.* (several copies are all listed). The whole write stays refused, so a song that is fine is not added either, and
only one write is tried. Try again skips a copy that is already an item of the playlist. What makes ProPresenter open a copy
without a person is not known (measured on the iMac: selecting the library, opening the song, renaming, duplicating, adding it
to a playlist, triggering it and restarting ProPresenter register nothing; four older copies are registered and how is unknown).

**The screen fallback (macOS only, only after that `404`).** ProPresenter's own screen does take such a copy, so on a Mac whose
screen StagePilot may use (unlocked, Accessibility allowed, nothing live, no song playing, one screen job at a time) the run does
this instead of stopping: (1) the songs ProPresenter HAS opened are written with one `PUT` (a playlist that holds an unopened copy
can not be written any more, so this comes first); (2) each unopened copy is added through the screen (`playlist_add.applescript`:
the song's row is first scrolled fully into its list with a real mouse wheel (`scroll.swift`; a list shows only part of its rows, and a click
below its edge lands on another panel), then a REAL right click on it (`rclick.swift`; AppleScript's `AXShowMenu` opens nothing on 19.0.1), then
the keyboard, **but only while a context menu is verified open** (BUILD-22D, below): Down (Add to), Right (its list), Down x ((libraries - 1) + the playlist's place), Return; ProPresenter puts the song at
the END of the playlist; the library is selected again before EVERY song, and afterwards the script clicks the playlist's own sidebar
row, because the lower sidebar list shows one thing at a time) and its row
is dragged right after the item that comes before it in the plan (`drag.swift`: mouse down, 25 small steps over about 0.8 s, mouse
up); (3) after every add the playlist is read through the API and the job stops with a plain sentence unless exactly one new item
with that name appeared; (4) the whole playlist is read back and every difference from the plan is listed (`differences`). The Add to
entries have no names on ProPresenter 19.0.1 (and `menu 1` does not exist), so the list is walked by arrow keys: it holds the
LIBRARIES first (the open one is greyed out and skipped), then the playlists in ProPresenter's order. The script therefore gets the
number of libraries (`GET /v1/libraries`) and the folder of the screen programs; playlists inside folders, no Playback library or
odd counts stop with nothing added (a wrong count would choose a library). The playlist is always read back and a song is reported
as added only when it is in the planned place. Measured on the iMac: about 25 s per song. A copy that could not be added
keeps the `not_opened` status and its hand-written sentence, after the reason. Windows keeps the old message and no screen step is
tried. The helper has the same steps as `POST /playlist-add` (helper 0.1.6 and later, which also takes `libraries` and answers `not_moved` with the reason a song was not moved).

**No key without a menu (BUILD-22D).** On the rig (2026-12-09, a library of 24 rows of which the list showed 15) the right click landed below
the list, no menu opened, and the Down/Right/Return keys that followed went to ProPresenter's main window and started a slide and a
video on the live outputs. Now: (1) `playlist_add.applescript` sends a key ONLY through one handler (`pressMenuKey`) that first checks
that ProPresenter is the front app and that its window holds an open context menu (`AXMenu` elements in its screen tree; 0 without a
menu, 7 right after a right click on a visible row); Escape is sent the same way and only while a menu is open. With no menu the
script presses nothing and answers `ERR|open the row's menu|The row's right-click menu did not open, so no key was pressed and nothing
was triggered.` (2) Before every click, the row is scrolled fully into the list that holds it (the scroll area above it in the screen
tree) with the mouse wheel, at most 10 turns, its place is read again and the click point must lie inside the list; else an error and
nothing pressed. The same is done for the playlist's row in the sidebar and for the new row in a long playlist (the move says why it
did not happen when the row and the item it follows do not fit on the screen together). `select_item.applescript` scrolls its two rows the
same way and presses no key at all (its Escape is gone); `import_song.applescript` keeps its rule that every keystroke is preceded
by a check that the field meant to get it has the keyboard. (3) `ADDED` means the song's row was found in the playlist panel; the
playlist is still read back through the API after every add. (4) A song the screen could not add (the script's refusal, or a
playlist that did not change) is reported for that song with "The song was not added; nothing was triggered." and the job goes on with
the next song; a playlist that changed in another way, a timeout or a refusal by macOS ends the job because ProPresenter's state is
not known. (5) After every screen step StagePilot reads `GET /v1/status/layers`: when a layer that shows something to the room
(`slide`, `media`, `announcements`, `props`, `messages`) is live, the job stops, clears nothing (someone may be live) and says
"ProPresenter put something on the output while StagePilot was adding songs" with the song's name. Every key is still checked
against an open menu (see "The screen add's time budget" next).

**Adding on this Mac (BUILD-26B).** The local script finds the needed song and playlist rows together instead of searching for
each name separately. After right-clicking, it finds the first `AXMenu` and rechecks that element before each key, including Return
and Escape. If it cannot verify that element, it looks for an open menu again. If ProPresenter is not in front or no menu is
confirmed open, it does not send the key.

Measured on one iMac running ProPresenter 19.0.1 on December 12, 2026 (598 elements in its window): **61 s** to add at the end,
**62 s** for the script to add and return drag coordinates (the drag was then run separately), **38 s** for a move-only run to
return coordinates, and **17 s** to refuse a song missing from the list. The earlier script had run past **300 s** on that iMac
without answering. These are individual runs, not a time guarantee.

**If the screen is too slow.** The job allows up to five minutes per screen add. On this Mac the script checks a four-minute work
budget, then tries to close its menu and reports the stage it reached. The playlist is still read back: if the song did not go in,
the job stops and the remaining songs wait. A script cut off at five minutes cannot report its stage; the job says that
ProPresenter's screen was too slow and asks you to press Esc in ProPresenter if the right-click menu is still open.

**A paired Mac keeps the previous, slower script until the Presenter Link helper is next signed.** The signed helper (0.1.7) has
not changed. Its five-minute timeout gets the same operator message, but it cannot report a stage or attempt the local script's
early cleanup. Tests keep the signed copy tied to its own fixture until the two copies can be brought back together and signed.

**What the log says (BUILD-20).** Every screen step is written to the backend log at info level, so a run that left a song in the wrong
place can be read afterwards (the 12/2 run left no line): `presenter_link_screen_step` with `step` (the script or program:
`playlist_add.applescript`, `drag.swift`, `click.swift`, `select_library.applescript`, `import_song.applescript`), `answer` (what it
printed, one line, at most 300 characters) and `elapsed_ms`; and `presenter_link_add_step` for every step of the job (`song`, `step`,
`state`, `text`, `elapsed_ms`). The `ADDED|<why>` answers of `playlist_add.applescript` are in the line, so which of its five
branches fired is known. The drag program prints where the pointer was when it let go (`dropped X Y`); a drop away from the asked-for
point is told in the job (*The drag let go at X,Y, not at ...*). The program's exit code only says the mouse events were posted: whether
the song is in its place is decided by reading the playlist back through the API, and a song found elsewhere is moved once more (the
playlist selected again first) before it is reported with the reason.

**Copies listed WITHOUT an id (BUILD-17).** On ProPresenter 19.0.1 a copy StagePilot made is listed in `GET /v1/library/<Playback>`
by its plain file name with an EMPTY `uuid` (copies ProPresenter opened and saved are listed with a uuid and `- [ Playback ]`).
After the Playback library was selected on screen once and `unopened_wait` (4 s) passed, such a copy is no longer waited for:
it is "listed, not opened". No playlist write is tried for it (the API cannot name it): the copies that DO have an id are written
with one `PUT` first, then each listed-without-id copy goes through the screen add above (macOS only; Windows, a locked screen or
no permission keep `needs_library_open` — *ProPresenter has not loaded this song's copy yet.* — with the reason added), and the
playlist is read back. A copy that is not listed at all keeps `needs_library_open` and is never sent to the screen. A song is
reported as added only when the read-back shows its item where the plan put it with the arrangement `Playback`; otherwise its
status is `failed` with code `not_in_place`, and a run in which no copy could be added ends as `needs_library_open`, not `done`.

**Safety conditions** (checked again when the change is applied): the Presenter Link is Ready; no song is playing in
StagePilot (Playback says playing, or StagePilot's countdown runs), checked before anything starts and again before every song
and before the playlist is written (`409 song_playing`) and, before any screen step, nothing is shown on screen (`live_on_screen`, above); ProPresenter's API answers (its version from `GET /version` is part of
the answer); the preview is still true (`409 plan_changed` when ProPresenter, the playlist or Playback's arrangement changed
since); every song that cannot be added was left out by name (`skip`); only one job runs at a time (`409 busy`). Before the
playlist is touched it is saved as JSON in `propresenter-playlist-backups/<playlist>-<time>.json` beside the settings file; the
newest 20 are kept.

**Routes** (`/api/v1/propresenter-link/`, behind the same dashboard PIN, origin check and remote-access rules as every other
write route; a remote viewer cannot use them; ids are numbers or plain text, never a path; unknown fields are refused; errors are
`{detail, code}`):

- `GET playlists` → `{playlists: [{id, name, folder?, headers: [...]}]}`, folders flattened, kept for 10 seconds.
- `POST add-songs/titles {titles: [...]}` → `{titles: [{title, state}]}` with `state` `found`, `missing` or `several`: which of those titles the
  Songs library has (file names only; nothing is written, the screen is not touched). The Presenter Link section uses it to mark a Planning
  Center name that ProPresenter does not have.
- `POST add-songs/preview {setlist_song_ids: [...] | content_ids: [...] | titles: [...], playlist_id, after_header: "<name>" | place: "end", sources?: {"<ref_id>": "<file>"}}` → the plan
  (a `titles` request needs no Playback data; its songs are called `t1`, `t2`... in the order sent):
  `plan_id`, `playlist {name, place, insert_at, before, after, untouched, blocked?}`, `songs [{ref_id, title, position, action, file, source,
  import_as, reason, choices, chosen_by?, chosen_file?, notes, mapping [{section, group, how, line?}], guesses [{section, position, uses, group_name, group_index, groups, rule, text}],
  already_in_playlist}]` (`how` is `full`, `only`, `identical`, `guessed` or `missing`; `rule` is `in_order`, `last_reused` or
  `repeat_in_turn`), `to_add`, `stuck`, `can_apply`,
  `propresenter`, `warnings`. `action` is `reuse`, `copy`, `import_then_copy`, `as_is`, `needs_choice` or `blocked`. Nothing is written.
  **`sources`** is the file the person picked for a song that has more than one: the song's `ref_id` to the file written exactly as
  `choices` lists it (`"Songs / Firm Foundation.pro"`, the library, ` / `, the file name). It is lenient: a key that is no song of the
  request, a value that is not text, too long or has a control character, or a file that is none of THAT song's files is ignored (the
  song is asked about as before) and is never an error. `choices` lists the files that could be the song: for `needs_choice` the ones
  to pick from, and for a song settled by a pick or by the title rule the same list, with `chosen_by` (`pick` or `title`) and
  `chosen_file` naming the one used. The picks are part of the plan's identity: another pick is another `plan_id`, and `apply` (which
  still takes only `plan_id` and `skip`) does what the preview with those picks said.
- `POST add-songs/apply {plan_id, skip: [ref_id, ...]}` → `202 {job_id}`. Refusals come at once, before anything is touched:
  `404 unknown_plan`, `409 plan_changed | songs_blocked | song_playing | busy | nothing_to_add | link_not_ready | place_blocked`.
- `GET add-songs/jobs/<id>` → `{state: running | done | failed, steps, songs [{ref_id, title, steps, result}], events, report}`; the
  every step is `{step, state: running | done | failed | skipped | note, text, notes, started_ms, took_ms}`: a step that started never stays
  `running` once the job has a report (it ends `done`, `failed` or `skipped`), `started_ms` is the time since the job began and `took_ms`
  what the step cost, so a slow step can be read from the job (every event also has `elapsed_ms`, and the backend log line of every
  step has `elapsed_ms` and `took_ms`). The read-back after a write is polled: it reads at once, asks again every tenth of the
  10 s limit and stops as soon as the playlist is as planned, so it waits the full 10 s only when the playlist is not as planned (a
  screen add used to wait a fixed 10 s three or four times); the
  report has `outcome` (`done`, `done_with_differences`, `needs_library_open`, `stopped`, `song_playing`, `playlist_refused`,
  `playlist_failed`, `backup_failed`, `not_reachable`, `nothing_to_do`, `live_on_screen`, `screen_blocked`), `message`, `version`, `backup`,
  `differences` and one result per song (with its `guesses`, also for a song that was imported first).

### Lyric lines per slide in Playback

In **Configuration → Presentation → Presenter Link**, set **Lyric lines per slide** to **Off**, **1 line**, **2 lines**, or **4 lines**. StagePilot remembers the choice. When it’s safe, it checks the MultiTracks songs in the setlist Playback has open and sets the chosen template where it differs, even when you aren’t importing songs. Opening another setlist doesn’t change your choice. Off does not undo templates already set in Playback. If you had the old import switch on, StagePilot keeps matching the file during imports until you choose Off or a number.

The number you choose wins over the number of lines in a ProPresenter file. Auto-Presenter works the song out again when the new cues show up, and can align the cues by lines even when they count differently. If the song still can’t be followed, its Auto-Presenter row says why. When you import, the preview tells you if it will set a template, the copy uses the new cues when available, and the result says what happened. An import an AI asks for never drives Playback’s screen.

The setting shows songs it changed or couldn’t change, with the reason. Songs on **User Cues** with someone’s own cues are left alone. When MultiTracks doesn’t offer the template, StagePilot remembers that and doesn’t try again on its own. Press **Check now** to ask Playback again. It never asks MultiTracks to produce cues. If a song’s card isn’t on screen, choose its template by hand in Playback. If the Library Link needs an update, the song’s row says so. Older helpers can still set an empty User Cues song; changing an existing ProPresenter template needs version 0.7.0, and finding Lyrics Bus in the settings of most songs needs 0.7.1, which scrolls down to it.

**Check now** checks the open setlist without waiting for the normal automatic check. Automatic changes wait from an hour before each planned service until the last item finishes. When StagePilot can’t tell, it waits. Automatic changes also wait until Playback has been stopped for 10 minutes, so a pause in a rehearsal is not enough. You can use **Check now** inside that window when it’s safe. Playback must still be stopped for 30 seconds, nobody can have used its keyboard or mouse for a minute, Edit mode must be off, and no service timer can be running. If a screen change fails, StagePilot stops at that song, doesn’t go on to the next one, and the song’s row says why and what to do. Press **Check now** to try the same song again at once. An automatic check waits 10 minutes, and the row says how long is left.

### After the add: opening the songs

After the last screen add and before checking the finished playlist, StagePilot single-clicks each song row it added through
ProPresenter's screen. It leaves reused songs and songs added through the API alone. It doesn't double-click, press Return or Space,
or show anything on the audience screens. The step runs only on a supported Mac, with ProPresenter in front, no dialog open, no song
playing and all output layers off (including video input and audio). If the step can't run, the job adds a note and checks the playlist
as usual.

StagePilot checks the playlist, song name and planned item index with `GET /v1/playlist/focused`. If ProPresenter doesn't confirm the
selection, StagePilot tries one more click, provided nothing has gone live. If it still can't confirm, the song gets a warning:
`ProPresenter may refuse to show {title} until you click it once in the playlist, or restart ProPresenter.` The warning doesn't fail the
song or the job. The log records the screen step, its answer and elapsed time.

If the step is skipped because something is live, the screen is locked or a song plays, StagePilot clicks nothing, and every song that was
not yet selected gets the same warning, so the person knows the one thing left to do: click each once in the playlist. Songs already
selected get no warning, and a warning already on a song stays. The job is still a success. The page shows the warning on the song's row
(the chip says **Click it once**, in the warning look, never as an error), and an AI that started the job gets it in the song's
`warning` field, with the status still `added`. The log says `Did not complete playlist selection for N song(s)`.

In a ProPresenter 19.0.1 test, several new songs answered `403` right after import. They answered `204` within a minute of a single
playlist click; quitting and restarting ProPresenter also cleared the `403` without a click. We don't know why. A confirmed selection
doesn't prove that ProPresenter will show the song: StagePilot never triggers a song just to check it.

### A song can never get stuck (item 12)

The Playback song's **MultiTracks number decides**. The plan, the Auto-Presenter's binding, Song order and the Presenter Link all
find a ProPresenter file by that number (the licence record's id) and by nothing else: a file of the same title with another number
is never used by the normal path (test `a_file_of_the_same_title_with_another_number_is_never_used_by_the_normal_path`).

**No song stops the run.** A song that cannot be done (no file has its number and the import failed, or cannot be tried) becomes
`needs_choice`, every other song goes on, and the playlist write holds only the songs that worked. The report reads
`2 added, 1 needs your choice`. A reason that holds for every screen step (screen locked, StagePilot not allowed to control
ProPresenter, something live) is said once for the songs that need the screen; songs that need no screen are not touched by it.

**The way out.** The preview and the result's row of a song with no usable file carry `offer`: the pre-selected `default` and its
words. `POST add-songs/preview` takes `fallbacks: {ref_id: {kind: "same_title"}  or  {kind: "pick", file: "Songs / X.pro"}}`
(read only for a song whose number no file has; anything else is ignored). The `Continue` button sends the chosen way in a second
preview and apply (the playlist backup is made again, nothing else changes). `Try the import again` sends no fallback; `Skip this
song` sends nothing at all and the song is left out of the apply by name (the row says `Add it by hand in ProPresenter.`).
`GET add-songs/songs` lists the Songs library for `Pick another ProPresenter song` (`Songs / <name>.pro`; no other library).

- *Default 1, same title, other number:* a copy of the file of the same title, only when every section of Playback's arrangement maps
  `full` by name (the existing mapping). The copy's licence record is rewritten to Playback's number (the way key and arrangement
  already are), so the Auto-Presenter finds it by id afterwards. A same-title file that does not map fully is never the default.
- *No other default.* A song with no lyrics is never made: when no same-title file maps every section there is NO default, the row
  says `No other ProPresenter song maps every section of Playback by its name. Try the import again, pick another ProPresenter song,
  or skip this song.` and the three alternatives stay (`Pick another ProPresenter song` is a confirmed copy tied to Playback's number).

**A song ProPresenter's own import made.** `I Thank God (MultiTracks).pro` has no blank Count Off group, so Playback's first section
used to be `blocked`. The copy now makes one: a new group with a blank name (the way every Count Off group is stored) and ONE blank
slide made from the song's first slide with its elements removed, in front of the song's groups, so Count Off is slide 0 as
Playback's lyric cues and the Auto-Presenter assume. The mapping line says `added`; every other section maps by name as before.
An opening `Click` without lyric cues shares this same blank slide, including when `Count Off` follows it. Other sections still
need their own matches. After an import the new file's MultiTracks number is read and a file
with another number (ProPresenter showed the answer for the digit typed before) is never copied from: the row says
`ProPresenter imported a different song (MultiTracks number 2870) than the one asked for (28708). That file was not used...`.

**The Search import on the iMac (helper 0.1.3).** `import_song.applescript` takes five arguments: the number, the name, the playlist,
the song's title as Playback has it and Playback's lines per slide. Found by running it on the iMac (macOS 15.7.9, ProPresenter
19.0.1): the wait's parameter is not named `seconds`; an open Search panel is used (the button toggles) and any error closes it;
fields are found by direct accessors and, where they have no name, by the static text to their left (Library, Playlist, Name); the
source is the last of three unnamed check boxes; Down then Return open the Import dialog while the Search field has the keyboard;
the Library is SET to Songs; the number is typed one digit at a time, and the one result row must show the song's title (else the
last digit is typed again, up to three times, else nothing is imported); the Import dialog's Lines Per Slide slider is set to 1, 2 or
4 and read back before Import is pressed (1 when Playback's value is not known: Playback's data does not name its lyric template
yet, the Library Link would have to serve it, so StagePilot passes none for now).

**Reasons and checks.** A failed step's own words reach the row (`code`, `text`) with one `do_this` line. The preview's `preflight`
(`screen_unlocked`, `may_control`, `search_reachable`; each `ready`, `not_ready` with a do-this, or `unknown`) is shown before the
apply and never blocks it. Locked-screen detection is macOS only (`ioreg`); elsewhere it says `unknown`.

**Songs an import leaves for later.** ProPresenter answers 403 when a copy it has never opened is triggered, so an import clicks each new row
once. With something on screen it must not. Such a row is remembered (`unopened-rows.json` beside the settings, at most 60, the newest stay) and
opened later by the same step Live mode uses, whether Live mode is on or off: nothing on screen, no song playing, not in the service window,
the screen unlocked, and nobody at the computer for 60 seconds (a computer that cannot tell counts as in use and is not clicked). It is looked
at once a minute, at most three tries that were clicked and not confirmed. A row is forgotten when ProPresenter has it open, whoever opened it,
or when it is not in the playlist any more. Live mode and this list share what came of a click, so a row is opened once.

**"Unable to authorize the presentation for use with the MultiTracks organization".** ProPresenter shows this panel often, also for good songs.
Every step that has it load a song of an import (the Search import, the click on a new row, opening a row later, a file that is there already
and is added again) looks for it afterwards. The proof is the sentence on screen, or a `403`; a `404` says nothing. With the sentence and one
button named exactly `Retry` in the same panel of the main window, StagePilot presses that button (`authorize_panel.swift`, through the
Accessibility API: no mouse, no key), selects another row and the song's row again, and looks again: three rounds at most, each step behind the
guards above. A `403` alone never presses anything. With a `Continue` in the window nothing is pressed, because that can spend a MultiTracks
credit. What is left is a warning on the song, never a failed import. Only the ProPresenter computer itself can read the panel: through the
Presenter Link helper or the Companion a `403` gives the warning and nothing is pressed.

A file that is there already and is added again goes in by the playlist write, so no row is clicked, ProPresenter does not load it, and there is
usually no panel yet. A `403` for it then gives the warning, and the song is left for later like the rows above (`not_authorized`, the same three
tries): the later click on its row brings the panel up, and then Retry is pressed. The same goes for a `403` right after the click of an import
when no panel is there yet, and for every refused song that is left when something reaches the outputs during the import. Only a song that three
rounds of Retry did not help, or that has a `Continue`, is left to a person at once.

**MultiTracks 403.** ProPresenter answers 403 for a song until MultiTracks has authorised it ("usually on the second attempt").
Every place StagePilot opens or reads a song through the API asks again (3 tries, 3 s apart; `Waiting for MultiTracks to authorise
<song>...` in the step text): reading a new copy, the playlist write, and the Auto-Presenter's item and slide triggers. A song that
still answers 403 gets `warning` on its result row and `not_authorised` in the Auto-Presenter's status: a warning chip, never an error.

**What only the rig proves:** the Search import on the real screen, the section mapping of the real *I Thank God* file, that
ProPresenter opens and plays a copy with the made Count Off group, the Lines Per Slide slider, the screen add and the drag of a
playlist row, and the timing of MultiTracks' authorisation. The checklist for the rig day is in the pull request.

To try it without ProPresenter: `tools/fake_propresenter_api.py --folder <the fake helper's folder> --lazy select` is
ProPresenter's API reading the same folder as `tools/fake_propresenter_link.py` (a new file gets its id only after the library
was selected, like the real lazy loading; a song item reads back the arrangement its file has selected; a wrong name or id makes
the whole write `404`).

## The screens, and a one-page guide for the operator

### The ProPresenter Live Link block (Configuration, Presentation)

The block is the **first block under the header** (and under the panel's alert lines), where the Playback and Lighting panels put their
Live Link blocks, in the same spacing. It is built like them: a title, two pills (`ProPresenter API: Connected`,
`Presenter Link: Connected`) and one polite line that says both in words, a dot and words, never colour alone. It holds the
**connection**, like the other two blocks do: under the two status lines, **Host** and **API** (the port of ProPresenter's network API); **Host** is the address box every Live Link block has (type any address, or open its arrow for the computers the last search found, under **Found**, and the ones that worked before, under **Recent**) and the
same two buttons every Live Link block ends its row with, **Search** and **Connect**; under those, the Presenter Link's setup box when there is one. What follows the block, in this order, is not the
connection: **Timer** and **Look** side by side on one line (stacked on a phone), with **Refresh timers and Looks** and the note that Refresh uses the
saved settings right under the Timer box (in its column, never under the taller Look box), the **Presenter Link** section (below; only while the Presenter Link is Ready), the Save bar, and the summary. A changed Host or API is marked `Not saved yet`
(in words, with the warning border) and is saved by **Save configuration**, or by **Connect**, which saves the connection (Host and API only) and connects the way Save does;
with ProPresenter saved and nothing held in those two boxes, **Connect** only checks the saved connection again and the status line says `Checked again.` The two names are exactly **ProPresenter API** and **Presenter Link**; they are written once in the code
(`proPresenterLinkState.ts`). macOS still lists the little app that runs the Presenter Link as "ProPresenter Link" in System Settings.

**Timer and Look.** Each box lists only the real choices and marks the current one, so there is no `Current Look` option and no
placeholder choice. **Timer** lists the timers ProPresenter has by name; the saved one reads `<name> (current)` and is selected (a
timer that is not a countdown keeps `(converted when cued)`); with none saved nothing is marked and the box shows the hint `Choose a
timer`; a saved timer that is no longer found reads `<name> (unavailable)`. **Look** lists ProPresenter's Looks by name; the Look
ProPresenter shows now reads `<name> (current)` and is selected by default, and choosing it means *do not change the Look*: Save keeps
`look_id` empty, exactly what `Current Look` did. Any other Look saves its id and is applied by Save as before; a saved Look that is gone
reads `<id> (unavailable)`. With no Looks known (ProPresenter not connected) the box is dimmed and its hint says `Connect to
ProPresenter first`. Choosing a Look changes nothing in ProPresenter until you save. The request timeout is not on the screen: the saved
value stays in `settings.json` and is saved back as it was.

| The line says | It means | What to do |
|---|---|---|
| `ProPresenter API: Connected to ProPresenter at <host>` | the connection the timer and Looks use (the existing status) | nothing |
| `Presenter Link: Ready, on this computer` | ProPresenter runs on the computer StagePilot runs on | nothing, there is nothing to set up |
| `Presenter Link: Ready, version 0.1.3` | the helper on the other ProPresenter computer answers | nothing |
| `Can add songs, cannot import missing songs (macOS Accessibility not allowed)` | the Link works, but cannot drive ProPresenter's own Search to load a missing song | the sentence under the lines says how. On this computer (inside the app) the Details have **Ask macOS to allow it** and **Check Accessibility again**: StagePilot raises the macOS prompt itself, the card waits (*Waiting for you: answer the macOS prompt, then switch StagePilot on in the pane that opens*) and turns to *Allowed* by itself. Without the app the button is **Open Accessibility settings** |
| `Update available, version 0.0.9` | the helper works and is older than the one StagePilot carries | StagePilot updates it by itself when nothing is playing; if it says it cannot, press **Update the Presenter Link** and run the command |
| `Needs the command again` | the helper does not know this StagePilot's key | press **Set up the ProPresenter computer** and run the command again |
| `Waiting for macOS` | on this computer, macOS did not let StagePilot read ProPresenter's folder or check the Accessibility permission within 8 seconds, most likely because it is asking you for permission (a window such as "StagePilot would like to access files in your Documents folder", or "wants to control System Events") | answer the window, then press **Connect** again; nothing else is needed, StagePilot looks again at once |
| `Not answering` | the other computer is off, asleep or not on the network | wake it; if it was set up again from another StagePilot, run the command here again |
| `Not installed` | there is no Link (grey, never a warning) | nothing, unless you want Import songs to ProPresenter |

When ProPresenter is on **this** computer the block has no setup button and says so. For **another** computer the button **Set up the
ProPresenter computer** opens a box: **press it** to get one command (nothing is made until you press), paste it in Terminal on the
ProPresenter computer, and wait: the box shows the command, **Copy**, how long it still works (30 minutes, this network only), **Cancel**,
and closes by itself with `The Presenter Link is ready.` when the helper answers. The command never holds the key. A computer without
the Link shows no warning anywhere, and the Link never changes the header's Ready / Check system verdict.

### Presenter Link (Configuration, Presentation, after the settings and before the Save bar)

The section is **always drawn**. While the Presenter Link is not Ready (no ProPresenter connection, or no Link on this computer or the
helper) it is greyed, nothing inside it can be pressed (the Import button reads "Presenter Link not ready") and nothing is asked of
ProPresenter; it unlocks by itself when the Link is Ready. It is built from the section templates (a settings group for the options, the notices, the action row) and
has no window; everything, including progress and the result, happens in place, under the button.

The section **starts folded**, and its header says whether the songs can be imported (`4 songs ready to import`, `3 of 4 songs can be imported`, `No songs can be imported`, `Not while a song plays`, `No songs in the plan`); a preview, an import, its result or a problem opens it by itself, and it stays open until you fold it.

1. **Playlist** and **Section**, side by side. **Section** lists the playlist's section (header) names in the playlist's order and nothing
   else: **End of Playlist** is offered **only when the playlist has no section header at all** (then it is the one option). A section is
   every item after its header up to the next header; the songs go at the **end** of the chosen section, right before the next header (for
   the last section, at the end of the playlist, so the last section is the same place as the end). The default is the section that was
   last **chosen** in that playlist (or imported into), while the playlist still has it; else the section with a
   usual song name (**Worship**, **Songs**, **Praise** or **Music**, as a whole word in any case) when **exactly one** has such a name; else
   the **last section**. A remembered *End of Playlist* in a playlist that now has sections is ignored in the same way. The last playlist and these
   sections are kept in this browser only. When a playlist has two headers with the same name both are listed; choosing that name (it is
   the default when it is the last section) shows ProPresenter Link's own line under the box (*More than one header in this playlist is
   named "Worship". Pick another place.*) and the button stays off: StagePilot does not guess.
2. **Songs**: the same song cards as the Lighting tab's songs (an auto-fill grid, the cover when the Library Link has one, the title, a
   small line of facts, the thin arrangement bar), with no header row over them (the count, `3 of 4 selected`, is only read out politely by a screen reader; the list is named `Songs to import`). Every card starts selected: a selected card has a solid border, a tinted fill and the outline, a card that is off a dashed, dimmed border (there is no mark in the corner, so the colored bar runs the whole width of the card, as in Lighting); Space or Enter turns it on or off.
   With Playback data a card shows, as plain text and nothing to open: one line `C` and `mtID-23126` as two square chips (the key as letters, `Ab (was G)` for a
   key changed in Playback in the last day, then **mtID-** and the number, no spaces), and under it the **order Playback plays**, section by section
   (`Intro · Verse 1 · Chorus · Verse 2 · Chorus · Bridge · Chorus`, wrapping onto as many lines as it needs), **under** the thin bar (title, facts, bar, then the order). The
   **mtID** is the MultiTracks **Song Master ID** (the same number ProPresenter shows as MTID and the one to type in Playback's search and
   in ProPresenter's Search; the helper's `content_id`), never Playback's own song number (the long `setlist_song_id`). A song with no id
   shows `mtID—` (nothing follows); a song Playback gave no number at all is a grey card that says `Can't import`. Without Playback data a card is the
   Planning Center name and a **Planning Center** chip. After a preview, the cards it stopped for carry its chip (`Can't import`,
   `Pick one`...) and a song with a guessed section a **Check** chip. A `Pick one` card has, **under the title, one small button per
   file** (the file name without `.pro`; the library too only when two libraries have a file of that name): a radio group named *Firm
   Foundation: use file*, one tab stop, arrow keys move between the buttons and Space or Enter picks (44 px tall, wrapping on a phone).
   Pressing one asks for a new preview with `sources`; the pressed button shows the loading sweep, nothing else moves, and the card turns
   into its real status (`New copy`, `Ready`...) with a quiet phrase, *Using “Firm Foundation (Live)”*, and a small **Change** button that
   brings the buttons back (a song settled by the title rule says the same, and its hover text says the name matches the Playback title).
   **The pick is remembered in this browser** (`localStorage`, key `stagepilot.presenter-song-file.<mtID>`, the value the file as written in
   `choices`), so the next preview sends it without asking again; a song with no mtID is not remembered (its pick lasts while the section is
   open). A remembered file that is no longer one of the song's files is dropped without a word and the card asks again. Nothing is saved in
   StagePilot's settings. A song that still needs a pick stops Import like any song that cannot be imported (the count line says `1 pick
   one`); pick a file, or leave it out with **Skip those and import the rest**.
3. Above the button, only when it is off or the preview stopped: why, in a few words.
4. **Import songs to ProPresenter**: ONE button (`Importing…` while it works). It makes the preview and, when nothing is blocked and no song is playing, imports the songs at once.
   If a song is blocked or needs a choice, the playlist side is blocked, there is nothing to add, or a song is playing, it **stops after the
   preview**. The preview is short: the place (`Sunday Morning Service › Worship`), ONE line of counts (`1 to add · 2 in playlist · 1
   can't import · 1 pick one`; zero counts are left out, red only when something blocks the whole import) and one row per song: the title,
   ONE status chip (an icon and a word) and at most one short phrase (the table below). The long sentences are the chip's hover text and
   what a screen reader hears. **Skip those and import the rest** is offered when something can still be imported without the blocked
   songs; it never imports half silently. Changing a selection, the playlist or the section after a preview marks it as old (*Out of
   date: press Import again*).
5. While it runs, each step is a chip with one word (`Backup`, `Library`, `Importing`, `Copy`, `Loading`, `Playlist`, `Check`) and a
   spinner, a check or a cross; the newest thing said is announced politely, and the button and the options are off. The end is a result
   under the button: `Done: 3 added`, `3 added, 1 differs` or `Stopped: Can't import "Battle Belongs"`, a chip per song, anything
   ProPresenter shows differently as short lines (`Item 7: duration 80 → 0`), under a song whose sections were guessed a `Check` chip with
   the guess in a few words (information only), the name of the playlist backup as a small line and, small, ProPresenter's version. When
   ProPresenter is showing slides, media, announcements, props or messages the job stops before touching the screen (`Live on screen:
   clear it, then try again`), with **Try again** once it is clear. **Try again** makes a fresh preview and adds it at once when it is clean.

#### The status words (preview, cards and result)

One chip per song, one set of words, in the status colours (green done, teal news, red only for what stops a song, grey left out). The
word is the status: colour never carries it alone.

| Chip | Where | Phrase beside it | Means |
| --- | --- | --- | --- |
| `✓ In playlist` | preview, result | none | the song is already an item of the playlist: it is not added again |
| `+ Ready` | preview | `Copy exists` or `Used as is` | a copy that plays this arrangement exists (or a Planning Center name goes in as it is), and it will be added |
| `+ New copy` | preview, cards | `Playback order, “(2)”`, or `Using “Firm Foundation (Live)”` when the file was picked or chosen by its name | a new file `<Song> (2)` is made with Playback's order |
| `↓ Will import` | preview | none | ProPresenter does not have the song; it is imported through ProPresenter's Search, then copied |
| `! Can't import` | preview, cards, result | `Needs a Mac`, `Rental ended`, `No arrangement`, `File unreadable`... | the song cannot be done; the full reason is the hover text |
| `? Pick one` | preview, cards | the file names, one per line (the card has the buttons) | more than one file in ProPresenter is this song and no file name is its title; pick one on the card |
| `! Can't map` | preview, result | `Missing: Bridge 2` | these sections have no group of that name in the song |
| `! No mtID` | preview | none | Playback gave no MultiTracks number for the song |
| `− Other item` | preview, result | `Playback item: nothing to import` (the whole sentence, `Playback item, not a song: nothing to import`, is the chip's hover text and the result line) | Playback's content type for the item is not a MultiTracks song's (26): a soundbed (33), a click track (12), other items (13, 18, 44). Its id is Playback's own number, never a MultiTracks song number, so nothing is looked up, imported or copied for it (a soundbed with id 70 was once offered as MultiTracks song 70, "Our God Saves"). It is a plain row: no pick, no failure, the rest of the setlist still applies. `content_type_id` is in the plan (`songs[].content_type_id`) |
| `? Check` | preview, cards, result | `Interlude (3rd use): 2nd group` | a section fit more than one group and one was picked: look at it in ProPresenter (never blocks) |
| `− Skipped` | preview, result | none | left out on purpose (**Skip those and import the rest**) |
| `✓ Added` | result | none | the song is in the playlist now |
| `! Not loaded` | result | none | ProPresenter has not loaded the new copy yet |

Whole-job lines at the top: `Song playing: wait` (nothing is imported while a song plays) and, after the job, `Live on screen: clear it,
then try again`. The cards say `Not in ProPresenter` (with `Needs Playback data`) for a Planning Center name ProPresenter does not have.

### Search: finding ProPresenter on the network

**Search** in the block looks for ProPresenter's API (Search finds a computer; the word Scan is kept for reading the songs, the Playback
panel's **Scan Playback API** / **Scan Playback Library**). StagePilot asks every private address this computer is on (the networks it is attached to, never wider than the
attached /24, plus the /24 of the saved Host when that is a private address), and this computer, ONE thing: `GET /version`, with a short time limit, 32 addresses
at a time. It tries the saved API port first, then 1025. It sends nothing else, writes nothing, never asks a public address and saves nothing. While it looks the
button reads **Searching… (cancel)** and a line says how far it is (`Searching the network for ProPresenter… — Checked 64 of 255 addresses (6s)`). When ProPresenter runs on this computer, that is the answer and the search stops there.

- **One computer answered:** Host and API are filled in (a change not saved yet), a line says which computer, and **Connect** saves and connects.
- **Several:** a list (`Found 2 ProPresenter computers. Choose one:`, the same one the Playback search uses): choosing one fills Host and API.
- **Nobody:** a short "Make sure" list stays under the row.
- **macOS blocks the local network:** the red notice with the steps (System Settings > Privacy & Security > Local Network), **Open Local Network settings** and **Copy diagnostic details**.

The routes (the same PIN, origin and remote-access rules as every other write; a remote viewer cannot start a search): `POST /api/v1/propresenter/scan` (an empty body or `{}`),
`POST /api/v1/propresenter/scan/cancel` and `GET /api/v1/propresenter/scan` answer `{state: idle|scanning|found|not_found, candidates: [{host, port, name, version}], reason,
current, total, phase, error_class: permission_denied|no_route|null, elapsed, networks, hosts_probed, hosts_total, details, settings_url}`. `name` and `version` are what
ProPresenter's own answer says (`name`, `host_description`).

### One page

**Set up (once).** *Same computer:* nothing. *Another computer:* Configuration > Presentation > in **ProPresenter
Live Link** type the host and the API port, **Save configuration** (or press **Connect**), then press **Set up the ProPresenter computer**, paste the command in Terminal on that computer, wait for `Ready`. For songs missing
from ProPresenter, allow "ProPresenter Link" (the name macOS shows for the Presenter Link; or StagePilot, when it is the same Mac) in System Settings > Privacy & Security > Accessibility.
In ProPresenter, Settings > Network must have the API on.

**After the first update to the signed build (Accessibility, and Microphone for Lighting loudness).** The versions before 2.46.1 were self-signed; macOS ties an
Accessibility grant to the app's signature, so after the first update to the Developer ID build System Settings still lists StagePilot with its switch on, but macOS
does not honour it (the log says `Failed to match existing code requirement`). StagePilot now asks macOS for something only Accessibility allows
(`check_access.applescript` reads a menu bar item of the Finder; the click and drag programs check `AXIsProcessTrusted`) and, when it says no, shows: *macOS does not
trust StagePilot for Accessibility ... Press Ask macOS to allow it*, in the Presenter Link card and in the job row of every song the screen was needed for.
**Ask macOS to allow it** (BUILD-18) calls `AXIsProcessTrustedWithOptions({kAXTrustedCheckOptionPrompt: true})` from StagePilot's own process (the desktop crate links
ApplicationServices and installs it into `stagepilot_core::permissions`; a child such as `osascript` or `xcrun swift` never makes macOS show the prompt). The rules:
the check (`AXIsProcessTrusted`) failed, so StagePilot first runs `/usr/bin/tccutil reset Accessibility org.stagepilot.desktop` (its own bundle id only, no administrator;
a stale entry whose switch is on never prompts by itself), then raises the prompt, at most once a minute (a second press resets and asks nothing). A screen step asks once
by itself the first time it is needed and the check fails; looking at the status never asks. The prompt reads *"StagePilot" would like to control this computer using accessibility
features* with *Open System Settings* / *Deny*; the switch itself is macOS's and the person's. The card then says *Waiting for you: answer the macOS prompt, then switch StagePilot
on in the pane that opens*, looks every 3 s for 5 minutes and turns to *Allowed.* by itself. When the reset did not work no prompt is promised, so StagePilot opens the Accessibility pane itself.
`POST /api/v1/propresenter-link/permission` is the button (409 outside the app); `permission` in `GET propresenter-link/status` (this computer, inside the app) is the state.
A refused Microphone entry is only reset (`tccutil reset Microphone org.stagepilot.desktop`, once per run): macOS asks again at the next recording. When ProPresenter's main window is closed (only a dialog is left, as
after a relaunch) the screen steps reopen it with Window > ProPresenter before they look for a row. When selecting the Playback library on screen fails, the job
row shows the reason the screen gave, not only that it failed.

**Import the songs.** Configuration > Presentation > **Presenter Link** > choose the playlist and the section (the last one is the default; **End of Playlist** only for a playlist with no section) >
leave the songs you want selected (they are Playback's when Playback has given them, else the plan's Planning Center names) > **Import
songs to ProPresenter**. It imports songs, arrangements and keys into the playlist, at the end of the chosen section (names already in
ProPresenter go in as they are), and the playlist's contents are replaced with what the preview shows. If something is blocked it stops
and tells you; read it, then **Skip those and import the rest** or fix it and press the button again. Do it
before the service, not while a song plays and not while ProPresenter shows slides.

**"Check in ProPresenter".** When a section of Playback's arrangement fits more than one group of a song (a repeated Interlude, several blank
Count Off groups), StagePilot picks one and goes on, then lists the pick under the song. Open the song in ProPresenter and change that
section by hand if the pick is wrong.

**"Live on screen: clear it, then try again."** (ProPresenter's own sentence: *ProPresenter is showing something on screen. Clear it or wait, then press Try again.*) StagePilot does not click or type in ProPresenter
while slides, media, announcements, props or messages are on screen. Clear the output (a camera input does not count), then press **Try again**.

**"Open the Playback library in ProPresenter once, then press Try again."** ProPresenter loads a new song file only when it looks at its
library. In ProPresenter, click the library **Playback** in the left list once, then press **Try again** (it makes a new preview and imports the songs). Nothing was added to the
playlist, and the copies already made are reused.

**What the Link never does.** It never edits, renames or deletes a song or a playlist item; it never edits a file in `Songs`; it never
deletes a playlist; it never touches more than the `Playback` library folder, ProPresenter's own import into `Songs`, and **one** named
playlist (saved as a backup first, read back after); it never changes anything until you pressed Import songs to ProPresenter; never while a
song plays; never clicks or types in ProPresenter while it shows something on screen; it never shows or sends the helper's key; it never quits or restarts ProPresenter; and ProPresenter itself does not show the key
Playback plays a song in.

To look at all of this without ProPresenter, see `docs/preview-live-link.md` ("The ProPresenter Link").

## Following Playback

StagePilot can show a song's lyrics in ProPresenter while Playback plays the song: at each usable Playback lyric cue it triggers the
matching slide over ProPresenter's HTTP API. **Auto-Presenter is off until you turn it on.** It needs both the Presenter Link and
Playback's Library Link. It never sends MIDI to ProPresenter or writes anything in Playback. **If a song cannot be followed,
Auto-Presenter does not trigger its playlist item, show a slide or clear the screen.** The slide already on screen stays, and the
next song with usable cues follows normally. You can still run any song by hand. While it is off, StagePilot sends nothing to
ProPresenter for it. It only reads the songs, about once a minute, to show their slide changes on the dashboard's Song timeline.

### What is followed

Only a song that StagePilot put into the playlist itself (or finds there unchanged): its song file in the `Playback` library carries
the selected `Playback` arrangement that Presenter Link wrote, with repeated groups in playing order. A song that was edited since,
or whose arrangement is something else, is not followed and the screen says why.

### Where the timing comes from

**Playback's lyric cues are the only timing source.** In Playback choose, for the song, Edit, the "..." on the song, MIDI OUT,
Lyrics Bus, and the ProPresenter 1, 2 or 4 Line Template that matches the lines per slide of the song file, then Update. A cue
says the second it fires and the slide's number in the song file. Cues come a little before the lyric. At least three must be
placeable and the slide numbers must fit the file. When there are no usable cues, StagePilot says why and does not guess.

**A cue is placed by its slide and the arrangement's order, never by its time.** Playback sends a section's first slide up to a bar early
and MultiTracks' section map and its lyric cues are authored apart, so a section found by time is not reliable; the cue already names its
slide. ProPresenter's slide numbers count the slides of the SELECTED arrangement, so a chorus that is played twice has its slides twice.
StagePilot sorts the cues by time and walks the arrangement with a pointer (the entry of the last placed cue, first the start): a cue whose
slide the pointer's entry holds stays there; else it goes to the first later entry that holds it; else (a repeated lyric) to the nearest
entry that holds it; else no entry of the arrangement shows that slide (the lyrics of a section the arrangement cut, like an Intro) and
the cue is skipped and counted. Which play of a repeated group is meant never changes what the audience sees (the same group is the same
text). Time only says WHEN to show the slide.

**Which clock the cues use.** Playback writes the lyric cues when the template is chosen and maps them through the song's arrangement (its
cuts) only if that song is the loaded song at that moment. A list made while the song was not loaded is on the original recording's
clock (the last cue of one real song was at 533 s on an arrangement 514 s long); the same list made while loaded is on the arranged one.
An arrangement with nothing cut has one clock, and when the library gives the recording's range of EVERY section and each equals the range the section plays, that is proven: Playback stops at the end of the last section, so a cue at or after that end can never be reached. Those cues are left out and counted (`4 cues after the end of the arranged song were left out`; the real Holy: the arrangement ends at 309.2 s, the file's last Verse and Ending are cued at 314.7 to 336.2 s and are not in it), and the song is followed with the rest; fewer than 3 cues left is `too few`. The same holds after an opening Click when nothing else is cut. Where the ranges are not known, or the arrangement is cut, repeated or reordered, a cue past the end is not that proof and is handled as below (a cut or a repeat: the original clock; otherwise `cue after the song end` and the song is not followed). With cuts: a cue later than the arrangement's end that a section which IS played has there in the recording proves the original clock, and every time
is mapped through the arrangement's own pieces (a cue inside a cut within 4 s of the next kept start goes that same distance before it;
any other cue inside a cut is skipped). When no cue is past the end, the section names are compared with the slides' group names for
both readings and, when they do not say, the tail (the last cue against the end of the song); one reading is used only when it is
clearly better, otherwise the song is not followed and the status says `cannot tell which clock these cues use`. The status says what
was done: `Following by Playback cues (the cues were made while this song was not loaded in Playback: times repaired; 1 cue of a cut
section skipped)`.

**What changes when Playback loads the song.** Playback writes the cue times again at that moment: the cues of every section it plays move
to where that section plays now, and the cues of a section that is cut stay behind at their times in the recording. They then lie after the
end of the song or in the middle of another section, sometimes on the same second as one of its own cues. StagePilot leaves out a cue when
the recording has a section there that is not played AND the slide belongs to another section than the one playing at that time (after the
end of the song the first is enough). So the same slides come at the same times before and after loading. The first slide of a cut section,
which comes a little before it, is not shown at the end of the section before it either. When such cues stand among those of a section with
the same name and nothing tells them apart, the song is not followed (`cannot tell which clock these cues use`).

**A song that is under way is not dropped for its cues.** When Playback's cues are read again while the song plays, or is stopped somewhere
inside it, and the new list cannot be placed although the sections, the presentation and its slides are the same, the schedule that runs goes
on. A list that can be placed replaces it. Other sections, another file or changed slides stop it as before.

**A section that is played twice, or in another order.** When every section is as long as the piece of the recording it plays, both clocks
are looked at here too. On the recording's clock every play of a piece shows the piece's own cues, so a cue in a section that is played twice
is shown both times. The first slide of a section, which comes a little before it, is shown before every play of that section, and not at
the end of a section that something else follows in this arrangement. A list Playback made while the song was loaded is already on the played
clock and is never moved a second time; Playback gives the cues of a repeated section to one of its plays only (the last one, in the one real
list there is), so StagePilot shows them in the plays that have none as well. Which clock it is, is told by the first of these that is clear:
both readings show the same; a cue after the end of the song that a section explains; the section names; two plays of one section with
different slides (not the played clock), or cues no section plays (not the recording's); the tail. When none is clear, the song is not
followed and says `cannot tell which clock these cues use`. The same goes for a section that is longer than its piece (a loop), unless the
names say that the list fits as it is. In Playback, load the song and choose its Lyrics Bus template again: then the list is on the played
clock.

**Cues that belong to another arrangement.** Before a song is followed, the slides are held against the sections they come in. When more than a
quarter of them (and at least 3) belong to sections of another name, the list was made for another arrangement, for example in an older
setlist with a cut. The song is not followed and says `the cues do not fit this arrangement: their slides belong to other sections`. Choose the
Lyrics Bus template again with this setlist's song loaded. Numbers do not matter here (`Chorus 2` in a `Chorus` is right), nor do names that
mean the same (`Refrain` and `Chorus`; `Tag`, `Outro` and `Ending`).

**An opening Click and the clock.** Playback puts a click track in front of some songs: a section named `Click`, borrowed from the END
of the recording (Angels: the recording's 227.8 to 231.9 s played at 0 to 4.1 s). It is not part of the recording; it is time inserted
at the front, so every section after it plays that many seconds later than it sits in the recording (Count Off, which is the
recording's own start, is not inserted time). A list made while the song was not loaded is on the recording's clock, so its first cue
(the first slide is sent a little before the first lyric section) can lie inside the Click's seconds while it is really inside the
Count Off. StagePilot takes the Click off, reads the rest of the arrangement as above (cuts, then the section names, then the tail),
and puts the Click's length back on every time; a list that is already on the played clock stays as it is. The cue check of the Click
is made on the played clock, after that: a cue that really lies inside the Click still keeps the song out, a Click after the opening
still does, and so does a song whose clock cannot be told (`cannot tell which clock these cues use`). Without the song file (the
preview before anything is made) the names cannot be compared, so the preview refuses a Click only when it can prove a cue lies in it
(the list cannot be the recording's clock because that would put a cue past the end of the song); otherwise it lets the song in and
the Auto-Presenter verdict says whether it can be followed. When the library gives no recording times, the list is read as it is.
Because moving a list by a few seconds changes the section of only a few cues, the names are compared by the cues that fall in the
wrong section as well (a reading is refused when it has at least 3 of them and twice as many as the other).

### Extra slides in the song file

Playback numbers the slides of the song as it was when the Presenter Link wrote it. You may add slides in ProPresenter afterwards:
backgrounds, macro slides, a welcome text, before the song, inside it or in a group of their own. The Auto-Presenter still shows the right
lyric slide, and Play still shows slide #1, whatever it is now; after that nothing changes until the first lyric.

- **StagePilot remembers the song's own slides** when it adds the song: the id of every slide, its number of lines and a fingerprint of its
  words (never the words). Every other slide is an added one, wherever it is, whatever is on it and however many there are. The cues are
  numbered on the song's own slides only and then pointed at where those are in the file now.
- **A new group** may also be put into the arrangement, for example in front of the song, as long as the song's own groups play as before.
- **When ProPresenter gives slides new ids**, they are known by their words. A slide with a new id and corrected words is known by its place,
  unless an added slide with text in the same group leaves two readings.
- **A lyric slide you take out** is left out: the slide before it stays up, and the song says
  `(1 lyric slide is no longer in the song: the slide before stays up)`. When more than half are gone the song is not followed.
- **A lyric slide you double** is not shown twice: the one that was there first is the lyric. **A lyric slide you move** is shown when its words are sung, wherever it is
  now, also in another group the arrangement plays. **A slide you split in two** (or a group you reflow) is followed by its lines, see the next
  part.
- **A song added by an older StagePilot** has only the number of slides per group. Its slides are remembered the first time it is read with
  no group longer or shorter than it was. When it was changed before that, blank slides, anything in the blank first group and new groups
  are still told apart; a slide with text added among the lyrics, or a lyric slide taken out, is not. Then the song is not followed and says
  `Not available: the cues cannot be placed (slides were changed in ProPresenter and StagePilot cannot tell which are the lyrics)`. Move the
  added slides into the song's first group (the blank one before the lyrics) or delete them.
- **A song StagePilot finds in the playlist and never saw before** is read as it is. Up to 8 more slides than Playback numbers are matched to
  the file (also slides Playback's template never cues, like the last chorus lines of a long song): each number may sit up to that many
  slides further on, never earlier than the slide before it; the way that puts the most slides on slides with text wins, then the smallest
  shifts. When Playback's sections clearly say otherwise (an added slide with text makes the first cue of nearly every section land in the
  group before) they decide, and when they leave more than one way the song is refused with the words above.
- **Changes that are not saved.** Before a song is followed, the file is compared with what ProPresenter has open
  (`GET /v1/presentation/{uuid}`: every group once, in the file's order, with the text of each slide; no ids and no arrangement). Added, moved
  or deleted slides are followed as ProPresenter has them. A new group cannot be: ProPresenter does not say whether the arrangement plays it.
  The song then says `(the song was changed in ProPresenter and is not saved yet)`; save it. ProPresenter answers `404` to this for songs
  that were just added; for the song on screen StagePilot then reads `GET /v1/presentation/active`. When neither answers, the file counts.
- **Check.** A song with added or moved slides says `Following by Playback cues, aligned with extra slides (check the first slide of
  <section>)`. Look at that section's first slide the first time.
- **A file divided into slides a little differently than Playback's template** (a line cut in two, or two lines on one slide, in a few
  groups) moves every number after that place. When the rules above and the ones by lines below refuse a song, StagePilot shares the numbers
  out by group: Playback numbers the groups in the file's order, sends a group's first number when a section of that name begins and the
  others inside it, so the cue times say how many numbers each group has. In a group that differs, how long a cue stays up against how long
  the words are (or how long the same words stay up elsewhere in the song) says which slides it stands for, and a slide that starts with a
  small letter goes with the one before. A cue that stands for two slides shows the second at its share of the time. Slides with no words
  (blank, or only a note sign) have no number among lyric slides. The song says `Aligned by section (the file is divided into slides
  differently than Playback)`: look at it once in rehearsal, the place of a joined line is worked out, not known.
- **When the cue times do not fit the groups either** the song is not followed. It says `the song's slides are divided in another way than
  Playback's cues count them` (or one of the other reasons). Click it by hand; a new import from MultiTracks with Playback's lines per slide
  may divide it the same way.
- **Numbers no way of adding slides explains** say `Not available: the cues do not match the file (cues go to slide N, file has M cues)`, name
  the Playback template that fits the file, and the song is not followed. A 2 or 4 Line template against a 1 Line file is not one of these:
  see the next part.

The usual lines of text per slide that has text (the commonest count of line breaks plus one; 1, 2 or 4 are Playback's templates) is read
from the file. It is what the advice names: `In Playback open the song, Lyrics Bus, and choose the ProPresenter 2 Line Template`, and the same
template after a mismatch. A file whose slides have another number of lines says `a ProPresenter Line Template that matches the file`.

### Lines per slide

Playback's Lyrics Bus template counts 1, 2 or 4 lines per slide. The song file has as many lines on a slide as it was made with, and people
change them. StagePilot counts the lines of text on every slide of the file (a line break or a new paragraph starts a line; a blank or
background-only slide has none) and works out Playback's lines per slide from the cues themselves: for each template it checks how many of
the song's groups have exactly the number of slides that template makes of that many lines, and the template that fits clearly the most
groups is Playback's. When no template stands out the song is treated as before (numbers against the file's slides).

- **Same number of lines (the normal case).** Nothing changes: the rules above apply.
- **Different numbers** (for example Playback's 2 Line Template against a file of one-line slides, or a 4 Line Template against one-line
  slides): the song is no longer refused. Playback's slide 3 of a group shows lines 5 and 6 of that group, so StagePilot shows the slides of
  the file that hold those lines. When the file's slides are smaller than Playback's it shows each of them in turn, evenly spaced from
  Playback's cue to the next cue (or the end of the section); when they are bigger it shows the slide that holds the first line and does
  not show it again. Blank slides have no lines, so slides added to the file do not matter here either. A slide with 3 lines among
  2-line slides is followed the same way, by its lines.
- **Check.** Such a song says `Aligned by lines (Playback 2 per slide, the file 1 per slide)` and is still followed by cues, never blocked.
  The tip under it says that matching the template in Playback is still best (`choose the ProPresenter 1 Line Template`).
- **A series that is no whole number of lines (a real 4 Line series).** Playback's 4 Line cues for a song of one-line slides are not the
  file's slides divided by anything (a verse of 8 slides has 4 cues, a chorus 3, a bridge 2, each tag 1). When no template above fits,
  the cues are mapped section by section: Playback's slide `j` of a section that has `c` slides shows the file's slides `[j*m/c,
  (j+1)*m/c)` of the group's `m` text slides (in turn, evenly spaced up to the next cue). The song says
  `Aligned by section (the file is divided into slides differently than Playback)` and is followed by cues. This is the last try: it needs every section
  that has words to have cues, each section's slide numbers to follow one another, a repeated group to start at the same slide again,
  groups to follow each other in the file's order, no section to have more slides than the file's group, and no cue to stand for more
  than 4 file slides.
- **Refused only when it really does not fit**: no template can be told from the cues, or a group's slides fit no template (even with
  one slide more than its lines make). The song is not followed and says `Not available: the cues do not match the file (...)`.

The song row shows both numbers, the file's `lines_per_slide` and Playback's `playback_lines` (null while there are no cues or they do not
say), in the status below.

### What StagePilot does while the song plays

- **A song starts, and its first slide appears as it starts.** Playback's own Play command is the earliest sign there is (the same
  one the countdown timer and the lights act on); StagePilot does not wait for the next heartbeat, which can be a second late. Within
  one 100 ms step of that command the playlist item is shown (`GET /v1/playlist/{playlist}/{item}/trigger`, the song's first slide
  with the background that usually belongs to the song), the active presentation is read (`GET /v1/presentation/active`) to be sure it
  is the song's own, and the wanted slide is triggered (`GET /v1/presentation/active/{n}/trigger`). A song started in the middle (a seek
  and then Play) shows the item and then the wanted slide at once. The item is shown once per start: not again when the same song is
  paused and resumed or after a seek, again when the song is started again from the top, and for the next song of the service. A song
  that is only selected or loaded and stays stopped shows nothing; neither does a song that cannot be followed, a switch that is off
  or a link that is down. (Without Playback's fast transport setting, or when Playback moves on to the next song by itself, the first
  heartbeat is the first sign, as before.)
- **The wanted slide comes from the position, never from a heartbeat.** About ten times a second the position is compared with the
  song's schedule: the last slide due at the position plus the offset. The position is the last thing Playback told us (a heartbeat,
  or a Play or seek command that came after it) taken at the moment it was received, moved on by the time since while the song plays.
  So a slide never waits for the next heartbeat, and a seek on Playback (which carries its new position) is followed in the next step.
  A section jump or loop carries no position: it is followed by the next heartbeat (at most about a second). A heartbeat that was
  already on its way when a command came (it still shows the old play state or place, and arrives within 1.5 s of the command) is
  ignored; the next one is believed. The only unknown is how long a heartbeat was on its way (a few milliseconds on a LAN); the rig
  measured Playback's clock against the wall clock at rate 1.0001 with a residual of 7 ms, so there is no drift to correct. Seeks and
  section loops are therefore followed by themselves, unlike the countdown timer, which ignores loops.
- **Pause, stop and the end of the song** trigger nothing: the slide stays. On resume the wanted slide is shown if it is another one.
- **Scrubbing while paused** is followed: when the position was moved by more than a second and rests for 0.3 seconds, the slide of the new
  place is shown (the first slide after a rewind to the top). A drag shows only the slide where it ends. This is only for a song that was
  playing, and only while its own slide is still on screen: when a person clicked another slide or opened something else, a scrub changes
  nothing, and neither does it for a song that is only loaded. After the song's last slide, going back to the top changes nothing. (While a
  song plays, Playback itself ignores a drag; a double tap on a section and a loop are followed, see above.)
- **The right song must be on screen.** If another presentation is active when a hold ends, the playlist item is shown again,
  at most once every 2 seconds. ProPresenter answers the item trigger first and switches about 100 ms later, so after the trigger the
  active presentation is asked every 50 ms for up to 0.6 s before the trigger counts as failed; an item that turns up on screen after
  that is never triggered again (it would restart its first slide and background).
- **A click in ProPresenter holds the song.** After every trigger StagePilot remembers the slide it expects and reads ProPresenter's current
  slide about four times a second (`GET /v1/presentation/slide_index`), and once more right before it changes a slide. When it is another
  slide or another presentation more than 0.6 seconds after ProPresenter answered StagePilot's own trigger, a person clicked: the status says "Paused: someone changed the slide in ProPresenter" and nothing
  more is triggered for that song until its schedule moves into another section (a seek or loop that stays in the same section does not end
  it), when the song's slide for that moment is shown again. A new song, or turning the switch off and on, also ends it. Before the song's
  first lyric cue a changed slide holds only until that cue: a macro slide or a timed background in front of the lyrics changes the slide
  by itself, and StagePilot cannot tell that from a click.
- **Failures.** A trigger that fails is tried again no sooner than a second later. The first failure and then one a minute are written to the
  log. After five failed triggers in a row following is paused ("Paused: ProPresenter did not take 5 slide changes in a row ...") until the
  next song, a new start of the same song or the **Try again** button (`POST /api/v1/propresenter-follow/try-again`). It never retries
  in a tight loop. A trigger that got `403` is asked again 3 seconds later, only while the switch is on and it is still the same start of
  the same song and the same cue. Once the switch is off nothing more is shown, also when ProPresenter was slow to answer. When the failed
  trigger is the song's item and every try answered `403`, the pause names the song instead: "Paused: ProPresenter would not show Oh My
  Soul. In ProPresenter click the song once in the playlist, or restart ProPresenter, then press Try again." (status code `not_shown`).
- **Flips are logged.** When the presentation on screen after the item trigger is not the song's (it never became the song's within the
  wait), a `warn` line `presenter_follow_presentation_not_the_one_asked` gives the song, the uuid and name asked for, the uuid and name
  found, the milliseconds since the trigger and every presentation seen on the way (`seen`). When the poll finds a presentation that is
  not the one StagePilot last triggered, an `info` line `presenter_follow_presentation_changed_by_someone_else` gives both UUIDs and
  names, the slide, and the milliseconds since StagePilot's last trigger: once per change, at most five lines in ten seconds. They
  change nothing about what the follower does.
- **The numbers for the rig.** Every trigger is written down (the last 20 are in the status as `recent_triggers`): how late it left
  against the moment it was due, how long ProPresenter took to answer, and how long after it the status poll first saw the slide on
  screen. Together they split the delay between a slide's cue and the slide on the output into StagePilot, the beat of Playback's cues and
  ProPresenter itself. Each also goes into the log as one `presenter_follow_trigger` line at DEBUG level (never in the default log).
  While a trigger waits to be seen, ProPresenter's slide is read every 100 ms instead of every 250 ms.
- **The cost of following is small.** The 100 ms step and the reader never copy the settings or the service plan: what they need (the
  switch, the offset, ProPresenter's address) is copied once and again only after a save, and the plan is read where it lies. A
  `settings.json` of 49 MB (every song's lighting data) no longer costs a core while the switch is on.
- **Nothing here waits for anything else.** Following runs in two tasks of its own (one that follows every 100 ms and one that reads
  ProPresenter's playlist and song files), so a slow ProPresenter can delay a slide but never the countdown timer, the lights or the screen.

### Settings

`propresenter.presenter_follow` in `settings.json` (an older file without it reads as off; it is left out of the saved file while it holds the
defaults, so an older StagePilot never meets it):

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `false` | The master switch. |
| `offset_ms` | `0` | From -2000 to 2000. Positive shows every slide earlier. Tune it on the rig: Playback's cues come about half a second to a second before the lyric. |
| `lyric_lines_per_slide` | Off | `0` for Off, or `1`, `2`, `4`. A missing value preserves the old import-only switch if it was on. |

It is saved with the other settings (`PUT /api/v1/settings`), behind the same PIN and origin rules as every other write route, so a remote
viewer cannot change it. A save that leaves the key out keeps what was set. The binding of each song (below) is saved beside the settings
file as `presenter-follow-bindings.json` (ids, file names, group names, line counts and fingerprints of slides; nothing secret, no words of
a song). What **Reimport song** learned is in the same file.

### Where a song lives in ProPresenter (the binding)

A plan song is tied, by its MultiTracks number, to a playlist, the item in it, its presentation, the song file in the `Playback` library and a
fingerprint of its arrangement: the ordered ids of the groups the `Playback` arrangement plays (and `Playback` being the selected
arrangement). Slides added to or taken out of a group, or a group that was added, do not change it, and the slide map is read from the file
as it is now every time. The binding also holds the song's own slides (see "Extra slides in the song file"). They are kept when the same
song is found or added again; a file that was changed is never taken for the original.

1. **Remembered** when the Presenter Link adds the song to a playlist (or finds it there already).
2. **Found on demand** in ProPresenter's ACTIVE playlist (the one last triggered): the item whose file in the `Playback` library carries that
   MultiTracks number and has the `Playback` arrangement selected. The files are read through the Presenter Link's host, directly or through
   the helper.

The fingerprint must equal what the file holds now, added groups left out. Otherwise (another order, another length) the song
is "Arrangement was changed in ProPresenter" and is not followed.
The songs are worked out again when the plan, the ProPresenter settings or a binding change, when the switch is turned on, and every 15
seconds while no song plays (never while one plays). One song at a time is looked at more often, its file and what ProPresenter has open
of it: the song that comes next every 5 seconds (the loaded one while nothing plays, the one after it while a song plays), and any song
once more within half a second of its start. That is done beside the following, so the first slide never waits for it.

### Reimport song

Playback numbers the slides of one of MultiTracks' own versions of a song (1, 2 or 4 lines per slide). When the song in ProPresenter was
imported with other lines, the numbers mean other slides, and which lines that version puts together is not regular: a verse of eight
lines may be 2, 1, 2, 1, 2. The rules above work out many songs; for the others the version itself says it. **Reimport song** imports it
once and uses it only as a **key**: which slides of your song one number stands for. Your song, its slides, its arrangement, the playlist, the
lyric line choice and Playback's template stay exactly as they are, and nothing is shown or cleared.

- **When it is offered** (`reimport.offered`; the server decides): the song has a MultiTracks number, its file was read, and the cues were
  refused as `cues_do_not_match`, or as `cues_unusable` because they are divided otherwise, land in other sections or in none. Also when the clock of the cues is
  unknown or a cue lies after the end, if Playback gave the times of the original recording: that clock was judged by the slides the numbers were
  taken for. Not for a song without cues, with too few, with a time that cannot be read or a Click inside the song; not for one with unsaved or unclear changes,
  another arrangement or other sections; not while a link is missing or the switch is off; and not for a song that is followed.
- **What is imported.** How many slides the cues count and how many lines the song has say which lines per slide is likely; that one comes first. The
  version the file already is, one that would cut a slide of your song in two and one that cannot have that many slides are left out. Each is
  imported at most once. When the import dialog does not offer that many lines, the next one is tried. A key file that is in the Songs library already is
  read first, and then nothing is imported.
- **When it is a key.** Its numbers must fit the cues by the ordinary rules, more strictly: a number is its slide and nothing else. And every group must
  have exactly the words of your song's own slides, in order, so that each number stands for one or more whole slides. Capitals and punctuation do not count.
  Slides you added are left out, as always. With any other difference it is no key, and the row says so.
- **Times.** The first slide of a number comes on its cue. The next ones come where their words are sung: at the pace of the words between the cues,
  never slower than is usual in that part of the song (from three cues on; at most 1.5 times the song's own). So a cue that stays up through an instrumental part does not hold the second
  line back. It is an estimate: check those lines once in rehearsal.
- **It is learned once.** The key (fingerprints, no words) is kept in `presenter-follow-bindings.json` by MultiTracks number. It serves later copies and other arrangements of the
  song, after a restart and in later weeks. The ordinary rules always come first; the key is asked only when they refuse, and it is not used when the cues
  or the words do not fit it any more. Then the button is back.
- **The imported file** is named `Song (StagePilot key, 2 lines)`. StagePilot deletes nothing, so it stays in the Songs library, and the result says once that you
  can delete it. No import, song choice or Live mode ever takes a file with that mark as a song. Do not rename it to a normal song name.
- **Guards.** Those of any import: no song is playing, the screen of the ProPresenter computer is unlocked and ProPresenter shows nothing, and one job at a time.
  It takes 30 to 60 seconds for each version. Live mode never does this by itself, and an AI app cannot.

`POST /api/v1/propresenter-follow/reimport` `{song: "<key>"}` starts it for a song of the status and answers `202` with the status. It answers `404 unknown_song`, or `409` with
`not_offered`, `busy`, `song_playing` or `screen` and the reason in words. `reimport.text` is `Getting the song from MultiTracks` while it runs, then how
it ended.

### The status

`GET /api/v1/propresenter-follow/status` answers, whatever the switch says:

```
{enabled, offset_ms, state, message, song: {key, title} | null, section: {index, name} | null, slide, hold_reason, can_try_again,
 lyric_lines: {lines, legacy_import_only, running, message, songs: [{id, title, state, text}]},
 songs: [{key, title, following: "cues" | null, code, text, advice, lines_per_slide, playback_lines, template,
          reimport: {offered, running, text}}],
 summary: {followable, total, not_available: [{key, title, code, text, advice}]},
 recent_triggers: [{seq, song, kind: "item" | "slide", why: "play" | "cue" | "catch_up", slide, ok, late_ms, answer_ms, seen_ms}]}
```

`state` is `off`, `idle` (nothing to follow), `ready` (the song is loaded and not playing, or was shown and Playback is stopped or paused:
`Ready: waiting for Playback to play the song`; the summary never says `Following` then), `following` (the song plays), `held` (a click holds
it), `paused` (failures) or `not_followed`.

`recent_triggers` holds the last 20 triggers, oldest first, numbers in milliseconds with one decimal. `late_ms` is how late the trigger left
against its moment on Playback's clock: for a slide the position (with the offset) minus the time of its cue when the request was sent, for
the item the time since StagePilot learned that the song plays (`null` for the slide before the first cue). `why` is `play` (the item),
`cue` (the position reached the cue) or `catch_up` (the position jumped: a seek, a loop, a song started in the middle; `late_ms` then says
how far past the cue it was). `answer_ms` is how long ProPresenter took to answer the trigger; `seen_ms` how long after the trigger the status
poll first saw that slide on screen (`null` until it did, or when it never did within 5 seconds, or when the next trigger came first). `slide` is ProPresenter's number of the slide StagePilot last showed. It is **not** part of `/api/v1/health`: no
state of following changes the header's Ready or Check-system verdict.

`lines_per_slide` is the usual number of text lines of a slide in the song's file and `template` the Playback Lyrics Bus template that
fits it (`ProPresenter 1 Line Template`, 2 or 4), both `null` until the file has been read or when it has no text slide.
`playback_lines` is the lines per slide of the template Playback used (1, 2 or 4), read from the song's cues; `null` when the song has no
cues or they do not say.

`summary` counts the same verdicts as `songs` and lists the unavailable songs in plan order with their reason and advice.
The import preview and the finished report also show `auto_presenter: {works, code, text, advice}` per song. The preview
checks the actual arrangement that would be copied. If ProPresenter does not have the source file yet, the preview cannot
promise that its slides match; the report checks the copy once it exists. This advice does not block importing the lyrics.

Each plan song says, in the words of the screen:

| `code` | `text` |
|---|---|
| `cues` | Following by Playback cues |
| `cues_aligned` | Following by Playback cues, aligned with extra slides (check the first slide of Intro) |
| `cues_by_lines` | Aligned by lines (Playback 2 per slide, the file 1 per slide) (followed by cues; `advice`: Matching the template is still best: in Playback choose a ProPresenter 1 Line Template for this song) |
| `cues_by_section` | Aligned by section (the file is divided into slides differently than Playback) (followed by cues; `advice`: Matching the template is still best: in Playback choose a ProPresenter 1 Line Template for this song) |
| `cues_by_key` | Following by Playback cues; some lines are timed by their words, check them once in rehearsal (see "Reimport song") |
| `cues_skipping` | Following by Playback cues (4 cues of a cut section skipped) (followed by cues; also after the base words of an aligned song) |
| `cues_skipping` | Following by Playback cues (4 cues after the end of the arranged song were left out) (the same code; the cues were beyond the end of an arrangement that is not cut, so Playback never gets there) |
| `cues_repaired` | Following by Playback cues (the cues were made while this song was not loaded in Playback: times repaired; 1 cue of a cut section skipped) (followed by cues) |
| `no_cues` | Not available: Playback has no lyric cues for this song (`advice`: In Playback open the song, Lyrics Bus, and choose {template}. If Playback only offers "Request Production Cues", MultiTracks has not made cues for this song yet.) |
| `too_few_cues` | Not available: only N lyric cues (at least 3 are needed) (`advice`: In Playback choose {template} for this song) |
| `cues_do_not_match` | Not available: the cues do not match the file (cues go to slide N, file has M cues) (`advice`: In Playback choose {template} for this song) |
| `cues_unusable` | Not available: the cues cannot be placed (reason, e.g. cannot tell which clock these cues use) (`advice`: Open the song in Playback and check its Lyrics Bus cues) |
| `arrangement_changed` | Arrangement was changed in ProPresenter |
| `old_copy_open` | Not available: ProPresenter still plays an older copy of this song that it has in memory (the playlist item states another presentation uuid than the song's file has; `advice`: restart ProPresenter; if it stays, take the song out of the playlist and add it again). An item that states no uuid, another letter case, and a file whose uuid a second file has too are followed as before |
| `not_in_playlist` | Not in the ProPresenter playlist |
| `checked_after_import` | Checked after the import (import preview only: the song is not in ProPresenter yet, so its copy and its verdict exist after the add; the preview line reads `Auto-Presenter: checked after the song is imported`) |
| `link_not_ready` | ProPresenter Link not ready |
| `switch_off` | Switch is off |
| `not_in_playback` | Not in Playback's setlist |
| `sections_changed` | The song's sections changed in Playback since it was added to ProPresenter | (only when the cues do not fit the copy and the copy has neither one arrangement entry per section nor the number of entries that the same rule makes for Playback's sections today; a copy made from the cues has fewer entries than Playback has sections by design, and a cue after the end, an unknown clock, a Click problem, too few cues or no cues is told as itself under `cues_unusable`, `too_few_cues` or `no_cues`) |
| `no_sections` | Playback has not given this song's sections yet |
| `library_not_ready` | Playback's Library Link not ready |
| `not_shown` | ProPresenter would not show Oh My Soul (it answered 403) (`advice`: In ProPresenter click the song once in the playlist, or restart ProPresenter, then press Try again.) |

`not_shown` replaces the verdict above while ProPresenter answers `403` to the song's item trigger after every try (the same three tries,
3 s apart, as ever); the song is still followed the way the verdict said, and the next song is never held back by it. It is cleared the
next time the song's item is shown.

Three more codes replace the verdict of a song an import has just put in the playlist and that ProPresenter cannot show yet (see "Songs an
import leaves for later"); every other song keeps its words:

| Code | Words |
| --- | --- |
| `not_opened` | Not available yet: ProPresenter has not opened Oh My Soul. Click it once in the ProPresenter playlist |
| `not_authorized` | ProPresenter has not authorized Oh My Soul with MultiTracks yet. Press Retry in ProPresenter, then load the song again. |
| `licence_question` | ProPresenter asks about the MultiTracks licence of Oh My Soul. Answer it in ProPresenter; StagePilot presses nothing there. |

### The window

Configuration → Presentation holds the **Auto-Presenter** as a card of its own, under the **Presenter Link** card and the **VerseVision** card, just above the Save bar, and in the same style (a rail and a soft wash in the Presentation orange, the title in bold with one line under it, a chevron, a rule under the header). The card is always drawn, even when you cannot use it yet.

- **The switch** sits on the card's header row, not inside the card. Off until you turn it on; it is saved with the other settings (`propresenter.presenter_follow.enabled`) and turned off the same way. The window reads the switch before it writes, so what you set elsewhere is never put back to an older value.
- **One summary line** under the title, always a mark and words, never a colour alone: `Off`; `Following: Chorus, slide 3` (the section Playback is in, and ProPresenter's slide counted the way ProPresenter's window counts, from 1: its Count Off is slide 1); `Ready: ...` while a song is loaded and not playing; `Paused: someone changed the slide in ProPresenter` (a click in ProPresenter holds the song until the next section; there is nothing to press); `Paused: ProPresenter did not take 5 slide changes in a row` (the whole sentence, with the reason, is inside the card); `Not following: ...` with the reason when the song that plays cannot be followed; `Needs the Playback Library Link` while it is locked (below). It is the first thing a screen reader hears too.
- **Fold.** The card opens and closes like the Presenter Link and remembers what you chose on this computer. With the switch off it starts folded. It opens by itself when it needs you (paused by failures, a song that cannot be followed, a switch that is on but locked) until you close it; a click in ProPresenter, which only holds one song, does not open it.
- **Locked, not hidden.** The Auto-Presenter can be turned on only when **both** links work: the **Presenter Link** is ready, and Playback's **Library Link** is connected and answers with current data (not an old copy). Otherwise the switch cannot be pressed, everything inside is greyed and ONE reason says which link to set up and where: `Needs the Playback Library Link` (Configuration → Playback, Library Link setup), `Needs the Presenter Link` (Configuration → Presentation, Presenter Link setup), `Needs current data from the Playback Library Link` (the Library Link answers but has not lately), or both named in one line. A switch that was saved as on and then locked says `Waiting for the Playback Library Link` (or the Presenter Link): nothing on the card says it is following, no song row claims it, and the switch can still be turned off. It follows again by itself when the link is back.
- **The songs.** With the switch on and both links ready, a quiet line above the rows says `Auto-Presenter will follow N of M songs.`
  or `Auto-Presenter cannot follow any of these songs yet.` If none can be followed, the state line shows the first reason while
  waiting for Playback; the switch still works. Each matched or hand-paired song has one chip with a mark and the verdict's words:
  `✓` for Playback cues, `!` for a cue check or a song that cannot be followed. Advice appears below its chip, naming the Lyrics
  Bus template when it applies. While locked, rows show only their cover and title; the card says which link is missing once.
  An unpaired plan song is named in the quiet sentence below the list instead of getting a row. The Presenter Link's import preview
  and finished report use a quiet line, not another chip: `Auto-Presenter: will follow this song` or `Auto-Presenter: not available.`
  with the reason and any advice. You can still add a song without usable cues and run its lyrics by hand.
- **Try again** appears only when following is paused by failures (`POST /api/v1/propresenter-follow/try-again`). It is the only button above the songs.
- **Reimport song** appears under the chip of a song whose cues do not fit its slides, when another import can tell what they mean (see "Reimport song"). While it runs and when it has ended one line under the chip says how it goes, also after the page was loaded again.
- **Timing** (folded). One small number box, **Offset (ms)**, from -2000 to 2000, saved when you leave the box or press Enter (`propresenter.presenter_follow.offset_ms`). Positive shows every slide earlier. Leave it at 0 until it has been tuned on the rig.

While the Presentation panel is open the window reads the status every 2 seconds with the switch on, and every 30 seconds with it off; with the panel closed it reads nothing. The switch and the offset are changed only by someone allowed to change the configuration.

### What has not been tried on the real rig

Everything above was tested against fakes (a fake ProPresenter that numbers slides like the real one, and the recorded numbers of one real
song). Still to measure with a real ProPresenter and Playback: how far Playback's cues come before the lyric (the offset to set), the
repaired clock of a song that was not loaded when its template was chosen, ProPresenter's own answers to `/v1/presentation/active` and `/v1/presentation/slide_index`
while a song is shown, how long a trigger takes, that `/trigger` really follows the selected arrangement for a repeated group in a Presenter
Link copy, how it behaves with a real operator clicking, and that the real screen stays unchanged when a song without usable cues starts.

Reimport song: the import of a second version with a name of its own through the real dialog, that ProPresenter's playlist and output stay as they are during it, and
how the timed lines feel in a room. The mapping was checked offline on the files of one real song: every step showed the words of the version with that number.

Slides added to a song: that ProPresenter keeps the id of every slide when a song is edited and saved there (a save it made by itself kept
them, only in capitals; when it does not, the words are used), how soon it writes an edit to the file, and that its API shows an edit
that is not saved. The API's groups, slide counts and texts were compared with the song files for five saved answers of ProPresenter
19.0.1 (306 slides) and were all the same, for slides with one text box.

Loaded songs and reused names: how Playback moves the cues was read from three real songs; other kinds of cuts are tested with made-up ones.
That a name which was never used always plays the new file, that a restart clears the old one, and what ProPresenter states for an item it
has not opened or for a file duplicated in Finder still has to be seen on the real rig.

The authorize message: how the sentence, `Retry` and `Continue` stand in ProPresenter's accessibility tree is not known (the names are in one
place, `AUTHORIZE_NAMES` in `link/screen.rs`), nor how soon the panel comes after the click that loads a song. When it is not as expected,
nothing is pressed and the song has the warning.

## VerseVision

The **VerseVision** button under the settings of the Presentation panel opens VerseVision, which builds verse slides in ProPresenter from a pastor's notes, on the same address and behind the same PIN as the dashboard. It uses this connection (host and port) and works on the computer StagePilot runs on. See [versevision.md](versevision.md).

## Timer sequence

For `song.started` and `song.restarted`, StagePilot performs:

1. Stop
2. Set countdown duration
3. Reset
4. Start

`timer.stop_requested` stops the real ProPresenter timer while retaining its
configured duration. **Reset Position** performs a full reset sequence:

1. Stop
2. Set countdown duration to `0:00`
3. Reset

**When the song ends.** The countdown ends at the start of the last measure, and Playback stops a little later. With **Keep the countdown
running after a song ends** on (Configuration > Presentation, the default), ProPresenter's countdown then goes on past zero until the next
one starts, somebody presses **Stop timer**, or the plan of another day is loaded. StagePilot notes that the song is over (`song_over` in the
timer state, the event `timer.song_over`): the dashboard shows the song as ended, the lights end the song, and what waits for a song to end
(an import, Live mode, a plan change, the lengths) no longer waits. With the switch off the countdown stops as before. A pause before zero
stops it in both cases. The choice is saved at once (`PUT /api/v1/propresenter/countdown`) and ProPresenter is not asked anything for it.

The dashboard records the start immediately before the ProPresenter start
request and advances the displayed remaining time on the first fractional
second. This keeps StagePilot's main countdown aligned with ProPresenter rather
than displaying the previous whole second for nearly one extra second.

## Recovery

StagePilot periodically probes ProPresenter. If ProPresenter is offline at startup or restarts later, the plugin retries with capped exponential backoff. Timer identities are rediscovered by visible name, and failed timer operations clear the cached timer before one immediate retry.

## macOS diagnostic log

Packaged macOS builds save backend diagnostics here:

`~/Library/Logs/org.stagepilot.desktop/stagepilot-backend.log`

In Finder, choose **Go → Go to Folder**, paste that path, and press Return. Fully quit and reopen StagePilot before reproducing a problem so the latest session appears at the end of the file. Review the file before sharing it; it should not contain saved secrets, but service and timer names may appear.

The dashboard distinguishes:

- API unreachable
- API connected but configured timer missing
- Timer found and ready
- Timer command failure
