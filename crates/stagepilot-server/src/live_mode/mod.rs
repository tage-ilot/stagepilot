//! Live mode (AG-38): StagePilot does by itself what a person does by hand when next week's setlist is loaded and changed in Playback.
//!
//! One saved switch, off by default. While it is on, one task looks every [`EVERY`]:
//!
//! 1. **Notice.** The picture is the open setlist: its songs, sections, keys and tempo. Only a setlist of the coming service plan is
//!    followed. When the picture has been the same for [`SETTLE_S`] and Playback is stopped, it acts; any change starts the wait again.
//! 2. **Do**, in this order: read the service plan again, save the song order, set the saved lyric lines, import the songs that are in the
//!    plan AND in the setlist, let the newest copy take the place of StagePilot's own older row, open the new copies, and tell
//!    Auto-Presenter where they are. Every step is the one a person's button uses ([`hands`]); nothing here writes anything itself.
//! 3. **Lengths.** [`LENGTHS_AFTER_H`] hours after the last change in the setlist (or the last time Playback played) the lengths go to
//!    Planning Center, once.
//!
//! This file is the decisions, with the time given from outside and everything else behind [`Hands`], so tests run them with a made-up
//! clock. What must outlive a restart is in one small file beside the settings ([`Saved`]): the playlist last used for an import (or the one
//! Live mode made because there was no import), the rows StagePilot added, the last activity and the lengths that wait.

mod hands;
#[cfg(test)]
mod tests;

use crate::lyric_lines::LiveLines;
use crate::runtime::Runtime;
use crate::validation::{http_error, ok, Json};
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use chrono::{DateTime, Duration as Span, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use stagepilot_propresenter::link::add_songs::{Left, NotReady};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

pub(crate) use hands::{note_added, note_import};

/// How often the task looks. The Library Link itself is asked no more often than for the rest of StagePilot (30 s).
const EVERY: Duration = Duration::from_secs(5);
/// The picture must have been the same this long.
const SETTLE_S: i64 = 60;
/// How long the lyric lines are waited for before the songs go in without them (they are set later, and the songs are made again).
const LINES_PATIENCE_S: i64 = 5 * 60;
const LINES_AGAIN_S: i64 = 20;
/// An import that did not work is tried this often in all, with these waits between.
const IMPORT_TRIES: u32 = 3;
const IMPORT_AGAIN_S: [i64; 2] = [60, 5 * 60];
/// How often a row that waits (on screen, not opened yet) is looked at again, and how often one is clicked in all.
pub(crate) const CARE_S: i64 = 60;
pub(crate) const OPEN_TRIES: u8 = 3;
const SWAP_TRIES: u8 = 15;
/// After this long without activity the lengths are written.
pub(crate) const LENGTHS_AFTER_H: i64 = 4;
const LENGTHS_TRIES: u32 = 3;
const LENGTHS_AGAIN_S: i64 = 10 * 60;
const MAX_ROWS: usize = 300;
const MAX_NOTES: usize = 12;

// ---- what is seen ----------------------------------------------------------------------------------------------------------------

/// One song of the open setlist.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SeenSong {
    /// Playback's number for the song in this setlist; `None`: it cannot be named.
    pub id: Option<i64>,
    pub content_id: Option<u64>,
    pub title: String,
    /// A MultiTracks song (not a soundbed or a click track).
    pub is_song: bool,
    pub key: Option<String>,
    /// StagePilot can read the key. The chords on the stage screen are transposed to it.
    pub key_known: bool,
    /// Key, tempo and sections with their times, as text: a difference is a change someone made.
    pub picture: String,
    /// It has sections to build the arrangement from.
    pub has_sections: bool,
    /// The Lyrics Bus choice and the slides the cues go to (not their times: Playback moves them when it loads the song).
    pub cues: String,
    /// The plan song it surely is (the item's id in the plan), and the length its countdown has.
    pub plan_item: Option<String>,
    pub length_s: Option<f64>,
    /// A person left the song out of the song order: its length is not written.
    pub length_skipped: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SeenPlan {
    pub id: String,
    pub service_type_id: Option<String>,
    pub date: NaiveDate,
}

/// The open setlist with the service plan it was compared with.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Look {
    pub setlist_id: i64,
    pub title: String,
    pub date: Option<NaiveDate>,
    pub plan: Option<SeenPlan>,
    /// The setlist is the plan's (its date, or a person chose it for this plan).
    pub is_the_plans: bool,
    pub songs: Vec<SeenSong>,
    /// What does not pair for sure, in words that name the plan song.
    pub unpaired: Vec<String>,
}

impl Look {
    /// What people change in Playback. The lyric cues are not in it (StagePilot sets them itself).
    fn base(&self) -> String {
        let songs: Vec<_> = self
            .songs
            .iter()
            .map(|s| json!([s.id, s.content_id, s.title, s.picture]))
            .collect();
        digest(&json!([self.setlist_id, songs]))
    }

    /// Everything an import is made from.
    fn full(&self) -> String {
        let songs: Vec<_> = self
            .songs
            .iter()
            .map(|s| json!([s.cues, s.plan_item, s.has_sections]))
            .collect();
        digest(&json!([self.base(), songs]))
    }

    /// The songs that may be imported: in the plan AND in the setlist, with what a copy needs. Nothing else ever is.
    fn wanted(&self) -> Vec<&SeenSong> {
        self.songs
            .iter()
            .filter(|s| s.plan_item.is_some() && s.is_song && s.has_sections && s.id.is_some())
            .collect()
    }

    /// Why this setlist is not followed.
    fn refused(&self, today: NaiveDate) -> Option<String> {
        if self.date.is_some_and(|d| d < today) {
            return Some(format!(
                "“{}” in Playback is from the past. Waiting for the coming setlist.",
                self.title
            ));
        }
        let Some(plan) = &self.plan else {
            return Some("Waiting for a service plan.".into());
        };
        if plan.date < today {
            return Some(
                "The loaded service plan is from the past. Waiting for the coming one.".into(),
            );
        }
        if !self.is_the_plans {
            return Some(format!(
                "“{}” in Playback is not the setlist of the service on {}. Choose it in Song order if it is.",
                self.title,
                plan.date.format("%B %-d")
            ));
        }
        if !self.songs.iter().any(|s| s.plan_item.is_some()) {
            return Some(format!(
                "No song of “{}” is in the service plan yet.",
                self.title
            ));
        }
        None
    }
}

fn digest(value: &Value) -> String {
    stagepilot_agent::proposals::sha(&value.to_string())
}

// ---- what is done ----------------------------------------------------------------------------------------------------------------

/// A song an import took care of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Placed {
    pub content_id: u64,
    pub title: String,
    /// The copy that plays what Playback plays now, without `.pro`.
    pub file: String,
}

/// What came of an import.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Imported {
    pub placed: Vec<Placed>,
    /// Songs that did not go in, and why, for a person.
    pub left: Vec<String>,
    /// One of them may work on another try.
    pub again: bool,
}

/// Why something did not happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stop {
    /// It goes away by itself: ask again, without counting.
    Later(String),
    /// It did not work: a counted try.
    Failed(String),
    /// Only a person can do something about it.
    Person(String),
}

/// What came of the older row of a song.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Swap {
    Done,
    Gone,
    Later(String),
    NotSafe(String),
}

/// What came of opening a new copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Open {
    Done,
    Later(String),
    Unsure(String),
    /// ProPresenter loaded it and refuses it. Unless it may be tried `again`, no further click helps, only a person.
    Refused(Left),
}

/// What a write of the lengths came to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Written {
    pub songs: usize,
    /// Lengths Planning Center kept, and why.
    pub left: Vec<String>,
}

pub(crate) type Counting<'a> = &'a (dyn Fn(usize, usize) + Send + Sync);

/// Everything Live mode reads and does, on the paths a person's buttons use.
#[async_trait]
pub(crate) trait Hands: Send + Sync {
    fn on(&self) -> bool;
    fn today(&self, now: DateTime<Utc>) -> NaiveDate;
    /// `1:40 AM` where the church is.
    fn clock(&self, at: DateTime<Utc>) -> String;
    /// `None`: StagePilot is not connected to Playback and cannot tell.
    fn playing(&self) -> Option<bool>;
    /// The service window: nothing is done by itself from the start of a service until it is over.
    fn window(&self, now: DateTime<Utc>) -> Result<(), String>;
    /// `Err`: the setlist cannot be read now. `fresh` asks Playback again whatever is held.
    async fn look(&self, fresh: bool) -> Result<Look, String>;
    async fn reload_plan(&self) -> Result<(), String>;
    /// Saves Playback's song order (the scan). `Err`: why it is not used.
    async fn save_order(&self) -> Result<(), String>;
    async fn lines(&self) -> LiveLines;
    /// ProPresenter has this playlist. `Err`: it cannot be read now.
    async fn has_playlist(&self, playlist_id: &str) -> Result<bool, String>;
    /// A new empty playlist for the songs of a setlist: its id and name.
    async fn new_playlist(&self, name: &str) -> Result<(String, String), Stop>;
    async fn import(
        &self,
        ids: &[i64],
        to: &LastImport,
        counting: Counting<'_>,
    ) -> Result<Imported, Stop>;
    async fn swap(&self, old: &OwnRow, new_file: &str, move_new: bool) -> Swap;
    async fn open(&self, row: &OwnRow) -> Open;
    /// Auto-Presenter works the songs out again, with the rows where they are now.
    async fn prepare_follow(&self, playlist_id: &str, files: BTreeSet<String>);
    /// What Auto-Presenter needs a person for, as it knows now.
    fn follow_notes(&self) -> Vec<String>;
    async fn write_lengths(&self, lengths: &Lengths) -> Result<Written, Stop>;
}

// ---- what is kept ----------------------------------------------------------------------------------------------------------------

/// Where a person's last import went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LastImport {
    pub playlist_id: String,
    /// The section's header; `None`: the end of the playlist.
    #[serde(default)]
    pub header: Option<String>,
}

/// The playlist Live mode made for the songs of one setlist, because no import said where they go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OwnPlaylist {
    pub setlist_id: i64,
    pub playlist_id: String,
    pub name: String,
}

/// A playlist row StagePilot added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OwnRow {
    pub setlist_id: i64,
    pub playlist_id: String,
    pub content_id: u64,
    pub title: String,
    pub file: String,
    pub uuid: String,
    /// ProPresenter has opened the copy, or it is not Live mode's to open.
    #[serde(default)]
    pub opened: bool,
    #[serde(default)]
    pub tries: u8,
    /// Why ProPresenter refuses it, when it said so.
    #[serde(default)]
    pub refused: Option<NotReady>,
    #[serde(default)]
    pub swap_tries: u8,
    /// The newer copy that takes its place, and whether StagePilot added that one's row too.
    #[serde(default)]
    pub replaced_by: Option<(String, bool)>,
    /// It could not be taken out safely: left for a person, and why.
    #[serde(default)]
    pub left: Option<String>,
}

/// The tries of a row ProPresenter refused: one more, or all of them when only a person can do more.
pub(crate) fn tries_after(tries: u8, left: Left) -> u8 {
    if left.again {
        tries.saturating_add(1)
    } else {
        OPEN_TRIES
    }
}

impl OwnRow {
    /// What came of a click on it.
    fn note_open(&mut self, came: &Open) {
        match came {
            Open::Done => self.opened = true,
            Open::Later(_) => {}
            Open::Unsure(_) => self.tries = self.tries.saturating_add(1),
            Open::Refused(left) => {
                self.refused = Some(left.why);
                self.tries = tries_after(self.tries, *left);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LengthsState {
    Waiting,
    Done,
    /// Not written, and why is in the words.
    Skipped,
}

/// The lengths that go to Planning Center, kept with everything the write needs (Playback may be off by then).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Lengths {
    pub plan_id: String,
    pub service_type_id: Option<String>,
    pub plan_date: NaiveDate,
    /// Seconds by the item's id in the plan. Only songs that are surely the plan's.
    pub items: BTreeMap<String, f64>,
    /// Why a song's length is not among them.
    pub skipped: Vec<String>,
    state: LengthsState,
    #[serde(default)]
    words: String,
    /// After the write: whose length did not go, and why.
    #[serde(default)]
    left: Vec<String>,
    #[serde(default)]
    tries: u32,
    #[serde(default)]
    next: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Saved {
    #[serde(default)]
    last_import: Option<LastImport>,
    /// Used only while there is no `last_import`.
    #[serde(default)]
    own_playlist: Option<OwnPlaylist>,
    #[serde(default)]
    rows: Vec<OwnRow>,
    /// The picture last seen, and the last activity.
    #[serde(default)]
    seen: Option<String>,
    #[serde(default)]
    activity: Option<DateTime<Utc>>,
    /// What the last finished run was made from, how many songs it placed and what it could not do.
    #[serde(default)]
    done: Option<String>,
    #[serde(default)]
    songs: usize,
    #[serde(default)]
    notes: Vec<String>,
    #[serde(default)]
    lengths: Option<Lengths>,
}

impl LastImport {
    fn end_of(playlist_id: String) -> Self {
        Self {
            playlist_id,
            header: None,
        }
    }
}

impl Saved {
    /// Where the songs of this setlist go, as far as it is known already.
    fn place(&self, setlist_id: i64) -> Option<LastImport> {
        self.last_import.clone().or_else(|| {
            self.own_playlist
                .as_ref()
                .filter(|own| own.setlist_id == setlist_id)
                .map(|own| LastImport::end_of(own.playlist_id.clone()))
        })
    }

    /// The setlist's rows in the playlist its songs go to now. Rows in another one (deleted, or used before a person chose this one) are
    /// not Live mode's business any more.
    fn rows_here(&self, setlist_id: i64) -> impl Iterator<Item = &OwnRow> {
        let to = self.place(setlist_id).map(|to| to.playlist_id);
        self.rows.iter().filter(move |r| {
            r.setlist_id == setlist_id && to.as_deref() == Some(r.playlist_id.as_str())
        })
    }
}

/// What only this run knows.
#[derive(Default)]
struct Mem {
    /// The picture now, and since when it has not changed.
    stable: Option<(String, DateTime<Utc>)>,
    /// The plan was read again and the song order saved for this picture; what is worth saying about it.
    prepared: Option<Vec<String>>,
    lines_since: Option<DateTime<Utc>>,
    tries: u32,
    next: Option<DateTime<Utc>>,
    waiting_for: Option<Line>,
    care: Option<DateTime<Utc>>,
}

impl Mem {
    fn forget_run(&mut self) {
        self.prepared = None;
        self.lines_since = None;
        self.tries = 0;
        self.next = None;
        self.waiting_for = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Off,
    Waiting,
    Working,
    Ready,
    NeedsPerson,
}

/// The one line under the switch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Line {
    pub state: Phase,
    pub text: String,
    /// The rest of what needs a person, one short sentence each.
    pub notes: Vec<String>,
}

fn line(state: Phase, text: impl Into<String>) -> Line {
    Line {
        state,
        text: text.into(),
        notes: vec![],
    }
}

/// `text`, or the first thing a person has to look at with the others behind it.
fn with_notes(text: String, mut notes: Vec<String>) -> Line {
    notes.dedup();
    notes.truncate(MAX_NOTES);
    if notes.is_empty() {
        line(Phase::Ready, text)
    } else {
        Line {
            state: Phase::NeedsPerson,
            text,
            notes,
        }
    }
}

fn songs_words(n: usize) -> String {
    if n == 1 {
        "1 song".into()
    } else {
        format!("{n} songs")
    }
}

// ---- the service -----------------------------------------------------------------------------------------------------------------

pub(crate) struct LiveMode {
    saved: Mutex<Saved>,
    path: Option<PathBuf>,
    mem: tokio::sync::Mutex<Mem>,
    line: Mutex<Line>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Writes one of the small files beside the settings, whole or not at all.
pub(crate) fn write_beside(path: &std::path::Path, what: &impl Serialize) -> std::io::Result<()> {
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, serde_json::to_vec_pretty(what)?)?;
    std::fs::rename(&temporary, path)
}

impl LiveMode {
    /// `path`: the file beside the settings; `None` keeps everything in memory (demo and tests). A damaged file remembers nothing.
    pub(crate) fn new(path: Option<PathBuf>) -> Self {
        let saved = path
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .map(|bytes| {
                serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                    tracing::warn!("live_mode_file_damaged_and_ignored");
                    Saved::default()
                })
            })
            .unwrap_or_default();
        Self {
            saved: Mutex::new(saved),
            path,
            mem: tokio::sync::Mutex::new(Mem::default()),
            line: Mutex::new(line(Phase::Waiting, "Looking at Playback…")),
        }
    }

    /// Changes what is kept and writes the file when it is another.
    fn keep(&self, change: impl FnOnce(&mut Saved)) {
        let mut saved = lock(&self.saved);
        let before = saved.clone();
        change(&mut saved);
        if *saved == before {
            return;
        }
        let extra = saved.rows.len().saturating_sub(MAX_ROWS);
        saved.rows.drain(..extra);
        let Some(path) = &self.path else {
            return;
        };
        if let Err(error) = write_beside(path, &*saved) {
            tracing::warn!(%error, "live_mode_file_not_saved");
        }
    }

    fn saved(&self) -> Saved {
        lock(&self.saved).clone()
    }

    fn say(&self, line: Line) {
        *lock(&self.line) = line;
    }

    /// A person's import started: Live mode puts the songs in the same place.
    pub(crate) fn remember_import(&self, playlist_id: &str, header: Option<&str>) {
        self.keep(|s| {
            s.last_import = Some(LastImport {
                playlist_id: playlist_id.into(),
                header: header.map(str::to_string),
            });
        });
    }

    /// StagePilot added these rows (any import: a person's, an approved request's, Live mode's own).
    pub(crate) fn remember_rows(&self, rows: Vec<OwnRow>) {
        self.keep(|s| {
            for row in rows {
                s.rows.retain(|r| {
                    (r.setlist_id, &r.playlist_id, &r.file)
                        != (row.setlist_id, &row.playlist_id, &row.file)
                });
                s.rows.push(row);
            }
        });
    }

    /// A row with this name is still one for Live mode to open.
    pub(crate) fn waits(&self, playlist_id: &str, file: &str) -> bool {
        lock(&self.saved).rows.iter().any(|r| {
            r.playlist_id == playlist_id && r.file == file && !r.opened && r.tries < OPEN_TRIES
        })
    }

    /// What came of a click on this row that was not Live mode's own, so that it makes none that is not needed.
    pub(crate) fn tried(&self, playlist_id: &str, file: &str, came: &Open) {
        self.keep(|s| {
            for row in s
                .rows
                .iter_mut()
                .filter(|r| r.playlist_id == playlist_id && r.file == file && !r.opened)
            {
                row.note_open(came);
            }
        });
    }

    /// Live mode's own line says of this song's row that it is not open.
    fn says_unopened(&self, title: &str) -> bool {
        lock(&self.saved)
            .rows
            .iter()
            .any(|r| r.title == title && !r.opened && r.replaced_by.is_none())
    }

    pub(crate) fn status(&self, on: bool) -> Value {
        let line = if on {
            lock(&self.line).clone()
        } else {
            line(Phase::Off, "")
        };
        json!({"enabled": on, "state": line.state, "text": line.text, "notes": line.notes})
    }

    /// Switched off: nothing waits any more, and switching it on looks at everything afresh. What StagePilot added stays known.
    fn forget(&self, mem: &mut Mem) {
        *mem = Mem::default();
        self.keep(|s| {
            *s = Saved {
                last_import: s.last_import.take(),
                own_playlist: s.own_playlist.take(),
                rows: std::mem::take(&mut s.rows),
                ..Saved::default()
            };
        });
        self.say(line(Phase::Waiting, "Looking at Playback…"));
    }

    /// One look, and what follows from it. A run (an import takes minutes) happens inside; only one tick runs at a time.
    pub(crate) async fn tick(&self, hands: &dyn Hands, now: DateTime<Utc>) {
        let Ok(mut mem) = self.mem.try_lock() else {
            return;
        };
        if !hands.on() {
            self.forget(&mut mem);
            return;
        }
        if hands.playing() == Some(true) {
            self.note_playing(now);
        }
        let mut said = self.follow(&mut mem, hands, now).await;
        if !hands.on() {
            self.forget(&mut mem);
            return;
        }
        if let Some(words) = self.lengths(hands, now).await {
            said.text = format!("{} {words}", said.text).trim().to_string();
            let left = self.saved().lengths.map(|l| l.left).unwrap_or_default();
            for note in left {
                if !said.notes.contains(&note) && said.notes.len() < MAX_NOTES {
                    said.notes.push(note);
                }
            }
            if said.state == Phase::Ready && !said.notes.is_empty() {
                said.state = Phase::NeedsPerson;
            }
        }
        self.say(said);
    }

    /// Playback plays: the four hours start again, while lengths wait for them. Written at most once a minute.
    fn note_playing(&self, now: DateTime<Utc>) {
        self.keep(|s| {
            let waits = s
                .lengths
                .as_ref()
                .is_some_and(|l| l.state == LengthsState::Waiting);
            if waits && s.activity.is_none_or(|at| now - at >= Span::seconds(60)) {
                s.activity = Some(now);
            }
        });
    }

    async fn follow(&self, mem: &mut Mem, hands: &dyn Hands, now: DateTime<Utc>) -> Line {
        let look = match hands.look(false).await {
            Ok(look) => look,
            Err(words) => return line(Phase::Waiting, words),
        };
        if let Some(words) = look.refused(hands.today(now)) {
            mem.stable = None;
            mem.forget_run();
            return line(Phase::Waiting, words);
        }
        self.note_picture(&look, now);
        let full = look.full();
        if mem.stable.as_ref().is_none_or(|(seen, _)| *seen != full) {
            mem.stable = Some((full.clone(), now));
            mem.forget_run();
        }
        let saved = self.saved();
        let key = done_key(&full, saved.place(look.setlist_id).as_ref());
        if saved.done.as_ref() == Some(&key) {
            return self.ready(mem, hands, &look, now).await;
        }
        if let Err(why) = hands.window(now) {
            return line(Phase::Waiting, why);
        }
        match hands.playing() {
            Some(false) => {}
            Some(true) => return line(Phase::Waiting, "Waiting for Playback to stop."),
            None => return line(Phase::Waiting, "Waiting for the connection to Playback."),
        }
        let since = mem.stable.as_ref().map_or(now, |(_, since)| *since);
        if now - since < Span::seconds(SETTLE_S) {
            return line(
                Phase::Waiting,
                "Playback changed. Waiting until nothing has changed for a minute.",
            );
        }
        if let (Some(next), Some(said)) = (mem.next, &mem.waiting_for) {
            if now < next {
                return said.clone();
            }
        }
        let said = self.run(mem, hands, look, now).await;
        mem.waiting_for = Some(said.clone());
        said
    }

    /// A change in the setlist is activity: the four hours start again and new lengths wait for them.
    fn note_picture(&self, look: &Look, now: DateTime<Utc>) {
        let base = look.base();
        self.keep(|s| {
            let other_plan =
                s.lengths.as_ref().map(|l| &l.plan_id) != look.plan.as_ref().map(|p| &p.id);
            let changed = s.seen.as_ref() != Some(&base);
            if changed || other_plan {
                s.activity = Some(now);
                s.seen = Some(base);
                s.lengths = lengths_of(look);
            } else if let Some(waiting) = s
                .lengths
                .as_mut()
                .filter(|l| l.state == LengthsState::Waiting)
            {
                // The plan may pair another song by now; that is no activity in Playback.
                if let Some(now) = lengths_of(look) {
                    waiting.items = now.items;
                    waiting.skipped = now.skipped;
                }
            }
        });
    }

    /// Everything a person would press, in order.
    async fn run(&self, mem: &mut Mem, hands: &dyn Hands, look: Look, now: DateTime<Utc>) -> Line {
        let base = look.base();
        let changed = || {
            line(
                Phase::Waiting,
                "Playback changed. Waiting until nothing has changed for a minute.",
            )
        };
        if mem.prepared.is_none() {
            let mut notes = Vec::new();
            self.say(line(Phase::Working, "Reading the service plan again."));
            if let Err(why) = hands.reload_plan().await {
                notes.push(format!("The service plan could not be read again: {why}"));
            }
            self.say(line(Phase::Working, "Saving the song order."));
            if let Err(why) = hands.save_order().await {
                notes.push(why);
            }
            mem.prepared = Some(notes);
        }
        let mut notes = mem.prepared.clone().unwrap_or_default();
        self.say(line(Phase::Working, "Checking the lyric lines."));
        match hands.lines().await {
            LiveLines::NoChoice | LiveLines::Done => {}
            LiveLines::Waiting(why) => {
                let since = *mem.lines_since.get_or_insert(now);
                if now - since < Span::seconds(LINES_PATIENCE_S) {
                    mem.next = Some(now + Span::seconds(LINES_AGAIN_S));
                    return line(Phase::Waiting, format!("Lyric lines: {why}"));
                }
                notes.push(format!("Lyric lines are not set yet: {why}"));
            }
            LiveLines::Stopped(why) => notes.push(format!("Lyric lines: {why}")),
        }
        // The steps above take a while and change the cues and maybe the plan: look again, and act only on the same picture.
        let look = match hands.look(true).await {
            Ok(look) => look,
            Err(words) => return line(Phase::Waiting, words),
        };
        if look.refused(hands.today(now)).is_some() || look.base() != base {
            mem.stable = None;
            mem.forget_run();
            return changed();
        }
        if hands.playing() != Some(false) {
            return line(Phase::Waiting, "Waiting for Playback to stop.");
        }
        let full = look.full();
        mem.stable = Some((full.clone(), now - Span::seconds(SETTLE_S)));

        notes.extend(song_notes(&look));
        let wanted = look.wanted();
        let ids: Vec<i64> = wanted.iter().filter_map(|s| s.id).collect();
        let to = match self.destination(hands, &look, !ids.is_empty()).await {
            Ok(to) => to,
            Err(Stop::Later(why) | Stop::Failed(why) | Stop::Person(why)) => {
                mem.next = Some(now + Span::seconds(IMPORT_AGAIN_S[0]));
                return line(Phase::Waiting, why);
            }
        };
        let to = &to;
        let imported = if ids.is_empty() {
            Imported::default()
        } else {
            let all = ids.len();
            let counting = |n: usize, of: usize| {
                self.say(line(
                    Phase::Working,
                    format!("Adding {n} of {of} to ProPresenter."),
                ));
            };
            counting(1, all);
            match hands.import(&ids, to, &counting).await {
                Ok(imported) => imported,
                Err(Stop::Later(why) | Stop::Failed(why)) => {
                    if let Some(again) = self.try_again(mem, now) {
                        return line(Phase::Waiting, format!("{why} {again}"));
                    }
                    notes.insert(0, why);
                    self.finish(&full, to, 0, notes);
                    return self.done_line(hands, &[]);
                }
                Err(Stop::Person(why)) => {
                    notes.insert(0, why);
                    self.finish(&full, to, 0, notes);
                    return self.done_line(hands, &[]);
                }
            }
        };

        self.mark_older_rows(&look, to, &imported.placed);
        self.care_for_rows(hands, look.setlist_id, to).await;
        let files = imported
            .placed
            .iter()
            .map(|p| format!("{}.pro", p.file))
            .collect();
        if !to.playlist_id.is_empty() {
            hands.prepare_follow(&to.playlist_id, files).await;
        }
        mem.care = Some(now + Span::seconds(CARE_S));

        // One song that did not work never stops the others; it is tried again a few times, then a person is asked.
        if imported.again {
            if let Some(again) = self.try_again(mem, now) {
                return line(
                    Phase::Waiting,
                    format!(
                        "{} in ProPresenter. {} {again}",
                        songs_words(imported.placed.len()),
                        imported.left.first().cloned().unwrap_or_default()
                    ),
                );
            }
        }
        notes.splice(0..0, imported.left);
        self.finish(&full, to, imported.placed.len(), notes);
        self.done_line(hands, &self.row_notes(look.setlist_id))
    }

    /// Where the songs go: the playlist and section of the last import, or, when there was none (or that playlist is gone), a playlist
    /// Live mode makes for this setlist. It never picks one of a person's playlists by itself. `make`: there is a song to put in it.
    async fn destination(
        &self,
        hands: &dyn Hands,
        look: &Look,
        make: bool,
    ) -> Result<LastImport, Stop> {
        let saved = self.saved();
        if let Some(to) = saved.last_import {
            if hands
                .has_playlist(&to.playlist_id)
                .await
                .map_err(Stop::Later)?
            {
                return Ok(to);
            }
            self.keep(|s| {
                s.last_import
                    .take_if(|last| last.playlist_id == to.playlist_id);
            });
        }
        let own = saved
            .own_playlist
            .filter(|own| own.setlist_id == look.setlist_id);
        if let Some(own) = own {
            if hands
                .has_playlist(&own.playlist_id)
                .await
                .map_err(Stop::Later)?
            {
                return Ok(LastImport::end_of(own.playlist_id));
            }
        }
        if !make {
            return Ok(LastImport::end_of(String::new()));
        }
        self.say(line(Phase::Working, "Making a playlist in ProPresenter."));
        let (playlist_id, name) = hands.new_playlist(&playlist_name(&look.title)).await?;
        self.keep(|s| {
            s.own_playlist = Some(OwnPlaylist {
                setlist_id: look.setlist_id,
                playlist_id: playlist_id.clone(),
                name,
            });
        });
        Ok(LastImport::end_of(playlist_id))
    }

    /// Another try, while there is one left: when, in words.
    fn try_again(&self, mem: &mut Mem, now: DateTime<Utc>) -> Option<&'static str> {
        mem.tries += 1;
        if mem.tries >= IMPORT_TRIES {
            return None;
        }
        let wait = IMPORT_AGAIN_S[(mem.tries as usize - 1).min(IMPORT_AGAIN_S.len() - 1)];
        mem.next = Some(now + Span::seconds(wait));
        Some("StagePilot tries again in a few minutes.")
    }

    fn finish(&self, full: &str, to: &LastImport, songs: usize, mut notes: Vec<String>) {
        notes.truncate(MAX_NOTES);
        self.keep(|s| {
            s.done = Some(done_key(
                full,
                Some(to).filter(|to| !to.playlist_id.is_empty()),
            ));
            s.songs = songs;
            s.notes = notes;
        });
    }

    fn done_line(&self, hands: &dyn Hands, rows: &[String]) -> Line {
        let saved = self.saved();
        let notes: Vec<String> = saved
            .notes
            .into_iter()
            .chain(rows.iter().cloned())
            .chain(hands.follow_notes())
            .collect();
        let text = match saved.songs {
            0 => "No song was added to ProPresenter.".to_string(),
            n => match saved.own_playlist.filter(|_| saved.last_import.is_none()) {
                Some(own) => format!(
                    "Ready: {} in ProPresenter, in the playlist “{}”.",
                    songs_words(n),
                    own.name
                ),
                None => format!("Ready: {} in ProPresenter.", songs_words(n)),
            },
        };
        with_notes(text, notes)
    }

    /// Nothing changed since the last run: only the playlist and rows that wait are looked at.
    async fn ready(
        &self,
        mem: &mut Mem,
        hands: &dyn Hands,
        look: &Look,
        now: DateTime<Utc>,
    ) -> Line {
        let saved = self.saved();
        let waits = saved.rows_here(look.setlist_id).any(row_waits);
        if let Some(to) = &saved.place(look.setlist_id) {
            let quiet = hands.playing() == Some(false) && hands.window(now).is_ok();
            if quiet && mem.care.is_none_or(|at| now >= at) {
                mem.care = Some(now + Span::seconds(CARE_S));
                if !to.playlist_id.is_empty()
                    && hands.has_playlist(&to.playlist_id).await == Ok(false)
                {
                    // The songs went with it: the next look puts them in again.
                    self.keep(|s| s.done = None);
                    mem.forget_run();
                    return line(
                        Phase::Waiting,
                        "The playlist is not in ProPresenter any more. StagePilot adds the songs again.",
                    );
                }
                if waits && self.care_for_rows(hands, look.setlist_id, to).await {
                    let files = self
                        .saved()
                        .rows_here(look.setlist_id)
                        .filter(|r| r.replaced_by.is_none())
                        .map(|r| format!("{}.pro", r.file))
                        .collect();
                    hands.prepare_follow(&to.playlist_id, files).await;
                }
            }
        }
        self.done_line(hands, &self.row_notes(look.setlist_id))
    }

    /// The rows StagePilot added earlier for a song that has a newer copy now give their place to it.
    fn mark_older_rows(&self, look: &Look, to: &LastImport, placed: &[Placed]) {
        let twice = |id: u64| {
            look.songs
                .iter()
                .filter(|s| s.content_id == Some(id))
                .count()
                > 1
        };
        self.keep(|s| {
            for new in placed {
                let ours = |r: &OwnRow| {
                    r.setlist_id == look.setlist_id
                        && r.playlist_id == to.playlist_id
                        && r.content_id == new.content_id
                };
                let own = s.rows.iter().any(|r| ours(r) && r.file == new.file);
                for row in s.rows.iter_mut().filter(|r| ours(r)) {
                    if row.file == new.file {
                        row.replaced_by = None;
                    } else if twice(new.content_id) {
                        // Which of the two rows is this song's? Not known, so both stay.
                        row.left = Some("The song is in Playback's setlist more than once.".into());
                    } else if row.left.is_none() {
                        if row
                            .replaced_by
                            .as_ref()
                            .is_none_or(|(file, _)| *file != new.file)
                        {
                            row.swap_tries = 0;
                        }
                        row.replaced_by = Some((new.file.clone(), own));
                    }
                }
            }
        });
    }

    /// Takes out older rows and opens new copies, as far as it is safe now. `true`: a row moved.
    async fn care_for_rows(&self, hands: &dyn Hands, setlist_id: i64, to: &LastImport) -> bool {
        let mut moved = false;
        let rows: Vec<OwnRow> = self
            .saved()
            .rows
            .into_iter()
            .filter(|r| {
                r.setlist_id == setlist_id && r.playlist_id == to.playlist_id && row_waits(r)
            })
            .collect();
        let set = |row: &OwnRow, change: &dyn Fn(&mut OwnRow)| {
            self.keep(|s| {
                if let Some(kept) = s.rows.iter_mut().find(|r| {
                    r.setlist_id == row.setlist_id
                        && r.playlist_id == row.playlist_id
                        && r.file == row.file
                }) {
                    change(kept);
                }
            });
        };
        let (old, new): (Vec<_>, Vec<_>) = rows.iter().partition(|r| r.replaced_by.is_some());
        for row in old {
            let Some((file, move_new)) = &row.replaced_by else {
                continue;
            };
            match hands.swap(row, file, *move_new).await {
                Swap::Done | Swap::Gone => {
                    moved = true;
                    self.keep(|s| {
                        s.rows.retain(|r| {
                            (r.setlist_id, &r.playlist_id, &r.file)
                                != (row.setlist_id, &row.playlist_id, &row.file)
                        });
                    });
                }
                Swap::Later(why) => set(row, &|r| {
                    r.swap_tries += 1;
                    if r.swap_tries >= SWAP_TRIES {
                        r.left = Some(why.clone());
                    }
                }),
                // Never tried twice: a person looks.
                Swap::NotSafe(why) => set(row, &|r| r.left = Some(why.clone())),
            }
        }
        for row in new {
            match hands.open(row).await {
                came @ (Open::Done | Open::Refused(_)) => set(row, &|r| r.note_open(&came)),
                // Nothing was clicked (something is on screen): it waits as long as it takes and is no try.
                Open::Later(why) => {
                    tracing::debug!(row = %row.file, why, "live_mode_open_later");
                }
                Open::Unsure(why) => {
                    tracing::info!(row = %row.file, why, "live_mode_open_unsure");
                    set(row, &|r| r.note_open(&Open::Unsure(String::new())));
                }
            }
        }
        moved
    }

    fn row_notes(&self, setlist_id: i64) -> Vec<String> {
        self.saved()
            .rows_here(setlist_id)
            .filter_map(|r| match (&r.left, &r.replaced_by) {
                (Some(why), _) => Some(format!(
                    "The older row “{}” is still in the playlist: {why} Take it out by hand if you don’t need it.",
                    r.file
                )),
                (None, Some(_)) => Some(format!(
                    "The older row “{}” is taken out when it is not on screen and nobody uses ProPresenter.",
                    r.file
                )),
                (None, None) if !r.opened && r.refused.is_some() => {
                    r.refused.map(|why| why.words(&r.title))
                }
                (None, None) if !r.opened && r.tries >= OPEN_TRIES => Some(format!(
                    "Click “{}” once in the ProPresenter playlist, or ProPresenter may refuse to show it.",
                    r.file
                )),
                (None, None) if !r.opened => Some(format!(
                    "ProPresenter has not opened “{}” yet. StagePilot does it when nothing is on screen and nobody uses the computer.",
                    r.file
                )),
                _ => None,
            })
            .collect()
    }

    // ---- the lengths -------------------------------------------------------------------------------------------------------------

    fn settle_lengths(&self, state: LengthsState, words: String) -> Option<String> {
        self.keep(|s| {
            if let Some(l) = &mut s.lengths {
                l.state = state;
                l.words.clone_from(&words);
            }
        });
        Some(words)
    }

    /// Writes the lengths when their time has come, and says where they stand.
    async fn lengths(&self, hands: &dyn Hands, now: DateTime<Utc>) -> Option<String> {
        let saved = self.saved();
        let lengths = saved.lengths?;
        if lengths.state != LengthsState::Waiting {
            return (lengths.plan_date >= hands.today(now)).then_some(lengths.words);
        }
        if lengths.plan_date < hands.today(now) {
            return self.settle_lengths(
                LengthsState::Skipped,
                "The service is over, so no lengths went to Planning Center.".into(),
            );
        }
        if lengths.items.is_empty() {
            return Some(
                "No lengths for Planning Center yet: no song is surely in the plan.".into(),
            );
        }
        let due = saved.activity? + Span::hours(LENGTHS_AFTER_H);
        if now < due {
            return Some(format!(
                "Lengths go to Planning Center at {}.",
                hands.clock(due)
            ));
        }
        if hands.playing() == Some(true) {
            return Some("The lengths for Planning Center wait until the song is over.".into());
        }
        if let Err(why) = hands.window(now) {
            return Some(format!("The lengths for Planning Center wait: {why}"));
        }
        if lengths.next.is_some_and(|at| now < at) {
            return Some(lengths.words);
        }
        // Counted before the write: a restart in the middle can never make it a loop.
        self.keep(|s| {
            if let Some(l) = &mut s.lengths {
                l.tries += 1;
                l.next = Some(now + Span::seconds(LENGTHS_AGAIN_S));
            }
        });
        let not_sent = |why: &str| format!("Lengths were not sent to Planning Center: {why}");
        match hands.write_lengths(&lengths).await {
            Ok(written) => {
                let left: Vec<String> = written.left.into_iter().chain(lengths.skipped).collect();
                let words = match (written.songs, left.is_empty()) {
                    (0, true) => "Planning Center already has these lengths.".to_string(),
                    (0, false) => "No length was changed in Planning Center.".to_string(),
                    (n, _) => format!(
                        "Lengths of {} went to Planning Center at {}.",
                        songs_words(n),
                        hands.clock(now)
                    ),
                };
                self.keep(|s| {
                    if let Some(l) = &mut s.lengths {
                        l.left = left;
                    }
                });
                self.settle_lengths(LengthsState::Done, words)
            }
            Err(Stop::Person(why)) => self.settle_lengths(LengthsState::Skipped, not_sent(&why)),
            Err(Stop::Later(why) | Stop::Failed(why)) if lengths.tries + 1 < LENGTHS_TRIES => self
                .settle_lengths(
                    LengthsState::Waiting,
                    format!("{} StagePilot tries again.", not_sent(&why)),
                ),
            Err(Stop::Later(why) | Stop::Failed(why)) => {
                self.settle_lengths(LengthsState::Skipped, not_sent(&why))
            }
        }
    }
}

fn row_waits(row: &OwnRow) -> bool {
    row.left.is_none() && (row.replaced_by.is_some() || (!row.opened && row.tries < OPEN_TRIES))
}

/// What a finished run was made from: the picture, and where the songs went.
fn done_key(full: &str, to: Option<&LastImport>) -> String {
    digest(&json!([full, to]))
}

/// `January 3rd (StagePilot)`: the setlist's own name, and whose playlist it is.
fn playlist_name(setlist: &str) -> String {
    let title: String = setlist.trim().chars().take(80).collect();
    match title.trim() {
        "" => "Songs (StagePilot)".into(),
        title => format!("{title} (StagePilot)"),
    }
}

fn lengths_of(look: &Look) -> Option<Lengths> {
    let plan = look.plan.as_ref()?;
    let mut items = BTreeMap::new();
    let mut skipped = look.unpaired.clone();
    for song in &look.songs {
        let Some(item) = &song.plan_item else {
            continue;
        };
        if song.length_skipped {
            skipped.push(format!("“{}” is left out of the song order.", song.title));
            continue;
        }
        match song.length_s.filter(|s| s.is_finite() && *s > 0.0) {
            Some(length) => {
                items.insert(item.clone(), length);
            }
            None => skipped.push(format!("Playback gives no length for “{}”.", song.title)),
        }
    }
    Some(Lengths {
        plan_id: plan.id.clone(),
        service_type_id: plan.service_type_id.clone(),
        plan_date: plan.date,
        items,
        skipped,
        state: LengthsState::Waiting,
        words: String::new(),
        left: vec![],
        tries: 0,
        next: None,
    })
}

/// What a person should know about the songs themselves.
fn song_notes(look: &Look) -> Vec<String> {
    let mut notes = look.unpaired.clone();
    for song in look.songs.iter().filter(|s| s.is_song) {
        let title = &song.title;
        if song.plan_item.is_none() {
            notes.push(format!(
                "“{title}” is in Playback but not in the service plan, so it was not added."
            ));
            continue;
        }
        if song.id.is_none() || !song.has_sections {
            notes.push(format!(
                "Playback gives no sections for “{title}”, so it was not added."
            ));
            continue;
        }
        if !song.key_known {
            notes.push(match &song.key {
                Some(key) => format!(
                    "StagePilot can’t read the key “{key}” of “{title}”. Its chords stay in the key of the song’s file."
                ),
                None => format!(
                    "Playback gives no key for “{title}”. Its chords stay in the key of the song’s file."
                ),
            });
        }
    }
    notes
}

// ---- the task and the routes -------------------------------------------------------------------------------------------------------

pub(crate) fn watch(rt: Weak<Runtime>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(EVERY).await;
            let Some(rt) = rt.upgrade() else { break };
            look_now(&rt, Utc::now()).await;
        }
    })
}

/// One tick with the real hands.
pub(crate) async fn look_now(rt: &Arc<Runtime>, now: DateTime<Utc>) {
    // StagePilot is closing: nothing new is started, and nothing that waits for the next start is forgotten.
    if !rt.lyric_lines.stopping() {
        rt.live_mode.tick(&hands::Real(rt.clone()), now).await;
    }
}

pub(crate) fn is_on(rt: &Runtime) -> bool {
    rt.settings_service.with_persistent(|s| s.live_mode)
}

pub(crate) fn status_json(rt: &Runtime) -> Value {
    rt.live_mode.status(is_on(rt))
}

/// `GET /api/v1/playback-api/live-mode`: the switch and the one line under it.
pub(crate) async fn status(State(rt): State<Arc<Runtime>>) -> Json {
    ok(status_json(&rt))
}

/// `PUT /api/v1/playback-api/live-mode` `{"enabled": true}`: a person's switch. No other route and no AI step changes it.
pub(crate) async fn save(State(rt): State<Arc<Runtime>>, body: Bytes) -> Json {
    let sent = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
    let on = match sent.as_object() {
        Some(map) if map.len() == 1 => map.get("enabled").and_then(Value::as_bool),
        _ => None,
    };
    let Some(on) = on else {
        return http_error(422, "Send {\"enabled\": true} or {\"enabled\": false}.");
    };
    if let Err(error) = rt.settings_service.change(|s| s.live_mode = on) {
        tracing::warn!(%error, "live_mode_not_saved");
        return http_error(503, "StagePilot could not save Live mode.");
    }
    ok(status_json(&rt))
}
