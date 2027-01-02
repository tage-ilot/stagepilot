# Playback API input

Playback API is the default input for new installations and for settings migrated
from schema 1/unversioned files to schema 2. Native and network MIDI remain the
unchanged alternative (`integration_modes.midi_source = "real"`). Their saved
port, transport, channel, note, mappings, debounce and private IPC values survive
migration. Select `simulated` explicitly to use neither live input.

## Connection and safety

Enable Playback's remote connections. StagePilot negotiates `pr-protocol` on
`ws://HOST:8080/` and reports connected only after a valid heartbeat. With no
manual host it checks `127.0.0.1` first, then attached IPv4 /24s (or smaller
attached networks) when `auto_scan` is enabled. A manual host, for example
`192.0.2.10`, exclusively overrides both local and LAN discovery. Port defaults
to 8080. Address discovery validates the handshake and heartbeat and sends no
Playback application commands.

When Playback is not reachable StagePilot reconnects by itself (Remote Connections
turned off and on, a network drop, or a Playback restart). It re-probes the manual
host, else the last known good address, else loopback, once a second with a
one-second timeout: one cheap probe, no backoff. The full network scan is separate
and rare: only when auto-scan is on and no address is saved, and at most once every
45 seconds (probe timeout 3 seconds). A manual host is exclusive: it is probed alone,
never falls back to scanning, and never to MIDI. Reconnecting does not change the
saved address or the saved song order. Five seconds without a valid heartbeat
disconnects even when other messages arrive. Failure
status includes `Playback unavailable; remote connections may be off`. Playback
may disable remote connections when it restarts; re-enable them in Playback.
Find closes the old listener and starts a fresh address search; it does not
change the saved manual override. Disable/source switching and shutdown close
the old transport, wait for its bounded thread work, and discard old queued
observations before starting the next input. MIDI callbacks retain their existing
connection-generation guards. In Playback API mode MIDI is never started:
there is no automatic MIDI fallback and the saved MIDI settings are left untouched.
Explicit `real` mode runs MIDI only; `simulated` runs neither live input.

### One Playback connection and one action owner

The connection follows the selected Connection method and never switches by
itself. In Playback API mode it is connected only while the WebSocket is up and a
valid heartbeat is less than five seconds old; when Playback drops, the status
reads "Disconnected. Looking for Playback…" (never a MIDI message) until the API
reconnects. In MIDI mode MIDI owns and API events are not started. There is no
automatic MIDI fallback and no "Connected through MIDI (backup)" state; the status
projection still checks heartbeat expiry every 50 ms even without incoming events.

In API mode every MIDI action (including simulated MIDI) is ignored with
`ignored: MIDI is not the selected connection method`. Song-order validity never
changes ownership: healthy API with stale/unknown order remains connected and sole
owner, blocks starts/restarts, and allows API pause/stop outside discovery. Resume and seek need a valid order
mapped to StagePilot's current song; otherwise they stay monitor-only.
Discovery suppresses both inputs until exit. Queued work rechecks current ownership
and ownership generations.

A two-second cross-source dedupe window suppresses the same position start or
restart, or timer-stop action across ownership changes. A legacy unpositioned
`start_next` arriving after another source's start is also deduplicated in that
window. Different explicit positions and same-source repeats retain their
existing behavior. Rejected actions do not reserve a successful-action key.

## Discover Song Order: the sole control exception

Opaque song IDs do not encode position. StagePilot never sorts IDs or matches
them to plan titles. A scan is the only way to get the exact order and measured
lengths: run Discover Song Order while Playback is stopped, after confirming
that the complete Playback setlist order matches the StagePilot plan order.
Number N is the discovered list index plus one (the existing MIDI position path).
A scan finishes (or cleans up after itself) even if the browser that started it goes away.

In the Playback panel the scan is the ONE song-scan button in the header row of the **Song order** section. It names the
best scan available: **Scan Playback Library** whenever the Library Link is usable (ready or outdated, current data; it reads
the Library Link, see "Playback library"), with or without a line saying why its order is not used; **Scan Playback API** only when
the Library Link is not usable (not connected, stale, no helper) (this stepping scan; its confirmation dialog is titled
"Scan Playback API?", and the activity list marks events as "while scanning Playback songs"). The button is always drawn; when no
scan can run it is greyed out and not pressable, with the reason as its tooltip and as screen-reader text: `Connect to the Playback
API first.`, `Stop Playback to scan songs.` (the API scan) or `A scan is running.`. The section can be folded with its chevron; the choice is remembered on this device and the section
starts expanded. A folded section still shows a one-line summary ("Order from a scan (6 songs)", "Order from the Library Link (6 songs)",
"Order saved (6 songs)", "Needs a new scan", "No order yet") and the scan button. While the order is being learned the
summary is a neutral chip, "Learning order (2 of 6)". The body says each fact once and carries no explanation; the
sentences that used to sit there are here:

- **What a scan does.** A scan always replaces the learned order. "Scan Playback API" steps through the songs in Playback once
  to read their lengths, then returns to the song that was selected; Playback must stay stopped and nothing is played (the
  confirmation dialog says this, and it stays). "Scan Playback Library" reads the order from the Library Link instead: Playback
  is not touched and can keep playing, and the button reads it again whenever it is pressed.
- **The song arrangement ledger.** Songs always stay in order: a song you paired by hand goes with the song you picked, and for the
  songs you did not decide the plan's Nth song is started by Playback's Nth song once the skipped and the paired songs are set aside. The ledger never changes places and never writes to Playback; the one thing that reorders is the switch **Also put the plan in Playback's order** in the **Update Services?** window (below), which puts the Planning Center plan in Playback's order and nothing else. When the plan and
  Playback list some songs in a different order, the pair is stamped **Check order**: turn on Skip for a song that is only on
  one side, or change the order in Playback or Planning Center. Titles are compared by their words; a pair that is only alike is
  marked for you to check. Lengths are where Playback's countdown ends (the start of its last measure).
- **Before a scan.** Without a scan of this setlist the ledger is only a comparison: scan the Playback songs once to turn on
  Skip and to see which Playback song will start each timer.
- **Which setlist.** With no choice the ledger uses the Playback setlist on the plan's date; "Chosen by you" says when a person
  picked another one.
- **Order differences under the song chips.** The Playback config's song chips no longer write "X is song 1 in the plan but song 2
  in Playback." under them; the ledger's **Check order** stamp and the row's own note say it, and the header pill still counts it
  in "Playback library: N things to check".

### Scan again in the hour before the service

Timings are often changed at the last minute, and a fresh scan also corrects a song order StagePilot only learned, so
scan Playback again **within the hour before the service**. Nothing starts a scan for you and a scan writes nothing to
Planning Center by itself. To remind the operator the dashboard's header status pill lists **Scan Playback again**
(a warning row; the pill reads it when nothing else is wrong) when all of this is true: Playback is the connected
source and is not playing or scanning; a Planning Center plan is loaded; the next service start on it (its
`service_times`, read on the plan's date in the saved time zone) is less than 60 minutes away; the last completed
scan (`captured_at` of the Playback status) is older than the start of that hour; and **the plan is not going**.

The reminder stays quiet while the loaded plan is going. Two different things count, and a sound check is not the
service:

- **A service in progress.** From a service's start time until the plan's last song has ended, including the time
  between songs (a sermon between two songs stays quiet). A run of songs that was still playing when the start passed
  counts as part of the service from the start on, so there is no gap.
- **A run-through that is not part of a service in progress** (a sound check or rehearsal whose songs stopped before the
  next service start, before the first service or between two services). It counts as going only while a song is
  playing and for **5 minutes** after the last song activity (the timer stopped, or the countdown reached 0:00). After
  5 minutes with no song the run is over and the reminder returns if it is due and no scan has completed since; a song
  played later starts a new run. A run-through that plays the plan's last song to its end is over as soon as that song
  has ended (no 5-minute wait). So one or two songs at 40 minutes before the service hide the reminder only while they
  play and for 5 minutes after, not for the rest of the hour.

The dashboard reads the end of a service from the last song's own countdown: the song is the plan's last one, it has a
length, and its countdown has reached 0:00 (or the timer stopped with nothing left). A song paused part-way is not the
end. When the app cannot tell (the last song has no length, or no song has played since the service began) it uses an
estimate: the service start plus the sum of the song lengths plus 30 minutes. In every case a service stops counting as
going 3 hours after its start (or after the first song of the run that was playing at the start), so the reminder can
never stay hidden for good. If the operator skips the last song of a real service the end is never seen and the service
is counted as going until that 3-hour limit. After the plan is over the rule is the plain one again: a later service of
the same plan that is still ahead, with Playback not scanned since the hour before it began, brings the reminder back
(that is the moment to scan between two services).

What the dashboard remembers (while the page is open, from the state it already receives; no API change): when the
first song of the run was started, when the last song ended, and the time of the last song activity.

Any number of services work the same way. The start times are sorted and repeated times count once; the reminder is
always about the next start that has not happened yet, whether the services are an hour apart, closer than that, or
overlap the song time (a start that passes while the plan is going simply needs no reminder). One service a Sunday: the
reminder shows in the hour before it, is quiet from the start to the last song, and is not shown again.

The row goes away by itself when a scan completes, when the service start time passes, or when the plan starts going.
A scan that is out of date for another reason (the setlist or the plan changed) keeps its own notice, and this row
is not added next to it. It is worked out in the dashboard from the status it already has; the API did not change.

### Learned order (provisional, before a scan)

With **Learn the order as songs play** on (the default; `playback_api.learn_order`),
StagePilot may pair a Playback song with a plan position while no valid scanned
order exists. The Playback panel shows this as a neutral chip "Learning order (N of M)" in the
Song order header; a scanned order reads "Order from a scan (N songs)"; with neither it reads
"No order yet". (The dashboard's Playback card still says "Learning the order as songs play (N of M placed)".)
A scan always replaces the learned order.

When a song starts, the first matching rule applies:

1. A song already bound to a plan position keeps that position (starting it
   again is a restart).
2. An auto-advance from a bound song takes the next plan position.
3. Otherwise the song takes the plan's Up next position, if that position is not
   bound to another song. Set Up next (Previous/Next) before pressing play.
4. Otherwise it is not placed: the panel says so and nothing is started.

A new binding is tentative until the song has played for 10 s of heartbeat time.
Stopping, pausing or starting another song before that releases it and puts Up
next back, so accidental plays do not consume plan slots. Learned bindings reset
when the Playback setlist id or version changes, when a different plan is loaded,
on a conflict (one song, two positions or the reverse) and when the switch is
turned off. Pause, resume and seek use a learned binding like a scanned one.
A song whose length differs from the Planning Center length by more than the
larger of 20 s and 15% is marked doubtful; the panel then suggests a scan.

Known limits: extra Playback songs that are not in the plan shift later
placements (use the Skip arrangement with a scan); connecting mid-service needs
Up next set correctly; a Planning Center song without a length still cannot
count down. Older StagePilot versions reject the `learn_order` setting key.

The confirmed operation sends only Previous/Next, `transportReturnToStart`, and
`waveformSeek {"sequenceTime":86400.0}` over the current connection. It remembers the original
selection, walks Previous to the nonwrapping start, walks Next to the end, then
restores the original selection using Previous only. No select-song command or
generic send/control API exists. The operation is capped at 200 total navigation
steps (including the walk to the start and restoration), with five seconds per
step. A very long setlist/original selection may exceed that cap and fail safely.
At an end, two fresh unchanged heartbeats and continued recent receipt
are required; a silent endpoint is a timeout, never an empty/successful result.
The usual two-second song changes make runtime depend on setlist
length; probing both ends may each take five seconds.

On the forward walk, each stopped song is returned to zero (confirmed by a fresh
heartbeat), sought past its end, and measured from two steady fresh heartbeats.
It is then returned to zero before navigation continues. Failed/no-effect length
reads become null and do not discard a successful order. Nothing is played: no
Play, Fade, or Select command is sent, so scanning does not fire Playback MIDI cues.
Playback lengths are read from where each song ends (the start of its last measure).
Countdowns and lighting still use Planning Center durations.

All Playback-triggered StagePilot actions are suppressed from discovery entry
until exit, including starts and stop/pause actions. Monitor events carry
`discovery: true`; pre-operation and discovery queue envelopes cannot dispatch
later. Playing/disconnected/already-running requests are rejected. Playback
starting to play, version changes, wrapping navigation, loss of connection,
timeouts, shutdown, or failure to restore abort without saving a partial result.
On failure, check the selection in Playback; restoration cannot be promised if
the transport failed. Shutdown cancels and joins the operation before transport
cleanup. Discovery cannot be started by startup, reconnect, Find, or settings.

Only a complete restored result atomically saves
`{song_order, captured_version, captured_at, song_lengths, lengths_measured_at}`.
Lengths align by index, with null for an unreadable song; an empty list means
unknown. Order replacement or stale setlist validation clears lengths.
Progress counts all navigation/measurement commands; song X of Y uses the trusted
previous order count when available (the first walk's total is unknown until its end).
Start/restart actions require the
current heartbeat version to match and every observed heartbeat ID to belong to
the saved order. Changed/missing version or an unknown ID makes the order sticky
stale; matching later observations do not silently rearm it. Rediscover to repair.
Reconnect alone does not invalidate: its first heartbeat is snapshot-only and
revalidates the saved order. The protocol does not prove unique setlist identity
or detect every same-version reorder with the same IDs. Rediscover after known
setlist/plan reorder changes; StagePilot does not claim that stronger guarantee.

### Heartbeats with no song yet

While Playback loads a setlist it keeps sending valid heartbeats (position, transport and pad state, setlist version) but omits `setlistSongID`. StagePilot treats such a beat as liveness only: the connection stays up and the 5 s heartbeat timer resets, the status reports `loading_setlist`, and no song, state or transport event is produced and nothing is queued. It is not an unknown song id, so a saved Discover Song Order stays valid. Discover Song Order, song-length measurement and any control that needs a current song refuse with "Playback is still loading the setlist." until a beat with a song id arrives. A beat whose `setlistSongID` is present but malformed is still rejected.

## Event mapping

| Observation | StagePilot action |
| --- | --- |
| `song.started`, known non-active position, valid order | `dispatch_song_position(N)` |
| `song.started`, already active position, valid order | `restart_current` |
| `song.paused` outside discovery, valid order and current song | `stop_timer_at(position)`: stops and keeps the remaining time |
| `song.paused`, otherwise (stale order, other song, no position) | `stop_timer`, even while stale |
| `song.stopped` outside discovery | `stop_timer`, even while stale |
| `song.resumed` of the song just selected in Playback (`song.selected`, no start or song change since), when that song is not StagePilot's current song, valid order (or learned order) | Handled as `song.started` at that position: `dispatch_song_position(N)` with the Playback position and clock, so the song becomes current and the countdown, ProPresenter timer and lights start from the jump position |
| `song.resumed`, valid order, Playback song is StagePilot's current song | `resume_timer_at(position)`: countdown continues from the Playback position |
| `seek`, same conditions, and not after a Playback section loop or jump (monitor-only) | `seek_timer(position)`: remaining time re-applied from the new position; keeps running if running, otherwise only the frozen value changes |
| First heartbeat after a reconnect, playing, same conditions | `resume_timer_at(position)` (alignment); ignored when Playback is not playing |
| `song.resumed`/`seek`/reconnect, stale order or a different song (not just selected) | Monitor only |
| Position safety net: a playing heartbeat more than 3 s from the running timer's position, twice in a row, same conditions | `seek_timer(heartbeat position)` (a `seek` event with reason `resync`) and a `playback_position_resync` log line with `app_position` and `playback_position` |
| Not-playing safety net: the heartbeats say Playback is not playing for 10 s while the timer runs and was started before Playback went quiet (a song that ended on its own and moved to a song that does not play sends only `song.ended` and `song.changed`) | `stop_timer` (a `song.stopped` event with reason `not-playing`) and a `playback_not_playing_stop` log line. Unlike the position net it does not wait for the queue to be empty. Past zero, with **Keep the countdown running after a song ends** on, the stop only notes that the song is over (docs/propresenter.md, "Timer sequence") |
| Consumer limits: each queued item gets 25 s, the dispatch lock 10 s and the connection publish 5 s; items waiting more than 30 s with none finishing make the watchdog drop the step and restart the consumer | one WARN line (`playback_consumer_step_timeout`, `playback_dispatch_lock_stuck` or `playback_consumer_stalled`) with the song id, the step and the queue; an item slower than 2 s is one INFO line `playback_consumer_item_slow` |
| selected/changed/ended, section, jump, fade, pad and unknown | Monitor only |

How a song is recognised. A play inside a song counts as `song.started` only below 2 s (the
usual play from the top, or after a return to the start); further in it is `song.resumed`.
StagePilot also treats a `song.resumed` as a start when it is the first play of the song that
was selected last in Playback (`song.selected` for that song, nothing started or changed
since) and that song is not StagePilot's current song: select a song, jump into it and press
play, and StagePilot switches to that song and follows it from the jump position (it is not
reset to 0). This is a deliberate difference from the Python app, which dropped that resume
and kept the previous song; the Rust port had inherited the rule. A resume inside the current
song, a resume of a song that was not just selected, auto-advance, navigation without play,
pause and stop behave as before. A resume of a song that is not in the saved or learned order
stays ignored; it is logged once per song as `playback_resume_ignored`.

Pause, jump, play: a `transportPlay` shows the resume at once (provisional) and the
heartbeat that confirms it arrives later. A `waveformSeek` made while the player is not
playing is remembered, and a play that follows uses that position until a heartbeat
agrees with it (or 3 s have passed with heartbeats that disagree), so the resume carries the
jump position and not the position of the last heartbeat from before the jump. A seek made
while playing never changes the position of a later pause. Normal playback drift (under 1 s) never
triggers the safety net, and it never acts while an event or queued action is being handled.

Section loops and section jumps stay monitor-only and never move the timer. When a playing
heartbeat of the current song moves more than 1.5 s away from the clock (a `position.jump`,
or a `section.loop` / `section.jump` event), the safety net is suspended for that song, so a
loop that repeats every 22 s does not pull the countdown back each time. The next start,
resume, seek, snapshot or song change re-arms it, so pause, jump, play is still corrected.

Stop and pause are the same state: there is one stopped timer status, not a separate
paused one. A stop (Playback pause or stop, or the manual Stop timer control) keeps the
remaining seconds and song position instead of blanking them; the dashboard keeps
its existing stopped wording and shows the frozen remaining time. Reset position
still clears it. Remaining time is the Planning Center duration minus the Playback
position, rounded and clamped at 0. A song start at position under two seconds
(seek to start, then play) is still the existing song-started restart.

Countdown accuracy. The countdown is anchored to Playback's song clock, not to the moment
StagePilot finishes handling the event. The first playing heartbeat of a song reports a
position (0.57 s on the rig, up to 2 s for a start StagePilot still accepts); the Song event
carries that `position_seconds` and `observed_at` (when the heartbeat was received), and the
countdown starts at `observed_at - position`, so the clock agrees with Playback instead of
running that much behind. Resume and seek (`resume_timer_at`, `seek_timer`) take the same
receive time as the moment the new position was true. Remaining error: Playback sends
heartbeats about every 100 ms, so the reported position can be up to one heartbeat interval
older than Playback's clock when it arrives (worst case about 0.1 s, plus network delay, which
is not measured and not corrected), and the ProPresenter countdown is started by a separate call
that takes a few tens of milliseconds more (not corrected; the displayed StagePilot clock
and the lights are anchored to Playback, the ProPresenter countdown is not shifted). A
heartbeat older than 10 s, or in the future, is not used and the timer falls back to the old
behaviour.

Elapsed and remaining on the Now playing card are both derived from one position (song length
from the playing song; position = the timer's `position_seconds` plus the time since
`started_at` while running, the frozen position or remaining time while stopped), so
elapsed + remaining always equals the song length, also after a resume or seek (the backend
re-bases the timer's `duration_seconds` to the time left, which is no longer the song
length). Past the end the card holds 00:00 remaining and the full length elapsed; the
ProPresenter countdown's own negative count-up is unchanged.

Consumers: the presentation countdown holds on stop and, on resume or seek, sets the
remaining seconds and starts it again (seek while stopped only updates the held value).
Lighting sends nothing while stopped; after a resume or seek it sends only cues that
are still upcoming from the new position, never a burst of earlier ones. MIDI has no
distinct pause message, so a MIDI stop is a stop and there is no MIDI resume.

Continuing song changes emit changed then started; changed never double-fires an
action. Duplicate unchanged heartbeats do not create another start. All actions
use the existing StateService pipeline, outside receive-worker threads.

## Backend API for the existing Playback configuration window

All routes use the existing dashboard authentication/remote retry boundary under
`/api/v1/playback-api`. There are no play, pause, select, seek or individual
Previous/Next routes. Keep controls inside the existing MIDI/Playback settings
widget, with MIDI in the initially collapsed "Alternate connection: MIDI settings" disclosure (frontend task).

- `GET /status`: typed network/configuration/discovery snapshot below.
- `GET /connection`: only the unified `{active_source, sources, connected, reason}`.
- `GET /events`: `{events: [{event: PlaybackEvent, discovery: bool}], capacity: 100}`.
  Oldest-first bounded recent receive observations, including monitor-only ones.
  Poll while the configuration window is open; replace the list, do not append
  snapshots. Event `timestamp` is monotonic observation time, not a UNIX date.
- `PUT /settings`: `{enabled: bool, host: string|null, port: int, auto_scan: bool}`.
  Omitted fields use enabled=true, host=null, port=8080, auto_scan=true. Supply all
  four fields from the current status when changing one. Saves and applies live;
  does not select the source or modify/arm song order. Extra order/trust fields are
  rejected (422), invalid endpoint syntax is 422, persistence failure is 503,
  discovery conflict is 409. An empty manual field should be sent as null.
- `POST /find`: starts a fresh asynchronous receive/address search with the saved
  policy; returns the initial status immediately, normally disconnected while
  probing. Poll `/status` for the final network outcome. Selected+enabled required
  (409 otherwise); while discovery runs, returns 409. Sends no application control.
- `POST /discover-song-order`: JSON `{confirm: true}` is mandatory. Missing body,
  missing/false/nonboolean confirmation returns 400. Live-state conflicts return
  409 with plain-language detail. This request remains open until discovery ends;
  poll `/status` concurrently to show progress and prevent duplicate clicks. A
  completed or safely failed run returns 200 with `discovery: done|failed`; inspect
  `last_error` rather than treating every 200 as discovery success. The scan runs in
  its own task, not in the request: a client that disconnects (a reload, a closed tab,
  a locked phone, a flaky tunnel) does not stop it, and it still returns the song to
  the start and the original selection and ends as `done` or `failed`. Application
  shutdown, or a hard stop of the task, ends it as `failed` (no result saved) rather
  than leaving it `running`.
- `POST /song-order/refresh-from-library` (a Rust-only extension): the **Scan Playback Library** button (the Song order button while the Library Link works). No body. It reads the helper fresh and never touches Playback's transport (see "Playback library"). 200 with the status (`order_source` `library`, or `order_library_note` saying why not); 409 when a scan is running, the Library Link cannot be used or the order cannot be saved just now.
- `POST /discover-song-order/cancel` (a Rust-only extension): asks a running scan to
  stop. It returns the status at once; the scan walks back to the original selection,
  saves nothing and ends as `failed` ("Song order discovery cancelled…"). Harmless when
  no scan runs.

Status fields:

```text
selected: bool                 source is playback_api, independently of enable
 enabled: bool                 persisted/effective on/off setting
 connected: bool               either verified live input is connected
 active_source: playback_api|midi|none
 sources: {playback_api: {connected, reason}, midi: {connected, reason}}
 reason: string                plain-language unified connection/action eligibility
 host: string|null             current/last attempted endpoint, not manual setting
 port: int
 source: manual|loopback|lan|null
 last_error: string|null        discovery/action error takes precedence over network error
 playing: bool                 latest heartbeat; false without one
 setlist_cloud_version: int|null
 discovery: idle|running|failed|done
 progress: int                 navigation commands issued, not estimated percentage
 song_order: int[]              complete saved/discovered opaque IDs
 captured_version: int|null
 captured_at: ISO8601|null      UTC capture time
 stale: bool                   start/restart disarmed; initially true without order
 settings: {enabled, host, port, auto_scan}
```

Read full settings at `GET /api/v1/settings`; change
`integration_modes.midi_source` through `PUT /api/v1/settings` to select
`playback_api`, `real`, or `simulated`. Source-only/MIDI/Playback updates apply
without restart and report `restart_required: false`. Changing the MIDI input,
its availability or the MIDI source while the timer runs is refused with 409
(`Stop the timer before changing the MIDI input.`); an environment pin
(`STAGEPILOT_MIDI_SOURCE`, `STAGEPILOT_MIDI_ENABLED`, `STAGEPILOT_DEMO_SIMULATE_MIDI`)
is reported by variable name. `POST /midi/inputs/refresh` re-scans live; a saved
input that appears later connects on its own, and a removed one reports
Disconnected and reconnects when it returns (existing supervisor behaviour). MIDI selection and
monitor routes remain available while API is selected (MIDI itself stays stopped); cue
simulation still requires explicitly selecting MIDI. No stopped/old controller
can bypass ownership checks. Both settings
routes refuse order/capture edits; only completed discovery produces those fields.
Settings writes/Find are serialized against discovery and cannot persist a
configuration change after returning a discovery conflict. Other aspect-specific
settings routes and unrelated generic settings writes do not re-install/rearm the
Playback mapping.

The legacy application `midi_status` readiness slot represents the unified
Playback connection; only the arbiter projects connection changes there. The
dashboard state and unified status therefore cannot report one source's failure
as a disconnected Playback while the other is connected. `/playback-api/status`
exposes the active owner and both sources; use `sources.playback_api.connected`
for API-only controls such as discovery, not top-level `connected`. Legacy fields
remain available, but API endpoint/playing/order fields still describe the API,
not MIDI. A disconnected non-owner's transport error does not become a top-level
error on the healthy unified connection. Plugin health describes lifecycle-task
health, not proof of connectivity. The input lifecycle is registered under
`midi_playback` for initial real MIDI and `playback_api` otherwise; its managed
name remains stable while switching source.

## Verification and limits

All transport/discovery/integration tests use synthetic IDs and fake loopback
WebSockets. The application-test default finder is disabled by an autouse fixture
so migration does not make unrelated tests scan a real production LAN. No real
Playback/hardware validation, deployment, release or merge has been performed.

## Playback library (optional)

A small helper (`huntrw6/playback-library`, a Python script, port 8780, `GET` only) can run on the Playback computer and tell StagePilot what Playback knows about each song of a setlist: the key it is played in (and the original), the BPM, the song's length, the arrangement's name and its sections. In StagePilot it is called the **Library Link**. It is **optional** and nothing else in StagePilot depends on it. Scanning, pairing, timers, lights, ProPresenter and Planning Center behave exactly as before whether it is installed or not, and a computer without it shows no warning anywhere.

**The Playback Live Link block.** The first block of the Playback API panel is built like the Lighting "sACN DMX Live Link" block. It has two separate status lines, each a dot and words: `Playback API: Connected to Playback at 10.30.0.141` (or Searching, Not connected, MIDI) and `Library Link: Ready, version 0.3.0` (or `Not installed`, `Update available, version 0.2.0`, `Needs the command again`, `Not answering`). The pill beside the title summarises them: `Connected` (both), `API only`, `Script only`, `Not connected`. The **Search** and **Connect** buttons (the pair that ends every Live Link row; **Search** finds the Playback computer and reads **Searching… (cancel)** while it runs, the word Scan is kept for the songs; Connect is always there and is off until an address is in the box, with the reason as a hint; on a computer that is already connected it only checks again and the status line says so), the progress and the computer chooser are in this block, and the computer is ONE address box (type any address, or open its arrow for the computers the scan found and the ones that connected before; there is no "Other computer" choice); choosing a computer sets the Playback API host and, with it, the Library Link's address (the script is on the same computer, port 8780). Under the one status line, the button **Library Link setup** (**Update the Library Link** when it is behind and StagePilot cannot update it) opens the Library Link's setup box, notes and update line; it opens by itself only while the Library Link needs setup.

**The address.** The Library Link is asked at the saved Playback computer (`playback_api.host`), port 8780, so when the API works on 10.30.0.141 or 10.20.0.102, so does the script. There is no address box: the Library Link is always on the Playback computer. (The setting `playback_library.address` still exists in the file for older installs; the window clears a value left by an older version once, and choosing another computer clears it.) Nothing is asked until a Playback computer is saved. There is no switch: the script is probed whenever a computer is saved.

**The key.** The script answers only requests signed with a key StagePilot makes (32 random bytes, base64url, the operating system's random numbers), once, the first time a setup session is opened. The key is kept in the credential store (the keychain, like the Planning Center secrets), never in `settings.json`, never returned by any route and never logged (its name, the value and the `X-PBL-Sig` header are redacted). Every request to the script carries `X-PBL-Time` (unix seconds) and `X-PBL-Sig` (hex HMAC-SHA256 of `GET\n<path and query>\n<time>` with the key); the script accepts a time up to 120 s off and answers a bad signature with 401 (and 429 for 60 s after ten of them). **The key is made once and kept**: there is no way to forget or replace it from the window, and running the setup command again on the Playback computer reuses the same key (it is only the helper that is installed again). An old settings file with `playback_library.enabled: false` (an earlier version could write it) loads without a problem and means nothing now: the Library Link's state comes from what the script answers (`not_installed` when nothing answers and it was never in use), exactly as for a file without the field. The field is still read and written back unchanged, so an older StagePilot can open the same file.

**The song matchup.** The "Song arrangement" block of the Song order section reads the library's setlist for the loaded plan's date (the newest of that date; `GET /api/v1/playback-library/plan`), and pairs plan songs with its songs by title in three steps, each looking only at what the step before left: **exact** (the same title once case, punctuation, accents, "&", a thousands comma and a "(Live)" ending are set aside), **close** (the same once every bracket and a "feat." tail are also set aside) and **uncertain** (one is the other's first words, or they differ by one or two letters, or they share most of their words; one to one both ways; never used for a cover, key or waveform). A title that is on one side more than once is not paired. The answer also lists the setlist's songs that go with no plan song (`playback_only`) and, when Playback has no setlist for the date, its other setlists (`setlists`, newest first, each with Playback's own number); `PUT /api/v1/playback-library/setlist {"setlist_id": N | null}` makes the loaded plan use one of them (kept in memory for that plan only; `null` goes back to the date). The library never writes the saved song order: that is still only a scan (the scan's `setlistSongID` and `captured_version` come from Playback's own heartbeats, which the library cannot vouch for). When the scan's song numbers are the library's `setlist_song_id` numbers, the window ties them together by number; when they share none and the counts are equal it ties them by place and says so; otherwise it shows the scan alone.

**Pairing a song of another name by hand.** A plan song whose name differs from Playback's (it is `missing`, `uncertain`, or its title is on a side more than once) can still be used with Playback's song and arrangement, but only after a person confirms the pairing. StagePilot never makes a pair on its own, and an `uncertain` match is never used without it.

- **Candidates.** Every `LibraryPlanSong` of `GET /api/v1/playback-library/plan` has `pair_choices`: for a song that is not matched (or only `uncertain`) the Playback songs it could be paired with, otherwise `[]`. The song StagePilot found alike (the `uncertain` suggestion) comes first with `suggested: true`; then the setlist's other songs that no plan song is paired with, in setlist order. Each is `{setlist_song_id, content_id, position, title, key, countdown_length_s, suggested}`. A Playback song with no MultiTracks number (`content_id`), or whose number is on two songs of the setlist, is not offered (a pair is kept by that number). A Playback song pairs with one plan song only: once paired it is no longer anyone's candidate and no longer in `playback_only`.
- **Confirm.** `PUT /api/v1/playback-library/pairs {"key": <the plan song's `key`>, "setlist_song_id": N}` (or `"content_id": N`; when both are sent they must name the same song). Only a song listed in that plan song's `pair_choices` is accepted (409 `That Playback song is not one this song can be paired with now.` otherwise; 409 when the plan song is already matched by its name or already paired by hand; 404 when the key is not in the loaded plan; 409 with no plan, or while Playback's setlist cannot be read; 422 for a body that is not understood). It answers with the plan read again, in which the song is `status: "matched"` with `confidence: "by_hand"` and the Playback song as its `library`.
- **Undo.** `DELETE /api/v1/playback-library/pairs {"key": ...}` (or `?key=`) forgets the pair; a song without one is left as it is (200 either way) and the answer is the plan read again.
- **Guards.** The same as every other write (`PUT /api/v1/playback-library/setlist`, `/settings`): the origin rule, the PIN of a protected dashboard, and a remote **Viewer** is refused (403 `Viewer access is read-only.`); the window shows no action to a window that may not change settings.
- **Where it is kept.** `playback-pairs.json` beside the settings file (`STAGEPILOT_PLAYBACK_PAIRS_PATH` moves it), written like `service-pin.json` (a temporary file, fsync, rename), and only when a person confirms or undoes a pair, never on an ordinary read. An entry is `{title_key, planning_center_id?, content_id, playback_title}`: the key is the plan song's normalised title (the same rules as the song matchup above) and, when the plan has one, Planning Center's song number (`source_song_id`); the value is Playback's MultiTracks number and the title Playback had when it was confirmed (for people reading the file). Another week's plan with the same song has the same key, so the pair is still there while both songs exist; a pair whose Playback song is not in the setlist is quietly left unused (and kept for when it is back). At most 500 are kept, the oldest first to go. A missing, unreadable or damaged file means no pairs (a warning once in the log) and the next confirmation writes it again. It holds titles and song numbers only.
- **A confirmed pair is an exact pair everywhere.** It is applied after the title steps (exact, close) and before the `uncertain` step, to plan songs those steps left unpaired, so a song matched by name is never taken over by an old pair and the Playback song of a pair is no longer anyone's uncertain suggestion. Every consumer reads the pair as it reads an exact one, because they all read the same plan answer: the chips (key, BPM, length, sections, cover, waveform), the notices, the **song order** from the Library Link (it counts the song as matched, so the five conditions can hold), the Presenter Link's import (below) and the Auto-Presenter's readiness. The only difference is the words: `confidence: "by_hand"` reads **Paired by you** in the stamp, the row's note and the chip's hover text.

**The pair map: the person's pairs and skips decide every place the two lists are matched.** What a person decides in Song order always wins; StagePilot never second-guesses it. The pairs they made by hand are kept as ONE map, `playback_api.paired_song_ids` in the settings file (plan song id -> Playback song number, `setlist_song_id`; absent in an older file, which reads as empty; an empty map is not written), and shown as `paired_song_ids` (an object, `{}` when there is none) on `GET /api/v1/playback-api/status`. It is not typed in by anyone: each look of the Library Link (the watcher, the start-up connection, the pairing routes, a saved skip and the Scan Playback Library button) reads the pairs of `playback-pairs.json` against the setlist Playback has open and the loaded plan, and saves the map when it differs, so a pair, an undo, a new plan with the same song and a restart all end in the same map. A Library Link that is silent leaves what is saved. Everything that matches a plan song with a Playback song reads the map first (`arrangement::pair_songs`): a plan song with a pair goes with its Playback song; a song the person skipped is left out (a skip beats a pair for the same song); and only the songs the person has not decided are paired by place, the Nth plan song with the Nth Playback song. A pair that cannot stand (a song that is no longer there, or one Playback song claimed twice) is ignored and those songs go by place. The places that read it: the countdown (`mapping.rs`: Playback starting a song starts the timer of the plan song it is paired with, never the Nth; seek, pause and resume go to that timer too), the Planning Center length update and its undo (`plan_lengths`: a measured length goes to the plan song its Playback song is paired with, and a preview made before a pair changed is refused), the Library order check (a pair is never refused for its place), the Song order window (`songPairing.ts`, `songMatchup.ts`) and the Auto-Presenter and Presenter Link import, which already read the same pairs by the plan's titles. Saving the map clears the record that a scan's lengths were written to Planning Center, as a skip does.

**The states** (`GET /api/v1/playback-library/status` has `helper: {state, version, bundled_version, message, paired, updater?, last_update_error?, update?}`):

| State | When | Library features |
|---|---|---|
| `not_installed` | nothing answers (refused, timeout) and never paired, or no Playback computer chosen | no, and no warning anywhere |
| `needs_key` | 401: the script does not know this StagePilot's key (or its key is under 32 characters) | no; "Needs the command again" |
| `outdated` | answers without a key check, or is older than the bundled version | yes; an update is offered |
| `ready` | valid signature, version current | yes |
| `unreachable` | was in use, now silent | no; the one state with the quiet header-pill notice |

Only `ready` and `outdated` feed the library (the chips, the arrangement bar, the notices and the timeline song map). Every other state looks like a build without the library.

**Setting up the Playback computer.** The block's **Set up the Playback computer** button (**Update the Library Link** when outdated) opens a setup session like the Lightkey helper's: `POST /api/v1/playback-library/helper-install {address?}` returns `{command, url, expires_at, lan_ip, port, bundled_version}` and `DELETE` ends it (the address is the local address that routes to the Playback host; when the Playback host is this computer it is this computer's own private network address, so nobody is asked; only a host name that does not resolve, or no network at all, gives 409 `no_lan_address`, one plain sentence and a Try again button; the optional `address` in the request is still accepted but the window no longer asks for it). The command is only `curl -fsS http://<this computer>:<port>/playback-helper/<one-time token>/install.sh | sh`: it contains no key. It works for 30 minutes, from this local network only (never through a remote tunnel), and ends itself when the script answers StagePilot with a valid signature. The served `install.sh` is a small POSIX `sh` wrapper that downloads the three bundled files from the same one-time address, checks them against the bundled `SHA256SUMS`, writes the key to a file only its owner can read (mode 600, in a private temporary folder), runs the bundled `install.sh --key-file <file>` and removes the folder. It needs no internet. The files are in `crates/stagepilot-playback/assets/playback-helper/` (`playback_library.py`, `install.sh`, `SHA256SUMS`; `BUNDLED_HELPER_VERSION` is `0.3.0` and a test checks it against `__version__` and the sums against the files). To try it without Playback, see `docs/preview-live-link.md`.

**What StagePilot shows.** The loaded plan's songs are paired with Playback's setlist **for the plan's date** (`GET /api/v1/playback-library/plan`). If Playback has none for that date StagePilot says `Playback has no setlist for <date>; its newest is <title> from <date>.` and never falls back to the newest silently. A pair is made by title: lower case, accents removed, `&` as `and`, punctuation and repeated spaces ignored, and an ending of `(Live)`, `[Live]` or `- Live` (also `- Live at ...`) ignored, so `A / B` and `A/B` agree. It must be the only song with that title on **both** sides; otherwise the song is "not matched" (the same song twice in the plan is never matched). Neither list is reordered. Each matched song shows on its chip in the Songs strip (Lighting panel) and in the Playback API panel: key (and `was X`), BPM, length as `m:ss`, number of sections and the arrangement. In the Playback API panel each plan song is a **chip** (see "The chips" below).

**The length is where the countdown ends.** Countdown length: the start of the song's last measure; if that is more than 6 seconds before the end of the song, or the song has no bar lines, the end of the song. StagePilot's countdowns end at the start of the song's last measure, because that is where the song goes quiet, so the library's length is first the helper's `scan_length_s` (what StagePilot's own scan measures). It is used unless (1) the song has no beat grid (no `scan_length_s`), or (2) it is more than 6 seconds before the helper's `length_s` (the end of the song, the sum of the arranged sections; compared at three decimals, exactly 6 seconds keeps the last measure), or it is after it (inconsistent data); then the end of the song is used. A song with only a last measure uses it; a song with neither shows no length and raises no notice (a missing, non-numeric, negative or absurdly large value counts as missing). The chip's hover text says why when it is the end of the song: `Playback has no bar lines for this song, so this is where the song ends.` or `This song's last measure is longer than 6 seconds, so this is where the song ends.` The rule is one function in the backend (`countdown_length`, limit `LAST_MEASURE_LIMIT_S`); the window gets the one resolved number as `countdown_length_s` and `length_source` (`last_measure`, `song_end_no_grid` or `song_end_long_last_measure`), and `scan_length_s` is still passed as the helper gave it. The length is only shown: it is never used to change the plan, the scan result or a timer.

**The chips.** While the helper has current data, the Playback library section shows each plan song, in plan order, as a chip in a grid of columns at least 270 px wide: a 28 px **cover** on the left (only when Playback holds a picture for the song), the title, and under it `key · BPM · m:ss` (the countdown length above; the key reads `Ab (was G)` only for a day after StagePilot noticed the key being changed in Playback, see "Key changes" below). Under both is a thin **bar of the arrangement**: one block per section, as wide as the time the section plays (repeats are separate blocks), tinted the way Playback tints them (30 % of the section's color over the chip, a 3 px line in the full color). There is no text on the bar: hover a block for its name and times (`Verse 1 · 0:18–0:47`); a screen reader hears the whole bar as one picture (`Arrangement: Count Off, Intro, ... and 18 more (30 sections)`). The number of sections and the arrangement's name are in the chip's hover text. A song Playback is missing, or cannot tell apart, keeps its words as a chip with no cover and no bar; so does everything when the helper has no current data (the status words stand instead). The section colors are one fixed table (Playback's, the same in every song; the helper does not send it) kept in `frontend/src/components/sectionColors.ts`, looked up by the exact section name; a name it does not know is grey, and plain `Vamp` is red while every `Vamp on ...` is blue. A helper older than 0.2 sends no pictures: the chips then have no cover.

**MultiTracks number.** Every `LibrarySong` carries `content_id`, the song's MultiTracks number as the helper's setlist and song answers give it (`content_id`; null when the helper gives none or an odd value). It is the same number as inside the song file ProPresenter has, which is how the ProPresenter Link finds the song there (`docs/propresenter.md`, "Adding Playback songs to a playlist"). Nothing else about the library changes.

**Key changes.** The helper reports a song's `key` and `key_original` but not when a key was changed, so StagePilot notices it itself, with no extra request: each time a setlist's songs are read it compares every song's `key` with the one it saw the time before for the same `setlist_song_id`. A song seen for the first time is only remembered (no history, so no "was"); the same key does nothing; another key records `key_was` (the old key) and `key_changed_at` (now, UTC, RFC 3339) and remembers the new key; a change back to an earlier key is a new change. Both fields are on every `LibrarySong` of `GET /api/v1/playback-library/plan` for as long as the change is remembered; the window shows `(was X)` only while `key_changed_at` is less than 24 hours old (it knows the time) and says so in the chip's hover text ("Key changed in Playback from G to Ab in the last day"). `key_original` is still sent but no longer shown. The table is `playback-keys.json` beside the settings file (`STAGEPILOT_PLAYBACK_KEYS_PATH` moves it), written like `service-pin.json` (temp file, fsync, rename), only when a song was seen for the first time or a key changed, never on an ordinary read; it holds only the Playback song number, key names and times, at most 500 songs (the one read longest ago goes first), drops songs not read for 7 days when next written, and a missing or damaged file is ignored (a warning once in the log). Forgetting the Library Link or saving another Playback computer deletes it.

**Cover pictures** reach the window only through StagePilot: `GET /api/v1/playback-library/songs/<setlist song id>/artwork` (the window never calls the helper, which answers only the StagePilot computer). It answers only for a song of the **current paired plan** that the plan says has a picture (anything else is a 404, so the route cannot fetch arbitrary content from the helper), and nothing at all, no request to the helper either, while the Library Link is not ready or outdated (a Library Link that is not active makes no request). The id is read as a whole number and never passed on as text. The picture is asked from the helper with the same limits as everything else here (3 s, no redirect, no proxy), at most 2,000,000 bytes, and only if the type is `image/jpeg` or `image/png` **and** the first bytes are those of a JPEG (`FF D8 FF`) or a PNG (`89 50 4E 47 0D 0A 1A 0A`); anything else is "no picture" (404). **`has_waveform`.** Every paired `LibrarySong` of `GET /api/v1/playback-library/plan` carries `has_waveform: true` while StagePilot holds that song's waveform right now (so it was asked for, and the helper's `library_revision` has not changed since); otherwise `false`, which means "not known to have one", not "has none". It is worked out from memory when the plan is answered and never asks the helper. The Lighting window uses it to hide the room loudness of a song that has a waveform (see "Room loudness behind the timeline" in `lights.md`). A Lightkey recording asks `song_has_waveform` when a song starts: the waveform held, else one fetch with the limits above, but never more than 2.5 s of waiting for it, and nothing at all unless the Library Link has been in use. **What is cached, and where:** the pictures are kept **in memory only** (never on disk, in the settings, in the plan or in a log), at most 64 pictures and 8 MB together, the oldest out first, and gone when StagePilot quits. A picture held with the etag the plan names is served from memory for 10 minutes; after that, or when the helper's etag changed, the helper is asked with `If-None-Match` (a `304` keeps the picture held). The window gets the helper's `ETag`, its `Content-Type`, `Cache-Control: private, max-age=3600` and `X-Content-Type-Options: nosniff`, answers `If-None-Match` with `304`, and asks for `...artwork?v=<etag>`, so a changed picture is fetched again.

**A changed tempo.** The helper's section times and lengths are on the recording's clock; Playback plays the song, and sends its cues, at `bpm / bpm_original` of it. StagePilot converts the lengths (the countdown's too), the sections and the waveform's `step_s` when it reads them, so a song sped up from 76 to 78 bpm counts down 6:28 and not 6:38.

**Waveforms** reach the lighting timeline only through StagePilot: `GET /api/v1/playback-library/songs/<setlist song id>/waveform`. It answers only for a song of the **current paired plan** (anything else is a 404), the id is read as a whole number, and while the Library Link is not active it answers 404 and makes no request to the helper at all. It is asked **only when the window asks** (while the lighting timeline of that song is on screen, whatever the **Song map** switch says) **or when a Lightkey recording of that song is about to start** (see `song_has_waveform` and `has_waveform` below); the 30 s check never fetches one. StagePilot then asks the helper `GET /songs/<id>/waveform?points_per_second=8&clock=performed` with the same limits as everything else here (no redirect, no proxy, same address rules), except that it waits up to 6 s (the helper decodes the song's picture the first time) and reads at most 600,000 bytes. The answer is accepted only if `peak` is a list of 1 to 20,000 finite numbers from 0 to 1 and `step_s` is a finite number above 0 and at most 10; anything else (and a 404 from the helper) is "no waveform" and the timeline shows the arrangement bar alone. So is a `503` from the helper whose `error` says the song has no waveform (`no waveform pictures stored` or `folder was not found`: the helper answers 503 for those too, since 0.4.0); StagePilot answers 404 `No waveform.` for it, not 503. Any other helper error or silence (a 503 with other words, a 500, no answer in 6 s) is StagePilot's 503 `The Playback computer did not answer.`, and the timeline shows the arrangement bar alone then as well. The window gets only `{"step_s": 0.125, "peak": [0 to 255, ...]}` (each number the peak share times 255, rounded); `mean` and every other field are dropped. **What is cached, and where:** in memory only (never on disk, in the settings, the plan or a log), at most 16 songs, the oldest out first, keyed by the song and by the helper's last good `library_revision` (a new token fetches again; a helper with no token is trusted for 10 minutes), and gone when StagePilot quits. The window gets `ETag` (made from the bytes), `Cache-Control: private, max-age=300`, `X-Content-Type-Options: nosniff`, and answers `If-None-Match` with `304`. The scale of the helper's numbers (linear or dB) is not verified, so the timeline draws them as given, normalised to the song's loudest point, without a unit. All of this is read-only: no write to Planning Center, the saved scan, cues, pairing, timers, ProPresenter or lights, and no Playback control command.

**What the plan carries.** `GET /api/v1/playback-library/plan` adds to each paired song `artwork` (`{type, bytes, etag}` or null; never the picture) and `sections` (`[{name, start, end}]` in seconds on Playback's own played clock, from `arrangement_detail.sections`), next to `section_count` (the number of sections the helper counts). An entry whose times are missing, not numbers, negative, over 86,400 or whose end is not after its start is left out; a name is trimmed and cut at 40 characters (a missing one reads `Section`); at most 200 sections are kept; a song with no usable section has an empty list and no bar. This changes nothing about `scan_length_s`, the countdown length or the saved scan.

**Lyric cues.** The song's own answer (`/songs/<id>`) has `midi[]`; the events with `bus_id` 1 and `note` 19 are lyric cues (`velocity` is the slide number, `time_s` the second on the played clock). The plan adds to each paired song only `lyric_cue_count` and `lyric_cue_max_slide` (null with no cues); the cues are kept inside StagePilot and are never in an answer. An event of another bus or note is ignored; one with a missing or odd time (not 0 to 86,400) or slide (not a whole number from 0) is dropped on its own; the rest are sorted by time, an equal (time, slide) pair counts once, and at most 3,000 are kept. The 256 KB size cap on the song's answer is unchanged, so an answer over it gives that song neither sections nor cues.

**Notices** (plain words; the header pill carries one combined line with the actionable ones only, and nothing when everything agrees; the length is information on the chip and in the panel):

| Notice | Wording | Pill |
|---|---|---|
| Plan song not in Playback | `<Song> is not in Playback's setlist.` | yes |
| Different order | `<Song> is song 2 in the plan but song 3 in Playback.` (judged among songs in both lists) | yes |
| Rental ends before the service | `<Song> is a rental in Playback that ends before the service starts.` (the plan's last service time; else `...before the end of <date>.`) | yes |
| No setlist for the date | `Playback has no setlist for <date>; its newest is <title> from <date>.` | yes |
| Length differs by more than 15 s | `<Song>: Playback counts this song down to 6:29; the plan says 5:55.` | no |

The plan's length in that sentence and in the Song order rows is always the loaded plan's own, so it is right immediately after **Update Services**, before the library is asked again.

**How it asks.** A window asks every 30 s while it is visible, and the backend asks the helper at most once per 30 s however many windows there are (Check may ask again after 2 s). A window is not the only thing that asks. When StagePilot starts with a key paired (the Library Link was set up before), it connects to the helper by itself, with no window open and without waiting for anything: one task of its own reads the helper's health, then the setlist Playback has open and its songs, fresh, and decides the song order (see "The song order" below). While the helper does not answer it tries again after 2 s, 5 s, 15 s and then every 30 s, until the helper has answered once; this also covers a Playback computer that starts after StagePilot does. Start-up never waits for it, nothing about the key is logged, and a computer with no key paired (the Library Link never set up) is never asked in the background. After the first answer the Library Link counts as in use and a watcher looks every 5 s whether the song order can come from it (the helper itself is still asked at most once per 30 s). Each request is signed (above) and takes 3 s at most (6 s for a waveform), follows no redirect, and an answer larger than 16 KiB (health) or 256 KiB (a setlist or a song) is refused. Each check asks the signed `/health` first (it returns the full body) and reads its `library_revision` (an opaque token that changes whenever Playback's database changes; it is compared for equality only). **The setlist (`/setlists/<date>`, and `/setlists/latest` when there is none) and each song (`/songs/<id>`: sections and cover description) are read again only when** the token differs from the one at the last good read, the plan (its date or its songs) or the setting changed, the last good read is 10 minutes old (a safety net), the last read failed, or a paired song lacks its own data; otherwise a check is one small request. A helper that sends no `library_revision` (0.1.x) is read in full every time, as before. A helper that restarts with the same token is not read again. The check never asks for a waveform or the beats (a waveform is asked for only when a lighting timeline shows that song, see above). A failure is one plain sentence (for example `The Playback computer did not answer.`); the last good answer stands in for up to 60 s and is marked as old. Library data is held in memory only.

**The song order.** The Library Link also gives the song order (and the lengths) without a scan: when the helper is ready, Playback is connected, and the loaded plan's songs are the songs of the setlist Playback has open, in the same places, StagePilot saves that order with `order_source` `library` (the watcher, and the start-up connection above, do it by themselves; a scan you ran stays in charge until the plan, the setlist or Playback's setlist version changes). A plan song the person **skipped** in Song arrangement (no track in Playback) does not have to pair; a plan song the person **paired by hand** counts as matched to that Playback song, in every check and in the crossed-order check (the plan song is compared with the Playback song it is paired to). When anything else fails, the Song order section says why in one line (`order_library_note`) and nothing changes from before. A complaint about a song the person has not decided ends with `Pick the Playback song for it, or skip it, in the Song order section.`; a song the person has **not** decided that sits in another place in the plan than in Playback is named in one sentence that says which song the countdown would start and to skip one of them or pick another Playback song. A pair the person made is never refused for its place: the pair map (below) is read first by the countdown, so the check reads it the same way. `PUT /api/v1/playback-api/arrangement` now also works before any scan for plan-song skips (a Playback song's skip still needs the scan's numbers; with nothing to skip or to forget it still answers `Scan songs first, then choose which songs to skip.`), and decides the Library order again after saving, as the pairing routes do, so a skip that settles the complaint makes the Library order used at once.

**"Scan Playback Library": the Library Link working.** When the Library Link is ready (or outdated) and its data is current, the button does not step through Playback at all. It has no confirmation and works while a song is playing, because it only reads the helper: `POST /api/v1/playback-api/song-order/refresh-from-library` (a Rust-only extension, no body) asks the helper again right now (its health, the open setlist and its songs, whatever the 30 s gap or an unchanged `library_revision` would say), decides with the same conditions and, when they hold, saves the order as `library` even over an older scan (the press asks for exactly that). It answers the Playback status: `order_source` `library` and no `order_library_note` when the order was read, or the plain reason in `order_library_note` when a condition fails (nothing is changed then; the plain line stays, ending with what to do, and the button stays **Scan Playback Library**: pressing it again reads the helper again and decides again, and never opens the stepping confirmation; the stepping scan is only the button when the Library Link is not usable). A Library Link that cannot be used (no key, no answer) answers 409 with one plain sentence. While the call runs the button itself shows the loading animation over its own text, for at least 0.7 s; then the Song order section says `Read N songs from the Library Link`. Without a working Library Link the button is **Scan Playback API**, exactly what the scan always was. `POST /discover-song-order` still means "step through Playback". The header reminder **Scan Playback again** stays quiet while the order comes from the Library Link and its line has no reason; for a scanned or learned order it applies as before.

**Remote Connections switched on by the Library Link (helper 0.5.0 and newer).** `GET /health` of the helper may carry `"playback_remote": {"listening": true|false|null, "auto": bool, "state": "on"|"switching"|"off"|"needs_permission"|"playback_not_running"|"user_busy"|"failed", "message": string|null, "last_attempt_utc": string|null, "permission"?: string, "last_attempt_seconds"?: number|null}`: whether something accepts connections on Playback's port 8080, whether the helper may switch Remote Connections on by itself, and where that stands (`needs_permission`: macOS has not yet allowed the Library Link to operate Playback's window). StagePilot carries it, read leniently (unknown members are ignored; a missing object, or a state it does not know, is as an older helper: nothing is said), as `helper.playback_remote` of `GET /api/v1/playback-library/status` (left out when absent). The Playback section of the window uses it only while the Library Link is `ready` or `outdated`, Playback is not connected and the connection's own error says "remote connections may be off": the Playback API line then reads `The Library Link is switching on Playback's Remote Connections. This takes a few seconds.` (`switching`, or `off` with `auto`), the Accessibility-permission sentence (`needs_permission`), `Playback is being used; the Library Link will switch on Remote Connections when it is quiet.` (`user_busy`), `Playback is not open on its computer.` (`playback_not_running`) or the helper's `message` plus `Turn on Allow Remote Connections in Playback by hand.` (`failed`). With `on`, no object, or `off` without `auto`, the words are today's. It never changes the header verdict or the pills. While the helper says `switching` StagePilot asks its `/health` every 2 s (not 30 s); when the answer turns to `on` after a state that was not `on`, the watcher (`playback_order::watch_tick`, every 5 s) calls `PlaybackClient::retry_now`: the connection tries at once (and may search the network at once) instead of after its one-second wait. Nothing is sent to Playback and the setting is never changed by StagePilot.

**Asking macOS for the permission (helper 0.5.1 and newer).** Switching Remote Connections on needs the Accessibility permission for *Playback Library* on the Playback computer, and macOS shows its Allow window only when that app asks. Helper 0.5.1 asks when its installer finishes (from the person's own session) and when StagePilot's button **Ask macOS to allow it** is pressed: `POST /api/v1/playback-library/permission` (a Rust-only extension, no body, signed with the key like every Library Link request; a remote viewer gets 403) sends the helper's signed `POST /permission/request`, which makes macOS show its window (and the System Events question) and answers where it stands: `{"permission": "granted"|"not_granted"|"asked"|"unknown", "asked": bool, "pane_opened": bool, "message": string|null, "retry_after_s"?: number}`. The helper allows one ask a minute (a second answers `asked` with `retry_after_s`); it asks nothing by itself in the background. StagePilot drops its held `/health` answer after the ask, so the next status shows what the helper says now. Errors are one plain sentence: 409 with no Playback computer, no key, or a helper before 0.5.1 (it has no such route; the sentence is the by-hand path), 502 when the helper does not answer or does not accept the key. `/health.playback_remote.permission` (same words as above, carried as `helper.playback_remote.permission` in the status and left out for a helper that does not say it) decides what the Playback section shows. For a helper that says it and `state` `needs_permission`, under the status row of the Playback Live Link: `Look for the macOS window on the Playback computer and click Allow.` while `asked` (and for a minute after the press), otherwise `Not allowed yet.` with the System Settings path as the fallback sentence (and `System Settings was opened on the Playback computer.` when the helper had to open the pane), and the button **Ask macOS to allow it** (not shown to a remote viewer). After the press finds it allowed the line reads `Allowed.` with no button, and goes quiet once Remote Connections are on; the helper turns `needs_permission` into `off` as soon as macOS says yes, so the next request switches it on at once. A helper without `permission` keeps the by-hand sentence in the Playback API line and has no button. **Helper 0.5.2 and newer** looks at that permission (macOS's own cheap check, no script and no prompt) before every attempt to switch Remote Connections on: while it is not granted, the state is `needs_permission` at once, the System Events script is not run, nothing counts as a failure and there is no backoff, and a run that still times out while it is not granted is also `needs_permission` (never `failed`/`timeout`); the helper logs one line when it enters the state (`remote switch: needs_permission (Accessibility not granted for Playback Library)`), not one per check, and the next request after the permission is granted switches Remote Connections on without waiting. Earlier helpers (0.5.1) reported `failed` with `timeout` in that case, so StagePilot also reads a `playback_remote` that says `failed`, `off`, `switching` or `user_busy` while `auto` is on, nothing listens and `permission` is `not_granted` or `asked` as `needs_permission`. The Playback section then shows one warning chip, `Playback Library needs your OK on the Playback computer`, above the one button, and while nothing listens on Playback's port it adds `Playback's Remote Connections is off and StagePilot cannot switch it on until you allow it.` The permission is never granted by StagePilot or the helper: only the person at the Playback computer can click Allow.

**Fast switch and a fresh permission reading (helper 0.5.3 and newer).** Up to 0.5.2 the helper pressed the switch through System Events (AppleScript). On Playback 8.5.4 the window has about 320 accessibility elements and System Events needs about 35 ms for every question about one element, so one search took about 20 s and a whole switch more than a minute: it could never finish inside the helper's 35 s hard stop (25 s for the run, 10 s to close the menu again), and every attempt ended as `failed` with `timeout`, even with the permission granted. 0.5.3 does the same walk through the accessibility API itself, in a short-lived child process of the helper (`playback_library.py ax-switch`, started the way `osascript` was, so macOS attributes it to *Playback Library* just the same): it walks the window once per step and reads names only for the elements of the role it wants, finds the menu button (a button named `Menu`, `Main Menu`, `Hamburger` or `Open Menu`, else the button in the top-right corner, never one called Settings, Sync, Network or Log Out), presses it, presses the `Playback Remote` row, presses `Allow Remote Connections`, waits for port 8080 and closes the menu with `Back` or `Close`. The budget is under 10 s on a 317-element window; the run stops itself 4 s before the hard stop and still closes the menu. All guards are unchanged (nobody at the keyboard, not in Edit mode, no dialog or sheet, Playback running, three failures then a 30-minute rest). The System Events script remains only as a fallback for a Mac where the native calls cannot load (`remote_native: false` in `config.json` forces it). Each attempt writes one log line with the time of each step, `remote switch steps: find_menu 0.2 s, open_row 0.4 s, press_box 0.1 s, port 0.8 s, close 0.3 s`, and a warning naming the step that was running when the time ran out; `/health.playback_remote.last_attempt_seconds` is the length of the last attempt (null before the first), and a run that ran out of time is `failed` with the message `Playback's window answered too slowly (step: <name>).` (`find_menu`, `open_row`, `press_box`, `port` or `close`; `unknown` for the old script). The permission reading is also fresh now: macOS answers a long-running process from the state it saw when it started, so a helper that had said `not_granted` kept saying it for days after the person switched Playback Library on in System Settings, until it was restarted. `/health.playback_remote.permission`, the check before every attempt and the answer to `POST /permission/request` now come from `AXIsProcessTrusted` evaluated in a short-lived child process, which is current every time; a reading is reused for 5 s, so `/health` follows a grant or a revoke within one status cycle (well inside a minute) without a restart. That reading asks nothing and shows no window: only the installer and `POST /permission/request` ever ask macOS (no prompt storms). When no child can be started the helper uses its own in-process reading as before.

**Setting a song’s Lyrics Bus template.** When Playback offers ProPresenter templates for a MultiTracks song, choosing one in the song’s settings makes Playback create the lyric cues. StagePilot never writes Playback’s files or database. Its Library Link uses the same controls a person uses on Playback’s screen.

- In **Configuration → Presentation → Presenter Link**, choose **Lyric lines per slide** (Off, 1, 2 or 4). With a number saved, StagePilot checks the open Playback setlist, not another setlist matched to the plan. It keeps the choice for later setlists and uses it in the ProPresenter import. Off is the default. A song on User Cues that already has Lyrics Bus events is left alone.
- Automatic checks wait from an hour before any planned start until StagePilot sees the final service item finish. If the schedule or end of service is unclear, they wait. They also wait until Playback has been stopped for 10 minutes, because a rehearsal is in no plan. **Check now** can check inside that window. Neither path starts a change while a service timer runs, Playback is playing or has been stopped less than 30 seconds, the lights are replaying, or Auto-Presenter is following. The Library Link also needs a full minute without keyboard or mouse activity, Edit mode off, and no open dialog.
- The signed `POST /lyrics-bus` takes `setlist_song_id`, `content_id`, `title`, one-based `position`, `template_lines` and `playback_stopped_for_s`. Helper 0.6.x takes these fields and can only change empty User Cues. Helper 0.7.0 also takes `replace_template: true` to change a different ProPresenter template. The helper checks the setlist row, the song’s name in the window and its current choice before doing anything to its settings. If its card isn’t visible or the song can’t be identified, StagePilot says so. It does not guess or scroll the setlist.
- Playback only tells the helper about the rows of a list that are in view, and **MIDI Out** with **Lyrics Bus** is further down than a song’s settings show at first. From 0.7.1 the helper scrolls that one list (and the list of templates, when it is longer than the window) until the row is in view. It asks the list itself first (a page down, then “show this row”) and turns the scroll wheel only when that doesn’t move it: with Playback in front, the pointer on that list, and the pointer put back afterwards. It takes at most 24 steps or about 15 seconds, checks the song’s name after every step, and stops when the list no longer moves. Then nothing is changed and the window is closed with Cancel. The helper’s log says which way worked (`scrolled_by_page_2`).
- The helper opens Edit, opens the card’s settings, verifies the name, chooses the exact Lyrics Bus row and presses Update. It never presses Play, Stop, Seek, or Submit Request. It runs one screen change at a time, with the existing 60-second screen limit and cleanup. An unfinished change stops the pass; StagePilot doesn’t retry that failure automatically on that setlist. It remembers an unavailable template for the song and leaves it out of later automatic checks until StagePilot restarts or a person presses **Check now**. The helper touches the screen for a song at most once in 10 minutes; the other songs don’t wait for a song that was set or has no template. After a try that was stopped, the check stops at that song too and says how many minutes are left (`recent` with `retry_after_s` and `last`, how the last try ended). A person’s **Check now** sends `check_now: true` (helper 0.7.1) and tries the song again at once; every other guard still holds.
- StagePilot turns each reason of the helper into a sentence that says what to do, for example that someone used the computer in the last minute, that the title in the window doesn’t match, or that Lyrics Bus wasn’t found. It never shows the helper’s own text.
- The helper waits up to 30 seconds for the new cues, and StagePilot reads them back before asking Auto-Presenter to work the song out again. The helper returns `set`, `not_offered`, `refused`, or `failed`, with a reason for the last three. `/health.lyrics_bus` reports `enabled`, `running`, `last`, and `replace` from version 0.7.0. The saved choice IDs are 0 for 1 Line (measured), and presumed 1 and 2 for 2 and 4 Line. The new template must match both the screen and the saved result. For 2 and 4 Line set from empty User Cues, the helper also accepts another new ID and logs it, because those two IDs aren’t measured; StagePilot’s own check then says it couldn’t confirm the choice. The import with the old switch works as before.

**What it never does.** It never writes to Planning Center, never changes the saved scan result (`playback_api` order and lengths) except in the two ways above (the automatic library order, and a press on the button), pairing, timers, ProPresenter, lights or Auto/Record, never sends Playback a command, holds no secret except the key it signs with (credential store only) and fetches a waveform only when a lighting timeline shows that song or a Lightkey recording of that song starts (and then only for a Library Link that has been in use).

**Automatic updates (helper 0.4.0 and newer; the Lightkey helper 0.6.0 and newer).** StagePilot keeps a copy of each helper. When StagePilot starts, and again when a helper that was silent answers, it looks at each helper and, when the one that answers is older than its copy, **sends the new files to it by itself** (`POST /update`); there is no Update-now button. Nothing is sent unless every one of these holds: the switch `helper_auto_update` is not `false` in `settings.json` (there is no control for it; it is on unless that file says `false`, and the field is left out of the file while it is on); the helper says `"updater": 1` in `/health`; its version is older than the copy StagePilot carries; the copy's `SHA256SUMS.sig` is a valid Ed25519 signature of its `SHA256SUMS` by the project's key (StagePilot checks this itself and never sends an unsigned or wrongly signed bundle); the helper's address is on this local network (loopback, private or link-local, and for a name every address it resolves to; the request goes to the address that was checked); and it is quiet: no song is playing in Playback (the Playback API connected or not), the StagePilot song timer is not running and the Lightkey helper is not recording a take. When it is not quiet it looks again every 2 minutes for up to 30 minutes after the start (or after the helper came back), then waits for the next start or the next time the helper comes back. After it sent the files the helper has 60 seconds to say it runs the new version; an error reply, no answer in that time, or a `last_update_error` is a failed attempt, retried after 2 and then 10 minutes, at most 3 attempts per helper per bundled version per run of StagePilot, after which the setup command box is shown again with one plain sentence (`The Library Link could not update itself. Run the setup command on the Playback computer to update it.`). The block's status line says `Updating the Library Link to 0.5.0…` while it does and `Updated to 0.5.0 automatically.` once. A helper older than 0.4.0 (0.6.0 for Lightkey) cannot update itself: it is updated once by hand with the setup command, and then updates itself from then on. The request carries the HMAC (`POST\n<target>\n<time>\n<hex SHA-256 of the body>`, so the body cannot be swapped under a good signature); the key is not what authorizes the code, though: the helper installs only files whose `SHA256SUMS` carries a signature by the project's key (its public half is pinned in the helper and in StagePilot), every file must match the signed list, the names must be exactly the ones the helper takes, the version must be higher than the one that runs, and every `.py` must compile. The helper makes no outbound connection. The helper keeps the previous files (`*.prev`); a small launcher the installer writes (never replaced by an update) puts them back when the new version exits with an error within 20 seconds of starting three times in a row, and the helper then reports `last_update_error`. Signing happens on the release machine only (`node scripts/sign_helpers.mjs --key <pem>`, `docs/releasing-stagepilot.md`).

**It cannot run out of files (helper 0.6.2).** The rig's Library Link once held 242 idle connections, hit launchd's 256-file limit and answered every request with "Too many open files" until it was kicked by hand. Now it raises its open-file limit at start (to 10240, or what macOS allows: 4096, then 2048; a new install also asks launchd for 4096), closes a connection that sends nothing for 60 s, keeps at most 200 connections open (the oldest idle one is closed first, never one at work), and every 30 s a watchdog looks at the open files: above 60 % of the limit it closes idle connections older than 10 s, and if more than 85 % are still open it restarts itself (it stops accepting, gives requests at work up to 5 s, exits, and launchd starts it again; at most 3 times an hour, after that it stays up and says so). Why it restarted is kept in `restart-state.json` next to `config.json` (mode 600) and shows in the next `/health`. The signed `/health` answer carries `"restart": 1` (the bare one too) and `"resources": {"open_files", "file_limit", "connections", "uptime_s", "restarts_24h", "last_restart": {"at", "reason"} | null}` (counts and words only; `restart_held: true` is added while the hourly limit holds a restart back). **`POST /restart`** (empty body, signed exactly like `POST /update`, from the local network only) answers `202 {"restarting": true}` and the helper exits 0 about half a second later so launchd starts it again; `401` unsigned or badly signed, `409 {"error": "busy", "message"}` while a remote switch or a Lyrics Bus step runs, `429` within 30 s of another accepted restart. A helper older than this answers `404`. StagePilot reads these fields and shows them in the Library Link box ("Open files 40 of 4096, restarted by itself 1 time in 24 hours: open files 218/256"); an older helper shows nothing.

**Installing the helper.** See "Setting up the Playback computer" above. A helper installed by hand (version 0.2) keeps working, as `outdated`, and answers any caller on its network, so the bundled helper (0.3.0 and newer) with a key is the way to limit it.

## Live mode

**Live mode (follow updates from the Multitracks in real-time)** is the first thing on Configuration > Playback, off by default. On, it does
what a person does by hand when next week's setlist is loaded and changed (`crates/stagepilot-server/src/live_mode/`). It needs the Library
Link, the Presenter Link and a connected Playback.

`GET /api/v1/playback-api/live-mode` answers `{enabled, state, text, notes}`: `state` is `off`, `waiting`, `working`, `ready` or
`needs_person`, `text` is the one line under the switch and `notes` is what a person has to look at. `PUT` takes exactly
`{"enabled": true}` or `{"enabled": false}`.

**When it acts.** It looks every 5 seconds at Playback's open setlist: its songs, sections, keys and tempo. It acts when that picture has
been the same for 60 seconds, Playback says it is stopped, and it is outside the service (from
its planned start until it is over; the automatic lyric check stops an hour earlier). Any change starts the minute again. It follows only the setlist that goes with the loaded service
plan (by its date, or because a person chose it for the plan) when at least one song is in the plan. A setlist or plan with a past date is
left alone.

**What it does**, in this order:

1. Reads the service plan again and saves Playback's song order (the same as **Scan Playback Songs** with the Library Link).
2. Sets the saved lyric lines, with the waits of **Check now**. After 5 minutes of waiting the songs go in without them, and it says so.
3. Imports into the playlist and section of the last import by a person. When there was none, or that playlist is gone, it makes a playlist
   of its own for the setlist (`January 3rd (StagePilot)`, `POST /v1/playlists`), uses the same one until the setlist is another, and names it
   in the line. It never picks one of a person's playlists by itself. Only songs that are in the plan **and** in Playback's setlist go in, by their
   number in the setlist. A song of only one of the two is named, never added.
4. Gives the row of an older copy to the newest copy. Only a row that StagePilot added for that song in this setlist, that is still as
   StagePilot left it, that is in the playlist once and whose presentation is not on screen. While it is on screen it is tried again every
   minute for up to 15 attempts. When it is not safe, both rows stay and the line says so.
5. Has ProPresenter open each new copy with one click on its row (ProPresenter refuses to trigger a copy it has not opened), checks that by
   reading it (or, as ProPresenter answers 404 for a copy that was just made, by reading which presentation its window shows), and tells Auto-Presenter where the songs are. Never while
   something is on screen or somebody uses the computer: then it waits as long as it takes. At most three tries for each copy that was clicked.

A change of the key alone makes a new copy, because the chords on the stage screen are transposed to it. A key StagePilot cannot read is
named; the chords then stay in the key of the file. A song whose lyric cues Auto-Presenter cannot place (it "cannot tell which clock these
cues use") is named too: Live mode does not click in Playback to change that.

One song that fails does not stop the others. An import is tried 3 times in all, then it waits for the next change or a person.

**Song lengths.** 4 hours after the last change in the setlist, or after Playback last played, the lengths go to the plan they were read for,
through the code of the next section: the length field only, the lengths from before kept for **Restore**, each item checked again before it
is written. Songs with no sure match are left out and named. It happens once for each change; a restart neither loses nor repeats it; it
never happens during the service or after the day of the service.

## Local Network access on macOS

If Scan reports that macOS blocked StagePilot, open **System Settings >
Privacy & Security > Local Network** and turn on every StagePilot entry
(including any other StagePilot entry that is listed), then quit and reopen StagePilot. The
scan result's "Copy diagnostic details" and "Send logs to developer" include the
last scan (networks, probed counts, per-class errors, loopback/gateway self-test).
Backend log lines are `playback_scan_start`, `playback_scan_result`,
and `playback_connect_failed` in
`~/Library/Logs/org.stagepilot.desktop/stagepilot-backend.log`.

**The connection retry and the log.** While Playback cannot be reached (the computer is off, or off the network), StagePilot
tries again every second, and that has not changed. The log does not say it every second. Each address has one
`playback_connect_failed: <what happened>` WARN line (with `host`, `port`, `class`, `step` and `retry_in_ms`) for its first failure
and one when the state really changes: `no_route` and `timed_out` both mean that the computer is not there and count as one state,
and a state that comes back counts once it has lasted half a minute. Otherwise there is a reminder at most every ten minutes,
`playback_connect_failed: <what happened> - still failing (601 attempts since 12:01:04)` (the time is the clock of the
log's own timestamps, UTC). When Playback answers again (its first valid heartbeat) there is one INFO line,
`playback_connect_recovered: connected again after 90 failed attempts since 12:01:04`.


## Explicit Planning Center song-time updates

A scan only saves Playback order and measured lengths. It never writes to Planning
Center. **Update Planning Center** previews the next upcoming plan in the chosen
category; only the subsequent confirmation writes plan-item `length` attributes.
The category menu saves its choice immediately, independently of the settings Save
footer. Upcoming discovery shares the existing lookahead and preferred-time logic.

Measured lengths are rounded to the nearest second, half up, with no difference
tolerance. Equal rounded values, unmeasured positions and non-song items are skipped.
One preview and confirmation covers all measured songs.

The read-only preview expires after five minutes, is single-use and is bound to the
saved scan and category. Every write checks the item again for conflicting edits,
keeps a durable write-ahead undo record and verifies the remote value. Restore skips
items edited since StagePilot wrote them. Uncertain or denied restores retain their
records for a later retry. Credentials are never included in records or results.
401/403 are ordinary permission failures; 429 observes Retry-After once.

If the written plan is the loaded plan, StagePilot requests one `RELOAD_PLAN` and
verifies its durations. A running timer defers reload until idle; this feature
publishes no timer or light actions. Updating another plan never switches the
loaded plan. Permission, conflict or reload failures do not invalidate the scan.

Endpoints under `/api/v1/playback-api/planning-center-lengths`:

- `GET /categories`: active categories (read-only).
- `PUT /category`: `{ "service_type_id": "42" }`, immediate local persistence.
- `POST /preview`: read-only target-plan rows and a short-lived preview token.
- `POST /confirm`: `{ "token": "…", "confirm": true }`.
- `POST /restore`: `{ "confirm": true }`.

**Reorder inside Update Services** (the Song order section has ONE Services button, **Update Services**; there is no separate Reorder button. The reorder is the same code as the AI's `reorder_planning_center_plan_items`). When the **Update Services?** window opens, StagePilot also asks, in the background, whether the same plan is in Playback's order. The plan is the one the song-times preview names: found in the list of services by its category, date and title (the list holds the last 20 days too, so it is not "the earliest plan of the category"). The song times are drawn first and never wait for this answer. Only when all of these hold does the window add a switch under the song times, **Also put the plan in Playback's order**, **on** by default, with the line `N of M items move.` and the items that move (`Moves from N to M`; items that stay are not listed): the Song order scan is read and current (the reasons that grey out Update Services), the window may change things (a Viewer window never sees it), the order answer came, at least one item moves, and it is the same plan. When nothing moves, the order could not be checked (Playback has no setlist for that date, Planning Center refused, the list of services could not be read, no plan matches) or the window is a Viewer, there is no switch and not a word about the order; the song times work exactly as before. **Update Services** then writes the **order first** and the song times second (the times are written by item, so a new order does not touch them; the other way round the order's preview, which covers the item lengths, would be out of date). With the switch off only the times are written. If the reorder is refused, was skipped, or could not be confirmed, the song times are **not** written: one alert line says what happened and that the times were not changed (or that nothing was changed), and the window closes (both previews are single use). If the order was written and the times then fail, both facts are said and **Restore Services** is offered. When no song time changes but the plan is not in Playback's order, the window says so (`No song time changes, so only the order is written.`) and **Update Services** writes only the order. The lines are two: the order's, then the times'. There is ONE restore button, **Restore Services** (it was Restore Services times): it shows while the song times or the order can be put back and puts back everything the last Update Services changed, the song times first and then the order, one line each. A part that cannot be put back is named with its reason (`The song times were not put back: ...`, `The order was not put back: ...`) and the other part is still put back. The order is put back only if the plan still has the same items in the order that was written (item ids and their order only, so the song times written after the reorder do not matter; a person's added, removed or moved item makes it say the plan was changed since and leave it alone). The button is off while Playback plays, a scan runs or Services is not connected. The server also refuses while the timer runs or Playback plays and when Planning Center does not allow the change (`Planning Center did not allow this change...`); the window shows that sentence. A preview is single use and lasts 5 minutes: if the plan changed since (or the preview was used), the window says `The plan changed since this preview. Press Update Services to check it again.` and writes nothing. Nothing is added, deleted or sent to Playback. The saved scan remembers the plan's songs in their places, so after a reorder of the loaded plan StagePilot may say the plan changed and ask for a new scan before the next Update Services.

**Song names inside Update Services** (the same window, a second switch). When the window opens, StagePilot also asks, in the background and for the same plan, which song items are named differently in Planning Center than Playback names them: `POST /api/v1/playback-api/planning-center-titles/preview` with `{plan_id, expected_date, expected_service_type?, expected_title?}` (same guards and error style as `planning-center-order`; 409 while the timer runs, Playback plays or a scan runs). Only a plan item that is paired to a Playback song (the same name, a close name, a pair a person made, or the pair Playback itself gives; never a guess) is looked at, and only when its title is not the same title once case, punctuation, "&" and a "(Live)" ending are set aside (the same rule as the song match), so "Holy Forever" and "holy forever!" are already the same and are not listed. Headers, plain items and items with no pair are never touched. The answer is `{token, plan, count, message, items: [{item_id, old, new}], expires_in_seconds}` (`token` is empty when `count` is 0). The window draws the switch only when `count` is at least 1 and the window may change things, the same gating as the reorder switch (no switch and no error text when the check failed, nothing differs, or it is a Viewer window): **Also change the song names in Services to match Playback**, **off** by default, the line `N song names differ from Playback.` and the list `old → new`, under the reorder switch. With it on, **Update Services** writes the **order first, the song names second and the song times last**: `POST .../planning-center-titles/confirm` with `{token, confirm: true}` checks the plan again, refuses a changed name (`The plan changed since this preview...`, nothing written) and writes ONLY each item's `title`, one request per item, reading every item back. The check behind the token covers each changed item's id and its current title only, so the reorder and the song times written before or after it in the same press do not make it stale. The answer is `{outcome, message, changed, items: [{item_id, old, new, status, message}]}`, each item `done`, `unchanged`, `unconfirmed`, `skipped` or `not_written`. Planning Center may take a song item's name from the song record and ignore the change: when the read-back still shows the old name the item is `unchanged`, never `done`, and the line says `Planning Center kept the song's own name; change it in Planning Center's song.`; nothing is kept to restore for it. A names step that fails or ends `unchanged` never stops the song times (the lines say `The song names were not changed. The song times were updated.`); a reorder that fails stops everything, as before. The old names are kept (the same file as the reorder's copy, never mixed with it), and the one **Restore Services** button also puts them back (`POST .../planning-center-titles/restore` with `{confirm: true}`): the times first, then the names, then the order, one line each; a name is put back only if it still is the name StagePilot wrote (a person's own edit is left alone), and neither the names' restore nor the order's restore is blocked by the other writes. The window also stays usable when **the song times are already in Planning Center** or **the scan has no song lengths**: Update Services is no longer greyed out for those two reasons (every other reason still greys it out), the window says `Planning Center already has these lengths.` or `There are no song lengths in the scan.` instead of the time rows, the switches that have work are still drawn, and when nothing has work it says `Nothing to update.` with only Cancel. The times are never written in those two cases (the lengths confirm refuses as before).

Endpoints under `/api/v1/playback-api/planning-center-order` (same guards as `planning-center-lengths`: the origin rule, the PIN, a Viewer is refused):

- `POST /preview`: `{ "plan_id", "expected_date", "expected_service_type"?, "expected_title"?, "match": "playback_order" }`; answers `{ token, plan, moved, message, note, items: [{ id, title, item_type, from, to }], expires_in_seconds }`.
- `POST /confirm`: `{ "token": "…", "confirm": true }`; answers `{ outcome: done | unchanged | skipped | unconfirmed, message, moved, order_now }`.
- `POST /restore`: `{ "confirm": true }`; answers `{ results: [ ...the same shape ] }`.

Song-scan progress is smoothed locally with a monotonic, time-driven fill. Real
step events raise a blended target without setting the fill directly. The fill
keeps moving below 90% until actual completion, then finishes and briefly holds.
Failure/cancellation never produces a fake 100%. Reduced motion uses small plain
increments; the unknown-count bar omits determinate ARIA values.
