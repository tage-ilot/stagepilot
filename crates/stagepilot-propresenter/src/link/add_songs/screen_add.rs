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
    compare, library_of, not_opened_text, ApplyOutcome, ApplyReport, Guard, Run, SongResult,
    SongStatus, Step, StepState,
};
use super::plan::{item_name, items_of};
use super::{AddSongs, Plan};
use crate::link::api::{retry_while_unauthorised, FocusedItem};
use crate::link::screen::{log_screen_step, main_window_words};
use crate::link::{LinkError, ScreenAdd, ScreenSelect};
use serde_json::Value;

/// Why the screen fallback was not even started. Nothing was touched; the normal refusal stands, with the reason added.
pub(super) struct Unavailable(pub(super) Option<String>);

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
            .map_err(|e| Unavailable(Some(e.words())))?;
        if !info.os.eq_ignore_ascii_case("macOS") {
            return Err(Unavailable(None));
        }
        if !info.can_import {
            return Err(Unavailable(Some(info.import_blocker.unwrap_or_else(
                || "StagePilot is not allowed to control ProPresenter on screen.".into(),
            ))));
        }
        if let Some(block) = self.screen_problem().await {
            return Err(Unavailable(Some(format!(
                "{} {}",
                block.text, block.do_this
            ))));
        }
        let playlists = self
            .api
            .playlists()
            .await
            .map_err(|e| Unavailable(Some(e.words())))?;
        let Some(place) = playlists
            .iter()
            .position(|p| p.uuid.eq_ignore_ascii_case(&job.plan.playlist.id))
        else {
            return Err(Unavailable(Some(
                "ProPresenter does not list the playlist any more.".into(),
            )));
        };
        // The Add to list is chosen by the arrow keys: the libraries come first, then the playlists in ProPresenter's order. A
        // folder of playlists or counts that do not look right would send the choice somewhere else (a library!), so nothing is tried.
        let libraries = self
            .api
            .libraries()
            .await
            .map_err(|e| Unavailable(Some(e.words())))?;
        // The row is looked for in the library the song is in: Playback for a copy, Songs for a song that goes in as it is.
        let mut needed: Vec<&str> = job
            .unopened
            .iter()
            .map(|(ref_id, _)| library_of(job.plan, ref_id))
            .collect();
        needed.sort_unstable();
        needed.dedup();
        if let Some(why) = menu_problem(&playlists, place, &libraries, &needed) {
            return Err(Unavailable(Some(why)));
        }
        let playlist_name = job.plan.playlist.name.clone();
        let is_unopened = |ref_id: &str| job.unopened.iter().any(|(r, _)| r == ref_id);
        run.say(
            None,
            Step::Playlist,
            StepState::Note,
            "ProPresenter's API refuses the copies it has not opened, so they are added through ProPresenter's own screen.",
        );

        // 1. the songs ProPresenter has opened: one write
        let opened: Vec<&(String, Value, String)> = job
            .added
            .iter()
            .filter(|(ref_id, _, _)| !is_unopened(ref_id))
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
            if let Err(error) = put {
                run.say(None, Step::Playlist, StepState::Failed, error.words());
                for (ref_id, _, _) in job.added {
                    if let Some(result) = results.iter_mut().find(|r| &r.ref_id == ref_id) {
                        result.status = SongStatus::NotLoaded;
                        result.text =
                            "Not added: ProPresenter did not take the new playlist.".into();
                    }
                }
                return Ok((
                    ApplyOutcome::PlaylistFailed,
                    format!(
                        "{} Look at the playlist in ProPresenter; it is saved as it was at {}.",
                        error.words(),
                        report.backup.clone().unwrap_or_default()
                    ),
                ));
            }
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
        }
        // The names in the playlist before the song being placed, in plan order: what its row is dragged to follow.
        let mut placed: Vec<String> = job.items[..job.at.min(job.items.len())]
            .iter()
            .map(item_name)
            .collect();

        // 2. the others, one by one
        let mut stopped: Option<String> = None;
        let mut said_select = false;
        let mut screen_done: Vec<(String, String)> = Vec::new();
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
            if let Err(failed) = self.screen_is_free().await {
                stopped = Some(failed.text);
                continue;
            }
            // Selecting the library makes ProPresenter list the song's row; best effort, the add checks what it finds.
            // It is best effort, but when it did not work its real reason is said once in the job (it is often the one that explains
            // why the add that follows fails).
            match self.host.select_library(library_of(job.plan, ref_id)).await {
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
            tokio::time::sleep(self.timing.read_back).await;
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
                format!("Adding \"{name}\" through ProPresenter's screen."),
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
            match self.host.playlist_add_by_screen(&asked).await {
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
                Err(error) => {
                    stopped = Some(error.words());
                    continue;
                }
            }
            tokio::time::sleep(self.timing.read_back).await;
            let now = match self.api.playlist(&job.plan.playlist.id).await {
                Ok(value) => items_of(&value),
                Err(error) => {
                    stopped = Some(error.words());
                    continue;
                }
            };
            let count = |items: &[Value]| items.iter().filter(|i| item_name(i) == name).count();
            if now.len() != before.len() + 1 || count(&now) != count(&before) + 1 {
                stopped = Some(format!(
                    "ProPresenter's playlist \"{playlist_name}\" did not get \"{name}\" as one new item (it has {} item(s), it had {}). Look at ProPresenter's playlists; nothing more was done.",
                    now.len(),
                    before.len()
                ));
                continue;
            }
            run.say(
                Some(ref_id),
                Step::Playlist,
                StepState::Done,
                format!("\"{name}\" is in the playlist."),
            );
            placed.push(name);
            screen_done.push((ref_id.clone(), arrangement.clone()));
            kept.push((ref_id.clone(), item.clone(), arrangement.clone()));
            report.playlist_changed = true;
        }

        // 3. the songs' results
        for (ref_id, name) in job.unopened {
            let Some(result) = results.iter_mut().find(|r| &r.ref_id == ref_id) else {
                continue;
            };
            if screen_done.iter().any(|(r, _)| r == ref_id) {
                result.status = SongStatus::Added;
                result.code = None;
                result.text =
                    "Added to the playlist through ProPresenter's own screen (its API does not take a copy it has not opened).".into();
            } else {
                result.status = SongStatus::NotLoaded;
                result.code = Some("not_opened".into());
                let why = stopped.clone().unwrap_or_default();
                result.text = format!(
                    "{why} {}",
                    not_opened_text(
                        name,
                        &playlist_name,
                        &format!("{} library", library_of(job.plan, ref_id)),
                    )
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
        if !to_select.is_empty() {
            self.select_added(run, job, guard, &playlist_name, &to_select, results)
                .await;
        }

        // 4. read it back and say what differs
        run.say(
            None,
            Step::ReadBack,
            StepState::Running,
            "Reading the playlist back from ProPresenter.",
        );
        tokio::time::sleep(self.timing.read_back).await;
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
        let read_back = || async {
            self.api
                .playlist(&job.plan.playlist.id)
                .await
                .map(|value| items_of(&value))
        };
        let in_place = |back: &[Value], n: usize, name: &str, arrangement: &str| {
            back.get(at + n).is_some_and(|got| {
                item_name(got) == name
                    && got["presentation_info"]["arrangement_name"]
                        .as_str()
                        .unwrap_or_default()
                        == arrangement
            })
        };
        let mut back = read_back().await;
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
            if guard.check().is_err() || self.screen_is_free().await.is_err() {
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
            match self.host.playlist_move_by_screen(&again).await {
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
            tokio::time::sleep(self.timing.read_back).await;
            back = read_back().await;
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
        let left = job.unopened.len() - screen_done.len();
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
        if left > 0 {
            message.push_str(&format!(
                "; {left} could not be added: {}",
                stopped.clone().unwrap_or_default()
            ));
        }
        if total == 0 && left > 0 {
            // Not one song went in: this is not a finished job.
            run.say(
                None,
                Step::ReadBack,
                StepState::Failed,
                "No song could be added to the playlist.",
            );
            let why = stopped.clone().unwrap_or_default();
            return Ok((
                ApplyOutcome::NeedsLibraryOpen,
                format!("No song was added to the playlist \"{playlist_name}\". {why}")
                    .trim()
                    .to_string(),
            ));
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
fn unconfirmed_words(title: &str) -> String {
    format!(
        "ProPresenter may refuse to show {title} until you click it once in the playlist, or restart ProPresenter."
    )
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
    ) {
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
            let mut window_words: Option<&'static str> = None;
            // One click, and one more when the first was not confirmed.
            for attempt in 1..=2 {
                let started = std::time::Instant::now();
                // Reuse the existing precondition, requiring every layer off immediately before either click.
                let skip = if let Err(why) = guard.check() {
                    Some(why)
                } else {
                    self.screen_problem_with_layers(true)
                        .await
                        .map(|block| block.text)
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
                    return;
                }
                match self.host.select_item_by_screen(&asked).await {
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
                        return;
                    }
                    Err(error) => {
                        log_screen_step(
                            "select_item",
                            &format!("attempt {attempt}: {}", error.words()),
                            started.elapsed(),
                        );
                        window_words = main_window_words(&error);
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
            if confirmed {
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
    }
}

#[cfg(test)]
mod tests {
    use super::menu_problem;
    use crate::link::api::{LibraryRef, PlaylistRef};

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
}
