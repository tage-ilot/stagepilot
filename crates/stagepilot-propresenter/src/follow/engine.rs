//! The follower: every ~100 ms it is told where Playback is, and it keeps ProPresenter's slide where the song is (design
//! `SPEC.md`, rules 5, 6 and 9). It holds no clock, no task and no settings of its own: the caller gives it the time, the
//! position, the switch and the schedule of the playing song, and an API to speak to ProPresenter with, so a test can drive it
//! step by step against the fake ProPresenter.
//!
//! * The wanted slide is the last schedule step with `time <= position + offset` (flat slide 0, the Count Off, before the
//!   first one). Because it comes from the POSITION, seeks and section loops are followed by themselves.
//! * A song that starts playing is shown with the playlist item (cue 0), the active presentation is read to be sure it is the
//!   song's `Playback` copy, and then the wanted slide is triggered at once (a song started in the middle works the same).
//! * Paused, stopped or ended: the screen keeps its slide. When the position is then MOVED (scrubbed, or rewound), the slide of the
//!   new place is shown once the position rests, but only for a song that was being followed and whose slide is still on screen:
//!   a scrub never shows a playlist item and never takes the screen back from a person's click. After the song's last slide, going
//!   back to the top changes nothing: that is what a song that has ended does by itself.
//! * After every trigger the expected slide is remembered. ProPresenter's current slide is read about four times a second;
//!   when it is not the expected one, more than 0.6 s after the last trigger was answered, a person clicked: the song is held
//!   until its schedule moves into another section. It is also read right before a slide is changed, so a click of a moment ago
//!   is not overruled by the next cue. Before the song's first lyric cue a changed slide holds only until that cue: a macro slide
//!   or a timed background in front of the lyrics changes the slide by itself.
//! * A trigger that fails is not tried again for a second; five in a row pause following until the next song, a new start of
//!   the same song or a manual `Try again`. The first failure and then one a minute are logged.
//! * A 403 (MultiTracks has not authorised the song yet) is asked again in a LATER step, never by waiting inside one: every try
//!   goes through the same checks as the first (the switch, the song and its start, the cue, a person's click).
//! * With the switch off nothing at all is sent to ProPresenter, also when it is turned off while a step waits for an answer
//!   ([`Follower::step_while`]).
//! * The position is never waited for: it is the anchor Playback last gave (a heartbeat, or the earlier transport and seek
//!   event, see `stagepilot_playback::anchor`) moved on by the time since, so a slide is triggered at its cue within one 100 ms
//!   step. A song that STARTS from the top (`PlaybackNow::starts` moved) shows its playlist item again, at once.
//! * Every trigger is written down (`TriggerRecord`, the last 20): how late it was against its cue, how long ProPresenter took
//!   to answer, and when the poll first saw the slide. One DEBUG line per trigger, never INFO.

use super::binding::playlist_items;
use super::prepare::Prepared;
use crate::link::api::{ActivePresentation, ApiError, ProPresenterApi, SlidePosition};
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use ts_rs::TS;

/// Shown while a person's click holds the song.
pub const HOLD_REASON: &str = "Paused: someone changed the slide in ProPresenter";
/// The summary while Playback is not playing the song (stopped or paused): nothing is being followed at that moment.
pub const READY_WAITING: &str = "Ready: waiting for Playback to play the song";
/// What a person is told to do when ProPresenter would not show a song (it answered 403 to the trigger, every try).
pub const NOT_SHOWN_ADVICE: &str =
    "In ProPresenter click the song once in the playlist, or restart ProPresenter, then press Try again.";
/// The code of that verdict in the status (`songs[].code`).
pub const NOT_SHOWN_CODE: &str = "not_shown";

/// `ProPresenter would not show {title} (it answered 403)`: the words of the song's chip (and of the failed trigger).
pub fn not_shown_words(title: &str) -> String {
    format!("ProPresenter would not show {title} (it answered 403)")
}

/// How many triggers the status keeps.
pub const RECENT_TRIGGERS: usize = 20;
/// A slide that the poll did not see this long after the trigger is given up (its record keeps no `seen_ms`).
const SEEN_GIVE_UP_S: f64 = 5.0;
/// While Playback is paused, a position further than this from where it stopped was moved by hand (the first report after a pause can
/// correct the position by a little).
const SCRUB_S: f64 = 1.0;
/// ... and it has to rest this long before its slide is shown, so a drag does not run through every slide on its way.
const SCRUB_REST_S: f64 = 0.3;
/// A slide change later than this after its cue is not the cue's own timing: the position jumped (a seek, a loop, a song started in
/// the middle).
const CATCH_UP_S: f64 = 1.0;

/// The waits and limits of following. The defaults are the product's; tests may change them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Timing {
    /// How often ProPresenter's current slide is read.
    pub poll_s: f64,
    /// ... and this often while a trigger waits to be seen (so `seen_ms` is not quantised to `poll_s`).
    pub fast_poll_s: f64,
    /// A slide that differs from the expected one counts as a click only this long after ProPresenter answered StagePilot's own
    /// trigger.
    pub grace_s: f64,
    /// The playlist item is triggered again at most this often (the wrong presentation is on screen).
    pub refire_s: f64,
    /// A failed trigger is not tried again for this long.
    pub retry_s: f64,
    /// One warning in the log per this long while triggers fail.
    pub warn_every_s: f64,
    /// Failed triggers in a row that pause following.
    pub max_failures: u32,
    /// After the item is triggered, ProPresenter is asked this long (at most) which presentation is active before the trigger
    /// counts as failed: it answers the trigger first and switches about 100 ms later.
    pub settle_s: f64,
    /// ... asking this often.
    pub settle_step_s: f64,
    /// ProPresenter answers 403 for a song until MultiTracks has authorised it (usually the second attempt): a trigger that gets 403
    /// is asked again, this many tries in all ...
    pub authorise_tries: u32,
    /// ... this many seconds apart, quietly. A song that is still 403 after the tries is the warning chip, not a reason to stop.
    pub authorise_wait_s: f64,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            poll_s: 0.25,
            fast_poll_s: 0.1,
            grace_s: 0.6,
            refire_s: 2.0,
            retry_s: 1.0,
            warn_every_s: 60.0,
            max_failures: 5,
            settle_s: 0.6,
            settle_step_s: 0.05,
            authorise_tries: 3,
            authorise_wait_s: 3.0,
        }
    }
}

/// Where Playback is: seconds into the song (extrapolated by the caller while it plays) and whether it plays.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PlaybackNow {
    pub position: f64,
    pub playing: bool,
    /// Seconds since the heartbeat or event the position was moved on from was received.
    pub age_s: f64,
    /// Moves once for every song that starts from the top (not for a pause, a resume, a seek or a heartbeat). When it moves while
    /// the song plays, the song's playlist item is shown again.
    pub starts: u64,
}

impl PlaybackNow {
    pub fn new(position: f64, playing: bool) -> Self {
        Self {
            position,
            playing,
            age_s: 0.0,
            starts: 0,
        }
    }
}

/// The plan song Playback is on, as the follower needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct SongView {
    pub key: String,
    pub title: String,
    /// The words that say whether and how the song is followed.
    pub readiness_text: String,
    pub prepared: Option<Arc<Prepared>>,
}

/// One look at the world, given to [`Follower::step`].
pub struct Input<'a> {
    /// Seconds on any steady clock.
    pub now: f64,
    pub enabled: bool,
    pub offset_ms: i32,
    /// `None` when Playback is not connected or has no song.
    pub playback: Option<PlaybackNow>,
    /// `None` when Playback's song is not a song of the plan.
    pub song: Option<&'a SongView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FollowState {
    /// The switch is off.
    Off,
    /// Nothing to follow: Playback has no song, or one that is not in the plan.
    Idle,
    /// A followable song is loaded and not playing yet.
    Ready,
    Following,
    /// A person's click holds the song until the next section.
    Held,
    /// Paused after failures, until the next song or `Try again`.
    Paused,
    /// The song that plays cannot be followed (the message says why).
    NotFollowed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SectionNow {
    pub index: usize,
    pub name: String,
}

/// What the status shows.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FollowStatus {
    pub state: FollowState,
    pub message: String,
    pub song_key: Option<String>,
    pub song_title: Option<String>,
    pub section: Option<SectionNow>,
    /// ProPresenter's slide number (flat, in the `Playback` arrangement) StagePilot last showed.
    pub slide: Option<usize>,
    pub hold_reason: Option<String>,
}

impl FollowStatus {
    fn bare(state: FollowState, message: &str) -> Self {
        Self {
            state,
            message: message.to_string(),
            song_key: None,
            song_title: None,
            section: None,
            slide: None,
            hold_reason: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TriggerKind {
    /// The song's playlist item (its first slide with the song's background).
    Item,
    /// A slide of the song's presentation.
    Slide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TriggerWhy {
    /// The song started playing.
    Play,
    /// The position reached the slide's cue.
    Cue,
    /// The position jumped (seek, loop, a song started in the middle): the cue was passed long ago, `late_ms` says nothing.
    CatchUp,
}

/// What one trigger cost, for the rig (numbers in milliseconds, one decimal).
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct TriggerRecord {
    /// 1, 2, 3, ... in the order sent (this process).
    pub seq: u32,
    pub song: String,
    pub kind: TriggerKind,
    pub why: TriggerWhy,
    /// ProPresenter's slide number (flat) that was triggered; 0 for the item.
    pub slide: u32,
    /// ProPresenter took it.
    pub ok: bool,
    /// How long after its moment on Playback's clock it was sent: for a slide, the position (with the offset) minus the cue's time
    /// when the request left; for the item, the time since the follower learned the song plays. `None` where there is no such
    /// moment (the slide before the first cue).
    pub late_ms: Option<f64>,
    /// How long ProPresenter took to answer the trigger.
    pub answer_ms: f64,
    /// How long after the trigger the status poll first saw that slide on screen; `None` until (or unless) it did.
    pub seen_ms: Option<f64>,
}

fn ms(seconds: f64) -> f64 {
    (seconds * 10_000.0).round() / 10.0
}

/// The part of the follower that other tasks and the routes reach: the last status, and the `Try again` request.
#[derive(Clone)]
pub struct FollowHandle {
    status: Arc<Mutex<FollowStatus>>,
    try_again: Arc<AtomicBool>,
    recent: Arc<Mutex<Vec<TriggerRecord>>>,
    /// Songs ProPresenter would not show (the item trigger answered 403 after every try): song key -> title. A song leaves it when
    /// its item is shown.
    not_shown: Arc<Mutex<BTreeMap<String, String>>>,
}

impl Default for FollowHandle {
    fn default() -> Self {
        Self {
            status: Arc::new(Mutex::new(FollowStatus::bare(
                FollowState::Off,
                "Switch is off",
            ))),
            try_again: Arc::new(AtomicBool::new(false)),
            recent: Arc::new(Mutex::new(Vec::new())),
            not_shown: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }
}

impl FollowHandle {
    pub fn status(&self) -> FollowStatus {
        self.status
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// The last triggers (at most [`RECENT_TRIGGERS`]), oldest first.
    pub fn recent_triggers(&self) -> Vec<TriggerRecord> {
        self.recent
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// The songs ProPresenter would not show, as (key, title): each of them says so in the status (`not_shown`).
    pub fn not_shown_songs(&self) -> Vec<(String, String)> {
        self.not_shown
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .map(|(key, title)| (key.clone(), title.clone()))
            .collect()
    }

    /// Asks the follower to clear a failure pause (the next step does it).
    pub fn try_again(&self) {
        self.try_again.store(true, Ordering::SeqCst);
    }

    fn set(&self, status: FollowStatus) {
        *self.status.lock().unwrap_or_else(|p| p.into_inner()) = status;
    }
}

/// Playback while it does not play.
#[derive(Debug, Clone, Copy)]
struct Rest {
    /// Where it was when it stopped playing.
    stopped_at: f64,
    position: f64,
    /// Since when the position is `position`.
    since: f64,
    /// It was moved away from `stopped_at` by hand.
    moved: bool,
}

impl Rest {
    /// Takes the position in; `true` when it was moved by hand and rests now.
    fn look(rest: &mut Option<Self>, position: f64, now: f64) -> bool {
        let rest = rest.get_or_insert(Self {
            stopped_at: position,
            position,
            since: now,
            moved: false,
        });
        if (position - rest.position).abs() > 0.05 {
            rest.position = position;
            rest.since = now;
        }
        rest.moved |= (position - rest.stopped_at).abs() > SCRUB_S;
        rest.moved && now - rest.since >= SCRUB_REST_S - 1e-9
    }
}

#[derive(Debug, Clone, Copy)]
struct Hold {
    /// The section the person clicked in; `None` when the slide was changed before the song's first lyric cue, which ends it.
    section: Option<usize>,
}

/// A trigger that got 403 and is asked again later.
#[derive(Debug, Clone, Copy)]
struct Authorising {
    /// The slide, or `None` for the song's playlist item.
    slide: Option<usize>,
    /// The tries so far.
    tries: u32,
    again_at: f64,
}

struct Run {
    key: String,
    /// (playlist id, presentation uuid) the run was started for.
    target: (String, String),
    /// The playlist item was shown and the presentation checked.
    started: bool,
    last_item_at: Option<f64>,
    /// The slide StagePilot believes is on screen; `None` when that is not known (nothing shown yet, or a click was seen).
    last_fired: Option<usize>,
    /// When ProPresenter answered the last trigger it took.
    last_fire_at: f64,
    /// A slide trigger that got no answer: ProPresenter may have shown the slide all the same.
    unanswered: Option<usize>,
    authorising: Option<Authorising>,
    last_poll_at: f64,
    hold: Option<Hold>,
    /// The song was started before its first lyric cue and no lyric was shown yet. A slide that changes now may be a macro slide's or
    /// a timed background's own doing, so it never holds the song past the first lyric.
    opening: bool,
    failures: u32,
    paused: bool,
    last_error: Option<String>,
    retry_at: f64,
    last_warn_at: Option<f64>,
    /// The `starts` count this run has dealt with.
    seen_starts: u64,
    /// When (on the input's clock) the follower learned the song plays and the item was not shown yet.
    signal_at: Option<f64>,
    /// Set while Playback does not play.
    rest: Option<Rest>,
    /// The last time the item was shown, the song's presentation was not seen on screen within `settle_s`. ProPresenter may still
    /// have taken it (late), so before the item is triggered again the active presentation is read once more.
    item_unsure: bool,
    /// The song's title while ProPresenter answers 403 to its item trigger, every try (`None`: it does not, or has not been asked).
    not_shown: Option<String>,
    /// The presentation the last poll found on screen (to log a change once, when it is not the song's).
    seen_presentation: Option<String>,
}

impl Run {
    fn new(key: &str, target: (String, String)) -> Self {
        Self {
            key: key.to_string(),
            target,
            started: false,
            last_item_at: None,
            last_fired: None,
            last_fire_at: f64::NEG_INFINITY,
            unanswered: None,
            authorising: None,
            last_poll_at: f64::NEG_INFINITY,
            hold: None,
            opening: false,
            failures: 0,
            paused: false,
            last_error: None,
            retry_at: f64::NEG_INFINITY,
            last_warn_at: None,
            seen_starts: 0,
            signal_at: None,
            rest: None,
            item_unsure: false,
            not_shown: None,
            seen_presentation: None,
        }
    }

    fn succeeded(&mut self) {
        self.failures = 0;
        self.last_error = None;
    }

    /// Forgets the failures and the pause they made; the next trigger may leave at once.
    fn forget_failures(&mut self) {
        self.succeeded();
        self.paused = false;
        self.retry_at = f64::NEG_INFINITY;
        self.authorising = None;
    }

    /// Whether this trigger (`None`: the item) got 403 and its next try is not due yet.
    fn waits_for_authorisation(&self, slide: Option<usize>, now: f64) -> bool {
        self.authorising
            .is_some_and(|a| a.slide == slide && now < a.again_at)
    }

    /// The trigger got 403 at `now`. `true` when it is to be asked again later, `false` when that was the last try.
    fn ask_again(&mut self, slide: Option<usize>, now: f64, timing: &Timing) -> bool {
        let tries = 1 + self
            .authorising
            .filter(|a| a.slide == slide)
            .map_or(0, |a| a.tries);
        let again = tries < timing.authorise_tries.max(1);
        self.authorising = again.then(|| Authorising {
            slide,
            tries,
            again_at: now + timing.authorise_wait_s.clamp(0.0, 10.0),
        });
        again
    }

    fn failed(&mut self, now: f64, timing: &Timing, why: &str) {
        self.failures += 1;
        self.last_error = Some(why.to_string());
        self.retry_at = now + timing.retry_s;
        if self
            .last_warn_at
            .is_none_or(|w| now - w >= timing.warn_every_s)
        {
            self.last_warn_at = Some(now);
            tracing::warn!(failures = self.failures, "presenter_follow_trigger_failed");
        }
        if self.failures >= timing.max_failures {
            self.paused = true;
        }
    }
}

/// Why showing the song's playlist item did not work.
enum FireError {
    Api(ApiError),
    NotInPlaylist,
    Wrong,
    /// The item trigger still answered 403 after every try: the song's title.
    NotShown(String),
    /// Nothing was shown and nothing failed: the trigger is asked again in a later step, or the switch, the song or its start
    /// changed while ProPresenter was being asked.
    NotNow,
}

impl FireError {
    fn words(&self) -> String {
        match self {
            Self::Api(e) => e.words(),
            Self::NotInPlaylist => "The song is not in the ProPresenter playlist any more.".into(),
            Self::Wrong => "ProPresenter did not show the song's presentation.".into(),
            Self::NotShown(title) => not_shown_words(title),
            Self::NotNow => String::new(),
        }
    }
}

impl From<ApiError> for FireError {
    fn from(e: ApiError) -> Self {
        Self::Api(e)
    }
}

/// Shows the song's playlist item (its first slide) and checks that its presentation is the active one. ProPresenter answers the
/// trigger before it has switched (about 100 ms on the rig), so the active presentation is asked again every
/// `settle_step_s` for up to `settle_s` before the trigger counts as failed. Gives back the clock's reading when the trigger
/// request was sent and how long ProPresenter took to answer it (seconds on `clock`).
async fn fire_item(
    api: &dyn ProPresenterApi,
    prepared: &Prepared,
    clock: &Clock,
    timing: &Timing,
    still: Still<'_>,
) -> Result<(f64, f64), FireError> {
    let binding = &prepared.binding;
    let playlist = api.playlist(&binding.playlist_id).await?;
    let item = playlist_items(&playlist)
        .into_iter()
        .find(|i| i.presentation_uuid == binding.presentation_uuid)
        .ok_or(FireError::NotInPlaylist)?;
    if !still() {
        return Err(FireError::NotNow);
    }
    let sent = clock();
    api.trigger_playlist_item(&binding.playlist_id, item.index)
        .await?;
    let answer = clock() - sent;
    let began = std::time::Instant::now();
    // What was on screen at each poll, when it changed: the trail that explains a flip.
    let mut trail: Vec<(Option<ActivePresentation>, u64)> = Vec::new();
    loop {
        let active = api.active_presentation_identity().await?;
        if active
            .as_ref()
            .is_some_and(|p| p.uuid == binding.presentation_uuid)
        {
            // The previous presentation may normally linger. Two distinct wrong presentations mean it flipped while settling.
            if let Some((Some(wrong), at_ms)) = trail.last() {
                if trail
                    .iter()
                    .any(|(p, _)| p.as_ref().is_some_and(|p| p.uuid != wrong.uuid))
                {
                    log_wrong_presentation(
                        prepared,
                        &item.name,
                        Some(wrong),
                        *at_ms as f64 / 1000.0,
                        &trail,
                    );
                }
            }
            return Ok((sent, answer));
        }
        if trail.last().is_none_or(|(seen, _)| *seen != active) {
            trail.push((
                active.clone(),
                ((clock() - sent).max(0.0) * 1000.0).round() as u64,
            ));
        }
        let waited = began.elapsed().as_secs_f64();
        if waited >= timing.settle_s {
            log_wrong_presentation(
                prepared,
                &item.name,
                active.as_ref(),
                clock() - sent,
                &trail,
            );
            return Err(FireError::Wrong);
        }
        let step = timing
            .settle_step_s
            .clamp(0.001, 1.0)
            .min(timing.settle_s - waited);
        tokio::time::sleep(std::time::Duration::from_secs_f64(step.max(0.001))).await;
    }
}

/// Writes down (warn) that the presentation on screen after the item trigger is not the one asked for: the song, the uuid and name
/// asked for, the uuid and name found, how long after the trigger, and the presentations seen while waiting.
fn log_wrong_presentation(
    prepared: &Prepared,
    asked_name: &str,
    found: Option<&ActivePresentation>,
    since_trigger_s: f64,
    trail: &[(Option<ActivePresentation>, u64)],
) {
    let seen: Vec<String> = trail
        .iter()
        .map(|(p, at_ms)| {
            format!(
                "{} at {at_ms} ms",
                p.as_ref().map_or("nothing", |p| p.uuid.as_str())
            )
        })
        .collect();
    tracing::warn!(
        song = %prepared.title,
        asked_uuid = %prepared.binding.presentation_uuid,
        asked_name = %asked_name,
        found_uuid = %found.map_or("nothing", |p| p.uuid.as_str()),
        found_name = %found.map_or("", |p| p.name.as_str()),
        elapsed_ms = (since_trigger_s.max(0.0) * 1000.0).round() as u64,
        seen = %seen.join(", "),
        "presenter_follow_presentation_not_the_one_asked"
    );
}

/// Whether what a step was started for still holds: the switch is on and it is the same start of the same song. Asked right before
/// anything is shown, because the answers before it may have taken seconds.
pub type Still<'a> = &'a (dyn Fn() -> bool + Send + Sync);

/// Seconds on a steady clock; measures how long ProPresenter takes (the engine's own `now` is the caller's).
pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;

fn steady_clock() -> Clock {
    let began = std::time::Instant::now();
    Arc::new(move || began.elapsed().as_secs_f64())
}

struct Pending {
    seq: u32,
    sent_at: f64,
    slide: usize,
    presentation: String,
}

/// The last triggers and the ones whose slide the poll has not seen yet.
struct Recorder {
    clock: Clock,
    records: VecDeque<TriggerRecord>,
    seq: u32,
    pending: Vec<Pending>,
    last_triggered: Option<LastTriggered>,
    changed: bool,
}

struct LastTriggered {
    name: String,
    uuid: String,
    sent_at: f64,
}

/// One trigger as it left, before it is written down.
struct Sent<'a> {
    song: &'a str,
    kind: TriggerKind,
    why: TriggerWhy,
    slide: usize,
    ok: bool,
    late_s: Option<f64>,
    answer_s: f64,
    now: f64,
    presentation: &'a str,
    presentation_name: &'a str,
}

impl Recorder {
    fn new(clock: Clock) -> Self {
        Self {
            clock,
            records: VecDeque::new(),
            seq: 0,
            pending: Vec::new(),
            last_triggered: None,
            changed: false,
        }
    }

    fn add(&mut self, sent: Sent<'_>) {
        self.seq = self.seq.wrapping_add(1);
        let record = TriggerRecord {
            seq: self.seq,
            song: sent.song.to_string(),
            kind: sent.kind,
            why: sent.why,
            slide: u32::try_from(sent.slide).unwrap_or(u32::MAX),
            ok: sent.ok,
            late_ms: sent.late_s.map(ms),
            answer_ms: ms(sent.answer_s.max(0.0)),
            seen_ms: None,
        };
        if sent.ok {
            self.last_triggered = Some(LastTriggered {
                name: sent.presentation_name.to_owned(),
                uuid: sent.presentation.to_owned(),
                sent_at: sent.now,
            });
            self.pending.push(Pending {
                seq: record.seq,
                sent_at: sent.now,
                slide: sent.slide,
                presentation: sent.presentation.to_string(),
            });
        } else {
            log_trigger(&record);
        }
        self.records.push_back(record);
        while self.records.len() > RECENT_TRIGGERS {
            self.records.pop_front();
        }
        self.changed = true;
    }

    fn waiting(&self) -> bool {
        !self.pending.is_empty()
    }

    /// The poll saw `position` on screen at `now`.
    fn seen(&mut self, now: f64, position: Option<&SlidePosition>) {
        let Some(position) = position else { return };
        let mut i = 0;
        while i < self.pending.len() {
            let p = &self.pending[i];
            if p.slide == position.index && p.presentation == position.presentation_uuid {
                let (seq, seen) = (p.seq, ms(now - p.sent_at));
                self.pending.remove(i);
                self.finish(seq, Some(seen));
            } else {
                i += 1;
            }
        }
    }

    /// Triggers the poll did not see within [`SEEN_GIVE_UP_S`] are finished without it.
    fn expire(&mut self, now: f64) {
        let mut i = 0;
        while i < self.pending.len() {
            if now - self.pending[i].sent_at > SEEN_GIVE_UP_S {
                let seq = self.pending.remove(i).seq;
                self.finish(seq, None);
            } else {
                i += 1;
            }
        }
    }

    /// Everything still waiting is finished (the song or the switch changed).
    fn drop_pending(&mut self) {
        for p in std::mem::take(&mut self.pending) {
            self.finish(p.seq, None);
        }
    }

    fn finish(&mut self, seq: u32, seen_ms: Option<f64>) {
        if let Some(record) = self.records.iter_mut().find(|r| r.seq == seq) {
            record.seen_ms = seen_ms;
            log_trigger(record);
            self.changed = true;
        }
    }
}

/// The one line per trigger, at DEBUG: never in the default log.
fn log_trigger(r: &TriggerRecord) {
    tracing::debug!(
        seq = r.seq,
        kind = ?r.kind,
        why = ?r.why,
        slide = r.slide,
        ok = r.ok,
        late_ms = ?r.late_ms,
        answer_ms = r.answer_ms,
        seen_ms = ?r.seen_ms,
        "presenter_follow_trigger"
    );
}

/// Keeps ProPresenter's slide with Playback's position. See the module notes.
pub struct Follower {
    timing: Timing,
    run: Option<Run>,
    handle: FollowHandle,
    rec: Recorder,
    /// The times of the last lines that said the presentation was changed by someone else (at most five in ten seconds).
    flips: FlipLog,
}

/// At most [`FLIP_LINES`] lines per [`FLIP_WINDOW_S`] seconds (on the engine's clock).
const FLIP_LINES: usize = 5;
const FLIP_WINDOW_S: f64 = 10.0;

#[derive(Default)]
struct FlipLog {
    at: VecDeque<f64>,
}

impl FlipLog {
    /// Whether a line may be written now; when it may, it is counted.
    fn allow(&mut self, now: f64) -> bool {
        while self.at.front().is_some_and(|t| now - t >= FLIP_WINDOW_S) {
            self.at.pop_front();
        }
        if self.at.len() >= FLIP_LINES {
            return false;
        }
        self.at.push_back(now);
        true
    }
}

impl Follower {
    pub fn new(timing: Timing) -> Self {
        Self::with_handle(timing, FollowHandle::default())
    }

    /// A follower that publishes to (and listens to) this handle, so a caller that holds the handle keeps it when the follower is
    /// replaced.
    pub fn with_handle(timing: Timing, handle: FollowHandle) -> Self {
        Self {
            timing,
            run: None,
            handle,
            rec: Recorder::new(steady_clock()),
            flips: FlipLog::default(),
        }
    }

    /// Another clock for the durations of the answers (tests).
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.rec.clock = clock;
        self
    }

    pub fn handle(&self) -> FollowHandle {
        self.handle.clone()
    }

    /// The switch is off: the song being followed is forgotten and nothing is sent. The same as a step with `enabled: false`, for
    /// a caller that has no API to give.
    pub fn switch_off(&mut self) {
        self.run = None;
        self.rec.drop_pending();
        self.rec.last_triggered = None;
        self.publish_recent();
        self.handle.try_again.store(false, Ordering::SeqCst);
        self.handle
            .not_shown
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        self.handle
            .set(FollowStatus::bare(FollowState::Off, "Switch is off"));
    }

    /// Forgets the song being followed (the next step starts it again, as a new song).
    pub fn reset(&mut self) {
        self.run = None;
        self.rec.drop_pending();
        self.publish_recent();
    }

    /// The song that is being followed says whether ProPresenter would not show it; the others keep what they said until they are shown.
    fn publish_not_shown(&self) {
        let Some(run) = self.run.as_ref() else {
            return;
        };
        let mut shown = self
            .handle
            .not_shown
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        match &run.not_shown {
            Some(title) => {
                shown.insert(run.key.clone(), title.clone());
            }
            None => {
                shown.remove(&run.key);
            }
        }
    }

    fn publish_recent(&mut self) {
        if std::mem::take(&mut self.rec.changed) {
            *self.handle.recent.lock().unwrap_or_else(|p| p.into_inner()) =
                self.rec.records.iter().cloned().collect();
        }
    }

    /// One look. Never fails: what went wrong is counted and shown in the status.
    pub async fn step(&mut self, api: &dyn ProPresenterApi, input: &Input<'_>) {
        self.step_while(api, input, &|| true).await;
    }

    /// [`Self::step`] for a caller whose switch and song can change while ProPresenter is being asked: nothing is shown once
    /// `still` says no.
    pub async fn step_while(
        &mut self,
        api: &dyn ProPresenterApi,
        input: &Input<'_>,
        still: Still<'_>,
    ) {
        let status = self.drive(api, input, still).await;
        self.publish_recent();
        self.publish_not_shown();
        self.handle.set(status);
    }

    async fn drive(
        &mut self,
        api: &dyn ProPresenterApi,
        input: &Input<'_>,
        still: Still<'_>,
    ) -> FollowStatus {
        let now = input.now;
        let tick_clock = (self.rec.clock)();
        let timing = self.timing;
        let retry = self.handle.try_again.swap(false, Ordering::SeqCst);
        if !input.enabled {
            self.run = None;
            self.rec.drop_pending();
            return FollowStatus::bare(FollowState::Off, "Switch is off");
        }
        let Some(playback) = input.playback.filter(|p| p.position.is_finite()) else {
            return FollowStatus::bare(FollowState::Idle, "Playback is not on a song");
        };
        let Some(song) = input.song else {
            return FollowStatus::bare(
                FollowState::Idle,
                "Playback is on a song that is not in the plan",
            );
        };
        let Some(prepared) = song.prepared.as_ref() else {
            self.run = None;
            self.rec.drop_pending();
            return FollowStatus {
                song_key: Some(song.key.clone()),
                song_title: Some(song.title.clone()),
                ..FollowStatus::bare(FollowState::NotFollowed, &song.readiness_text)
            };
        };
        let target = (
            prepared.binding.playlist_id.clone(),
            prepared.binding.presentation_uuid.clone(),
        );
        match self.run.as_mut() {
            Some(run) if run.key == song.key => {
                if run.target != target {
                    // The song moved to another playlist item or presentation: it has to be shown again.
                    run.target = target;
                    run.started = false;
                    run.last_fired = None;
                }
            }
            _ => {
                self.rec.drop_pending();
                let mut run = Run::new(&song.key, target);
                run.seen_starts = playback.starts;
                self.run = Some(run);
            }
        }
        let Some(run) = self.run.as_mut() else {
            return FollowStatus::bare(FollowState::Idle, "Nothing to follow");
        };
        if retry {
            run.forget_failures();
        }
        // The song started from the top again (a start Playback announced, not a resume): its item is shown again, at once, also
        // when failures had paused following. A start seen while nothing plays (another song played in between, this one is only
        // loaded) counts when the song plays.
        if playback.playing && playback.starts != run.seen_starts {
            run.seen_starts = playback.starts;
            run.started = false;
            run.last_fired = None;
            run.unanswered = None;
            run.last_item_at = None;
            run.hold = None;
            run.signal_at = None;
            run.forget_failures();
        }
        if playback.playing && !run.started && run.signal_at.is_none() {
            run.signal_at = Some(now - playback.age_s.max(0.0));
        }

        // Where the schedule is: the last step at or before the position (the first slide before the first step).
        let at = playback.position + f64::from(input.offset_ms) / 1000.0;
        let steps = &prepared.schedule.steps;
        let reached = steps.partition_point(|s| s.time_s <= at);
        let (wanted, section, cue_s) = match reached.checked_sub(1).and_then(|i| steps.get(i)) {
            Some(step) => (step.flat_index, step.playback_section, Some(step.time_s)),
            None => (0, 0, None),
        };

        if !run.started {
            run.opening = cue_s.is_none();
        }
        // Whether the slide follows the position now: while the song plays, and while it is paused after somebody moved it.
        let follows = if playback.playing {
            run.rest = None;
            true
        } else {
            let moved = Rest::look(&mut run.rest, playback.position, now);
            let ended = cue_s.is_none()
                && steps
                    .last()
                    .is_some_and(|s| run.last_fired == Some(s.flat_index));
            moved && run.started && run.last_fired.is_some() && !ended
        };
        self.rec.expire(now);
        // The presentation this step saw on screen, when it asked.
        let mut on_screen = None;
        if !run.paused {
            // A person's click: read where ProPresenter is, about four times a second (more often while a trigger waits to be
            // seen, so the time it took is not rounded to the poll).
            let every = if self.rec.waiting() {
                timing.fast_poll_s.min(timing.poll_s)
            } else {
                timing.poll_s
            };
            // ... and right before a slide is changed: a click since the last look is the person's choice, the cue does not take
            // the screen back.
            let about_to_change = follows
                && now >= run.retry_at
                && run.last_fired.is_some_and(|slide| slide != wanted)
                && !run.waits_for_authorisation(Some(wanted), now);
            if run.started
                && run.hold.is_none()
                && (about_to_change || now - run.last_poll_at >= every - 1e-9)
            {
                run.last_poll_at = now;
                match api.slide_position().await {
                    Ok(position) => {
                        self.rec.seen(now, position.as_ref());
                        if let (Some(p), Some(last)) =
                            (position.as_ref(), self.rec.last_triggered.as_ref())
                        {
                            // Written once per change, and only when it is not the song StagePilot showed: whoever or whatever
                            // changed it, the log says which presentation, which slide and how long after our last trigger.
                            let changed =
                                run.seen_presentation.as_deref() != Some(&p.presentation_uuid);
                            if changed && p.presentation_uuid != last.uuid && self.flips.allow(now)
                            {
                                tracing::info!(
                                    song = %song.title,
                                    last_triggered_uuid = %last.uuid,
                                    last_triggered_name = %last.name,
                                    found_uuid = %p.presentation_uuid,
                                    found_name = %p.presentation_name,
                                    slide = p.index,
                                    since_our_trigger_ms = ((now - last.sent_at).max(0.0) * 1000.0).round() as u64,
                                    "presenter_follow_presentation_changed_by_someone_else"
                                );
                            }
                        }
                        run.seen_presentation =
                            position.as_ref().map(|p| p.presentation_uuid.clone());
                        on_screen.clone_from(&run.seen_presentation);
                        let slide = position
                            .as_ref()
                            .filter(|p| p.presentation_uuid == prepared.binding.presentation_uuid)
                            .map(|p| p.index);
                        // A trigger whose answer never came was taken after all: the slide is ours, not a person's.
                        if slide.is_some() && slide == run.unanswered {
                            run.last_fired = run.unanswered.take();
                        }
                        if let (Some(expected), true) =
                            (run.last_fired, now - run.last_fire_at >= timing.grace_s)
                        {
                            if slide != Some(expected) {
                                run.hold = match (run.opening, cue_s) {
                                    (true, Some(_)) => None,
                                    (true, None) => Some(Hold { section: None }),
                                    (false, _) => Some(Hold {
                                        section: Some(section),
                                    }),
                                };
                                run.last_fired = None;
                                run.unanswered = None;
                            }
                        }
                    }
                    Err(_) => {
                        if run
                            .last_warn_at
                            .is_none_or(|w| now - w >= timing.warn_every_s)
                        {
                            run.last_warn_at = Some(now);
                            tracing::warn!("presenter_follow_slide_read_failed");
                        }
                    }
                }
            }
            // (Not while paused: a scrub does not take the screen back.)
            if let Some(hold) = run.hold.filter(|_| playback.playing) {
                if hold.section.map_or(cue_s.is_some(), |held| held != section) {
                    run.hold = None;
                    run.last_fired = None;
                }
            }
            // While paused only the song's own presentation, seen on screen in this very step, gets another slide.
            let ours = playback.playing
                || on_screen.as_deref() == Some(prepared.binding.presentation_uuid.as_str());
            if run.hold.is_none() && follows && ours && now >= run.retry_at {
                let want = Want {
                    slide: wanted,
                    cue_s,
                    at,
                };
                Self::bring_up_to_date(
                    api,
                    run,
                    &mut self.rec,
                    &song.title,
                    prepared,
                    &want,
                    on_screen,
                    (now, tick_clock),
                    &timing,
                    still,
                )
                .await;
                if cue_s.is_some() && run.last_fired == Some(wanted) {
                    run.opening = false;
                }
            }
        }
        self.status_of(song, prepared, playback, section)
    }

    /// Shows the song's item and records the trigger.
    #[allow(clippy::too_many_arguments)]
    async fn show_item(
        api: &dyn ProPresenterApi,
        run: &mut Run,
        rec: &mut Recorder,
        title: &str,
        prepared: &Prepared,
        (now, tick_clock): (f64, f64),
        timing: &Timing,
        still: Still<'_>,
    ) -> Result<(), FireError> {
        let presentation = prepared.binding.presentation_uuid.as_str();
        let file = prepared.binding.file.as_str();
        let presentation_name = file.strip_suffix(".pro").unwrap_or(file);
        // An earlier try was not seen in time: it may have worked after all. An item that is on screen now is never triggered
        // again (that would restart its first slide and background).
        if run.item_unsure {
            if let Some(uuid) = api.active_presentation().await? {
                if uuid == presentation {
                    run.item_unsure = false;
                    run.not_shown = None;
                    run.seen_presentation = Some(uuid);
                    return Ok(());
                }
            }
        }
        let began = (rec.clock)();
        let mut result = fire_item(api, prepared, &rec.clock, timing, still).await;
        if matches!(result, Err(FireError::Api(ApiError::Status(403)))) {
            let answered = now + ((rec.clock)() - tick_clock);
            result = Err(if run.ask_again(None, answered, timing) {
                FireError::NotNow
            } else {
                // Still 403 after every try: the song is named, so the status can say which one and what to do.
                FireError::NotShown(prepared.title.clone())
            });
        } else {
            run.authorising = None;
        }
        if matches!(result, Err(FireError::NotNow)) {
            // The next step may ask at once (or when the 403's wait is over).
            run.last_item_at = None;
            return Err(FireError::NotNow);
        }
        run.item_unsure = matches!(result, Err(FireError::Wrong));
        run.not_shown = match &result {
            Err(FireError::NotShown(title)) => Some(title.clone()),
            Ok(_) => None,
            // Another failure says nothing new about the 403.
            Err(_) => run.not_shown.take(),
        };
        match &result {
            Ok((sent, answer)) => {
                run.seen_presentation = Some(presentation.to_owned());
                let late_s = run
                    .signal_at
                    .take()
                    .map(|s| (now - s) + (sent - tick_clock));
                rec.add(Sent {
                    song: title,
                    kind: TriggerKind::Item,
                    why: TriggerWhy::Play,
                    slide: 0,
                    ok: true,
                    late_s,
                    answer_s: *answer,
                    now: now + (sent - tick_clock),
                    presentation,
                    presentation_name,
                });
            }
            Err(_) => {
                let spent = (rec.clock)() - began;
                rec.add(Sent {
                    song: title,
                    kind: TriggerKind::Item,
                    why: TriggerWhy::Play,
                    slide: 0,
                    ok: false,
                    late_s: None,
                    answer_s: spent,
                    now,
                    presentation,
                    presentation_name,
                });
            }
        }
        result.map(|_| ())
    }

    /// Shows the song's item when it has not been shown, then the wanted slide when it is not the one on screen.
    #[allow(clippy::too_many_arguments)]
    async fn bring_up_to_date(
        api: &dyn ProPresenterApi,
        run: &mut Run,
        rec: &mut Recorder,
        title: &str,
        prepared: &Prepared,
        want: &Want,
        on_screen: Option<String>,
        times: (f64, f64),
        timing: &Timing,
        still: Still<'_>,
    ) {
        let (now, tick_clock) = times;
        let clock = rec.clock.clone();
        // The engine's time now that ProPresenter has answered: a slow answer must not use up the grace time.
        let answered = || now + (clock() - tick_clock);
        if run.waits_for_authorisation(None, now) {
            return;
        }
        let mut on_screen = on_screen;
        if !run.started {
            if run.last_item_at.is_some_and(|t| now - t < timing.refire_s) {
                return;
            }
            run.last_item_at = Some(now);
            match Self::show_item(api, run, rec, title, prepared, times, timing, still).await {
                Ok(()) => {
                    run.started = true;
                    run.last_fired = Some(0);
                    run.last_fire_at = answered();
                    run.succeeded();
                    on_screen = Some(prepared.binding.presentation_uuid.clone());
                }
                Err(FireError::NotNow) => return,
                Err(error) => {
                    run.failed(answered(), timing, &error.words());
                    return;
                }
            }
        }
        if run.last_fired == Some(want.slide) || run.waits_for_authorisation(Some(want.slide), now)
        {
            return;
        }
        // The song's presentation must be the one on screen before a slide is triggered (this step may have seen it a moment
        // ago).
        let active = if on_screen.is_some() {
            Ok(on_screen)
        } else {
            api.active_presentation().await
        };
        match active {
            Ok(Some(uuid)) if uuid == prepared.binding.presentation_uuid => {}
            Ok(_) => {
                // The wrong presentation is on screen: the item is shown again, but at most once per `refire_s`. Until then
                // nothing is asked, so this is not a loop of reads.
                if let Some(at) = run.last_item_at.filter(|t| now - t < timing.refire_s) {
                    run.retry_at = at + timing.refire_s;
                    return;
                }
                run.last_item_at = Some(now);
                match Self::show_item(api, run, rec, title, prepared, times, timing, still).await {
                    Ok(()) => {
                        run.last_fired = Some(0);
                        run.last_fire_at = answered();
                    }
                    Err(FireError::NotNow) => return,
                    Err(error) => {
                        run.failed(answered(), timing, &error.words());
                        return;
                    }
                }
                if run.last_fired == Some(want.slide) {
                    run.succeeded();
                    return;
                }
            }
            Err(error) => {
                run.failed(answered(), timing, &error.words());
                return;
            }
        }
        if !still() {
            return;
        }
        let before = (rec.clock)();
        let result = api.trigger_slide(want.slide).await;
        let answer_s = (rec.clock)() - before;
        if matches!(result, Err(ApiError::Status(403)))
            && run.ask_again(Some(want.slide), answered(), timing)
        {
            return;
        }
        run.authorising = None;
        run.unanswered = matches!(result, Err(ApiError::NoAnswer(_))).then_some(want.slide);
        let late_s = want.cue_s.map(|cue| want.at - cue + (before - tick_clock));
        let why = match late_s {
            Some(late) if late <= CATCH_UP_S => TriggerWhy::Cue,
            _ => TriggerWhy::CatchUp,
        };
        rec.add(Sent {
            song: title,
            kind: TriggerKind::Slide,
            why,
            slide: want.slide,
            ok: result.is_ok(),
            late_s,
            answer_s,
            now: now + (before - tick_clock),
            presentation: &prepared.binding.presentation_uuid,
            presentation_name: prepared
                .binding
                .file
                .strip_suffix(".pro")
                .unwrap_or(&prepared.binding.file),
        });
        match result {
            Ok(()) => {
                run.last_fired = Some(want.slide);
                run.last_fire_at = answered();
                run.succeeded();
            }
            Err(error) => run.failed(answered(), timing, &error.words()),
        }
    }

    fn status_of(
        &self,
        song: &SongView,
        prepared: &Prepared,
        playback: PlaybackNow,
        section: usize,
    ) -> FollowStatus {
        let Some(run) = self.run.as_ref() else {
            return FollowStatus::bare(FollowState::Idle, "Nothing to follow");
        };
        let mut status = FollowStatus {
            state: FollowState::Following,
            message: song.readiness_text.clone(),
            song_key: Some(song.key.clone()),
            song_title: Some(song.title.clone()),
            section: prepared.section_names.get(section).map(|name| SectionNow {
                index: section,
                name: name.clone(),
            }),
            slide: run.last_fired,
            hold_reason: None,
        };
        if run.paused {
            status.state = FollowState::Paused;
            status.section = None;
            status.message = match &run.not_shown {
                Some(title) => format!("Paused: ProPresenter would not show {title}. {NOT_SHOWN_ADVICE}"),
                None => format!(
                    "Paused: ProPresenter did not take {} slide changes in a row ({}) Following starts again with the next song, or press Try again.",
                    run.failures,
                    run.last_error.clone().unwrap_or_default()
                ),
            };
        } else if run.hold.is_some() {
            status.state = FollowState::Held;
            status.hold_reason = Some(HOLD_REASON.to_string());
            status.message = HOLD_REASON.to_string();
        } else if !playback.playing {
            // Stopped or paused: nothing is being followed at this moment, so the summary must not say it is.
            status.state = FollowState::Ready;
            if run.started {
                status.message = READY_WAITING.to_string();
            }
        }
        status
    }
}

/// The slide the position asks for and the cue's time it comes from.
struct Want {
    slide: usize,
    /// The schedule step's time; `None` before the first step.
    cue_s: Option<f64>,
    /// The position with the offset.
    at: f64,
}

#[cfg(test)]
mod flip_log_tests {
    use super::FlipLog;

    /// At most five lines in ten seconds: the sixth waits for the oldest to be ten seconds old.
    #[test]
    fn at_most_five_flip_lines_in_ten_seconds() {
        let mut log = FlipLog::default();
        let allowed: Vec<bool> = [0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 9.9]
            .iter()
            .map(|t| log.allow(*t))
            .collect();
        assert_eq!(allowed, [true, true, true, true, true, false, false]);
        // The window moves on: the first line is 10 s old at 10.0, so one more line is allowed, then the second ages out.
        assert!(log.allow(10.0));
        assert!(!log.allow(10.1));
        assert!(log.allow(10.5));
    }
}
