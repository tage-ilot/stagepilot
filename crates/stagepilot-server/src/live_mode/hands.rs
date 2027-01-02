//! What Live mode reads and presses, on the code paths a person's buttons use: the Library Link, `Reload plan`, the song scan, the Lyrics
//! Bus check, the ProPresenter import, Auto-Presenter's memory of where the songs are, and the Planning Center lengths.

use super::{
    Counting, Hands, Imported, LastImport, Lengths, Look, Open, OwnRow, SeenPlan, SeenSong, Stop,
    Swap, Written,
};
use crate::lyric_lines::{outside_service_live, LiveLines};
use crate::playback_order::Pressed;
use crate::playback_routes::LengthsRunning;
use crate::propresenter_add_songs as add_songs;
use crate::runtime::Runtime;
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{json, Value};
use stagepilot_core::state::{ServiceLoadStatus, ServicePlan};
use stagepilot_pco::errors::PcoError;
use stagepilot_pco::lengths::{
    ItemStatus, LengthError, LengthItemResult, RunStatus, DENIED_MESSAGE,
};
use stagepilot_pco::order::Target;
use stagepilot_playback::library::{LibraryPlan, LibrarySong, LibraryState, PlanMatch};
use stagepilot_propresenter::link::add_songs::{
    AddSongs, ApplyReport, Plan, SongStatus, PLAYBACK_ARRANGEMENT, SONG_CONTENT_TYPES,
};
use stagepilot_propresenter::pro_file::parse_key;
use std::collections::BTreeSet;
use std::sync::Arc;

/// A person's (or an approved request's) import started: Live mode uses the same playlist and section.
pub(crate) fn note_import(rt: &Runtime, playlist_id: &str, header: Option<&str>) {
    rt.live_mode.remember_import(playlist_id, header);
}

/// Remembers the rows an import has just added, so that a newer copy may take their place later. Only plain Playback copies: a row with an
/// arrangement a person made up is theirs.
pub(crate) async fn note_added(
    rt: &Arc<Runtime>,
    engine: &AddSongs,
    playlist_id: &str,
    plan: &Plan,
    report: &ApplyReport,
) {
    let added: Vec<_> = report
        .songs
        .iter()
        .filter(|s| s.status == SongStatus::Added)
        .filter_map(|s| {
            let planned = plan.songs.iter().find(|p| p.ref_id == s.ref_id)?;
            (planned.arrangement_name.as_deref() == Some(PLAYBACK_ARRANGEMENT)).then_some((
                planned.content_id?,
                s.title.clone(),
                s.file.clone()?,
                // What only a person can do more about is not clicked again.
                s.left.filter(|left| !left.again).map(|left| left.why),
            ))
        })
        .collect();
    if added.is_empty() {
        return;
    }
    let Some(setlist_id) = add_songs::library_plan(rt)
        .await
        .ok()
        .and_then(|plan| plan.setlist?.id)
    else {
        return;
    };
    let files: Vec<String> = added.iter().map(|(_, _, file, _)| file.clone()).collect();
    let rows = match engine.own_rows(playlist_id, &files).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(error = %error.words(), "live_mode_rows_not_remembered");
            return;
        }
    };
    let opened = !super::is_on(rt);
    let own = added
        .into_iter()
        .filter_map(|(content_id, title, file, refused)| {
            let row = rows.iter().find(|r| r.file == file)?;
            Some(OwnRow {
                setlist_id,
                playlist_id: playlist_id.into(),
                content_id,
                title,
                file,
                uuid: row.uuid.clone(),
                opened,
                tries: if refused.is_some() {
                    super::OPEN_TRIES
                } else {
                    0
                },
                refused,
                swap_tries: 0,
                replaced_by: None,
                left: None,
            })
        })
        .collect();
    rt.live_mode.remember_rows(own);
}

pub(crate) struct Real(pub Arc<Runtime>);

/// How long a run waits for the service plan it asked for: 20 seconds.
const PLAN_POLL: std::time::Duration = std::time::Duration::from_millis(250);
const PLAN_POLLS: u32 = 80;

fn seen(song: &LibrarySong, plan_item: Option<String>, skipped: bool) -> SeenSong {
    let sections: Vec<Value> = song
        .sections
        .iter()
        .map(|s| json!([s.name, s.start, s.end, s.original]))
        .collect();
    let mut slides: Vec<u32> = song.lyric_cues.iter().map(|c| c.slide).collect();
    slides.sort_unstable();
    SeenSong {
        id: song.setlist_song_id.filter(|id| *id > 0),
        content_id: song.content_id,
        title: song.title.clone(),
        is_song: song
            .content_type_id
            .is_some_and(|t| SONG_CONTENT_TYPES.contains(&t)),
        key: song.key.clone(),
        key_known: song.key.as_deref().and_then(parse_key).is_some(),
        picture: json!([song.key, song.bpm, song.arrangement, sections]).to_string(),
        has_sections: !song.sections.is_empty(),
        cues: json!([song.lyric_cue_type_id, slides]).to_string(),
        plan_item,
        length_s: song.countdown_length_s,
        length_skipped: skipped,
    }
}

/// The open setlist as the service plan sees it.
fn paired(
    library: &LibraryPlan,
    plan: &ServicePlan,
    skipped: &[String],
) -> (Vec<SeenSong>, Vec<String>) {
    let mut songs: Vec<(u32, SeenSong)> = Vec::new();
    let mut unpaired = Vec::new();
    for row in &library.songs {
        // One entry per plan song, in the plan's order.
        let item = (row.plan_position as usize)
            .checked_sub(1)
            .and_then(|at| plan.songs.get(at));
        let title = &row.title;
        match (row.status, &row.library, item) {
            (PlanMatch::Matched, Some(song), Some(item)) => {
                let left_out = skipped.contains(&item.id);
                songs.push((song.position, seen(song, Some(item.id.clone()), left_out)));
            }
            (PlanMatch::Uncertain, _, _) => unpaired.push(format!(
                "“{title}” in the service plan is not surely the song in Playback. Pair it in Song order."
            )),
            (PlanMatch::DuplicateInPlan, _, _) => unpaired.push(format!(
                "“{title}” is in the service plan more than once."
            )),
            (PlanMatch::DuplicateInPlayback, _, _) => unpaired.push(format!(
                "“{title}” is in Playback’s setlist more than once."
            )),
            _ => unpaired.push(format!(
                "“{title}” is in the service plan but not in Playback’s setlist."
            )),
        }
    }
    songs.extend(
        library
            .playback_only
            .iter()
            .map(|song| (song.position, seen(song, None, false))),
    );
    songs.sort_by_key(|(position, _)| *position);
    (songs.into_iter().map(|(_, song)| song).collect(), unpaired)
}

fn day(text: Option<&str>) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text?.get(..10)?, "%Y-%m-%d").ok()
}

impl Real {
    fn zone(&self) -> chrono_tz::Tz {
        self.0
            .settings_service
            .with_persistent(|s| s.timezone.parse().ok())
            .unwrap_or(chrono_tz::UTC)
    }

    /// Asked before every single length: a song or a service that starts ends the write there.
    fn may_write_lengths(rt: &Runtime) -> bool {
        super::is_on(rt)
            && crate::pco_order::timer_idle(rt)
            && !rt.playback.status().heartbeat.is_some_and(|h| h.playing)
            && rt.playback.discovery_snapshot().state.as_str() != "running"
            && outside_service_live(rt, Utc::now()).is_ok()
    }
}

fn length_words(error: LengthError) -> Stop {
    match error {
        LengthError::Value(why) => Stop::Person(why),
        LengthError::Pco(
            PcoError::Permission(_)
            | PcoError::Authentication(_)
            | PcoError::Api { status: 401 | 403 },
        ) => Stop::Person(DENIED_MESSAGE.into()),
        LengthError::Pco(_) => Stop::Failed("Planning Center did not answer.".into()),
    }
}

#[async_trait]
impl Hands for Real {
    fn on(&self) -> bool {
        super::is_on(&self.0)
    }

    fn today(&self, now: DateTime<Utc>) -> NaiveDate {
        now.with_timezone(&self.zone()).date_naive()
    }

    fn clock(&self, at: DateTime<Utc>) -> String {
        at.with_timezone(&self.zone())
            .format("%-I:%M %p")
            .to_string()
    }

    fn playing(&self) -> Option<bool> {
        if add_songs::song_is_playing(&self.0) {
            return Some(true);
        }
        self.0
            .propresenter_add_songs
            .playback_stopped_for(&self.0)
            .map(|_| false)
    }

    fn window(&self, now: DateTime<Utc>) -> Result<(), String> {
        outside_service_live(&self.0, now).map_err(str::to_string)
    }

    async fn look(&self, fresh: bool) -> Result<Look, String> {
        const WAITING: &str = "Waiting for the Library Link to read Playback’s setlist.";
        let rt = &self.0;
        let settings = crate::playback_library::effective_settings(rt);
        let service = rt.store.snapshot().plan;
        let (open, library) = match rt.propresenter_add_songs.plan_stand_in() {
            Some(library) => (None, library),
            None => {
                let open = if fresh {
                    rt.playback_library.open_setlist_fresh(&settings).await
                } else {
                    rt.playback_library.open_setlist(&settings).await
                };
                if !open.in_use {
                    return Err("Connect the Library Link on the Playback computer.".into());
                }
                let open = open.setlist.filter(|_| open.current).ok_or(WAITING)?;
                let library = rt
                    .playback_library
                    .plan(&settings, service.as_ref(), false)
                    .await;
                (Some(open), library)
            }
        };
        if library.stale {
            return Err(WAITING.into());
        }
        let (id, title, date) = match (&open, &library.setlist) {
            (Some(open), _) => (open.id, open.title.clone(), open.date.clone()),
            (None, Some(list)) => (list.id, list.title.clone(), list.date.clone()),
            (None, None) => return Err(WAITING.into()),
        };
        let setlist_id = id.ok_or(WAITING)?;
        let is_the_plans = library.state == LibraryState::Ready
            && library
                .setlist
                .as_ref()
                .is_some_and(|list| list.id == Some(setlist_id));
        let (songs, unpaired) = match (&service, &open) {
            (Some(plan), _) if is_the_plans => paired(&library, plan, &rt.playback.saved_skips().1),
            (_, Some(open)) => (
                open.songs.iter().map(|s| seen(s, None, false)).collect(),
                vec![],
            ),
            _ => (vec![], vec![]),
        };
        Ok(Look {
            setlist_id,
            title,
            date: day(date.as_deref()),
            plan: service.map(|plan| SeenPlan {
                id: plan.id,
                service_type_id: plan.service_type_id,
                date: plan.date,
            }),
            is_the_plans,
            songs,
            unpaired,
        })
    }

    async fn reload_plan(&self) -> Result<(), String> {
        let done = self
            .0
            .state_service
            .dispatch(stagepilot_core::events::ActionName::ReloadPlan, "live_mode")
            .await;
        if !done.accepted {
            return Err(done.message);
        }
        // The answer comes while the plan is still read. Until it is there nobody can say when the service is, so an import would be refused.
        for _ in 0..PLAN_POLLS {
            tokio::time::sleep(PLAN_POLL).await;
            if self.0.store.with_state(|s| s.service_load.status) != ServiceLoadStatus::Loading {
                break;
            }
        }
        Ok(())
    }

    async fn save_order(&self) -> Result<(), String> {
        let rt = &self.0;
        if rt.playback.discovery_snapshot().state.as_str() == "running" {
            return Err("The song order was not saved: a song scan is running.".into());
        }
        match crate::playback_order::refresh_from_library(rt).await {
            Pressed::Read => Ok(()),
            Pressed::NotUsed => Err(rt
                .playback
                .library_note()
                .unwrap_or_else(|| "The song order of Playback is not used.".into())),
            Pressed::Unavailable => {
                Err("The song order was not saved: the Library Link is not ready.".into())
            }
            Pressed::Busy => {
                Err("The song order was not saved: StagePilot was busy with it.".into())
            }
        }
    }

    async fn lines(&self) -> LiveLines {
        crate::lyric_lines::check_live(&self.0).await
    }

    async fn has_playlist(&self, playlist_id: &str) -> Result<bool, String> {
        add_songs::live::has_playlist(&self.0, playlist_id).await
    }

    async fn new_playlist(&self, name: &str) -> Result<(String, String), Stop> {
        add_songs::live::new_playlist(&self.0, name).await
    }

    async fn import(
        &self,
        ids: &[i64],
        to: &LastImport,
        counting: Counting<'_>,
    ) -> Result<Imported, Stop> {
        add_songs::live::add(&self.0, ids, to, counting).await
    }

    async fn swap(&self, old: &OwnRow, new_file: &str, move_new: bool) -> Swap {
        add_songs::live::swap(&self.0, old, new_file, move_new).await
    }

    async fn open(&self, row: &OwnRow) -> Open {
        add_songs::live::open(&self.0, row).await
    }

    async fn prepare_follow(&self, playlist_id: &str, files: BTreeSet<String>) {
        self.0
            .propresenter_follow
            .remember_after_add(&self.0, playlist_id, files)
            .await;
        self.0.propresenter_follow.work_out_again();
    }

    fn follow_notes(&self) -> Vec<String> {
        // What the songs' own checks already say, or what is not known yet, is not repeated here.
        const NOT_NEWS: [&str; 4] = [
            "not_in_playback",
            "not_in_playlist",
            "checked_after_import",
            "link_not_ready",
        ];
        let status = self.0.propresenter_follow.status_json(&self.0);
        if status["enabled"] != json!(true) {
            return vec![];
        }
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        status["summary"]["not_available"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|song| !NOT_NEWS.contains(&song["code"].as_str().unwrap_or_default()))
            .filter(|song| {
                !crate::propresenter_follow::NOT_READY_CODES
                    .contains(&song["code"].as_str().unwrap_or_default())
                    || !self.0.live_mode.says_unopened(&text(&song["title"]))
            })
            .map(|song| {
                format!(
                    "Auto-Presenter, “{}”: {}",
                    text(&song["title"]),
                    text(&song["text"])
                )
            })
            .collect()
    }

    async fn write_lengths(&self, lengths: &Lengths) -> Result<Written, Stop> {
        let rt = &self.0;
        let Some(service_type_id) = lengths.service_type_id.clone() else {
            return Err(Stop::Person(
                "the service plan does not say its Planning Center service type.".into(),
            ));
        };
        if !Self::may_write_lengths(rt) {
            return Err(Stop::Later("StagePilot or Playback is busy.".into()));
        }
        let target = Target {
            service_type_id,
            plan_id: lengths.plan_id.clone(),
        };
        let prepared = rt
            .lengths
            .prepare_for_plan(&target, &lengths.items)
            .await
            .map_err(length_words)?;
        if day(Some(&prepared.preview.plan_date)) != Some(lengths.plan_date) {
            return Err(Stop::Person(
                "the date of the plan changed in Planning Center.".into(),
            ));
        }
        let changes = |items: &[LengthItemResult]| {
            items
                .iter()
                .filter(|i| i.status == ItemStatus::Updated)
                .count()
        };
        // Why a length of the list is not written; the songs without one have their reason already.
        let left: Vec<String> = prepared
            .preview
            .items
            .iter()
            .filter(|i| i.status == ItemStatus::Skipped && i.new_length != i.old_length)
            .filter(|i| i.new_length.is_some())
            .filter_map(|i| Some(format!("“{}”: {}", i.title, i.reason.as_ref()?)))
            .collect();
        if changes(&prepared.preview.items) == 0 {
            return Ok(Written { songs: 0, left });
        }
        let _running = LengthsRunning::start(rt);
        let weak = Arc::downgrade(rt);
        let allowed = Arc::new(move || {
            weak.upgrade()
                .is_some_and(|rt| Self::may_write_lengths(&rt))
        });
        let (result, _) = rt
            .lengths
            .confirm_for_plan(prepared, allowed)
            .await
            .map_err(length_words)?;
        // A second try finds the lengths that were written and leaves them.
        if result.status != RunStatus::Done {
            return Err(Stop::Failed(result.message));
        }
        Ok(Written {
            songs: changes(&result.items),
            left,
        })
    }
}
