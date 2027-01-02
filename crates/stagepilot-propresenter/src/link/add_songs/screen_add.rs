//! The fallback for a copy ProPresenter lists but has not opened: its API answers 404 for the copy and refuses a playlist that
//! holds it as a whole (measured on the real iMac, ProPresenter 19.0.1). ProPresenter's OWN screen does take it: a real right
//! click on the song's row in the library, then the keyboard (Add to, its list: the libraries first, then the playlists in order)
//! puts it at the END of the playlist, and dragging its row moves it. The library is selected again before EVERY song (the lower
//! sidebar list shows the library OR the playlist, and the script switches to the playlist to find the row it moves).
//!
//! Started when the normal write answered 404 for a copy with an id, or (BUILD-17) at once for a copy ProPresenter LISTS by its
//! file name but gives no id (nothing can be written to the playlist for it, so no write is tried for it). Only on macOS, only with the same safety rules as the Search import (screen unlocked,
//! StagePilot allowed to control ProPresenter, nothing live on screen, no song playing, one job at a time). Windows keeps its old
//! message: nothing here is tried there. Nothing is typed; the Add to entries have no names on this ProPresenter, so after every
//! add the playlist is read back through the API and anything unexpected stops the job with a plain sentence.
//!
//! Order: the songs ProPresenter has opened go in with ONE write first (a playlist that holds an unopened copy cannot be written
//! any more), then the unopened ones one by one through the screen, each moved after the item that comes before it in the plan.

use super::apply::{
    compare, library_of, not_opened_text, ApplyOutcome, ApplyReport, Block, Guard, Run, SongResult,
    SongStatus, Step, StepState, UNEXPLAINED_TEXT,
};
use super::authorize::{no_longer_refused, Authorized, Left, LoadedSong, NotReady};
use super::plan::{item_name, items_of};
use super::{AddSongs, Plan};
use crate::link::api::{retry_while_unauthorised, ApiError, FocusedItem};
use crate::link::playlist_steps::note_own_step;
use crate::link::screen::{is_slow, log_screen_step, main_window_words, PLAYLIST_ADD_LIMIT_S};
use crate::link::{LinkError, ScreenAdd, ScreenSelect};
use serde_json::Value;

/// Why the screen fallback was not even started. Nothing was touched; the normal refusal stands, with the reason added.
///
/// The second part names the reason when it holds for every screen step (locked, no open window, no permission): the job says that
/// one in the same words as every song (BUILD-22E) and never "open the Playback library once".
pub(super) struct Unavailable(pub(super) Option<String>, pub(super) Option<Block>);

/// What the fallback is given: the playlist as it was read just before the write and the new items in song order.
pub(super) struct ScreenJob<'a> {
    pub plan: &'a Plan,
    /// The playlist's items as read just before the write, and where the new songs go among them.
    pub items: &'a [Value],
    pub at: usize,
    /// The new items in song order: (`ref_id`, the item, the arrangement it must read back with).
    pub added: &'a [(String, Value, String)],
    /// The songs ProPresenter has not opened: (`ref_id`, the copy's name).
    pub unopened: &'a [(String, String)],
    /// The write was refused and nothing shows that these songs are why (`unopened` then holds every new song).
    pub unproven: bool,
}

/// Why ProPresenter's Add to list cannot be chosen by arrow keys safely (`None`: it can). Pure, so it is tested.
pub(super) fn menu_problem(
    playlists: &[crate::link::api::PlaylistRef],
    place: usize,
    libraries: &[crate::link::api::LibraryRef],
    needed: &[&str],
) -> Option<String> {
    if playlists.iter().any(|p| p.folder.is_some()) {
        return Some(
            "ProPresenter has playlists inside folders, and StagePilot cannot tell where they are in the Add to list.".into(),
        );
    }
    for library in needed {
        if !libraries.iter().any(|l| l.name == *library) {
            return Some(format!("ProPresenter does not list the {library} library."));
        }
    }
    if libraries.len() > 30 || playlists.len() > 60 || place >= playlists.len() {
        return Some(
            "The numbers of libraries and playlists ProPresenter lists look wrong for its Add to list.".into(),
        );
    }
    None
}

/// What the playlist says after one add through the screen (BUILD-22D).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AddCheck {
    /// Exactly one new item with exactly the song's name: it is in.
    AsWanted,
    /// Not one item changed: the song was not added (and so nothing the keys could have done reached the playlist).
    Unchanged,
    /// Something else changed. ProPresenter's state is not known: nothing more is done.
    Other,
}

/// What the job's row says while one song is added through the screen: how long it may take.
pub(super) fn running_words(name: &str) -> String {
    format!(
        "Adding \"{name}\" through ProPresenter's screen. This step may take up to {} minutes.",
        PLAYLIST_ADD_LIMIT_S.div_ceil(60)
    )
}

/// Compares the playlist before and after one add. Names are compared whole: "Holy Forever" is not "Holy Forever (1)".
pub(super) fn classify_add(before: &[Value], now: &[Value], name: &str) -> AddCheck {
    let count = |items: &[Value]| items.iter().filter(|i| item_name(i) == name).count();
    if now.len() == before.len() + 1 && count(now) == count(before) + 1 {
        AddCheck::AsWanted
    } else if now.len() == before.len()
        && now.iter().map(item_name).eq(before.iter().map(item_name))
    {
        AddCheck::Unchanged
    } else {
        AddCheck::Other
    }
}

impl AddSongs {
    /// Does the fallback. `Err` means it was not started (see [`Unavailable`]). `Ok` is the outcome and the message of the whole job;
    /// the songs' results and the report's differences are filled in.
    pub(super) async fn add_by_screen(
        &self,
        run: &Run<'_>,
        job: &ScreenJob<'_>,
        guard: &dyn Guard,
        results: &mut [SongResult],
        report: &mut ApplyReport,
    ) -> Result<(ApplyOutcome, String), Unavailable> {
        // 0. can the screen be used at all?
        let info = self
            .host
            .info()
            .await
            .map_err(|e| Unavailable(Some(e.words()), None))?;
        if !info.os.eq_ignore_ascii_case("macOS") {
            return Err(Unavailable(None, None));
        }
        // The lock is asked first: a locked screen is the reason whatever else is also not so. AG-24: something live is no reason
        // by itself: the steps press no key (Add to by title, a drag), so with a live screen they run under the live guard (nobody has
        // used the computer for 60 seconds, the layers and the slide do not change). Only the arrow-key fallback needs a clear screen.
        let mut watch = match self.screen_for_titles().await {
            Ok(live) => live,
            Err(block) => return Err(Unavailable(Some(block.words()), Some(block))),
        };
        if !info.can_import {
            let block = super::screen_reason::no_access_block(
                info.import_blocker.as_deref().unwrap_or_default(),
            );
            return Err(Unavailable(
                Some(info.import_blocker.unwrap_or_else(|| block.text.clone())),
                Some(block),
            ));
        }
        let playlists = self
            .api
            .playlists()
            .await
            .map_err(|e| Unavailable(Some(e.words()), None))?;
        let Some(place) = playlists
            .iter()
            .position(|p| p.uuid.eq_ignore_ascii_case(&job.plan.playlist.id))
        else {
            return Err(Unavailable(
                Some("ProPresenter does not list the playlist any more.".into()),
                None,
            ));
        };
        // The Add to list is chosen by the arrow keys: the libraries come first, then the playlists in ProPresenter's order. A
        // folder of playlists or counts that do not look right would send the choice somewhere else (a library!), so nothing is tried.
        let libraries = self
            .api
            .libraries()
            .await
            .map_err(|e| Unavailable(Some(e.words()), None))?;
        // The row is looked for in the library the song is in: Playback for a copy, Songs for a song that goes in as it is.
        // Every new song's, because all of them may have to go in this way.
        let mut needed: Vec<&str> = job
            .added
            .iter()
            .map(|(ref_id, _, _)| library_of(job.plan, ref_id))
            .collect();
        needed.sort_unstable();
        needed.dedup();
        if let Some(why) = menu_problem(&playlists, place, &libraries, &needed) {
            return Err(Unavailable(Some(why), None));
        }
        let playlist_name = job.plan.playlist.name.clone();
        // The songs that go in through the screen: all of them once a write without the unopened copies was refused too.
        let mut unopened: Vec<(String, String)> = job.unopened.to_vec();
        // Whether ProPresenter is known not to have opened this song (else nothing is known against it).
        let known = |ref_id: &str| !job.unproven && job.unopened.iter().any(|(r, _)| r == ref_id);
        run.say(
            None,
            Step::Playlist,
            StepState::Note,
            if job.unproven {
                "ProPresenter's API refuses this playlist with the new songs, so they are added through ProPresenter's own screen."
            } else {
                "ProPresenter's API refuses the copies it has not opened, so they are added through ProPresenter's own screen."
            },
        );

        // 1. the songs ProPresenter has opened: one write
        let opened: Vec<&(String, Value, String)> = job
            .added
            .iter()
            .filter(|(ref_id, _, _)| !unopened.iter().any(|(r, _)| r == ref_id))
            .collect();
        if !opened.is_empty() {
            let at = job.at.min(job.items.len());
            let mut list: Vec<Value> = job.items[..at].to_vec();
            list.extend(opened.iter().map(|(_, item, _)| item.clone()));
            list.extend(job.items[at..].iter().cloned());
            for (index, item) in list.iter_mut().enumerate() {
                if item.is_object() {
                    item["id"]["index"] = serde_json::json!(index);
                }
            }
            let put = retry_while_unauthorised(
                self.timing.authorise_tries,
                self.timing.authorise_wait,
                |_| {},
                || self.api.put_playlist(&job.plan.playlist.id, &list),
            )
            .await;
            // Refused without the unopened copies too: an entry that was already there can be the cause (a deck that was just made), so
            // nothing is known against the songs. Nothing was written: all of them go in through the screen.
            let refused = matches!(put, Err(ApiError::NotFound));
            if refused {
                run.say(
                    None,
                    Step::Playlist,
                    StepState::Note,
                    "ProPresenter refused that write too, so every new song is added through its own screen.",
                );
                unopened = job
                    .added
                    .iter()
                    .map(|(ref_id, item, _)| (ref_id.clone(), item_name(item)))
                    .collect();
            } else if let Err(error) = put {
                let backup = report.backup.as_deref().unwrap_or_default();
                let message = format!(
                    "{} Look at the playlist in ProPresenter; it is saved as it was at {backup}.",
                    error.words()
                );
                run.say(None, Step::Playlist, StepState::Failed, error.words());
                for (ref_id, _, _) in job.added {
                    if let Some(result) = results.iter_mut().find(|r| &r.ref_id == ref_id) {
                        result.status = SongStatus::NotLoaded;
                        result.text =
                            "Not added: ProPresenter did not take the new playlist.".into();
                    }
                }
                return Ok((ApplyOutcome::PlaylistFailed, message));
            }
            if !refused {
                report.playlist_changed = true;
                run.say(
                    None,
                    Step::Playlist,
                    StepState::Done,
                    format!(
                        "Wrote the playlist with {} song(s) ProPresenter has opened.",
                        opened.len()
                    ),
                );
                self.repair_arrangements(
                    run,
                    job.items,
                    &job.plan.playlist.id,
                    &job.plan.playlist.name,
                    report,
                )
                .await;
            }
        }
        let is_unopened = |ref_id: &str| unopened.iter().any(|(r, _)| r == ref_id);
        // The names in the playlist before the song being placed, in plan order: what its row is dragged to follow.
        let mut placed: Vec<String> = job.items[..job.at.min(job.items.len())]
            .iter()
            .map(item_name)
            .collect();

        // 2. the others, one by one
        // A song the screen could not add does not end the job when ProPresenter's state is known (the playlist read back is
        // unchanged and nothing went live): the next song is tried with the same safe steps. It ends it when the state is not known.
        let mut stopped: Option<String> = None;
        // What was put on the output while a screen step ran (BUILD-22D): ends every screen step after it, and clears nothing.
        let mut hazard: Option<String> = None;
        let mut said_select = false;
        // The reason that holds for every screen step (locked, no open window, no permission), once it was met: the songs that are left
        // wait with its words, the job says it once.
        let mut blocked: Option<Block> = None;
        let mut screen_done: Vec<(String, String)> = Vec::new();
        // Why one song could not be added while the job went on: (`ref_id`, the words).
        let mut failed: Vec<(String, String)> = Vec::new();
        // Why the screen could not move a song it added: (`ref_id`, the script's words).
        let mut not_moved: Vec<(String, String)> = Vec::new();
        let mut kept: Vec<(String, Value, String)> = Vec::new();
        for (ref_id, item, arrangement) in job.added {
            let name = item_name(item);
            if !is_unopened(ref_id) {
                placed.push(name);
                kept.push((ref_id.clone(), item.clone(), arrangement.clone()));
                continue;
            }
            if stopped.is_some() {
                continue;
            }
            if let Err(why) = guard.check() {
                stopped = Some(why);
                continue;
            }
            // Asked again before every song: the screen can lock in the middle of a long job (the display sleeps).
            if let Err(block) = self.step_gate(&mut watch).await {
                if block.is_screen() {
                    run.say(
                        Some(ref_id),
                        Step::Playlist,
                        StepState::Failed,
                        block.words(),
                    );
                    stopped = Some(block.words());
                    blocked = Some(block);
                } else {
                    stopped = Some(block.text);
                }
                continue;
            }
            // Selecting the library makes ProPresenter list the song's row; best effort, the add checks what it finds.
            // It is best effort, but when it did not work its real reason is said once in the job (it is often the one that explains
            // why the add that follows fails).
            let selected = self.host.select_library(library_of(job.plan, ref_id)).await;
            let said = match &selected {
                Ok(outcome) if !outcome.tried => outcome.detail.clone(),
                Ok(_) => None,
                Err(error) => Some(error.words()),
            };
            if let Some(block) = match said {
                Some(said) => self.screen_reason_of(&said).await,
                None => None,
            } {
                run.say(
                    Some(ref_id),
                    Step::Playlist,
                    StepState::Failed,
                    block.words(),
                );
                stopped = Some(block.words());
                blocked = Some(block);
                continue;
            }
            match selected {
                Ok(outcome) if !outcome.tried && !said_select => {
                    said_select = true;
                    run.say(
                        Some(ref_id),
                        Step::Playlist,
                        StepState::Note,
                        super::apply::select_words(&outcome),
                    );
                }
                _ => {}
            }
            // A clear screen: anything live now was put there by the library selection. A live screen is the guard's to watch (its step
            // gate was asked just now).
            let early = if watch.is_none() {
                self.output_hazard(&name).await
            } else {
                None
            };
            if let Some(words) = early {
                run.say(
                    Some(ref_id),
                    Step::Playlist,
                    StepState::Failed,
                    words.clone(),
                );
                failed.push((ref_id.clone(), words.clone()));
                hazard = Some(words.clone());
                stopped = Some(words);
                continue;
            }
            // A short settle after the library was selected; the list before the add is only read, so it needs no long wait (BUILD-23A).
            tokio::time::sleep(self.timing.read_back / 10).await;
            let before = match self.api.playlist(&job.plan.playlist.id).await {
                Ok(value) => items_of(&value),
                Err(error) => {
                    stopped = Some(error.words());
                    continue;
                }
            };
            let after = placed.last().cloned();
            run.say(
                Some(ref_id),
                Step::Playlist,
                StepState::Running,
                running_words(&name),
            );
            let asked = ScreenAdd {
                library: library_of(job.plan, ref_id).to_string(),
                item: name.clone(),
                playlist: playlist_name.clone(),
                playlist_index: u32::try_from(place).unwrap_or(u32::MAX),
                playlists: u32::try_from(playlists.len()).unwrap_or(u32::MAX),
                libraries: u32::try_from(libraries.len()).unwrap_or(u32::MAX),
                after,
            };
            // By the titles of the Add to list, with no key; the arrow keys only with a clear screen.
            let added = self
                .host
                .playlist_add_by_screen_titles(&asked, watch.is_none())
                .await;
            // Right after the step, before anything is read or decided: did something reach the outputs?
            let live = self.step_hazard(&mut watch, &name).await;
            // The script's own refusal (no menu, the row not on screen, ...): it pressed nothing, and the playlist says whether the
            // song is in anyway.
            let mut script_said: Option<LinkError> = None;
            match added {
                Ok(Some(why)) => {
                    // The song is in the playlist; the script says why it could not move it. Said in the job row, never dropped.
                    run.say(
                        Some(ref_id),
                        Step::Playlist,
                        StepState::Note,
                        format!("\"{name}\": Added, but not moved: {why}"),
                    );
                    not_moved.push((ref_id.clone(), why));
                }
                Ok(None) => {}
                Err(error @ LinkError::Screen { .. }) => script_said = Some(error),
                Err(error) => {
                    // macOS refused, no answer in time, another job has the screen: ProPresenter's state is not known.
                    let reason = self.screen_reason_of(&error.words()).await;
                    let words = live.clone().unwrap_or_else(|| {
                        reason.as_ref().map_or_else(|| error.words(), Block::words)
                    });
                    if live.is_none() {
                        blocked = reason.or(blocked);
                    }
                    if live.is_some() {
                        run.say(
                            Some(ref_id),
                            Step::Playlist,
                            StepState::Failed,
                            words.clone(),
                        );
                        hazard = Some(words.clone());
                    }
                    failed.push((ref_id.clone(), words.clone()));
                    stopped = Some(words);
                    continue;
                }
            }
            // The playlist is read until it shows the one new song, for at most `read_back` (BUILD-23A: it used to wait the whole time).
            let now = match self
                .read_playlist_until(&job.plan.playlist.id, |now| {
                    classify_add(&before, now, &name) == AddCheck::AsWanted
                })
                .await
            {
                Ok(items) => items,
                Err(error) => {
                    stopped = Some(live.clone().unwrap_or_else(|| error.words()));
                    if live.is_some() {
                        hazard = live.clone();
                    }
                    continue;
                }
            };
            match classify_add(&before, &now, &name) {
                AddCheck::AsWanted => {}
                AddCheck::Unchanged => {
                    // Not added, and nothing in the playlist changed. With nothing live either, the next song is tried.
                    let words = match (&live, &script_said) {
                        (Some(live), _) => format!("{live} The song was not added."),
                        // The local script reached its deadline or the paired helper cut it off. Do not try the next song:
                        // it may be as slow and the menu might still be open.
                        (None, Some(error)) if is_slow(error) => {
                            let words = format!("{} The song was not added.", error.words());
                            stopped = Some(words.clone());
                            words
                        }
                        (None, Some(error)) => match self.screen_reason_of(&error.words()).await {
                            // The screen cannot be used at all: said in the words of the job, and the songs left wait.
                            Some(block) => {
                                let words = block.words();
                                stopped = Some(words.clone());
                                blocked = Some(block);
                                words
                            }
                            None => format!(
                                "{} The song was not added; nothing was triggered.",
                                error.words()
                            ),
                        },
                        (None, None) => format!(
                            "ProPresenter's playlist \"{playlist_name}\" did not get \"{name}\" as one new item (it has {} item(s), it had {}). The song was not added; nothing was triggered.",
                            now.len(),
                            before.len()
                        ),
                    };
                    run.say(
                        Some(ref_id),
                        Step::Playlist,
                        StepState::Failed,
                        words.clone(),
                    );
                    failed.push((ref_id.clone(), words));
                    if let Some(live) = live {
                        hazard = Some(live.clone());
                        stopped = Some(live);
                    }
                    continue;
                }
                AddCheck::Other => {
                    let words = format!(
                        "ProPresenter's playlist \"{playlist_name}\" did not get \"{name}\" as one new item (it has {} item(s), it had {}). Look at ProPresenter's playlists; nothing more was done.",
                        now.len(),
                        before.len()
                    );
                    failed.push((ref_id.clone(), words.clone()));
                    if let Some(live) = live {
                        hazard = Some(live);
                    }
                    stopped = Some(words);
                    continue;
                }
            }
            if let Some(error) = &script_said {
                run.say(
                    Some(ref_id),
                    Step::Playlist,
                    StepState::Note,
                    format!(
                        "\"{name}\": the screen script said \"{}\", but the playlist has the song.",
                        error.words()
                    ),
                );
            }
            run.say(
                Some(ref_id),
                Step::Playlist,
                StepState::Done,
                format!("\"{name}\" is in the playlist."),
            );
            placed.push(name.clone());
            screen_done.push((ref_id.clone(), arrangement.clone()));
            kept.push((ref_id.clone(), item.clone(), arrangement.clone()));
            report.playlist_changed = true;
            if let Some(words) = live {
                // The song is in, but something is live: no further step is made.
                run.say(
                    Some(ref_id),
                    Step::Playlist,
                    StepState::Failed,
                    words.clone(),
                );
                hazard = Some(words.clone());
                stopped = Some(words);
            }
        }

        // 3. the songs' results
        for (ref_id, name) in &unopened {
            let Some(result) = results.iter_mut().find(|r| &r.ref_id == ref_id) else {
                continue;
            };
            if screen_done.iter().any(|(r, _)| r == ref_id) {
                result.status = SongStatus::Added;
                result.code = None;
                result.text = if known(ref_id) {
                    "Added to the playlist through ProPresenter's own screen (its API does not take a copy it has not opened).".into()
                } else {
                    "Added to the playlist through ProPresenter's own screen (its API refused the list).".into()
                };
            } else if let Some(block) = blocked.as_ref().filter(|block| {
                failed
                    .iter()
                    .find(|(r, _)| r == ref_id)
                    .is_none_or(|(_, words)| *words == block.words())
            }) {
                // The screen cannot be used: the song waits, in the words of the job.
                block.wait_result(result);
            } else {
                result.status = SongStatus::NotLoaded;
                result.code = known(ref_id).then(|| "not_opened".to_string());
                // Its own reason when the screen tried it; else the one that ended the job before its turn.
                let why = failed
                    .iter()
                    .find(|(r, _)| r == ref_id)
                    .map(|(_, words)| words.clone())
                    .or_else(|| stopped.clone())
                    .unwrap_or_default();
                result.text = format!(
                    "{why} {}",
                    if known(ref_id) {
                        not_opened_text(
                            name,
                            &playlist_name,
                            &format!("{} library", library_of(job.plan, ref_id)),
                        )
                    } else {
                        UNEXPLAINED_TEXT.to_string()
                    }
                )
                .trim()
                .to_string();
            }
        }
        for (ref_id, _, _) in job.added {
            if !is_unopened(ref_id) {
                if let Some(result) = results.iter_mut().find(|r| &r.ref_id == ref_id) {
                    result.status = SongStatus::Added;
                    result.text = "Added to the playlist.".into();
                }
            }
        }

        // 3b. select every song the screen added (one single click each), before the read-back says how it went
        let to_select: Vec<SelectTarget> = kept
            .iter()
            .enumerate()
            .filter(|(_, (ref_id, _, _))| screen_done.iter().any(|(r, _)| r == ref_id))
            .map(|(n, (ref_id, item, _))| SelectTarget {
                ref_id: ref_id.clone(),
                name: item_name(item),
                planned: job.at.min(job.items.len()) + n,
            })
            .collect();
        // Not opened until its click is confirmed, whatever ends the clicks before that.
        for target in &to_select {
            if let Some(result) = results.iter_mut().find(|r| r.ref_id == target.ref_id) {
                result.left = Some(Left {
                    why: NotReady::NotOpened,
                    again: true,
                });
            }
        }
        // Not when something went live: no further screen step is made then.
        if !to_select.is_empty() && hazard.is_none() {
            hazard = self
                .select_added(run, job, guard, &playlist_name, &to_select, results)
                .await;
        }

        // The new songs read the arrangement the plan gave them (AG-24 item 3b); set on the screen when they do not.
        if hazard.is_none() {
            let wanted: Vec<(String, String)> = kept
                .iter()
                .map(|(_, item, arrangement)| (item_name(item), arrangement.clone()))
                .collect();
            self.settle_arrangements(
                run,
                &job.plan.playlist.id,
                &job.plan.playlist.name,
                &wanted,
                report,
            )
            .await;
        }

        // 4. read it back and say what differs
        run.say(
            None,
            Step::ReadBack,
            StepState::Running,
            "Reading the playlist back from ProPresenter.",
        );
        let at = job.at.min(job.items.len());
        let mut expected_list: Vec<Value> = job.items[..at].to_vec();
        let mut expected: Vec<String> = Vec::new();
        for (_, item, arrangement) in &kept {
            expected_list.push(item.clone());
            expected.push(arrangement.clone());
        }
        expected_list.extend(job.items[at..].iter().cloned());
        for (index, item) in expected_list.iter_mut().enumerate() {
            if item.is_object() {
                item["id"]["index"] = serde_json::json!(index);
            }
        }
        let in_place = |back: &[Value], n: usize, name: &str, arrangement: &str| {
            back.get(at + n).is_some_and(|got| {
                item_name(got) == name
                    && got["presentation_info"]["arrangement_name"]
                        .as_str()
                        .unwrap_or_default()
                        == arrangement
            })
        };
        // Read until the playlist is as planned, for at most `read_back` (BUILD-23A: it used to wait the whole time first).
        let mut back = self
            .read_playlist_until(&job.plan.playlist.id, |b| {
                compare(&expected_list, at, &expected, b).is_empty()
            })
            .await;
        // A song the screen added that the read-back shows in the wrong place is moved ONCE more before it is reported: it is
        // already in the playlist, so only the drag is tried (the script selects the playlist again first). The item above it in
        // the plan is what it must follow.
        for (n, (ref_id, item, arrangement)) in kept.iter().enumerate() {
            let name = item_name(item);
            if !screen_done.iter().any(|(r, _)| r == ref_id)
                || back
                    .as_ref()
                    .is_ok_and(|b| in_place(b, n, &name, arrangement))
            {
                continue;
            }
            let Some(above) = (at + n)
                .checked_sub(1)
                .and_then(|i| expected_list.get(i))
                .map(item_name)
            else {
                continue;
            };
            let free = match watch.as_mut() {
                None => self.screen_is_free().await.is_ok(),
                Some(watching) => watching.before_step().await.is_ok(),
            };
            if hazard.is_some() || guard.check().is_err() || !free {
                continue;
            }
            run.say(
                Some(ref_id),
                Step::Playlist,
                StepState::Note,
                format!("\"{name}\" is not in its place after the first try: moving it once more."),
            );
            let again = ScreenAdd {
                library: library_of(job.plan, ref_id).to_string(),
                item: name.clone(),
                playlist: playlist_name.clone(),
                playlist_index: u32::try_from(place).unwrap_or(u32::MAX),
                playlists: u32::try_from(playlists.len()).unwrap_or(u32::MAX),
                libraries: u32::try_from(libraries.len()).unwrap_or(u32::MAX),
                after: Some(above),
            };
            let moved = self.host.playlist_move_by_screen(&again).await;
            if let Some(words) = self.step_hazard(&mut watch, &name).await {
                run.say(
                    Some(ref_id),
                    Step::Playlist,
                    StepState::Failed,
                    words.clone(),
                );
                hazard = Some(words);
            }
            match moved {
                Ok(Some(why)) => {
                    run.say(
                        Some(ref_id),
                        Step::Playlist,
                        StepState::Note,
                        format!("\"{name}\": the second try could not move it either: {why}"),
                    );
                    not_moved.retain(|(r, _)| r != ref_id);
                    not_moved.push((ref_id.clone(), why));
                }
                Ok(None) => {}
                Err(error) => {
                    run.say(
                        Some(ref_id),
                        Step::Playlist,
                        StepState::Note,
                        format!(
                            "\"{name}\": the second try could not be made: {}",
                            error.words()
                        ),
                    );
                }
            }
            back = self
                .read_playlist_until(&job.plan.playlist.id, |b| {
                    in_place(b, n, &name, arrangement)
                })
                .await;
            if back
                .as_ref()
                .is_ok_and(|b| in_place(b, n, &name, arrangement))
            {
                not_moved.retain(|(r, _)| r != ref_id);
                run.say(
                    Some(ref_id),
                    Step::Playlist,
                    StepState::Done,
                    format!("\"{name}\" is in its place after the second try."),
                );
            }
        }
        let differences = match &back {
            Ok(back) => compare(&expected_list, at, &expected, back),
            Err(error) => vec![format!(
                "The playlist could not be read back: {}",
                error.words()
            )],
        };
        report.differences.extend(differences);
        if let Some(words) = &hazard {
            // Said once in the differences too, so the outcome is never a plain "Done".
            report.differences.push(words.clone());
        }
        let left = unopened.len() - screen_done.len();
        // A song counts as added only when the read-back shows it in the place the plan gave it, with its arrangement.
        for (n, (ref_id, item, arrangement)) in kept.iter().enumerate() {
            let name = item_name(item);
            let right = back
                .as_ref()
                .is_ok_and(|b| in_place(b, n, &name, arrangement));
            if right {
                continue;
            }
            if let Some(result) = results.iter_mut().find(|r| &r.ref_id == ref_id) {
                if result.status == SongStatus::Added {
                    result.status = SongStatus::Failed;
                    result.code = Some("not_in_place".into());
                    result.text = format!(
                        "\"{name}\" is not where the plan put it in the playlist \"{playlist_name}\" (or ProPresenter's playlist could not be checked). Look at the playlist in ProPresenter."
                    );
                    if let Some((_, why)) = not_moved.iter().find(|(r, _)| r == ref_id) {
                        result
                            .text
                            .push_str(&format!(" Added, but not moved: {why}"));
                    }
                    screen_done.retain(|(r, _)| r != ref_id);
                }
            }
        }
        if let Ok(back) = &back {
            let copies: Vec<(String, String)> = kept
                .iter()
                .filter(|(ref_id, _, _)| {
                    library_of(job.plan, ref_id) == crate::link::PLAYBACK_LIBRARY
                })
                .map(|(ref_id, item, _)| (ref_id.clone(), item_name(item)))
                .collect();
            let checked = job
                .added
                .iter()
                .filter_map(|(r, item, _)| {
                    let uuid = item["id"]["uuid"].as_str().filter(|u| !u.is_empty())?;
                    Some((r.clone(), uuid.to_string()))
                })
                .collect();
            let older = self
                .rows_of_older_files(back, &copies, &checked, results)
                .await;
            report.differences.extend(older);
            screen_done.retain(|(r, _)| {
                !results
                    .iter()
                    .any(|x| &x.ref_id == r && x.code.as_deref() == Some(super::OLD_COPY_CODE))
            });
        }
        let is_added = |ref_id: &str| {
            results
                .iter()
                .any(|r| r.ref_id == ref_id && r.status == SongStatus::Added)
        };
        let total = kept.iter().filter(|(r, _, _)| is_added(r)).count();
        let by_screen = screen_done.len();
        let mut message = format!(
            "Added {total} song(s) to the playlist \"{playlist_name}\" ({by_screen} of them through ProPresenter's own screen)"
        );
        // Every reason, each with its song, then the one that ended the job when it is none of them.
        let mut reasons: Vec<String> = Vec::new();
        for (ref_id, name) in &unopened {
            if screen_done.iter().any(|(r, _)| r == ref_id) {
                continue;
            }
            if let Some((_, words)) = failed.iter().find(|(r, _)| r == ref_id) {
                reasons.push(format!("\"{name}\": {words}"));
            }
        }
        if let Some(words) = &stopped {
            if !failed.iter().any(|(_, w)| w.contains(words.as_str())) {
                reasons.push(words.clone());
            }
        }
        let why_all = reasons.join(" ");
        if left > 0 {
            match &blocked {
                // The screen cannot be used: the songs done are reported, the ones left wait, and the reason is said once.
                Some(block) => {
                    message.push_str(&format!("; {left} left for the screen. {}", block.words()))
                }
                None => message.push_str(&format!("; {left} could not be added: {why_all}")),
            }
        }
        if let Some(words) = &hazard {
            if !message.contains(words.as_str()) {
                message = format!("{words} {message}");
            }
        }
        if total == 0 && left > 0 {
            // Not one song went in: this is not a finished job.
            run.say(
                None,
                Step::ReadBack,
                StepState::Failed,
                "No song could be added to the playlist.",
            );
            let why = match &blocked {
                Some(block) => block.words(),
                None => why_all.clone(),
            };
            return Ok((
                // Something live on the outputs is not a "press Try again" case: it stops and is looked at.
                if hazard.is_some() {
                    ApplyOutcome::Stopped
                } else if blocked.is_some() {
                    ApplyOutcome::ScreenBlocked
                } else {
                    ApplyOutcome::NeedsLibraryOpen
                },
                format!("No song was added to the playlist \"{playlist_name}\". {why}")
                    .trim()
                    .to_string(),
            ));
        }
        if blocked.is_some() && left > 0 && hazard.is_none() {
            run.say(
                None,
                Step::ReadBack,
                StepState::Failed,
                format!("{left} song(s) are left for the screen."),
            );
            return Ok((ApplyOutcome::ScreenBlocked, message));
        }
        if report.differences.is_empty() {
            run.say(
                None,
                Step::ReadBack,
                StepState::Done,
                "The playlist reads back as planned.",
            );
            message.push_str(" and read it back: all as planned.");
            Ok((ApplyOutcome::Done, message))
        } else {
            run.say(
                None,
                Step::ReadBack,
                StepState::Failed,
                format!("{} difference(s) found.", report.differences.len()),
            );
            message.push_str(&format!(
                ", but ProPresenter shows {} difference(s) from the plan.",
                report.differences.len()
            ));
            Ok((ApplyOutcome::DoneWithDifferences, message))
        }
    }
}

/// A song the screen added, whose row is to be selected: its `ref_id`, its row's name and the place the plan gave it.
struct SelectTarget {
    ref_id: String,
    name: String,
    planned: usize,
}

/// The playlist, the row's name and the index the plan wrote must all match.
fn focus_is(focused: &FocusedItem, playlist_id: &str, target: &SelectTarget) -> bool {
    focused.playlist_uuid.eq_ignore_ascii_case(playlist_id)
        && focused.item_name == target.name
        && focused.item_index == target.planned
}

/// What a person is told when the click on a song's row could not be confirmed. Facts and the two remedies that worked, no cause.
pub fn unconfirmed_words(title: &str) -> String {
    format!(
        "ProPresenter may refuse to show {title} until you click it once in the playlist, or restart ProPresenter."
    )
}

/// Adds a warning to a song's row after any earlier one, so nothing already said on the row is lost.
pub(super) fn warn_row(results: &mut [SongResult], ref_id: &str, words: String) {
    if let Some(result) = results.iter_mut().find(|r| r.ref_id == ref_id) {
        result.warning = Some(match result.warning.take() {
            Some(earlier) => format!("{earlier} {words}"),
            None => words,
        });
    }
}

impl AddSongs {
    /// Selects the row of every song the screen added, one single click each (nothing is shown or triggered), and confirms each click
    /// with ProPresenter's focused playlist item. Never an error: a click that is not confirmed is a warning on the song, and nothing
    /// runs while something is live, the screen is locked, a song plays, or the computer cannot do it.
    async fn select_added(
        &self,
        run: &Run<'_>,
        job: &ScreenJob<'_>,
        guard: &dyn Guard,
        playlist_name: &str,
        targets: &[SelectTarget],
        results: &mut [SongResult],
    ) -> Option<String> {
        let say = |ref_id: Option<&str>, state: StepState, text: String| {
            run.say(ref_id, Step::Playlist, state, text);
        };
        for (n, target) in targets.iter().enumerate() {
            let title = results
                .iter()
                .find(|r| r.ref_id == target.ref_id)
                .map_or_else(|| target.name.clone(), |r| r.title.clone());
            let asked = ScreenSelect {
                playlist: playlist_name.to_string(),
                item: target.name.clone(),
            };
            let mut confirmed = false;
            let mut clicked = false;
            let mut window_words: Option<String> = None;
            // One click, and one more when the first was not confirmed.
            for attempt in 1..=2 {
                let started = std::time::Instant::now();
                // Reuse the other screen steps' guard immediately before either click.
                let skip = if let Err(why) = guard.check() {
                    Some(why)
                } else {
                    self.screen_problem().await.map(|block| block.words())
                };
                if let Some(why) = skip {
                    log_screen_step("select_item", &why, started.elapsed());
                    say(
                        None,
                        StepState::Note,
                        format!(
                            "Did not complete playlist selection for {} song(s): {why}",
                            targets.len() - n
                        ),
                    );
                    // The songs not yet selected are still in, but ProPresenter may refuse them until a person clicks each once.
                    // Still a success: the warning is a line on the row, never a failure.
                    for rest in &targets[n..] {
                        let title = results
                            .iter()
                            .find(|r| r.ref_id == rest.ref_id)
                            .map_or_else(|| rest.name.clone(), |r| r.title.clone());
                        warn_row(results, &rest.ref_id, unconfirmed_words(&title));
                    }
                    return None;
                }
                let selected = self.host.select_item_by_screen(&asked).await;
                note_own_step(&*self.host).await;
                // BUILD-22D: right after the click, before anything is asked of ProPresenter: did something reach the outputs?
                if let Some(words) = self.output_hazard(&target.name).await {
                    log_screen_step("select_item", &words, started.elapsed());
                    say(Some(&target.ref_id), StepState::Failed, words.clone());
                    if let Some(result) = results.iter_mut().find(|r| r.ref_id == target.ref_id) {
                        result.warning = Some(match result.warning.take() {
                            Some(earlier) => format!("{earlier} {words}"),
                            None => words.clone(),
                        });
                    }
                    return Some(words);
                }
                match selected {
                    Ok(()) => clicked = true,
                    Err(error @ (LinkError::CannotImport(_) | LinkError::Busy(_))) => {
                        // Nothing was clicked and a second try would say the same: this computer does not do it.
                        log_screen_step("select_item", &error.words(), started.elapsed());
                        say(
                            None,
                            StepState::Note,
                            format!(
                                "Did not select the new songs in the playlist: {}",
                                error.words()
                            ),
                        );
                        return None;
                    }
                    Err(error) => {
                        log_screen_step(
                            "select_item",
                            &format!("attempt {attempt}: {}", error.words()),
                            started.elapsed(),
                        );
                        window_words = match self.screen_reason_of(&error.words()).await {
                            Some(block) => Some(block.words()),
                            None => main_window_words(&error).map(str::to_string),
                        };
                        continue;
                    }
                }
                let focused = self.api.focused_item().await;
                confirmed =
                    matches!(&focused, Ok(Some(f)) if focus_is(f, &job.plan.playlist.id, target));
                let seen = match &focused {
                    Ok(Some(f)) => format!("focused \"{}\" at {}", f.item_name, f.item_index),
                    Ok(None) => "nothing is focused".to_string(),
                    Err(error) => error.words(),
                };
                log_screen_step(
                    "select_item",
                    &format!("attempt {attempt}: clicked; /playlist/focused says {seen}; confirmed {confirmed}"),
                    started.elapsed(),
                );
                if confirmed {
                    break;
                }
            }
            if clicked {
                let song = LoadedSong {
                    name: &target.name,
                    playlist: Some((&job.plan.playlist.id, playlist_name)),
                    uuid: None,
                };
                let refused = match self.settle_authorization(song, guard).await {
                    Authorized::Yes { pressed } => {
                        if pressed && !confirmed {
                            confirmed = matches!(self.api.focused_item().await,
                                Ok(Some(f)) if focus_is(&f, &job.plan.playlist.id, target));
                        }
                        None
                    }
                    Authorized::No(why) => Some(Left { why, again: false }),
                    // The message may come a moment after the click: the row is clicked again later.
                    Authorized::Unseen => Some(Left {
                        why: NotReady::NotAuthorized,
                        again: true,
                    }),
                    Authorized::Later(why) => {
                        log_screen_step("authorize", &why, std::time::Duration::ZERO);
                        Some(Left {
                            why: NotReady::NotAuthorized,
                            again: true,
                        })
                    }
                    Authorized::Hazard(words) => {
                        say(Some(&target.ref_id), StepState::Failed, words.clone());
                        warn_row(results, &target.ref_id, words.clone());
                        return Some(words);
                    }
                };
                if let Some(result) = results.iter_mut().find(|r| r.ref_id == target.ref_id) {
                    no_longer_refused(&mut result.warning, &title);
                    if refused.is_some() {
                        result.left = refused;
                    }
                }
                if let Some(left) = refused {
                    let words = left.why.words(&title);
                    say(Some(&target.ref_id), StepState::Note, words.clone());
                    warn_row(results, &target.ref_id, words);
                    continue;
                }
            }
            if confirmed {
                if let Some(result) = results.iter_mut().find(|r| r.ref_id == target.ref_id) {
                    result.left = None;
                }
                say(
                    Some(&target.ref_id),
                    StepState::Done,
                    format!("Selected \"{title}\" in the playlist so ProPresenter loads it."),
                );
            } else {
                let words = unconfirmed_words(&title);
                say(
                    Some(&target.ref_id),
                    StepState::Note,
                    if clicked {
                        format!("Selected \"{title}\" in the playlist, but ProPresenter did not say it is selected. {words}")
                    } else {
                        match window_words {
                            Some(extra) => format!(
                                "Could not select \"{title}\" in the playlist. {extra} {words}"
                            ),
                            None => {
                                format!("Could not select \"{title}\" in the playlist. {words}")
                            }
                        }
                    },
                );
                if let Some(result) = results.iter_mut().find(|r| r.ref_id == target.ref_id) {
                    result.warning = Some(match result.warning.take() {
                        Some(earlier) => format!("{earlier} {words}"),
                        None => words,
                    });
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{classify_add, menu_problem, running_words, warn_row, AddCheck};
    use crate::link::api::{LibraryRef, PlaylistRef};
    use serde_json::{json, Value};

    /// The job's row names the limit without promising a self-stop on a paired helper.
    #[test]
    fn the_row_of_a_song_added_on_screen_says_how_long_the_step_may_take() {
        let said = running_words("Holy (2)");
        assert!(
            said.starts_with("Adding \"Holy (2)\" through ProPresenter's screen."),
            "{said}"
        );
        assert!(said.contains("up to 5 minutes"), "{said}");
        assert!(!said.contains("stops itself"), "{said}");
    }

    fn items(names: &[&str]) -> Vec<Value> {
        names.iter().map(|n| json!({"id": {"name": n}})).collect()
    }

    /// BUILD-22D: "Holy Forever" is the start of "Holy Forever (1)". Names are compared whole, so a copy is told from its original.
    #[test]
    fn a_song_name_that_starts_another_is_never_mistaken_for_it_when_the_playlist_is_read_back() {
        let before = items(&["Worship", "Holy Forever"]);
        // The copy came in: exactly one new item with its own name.
        let with_copy = items(&["Worship", "Holy Forever", "Holy Forever (1)"]);
        assert_eq!(
            classify_add(&before, &with_copy, "Holy Forever (1)"),
            AddCheck::AsWanted
        );
        // The original again is NOT the copy: one more item, but not the one asked for.
        let with_original = items(&["Worship", "Holy Forever", "Holy Forever"]);
        assert_eq!(
            classify_add(&before, &with_original, "Holy Forever (1)"),
            AddCheck::Other
        );
        // And the other way round.
        let before = items(&["Worship", "Holy Forever (1)"]);
        let with_original = items(&["Worship", "Holy Forever (1)", "Holy Forever"]);
        assert_eq!(
            classify_add(&before, &with_original, "Holy Forever"),
            AddCheck::AsWanted
        );
        assert_eq!(
            classify_add(
                &before,
                &items(&["Worship", "Holy Forever (1)", "Holy Forever (1)"]),
                "Holy Forever"
            ),
            AddCheck::Other
        );
    }

    #[test]
    fn an_unchanged_playlist_is_told_from_one_that_changed_in_another_way() {
        let before = items(&["Worship", "Message"]);
        assert_eq!(
            classify_add(&before, &before, "Song (1)"),
            AddCheck::Unchanged
        );
        // The same number of items in another order or with another name: not known, so not "unchanged".
        assert_eq!(
            classify_add(&before, &items(&["Message", "Worship"]), "Song (1)"),
            AddCheck::Other
        );
        // One item fewer.
        assert_eq!(
            classify_add(&before, &items(&["Worship"]), "Song (1)"),
            AddCheck::Other
        );
        assert_eq!(
            classify_add(
                &before,
                &items(&["Worship", "Message", "Other"]),
                "Song (1)"
            ),
            AddCheck::Other
        );
    }

    fn playlist(name: &str, folder: Option<&str>) -> PlaylistRef {
        PlaylistRef {
            uuid: name.into(),
            name: name.into(),
            folder: folder.map(str::to_string),
        }
    }
    fn library(name: &str) -> LibraryRef {
        LibraryRef {
            uuid: name.into(),
            name: name.into(),
        }
    }

    #[test]
    fn the_add_to_list_is_only_chosen_by_keys_when_the_counts_look_right() {
        let libs = [library("Songs"), library("Playback")];
        let plain = [playlist("A", None), playlist("B", None)];
        assert_eq!(menu_problem(&plain, 1, &libs, &["Playback"]), None);
        // A playlist in a folder: nothing is tried.
        let folder = [playlist("A", None), playlist("B", Some("Old"))];
        assert!(menu_problem(&folder, 0, &libs, &["Playback"])
            .unwrap()
            .contains("folders"));
        // No Playback library listed, no library at all, an absurd count, a place that is not there.
        assert!(menu_problem(&plain, 0, &[library("Songs")], &["Playback"]).is_some());
        assert!(menu_problem(&plain, 0, &[], &["Playback"]).is_some());
        let many: Vec<LibraryRef> = (0..31).map(|n| library(&format!("L{n}"))).collect();
        assert!(menu_problem(&plain, 0, &many, &["Playback"]).is_some());
        assert!(menu_problem(&plain, 2, &libs, &["Playback"]).is_some());
        // A song that goes in as it is is looked for in Songs (BUILD-22C): that library must be listed, Playback need not be.
        assert_eq!(
            menu_problem(&plain, 1, &[library("Songs")], &["Songs"]),
            None
        );
        assert!(menu_problem(&plain, 1, &[library("Playback")], &["Songs"]).is_some());
    }

    fn row(ref_id: &str, warning: Option<&str>) -> crate::link::add_songs::SongResult {
        crate::link::add_songs::SongResult {
            auto_presenter: crate::follow::prepare::AutoPresenterVerdict {
                works: true,
                code: "ready".into(),
                text: String::new(),
                advice: None,
                fix: None,
                template: None,
                fix_words: None,
                lines: None,
            },
            ref_id: ref_id.into(),
            title: ref_id.into(),
            status: crate::link::add_songs::SongStatus::Added,
            file: None,
            text: String::new(),
            code: None,
            guesses: Vec::new(),
            do_this: None,
            offer: None,
            warning: warning.map(str::to_string),
            left: None,
            via: None,
            template: None,
        }
    }

    /// AG-33: a warning already on the row stays, the new one follows it, and only the named row changes.
    #[test]
    fn a_new_warning_follows_the_one_already_on_the_row_and_touches_no_other_row() {
        let mut rows = [row("a", Some("Earlier.")), row("b", None)];
        warn_row(&mut rows, "a", "Later.".into());
        warn_row(&mut rows, "missing", "Never.".into());
        assert_eq!(rows[0].warning.as_deref(), Some("Earlier. Later."));
        assert_eq!(rows[1].warning, None);
        warn_row(&mut rows, "b", "Only.".into());
        assert_eq!(rows[1].warning.as_deref(), Some("Only."));
    }
}
