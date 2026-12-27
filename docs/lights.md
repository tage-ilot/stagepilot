# Lighting: OSC and MIDI output

StagePilot's **Lighting** connection sends elapsed-time cues to a lighting
application by **OSC** (primary) or **MIDI** (alternate). Lightkey is the
primary target, and any app that listens for OSC over UDP works. Pick the
method with the **Connection method** switch at the top of the Lighting panel.

Only the saved method fires. When OSC is saved, MIDI cues are disabled, and the
other way round. Cues for the inactive method are kept and return when you switch
back. Saving a method change stops the running timeline and, if the song still has
lights to play on the new method, starts it again at the second the song has reached
(see "Saving Lighting settings while a song plays"). StagePilot never sends both.

A fresh install defaults to OSC. An install that already saved Lighting settings
before OSC existed stays on MIDI, and its MIDI cue maps work unchanged.

## OSC

OSC messages go out over UDP, one message per cue. They are one-shot: there is no
note length or pulse. UDP has no handshake, so StagePilot reports **Sent**, never
Connected, and cannot tell whether the app received a cue. It does surface errors it
can see: a host name that cannot be found, or a socket error while sending.

Settings: **Host** (its full name is *Host or IP (OSC output + Live Link)*: the one host is used for the OSC output and for the Live Link) and **UDP port**. The port is typed in: every
app listens on its own, and StagePilot does not guess one for you. The stored
default is 21600 (Lightkey's port), so a fresh install works with Lightkey on the
same computer, but you can change it to whatever your app expects.

Each OSC cue has an elapsed time, a label, an OSC address (must start with `/`, no
spaces) and optional typed arguments (whole number, decimal, text, true or false).
The **Send test cue** control sends one address and its arguments using the saved
settings.
The card then reads `Sent <address> to <target>.` and keeps that text for 3 seconds
even if the helper link changes meanwhile; a change that arrives inside those
3 seconds is applied when they are over, so the card never keeps a stale state.

### Lightkey setup

1. Lightkey receives OSC over UDP on port 21600 (see the table below). If nothing
   arrives, check Lightkey's External Control settings and the Mac's firewall.
2. Control-click a cue and choose **External Control, Copy OSC Address**.
3. In StagePilot, check the port is 21600, add a cue and paste the address.
4. Use **Send test cue** with the same address to check it.

Two-Mac layout: if Lightkey runs on a different Mac than StagePilot, put that Mac's
IP address in **Host** (the default, `127.0.0.1`,
only reaches the same computer). Both Macs need to be on the same network.

### Finding your app's port

Each app documents its own OSC receive port, and it can usually be changed in the
app, so use the value from the app you are sending to:

- **Lightkey:** 21600 (Lightkey Help, External Control: https://lightkeyapp.com/en/help).
- **Other apps:** look in the app's OSC or network settings for the receive (input)
  port and type it in.

## MIDI

### Two-Mac routing

For the production layout described here:

- StagePilot runs on the iMac.
- Lightkey runs on the MacBook.
- Both Macs are connected to the same reliable wired production network.

On the MacBook, open **Audio MIDI Setup**, show MIDI Studio, open **MIDI Network
Setup**, and create and enable a session. Allow the iMac to connect. On the
iMac, open its MIDI Network Setup and connect to the MacBook session. The
connected session should then appear in StagePilot's **Lighting** output list.

In Lightkey, open **Settings → External Control** and select the network session
under Input. Add a MIDI trigger to a cue, then use **Send test cue** in StagePilot
to let Lightkey learn the selected note. StagePilot intentionally offers MIDI
channels 1–15 because Lightkey recommends avoiding channel 16 for this trigger
workflow.

## Song timelines

Choose a loaded song in **Lighting configuration** and add cue rows. Each row
contains:

- elapsed `mm:ss` from the confirmed song/timer start;
- MIDI note;
- Note On velocity;
- an optional operator label.

StagePilot starts the timeline only after ProPresenter reports that its timer
start sequence succeeded. Stopping or restarting the timer cancels all remaining
cues from the old timeline. A restart creates one fresh timeline at elapsed
`00:00`. Cues beyond the confirmed song duration are not scheduled.

The large dashboard clock counts down the scheduled remaining time. The smaller
clock counts elapsed time up from the same start timestamp.

## Lightkey live link: record and replay

The **Lightkey live link** (in the Lighting panel, OSC only) records what the
fixtures do during a song and puts it on that song's timeline as **look rows**,
which the timeline then plays like any other row. It reads the fixture changes
from [`lightkey-api`](https://github.com/huntrw6/lightkey-api) 0.4 or newer, a
small read-only agent that runs on the Lightkey Mac. Install it there first (its
README covers the one-time macOS permission click). A recording holds fixture
data only: **cues are neither recorded nor replayed**.

The **Lighting card** on the dashboard follows both halves. It says **Connected** while the Lightkey helper is
connected (capture) and the OSC address is open (replay). It says **Ready** while only the replay address is
available and the helper is not connected yet; sending a cue does not change that, because UDP never confirms
delivery. It goes back to Ready if the helper drops, and to Connected again when it returns.

The strip has these controls:

- **Address and Connect.** Defaults to the Lighting OSC host on port 8770
  (`10.30.0.211:8770`). The dot shows *Connected*, *Lightkey is closed*, or
  *Not connected* with the reason. If the answer is "refused", add the wired
  interface to `allow_interfaces` in the agent's config.
- **Record from Lightkey.** While on, the next song's countdown is recorded:
  every fixture change (color, intensity, pan and tilt, gobo, zoom and more) is
  kept with its song time, measured from Lightkey's own DMX output with the
  clock difference between the two Macs removed. A recording finishes when the song
  ends **by itself** (the song clock reaches its scheduled length plus 5 s, so a
  fade-out after the last cue is kept; the ProPresenter timer deliberately keeps
  counting into overrun, so no stop event is needed or expected), when Record is turned
  off mid-song, when a new song starts, on a stop within 2 s of the song's length, or
  when StagePilot shuts down (saved as incomplete; the wait is capped at 3 s, for this song and
  any that are still being saved, so quitting is never held up; what was not saved by then is
  still in the raw recordings folder). Nothing waits for a save: the next song is recorded from
  its own start while the one before it is fitted and saved, and finished songs are saved one at
  a time in the order they were played. The changes are fitted with ramps and effects (see
  Smooth capture), saved into the song's lighting cue map with the normal, serialized save, and the raw
  changes are discarded. **Every capture with at least one fixture change is saved,
  however short;** one with no change is not (`Not saved: no fixture changes ...`), and
  neither is a song whose length is unknown. **A pause never ends or saves a
  recording**, however late in the song: resuming in place carries on. After the
  capture has finished, later changes in the overrun are not recorded and do not
  start another pass.
  The last change of a fixture after the song's scheduled
  end is folded into the final row at the song's length (a fade-out is kept), an oversize change never discards the capture, and moving the
  playhead during a recording does not discard it (see Auto mode). Messages: `Recording <song>.`,
  `Saved N looks (and M loops) to <song>'s timeline.` (`... (fitted loosely: tolerance x2 ...)`
  when the song was too large for the caps and was fitted at a looser tolerance; `... The song
  was very busy, so it was simplified: kept N of M changes.` when it had to be thinned or
  trimmed, see "A song is never lost for size"),
  followed by `Incomplete capture: X of Y seconds recorded; it captures again next time.` when
  more than 10 s of the song were missing, or `(N s of the song were not captured)` after the
  save message of a complete capture that has gaps.
- **Replay | Record toggle.** One two-way control. *Replay* (the default) replays
  the captured lights: saved rows play through the normal timeline scheduler (see
  below). *Record* is for capturing and needs a connected link. Switching back to
  Replay stops the recording first, then turns replay on; if that fails the toggle
  shows the real state and the reason. Replay is paused automatically while Record
  is selected. There is no replay-off switch in the UI; if a settings file or the
  API has `replay` off, the strip says "Replay is off" with a **Turn Replay on**
  button instead of looking as if it were replaying.

### Auto mode (per song)

The strip control is **Auto | Replay | Record**. Replay and Record pin the mode for every
song; Auto decides when each song's timer starts and never changes its mind mid-song:

| Connection (link connected, Lightkey running, fixture stream live, Lighting on; 60 s grace) | Song | Decision |
| --- | --- | --- |
| no | any | replay ("Auto: replaying (no connection)") |
| yes | not fully captured, incomplete, or manual-only | capture ("Auto: capturing this song") |
| yes | fully captured | replay ("Auto: replaying (fully captured)") |

A pass is *fully captured* when the **total** of the song it recorded is at least its
length minus 10 s (a 10 s margin, not a percentage; on a song shorter than 20 s, at least
half of it) and it has at least one lighting change. **Where the missing seconds are does
not matter**: a link or fixture-stream drop of any length, a pause, a small seek, a
restart and a late start are all just gaps. Only seconds when the timer ran and the
connection (API linked, Lightkey running, fixture stream live) was live count as
recorded; the stretches recorded are kept as a set, so a stretch recorded twice counts
once. Anything else with a change is saved as
**Incomplete capture** (the Songs strip shows "Incomplete capture"; a complete one shows
"Fully captured"), however short, and the strip says `Incomplete capture: X of Y
seconds recorded; it captures again next time.` (X is the total recorded). A complete one
with gaps says `Saved N looks to <song>'s timeline (6 s of the song were not captured).`
`capture.coverage_seconds` is that total, so a pass replaces a stored
partial only if it covers at least as much, and never replaces a complete capture. A pass
with no change is not saved and the song stays not captured. A song whose length is
unknown cannot be judged and is not saved (unchanged).

Moving the playhead no longer discards a pass. Seeking forward leaves the skipped stretch
as a gap and the pass goes on. Seeking back, or restarting the song, records the same
stretch again and **the latest recording of a stretch wins**: the earlier changes inside it
are dropped and the stretch counts once. Every stretch after a gap (link drop, seek, resume
after a pause) starts with a snapshot of the current value of every fixture property, so a
value that changed during the gap is right from the first moment of the stretch, and replay
holds the last value across the gap (samples more than 0.5 s apart are never joined). A
pause is not a gap in song time (the clock stops); changes made while paused are caught up
by the snapshot taken at the resume. The explicit **Reset position** still discards the pass and
Record off finishes and saves it. Older cue maps whose captured rows have no status count as
incomplete and are captured again. To re-capture a fully captured song, pin Record or
Clear it. An old settings file with no `mode` loads as Auto; `replay` stays the master replay switch (`false` replays nothing in any mode). Record is set through the recording switch and is not saved by the settings route.

Saving replaces only that song's `source = captured` rows. Rows you added by
hand stay. Captured rows are labelled `Look - N fixtures` and have no colour.
An old `lightkey-takes.json` is **ignored**: it is not read, rewritten or deleted
(delete it by hand once you have re-recorded).

### The starting look: every light, saved with every song

A recording only sees fixture **changes**. A house or front light that the operator sets with a
Lightkey preset before the song and that does not change during it never produced a sample, so
it was not in the song and the replay could not recreate the picture (on 2026-11-08 the saved
songs Elohim and Ever Be touched 35 and 32 of the 66 fixtures; the other 31-34, the house and
front lights, were whatever the presets happened to be).

**The rule.** When a recording pass begins, StagePilot takes the relay's current state of
**every** fixture and stores it as the song's **starting look** at song position 0, as the
first `Look - N fixtures` row of the song (the same row and message form as any captured row,
so the timeline, editing and replay treat it like a first look). Fixtures that change later keep
this value as their first value. Which properties are stored is decided from the property
names, with no fixture names anywhere:

| Class | Property names (compared without case) |
| --- | --- |
| level | contains `dimmer`, `intensity`, `fog` or `haze` |
| colour | `color`/`colour`, anything containing `white`, `amber`, `uv`, `lime`, `red`, `green`, `blue`, `cyan`, `magenta`, `yellow`, `indigo` |
| position | starts with `pan`, `tilt`, `zoom` or `focus` |
| wheel | starts with `gobo`, `prism`, `frost`, `iris`, `wheel`, or `color` plus digits (colour wheels), without `rotation`, `mode` or `angle`; stored only when **in use** (not 0, `false`, empty, `open`, `none`, `off`) |

Names containing `speed` and everything else (`lit`, `off`, `command`, programs, macros,
built-in effects, strobe) are not part of a look. A fixture that **never changes in the song and
is dark at the start** (every level is 0, or, with no level, every colour is black) keeps only
what keeps it dark: its levels, or its colours when it has no level. Every other fixture is
stored with all its appearance properties above.

For the real 66-fixture rig (the 31 house/front lights static, 35 other fixtures changing every
property once) the first look holds **154 values on all 66 fixtures**: 49 values from the 31
static fixtures (15 of them dark and reduced to their dimmer or colour) and 105 from the 35 that
change. If nothing changed in a song the whole rig would be 102 values. The first look of the
154-value pass leaves at once, in 11 OSC bundles of at most 16 values, on the simulated clock
of the tests (nothing is sent before song position 0); it took 0.77 s at one packet per value
5 ms apart (the old 200 packets a second), and the dark-fixture rule above is what kept it
under a second then. The capture line shows
`Starting look of 66 lights saved.`; the capture records the count in the optional
`capture.start_lights` (an older build ignores the key).

The starting look counts toward the per-song caps like any other row. When the relay's state
cannot be read (nothing was reported at the start) the capture is saved exactly as before and
the status says `Saved N looks to <song>'s timeline. The starting look of the other lights could
not be read.` (`capture.start_lights` is then 0). A capture is never blocked or discarded
because of this. If the recorder begins late (the stream was not live at the start of the song)
the starting look is taken when recording begins and stamped at that song position. The same goes
for a countdown that starts more than 2 s into the song. The seconds before it are not counted as
recorded, so a capture that misses more than 10 s stays incomplete.

**Songs captured before this change** have no starting look (`capture.start_lights` absent).
With Record off they replay exactly as before and are never touched or re-recorded; the
Lighting screen says `Recorded before the starting lights were saved. Record this song again to
include the house lights.` Auto counts such a capture as it always did (a complete one replays):
Auto with Record off never starts a recording on its own for this, so a show is never surprised.
To include the house lights, arm **Record** (or pin it) and play the song: a complete pass
replaces the old capture (a partial pass never replaces a complete one).

### Saving a long recording shows on screen

A busy song takes a while to fit after it ends (about 9 s for the 336 s, 66-fixture rig song;
35-45 s for a busy 20-minute one). The Lightkey status (`GET /api/v1/lights/lightkey`) carries
`saving: {song, started_at}` (UTC, RFC 3339) from the moment the fit starts until the save ends,
left out the rest of the time. The Lighting card shows `Saving the recording of "<song>"...` with
a pulsing dot (still when the system asks for reduced motion) and "A long, busy song can take up
to a minute. The recording is not lost." When it ends the field is gone and the closing message
is already up: `Saved N looks to <song>'s timeline.` on success, and on failure the same
`Could not save the looks to the timeline. ...` as before. A recording that is thrown away before
any fit (`Not saved: no fixture changes were recorded for <song>.`, too short, discarded) never
says "Saving". While another song plays, `saving` still names the song being saved and
`recording_song` the one being recorded; a message that has no song in it then starts with the
title of its song (`<song>: Could not save the looks to the timeline. ...`). The mark is cleared by a guard, so it cannot be left on after an early return.

### Smooth capture: ramps and effects

A recording is fitted, not thinned. Lightkey's DMX output arrives as samples 2 to 25 ms
apart; a song is 50,000 to 110,000 of them. The fit turns them into a few hundred timeline
items that replay with smooth motion: straight-line **ramps** ("this changes over N
seconds") and **effects** (a repeating pattern, stored once as a loop). The old Fine /
Normal / Coarse **Detail** no longer changes anything: `lights.lightkey.detail` (the API's
`detail_level`, or `detail`) is still accepted, stored and returned exactly as before so an
older client and saved settings keep working, but the fit ignores it and the status
messages no longer mention it.

**Rows with a fade.** A look row may carry `fade_seconds` (default 0, left out of the
saved file while 0, so every row saved before this change loads and saves back
unchanged). Every message in the row reaches its value over `fade_seconds`, starting at
the row's `at_seconds`, in a straight line from that address's value just before the row.
Options, text, a changed argument count and an address with no earlier value step at the
row's time. A row that starts while an earlier ramp of the same address is still running
continues from where that ramp is (no jump). Rows at the same time apply instant ones
first, then ramps. Row times and fades are stored to the millisecond (hand-made instant
rows stay on the 0.1 s grid).

**The capture is cleaned before it is fitted.** A rig delivers a fade as a 40 Hz stream, but the
arrival times are smeared (about half of the events of an address arrive 0-5 ms after the
previous one) and now and then an older value flashes back for a moment. A chase that repeats
exactly then never looks the same twice, no loop matches, and a 7-minute song of 16 chasing
fixtures came to over 40,000 rows. So the fit first cleans every CONTINUOUS address (dimmer,
colour, pan/tilt and other angles, zoom, focus, frost, iris): one value per 25 ms (the last
change in each 25 ms, at its own time), then the median of each value and its two neighbours,
and a change is kept only when the value moved by more than a tenth of the tolerance since the
last one kept (0.003 of a level, 0.15 degrees: below one 8-bit step). A step, a fade and a
pulse of two frames (50 ms) or more survive; a flash of one frame goes. The first and the final
value of every address stay. Options, text, bools, a changed argument count and gobo, shutter,
strobe, macro, prism and wheel-like values are never touched. The raw recording on disk stays
raw: `refit_recording` reads the raw file and cleans it the same way, and the reconstruction
metric below compares with the raw samples.

**Clean up glitches (a song that is already saved).** Songs captured before the capture was
cleaned carry brief flashes in their rows (a value goes back to an older value for a frame or
two and returns); a replay plays them faithfully, so they show as jerks, and the raw recording
of an old song is gone. **Clean up glitches...** (Lighting timeline toolbar, only for a song with
captured rows, OSC) repairs the saved rows instead. It plays the rows on the 25 ms grid, per
continuous address, and finds the flashes outside the windows of loops: an excursion of one to
three frames (75 ms) that leaves the value, or the line the value is on, by more than 0.05 (2.5
degrees) and comes back to it, unless two or three frames are level with each other (a pulse of
that length stays, a step stays). Only the addresses that have a flash are changed: their flash
frames are put on the line between the frames around them and their rows are fitted again
(tighter than a capture, at half the tolerance, so the song stays within one tolerance of the
original away from the flashes; an address that would not is left as it was). Every other
message of every row is kept as it was, **loops are never changed** (the repair is only the
rows layer), and `manual` and `edited` rows, and every address they name, are never touched.
It asks first ("Found 312 flashes on 16 lights in <song>. Remove them? You can Undo."; nothing
runs by itself), saves the result as a normal new revision and says what it did ("Removed 312
flashes; 8,420 rows became 6,100."); the toolbar's one step of **Undo clean-up** puts the old
rows back, with the song's "changed by hand" flag as it was (the cue-map PUT takes an optional
`captured_edited` for that). Backend: `POST /api/v1/lights/lightkey/clean-glitches`
`{song_key, apply?}` (a count without `apply`); logic in `lightkey_repair.rs`.

**The ramp fit.** Per address (`/fixture/<name>/overrides/<property>`), the samples are fitted
with a greedy piecewise-linear line through the samples:

| Property | Largest error |
|---|---|
| level (dimmer, zoom, focus...) and each colour channel | 3 % (0.03 of the 0..1 range) |
| angle (pan, tilt, ...Angle, rotation) | 1.5 degrees |

A ramp is at most 60 s long. Samples more than 0.5 s apart are never joined: the value is
held and then steps ("hold then step"), so an idle stretch never becomes a fake ramp.
Wheels, options, text and bools never interpolate; they step when they change. A segment
under 0.1 s whose change is inside the tolerance is an instant step; a short but larger move
keeps its true short fade so the error bound holds. A flat stretch makes no row (the next
ramp starts from the held value). Values are stored to 4 decimals.

**Grouping.** Ramps and steps of one fixture that start within 20 ms of each other and last
the same time share one row (a colour and a dimmer that fade together are one row); rows of
different fixtures that are exactly identical (a chase at zero offset) share one row too.
The row is labelled `Look - N fixtures`.

**Effects.** Most of a busy song repeats: a mover's pan sweep is a triangle wave, a pixel
bar pulses with a period of 4 s, and a chase is the same loop at different phase offsets.
Such a window is stored as ONE item in the song's `effects` list:

```json
{"id": "...", "label": "Loop - 4 fixtures, 8 s", "start_seconds": 104.7,
 "end_seconds": 255.0, "period_seconds": 8.0, "source": "captured",
 "members": [{"fixture": "Z3"}, {"fixture": "Z2", "offset_seconds": 2.628}],
 "cycle": [{"at_seconds": 0.0, "property": "panAngle", "value": [-58.2], "fade_seconds": 4.0},
           {"at_seconds": 4.0, "property": "panAngle", "value": [41.0], "fade_seconds": 4.0}]}
```

Inside `[start_seconds, end_seconds)` every member plays the `cycle` at phase
`(t - start - offset) mod period`, and it overrides the rows for the properties named in
`cycle`; outside the window the rows apply. Each cycle step ramps to its `value` over
`fade_seconds`, from the value the previous step of the same property ended on (the first
step starts from the last step's value, so the loop closes). Effects with a different
shape are separate effects. An effect list is optional: older cue maps have none and load
unchanged.

**Patches: a loop with small changes on top.** A chase that repeats MOSTLY (one cycle is
brighter, a pulse is dropped once, a fixture joins late, a hit falls between two cycles, the
level drifts) is still stored as one loop. What differs is a list of `patches` on the effect,
one per stretch where one member's one property does something else:

```json
"patches": [{"fixture": "Z3", "property": "dimmer", "from_seconds": 140.2, "to_seconds": 142.1,
             "steps": [{"at_seconds": 0.0, "value": [1.0], "fade_seconds": 0.25},
                       {"at_seconds": 1.6, "value": [0.0], "fade_seconds": 0.3}]}]
```

From `from_seconds` to `to_seconds` (song time, inside the window) the patch plays that
address and the loop is silent for it; its steps are ramps like a cycle's (`at_seconds` counts
from `from_seconds`; a step ramps from the one before it, the first from the value the loop
itself has at `from_seconds`, so a patch starts on the loop's own value and detection ends it
on the loop's value too: no gap and no jump). Outside every patch the loop plays. The address
stays "driven by an effect" through a patch (rows still do not apply there, an operator
take-over, a seek into the middle of a patch and the first look work as for a loop), and the
edges and instant steps of a patch are instants the replay never misses. Patches are
optional: a file without them reads and writes unchanged, and an older build that does not
know the key ignores it and plays the plain loop (the changes are lost from that build's
replay, and from the file if that build saves the song). The timeline's loop band says
`4.0 s loop x 16 fixtures (+12 changes)`, and the loop's row lists the changes under the
loop like its steps. They are not edited by hand: removing a loop removes its patches.

Detection (`lightkey_effects.rs`):

1. Every numeric address is resampled to 50 ms and compared with itself `T` earlier for `T`
   from 1 to 30 s: a point matches when the two values are within twice the tolerance and
   the value moved by at least four tolerances during that period. The longest window where
   60 % of the points match and which holds at least three cycles is the loop (a loop may
   carry patches, so it need not repeat cleanly; among near-equal periods the one with the
   most matching points wins, then its fundamental over its multiples). Up to three windows
   per address, so a loop that stops and starts again is found twice. The period is refined
   to the millisecond.
2. Properties of one fixture with the same period are joined; fixtures with the same
   properties, a period within 2 % and overlapping windows are clustered, each fixture's
   phase offset found by sliding its series against the first one's and refined on the raw
   samples. The period is refined on the cluster as a whole (the value that lines up the
   cycles of all members best).
3. The cycle is the per-phase median of all members and all cycles, fitted with ramps at
   half the tolerance and closed into a loop. Outlier cycles do not move it.
4. **Patches** (`lightkey_patches.rs`). Per member and property the recording is compared
   with what the loop plays, every 25 ms. Where they differ by more than twice the
   tolerance for more than two frames the stretch becomes a patch: stretches closer than
   eight frames are one, the patch runs from the last good frame before to the first good
   frame after, and the recording over it is fitted with ramps at half the tolerance (the
   first value is the loop's value there, and so is the last unless the patch ends the
   effect's window). Neighbouring patches of one address are joined into one when the joined
   patch has no more steps than the two (a fixture that is dark for a minute is one patch,
   not one per cycle). A stretch where the loop plays nothing like the recording is a longer
   patch, never a reason to give the loop up.
5. **Acceptance by reconstruction.** The effect is evaluated with the same evaluator the
   replay uses and compared with the raw samples of every member at 25 ms. At least
   98 % of the window must be within twice the tolerance for every member (patches
   included). Several windows of the loop are built with their patches (the whole one,
   without a lead-in where the effect is dark or still before the chase starts, trimmed to
   the best stretch where the loop alone holds) and the one that saves the most steps wins
   (a patch step counts double against a plain ramp segment, so a lead-in stays rows); the
   stretches cut off are tried again as windows of their own. A member whose patches cost
   more than 60 % of the ramp segments it would need as plain rows, or that is still not
   reproduced, leaves and is tried on its own. An effect must also be worth it: its cycle
   steps plus its patch steps must be at most 60 % of the ramp segments the same window
   needs as plain rows.
6. Whatever is not accepted stays plain ramps for that window, so the rest of the fit is
   exact (see below).

False-positive guards: a flat stretch never matches; a slow monotone fade does not match
itself one period earlier (it either moved too little to count as moving or too far to be
within tolerance), so it is never an effect; a window under three cycles is never an
effect; two overlapping loops on one address match no period at 60 % and stay ramps; an
effect whose period drifts is cut by the acceptance into windows that hold or falls back
to ramps; a recording that repeats too little for loop plus patches to cost at most 60 % of
the ramps stays ramps (a level that drifts by more than a few tolerances needs a patch in
every cycle and does not pay).

**Reconstruction metric.** `cargo run --release -p stagepilot-lights --example smooth_report -- takes.json`
rebuilds every address at 25 ms from the saved rows and effects (with
`lightkey_curve::Timeline`, the evaluator the replay is built on) and compares it with the
recorded samples (linear between samples at most 0.5 s apart, held otherwise). It prints,
per property class (angle, dimmer, colour, other level), the maximum error, the 99th
percentile and the share of time over the tolerance and over twice the tolerance, outside
and inside effects, plus every effect (period, window, members, phase offsets), the item
counts and the JSON size before and after, and which series stay plain ramps and why.
Acceptance: outside effects the largest error is at most the tolerance; overall the 99th
percentile is at most twice the tolerance. Over the two real takes (below) both hold; inside an
effect up to 2 % of the moments can be further off (the report prints the maximum).

**How a song fits, rows against loops.** `cargo run --release -p stagepilot-lights --example loop_report -- --saved cue_map.json`
(or `--recording take.json`, a kept raw recording) fits a saved song's 25 ms replay, or a raw
recording, the way the app does and prints rows, messages, loops (and their members), cycle
steps and patch steps, then, per property class, the share of 25 ms samples where the fitted
song's replay is further than one tolerance and than two from the original (against the
recording cleaned of flashes, as the fit sees it, and as it was). It reads the file and writes
nothing.

**Caps.** `fade_seconds` 0 to 600 s (a captured ramp is at most 60 s). Per song: **50,000
rows and 600,000 messages** (256 messages per row, a longer row is split), **1,000 effects**,
256 members per effect, 4,096 cycle steps per effect and **250,000 cycle steps** per song, a
period of 0.1 to 600 s, at most 8 numbers per step; patches: 100,000 per effect, 4,096 steps
per patch and **250,000 patch steps** per song. (Before this change the caps were 1,000
rows, 15,000 messages, 200 effects and 20,000 steps; a busy 5-minute song on a 66-fixture rig
is about 11,000 rows as recorded.) A song that would still pass a cap is never dropped, see
the next section.

### A song is never lost for size

When a recording ends, its raw changes are first written to `lightkey-recordings/` next to
`settings.json` (`<song key>-<UTC time>.json`, the newest 5 files and at most 300 MB; a
folder that cannot be written is logged and the save goes on), then fitted. If the fit is
over a cap it goes down this ladder and stops at the first stage that fits (at most 13 full
fits; a fit budget of 30 s sends a slower song straight to the last stage):

1. **Exact** (tolerance x1): the normal case. `Saved N looks to <song>'s timeline.`
2. **Looser tolerance** x2, x4, ... x32: only ramps get fewer. The smallest result is kept and a
   looser fit that is not smaller is never taken. Stops when two doublings in a row gain less
   than 5 %. `... (fitted loosely: tolerance x4, the song was very large).`
3. **Thinning**, T = 0.1, 0.25, 0.5, 1, 2, 4, 8 s: per address, changes closer than T collapse
   to the last value in each T-window. The song's final value of every address stays.
4. **Trim**, the guarantee: chunks (a step with the ramps that follow it, or at most 8 items of a
   long ramp chain) with the smallest effect (size of the change times the time until the next
   change) are dropped, busiest addresses first, until the song is inside the caps; then loops
   with the least effect. A ramp is never left half removed: a kept chunk that continues a ramp
   whose chunk before it was dropped gets one step to the value that part ended on, so no ramp
   starts from a value that is gone. The final value of every address stays. A song is only ever dropped by a real storage failure.

Stages 3 and 4 say so: `Saved N looks to <song>'s timeline. The song was very busy, so it was
simplified: kept N of M changes.` (M is what the exact fit needed). The saved capture records
it in `capture.simplified` (`stage`, `tolerance_scale`, `thin_seconds`, `trimmed`,
`kept_changes`, `recorded_changes`; absent on a normal capture and on files from before; an
older build ignores the key and writes it back). The log line `lightkey_looks_saved` carries
`stage`, `scale`, `thin_seconds`, `trimmed`, `raw_changes`, `fits` and `fit_ms`. If the
timeline already holds other rows that leave less room than the caps, the capture is trimmed
further and saved again. A storage failure reads `Could not save the looks to the timeline. The
raw recording is kept in <folder>.`

**Loops at a looser tolerance.** The distance a value must move to count as a loop stays at the
base tolerance: it used to scale with the fit, so at x8 "6 tolerances" was more than the whole
0..1 range, no loop was found and the song grew (2,916 rows at x4, 13,483 at x8). Loop
matching itself uses at most x4.

**What "simplified" means.** The song was busier than a song can be stored, so StagePilot kept
the changes that matter most and left out the smallest ones. Everything the song does is still
there (the same looks, ramps and loops, the same final value of every light); only some small,
quick changes between them are gone, so replay is a little less fine-grained. A capture that
fits as recorded is not simplified and shows no note. In the Lighting card the capture line
says so beside the count, for example `552 captured items (546 ramps/steps, 6 loops) on this
song. Simplified: 6,200 of 11,400 changes kept.` (`kept_changes` of `recorded_changes`). To get
every change back, record the song again with fewer moving lights, or refit the raw recording
(below) on a computer with the source.

**Where the raw recordings are.** `lightkey-recordings/` next to `settings.json` on the
StagePilot computer: one `<song key>-<UTC time>.json` per finished recording, the newest 5
files and at most 300 MB in all (older ones are deleted when a new one is written). Copy the file
you want before you record more songs.

**Analysing a bad song offline.** `cargo run --release -p stagepilot-lights --example
refit_recording -- <file> [--old-caps] [--no-budget]` loads one raw recording and prints every
fit of the ladder (stage, scale, thinning, rows, messages, loops, steps, milliseconds) and where
the song ends up. Operator: copy the newest file from `lightkey-recordings/` to a computer with
the StagePilot source and run it there; it only reads the file and changes nothing. Developer:
`--old-caps` replays the ladder with the old limits to compare, `--no-budget` ignores the 30 s
fit budget so a slow song's real result can be seen.

**While recording.** The recorder holds at most 1,000,000 changes of one song (about 170 MB).
Past that it thins what it holds (per address, per window, last value wins; the window starts at
20 ms and doubles) and carries on with that window: a 20-minute song with 200 addresses
changing every 20 ms ends as about a million changes, never a crash or unbounded memory.

Real takes (two songs of 255 s and 290 s, 109,353 and 50,800 raw samples; the take
files are not in the repository). All numbers come from the report tool:

| | Unstoppable God (255 s) | Able (290 s) |
|---|---|---|
| Raw samples | 109,361 | 50,832 |
| Before (thin + merge at 0.5 s) | 439 rows, 7,398 messages, 1,124,595 bytes | 387 rows, 3,631 messages, 431,855 bytes |
| After (ramps + effects) | 537 rows (1,205 messages) + 9 effects (62 cycle steps) = 546 items, 257,437 bytes | 303 rows (799 messages) + 9 effects (54 cycle steps) = 312 items, 139,345 bytes |
| Max error outside effects (angle / colour / dimmer) | 1.486 deg / 0.030 / 0.030 | 1.443 deg / 0.008 / 0.030 |
| p99 error overall (angle / colour / dimmer) | 2.05 deg / 0.022 / 0.026 | 0.47 deg / 0.005 / 0.030 |
| Inside effects, points beyond 2x tolerance (angle / colour / dimmer) | 1.56 % / 0.68 % / 1.23 % | 1.71 % / n/a / 0.59 % |
| Plain-ramp sanity (script numbers reproduced) | 8,322 segments, longest 4.0 s | 2,727 segments, longest 3.2 s |

**Replay.** The next section ("Smooth replay") says how a captured song plays back. Real
playback on a Lightkey rig is not verified yet.

**Editing.** Rows and effects are separate lists. Saving a song's cue map from the
timeline (the cue-map `PUT`) changes the rows and keeps the effects the song already has: a
row edit, a deleted row or a merge never changes an effect. A new recording replaces the
captured rows AND the captured effects (rows and effects added by hand stay). Rows keep
their `fade_seconds` through every save; editing a row's time moves where its ramp starts
and leaves the fade alone.

### Smooth replay: ramps, effects and the message budget

Replay plays a song's rows and effects with the same evaluator the capture report uses
(`lightkey_curve::Timeline`): the value of every fixture property at song position `p` is a
pure function of the rows and effects. Nothing is accumulated, so **seek, resume and a
re-sync are all the same thing: evaluate at the new `p`**, send what differs from what was
last sent, and carry on. Pause, stop, reset and the end of the song stop the engine and
**clear nothing** (the held-fixture rules above apply unchanged).

**Which songs.** A song with at least one row with a `fade_seconds` above 0, or with an
effect, is played by the engine. A song captured before smooth capture (no fades, no
effects) is played exactly as before: one packet per row message at the row's time less
45 ms, paced 5 ms apart, nothing in between (a test with an old-style map pins this).

**One scheduler tick** drives everything. There is no task per fixture. While nothing moves
the engine sleeps until the next row, ramp end, effect start or end or instant step of an
effect (it does not tick at all when none is left). Per tick, for every address:

- A **step** (an instant row, the end of a ramp, the first look after a start, seek or
  take-back, an effect starting or ending, an instant step inside an effect's cycle) is sent
  at once, at its exact time (the same 45 ms lead as a look row), whatever the budget.
- A running **ramp** is looked at every 25 ms (40 Hz, `FAST_TICK_SECONDS`; it was 50 ms) and
  sent only when its value moved by at least **one DMX step of its property** since the last
  send: 1/255 for levels and colours (8 bit), 540/65535 degrees (about 0.008) for angles (16
  bit). A 60 s dimmer ramp from 0 to 1 is therefore about 240 messages, not 2,400. Lightkey's
  output saturates at about 45 updates a second per address, so 40 Hz shows everything it can.
- An address driven by an **effect** is looked at every `effect interval` (25 ms, up to
  125 ms = 8 Hz), with the same one-step rule.
- A value that is still moving is sent as it will be half a tick later (the middle of the
  time it will be held), and **half a DMX step higher**, because Lightkey truncates to the
  DMX resolution. A value at rest is sent exactly.

**Budget.** At most **2,500 messages per second** leave (`MAX_MESSAGES_PER_SECOND`; it was 200
packets a second, one message per packet 5 ms apart, and busy songs ask for 1,000 to 2,300).
A token bucket (2,500 per second, burst 125 = 50 ms) decides what a tick may send: steps
always go out (they only use the bucket up), then ramps, then effect values, the largest
change first. When effect values had to wait, the effect interval grows towards 125 ms (8 Hz)
and shrinks back when the budget has room; ramps keep 40 Hz. Beyond that a busy second simply
sends the biggest changes first. The number comes from the rig (49 fixtures, from the iMac
over the network and on the Lighting Mac): Lightkey followed 200, 400, 800 and 1,600
messages a second to one fixture without lag, and with 49 fixtures all driven at once it
stayed clean up to **4,900 messages a second**, saturated its output at about 45 updates a
second per address, and broke near 9,800 (a delay of 390 ms). 2,500 keeps a margin, and the
Sunday songs' demand with the 40 Hz tick is a 99th percentile of 1,166 to 1,552 a second and
a maximum of 2,288. It is a named constant (an engine can be given another budget and tick
with `ReplayEngine::with_budget`; no setting and no UI yet).

**OSC bundles.** What one tick has due leaves **at once, as OSC bundles of at most 16
messages** (`MAX_BUNDLE_MESSAGES`, `plan_bundles`), not one packet per message 5 ms apart: a
bundle is `#bundle`, the time tag "immediately", then every message with its size; Lightkey
applies the messages as the packet arrives (rig test: 2 and 4 fixtures per bundle, 400 bundles
a second). The order of the queue is kept (steps first, as before), a bundle **never holds two
values of one address**, the consecutive messages of one fixture stay in one bundle when they
fit, and one message alone is sent as a plain message. 16 messages of a colour are about 1 KB,
one UDP packet. A failed bundle is retried once, like a message, and every address of it is
sent again at the next tick if the retry fails. Rows that are not part of the engine (the old
row-by-row path, a re-sync, the clears of a release) still go one message per packet, 5 ms
apart (`MIN_SEND_GAP`).

**A very busy song (shared budget).** When a song asks for more than the budget, the plain
rule above lets the ramps (colour rows) have all of it and the loops get nothing: on a saved
busy song (6,999 rows, 7 loops, 36 loop addresses; 20 s to 80 s) at the old 200 a second it
was 11,998 packets, 326 steps, 11,672 ramp and **0** loop values. The three Sunday songs fit
under 2,500 a second now (see the numbers below), so this rule only matters for a song that
asks for more still (a bigger rig, or a lower budget). So the engine
watches how much each class (ramps, loops) gets of what it asks for (a due value counts as one
request per 50 ms, or per effect interval for a loop). When a class gets less than a tenth of
what it asks for **for more than 2 seconds**, the song is *very busy* and the budget is shared
instead of ramps first:

- **Effects get at least 35%, ramps at most 65%** while loops are waiting; a share one class
  does not use goes to the other, and a song with only ramps (or only loops) may still use
  everything. Steps (and the first look) still always go out first.
- **Nobody is left out.** Inside the shared budget an address that has waited 100 ms goes
  before the others, oldest first, and the biggest change still goes first among the ones that
  have not. At the old 200 a second the turns came round in about a quarter of a second: on
  the saved busy song, over 55 s, every one of the 36 loop addresses was sent 3.4 to 4.0 times
  a second (it was 0) and each of the 16 colour ramps 4.0 to 4.1 times a second (it was 12 to
  13), 64% of the packets went to the loops and 33% to the ramps.
- **The song is simplified evenly** (every light updates less often than recorded) and
  `GET /api/v1/lights` says so: `replay_load` is `{ "busy": bool, "served_percent": number }`.
  `busy` is true from the moment the song has been very busy for more than 2 s until the load
  has been back within reach (every class served at least 85%) for 4 s; `served_percent` is the
  packets sent over the packets asked for in the last second or so (ramps and loops together),
  rounded. The Lighting panel shows one line while it is busy: *This song is very busy: some
  lights update less often than recorded.* The field is left out while nothing is being replayed.
- **A song that fits never leaves the plain rule.** The shared rule starts only after those 2
  seconds. The two real songs of the 2026-11-08 service (Ever Be, 23,922 messages in 320 s;
  Elohim, 29,771 in 450 s; they were 11,075 and 14,822 at 200 a second, with 1,854 and 1,399
  effect values slowed down, and none is slowed now) never reach it, and a test
  (`replay_budget`) replays both and compares every count and the order of every message.

**Pacing queue.** Between the ticks and the sender sits one priority queue: **steps
leave first, then ramp values, then effect values, oldest first inside a class**. A ramp or
effect value that is still waiting when a newer value for the same address is queued is
**replaced** by it (only the latest value of an address matters and a stale value is never
sent after a newer one; the replacement keeps the place of the value it replaces). Two steps
of one address are both kept, in order. The tick runs on time and the sender empties the
queue into bundles as soon as it has been filled (it waits only while a paced row or re-sync
is still leaving), so a step that arrives behind a long run of effect values goes out in the
same instant, first. A look change that touches 98 values is 7 bundles, no longer 98 slots of
5 ms (485 ms). **No pattern addresses** (`P{1,3,5}`): not shown to work with Lightkey's
fixture overrides.

**Step bursts start before their row.** (This was the answer to one packet per message 5 ms
apart, where a look of 99 values took 490 ms. With 2,500 messages a second and bundles it
only applies to a very big look.) The schedule is known in advance, so a burst that would take
**longer than 40 ms at the budget's pace** (more than 100 values, `(n - 1) x 0.4 ms`;
`STEP_BURST_MIN_MS`) is **started early so that its middle lands on the row time**: it starts
`(n - 1) x 0.4 ms / 2` before the row (30 ms for 154 values, 60 ms for 300), never more than
`STEP_LEAD_MAX_MS` = **300 ms**, and, since the values leave together in bundles, the whole look
leaves that much early (an engine can be given another value with
`with_step_lead_max_ms`, 0 = off; a per-song setting is meant to use that later; no UI).
Single steps and small bursts keep exact timing. Rules:
- *Order inside a burst* (fixed): dimmer / intensity, then colour, then other levels and
  options, then angles (pan, tilt, ...); by address inside a class. A step burst of several
  rows is sent in row order.
- *Never* before the song position of the tick (so not before position 0, and a resume or a
  seek, which builds the engine at the new position, never sends values of rows already
  past), *never* before the previous burst has left the pacing (a later row never overtakes
  an earlier one; rows closer together than a burst takes are late rather than early), and a
  small row right before a big burst that would start before it is sent together with that
  burst. A position that goes back on the same engine forgets what was sent early.
- The fixtures of an early burst are **held** at the row's values until the row time: their
  ramp and effect values in between are superseded by the step that follows. A fixture the
  operator takes over while its value waits is skipped (it takes no slot, nobody waits for it).
- *Budget*: a burst's steps are not charged to the token bucket, and while steps drain,
  **every 4th message goes to a waiting ramp value** (a burst takes at most 3 of 4 places, so
  ramps are not left standing still; a burst next to running ramps is planned a third longer
  for that). Ramps also compete **by their distance in tolerances, not DMX steps**
  (an angle has 184 DMX steps per tolerance, a level 8): in a busy second the angles no longer
  take the whole budget from the dimmers.

*Why earliness is acceptable:* a look change is read by the eye over 100 ms or more, and a
fixture's own dimmer and the haze take longer than that to show it. *The price:* a very big
look (more than 100 values) changes up to its lead (at most 300 ms, 30 ms for the 154-value
first look of the real rig) before the beat. The first look of a song (position 0) cannot
start early: nothing exists before position 0.

**Effects** play from the cycle template. A member sees the cycle at phase
`(p - start - offset) mod period`, computed from `p` directly each time (exact period
arithmetic, no accumulated drift over any number of cycles; a test compares values 240
periods apart to 1e-9). **Seams:** the window of a detected effect is only approximate, so
the rows just before it and the effect's first value can differ, and so can the effect's
last value and the rows after it. Playback (`Timeline::playback_at`) therefore moves
linearly between the rows' value and the effect's value over the first and the last 0.5 s
of the window (at the end, towards the value the rows have when the window is over). On the
two real takes the capture alone left 31 and 30 seams that jump more than the recorded motion
does by over a tolerance (up to 41x); with the blend all 150 seams are continuous.

**Operator take-over.** The engine's sends go through the same path as a row's, so the echo
rule of "The operator always wins, per fixture" sees every interpolated value: the same
fixture and property with the same value (within 2 %, or 1 degree) within about 200 ms is
the replay's own echo, however fast the property moves (a value on the way between the
previous and the latest sent value counts too, see below; heads and first sends have
longer windows, see \"The first look of a song\" under \"The operator always wins, per fixture\"). A fixture the operator touched stops
being driven (its addresses are skipped, nothing is cleared). After 30 seconds without an
operator change the engine forgets what it last sent to that fixture and its next tick sends
the **interpolated value for that moment**, then carries on with the ramp or effect. While
the song is paused it waits for the resume or seek, as before.

**Packet budget report.** (Its tables below were measured at the old 200 packets a second and
20 Hz; the engine's new numbers are in the next section.) `cargo run --release -p
stagepilot-lights --example replay_budget -- <takes.json> [song]` replays a take on a
simulated clock (no sockets) and prints packets per second (mean, 99th percentile, max, seconds above 150 per second), the split into steps,
ramp and effect values, the share sent at the lowered effect rate, how long a step waits in
the pacing queue, the **lateness of every step value against its row** (negative = early:
median / p99 / max, the share later than 25 ms, the share earlier than 100 ms, with and
without the first look of the song, the worst rows), the ramp values that had to wait for
budget, the sent values against the raw recorded motion (inside and outside effects, both
"as intended" and "as paced", with where the maximum is), the seams, and the CPU time.
`BURST_LEAD_MAX_MS=<ms>` overrides `STEP_LEAD_MAX_MS` for the run (0 = no lead).
`BUDGET_TRACE=<address>,<from>,<to>` also prints that address's packets and timeline.

| | Unstoppable God (255 s) | Able (290 s) |
|---|---|---|
| Packets | 20,128 | 15,484 |
| Packets per second: mean / p99 / max | 78.6 / 200 / 200 | 53.2 / 146 / 200 |
| Seconds above 150 per second | 8 | 3 |
| Steps / ramp values / effect values | 398 / 4,455 / 15,275 | 453 / 3,851 / 11,180 |
| Effect values sent at the lowered rate (below 20 Hz) | 98.0 % | 53.5 % |
| Step wait behind the pacing queue: median / p99 / max | 15 / 270 / 290 ms | 15 / 460 / 485 ms |
| Max deviation from the raw motion outside effects (angle / colour / dimmer), as intended | 2.87 deg / 0.124 / 0.122 | 24.4 deg / 0.035 / 0.084 |
| Share of points beyond the tolerance outside effects (angle / colour / dimmer) | 0.04 % / 2.09 % / 0.23 % | 0.07 % / 0.16 % / 0.17 % |
| Inside effects, beyond the tolerance (angle / colour / dimmer) | 11.4 % / 57.7 % / 52.7 % | 7.5 % / n/a / 8.9 % |
| CPU time of the simulated run | 54 ms (0.21 ms per song second) | 61 ms (0.21 ms per song second) |

With step bursts started early (this section's numbers replace the step rows above where
they differ; same two takes):

| | Unstoppable God (255 s) | Able (290 s) |
|---|---|---|
| Step lateness against the row, without the first look of the song: median / p99 / max | 2 / 35 / 45 ms | 5 / 35 / 40 ms |
| ... the same with the lead off (`BURST_LEAD_MAX_MS=0`) | 11 / 102 / 117 ms | 10 / 80 / 95 ms |
| Earliest step value (limit `STEP_LEAD_MAX_MS` = 300) | 70 ms early | 50 ms early |
| First look of the song (cannot start early): values / latest | 59 / 290 ms | 98 / 485 ms |
| Seconds above 150 packets per second | 8 | 2 |
| Ramp values that waited for budget / seconds with one waiting | 4,051 / 10.9 s | 2,074 / 4.2 s |
| Max dimmer deviation outside effects, as intended | 0.137 | 0.057 |

The large "outside effects" angle maximum of Able is one grid point at the start of a 0.3 s,
55 degree zoom ramp: 20 Hz cannot follow a ramp that short. Inside effects the deviation
is the price of the budget: Unstoppable God holds 20 fixtures' colour pulses plus pan sweeps
at 8 Hz for most of the song.

**Messages sent on the rig's three Sunday songs** (the saved cue maps of 2026-11-22, replayed
offline on the simulated clock; "before" is the engine with `with_budget(200, 0.05)` and one
packet per message 5 ms apart, "after" is 2,500 a second, 40 Hz, bundles of 16). Messages a
second are counted per whole second; "gap" is the time between two sends of one PN fixture's
dimmer while it moves (a fade or an effect).

| | How Awesome (480 s) | Faithfulness (278 s) | TGIF (299 s) |
|---|---|---|---|
| Messages a second, before: p99 / max | 199 / 200 | 200 / 200 | 200 / 200 |
| Seconds at the 200 cap, before | 36 | 39 | 159 |
| Messages a second, after: p99 / max | 1,071 / 2,489 | 1,536 / 2,036 | 1,264 / 1,694 |
| Seconds over the 2,500 budget, after | 0 | 0 | 0 |
| PN dimmer gap while moving, before: median / p90 | 55 / 319 ms | 124 / 645 ms | 135 / 745 ms |
| PN dimmer gap while moving, after: median / p90 | 25 / 50 ms | 25 / 50 ms | 25 / 25 ms |
| Messages / UDP packets, after | 89,962 / 13,224 | 66,658 / 7,967 | 154,762 / 18,229 |
| Lowest "served" the engine reports, after; seconds "very busy" | 98% / 0 | 95% / 0 | 91% / 0 |

Nothing is starved: only one second of How Awesome gets near the budget (ramps only, nothing
waiting), and the engine never calls any of the three songs very busy.

### Simplify this song (backend)

`POST /api/v1/lights/lightkey/simplify` `{"song_key": "...", "apply": false}` runs the older
thin + merge step (0.5 s grid; `detail_level` is accepted and ignored) over the song's
captured instant rows and answers `rows_before`, `rows_after`, `messages_before`,
`messages_after`. It exists for songs captured before ramps. Without `apply` nothing is
changed. With `apply: true` the new rows are saved through the serialized cue-map save.
Manual rows, MIDI cues and captured rows that are not fixture overrides are never touched.
**A song that has any row with a `fade_seconds` or any effect is left exactly as it is**
(answered as nothing to simplify): a ramp starts from the value the row before it left, so
thinning the rows around it, or around the rows an effect hands over to, would move it.
Nothing is saved when the result would not be smaller or would pass the per-song caps.

### Saving a song's cue map

Every save that changes a song's rows raises that song's revision
(`settings.lights.cue_revisions[song_key]`). The cue-map `PUT` may carry the
`revision` it was edited from; when it is older than the saved one the save is refused
with **409** ("This song's lights changed since you opened them"), so an edit made on
a stale list cannot overwrite a recording that finished meanwhile. A request without
`revision` is accepted as before. The manual save and the Lighting settings save take
the same lock as the recording, capture, undo and Simplify saves, so none of them can
lose another's rows. The cue-map route accepts bodies up to 120 MB (a song's rows at
the per-song caps are about 65 MB). A look message may carry at most 8 arguments, and a
text argument at most 256 characters.

Look rows store the placeholder address `/stagepilot/look` and send their `messages`.
An older StagePilot that does not know `messages` would send that placeholder, which
no rig listens to, instead of a fixture address without its value; still, do not
downgrade with look rows saved.

Captured looks live in the one settings file, which is rewritten (pretty-printed) on every save and sent to
the browser with every settings read. Measured with 40 dense songs (148 rows of 40
fixture messages each, 236,800 messages): `settings.json` 60.5 MiB on disk, 22.4 MiB as
the settings payload, and about 2.2 s per save in a debug build (the test is
`forty_dense_songs_settings_file_size_and_save_latency`). That is above what a real
service needs (real takes are 3 to 6 thousand messages a song, so roughly a quarter of
this for 40 songs), and the storage layout is unchanged; moving looks out of the
settings file is a separate design (see the report's open items).

### Edited captured looks

Deleting a whole captured row leaves no row to carry an "edited" mark, so the
song's cue map has a flag `captured_edited` (left out while false). The cue-map
save sets it when a captured row disappears, it stays until a recording replaces
the captured rows, and it clears when no captured rows are left. Record asks
"Recording replaces this song's captured looks, including your edits" while it
is set.

Size of the older thin-and-merge rows (still used by Simplify for songs captured before
ramps) on synthetic data shaped like real takes (25 ms steps, mostly colour, pan and
dimmer sweeps over 255 s):

| Take | Detail | Before merge | After merge |
|---|---|---|---|
| 109k commands, 63 addresses | Fine | 713 rows / 11,693 messages | 705 / 11,102 |
| | Normal | 360 / 6,274 | 357 / 5,904 |
| | Coarse | 183 / 3,566 | 181 / 3,305 |
| 51k commands, 106 addresses | Fine | 228 / 5,518 | 224 / 5,169 |
| | Normal | 116 / 2,976 | 114 / 2,774 |
| | Coarse | 61 / 1,718 | 60 / 1,593 |
| 150k commands, 200 addresses, 300 s | Fine | 361 / 16,150 | 348 / 15,246 (over the 15,000 cap: saved at 0.5 s) |
| | Normal | 181 / 8,723 | 175 / 8,179 |
| | Coarse | 92 / 4,957 | 88 / 4,590 |

### Pause, stop and song end hold the last look

Pausing, stopping, resetting the countdown or reaching the end of the song only
cancels the changes still scheduled. StagePilot sends **no clear**: the fixtures
keep the look they had, and Lightkey's own cues do not take over. This holds for **every**
held fixture, including the house lights held only because of the song's starting look: at the
end of the song the lights stay exactly as they are, so the operator can carry on from there
in Lightkey. Nothing is handed back at the end of a song, on pause, stop or seek, and there is no
timer that does. Resuming at the
same place, or seeking, sets the fixtures to the song's state at the new position
and carries on from there. Seeking **back** to before a fixture's first row gives
that fixture back to Lightkey (the song has not touched it yet at that position)
instead of leaving it on a later look.

A single failed send (a dropped network packet, a reconnect) is retried once after
100 ms and then skipped with a log line and the strip's error; the rest of the
song, including every later row, still goes out. The error clears as soon as
sending works again. Only a closed output stops the timeline.

### When the lights are given back

A held fixture returns to Lightkey only when:

- **Record is armed** (replay would otherwise be recorded) or **Replay is
  switched off**;
- Lighting is turned off;
- StagePilot, or the Lighting plugin, shuts down;
- Lighting is reconfigured in a way that matters (Lighting, Replay, the method or
  the host changes);
- **a new song starts**: fixtures the new song's rows do not use are released.
  This happens right after the new song's timeline has started, so its first
  look is never delayed by the releases. Fixtures it does use are simply taken over
  by its first sync, without a clear;
- the operator presses **Release lights**.

Pause, stop, reset, seek, resume and the song's end never clear anything.

Each release sends one `overrides/clear` per fixture, twice, paced at no more than
200 packets a second. A fixture that is in no look of the song (a song captured before the
starting look existed holds only the fixtures that changed) is never touched.

**Because a new capture holds the whole rig, a Lightkey preset switched on a held fixture has
no visible effect until the operator presses Release lights** (the replay's override sits on
top of presets). A manual change to a fixture in Lightkey (a fader, an override) is noticed
and wins, as described next. A new song releases the held fixtures it does not use, and a song
with a starting look uses all of them.

### Saving Lighting settings while a song plays

The dashboard saves every configured service again each time a page is opened (a
phone, a tablet, the remote-access page), also in the middle of a song. That is
harmless: when the Lighting settings are the ones already running and the output is
open, nothing happens. The replay keeps going, the output stays open, the Lightkey
link is not reset and no fixture is released or re-synced. "The same" means the same
Lighting on/off, method, MIDI output, channel and note length, OSC host and port, and
the whole Lightkey block (helper address, Replay, mode, audio input, found computer).
Song cue maps, pads and their revisions are not compared; they are taken over without a
restart and apply from the next start or seek. The dashboard itself no longer saves a
service whose status already says it is connected or ready.

A real change (any of the above, or an output that is not open) reconfigures as before:
the timeline stops, the held fixtures are given back on the old output and the output is
rebuilt. If the song was replaying and still has lights to play, the replay then starts
again for the same song at the second it has reached, brought to the song's current look
like a seek. It does not start again after a pause, stop, seek or new song made meanwhile,
when Lighting or Replay is turned off, or in the last second of the song.

### The operator always wins, per fixture

Lightkey's own controls beat the replay. While the replay holds a fixture, a DMX
change on it that is **not** the echo of something the replay just sent is taken
as the operator's. An echo is the same fixture and property with the same value
(within 2 %, or 1 degree for angles) within about 200 ms, so an operator change on
a property that moves all the time is still caught. **A value on the path counts as
the echo too:** a sweep faster than the 50 ms tick (135 degrees in 0.15 s) reaches the
DMX as values between the replay's sends, because Lightkey and the 40 Hz DMX frames pass through
them. So a DMX value between the value the replay sent before and the one it sent in the
last 200 ms (with the same tolerance on both ends) is the replay's own. A move to any value
outside that stretch, and any change more than 200 ms after the last send, is still the
operator's; the cost is that for 200 ms after a replay step an operator value inside the
step is not noticed (a held fader keeps moving and is caught by the next change). Wheel and option properties
(gobo, wheel, slot, prism, macro) and non-numeric values match with any value,
because wheel slots are approximate.

**The first look of a song, a seek and a take-back.** The first value the replay sends to a
property after a start, a resume, a seek or a take-back has no earlier sent value, and the
head is still where it was. Four more echoes cover it, so the moving heads are not taken
by the operator without anyone touching them (on the 2026-11-08 rig test the heads stayed
frozen for 30 s after the song started):

- **Baseline.** The value the relay last reported for the property (the fixture's state before
  the send, learned from every change and from the relay's state) is the *previous* value of that
  first send, so the path rule above works from the first send on. A take-back and a restart
  of the replay forget the last sent values, so the next send is a first send again.
- **Stale frame.** A change equal to that baseline (the old position), arriving within 500 ms
  after the first send of a *different* value, is that old position being reported late, not the
  operator. (Every first send also gets 500 ms, not 200 ms, for its echo: the first look is a
  burst of up to 150 values that Lightkey works through for a while.)
- **Glide.** For position properties (pan, tilt and the other `...Angle` properties, focus,
  zoom) a send that moves the head by more than 5 % of the range (540 degrees for pan, 270
  for tilt, 1.0 for focus and zoom) opens a glide window: for 1.5 s after it, a value inside
  the stretch from the old value to the new one, widened by an overshoot margin of the
  largest of 2 degrees (0.03 for focus and zoom), 3 % of the range and 10 % of the move, is the
  echo. Each new send has its own window. After 1.5 s the normal rule applies again. For
  every position property the path rule above looks back 500 ms, not 200 ms (a head reports
  a position up to half a second after it was sent; a fast ramp is two degrees per frame).
- **DMX resolution.** Two angles are the same value when they are within 1 degree or within
  0.5 % of the range, whichever is more: the rig's 8-bit pan moves in steps of 2.47 degrees
  and its tilt in steps of 1.06, so a sent value is reported one step away.

What does not change: a value outside those stretches, any change on a property that was not
sent, and any change that keeps coming more than 1.5 s after the last send (200 ms for a
property that is not a head position, 500 ms after a first send) are the operator's, as before. Setting a pan by hand to
-20 and then +20 on a head the plan holds at -90 takes the head on the first change and keeps
it for 30 s after the last one.

Only properties the replay has itself sent to
that fixture are judged: a pan, colour or effect that Lightkey's own running cues
move is never taken for the operator. Fixture names compare without regard to case
or `%20` encoding. StagePilot then stops
sending to that fixture, sends **no clear** (the operator's change stays), and
keeps replaying every other fixture. The strip shows "Holding N fixtures" and
"M yielded to the operator".

**Before a song starts.** What you touch while no song is replaying does not count as taking a
light away from the next song. When a song starts from the top, or when you press play (a resume
or a seek) on a song that is not on (nothing was playing, it ended, or it is another song), every
light that was yours is the replay's again: the song's first look goes to **every** light it
covers, and the first value of each is judged like any first send (against where the light stood,
see the baseline above). So a Lightkey preset or a cue you switch off in the half minute before
play no longer keeps the first look away from those lights; the look is sent over it, and a
Lightkey preset on a held light shows nothing until **Release lights** (the starting look holds the
whole rig). Nothing is released at the end of a song or on stop: the lights stay as they are, and a
change made after the end is still shown as "yielded to the operator" until the next song starts
and drops it. **During** the song nothing changes: a touch while it plays or is paused makes the
light yours for 30 seconds after the last change, a pause, resume or seek inside the song keeps
that, and only a light quiet for 30 seconds is handed back at the jump. (A stop within the last
second of the song counts as its end; a reset of the position ends the song.)

After 30 seconds with no further operator change on that fixture the replay takes
it back: while the song runs, it sends the fixture's latest message at or before
the current position and carries on with its later rows; while the song is paused
or stopped it waits and takes the fixture back at the resume or seek re-sync. Every
new operator change on the fixture restarts its 30 seconds. The relay's own
keyframes and hello packets, repeated packets, bursts at a re-sync and a relay
reconnect are never treated as operator input.

**Limit.** Manual control changes (faders, overrides, a pad that moves a
property) show up as DMX changes and are detected. A cue the operator activates on
a fixture the replay is holding is probably invisible in DMX, because the replay's
override sits on top of it. Use **Release lights** for that. With a starting look that is every
light of the rig: to change the house lights with a preset after a song, press **Release
lights** first.

**Release lights** (button in the Lightkey strip, `POST /api/v1/lights/lightkey/release`)
sends the double `overrides/clear` to every fixture held right now **and** every
fixture any saved look can override, then empties the held set. The names of the held
fixtures are also kept in `lightkey-held-fixtures.json` next to `settings.json` (written
when the set changes, not per cue; a normal quit removes it). A start that finds the file
after a crash releases exactly those fixtures, once, as soon as the helper says that
Lightkey runs; fixtures a new song or the operator has by then are left alone. The
button is disabled only when nothing is held and no saved look names a fixture.
Fixtures already yielded to the operator are not cleared. **While a song is
playing the release is momentary**: the running timeline picks a fixture up again at
that fixture's next look row. To keep the lights released, pause or stop first.

### Setting up the Lighting computer

While there is no connected Lighting computer, the Lightkey strip shows **Set up the Lighting computer**. It installs the
`lightkey-api` helper on the Lighting Mac from StagePilot itself: the Mac needs no internet, no GitHub and no SSH. A
connected helper older than the one StagePilot carries gets the same box as **Update the Lighting Link**.

**The words in the box.** The box says one short sentence of what is wrong (`Paste one command into Terminal on the Lighting
computer.`, `The Lighting Link on the Lighting computer is older than the one StagePilot carries.`) and then the command and its
steps. What the box used to add, here: the command is made by StagePilot and runs only on that computer; that computer needs no
internet (the Link is installed from StagePilot itself); and an update is the same command run again. The Library Link's and the
Presenter Link's boxes work the same way (their one sentence: `The Library Link is optional: it reads each song's key, BPM and
arrangement from Playback.`, `... does not know this StagePilot yet.`, `StagePilot cannot reach the Library Link. Is the Playback
computer on and awake?`; if the Link was set up again from another computer, run the command again from here).

1. On the Lighting Mac, turn on sACN output in Lightkey and open your project.
2. In StagePilot press **Set up the Lighting computer**, then **Copy**, open Terminal on the Lighting Mac and paste.
3. Wait in StagePilot. The strip changes to `Connected` by itself and the command stops working.

**What the command does.** `curl -fsS http://<this computer>:<port>/lightkey-helper/<token>/install.sh | sh` fetches a
short generated `sh` script. It downloads the five bundled helper files (`install.sh`, `lightkey_api.py`,
`lightkey_cues.py`, `uninstall.sh`, `SHA256SUMS`) from the same address into a temporary folder, checks each against
checksums written inside the script (and against `SHA256SUMS`), and stops with a message if any file differs. It then
runs the helper's own installer there with `--allow-for <this computer's address>` and, when the saved Lighting address is a
local IP address, `--allow-address <that address>`. The installer then opens the network interface that has the Lighting
address (the one StagePilot connects on), which is not always the one that reaches StagePilot: on a Mac with a wired lighting
network and a second network, the two differ. Without a saved local address it uses the interface that reaches StagePilot. It prints `Done. Go back to StagePilot.` and removes the temporary folder.

**What it needs.** `curl`, `sh` and Python 3 on the Lighting Mac. Python comes with Apple's command-line tools; if
Terminal says it is missing, run `xcode-select --install` first. The helper starts through a small signed app named "Lightkey API" (the installer builds it with the Mac's own developer tools), so macOS
can ask about it by name: it may ask to let Lightkey API use your local network and read your Documents and Downloads folders so the helper
can find your Lightkey project. Click Allow each time; the Lighting Mac's screen must be unlocked for the questions to appear. If you click Don't Allow, run the same command again and macOS asks once more.

**LAN only, and it expires.** Each press creates a setup session: a random 128-bit token held in memory only (never
written to disk or logs), valid for 30 minutes (pressing again extends it), ended when the helper connects or when you
press Cancel. Only addresses on a private network (192.168.x.x, 10.x.x.x, 172.16-31.x.x, link-local, loopback) can fetch
anything; a token serves at most 30 requests; an unknown or expired token answers `404` with no body. The files are
never served through Remote access. With LAN access on in StagePilot the files are served on the normal port;
otherwise StagePilot opens a temporary listener bound to the one address of this computer that routes to the Lighting
host (not every address), on a random port, and closes it when the session ends. When the Lighting host is this computer (or there is no more specific route), the address used is this computer's own private network address, so nobody is asked for it. Only a Lighting host name that does not resolve, or a computer with no network, gives the one sentence `Could not find this computer's address on the Lighting network` with a Try again button.

**The helper that is carried.** The helper files are compiled into StagePilot
(`crates/stagepilot-lights/assets/lightkey-helper/`, refreshed with `node scripts/vendor-lightkey-helper.mjs <tag>`),
so the installer always matches the StagePilot that offers it.

**When a change is stamped.** From helper 0.6.1 one thread of the helper only reads the sACN socket: it stamps every frame with
the time it arrived (the kernel's receive time where macOS gives it, otherwise the moment of the read) and queues it. A second
thread takes the frames out in order, decodes them and builds the OSC, and every event (`/fixtures/log`, the relay packets, the
cue hooks, a recording) carries the arrival time of its frame, however long the decoding or another request kept the helper busy.
Before, the time was taken after the frame was read, so a frame that waited its turn was stamped late and the events of one
address came bunched. If the decoder ever falls so far behind that 4096 frames wait (about 50 s of two universes at 40 Hz), the
oldest frame is dropped and counted in `/health` as `dmx_dropped` (normally `0`). No other output changed.

**It cannot run out of files (helper 0.6.2).** Like the Library Link: it raises its open-file limit at start (to 10240, or what macOS allows: 4096, then 2048; a new install also asks launchd for 4096), closes a connection that sends nothing for 60 s, keeps at most 200 connections open (the oldest idle one is closed first, never one at work), and every 30 s a watchdog looks at the open files: above 60 % of the limit it closes idle connections older than 10 s, and if more than 85 % are still open it restarts itself (it stops accepting, gives requests at work up to 5 s, exits, and launchd starts it again; at most 3 times an hour, after that it stays up and says so). Why it restarted is kept in `restart-state.json` next to `config.json` (mode 600) and shows in the next `/health`. `/health` carries `"restart": 1` and `"resources": {"open_files", "file_limit", "connections", "uptime_s", "restarts_24h", "last_restart"}` (counts and words only). **`POST /restart`** (empty body) answers `202 {"restarting": true}` and the helper exits 0 half a second later so launchd starts it again; `409 {"error": "busy"}` while a take is being recorded, `429` within 30 s of another. This helper has no key (see Updating it), so, exactly like `POST /update`, the gate is the local network and the interfaces the helper answers on; no new secret was added. A helper older than 0.6.2 answers `404`.

**Updating it.** From helper 0.6.0 the helper updates itself: when StagePilot starts (and again whenever the helper was silent and
answers), if the helper is older than the one StagePilot carries, StagePilot sends it the new `lightkey_api.py` and
`lightkey_cues.py` (`POST /update`, at most 2 MB, one JSON body with the files, `SHA256SUMS` and its signature) while nothing is
playing, no timer runs and no take is being recorded; it keeps asking every 2 minutes for up to 30 minutes, then waits for the next
start. The helper installs the files only when `SHA256SUMS` carries an Ed25519 signature by the StagePilot project's key (pinned in the
helper), every file matches the signed list, the names are exactly those two, the version is higher than the one that runs, and every
`.py` compiles; before that, only a local-network address may ask. This helper has no key, so the request is not authenticated beyond
those checks: the signature is the one thing that matters, and no new secret was added. The helper keeps the old files as `*.prev`,
restarts, and a wrapper the installer writes (`lightkey_api_run.py`, never replaced by an update) puts them back when the new version
exits with an error within 20 seconds of starting three times in a row; `/health` then says `last_update_error`. The strip says
`Updating the helper to 0.6.0…` and, once, `Updated to 0.6.0 automatically.` A helper older than 0.6.0 is updated once with the
setup command ("Update the Lighting Link"). The switch `helper_auto_update` in `settings.json` (on unless it says `false`) turns it off.

**Removing it.** The helper's `uninstall.sh` is one of the five served files. Press **Set up the Lighting computer** to
start a session, then in Terminal on the Lighting Mac run
`curl -fsS http://<this computer>:<port>/lightkey-helper/<token>/files/uninstall.sh | sh` (the address is in the
command the box shows; add `-s -- --purge` after `sh` to delete the helper's settings too). It stops the helper's
LaunchAgent and removes the helper; Cancel the session afterwards.

### Finding the Lighting computer

While nothing is connected, StagePilot looks for the Lighting computer by itself, so a Lighting Mac on the same
computer or on a network this computer can reach connects without typing its address. It needs nothing new on the
Lighting Mac: a helper already installed (0.4.x or 0.5.0) is found as it is.

**Automatic or chosen.** The address is **chosen** when `lightkey.api_url` is set (you typed an address and pressed
Connect). It is **Automatic** when that is blank. In Automatic the address in use is the last Lighting computer the
search connected to (`lightkey.found_url`, empty until one is found), else the Replay host on port 8770 as before. A
restart therefore tries the last one first. A chosen address is never edited by the search: if it answers, nothing is
searched and nothing is said.

**When it searches.** Only while nothing is connected, and only with Lighting on and set to OSC (never for MIDI, never
with Lighting off). The first search starts about 5 s after StagePilot starts or after a setting changes (so the saved
address gets its chance first), then every 60 s while still not connected, and at once when you press **Search** in the Live Link block (what the notice's *Search again* button used to do; while it runs it reads **Searching… (cancel)** and the line says `Searching the network for a Lighting computer…`).
It stops the moment the link connects and never runs twice at the same time. A Lighting computer that answers but has
Lightkey closed counts as reachable: nothing is searched.

**What is asked, and what never is.** One question per address: `GET /health`, once, 600 ms in total, at most 64 at a
time, no redirects, the answer read up to 64 KB and nothing else ever sent. Only these addresses, and only private ones
(10.x.x.x, 172.16-31.x.x, 192.168.x.x), are asked, at most 1,100 per search:

1. `127.0.0.1` (the helper on this very computer);
2. the saved Lighting address, the saved Replay host and the last found computer, and the /24 around each (this is what
   finds a Lighting Mac on a routed network: StagePilot on 10.20.0.x, the Lighting Mac on 10.30.0.211 behind a router);
3. every network this computer is directly attached to (each up, non-loopback interface with its real prefix; a network
   larger than /22 is cut to the /24 around this computer's address), without this computer's own addresses.

Public addresses, link-local (169.254.x.x) and other loopback addresses are never contacted. The port is the one of the
saved Lighting address, else 8770. An answer counts as a **Lighting computer** when it is HTTP 200 JSON with `ok: true`
and a true/false `lightkey` (Lightkey running); anything else is ignored. HTTP 403 with
`{"error": "not available on this interface"}` is a computer that is there but **refusing** StagePilot's network.

**What you see** (in the Lightkey strip; nothing here is an error colour, and the setup box stays under it):

| Situation | Text and buttons |
|---|---|
| Looking | `Looking for a Lighting computer on this network…` |
| Automatic, exactly one found | connects by itself and saves it: `Found a Lighting computer at <ip> and connected.` |
| Automatic, several found | connects to none: `Found <n> Lighting computers. Choose one:` and one button each, `<ip>` with `Lightkey running` or `Lightkey not running` beside it (the chooser the Playback and ProPresenter scans use); choosing one puts it in **Host**, and **Connect** connects |
| Chosen address down, another found | nothing switches: `<chosen> isn't answering. A Lighting computer answered at <ip>. Use it?` with `Use <ip>` and `Keep waiting` |
| Nothing found | `No Lighting computer found on this network.` (press **Search** to look again) |
| A refusing computer was seen | `A Lighting computer at <ip> is refusing StagePilot. Run the setup command on it again.` |
| Chosen address connected | nothing |

`Keep waiting` silences the offer for that address until StagePilot restarts or the chosen address changes. `Use <ip>`
saves it as the chosen address. **Replay host:** a found computer fills the Replay host only if it is blank; if it is
set and differs, the strip adds `Capture is from <ip>; Replay sends to <host>.` and changes nothing. The search never
edits a chosen address or a set Replay host by itself.

**API.** `GET /api/v1/lights/lightkey` gains `discovery`: `{state: off|searching|connected|choose|offer|none, found:
[{address, version?, lightkey_running, project?}], refusing: [address], chosen?, chosen_down_for_s?, last_scan_at?,
message?, note?}`. `POST /api/v1/lights/lightkey/discovery/scan` is the **Search** button (accepted only while nothing is
connected); `POST .../discovery/use` `{address}` switches to a computer the last search found (any other address is a
plain 422); `POST .../discovery/dismiss` `{address}` is Keep waiting. None of them is on a remote-tunnel allow-list.

**Test hook.** The environment variable `STAGEPILOT_LIGHTKEY_DISCOVERY` can only narrow the search: `off` turns it off,
`loopback:127.0.0.2,127.0.0.3` asks only those loopback addresses (anything else in the list is dropped). The
end-to-end harness (`scripts/lighting-e2e`, stage `discovery`) uses it so that it never probes a real network.

### The Lightkey project, Read fixtures and the helper version

The Lighting section shows which Lightkey project the helper is reading, under the pills:
`Project: Show.lightkeyproj · 66 fixtures`. The name is the project's base name (never a path) and comes from the
relay's `/relay/hello` (project, fixture count and map id); until a hello arrives the helper's own `GET /health` answer
fills it in, and before that the line says `Project not reported yet`.

- **Helper version and watch state.** On connect and about every 30 s StagePilot reads the helper's `GET /health`
  and keeps `version`, `fixture_map` (project, count, map id) and `watch` (state and a plain sentence) in the status
  (`GET /api/v1/lights/lightkey`, key `helper`). A helper that reports no `version` is older than 0.5.0.
- **Helper update notice.** For a helper older than 0.5.0 the strip says `Lighting Link update available`. Capture and
  replay keep working exactly as before; only the new features below need 0.5.0.
- **Read fixtures** (button in the strip, `POST /api/v1/lights/lightkey/read-fixtures`) asks the helper to read the
  open Lightkey project again, for fixtures added to the same project. The answer is `{ok, message, project, count,
  changed, code?}` and the strip shows `message`: `Read 66 fixtures from Show.lightkeyproj`, `No change: 66 fixtures`,
  or the helper's own plain-language reason (Lightkey closed, no saved project, a read already running, the macOS
  folder permission text, an unreadable project). The button is disabled when not connected and, for a helper
  older than 0.5.0, shows `Update the Lighting Link to use this.` The route is served like the other lights routes (same
  host and session checks, no body) and is not on any remote-tunnel allow-list.
- **Captures remember their project.** A saved recording stores `capture.project`, the project name the hello gave
  when the recording began (optional: older captures have none and are never warned about; an rc.5 build ignores the
  extra key and drops it the next time it saves that song).
- **Different project than the song was captured under: a notice, nothing more.** When both the song's stored
  project and the open project are known and differ, `Captured with <X>. Lightkey has <Y> open.` is shown on the
  song's lighting timeline and in the Lightkey strip while that song is current. Replay is never held, skipped or
  stopped because of it: captures name fixtures (B1, D1 ...), so a different project may drive other or missing
  fixtures, and the notice is how you notice.
- **A project change during a recording discards it.** If the hello's map id or project name changes while a
  song is being recorded, the recording is thrown away (a mix of two fixture maps is never saved) with
  `Not saved: the Lightkey project or its fixtures changed during the recording (<old> -> <new>). It captures again
  next time.` Replay is not affected. A hello sent again with the same map id and name is not a change, so the
  helper's repeated hellos and a project saved without changing its fixtures do nothing.

### Checking a replay against the original (tool, not part of the app)

`scripts/lightkey-fidelity/` judges record and replay by Lightkey's own raw sACN output instead of the helper's log
(whose timestamps smear): `sniff.py` records the sACN frames on the Lighting computer (listen only), and `compare.py`
decodes the original run and the replay (or a saved song's grid, from `examples/dump_song.rs`) with the helper's own
decoder, lines them up by one constant offset and reports, per kind of property, how far apart they are in DMX steps,
the one-frame flashes of each, and the worst addresses. "Indistinguishable" means at most one DMX step apart for 99%
of samples, no flashes the original does not have, and an offset under 25 ms. The README in that folder has the
procedure.

### Wired network

The fixture relay uses plain unicast UDP on port 21700, so it crosses the wired
router. Do not use Wi-Fi. Its timing is not steady enough: the agent's multicast
over Wi-Fi stalled for up to 0.8 s in a test. If the stream stops during a
recording, the message says that levels were not recorded.

### The clock between the two Macs

Each fixture change carries Lightkey's own clock; StagePilot converts it to its own clock
with an offset measured by NTP-style pings (`/relay/ping`, a burst of 12 at the start of a
session and every 120 s). Rules (rc.4; rc.3 threw the estimate away at every burst):

- **Best sample in a window.** Samples of the last 10 minutes are kept and the one with the
  smallest round trip is used. A new burst never clears a good estimate: its samples only
  join the window. A ping that waited in a frozen or stalled agent's buffer comes back with a
  huge round trip (and an offset wrong by half of it), so it can never win against a good
  sample. This was the 6.6 s error of the rig test: the agent was frozen for 20 s while a burst
  was sent, the answers were stamped when the agent woke, and the offset stayed wrong until the
  next burst two minutes later.
- **Poor estimate, ask again soon.** If one second after a burst there is no estimate or the
  best round trip is above 0.2 s (a stalled relay), the burst is repeated after 3 s instead of
  after 120 s.
- **Re-dating.** If a later estimate moves the clock by more than 50 ms, the changes the
  running capture recorded since the previous estimate took effect are moved by the
  difference (log `lightkey_capture_redated`), so a poor start does not stay in the take.
- **Log.** Every sample is logged as `lightkey_clock_offset` (`source` relay or http, `offset`,
  `round_trip`, `used`, `adopted`, `redate`). Every HTTP `/time` measurement is also compared
  with the relay's: a difference of more than 50 ms is logged as
  `lightkey_clock_offset_mismatch`. Search the backend log for these when a take looks
  early or late.

## Cue board, live capture and the timeline

The timeline follows the song that is playing (or the last one that played) and
switches when a new song starts. A song ending, and the plan's current song moving on
to the next one, do not move it. A row you are still typing (no address yet) is kept
when the settings refresh and when the follow moves to another song. If you pick another song by hand, it stays on your pick
until the next song starts; the line beside the song picker then reads "Showing
<title>" with a **Follow live** button to jump back at once. With no song played
yet it shows the first song of the plan.

Cues are easiest to set while the song is running in practice. Under **Song
lighting timeline** the panel has a **Cue board** and a visual **Timeline**; the
cue rows below stay the precise editor and always match the timeline.

### Cue board

A pad is a saved, reusable cue: a name, an optional colour and the payload for
one method (an OSC address with typed arguments, or a MIDI note and velocity).
Choose **Edit pads** to add, edit, rename, reorder and delete pads. Pads are
global (shared by every song) and saved in settings, so they survive restarts.

A pad belongs to the method it was made under. When the other method is on
screen, the pad stays on the board, dimmed and disabled, and is not deleted.
Only the saved method fires, as everywhere else in Lighting.

### Live capture

While the selected song's timer is running, pressing a pad (click, tap, or keys
1-9 while the board has focus) does two things:

1. fires the cue at once through the saved method, and
2. adds a cue to the song's timeline at the current elapsed time, rounded to
   0.1 s. The cue takes the pad's name, colour and payload. A short note such as
   "Added at 01:12" confirms it.

**Preview only** turns the second step off, so pads can be tested without
writing to the song. **Undo last capture** removes the most recent capture. With
no song running, a press only fires and the board says nothing was added.

Cue times are kept to 0.1 s. Existing whole-second cue maps load unchanged.

### Timeline

A horizontal bar covers the song's scheduled length, with a time ruler, one
marker per cue (coloured and shaped by what the cue is, see below) and a playhead while the timer runs.
Drag a marker to move it (it snaps to 0.1 s and stays inside the song), or focus
it and press the left or right arrow to move it 0.1 s (Shift: 1 s). Click or
press Enter to open the small editor to set an exact time or delete the cue.
Markers for the method that is not on screen are not drawn; those cues stay
saved. The bar is always as wide as the timeline: there is no sideways scrolling and no zoom.

**What the page does not say (it used to, in four sentences under the Timeline header).** Cue times are elapsed from the
song's start. Cues for the method that is not on screen stay saved. Changes save automatically. The timeline begins only
after the Presentation countdown confirms it started. With no cue the timeline says one line, `No cues yet. Press a pad while the
song plays.` The scheduled song length is shown (`Scheduled song length: 04:41`); the timeline ends there, so the page does
not repeat that cues must fall within it.

**Big songs.** A song may hold up to 50,000 rows. The cue list shows 40 rows a page and the
timeline draws at most one bar per pixel column (a song with more than 1,500 cues is thinned
for DRAWING only: per column the row that changes the most is drawn; the first and last rows,
hand-made rows, rows you have picked and any row with a large change are always drawn). When
thinning is on the timeline says so (`Drawing N of M cues ...`); nothing is removed from the
song and saving, editing, undo and merge work on every row. Counts of 1,000 or more are written
with thousands separators (`12,000 captured items`). Work that walks every row (the timeline bars, the
counts, the ramp descriptions) is redone only when the rows change, not on every tick of the
follow-along. Measured numbers are in the pull request that added this.

### Song map: the song's sections and waveform (from the Playback library)

When the Playback library is on (Playback API panel), the selected song is paired with a Playback song and the Playback computer has
given current data, the arrangement bar appears on the timeline between the time ruler and the cue track, and the song's waveform
is drawn behind the markers. They always line up with the cues, so a marker is always under the part of the song it plays
in. They are for looking only: you cannot click, drag or focus anything in them, and they change no cue, no look and nothing in
Playback.

- **Arrangement bar (26 px).** One block per section, in playing order and as wide as the time the section plays; a repeated
  section is another block. The blocks are tinted the way Playback tints them (30 % of the section's color over the panel, a 3 px line
  in the full color on top). A block shows Playback's short form of the section (`V1`, `C`, `B1`) only when it fits in the block;
  otherwise it stays blank. Hover a block (or press and hold it on a touch screen) for the full name and times, such as
  `Chorus · 0:47–1:16`. The arrangement can run a few seconds past where StagePilot counts the song down to; what runs past is cut
  off, so the timeline is never made longer for it. A screen reader reads the bar as one picture ("Arrangement: Count Off, Intro, ...").
- **Waveform.** The song's waveform as a mirrored shape around a center line, drawn against the loudest point of the song itself.
  It is not a row of its own: it is the faint shape behind the markers in the cue track, **where the room loudness is drawn for a
  song that has none** (same color and opacity, so the markers stay readable; see "Room loudness behind the timeline"). Playback
  has not said whether its numbers are linear or decibels, so the shape is drawn as given and nothing about it is labelled in a
  unit. A screen reader reads it as one picture ("Waveform: loudest at 02:10").
- **No cover picture** is shown on the timeline.
- **Song map** (toolbar button, next to Height) shows or hides the bar and the waveform. It is on by default and is remembered in this
  browser. Turn it off if you are short of screen height. The waveform is still asked for while it is off (it decides what the room
  loudness does, see below); it is only not drawn. The button is there only when the song has a bar to show.

When the song is not paired, Playback has no current data for it, the library is off, or the Song map is off, the timeline looks
exactly as it did before: no bar, no empty space, no message. If only the waveform is missing (Playback holds none for the song, or
did not answer in time), the arrangement bar shows alone and the song keeps its room loudness. The window never talks to the Playback
computer: the waveform comes through StagePilot (see "Playback library (optional)" in `playback-api.md`), and only while that song's
timeline is on screen or a Lightkey recording of the song is about to start.

### Saving and restarts

Captures, undo and cue-map saves are serialized on the backend, so a capture
and a timer restart cannot overwrite each other's cues. The scheduler is
unchanged: a cue added mid-song takes effect at the next timer start.

### A damaged song never costs you the settings

Every song's lighting data is checked with the same rules the settings file is checked with
before it is saved, and again when the settings file is read.

- **Saving.** A loop's phase offset is periodic, so one past the loop's length (for example
  8.025 s in an 8.003 s loop) is the same phase as 0.022 s. That is repaired on the spot, nothing
  is lost, and the log says `lightkey_map_repaired` with the song and what changed. Anything else
  that is wrong is not repaired: the song is **not saved**, the message says which song and why,
  your other settings are left as they were, and the raw recording is kept (see above) so the
  song can be fitted again.
- **Loading.** If the only problem in the settings file is inside one song's lighting data, the
  same repair is tried first. If it cannot be repaired, only that song is taken out: its data is
  copied to `settings.json.song-<song key>-<UTC time>.json` next to the settings file (the newest
  5 are kept), the log says `settings_song_set_aside`, and everything else (Planning Center,
  MIDI, ProPresenter, Playback, the other songs, the PIN) loads as usual. `GET /api/v1/settings`
  then has `settings_notice`: `The lighting data for <song> was damaged and set aside; record it
  again.` The next save does not bring the song back; arm Record and play the song once.
- A problem anywhere else in the file still behaves as before: the whole file is kept as
  `settings.json.corrupt-*` and StagePilot starts on the defaults (`settings_degraded`).
- **On screen.** The operator is told in the header status pill, like every other problem (no
  banner, no pop-up, nothing to close). A song set aside is a row in the pill's list (hover or
  focus the pill): `Record <song> again`, marked `!` and `Optional`, with the full sentence as its
  detail. When the system is otherwise ready the pill itself reads that label in the alarm colours
  (with several songs the first leads and the list shows all). When the whole file could not be
  used (`settings_degraded`) the list has a required row `Saved settings could not be read`
  (defaults are in use), or `Settings are from a newer StagePilot` (the saved file is left
  alone), and the pill reads `Error: ` and that label. `GET /api/v1/settings` also carries
  `settings_set_aside: [{song_key, song_title}]` next to `settings_notice` (kept as before): the
  dashboard drops a song's row as soon as that song has lighting data again (a recording, or
  cues), so recording the song clears the warning without a restart. Nothing is listed when
  `settings_set_aside` is empty and `settings_degraded` is false. Only the full dashboard shows
  these rows; the read-only Live status view does not.

## Room loudness behind the timeline

**A song that has a Playback waveform does not use room loudness at all.** When the Playback library has a waveform for the song,
the waveform takes the place of the room loudness: it is drawn behind the markers instead (see "Song map" above), the song's
recording never opens or reads the microphone and saves no loudness, no microphone choice or permission prompt is made on its
account, and there is no note chip on its song card and no **Clear loudness** for it. If every song of the plan has a waveform the
**Audio input** list is not shown at all. Loudness already saved on such a song is only ignored and hidden, never deleted: it comes back
if Playback ever has no waveform for the song. Everything below is for a song **without** a Playback waveform (Playback has none for
it, it is not paired, or the Playback computer is off).

*How the recording knows.* When a song starts recording, StagePilot asks its Playback library (the waveform it already holds, else
the Playback computer, for up to 2.5 s) whether the paired song has a waveform. That asks only a Library Link that has been in use. No
answer in time counts as "no waveform": the song is measured as before. The song cards and the audio input list know a song has a
waveform once StagePilot holds it (its timeline was shown, or a recording of it started), so a song nobody has opened yet still shows a
saved loudness until then.

While Lightkey records a song, StagePilot can also measure how loud the room is and draw it as a faint
filled envelope behind the song's look rows in the Lighting timeline (scaled to the song's own loudest
moment, so it shows the shape of the song, not an absolute level). Markers stay on top and the picture
is always as wide as the timeline. A text alternative reads for example "Loudness: peak at 02:10".

**Privacy.** Only loudness numbers are saved: one byte per 0.25 s window, about 1,000 numbers for a four
minute song. Sound is measured the moment it arrives and thrown away. No audio is stored, written to disk
or sent anywhere, and nothing leaves the machine.

**When it listens.** Only while Record is chosen **and** a song is running, on the same song clock as the
lights capture, and with the same rules: a pause leaves a gap, a seek forward leaves a gap and the take goes on, a seek
back (or restart) replaces what was heard in the stretch heard again (the latest take of a slot
wins), resetting discards the take, and it is saved only if the timer ran for at least half the song. While Record is chosen but no song
runs, the input is open only as long as the input picker is on screen (to show its level meter) and closes
a few seconds after you leave. In Replay mode it never opens.

Opening the input can wait for the microphone permission dialog, so it never blocks
anything else: opening and closing run on their own thread, the song start waits at
most 1.5 s for it (loudness then starts when the input opens), the picker answers from
its last listing after 2 s, and repeated picker polls do not start a second open. This also holds
when the dialog is never answered, refused or fails: the open stays on its own thread (a later song
waits the same 1.5 s for it, never longer), Record keeps capturing lights, and the status line says
why there is no loudness. Covered by `an_audio_open_that_never_returns_never_holds_up_any_song`.

**Choosing the input.** With Record chosen, the Lightkey strip shows an **Audio input** list with a live
level meter. The default is the system default input (the built-in microphone). Pick an audio interface or a
line feed from the board if you have one. The choice is saved by name. If that input is not there next
time (unplugged), StagePilot uses the default input and says so; the saved choice stays so it comes back
when the interface does. **Clear loudness** removes the selected song's envelope and nothing else, and asks first (see below).

**More than one recording.** Recording a song again averages the new loudness into the old. Levels are
averaged as power (not as decibels), each recording counts equally up to eight; after that the oldest
influence fades, so it can still follow how the room changes. A slot one recording missed (a pause) keeps
the other's value.

**If audio is not available** (the Docker or headless server, no input device, microphone permission
refused) the picker is hidden and one short line says why. Lights capture is never affected: the song's
lights record as usual and the status line adds "Loudness is not recorded: ...".

**Limits.**
- The numbers are **dBFS** (decibels relative to the input's full scale, from -60 to 0), not sound
  pressure (SPL). They compare moments within a recording, not rooms or nights. Louder means louder
  *at that input with that gain*.
- The built-in microphone hears the room: the band, the congregation and the speakers together. A line
  feed from the console is cleaner and ignores the room, but it is a different level than a microphone.
  Do not mix inputs across recordings of the same song, or the average blends two different scales.
- Anything stored stays near 0.25 s resolution and at most 4,000 numbers per song (over sixteen minutes).
- Device delay is not compensated; a few tens of milliseconds are far below the 0.25 s window.

### macOS microphone permission

The first time StagePilot listens (when you choose Record, or open the input picker), macOS asks once:
"StagePilot would like to access the Microphone". The text it shows is: *StagePilot measures how loud the
room is while you record lights. It never saves audio.* Choose **OK**. If you chose **Don't Allow**, the
picker shows that microphone access was refused. To allow it later: **System Settings > Privacy &
Security > Microphone**, switch **StagePilot** on, then reopen the app. If StagePilot is not in that list
yet, choose Record once so macOS asks again. Windows has its own switch under **Settings > Privacy >
Microphone** (allow desktop apps). The app is ad-hoc signed without the hardened runtime, so no audio
entitlement is needed today; if it ever ships with the hardened runtime, the
`com.apple.security.device.audio-input` entitlement must be added then. The usage text lives in
`desktop/src-tauri/Info.plist` (`NSMicrophoneUsageDescription`).

## Why MIDI Clock is not used for `mm:ss`

Playback MIDI Clock carries musical tempo pulses while tracks are playing. It
does not provide an absolute song timestamp, so counting its pulses would be
more complex and less reliable for a seconds-based timeline. StagePilot uses a
local monotonic clock for `mm:ss` cues. MIDI Clock can be added later as a
separate optional input for beat- or bar-based lighting effects without changing
the seconds-based scheduler.

## Look rows and the timeline as replay source

A song lighting row (`osc_cues`) may carry `messages` (a list of `{address, args}`) and a `source` of `manual` or `captured`. A row sends its `messages` when non-empty, otherwise its single address/args. Caps: `MAX_OSC_MESSAGES_PER_ROW`, `MAX_OSC_ROWS_PER_SONG`, `MAX_OSC_MESSAGES_PER_SONG`. Fixture look rows fire about 45 ms early and are paced to at most 200 packets/s. On start, resume or seek, the latest `/fixture/<name>/overrides/<prop>` message at or before the position is re-sent once (a song with ramps or effects is evaluated at the position instead, see "Smooth replay"). Pause, stop, end and reset hold the last look; fixtures are released (double `overrides/clear`) only when replay is switched off, Lighting is disabled, on shutdown, or when the next song does not use them.

### Cue types and the legend

Every marker and cue-list row has a type. The type sets the bar colour **and**
style, and a glyph box repeats it, so nothing depends on colour alone. The
accessible name starts with the type: "Captured look, Look - 12 fixtures, at
00:14".

| Type | Bar | Glyph | What it is |
|---|---|---|---|
| Captured look | cyan, solid | ◆ | A look recorded from Lightkey, not changed since |
| Edited look | amber, solid | ◆✎ | A captured look you changed |
| Manual look | indigo, solid | ◇ | A look you built by hand (never replaced by Record) |
| Lightkey cue on | lime, solid | ▶ | `/live/*/cue/<name>/activate` (names may contain spaces) |
| Lightkey cue off | lime, hollow (3 px border) | ■ | `/live/*/cue/<name>/deactivate` |
| Fixture message | magenta, solid | ◐ | One `/fixture/<name>/overrides/...` message |
| Other OSC | grey, dashed | ○ | Any other address |
| MIDI note C D E F G A B | one colour per letter, same in every octave | the letter | A MIDI note-on cue. Sharps keep their letter's colour with a diagonal-striped bar and a ♯ in the glyph box (flats are shown as the sharp of the same pitch). Colour comes from the pitch class in both note display modes |

The pad colour no longer colours the bar: it is a small square after the
label. On the MIDI timeline the legend lists the seven letters (a letter with
no cues is greyed out).

The **legend** above the timeline groups the types (Looks / Lightkey cues /
Single messages) and each chip is a toggle: it hides or shows that type on the
timeline **and** in the cue list. The chip row says "2 types hidden" and has a
**Show all** button. Hiding is only a view setting kept for the browser
session; it is never saved in the cue map and never changes what replays. A
marker you have selected is never hidden. A cluster of mixed types is a neutral
chip with the commonest type's glyph; its accessible name lists the counts.

Colours are the `cue-*` tokens in `DESIGN.md`. Each is at least 3:1 against the
track backgrounds, and a test simulates protanopia, deuteranopia and
tritanopia to keep the colours apart.

### Editing look rows in the timeline

- A row with several messages is a **look**: "Look - N fixtures". Rows from a recording (`captured`) are drawn in the Lighting colour and badged *Captured*; rows made by hand are *Manual*. Press **Edit** on a row to see its messages grouped by fixture. Each message's address and values are editable (the same typed values as a single cue), each can be deleted, and **Add message** adds one (it saves once its address is valid). A row left with no messages is removed. **−0.1 s / +0.1 s**, the time box, dragging the marker and the arrow keys move a row; times snap to 0.1 s.
- **Remove fixture from this song** (in each fixture's heading) asks first, then deletes that fixture's messages from every row of the song. Rows left empty are removed.
- Changing a captured row marks it **edited** (`edited` in the saved cue). With Record chosen, starting a recording on a song that has edited captured looks asks "Recording replaces this song's captured looks, including your edits" first. Deleting a whole captured row counts too: the backend sets `captured_edited` on the song's cue map for it.
- **Fewer items.** Tick two or more rows (or Shift/Ctrl-click markers, drag across the empty track, or long-press a marker on touch) and press **Merge rows**: one row at the earliest time, latest value per address; it asks first if a value would change at an earlier time. Ramps merge only with ramps of the same length that start together and move different properties, and never with instant rows (the button is disabled and says why). There is no Simplify action in the app any more: a recording is already fitted, and the backend route (`POST /api/v1/lights/lightkey/simplify`) stays for old clients. Merge and Remove fixture each have one step of Undo until the next edit.
- **Ramps and loops.** A row with `fade_seconds` is drawn as a bar from its start to start + duration (at least 4 px), the row list shows its duration (`+3.2 s`) and edits it (0 to 60 s, ending inside the song). A song's loops are bands on lanes under the timeline (at most three) and one expandable row each; selecting one shows its period, window, fixtures with phase offsets, properties and a one-cycle sparkline. A loop is never edited: removing it asks first and sends `remove_effect_ids` with the cue-map save (the only way a save changes loops).
- **Density.** Markers closer than 14 px collapse into one numbered cluster (click, Enter or tap picks its first cue; the whole song is always in view, so there is no zoom). The cue list shows 40 rows per page; picking a marker jumps to its page.
- The Lightkey strip reads "N captured items (R ramps/steps, E loops) on this song"; there is no Detail setting (the API still accepts `detail_level` and ignores it); the old list of takes is gone.

## Clearing cues

**Clear song…** (the selected song, in the timeline toolbar), **Clear all songs…** and the **x** on a song chip (see
"Lighting screen layout" below), and **Clear loudness**, all ask first in an in-app
dialog. It says the cues will be **permanently erased** and cannot be undone, names the song (or "every song in
<plan>"), and counts what goes: looks and hand-made cues (loudness for Clear loudness, which a song with a Playback waveform does not offer). The focus starts on **Keep
cues**; **Erase permanently** is the only button that erases. Esc, a click outside the dialog and **Keep cues** leave
everything as it was.

## Header layout

The connection-method toggle (Playback API | MIDI, OSC | MIDI) sits in the middle of the panel header, between the
title and the status pill and close button, whenever the panel is at least 57 rem (912 px) wide. That is the width at
which the longest right-hand group ("MIDI · Alternate", Connected, close) still fits beside it. It is in the same place
on the Playback API, Playback MIDI and Lighting screens. Narrower, it moves to its own row under the title.

## Lighting screen layout

### sACN DMX Live Link (one line)

In OSC mode the connection is one bordered block, **sACN DMX Live Link**. Its header has the title and two **state
pills**, always both: **`sACN: <word>`** (the link to Lightkey: `Connected`, `Connecting…`, `Not connected`, `Off`, `Lightkey is closed`; the reason for a failure is the pill's tooltip) and **`DMX: <word>`** (the fixture stream: `66 fixtures identified` (`1 fixture identified`), `Connecting…` while the first fixture data is awaited, `Not receiving` when the stream stops, and a grey `—` while sACN is not connected; the fixture detail is its tooltip). Under it
is the project line (see "The Lightkey project, Read fixtures and the helper version"), then a field row that wraps cleanly on narrow screens: **one Host box** (the caption says only Host; hover it, or open Lighting Link setup, for *Host or IP (OSC output + Live Link)*; its accessible name is *Lighting host or IP address*), a small **OSC UDP** port box (default 21600),
a small **API** port box (default 8770), the pair **Search** and **Connect** (the same tinted buttons, in the Lighting colour, that end the Playback and Presentation rows; Search finds a computer, the word Scan is kept for reading songs; Connect on a computer that is already connected only checks again and the status line says so; **Search** reads **Searching… (cancel)** while the search runs, and cancel only stops this block showing it: the search keeps its own schedule), and at the right the labelled **Mode** (Auto | Replay |
Record) toggle. A quiet strip below has one line of state text (for example "Holding 12 fixtures ·
1 yielded to the operator"), **Release lights**, **Read fixtures**, **Send a test cue** and **How to find a cue's address**. The Lighting
computer that receives OSC and the one that runs `lightkey-api` are always the same machine, so the host is shared.

Saved settings are unchanged: `osc_host` and `osc_port` are saved with the Save bar as before, and `lightkey.api_url`
is saved by Connect. The screen writes `api_url` as `<host>:<API port>`, and leaves it **empty** when the API port is
8770 and the host is the saved OSC host, so the backend derives it as it always did. If a saved `api_url` names a
different host than `osc_host`, a one-line notice names that host and offers **Use the OSC host**. StagePilot keeps
using the saved address until you accept; nothing is rewritten silently. Host and port range messages are unchanged.
MIDI mode is unchanged apart from the shared header.

### Send a test cue

The test cue is a collapsed **Send a test cue** disclosure under the connection (OSC and MIDI alike), no longer part of
the timeline section. It behaves as before. Its **OSC address** field is the cue's OSC *path* (for example
`/live/*/cue/Stars/activate`), not the host.

### Songs strip

Above the timeline, **Songs in this service - N of M captured** shows one chip per plan song, in plan order, with
**Clear all songs…** at the right. A captured song is a small coloured box with its title, its look count (or cue
count in MIDI mode), a note glyph when it has room loudness (never for a song with a Playback waveform), and an **x** that opens the permanent-erase dialog for that song
only. A plan song with nothing saved is greyed with a dashed outline and says "not captured". Clicking a chip selects
that song in the timeline exactly like the **Song** menu (a hand pick; **Follow live** returns). The song that is
playing has a green dot, the selected chip an outline. The chips look small but their buttons are 44 px tall, and the
list scrolls inside a fixed height, so 40 songs do not push the page around. With the optional Playback library on
(see `docs/playback-api.md`), a song that is also in Playback's setlist for the plan's date shows its key, BPM, length,
sections and arrangement after the count; this is information only.

The strip, the counts and the timeline update by themselves when the backend saves a recording (or a loudness take, an
Auto re-record, anything it saves without being asked). The backend counts every save of the settings in
`settings_revision` (0 at start, counted in the one place every save passes through) and publishes it on the Lightkey
status (`GET /api/v1/lights/lightkey`, which the Lightkey strip polls) and with every settings read. A window holding an
older number reloads the settings once, 2 seconds after the first change of a burst, never two at a time and never when
the number is unchanged (the settings can be tens of megabytes, so no timer asks). Unchanged parts keep their identity,
so a row being typed, the selected song, an open dialog and the timeline's height stays as it is. A save
from a screen that has not reloaded yet still carries the old song revision and gets 409 (see "Saving a song's cue
map"); **Clear all songs…** sends each song's revision too. The Record prompt about replacing hand edits reads what
the screen shows, so it is only as current as the screen.

### Song lighting timeline section

One toolbar row when wide, wrapping on narrow screens, with every control 34 px tall (44 px on touch): Song menu and
the following-live status, Add cue, Clear song…, Merge rows, Clean up glitches… (a song with captured rows), Undo, then at the right the timeline **Height** (− / S / M / Auto / +). The type-filter chips are on their own compact line, right aligned. The selected
cue's details are one compact strip under the timeline. The **Cue board** folds away; it starts open and remembers
how you left it on this device.

### Timeline height

**Auto** (the default) sizes the timeline from the number of stacked marker labels at the width of the timeline and its clustering:
about 200 px with one or two rows, growing by 22 px per row up to 420 px, so finer recordings and more crowded zooms
get taller. **S** (200 px) and **M** (320 px) are fixed and kept on this device. Labels sit in the top rows. The
loudness waveform and the playhead start below the last label row, so they never draw over a label pill. The selected
marker gets a thicker bar, a ring around its label and a raised label. The first ruler label starts at the left edge and
the last one is right-aligned to the end; labels near the end are shortened to fit the track.
