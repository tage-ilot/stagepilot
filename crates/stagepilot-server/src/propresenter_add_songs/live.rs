//! What Live mode (AG-38) does on the ProPresenter playlist: a playlist of its own when there is none to use, the import, the older row of a song giving its place to the newer copy, and the
//! one click that opens a new copy. The same preview, checks, backup and one job at a time as a person's import.

use super::*;
use crate::live_mode::{Counting, Imported, LastImport, Open, OwnRow, Placed, Stop, Swap};
use stagepilot_propresenter::link::add_songs::{
    unconfirmed_words, ApplyOutcome, Opened, SongStatus, Swapped,
};

/// The one place for a job, held for a short step on the playlist and given back whatever happens.
struct JobPlace<'a>(&'a AddSongsService, String);

impl<'a> JobPlace<'a> {
    fn take(service: &'a AddSongsService) -> Option<Self> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        service.begin_job(&id).then(|| Self(service, id))
    }
}

impl Drop for JobPlace<'_> {
    fn drop(&mut self) {
        self.0.release(&self.1);
        self.0.forget_playlists();
    }
}

const BUSY_ADDING: &str = "StagePilot is already adding songs.";

fn detail(answer: &Json) -> String {
    answer.1["detail"]
        .as_str()
        .unwrap_or("ProPresenter could not be read.")
        .to_string()
}

/// What an answer that started nothing means for Live mode.
fn stop_of(answer: &Json) -> Stop {
    let why = detail(answer);
    match answer.1["code"].as_str().unwrap_or_default() {
        "playlist_not_found" => {
            Stop::Person("The playlist is not in ProPresenter any more.".into())
        }
        "place_blocked" => Stop::Person(why),
        "busy"
        | "song_playing"
        | "plan_changed"
        | "link_not_ready"
        | "library_not_ready"
        | "propresenter_unreachable"
        | "unknown_song" => Stop::Later(why),
        _ => Stop::Failed(why),
    }
}

fn not_added(title: &str, why: Option<&str>) -> String {
    format!(
        "“{title}” was not added: {}",
        why.unwrap_or("it needs a choice. Import it by hand.")
    )
}

const NO_PLAYLISTS: &str = "Waiting for ProPresenter’s playlists.";

/// An empty list is no proof that a playlist is gone: ProPresenter may still be opening.
pub(crate) async fn has_playlist(rt: &Rt, playlist_id: &str) -> Result<bool, String> {
    let list = rt.propresenter_add_songs.api_for(rt).playlists().await;
    match list {
        Ok(list) if !list.is_empty() => Ok(list.iter().any(|p| p.uuid == playlist_id)),
        _ => Err(NO_PLAYLISTS.into()),
    }
}

/// Makes an empty playlist called `name` (`name 2`, … when there is one). An empty one of that name is used as it is: that is one whose
/// answer got lost, or one a person made for this.
pub(crate) async fn new_playlist(rt: &Rt, name: &str) -> Result<(String, String), Stop> {
    let waits = |_| Stop::Later(NO_PLAYLISTS.into());
    if !rt
        .settings_service
        .effective_snapshot_propresenter()
        .enabled
    {
        return Err(Stop::Later(crate::propresenter_link::NO_COMPUTER.into()));
    }
    let _place = JobPlace::take(&rt.propresenter_add_songs)
        .ok_or_else(|| Stop::Later(BUSY_ADDING.into()))?;
    let api = rt.propresenter_add_songs.api_for(rt);
    let list = api.playlists().await.map_err(waits)?;
    for n in 1.. {
        let name = if n == 1 {
            name.to_string()
        } else {
            format!("{name} {n}")
        };
        let same: Vec<_> = list.iter().filter(|p| p.name == name).collect();
        match same[..] {
            [] => {
                let id = api.create_playlist(&name).await.map_err(waits)?;
                tracing::info!("live_mode_playlist_made");
                return Ok((id, name));
            }
            [one] => {
                let items = api.playlist(&one.uuid).await.map_err(waits)?;
                if items["items"].as_array().is_some_and(Vec::is_empty) {
                    return Ok((one.uuid.clone(), name));
                }
            }
            _ => {}
        }
    }
    unreachable!("a list of playlists has an end")
}

/// These songs of Playback's setlist, by their numbers in it and never by a title, so a song the setlist does not have cannot get in.
pub(crate) async fn add(
    rt: &Rt,
    ids: &[i64],
    to: &LastImport,
    counting: Counting<'_>,
) -> Result<Imported, Stop> {
    let asked = PreviewBody {
        selection: Selection::Setlist(ids.to_vec()),
        playlist_id: to.playlist_id.clone(),
        place: to.header.clone().map_or(Place::End, Place::AfterHeader),
        sources: BTreeMap::new(),
        fallbacks: BTreeMap::new(),
        arrangements: BTreeMap::new(),
    };
    let engine = engine_for(rt, &By::Live).await.map_err(|e| stop_of(&e))?;
    let (plan, stored) = preview_with(rt, &engine, asked)
        .await
        .map_err(|e| stop_of(&e))?;
    let mut out = Imported::default();
    // A song that needs a person's choice is left out, and the others go on.
    let mut skip = Vec::new();
    let mut to_add = 0;
    for song in &plan.songs {
        if song.action.is_stuck() || song.action == SongAction::AsIs {
            skip.push(song.ref_id.clone());
            out.left
                .push(not_added(&song.title, song.reason.as_deref()));
        } else if song.already_in_playlist {
            if let (Some(content_id), Some(file)) = (song.content_id, &song.file) {
                out.placed.push(Placed {
                    content_id,
                    title: song.title.clone(),
                    file: file.clone(),
                });
            }
        } else if song.action == SongAction::NeedsFallback {
            // The job says it again when it runs for the other songs; alone it would not run.
            continue;
        } else if song.action != SongAction::NotASong {
            to_add += 1;
        }
    }
    if to_add == 0 {
        let waiting = plan
            .songs
            .iter()
            .filter(|s| s.action == SongAction::NeedsFallback);
        out.left
            .extend(waiting.map(|s| not_added(&s.title, s.reason.as_deref())));
        return match &plan.playlist.blocked {
            Some(why) => Err(Stop::Person(why.clone())),
            None => Ok(out),
        };
    }
    let answer = apply_for(rt, stored, plan.plan_id.clone(), &skip, By::Live).await;
    let Some(job) = answer.1["job_id"].as_str() else {
        return Err(stop_of(&answer));
    };
    let service = &rt.propresenter_add_songs;
    let report = loop {
        let (begun, ended) = service.job_so_far(job);
        match ended {
            Some(Ok(report)) => break report,
            Some(Err(why)) => return Err(Stop::Failed(why)),
            None => counting(begun.clamp(1, to_add), to_add),
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    read_report(out, &plan, report)
}

/// What the job's report says about each song.
fn read_report(mut out: Imported, plan: &Plan, report: ApplyReport) -> Result<Imported, Stop> {
    match report.outcome {
        ApplyOutcome::SongPlaying
        | ApplyOutcome::LiveOnScreen
        | ApplyOutcome::ScreenBlocked
        | ApplyOutcome::NotReachable
        | ApplyOutcome::NeedsLibraryOpen
            if !report.playlist_changed =>
        {
            return Err(Stop::Later(report.message));
        }
        ApplyOutcome::PlaylistRefused
        | ApplyOutcome::PlaylistFailed
        | ApplyOutcome::BackupFailed => return Err(Stop::Failed(report.message)),
        _ => {}
    }
    for song in report.songs {
        let content_id = plan
            .songs
            .iter()
            .find(|p| p.ref_id == song.ref_id)
            .and_then(|p| p.content_id);
        match (song.status, content_id, song.file) {
            (SongStatus::Added | SongStatus::AlreadyThere, Some(content_id), Some(file)) => {
                // Live mode opens its new rows itself and says so when it cannot, so the import's own words about that are left out.
                let warning = song.warning.unwrap_or_default();
                let mut warning = warning.replace(&unconfirmed_words(&song.title), "");
                if let Some(left) = song.left.filter(|left| left.again) {
                    warning = warning.replace(&left.why.words(&song.title), "");
                }
                if !warning.trim().is_empty() {
                    out.left
                        .push(format!("“{}”: {}", song.title, warning.trim()));
                }
                if !out.placed.iter().any(|p| p.file == file) {
                    out.placed.push(Placed {
                        content_id,
                        title: song.title,
                        file,
                    });
                }
            }
            (SongStatus::Skipped, _, _) => {}
            (status, _, _) => {
                out.again |= matches!(
                    status,
                    SongStatus::Failed | SongStatus::NotLoaded | SongStatus::NotTried
                );
                out.left.push(not_added(&song.title, Some(&song.text)));
            }
        }
    }
    out.left.extend(report.differences);
    Ok(out)
}

/// The older row of a song gives its place to the newer copy.
pub(crate) async fn swap(rt: &Rt, old: &OwnRow, new_file: &str, move_new: bool) -> Swap {
    let Some(_place) = JobPlace::take(&rt.propresenter_add_songs) else {
        return Swap::Later(BUSY_ADDING.into());
    };
    let engine = match engine_for(rt, &By::Live).await {
        Ok(engine) => engine,
        Err(error) => return Swap::Later(detail(&error)),
    };
    let row = stagepilot_propresenter::link::add_songs::OwnRow {
        file: old.file.clone(),
        uuid: old.uuid.clone(),
    };
    let guard = PlayingGuard(rt.clone(), By::Live);
    match engine
        .swap_own_row(&old.playlist_id, &row, new_file, move_new, &guard)
        .await
    {
        Swapped::Done => Swap::Done,
        Swapped::Gone => Swap::Gone,
        Swapped::Later(why) => Swap::Later(why),
        Swapped::NotSafe(why) => Swap::NotSafe(why),
    }
}

/// ProPresenter opens a new copy (one click on its row, checked by a read).
pub(crate) async fn open(rt: &Rt, row: &OwnRow) -> Open {
    open_row(rt, By::Live, &row.playlist_id, &row.file, &row.uuid).await
}

/// The same for Live mode's rows and for those an import left ([`super::unopened`]). A row may be in both lists: one click at a time is
/// made, both lists learn what came of it, and who comes second finds that the row does not wait any more.
pub(super) async fn open_row(rt: &Rt, by: By, playlist_id: &str, file: &str, uuid: &str) -> Open {
    let Some(_place) = JobPlace::take(&rt.propresenter_add_songs) else {
        return Open::Later(BUSY_ADDING.into());
    };
    let live = matches!(by, By::Live);
    let waits = if live {
        rt.live_mode.waits(playlist_id, file)
    } else {
        rt.unopened_rows.waits(playlist_id, file)
    };
    if !waits {
        return Open::Later("It does not wait any more.".into());
    }
    let came = click_row(rt, by, playlist_id, file).await;
    if let Open::Refused(left) = came {
        // Kept for what Auto-Presenter says of the song, also when Live mode added it.
        rt.unopened_rows.refused(playlist_id, file, uuid, left.why);
    }
    rt.unopened_rows.tried(playlist_id, file, &came);
    // Live mode counts its own clicks.
    if !live {
        rt.live_mode.tried(playlist_id, file, &came);
    }
    came
}

async fn click_row(rt: &Rt, by: By, playlist_id: &str, file: &str) -> Open {
    let engine = match engine_for(rt, &by).await {
        Ok(engine) => engine,
        Err(error) => return Open::Later(detail(&error)),
    };
    let playlist = match read_playlists(rt).await {
        Ok(list) => list.into_iter().find(|p| p.id == playlist_id),
        Err(error) => return Open::Later(detail(&error)),
    };
    let Some(playlist) = playlist else {
        return Open::Unsure("The playlist is not in ProPresenter any more.".into());
    };
    let guard = PlayingGuard(rt.clone(), by);
    match engine
        .open_own_row(playlist_id, &playlist.name, file, &guard)
        .await
    {
        Opened::Open => Open::Done,
        Opened::Refused(left) => Open::Refused(left),
        Opened::Later(why) => Open::Later(why),
        Opened::Unsure(why) => Open::Unsure(why),
    }
}
