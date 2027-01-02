//! The copies an import could not have ProPresenter open (AG-42). ProPresenter answers 403 when a copy it has never opened is triggered, so
//! an import clicks each new row once; with something on screen it must not, and the row was left with a warning. Here those rows are
//! remembered, also over a restart, and opened later by the step Live mode uses ([`super::live::open_row`]), whether Live mode is on or off.
//!
//! A row is forgotten when ProPresenter has it open (whoever opened it) or when it is not in the playlist any more. After [`OPEN_TRIES`]
//! clicks that were not confirmed it stays in the list, for what Auto-Presenter says of the song, and only a person clicks it.
//!
//! A song that ProPresenter has not authorized with MultiTracks is in the same list. When Retry did not help it is not clicked any more;
//! when its message was not seen yet (nothing clicked its row, or something was on screen) it is clicked like the others. It is forgotten
//! once ProPresenter answers normally for it.

use super::live::{has_playlist, open_row};
use super::{engine, AgentGate, By, PlayingGuard, Rt};
use crate::live_mode::{tries_after, write_beside, Open, CARE_S, OPEN_TRIES};
use crate::runtime::Runtime;
use chrono::{DateTime, Duration as Span, Utc};
use serde::{Deserialize, Serialize};
use stagepilot_propresenter::link::add_songs::{
    AddSongs, ApplyReport, Guard, Left, NotReady, OwnRow,
};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

/// How often it looks whether a person opened one. Nothing is asked while no row waits.
const EVERY: Duration = Duration::from_secs(5);
/// The newest are kept.
const MAX_ROWS: usize = 60;

/// A row of a playlist whose copy ProPresenter has not opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Unopened {
    pub playlist_id: String,
    /// The copy's file, without `.pro`: the row's name.
    pub file: String,
    /// The presentation's uuid the row has.
    pub uuid: String,
    #[serde(default)]
    pub why: NotReady,
    /// The clicks that were not confirmed.
    #[serde(default)]
    pub tries: u8,
    /// The approved request that added it: what ends the request's job also ends the clicks for it.
    #[serde(default)]
    pub run: Option<String>,
}

#[derive(Default)]
struct State {
    rows: Vec<Unopened>,
    path: Option<PathBuf>,
    /// When the rows are cared for again; `None`: at the next look.
    next: Option<DateTime<Utc>>,
}

pub(crate) struct UnopenedRows(Mutex<State>);

impl UnopenedRows {
    /// `path`: the file beside the settings; `None` keeps the rows in memory (demo and tests). A damaged file remembers nothing.
    pub(crate) fn new(path: Option<PathBuf>) -> Self {
        let rows = path
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .map(|bytes| {
                serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                    tracing::warn!("unopened_rows_file_damaged_and_ignored");
                    Vec::new()
                })
            })
            .unwrap_or_default();
        Self(Mutex::new(State {
            rows,
            path,
            next: None,
        }))
    }

    /// Starts again from this file, as after a restart (tests).
    pub(crate) fn reopen(&self, path: PathBuf) {
        let again = Self::new(Some(path));
        *self.lock() = again.0.into_inner().unwrap_or_else(|p| p.into_inner());
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Changes the rows and writes the file when they are others.
    fn keep(&self, change: impl FnOnce(&mut Vec<Unopened>)) {
        let mut state = self.lock();
        let before = state.rows.clone();
        change(&mut state.rows);
        let extra = state.rows.len().saturating_sub(MAX_ROWS);
        state.rows.drain(..extra);
        if state.rows == before {
            return;
        }
        if let Some(path) = &state.path {
            if let Err(error) = write_beside(path, &state.rows) {
                tracing::warn!(%error, "unopened_rows_file_not_saved");
            }
        }
    }

    pub(crate) fn all(&self) -> Vec<Unopened> {
        self.lock().rows.clone()
    }

    fn remember(&self, rows: Vec<Unopened>) {
        self.keep(|kept| {
            for row in rows {
                kept.retain(|r| (&r.playlist_id, &r.file) != (&row.playlist_id, &row.file));
                kept.push(row);
            }
        });
        self.lock().next = None;
    }

    /// ProPresenter refuses this row: it is in the list from now on, whoever added it.
    pub(super) fn refused(&self, playlist_id: &str, file: &str, uuid: &str, why: NotReady) {
        let known = |r: &Unopened| r.playlist_id == playlist_id && r.file == file;
        self.keep(|rows| {
            if !rows.iter().any(known) {
                rows.push(Unopened {
                    playlist_id: playlist_id.into(),
                    file: file.into(),
                    uuid: uuid.into(),
                    why,
                    tries: 0,
                    run: None,
                });
            }
        });
    }

    fn forget(&self, gone: impl Fn(&Unopened) -> bool) {
        self.keep(|rows| rows.retain(|r| !gone(r)));
    }

    /// It is still one to click.
    pub(super) fn waits(&self, playlist_id: &str, file: &str) -> bool {
        self.lock()
            .rows
            .iter()
            .any(|r| r.playlist_id == playlist_id && r.file == file && r.tries < OPEN_TRIES)
    }

    /// What came of a click on this row, whoever made it.
    pub(super) fn tried(&self, playlist_id: &str, file: &str, came: &Open) {
        let this = |r: &Unopened| r.playlist_id == playlist_id && r.file == file;
        match came {
            Open::Done => self.forget(this),
            Open::Later(_) => {}
            Open::Refused(left) => self.keep(|rows| {
                for row in rows.iter_mut().filter(|r| this(r)) {
                    row.why = left.why;
                    row.tries = tries_after(row.tries, *left);
                }
            }),
            Open::Unsure(_) => self.keep(|rows| {
                for row in rows.iter_mut().filter(|r| this(r)) {
                    row.tries = row.tries.saturating_add(1);
                }
            }),
        }
    }

    /// Whether the rows are to be cared for now; then the next time is set.
    fn due(&self, now: DateTime<Utc>) -> bool {
        let mut state = self.lock();
        let due = state.next.is_none_or(|at| now >= at);
        if due {
            state.next = Some(now + Span::seconds(CARE_S));
        }
        due
    }
}

/// Remembers the rows this import added that ProPresenter cannot show yet. `run`: the approved request it was for. `live`: it was Live
/// mode's, which opens its rows itself; then only what ProPresenter refuses is kept, for what Auto-Presenter says of the song.
pub(super) async fn note(
    rt: &Runtime,
    engine: &AddSongs,
    playlist_id: &str,
    report: &ApplyReport,
    run: Option<String>,
    live: bool,
) {
    let left: Vec<(String, Left)> = report
        .songs
        .iter()
        .filter_map(|s| Some((s.file.clone()?, s.left?)))
        .filter(|(_, left)| !(live && left.again && left.why == NotReady::NotOpened))
        .collect();
    let files: Vec<String> = left.iter().map(|(file, _)| file.clone()).collect();
    if files.is_empty() {
        return;
    }
    match engine.own_rows(playlist_id, &files).await {
        Ok(rows) => rt.unopened_rows.remember(
            rows.into_iter()
                .filter_map(|row| {
                    let (_, left) = left.iter().find(|(file, _)| *file == row.file)?;
                    Some(Unopened {
                        playlist_id: playlist_id.into(),
                        file: row.file,
                        uuid: row.uuid,
                        why: left.why,
                        tries: if left.again { 0 } else { OPEN_TRIES },
                        run: run.clone(),
                    })
                })
                .collect(),
        ),
        Err(error) => tracing::warn!(error = %error.words(), "unopened_rows_not_remembered"),
    }
}

pub(crate) fn watch(rt: Weak<Runtime>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(EVERY).await;
            let Some(rt) = rt.upgrade() else { break };
            look(&rt, Utc::now()).await;
        }
    })
}

/// One look: what is open or gone is forgotten, and every [`CARE_S`] seconds the rest is opened, as far as the guards allow it.
pub(crate) async fn look(rt: &Arc<Runtime>, now: DateTime<Utc>) {
    let kept = &rt.unopened_rows;
    let rows = kept.all();
    if rows.is_empty() || rt.lyric_lines.stopping() || rt.propresenter_add_songs.job_running() {
        return;
    }
    let Ok(engine) = engine(rt, false).await else {
        return;
    };
    let came = |row: &Unopened, came: Open| {
        kept.tried(&row.playlist_id, &row.file, &came);
        rt.live_mode.tried(&row.playlist_id, &row.file, &came);
    };
    let (unopened, refused): (Vec<_>, Vec<_>) =
        rows.iter().partition(|r| r.why == NotReady::NotOpened);
    let uuids: Vec<String> = unopened.iter().map(|r| r.uuid.clone()).collect();
    for (uuid, why) in engine.seen_open(&uuids).await {
        for row in unopened.iter().filter(|r| r.uuid == uuid) {
            came(
                row,
                match why {
                    None => Open::Done,
                    Some(why) => Open::Refused(Left {
                        why,
                        again: why == NotReady::NotAuthorized,
                    }),
                },
            );
        }
    }
    if !kept.due(now) {
        return;
    }
    // That it is in ProPresenter's window does not say that ProPresenter shows it.
    for row in refused {
        if engine.authorized_again(&row.uuid).await {
            came(row, Open::Done);
        }
    }
    forget_gone(rt, &engine).await;
    for row in kept.all() {
        let gate = row.run.as_deref().map(|run| AgentGate::new(rt, run));
        let by = By::Unopened(gate);
        // Asked here too, so that a row that waits does not take the one place for a job.
        if row.tries >= OPEN_TRIES || PlayingGuard(rt.clone(), by.clone()).check().is_err() {
            continue;
        }
        let came = open_row(rt, by, &row.playlist_id, &row.file, &row.uuid).await;
        tracing::info!(row = %row.file, ?came, "unopened_row_cared_for");
    }
}

/// Forgets the rows that are not in their playlist any more. What cannot be read now proves nothing.
async fn forget_gone(rt: &Rt, engine: &AddSongs) {
    let kept = &rt.unopened_rows;
    let rows = kept.all();
    let playlists: BTreeSet<&str> = rows.iter().map(|r| r.playlist_id.as_str()).collect();
    for id in playlists {
        let here: Vec<OwnRow> = rows
            .iter()
            .filter(|r| r.playlist_id == id)
            .map(|r| OwnRow {
                file: r.file.clone(),
                uuid: r.uuid.clone(),
            })
            .collect();
        let left = match has_playlist(rt, id).await {
            Ok(true) => match engine.rows_left(id, &here).await {
                Ok(left) => left,
                Err(_) => continue,
            },
            Ok(false) => Vec::new(),
            Err(_) => continue,
        };
        kept.forget(|r| {
            r.playlist_id == id
                && here.iter().any(|h| h.file == r.file && h.uuid == r.uuid)
                && !left.iter().any(|l| l.file == r.file && l.uuid == r.uuid)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(n: usize) -> Unopened {
        Unopened {
            playlist_id: "P".into(),
            file: format!("Song ({n})"),
            uuid: format!("U-{n}"),
            why: NotReady::NotOpened,
            tries: 0,
            run: None,
        }
    }

    #[test]
    fn the_list_and_the_tries_are_bounded_and_a_damaged_file_remembers_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("unopened-rows.json");
        let kept = UnopenedRows::new(Some(path.clone()));
        kept.remember((0..MAX_ROWS + 5).map(row).collect());
        assert_eq!(kept.all().len(), MAX_ROWS);
        assert_eq!(kept.all()[0], row(5), "the oldest go first");
        // Only a click that was not confirmed is a try.
        for _ in 0..OPEN_TRIES {
            assert!(kept.waits("P", "Song (7)"));
            kept.tried("P", "Song (7)", &Open::Later("on screen".into()));
            kept.tried("P", "Song (7)", &Open::Unsure("?".into()));
        }
        assert!(!kept.waits("P", "Song (7)"));
        assert!(kept.waits("P", "Song (8)"));
        // It stays for the person, also after a restart, and goes when it is open.
        let again = UnopenedRows::new(Some(path.clone()));
        assert_eq!(again.all(), kept.all());
        again.tried("P", "Song (7)", &Open::Done);
        assert!(!again.all().iter().any(|r| r.file == "Song (7)"));
        std::fs::write(&path, b"[{").unwrap();
        assert!(UnopenedRows::new(Some(path)).all().is_empty());
    }
}
