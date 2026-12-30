//! Event-driven service plan navigation and state projection: port of
//! `services/state_service.py`. Message strings and event order match the Python service.

use crate::bus::{EventBus, Subscription};
use crate::events::{
    empty_event, new_event, ActionName, EventPayload, EventType, StagePilotEvent, TimerPayload,
};
use crate::state::*;
use crate::store::StateStore;
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionOutcome {
    pub accepted: bool,
    pub message: String,
}

impl ActionOutcome {
    pub fn ok(message: impl Into<String>) -> Self {
        Self {
            accepted: true,
            message: message.into(),
        }
    }
    pub fn rejected(message: impl Into<String>) -> Self {
        Self {
            accepted: false,
            message: message.into(),
        }
    }
}

/// Leave the playing song as it is (Python `_KEEP`).
#[derive(Clone, Copy)]
enum Playing {
    Keep,
    Set(Option<usize>),
}

/// Where Playback's song clock stood when the heartbeat that triggered the current action was
/// received. The action uses it so the countdown matches Playback instead of starting late.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SongClock {
    pub position_seconds: f64,
    pub observed_at: DateTime<Utc>,
}

/// Where Playback's song stands right now: what the timer is brought back in line with when ProPresenter comes back after it
/// left the timer in an error (BUILD-22C). Playback is only read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaybackNow {
    pub playing: bool,
    pub position_seconds: f64,
}

/// Reads Playback's song state (`None`: Playback is not in use, not connected or has no song).
pub type PlaybackProbe = Arc<dyn Fn() -> Option<PlaybackNow> + Send + Sync>;

/// Reads the saved choice whether a countdown goes on past zero when its song ends.
pub type KeepCounting = Arc<dyn Fn() -> bool + Send + Sync>;

/// The source of what the Playback API asks for. Only its stops can mean that a song has ended by itself.
const PLAYBACK_SOURCE: &str = "playback_api";
const COUNTS_ON: &str = "The song has ended; the countdown goes on until the next one starts.";

/// A heartbeat older than this is not trusted to back-date a countdown (clock jump, stall).
const MAX_CLOCK_AGE_MS: i64 = 10_000;

struct Inner {
    song_clock: Mutex<Option<SongClock>>,
    playback_probe: Mutex<Option<PlaybackProbe>>,
    keep_counting: Mutex<Option<KeepCounting>>,
    bus: EventBus,
    store: StateStore,
    recent_event_limit: usize,
    recent_error_limit: usize,
    subscriptions: Mutex<Vec<Subscription>>,
    pending_start_index: Mutex<usize>,
    action_lock: tokio::sync::Mutex<()>,
    action_results: Mutex<HashMap<Uuid, ActionOutcome>>,
    /// The song (its id in the plan) a waiting Start next means, for the callers that say it.
    meant_songs: Mutex<HashMap<Uuid, String>>,
    active: AtomicBool,
    /// Newest `connection.changed` entry in `recent_events` per (source, connected?) so a new
    /// one replaces it instead of flooding the list.
    connection_entries: Mutex<HashMap<(String, bool), Uuid>>,
}

#[derive(Clone)]
pub struct StateService {
    inner: Arc<Inner>,
}

fn keep_last<T>(items: &mut Vec<T>, limit: usize) {
    if items.len() > limit {
        let excess = items.len() - limit;
        items.drain(..excess);
    }
}

impl StateService {
    pub fn new(
        bus: EventBus,
        store: StateStore,
        recent_event_limit: usize,
        recent_error_limit: usize,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                song_clock: Mutex::new(None),
                playback_probe: Mutex::new(None),
                keep_counting: Mutex::new(None),
                bus,
                store,
                recent_event_limit,
                recent_error_limit,
                subscriptions: Mutex::new(Vec::new()),
                pending_start_index: Mutex::new(0),
                action_lock: tokio::sync::Mutex::new(()),
                action_results: Mutex::new(HashMap::new()),
                meant_songs: Mutex::new(HashMap::new()),
                active: AtomicBool::new(false),
                connection_entries: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Tell the next start/resume/seek where Playback's song clock was when its heartbeat was
    /// received. The caller clears it again when the action is done.
    pub fn set_song_clock(&self, clock: Option<SongClock>) {
        *self
            .inner
            .song_clock
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = clock;
    }

    /// Tells the service where to read Playback's song state when ProPresenter comes back (see `recover_timer_after_reconnect`).
    pub fn set_playback_probe(&self, probe: Option<PlaybackProbe>) {
        *self
            .inner
            .playback_probe
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = probe;
    }

    /// Tells the service where to read whether a countdown goes on past zero when Playback stops (`None`: it stops with the song).
    pub fn set_keep_counting(&self, wanted: Option<KeepCounting>) {
        *self
            .inner
            .keep_counting
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = wanted;
    }

    /// Playback stopped. When the countdown has already passed zero and is to go on until the next one, the song is over and nothing
    /// is stopped; the lights and everything that waits for the end of a song are told. Any other stop is a stop.
    async fn let_run_past_the_end(&self, source: &str) -> bool {
        let wanted = self
            .inner
            .keep_counting
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if source != PLAYBACK_SOURCE || !wanted.is_some_and(|read| read()) {
            return false;
        }
        let timer = self.inner.store.snapshot().timer;
        if timer.past_zero(Utc::now()) && !timer.song_over {
            self.inner.store.mutate(|s| s.timer.song_over = true);
            self.inner
                .bus
                .publish(empty_event(EventType::TimerSongOver, source))
                .await;
            return true;
        }
        timer.song_over
    }

    /// The pending Playback clock, if it is plausible (not in the future, not stale).
    fn song_clock(&self, now: DateTime<Utc>) -> Option<SongClock> {
        let clock = (*self
            .inner
            .song_clock
            .lock()
            .unwrap_or_else(|p| p.into_inner()))?;
        let age = (now - clock.observed_at).num_milliseconds();
        (clock.position_seconds.is_finite() && (0..=MAX_CLOCK_AGE_MS).contains(&age))
            .then_some(clock)
    }

    fn pending(&self) -> usize {
        *self
            .inner
            .pending_start_index
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    fn set_pending(&self, value: usize) {
        *self
            .inner
            .pending_start_index
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = value;
    }

    pub fn start(&self) {
        type Method = fn(
            StateService,
            Arc<StagePilotEvent>,
        ) -> futures_util::future::BoxFuture<'static, Result<(), String>>;
        macro_rules! h {
            ($m:ident) => {{
                let f: Method = |svc, event| Box::pin(async move { svc.$m(&event).await });
                f
            }};
        }
        let handlers: Vec<(Option<EventType>, Method)> = vec![
            (Some(EventType::ActionRequested), h!(handle_action)),
            (
                Some(EventType::ServiceLoadChanged),
                h!(handle_service_load_changed),
            ),
            (Some(EventType::ServiceLoaded), h!(handle_service_loaded)),
            (Some(EventType::TimerStarted), h!(handle_timer_started)),
            (Some(EventType::TimerStopped), h!(handle_timer_stopped)),
            (Some(EventType::TimerFailed), h!(handle_timer_failed)),
            (
                Some(EventType::ConnectionChanged),
                h!(handle_connection_changed),
            ),
            (
                Some(EventType::PluginStatusChanged),
                h!(handle_plugin_status),
            ),
            (Some(EventType::PluginFailed), h!(handle_plugin_status)),
            (
                Some(EventType::ApplicationStarted),
                h!(handle_application_lifecycle),
            ),
            (
                Some(EventType::ApplicationStopping),
                h!(handle_application_lifecycle),
            ),
        ];
        // Recent events are recorded synchronously, in publication order, by a bus tap (the
        // Python wildcard subscriber ran as a separate task and could reorder nested events).
        self.inner.active.store(true, Ordering::SeqCst);
        let svc = self.clone();
        self.inner.bus.add_tap(move |event| {
            if svc.inner.active.load(Ordering::SeqCst) {
                svc.record_event(event);
            }
        });
        let mut subs = self
            .inner
            .subscriptions
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        for (event_type, method) in handlers {
            let svc = self.clone();
            subs.push(
                self.inner
                    .bus
                    .subscribe(event_type, move |event| method(svc.clone(), event)),
            );
        }
    }

    pub fn stop(&self) {
        self.inner.active.store(false, Ordering::SeqCst);
        let mut subs = self
            .inner
            .subscriptions
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        for sub in subs.drain(..) {
            self.inner.bus.unsubscribe(&sub);
        }
    }

    /// Forget the loaded service (Services source switched live).
    pub async fn clear_service(&self) {
        let _guard = self.inner.action_lock.lock().await;
        self.set_pending(0);
        self.inner.store.mutate(|s| {
            s.plan = None;
            s.current_song = None;
            s.next_song = None;
            s.current_song_index = None;
            s.playing_song = None;
            s.playing_song_index = None;
            s.up_next_song = None;
            s.service_load = ServiceLoadState::default();
            s.timer = TimerState::default();
            s.last_successful_plan_reload_at = None;
            s.last_action = None;
            s.selection = None;
            s.upcoming = None;
        });
    }

    /// Forget the countdown (Presentation output switched live).
    pub fn clear_timer(&self) {
        self.inner.store.mutate(|s| s.timer = TimerState::default());
    }

    pub async fn dispatch(&self, action: ActionName, source: &str) -> ActionOutcome {
        self.dispatch_request(action, source, Uuid::new_v4()).await
    }

    /// Start next for the song the person saw as Up next (`song_id`, its id in the plan). Two people can press for the same song:
    /// the second press then finds it started and changes nothing, instead of starting the song after it.
    pub async fn dispatch_start_of(&self, song_id: &str, source: &str) -> ActionOutcome {
        let request_id = Uuid::new_v4();
        let meant = &self.inner.meant_songs;
        meant
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(request_id, song_id.to_string());
        let outcome = self
            .dispatch_request(ActionName::StartNext, source, request_id)
            .await;
        meant
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&request_id);
        outcome
    }

    async fn dispatch_request(
        &self,
        action: ActionName,
        source: &str,
        request_id: Uuid,
    ) -> ActionOutcome {
        let report = self
            .inner
            .bus
            .publish(new_event(
                EventType::ActionRequested,
                source,
                EventPayload::Action { action, request_id },
            ))
            .await;
        let outcome = self
            .inner
            .action_results
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&request_id);
        if let Some(outcome) = outcome {
            return outcome;
        }
        if !report.failures.is_empty() {
            return ActionOutcome::rejected("The action handler failed; see recent errors.");
        }
        ActionOutcome::rejected("No service is available to handle this action.")
    }

    /// Start an exact one-based song position without changing manual-control semantics.
    pub async fn dispatch_song_position(&self, position: i64, source: &str) -> ActionOutcome {
        let _guard = self.inner.action_lock.lock().await;
        self.start_song_position(position, source).await
    }

    pub async fn resume_timer_at(&self, position_seconds: f64, source: &str) -> ActionOutcome {
        let _guard = self.inner.action_lock.lock().await;
        self.apply_position(position_seconds, source, true).await
    }

    pub async fn seek_timer(&self, position_seconds: f64, source: &str) -> ActionOutcome {
        let _guard = self.inner.action_lock.lock().await;
        self.apply_position(position_seconds, source, false).await
    }

    /// Stop the timer, freezing remaining time from an explicit position.
    pub async fn stop_timer_at(&self, position_seconds: f64, source: &str) -> ActionOutcome {
        let _guard = self.inner.action_lock.lock().await;
        let position = match clean_position(position_seconds) {
            Ok(p) => p,
            Err(message) => return ActionOutcome::rejected(message),
        };
        if self.let_run_past_the_end(source).await {
            return ActionOutcome::ok(COUNTS_ON);
        }
        let state = self.inner.store.snapshot();
        let song = match state.current_song {
            Some(song) if song.duration_seconds.unwrap_or(0) > 0 => song,
            _ => return self.stop_timer().await,
        };
        let remaining = remaining(song.duration_seconds.unwrap_or(0), position);
        self.inner.store.mutate(|s| {
            s.timer = TimerState {
                status: TimerStatus::Stopped,
                duration_seconds: s.timer.duration_seconds,
                position_seconds: Some(position),
                remaining_seconds: Some(remaining),
                ..Default::default()
            };
            s.last_action = Some(ActionName::StopTimer.as_str().into());
        });
        self.inner
            .bus
            .publish(new_event(
                EventType::TimerStopRequested,
                source,
                EventPayload::Timer(TimerPayload {
                    duration_seconds: remaining,
                    song: Some(song),
                    position_seconds: Some(position),
                    remaining_seconds: Some(remaining),
                    ..Default::default()
                }),
            ))
            .await;
        ActionOutcome::ok("Timer stop requested.")
    }

    async fn apply_position(
        &self,
        position_seconds: f64,
        source: &str,
        resume: bool,
    ) -> ActionOutcome {
        let position = match clean_position(position_seconds) {
            Ok(p) => p,
            Err(message) => return ActionOutcome::rejected(message),
        };
        let state = self.inner.store.snapshot();
        let Some(song) = state.current_song.clone() else {
            return ActionOutcome::rejected("No current song.");
        };
        let duration = song.duration_seconds.unwrap_or(0);
        if duration == 0 {
            return ActionOutcome::rejected(format!(
                "Cannot time \"{}\": scheduled duration is missing or zero.",
                song.title
            ));
        }
        if state.timer.status == TimerStatus::Error {
            return ActionOutcome::rejected("The timer is in an error state.");
        }
        // A countdown that only runs on after its song is not carried over: Playback stands still.
        let was_running = state.timer.song_runs();
        let remaining = remaining(duration, position);
        let running = remaining > 0 && (resume || was_running);
        // The song was at `position` when the heartbeat arrived, not now: count from then.
        let wall = Utc::now();
        let now = self
            .song_clock(wall)
            .filter(|c| (c.position_seconds - position).abs() < 1e-6)
            .map_or(wall, |c| c.observed_at);
        self.inner.store.mutate(|s| {
            s.timer = if running {
                TimerState {
                    status: TimerStatus::Running,
                    duration_seconds: Some(remaining),
                    started_at: Some(now),
                    position_seconds: Some(position),
                    ..Default::default()
                }
            } else {
                TimerState {
                    status: TimerStatus::Stopped,
                    duration_seconds: s.timer.duration_seconds,
                    position_seconds: Some(position),
                    remaining_seconds: Some(remaining),
                    ..Default::default()
                }
            };
        });
        let payload = TimerPayload {
            duration_seconds: remaining,
            song: Some(song.clone()),
            started_at: running.then_some(now),
            position_seconds: Some(position),
            remaining_seconds: Some(remaining),
            running,
            ..Default::default()
        };
        let event_type = if resume {
            EventType::TimerResumed
        } else {
            EventType::TimerSeeked
        };
        self.inner
            .bus
            .publish(new_event(
                event_type,
                source,
                EventPayload::Timer(payload.clone()),
            ))
            .await;
        if resume && !running {
            // Nothing left to count: leave every consumer stopped.
            self.inner
                .bus
                .publish(new_event(
                    EventType::TimerStopRequested,
                    source,
                    EventPayload::Timer(payload),
                ))
                .await;
        }
        let verb = if resume { "Resumed" } else { "Seeked" };
        ActionOutcome::ok(format!("{verb} \"{}\" at {position:.1}s.", song.title))
    }

    async fn handle_action(&self, event: &StagePilotEvent) -> Result<(), String> {
        let EventPayload::Action { action, request_id } = &event.payload else {
            return Ok(());
        };
        let _guard = self.inner.action_lock.lock().await;
        let outcome = if event.source == "planning_center_lengths"
            && *action == ActionName::ReloadPlan
            && self.inner.store.snapshot().timer.song_runs()
        {
            ActionOutcome::rejected("Reload the plan when the timer is idle.")
        } else {
            match action {
                ActionName::StartNext => {
                    let meant = self
                        .inner
                        .meant_songs
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .remove(request_id);
                    self.start_next(meant.as_deref()).await
                }
                ActionName::RestartCurrent => self.restart_current().await,
                ActionName::Previous => self.previous().await,
                ActionName::Next => self.next().await,
                ActionName::StopTimer if self.let_run_past_the_end(&event.source).await => {
                    ActionOutcome::ok(COUNTS_ON)
                }
                ActionName::StopTimer => self.stop_timer().await,
                ActionName::ReloadPlan => self.reload_plan().await,
                ActionName::ResetPosition => self.reset_position().await,
            }
        };
        self.inner
            .action_results
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(*request_id, outcome);
        Ok(())
    }

    /// Starts the song that is up next. `meant` is the song the caller saw there (`None`: a caller that does not say).
    async fn start_next(&self, meant: Option<&str>) -> ActionOutcome {
        let state = self.inner.store.snapshot();
        let songs = state
            .plan
            .as_ref()
            .map(|p| p.songs.clone())
            .unwrap_or_default();
        if songs.is_empty() {
            return ActionOutcome::rejected("No songs are loaded.");
        }
        let target = self.pending();
        let up_next = songs.get(target);
        if let Some(meant) = meant.filter(|id| up_next.is_none_or(|song| song.id != *id)) {
            // Up next is another song by now: nothing is started that the person did not see.
            return match (&state.playing_song, up_next) {
                (Some(playing), _) if playing.id == meant => {
                    ActionOutcome::ok(format!("\"{}\" has already started.", playing.title))
                }
                (_, Some(song)) => ActionOutcome::rejected(format!(
                    "Up next is now \"{}\". Press Start next again to play it.",
                    song.title
                )),
                (_, None) => ActionOutcome::rejected("Already at the final song."),
            };
        }
        if target >= songs.len() {
            return ActionOutcome::rejected("Already at the final song.");
        }
        let song = songs[target].clone();
        self.select_song(target, ActionName::StartNext).await;
        if song.duration_seconds.unwrap_or(0) == 0 {
            self.set_pending(target);
            self.set_labels(Playing::Keep);
            let message = format!(
                "Cannot start \"{}\": scheduled duration is missing or zero.",
                song.title
            );
            self.set_timer_error(&message, None);
            return ActionOutcome::rejected(message);
        }
        self.set_pending(target + 1);
        self.set_labels(Playing::Set(Some(target)));
        let clock = self.song_clock(Utc::now());
        self.inner
            .bus
            .publish(new_event(
                EventType::SongStarted,
                "state_service",
                EventPayload::Song {
                    song: song.clone(),
                    index: target,
                    position_seconds: clock.map(|c| c.position_seconds),
                    observed_at: clock.map(|c| c.observed_at),
                },
            ))
            .await;
        ActionOutcome::ok(format!("Started \"{}\".", song.title))
    }

    async fn start_song_position(&self, position: i64, source: &str) -> ActionOutcome {
        let state = self.inner.store.snapshot();
        let songs = state
            .plan
            .as_ref()
            .map(|p| p.songs.clone())
            .unwrap_or_default();
        if songs.is_empty() {
            return ActionOutcome::rejected("No songs are loaded.");
        }
        if position < 1 || position as usize > songs.len() {
            return ActionOutcome::rejected(format!(
                "Song velocity {position} does not match a loaded song (1-{}).",
                songs.len()
            ));
        }
        let target = position as usize - 1;
        let song = songs[target].clone();
        self.select_song(target, ActionName::StartNext).await;
        if song.duration_seconds.unwrap_or(0) == 0 {
            self.set_pending(target);
            self.set_labels(Playing::Keep);
            let message = format!(
                "Cannot start \"{}\": scheduled duration is missing or zero.",
                song.title
            );
            self.set_timer_error(&message, None);
            return ActionOutcome::rejected(message);
        }
        self.set_pending(target + 1);
        self.set_labels(Playing::Set(Some(target)));
        let clock = self.song_clock(Utc::now());
        self.inner
            .bus
            .publish(new_event(
                EventType::SongStarted,
                source,
                EventPayload::Song {
                    song: song.clone(),
                    index: target,
                    position_seconds: clock.map(|c| c.position_seconds),
                    observed_at: clock.map(|c| c.observed_at),
                },
            ))
            .await;
        ActionOutcome::ok(format!("Started song {position}, \"{}\".", song.title))
    }

    /// Put Up next back where it was (zero-based plan index; `None` is past the last song).
    /// Used when a provisional Playback song binding is released before it really played: it
    /// changes nothing but the Up next pointer and its label.
    pub fn restore_up_next(&self, index: Option<usize>) -> ActionOutcome {
        let len = self
            .inner
            .store
            .snapshot()
            .plan
            .map_or(0, |p| p.songs.len());
        if len == 0 {
            return ActionOutcome::rejected("No songs are loaded.");
        }
        let target = index.unwrap_or(len).min(len);
        self.set_pending(target);
        self.set_labels(Playing::Keep);
        ActionOutcome::ok("Up next restored.")
    }

    async fn restart_current(&self) -> ActionOutcome {
        let state = self.inner.store.snapshot();
        let (Some(song), Some(index)) = (state.current_song, state.current_song_index) else {
            return ActionOutcome::rejected("No current song to restart.");
        };
        if song.duration_seconds.unwrap_or(0) == 0 {
            let message = format!(
                "Cannot restart \"{}\": duration is missing or zero.",
                song.title
            );
            self.set_timer_error(&message, None);
            return ActionOutcome::rejected(message);
        }
        self.set_last_action(ActionName::RestartCurrent);
        self.set_labels(Playing::Set(Some(index)));
        let clock = self.song_clock(Utc::now());
        self.inner
            .bus
            .publish(new_event(
                EventType::SongRestarted,
                "state_service",
                EventPayload::Song {
                    song: song.clone(),
                    index,
                    position_seconds: clock.map(|c| c.position_seconds),
                    observed_at: clock.map(|c| c.observed_at),
                },
            ))
            .await;
        ActionOutcome::ok(format!("Restarted \"{}\".", song.title))
    }

    fn up_next_message(title: &str) -> String {
        format!("\"{title}\" is up next. Press Start next to play it.")
    }

    async fn previous(&self) -> ActionOutcome {
        let state = self.inner.store.snapshot();
        let Some(plan) = state.plan.as_ref().filter(|p| !p.songs.is_empty()) else {
            return ActionOutcome::rejected("No songs are loaded.");
        };
        let Some(current) = state.current_song_index.filter(|i| *i != 0) else {
            return ActionOutcome::rejected("Already at the first song.");
        };
        let target = current - 1;
        self.set_pending(target);
        self.select_song(target, ActionName::Previous).await;
        self.set_labels(Playing::Keep); // the playing song is untouched; only Up next moves
        ActionOutcome::ok(Self::up_next_message(&plan.songs[target].title))
    }

    async fn next(&self) -> ActionOutcome {
        let state = self.inner.store.snapshot();
        let Some(plan) = state.plan.as_ref().filter(|p| !p.songs.is_empty()) else {
            return ActionOutcome::rejected("No songs are loaded.");
        };
        let target = state.current_song_index.map_or(0, |i| i + 1);
        if target >= plan.songs.len() {
            return ActionOutcome::rejected("Already at the final song.");
        }
        self.set_pending(target);
        self.select_song(target, ActionName::Next).await;
        self.set_labels(Playing::Keep);
        ActionOutcome::ok(Self::up_next_message(&plan.songs[target].title))
    }

    async fn stop_timer(&self) -> ActionOutcome {
        self.set_last_action(ActionName::StopTimer);
        self.inner
            .bus
            .publish(empty_event(EventType::TimerStopRequested, "state_service"))
            .await;
        ActionOutcome::ok("Timer stop requested.")
    }

    async fn reload_plan(&self) -> ActionOutcome {
        self.set_last_action(ActionName::ReloadPlan);
        self.inner
            .bus
            .publish(empty_event(
                EventType::ServiceReloadRequested,
                "state_service",
            ))
            .await;
        ActionOutcome::ok("Service plan reload requested.")
    }

    async fn reset_position(&self) -> ActionOutcome {
        self.set_pending(0);
        self.inner
            .bus
            .publish(empty_event(EventType::TimerResetRequested, "state_service"))
            .await;
        self.inner.store.mutate(|s| {
            s.current_song = None;
            s.current_song_index = None;
            s.next_song = s.plan.as_ref().and_then(|p| p.songs.first().cloned());
            s.timer = TimerState {
                status: TimerStatus::Stopped,
                ..Default::default()
            };
            s.last_action = Some(ActionName::ResetPosition.as_str().into());
        });
        self.set_labels(Playing::Set(None));
        ActionOutcome::ok("Service position and timer reset.")
    }

    /// Derive the on-screen labels: the song really playing and the song Start next will play.
    fn set_labels(&self, playing: Playing) {
        let pending = self.pending();
        self.inner.store.mutate(|s| {
            let songs: Vec<Song> = s.plan.as_ref().map(|p| p.songs.clone()).unwrap_or_default();
            let mut index = match playing {
                Playing::Keep => s.playing_song_index,
                Playing::Set(i) => i,
            };
            if index.is_some_and(|i| i >= songs.len()) {
                index = None;
            }
            s.playing_song_index = index;
            s.playing_song = index.map(|i| songs[i].clone());
            s.up_next_song = songs.get(pending).cloned();
        });
    }

    async fn select_song(&self, index: usize, action: ActionName) {
        let snapshot = self.inner.store.mutate(|s| {
            let Some(plan) = s.plan.as_ref() else {
                return;
            };
            let Some(song) = plan.songs.get(index).cloned() else {
                return;
            };
            let next = plan.songs.get(index + 1).cloned();
            if s.timer.status == TimerStatus::Stopped && Some(index) != s.current_song_index {
                // A frozen remaining time belongs to the previous song.
                s.timer = TimerState {
                    status: TimerStatus::Stopped,
                    ..Default::default()
                };
            }
            s.current_song_index = Some(index);
            s.current_song = Some(song);
            s.next_song = next;
            s.last_action = Some(action.as_str().into());
        });
        if let Some(song) = snapshot.current_song {
            self.inner
                .bus
                .publish(new_event(
                    EventType::SongSelected,
                    "state_service",
                    EventPayload::Song {
                        song,
                        index,
                        position_seconds: None,
                        observed_at: None,
                    },
                ))
                .await;
        }
    }

    async fn handle_service_loaded(&self, event: &StagePilotEvent) -> Result<(), String> {
        let EventPayload::Service { plan: incoming } = &event.payload else {
            return Ok(());
        };
        let previous = self.inner.store.snapshot();
        // Only a reload of the SAME plan keeps the cursor; another service (the operator picked
        // one) starts at its first song, whatever songs the two plans share.
        let same_plan = previous.plan.as_ref().is_some_and(|p| p.id == incoming.id);
        let preserved = safe_match(
            previous.plan.as_ref().filter(|_| same_plan),
            previous.current_song_index,
            incoming,
        );
        let playing = safe_match(
            previous.plan.as_ref().filter(|_| same_plan),
            previous.playing_song_index,
            incoming,
        );
        // Start next keeps playing the same song across a reload: follow the pending target by
        // id (never by position), falling back to "after the cursor" when it cannot be found.
        let pending_now = self.pending();
        let old_len = previous.plan.as_ref().map_or(0, |p| p.songs.len());
        let pending_match = if same_plan && pending_now < old_len {
            safe_match(previous.plan.as_ref(), Some(pending_now), incoming)
        } else {
            None // past the final song: nothing to follow
        };
        match (preserved, pending_match) {
            (None, _) => self.set_pending(0),
            (Some(_), Some(p)) => self.set_pending(p),
            (Some(i), None) => self.set_pending(i + 1),
        }
        let incoming = incoming.clone();
        self.inner.store.mutate(|s| {
            s.last_successful_plan_reload_at = Some(Utc::now());
            match preserved {
                None => {
                    s.current_song = None;
                    s.current_song_index = None;
                    s.next_song = incoming.songs.first().cloned();
                }
                Some(i) => {
                    s.current_song_index = Some(i);
                    s.current_song = incoming.songs.get(i).cloned();
                    s.next_song = incoming.songs.get(i + 1).cloned();
                }
            }
            s.plan = Some(incoming);
        });
        self.set_labels(Playing::Set(playing));
        Ok(())
    }

    async fn handle_service_load_changed(&self, event: &StagePilotEvent) -> Result<(), String> {
        let EventPayload::ServiceLoad {
            status,
            target_date,
            candidates,
            skipped_items,
            message,
            is_stale,
        } = &event.payload
        else {
            return Ok(());
        };
        let before = self.inner.store.snapshot();
        let date_rollover = match (&before.plan, target_date) {
            (Some(plan), Some(target)) => plan.date != *target,
            _ => false,
        };
        if date_rollover && before.timer.status == TimerStatus::Running {
            self.inner
                .bus
                .publish(empty_event(EventType::TimerStopRequested, "state_service"))
                .await;
        }
        let load = ServiceLoadState {
            status: *status,
            target_date: *target_date,
            candidates: candidates.clone(),
            skipped_items: skipped_items.clone(),
            message: message.clone(),
            is_stale: *is_stale,
            last_attempt_at: Some(event.timestamp),
        };
        let invalidated_type = *status == ServiceLoadStatus::NotFound && !*is_stale;
        let mut reset_pending = false;
        self.inner.store.mutate(|s| {
            let plan_invalid = s.plan.is_some()
                && (matches!((&s.plan, target_date), (Some(p), Some(t)) if p.date != *t)
                    || invalidated_type);
            if plan_invalid {
                s.plan = None;
                s.current_song = None;
                s.next_song = None;
                s.current_song_index = None;
                s.playing_song = None;
                s.playing_song_index = None;
                s.up_next_song = None;
                s.timer = TimerState {
                    status: TimerStatus::Stopped,
                    ..Default::default()
                };
                reset_pending = true;
            }
            s.service_load = load;
        });
        if reset_pending {
            self.set_pending(0);
        }
        Ok(())
    }

    async fn handle_timer_started(&self, event: &StagePilotEvent) -> Result<(), String> {
        let EventPayload::Timer(payload) = &event.payload else {
            return Ok(());
        };
        self.inner.store.mutate(|s| {
            s.timer = TimerState {
                status: TimerStatus::Running,
                duration_seconds: Some(payload.duration_seconds),
                started_at: Some(payload.started_at.unwrap_or(event.timestamp)),
                position_seconds: Some(payload.position_seconds.unwrap_or(0.0)),
                ..Default::default()
            };
        });
        Ok(())
    }

    async fn handle_timer_stopped(&self, event: &StagePilotEvent) -> Result<(), String> {
        let payload = match &event.payload {
            EventPayload::Timer(p) => Some(p),
            _ => None,
        };
        self.inner.store.mutate(|s| {
            let previous = s.timer.clone();
            let mut position = payload.and_then(|p| p.position_seconds);
            let mut remaining = payload.and_then(|p| p.remaining_seconds);
            if position.is_none() && remaining.is_none() {
                if previous.status == TimerStatus::Running && previous.started_at.is_some() {
                    // Freeze where the countdown stood when it was stopped.
                    let started: DateTime<Utc> = previous.started_at.unwrap_or(event.timestamp);
                    let elapsed =
                        ((event.timestamp - started).num_milliseconds() as f64 / 1000.0).max(0.0);
                    let total = previous.duration_seconds.unwrap_or(0);
                    remaining = Some(((total as f64 - elapsed).round().max(0.0)) as u32);
                    position =
                        Some(previous.position_seconds.unwrap_or(0.0) + elapsed.min(total as f64));
                } else if previous.status == TimerStatus::Stopped {
                    // Already frozen (stop_timer_at, or a repeated stop): keep it.
                    position = previous.position_seconds;
                    remaining = previous.remaining_seconds;
                }
            }
            s.timer = TimerState {
                status: TimerStatus::Stopped,
                duration_seconds: previous.duration_seconds,
                position_seconds: position,
                remaining_seconds: remaining,
                ..Default::default()
            };
        });
        Ok(())
    }

    async fn handle_timer_failed(&self, event: &StagePilotEvent) -> Result<(), String> {
        let EventPayload::Timer(payload) = &event.payload else {
            return Ok(());
        };
        let message = payload
            .message
            .clone()
            .unwrap_or_else(|| "Timer operation failed.".to_string());
        self.set_timer_error(&message, Some(event.id));
        Ok(())
    }

    fn set_timer_error(&self, message: &str, event_id: Option<Uuid>) {
        let limit = self.inner.recent_error_limit;
        self.inner.store.mutate(|s| {
            s.timer = TimerState {
                status: TimerStatus::Error,
                last_error: Some(message.to_string()),
                ..Default::default()
            };
            s.recent_errors.push(ErrorSummary {
                timestamp: Utc::now(),
                component: "timer".into(),
                message: message.to_string(),
                event_id,
            });
            keep_last(&mut s.recent_errors, limit);
        });
    }

    async fn handle_connection_changed(&self, event: &StagePilotEvent) -> Result<(), String> {
        let EventPayload::Connection {
            integration,
            status,
            detail,
        } = &event.payload
        else {
            return Ok(());
        };
        // Simulation can exercise domain behaviour, but it is never evidence of a verified
        // external connection.
        if event.source == "demo" {
            return Ok(());
        }
        let limit = self.inner.recent_error_limit;
        let mut previous = *status;
        self.inner.store.mutate(|s| {
            let slot = match integration {
                crate::events::Integration::PlanningCenter => &mut s.planning_center_status,
                crate::events::Integration::Midi => &mut s.midi_status,
                crate::events::Integration::Propresenter => &mut s.propresenter_status,
                crate::events::Integration::Lights => &mut s.lights_status,
            };
            previous = std::mem::replace(slot, *status);
            if *status == ConnectionStatus::Error {
                if let Some(detail) = detail.as_ref().filter(|d| !d.is_empty()) {
                    s.recent_errors.push(ErrorSummary {
                        timestamp: Utc::now(),
                        component: integration.as_str().into(),
                        message: detail.clone(),
                        event_id: Some(event.id),
                    });
                    keep_last(&mut s.recent_errors, limit);
                }
            }
        });
        // One INFO line per real change (m1): OSC, MIDI input/output, ProPresenter, Lightkey and
        // Playback all report through this event, tagged with the plugin that sent it.
        if previous != *status {
            tracing::info!(
                integration = integration.as_str(),
                source = %event.source,
                status = ?status,
                "integration_connection"
            );
        }
        // ProPresenter is back and a timer was left in `error` while it was away (a stop or a start it could not answer):
        // bring the timer in line, in its own task (it publishes events and the bus handler must return).
        if matches!(integration, crate::events::Integration::Propresenter)
            && *status == ConnectionStatus::Connected
            && previous != ConnectionStatus::Connected
            && self.inner.store.snapshot().timer.status == TimerStatus::Error
        {
            let svc = self.clone();
            tokio::spawn(async move { svc.recover_timer_after_reconnect().await });
        }
        Ok(())
    }

    /// ProPresenter reconnected while the timer is in `error` (BUILD-22C, rig: after a ProPresenter stall the timer stayed in
    /// `error` until the person pressed Stop, though everything else was connected again). If the song is still playing in
    /// Playback the timer is resumed at Playback's position; if nothing is playing it becomes `stopped` (and every consumer is
    /// asked to stop, so a ProPresenter clock that kept running is stopped too). One INFO line says which.
    async fn recover_timer_after_reconnect(&self) {
        let _guard = self.inner.action_lock.lock().await;
        if self.inner.store.snapshot().timer.status != TimerStatus::Error {
            return;
        }
        let probe = self
            .inner
            .playback_probe
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let playing = probe.and_then(|read| read()).filter(|now| {
            now.playing && now.position_seconds.is_finite() && now.position_seconds >= 0.0
        });
        if let Some(now) = playing {
            // The error is cleared first: a timer in `error` refuses to be resumed.
            self.inner.store.mutate(|s| {
                s.timer = TimerState {
                    status: TimerStatus::Stopped,
                    ..Default::default()
                };
            });
            let outcome = self
                .apply_position(now.position_seconds, "propresenter_reconnect", true)
                .await;
            if outcome.accepted && self.inner.store.snapshot().timer.status == TimerStatus::Running
            {
                tracing::info!(
                    position_seconds = now.position_seconds,
                    "timer_recovered: ProPresenter is back and Playback is still playing, so the timer was resumed at Playback's position"
                );
                return;
            }
        }
        self.inner.store.mutate(|s| {
            s.timer = TimerState {
                status: TimerStatus::Stopped,
                ..Default::default()
            };
        });
        self.inner
            .bus
            .publish(empty_event(
                EventType::TimerStopRequested,
                "propresenter_reconnect",
            ))
            .await;
        tracing::info!(
            "timer_recovered: ProPresenter is back and nothing is playing in Playback, so the timer was set to stopped"
        );
    }

    async fn handle_plugin_status(&self, event: &StagePilotEvent) -> Result<(), String> {
        let EventPayload::Plugin {
            name,
            version,
            status,
            error,
        } = &event.payload
        else {
            return Ok(());
        };
        let limit = self.inner.recent_error_limit;
        self.inner.store.mutate(|s| {
            s.plugins.insert(
                name.clone(),
                PluginHealth {
                    name: name.clone(),
                    version: version.clone(),
                    status: *status,
                    last_error: error.clone(),
                    last_activity_at: Some(event.timestamp),
                },
            );
            if event.event_type == EventType::PluginFailed {
                // A plugin that reports its own connection error right before the manager
                // reports the failed start would otherwise be listed twice (m16).
                let repeats_last = |s: &ApplicationState, error: &str| {
                    s.recent_errors
                        .last()
                        .is_some_and(|last| last.component == *name && last.message == error)
                };
                if let Some(error) = error
                    .as_ref()
                    .filter(|e| !e.is_empty() && !repeats_last(s, e))
                {
                    s.recent_errors.push(ErrorSummary {
                        timestamp: Utc::now(),
                        component: name.clone(),
                        message: error.clone(),
                        event_id: Some(event.id),
                    });
                    keep_last(&mut s.recent_errors, limit);
                }
            }
        });
        Ok(())
    }

    async fn handle_application_lifecycle(&self, event: &StagePilotEvent) -> Result<(), String> {
        let status = if event.event_type == EventType::ApplicationStarted {
            ApplicationStatus::Running
        } else {
            ApplicationStatus::Stopping
        };
        self.inner.store.mutate(|s| s.application_status = status);
        Ok(())
    }

    fn set_last_action(&self, action: ActionName) {
        self.inner
            .store
            .mutate(|s| s.last_action = Some(action.as_str().into()));
    }

    fn record_event(&self, event: &StagePilotEvent) {
        let limit = self.inner.recent_event_limit;
        // A connection event replaces the previous one of the same source and kind (connected
        // vs not connected), so periodic status checks never push real events out of the list
        // while the last time the source was properly connected stays visible.
        let replaces = match (&event.event_type, &event.payload) {
            (EventType::ConnectionChanged, EventPayload::Connection { status, .. }) => {
                let key = (event.source.clone(), *status == ConnectionStatus::Connected);
                let previous = self
                    .inner
                    .connection_entries
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(key, event.id);
                Some(previous)
            }
            _ => None,
        };
        let previous = replaces.flatten();
        self.inner.store.mutate(|s| {
            if let Some(previous) = previous {
                s.recent_events.retain(|e| e.id != previous);
            }
            s.recent_events.push(EventSummary {
                id: event.id,
                event_type: event.event_type.as_str(),
                timestamp: event.timestamp,
                source: event.source.clone(),
            });
            keep_last(&mut s.recent_events, limit);
        });
    }
}

fn clean_position(position_seconds: f64) -> Result<f64, String> {
    if !position_seconds.is_finite() {
        return Err("Position must be a finite number of seconds.".to_string());
    }
    Ok(position_seconds.max(0.0))
}

/// Python `max(0, round(duration - position))`; `round` there is banker's rounding.
fn remaining(duration: u32, position: f64) -> u32 {
    let value = duration as f64 - position;
    if value <= 0.0 {
        return 0;
    }
    round_half_even(value) as u32
}

fn round_half_even(value: f64) -> f64 {
    let floor = value.floor();
    let diff = value - floor;
    if (diff - 0.5).abs() < f64::EPSILON {
        if floor % 2.0 == 0.0 {
            floor
        } else {
            floor + 1.0
        }
    } else {
        value.round()
    }
}

/// Find the song at `previous_index` of the previous plan in the incoming plan: by unique id,
/// else by unique title.
fn safe_match(
    previous_plan: Option<&ServicePlan>,
    previous_index: Option<usize>,
    incoming: &ServicePlan,
) -> Option<usize> {
    let (plan, index) = (previous_plan?, previous_index?);
    let previous_song = plan.songs.get(index)?;
    let id_matches: Vec<usize> = incoming
        .songs
        .iter()
        .enumerate()
        .filter(|(_, s)| s.id == previous_song.id)
        .map(|(i, _)| i)
        .collect();
    if id_matches.len() == 1 {
        return Some(id_matches[0]);
    }
    let old_title_count = plan
        .songs
        .iter()
        .filter(|s| s.title == previous_song.title)
        .count();
    let title_matches: Vec<usize> = incoming
        .songs
        .iter()
        .enumerate()
        .filter(|(_, s)| s.title == previous_song.title)
        .map(|(i, _)| i)
        .collect();
    if old_title_count == 1 && title_matches.len() == 1 {
        return Some(title_matches[0]);
    }
    None
}
