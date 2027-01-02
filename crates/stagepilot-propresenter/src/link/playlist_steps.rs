//! Changing a ProPresenter playlist ONE screen step at a time, and proving every step.
//!
//! The playlist write (`PUT /v1/playlist/{id}`) resets the arrangement a person chose for an entry (ProPresenter 19.0.1, measured
//! 2026-12-25) and answers 404 for most Playback copies, so a move, a remove, an arrangement or an add is done the way a person does it:
//! on ProPresenter's own screen, with the mouse and one menu press ([`ProPresenterHost::playlist_row_move_by_screen`] and friends).
//!
//! * [`Guard`] decides whether the screen may be used at all and watches it: the Mac's screen is not locked; when something is live
//!   (media, a slide, props...) nobody has used the keyboard or the mouse for [`MIN_IDLE_SECONDS`] when the job starts, and between two
//!   steps the pointer is where the last step left it; the layers and the slide number read the same before and after every step. It
//!   clears nothing.
//! * [`Steps`] makes one step, reads the playlist back by the API and compares names, order and arrangements with what that one step
//!   should give. Any other result stops the job with exactly what is there now. A remove is never repeated.
//! * [`plan_moves`] keeps the longest run of entries that is already in order and moves only the others.
//! * [`put_loses_nothing`] says whether the playlist write would keep every arrangement (it does only when each entry's arrangement is
//!   the one its `.pro` file has selected; a file that cannot be read is not proven).

use super::api::{plain_id, ApiError, Layers, ProPresenterApi};
use super::{LinkError, OwnInput, ProPresenterHost, RowSide, ScreenAdd, ScreenMove, ScreenRow};
use crate::pro_file::Song;
use serde_json::Value;
use std::time::Duration;

/// Nobody may have used the keyboard or the mouse for this long when a job that runs with something on screen starts.
pub const MIN_IDLE_SECONDS: u64 = 60;
/// A pointer that is this many pixels (or fewer) from where the last step left it was not moved by a person.
const POINTER_SLACK: i64 = 6;

// ---- what an entry is -----------------------------------------------------------------------------------------------------------

/// One entry of a playlist as the API shows it: its kind, its name, the file's id and the arrangement it reads with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub kind: String,
    pub name: String,
    pub uuid: String,
    pub arrangement: String,
}

impl Entry {
    pub fn of(item: &Value) -> Self {
        let kind = item
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("presentation")
            .to_string();
        let name = item["id"]["name"].as_str().unwrap_or_default().to_string();
        let uuid = if kind == "presentation" {
            item["presentation_info"]
                .get("presentation_uuid")
                .and_then(Value::as_str)
                .filter(|u| !u.is_empty())
                .or_else(|| item["id"]["uuid"].as_str())
                .unwrap_or_default()
                .to_ascii_uppercase()
        } else {
            String::new()
        };
        let arrangement = item["presentation_info"]["arrangement_name"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        Self {
            kind,
            name,
            uuid,
            arrangement,
        }
    }

    pub fn is_header(&self) -> bool {
        self.kind == "header"
    }

    /// Whether this is the same entry as `other` apart from the arrangement.
    pub fn same_entry(&self, other: &Self) -> bool {
        self.kind == other.kind && self.name == other.name && self.uuid == other.uuid
    }
}

pub fn entries(items: &[Value]) -> Vec<Entry> {
    items.iter().map(Entry::of).collect()
}

/// `1. Who Else [Full]; 2. Holy [Master]`: the entries in words, at most 40.
pub fn describe(list: &[Entry]) -> String {
    let shown: Vec<String> = list
        .iter()
        .take(40)
        .enumerate()
        .map(|(at, e)| {
            if e.is_header() {
                format!("{}. {} (header)", at + 1, clip(&e.name))
            } else if e.arrangement.is_empty() {
                format!("{}. {}", at + 1, clip(&e.name))
            } else {
                format!("{}. {} [{}]", at + 1, clip(&e.name), clip(&e.arrangement))
            }
        })
        .collect();
    let more = list.len().saturating_sub(40);
    if more > 0 {
        format!("{}; and {more} more", shown.join("; "))
    } else {
        shown.join("; ")
    }
}

fn clip(text: &str) -> String {
    let one: String = text.chars().filter(|c| !c.is_control()).take(60).collect();
    if text.chars().count() > 60 {
        format!("{one}...")
    } else {
        one
    }
}

/// One entry whose arrangement is not what it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lost {
    /// Its place in the list before and in the list after.
    pub before_at: usize,
    pub after_at: usize,
    pub name: String,
    pub was: String,
    pub is: String,
}

/// The entries of `before` that are in `after` with another arrangement. An entry that is there twice is matched by its order.
pub fn lost_entries(before: &[Entry], after: &[Entry]) -> Vec<Lost> {
    let mut used = vec![false; after.len()];
    let mut out = Vec::new();
    for (before_at, was) in before.iter().enumerate() {
        let found = after
            .iter()
            .enumerate()
            .find(|(at, e)| !used[*at] && e.same_entry(was))
            .map(|(at, _)| at);
        let Some(after_at) = found else { continue };
        used[after_at] = true;
        if !was.is_header() && after[after_at].arrangement != was.arrangement {
            out.push(Lost {
                before_at,
                after_at,
                name: was.name.clone(),
                was: was.arrangement.clone(),
                is: after[after_at].arrangement.clone(),
            });
        }
    }
    out
}

/// The arrangements that differ between two lists of the same entries: `(place before, was, is)`.
pub fn lost_arrangements(before: &[Entry], after: &[Entry]) -> Vec<(usize, String, String)> {
    lost_entries(before, after)
        .into_iter()
        .map(|l| (l.before_at, l.was, l.is))
        .collect()
}

// ---- the plan ---------------------------------------------------------------------------------------------------------------------

/// One move of the plan: the element (its index in the list before any move) goes right after `after` (an element index too), or to
/// the front when `after` is `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Move {
    pub element: usize,
    pub after: Option<usize>,
}

/// The fewest moves that bring entries that are in the order `0, 1, 2, ...` into the order `desired` (the elements that stay, named by
/// their place in the list before the moves, in the order they must end in). The longest increasing run of `desired` stays where it is;
/// each other element is moved once, right after the element that must come before it.
pub fn plan_moves(desired: &[usize]) -> Vec<Move> {
    let n = desired.len();
    // The longest strictly increasing subsequence (n is at most a few hundred).
    let mut best = vec![1usize; n];
    let mut from = vec![usize::MAX; n];
    for i in 0..n {
        for j in 0..i {
            if desired[j] < desired[i] && best[j] + 1 > best[i] {
                best[i] = best[j] + 1;
                from[i] = j;
            }
        }
    }
    let mut stays = vec![false; n];
    if let Some((mut at, _)) = best
        .iter()
        .enumerate()
        .max_by_key(|(i, b)| (**b, usize::MAX - *i))
    {
        loop {
            stays[at] = true;
            if from[at] == usize::MAX {
                break;
            }
            at = from[at];
        }
    }
    (0..n)
        .filter(|k| !stays[*k])
        .map(|k| Move {
            element: desired[k],
            after: (k > 0).then(|| desired[k - 1]),
        })
        .collect()
}

/// Where a move puts its element: its place now and its place once it is moved.
pub fn place_of(current: &[usize], mv: Move) -> (usize, usize) {
    let from = current
        .iter()
        .position(|e| *e == mv.element)
        .expect("the element is in the list");
    let rest: Vec<usize> = current
        .iter()
        .copied()
        .filter(|e| *e != mv.element)
        .collect();
    let to = match mv.after {
        None => 0,
        Some(pred) => rest.iter().position(|e| *e == pred).map_or(0, |p| p + 1),
    };
    (from, to)
}

/// Moves `from` to `to` (both places in the list) in a list.
pub fn moved<T>(list: &[T], from: usize, to: usize) -> Vec<T>
where
    T: Clone,
{
    let mut out = list.to_vec();
    let item = out.remove(from);
    out.insert(to, item);
    out
}

// ---- may the screen be used ------------------------------------------------------------------------------------------------------

/// What is on ProPresenter's outputs: the layers and the slide number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    pub layers: Layers,
    pub slide: Option<(String, usize)>,
}

impl Live {
    /// What is shown to the room, in words (`slides, media`).
    pub fn showing(&self) -> String {
        let on = self.layers.on_screen();
        if on.is_empty() {
            "nothing".to_string()
        } else {
            on.join(", ")
        }
    }
}

/// Reads the layers and the slide. `Err` says why that cannot be told (the screen is then treated as live and not touched).
pub async fn read_live(api: &dyn ProPresenterApi) -> Result<Live, String> {
    let layers = api.layers().await.map_err(|_| {
        "StagePilot could not read what ProPresenter is showing on screen, so it treats the screen as live and does not touch it. Check that ProPresenter is open and its Network setting is on."
            .to_string()
    })?;
    let slide = match api.slide_position().await {
        Ok(position) => position.map(|p| (p.presentation_uuid, p.index)),
        // A ProPresenter that does not answer the slide position cannot have a slide that moves under us: only when something is on
        // screen does this matter, and then the layers are compared too.
        Err(_) if layers.on_screen().is_empty() => None,
        Err(_) => {
            return Err("StagePilot could not read which slide ProPresenter is showing, so it does not touch the screen while something is live.".into())
        }
    };
    Ok(Live { layers, slide })
}

/// Words for a changed screen: nothing is cleared.
fn changed_words(was: &Live, now: &Live) -> String {
    format!(
        "What ProPresenter shows on screen changed while StagePilot worked (it showed {}, now it shows {}{}). StagePilot stopped and cleared nothing.",
        was.showing(),
        now.showing(),
        if was.slide != now.slide && was.layers == now.layers {
            "; the slide changed"
        } else {
            ""
        }
    )
}

/// Whether a person used the keyboard or the mouse within [`MIN_IDLE_SECONDS`], `idle` seconds ago as the system says. StagePilot's own
/// steps count there too: when nothing was used since the last one ended, it was StagePilot. (The system tells whole seconds.)
fn person_was_here(idle: u64, own: Option<OwnInput>) -> bool {
    idle < MIN_IDLE_SECONDS && own.is_none_or(|own| idle + 1 < own.at.elapsed().as_secs())
}

fn near(a: (i64, i64), b: (i64, i64)) -> bool {
    (a.0 - b.0).abs() <= POINTER_SLACK && (a.1 - b.1).abs() <= POINTER_SLACK
}

/// Whether a person uses the ProPresenter computer now.
pub(crate) enum AtComputer {
    Nobody,
    /// Used this many seconds ago.
    Person(u64),
    /// This computer does not say: it counts as in use.
    Unknown,
}

/// The one rule for it, with the mouse pointer as it is now ([`person_was_here`]).
pub(crate) async fn who_is_at(
    host: &dyn ProPresenterHost,
    pointer: Option<(i64, i64)>,
) -> AtComputer {
    // Only a pointer that is where StagePilot's last step left it lets that step explain the system's answer.
    let own = host
        .own_input()
        .filter(|own| pointer.is_some_and(|now| near(now, own.pointer)));
    match host.input_idle_seconds().await {
        None => AtComputer::Unknown,
        Some(idle) if person_was_here(idle, own) => AtComputer::Person(idle),
        Some(_) => AtComputer::Nobody,
    }
}

/// Remembers a step that StagePilot has just made, so that it is not taken for a person's.
pub(crate) async fn note_own_step(host: &dyn ProPresenterHost) {
    if let Some(pointer) = host.pointer_position().await {
        host.note_own_input(OwnInput {
            at: std::time::Instant::now(),
            pointer,
        });
    }
}

/// Whether the screen may be used, and a watch over it while it is.
pub struct Guard<'a> {
    host: &'a dyn ProPresenterHost,
    api: &'a dyn ProPresenterApi,
    baseline: Live,
    live: bool,
    pointer: Option<(i64, i64)>,
}

impl<'a> Guard<'a> {
    /// Looks at the screen once, when the job starts. `Err` is the plain reason the job must not touch the screen now.
    ///
    /// * the Mac's screen is not locked (a lock that cannot be told does not block, as in the add);
    /// * with something on screen (`live`): the computer has been left alone for [`MIN_IDLE_SECONDS`] (an unknown time counts as in use)
    ///   and the pointer can be read.
    pub async fn begin(
        host: &'a dyn ProPresenterHost,
        api: &'a dyn ProPresenterApi,
    ) -> Result<Guard<'a>, String> {
        if host.screen_locked().await == Some(true) {
            return Err(super::add_songs::LOCKED_WORDS.to_string());
        }
        let baseline = read_live(api).await?;
        let live = !baseline.layers.on_screen().is_empty();
        let mut pointer = None;
        if live {
            pointer = host.pointer_position().await;
            match who_is_at(host, pointer).await {
                AtComputer::Unknown => {
                    return Err(format!(
                        "ProPresenter is showing {} and StagePilot cannot tell whether someone is using this computer, so it does not click. Wait until the screen is clear, or try when nobody is at the computer.",
                        baseline.showing()
                    ))
                }
                AtComputer::Person(idle) => {
                    return Err(format!(
                        "ProPresenter is showing {} and someone used this computer {idle} seconds ago. StagePilot clicks on a live screen only when nobody has for {MIN_IDLE_SECONDS} seconds. Try again in a minute, or when the screen is clear.",
                        baseline.showing()
                    ))
                }
                AtComputer::Nobody => {}
            }
            if pointer.is_none() {
                return Err(format!(
                    "ProPresenter is showing {} and StagePilot cannot read where the mouse pointer is, so it cannot tell whether someone moves it. It does not click.",
                    baseline.showing()
                ));
            }
        }
        Ok(Self {
            host,
            api,
            baseline,
            live,
            pointer,
        })
    }

    /// Something is on screen: only steps that press no key may run, and the pointer is watched.
    pub fn live(&self) -> bool {
        self.live
    }

    /// The arrow keys may be used only with a clear screen.
    pub fn keys_allowed(&self) -> bool {
        !self.live
    }

    /// What was on screen when the job started, in words.
    pub fn showing(&self) -> String {
        self.baseline.showing()
    }

    /// Before a step: the screen reads as it did, and (when live) the pointer is where the last step left it.
    pub async fn before_step(&mut self) -> Result<(), String> {
        self.same_screen().await?;
        if self.live {
            let now = self.host.pointer_position().await;
            match (self.pointer, now) {
                (Some(was), Some(is)) if near(was, is) => {}
                _ => {
                    return Err("The mouse pointer is not where StagePilot's last step left it, so someone is using the computer. StagePilot stopped; nothing more was changed.".into())
                }
            }
            // The keyboard, or a click that left the pointer where it was.
            if let Some(idle) = self.host.input_idle_seconds().await {
                if person_was_here(idle, self.host.own_input()) {
                    return Err(format!("Someone used this computer {idle} seconds ago, while StagePilot worked on a live screen. StagePilot stopped; nothing more was changed."));
                }
            }
        }
        Ok(())
    }

    /// After a step: the screen reads as it did, and the pointer is remembered for the next `before_step`.
    pub async fn after_step(&mut self) -> Result<(), String> {
        self.same_screen().await?;
        if self.live {
            self.pointer = self.host.pointer_position().await;
            if let Some(pointer) = self.pointer {
                self.host.note_own_input(OwnInput {
                    at: std::time::Instant::now(),
                    pointer,
                });
            } else {
                return Err("StagePilot could not read where the mouse pointer is after a step, so it stopped.".into());
            }
        }
        Ok(())
    }

    async fn same_screen(&self) -> Result<(), String> {
        let now = read_live(self.api).await?;
        if now == self.baseline {
            Ok(())
        } else {
            Err(changed_words(&self.baseline, &now))
        }
    }
}

// ---- one step at a time -----------------------------------------------------------------------------------------------------------

/// Why a job stopped: plain words that say what is there now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stopped(pub String);

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// How the read-back waits.
#[derive(Debug, Clone, Copy)]
pub struct Settle {
    pub tries: u32,
    pub wait: Duration,
}

impl Default for Settle {
    fn default() -> Self {
        Self {
            tries: 8,
            wait: Duration::from_millis(500),
        }
    }
}

/// Screen steps on one playlist, each checked by reading the playlist back.
pub struct Steps<'a> {
    pub host: &'a dyn ProPresenterHost,
    pub api: &'a dyn ProPresenterApi,
    pub guard: Guard<'a>,
    pub playlist_id: String,
    pub playlist_name: String,
    pub settle: Settle,
    /// The playlist's place among the playlists and how many there are, for the Add to list of the old keys' way (only used when the
    /// list has no readable titles).
    pub playlist_place: Option<(u32, u32)>,
    /// How many steps were made.
    pub steps: u32,
}

impl<'a> Steps<'a> {
    pub fn new(
        host: &'a dyn ProPresenterHost,
        api: &'a dyn ProPresenterApi,
        guard: Guard<'a>,
        playlist_id: &str,
        playlist_name: &str,
    ) -> Self {
        Self {
            host,
            api,
            guard,
            playlist_id: playlist_id.to_string(),
            playlist_name: playlist_name.to_string(),
            settle: Settle::default(),
            playlist_place: None,
            steps: 0,
        }
    }

    /// The playlist's entries now.
    pub async fn read(&self) -> Result<Vec<Entry>, Stopped> {
        self.api
            .playlist(&self.playlist_id)
            .await
            .map(|v| entries(v["items"].as_array().map_or(&[][..], Vec::as_slice)))
            .map_err(|e| {
                Stopped(format!(
                    "The playlist could not be read back after a step ({}), so StagePilot does not know what is there and stopped.",
                    e.words()
                ))
            })
    }

    /// Reads until the playlist is `expected` or the tries are used: `Ok` with it, or `Err(what is there)`.
    async fn read_until(
        &self,
        expected: &[Entry],
    ) -> Result<Vec<Entry>, Result<Vec<Entry>, Stopped>> {
        let mut last = None;
        for attempt in 0..self.settle.tries.max(1) {
            match self.read().await {
                Ok(now) if now == expected => return Ok(now),
                Ok(now) => last = Some(Ok(now)),
                Err(stopped) => last = Some(Err(stopped)),
            }
            if attempt + 1 < self.settle.tries.max(1) && !self.settle.wait.is_zero() {
                tokio::time::sleep(self.settle.wait).await;
            }
        }
        Err(last.unwrap_or_else(|| Err(Stopped("The playlist could not be read.".into()))))
    }

    fn rows(cur: &[Entry]) -> Vec<String> {
        cur.iter().map(|e| e.name.clone()).collect()
    }

    fn row(&self, cur: &[Entry], position: usize) -> ScreenRow {
        ScreenRow {
            playlist: self.playlist_name.clone(),
            position: u32::try_from(position).unwrap_or(u32::MAX),
            name: cur[position].name.clone(),
            rows: Self::rows(cur),
        }
    }

    /// What a job says when a step did not give what it should.
    fn wrong(
        &self,
        what: &str,
        cause: Option<&str>,
        expected: &[Entry],
        got: Result<Vec<Entry>, Stopped>,
    ) -> Stopped {
        match got {
            Err(stopped) => stopped,
            Ok(now) => Stopped(format!(
                "{what}{} The playlist \"{}\" reads {} now{}. StagePilot stopped; nothing more was changed. Look at the playlist in ProPresenter.",
                cause.map_or(String::new(), |c| format!(" ({c}).")),
                clip(&self.playlist_name),
                describe(&now),
                if now.len() == expected.len() { "" } else { " (a different number of entries than expected)" }
            )),
        }
    }

    /// Makes the entry at `from` the entry at `to`, one drag (a long move that does not fit the panel is made in shorter drags, each
    /// proven). `Ok` with the playlist as it reads now.
    pub async fn move_entry(
        &mut self,
        cur: &[Entry],
        from: usize,
        to: usize,
    ) -> Result<Vec<Entry>, Stopped> {
        let mut now = cur.to_vec();
        let mut at = from;
        let mut guard_steps = 0;
        while at != to {
            guard_steps += 1;
            if guard_steps > 12 {
                return Err(Stopped(format!(
                    "The row \"{}\" could not be brought to its place in a few drags, so StagePilot stopped. The playlist reads {} now.",
                    clip(&now[at].name),
                    describe(&now)
                )));
            }
            let mut next = to;
            loop {
                match self.drag_once(&now, at, next).await {
                    Ok(after) => {
                        now = after;
                        at = next;
                        break;
                    }
                    Err(DragFailure::Fit) if next.abs_diff(at) > 1 => {
                        // The two rows do not fit the panel together: half the way first.
                        let step = next.abs_diff(at).div_ceil(2);
                        next = if next > at { at + step } else { at - step };
                    }
                    Err(DragFailure::Fit) => {
                        return Err(Stopped(format!(
                            "The rows \"{}\" and its neighbour do not fit on ProPresenter's playlist panel together, so the row was not moved. Make the ProPresenter window taller and try again. Nothing was changed.",
                            clip(&now[at].name)
                        )))
                    }
                    Err(DragFailure::Stopped(stopped)) => return Err(stopped),
                }
            }
        }
        Ok(now)
    }

    async fn drag_once(
        &mut self,
        cur: &[Entry],
        from: usize,
        to: usize,
    ) -> Result<Vec<Entry>, DragFailure> {
        let (side, target) = if to > from {
            (RowSide::After, to)
        } else {
            (RowSide::Before, to)
        };
        let request = ScreenMove {
            row: self.row(cur, from),
            target: u32::try_from(target).unwrap_or(u32::MAX),
            target_name: cur[target].name.clone(),
            side,
        };
        let expected = moved(cur, from, to);
        self.guard
            .before_step()
            .await
            .map_err(|w| DragFailure::Stopped(Stopped(w)))?;
        let answer = self.host.playlist_row_move_by_screen(&request).await;
        self.steps += 1;
        let cause = match &answer {
            Err(error) if super::screen::is_fit_error(error) => {
                // Nothing was dragged, but the look for the rows scrolled the list and left the pointer there: StagePilot's own step.
                self.guard
                    .after_step()
                    .await
                    .map_err(|w| DragFailure::Stopped(Stopped(w)))?;
                return Err(DragFailure::Fit);
            }
            Err(error) => Some(error.words()),
            Ok(Some(why)) => Some(why.clone()),
            Ok(None) => None,
        };
        let got = self.read_until(&expected).await;
        match got {
            Ok(now) => {
                self.guard
                    .after_step()
                    .await
                    .map_err(|w| DragFailure::Stopped(Stopped(w)))?;
                Ok(now)
            }
            Err(got) => Err(DragFailure::Stopped(self.wrong(
                &format!(
                    "The row \"{}\" was not moved as asked.",
                    clip(&cur[from].name)
                ),
                cause.as_deref(),
                &expected,
                got,
            ))),
        }
    }

    /// Removes the entry at `at` through its menu. ONE try: a result that is not the expected list stops the job, and a remove is never
    /// repeated.
    pub async fn remove_entry(&mut self, cur: &[Entry], at: usize) -> Result<Vec<Entry>, Stopped> {
        let request = self.row(cur, at);
        let mut expected = cur.to_vec();
        expected.remove(at);
        self.guard.before_step().await.map_err(Stopped)?;
        let answer = self.host.playlist_row_remove_by_screen(&request).await;
        self.steps += 1;
        let cause = answer.as_ref().err().map(LinkError::words);
        match self.read_until(&expected).await {
            Ok(now) => {
                self.guard.after_step().await.map_err(Stopped)?;
                Ok(now)
            }
            Err(got) => Err(self.wrong(
                &format!(
                    "The row \"{}\" was not taken out as asked, and a delete is never tried twice.",
                    clip(&cur[at].name)
                ),
                cause.as_deref(),
                &expected,
                got,
            )),
        }
    }

    /// Chooses `arrangement` (blank: `Master`) for the entry at `at`.
    pub async fn set_arrangement(
        &mut self,
        cur: &[Entry],
        at: usize,
        arrangement: &str,
    ) -> Result<Vec<Entry>, Stopped> {
        let request = self.row(cur, at);
        let mut expected = cur.to_vec();
        expected[at].arrangement = if arrangement == "Master" {
            String::new()
        } else {
            arrangement.to_string()
        };
        let title = if arrangement.is_empty() {
            "Master"
        } else {
            arrangement
        };
        self.guard.before_step().await.map_err(Stopped)?;
        let answer = self
            .host
            .playlist_row_arrangement_by_screen(&request, title)
            .await;
        self.steps += 1;
        let cause = answer.as_ref().err().map(LinkError::words);
        match self.read_until(&expected).await {
            Ok(now) => {
                self.guard.after_step().await.map_err(Stopped)?;
                Ok(now)
            }
            Err(got) => Err(self.wrong(
                &format!(
                    "The arrangement of \"{}\" was not set to \"{}\" as asked.",
                    clip(&cur[at].name),
                    clip(title)
                ),
                cause.as_deref(),
                &expected,
                got,
            )),
        }
    }

    /// Adds the song row `item` of `library` at the END of the playlist with Add to (by title; the arrow keys only with a clear screen).
    /// `Ok` with the playlist as it reads now; the new entry is the last one.
    pub async fn add_entry(
        &mut self,
        cur: &[Entry],
        library: &str,
        item: &str,
        libraries: u32,
    ) -> Result<Vec<Entry>, Stopped> {
        let (place, playlists) = self.playlist_place.unwrap_or((0, 1));
        let request = ScreenAdd {
            library: library.to_string(),
            item: item.to_string(),
            playlist: self.playlist_name.clone(),
            playlist_index: place,
            playlists,
            libraries,
            after: None,
        };
        // The library's row must be listed on screen for Add to (a click that only selects it; best effort, the add checks what it finds).
        // It is a step of its own for the guard: a person is looked for before the click, and the click moves the pointer.
        self.guard.before_step().await.map_err(Stopped)?;
        let _ = self.host.select_library(library).await;
        self.guard.after_step().await.map_err(Stopped)?;
        let answer = self
            .host
            .playlist_add_by_screen_titles(&request, self.guard.keys_allowed())
            .await;
        self.steps += 1;
        let cause = answer.as_ref().err().map(LinkError::words);
        // Whatever the script said, the playlist is read back: the song is in only when exactly one new entry with its name is at the end.
        let mut last: Result<Vec<Entry>, Stopped> = Ok(Vec::new());
        for attempt in 0..self.settle.tries.max(1) {
            last = self.read().await;
            if let Ok(now) = &last {
                if now.len() == cur.len() + 1
                    && now[..cur.len()] == *cur
                    && now[cur.len()].name == item
                    && !now[cur.len()].is_header()
                {
                    self.guard.after_step().await.map_err(Stopped)?;
                    return Ok(now.clone());
                }
            }
            if attempt + 1 < self.settle.tries.max(1) && !self.settle.wait.is_zero() {
                tokio::time::sleep(self.settle.wait).await;
            }
        }
        let mut expected = cur.to_vec();
        expected.push(Entry {
            kind: "presentation".into(),
            name: item.to_string(),
            uuid: String::new(),
            arrangement: String::new(),
        });
        Err(self.wrong(
            &format!("The song \"{}\" was not added as asked.", clip(item)),
            cause.as_deref(),
            &expected,
            last,
        ))
    }
}

enum DragFailure {
    /// The two rows do not fit the visible panel together.
    Fit,
    Stopped(Stopped),
}

// ---- the playlist write -----------------------------------------------------------------------------------------------------------

/// Where a song's `.pro` file is: its library and its name without `.pro`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SongFile {
    pub library: String,
    pub stem: String,
}

/// Every library entry ProPresenter has an id for: id (upper case) to file. Entries listed with a blank id are not in it.
pub async fn file_ids(
    api: &dyn ProPresenterApi,
) -> Result<std::collections::BTreeMap<String, SongFile>, ApiError> {
    let mut out = std::collections::BTreeMap::new();
    for library in api.libraries().await? {
        for entry in api.library(&library.uuid).await? {
            let Some(uuid) = entry.uuid.filter(|u| !u.is_empty()) else {
                continue;
            };
            let stem = entry
                .name
                .rsplit_once(" - [ ")
                .map_or(entry.name.as_str(), |(stem, _)| stem)
                .to_string();
            out.insert(
                uuid.to_ascii_uppercase(),
                SongFile {
                    library: library.name.clone(),
                    stem,
                },
            );
        }
    }
    Ok(out)
}

/// The names of the song entries whose arrangement the playlist write would NOT keep: the arrangement the entry reads with is not the
/// one its `.pro` file has selected (a file with none selected: blank), or the file cannot be found or read (not proven). `Err`: the
/// library lists could not be read, so nothing is proven.
pub async fn unproven_entries(
    host: &dyn ProPresenterHost,
    api: &dyn ProPresenterApi,
    items: &[Value],
) -> Result<Vec<String>, String> {
    let list = entries(items);
    if list.iter().all(Entry::is_header) {
        return Ok(Vec::new());
    }
    let ids = file_ids(api).await.map_err(|e| {
        format!(
            "ProPresenter's library lists could not be read to check the arrangements ({}).",
            e.words()
        )
    })?;
    let mut unproven: Vec<String> = Vec::new();
    for entry in list.iter().filter(|e| !e.is_header()) {
        let proven = async {
            plain_id(&entry.uuid).ok()?;
            let file = ids.get(&entry.uuid)?;
            let bytes = host
                .read_file(&file.library, &format!("{}.pro", file.stem))
                .await
                .ok()?;
            let song = Song::read(&bytes).ok()?;
            let selected = song
                .selected_arrangement()
                .map(|a| a.name.clone())
                .unwrap_or_default();
            (selected == entry.arrangement).then_some(())
        }
        .await;
        if proven.is_none() && !unproven.contains(&entry.name) {
            unproven.push(entry.name.clone());
        }
    }
    Ok(unproven)
}

/// The sentence for the entries a playlist write would reset.
pub fn reset_words(names: &[String]) -> String {
    format!(
        "ProPresenter's playlist write would reset the arrangement of {}.",
        names
            .iter()
            .take(8)
            .map(|n| format!("\"{}\"", clip(n)))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// `Ok` only when writing these entries with `PUT /v1/playlist/{id}` provably loses no arrangement (see [`unproven_entries`]). `Err`
/// says which entries are not proven (plain words).
pub async fn put_loses_nothing(
    host: &dyn ProPresenterHost,
    api: &dyn ProPresenterApi,
    items: &[Value],
) -> Result<(), String> {
    let unproven = unproven_entries(host, api, items).await?;
    if unproven.is_empty() {
        Ok(())
    } else {
        Err(reset_words(&unproven))
    }
}

/// Sets again, on the screen, the arrangements a playlist write reset (`before`: the entries as they were read before the write).
/// Returns the sentences for what could not be set again (empty: all are as they were), and the number of steps made. Nothing is
/// done when the screen cannot be used, and the sentences name each entry and the arrangement to choose again by hand.
pub async fn repair_arrangements(
    host: &dyn ProPresenterHost,
    api: &dyn ProPresenterApi,
    playlist_id: &str,
    playlist_name: &str,
    before: &[Value],
) -> (Vec<String>, u32) {
    let before = entries(before);
    let Ok(value) = api.playlist(playlist_id).await else {
        return (
            vec!["The playlist could not be read back to check that every arrangement was kept. Look at it in ProPresenter.".into()],
            0,
        );
    };
    let now = entries(value["items"].as_array().map_or(&[][..], Vec::as_slice));
    let lost = lost_entries(&before, &now);
    if lost.is_empty() {
        return (Vec::new(), 0);
    }
    let by_hand = |l: &Lost, why: &str| {
        format!(
            "\"{}\" in \"{}\" now reads {}; ProPresenter's playlist write reset it ({why}). Choose {} again: right-click its row in the playlist, Arrangement.",
            clip(&l.name),
            clip(playlist_name),
            if l.is.is_empty() { "Master".to_string() } else { format!("\"{}\"", clip(&l.is)) },
            if l.was.is_empty() { "Master".to_string() } else { format!("\"{}\"", clip(&l.was)) },
        )
    };
    let usable = match host.row_steps_available().await {
        Err(why) => Err(why),
        Ok(()) => Guard::begin(host, api).await,
    };
    let guard = match usable {
        Ok(guard) => guard,
        Err(why) => return (lost.iter().map(|l| by_hand(l, &why)).collect(), 0),
    };
    // (The arrangement list is chosen by its title, never by a key, so a live screen does not matter here beyond the guard.)
    let mut steps = Steps::new(host, api, guard, playlist_id, playlist_name);
    let mut cur = now;
    let mut left: Vec<String> = Vec::new();
    for (n, l) in lost.iter().enumerate() {
        match steps.set_arrangement(&cur, l.after_at, &l.was).await {
            Ok(next) => cur = next,
            Err(stopped) => {
                // The rest is told by hand; this one says what the screen said.
                left.extend(lost[n..].iter().map(|l| by_hand(l, &stopped.0)));
                break;
            }
        }
    }
    (left, steps.steps)
}

/// The arrangements nobody chose for a song entry: the file's `Full`, Master (blank) or nothing.
pub fn is_unchosen_arrangement(arrangement: &str) -> bool {
    matches!(arrangement, "" | "Master" | "Full")
}

/// A copy's file name without the ` (1)` ProPresenter adds: the name of the song's own file.
pub fn original_name(copy_stem: &str) -> &str {
    if let Some(open) = copy_stem.rfind(" (") {
        let tail = &copy_stem[open + 2..];
        if let Some(digits) = tail.strip_suffix(')') {
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                return copy_stem[..open].trim_end();
            }
        }
    }
    copy_stem
}

/// What the playlist holds of the song whose Playback copy is `copy_stem` (AG-24 item 3b: the song's own `Songs` file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Original {
    /// Not in the playlist (or the copy has no copy suffix, so it has no original).
    None,
    /// In the playlist with an arrangement nobody chose (`Full`, `Master`, blank): it is switched to the copy.
    Unchosen { at: usize, name: String },
    /// In the playlist with an arrangement a person chose (`2 verses`): left alone and reported.
    Chosen { name: String, arrangement: String },
}

/// Looks for the original of `copy_stem` among `entries`.
pub fn original_of(entries: &[Entry], copy_stem: &str) -> Original {
    let name = original_name(copy_stem);
    if name == copy_stem || name.is_empty() {
        return Original::None;
    }
    match entries
        .iter()
        .enumerate()
        .find(|(_, e)| !e.is_header() && e.name.eq_ignore_ascii_case(name))
    {
        None => Original::None,
        Some((at, e)) if is_unchosen_arrangement(&e.arrangement) => Original::Unchosen {
            at,
            name: e.name.clone(),
        },
        Some((_, e)) => Original::Chosen {
            name: e.name.clone(),
            arrangement: e.arrangement.clone(),
        },
    }
}

fn arrangement_by_hand(name: &str, playlist: &str, was: &str, wanted: &str, why: &str) -> String {
    format!(
        "\"{}\" in \"{}\" reads {}; it should read \"{}\" ({why}). Choose it again: right-click its row in the playlist, Arrangement.",
        clip(name),
        clip(playlist),
        if was.is_empty() { "Master".to_string() } else { format!("\"{}\"", clip(was)) },
        clip(wanted),
    )
}

/// AG-24 item 3b: makes the new entries read the arrangement the plan gave them (`Playback` for a copy, `Full` for a song that goes in
/// from `Songs`). `wanted`: (entry name, arrangement). The playlist is read; an entry that reads another arrangement is set with its
/// Arrangement menu on the screen (mouse only), each step read back. Returns the sentences for what could not be set (empty: all read as
/// wanted) and the number of steps.
pub async fn settle_arrangements(
    host: &dyn ProPresenterHost,
    api: &dyn ProPresenterApi,
    playlist_id: &str,
    playlist_name: &str,
    wanted: &[(String, String)],
) -> (Vec<String>, u32) {
    let wanted: Vec<&(String, String)> = wanted.iter().filter(|(_, a)| !a.is_empty()).collect();
    if wanted.is_empty() {
        return (Vec::new(), 0);
    }
    let Ok(value) = api.playlist(playlist_id).await else {
        return (
            vec!["The playlist could not be read back to check that the new songs have their arrangement. Look at it in ProPresenter.".into()],
            0,
        );
    };
    let now = entries(value["items"].as_array().map_or(&[][..], Vec::as_slice));
    // First the entries that already read right claim their wish; the rest is set.
    let mut used = vec![false; now.len()];
    let mut todo: Vec<(usize, &str, &str)> = Vec::new();
    let mut pending: Vec<&(String, String)> = Vec::new();
    for w in &wanted {
        match now
            .iter()
            .enumerate()
            .find(|(at, e)| !used[*at] && e.name == w.0 && e.arrangement == w.1)
        {
            Some((at, _)) => used[at] = true,
            None => pending.push(w),
        }
    }
    for w in pending {
        if let Some((at, _)) = now
            .iter()
            .enumerate()
            .find(|(at, e)| !used[*at] && e.name == w.0 && !e.is_header())
        {
            used[at] = true;
            todo.push((at, &w.0, &w.1));
        }
    }
    if todo.is_empty() {
        return (Vec::new(), 0);
    }
    let by_hand = |why: &str| -> Vec<String> {
        todo.iter()
            .map(|(at, name, arrangement)| {
                arrangement_by_hand(name, playlist_name, &now[*at].arrangement, arrangement, why)
            })
            .collect()
    };
    let usable = match host.row_steps_available().await {
        Err(why) => Err(why),
        Ok(()) => Guard::begin(host, api).await,
    };
    let guard = match usable {
        Ok(guard) => guard,
        Err(why) => return (by_hand(&why), 0),
    };
    let mut steps = Steps::new(host, api, guard, playlist_id, playlist_name);
    let mut cur = now.clone();
    let mut left: Vec<String> = Vec::new();
    for (n, (at, name, arrangement)) in todo.iter().enumerate() {
        match steps.set_arrangement(&cur, *at, arrangement).await {
            Ok(next) => cur = next,
            Err(stopped) => {
                left.extend(todo[n..].iter().map(|(at, name, arrangement)| {
                    arrangement_by_hand(
                        name,
                        playlist_name,
                        &now[*at].arrangement,
                        arrangement,
                        &stopped.0,
                    )
                }));
                let _ = name;
                break;
            }
        }
    }
    (left, steps.steps)
}

/// AG-24 item 3b: the song's own `Songs` row is replaced by its Playback copy IN THE SAME PLACE: the copy (already in the playlist and
/// reading `copy_arrangement`) is dragged to the original's place, checked, and only then the original is taken out (one try, read
/// back). `Ok(steps)`; `Err(words)` says what is there now; nothing is guessed and the original is only removed when the copy is proven.
pub async fn switch_original(
    host: &dyn ProPresenterHost,
    api: &dyn ProPresenterApi,
    playlist_id: &str,
    playlist_name: &str,
    original: &str,
    copy: &str,
    copy_arrangement: &str,
) -> Result<u32, String> {
    host.row_steps_available().await?;
    let guard = Guard::begin(host, api).await?;
    let mut steps = Steps::new(host, api, guard, playlist_id, playlist_name);
    let mut cur = steps.read().await.map_err(|s| s.0)?;
    let at_original = match original_of(&cur, copy) {
        Original::Unchosen { at, .. } => at,
        Original::None => return Ok(0),
        Original::Chosen { name, arrangement } => {
            return Err(format!(
                "\"{}\" has the arrangement \"{}\" a person chose, so it was left alone.",
                clip(&name),
                clip(&arrangement)
            ))
        }
    };
    let _ = original;
    let Some(at_copy) = cur.iter().position(|e| e.name == copy && !e.is_header()) else {
        return Err(format!(
            "The copy \"{}\" is not in the playlist, so the original was not taken out.",
            clip(copy)
        ));
    };
    if !copy_arrangement.is_empty() && cur[at_copy].arrangement != copy_arrangement {
        return Err(format!(
            "The copy \"{}\" reads \"{}\" and not \"{}\", so the original was not taken out.",
            clip(copy),
            clip(&cur[at_copy].arrangement),
            clip(copy_arrangement)
        ));
    }
    // The copy takes the place of the original: put it where the original is (after it when it comes from below, so the original is
    // taken out last), then take the original out.
    if at_copy != at_original {
        let to = at_original;
        cur = steps.move_entry(&cur, at_copy, to).await.map_err(|s| s.0)?;
    }
    let at_original = cur
        .iter()
        .position(|e| e.name.eq_ignore_ascii_case(original_name(copy)) && !e.is_header())
        .ok_or("The original is no longer in the playlist.")?;
    if cur[at_original].name == copy {
        return Err("The original and the copy read the same, so nothing was taken out.".into());
    }
    steps
        .remove_entry(&cur, at_original)
        .await
        .map_err(|s| s.0)?;
    Ok(steps.steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Applies a plan the way the engine does and returns the final order and the number of moves.
    fn run(desired: &[usize]) -> (Vec<usize>, usize) {
        let mut cur: Vec<usize> = {
            let mut sorted = desired.to_vec();
            sorted.sort_unstable();
            sorted
        };
        let plan = plan_moves(desired);
        for mv in &plan {
            let (from, to) = place_of(&cur, *mv);
            cur = moved(&cur, from, to);
        }
        (cur, plan.len())
    }

    #[test]
    fn a_list_already_in_order_needs_no_move() {
        assert!(plan_moves(&[0, 1, 2, 3]).is_empty());
        assert!(plan_moves(&[]).is_empty());
    }

    #[test]
    fn one_entry_out_of_place_is_one_move_and_the_run_that_is_in_order_stays() {
        // 3 goes to the front: one move.
        assert_eq!(
            plan_moves(&[3, 0, 1, 2]),
            vec![Move {
                element: 3,
                after: None
            }]
        );
        // 0 goes to the end: one move, after 3.
        assert_eq!(
            plan_moves(&[1, 2, 3, 0]),
            vec![Move {
                element: 0,
                after: Some(3)
            }]
        );
        assert_eq!(run(&[2, 0, 1]).1, 1);
    }

    #[test]
    fn every_order_is_reached_with_the_fewest_moves() {
        // All orders of up to 6 entries (and a few longer ones) end in the wanted order, with n - (longest run) moves.
        fn permutations(items: &mut Vec<usize>, k: usize, out: &mut Vec<Vec<usize>>) {
            if k == items.len() {
                out.push(items.clone());
                return;
            }
            for i in k..items.len() {
                items.swap(k, i);
                permutations(items, k + 1, out);
                items.swap(k, i);
            }
        }
        for n in 0..=6 {
            let mut all = Vec::new();
            permutations(&mut (0..n).collect(), 0, &mut all);
            for desired in all {
                let (end, moves) = run(&desired);
                assert_eq!(end, desired, "{desired:?}");
                // The longest increasing run, counted the slow way.
                let mut longest = 0;
                for mask in 0u32..(1 << n) {
                    let picked: Vec<usize> = (0..n)
                        .filter(|i| mask >> i & 1 == 1)
                        .map(|i| desired[i])
                        .collect();
                    if picked.windows(2).all(|w| w[0] < w[1]) {
                        longest = longest.max(picked.len());
                    }
                }
                assert_eq!(moves, n - longest, "{desired:?}");
            }
        }
        let long: Vec<usize> = (0..40).rev().collect();
        assert_eq!(run(&long).0, long);
    }

    #[test]
    fn the_entries_that_lost_their_arrangement_are_found() {
        let entry = |name: &str, arrangement: &str| Entry {
            kind: "presentation".into(),
            name: name.into(),
            uuid: name.to_ascii_uppercase(),
            arrangement: arrangement.into(),
        };
        let before = [entry("A", "Full"), entry("B", "Playback"), entry("C", "")];
        let after = [entry("C", ""), entry("A", ""), entry("B", "Playback")];
        assert_eq!(
            lost_arrangements(&before, &after),
            vec![(0, "Full".to_string(), String::new())]
        );
    }
}
