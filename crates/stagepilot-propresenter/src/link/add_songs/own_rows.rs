//! Two steps for the playlist rows StagePilot itself added (AG-38, Live mode). Both are apart from [`AddSongs::run`]: the new copy is in the
//! playlist and read back before either starts, so whatever stops here, the song is there.
//!
//! * [`AddSongs::swap_own_row`]: the newest copy of a song takes the place of the row an earlier copy has. Only a row that is still exactly
//!   what StagePilot wrote is touched (name, presentation, arrangement, once in the playlist), never one whose presentation is on screen,
//!   and the playlist is saved first.
//! * [`AddSongs::open_own_row`]: ProPresenter answers 403 when a copy it has not opened yet is triggered. One click on its row opens it in
//!   the editor and changes no output: the step the screen add already makes ([`super::screen_add`]), here for a copy that the playlist
//!   write put in. It is checked with two reads: the row is the focused one, and ProPresenter gives the presentation.

use super::authorize::{Authorized, Left, LoadedSong, NoClick, NotReady};
use super::plan::{item_name, items_of};
use super::{AddSongs, Guard, PLAYBACK_ARRANGEMENT};
use crate::link::api::ApiError;
use crate::link::playlist_steps::{
    entries, moved, note_own_step, put_loses_nothing, repair_arrangements, Entry,
    Guard as ScreenGuard, Steps,
};
use crate::link::screen::AuthorizePanel;
use crate::link::{LinkError, ScreenSelect};
use serde_json::{json, Value};

/// A playlist row as StagePilot left it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnRow {
    /// The copy's file, without `.pro`: the row's name.
    pub file: String,
    /// The presentation's uuid the row had.
    pub uuid: String,
}

/// What came of taking an older row out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Swapped {
    /// The new copy is where the old row was, and the old row is out.
    Done,
    /// Not now (on screen, a song plays, someone uses the computer): nothing was touched, ask again later.
    Later(String),
    /// The old row is not in the playlist any more: nothing to do.
    Gone,
    /// It is not safe: the old row stays, and why.
    NotSafe(String),
}

/// What came of opening a new row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opened {
    /// ProPresenter has it open.
    Open,
    /// Nothing was clicked: the screen cannot be used now.
    Later(String),
    /// It was clicked (or could not be) and ProPresenter did not say that it is open.
    Unsure(String),
    /// ProPresenter loaded it and refuses it. Unless it may be tried `again`, only a person can do more.
    Refused(Left),
}

/// The one row with this name, or how many there are.
fn only(rows: &[Entry], name: &str) -> Result<usize, usize> {
    let mut found = rows
        .iter()
        .enumerate()
        .filter(|(_, e)| !e.is_header() && e.name == name)
        .map(|(at, _)| at);
    match (found.next(), found.count()) {
        (Some(at), 0) => Ok(at),
        (None, _) => Err(0),
        (Some(_), more) => Err(more + 1),
    }
}

impl AddSongs {
    /// The rows of these copies as the playlist has them now (a copy that is not in it, or twice, is left out).
    pub async fn own_rows(
        &self,
        playlist_id: &str,
        files: &[String],
    ) -> Result<Vec<OwnRow>, ApiError> {
        let rows = entries(&items_of(&self.api.playlist(playlist_id).await?));
        Ok(files
            .iter()
            .filter_map(|file| {
                let at = only(&rows, file).ok()?;
                Some(OwnRow {
                    file: file.clone(),
                    uuid: rows[at].uuid.clone(),
                })
            })
            .collect())
    }

    /// Whether this presentation is on ProPresenter's screens now. An answer that cannot be read counts as yes.
    async fn row_is_live(&self, uuid: &str) -> Option<String> {
        let unknown = || {
            Some("StagePilot could not read what ProPresenter is showing, so the old row stays for now.".to_string())
        };
        match self.api.layers().await {
            Ok(layers) if !layers.slide => return None,
            Ok(_) => {}
            Err(_) => return unknown(),
        }
        match self.api.active_presentation_identity().await {
            Ok(Some(active)) if active.uuid.eq_ignore_ascii_case(uuid) => {
                Some("It is on screen now.".to_string())
            }
            Ok(Some(_)) => None,
            // A slide shows and ProPresenter does not say whose.
            Ok(None) | Err(_) => unknown(),
        }
    }

    /// Takes the row `old` out; the row of `new_file` takes its place when StagePilot added that one too (`move_new`).
    pub async fn swap_own_row(
        &self,
        playlist_id: &str,
        old: &OwnRow,
        new_file: &str,
        move_new: bool,
        guard: &dyn Guard,
    ) -> Swapped {
        if let Err(why) = guard.check() {
            return Swapped::Later(why);
        }
        let value = match self.api.playlist(playlist_id).await {
            Ok(value) => value,
            Err(error) => return Swapped::Later(error.words()),
        };
        let items = items_of(&value);
        let rows = entries(&items);
        let at_old = match only(&rows, &old.file) {
            Ok(at) => at,
            Err(0) => return Swapped::Gone,
            Err(_) => {
                return Swapped::NotSafe(format!(
                    "\"{}\" is in the playlist more than once.",
                    old.file
                ))
            }
        };
        if !rows[at_old].uuid.eq_ignore_ascii_case(&old.uuid)
            || rows[at_old].arrangement != PLAYBACK_ARRANGEMENT
        {
            return Swapped::NotSafe(format!(
                "\"{}\" is not as StagePilot added it: someone changed it.",
                old.file
            ));
        }
        let at_new = match only(&rows, new_file) {
            Ok(at) if rows[at].arrangement == PLAYBACK_ARRANGEMENT => at,
            _ => {
                return Swapped::NotSafe(format!(
                    "The new copy \"{new_file}\" could not be checked in the playlist."
                ))
            }
        };
        if let Some(why) = self.row_is_live(&old.uuid).await {
            return Swapped::Later(why);
        }
        let playlist_name = value["id"]["name"].as_str().unwrap_or_default().to_string();
        let playlist_name = match playlist_name.is_empty() {
            false => playlist_name,
            true => match self.api.playlists().await {
                Ok(list) => list
                    .into_iter()
                    .find(|p| p.uuid.eq_ignore_ascii_case(playlist_id))
                    .map(|p| p.name)
                    .unwrap_or_default(),
                Err(error) => return Swapped::Later(error.words()),
            },
        };
        if let Err(why) = self.write_backup(&playlist_name, &value) {
            return Swapped::NotSafe(why);
        }
        if put_loses_nothing(&*self.host, &*self.api, &items)
            .await
            .is_ok()
        {
            match self
                .swap_by_write(
                    playlist_id,
                    &playlist_name,
                    &items,
                    (at_old, at_new),
                    move_new,
                )
                .await
            {
                Some(done) => return done,
                // ProPresenter refuses a list that holds a presentation it has just made: its own screen takes it.
                None => tracing::info!(row = %old.file, "own_row_swap_by_screen"),
            }
        }
        self.swap_by_screen(playlist_id, &playlist_name, old, new_file, move_new)
            .await
    }

    /// One write of the whole playlist. `None`: ProPresenter refused it (404) and nothing was changed.
    async fn swap_by_write(
        &self,
        playlist_id: &str,
        playlist_name: &str,
        items: &[Value],
        (at_old, at_new): (usize, usize),
        move_new: bool,
    ) -> Option<Swapped> {
        let mut list = items.to_vec();
        if move_new {
            let new = list[at_new].clone();
            list[at_old] = new;
            list.remove(at_new);
        } else {
            list.remove(at_old);
        }
        for (index, item) in list.iter_mut().enumerate() {
            if item.is_object() {
                item["id"]["index"] = json!(index);
            }
        }
        match self.api.put_playlist(playlist_id, &list).await {
            Ok(()) => {}
            Err(ApiError::NotFound) => return None,
            Err(error) => {
                return Some(Swapped::NotSafe(format!(
                    "{} Look at the playlist in ProPresenter.",
                    error.words()
                )))
            }
        }
        let (left, _) =
            repair_arrangements(&*self.host, &*self.api, playlist_id, playlist_name, &list).await;
        if !left.is_empty() {
            return Some(Swapped::NotSafe(left.join(" ")));
        }
        let wanted = entries(&list);
        let back = self
            .read_playlist_until(playlist_id, |now| entries(now) == wanted)
            .await;
        Some(match back {
            Ok(now) if entries(&now) == wanted => Swapped::Done,
            _ => Swapped::NotSafe(
                "ProPresenter does not show the playlist as StagePilot wrote it. Look at it in ProPresenter; the playlist as it was is saved.".into(),
            ),
        })
    }

    /// The same on ProPresenter's own screen: the new row is dragged to the old one, then the old one is taken out, each read back.
    async fn swap_by_screen(
        &self,
        playlist_id: &str,
        playlist_name: &str,
        old: &OwnRow,
        new_file: &str,
        move_new: bool,
    ) -> Swapped {
        if let Err(why) = self.host.row_steps_available().await {
            return Swapped::NotSafe(why);
        }
        let guard = match ScreenGuard::begin(&*self.host, &*self.api).await {
            Ok(guard) => guard,
            Err(why) => return Swapped::Later(why),
        };
        let mut steps = Steps::new(&*self.host, &*self.api, guard, playlist_id, playlist_name);
        let mut now = match steps.read().await {
            Ok(now) => now,
            Err(stopped) => return Swapped::NotSafe(stopped.0),
        };
        let changed =
            || Swapped::NotSafe("The playlist changed while StagePilot looked at it.".into());
        let (Ok(at_old), Ok(at_new)) = (only(&now, &old.file), only(&now, new_file)) else {
            return changed();
        };
        if move_new && at_new != at_old {
            // Right behind the old row (in its place once that is gone).
            let to = if at_new > at_old { at_old + 1 } else { at_old };
            if to != at_new {
                debug_assert_eq!(moved(&now, at_new, to)[to].name, new_file);
                now = match steps.move_entry(&now, at_new, to).await {
                    Ok(now) => now,
                    Err(stopped) => return Swapped::NotSafe(stopped.0),
                };
            }
        }
        let Ok(at_old) = only(&now, &old.file) else {
            return changed();
        };
        if !now[at_old].uuid.eq_ignore_ascii_case(&old.uuid) {
            return changed();
        }
        // It may have gone on screen while the other row was moved.
        if let Some(why) = self.row_is_live(&old.uuid).await {
            return Swapped::Later(why);
        }
        match steps.remove_entry(&now, at_old).await {
            Ok(_) => Swapped::Done,
            Err(stopped) => Swapped::NotSafe(stopped.0),
        }
    }

    /// Which of these rows are in the playlist as StagePilot left them: the same name with the same presentation.
    pub async fn rows_left(
        &self,
        playlist_id: &str,
        rows: &[OwnRow],
    ) -> Result<Vec<OwnRow>, ApiError> {
        let now = entries(&items_of(&self.api.playlist(playlist_id).await?));
        let there = |row: &&OwnRow| {
            now.iter().any(|e| {
                !e.is_header() && e.name == row.file && e.uuid.eq_ignore_ascii_case(&row.uuid)
            })
        };
        Ok(rows.iter().filter(there).cloned().collect())
    }

    /// Which of these presentations ProPresenter has open now, whoever opened them: the one in its window and the one it showed last. Only
    /// reads. Nothing is said of the others: `GET /v1/presentation/{uuid}` is no proof for them. With why ProPresenter refuses it, when its
    /// window shows the authorize message in the song's place.
    pub async fn seen_open(&self, uuids: &[String]) -> Vec<(String, Option<NotReady>)> {
        let window = self.api.focused_presentation().await.ok().flatten();
        let shown = self.api.active_presentation().await.ok().flatten();
        let is = |named: &Option<String>, uuid: &str| {
            named
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case(uuid))
        };
        let mut open = Vec::new();
        for uuid in uuids {
            if is(&shown, uuid) {
                open.push((uuid.clone(), None));
            } else if is(&window, uuid) && self.is_open(uuid).await {
                let refused = match self.host.authorize_panel().await {
                    Ok(AuthorizePanel::Licence) => Some(NotReady::LicenceQuestion),
                    Ok(AuthorizePanel::Retry | AuthorizePanel::Unclear) => {
                        Some(NotReady::NotAuthorized)
                    }
                    Ok(AuthorizePanel::None) | Err(_) => None,
                };
                open.push((uuid.clone(), refused));
            }
        }
        open
    }

    /// Opens the copy `file` by one click on its row, and asks ProPresenter whether it has it open. Never while something is on screen or
    /// somebody uses the computer.
    pub async fn open_own_row(
        &self,
        playlist_id: &str,
        playlist_name: &str,
        file: &str,
        guard: &dyn Guard,
    ) -> Opened {
        let asked = ScreenSelect {
            playlist: playlist_name.to_string(),
            item: file.to_string(),
        };
        let mut said = String::from("ProPresenter did not say that the song is open.");
        let mut refused = false;
        for _ in 0..2 {
            let items = match self.api.playlist(playlist_id).await {
                Ok(value) => items_of(&value),
                Err(error) => return Opened::Later(error.words()),
            };
            let rows = entries(&items);
            let Ok(at) = only(&rows, file) else {
                return Opened::Unsure("Its row is not in the playlist once.".into());
            };
            debug_assert_eq!(item_name(&items[at]), file);
            // The last thing before the click.
            match self.may_click(guard).await {
                Ok(()) => {}
                Err(NoClick::Later(why)) => return Opened::Later(why),
                // That does not go away by itself, so it is no reason to wait for ever.
                Err(NoClick::Never(why)) => return Opened::Unsure(why),
            }
            let selected = self.host.select_item_by_screen(&asked).await;
            note_own_step(&*self.host).await;
            // Right after the click: did something reach the outputs? Then nothing more is clicked.
            if let Some(words) = self.output_hazard(file).await {
                return Opened::Unsure(words);
            }
            match selected {
                Ok(()) => {}
                Err(error @ (LinkError::CannotImport(_) | LinkError::Busy(_))) => {
                    return Opened::Unsure(error.words())
                }
                Err(error) => {
                    said = error.words();
                    continue;
                }
            }
            let song = LoadedSong {
                name: file,
                playlist: Some((playlist_id, playlist_name)),
                uuid: Some(&rows[at].uuid),
            };
            match self.settle_authorization(song, guard).await {
                Authorized::Yes { .. } => {}
                Authorized::No(why) => return Opened::Refused(Left { why, again: false }),
                // As long as ProPresenter never had it open, a click is what opens it: it is tried as often as any other.
                Authorized::Unseen => {
                    refused = true;
                    continue;
                }
                Authorized::Later(why) => return Opened::Later(why),
                Authorized::Hazard(words) => return Opened::Unsure(words),
            }
            let focused = matches!(self.api.focused_item().await, Ok(Some(f))
                if f.playlist_uuid.eq_ignore_ascii_case(playlist_id)
                    && f.item_name == file
                    && f.item_index == at);
            if focused && self.is_open(&rows[at].uuid).await {
                return Opened::Open;
            }
        }
        if refused {
            return Opened::Refused(Left {
                why: NotReady::NotAuthorized,
                again: true,
            });
        }
        Opened::Unsure(said)
    }

    /// ProPresenter answers 404 for a copy that StagePilot just made, also when it is open and plays. Then the presentation in its
    /// window counts. Any other refusal (403) is a no.
    async fn is_open(&self, uuid: &str) -> bool {
        match self.api.presentation_opened(uuid).await {
            Ok(true) => true,
            Ok(false) => matches!(self.api.focused_presentation().await,
                Ok(Some(open)) if open.eq_ignore_ascii_case(uuid)),
            Err(_) => false,
        }
    }
}
