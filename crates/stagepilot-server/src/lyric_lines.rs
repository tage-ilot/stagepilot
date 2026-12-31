//! Keeps the open Playback setlist on the saved Lyrics Bus choice. Reads and writes are independent of ProPresenter imports.
//! A pass never uses a cached/different setlist to choose the screen's target: the helper checks the live row and the card title again.

use crate::playback_library::{base_url, effective_settings};
use crate::propresenter_add_songs::wanted;
use crate::propresenter_template::{change, Change};
use crate::runtime::Runtime;
use crate::validation::{http_error, ok, Json};
use axum::extract::State;
use chrono::{DateTime, Duration as Span, NaiveTime, TimeZone, Utc};
use serde::Serialize;
use stagepilot_core::config::PresenterFollowSettings;
use stagepilot_core::state::{ApplicationState, ServiceLoadStatus, TimerStatus};
use stagepilot_playback::library::LibrarySong;
use stagepilot_propresenter::link::add_songs::{template_id, SONG_CONTENT_TYPES, USER_CUES};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(30);
const HELD: usize = 512;
const STOPPED_AT_ANOTHER: &str = "This check stopped at another song. Press Check now when ready.";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Automatic,
    Manual,
    Import,
    LegacyImport,
    /// Live mode (AG-38): the waits of Check now (30 s stopped, 60 s nobody at the computer), the service window of the automatic check.
    Live,
}

/// What a check Live mode asked for came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LiveLines {
    /// No choice is saved: nothing is asked of Playback.
    NoChoice,
    Done,
    /// Not now; the reason goes away by itself.
    Waiting(String),
    /// A person has to look.
    Stopped(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowState {
    Set,
    Waiting(&'static str),
    /// Tried a few minutes ago; the words say how long to wait.
    Recent(&'static str),
    NotOffered,
    OwnCues,
    UnknownSong,
    UnknownChoice,
    OldHelper,
    UpdateHelper,
    Failed(&'static str),
}

impl RowState {
    fn code(self) -> &'static str {
        match self {
            Self::Set => "set",
            Self::Waiting(_) | Self::Recent(_) => "waiting",
            Self::NotOffered => "not_offered",
            Self::OwnCues => "own_cues",
            Self::OldHelper | Self::UpdateHelper => "update_helper",
            Self::UnknownSong | Self::UnknownChoice | Self::Failed(_) => "failed",
        }
    }

    pub(crate) fn words(self, lines: u8) -> &'static str {
        match self {
            Self::Set => match lines {
                1 => "Set to 1 line.",
                2 => "Set to 2 lines.",
                _ => "Set to 4 lines.",
            },
            Self::Waiting(why) | Self::Recent(why) | Self::Failed(why) => why,
            Self::NotOffered => "MultiTracks doesn’t offer this template for the song.",
            Self::OwnCues => "Has its own User Cues. Left alone.",
            Self::UnknownSong => "Playback didn’t give this song an ID. Left alone.",
            Self::UnknownChoice => "Couldn’t identify the Lyrics Bus choice. Left alone.",
            Self::OldHelper => "Update Library Link (older than 0.6.0) to set lyric templates.",
            Self::UpdateHelper => {
                "Update Library Link to 0.7.0 to change an existing ProPresenter template."
            }
        }
    }
}

#[derive(Clone, Serialize)]
pub(crate) struct Row {
    pub id: u32,
    pub title: String,
    pub state: &'static str,
    pub text: &'static str,
}

#[derive(Serialize)]
pub(crate) struct Status {
    pub lines: u8,
    pub legacy_import_only: bool,
    pub running: bool,
    pub message: &'static str,
    pub songs: Vec<Row>,
}

type Scope = (String, i64, u8);

#[derive(Default)]
struct Inner {
    scope: Option<Scope>,
    rows: Vec<Row>,
    message: &'static str,
    // Kept across setlists in this run, bounded. A different helper or choice is a different question, and Check now asks again.
    not_offered: VecDeque<(String, u64, u8)>,
    // A failure stops the pass for this setlist and choice. Only a deliberate Check now clears it.
    failed: Option<(u32, &'static str)>,
}

#[derive(Default)]
pub(crate) struct LyricLines {
    inner: Mutex<Inner>,
    stopping: AtomicBool,
    pub(crate) flight: Arc<tokio::sync::Mutex<()>>,
}

pub(crate) fn choice(rt: &Runtime) -> PresenterFollowSettings {
    rt.settings_service
        .with_persistent(|s| s.propresenter.presenter_follow.clone())
}

impl LyricLines {
    pub(crate) fn stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }
    pub(crate) fn set_stopping(&self, stopping: bool) {
        self.stopping.store(stopping, Ordering::SeqCst);
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn status(&self, rt: &Runtime) -> Status {
        let saved = choice(rt);
        let lines = saved.lyric_lines().unwrap_or(0);
        // The settings are read before this lock is taken: nothing waits for another lock while it holds this one.
        let address = base_url(&effective_settings(rt).address);
        let running = self.flight.try_lock().is_err();
        let inner = self.inner();
        let visible = lines != 0
            && inner
                .scope
                .as_ref()
                .is_some_and(|(base, _, n)| lines == *n && address.as_ref() == Some(base));
        Status {
            lines,
            legacy_import_only: saved.legacy_template_change(),
            running,
            message: if lines == 0 {
                ""
            } else if visible || inner.scope.is_none() {
                if inner.message.is_empty() {
                    "Waiting to read Playback’s loaded setlist."
                } else {
                    inner.message
                }
            } else {
                "Waiting to check with the saved choice."
            },
            songs: if visible {
                inner.rows.clone()
            } else {
                Vec::new()
            },
        }
    }

    pub(crate) fn was_not_offered(&self, base: &str, content: Option<u64>, lines: u8) -> bool {
        content.is_some_and(|id| {
            self.inner()
                .not_offered
                .iter()
                .any(|(b, c, l)| b == base && *c == id && *l == lines)
        })
    }

    pub(crate) fn remember_not_offered(&self, base: &str, content: Option<u64>, lines: u8) {
        if let Some(id) = content {
            let mut inner = self.inner();
            inner.not_offered.push_back((base.into(), id, lines));
            if inner.not_offered.len() > HELD {
                inner.not_offered.pop_front();
            }
        }
    }

    fn row(&self, song: &LibrarySong, state: RowState, lines: u8) {
        let mut inner = self.inner();
        let row = Row {
            id: song.position,
            title: song.title.clone(),
            state: state.code(),
            text: state.words(lines),
        };
        match inner.rows.iter_mut().find(|r| r.id == song.position) {
            Some(old) => *old = row,
            None => {
                inner.rows.push(row);
                inner.rows.sort_by_key(|r| r.id); // the setlist's order, also when an earlier pass left rows
            }
        }
    }

    async fn pass(&self, rt: &Runtime, lines: u8, mode: Mode) {
        let settings = effective_settings(rt);
        let Some(base) = base_url(&settings.address) else {
            self.no_list("Connect the Library Link on the Playback computer.");
            return;
        };
        let open = if matches!(mode, Mode::Manual | Mode::Live) {
            rt.playback_library.open_setlist_fresh(&settings).await
        } else {
            rt.playback_library.open_setlist(&settings).await
        };
        let Some((id, setlist)) = open
            .setlist
            .filter(|_| open.in_use && open.current)
            .and_then(|list| Some((list.id?, list)))
        else {
            self.no_list("Waiting for the Library Link to read Playback’s loaded setlist.");
            return;
        };
        let scope = (base.clone(), id, lines);
        let songs: Vec<_> = setlist
            .songs
            .into_iter()
            .filter(|song| {
                song.content_type_id
                    .is_some_and(|t| SONG_CONTENT_TYPES.contains(&t))
            })
            .collect();
        let mut failed = {
            let mut inner = self.inner();
            if inner.scope.as_ref() != Some(&scope) {
                inner.rows.clear();
                inner.failed = None;
                inner.scope = Some(scope);
            }
            if mode == Mode::Manual {
                // A person asks again: MultiTracks may have made the cues since.
                inner.failed = None;
                inner.not_offered.retain(|(b, id, _)| {
                    *b != base || !songs.iter().any(|s| s.content_id == Some(*id))
                });
            }
            let failed = inner.failed;
            // Keep completed rows while the same song and choice still match. Everything else is judged anew below.
            inner.rows.retain(|r| {
                songs.iter().any(|s| {
                    s.position == r.id
                        && s.title == r.title
                        && (r.state == "set" && s.lyric_cue_type_id == template_id(lines)
                            || failed.is_some_and(|(id, _)| id == r.id))
                })
            });
            inner.message = "Checking Playback’s loaded setlist…";
            failed
        };
        let mut waiting = if matches!(mode, Mode::Automatic | Mode::Live) {
            outside_service_for(rt, Utc::now(), mode).err().or_else(|| {
                rt.propresenter_add_songs
                    .job_running()
                    .then_some("The ProPresenter import is running.")
            })
        } else {
            None
        };
        if waiting.is_none() && failed.is_none() {
            waiting = crate::propresenter_template::quiet_for(rt, mode)
                .await
                .err();
        }
        for song in &songs {
            let state = match song.lyric_cue_type_id {
                kind if kind == template_id(lines) => continue,
                Some(USER_CUES) if song.lyric_cue_count > 0 => RowState::OwnCues,
                _ if self.was_not_offered(&base, song.content_id, lines) => RowState::NotOffered,
                _ if failed.is_some_and(|(id, _)| id == song.position) => {
                    RowState::Failed(failed.unwrap().1)
                }
                _ if failed.is_some() => RowState::Waiting(STOPPED_AT_ANOTHER),
                _ if waiting.is_some() => RowState::Waiting(waiting.unwrap()),
                None | Some(i64::MIN..=-2 | 3..=i64::MAX) => RowState::UnknownChoice,
                _ => {
                    self.row(
                        song,
                        RowState::Waiting("Checking the Lyrics Bus and waiting for its cues."),
                        lines,
                    );
                    match change(rt, &wanted(song, None, Utc::now()), lines, &base, mode).await {
                        Change::Set(_) => RowState::Set,
                        Change::Skip(RowState::NotOffered) => {
                            self.remember_not_offered(&base, song.content_id, lines);
                            RowState::NotOffered
                        }
                        Change::Skip(state) => state,
                        Change::Stop(RowState::Failed(why)) => {
                            failed = Some((song.position, why));
                            self.inner().failed = failed;
                            RowState::Failed(why)
                        }
                        Change::Stop(state) => {
                            waiting = Some(match state {
                                RowState::Recent(_) => STOPPED_AT_ANOTHER,
                                _ => state.words(lines),
                            });
                            state
                        }
                    }
                }
            };
            self.row(song, state, lines);
        }
        let mut inner = self.inner();
        inner.message = if failed.is_some() {
            "Check stopped. Look at Playback before checking again."
        } else if songs.is_empty() {
            "No MultiTracks songs in Playback’s loaded setlist."
        } else if inner.rows.iter().any(|r| r.state == "waiting") {
            "Waiting to set lyric templates."
        } else {
            "Checked Playback’s loaded setlist."
        };
    }

    fn no_list(&self, message: &'static str) {
        let mut inner = self.inner();
        inner.rows.clear();
        inner.message = message;
    }
}

/// One check of the loaded setlist for Live mode, and what it came to.
pub(crate) async fn check_live(rt: &Runtime) -> LiveLines {
    let Some(lines) = choice(rt).lyric_lines() else {
        return LiveLines::NoChoice;
    };
    let Ok(_flight) = rt.lyric_lines.flight.try_lock() else {
        return LiveLines::Waiting("A Lyrics Bus check is already running.".into());
    };
    rt.lyric_lines.pass(rt, lines, Mode::Live).await;
    let inner = rt.lyric_lines.inner();
    let row = |state: &str| inner.rows.iter().find(|r| r.state == state);
    if let Some(row) = row("failed") {
        LiveLines::Stopped(format!("{}: {}", row.title, row.text))
    } else if let Some(row) = row("waiting") {
        LiveLines::Waiting(row.text.into())
    } else if inner.scope.is_none() || inner.message.starts_with("Waiting") {
        LiveLines::Waiting(inner.message.into())
    } else {
        LiveLines::Done
    }
}

pub(crate) async fn check_automatically(rt: &Runtime) {
    if let Some(lines) = choice(rt).lyric_lines() {
        if let Ok(_flight) = rt.lyric_lines.flight.try_lock() {
            rt.lyric_lines.pass(rt, lines, Mode::Automatic).await;
        }
    }
}

pub(crate) fn watch(rt: Weak<Runtime>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let Some(rt) = rt.upgrade() else { break };
            check_automatically(&rt).await;
            drop(rt);
            tokio::time::sleep(EVERY).await;
        }
    })
}

pub(crate) async fn check_now(State(rt): State<Arc<Runtime>>) -> Json {
    if rt.lyric_lines.stopping() {
        return http_error(409, "StagePilot is stopping.");
    }
    let Some(lines) = choice(&rt).lyric_lines() else {
        return http_error(409, "Choose how many lyric lines to use first.");
    };
    let Ok(flight) = rt.lyric_lines.flight.clone().try_lock_owned() else {
        return http_error(409, "A Lyrics Bus check is already running.");
    };
    let response = ok(serde_json::to_value(rt.lyric_lines.status(&rt)).unwrap_or_default());
    tokio::spawn(async move {
        let _flight = flight;
        rt.lyric_lines.pass(&rt, lines, Mode::Manual).await;
    });
    response
}

const SERVICE_UNKNOWN: &str =
    "StagePilot can’t tell when the service is. Check now only when it’s safe.";

/// How long before a service the automatic checks stop.
const CHECKS_STOP_BEFORE: Span = Span::hours(1);
const CHECKS_WAIT: &str =
    "Waiting until the service is over (automatic checks stop an hour before it starts).";
/// Live mode follows Playback until the service starts: a person switched it on for the last changes.
const LIVE_WAIT: &str = "Waiting until the service is over (Live mode stops when it starts).";

/// Whether the automatic checks may work now.
pub(crate) fn outside_service(rt: &Runtime, now: DateTime<Utc>) -> Result<(), &'static str> {
    window(rt, now, CHECKS_STOP_BEFORE, CHECKS_WAIT)
}

/// Whether Live mode may work now.
pub(crate) fn outside_service_live(rt: &Runtime, now: DateTime<Utc>) -> Result<(), &'static str> {
    window(rt, now, Span::zero(), LIVE_WAIT)
}

/// The one that goes for what `mode` does.
pub(crate) fn outside_service_for(
    rt: &Runtime,
    now: DateTime<Utc>,
    mode: Mode,
) -> Result<(), &'static str> {
    match mode {
        Mode::Live => outside_service_live(rt, now),
        _ => outside_service(rt, now),
    }
}

fn window(
    rt: &Runtime,
    now: DateTime<Utc>,
    before: Span,
    wait: &'static str,
) -> Result<(), &'static str> {
    // Demo times are samples, not permission to use a real Playback computer outside a service.
    if rt.plugins.has("demo") || !rt.plugins.has(stagepilot_pco::plugin::PLUGIN_NAME) {
        return Err(SERVICE_UNKNOWN);
    }
    let zone = rt
        .settings_service
        .with_persistent(|s| s.timezone.parse::<chrono_tz::Tz>().ok());
    rt.store
        .with_state(|s| service_window(s, zone, now, before, wait))
}

fn service_window(
    s: &ApplicationState,
    zone: Option<chrono_tz::Tz>,
    now: DateTime<Utc>,
    before: Span,
    wait: &'static str,
) -> Result<(), &'static str> {
    if s.timer.song_runs() {
        return Err("A service timer is running.");
    }
    if s.timer.status == TimerStatus::Error {
        return Err(SERVICE_UNKNOWN);
    }
    let (Some(plan), Some(zone)) = (&s.plan, zone) else {
        return Err(SERVICE_UNKNOWN);
    };
    if s.service_load.status != ServiceLoadStatus::Loaded
        || s.service_load.is_stale
        || s.service_load.target_date != Some(plan.date)
        || plan.service_times.is_empty()
        || s.upcoming
            .as_ref()
            .is_some_and(|next| next.plan_id != plan.id)
    {
        return Err(SERVICE_UNKNOWN);
    }
    if plan.date < now.with_timezone(&zone).date_naive() {
        return Err(SERVICE_UNKNOWN);
    }
    let last_start = s
        .recent_events
        .iter()
        .rev()
        .find(|e| e.event_type == stagepilot_core::events::EventType::TimerStarted.as_str())
        .map(|e| e.timestamp);
    for time in &plan.service_times {
        let time = NaiveTime::parse_from_str(time, "%H:%M").map_err(|_| SERVICE_UNKNOWN)?;
        let start = zone
            .from_local_datetime(&plan.date.and_time(time))
            .single()
            .ok_or(SERVICE_UNKNOWN)?
            .with_timezone(&Utc);
        if now < start - before {
            continue;
        }
        // No guess at the end of a service: the last item ran out, and it started in this service (not an earlier one).
        let finished = s
            .playing_song
            .as_ref()
            .zip(plan.songs.last())
            .is_some_and(|(playing, last)| playing.id == last.id)
            && s.timer.status == TimerStatus::Stopped
            && s.timer.duration_seconds.is_some_and(|d| d > 0)
            && s.timer.remaining_seconds == Some(0)
            && last_start.is_some_and(|t| t >= start && t <= now);
        if !finished {
            return Err(wait);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use stagepilot_core::state::{EventSummary, ServicePlan, Song};

    #[test]
    fn a_service_window_uses_local_times_and_needs_evidence_that_the_final_item_finished() {
        let service_window = |s: &ApplicationState, zone, now| {
            super::service_window(s, zone, now, CHECKS_STOP_BEFORE, CHECKS_WAIT)
        };
        let live = |s: &ApplicationState, zone, now| {
            super::service_window(s, zone, now, Span::zero(), LIVE_WAIT)
        };
        let zone = Some(chrono_tz::America::Los_Angeles);
        let start = Utc.with_ymd_and_hms(2026, 12, 27, 17, 0, 0).unwrap();
        let mut state = ApplicationState::default();
        let last = Song::new("last", "Last song", Some(120), 1);
        state.plan = Some(ServicePlan {
            id: "plan".into(),
            title: "Test service".into(),
            date: start.date_naive(),
            service_type: "Demo".into(),
            service_type_id: None,
            service_times: vec!["09:00".into(), "11:00".into()],
            duration_source: "Plan".into(),
            songs: vec![last.clone()],
        });
        state.service_load.status = ServiceLoadStatus::Loaded;
        state.service_load.target_date = Some(start.date_naive());
        assert_eq!(
            service_window(&state, zone, start - Span::minutes(61)),
            Ok(())
        );
        assert!(service_window(&state, zone, start - Span::minutes(60)).is_err());
        // Live mode goes on until the service starts.
        assert_eq!(live(&state, zone, start - Span::seconds(1)), Ok(()));
        assert_eq!(live(&state, zone, start), Err(LIVE_WAIT));
        let after = start + Span::minutes(30);
        state.current_song = Some(last.clone()); // Moving the cursor is not evidence it played.
        state.timer.status = TimerStatus::Stopped;
        state.timer.duration_seconds = Some(120);
        state.timer.remaining_seconds = Some(0);
        state.recent_events.push(EventSummary {
            id: uuid::Uuid::nil(),
            event_type: stagepilot_core::events::EventType::TimerStarted.as_str(),
            timestamp: start + Span::minutes(5),
            source: "test".into(),
        });
        assert!(service_window(&state, zone, after).is_err());
        state.playing_song = Some(last);
        assert_eq!(service_window(&state, zone, after), Ok(()));
        assert_eq!(live(&state, zone, start + Span::minutes(119)), Ok(()));
        assert_eq!(live(&state, zone, start + Span::hours(2)), Err(LIVE_WAIT));
        assert!(
            service_window(&state, zone, start + Span::minutes(60)).is_err(),
            "the next service has its own hour before it"
        );
        assert!(
            service_window(&state, zone, start + Span::minutes(150)).is_err(),
            "the first ending does not count for the second service"
        );
        state.service_load.is_stale = true;
        assert!(service_window(&state, zone, start - Span::minutes(61)).is_err());
    }
}
