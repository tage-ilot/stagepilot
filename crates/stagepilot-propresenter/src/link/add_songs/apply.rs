//! Doing it: the backup, the files, the wait for ProPresenter to load them, the one playlist write and the read-back.

use super::authorize::{no_longer_refused, Authorized, Left, LoadedSong, NotReady};
use super::plan::{insert_position, item_kind, item_name, item_uuids, items_of};
use super::screen_add::{ScreenJob, Unavailable};
use super::screen_reason::{classify_screen_words, is_screen_code, locked_block, no_access_block};
use super::template::lines_of_fix;
use super::{
    guesses_of, AddSongs, FallbackKind, FallbackOffer, Plan, PlanError, PlanRequest, SongAction,
    SongGuess, SongPlan, TemplateOutcome, TemplateResult, WantedSong, PLAYBACK_ARRANGEMENT,
};
use crate::follow::prepare::{AutoPresenterVerdict, Readiness};
use crate::link::api::{retry_while_unauthorised, ApiError, LibraryEntry};
use crate::link::{ImportRequest, LinkError, SelectOutcome, PLAYBACK_LIBRARY, SONGS_LIBRARY};
use crate::pro_file::{build_copy_cued, CopyRequest, KeyOutcome, ProError};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;
use ts_rs::TS;

/// How many playlist backups are kept.
pub const KEEP_BACKUPS: usize = 20;

/// The waits of an apply. The product's are in [`Timing::default`].
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// How often ProPresenter's library listing is looked at while a new file has no id.
    pub poll: Duration,
    /// After this long without an id the library is selected on screen, once.
    pub select_after: Duration,
    /// After this long without an id the song is reported as not loaded.
    pub give_up: Duration,
    /// A copy ProPresenter LISTS (by its file name) but gives no id: this long after the library was selected on screen it is
    /// no longer waited for; it goes to the screen add.
    pub unopened_wait: Duration,
    /// How long ProPresenter is given before the playlist is read back.
    pub read_back: Duration,
    /// ProPresenter answers 403 for a song until MultiTracks has authorised it (usually the second attempt): a 403 is asked again,
    /// this many tries in all ...
    pub authorise_tries: u32,
    /// ... this long apart.
    pub authorise_wait: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            poll: Duration::from_secs(2),
            select_after: Duration::from_secs(10),
            give_up: Duration::from_secs(30),
            unopened_wait: Duration::from_secs(4),
            read_back: Duration::from_secs(10),
            authorise_tries: 3,
            authorise_wait: Duration::from_secs(3),
        }
    }
}

impl Timing {
    /// Almost no waiting (tests).
    pub fn quick() -> Self {
        Self {
            poll: Duration::from_millis(5),
            select_after: Duration::from_millis(25),
            give_up: Duration::from_millis(80),
            unopened_wait: Duration::from_millis(15),
            read_back: Duration::from_millis(1),
            authorise_tries: 3,
            authorise_wait: Duration::from_millis(2),
        }
    }
}

/// The steps a job reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, rename = "AddSongsStep")]
pub enum Step {
    Check,
    Backup,
    Library,
    /// BUILD-21C: the Lyrics Bus template of a song that has no cues, set in Playback before the song's copy is made.
    Template,
    Import,
    Copy,
    Load,
    Playlist,
    ReadBack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, rename = "AddSongsStepState")]
pub enum StepState {
    Running,
    Done,
    Failed,
    /// The step began and was not needed after all (nothing was written, or the song was left out): it never stays `Running` when
    /// the job has ended (BUILD-23A).
    Skipped,
    /// Something worth saying that is neither.
    Note,
}

/// One thing that happened, in plain words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, rename = "AddSongsEvent")]
pub struct Event {
    /// The song it is about (`ref_id`), or none for the playlist as a whole.
    pub song: Option<String>,
    pub step: Step,
    pub state: StepState,
    pub text: String,
    /// Milliseconds since the job started (BUILD-23A: what each step cost can be read from the job).
    #[ts(type = "number")]
    pub elapsed_ms: u64,
    /// For `Done`, `Failed` and `Skipped`: how long the step took from its `Running` event, in milliseconds.
    #[ts(type = "number | null")]
    pub took_ms: Option<u64>,
}

/// Where events go.
pub trait Progress: Send + Sync {
    fn event(&self, event: Event);
}

/// Asked before anything is touched and again before every song and before the playlist is written.
pub trait Guard: Send + Sync {
    /// `Err(why)` when it is not safe to go on (a song is playing).
    fn check(&self) -> Result<(), String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, rename = "AddSongsSongStatus")]
pub enum SongStatus {
    /// In the playlist now (or, with `playlist_changed` false, would be).
    Added,
    /// Its copy was already an item of the playlist: left as it is.
    AlreadyThere,
    /// The person left it out.
    Skipped,
    Failed,
    /// Not reached (a shared reason stopped the whole change before this song).
    NotTried,
    /// The song could not be done the normal way and `offer` says what is offered instead (and `text` why). Not an error: the person
    /// says Continue (or picks another way), and the playlist has everything else.
    NeedsChoice,
    /// The file was made but ProPresenter had not loaded it, so it is not in the playlist yet.
    NotLoaded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, rename = "AddSongsSongResult")]
pub struct SongResult {
    pub auto_presenter: AutoPresenterVerdict,
    pub ref_id: String,
    pub title: String,
    pub status: SongStatus,
    /// The Playback-library file used or made, without `.pro`.
    pub file: Option<String>,
    pub text: String,
    /// `wrong_song`, `needs_library_open`, `unmapped`, `live_on_screen`, `not_opened` (ProPresenter lists the copy but has not opened it), ...
    pub code: Option<String>,
    /// Sections that fit more than one group and were given one: check them in ProPresenter. Never a reason to stop.
    pub guesses: Vec<SongGuess>,
    /// One line that says what to do about `text` (`Do this`).
    pub do_this: Option<String>,
    /// For `needs_choice`: the one pre-selected default and what it is made from.
    pub offer: Option<FallbackOffer>,
    /// A warning that never stops the song (`ProPresenter says this song is not authorised by MultiTracks; it may refuse to show`).
    pub warning: Option<String>,
    /// The song is in the playlist and ProPresenter cannot show it yet: it has not opened the copy, or has not authorized it.
    #[serde(skip)]
    #[ts(skip)]
    pub left: Option<Left>,
    /// The way out the copy was made by, when the person chose one.
    pub via: Option<FallbackKind>,
    /// What came of setting the song's Lyrics Bus template in Playback, for a song the plan offered that fix and the person allowed it. A
    /// result that is not `template_set` leaves the song imported as before, with the words of its `auto_presenter`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub template: Option<TemplateResult>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, rename = "AddSongsOutcome")]
pub enum ApplyOutcome {
    /// Written and read back as planned.
    Done,
    /// Written; the read-back differs from the plan (see `differences`).
    DoneWithDifferences,
    /// Files are made but ProPresenter has not loaded them: the playlist was not written. Press Try again.
    NeedsLibraryOpen,
    /// A song failed and nothing else could be written; the playlist was not written.
    Stopped,
    /// Nothing could be written because every song that was left needs a choice (see each song's `offer`); the playlist was not written.
    NeedsChoice,
    /// A song started playing; nothing more was done and the playlist was not written.
    SongPlaying,
    /// ProPresenter is showing something on screen (or would not say): no screen step was run, nothing was typed or clicked.
    /// Files already made are kept; press Try again once it is clear.
    LiveOnScreen,
    /// The screen of the ProPresenter computer cannot be used (locked, ProPresenter has no open window, or no permission): no screen
    /// step was tried for the songs that were left, and `message` says which in the same words as the job's step and the songs'
    /// results. Files already made are kept; press Try again once it is fixed.
    ScreenBlocked,
    /// ProPresenter refused the new playlist: it is unchanged.
    PlaylistRefused,
    /// The playlist write failed in another way: look at the playlist (the backup is kept).
    PlaylistFailed,
    BackupFailed,
    /// ProPresenter's API did not answer; nothing was changed.
    NotReachable,
    /// Nothing was left to add (every song was left out or is already there).
    NothingToDo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, rename = "AddSongsReport")]
pub struct ApplyReport {
    pub outcome: ApplyOutcome,
    /// One or two plain sentences.
    pub message: String,
    /// ProPresenter's own words from `GET /version`.
    pub version: Option<String>,
    /// Where the playlist was saved before anything changed.
    pub backup: Option<String>,
    pub songs: Vec<SongResult>,
    /// Everything the read-back found different from the plan.
    pub differences: Vec<String>,
    /// The playlist was written.
    pub playlist_changed: bool,
}

/// A plan that passed [`AddSongs::begin`]: ready to run.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub plan: Plan,
    request: PlanRequest,
    skip: Vec<String>,
}

/// Why an apply did not start at all (nothing was changed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyRefusal {
    Plan(PlanError),
    /// What is true now would give another plan than the one shown.
    PlanChanged,
    /// The playlist side cannot be done (the header is not there, ...).
    PlaylistBlocked(String),
    /// These songs are stuck and were not left out.
    StuckNotSkipped(Vec<String>),
    /// `skip` names songs that are not in the plan.
    UnknownSkip(Vec<String>),
    NothingToAdd,
    /// A song is playing.
    SongPlaying(String),
}

impl ApplyRefusal {
    pub fn words(&self) -> String {
        match self {
            Self::Plan(e) => e.words(),
            Self::PlanChanged => {
                "Something changed in ProPresenter or in Playback since the preview. Look at the preview again.".into()
            }
            Self::PlaylistBlocked(why) => why.clone(),
            Self::StuckNotSkipped(ids) => format!(
                "{} song(s) cannot be added. Leave them out to go on.",
                ids.len()
            ),
            Self::UnknownSkip(_) => "A song to leave out is not in the preview.".into(),
            Self::NothingToAdd => "No song is left to add.".into(),
            Self::SongPlaying(why) => why.clone(),
        }
    }
}

impl std::fmt::Display for ApplyRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.words())
    }
}

impl std::error::Error for ApplyRefusal {}

/// A refused write (404) that nothing shows the new song to be the cause of.
pub(super) const UNEXPLAINED_TEXT: &str = "Not added: ProPresenter refused the new playlist and does not say why. The cause may already have been in the playlist (for example a presentation that was just made), so nothing is known against this song.";

/// What a person is told when ProPresenter says a song is not authorised by MultiTracks.
pub const NOT_AUTHORISED_WORDS: &str =
    "ProPresenter says this song is not authorised by MultiTracks; it may refuse to show.";
const OPEN_LIBRARY_ONCE: &str =
    "Open the Playback library in ProPresenter once, then press Try again.";
const NOT_LOADED_TEXT: &str = "ProPresenter has not loaded this song's copy yet.";
const NO_IMPORT_DO: &str = "Press Continue to use the default, or fix the import and try it again.";

/// A song that cannot go on: a code, the real reason in a sentence and one line that says what to do.
pub(super) struct Failure {
    code: &'static str,
    pub(super) text: String,
    do_this: Option<String>,
}

/// One sentence for the job's "Made ..." line: which song-information fields the copy got from where (nothing when it got none).
fn filled_words(filled: &[crate::pro_file::metadata::Resolved]) -> String {
    let written: Vec<String> = filled
        .iter()
        .filter(|r| r.writes())
        .filter_map(|r| {
            r.source.map(|source| {
                format!(
                    "{} ({})",
                    r.field.label().to_lowercase(),
                    source.from_words()
                )
            })
        })
        .collect();
    if written.is_empty() {
        String::new()
    } else {
        format!(" Song information filled in: {}.", written.join(", "))
    }
}

fn failure(code: &'static str, text: impl Into<String>) -> Failure {
    Failure {
        code,
        text: text.into(),
        do_this: None,
    }
}

fn link_failure(step: &str, error: &LinkError) -> Failure {
    failure("link", format!("{step}: {}", error.words()))
}

/// A reason that holds for every step on the screen, kept to say once for the songs that still need it.
#[derive(Debug, Clone)]
pub(super) struct Block {
    pub(super) code: &'static str,
    pub(super) text: String,
    pub(super) do_this: String,
}

/// The block for a screen that is live and may not be used (or changed while a job worked): the words say what and what is left alone.
pub(super) fn live_block(words: String) -> Block {
    Block {
        code: "live_on_screen",
        text: words,
        do_this: "Wait until nobody is using the computer, or until the screen is clear, then press Continue.".into(),
    }
}

impl Block {
    fn of(failed: &Failure) -> Self {
        Self {
            code: failed.code,
            text: failed.text.clone(),
            do_this: failed
                .do_this
                .clone()
                .unwrap_or_else(|| NO_IMPORT_DO.to_string()),
        }
    }

    pub(super) fn failure(&self) -> Failure {
        Failure {
            code: self.code,
            text: self.text.clone(),
            do_this: (!self.do_this.is_empty()).then(|| self.do_this.clone()),
        }
    }

    /// The reason and what to do, in one text: what the job's step, its message and a waiting song's result say (BUILD-22E).
    pub(super) fn words(&self) -> String {
        format!("{} {}", self.text, self.do_this).trim().to_string()
    }

    /// Whether this is one of the reasons the screen cannot be used at all (not something live on it).
    pub(super) fn is_screen(&self) -> bool {
        is_screen_code(self.code)
    }

    /// Puts the reason on a song the screen could not be used for: it waits, in the same words as the job.
    pub(super) fn wait_result(&self, result: &mut SongResult) {
        result.status = SongStatus::NotLoaded;
        result.code = Some(self.code.to_string());
        result.text = self.words();
        result.do_this = (!self.do_this.is_empty()).then(|| self.do_this.clone());
    }
}

/// What the job row says about `select_library`: when it did not work, the real reason it gave.
pub(super) fn select_words(outcome: &SelectOutcome) -> String {
    if outcome.tried {
        return "Selected the Playback library on screen so ProPresenter loads it.".to_string();
    }
    match outcome
        .detail
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
    {
        Some(detail) => {
            format!("StagePilot could not select the Playback library on screen: {detail}")
        }
        None => "StagePilot could not select the Playback library on screen.".to_string(),
    }
}

/// The real reason an import on screen did not work, in plain words, and one line that says what to do. The screen script names
/// the step it stopped at; the words of the step are matched, never guessed at.
pub(super) fn explain_import(error: &LinkError, id: u64, locked: Option<bool>) -> Failure {
    let make = |code: &'static str, text: String, do_this: &str| Failure {
        code,
        text,
        do_this: Some(do_this.to_string()),
    };
    // The locked screen, a missing window and a missing permission make EVERY screen step fail: one classification, the same
    // words as the job's step and message (BUILD-22E).
    if let Some(block) = classify_screen_words(&error.words(), locked) {
        return block.failure();
    }
    match error {
        LinkError::CannotImport(why) => make(
            "no_import",
            format!("ProPresenter's Search cannot be used from here. {why}"),
            "Press Continue to use the default.",
        ),
        LinkError::Timeout(_) => make(
            "import_timeout",
            "ProPresenter did not answer on screen in time.".into(),
            "Check that ProPresenter is open and not busy, then try the import again.",
        ),
        LinkError::Screen { step, message } => {
            let step = step.to_lowercase();
            let said = message.to_lowercase();
            if not_in_front(&step, &said) {
                make(
                    "not_in_front",
                    if step.contains("open the search panel") {
                        "ProPresenter was not in front, so its Search panel did not open.".into()
                    } else {
                        "ProPresenter was not in front, so StagePilot did not touch it.".into()
                    },
                    "Leave ProPresenter in front on its computer (screen unlocked, nothing else on top of it), then try the import again.",
                )
            } else if step.contains("find propresenter") || said.contains("not running") {
                make(
                    "not_running",
                    "ProPresenter is not running on the ProPresenter computer.".into(),
                    "Open ProPresenter, then try the import again.",
                )
            } else if step.contains("choose the multitracks source") {
                make(
                    "login_needed",
                    "ProPresenter's Search has no MultiTracks source to look in: the MultiTracks login is probably missing.".into(),
                    "In ProPresenter open Search and sign in to MultiTracks, then try the import again.",
                )
            } else if step.contains("read the search result")
                || said.contains("found no song")
                || said.contains("not exactly one")
            {
                make(
                    "search_empty",
                    format!("ProPresenter's Search found no single song for MultiTracks number {id}."),
                    "Check the MultiTracks login in ProPresenter's Search, or press Continue to use the default.",
                )
            } else if step.contains("open the search panel")
                || said.contains("search button")
                || said.contains("search panel did not open")
            {
                make(
                    "search_closed",
                    "ProPresenter's Search panel did not open.".into(),
                    "Bring ProPresenter to the front on its computer (screen unlocked), then try the import again.",
                )
            } else {
                make(
                    "import_failed",
                    format!(
                        "The import stopped at the step \"{step}\": {}",
                        message.trim()
                    ),
                    "Try the import again, or press Continue to use the default.",
                )
            }
        }
        other => make(
            "import_failed",
            other.words(),
            "Try the import again, or press Continue to use the default.",
        ),
    }
}

/// Whether the screen script stopped because ProPresenter was not the front app (it says so in its own words: BUILD-22C). Both texts
/// are lower case.
fn not_in_front(step: &str, said: &str) -> bool {
    step.contains("bring propresenter")
        || said.contains("not in front")
        || said.contains("brought to the front")
        || said.contains("not the front app")
}

/// The song is not added by this change: its status says it needs a choice, with the real reason, what to do and the offered
/// default. A song with no offer (a way out that failed itself) is offered nothing but the always-there alternatives.
fn park(result: &mut SongResult, song: &SongPlan, run: &Run<'_>, failed: Failure) {
    run.say(
        Some(&song.ref_id),
        Step::Copy,
        StepState::Note,
        format!("Needs your choice: {}", failed.text),
    );
    result.status = SongStatus::NeedsChoice;
    result.file = None;
    result.code = Some(failed.code.to_string());
    result.text = failed.text;
    result.do_this = failed.do_this;
    result.offer = Some(song.offer.clone().unwrap_or_else(|| FallbackOffer {
        default: None,
        text: String::new(),
        source: None,
        other_id: None,
        file: None,
    }));
}

/// The reason the screen could not be used, when a song waits or needs a choice because of it, in the words of the job: the first
/// such song's words, and whether a song waits (`NotLoaded`) for it. One reason holds for all of them.
pub(super) fn screen_words_of(results: &[SongResult]) -> Option<(String, bool)> {
    let blocked = |r: &&SongResult| r.code.as_deref().is_some_and(is_screen_code);
    let waiting = results
        .iter()
        .filter(blocked)
        .any(|r| r.status == SongStatus::NotLoaded);
    let first = results
        .iter()
        .filter(blocked)
        .find(|r| matches!(r.status, SongStatus::NotLoaded | SongStatus::NeedsChoice))?;
    let words = match (first.status, &first.do_this) {
        (SongStatus::NeedsChoice, Some(do_this)) => format!("{} {do_this}", first.text),
        _ => first.text.clone(),
    };
    Some((words, waiting))
}

/// `2 added, 1 needs your choice`: what happened to the songs, as counts. Zero counts are left out.
pub fn counts_words(results: &[SongResult]) -> String {
    let count = |status: SongStatus| results.iter().filter(|r| r.status == status).count();
    let mut parts: Vec<String> = Vec::new();
    let added = count(SongStatus::Added);
    parts.push(format!("{added} added"));
    let choose = count(SongStatus::NeedsChoice);
    if choose > 0 {
        parts.push(if choose == 1 {
            "1 needs your choice".to_string()
        } else {
            format!("{choose} need your choice")
        });
    }
    let failed = count(SongStatus::Failed);
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    let waiting = count(SongStatus::NotLoaded);
    if waiting > 0 {
        parts.push(format!("{waiting} not loaded"));
    }
    parts.join(", ")
}

/// The counts and a full stop, only when a song needs more than the playlist got.
fn counts_prefix(results: &[SongResult]) -> String {
    if results.iter().any(|r| {
        matches!(
            r.status,
            SongStatus::NeedsChoice | SongStatus::Failed | SongStatus::NotLoaded
        )
    }) {
        format!("{}. ", counts_words(results))
    } else {
        String::new()
    }
}

pub(super) struct Run<'a> {
    progress: &'a dyn Progress,
    /// When the job started: every step of it is written to the backend log with the milliseconds since (BUILD-20).
    started: std::time::Instant,
    /// The steps that said `Running` and have not been closed yet: (song, step, when it began). BUILD-23A: whatever is left here when
    /// the job ends is closed by [`Run::close_open`], so a finished job never lists a step as running.
    open: std::sync::Mutex<Vec<(Option<String>, Step, std::time::Instant)>>,
}

/// What is said when ProPresenter's outputs went live while StagePilot was adding songs (BUILD-22D). The song is named; nothing was cleared.
pub(super) fn hazard_words(song: &str, showing: &[&str]) -> String {
    format!(
        "ProPresenter put something on the output while StagePilot was adding songs ({}), at \"{song}\". StagePilot stopped and cleared nothing, because someone may be live. Look at ProPresenter's outputs, then press Try again.",
        showing.join(", ")
    )
}

fn millis(since: std::time::Duration) -> u64 {
    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
}

/// How a step that is still open when the job ends is closed: by what became of its song, or, for the job's own steps, by the
/// outcome. A step that did its work is `Done`; one the job never needed is `Skipped`; one that was cut short is `Failed`.
fn closing_state(song: Option<&str>, report: &ApplyReport) -> StepState {
    if let Some(ref_id) = song {
        return match report
            .songs
            .iter()
            .find(|s| s.ref_id == ref_id)
            .map(|s| s.status)
        {
            Some(SongStatus::Added | SongStatus::AlreadyThere) => StepState::Done,
            Some(SongStatus::Failed | SongStatus::NotLoaded) => StepState::Failed,
            _ => StepState::Skipped,
        };
    }
    match report.outcome {
        ApplyOutcome::Done | ApplyOutcome::DoneWithDifferences => StepState::Done,
        ApplyOutcome::NeedsChoice | ApplyOutcome::NothingToDo => StepState::Skipped,
        // Some songs were written, the screen could not be used for the rest: what was written is done.
        ApplyOutcome::ScreenBlocked if report.playlist_changed => StepState::Done,
        _ => StepState::Failed,
    }
}

fn closing_words(step: Step, state: StepState) -> &'static str {
    match (state, step) {
        (StepState::Done, Step::Load) => "ProPresenter has the copies.",
        (StepState::Done, Step::Playlist) => "The playlist is written.",
        (StepState::Done, Step::ReadBack) => "The playlist was read back.",
        (StepState::Done, _) => "Finished.",
        (StepState::Skipped, _) => "Not needed: nothing was written for it.",
        _ => "It did not finish.",
    }
}

impl<'a> Run<'a> {
    pub(super) fn new(progress: &'a dyn Progress) -> Self {
        Self {
            progress,
            started: std::time::Instant::now(),
            open: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Closes every step that began and was never closed, before the job reports its end (BUILD-23A: the 12/9 jobs ended `done`
    /// with `load` and `playlist` still `running`). Each is said once, with how long it ran.
    pub(super) fn close_open(&self, report: &ApplyReport) {
        let left: Vec<(Option<String>, Step)> = self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(song, step, _)| (song.clone(), *step))
            .collect();
        for (song, step) in left {
            let state = closing_state(song.as_deref(), report);
            self.say(song.as_deref(), step, state, closing_words(step, state));
        }
    }
}

impl Run<'_> {
    pub(super) fn say(
        &self,
        song: Option<&str>,
        step: Step,
        state: StepState,
        text: impl Into<String>,
    ) {
        let text = text.into();
        let now = std::time::Instant::now();
        let took_ms = {
            let mut open = self
                .open
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let at = open
                .iter()
                .position(|(s, st, _)| s.as_deref() == song && *st == step);
            match state {
                StepState::Running => {
                    if at.is_none() {
                        open.push((song.map(str::to_string), step, now));
                    }
                    None
                }
                StepState::Note => None,
                StepState::Done | StepState::Failed | StepState::Skipped => at
                    .map(|i| open.remove(i).2)
                    .map(|began| millis(now.duration_since(began))),
            }
        };
        let elapsed_ms = millis(now.duration_since(self.started));
        // The 12/2 run that left three songs in the wrong place left no line in the log: every step, its state and its words are now
        // written, so a run can be read afterwards. Songs and playlists are named; nothing secret ever is in a step. `took_ms` is what
        // a finished step cost (BUILD-23A).
        tracing::info!(
            song = song.unwrap_or(""),
            step = ?step,
            state = ?state,
            text = %crate::link::screen::loggable(&text),
            elapsed_ms,
            took_ms = ?took_ms,
            "presenter_link_add_step"
        );
        self.progress.event(Event {
            song: song.map(str::to_string),
            step,
            state,
            text,
            elapsed_ms,
            took_ms,
        });
    }
}

/// The song's plan made again after its Lyrics Bus template was set (`changed`), else the plan the person confirmed.
fn newer_plan<'a>(
    old: &'a SongPlan,
    replanned: Option<&'a Plan>,
    changed: &HashSet<String>,
) -> &'a SongPlan {
    if !changed.contains(&old.ref_id) {
        return old;
    }
    replanned
        .and_then(|plan| plan.songs.iter().find(|s| s.ref_id == old.ref_id))
        .unwrap_or(old)
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// What a song of the plan needs ProPresenter to load before the playlist can name it.
fn needs_entry(song: &SongPlan) -> bool {
    matches!(
        song.action,
        SongAction::Reuse | SongAction::Copy | SongAction::ImportThenCopy | SongAction::AsIs
    ) && !song.already_in_playlist
}

impl AddSongs {
    /// Reads the playlist's items until `ready` accepts them, asking again after a tenth of [`Timing::read_back`], for at most
    /// `read_back` in all; the last answer is returned either way. BUILD-23A: the fixed wait of `read_back` (10 s) before every
    /// read-back was three to four waits in a one-song screen add; now it is the longest wait, and a playlist that already is as
    /// planned is accepted at once. What `ready` refuses is still read for the full time, so a real difference is found as before.
    pub(super) async fn read_playlist_until(
        &self,
        playlist_id: &str,
        ready: impl Fn(&[Value]) -> bool,
    ) -> Result<Vec<Value>, ApiError> {
        let began = tokio::time::Instant::now();
        let every = (self.timing.read_back / 10).max(Duration::from_micros(100));
        loop {
            let read = self.api.playlist(playlist_id).await.map(|v| items_of(&v));
            match &read {
                Ok(items) if ready(items) => return read,
                Err(_) => return read,
                Ok(_) => {}
            }
            if began.elapsed() + every > self.timing.read_back {
                return read;
            }
            tokio::time::sleep(every).await;
        }
    }

    /// Does the change the preview named: [`Self::begin`] and then [`Self::run`].
    pub async fn apply(
        &self,
        request: &PlanRequest,
        expected_plan_id: &str,
        skip: &[String],
        guard: &dyn Guard,
        progress: &dyn Progress,
    ) -> Result<ApplyReport, ApplyRefusal> {
        let prepared = self.begin(request, expected_plan_id, skip, guard).await?;
        Ok(self.run(&prepared, guard, progress).await)
    }

    /// The checks that come before anything is touched: the plan is still what is true now, every stuck song is left out,
    /// something is left to add and nothing is playing. `Err` means nothing was started and nothing was changed.
    pub async fn begin(
        &self,
        request: &PlanRequest,
        expected_plan_id: &str,
        skip: &[String],
        guard: &dyn Guard,
    ) -> Result<Prepared, ApplyRefusal> {
        let plan = self.preview(request).await.map_err(ApplyRefusal::Plan)?;
        if plan.plan_id != expected_plan_id {
            return Err(ApplyRefusal::PlanChanged);
        }
        if let Some(why) = &plan.playlist.blocked {
            return Err(ApplyRefusal::PlaylistBlocked(why.clone()));
        }
        let unknown: Vec<String> = skip
            .iter()
            .filter(|id| !plan.songs.iter().any(|s| &s.ref_id == *id))
            .cloned()
            .collect();
        if !unknown.is_empty() {
            return Err(ApplyRefusal::UnknownSkip(unknown));
        }
        let stuck: Vec<String> = plan
            .songs
            .iter()
            .filter(|s| s.action.is_stuck() && !skip.contains(&s.ref_id))
            .map(|s| s.ref_id.clone())
            .collect();
        if !stuck.is_empty() {
            return Err(ApplyRefusal::StuckNotSkipped(stuck));
        }
        if !plan.songs.iter().any(|s| {
            !skip.contains(&s.ref_id)
                && !s.action.is_stuck()
                && s.action != SongAction::NeedsFallback
                && s.action != SongAction::NotASong
                && !s.already_in_playlist
        }) {
            return Err(ApplyRefusal::NothingToAdd);
        }
        guard.check().map_err(ApplyRefusal::SongPlaying)?;
        Ok(Prepared {
            plan,
            request: request.clone(),
            skip: skip.to_vec(),
        })
    }

    /// Does it. Everything that goes wrong from here on is in the report, never an `Err`.
    pub async fn run(
        &self,
        prepared: &Prepared,
        guard: &dyn Guard,
        progress: &dyn Progress,
    ) -> ApplyReport {
        let run = Run::new(progress);
        let Ok(report) = self.run_inner(prepared, guard, &run).await;
        // BUILD-23A: no step that began is left `running` once the job has an answer.
        run.close_open(&report);
        report
    }

    async fn run_inner(
        &self,
        prepared: &Prepared,
        guard: &dyn Guard,
        run: &Run<'_>,
    ) -> Result<ApplyReport, std::convert::Infallible> {
        let Ok(mut report) = self.run_add(prepared, guard, run).await;
        if self.switch_originals {
            self.switch_originals(prepared, run, &mut report).await;
        }
        Ok(report)
    }

    /// AG-24 item 3b: the `Songs` row of a song that was added as its Playback copy goes out, the copy taking its place (the copy is in
    /// the playlist and read back before the original is taken out). With the screen unusable the original stays and the result says
    /// so: nothing is ever left out of the playlist.
    async fn switch_originals(&self, prepared: &Prepared, run: &Run<'_>, report: &mut ApplyReport) {
        use crate::link::playlist_steps::{entries, original_of, switch_original, Original};
        if !matches!(
            report.outcome,
            ApplyOutcome::Done | ApplyOutcome::DoneWithDifferences
        ) {
            return;
        }
        let plan = &prepared.plan;
        let candidates: Vec<(&SongPlan, String)> = plan
            .songs
            .iter()
            .filter(|s| {
                !prepared.skip.contains(&s.ref_id)
                    && matches!(
                        s.action,
                        SongAction::Copy | SongAction::Reuse | SongAction::ImportThenCopy
                    )
            })
            .filter(|s| {
                report
                    .songs
                    .iter()
                    .any(|r| r.ref_id == s.ref_id && r.status == SongStatus::Added)
            })
            .filter_map(|s| s.file.clone().map(|f| (s, f)))
            .collect();
        if candidates.is_empty() {
            return;
        }
        let Ok(value) = self.api.playlist(&plan.playlist.id).await else {
            return;
        };
        let rows = entries(value["items"].as_array().map_or(&[][..], Vec::as_slice));
        let mut said: Vec<String> = Vec::new();
        for (song, copy) in candidates {
            let Original::Unchosen { name, .. } = original_of(&rows, &copy) else {
                continue;
            };
            let arrangement = song
                .arrangement_name
                .clone()
                .unwrap_or_else(|| PLAYBACK_ARRANGEMENT.to_string());
            run.say(
                Some(&song.ref_id),
                Step::Playlist,
                StepState::Running,
                format!("Taking the Songs original \"{name}\" out, the copy \"{copy}\" takes its place."),
            );
            match switch_original(
                &*self.host,
                &*self.api,
                &plan.playlist.id,
                &plan.playlist.name,
                &name,
                &copy,
                &arrangement,
            )
            .await
            {
                Ok(_) => {
                    report.playlist_changed = true;
                    said.push(format!(
                        "\"{name}\" was switched to \"{copy}\" in the same place."
                    ));
                    run.say(
                        Some(&song.ref_id),
                        Step::Playlist,
                        StepState::Done,
                        format!("\"{name}\" is switched to \"{copy}\"."),
                    );
                    if let Some(result) = report.songs.iter_mut().find(|r| r.ref_id == song.ref_id)
                    {
                        result
                            .text
                            .push_str(&format!(" Switched from the Songs original \"{name}\"."));
                    }
                }
                Err(why) => {
                    let words = format!(
                        "\"{name}\" (the Songs original) is still in the playlist next to \"{copy}\": {why} Take \"{name}\" out by hand when you want only the copy."
                    );
                    run.say(
                        Some(&song.ref_id),
                        Step::Playlist,
                        StepState::Failed,
                        words.clone(),
                    );
                    report.differences.push(words);
                    if report.outcome == ApplyOutcome::Done {
                        report.outcome = ApplyOutcome::DoneWithDifferences;
                    }
                }
            }
        }
        if !said.is_empty() {
            report.message = format!("{} {}", report.message, said.join(" "));
        }
    }

    /// AG-24 item 3b: makes the new entries read the arrangement the plan gave them (`Playback`; `Full` when there was no tracks data).
    pub(super) async fn settle_arrangements(
        &self,
        run: &Run<'_>,
        playlist_id: &str,
        playlist_name: &str,
        wanted: &[(String, String)],
        report: &mut ApplyReport,
    ) {
        let (left, steps) = crate::link::playlist_steps::settle_arrangements(
            &*self.host,
            &*self.api,
            playlist_id,
            playlist_name,
            wanted,
        )
        .await;
        if steps > 0 {
            run.say(
                None,
                Step::Playlist,
                StepState::Note,
                format!("Set the arrangement of the new songs on ProPresenter's own screen ({steps} step(s))."),
            );
        }
        for words in left {
            run.say(None, Step::Playlist, StepState::Failed, words.clone());
            report.differences.push(words);
        }
    }

    async fn run_add(
        &self,
        prepared: &Prepared,
        guard: &dyn Guard,
        run: &Run<'_>,
    ) -> Result<ApplyReport, std::convert::Infallible> {
        let (plan, request, skip) = (&prepared.plan, &prepared.request, &prepared.skip[..]);
        let active: Vec<&SongPlan> = plan
            .songs
            .iter()
            .filter(|s| {
                !skip.contains(&s.ref_id)
                    && !s.action.is_stuck()
                    && s.action != SongAction::NotASong
            })
            .collect();
        let mut results: Vec<SongResult> = plan
            .songs
            .iter()
            .map(|s| SongResult {
                auto_presenter: s.auto_presenter.clone(),
                ref_id: s.ref_id.clone(),
                title: s.title.clone(),
                status: if skip.contains(&s.ref_id)
                    || s.action.is_stuck()
                    || s.action == SongAction::NotASong
                {
                    SongStatus::Skipped
                } else if s.already_in_playlist {
                    SongStatus::AlreadyThere
                } else {
                    SongStatus::NotTried
                },
                file: s.file.clone().filter(|_| !s.action.is_stuck()),
                text: if s.action == SongAction::NotASong {
                    format!("{}.", super::NOT_A_SONG_ROW)
                } else if skip.contains(&s.ref_id) {
                    "Left out.".into()
                } else if s.already_in_playlist {
                    "Already in the playlist; left as it is.".into()
                } else {
                    String::new()
                },
                code: None,
                guesses: s.guesses.clone(),
                do_this: None,
                offer: None,
                warning: None,
                left: None,
                via: None,
                template: None,
            })
            .collect();
        let mut report = ApplyReport {
            outcome: ApplyOutcome::Done,
            message: String::new(),
            version: None,
            backup: None,
            songs: Vec::new(),
            differences: Vec::new(),
            playlist_changed: false,
        };
        let done = |mut report: ApplyReport,
                    results: Vec<SongResult>,
                    outcome: ApplyOutcome,
                    message: String| {
            report.outcome = outcome;
            report.message = message;
            report.songs = results;
            report
        };

        // 1. ProPresenter answers
        run.say(
            None,
            Step::Check,
            StepState::Running,
            "Asking ProPresenter for its version.",
        );
        match self.api.version().await {
            Ok(version) => {
                run.say(
                    None,
                    Step::Check,
                    StepState::Done,
                    format!("ProPresenter says: {version}."),
                );
                report.version = Some(version);
            }
            Err(error) => {
                run.say(None, Step::Check, StepState::Failed, error.words());
                return Ok(done(
                    report,
                    results,
                    ApplyOutcome::NotReachable,
                    format!("{} Nothing was changed.", error.words()),
                ));
            }
        }

        // 1b. what a screen step needs (screen unlocked, permission, nothing live), asked before anything is touched. A song that needs
        // the screen when it is not usable goes straight to its offered default; the songs that need no screen go on.
        let mut screen_block: Option<Block> = None;
        if active
            .iter()
            .any(|s| s.action == SongAction::ImportThenCopy && !s.already_in_playlist)
        {
            if let Some(block) = self.screen_problem().await {
                run.say(None, Step::Check, StepState::Failed, block.words());
                screen_block = Some(block);
            }
        }
        // The songs that go on: not left out, not stuck, not in the playlist, not waiting for their default.
        let mut work: Vec<&SongPlan> = Vec::new();
        for song in &active {
            if song.already_in_playlist {
                continue;
            }
            let at = results
                .iter()
                .position(|r| r.ref_id == song.ref_id)
                .unwrap_or(0);
            if song.action == SongAction::NeedsFallback {
                let why = song.reason.clone().unwrap_or_default();
                park(
                    &mut results[at],
                    song,
                    run,
                    Failure {
                        code: "no_import",
                        text: why,
                        do_this: Some(NO_IMPORT_DO.to_string()),
                    },
                );
                continue;
            }
            if let (Some(block), SongAction::ImportThenCopy) = (&screen_block, song.action) {
                park(&mut results[at], song, run, block.failure());
                continue;
            }
            work.push(song);
        }
        if work.is_empty() {
            return Ok(self.conclude(report, results, false));
        }

        // 2. the backup
        run.say(
            None,
            Step::Backup,
            StepState::Running,
            "Saving the playlist before anything changes.",
        );
        let before = match self.api.playlist(&plan.playlist.id).await {
            Ok(value) => value,
            Err(error) => {
                run.say(None, Step::Backup, StepState::Failed, error.words());
                return Ok(done(
                    report,
                    results,
                    ApplyOutcome::NotReachable,
                    format!("{} Nothing was changed.", error.words()),
                ));
            }
        };
        let items_before = items_of(&before).len();
        match self.write_backup(&plan.playlist.name, &before) {
            Ok(path) => {
                run.say(
                    None,
                    Step::Backup,
                    StepState::Done,
                    format!("Saved the playlist as {}.", path.display()),
                );
                report.backup = Some(path.display().to_string());
            }
            Err(why) => {
                run.say(None, Step::Backup, StepState::Failed, why.clone());
                return Ok(done(
                    report,
                    results,
                    ApplyOutcome::BackupFailed,
                    format!("{why} Nothing was changed."),
                ));
            }
        }

        // 3. the Playback library (left alone when every song goes in as it is)
        let makes_copies = work.iter().any(|s| s.action != SongAction::AsIs);
        if makes_copies {
            run.say(
                None,
                Step::Library,
                StepState::Running,
                "Making sure the Playback library exists.",
            );
            match self.host.ensure_library(PLAYBACK_LIBRARY).await {
                Ok(made) => run.say(
                    None,
                    Step::Library,
                    StepState::Done,
                    if made {
                        "Made the library named Playback."
                    } else {
                        "The library named Playback is there."
                    },
                ),
                Err(error) => {
                    run.say(None, Step::Library, StepState::Failed, error.words());
                    return Ok(done(
                        report,
                        results,
                        ApplyOutcome::Stopped,
                        format!("{} Nothing was changed in the playlist.", error.words()),
                    ));
                }
            }
        } else {
            run.say(
                None,
                Step::Library,
                StepState::Done,
                "No copy is made, so the Playback library is left alone.",
            );
        }

        // 3b. BUILD-21C: a song with no cues whose Lyrics Bus Playback can set: set before its copy is made, so the copy is built from the cues
        // that are there then. Only when the person allowed it (the setter is there). Every result that is not a success leaves the song as
        // it was planned: imported, lyrics in ProPresenter, hand control, the words of its verdict.
        let mut refreshed: HashMap<String, WantedSong> = HashMap::new();
        if let Some(setter) = self.templates.clone() {
            for song in &work {
                let Some(lines) = lines_of_fix(&song.auto_presenter) else {
                    continue;
                };
                let Some(wanted) = request.songs.iter().find(|w| w.ref_id == song.ref_id) else {
                    continue;
                };
                let at = results
                    .iter()
                    .position(|r| r.ref_id == song.ref_id)
                    .unwrap_or(0);
                if let Err(why) = guard.check() {
                    run.say(
                        Some(&song.ref_id),
                        Step::Template,
                        StepState::Failed,
                        why.clone(),
                    );
                    return Ok(done(
                        report,
                        results,
                        ApplyOutcome::SongPlaying,
                        format!("{why} The playlist was not changed."),
                    ));
                }
                let template = song.auto_presenter.template.clone().unwrap_or_default();
                run.say(
                    Some(&song.ref_id),
                    Step::Template,
                    StepState::Running,
                    format!(
                        "Setting the Lyrics Bus in Playback to {template} for \"{}\".",
                        song.title
                    ),
                );
                let outcome = setter.set_template(wanted, lines).await;
                let result = TemplateResult::of(&outcome, &template);
                let state = if matches!(outcome, TemplateOutcome::Set { .. }) {
                    StepState::Done
                } else {
                    StepState::Skipped
                };
                run.say(
                    Some(&song.ref_id),
                    Step::Template,
                    state,
                    result.text.clone(),
                );
                results[at].template = Some(result);
                match outcome {
                    TemplateOutcome::Set { wanted: again, .. } => {
                        refreshed.insert(song.ref_id.clone(), *again);
                    }
                    TemplateOutcome::Failed(_) | TemplateOutcome::Refused(_) => break,
                    TemplateOutcome::NotOffered => {}
                }
            }
        }
        // The songs whose cues are there now are planned again with them (a stale copy of the song is then rebuilt, as for any song with
        // cues); a song that cannot be planned with them keeps its plan and is made as it was planned.
        let mut replanned: Option<Plan> = None;
        let mut changed: HashSet<String> = HashSet::new();
        if !refreshed.is_empty() {
            let mut next = request.clone();
            for wanted in &mut next.songs {
                if let Some(again) = refreshed.get(&wanted.ref_id) {
                    *wanted = again.clone();
                }
            }
            if let Ok(newer) = self.preview(&next).await {
                for song in &newer.songs {
                    let usable = !song.action.is_stuck()
                        && song.action != SongAction::NeedsFallback
                        && song.action != SongAction::NotASong;
                    if refreshed.contains_key(&song.ref_id) && usable {
                        changed.insert(song.ref_id.clone());
                    }
                }
                replanned = Some(newer);
            }
            refreshed.retain(|ref_id, _| changed.contains(ref_id));
        }
        let active: Vec<&SongPlan> = active
            .iter()
            .map(|s| newer_plan(s, replanned.as_ref(), &changed))
            .collect();
        let work: Vec<&SongPlan> = work
            .iter()
            .map(|s| newer_plan(s, replanned.as_ref(), &changed))
            .collect();

        // 4. the files, in order. A song that cannot be done is parked with its reason and its offered default; the others go on.
        let mut stems: HashMap<String, String> = HashMap::new();
        // The arrangement a song in the playlist is expected to read back with: the one the file has selected for a song that goes
        // in as it is, `Playback` for a copy.
        let mut arrangements: HashMap<String, String> = HashMap::new();
        for song in &work {
            let at = results
                .iter()
                .position(|r| r.ref_id == song.ref_id)
                .unwrap_or(0);
            if let Err(why) = guard.check() {
                run.say(
                    Some(&song.ref_id),
                    Step::Copy,
                    StepState::Failed,
                    why.clone(),
                );
                return Ok(done(
                    report,
                    results,
                    ApplyOutcome::SongPlaying,
                    format!("{why} The playlist was not changed."),
                ));
            }
            // A reason that holds for every screen step (the screen locked, nothing allowed, something live): said once for the rest.
            if let (Some(block), SongAction::ImportThenCopy) = (&screen_block, song.action) {
                park(&mut results[at], song, run, block.failure());
                continue;
            }
            let wanted = refreshed
                .get(&song.ref_id)
                .or_else(|| request.songs.iter().find(|w| w.ref_id == song.ref_id));
            // ProPresenter imported the song and refuses it.
            let mut refused: Option<NotReady> = None;
            let result = match (wanted, song.action) {
                (Some(_), SongAction::Reuse) => {
                    let stem = song.file.clone().unwrap_or_default();
                    run.say(
                        Some(&song.ref_id),
                        Step::Copy,
                        StepState::Done,
                        format!(
                            "Using the copy \"{stem}\" that is already in the Playback library."
                        ),
                    );
                    if let Some(wanted) = wanted.filter(|w| w.custom.is_some()) {
                        arrangements
                            .insert(song.ref_id.clone(), wanted.arrangement_name().to_string());
                    }
                    Ok((stem, Vec::new(), song.auto_presenter.clone()))
                }
                (Some(_), SongAction::AsIs) => {
                    let stem = song.file.clone().unwrap_or_default();
                    run.say(
                        Some(&song.ref_id),
                        Step::Copy,
                        StepState::Done,
                        format!(
                            "Using \"{stem}\" as it is in the Songs library. Nothing is copied."
                        ),
                    );
                    // AG-24 item 3b: `Full` when the tracks data could not be had (the plan says so), else the file's own selection.
                    let arrangement = match song.arrangement_name.clone().filter(|a| !a.is_empty())
                    {
                        Some(name) => name,
                        None => self.selected_arrangement(&stem).await,
                    };
                    arrangements.insert(song.ref_id.clone(), arrangement);
                    Ok((stem, Vec::new(), song.auto_presenter.clone()))
                }
                (Some(wanted), SongAction::Copy | SongAction::ImportThenCopy) => {
                    if wanted.custom.is_some() {
                        arrangements
                            .insert(song.ref_id.clone(), wanted.arrangement_name().to_string());
                    }
                    self.make_song(
                        run,
                        wanted,
                        song,
                        &plan.playlist.id,
                        (items_before, &mut report.differences),
                        (guard, &mut refused),
                    )
                    .await
                }
                _ => Err(failure("not_possible", "This song cannot be added.")),
            };
            if let Some(why) = refused {
                results[at].warning = Some(why.words(&song.title));
            }
            match result {
                Ok((stem, guesses, auto_presenter)) => {
                    results[at].auto_presenter = auto_presenter;
                    results[at].file = Some(stem.clone());
                    results[at].text = match (song.action, song.via) {
                        (SongAction::AsIs, _) => {
                            "Found in the Songs library; it goes in as it is.".into()
                        }
                        (_, Some(_)) => song.notes.first().cloned().unwrap_or_default(),
                        _ => "The copy is ready.".into(),
                    };
                    results[at].via = song.via;
                    if !guesses.is_empty() {
                        results[at].guesses = guesses;
                    }
                    stems.insert(song.ref_id.clone(), stem);
                }
                Err(failed) => {
                    let shared = matches!(
                        failed.code,
                        "live_on_screen"
                            | "screen_locked"
                            | "no_window"
                            | "no_access"
                            | "not_running"
                    );
                    if shared && song.action == SongAction::ImportThenCopy {
                        screen_block = Some(Block::of(&failed));
                    }
                    run.say(
                        Some(&song.ref_id),
                        if song.action == SongAction::ImportThenCopy {
                            Step::Import
                        } else {
                            Step::Copy
                        },
                        StepState::Failed,
                        failed.text.clone(),
                    );
                    park(&mut results[at], song, run, failed);
                }
            }
        }

        // 5. ProPresenter loads the new files
        let wait_for: Vec<(String, String)> = work
            .iter()
            .filter(|s| needs_entry(s) && s.action != SongAction::AsIs)
            .filter_map(|s| {
                stems
                    .get(&s.ref_id)
                    .map(|stem| (s.ref_id.clone(), stem.clone()))
            })
            .collect();
        let (mut uuids, mut listed_only) = match self.wait_loaded(run, &wait_for).await {
            Ok(loaded) => (loaded.found, loaded.listed_only),
            Err(Waited::Api(error)) => {
                run.say(None, Step::Load, StepState::Failed, error.words());
                return Ok(done(
                    report,
                    results,
                    ApplyOutcome::NotReachable,
                    format!("{} The playlist was not changed.", error.words()),
                ));
            }
            Err(Waited::Live(text)) => {
                run.say(None, Step::Load, StepState::Failed, text.clone());
                return Ok(done(
                    report,
                    results,
                    ApplyOutcome::LiveOnScreen,
                    format!("{text} The playlist was not changed; the copies that were made are kept and used next time."),
                ));
            }
            Err(Waited::Blocked(wait)) => {
                let BlockedWait {
                    block,
                    found,
                    missing,
                } = *wait;
                // The screen was not touched. What ProPresenter had loaded is still written; the others wait, in the job's words.
                for result in &mut results {
                    if missing.contains(&result.ref_id) {
                        block.wait_result(result);
                    }
                }
                run.say(None, Step::Load, StepState::Failed, block.words());
                (found, Vec::new())
            }
            Err(Waited::Missing {
                found,
                missing,
                listed_only: no_id,
            }) => {
                // The songs ProPresenter has not loaded wait; the loaded ones are still written.
                for result in &mut results {
                    if missing.contains(&result.ref_id) {
                        result.status = SongStatus::NotLoaded;
                        result.code = Some("needs_library_open".into());
                        result.text = NOT_LOADED_TEXT.into();
                    }
                }
                if !missing.is_empty() {
                    run.say(None, Step::Load, StepState::Failed, OPEN_LIBRARY_ONCE);
                }
                (found, no_id)
            }
        };

        // 5a. ProPresenter must have loaded THESE files, not older ones it still has in memory under the same names
        self.replace_older_copies(
            run,
            &wait_for,
            &mut stems,
            &mut uuids,
            &mut listed_only,
            &mut results,
        )
        .await;

        // 5b. the songs that go in as they are are already in ProPresenter's Songs library: their ids are read, nothing is waited for
        let as_is: Vec<(String, String)> = work
            .iter()
            .filter(|s| s.action == SongAction::AsIs)
            .filter_map(|s| {
                stems
                    .get(&s.ref_id)
                    .map(|stem| (s.ref_id.clone(), stem.clone()))
            })
            .collect();
        if !as_is.is_empty() {
            match self.library_entries(SONGS_LIBRARY).await {
                Ok(entries) => {
                    let mut missing: Vec<String> = Vec::new();
                    for (ref_id, stem) in &as_is {
                        match entry_in(&entries, SONGS_LIBRARY, stem) {
                            Some(uuid) => {
                                uuids.insert(ref_id.clone(), uuid);
                            }
                            None => missing.push(ref_id.clone()),
                        }
                    }
                    if !missing.is_empty() {
                        for result in &mut results {
                            if missing.contains(&result.ref_id) {
                                result.status = SongStatus::NotLoaded;
                                result.code = Some("not_listed".into());
                                result.text = "ProPresenter does not list this song in its Songs library now.".into();
                            }
                        }
                        run.say(
                            None,
                            Step::Load,
                            StepState::Failed,
                            "ProPresenter does not list a song in its Songs library any more. Open the Songs library in ProPresenter once, then press Try again.",
                        );
                    }
                }
                Err(error) => {
                    run.say(None, Step::Load, StepState::Failed, error.words());
                    return Ok(done(
                        report,
                        results,
                        ApplyOutcome::NotReachable,
                        format!("{} The playlist was not changed.", error.words()),
                    ));
                }
            }
        }

        // 6. the playlist, once
        if let Err(why) = guard.check() {
            run.say(None, Step::Playlist, StepState::Failed, why.clone());
            return Ok(done(
                report,
                results,
                ApplyOutcome::SongPlaying,
                format!("{why} The playlist was not changed."),
            ));
        }
        run.say(
            None,
            Step::Playlist,
            StepState::Running,
            "Writing the playlist.",
        );
        let fresh = match self.api.playlist(&plan.playlist.id).await {
            Ok(value) => value,
            Err(error) => {
                run.say(None, Step::Playlist, StepState::Failed, error.words());
                return Ok(done(
                    report,
                    results,
                    ApplyOutcome::NotReachable,
                    format!("{} The playlist was not changed.", error.words()),
                ));
            }
        };
        let items = items_of(&fresh);
        if items_of(&before) != items {
            run.say(
                None,
                Step::Playlist,
                StepState::Note,
                "The playlist changed while the songs were being made; its newest version is used.",
            );
        }
        let at = match insert_position(&items, &request.place) {
            Ok(at) => at,
            Err(why) => {
                run.say(None, Step::Playlist, StepState::Failed, why.clone());
                return Ok(done(
                    report,
                    results,
                    ApplyOutcome::PlaylistFailed,
                    format!("{why} The playlist was not changed."),
                ));
            }
        };
        let mut present = item_uuids(&items);
        let mut added: Vec<Value> = Vec::new();
        let mut added_refs: Vec<String> = Vec::new();
        // The songs ProPresenter still answers 403 for.
        let mut refused_refs: Vec<String> = Vec::new();
        let mut expected: Vec<String> = Vec::new();
        let mut idless: Vec<(String, String)> = Vec::new();
        for song in &active {
            let Some(stem) = stems.get(&song.ref_id) else {
                continue;
            };
            let slot = results
                .iter()
                .position(|r| r.ref_id == song.ref_id)
                .unwrap_or(0);
            let Some(uuid) = uuids.get(&song.ref_id) else {
                // ProPresenter lists the copy but gives it no id: it cannot be written to the playlist by id. It goes in through
                // ProPresenter's screen after the other songs (unless the screen cannot be used: then it waits, as before).
                if listed_only.contains(&song.ref_id) {
                    let arrangement = arrangements
                        .get(&song.ref_id)
                        .cloned()
                        .unwrap_or_else(|| PLAYBACK_ARRANGEMENT.to_string());
                    if items.iter().any(|i| item_name(i) == *stem) {
                        results[slot].status = SongStatus::AlreadyThere;
                        results[slot].text = "Already in the playlist; left as it is.".into();
                        continue;
                    }
                    expected.push(arrangement.clone());
                    added_refs.push(song.ref_id.clone());
                    added.push(json!({
                        "id": {"uuid": "", "name": stem, "index": 0},
                        "type": "presentation",
                        "is_hidden": false,
                        "is_pco": false,
                        "presentation_info": {"presentation_uuid": "", "arrangement_name": arrangement}
                    }));
                    idless.push((song.ref_id.clone(), stem.clone()));
                    results[slot].status = SongStatus::NotLoaded;
                    results[slot].code = Some("needs_library_open".into());
                    results[slot].text = NOT_LOADED_TEXT.into();
                }
                continue;
            };
            if !present.insert(uuid.to_ascii_uppercase()) {
                results[slot].status = SongStatus::AlreadyThere;
                results[slot].text = "Already in the playlist; left as it is.".into();
                continue;
            }
            // ProPresenter answers 403 for a file MultiTracks has not authorised: a warning for the song, never a reason not to add it.
            // The first 403 is never a failure: MultiTracks usually authorises it a moment later, so it is asked again, a few seconds apart.
            let asked = retry_while_unauthorised(
                self.timing.authorise_tries,
                self.timing.authorise_wait,
                |_| {
                    run.say(
                        Some(&song.ref_id),
                        Step::Load,
                        StepState::Note,
                        format!("Waiting for MultiTracks to authorise {}...", song.title),
                    );
                },
                || self.api.presentation_opened(uuid),
            )
            .await;
            if matches!(asked, Err(ApiError::Status(403))) {
                results[slot].warning = Some(NOT_AUTHORISED_WORDS.to_string());
                refused_refs.push(song.ref_id.clone());
            }
            let arrangement = arrangements
                .get(&song.ref_id)
                .cloned()
                .unwrap_or_else(|| PLAYBACK_ARRANGEMENT.to_string());
            expected.push(arrangement.clone());
            added_refs.push(song.ref_id.clone());
            added.push(json!({
                "id": {"uuid": uuid, "name": stem, "index": 0},
                "type": "presentation",
                "is_hidden": false,
                "is_pco": false,
                "presentation_info": {"presentation_uuid": uuid, "arrangement_name": arrangement}
            }));
            results[slot].status = SongStatus::Added;
            results[slot].text = "Added to the playlist.".into();
        }
        // Copies ProPresenter lists without an id (and any copy it lists with an id but has not opened) cannot go in by the API:
        // the opened songs are written first, then these are added through ProPresenter's own screen (macOS only).
        if !idless.is_empty() {
            let mut not_opened = idless.clone();
            not_opened.extend(
                self.unopened_copies(&active, &stems, &uuids, &results)
                    .await,
            );
            let triples: Vec<(String, Value, String)> = added_refs
                .iter()
                .zip(&added)
                .zip(&expected)
                .map(|((r, i), a)| (r.clone(), i.clone(), a.clone()))
                .collect();
            let job = ScreenJob {
                plan,
                items: &items,
                at,
                added: &triples,
                unopened: &not_opened,
                unproven: false,
            };
            match self
                .add_by_screen(run, &job, guard, &mut results, &mut report)
                .await
            {
                Ok((outcome, message)) => {
                    self.settle_refused(run, plan, &refused_refs, &uuids, guard, &mut results)
                        .await;
                    return Ok(done(report, results, outcome, message));
                }
                Err(Unavailable(_, Some(block))) if block.is_screen() => {
                    // The screen cannot be used at all: the songs ProPresenter gave no id wait, and the job says why in the same
                    // words as every song, never "open the Playback library" (the library is fine).
                    for (ref_id, _) in &idless {
                        if let Some(result) = results.iter_mut().find(|r| &r.ref_id == ref_id) {
                            block.wait_result(result);
                        }
                    }
                    run.say(None, Step::Load, StepState::Failed, block.words());
                    let keep: Vec<bool> = added_refs
                        .iter()
                        .map(|r| !idless.iter().any(|(i, _)| i == r))
                        .collect();
                    let mut flags = keep.iter();
                    added_refs.retain(|_| *flags.next().unwrap_or(&true));
                    let mut flags = keep.iter();
                    added.retain(|_| *flags.next().unwrap_or(&true));
                    let mut flags = keep.iter();
                    expected.retain(|_| *flags.next().unwrap_or(&true));
                }
                Err(Unavailable(why, _)) => {
                    // Nothing was touched: the songs ProPresenter gave no id wait (as before), the others are written below.
                    let text = match why {
                        Some(why) => format!(
                            "{NOT_LOADED_TEXT} StagePilot could not add it on ProPresenter's screen: {why}"
                        ),
                        None => NOT_LOADED_TEXT.to_string(),
                    };
                    for (ref_id, _) in &idless {
                        if let Some(result) = results.iter_mut().find(|r| &r.ref_id == ref_id) {
                            result.text = text.clone();
                        }
                    }
                    run.say(None, Step::Load, StepState::Failed, OPEN_LIBRARY_ONCE);
                    let keep: Vec<bool> = added_refs
                        .iter()
                        .map(|r| !idless.iter().any(|(i, _)| i == r))
                        .collect();
                    let mut flags = keep.iter();
                    added_refs.retain(|_| *flags.next().unwrap_or(&true));
                    let mut flags = keep.iter();
                    added.retain(|_| *flags.next().unwrap_or(&true));
                    let mut flags = keep.iter();
                    expected.retain(|_| *flags.next().unwrap_or(&true));
                }
            }
        }
        if added.is_empty() {
            run.say(
                None,
                Step::Playlist,
                StepState::Done,
                "Nothing is left to write to the playlist.",
            );
            return Ok(self.conclude(report, results, true));
        }
        let mut list: Vec<Value> = items[..at.min(items.len())].to_vec();
        let new_from = list.len();
        list.extend(added.iter().cloned());
        list.extend(items[at.min(items.len())..].iter().cloned());
        for (index, item) in list.iter_mut().enumerate() {
            if item.is_object() {
                item["id"]["index"] = json!(index);
            }
        }
        let mut new_count = added.len();
        let mut put = retry_while_unauthorised(
            self.timing.authorise_tries,
            self.timing.authorise_wait,
            |_| {
                run.say(
                    None,
                    Step::Playlist,
                    StepState::Note,
                    "Waiting for MultiTracks to authorise the new songs...",
                );
            },
            || self.api.put_playlist(&plan.playlist.id, &list),
        )
        .await;
        // The write was refused as a whole (404): which songs does ProPresenter list but has not opened?
        let mut not_opened: Vec<(String, String)> = Vec::new();
        // BUILD-22C: and when none is unopened, which ones does it still answer 403 for (MultiTracks has not authorised them)? One
        // such song must not keep the others out: it is left out, the rest is written again, and it says what to do.
        let mut held_back: Vec<(String, String)> = Vec::new();
        if matches!(put, Err(ApiError::NotFound)) {
            not_opened = self
                .unopened_copies(&active, &stems, &uuids, &results)
                .await;
            if not_opened.is_empty() {
                held_back = self
                    .unauthorised_songs(&active, &stems, &uuids, &results)
                    .await;
            }
        }
        // A song is left out only when the write WITHOUT it is taken: that is the proof. ProPresenter also answers 403 for songs it takes
        // (measured on the rig), and refuses every list that holds a presentation that was just made, whatever the new songs are.
        if !held_back.is_empty() && held_back.len() < added.len() {
            let keep: Vec<bool> = added_refs
                .iter()
                .map(|r| !held_back.iter().any(|(h, _)| h == r))
                .collect();
            let rest: Vec<Value> = added
                .iter()
                .zip(&keep)
                .filter(|(_, keep)| **keep)
                .map(|(item, _)| item.clone())
                .collect();
            let mut without: Vec<Value> = items[..at.min(items.len())].to_vec();
            without.extend(rest.iter().cloned());
            without.extend(items[at.min(items.len())..].iter().cloned());
            for (index, item) in without.iter_mut().enumerate() {
                if item.is_object() {
                    item["id"]["index"] = json!(index);
                }
            }
            put = retry_while_unauthorised(
                self.timing.authorise_tries,
                self.timing.authorise_wait,
                |_| {},
                || self.api.put_playlist(&plan.playlist.id, &without),
            )
            .await;
            if put.is_ok() {
                for (ref_id, name) in &held_back {
                    run.say(
                        Some(ref_id),
                        Step::Playlist,
                        StepState::Note,
                        format!("ProPresenter refuses a playlist that holds \"{name}\" because MultiTracks has not authorised it yet: it is left out of this write."),
                    );
                    if let Some(result) = results.iter_mut().find(|r| &r.ref_id == ref_id) {
                        result.status = SongStatus::NotLoaded;
                        result.code = Some("not_authorised".into());
                        result.text = not_authorised_text(name);
                    }
                }
                let mut flags = keep.iter();
                added_refs.retain(|_| *flags.next().unwrap_or(&true));
                let mut flags = keep.iter();
                expected.retain(|_| *flags.next().unwrap_or(&true));
                added = rest;
                list = without;
                new_count = added.len();
            }
        }
        // Refused, and nothing shows which entry is why: every new song goes in through the screen, and no song is named as the cause.
        let unproven = matches!(put, Err(ApiError::NotFound)) && not_opened.is_empty();
        if unproven {
            not_opened = added_refs
                .iter()
                .zip(&added)
                .map(|(r, item)| (r.clone(), item_name(item)))
                .collect();
        }
        if let Err(error) = put {
            let backup = report.backup.clone().unwrap_or_default();
            let refused = matches!(error, ApiError::NotFound);
            // The API refuses the copies it has not opened, but ProPresenter's own screen takes them (macOS only, safety rules as for
            // the import): the opened songs are written, the others added on screen, the playlist read back.
            let mut screen_note: Option<String> = None;
            if matches!(error, ApiError::NotFound) && !not_opened.is_empty() {
                let triples: Vec<(String, Value, String)> = added_refs
                    .iter()
                    .zip(&added)
                    .zip(&expected)
                    .map(|((r, i), a)| (r.clone(), i.clone(), a.clone()))
                    .collect();
                let job = ScreenJob {
                    plan,
                    items: &items,
                    at,
                    added: &triples,
                    unopened: &not_opened,
                    unproven,
                };
                match self
                    .add_by_screen(run, &job, guard, &mut results, &mut report)
                    .await
                {
                    Ok((outcome, message)) => {
                        self.settle_refused(run, plan, &refused_refs, &uuids, guard, &mut results)
                            .await;
                        return Ok(done(report, results, outcome, message));
                    }
                    Err(Unavailable(why, _)) => screen_note = why,
                }
            }
            for result in &mut results {
                if result.status == SongStatus::Added {
                    result.status = SongStatus::NotLoaded;
                    result.text = if unproven {
                        UNEXPLAINED_TEXT.into()
                    } else if not_opened.is_empty() {
                        "Not added: ProPresenter did not take the new playlist.".into()
                    } else {
                        let names = quoted_names(
                            &not_opened
                                .iter()
                                .map(|(_, n)| n.clone())
                                .collect::<Vec<_>>(),
                        );
                        format!("Not added: ProPresenter refused the whole new playlist because of {names}.")
                    };
                }
                if let Some((found, name)) = not_opened
                    .iter()
                    .find(|(ref_id, _)| !unproven && *ref_id == result.ref_id)
                {
                    result.status = SongStatus::NotLoaded;
                    result.code = Some("not_opened".into());
                    result.text = not_opened_text(
                        name,
                        &plan.playlist.name,
                        &libraries_words(
                            plan,
                            std::slice::from_ref(&(found.clone(), name.clone())),
                        ),
                    );
                }
            }
            let (outcome, mut message) = match &error {
                ApiError::NotFound if !unproven && !not_opened.is_empty() => {
                    let names: Vec<String> = not_opened.iter().map(|(_, n)| n.clone()).collect();
                    let mut sentence = not_opened_sentence(
                        &names,
                        &plan.playlist.name,
                        &libraries_words(plan, &not_opened),
                    );
                    if let Some(note) = &screen_note {
                        sentence.push_str(&format!(" StagePilot could not add {} on ProPresenter's screen: {note}", if names.len() == 1 { "it" } else { "them" }));
                    }
                    (ApplyOutcome::PlaylistRefused, sentence)
                }
                ApiError::NotFound => (
                    ApplyOutcome::PlaylistRefused,
                    format!(
                        "ProPresenter refused the new playlist (404), so nothing in the playlist was changed. The playlist as it was is saved at {backup}.{}",
                        screen_note.as_ref().map_or_else(String::new, |note| format!(" StagePilot could not add the songs on ProPresenter's screen: {note}"))
                    ),
                ),
                other => (
                    ApplyOutcome::PlaylistFailed,
                    format!("{} Look at the playlist in ProPresenter; it is saved as it was at {backup}.", other.words()),
                ),
            };
            if refused {
                message.push_str(&self.existing_playlist_problem(&items).await);
            }
            // A 404 on PUT does not necessarily mean a missing playlist. The step/event says the same diagnosis
            // as the result, including any reason the screen fallback could not run.
            run.say(
                None,
                Step::Playlist,
                StepState::Failed,
                if refused {
                    message.clone()
                } else {
                    error.words()
                },
            );
            return Ok(done(report, results, outcome, message));
        }
        report.playlist_changed = true;
        run.say(
            None,
            Step::Playlist,
            StepState::Done,
            format!("Wrote the playlist with {new_count} new song(s)."),
        );
        self.repair_arrangements(
            run,
            &items,
            &plan.playlist.id,
            &plan.playlist.name,
            &mut report,
        )
        .await;
        let wanted_arrangements: Vec<(String, String)> = added
            .iter()
            .map(|i| {
                (
                    item_name(i),
                    i["presentation_info"]["arrangement_name"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                )
            })
            .collect();
        self.settle_arrangements(
            run,
            &plan.playlist.id,
            &plan.playlist.name,
            &wanted_arrangements,
            &mut report,
        )
        .await;
        self.settle_refused(run, plan, &refused_refs, &uuids, guard, &mut results)
            .await;

        // 7. read it back
        run.say(
            None,
            Step::ReadBack,
            StepState::Running,
            "Reading the playlist back from ProPresenter.",
        );
        let differences = match self
            .read_playlist_until(&plan.playlist.id, |back| {
                compare(&list, new_from, &expected, back).is_empty()
            })
            .await
        {
            Ok(back) => {
                let mut differences = compare(&list, new_from, &expected, &back);
                let copies: Vec<(String, String)> = wait_for
                    .iter()
                    .filter_map(|(r, _)| Some((r.clone(), stems.get(r)?.clone())))
                    .collect();
                differences.extend(
                    self.rows_of_older_files(&back, &copies, &uuids, &mut results)
                        .await,
                );
                differences
            }
            Err(error) => vec![format!(
                "The playlist could not be read back: {}",
                error.words()
            )],
        };
        report.differences.extend(differences);
        let differences = report.differences.clone();
        let (outcome, message) = if differences.is_empty() {
            run.say(
                None,
                Step::ReadBack,
                StepState::Done,
                "The playlist reads back as planned.",
            );
            (
                ApplyOutcome::Done,
                format!("{}Added {new_count} song(s) to the playlist \"{}\" and read it back: all as planned.", counts_prefix(&results), plan.playlist.name),
            )
        } else {
            run.say(
                None,
                Step::ReadBack,
                StepState::Failed,
                format!("{} difference(s) found.", differences.len()),
            );
            (
                ApplyOutcome::DoneWithDifferences,
                format!("{}Added {new_count} song(s) to the playlist \"{}\", but ProPresenter shows {} difference(s) from the plan.", counts_prefix(&results), plan.playlist.name, differences.len()),
            )
        };
        // Songs the screen could not be used for (locked, no open window, no permission) wait: the job says it in their words.
        let (outcome, message) = match screen_words_of(&results) {
            Some((words, waiting)) => (
                if waiting {
                    ApplyOutcome::ScreenBlocked
                } else {
                    outcome
                },
                format!("{message} {words}"),
            ),
            None => (outcome, message),
        };
        Ok(done(report, results, outcome, message))
    }

    /// The songs this write holds (copies made or reused, and songs that go in as they are: BUILD-22C) that ProPresenter lists but
    /// answers 404 for on `GET /v1/presentation/{uuid}`: (ref id, name). A question that gets no clear answer names nothing.
    async fn unopened_copies(
        &self,
        active: &[&SongPlan],
        stems: &HashMap<String, String>,
        uuids: &HashMap<String, String>,
        results: &[SongResult],
    ) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for song in active {
            let in_this_write = results
                .iter()
                .any(|r| r.ref_id == song.ref_id && r.status == SongStatus::Added);
            let (Some(stem), Some(uuid)) = (stems.get(&song.ref_id), uuids.get(&song.ref_id))
            else {
                continue;
            };
            if in_this_write && matches!(self.api.presentation_opened(uuid).await, Ok(false)) {
                out.push((song.ref_id.clone(), stem.clone()));
            }
        }
        out
    }

    /// Read-only diagnosis after a PUT refusal. Existing entries are also sent back in the PUT,
    /// but must not become screen-add targets. Limit the time spent asking about them.
    pub(super) async fn existing_playlist_problem(&self, items: &[Value]) -> String {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        let mut checked = HashMap::new();
        let (mut unopened, mut no_id) = (Vec::new(), Vec::new());
        for item in items
            .iter()
            .filter(|item| item_kind(item) == "presentation")
        {
            let name = item_name(item);
            if name.is_empty() {
                continue;
            }
            let id = item["presentation_info"]
                .get("presentation_uuid")
                .unwrap_or(&item["id"]["uuid"])
                .as_str()
                .unwrap_or_default();
            if crate::link::api::plain_id(id).is_err() {
                if !no_id.contains(&name) {
                    no_id.push(name);
                }
                continue;
            }
            let key = id.to_ascii_uppercase();
            let not_opened = if let Some(&cached) = checked.get(&key) {
                cached
            } else if tokio::time::Instant::now() >= deadline {
                false
            } else {
                let confirmed = matches!(
                    tokio::time::timeout_at(deadline, self.api.presentation_opened(id)).await,
                    Ok(Ok(false))
                );
                checked.insert(key, confirmed);
                confirmed
            };
            if not_opened && !unopened.contains(&name) {
                unopened.push(name);
            }
        }
        let mut words = String::new();
        if !unopened.is_empty() {
            words.push_str(&format!(
                " Already in the playlist, but ProPresenter has not opened: {}.",
                quoted_names(&unopened)
            ));
        }
        if !no_id.is_empty() {
            words.push_str(&format!(" Already in the playlist, but ProPresenter did not give a usable presentation ID for: {}.", quoted_names(&no_id)));
        }
        words
    }

    /// The songs of this write that ProPresenter answers 403 for on `GET /v1/presentation/{uuid}` (MultiTracks has not authorised
    /// them): (ref id, name). Asked once each, after the first write was refused, so a 403 that is still there is the one that stays.
    async fn unauthorised_songs(
        &self,
        active: &[&SongPlan],
        stems: &HashMap<String, String>,
        uuids: &HashMap<String, String>,
        results: &[SongResult],
    ) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for song in active {
            let in_this_write = results
                .iter()
                .any(|r| r.ref_id == song.ref_id && r.status == SongStatus::Added);
            let (Some(stem), Some(uuid)) = (stems.get(&song.ref_id), uuids.get(&song.ref_id))
            else {
                continue;
            };
            if in_this_write
                && matches!(
                    self.api.presentation_opened(uuid).await,
                    Err(ApiError::Status(403))
                )
            {
                out.push((song.ref_id.clone(), stem.clone()));
            }
        }
        out
    }

    /// The songs this write put in although ProPresenter answers 403 for them (a file that was there already and is added again, too): what
    /// its authorize message needs, else the warning on the song.
    async fn settle_refused(
        &self,
        run: &Run<'_>,
        plan: &Plan,
        refused: &[String],
        uuids: &HashMap<String, String>,
        guard: &dyn Guard,
        results: &mut [SongResult],
    ) {
        for result in results
            .iter_mut()
            // One whose row was clicked and refused has had its Retry already.
            .filter(|r| {
                r.status == SongStatus::Added && r.left.is_none() && refused.contains(&r.ref_id)
            })
        {
            let Some(name) = result.file.clone() else {
                continue;
            };
            let song = LoadedSong {
                name: &name,
                playlist: Some((&plan.playlist.id, &plan.playlist.name)),
                uuid: uuids.get(&result.ref_id).map(String::as_str),
            };
            let came = self.settle_authorization(song, guard).await;
            let title = result.title.clone();
            no_longer_refused(&mut result.warning, &title);
            let (left, hazard) = match came {
                Authorized::Yes { .. } => continue,
                Authorized::No(why) => (Left { why, again: false }, None),
                Authorized::Unseen => (
                    Left {
                        why: NotReady::NotAuthorized,
                        again: false,
                    },
                    None,
                ),
                Authorized::Later(_) => (
                    Left {
                        why: NotReady::NotAuthorized,
                        again: true,
                    },
                    None,
                ),
                Authorized::Hazard(words) => (
                    Left {
                        why: NotReady::NotAuthorized,
                        again: false,
                    },
                    Some(words),
                ),
            };
            let stop = hazard.is_some();
            let said = [result.warning.take(), Some(left.why.words(&title)), hazard];
            let said = said.into_iter().flatten().collect::<Vec<_>>().join(" ");
            run.say(
                Some(&result.ref_id),
                Step::Load,
                StepState::Note,
                said.clone(),
            );
            result.warning = Some(said);
            result.left = Some(left);
            // Something reached the outputs: no further step on the screen.
            if stop {
                break;
            }
        }
    }

    /// Imports (when the song is not in ProPresenter), then makes the copy (or, for a way out the person chose, the copy of another
    /// file or a skeleton). Returns the new file's name without `.pro`.
    async fn make_song(
        &self,
        run: &Run<'_>,
        wanted: &WantedSong,
        song: &SongPlan,
        playlist_id: &str,
        (items_before, differences): (usize, &mut Vec<String>),
        (guard, refused): (&dyn Guard, &mut Option<NotReady>),
    ) -> Result<(String, Vec<SongGuess>, AutoPresenterVerdict), Failure> {
        // A song asked for by its title with a custom arrangement has no MultiTracks number: it is copied from its Songs file.
        let id = match (wanted.content_id, &wanted.custom) {
            (Some(id), _) => Some(id),
            (None, Some(_)) => None,
            (None, None) => {
                return Err(failure(
                    "no_id",
                    "Playback gave no MultiTracks number for this song.",
                ))
            }
        };
        let ref_id = Some(song.ref_id.as_str());
        let mut next = {
            let gen = self.new_uuid.clone();
            move || gen()
        };
        let now = (self.now)();
        let (bytes, mapping, key, added_count_off, filled) = {
            let (library, file) = if song.action == SongAction::ImportThenCopy {
                let id = id.ok_or_else(|| {
                    failure(
                        "no_id",
                        "Playback gave no MultiTracks number for this song.",
                    )
                })?;
                let name = song.import_as.clone().unwrap_or_default();
                run.say(ref_id, Step::Import, StepState::Running, format!("Importing the song through ProPresenter's Search as \"{name}\". This takes a few seconds."));
                // Right before the screen is touched, ask again: something may have gone live since the check at the start.
                // The lock is asked again here too: the screen can lock between two songs of a long job (the display sleeps).
                self.screen_gate().await.map_err(|block| block.failure())?;
                // The title lets the screen script check that the one result row IS this song (ProPresenter can show the answer for
                // the number typed one digit earlier); the lines per slide are Playback's, so the file's slides match its cues.
                let imported = self
                    .host
                    .import_song(&ImportRequest {
                        multitracks_id: id.to_string(),
                        name: name.clone(),
                        playlist: None,
                        title: Some(wanted.title.clone()),
                        lines_per_slide: wanted.lines_per_slide,
                    })
                    .await;
                // The import is made with Playlist "None": whatever it did, the playlist must have the items it had.
                if let Some(difference) = self.playlist_unchanged(playlist_id, items_before).await {
                    run.say(ref_id, Step::Import, StepState::Note, difference.clone());
                    differences.push(difference);
                }
                let made = match imported {
                    Ok(made) => made,
                    Err(error) => {
                        let locked = self.host.screen_locked().await;
                        return Err(explain_import(&error, id, locked));
                    }
                };
                self.is_the_song(&made, id).await?;
                // ProPresenter loads what it has just imported. No failed import: the file is there.
                let (why, hazard) = self.settle_import(&made, guard).await;
                *refused = why;
                if let Some(words) = hazard {
                    run.say(ref_id, Step::Import, StepState::Note, words.clone());
                    differences.push(words);
                }
                run.say(
                    ref_id,
                    Step::Import,
                    StepState::Done,
                    format!("Imported \"{}\".", made.trim_end_matches(".pro")),
                );
                (SONGS_LIBRARY.to_string(), made)
            } else {
                song.source_file
                    .clone()
                    .ok_or_else(|| failure("no_source", "The song to copy from is not known."))?
            };
            run.say(
                ref_id,
                Step::Copy,
                StepState::Running,
                format!("Making the copy from \"{library} / {file}\"."),
            );
            let source = self
                .host
                .read_file(&library, &file)
                .await
                .map_err(|e| link_failure("Reading the song", &e))?;
            // A copy made by a way out carries Playback's number, so the Auto-Presenter finds it by the exact Playback song.
            let licence = song.via.and(id);
            let copy = build_copy_cued(
                &source,
                &CopyRequest {
                    sections: &wanted.copy_sections(),
                    key: wanted.key.as_deref(),
                    arrangement_name: wanted.arrangement_name(),
                    now,
                    metadata: Some(&wanted.metadata),
                },
                licence,
                wanted.copy_cued(),
                &mut next,
            )
            .map_err(|e| match e {
                ProError::Unmapped(_) => failure(
                    "unmapped",
                    format!("{} Nothing was added for this song.", e.words()),
                ),
                other => failure("copy_failed", other.words()),
            })?;
            (
                copy.bytes,
                copy.mapping,
                copy.key,
                copy.added_count_off,
                copy.metadata,
            )
        };
        let guesses = guesses_of(&mapping);
        let digest = sha256_hex(&bytes);
        let mut name = song.file.clone().unwrap_or_default();
        let base = super::plan::clean_name(&strip_n(&name));
        for attempt in 0..6u32 {
            match self
                .host
                .create_file(PLAYBACK_LIBRARY, &format!("{name}.pro"), &bytes, &digest)
                .await
            {
                Ok(()) => {
                    let key = match &key {
                        KeyOutcome::Written(k) => format!(" The key {k} is saved in it."),
                        KeyOutcome::Unknown(k) => format!(" Playback's key \"{k}\" is not one StagePilot knows, so the song's own key stays."),
                        KeyOutcome::NotGiven => String::new(),
                    };
                    let info = filled_words(&filled);
                    let count_off = if added_count_off {
                        " The song had no blank Count Off group, so the copy has one (one blank slide) at its start."
                    } else {
                        ""
                    };
                    run.say(
                        ref_id,
                        Step::Copy,
                        StepState::Done,
                        format!("Made \"{name}\" in the Playback library.{key}{info}{count_off}"),
                    );
                    let verdict = crate::pro_file::Song::read(&bytes)
                        .map(|copy| self.follow_copy(wanted, &copy))
                        .unwrap_or_else(|_| {
                            AutoPresenterVerdict::new(&Readiness::ArrangementChanged, None)
                        });
                    return Ok((name, guesses, verdict));
                }
                Err(LinkError::AlreadyExists(_)) => {
                    // Taken since the preview: the same song already says the right thing (an earlier try), or the next number.
                    if let Some(copy) = self.same_copy(&name, id, wanted).await {
                        run.say(
                            ref_id,
                            Step::Copy,
                            StepState::Done,
                            format!(
                                "\"{name}\" is already there and plays this arrangement; using it."
                            ),
                        );
                        return Ok((name, guesses, self.follow_copy(wanted, &copy)));
                    }
                    let listed = self.playback_entries().await.unwrap_or_default();
                    let used = self.used_copy_names(&listed);
                    let mut number = next_number(&name) + attempt;
                    name = super::plan::copy_file_name(&base, number);
                    while used.contains(&super::plan::lower(&name)) {
                        number += 1;
                        name = super::plan::copy_file_name(&base, number);
                    }
                }
                Err(e) => return Err(link_failure("Saving the copy", &e)),
            }
        }
        Err(failure(
            "name_taken",
            "No free name was found for the copy.",
        ))
    }

    /// Whether the file an import made in the Songs library is the song that was asked for.
    pub(super) async fn is_the_song(&self, made: &str, id: u64) -> Result<(), Failure> {
        let index = self
            .host
            .song_index()
            .await
            .map_err(|e| link_failure("Looking at the imported song", &e))?;
        let found = index
            .iter()
            .find(|e| e.library == SONGS_LIBRARY && e.file == made);
        match found {
            Some(entry) if entry.multitracks_id == Some(id) => Ok(()),
            Some(entry) => Err(Failure {
                code: "wrong_song",
                text: format!(
                    "ProPresenter imported a different song (MultiTracks number {}) than the one asked for ({id}). That file was not used and nothing was copied from it.",
                    entry.multitracks_id.map_or_else(|| "unknown".to_string(), |n| n.to_string())
                ),
                do_this: Some("Press Continue to use the default; the song that was imported stays in ProPresenter's Songs library.".to_string()),
            }),
            None => Err(Failure {
                code: "wrong_song",
                text: "The imported song did not show up in the Songs library, so it cannot be checked.".into(),
                do_this: Some("Look in ProPresenter's Songs library, or press Continue to use the default.".to_string()),
            }),
        }
    }

    /// Asked right before a screen step, again for every song: the screen must not be locked (a locked Mac has no window to click, and
    /// a script run then only fails with a reason that points at ProPresenter) and nothing may be live on the outputs. Nothing is
    /// typed or clicked. A lock that cannot be told (`None`) never blocks.
    pub(super) async fn screen_gate(&self) -> Result<(), Block> {
        if self.host.screen_locked().await == Some(true) {
            return Err(locked_block());
        }
        self.screen_is_free().await.map_err(|failed| Block {
            code: "live_on_screen",
            text: failed.text,
            do_this: "Clear what ProPresenter shows, or wait until the song has ended, then press Continue.".into(),
        })
    }

    /// AG-24: ProPresenter's playlist write resets the arrangement a person chose for the entries that were already there. After a write,
    /// every entry whose arrangement changed is set again on ProPresenter's screen (mouse only, no key), and what the screen could not do
    /// is told in the report, entry by entry, with the arrangement to choose again by hand.
    pub(super) async fn repair_arrangements(
        &self,
        run: &Run<'_>,
        before: &[Value],
        playlist_id: &str,
        playlist_name: &str,
        report: &mut ApplyReport,
    ) {
        let (left, steps) = crate::link::playlist_steps::repair_arrangements(
            &*self.host,
            &*self.api,
            playlist_id,
            playlist_name,
            before,
        )
        .await;
        if steps > 0 {
            run.say(
                None,
                Step::Playlist,
                StepState::Note,
                format!("Set the arrangements ProPresenter's write reset on its own screen ({steps} step(s))."),
            );
        }
        for words in left {
            run.say(None, Step::Playlist, StepState::Failed, words.clone());
            report.differences.push(words);
        }
    }

    /// AG-24: like `screen_problem`, for a screen job whose steps press no key (Add to by title, a drag): something live is not a
    /// problem when ProPresenter's layers say it is only what a background video or a slide that stays is, nobody has used the computer
    /// for 60 seconds and the pointer can be watched. `Ok(None)`: the screen is clear (the arrow keys may be used if the Add to list
    /// has no titles); `Ok(Some(guard))`: it is live and stays watched by the guard; `Err`: why the screen cannot be used now.
    pub(super) async fn screen_for_titles(
        &self,
    ) -> Result<Option<crate::link::playlist_steps::Guard<'_>>, Block> {
        if self.host.screen_locked().await == Some(true) {
            return Err(locked_block());
        }
        if let Ok(info) = self.host.info().await {
            if !info.can_import {
                let mut block = no_access_block(info.import_blocker.as_deref().unwrap_or_default());
                if let Some(blocker) = info.import_blocker {
                    block.text = blocker;
                }
                return Err(block);
            }
        }
        match self.screen_is_free().await {
            Ok(()) => Ok(None),
            Err(_) => {
                match crate::link::playlist_steps::Guard::begin(&*self.host, &*self.api).await {
                    Ok(guard) if guard.live() => Ok(Some(guard)),
                    Ok(_) => Ok(None),
                    Err(words) => Err(live_block(words)),
                }
            }
        }
    }

    /// Right before one key-free screen step: the clear-screen check as before when the job started on a clear screen; with a live
    /// screen, the guard (the layers and the slide read as at the start, the pointer is where the last step left it).
    pub(super) async fn step_gate(
        &self,
        live: &mut Option<crate::link::playlist_steps::Guard<'_>>,
    ) -> Result<(), Block> {
        match live {
            None => self.screen_gate().await,
            Some(guard) => {
                if self.host.screen_locked().await == Some(true) {
                    return Err(locked_block());
                }
                guard.before_step().await.map_err(live_block)
            }
        }
    }

    /// Right after one key-free screen step, before anything is read or decided: `Some(words)` when something reached the outputs (a
    /// clear screen: anything live now; a live screen: any change against what was live when the job started). Clears nothing.
    pub(super) async fn step_hazard(
        &self,
        live: &mut Option<crate::link::playlist_steps::Guard<'_>>,
        song: &str,
    ) -> Option<String> {
        match live {
            None => self.output_hazard(song).await,
            Some(guard) => guard.after_step().await.err(),
        }
    }

    /// What a failed screen step said, as the reason shared by every screen step (locked, no open window, no permission), or `None`
    /// when it is a reason of that step only. A missing window asks the lock again: the script cannot tell the two apart.
    pub(super) async fn screen_reason_of(&self, said: &str) -> Option<Block> {
        let first = classify_screen_words(said, None)?;
        if first.code == super::screen_reason::NO_WINDOW {
            return classify_screen_words(said, self.host.screen_locked().await);
        }
        Some(first)
    }

    /// Why the screen cannot be used now, when it cannot: locked, StagePilot not allowed to control ProPresenter, or something live.
    pub(super) async fn screen_problem(&self) -> Option<Block> {
        if self.host.screen_locked().await == Some(true) {
            return Some(locked_block());
        }
        if let Ok(info) = self.host.info().await {
            if !info.can_import {
                let mut block = no_access_block(info.import_blocker.as_deref().unwrap_or_default());
                // The host's own sentence is the reason when it has one.
                if let Some(blocker) = info.import_blocker {
                    block.text = blocker;
                }
                return Some(block);
            }
        }
        match self.screen_is_free().await {
            Ok(()) => None,
            Err(failed) => Some(Block {
                code: "live_on_screen",
                text: failed.text,
                do_this: "Clear what ProPresenter shows, or wait until the song has ended, then press Continue.".into(),
            }),
        }
    }

    /// The report when no playlist write happened: what that was for, as an outcome and one message.
    fn conclude(
        &self,
        mut report: ApplyReport,
        results: Vec<SongResult>,
        touched: bool,
    ) -> ApplyReport {
        let count = |status: SongStatus| results.iter().filter(|r| r.status == status).count();
        let choose = count(SongStatus::NeedsChoice);
        let failed = count(SongStatus::Failed);
        let waiting = count(SongStatus::NotLoaded);
        let unchanged = if touched {
            "The playlist was not changed; the copies that were made are kept and used next time."
        } else {
            "Nothing was changed."
        };
        let live_only = choose > 0
            && failed == 0
            && results
                .iter()
                .filter(|r| r.status == SongStatus::NeedsChoice)
                .all(|r| r.code.as_deref() == Some("live_on_screen"));
        let screen = screen_words_of(&results);
        let (outcome, message) = if let Some((words, true)) = &screen {
            // The screen cannot be used (BUILD-22E): the library is fine, so it is never "open the Playback library".
            (ApplyOutcome::ScreenBlocked, format!("{words} {unchanged}"))
        } else if waiting > 0 {
            (
                ApplyOutcome::NeedsLibraryOpen,
                format!("{OPEN_LIBRARY_ONCE} {unchanged}"),
            )
        } else if live_only {
            let text = results
                .iter()
                .find(|r| r.status == SongStatus::NeedsChoice)
                .map(|r| r.text.clone())
                .unwrap_or_default();
            (ApplyOutcome::LiveOnScreen, format!("{text} {unchanged}"))
        } else if choose > 0 {
            let why = screen
                .map(|(words, _)| format!(" {words}"))
                .unwrap_or_default();
            (
                ApplyOutcome::NeedsChoice,
                format!("{}.{why} {unchanged}", counts_words(&results)),
            )
        } else if failed > 0 {
            let why = results
                .iter()
                .find(|r| r.status == SongStatus::Failed)
                .map(|r| format!("{}: {}", r.title, r.text))
                .unwrap_or_default();
            (ApplyOutcome::Stopped, format!("{why} {unchanged}"))
        } else {
            (
                ApplyOutcome::NothingToDo,
                "Every song is already in the playlist, so it was not changed.".to_string(),
            )
        };
        report.outcome = outcome;
        report.message = message;
        report.songs = results;
        report
    }

    /// BUILD-22D: asked right after every screen step of an add. `Some(words)` when something is live on ProPresenter's outputs now
    /// (`slide`, `media`, `announcements`, `props`, `messages`): the add only runs while `screen_is_free` said nothing was, so anything
    /// live now was put there while StagePilot was pressing things (a key that reached the wrong place starts a slide or a video).
    /// Nothing is cleared: the operator may be live. A layers answer that cannot be read says nothing here; the next step asks again
    /// and does not go on without an answer.
    pub(super) async fn output_hazard(&self, song: &str) -> Option<String> {
        let layers = self.api.layers().await.ok()?;
        let showing = layers.on_screen();
        (!showing.is_empty()).then(|| hazard_words(song, &showing))
    }

    /// `Ok` only when ProPresenter's layers say nothing is on screen (`slide`, `media`, `announcements`, `props`, `messages`
    /// all off; a camera input and audio do not count). An answer that cannot be read counts as live. Asked right before every
    /// screen step: nothing is typed or clicked unless this said yes.
    pub(super) async fn screen_is_free(&self) -> Result<(), Failure> {
        match self.api.layers().await {
            Ok(layers) => {
                let showing = layers.on_screen();
                if showing.is_empty() {
                    Ok(())
                } else {
                    Err(failure(
                        "live_on_screen",
                        format!(
                            "ProPresenter is showing something on screen ({}). Clear it or wait, then press Try again.",
                            showing.join(", ")
                        ),
                    ))
                }
            }
            Err(_) => Err(failure(
                "live_on_screen",
                "StagePilot could not read what ProPresenter is showing on screen, so it treats the screen as live and does not touch it. Check that ProPresenter is open and its Network setting is on, then press Try again.",
            )),
        }
    }

    /// `None` when the playlist still has as many items as before the import step; else a sentence saying what differs.
    async fn playlist_unchanged(&self, playlist_id: &str, items_before: usize) -> Option<String> {
        match self.api.playlist(playlist_id).await {
            Ok(now) => {
                let after = items_of(&now).len();
                (after != items_before).then(|| {
                    format!(
                        "The playlist had {items_before} item(s) before the import and has {after} now. The import was meant to leave the playlist alone: look at it in ProPresenter."
                    )
                })
            }
            Err(error) => Some(format!(
                "The playlist could not be read to check that the import left it alone: {}",
                error.words()
            )),
        }
    }

    /// The arrangement a song of the Songs library has selected (what the playlist reads back with); blank when it cannot be read.
    async fn selected_arrangement(&self, stem: &str) -> String {
        let Ok(bytes) = self
            .host
            .read_file(SONGS_LIBRARY, &format!("{stem}.pro"))
            .await
        else {
            return String::new();
        };
        crate::pro_file::Song::read(&bytes)
            .ok()
            .and_then(|song| song.selected_arrangement().map(|a| a.name.clone()))
            .unwrap_or_default()
    }

    async fn same_copy(
        &self,
        stem: &str,
        id: Option<u64>,
        wanted: &WantedSong,
    ) -> Option<crate::pro_file::Song> {
        // A custom copy of a song with no number is never taken for the person's: a taken name just gets the next number.
        let id = id?;
        let song = self
            .song_of(PLAYBACK_LIBRARY, &format!("{stem}.pro"))
            .await?;
        (song.multitracks_id == Some(id)
            && song.already_plays_cued(
                &wanted.copy_sections(),
                wanted.copy_cued(),
                wanted.key.as_deref(),
            )
            && song
                .selected_arrangement()
                .is_some_and(|a| a.name == wanted.arrangement_name()))
        .then_some(song)
    }

    /// Waits until every `(ref_id, file)` has an id in ProPresenter's Playback library. Selects the library on screen once.
    /// A copy ProPresenter lists by its file name but gives no id is "listed, not opened": it is waited for until the library was
    /// selected and [`Timing::unopened_wait`] passed, then it is handed back in `listed_only` (the screen add takes it); with something
    /// live and every copy listed it is handed back without selecting the library. A copy
    /// that is not listed at all stays missing.
    async fn wait_loaded(
        &self,
        run: &Run<'_>,
        wanted: &[(String, String)],
    ) -> Result<Loaded, Waited> {
        let mut found: HashMap<String, String> = HashMap::new();
        if wanted.is_empty() {
            return Ok(Loaded::default());
        }
        run.say(
            None,
            Step::Load,
            StepState::Running,
            "Waiting for ProPresenter to load the copies.",
        );
        let started = tokio::time::Instant::now();
        let mut selected_at: Option<tokio::time::Instant> = None;
        let mut listed = false;
        let mut last_error: Option<ApiError> = None;
        // Listed with no id in the newest listing.
        let mut no_id: Vec<String> = Vec::new();
        loop {
            match self.playback_entries().await {
                Ok(entries) => {
                    listed = true;
                    no_id.clear();
                    for (ref_id, stem) in wanted {
                        match listing_of(&entries, PLAYBACK_LIBRARY, stem) {
                            Listing::Id(uuid) => {
                                found.insert(ref_id.clone(), uuid);
                            }
                            Listing::NoId => no_id.push(ref_id.clone()),
                            Listing::Absent => {}
                        }
                    }
                    no_id.retain(|r| !found.contains_key(r));
                }
                Err(error) => last_error = Some(error),
            }
            let settled = selected_at.is_some_and(|at| at.elapsed() >= self.timing.unopened_wait);
            if found.len() == wanted.len() || (settled && found.len() + no_id.len() == wanted.len())
            {
                if no_id.is_empty() {
                    run.say(
                        None,
                        Step::Load,
                        StepState::Done,
                        "ProPresenter has loaded the copies.",
                    );
                } else {
                    run.say(
                        None,
                        Step::Load,
                        StepState::Note,
                        format!(
                            "ProPresenter lists {} cop{} but has not opened {}.",
                            no_id.len(),
                            if no_id.len() == 1 { "y" } else { "ies" },
                            if no_id.len() == 1 { "it" } else { "them" }
                        ),
                    );
                }
                return Ok(Loaded {
                    found,
                    listed_only: no_id,
                });
            }
            let waited = started.elapsed();
            if waited >= self.timing.give_up {
                break;
            }
            if selected_at.is_none() && waited >= self.timing.select_after {
                selected_at = Some(tokio::time::Instant::now());
                // The first screen step of the job: the lock is asked BEFORE it, so a locked screen is named as such and nothing is tried.
                if let Err(block) = self.screen_gate().await {
                    // Something is live, and ProPresenter lists every copy already: selecting its library would list nothing new. The
                    // screen add takes the copies with no id, behind its own guard (a background is fine while nobody is there).
                    if !block.is_screen() && found.len() + no_id.len() == wanted.len() {
                        run.say(
                            None,
                            Step::Load,
                            StepState::Note,
                            "ProPresenter lists the copies but has not opened them all.",
                        );
                        return Ok(Loaded {
                            found,
                            listed_only: no_id,
                        });
                    }
                    return Err(if block.is_screen() {
                        blocked(block, found, wanted)
                    } else {
                        Waited::Live(block.text)
                    });
                }
                let said = match self.host.select_library(PLAYBACK_LIBRARY).await {
                    Ok(outcome) => {
                        if !outcome.tried {
                            // The reason the click could not be made may be one that holds for every screen step: say THAT, not
                            // "open the Playback library" (the library was fine).
                            if let Some(block) = self
                                .screen_reason_of(outcome.detail.as_deref().unwrap_or_default())
                                .await
                            {
                                return Err(blocked(block, found, wanted));
                            }
                        }
                        select_words(&outcome)
                    }
                    Err(e) => {
                        if let Some(block) = self.screen_reason_of(&e.words()).await {
                            return Err(blocked(block, found, wanted));
                        }
                        format!(
                            "Selecting the Playback library on screen failed: {}",
                            e.words()
                        )
                    }
                };
                run.say(None, Step::Load, StepState::Note, said);
            }
            tokio::time::sleep(self.timing.poll).await;
        }
        if !listed {
            if let Some(error) = last_error {
                return Err(Waited::Api(error));
            }
        }
        // Time is up. What is listed without an id after the library was selected is listed, not opened; the rest is missing.
        let listed_only: Vec<String> = if selected_at.is_some() {
            no_id
        } else {
            Vec::new()
        };
        let missing = wanted
            .iter()
            .filter(|(r, _)| !found.contains_key(r) && !listed_only.contains(r))
            .map(|(r, _)| r.clone())
            .collect();
        Err(Waited::Missing {
            found,
            missing,
            listed_only,
        })
    }

    /// Every copy that ProPresenter knows by another uuid than its file has (it plays an older file it has in memory) is made once more
    /// under a name that was never used. A song for which that does not help either is not added.
    async fn replace_older_copies(
        &self,
        run: &Run<'_>,
        copies: &[(String, String)],
        stems: &mut HashMap<String, String>,
        uuids: &mut HashMap<String, String>,
        listed_only: &mut Vec<String>,
        results: &mut [SongResult],
    ) {
        let mut again: Vec<(String, String)> = Vec::new();
        for (ref_id, name) in copies {
            let Some(uuid) = uuids.get(ref_id) else {
                continue;
            };
            if !self.plays_an_older_file(name, uuid).await {
                continue;
            }
            uuids.remove(ref_id);
            stems.remove(ref_id);
            match self.copy_under_a_new_name(name).await {
                Ok(made) => {
                    run.say(
                        Some(ref_id),
                        Step::Load,
                        StepState::Note,
                        format!("ProPresenter still has an older \"{name}\" in memory, so the copy was made again as \"{made}\"."),
                    );
                    again.push((ref_id.clone(), made));
                }
                Err(why) => {
                    run.say(
                        Some(ref_id),
                        Step::Load,
                        StepState::Failed,
                        format!("ProPresenter still has an older \"{name}\" in memory, and the copy could not be made again: {why}"),
                    );
                    if let Some(result) = results.iter_mut().find(|r| &r.ref_id == ref_id) {
                        result.fail_as_old_copy(name);
                    }
                }
            }
        }
        if again.is_empty() {
            return;
        }
        let (found, no_id) = match self.wait_loaded(run, &again).await {
            Ok(loaded) => (loaded.found, loaded.listed_only),
            Err(Waited::Missing {
                found, listed_only, ..
            }) => (found, listed_only),
            Err(Waited::Blocked(wait)) => (wait.found, Vec::new()),
            Err(Waited::Api(_) | Waited::Live(_)) => (HashMap::new(), Vec::new()),
        };
        for (ref_id, name) in again {
            let Some(result) = results.iter_mut().find(|r| r.ref_id == ref_id) else {
                continue;
            };
            result.file = Some(name.clone());
            match found.get(&ref_id) {
                Some(uuid) if self.plays_an_older_file(&name, uuid).await => {
                    result.fail_as_old_copy(&name);
                    run.say(
                        Some(&ref_id),
                        Step::Load,
                        StepState::Failed,
                        result.text.clone(),
                    );
                }
                Some(uuid) => {
                    uuids.insert(ref_id.clone(), uuid.clone());
                    stems.insert(ref_id, name);
                }
                None if no_id.contains(&ref_id) => {
                    listed_only.push(ref_id.clone());
                    stems.insert(ref_id, name);
                }
                None => {
                    result.status = SongStatus::NotLoaded;
                    result.code = Some("needs_library_open".into());
                    result.text = NOT_LOADED_TEXT.into();
                }
            }
        }
    }

    /// `propresenter-playlist-backups/<playlist>-<time>.json`, the newest [`KEEP_BACKUPS`] kept.
    pub(super) fn write_backup(&self, playlist: &str, value: &Value) -> Result<PathBuf, String> {
        let fail = |e: std::io::Error| {
            format!("StagePilot could not save a backup of the playlist ({e}).")
        };
        std::fs::create_dir_all(&self.backup_dir).map_err(fail)?;
        let safe: String = playlist
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == ' ' || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .take(40)
            .collect();
        let safe = safe.trim().to_string();
        let safe = if safe.is_empty() {
            "playlist".to_string()
        } else {
            safe
        };
        let when = chrono::DateTime::from_timestamp((self.now)(), 0)
            .map(|t| t.format("%Y%m%d-%H%M%S").to_string())
            .unwrap_or_else(|| "now".to_string());
        let mut path = self.backup_dir.join(format!("{safe}-{when}.json"));
        let mut n = 1;
        while path.exists() {
            n += 1;
            path = self.backup_dir.join(format!("{safe}-{when}-{n}.json"));
        }
        let temp = self.backup_dir.join(format!(".writing-{when}-{n}.tmp"));
        let body = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
        std::fs::write(&temp, body).map_err(fail)?;
        std::fs::rename(&temp, &path).map_err(fail)?;
        // Keep the newest twenty.
        let mut backups: Vec<(std::time::SystemTime, PathBuf)> =
            std::fs::read_dir(&self.backup_dir)
                .map_err(fail)?
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "json"))
                .filter_map(|p| Some((p.metadata().ok()?.modified().ok()?, p)))
                .collect();
        backups.sort();
        let extra = backups.len().saturating_sub(KEEP_BACKUPS);
        for (_, old) in backups.into_iter().take(extra) {
            if old != path {
                let _ = std::fs::remove_file(old);
            }
        }
        Ok(path)
    }
}

/// What the wait for ProPresenter's library listing ended with.
#[derive(Default)]
struct Loaded {
    /// `ref_id` -> the copy's id.
    found: HashMap<String, String>,
    /// Listed by file name with no id, still so after the library was selected and a short wait: the screen add takes them.
    listed_only: Vec<String>,
}

enum Waited {
    /// ProPresenter loaded `found` and has not loaded `missing`: the first are still written. `listed_only` are listed with no id.
    Missing {
        found: HashMap<String, String>,
        missing: Vec<String>,
        listed_only: Vec<String>,
    },
    Api(ApiError),
    /// ProPresenter is showing something (or would not say): the screen was not touched. The words for the person.
    Live(String),
    /// The screen cannot be used at all (locked, no open window, no permission): said once, in the same words everywhere. The copies
    /// ProPresenter had loaded before (`found`) are still written; the others (`missing`) wait.
    Blocked(Box<BlockedWait>),
}

/// What the wait had when the screen could not be used: the reason, the copies ProPresenter had loaded, the ones that wait.
struct BlockedWait {
    block: Block,
    found: HashMap<String, String>,
    missing: Vec<String>,
}

/// The wait ended because the screen cannot be used: what was loaded stays, the rest of `wanted` waits.
fn blocked(block: Block, found: HashMap<String, String>, wanted: &[(String, String)]) -> Waited {
    let missing = wanted
        .iter()
        .filter(|(r, _)| !found.contains_key(r))
        .map(|(r, _)| r.clone())
        .collect();
    Waited::Blocked(Box::new(BlockedWait {
        block,
        found,
        missing,
    }))
}

/// How ProPresenter lists a file of a library.
pub(super) enum Listing {
    Id(String),
    /// Listed by its plain file name with an empty id: ProPresenter has not opened it.
    NoId,
    Absent,
}

pub(super) fn listing_of(entries: &[LibraryEntry], library: &str, stem: &str) -> Listing {
    let mut seen = false;
    for entry in entries.iter().filter(|e| e.display_name(library) == stem) {
        match entry.uuid.as_deref().filter(|u| !u.is_empty()) {
            Some(uuid) => return Listing::Id(uuid.to_string()),
            // ProPresenter lists a copy it has not opened by its plain file name, with an empty id (measured, 19.0.1). An entry
            // WITH the library tag and no id is one it is still loading: it is not counted as listed.
            None if entry.name == stem => seen = true,
            None => {}
        }
    }
    if seen {
        Listing::NoId
    } else {
        Listing::Absent
    }
}

/// The id of the entry for a file in ProPresenter's listing of the named library.
fn entry_in(entries: &[LibraryEntry], library: &str, stem: &str) -> Option<String> {
    entries
        .iter()
        .find(|e| e.display_name(library) == stem)
        .and_then(|e| e.uuid.clone())
        .filter(|u| !u.is_empty())
}

/// `Song (3)` is `Song`.
fn strip_n(name: &str) -> String {
    match name.rfind(" (") {
        Some(open)
            if name.ends_with(')')
                && name[open + 2..name.len() - 1]
                    .bytes()
                    .all(|b| b.is_ascii_digit()) =>
        {
            name[..open].to_string()
        }
        _ => name.to_string(),
    }
}

/// The `n` of `Song (n)`, or 0.
fn next_number(name: &str) -> u32 {
    name.rfind(" (")
        .and_then(|open| name[open + 2..].strip_suffix(')')?.parse::<u32>().ok())
        .unwrap_or(0)
        + 1
}

fn number_of(item: &Value) -> Option<f64> {
    item.get("duration").and_then(Value::as_f64)
}

/// What the read-back shows that the plan did not say: order, names, kinds, durations and the arrangement of the new songs.
pub(super) fn compare(
    sent: &[Value],
    new_from: usize,
    expected: &[String],
    back: &[Value],
) -> Vec<String> {
    let mut out = Vec::new();
    if sent.len() != back.len() {
        out.push(format!(
            "The playlist has {} items now; {} were written.",
            back.len(),
            sent.len()
        ));
    }
    for (index, (want, got)) in sent.iter().zip(back).enumerate() {
        let place = format!("Item {} \"{}\"", index + 1, item_name(want));
        if item_kind(want) != item_kind(got) {
            out.push(format!(
                "{place}: it is a {} now, not a {}.",
                item_kind(got),
                item_kind(want)
            ));
        }
        if item_name(want) != item_name(got) {
            out.push(format!("{place}: it reads \"{}\" now.", item_name(got)));
        }
        let new_one = index.checked_sub(new_from).and_then(|n| expected.get(n));
        if let Some(wanted) = new_one {
            let arrangement = got["presentation_info"]["arrangement_name"]
                .as_str()
                .unwrap_or_default();
            if arrangement != wanted {
                out.push(format!(
                    "{place}: ProPresenter shows the arrangement \"{arrangement}\" instead of \"{wanted}\"."
                ));
            }
        } else {
            let (a, b) = (
                number_of(want).unwrap_or(0.0),
                number_of(got).unwrap_or(0.0),
            );
            if (a - b).abs() > 1e-6 {
                out.push(format!("{place}: its duration reads {b} now, it was {a}."));
            }
        }
    }
    out
}

/// `"A"`, `"A" and "B"`, `"A", "B" and "C"`.
pub(super) fn quoted_names(names: &[String]) -> String {
    let quoted: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
    match quoted.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}

/// What a copy says that ProPresenter lists but has not opened and that could not be added any other way.
pub(super) fn not_opened_text(name: &str, playlist: &str, library: &str) -> String {
    format!(
        "ProPresenter has \"{name}\" in its {library} but has not opened it yet. In ProPresenter click the {library}, right-click it and choose Add to > \"{playlist}\", then press Try again."
    )
}

/// What a song says that ProPresenter refuses to hold in a playlist because MultiTracks has not authorised it yet (BUILD-22C).
/// StagePilot cannot change that: it is the person opening the song once in ProPresenter that makes it ask MultiTracks again.
pub(super) fn not_authorised_text(name: &str) -> String {
    format!(
        "Not added: ProPresenter says \"{name}\" is not authorised by MultiTracks yet and refuses a playlist that holds it. In ProPresenter open the song once, then press Try again; the other songs were added."
    )
}

/// The library a song of the plan is in, for ProPresenter's screen: a song that goes in as it is is in the Songs library, a copy
/// is in the Playback library.
pub(super) fn library_of(plan: &Plan, ref_id: &str) -> &'static str {
    match plan.songs.iter().find(|s| s.ref_id == ref_id) {
        Some(song) if song.action == SongAction::AsIs => SONGS_LIBRARY,
        _ => PLAYBACK_LIBRARY,
    }
}

/// `Playback library` / `Songs library` / `Playback and Songs libraries` for the sentence that names the songs and where to find them.
fn libraries_words(plan: &Plan, names: &[(String, String)]) -> String {
    let mut libraries: Vec<&str> = names.iter().map(|(r, _)| library_of(plan, r)).collect();
    libraries.sort_unstable();
    libraries.dedup();
    match libraries.as_slice() {
        [one] => format!("{one} library"),
        _ => format!("{PLAYBACK_LIBRARY} and {SONGS_LIBRARY} libraries"),
    }
}

/// The one sentence for songs ProPresenter lists in a library but has not opened.
fn not_opened_sentence(names: &[String], playlist: &str, library: &str) -> String {
    let (it, they, right_click) = if names.len() == 1 {
        ("it", "it", format!("right-click {}", quoted_names(names)))
    } else {
        (
            "them",
            "they",
            format!("right-click each of {}", quoted_names(names)),
        )
    };
    format!(
        "ProPresenter has {} in its {library} but has not opened {it} yet, so {they} cannot go in the playlist from here. In ProPresenter click the {library}, {right_click}, choose Add to > \"{playlist}\", then press Try again.",
        quoted_names(names)
    )
}

#[cfg(test)]
mod log_tests {
    use super::*;

    struct Nobody;
    impl Progress for Nobody {
        fn event(&self, _: Event) {}
    }

    #[test]
    fn every_step_of_the_job_is_written_to_the_log() {
        let lines = crate::link::log_capture::capture(|| {
            let run = Run::new(&Nobody);
            run.say(
                Some("11"),
                Step::Playlist,
                StepState::Note,
                "\"Holy Forever (1)\": Added, but not moved: ProPresenter is not the front app, so nothing was clicked.",
            );
            run.say(
                None,
                Step::ReadBack,
                StepState::Done,
                "Read the playlist back.",
            );
        });
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].level, "INFO");
        assert_eq!(lines[0].message, "presenter_link_add_step");
        assert_eq!(lines[0].field("song"), Some("11"));
        assert_eq!(lines[0].field("step"), Some("Playlist"));
        assert_eq!(lines[0].field("state"), Some("Note"));
        assert!(
            lines[0].field("text").is_some_and(
                |t| t.contains("Added, but not moved: ProPresenter is not the front app")
            )
        );
        assert!(lines[0].field("elapsed_ms").is_some());
        assert_eq!(lines[1].field("song"), Some(""));
    }
}
