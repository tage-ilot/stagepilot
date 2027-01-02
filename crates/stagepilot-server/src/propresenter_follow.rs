//! Following Playback with the song's lyrics in ProPresenter: the part that lives in StagePilot's server. The rules are
//! `stagepilot_propresenter::follow` (the schedule, the preparer that reads ProPresenter's playlists and song files, and the
//! follower that triggers slides); this module gives them a clock, Playback's position, the settings and two tasks.
//!
//! * `propresenter.presenter_follow` in the settings is the master switch (off) and the offset. With it off nothing is ever sent to
//!   ProPresenter. The songs are still read, less often, so that the dashboard's timeline can show the slide changes; nothing is
//!   done with what was read while it was off ([`FollowService::read_while_on`]).
//! * Two tasks of their own, never the timer's or the lights': the FOLLOWER ticks every 100 ms and only reads what the other task
//!   last worked out; the READER (slow: the Playback library, ProPresenter's playlist and song files) works out which plan songs
//!   can be followed and how. A slow ProPresenter delays a slide at most; it can delay no timer.
//! * Playback's position is the Playback plugin's anchor (`stagepilot_playback::anchor`): the last heartbeat, or a transport or
//!   seek event that came after it, taken at the moment it was received and moved on by the time since while the song plays. So
//!   a song that starts playing is seen when Playback's play command is, a seek is followed at once, and no slide waits for the
//!   next heartbeat. A plan song is found by Playback's own number for it (`setlist_song_id`).
//! * Cost: the 100 ms tick and the 500 ms reader never copy the settings or the plan. What they need of the settings (the switch,
//!   the offset, ProPresenter's address) is kept in a small `Config` that is read again only after a save
//!   (`SettingsService::revision`); the plan is read in place.
//! * `GET /api/v1/propresenter-follow/status` and `POST /api/v1/propresenter-follow/try-again`. Neither is part of `/health`:
//!   nothing here changes the header's Ready or Check-system verdict.

use crate::playback_library::effective_settings;
use crate::propresenter_add_songs::{
    coded, parse_object, plain_text, reimport, unopened::Unopened,
};
use crate::runtime::Runtime;
use crate::validation::{ok, Json};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};
use stagepilot_core::config::ProPresenterSettings;
use stagepilot_playback::library::{LibraryPlan, LibrarySong, LibraryState};
use stagepilot_propresenter::follow::binding::BindingStore;
use stagepilot_propresenter::follow::engine::{
    not_shown_words, FollowHandle, FollowState, Follower, Input, PlaybackNow, SongView, Timing,
    NOT_SHOWN_ADVICE, NOT_SHOWN_CODE,
};
use stagepilot_propresenter::follow::key::SongKey;
use stagepilot_propresenter::follow::prepare::{
    template_name, AutoPresenterVerdict, FollowSummary, NotAvailableSong, Preparer, Readiness,
    SongInput, SongStatus,
};
use stagepilot_propresenter::follow::{LyricCue, Section};
use stagepilot_propresenter::link::add_songs::NotReady;
use stagepilot_propresenter::link::api::{HttpApi, ProPresenterApi};
use stagepilot_propresenter::link::status::LinkState;
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

type Rt = Arc<Runtime>;

/// How often the follower looks at Playback's position.
pub const TICK: Duration = Duration::from_millis(100);
/// How often the reader looks whether anything needs working out again.
pub const READ_EVERY: Duration = Duration::from_millis(500);
/// While no song plays, the songs are worked out again at least this often (ProPresenter or Playback may have changed).
pub const READ_AGAIN: Duration = Duration::from_secs(15);
/// The same with the switch off, when only the dashboard's timeline uses it and it has slide changes to show.
pub const READ_AGAIN_OFF: Duration = Duration::from_secs(60);
/// The song that comes next is looked at again this often: the loaded one while nothing plays, the one after it while a song plays. Any
/// song is also looked at once when it starts, by the reader and never in the follower's step: its first slide is not waiting for it, and
/// the answer is there before the first lyric.
pub const READ_NEXT: Duration = Duration::from_secs(5);

/// Playback's song, position and whether it plays: what the follower follows. Tests give their own.
pub type Probe = Arc<dyn Fn() -> Option<(i64, f64, bool)> + Send + Sync>;

const CHECKING: &str = "Auto-Presenter is checking this song.";
const CHECKING_OFF: &str = "Looking up the slide changes.";
const NO_SLIDES_OFF: &str =
    "None to show for this song. Turn on Auto-Presenter to see what it needs.";

/// A song ProPresenter has not opened since StagePilot added it: it answers 403 until somebody clicks the row once.
const NOT_OPENED_CODE: &str = "not_opened";
/// One whose MultiTracks message is not gone.
const NOT_AUTHORIZED_CODE: &str = "not_authorized";
const LICENCE_QUESTION_CODE: &str = "licence_question";
pub(crate) const NOT_READY_CODES: [&str; 3] =
    [NOT_OPENED_CODE, NOT_AUTHORIZED_CODE, LICENCE_QUESTION_CODE];

/// The code, the words and the advice of a song that is followed and cannot be shown yet.
fn not_ready(why: NotReady, title: &str) -> (&'static str, String, Option<String>) {
    match why {
        NotReady::NotOpened => (
            NOT_OPENED_CODE,
            format!("Not available yet: ProPresenter has not opened {title}. Click it once in the ProPresenter playlist"),
            Some(why.words(title)),
        ),
        NotReady::NotAuthorized => (NOT_AUTHORIZED_CODE, why.words(title), None),
        NotReady::LicenceQuestion => (LICENCE_QUESTION_CODE, why.words(title), None),
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// What the reader last worked out.
#[derive(Default)]
struct Snapshot {
    songs: Vec<SongStatus>,
    /// What each of `songs` was judged on, in the same order (so one song can be looked at again without asking Playback).
    inputs: Vec<SongInput>,
    plan_id: Option<String>,
    library_revision: u64,
    /// The song views by Playback's own number for the song.
    views: HashMap<i64, SongView>,
}

impl Snapshot {
    fn new(
        songs: Vec<SongStatus>,
        inputs: Vec<SongInput>,
        plan_id: Option<String>,
        library_revision: u64,
    ) -> Self {
        let views = songs
            .iter()
            .filter_map(|s| {
                Some((
                    s.playback_song_id?,
                    SongView {
                        key: s.key.clone(),
                        title: s.title.clone(),
                        readiness_text: s.readiness.text(),
                        prepared: s.prepared.clone(),
                    },
                ))
            })
            .collect();
        Self {
            songs,
            inputs,
            plan_id,
            library_revision,
            views,
        }
    }
}

impl Snapshot {
    /// This reading, with the schedule `before` had for the song that is under way when only its new cue list cannot be placed
    /// ([`SongStatus::or_as_before`]). Playback's sections must be the same.
    fn keeping(self, before: &Snapshot, under_way: Option<i64>) -> Self {
        let place = |s: &Snapshot| {
            let at = |i: &SongInput| i.playback_song_id == under_way;
            under_way.and_then(|_| s.inputs.iter().position(at))
        };
        let (Some(now), Some(then)) = (place(&self), place(before)) else {
            return self;
        };
        let (a, b) = (&self.inputs[now], &before.inputs[then]);
        if a.key != b.key
            || a.content_id != b.content_id
            || a.sections != b.sections
            || a.original != b.original
        {
            return self;
        }
        let mut songs = self.songs;
        songs[now] = songs[now].clone().or_as_before(&before.songs[then]);
        Snapshot::new(songs, self.inputs, self.plan_id, self.library_revision)
    }
}

#[derive(Default)]
struct Inner {
    snapshot: Arc<Snapshot>,
    /// The switch was on when `snapshot` was read. Only then may a slide be shown from it.
    on: bool,
    /// What the last reading was made for.
    key: String,
    at: Option<Instant>,
    /// When the song that comes next was last looked at.
    next_at: Option<Instant>,
    /// Playback's song, its start and whether it played, at the reader's last look.
    seen: Option<(i64, u64, bool)>,
}

/// What the tick and the reader need of the settings: ProPresenter's section only, read again after a save.
struct Config {
    revision: u64,
    settings: ProPresenterSettings,
    /// What the HTTP client was made for (host, port and timeout).
    api_key: String,
}

pub struct FollowService {
    handle: FollowHandle,
    follower: tokio::sync::Mutex<Follower>,
    inner: Mutex<Inner>,
    preparer: Preparer,
    /// Moves whenever a binding was remembered, so the reader works out the songs again.
    binding_rev: AtomicU64,
    force: AtomicBool,
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    api_cache: Mutex<Option<(String, Arc<dyn ProPresenterApi>)>>,
    probe: Mutex<Option<Probe>>,
    config: Mutex<Option<Arc<Config>>>,
    began: Instant,
}

impl FollowService {
    pub fn new(store: Arc<dyn BindingStore>) -> Self {
        let follower = Follower::new(Timing::default());
        Self {
            handle: follower.handle(),
            follower: tokio::sync::Mutex::new(follower),
            inner: Mutex::new(Inner::default()),
            preparer: Preparer::new(store),
            binding_rev: AtomicU64::new(0),
            force: AtomicBool::new(true),
            tasks: Mutex::new(Vec::new()),
            api_cache: Mutex::new(None),
            probe: Mutex::new(None),
            config: Mutex::new(None),
            began: Instant::now(),
        }
    }

    /// Starts the two tasks (they stop when the runtime is gone, or at `stop`).
    pub fn spawn(self: &Arc<Self>, rt: Weak<Runtime>) {
        let mut tasks = lock(&self.tasks);
        if !tasks.is_empty() {
            return;
        }
        let (service, runtime) = (self.clone(), rt.clone());
        tasks.push(tokio::spawn(async move {
            loop {
                tokio::time::sleep(TICK).await;
                let Some(rt) = runtime.upgrade() else { break };
                service.tick(&rt).await;
            }
        }));
        let service = self.clone();
        tasks.push(tokio::spawn(async move {
            let mut last = None;
            loop {
                tokio::time::sleep(READ_EVERY).await;
                let Some(rt) = rt.upgrade() else { break };
                // Use the existing reader wakeup and dashboard state stream. No network request is made for this check.
                let revisions = (
                    rt.settings_service.revision(),
                    rt.playback_library.plan_revision(),
                    service.handle.not_shown_songs(),
                );
                let data_changed = last.as_ref().map_or_else(
                    || revisions.0 != 0 || revisions.1 != 0,
                    |old| old != &revisions,
                );
                last = Some(revisions);
                if data_changed {
                    crate::song_timeline::invalidate(&rt);
                }
                service.read_if_due(&rt).await;
            }
        }));
    }

    pub fn stop(&self) {
        for task in lock(&self.tasks).drain(..) {
            task.abort();
        }
    }

    /// Playback's song, position and play state, from this instead of the real client (tests).
    #[doc(hidden)]
    pub fn set_probe_for_test(&self, probe: Option<Probe>) {
        *lock(&self.probe) = probe;
    }

    /// Other waits than the product's (tests).
    #[doc(hidden)]
    pub async fn set_timing_for_test(&self, timing: Timing) {
        *self.follower.lock().await = Follower::with_handle(timing, self.handle.clone());
    }

    /// Where each song was remembered to be in ProPresenter.
    pub fn bindings(
        &self,
    ) -> std::collections::BTreeMap<u64, stagepilot_propresenter::follow::binding::Binding> {
        self.preparer.store().all()
    }

    /// What was learned of how Playback counts the songs (`follow::key`).
    pub(crate) fn song_keys(&self) -> Vec<SongKey> {
        self.preparer.store().keys()
    }

    /// Keeps a key and works the songs out again; both are done when this returns.
    pub(crate) async fn learn(&self, rt: &Runtime, key: SongKey) -> Result<(), String> {
        self.preparer.store().learn(key)?;
        self.read_all(rt).await;
        Ok(())
    }

    /// Whether the song with this MultiTracks number was followable at the last look.
    pub(crate) fn follows(&self, content_id: u64) -> bool {
        let snapshot = lock(&self.inner).snapshot.clone();
        let own = |(input, _): &(&SongInput, &SongStatus)| input.content_id == Some(content_id);
        let mut songs = snapshot.inputs.iter().zip(&snapshot.songs).filter(own);
        songs.any(|(_, song)| song.readiness.following().is_some())
    }

    /// Asks the reader to work the songs out again at once.
    pub fn work_out_again(&self) {
        self.force.store(true, Ordering::SeqCst);
    }

    /// `Try again`: clears a pause made by failed triggers.
    pub fn try_again(&self) {
        self.handle.try_again();
    }

    /// Remembers where the songs a job added went (the Presenter Link calls this when it has written the playlist).
    pub async fn remember_after_add(
        &self,
        rt: &Runtime,
        playlist_id: &str,
        files: BTreeSet<String>,
    ) {
        if files.is_empty() {
            return;
        }
        let Some((_, host)) = rt.propresenter_link.connect().await else {
            return;
        };
        let api = self.api_for(rt);
        match self
            .preparer
            .remember_playlist(host.as_ref(), api.as_ref(), playlist_id, &files)
            .await
        {
            Ok(kept) if kept > 0 => {
                self.binding_rev.fetch_add(1, Ordering::SeqCst);
                self.work_out_again();
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(error = %error.words(), "presenter_follow_bindings_not_remembered")
            }
        }
    }

    /// What was read with the switch on: only that may be acted on. What is read while it is off is for the dashboard's timeline.
    fn read_while_on(&self) -> Arc<Snapshot> {
        let inner = lock(&self.inner);
        if inner.on {
            inner.snapshot.clone()
        } else {
            Arc::default()
        }
    }

    /// The settings the follower needs: a copy of ProPresenter's section, made again only after a save.
    fn config(&self, rt: &Runtime) -> Arc<Config> {
        let revision = rt.settings_service.revision();
        if let Some(config) = lock(&self.config)
            .as_ref()
            .filter(|c| c.revision == revision)
        {
            return config.clone();
        }
        // The revision is read first: a save in between only makes the next call read again.
        let settings = rt.settings_service.effective_propresenter_settings();
        let config = Arc::new(Config {
            revision,
            api_key: format!(
                "{}:{}:{}",
                settings.host, settings.port, settings.request_timeout_seconds
            ),
            settings,
        });
        *lock(&self.config) = Some(config.clone());
        config
    }

    fn api_for(&self, rt: &Runtime) -> Arc<dyn ProPresenterApi> {
        if let Some(api) = rt.propresenter_add_songs.api_stand_in() {
            return api;
        }
        let config = self.config(rt);
        let mut cache = lock(&self.api_cache);
        match cache.as_ref() {
            Some((cached, api)) if *cached == config.api_key => api.clone(),
            _ => {
                let api: Arc<dyn ProPresenterApi> = Arc::new(HttpApi::new(&config.settings));
                *cache = Some((config.api_key.clone(), api.clone()));
                api
            }
        }
    }

    /// Where Playback is now, with the song Playback names.
    fn playback_now(&self, rt: &Runtime) -> Option<(i64, PlaybackNow)> {
        if let Some(probe) = lock(&self.probe).clone() {
            return probe()
                .map(|(song, position, playing)| (song, PlaybackNow::new(position, playing)));
        }
        let moment = rt.playback.moment()?;
        Some((
            moment.song_id,
            PlaybackNow {
                position: moment.position,
                playing: moment.playing,
                age_s: moment.age_s,
                starts: moment.starts,
            },
        ))
    }

    /// Playback's number of the song that is being played: it plays, or was stopped somewhere inside it.
    fn song_under_way(&self, rt: &Runtime) -> Option<i64> {
        let (id, now) = self.playback_now(rt)?;
        (now.playing || now.position > 0.0).then_some(id)
    }

    /// One step of the follower.
    async fn tick(&self, rt: &Runtime) {
        let mut follower = self.follower.lock().await;
        let follow = self.config(rt).settings.presenter_follow.clone();
        if !follow.enabled {
            follower.switch_off();
            return;
        }
        let playing = self.playback_now(rt);
        let snapshot = self.read_while_on();
        let song = playing.as_ref().and_then(|(id, _)| snapshot.views.get(id));
        let api = self.api_for(rt);
        let input = Input {
            now: self.began.elapsed().as_secs_f64(),
            enabled: true,
            offset_ms: follow.offset_ms,
            playback: playing.as_ref().map(|(_, now)| *now),
            song,
        };
        // ProPresenter may take seconds to answer: the switch, the song and its start are looked at again right before anything
        // is shown.
        let start = |now: Option<(i64, PlaybackNow)>| now.map(|(id, now)| (id, now.starts));
        let began_for = start(playing);
        let still = || {
            self.config(rt).settings.presenter_follow.enabled
                && start(self.playback_now(rt)) == began_for
        };
        follower.step_while(api.as_ref(), &input, &still).await;
    }

    /// One step of the follower, called by a test.
    #[doc(hidden)]
    pub async fn tick_for_test(&self, rt: &Runtime) {
        self.tick(rt).await;
    }

    /// One look of the reader, called by a test.
    #[doc(hidden)]
    pub async fn read_if_due_for_test(&self, rt: &Runtime) {
        self.read_if_due(rt).await;
    }

    /// The song that comes next is due for its next look now (tests do not wait [`READ_NEXT`]).
    #[doc(hidden)]
    pub fn next_look_is_due_for_test(&self) {
        lock(&self.inner).next_at = None;
    }

    /// What the reader's last pass was made for: the plan, the switch and where ProPresenter is, and the bindings.
    fn reading_key(&self, rt: &Runtime) -> String {
        let settings = &self.config(rt).settings;
        // The plan is read in place: its id and its songs' names, not a copy of the state.
        let (plan_id, songs) = rt.store.with_state(|state| {
            let songs: Vec<String> = state
                .plan
                .as_ref()
                .map(|p| {
                    p.songs
                        .iter()
                        .map(|s| {
                            format!(
                                "{}={}",
                                s.source_song_id.as_deref().unwrap_or(&s.id),
                                s.title
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            (
                state
                    .plan
                    .as_ref()
                    .map(|p| p.id.clone())
                    .unwrap_or_default(),
                songs,
            )
        });
        format!(
            "{}|{}|{}:{}|{}|{}|{}|{}|{}",
            plan_id,
            songs.join(";"),
            settings.host,
            settings.port,
            settings.enabled,
            settings.link.data_folder.as_deref().unwrap_or(""),
            settings
                .link
                .data_folder_bookmark
                .as_deref()
                .map_or(0, str::len),
            self.binding_rev.load(Ordering::SeqCst),
            rt.playback_library.plan_revision(),
        )
    }

    async fn read_if_due(&self, rt: &Runtime) {
        let on = self.config(rt).settings.presenter_follow.enabled;
        let turned = {
            let mut inner = lock(&self.inner);
            let turned = inner.on != on && inner.at.is_some();
            if turned {
                // What was read is forgotten, so that turning it on works the songs out afresh.
                *inner = Inner::default();
                self.force.store(true, Ordering::SeqCst);
            }
            inner.on = on;
            turned
        };
        if turned {
            crate::song_timeline::invalidate(rt);
        }
        // Off, and the Library Link was never set up: there is nothing to show, and nobody is asked.
        if !on
            && !rt.playback_library.is_paired()
            && rt.propresenter_add_songs.plan_stand_in().is_none()
        {
            return;
        }
        let key = self.reading_key(rt);
        let (same, age, found) = {
            let inner = lock(&self.inner);
            let found = inner.snapshot.songs.iter().any(|s| s.prepared.is_some());
            (inner.key == key, inner.at.map(|at| at.elapsed()), found)
        };
        let forced = self.force.swap(false, Ordering::SeqCst);
        let playback = self.playback_now(rt);
        let song_playing = playback.is_some_and(|(_, now)| now.playing);
        let again = if found && !on {
            READ_AGAIN_OFF
        } else {
            READ_AGAIN
        };
        let due = forced || !same || age.is_none_or(|age| age >= again && !song_playing);
        if !due {
            if let Some(index) = on.then(|| self.song_to_look_at(playback)).flatten() {
                self.read_one(rt, index).await;
            }
            return;
        }
        self.read_all(rt).await;
    }

    /// Works all songs out now.
    async fn read_all(&self, rt: &Runtime) {
        let key = self.reading_key(rt);
        let snapshot = self.read(rt).await;
        let mut inner = lock(&self.inner);
        let snapshot = snapshot.keeping(&inner.snapshot, self.song_under_way(rt));
        let changed = inner.snapshot.plan_id != snapshot.plan_id
            || inner.snapshot.songs != snapshot.songs
            || inner.snapshot.library_revision != snapshot.library_revision;
        inner.snapshot = Arc::new(snapshot);
        inner.key = key;
        inner.at = Some(Instant::now());
        inner.next_at = inner.at;
        drop(inner);
        if changed {
            crate::song_timeline::invalidate(rt);
        }
    }

    /// The song whose file is worth another look now (its place in the snapshot): the one that has just started (or goes on after a
    /// pause), else the one that comes next, every [`READ_NEXT`].
    fn song_to_look_at(&self, playback: Option<(i64, PlaybackNow)>) -> Option<usize> {
        let mut inner = lock(&self.inner);
        let now = playback.map(|(id, now)| (id, now.starts, now.playing));
        let before = std::mem::replace(&mut inner.seen, now);
        let (id, _, playing) = now?;
        let songs = &inner.snapshot.inputs;
        let current = songs.iter().position(|s| s.playback_song_id == Some(id));
        if playing && before != now {
            return current;
        }
        if inner.next_at.is_some_and(|at| at.elapsed() < READ_NEXT) {
            return None;
        }
        let index = if playing {
            let after = current? + 1;
            after
                + songs[after..]
                    .iter()
                    .position(|s| s.playback_song_id.is_some())?
        } else {
            current?
        };
        inner.next_at = Some(Instant::now());
        Some(index)
    }

    /// Looks at one song's file and what ProPresenter has open of it again, with what Playback said about the song at the last full pass.
    /// When ProPresenter cannot be asked now, what was known stays.
    async fn read_one(&self, rt: &Runtime, index: usize) {
        let snapshot = lock(&self.inner).snapshot.clone();
        let Some(input) = snapshot.inputs.get(index) else {
            return;
        };
        if !self.config(rt).settings.enabled {
            return;
        }
        let Some((_, host)) = rt.propresenter_link.connect().await else {
            return;
        };
        let api = self.api_for(rt);
        let input = std::slice::from_ref(input);
        let mut judged = self
            .preparer
            .prepare(host.as_ref(), api.as_ref(), input, true)
            .await;
        let Some(status) = judged.pop() else {
            return;
        };
        if matches!(
            status.readiness,
            Readiness::LinkNotReady | Readiness::NoActivePlaylist
        ) {
            return;
        }
        let mut songs = snapshot.songs.clone();
        songs[index] = if status.playback_song_id == self.song_under_way(rt) {
            status.or_as_before(&songs[index])
        } else {
            status
        };
        let changed = songs != snapshot.songs;
        let next = Snapshot::new(
            songs,
            snapshot.inputs.clone(),
            snapshot.plan_id.clone(),
            snapshot.library_revision,
        );
        let mut inner = lock(&self.inner);
        // Switched off, or read afresh, in the meantime: this look is out of date.
        if !Arc::ptr_eq(&inner.snapshot, &snapshot) {
            return;
        }
        inner.snapshot = Arc::new(next);
        drop(inner);
        if changed {
            crate::song_timeline::invalidate(rt);
        }
    }

    /// Works out every plan song: its Playback data, where it is in ProPresenter and whether it can be followed.
    async fn read(&self, rt: &Runtime) -> Snapshot {
        let config = self.config(rt);
        let settings = &config.settings;
        // Only the plan is copied (it is what the Playback library is asked about), not the whole state.
        let plan = rt.store.with_state(|state| state.plan.clone());
        let library = match rt.propresenter_add_songs.plan_stand_in() {
            Some(plan) => plan,
            None => {
                rt.playback_library
                    .plan(&effective_settings(rt), plan.as_ref(), false)
                    .await
            }
        };
        let library_revision = rt.playback_library.plan_revision();
        let inputs = song_inputs(&library, plan.as_ref());
        let statuses = if library.state != LibraryState::Ready || !library.enabled {
            Preparer::unavailable(&inputs, Readiness::LibraryNotReady)
        } else if !settings.enabled {
            Preparer::unavailable(&inputs, Readiness::LinkNotReady)
        } else {
            let link = rt.propresenter_link.status(false).await;
            match (link.state == LinkState::Ready).then(|| rt.propresenter_link.connect()) {
                Some(connecting) => match connecting.await {
                    Some((_, host)) => {
                        let api = self.api_for(rt);
                        self.preparer
                            .prepare(host.as_ref(), api.as_ref(), &inputs, true)
                            .await
                    }
                    None => Preparer::unavailable(&inputs, Readiness::LinkNotReady),
                },
                None => Preparer::unavailable(&inputs, Readiness::LinkNotReady),
            }
        };
        Snapshot::new(statuses, inputs, plan.map(|plan| plan.id), library_revision)
    }

    /// The exact plan the follower consumes, not a fresh interpretation of the raw lyric cues. Only this one song leaves
    /// the snapshot. The settings, snapshot and follower status are each read separately. With the switch off a song without slide
    /// changes is no problem anyone has to solve, so it gets plain words instead of the reason.
    pub(crate) fn timeline_steps(
        &self,
        rt: &Runtime,
        plan_id: &str,
        song_key: &str,
        paired_id: Option<i64>,
    ) -> Result<(Arc<stagepilot_propresenter::follow::prepare::Prepared>, i32), String> {
        let config = self.config(rt);
        let follow = &config.settings.presenter_follow;
        let on = follow.enabled;
        let snapshot = lock(&self.inner).snapshot.clone();
        let Some(song) = snapshot
            .songs
            .iter()
            .find(|s| s.key == song_key && s.playback_song_id == paired_id)
            .filter(|_| {
                snapshot.plan_id.as_deref() == Some(plan_id)
                    && snapshot.library_revision == rt.playback_library.plan_revision()
            })
        else {
            return Err(if on { CHECKING } else { CHECKING_OFF }.into());
        };
        if on
            && self
                .handle
                .not_shown_songs()
                .iter()
                .any(|(key, _)| key == song_key)
        {
            return Err(not_shown_words(&song.title));
        }
        song.prepared
            .clone()
            .map(|prepared| (prepared, follow.offset_ms))
            .ok_or_else(|| {
                if on {
                    song.readiness.text()
                } else {
                    NO_SLIDES_OFF.into()
                }
            })
    }

    pub(crate) fn current_status(&self) -> stagepilot_propresenter::follow::engine::FollowStatus {
        self.handle.status()
    }

    /// The status the window shows.
    pub fn status_json(&self, rt: &Runtime) -> Value {
        let follow = self.config(rt).settings.presenter_follow.clone();
        let mut status = self.current_status();
        let (mut songs, mut summary) = if follow.enabled {
            let snapshot = lock(&self.inner).snapshot.clone();
            let (mut songs, summary) =
                status_songs(snapshot.songs.iter().enumerate().map(|(i, song)| {
                    let input = snapshot.inputs.get(i);
                    (song, input.and_then(|i| i.lyric_cue_type_id))
                }));
            for (i, song) in songs.iter_mut().enumerate() {
                let service = &rt.propresenter_add_songs;
                let said = service.reimport_status(&snapshot.songs[i], snapshot.inputs.get(i));
                song["reimport"] = serde_json::to_value(said).unwrap_or(Value::Null);
            }
            (songs, summary)
        } else {
            // Off: nothing is read, so the songs are the plan's own, all saying so.
            rt.store.with_state(|state| {
                let songs: Vec<_> = state
                    .plan
                    .iter()
                    .flat_map(|plan| &plan.songs)
                    .map(|s| SongStatus {
                        key: s.source_song_id.clone().unwrap_or_else(|| s.id.clone()),
                        title: s.title.clone(),
                        playback_song_id: None,
                        readiness: Readiness::SwitchOff,
                        prepared: None,
                        not_authorised: false,
                        judged: None,
                        worth_importing: Vec::new(),
                    })
                    .collect();
                status_songs(songs.iter().map(|song| (song, None)))
            })
        };
        if follow.enabled {
            let not_shown = self.handle.not_shown_songs();
            let snapshot = lock(&self.inner).snapshot.clone();
            let waiting: Vec<NotReadySong> =
                not_ready_songs(&snapshot.songs, &rt.unopened_rows.all())
                    .into_iter()
                    // A trigger that was refused says the same of a copy that is not open.
                    .filter(|song| {
                        song.why != NotReady::NotOpened
                            || !not_shown.iter().any(|(key, _)| *key == song.key)
                    })
                    .collect();
            say_which_songs_would_not_show(&mut songs, &mut summary, &not_shown);
            say_which_songs_are_not_ready(&mut songs, &mut summary, &waiting);
            // The line of the song that is loaded says "Following ..." in the same words.
            let loaded = status.song_key.as_ref();
            if let Some(song) = waiting.iter().find(|song| Some(&song.key) == loaded) {
                if matches!(status.state, FollowState::Following | FollowState::Ready) {
                    status.message = not_ready(song.why, &song.title).1;
                }
            }
        }
        json!({
            "enabled": follow.enabled,
            "offset_ms": follow.offset_ms,
            "lyric_lines": rt.lyric_lines.status(rt),
            "state": serde_json::to_value(status.state).unwrap_or(Value::Null),
            "message": status.message,
            "song": status.song_key.as_ref().map(|key| json!({"key": key, "title": status.song_title})),
            "section": status.section,
            "slide": status.slide,
            "hold_reason": status.hold_reason,
            "can_try_again": status.state == FollowState::Paused,
            "songs": songs,
            "summary": summary,
            // The last triggers, oldest first: how late each was against its cue, how long ProPresenter took to answer and when the
            // status poll first saw the slide (milliseconds). For the rig.
            "recent_triggers": self.handle.recent_triggers(),
        })
    }
}

/// Each song with Playback's Lyrics Bus choice for it, when that is known.
fn status_songs<'a>(
    statuses: impl Iterator<Item = (&'a SongStatus, Option<i64>)>,
) -> (Vec<Value>, FollowSummary) {
    let mut summary = FollowSummary::default();
    let songs = statuses
        .map(|(song, choice)| {
            let verdict =
                AutoPresenterVerdict::knowing(&song.readiness, song.lines_per_slide(), choice);
            let json = song_json(song, &verdict);
            summary.total += 1;
            if verdict.works {
                summary.followable += 1;
            } else {
                summary.not_available.push(NotAvailableSong {
                    key: song.key.clone(),
                    title: song.title.clone(),
                    code: verdict.code,
                    text: verdict.text,
                    advice: verdict.advice,
                });
            }
            json
        })
        .collect();
    (songs, summary)
}

/// A followed song whose copy is one of the rows an import left ([`Unopened`]).
struct NotReadySong {
    key: String,
    title: String,
    why: NotReady,
}

fn not_ready_songs(songs: &[SongStatus], rows: &[Unopened]) -> Vec<NotReadySong> {
    songs
        .iter()
        .filter_map(|song| {
            let binding = &song.prepared.as_ref()?.binding;
            let row = rows.iter().find(|row| {
                row.uuid.eq_ignore_ascii_case(&binding.presentation_uuid)
                    && binding.file.strip_suffix(".pro") == Some(row.file.as_str())
            })?;
            Some(NotReadySong {
                key: song.key.clone(),
                title: song.title.clone(),
                why: row.why,
            })
        })
        .collect()
}

/// Such a song would be followed and cannot be shown: it says so, with what helps. No other song changes.
fn say_which_songs_are_not_ready(
    songs: &mut [Value],
    summary: &mut FollowSummary,
    waiting: &[NotReadySong],
) {
    for song in waiting {
        let (code, text, advice) = not_ready(song.why, &song.title);
        say_instead(
            songs,
            summary,
            (&song.key, &song.title),
            code,
            &text,
            advice.as_deref(),
        );
    }
}

/// A song whose item trigger still answered 403 after every try says so in its own chip: the code `not_shown`, the words that name the
/// song, and what to do. The song is then not one the follower can show, so the summary counts it as not available.
fn say_which_songs_would_not_show(
    songs: &mut [Value],
    summary: &mut FollowSummary,
    not_shown: &[(String, String)],
) {
    for (key, title) in not_shown {
        say_instead(
            songs,
            summary,
            (key, title),
            NOT_SHOWN_CODE,
            &not_shown_words(title),
            Some(NOT_SHOWN_ADVICE),
        );
    }
}

/// Puts these words in the place of the song's verdict, and counts the song as not available.
fn say_instead(
    songs: &mut [Value],
    summary: &mut FollowSummary,
    (key, title): (&str, &str),
    code: &str,
    text: &str,
    advice: Option<&str>,
) {
    if let Some(song) = songs.iter_mut().find(|s| s["key"].as_str() == Some(key)) {
        if song["following"] == "cues" {
            let said = NotAvailableSong {
                key: key.to_string(),
                title: title.to_string(),
                code: code.to_string(),
                text: text.to_string(),
                advice: advice.map(str::to_string),
            };
            // Counted once, also when something else was said of it just before.
            match summary.not_available.iter_mut().find(|s| s.key == key) {
                Some(earlier) => *earlier = said,
                None => {
                    summary.followable = summary.followable.saturating_sub(1);
                    summary.not_available.push(said);
                }
            }
        }
        song["code"] = json!(code);
        song["text"] = json!(text);
        song["advice"] = json!(advice);
    }
}

fn song_json(song: &SongStatus, verdict: &AutoPresenterVerdict) -> Value {
    json!({
        "key": song.key,
        "title": song.title,
        "following": song.readiness.following(),
        "code": verdict.code,
        "text": verdict.text,
        "advice": verdict.advice,
        // ProPresenter answers 403 for the file: MultiTracks has not authorised it. A warning chip, never a reason not to follow.
        "not_authorised": song.not_authorised,
        // The usual lines of text per slide in the song's file, and the Playback Lyrics Bus template that fits it (1, 2 or 4).
        "lines_per_slide": song.lines_per_slide(),
        "template": template_name(song.lines_per_slide()),
        // Playback's own lines per slide as its cues say (1, 2 or 4), or null while it has none or they do not say.
        "playback_lines": song.playback_lines(),
        "extra_slides": song.prepared.as_ref().is_some_and(|p| p.schedule.alignment.is_some()),
    })
}

/// The Playback library's plan as the songs to judge. A plan song Playback has no (certain) match for is not in Playback.
fn song_inputs(
    library: &LibraryPlan,
    plan: Option<&stagepilot_core::state::ServicePlan>,
) -> Vec<SongInput> {
    if library.songs.is_empty() {
        // The library has nothing (not asked, not ready): the plan's own songs, so the status still lists them.
        return plan
            .map(|plan| {
                plan.songs
                    .iter()
                    .map(|s| SongInput {
                        lyric_cue_type_id: None,
                        key: s.source_song_id.clone().unwrap_or_else(|| s.id.clone()),
                        title: s.title.clone(),
                        playback_song_id: None,
                        content_id: None,
                        sections: Vec::new(),
                        original: Vec::new(),
                        cues: Vec::new(),
                    })
                    .collect()
            })
            .unwrap_or_default();
    }
    library
        .songs
        .iter()
        .map(|song| library_song_input(song.key.clone(), song.title.clone(), song.library.as_ref()))
        .collect()
}

/// Load the timing data once the Library Link has paired the song; the import preview uses the same loader.
pub(crate) fn library_song_input(
    key: String,
    title: String,
    own: Option<&LibrarySong>,
) -> SongInput {
    SongInput {
        lyric_cue_type_id: own.and_then(|l| l.lyric_cue_type_id),
        key,
        title,
        playback_song_id: own.and_then(|l| l.setlist_song_id),
        content_id: own.and_then(|l| l.content_id),
        sections: own
            .map(|l| {
                l.sections
                    .iter()
                    .map(|s| Section {
                        name: s.name.clone(),
                        start: s.start,
                        end: s.end,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        original: own
            .map(|l| l.sections.iter().map(|s| s.original).collect())
            .unwrap_or_default(),
        cues: own
            .map(|l| {
                l.lyric_cues
                    .iter()
                    .map(|c| LyricCue {
                        time_s: c.time_s,
                        slide: c.slide,
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

// ---- the routes -----------------------------------------------------------------------------------------------------------

async fn status(State(rt): State<Rt>) -> Json {
    ok(rt.propresenter_follow.status_json(&rt))
}

async fn try_again(State(rt): State<Rt>) -> Json {
    rt.propresenter_follow.try_again();
    ok(rt.propresenter_follow.status_json(&rt))
}

/// `POST /api/v1/propresenter-follow/reimport` `{song: "<key>"}`: **Reimport song** for a song of the status that offers it. Answers with the
/// status, in which the song says how it goes.
async fn reimport_song(State(rt): State<Rt>, body: Bytes) -> Json {
    let key = parse_object(&body, &["song"]).and_then(|map| {
        let song = map.get("song").unwrap_or(&Value::Null);
        plain_text(song, "song", 200)
    });
    let key = match key {
        Ok(key) => key,
        Err(error) => return error,
    };
    let follow = &rt.propresenter_follow;
    let snapshot = follow.read_while_on();
    let found = snapshot.songs.iter().zip(&snapshot.inputs);
    let Some((status, input)) = found.into_iter().find(|(song, _)| song.key == key) else {
        return coded(
            404,
            "unknown_song",
            "That song is not in the plan now. Look at the list again.",
        );
    };
    match reimport::start(&rt, status, input).await {
        Ok(()) => Json(StatusCode::ACCEPTED, follow.status_json(&rt)),
        Err(error) => error,
    }
}

pub fn routes() -> Router<Rt> {
    Router::new()
        .route("/api/v1/propresenter-follow/status", get(status))
        .route("/api/v1/propresenter-follow/try-again", post(try_again))
        .route("/api/v1/propresenter-follow/reimport", post(reimport_song))
        .route(
            "/api/v1/propresenter-follow/check-lyrics",
            post(crate::lyric_lines::check_now),
        )
}

#[cfg(test)]
mod not_shown_tests {
    use super::*;

    #[test]
    fn a_song_that_would_not_show_says_so_in_its_chip_and_the_others_keep_theirs() {
        let mut songs = vec![
            json!({"key": "a", "title": "Oh My Soul", "code": "cues", "text": "Following by cues", "advice": null, "following": "cues"}),
            json!({"key": "b", "title": "Second Song", "code": "no_cues", "text": "Not available: Playback has no lyric cues for this song", "advice": null, "following": null}),
        ];
        // Merged with the no-bars change: the summary counts the song that would not show as not available (2 songs, 1 of them followable).
        let mut summary = FollowSummary {
            followable: 1,
            total: 2,
            not_available: vec![],
        };
        say_which_songs_would_not_show(
            &mut songs,
            &mut summary,
            &[("a".into(), "Oh My Soul".into())],
        );
        assert_eq!((summary.followable, summary.total), (0, 2));
        assert_eq!(summary.not_available.len(), 1);
        assert_eq!(summary.not_available[0].code, "not_shown");
        assert_eq!(summary.not_available[0].title, "Oh My Soul");
        assert_eq!(songs[0]["code"], "not_shown");
        assert_eq!(
            songs[0]["text"],
            "ProPresenter would not show Oh My Soul (it answered 403)"
        );
        assert_eq!(
            songs[0]["advice"],
            "In ProPresenter click the song once in the playlist, or restart ProPresenter, then press Try again."
        );
        // How it is followed is not changed; the other song is untouched.
        assert_eq!(songs[0]["following"], "cues");
        assert_eq!(songs[1]["code"], "no_cues");
        assert_eq!(
            songs[1]["text"],
            "Not available: Playback has no lyric cues for this song"
        );
        // A key the list does not hold changes nothing.
        let before = summary.not_available.len();
        say_which_songs_would_not_show(&mut songs, &mut summary, &[("gone".into(), "Gone".into())]);
        assert_eq!(songs[1]["code"], "no_cues");
        assert_eq!(summary.not_available.len(), before);
    }
}
