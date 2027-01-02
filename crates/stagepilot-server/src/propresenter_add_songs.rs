//! Adding the songs Playback plays to a ProPresenter playlist: the routes, the one job at a time, and the guards around the engine
//! (`stagepilot_propresenter::link::add_songs`).
//!
//! * `GET  /api/v1/propresenter-link/playlists` the playlists with their headers, for the pickers (kept for 10 s).
//! * `POST /api/v1/propresenter-link/add-songs/titles` which titles ProPresenter's Songs library has (for songs asked for by title).
//! * `POST /api/v1/propresenter-link/add-songs/preview` what would be done; writes nothing anywhere.
//! * `POST /api/v1/propresenter-link/add-songs/apply` does what a preview named, as a job (answers at once with its id).
//! * `GET  /api/v1/propresenter-link/add-songs/jobs/{id}` the job: what it has done, step by step, and the result.
//!
//! The rules around them: the same dashboard PIN, origin and remote-access rules as every other write route (the guards sit in
//! front of the whole router, so a remote viewer cannot even ask for a preview); both POSTs need the ProPresenter Link ready;
//! nothing starts and nothing goes on while a song is playing (Playback says playing, or StagePilot's own countdown runs);
//! one job at a time; the body is small, strictly checked, and holds numbers and names, never a path. A preview may also carry
//! `sources` (a song's `ref_id` to the file the person picked): it is lenient, what does not fit is ignored.

use crate::runtime::Runtime;
use crate::validation::{ok, Json};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::Router;
use serde::Serialize;
use serde_json::{json, Map, Value};
use stagepilot_agent::{
    engine::{Job as AgentJob, JobPoll, StepError, StepOutcome},
    proposals::{clean_text, sha, Preview},
};
use stagepilot_playback::library::{LibraryPlan, LibrarySong, LibraryState, MatchConfidence};
use stagepilot_propresenter::link::add_songs::{
    AddSongs, ApplyRefusal, ApplyReport, CustomArrangement, Event, Fallback, Guard, Place, Plan,
    PlanError, PlanRequest, Prepared, Progress, SongAction, Step, StepState, Timing, TitleFound,
    WantedSong, CUSTOM_ARRANGEMENT, MAX_CUSTOM_GROUPS, MAX_SONGS,
};
use stagepilot_propresenter::link::api::{ApiError, HttpApi, ProPresenterApi};
use stagepilot_propresenter::link::status::LinkState;
use stagepilot_propresenter::pro_file::metadata::{
    CopyMetadata, PlanningCenterFacts, PlaybackFacts,
};
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(crate) mod live;
pub(crate) mod reimport;
pub(crate) mod unopened;

type Rt = Arc<Runtime>;

/// The playlist list is kept this long.
const PLAYLIST_CACHE: Duration = Duration::from_secs(10);
/// A preview can be applied for this long.
const PLAN_KEPT: Duration = Duration::from_secs(30 * 60);
const MAX_PLANS: usize = 16;
const MAX_JOBS: usize = 5;
const MAX_EVENTS: usize = 400;
const MAX_BODY: usize = 16 * 1024;
const MAX_PLAYLISTS_LISTED: usize = 80;
/// The most files of the Songs library the chooser lists.
const MAX_SONG_FILES: usize = 3000;

/// Which songs were asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Selection {
    Setlist(Vec<i64>),
    Content(Vec<u64>),
    /// Titles alone (no Playback data): each is the one Songs entry with that title, added as it is. In the order given.
    Titles(Vec<String>),
}

#[derive(Clone)]
struct Stored {
    selection: Selection,
    playlist_id: String,
    place: Place,
    /// The files the person picked, by the song's `ref_id`.
    sources: BTreeMap<String, String>,
    /// The way out the person chose for a song with no usable file, by the song's `ref_id`.
    fallbacks: BTreeMap<String, Fallback>,
    /// The custom arrangements, by what the request named the song by (see [`apply_arrangements`]).
    arrangements: BTreeMap<String, CustomArrangement>,
    at: Instant,
}

struct Job {
    id: String,
    plan_id: String,
    started: chrono::DateTime<chrono::Utc>,
    songs: Vec<(String, String)>,
    events: Vec<Event>,
    report: Option<ApplyReport>,
    stopped: Option<String>,
}

#[derive(Clone)]
pub(crate) struct PlaylistInfo {
    pub id: String,
    pub name: String,
    pub folder: Option<String>,
    pub headers: Vec<String>,
}

#[derive(Default)]
struct Inner {
    plans: VecDeque<(String, Stored)>,
    jobs: VecDeque<Job>,
    running: Option<String>,
    playlists: Option<(Instant, String, Vec<PlaylistInfo>)>,
    /// **Reimport song** by MultiTracks number, until StagePilot is closed.
    reimports: BTreeMap<u64, reimport::Reimport>,
}

/// The state of this feature: previews waiting to be applied, the jobs, the playlist list.
pub struct AddSongsService {
    inner: Mutex<Inner>,
    backup_dir: Mutex<PathBuf>,
    api: Mutex<Option<Arc<dyn ProPresenterApi>>>,
    plan: Mutex<Option<LibraryPlan>>,
    timing: Mutex<Timing>,
    /// Tests: how long Playback has been stopped, instead of what the Playback connection says (`Some(None)`: it cannot say).
    stopped_for: Mutex<Option<Option<Duration>>>,
    /// How often, and for how long in all, the cues of a song are looked for in the Library Link data after its template was set.
    cue_wait: Mutex<(Duration, Duration)>,
}

impl AddSongsService {
    /// `backup_dir`: where the playlist backups go (beside the settings file).
    pub fn new(backup_dir: PathBuf) -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            backup_dir: Mutex::new(backup_dir),
            api: Mutex::new(None),
            plan: Mutex::new(None),
            timing: Mutex::new(Timing::default()),
            stopped_for: Mutex::new(None),
            cue_wait: Mutex::new((Duration::from_secs(2), Duration::from_secs(20))),
        }
    }

    /// A job that adds songs is running right now (a helper link is not restarted or updated meanwhile).
    pub(crate) fn job_running(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .running
            .is_some()
    }

    /// How long Playback has been stopped, as the Playback connection says (tests answer by hand).
    pub(crate) fn playback_stopped_for(&self, rt: &Runtime) -> Option<Duration> {
        if let Some(said) = *self.stopped_for.lock().unwrap_or_else(|p| p.into_inner()) {
            return said;
        }
        rt.playback.stopped_for()
    }

    /// Tests: what the Playback connection says about how long Playback has been stopped.
    #[doc(hidden)]
    pub fn set_stopped_for_for_test(&self, said: Option<Option<Duration>>) {
        *self.stopped_for.lock().unwrap_or_else(|p| p.into_inner()) = said;
    }

    pub(crate) fn cue_wait(&self) -> (Duration, Duration) {
        *self.cue_wait.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Tests: how often and how long the cues are looked for after the template was set.
    #[doc(hidden)]
    pub fn set_cue_wait_for_test(&self, poll: Duration, give_up: Duration) {
        *self.cue_wait.lock().unwrap_or_else(|p| p.into_inner()) = (poll, give_up);
    }

    /// The playlist list is read again next time (a playlist was written).
    pub(crate) fn forget_playlists(&self) {
        self.lock().playlists = None;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Answers ProPresenter's API with this instead of a real connection (tests).
    #[doc(hidden)]
    pub fn set_api_for_test(&self, api: Option<Arc<dyn ProPresenterApi>>) {
        *self.api.lock().unwrap_or_else(|p| p.into_inner()) = api;
    }

    /// Other waits than the product's (tests).
    #[doc(hidden)]
    pub fn set_timing_for_test(&self, timing: Timing) {
        *self.timing.lock().unwrap_or_else(|p| p.into_inner()) = timing;
    }

    /// Where playlist backups are written.
    pub fn backup_dir(&self) -> PathBuf {
        self.backup_dir
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Writes playlist backups here (tests).
    #[doc(hidden)]
    pub fn set_backup_dir_for_test(&self, dir: PathBuf) {
        *self.backup_dir.lock().unwrap_or_else(|p| p.into_inner()) = dir;
    }

    /// Uses this as Playback's plan instead of asking the Library Link (tests).
    #[doc(hidden)]
    pub fn set_plan_for_test(&self, plan: Option<LibraryPlan>) {
        *self.plan.lock().unwrap_or_else(|p| p.into_inner()) = plan;
    }

    /// The stand-in for ProPresenter's API set by a test, if any.
    pub(crate) fn api_stand_in(&self) -> Option<Arc<dyn ProPresenterApi>> {
        self.api.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// The stand-in for Playback's plan set by a test, if any.
    pub(crate) fn plan_stand_in(&self) -> Option<LibraryPlan> {
        self.plan.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub(crate) fn api_for(&self, rt: &Runtime) -> Arc<dyn ProPresenterApi> {
        if let Some(api) = self.api.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return api;
        }
        Arc::new(HttpApi::new(
            &rt.settings_service.effective_snapshot().propresenter,
        ))
    }

    fn remember(&self, plan_id: &str, stored: Stored) {
        let mut inner = self.lock();
        inner
            .plans
            .retain(|(id, s)| id != plan_id && s.at.elapsed() < PLAN_KEPT);
        inner.plans.push_back((plan_id.to_string(), stored));
        while inner.plans.len() > MAX_PLANS {
            inner.plans.pop_front();
        }
    }

    fn recall(&self, plan_id: &str) -> Option<Stored> {
        self.lock()
            .plans
            .iter()
            .find(|(id, s)| id == plan_id && s.at.elapsed() < PLAN_KEPT)
            .map(|(_, s)| s.clone())
    }

    /// Takes the one place for a job; `false` while another job runs.
    fn begin_job(&self, id: &str) -> bool {
        let mut inner = self.lock();
        if inner.running.is_some() {
            return false;
        }
        inner.running = Some(id.to_string());
        true
    }

    fn release(&self, id: &str) {
        let mut inner = self.lock();
        if inner.running.as_deref() == Some(id) {
            inner.running = None;
        }
    }

    fn start_job(&self, job: Job) {
        let mut inner = self.lock();
        inner.jobs.push_back(job);
        while inner.jobs.len() > MAX_JOBS {
            inner.jobs.pop_front();
        }
    }

    fn event(&self, id: &str, event: Event) {
        let mut inner = self.lock();
        if let Some(job) = inner.jobs.iter_mut().find(|j| j.id == id) {
            if job.events.len() < MAX_EVENTS {
                job.events.push(event);
            }
        }
    }

    fn finish(&self, id: &str, report: Option<ApplyReport>, stopped: Option<String>) {
        let mut inner = self.lock();
        if let Some(job) = inner.jobs.iter_mut().find(|j| j.id == id) {
            job.report = report;
            job.stopped = stopped;
        }
        if inner.running.as_deref() == Some(id) {
            inner.running = None;
        }
        // The playlist has changed: the next list is read again.
        inner.playlists = None;
    }

    /// For Live mode's own job: how many of its songs it has begun, and its answer once it has ended.
    fn job_so_far(&self, id: &str) -> (usize, Option<Result<ApplyReport, String>>) {
        let inner = self.lock();
        let Some(job) = inner.jobs.iter().find(|j| j.id == id) else {
            return (0, Some(Err("The import is not known any more.".into())));
        };
        let begun: std::collections::BTreeSet<&str> = job
            .events
            .iter()
            .filter_map(|e| e.song.as_deref())
            .collect();
        let ended = match (&job.report, &job.stopped) {
            (Some(report), _) => Some(Ok(report.clone())),
            (None, Some(why)) => Some(Err(why.clone())),
            (None, None) => None,
        };
        (begun.len(), ended)
    }

    fn job_json(&self, id: &str) -> Option<Value> {
        let inner = self.lock();
        let job = inner.jobs.iter().find(|j| j.id == id)?;
        Some(render_job(job))
    }
}

fn step_name(step: Step) -> &'static str {
    match step {
        Step::Check => "check",
        Step::Backup => "backup",
        Step::Library => "library",
        Step::Template => "template",
        Step::Import => "import",
        Step::Copy => "copy",
        Step::Load => "load",
        Step::Playlist => "playlist",
        Step::ReadBack => "read_back",
    }
}

fn state_name(state: StepState) -> &'static str {
    match state {
        StepState::Running => "running",
        StepState::Done => "done",
        StepState::Failed => "failed",
        StepState::Skipped => "skipped",
        StepState::Note => "note",
    }
}

/// The latest state of each step, in the order the steps first appeared.
fn steps_of(events: &[&Event]) -> Vec<Value> {
    let mut order: Vec<Step> = Vec::new();
    for event in events {
        if !order.contains(&event.step) {
            order.push(event.step);
        }
    }
    order
        .into_iter()
        .map(|step| {
            let mine: Vec<&&Event> = events.iter().filter(|e| e.step == step).collect();
            // The last event that is not a side note says where the step stands; notes are listed with it.
            let main = mine
                .iter()
                .rev()
                .find(|e| e.state != StepState::Note)
                .or(mine.last())
                .map(|e| (e.state, e.text.clone(), e.took_ms))
                .unwrap_or((StepState::Running, String::new(), None));
            let notes: Vec<&str> = mine
                .iter()
                .filter(|e| e.state == StepState::Note)
                .map(|e| e.text.as_str())
                .collect();
            // BUILD-23A: how long the step took (from its first word to its last), so a slow step can be read from the job.
            let first = mine.first().map_or(0, |e| e.elapsed_ms);
            let last = mine.last().map_or(0, |e| e.elapsed_ms);
            json!({
                "step": step_name(step),
                "state": state_name(main.0),
                "text": main.1,
                "notes": notes,
                "started_ms": first,
                "took_ms": main.2.unwrap_or_else(|| last.saturating_sub(first)),
            })
        })
        .collect()
}

fn render_job(job: &Job) -> Value {
    let overall: Vec<&Event> = job.events.iter().filter(|e| e.song.is_none()).collect();
    let songs: Vec<Value> = job
        .songs
        .iter()
        .map(|(ref_id, title)| {
            let mine: Vec<&Event> = job
                .events
                .iter()
                .filter(|e| e.song.as_deref() == Some(ref_id.as_str()))
                .collect();
            let result = job
                .report
                .as_ref()
                .and_then(|r| r.songs.iter().find(|s| &s.ref_id == ref_id))
                .and_then(|s| serde_json::to_value(s).ok());
            json!({"ref_id": ref_id, "title": title, "steps": steps_of(&mine), "result": result})
        })
        .collect();
    let state = if job.report.is_some() {
        "done"
    } else if job.stopped.is_some() {
        "failed"
    } else {
        "running"
    };
    json!({
        "id": job.id,
        "plan_id": job.plan_id,
        "state": state,
        "started_at": job.started.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "steps": steps_of(&overall),
        "songs": songs,
        "events": job.events,
        "report": job.report,
        "error": job.stopped,
    })
}

// ---- guards -----------------------------------------------------------------------------------------------------------

/// A song is playing: Playback says so, or StagePilot's own countdown runs.
pub(crate) fn song_is_playing(rt: &Runtime) -> bool {
    rt.playback
        .status()
        .heartbeat
        .is_some_and(|heartbeat| heartbeat.playing)
        || rt.store.snapshot().timer.song_runs()
}

pub(crate) const PLAYING_WORDS: &str =
    "A song is playing. Wait until it has ended, then try again.";

/// For a job an AI's request started: the owner's cut-off, read again every time the job asks its guard (before
/// each song, before the playlist is written, before each screen click). Revoke MCP Access, a switch the request
/// depended on, or "Allow web AI apps" going off ends the job at that next boundary, with nothing half-written.
#[derive(Clone)]
pub(crate) struct AgentGate {
    rt: Rt,
    run: String,
}

impl AgentGate {
    pub(crate) fn new(rt: &Rt, run: &str) -> Self {
        Self {
            rt: rt.clone(),
            run: run.to_string(),
        }
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        // Fail closed: if the agent store cannot be read, nothing more is added on an AI's behalf.
        let unavailable = || "Agent Access is unavailable.".to_string();
        let store = self.rt.agent.store().map_err(|_| unavailable())?;
        if let Some(why) = store.stop_reason(&self.run).map_err(|_| unavailable())? {
            return Err(why.to_string());
        }
        let web = store.via_web_app(&self.run).map_err(|_| unavailable())?;
        if web
            && !self
                .rt
                .remote_wiring()
                .access
                .is_some_and(|access| access.web_ai_on())
        {
            return Err(stagepilot_agent::proposals::WEB_STOPPED.to_string());
        }
        Ok(())
    }
}

/// Who asked for an import. A person's own may set the Lyrics Bus template and switch the song's own row; the others leave both.
#[derive(Clone)]
enum By {
    Person,
    /// An approved request, with the fingerprint of the plan that was approved.
    Agent(String, AgentGate),
    /// Live mode (AG-38): touches no row StagePilot did not add, and stops when it is switched off or a service starts.
    Live,
    /// The rows an earlier import left unopened ([`unopened`]): Live mode's guard without its switch. For rows of an approved request also
    /// that request's cut-off.
    Unopened(Option<AgentGate>),
}

struct PlayingGuard(Rt, By);

impl Guard for PlayingGuard {
    fn check(&self) -> Result<(), String> {
        match &self.1 {
            By::Person => {}
            By::Agent(_, gate) => gate.check()?,
            By::Live => {
                if !crate::live_mode::is_on(&self.0) {
                    return Err("Live mode was switched off.".into());
                }
                crate::lyric_lines::outside_service_live(&self.0, chrono::Utc::now())?;
            }
            By::Unopened(gate) => {
                if let Some(gate) = gate {
                    gate.check()?;
                }
                crate::lyric_lines::outside_service_live(&self.0, chrono::Utc::now())?;
            }
        }
        if song_is_playing(&self.0) {
            Err(PLAYING_WORDS.to_string())
        } else {
            Ok(())
        }
    }
}

struct JobProgress {
    rt: Rt,
    id: String,
}

impl Progress for JobProgress {
    fn event(&self, event: Event) {
        self.rt.propresenter_add_songs.event(&self.id, event);
    }
}

/// Marks the job as stopped when its task ends without an answer (a panic).
struct Ending {
    rt: Rt,
    id: String,
    done: bool,
}

impl Drop for Ending {
    fn drop(&mut self) {
        if !self.done {
            self.rt.propresenter_add_songs.finish(
                &self.id,
                None,
                Some("The job stopped unexpectedly. Look at the playlist in ProPresenter.".into()),
            );
        }
    }
}

// ---- answers ---------------------------------------------------------------------------------------------------------

pub(crate) fn coded(status: u16, code: &str, detail: &str) -> Json {
    Json(
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        json!({"detail": detail, "code": code}),
    )
}

fn invalid(detail: &str) -> Json {
    coded(422, "invalid", detail)
}

fn plan_error(error: &PlanError) -> Json {
    match error {
        PlanError::PlaylistNotFound => coded(404, "playlist_not_found", &error.words()),
        PlanError::NoSongs | PlanError::TooMany => invalid(&error.words()),
        PlanError::Api(ApiError::NoAnswer(_)) => {
            coded(502, "propresenter_unreachable", &error.words())
        }
        PlanError::Api(_) => coded(502, "propresenter_error", &error.words()),
        PlanError::Host(_) => coded(502, "link_error", &error.words()),
    }
}

fn refusal(error: &ApplyRefusal) -> Json {
    match error {
        ApplyRefusal::Plan(inner) => plan_error(inner),
        ApplyRefusal::PlanChanged => coded(409, "plan_changed", &error.words()),
        ApplyRefusal::PlaylistBlocked(_) => coded(409, "place_blocked", &error.words()),
        ApplyRefusal::StuckNotSkipped(ids) => Json(
            StatusCode::CONFLICT,
            json!({"detail": error.words(), "code": "songs_blocked", "songs": ids}),
        ),
        ApplyRefusal::UnknownSkip(ids) => Json(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"detail": error.words(), "code": "unknown_skip", "songs": ids}),
        ),
        ApplyRefusal::NothingToAdd => coded(409, "nothing_to_add", &error.words()),
        ApplyRefusal::SongPlaying(_) => coded(409, "song_playing", &error.words()),
    }
}

// ---- reading a request -----------------------------------------------------------------------------------------------

pub(crate) fn parse_object(body: &Bytes, allowed: &[&str]) -> Result<Map<String, Value>, Json> {
    if body.len() > MAX_BODY {
        return Err(coded(413, "too_large", "That request is too large."));
    }
    let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(body) else {
        return Err(invalid("Send a JSON object."));
    };
    if let Some(unknown) = map.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(invalid(&format!(
            "The field \"{unknown}\" is not known here."
        )));
    }
    Ok(map)
}

pub(crate) fn plain_text(value: &Value, what: &str, max: usize) -> Result<String, Json> {
    let text = value
        .as_str()
        .ok_or_else(|| invalid(&format!("{what} must be text.")))?;
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max || trimmed.chars().any(char::is_control)
    {
        return Err(invalid(&format!(
            "{what} must be 1 to {max} characters without control characters."
        )));
    }
    Ok(trimmed.to_string())
}

fn plain_id(value: &Value, what: &str) -> Result<String, Json> {
    let text = plain_text(value, what, 80)?;
    if !text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(invalid(&format!(
            "{what} may only have letters, digits and dashes."
        )));
    }
    Ok(text)
}

fn whole_numbers<T: TryFrom<u64>>(value: &Value, what: &str) -> Result<Vec<T>, Json> {
    let list = value
        .as_array()
        .ok_or_else(|| invalid(&format!("{what} must be a list of numbers.")))?;
    if list.is_empty() || list.len() > MAX_SONGS {
        return Err(invalid(&format!(
            "{what} must have 1 to {MAX_SONGS} numbers."
        )));
    }
    let mut out = Vec::new();
    for item in list {
        let n = item
            .as_u64()
            .filter(|n| *n > 0 && *n < (1 << 53))
            .and_then(|n| T::try_from(n).ok())
            .ok_or_else(|| invalid(&format!("{what} must be whole numbers above zero.")))?;
        out.push(n);
    }
    Ok(out)
}

/// 1 to [`MAX_SONGS`] song titles: plain text, no control characters, each different.
fn title_list(value: &Value) -> Result<Vec<String>, Json> {
    let list = value
        .as_array()
        .ok_or_else(|| invalid("titles must be a list of song titles."))?;
    if list.is_empty() || list.len() > MAX_SONGS {
        return Err(invalid(&format!(
            "titles must have 1 to {MAX_SONGS} song titles."
        )));
    }
    let mut out: Vec<String> = Vec::new();
    for item in list {
        let title = plain_text(item, "A title", 120)?;
        if out.iter().any(|t| t.eq_ignore_ascii_case(&title)) {
            return Err(invalid("Each title can be named once."));
        }
        out.push(title);
    }
    Ok(out)
}

struct PreviewBody {
    selection: Selection,
    playlist_id: String,
    place: Place,
    sources: BTreeMap<String, String>,
    fallbacks: BTreeMap<String, Fallback>,
    arrangements: BTreeMap<String, CustomArrangement>,
}

/// The longest file text a pick may have (`Songs / <name>.pro`).
const MAX_PICK: usize = 240;

/// The picks of a preview request: song `ref_id` to the file as `choices` lists it. Never an error: what is not text, too long
/// or has a control character is left out, and the engine ignores a pick that is none of that song's files.
fn parse_sources(value: Option<&Value>) -> BTreeMap<String, String> {
    let Some(Value::Object(map)) = value else {
        return BTreeMap::new();
    };
    map.iter()
        .filter_map(|(ref_id, file)| {
            let file = file.as_str()?;
            let plain = |t: &str| {
                !t.is_empty() && t.chars().count() <= MAX_PICK && !t.chars().any(char::is_control)
            };
            (plain(ref_id) && plain(file)).then(|| (ref_id.clone(), file.to_string()))
        })
        .take(MAX_SONGS)
        .collect()
}

/// The ways out of a preview request: song `ref_id` to `{kind: "same_title"}` or `{kind: "pick", file: "Songs / X.pro"}`.
/// Never an error: what is not one of these is left out (the song is asked about as before), and the engine only reads a way out
/// for a song that has no file of its number.
fn parse_fallbacks(value: Option<&Value>) -> BTreeMap<String, Fallback> {
    let Some(Value::Object(map)) = value else {
        return BTreeMap::new();
    };
    let plain = |t: &str| {
        !t.is_empty() && t.chars().count() <= MAX_PICK && !t.chars().any(char::is_control)
    };
    map.iter()
        .filter_map(|(ref_id, how)| {
            let kind = how.get("kind")?.as_str()?;
            let chosen = match kind {
                "same_title" => Fallback::SameTitle,
                "pick" => {
                    Fallback::Pick(how.get("file")?.as_str().filter(|f| plain(f))?.to_string())
                }
                _ => return None,
            };
            plain(ref_id).then(|| (ref_id.clone(), chosen))
        })
        .take(MAX_SONGS)
        .collect()
}

/// The custom arrangements of a request: the way the request named the song (its setlist song number, its content number or its
/// title) to `{groups: [group names in playing order], name?}`. Strict: a wrong shape refuses the request, never half-applies.
fn parse_arrangements(value: Option<&Value>) -> Result<BTreeMap<String, CustomArrangement>, Json> {
    let Some(value) = value else {
        return Ok(BTreeMap::new());
    };
    let Value::Object(map) = value else {
        return Err(invalid(
            "arrangements is an object: the song's number or title to {groups, name}.",
        ));
    };
    if map.len() > MAX_SONGS {
        return Err(invalid(&format!(
            "arrangements can name at most {MAX_SONGS} songs."
        )));
    }
    let mut out = BTreeMap::new();
    for (key, spec) in map {
        let key = plain_text(&Value::String(key.clone()), "An arrangements key", 120)?;
        let Value::Object(spec) = spec else {
            return Err(invalid("Each arrangement is {groups: [...], name?}."));
        };
        if let Some(unknown) = spec
            .keys()
            .find(|k| !["groups", "name"].contains(&k.as_str()))
        {
            return Err(invalid(&format!(
                "The arrangement field \"{unknown}\" is not known here."
            )));
        }
        let list = spec
            .get("groups")
            .and_then(Value::as_array)
            .filter(|l| !l.is_empty() && l.len() <= MAX_CUSTOM_GROUPS)
            .ok_or_else(|| {
                invalid(&format!(
                    "groups is a list of 1 to {MAX_CUSTOM_GROUPS} group names of the song's file."
                ))
            })?;
        let groups = list
            .iter()
            .map(|g| plain_text(g, "A group name", 120))
            .collect::<Result<Vec<_>, _>>()?;
        let name = match spec.get("name") {
            None | Some(Value::Null) => CUSTOM_ARRANGEMENT.to_string(),
            Some(name) => plain_text(name, "The arrangement name", 60)?,
        };
        if out
            .insert(key.to_lowercase(), CustomArrangement { name, groups })
            .is_some()
        {
            return Err(invalid("Each song can have one arrangement."));
        }
    }
    Ok(out)
}

/// Puts each custom arrangement on the song it names. A key that names no song of this request refuses the request.
fn apply_arrangements(
    songs: &mut [WantedSong],
    arrangements: &BTreeMap<String, CustomArrangement>,
) -> Result<(), Json> {
    for (key, custom) in arrangements {
        let song = songs.iter_mut().find(|s| {
            s.ref_id.to_lowercase() == *key
                || s.content_id.is_some_and(|id| id.to_string() == *key)
                || (s.as_is && s.title.trim().to_lowercase() == *key)
        });
        match song {
            Some(song) => song.custom = Some(custom.clone()),
            None => {
                return Err(coded(
                    422,
                    "unknown_arrangement_song",
                    &format!(
                        "arrangements names \"{}\", which is not one of the songs asked for. Name a song by the same number or title you sent in setlist_song_ids, content_ids or titles.",
                        clean_text(key, 80, false)
                    ),
                ))
            }
        }
    }
    Ok(())
}

fn parse_preview(body: &Bytes) -> Result<PreviewBody, Json> {
    let map = parse_object(
        body,
        &[
            "setlist_song_ids",
            "content_ids",
            "titles",
            "playlist_id",
            "after_header",
            "place",
            "sources",
            "fallbacks",
            "arrangements",
        ],
    )?;
    let selection = match (
        map.get("setlist_song_ids"),
        map.get("content_ids"),
        map.get("titles"),
    ) {
        (Some(ids), None, None) => {
            Selection::Setlist(whole_numbers::<i64>(ids, "setlist_song_ids")?)
        }
        (None, Some(ids), None) => Selection::Content(whole_numbers::<u64>(ids, "content_ids")?),
        (None, None, Some(titles)) => Selection::Titles(title_list(titles)?),
        (None, None, None) => {
            return Err(invalid("Send setlist_song_ids, content_ids or titles."));
        }
        _ => {
            return Err(invalid(
                "Send setlist_song_ids, content_ids or titles, only one of them.",
            ))
        }
    };
    let playlist_id = plain_id(
        map.get("playlist_id")
            .ok_or_else(|| invalid("Send playlist_id."))?,
        "playlist_id",
    )?;
    let place = match (map.get("after_header"), map.get("place")) {
        (Some(name), None) => Place::AfterHeader(plain_text(name, "after_header", 120)?),
        (None, Some(Value::String(p))) if p == "end" => Place::End,
        (None, Some(_)) => return Err(invalid("place can only be \"end\".")),
        (None, None) => {
            return Err(invalid(
                "Send after_header (a header's name) or place: \"end\".",
            ))
        }
        _ => return Err(invalid("Send after_header or place, not both.")),
    };
    Ok(PreviewBody {
        selection,
        playlist_id,
        place,
        sources: parse_sources(map.get("sources")),
        fallbacks: parse_fallbacks(map.get("fallbacks")),
        arrangements: parse_arrangements(map.get("arrangements"))?,
    })
}

// ---- what is asked of Playback -----------------------------------------------------------------------------------------

pub(crate) fn wanted(
    song: &LibrarySong,
    plan_name: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) -> WantedSong {
    let ref_id = song
        .setlist_song_id
        .map_or_else(|| format!("pos{}", song.position), |id| id.to_string());
    WantedSong {
        ref_id: ref_id.clone(),
        title: song.title.clone(),
        position: song.position,
        content_id: song.content_id,
        content_type_id: song.content_type_id,
        key: song.key.clone(),
        sections: song.sections.iter().map(|s| s.name.clone()).collect(),
        cues: song.lyric_cues.iter().map(|c| c.slide).collect(),
        follow: Some(crate::propresenter_follow::library_song_input(
            ref_id,
            song.title.clone(),
            Some(song),
        )),
        rental_expired: song
            .rental_expires_utc
            .as_deref()
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .is_some_and(|t| t.with_timezone(&chrono::Utc) <= now),
        as_is: false,
        plan_name: plan_name.map(str::to_string),
        custom: None,
        // The import leaves ProPresenter's 1 line per slide; the Lyrics Bus choice below says whether StagePilot could set the template.
        lines_per_slide: None,
        lyric_cue_type_id: song.lyric_cue_type_id,
        metadata: CopyMetadata {
            playback: playback_facts(song),
            planning_center: None,
            planning_center_problem: None,
        },
    }
}

/// What Playback says about the song that goes into the copy's song information (the engine cleans the text again).
fn playback_facts(song: &LibrarySong) -> PlaybackFacts {
    let mut meters: Vec<String> = Vec::new();
    for signature in song.metadata.time_signatures.iter().flatten() {
        let text = format!("{}/{}", signature.beats_per_bar, signature.beat_unit);
        if !meters.contains(&text) {
            meters.push(text);
        }
    }
    PlaybackFacts {
        key: song.key.clone(),
        original_key: song.key_original.clone(),
        artist: song.metadata.artist.clone(),
        album: song.metadata.album.clone(),
        bpm: song.bpm,
        meter: (!meters.is_empty())
            .then(|| meters.into_iter().take(3).collect::<Vec<_>>().join(", ")),
        arrangement: song.arrangement.clone(),
    }
}

/// The chosen songs of Playback's plan, by what the person named them by.
fn pick_songs(plan: &LibraryPlan, selection: &Selection) -> Result<Vec<WantedSong>, Json> {
    if let Selection::Titles(titles) = selection {
        return Ok(title_songs(titles));
    }
    let now = chrono::Utc::now();
    // A song a person paired by hand goes in under the plan song's own name; every other song under Playback's.
    let all: Vec<(&LibrarySong, Option<&str>)> = plan
        .songs
        .iter()
        .filter_map(|s| {
            let named = (s.confidence == Some(MatchConfidence::ByHand)).then_some(s.title.as_str());
            Some((s.library.as_ref()?, named))
        })
        .chain(plan.playback_only.iter().map(|s| (s, None)))
        .collect();
    let mut out: Vec<WantedSong> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    match selection {
        Selection::Setlist(ids) => {
            for id in ids {
                match all.iter().find(|(s, _)| s.setlist_song_id == Some(*id)) {
                    Some((song, named)) => out.push(wanted(song, *named, now)),
                    None => missing.push(id.to_string()),
                }
            }
        }
        Selection::Content(ids) => {
            for id in ids {
                match all.iter().find(|(s, _)| s.content_id == Some(*id)) {
                    Some((song, named)) => out.push(wanted(song, *named, now)),
                    None => missing.push(id.to_string()),
                }
            }
        }
        Selection::Titles(_) => {}
    }
    if !missing.is_empty() {
        return Err(Json(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "detail": "Some of those songs are not in Playback's setlist now. Look at the setlist again.",
                "code": "unknown_song",
                "songs": missing
            }),
        ));
    }
    out.dedup_by(|a, b| a.ref_id == b.ref_id);
    Ok(out)
}

/// The song of Playback's plan whose setlist-song number is `ref_id`, as the import wants it, with these lyric cues instead of the ones the plan
/// holds (the cues Playback made when its Lyrics Bus template was set). `None` when the plan does not have the song.
pub(crate) fn wanted_with_cues(
    plan: &LibraryPlan,
    ref_id: &str,
    cues: Vec<stagepilot_playback::library::LyricCue>,
) -> Option<WantedSong> {
    let id: i64 = ref_id.parse().ok()?;
    let (song, named) = plan
        .songs
        .iter()
        .filter_map(|s| {
            let named = (s.confidence == Some(MatchConfidence::ByHand)).then_some(s.title.as_str());
            Some((s.library.as_ref()?, named))
        })
        .chain(plan.playback_only.iter().map(|s| (s, None)))
        .find(|(song, _)| song.setlist_song_id == Some(id))?;
    let mut song = song.clone();
    song.set_lyric_cues(cues);
    Some(wanted(&song, named, chrono::Utc::now()))
}

/// Songs named by their title alone: `t1`, `t2`... in the order asked, each to be added as it is in ProPresenter's Songs library.
fn title_songs(titles: &[String]) -> Vec<WantedSong> {
    titles
        .iter()
        .zip(1u32..)
        .map(|(title, position)| WantedSong {
            ref_id: format!("t{position}"),
            title: title.clone(),
            position,
            content_id: None,
            content_type_id: None,
            key: None,
            sections: Vec::new(),
            cues: Vec::new(),
            follow: None,
            rental_expired: false,
            as_is: true,
            plan_name: None,
            custom: None,
            lines_per_slide: None,
            lyric_cue_type_id: None,
            metadata: CopyMetadata::default(),
        })
        .collect()
}

/// A title as compared with another: letters and digits only, lower case.
fn title_key(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Gives each title-only song the tracks data of the ONE song of Playback's setlist (else of Playback's library) that has the title.
/// Several songs with the title: the request is refused with the choices (StagePilot does not guess); none: the song stays a title.
fn with_tracks_data(
    plan: &LibraryPlan,
    titles: &[String],
    mut songs: Vec<WantedSong>,
) -> Result<Vec<WantedSong>, Json> {
    let now = chrono::Utc::now();
    for (at, title) in titles.iter().enumerate() {
        let key = title_key(title);
        if key.is_empty() {
            continue;
        }
        let in_setlist: Vec<(&LibrarySong, Option<&str>)> = plan
            .songs
            .iter()
            .filter_map(|s| {
                let named =
                    (s.confidence == Some(MatchConfidence::ByHand)).then_some(s.title.as_str());
                Some((s.library.as_ref()?, named))
            })
            .filter(|(s, _)| title_key(&s.title) == key)
            .collect();
        let found = if in_setlist.is_empty() {
            plan.playback_only
                .iter()
                .filter(|s| title_key(&s.title) == key)
                .map(|s| (s, None))
                .collect()
        } else {
            in_setlist
        };
        match found.as_slice() {
            [] => {}
            [(song, named)] => {
                let mut wanted = wanted(song, *named, now);
                let old = songs[at].clone();
                wanted.ref_id = old.ref_id;
                wanted.position = old.position;
                wanted.title = old.title;
                wanted.plan_name = None;
                songs[at] = wanted;
            }
            several => {
                let names: Vec<String> = several
                    .iter()
                    .map(|(s, _)| {
                        format!(
                            "{} (setlist number {})",
                            clean_text(&s.title, 80, false),
                            s.setlist_song_id
                                .map_or("none".to_string(), |i| i.to_string())
                        )
                    })
                    .collect();
                return Err(coded(
                    422,
                    "ambiguous_title",
                    &format!(
                        "More than one song of Playback is called \"{}\": {}. StagePilot does not guess. Ask for the song by its setlist number (setlist_song_ids) or its content id (content_ids).",
                        clean_text(title, 80, false),
                        names.join("; ")
                    ),
                ));
            }
        }
    }
    Ok(songs)
}

/// The Playback plan as the window gets it.
pub(crate) async fn library_plan(rt: &Rt) -> Result<LibraryPlan, Json> {
    if let Some(plan) = rt
        .propresenter_add_songs
        .plan
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
    {
        return Ok(plan);
    }
    let settings = crate::playback_library::effective_settings(rt);
    let loaded = rt.store.snapshot().plan;
    let plan = rt
        .playback_library
        .plan(&settings, loaded.as_ref(), false)
        .await;
    if !plan.enabled || plan.state != LibraryState::Ready {
        return Err(coded(
            409,
            "library_not_ready",
            plan.message
                .as_deref()
                .unwrap_or("The Playback Library Link is not connected."),
        ));
    }
    Ok(plan)
}

/// The songs a selection names: from Playback's plan, or (by title) with no Playback data at all.
async fn songs_for(
    rt: &Rt,
    selection: &Selection,
    arrangements: &BTreeMap<String, CustomArrangement>,
) -> Result<Vec<WantedSong>, Json> {
    if let Selection::Titles(titles) = selection {
        let mut songs = title_songs(titles);
        // AG-24 item 3b: a title is first looked up in Playback's setlist, then in the rest of Playback's library; exactly one match
        // gives that song's tracks data, so it gets a Playback arrangement like a song asked for by its number. With no data (Playback
        // is off, or it does not know the title) the song goes in from Songs with `Full`.
        if let Ok(plan) = library_plan(rt).await {
            songs = with_tracks_data(&plan, titles, songs)?;
        }
        apply_arrangements(&mut songs, arrangements)?;
        return Ok(songs);
    }
    let plan = library_plan(rt).await?;
    let mut songs = pick_songs(&plan, selection)?;
    with_planning_center(rt, &plan, &mut songs).await;
    apply_arrangements(&mut songs, arrangements)?;
    Ok(songs)
}

/// The Planning Center song a Playback song of the plan goes with: the plan song's own number when the loaded plan has it, else
/// the number Playback itself holds for the song. `None` when neither says (the song has no paired Planning Center song).
fn planning_center_song_of(rt: &Rt, plan: &LibraryPlan, song: &WantedSong) -> Option<String> {
    let ref_of = |s: &LibrarySong| {
        s.setlist_song_id
            .map_or_else(|| format!("pos{}", s.position), |id| id.to_string())
    };
    let paired = plan
        .songs
        .iter()
        .find(|p| p.library.as_ref().is_some_and(|l| ref_of(l) == song.ref_id));
    let from_plan = paired.and_then(|p| {
        rt.store.snapshot().plan.and_then(|loaded| {
            loaded
                .songs
                .iter()
                .find(|s| crate::playback_library::plan_song_key(s) == p.key)
                .and_then(|s| s.source_song_id.clone())
        })
    });
    let library = paired
        .and_then(|p| p.library.as_ref())
        .or_else(|| plan.playback_only.iter().find(|l| ref_of(l) == song.ref_id));
    from_plan
        .or_else(|| library.and_then(|l| l.metadata.planning_center_song_id.clone()))
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 32
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

const PCO_SONG_WAIT: Duration = Duration::from_secs(6);
const PCO_SONGS_MAX: usize = 30;

/// Reads (never writes) the paired Planning Center song of every song to be copied, for the CCLI facts a copy takes only where
/// neither the song file nor Playback has them. A song that cannot be read gets a plain sentence for the preview, nothing else.
async fn with_planning_center(rt: &Rt, plan: &LibraryPlan, songs: &mut [WantedSong]) {
    let wanted_ids: Vec<(usize, String)> = songs
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.as_is)
        .filter_map(|(i, s)| planning_center_song_of(rt, plan, s).map(|id| (i, id)))
        .collect();
    if wanted_ids.is_empty() {
        return;
    }
    let say = |why: &str| format!("Planning Center's CCLI facts are not used: {why}");
    if rt.live_service_source() == stagepilot_core::config::ServiceSource::Demo
        || !rt.pco.effective().is_configured()
    {
        for (i, _) in &wanted_ids {
            songs[*i].metadata.planning_center_problem =
                Some(say("Planning Center is not connected."));
        }
        return;
    }
    let Ok(client) = (rt.pco.factory)(&rt.pco.effective()) else {
        for (i, _) in &wanted_ids {
            songs[*i].metadata.planning_center_problem = Some(say(
                "the Planning Center connection is not set up correctly.",
            ));
        }
        return;
    };
    let mut seen: BTreeMap<String, Option<PlanningCenterFacts>> = BTreeMap::new();
    for (i, id) in wanted_ids {
        if !seen.contains_key(&id) && seen.len() < PCO_SONGS_MAX {
            let read = tokio::time::timeout(PCO_SONG_WAIT, client.read_song(&id)).await;
            seen.insert(
                id.clone(),
                read.ok()
                    .and_then(Result::ok)
                    .map(|details| PlanningCenterFacts {
                        ccli_number: details.song.ccli_number,
                        author: details.song.author,
                        copyright: details.song.copyright,
                    }),
            );
        }
        match seen.get(&id).cloned().flatten() {
            Some(facts) => songs[i].metadata.planning_center = Some(facts),
            None => {
                songs[i].metadata.planning_center_problem =
                    Some(say("the song could not be read just now."));
            }
        }
    }
    client.close().await;
}

/// The engine for the saved ProPresenter computer, when the Link is ready. `templates`: this is a person's own add, so (when they allowed
/// it) the import may set a song's Lyrics Bus template in Playback. A request an AI made never does: the person approved the plan they
/// were shown, and a screen step on the Playback computer is not part of it.
async fn engine(rt: &Rt, templates: bool) -> Result<AddSongs, Json> {
    let settings = rt.settings_service.effective_snapshot().propresenter;
    if !settings.enabled {
        return Err(coded(
            409,
            "no_propresenter",
            crate::propresenter_link::NO_COMPUTER,
        ));
    }
    let status = rt.propresenter_link.status(false).await;
    if status.state != LinkState::Ready {
        return Err(coded(409, "link_not_ready", &status.message));
    }
    let Some((_, host)) = rt.propresenter_link.connect().await else {
        return Err(coded(
            409,
            "no_propresenter",
            crate::propresenter_link::NO_COMPUTER,
        ));
    };
    let service = &rt.propresenter_add_songs;
    let timing = *service.timing.lock().unwrap_or_else(|p| p.into_inner());
    let engine = AddSongs::new(
        host,
        service.api_for(rt),
        service.backup_dir(),
        Arc::new(|| chrono::Utc::now().timestamp()),
        Arc::new(|| uuid::Uuid::new_v4().to_string().to_uppercase()),
    )
    .with_timing(timing)
    .with_used_names(
        rt.propresenter_follow
            .bindings()
            .into_values()
            .map(|b| b.file)
            .collect(),
    )
    .with_song_keys(rt.propresenter_follow.song_keys());
    let follow = settings.presenter_follow;
    let mut engine = engine;
    if templates {
        if let Some(lines) = follow.lyric_lines() {
            engine = engine.with_preferred_template(lines);
        }
        if follow.lyric_lines().is_some() || follow.legacy_template_change() {
            engine = engine.with_template_setter(Arc::new(
                crate::propresenter_template::LyricsBusTemplates::new(
                    rt.clone(),
                    follow.lyric_lines(),
                ),
            ));
        }
    }
    Ok(engine)
}

async fn engine_for(rt: &Rt, by: &By) -> Result<AddSongs, Json> {
    match by {
        By::Person => engine(rt, true).await,
        By::Agent(..) | By::Unopened(_) => engine(rt, false).await,
        By::Live => Ok(engine(rt, false).await?.leaving_other_rows()),
    }
}

// ---- the routes -----------------------------------------------------------------------------------------------------

/// `GET /api/v1/propresenter-link/playlists`: every playlist (folders flattened) with the names of its headers.
async fn playlists(State(rt): State<Rt>) -> Json {
    match read_playlists(&rt).await {
        Ok(list) => ok(playlists_json(&list)),
        Err(error) => error,
    }
}

pub(crate) async fn read_playlists(rt: &Runtime) -> Result<Vec<PlaylistInfo>, Json> {
    let settings = rt.settings_service.effective_snapshot_propresenter();
    if !settings.enabled {
        return Err(coded(
            409,
            "no_propresenter",
            crate::propresenter_link::NO_COMPUTER,
        ));
    }
    let key = format!("{}:{}", settings.host, settings.port);
    {
        let inner = rt.propresenter_add_songs.lock();
        if let Some((at, for_key, list)) = &inner.playlists {
            if *for_key == key && at.elapsed() < PLAYLIST_CACHE {
                return Ok(list.clone());
            }
        }
    }
    let api = rt.propresenter_add_songs.api_for(rt);
    let listed = match api.playlists().await {
        Ok(listed) => listed,
        Err(error) => return Err(plan_error(&PlanError::Api(error))),
    };
    let reads = listed.iter().take(MAX_PLAYLISTS_LISTED).map(|p| {
        let api = api.clone();
        let uuid = p.uuid.clone();
        async move {
            api.playlist(&uuid).await.ok().map(|value| {
                value
                    .get("items")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter(|i| i.get("type").and_then(Value::as_str) == Some("header"))
                            .filter_map(|i| i["id"]["name"].as_str().map(str::to_string))
                            .collect::<Vec<String>>()
                    })
                    .unwrap_or_default()
            })
        }
    });
    let headers = futures_util::future::join_all(reads).await;
    let list: Vec<PlaylistInfo> = listed
        .iter()
        .take(MAX_PLAYLISTS_LISTED)
        .zip(headers)
        .map(|(p, headers)| PlaylistInfo {
            id: p.uuid.clone(),
            name: p.name.clone(),
            folder: p.folder.clone(),
            headers: headers.unwrap_or_default(),
        })
        .collect();
    rt.propresenter_add_songs.lock().playlists = Some((Instant::now(), key, list.clone()));
    Ok(list)
}

fn playlists_json(list: &[PlaylistInfo]) -> Value {
    json!({"playlists": list.iter().map(|p| json!({
        "id": p.id, "name": p.name, "folder": p.folder, "headers": p.headers
    })).collect::<Vec<_>>()})
}

/// `POST /api/v1/propresenter-link/add-songs/titles` `{titles: [...]}`: which of those titles ProPresenter's Songs library has.
/// Reads file names only; nothing is written and nothing is asked of the screen.
async fn titles(State(rt): State<Rt>, body: Bytes) -> Json {
    let map = match parse_object(&body, &["titles"]) {
        Ok(map) => map,
        Err(error) => return error,
    };
    find_titles(&rt, map.get("titles"), MAX_SONGS).await
}

pub(crate) async fn find_titles(rt: &Rt, titles: Option<&Value>, max: usize) -> Json {
    if max < MAX_SONGS
        && titles
            .and_then(Value::as_array)
            .is_some_and(|list| list.len() > max)
    {
        return invalid(&format!("Send at most {max} titles."));
    }
    let list = match titles.map(title_list) {
        Some(Ok(list)) => list,
        Some(Err(error)) => return error,
        None => return invalid("Send titles."),
    };
    let engine = match engine(rt, false).await {
        Ok(engine) => engine,
        Err(error) => return error,
    };
    match engine.find_titles(&list).await {
        Ok(found) => ok(json!({"titles": found.iter().map(|m| json!({
            "title": m.title,
            "state": match m.found {
                TitleFound::Found => "found",
                TitleFound::Missing => "missing",
                TitleFound::Several => "several",
            },
        })).collect::<Vec<_>>()})),
        Err(error) => plan_error(&error),
    }
}

/// The file names of ProPresenter's Songs library (`Songs / Firm Foundation.pro`), sorted, for an AI's read tool: the same list
/// the route below sends, with the same cap and nothing else about the files.
pub(crate) async fn library_song_files(rt: &Rt) -> Result<Vec<String>, Json> {
    let engine = engine(rt, false).await?;
    match engine.songs_files().await {
        Ok(files) => Ok(files.into_iter().take(MAX_SONG_FILES).collect()),
        Err(error) => Err(plan_error(&error)),
    }
}

/// The items of one ProPresenter playlist as ProPresenter answers them (`{id, items}`), read only.
pub(crate) async fn playlist_value(rt: &Rt, playlist_id: &str) -> Result<Value, Json> {
    if !rt
        .settings_service
        .effective_snapshot_propresenter()
        .enabled
    {
        return Err(coded(
            409,
            "no_propresenter",
            crate::propresenter_link::NO_COMPUTER,
        ));
    }
    rt.propresenter_add_songs
        .api_for(rt)
        .playlist(playlist_id)
        .await
        .map_err(|error| plan_error(&PlanError::Api(error)))
}

/// `GET /api/v1/propresenter-link/add-songs/songs`: the files of ProPresenter's Songs library (`Songs / Firm Foundation.pro`), for the
/// chooser of "Pick another ProPresenter song". Reads file names only.
async fn songs_files(State(rt): State<Rt>) -> Json {
    match library_song_files(&rt).await {
        Ok(files) => ok(json!({"files": files})),
        Err(error) => error,
    }
}

/// `POST /api/v1/propresenter-link/add-songs/preview`.
async fn preview(State(rt): State<Rt>, body: Bytes) -> Json {
    let asked = match parse_preview(&body) {
        Ok(asked) => asked,
        Err(error) => return error,
    };
    match preview_for(&rt, asked, true).await {
        Ok((plan, stored)) => {
            rt.propresenter_add_songs.remember(&plan.plan_id, stored);
            ok(serde_json::to_value(&plan).unwrap_or(Value::Null))
        }
        Err(error) => error,
    }
}

async fn preview_for(rt: &Rt, asked: PreviewBody, templates: bool) -> Result<(Plan, Stored), Json> {
    let engine = engine(rt, templates).await?;
    preview_with(rt, &engine, asked).await
}

async fn preview_with(
    rt: &Rt,
    engine: &AddSongs,
    asked: PreviewBody,
) -> Result<(Plan, Stored), Json> {
    let songs = songs_for(rt, &asked.selection, &asked.arrangements).await?;
    let request = PlanRequest {
        songs,
        playlist_id: asked.playlist_id.clone(),
        place: asked.place.clone(),
        sources: asked.sources.clone(),
        fallbacks: asked.fallbacks.clone(),
    };
    let mut made = engine
        .preview(&request)
        .await
        .map_err(|error| plan_error(&error))?;
    name_songs_outside_the_setlist(rt, &mut made).await;
    Ok((
        made,
        Stored {
            selection: asked.selection,
            playlist_id: asked.playlist_id,
            place: asked.place,
            sources: asked.sources,
            fallbacks: asked.fallbacks,
            arrangements: asked.arrangements,
            at: Instant::now(),
        },
    ))
}

/// A song that goes in as the library file with `Full`, in the file's own key, while Playback has a setlist for the plan: the setlist does
/// not have it, so it is named (AG-38: on a rehearsal such songs filled a playlist unnoticed). It still goes in when a person says so.
async fn name_songs_outside_the_setlist(rt: &Rt, plan: &mut Plan) {
    let as_is: Vec<String> = plan
        .songs
        .iter()
        .filter(|s| s.action == SongAction::AsIs && !s.already_in_playlist)
        .map(|s| s.title.clone())
        .collect();
    if !as_is.is_empty() && library_plan(rt).await.is_ok_and(|p| p.setlist.is_some()) {
        plan.not_in_setlist = as_is;
    }
}

/// `POST /api/v1/propresenter-link/add-songs/apply` `{plan_id, skip: [...]}`.
async fn apply(State(rt): State<Rt>, body: Bytes) -> Json {
    let map = match parse_object(&body, &["plan_id", "skip"]) {
        Ok(map) => map,
        Err(error) => return error,
    };
    let plan_id = match map.get("plan_id").and_then(Value::as_str) {
        Some(id) if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) => id.to_string(),
        _ => return invalid("plan_id is the number the preview gave."),
    };
    let skip: Vec<String> = match map.get("skip") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(list)) if list.len() <= MAX_SONGS => {
            let mut out = Vec::new();
            for item in list {
                match item.as_str() {
                    Some(id)
                        if !id.is_empty()
                            && id.len() <= 40
                            && id
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') =>
                    {
                        out.push(id.to_string());
                    }
                    _ => return invalid("skip is a list of the songs' ids from the preview."),
                }
            }
            out
        }
        _ => return invalid("skip is a list of the songs' ids from the preview."),
    };
    let service = &rt.propresenter_add_songs;
    let Some(stored) = service.recall(&plan_id) else {
        return coded(
            404,
            "unknown_plan",
            "That preview is too old or not known. Look at the preview again.",
        );
    };
    apply_for(&rt, stored, plan_id, &skip, By::Person).await
}

async fn apply_for(rt: &Rt, stored: Stored, plan_id: String, skip: &[String], by: By) -> Json {
    let service = &rt.propresenter_add_songs;
    let job_id = uuid::Uuid::new_v4().simple().to_string();
    if !service.begin_job(&job_id) {
        return coded(
            409,
            "busy",
            "StagePilot is already adding songs. Wait until it has finished.",
        );
    }
    // From here every way out must give the place back.
    let started = async {
        let (engine, prepared) = prepare(rt, &stored, &plan_id, skip, by.clone()).await?;
        if let By::Agent(approved, _) = &by {
            check_agent_plan(rt, &prepared.plan).await?;
            if agent_plan_digest(&prepared.plan) != *approved {
                return Err(coded(409, "plan_changed", AGENT_PLAN_CHANGED));
            }
        }
        Ok((engine, prepared))
    }
    .await;
    let (engine, prepared) = match started {
        Ok(started) => started,
        Err(error) => {
            service.release(&job_id);
            return error;
        }
    };
    let songs: Vec<(String, String)> = prepared
        .plan
        .songs
        .iter()
        .map(|s| (s.ref_id.clone(), s.title.clone()))
        .collect();
    service.start_job(Job {
        id: job_id.clone(),
        plan_id: plan_id.clone(),
        started: chrono::Utc::now(),
        songs,
        events: Vec::new(),
        report: None,
        stopped: None,
    });
    let task_rt = rt.clone();
    let task_id = job_id.clone();
    let playlist_id = stored.playlist_id.clone();
    let header = match &stored.place {
        Place::AfterHeader(name) => Some(name.clone()),
        Place::End => None,
    };
    // Live mode puts the songs where they last went by a person's hand or word.
    if !matches!(by, By::Live) {
        crate::live_mode::note_import(rt, &playlist_id, header.as_deref());
    }
    let dashboard = matches!(by, By::Person);
    // Live mode opens the rows of its own imports itself.
    let live = matches!(by, By::Live);
    let run = match &by {
        By::Agent(_, gate) => Some(gate.run.clone()),
        _ => None,
    };
    tokio::spawn(async move {
        let mut ending = Ending {
            rt: task_rt.clone(),
            id: task_id.clone(),
            done: false,
        };
        let progress = JobProgress {
            rt: task_rt.clone(),
            id: task_id.clone(),
        };
        let guard = PlayingGuard(task_rt.clone(), by);
        let report = engine.run(&prepared, &guard, &progress).await;
        // Following needs to know where each song went: remembered now, while the playlist is as the job left it.
        let files: std::collections::BTreeSet<String> = report
            .songs
            .iter()
            .filter(|s| {
                matches!(
                    s.status,
                    stagepilot_propresenter::link::add_songs::SongStatus::Added
                        | stagepilot_propresenter::link::add_songs::SongStatus::AlreadyThere
                )
            })
            .filter_map(|s| s.file.as_ref().map(|f| format!("{f}.pro")))
            .collect();
        crate::live_mode::note_added(&task_rt, &engine, &playlist_id, &prepared.plan, &report)
            .await;
        unopened::note(&task_rt, &engine, &playlist_id, &report, run, live).await;
        if report.playlist_changed || !files.is_empty() {
            task_rt
                .propresenter_follow
                .remember_after_add(&task_rt, &playlist_id, files)
                .await;
        }
        ending.done = true;
        // A person's own add that finished well is noticed; one an approved request ran is not.
        if dashboard
            && matches!(
                report.outcome,
                stagepilot_propresenter::link::add_songs::ApplyOutcome::Done
            )
        {
            crate::agent_habits::manual_add_songs(&task_rt, &playlist_id, header.as_deref());
        }
        task_rt
            .propresenter_add_songs
            .finish(&task_id, Some(report), None);
    });
    Json(
        StatusCode::ACCEPTED,
        json!({"job_id": job_id, "plan_id": plan_id, "state": "running"}),
    )
}

/// Everything that is checked before a job may start.
async fn prepare(
    rt: &Rt,
    stored: &Stored,
    plan_id: &str,
    skip: &[String],
    by: By,
) -> Result<(AddSongs, Prepared), Json> {
    if song_is_playing(rt) {
        return Err(coded(409, "song_playing", PLAYING_WORDS));
    }
    let engine = engine_for(rt, &by).await?;
    let songs = songs_for(rt, &stored.selection, &stored.arrangements).await?;
    let request = PlanRequest {
        songs,
        playlist_id: stored.playlist_id.clone(),
        place: stored.place.clone(),
        sources: stored.sources.clone(),
        fallbacks: stored.fallbacks.clone(),
    };
    let guard = PlayingGuard(rt.clone(), by);
    let prepared = engine
        .begin(&request, plan_id, skip, &guard)
        .await
        .map_err(|e| refusal(&e))?;
    Ok((engine, prepared))
}

/// `GET /api/v1/propresenter-link/add-songs/jobs/{id}`.
async fn job(State(rt): State<Rt>, Path(id): Path<String>) -> Json {
    job_for(&rt, &id)
}

fn job_for(rt: &Rt, id: &str) -> Json {
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return coded(404, "unknown_job", "No such job.");
    }
    match rt.propresenter_add_songs.job_json(id) {
        Some(job) => ok(job),
        None => coded(404, "unknown_job", "No such job."),
    }
}

pub(crate) const AGENT_PLAN_CHANGED: &str = "The ProPresenter playlist, placement, or songs changed. Check them and ask the AI to propose again.";
pub(crate) const SCREEN_STEPS_NOTE: &str = "Screen steps can take about 45 seconds per song. Keep the ProPresenter screen clear until the job finishes.";
pub(crate) const NO_AGENT_UNDO: &str =
    "StagePilot cannot undo an add-songs job. Check or edit the playlist in ProPresenter.";

fn agent_error(response: Json) -> StepError {
    StepError(
        response.1["detail"]
            .as_str()
            .unwrap_or("ProPresenter could not prepare these songs.")
            .to_owned(),
    )
}

fn agent_request(args: &Map<String, Value>) -> Result<PreviewBody, StepError> {
    parse_preview(&Bytes::from(
        serde_json::to_vec(args).expect("JSON serializes"),
    ))
    .map_err(agent_error)
}

pub(crate) fn validate_agent_add(args: &Map<String, Value>) -> Result<(), StepError> {
    agent_request(args).map(|_| ())
}

fn agent_plan_digest(plan: &Plan) -> String {
    let songs: Vec<_> = plan.songs.iter().map(|s| json!({
        "identity": [json!(s.ref_id), json!(s.title), json!(s.position), json!(s.content_id), json!(s.content_type_id)],
        "action": s.action, "already": s.already_in_playlist, "file": s.file,
        "source": s.source_file, "template": s.template_file, "import_as": s.import_as,
        "via": s.via, "key": s.key, "mapping": s.mapping, "metadata": s.metadata,
        "arrangement": [json!(s.arrangement_name), json!(s.arrangement)],
    })).collect();
    // No plan_id, preflight timing, external version or advice in the content identity.
    sha(&json!({"playlist": plan.playlist, "songs": songs}).to_string())
}

async fn check_agent_plan(rt: &Rt, plan: &Plan) -> Result<(), Json> {
    if let Some(why) = &plan.playlist.blocked {
        return Err(coded(409, "place_blocked", why));
    }
    if let Some(song) = plan
        .songs
        .iter()
        .find(|s| s.action.is_stuck() || s.action == SongAction::NeedsFallback)
    {
        return Err(coded(
            409,
            "songs_blocked",
            &format!(
                "{}: {}",
                clean_text(&song.title, 120, false),
                song.reason
                    .as_deref()
                    .unwrap_or("Choose a usable ProPresenter file for this song.")
            ),
        ));
    }
    if !plan.can_apply {
        return Err(coded(
            409,
            "nothing_to_add",
            "No songs need adding to this playlist.",
        ));
    }
    if song_is_playing(rt) {
        return Err(coded(409, "song_playing", PLAYING_WORDS));
    }
    // AG-24: an AI proposal may run while something is live (a background video, a slide that stays) when the plan needs no key: the
    // screen steps that add a copy ProPresenter's API refuses are made by title (no key) under the live guard, which needs nobody
    // using the computer for 60 seconds and refuses on its own when that is not so. Only a song that has to be imported through
    // ProPresenter's Search (it types a number there) needs a clear screen, and the refusal names those songs.
    let api = rt.propresenter_add_songs.api_for(rt);
    let typed: Vec<String> = plan
        .songs
        .iter()
        .filter(|s| s.action == SongAction::ImportThenCopy && !s.already_in_playlist)
        .map(|s| format!("\"{}\"", clean_text(&s.title, 80, false)))
        .collect();
    match api.layers().await {
        Ok(layers) if !layers.on_screen().is_empty() && !typed.is_empty() => {
            return Err(coded(
                409,
                "live_on_screen",
                &format!(
                    "ProPresenter is showing {}. {} must be imported through ProPresenter's Search, which types on the screen, so the screen must be clear for {}. Wait until the screen is clear, or leave {} out of this request.",
                    layers.on_screen().join(", "),
                    typed.join(", "),
                    if typed.len() == 1 { "it" } else { "them" },
                    if typed.len() == 1 { "it" } else { "them" },
                ),
            ))
        }
        Err(_) => {
            return Err(coded(
                409,
                "live_on_screen",
                "StagePilot could not tell whether the ProPresenter screen is clear.",
            ))
        }
        _ => {}
    }
    if let Some(problem) = plan.preflight.as_ref().and_then(|p| p.first_problem()) {
        return Err(coded(409, "screen_not_ready", &problem.text));
    }
    // AG-24: ProPresenter's playlist write resets the arrangement a person chose for the entries already in the playlist (unless their
    // files select the same one). StagePilot sets them again on ProPresenter's screen after the write; an AI request whose arrangements
    // could not be set again is refused HERE, before anything is written, and says which entries and why the screen cannot be used.
    if plan.to_add > 0 {
        if let (Some((_, host)), Ok(value)) = (
            rt.propresenter_link.connect().await,
            playlist_value(rt, &plan.playlist.id).await,
        ) {
            let items = value["items"].as_array().cloned().unwrap_or_default();
            if let Ok(names) = stagepilot_propresenter::link::playlist_steps::unproven_entries(
                &*host, &*api, &items,
            )
            .await
            {
                if !names.is_empty() {
                    let usable = match host.row_steps_available().await {
                        Err(why) => Err(why),
                        Ok(()) => stagepilot_propresenter::link::playlist_steps::Guard::begin(
                            &*host, &*api,
                        )
                        .await
                        .map(|_| ()),
                    };
                    if let Err(why) = usable {
                        return Err(coded(
                            409,
                            "arrangements_would_reset",
                            &format!(
                                "{} StagePilot would set them again on ProPresenter's screen after the write, and cannot: {why} Nothing was changed.",
                                stagepilot_propresenter::link::playlist_steps::reset_words(&names)
                            ),
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

async fn agent_preview_for(
    rt: &Rt,
    args: &Map<String, Value>,
) -> Result<(Plan, Stored), StepError> {
    let (plan, stored) = preview_for(rt, agent_request(args)?, false)
        .await
        .map_err(agent_error)?;
    check_agent_plan(rt, &plan).await.map_err(agent_error)?;
    Ok((plan, stored))
}

/// The most lines of one list (`changes`, `warnings`) the approver is shown (`stagepilot-agent`'s own limit is 60).
const AGENT_LIST_MAX: usize = 58;

/// What `preview_add_songs_to_propresenter` shows: the plan the step would act on, and why the step would be refused right now (if
/// it would). Writes nothing in ProPresenter and nothing in StagePilot's settings.
pub(crate) async fn agent_read_plan(
    rt: &Rt,
    args: &Map<String, Value>,
) -> Result<(Plan, Option<String>), (bool, StepError)> {
    // `true`: the request itself is wrong (the AI can correct it); `false`: ProPresenter or Playback cannot be read now.
    let asked = agent_request(args).map_err(|e| (true, e))?;
    let (plan, _) = preview_for(rt, asked, false).await.map_err(|answer| {
        let wrong = matches!(answer.0.as_u16(), 400 | 422);
        (wrong, agent_error(answer))
    })?;
    let refused = check_agent_plan(rt, &plan)
        .await
        .err()
        .map(|why| agent_error(why).0);
    Ok((plan, refused))
}

pub(crate) async fn agent_add_preview(
    rt: &Rt,
    args: &Map<String, Value>,
) -> Result<Preview, StepError> {
    let (plan, _) = agent_preview_for(rt, args).await?;
    let mut warnings = vec![NO_AGENT_UNDO.to_string()];
    if plan.preflight.is_some() {
        warnings.push(SCREEN_STEPS_NOTE.to_string());
    }
    let mut changes: Vec<String> = plan
        .songs
        .iter()
        .map(|song| {
            let action = if song.already_in_playlist {
                "already on the playlist; leave it there"
            } else {
                match song.action {
                    SongAction::Reuse => "reuse the existing Playback copy",
                    SongAction::Copy
                        if song
                            .arrangement_name
                            .as_deref()
                            .is_some_and(|n| n != "Playback") =>
                    {
                        "make a new Playback copy with the custom arrangement"
                    }
                    SongAction::Copy => "make a Playback copy",
                    SongAction::ImportThenCopy => "import the song, then make a Playback copy",
                    SongAction::AsIs => "add the existing Songs library file as it is",
                    SongAction::NotASong => "not a song; nothing to add",
                    _ => "cannot add this song",
                }
            };
            let order = if song.already_in_playlist || song.arrangement.is_empty() {
                String::new()
            } else {
                format!(
                    " Arrangement \"{}\": {}.",
                    clean_text(
                        song.arrangement_name.as_deref().unwrap_or_default(),
                        60,
                        false
                    ),
                    clean_text(&song.arrangement.join(", "), 300, false)
                )
            };
            format!("{}: {action}.{order}", clean_text(&song.title, 120, false))
        })
        .collect();
    // What each copy will carry besides its sections and key, and where each value comes from: one line each, the fields left
    // blank in one line. The list the approver sees is short, so what does not fit is said, never silently cut.
    let mut info: Vec<String> = Vec::new();
    for song in plan.songs.iter().filter(|s| !s.already_in_playlist) {
        let title = clean_text(&song.title, 50, false);
        let (blank, shown): (Vec<&String>, Vec<&String>) = song
            .metadata
            .iter()
            .partition(|l| l.ends_with(": left blank."));
        info.extend(
            shown
                .iter()
                .map(|l| format!("{title}: song information: {l}")),
        );
        if !blank.is_empty() {
            let names: Vec<&str> = blank.iter().filter_map(|l| l.split(':').next()).collect();
            info.push(format!(
                "{title}: song information left blank: {}.",
                names.join(", ")
            ));
        }
    }
    let room = AGENT_LIST_MAX.saturating_sub(changes.len() + 1);
    if info.len() > room {
        warnings.push(
            "More song information lines than this list can hold: the preview in StagePilot shows all of them.".to_string(),
        );
    }
    changes.extend(info.into_iter().take(room));
    Ok(Preview {
        summary: format!(
            "Add {} song(s) to playlist '{}' {}.",
            plan.to_add,
            clean_text(&plan.playlist.name, 75, false),
            plan.playlist.place
        ),
        changes,
        warnings,
        writes_external: true,
        content_digest: Some(agent_plan_digest(&plan)),
    })
}

pub(crate) async fn agent_add_start(
    rt: &Rt,
    args: &Map<String, Value>,
    approved: &Preview,
    run: &str,
) -> Result<StepOutcome, StepError> {
    let (plan, stored) = agent_preview_for(rt, args).await?;
    let fingerprint = agent_plan_digest(&plan);
    if approved.content_digest.as_deref() != Some(&fingerprint) {
        return Err(StepError(AGENT_PLAN_CHANGED.into()));
    }
    let response = apply_for(
        rt,
        stored,
        plan.plan_id,
        &[],
        By::Agent(fingerprint, AgentGate::new(rt, run)),
    )
    .await;
    if !response.0.is_success() {
        return Err(agent_error(response));
    }
    let id = response.1["job_id"]
        .as_str()
        .ok_or_else(|| StepError("Could not read the ProPresenter job id.".into()))?;
    Ok(StepOutcome::Running(AgentJob { id: id.into() }))
}

#[derive(Serialize)]
struct AgentSongResult<'a> {
    title: &'a str,
    status: &'static str,
    reason: &'a str,
    /// What is still left for a person to do for this song (it stays `added`): never a failure.
    #[serde(skip_serializing_if = "Option::is_none")]
    warning: Option<&'a str>,
}

#[derive(Serialize)]
struct AgentAddReport<'a> {
    message: &'a str,
    songs: Vec<AgentSongResult<'a>>,
    undo: &'static str,
}

pub(crate) fn agent_add_poll(rt: &Rt, id: &str) -> JobPoll {
    agent_poll_of(&job_for(rt, id).1)
}

fn agent_poll_of(job: &Value) -> JobPoll {
    let rows = job["songs"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if job["state"] == "running" {
        let last = job["events"].as_array().and_then(|events| events.last());
        let song = last.and_then(|e| e["song"].as_str());
        let message = last
            .and_then(|e| e["text"].as_str())
            .unwrap_or("Waiting for ProPresenter.");
        return JobPoll::Running(
            match rows.iter().position(|s| s["ref_id"].as_str() == song) {
                Some(i) if song.is_some() => {
                    format!("Adding song {} of {}: {message}", i + 1, rows.len())
                }
                _ => message.to_owned(),
            },
        );
    }
    let report = &job["report"];
    let done = matches!(report["outcome"].as_str(), Some("done" | "nothing_to_do"));
    let value = serde_json::to_value(AgentAddReport {
        message: report["message"]
            .as_str()
            .or_else(|| job["error"].as_str())
            .or_else(|| job["detail"].as_str())
            .unwrap_or("Check the playlist in ProPresenter."),
        songs: rows
            .iter()
            .map(|row| {
                let result = &row["result"];
                AgentSongResult {
                    title: row["title"].as_str().unwrap_or_default(),
                    status: match result["status"].as_str() {
                        Some("added") if report["playlist_changed"] == true => "added",
                        Some("skipped" | "already_there") => "skipped",
                        _ => "failed",
                    },
                    reason: result["text"]
                        .as_str()
                        .unwrap_or("The job did not finish this song."),
                    warning: result["warning"].as_str(),
                }
            })
            .collect(),
        undo: NO_AGENT_UNDO,
    })
    .expect("report serializes");
    if done {
        JobPoll::Done(value)
    } else {
        JobPoll::Failed(value)
    }
}

pub fn routes() -> Router<Rt> {
    Router::new()
        .route("/api/v1/propresenter-link/playlists", get(playlists))
        .route("/api/v1/propresenter-link/add-songs/titles", post(titles))
        .route(
            "/api/v1/propresenter-link/add-songs/songs",
            get(songs_files),
        )
        .route("/api/v1/propresenter-link/add-songs/preview", post(preview))
        .route("/api/v1/propresenter-link/add-songs/apply", post(apply))
        .route("/api/v1/propresenter-link/add-songs/jobs/{id}", get(job))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The guard an AI's add-songs job carries says no, between the job's parts, once the owner cut the AI off.
    #[tokio::test]
    async fn an_ai_jobs_guard_stops_the_job_when_access_is_revoked_or_the_switch_is_off() {
        use stagepilot_agent::{
            proposals::{Approval, NewProposal, NewStep, Preview, MCP_STOPPED, REVOKED_STOPPED},
            store::now,
            tokens::Scope,
        };
        let rt = crate::Runtime::new(
            std::sync::Arc::new(stagepilot_core::settings::SettingsService::ephemeral(
                stagepilot_core::settings::RuntimeSettings::demo(),
            )),
            true,
        );
        let store = rt.agent.store().ok().unwrap();
        let token = store
            .create("AI", Scope::Propose, None, now())
            .ok()
            .unwrap()
            .token
            .id;
        store.set_mcp_actions(true, "dashboard", now()).unwrap();
        let made = store
            .create_proposal_with(
                NewProposal {
                    token_id: token,
                    agent_name: "AI".into(),
                    title: "Add".into(),
                    reason: "Because".into(),
                    sources: vec![],
                    steps: vec![NewStep {
                        tool: "add_songs_to_propresenter_playlist".into(),
                        args: Map::new(),
                        why: "Because".into(),
                        preview: Preview {
                            summary: "Add".into(),
                            changes: vec![],
                            warnings: vec![],
                            writes_external: true,
                            content_digest: None,
                        },
                    }],
                    routine: None,
                },
                Approval::Setting,
                None,
                now(),
            )
            .ok()
            .unwrap();
        let gate = AgentGate {
            rt: rt.clone(),
            run: made.id.clone(),
        };
        let guard = PlayingGuard(rt.clone(), By::Agent(String::new(), gate.clone()));
        assert_eq!(guard.check(), Ok(()), "before the owner cut it off");
        store.set_mcp_actions(false, "dashboard", now()).unwrap();
        assert_eq!(gate.check(), Err(MCP_STOPPED.to_string()));
        store.set_mcp_actions(true, "dashboard", now()).unwrap();
        assert_eq!(gate.check(), Ok(()));
        store.revoke_all(now()).unwrap();
        assert_eq!(guard.check(), Err(REVOKED_STOPPED.to_string()));
        // Nor is a row it left unopened clicked later.
        let later = PlayingGuard(rt.clone(), By::Unopened(Some(gate)));
        assert_eq!(later.check(), Err(REVOKED_STOPPED.to_string()));
        // A dashboard job (no gate) is untouched by any of this.
        assert_eq!(PlayingGuard(rt, By::Person).check(), Ok(()));
    }

    fn body(value: Value) -> Bytes {
        Bytes::from(value.to_string())
    }

    fn said(
        song: Option<&str>,
        step: Step,
        state: StepState,
        elapsed_ms: u64,
        took_ms: Option<u64>,
    ) -> Event {
        Event {
            song: song.map(str::to_string),
            step,
            state,
            text: String::new(),
            elapsed_ms,
            took_ms,
        }
    }

    /// BUILD-23A: a step lists how long it took and when it began, and `skipped` is a word of its own.
    #[test]
    fn a_step_lists_its_times_and_a_skipped_step_says_skipped() {
        let events = [
            said(None, Step::Load, StepState::Running, 100, None),
            said(None, Step::Load, StepState::Done, 1_350, Some(1_250)),
            said(None, Step::Playlist, StepState::Running, 1_400, None),
            said(None, Step::Playlist, StepState::Skipped, 1_410, Some(10)),
            said(None, Step::ReadBack, StepState::Running, 1_500, None),
        ];
        let refs: Vec<&Event> = events.iter().collect();
        let steps = steps_of(&refs);
        assert_eq!(steps[0]["step"], "load");
        assert_eq!(
            (steps[0]["state"].as_str(), steps[0]["took_ms"].as_u64()),
            (Some("done"), Some(1_250))
        );
        assert_eq!(steps[0]["started_ms"], 100);
        assert_eq!(steps[1]["state"], "skipped");
        // A step still running has no end yet: the time between its first and last word.
        assert_eq!(
            (steps[2]["state"].as_str(), steps[2]["took_ms"].as_u64()),
            (Some("running"), Some(0))
        );
    }

    #[test]
    fn a_preview_body_is_checked_strictly() {
        let good = parse_preview(&body(json!({
            "setlist_song_ids": [3, 1, 2], "playlist_id": "ABC-123", "after_header": " Worship "
        })))
        .map_err(|_| "refused")
        .unwrap();
        assert_eq!(good.selection, Selection::Setlist(vec![3, 1, 2]));
        assert_eq!(good.place, Place::AfterHeader("Worship".into()));
        let end = parse_preview(&body(json!({
            "content_ids": [5000001], "playlist_id": "x", "place": "end"
        })))
        .map_err(|_| "refused")
        .unwrap();
        assert_eq!(end.selection, Selection::Content(vec![5_000_001]));
        assert_eq!(end.place, Place::End);
        let titled = parse_preview(&body(json!({
            "titles": [" Holy Forever ", "Gratitude"], "playlist_id": "x", "place": "end"
        })))
        .map_err(|_| "refused")
        .unwrap();
        assert_eq!(
            titled.selection,
            Selection::Titles(vec!["Holy Forever".into(), "Gratitude".into()])
        );
        let bad = |value: Value| parse_preview(&body(value)).is_err();
        assert!(bad(
            json!({"titles": ["A"], "setlist_song_ids": [1], "playlist_id": "x", "place": "end"})
        ));
        assert!(bad(
            json!({"titles": ["A", "a"], "playlist_id": "x", "place": "end"})
        ));
        assert!(bad(
            json!({"titles": [], "playlist_id": "x", "place": "end"})
        ));
        assert!(bad(json!({"playlist_id": "x", "place": "end"})), "no songs");
        assert!(bad(
            json!({"setlist_song_ids": [1], "content_ids": [2], "playlist_id": "x", "place": "end"})
        ));
        assert!(bad(
            json!({"setlist_song_ids": [], "playlist_id": "x", "place": "end"})
        ));
        assert!(bad(
            json!({"setlist_song_ids": [0], "playlist_id": "x", "place": "end"})
        ));
        assert!(bad(
            json!({"setlist_song_ids": [-1], "playlist_id": "x", "place": "end"})
        ));
        assert!(bad(
            json!({"setlist_song_ids": [1.5], "playlist_id": "x", "place": "end"})
        ));
        assert!(bad(
            json!({"setlist_song_ids": ["1"], "playlist_id": "x", "place": "end"})
        ));
        assert!(bad(
            json!({"setlist_song_ids": vec![1; 61], "playlist_id": "x", "place": "end"})
        ));
        assert!(bad(
            json!({"setlist_song_ids": [1], "playlist_id": "../x", "place": "end"})
        ));
        assert!(
            bad(json!({"setlist_song_ids": [1], "playlist_id": "x"})),
            "no place"
        );
        assert!(bad(
            json!({"setlist_song_ids": [1], "playlist_id": "x", "place": "start"})
        ));
        assert!(bad(
            json!({"setlist_song_ids": [1], "playlist_id": "x", "place": "end", "after_header": "A"})
        ));
        assert!(bad(
            json!({"setlist_song_ids": [1], "playlist_id": "x", "after_header": "A\nB"})
        ));
        assert!(bad(
            json!({"setlist_song_ids": [1], "playlist_id": "x", "after_header": "  "})
        ));
        assert!(bad(
            json!({"setlist_song_ids": [1], "playlist_id": "x", "after_header": "a".repeat(121)})
        ));
        assert!(bad(
            json!({"setlist_song_ids": [1], "playlist_id": "x", "place": "end", "path": "/etc"})
        ));
        assert!(parse_preview(&Bytes::from_static(b"[1]")).is_err());
        // The picks are lenient: what does not fit is left out and never refuses the preview.
        let picks = |sources: Value| {
            parse_preview(&body(json!({
                "setlist_song_ids": [1], "playlist_id": "x", "place": "end", "sources": sources
            })))
            .map_err(|_| "refused")
            .unwrap()
            .sources
        };
        assert_eq!(
            picks(
                json!({"1": "Songs / A.pro", "2": 5, "3": null, "": "Songs / A.pro", "4": "x\ny"})
            ),
            BTreeMap::from([("1".to_string(), "Songs / A.pro".to_string())])
        );
        assert!(picks(json!("Songs / A.pro")).is_empty());
        assert!(picks(json!(["a"])).is_empty());
        assert!(picks(json!({"1": "y".repeat(241)})).is_empty());
        assert!(parse_preview(&Bytes::from(vec![b' '; MAX_BODY + 1])).is_err());
    }

    /// A song that went in but still needs one click in ProPresenter keeps its warning in an AI's answer, and stays `added`.
    #[test]
    fn an_ai_job_answer_carries_a_songs_warning_and_still_calls_it_added() {
        let words = "ProPresenter may refuse to show B until you click it once in the playlist, or restart ProPresenter.";
        let job = json!({
            "state": "done", "events": [],
            "report": {"outcome": "done", "playlist_changed": true, "message": "Done: 2 added"},
            "songs": [
                {"ref_id": "1", "title": "A", "result": {"status": "added", "text": "Added to the playlist."}},
                {"ref_id": "2", "title": "B", "result": {"status": "added", "text": "Added to the playlist.", "warning": words}},
            ],
        });
        let JobPoll::Done(answer) = agent_poll_of(&job) else {
            panic!("a warning is still a success");
        };
        assert_eq!(answer["songs"][0]["status"], "added");
        assert!(answer["songs"][0].get("warning").is_none());
        assert_eq!(answer["songs"][1]["status"], "added");
        assert_eq!(answer["songs"][1]["warning"], words);
    }
}
