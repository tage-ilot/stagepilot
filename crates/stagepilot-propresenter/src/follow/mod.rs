//! Following Playback with the lyrics in ProPresenter: the pure part (no ProPresenter contact, no clock, no files).
//!
//! Playback's Library Link gives the lyric cues of a song (`time_s` and a slide number; the slide number is the 0-based RAW
//! cue index in the song file: the cues of every group in file order, whatever the arrangement). ProPresenter's
//! `GET /v1/presentation/active/{n}/trigger` follows the SELECTED arrangement, so a raw index has to become the FLATTENED
//! position `n` in the `Playback` arrangement (the copy the Presenter Link writes). This module checks and places real cues.
//! A song without usable lyric cues has no schedule.
//!
//! Rules (design `SPEC.md`, "How it works" 2 to 4, replaced in part by BUILD-20):
//! * A cue is placed by its SLIDE and the arrangement's ORDER, never by its time ([`walk`]): the entry of the last placed cue, else
//!   the first later entry that holds the cue's slide, else the nearest entry that does, else the cue is a stray (no entry of the
//!   arrangement holds its slide), which is skipped and counted. `n = (cues in the arrangement entries before p) + (raw - first raw
//!   index of that group)`. Time only says WHEN to fire. This keeps repeated groups, same-named groups and background slides right
//!   and needs no section boundary and no lead rule.
//! * The cue list's clock is checked first ([`clock`]): a list made while the song was not loaded in Playback is on the original
//!   recording's clock and is mapped through the arrangement's cuts and repeats ([`pieces`]).
//! * Cues are used only when at least three are placed. When the highest slide number is the file's cue total minus one (nothing was
//!   added to the file) the global raw index is used as it is. When the file has up to [`MAX_EXTRA_CUES`] more cues than Playback
//!   numbers (background or blank slides someone added, or slides the template never cues), the numbers are aligned (see
//!   [`walk::align`], design `SPEC.md`, "Revision 2"). Slides a person added after StagePilot wrote the song are known and taken out
//!   before all this ([`slides`]). A song whose steps would come in sections of another name is refused ([`CueProblem::Elsewhere`]), and
//!   so is a file divided into slides in another way ([`CueProblem::Divided`]), unless the cue times say how ([`numbering`]). Anything else is a `CueProblem`, said in plain words, and the song is
//!   not followed.

pub mod binding;
pub mod by_section;
pub mod by_time;
pub mod clock;
pub mod engine;
pub mod key;
mod left_behind;
pub mod lines;
pub mod numbering;
pub(crate) mod pieces;
pub mod prepare;
mod seats;
pub mod slides;
pub mod walk;

pub use lines::LineFit;
pub use numbering::SlideText;

use crate::pro_file::Song;
use sha2::{Digest, Sha256};

/// How far before a section's start a cue may come and still be that section's (Playback sends cues ahead of the lyric).
pub const SECTION_LEAD_S: f64 = 2.0;
/// How far before a section's start the FIRST slide of a section may be sent and still be that section's. Playback sends it up to
/// one bar ahead (3.2 to 3.4 s at 71 bpm in the real recording), more than [`SECTION_LEAD_S`]; such a cue is only the next
/// section's when it cannot be the continuation of the section it is in (see [`assign`]).
pub const SECTION_LEAD_MAX_S: f64 = 4.0;
/// Fewest cues a song needs to be followed by them.
pub const MIN_CUES: usize = 3;
/// The arrangement the Presenter Link writes and the follower reads.
pub use crate::link::add_songs::PLAYBACK_ARRANGEMENT;

/// One lyric cue from Playback: the second it fires on Playback's played clock, and the raw cue index in the song file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LyricCue {
    pub time_s: f64,
    pub slide: u32,
}

/// One section of Playback's arrangement, in playing order (repeats are separate entries).
#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub name: String,
    pub start: f64,
    pub end: f64,
}

pub(crate) fn is_click(name: &str) -> bool {
    name.eq_ignore_ascii_case("Click")
}

/// Number of opening Click / Count Off sections sharing the one blank slide (zero for Count Off alone).
/// Everything after the opening count-in is part of the song; do not silently drop a later Click.
pub(crate) fn click_lead_in<'a>(
    names: impl IntoIterator<Item = &'a str>,
) -> Result<usize, CueProblem> {
    let mut opening = true;
    let mut count = 0;
    let mut click = false;
    for name in names {
        if is_click(name) {
            if !opening {
                return Err(CueProblem::ClickNotLeadIn);
            }
            click = true;
        } else if !name.eq_ignore_ascii_case("Count Off") && !name.eq_ignore_ascii_case("Count-Off")
        {
            opening = false;
        }
        count += usize::from(opening);
    }
    Ok(if click { count } else { 0 })
}

/// Physical Click interval (not the two-second cue lookahead); a cue at its end belongs elsewhere.
pub(crate) fn click_has_cues(sections: &[Section], cues: &[LyricCue]) -> bool {
    sections
        .iter()
        .filter(|s| is_click(&s.name))
        .any(|s| cues.iter().any(|c| s.start <= c.time_s && c.time_s < s.end))
}

/// One group of the song file, in file order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileGroup {
    pub uuid: String,
    pub name: String,
    /// How many cues (slides) the group has.
    pub cues: usize,
    /// Per cue, whether it has a text element with a visible character (`cues` entries).
    pub has_text: Vec<bool>,
    /// Per cue, how many lines of text its slide shows (`cues` entries; 0 for a blank or background-only slide). A cue with
    /// `lines > 0` has text.
    pub lines: Vec<usize>,
}

impl FileGroup {
    /// The lines of text the whole group shows.
    pub fn text_lines(&self) -> usize {
        self.lines.iter().sum()
    }
}

/// Why the song file cannot be mapped at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MapError {
    /// The file has no arrangement named `Playback`.
    NoPlaybackArrangement,
    /// `Playback` exists but is not the selected arrangement, so ProPresenter's slide numbers would not follow it.
    PlaybackNotSelected,
    /// The arrangement names a group the file does not have.
    UnknownGroup,
    /// A group says it has a number of cues that does not agree with its text list (a bug in the caller).
    Inconsistent,
}

/// The song file as far as following needs it: the groups in file order and the `Playback` arrangement as group positions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SongMap {
    groups: Vec<FileGroup>,
    /// Position in `groups` of each arrangement entry.
    arrangement: Vec<usize>,
    /// Raw index of the first cue of each group.
    group_start: Vec<usize>,
    /// Flat position of the first cue of each arrangement entry.
    entry_base: Vec<usize>,
    /// The usual number of lines of text on a slide that has text (which Playback Lyrics Bus template fits the file).
    usual_lines: Option<usize>,
    /// What every slide says, by raw index; empty when the map was not made from a file ([`numbering`]).
    texts: Vec<SlideText>,
}

/// The groups of a song file in file order as the follower counts them.
pub fn file_groups(song: &Song) -> Vec<FileGroup> {
    song.groups
        .iter()
        .map(|g| FileGroup {
            uuid: g.uuid.clone(),
            name: g.name.clone(),
            cues: g.cue_ids.len(),
            has_text: g.cue_has_text.clone(),
            // A slide with no visible text shows no line, whatever the file's text element holds.
            lines: g
                .cue_lines
                .iter()
                .zip(&g.cue_has_text)
                .map(|(lines, text)| if *text { (*lines).max(1) } else { 0 })
                .collect(),
        })
        .collect()
}

/// Version of [`SongMap::arrangement_hash`]. A binding saved with an older one is rebuilt, not reported as changed.
pub const HASH_VERSION: u8 = 2;

impl SongMap {
    /// From groups in file order and an arrangement given as positions in `groups`.
    pub fn new(groups: Vec<FileGroup>, arrangement: Vec<usize>) -> Result<Self, MapError> {
        if groups
            .iter()
            .any(|g| g.has_text.len() != g.cues || g.lines.len() != g.cues)
        {
            return Err(MapError::Inconsistent);
        }
        if arrangement.iter().any(|g| *g >= groups.len()) {
            return Err(MapError::UnknownGroup);
        }
        let mut group_start = Vec::with_capacity(groups.len());
        let mut total = 0;
        for group in &groups {
            group_start.push(total);
            total += group.cues;
        }
        let mut entry_base = Vec::with_capacity(arrangement.len());
        let mut flat = 0;
        for g in &arrangement {
            entry_base.push(flat);
            flat += groups[*g].cues;
        }
        Ok(Self {
            groups,
            arrangement,
            group_start,
            entry_base,
            usual_lines: None,
            texts: Vec::new(),
        })
    }

    /// From a song file read by `pro_file::Song::read`: its `Playback` arrangement, which must also be the selected one.
    pub fn from_song(song: &Song) -> Result<Self, MapError> {
        let arrangement = song
            .arrangements
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(PLAYBACK_ARRANGEMENT))
            .ok_or(MapError::NoPlaybackArrangement)?;
        if song.selected.as_deref().map(str::to_ascii_lowercase)
            != Some(arrangement.uuid.to_ascii_lowercase())
        {
            return Err(MapError::PlaybackNotSelected);
        }
        let groups = file_groups(song);
        let entries = arrangement
            .group_ids
            .iter()
            .map(|id| {
                song.groups
                    .iter()
                    .position(|g| g.uuid.eq_ignore_ascii_case(id))
                    .ok_or(MapError::UnknownGroup)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut map = Self::new(groups, entries)?;
        map.usual_lines = song.usual_lines();
        map.texts = song
            .groups
            .iter()
            .flat_map(|g| g.cue_words().into_iter().zip(g.cue_goes_on()))
            .map(|(words, goes_on)| SlideText { words, goes_on })
            .collect();
        Ok(map)
    }

    /// The same map saying the file's slides usually have `lines` lines of text (what `from_song` reads from the file; for a map
    /// described by hand).
    pub fn with_lines_per_slide(mut self, lines: Option<usize>) -> Self {
        self.usual_lines = lines;
        self
    }

    /// The usual lines of text per slide that has text (1, 2 or 4 are the Lyrics Bus templates Playback has).
    pub fn lines_per_slide(&self) -> Option<usize> {
        self.usual_lines
    }

    /// The same map knowing what each of its slides says (raw index order).
    pub fn with_texts(mut self, texts: Vec<SlideText>) -> Self {
        self.texts = texts;
        self
    }

    pub fn texts(&self) -> &[SlideText] {
        &self.texts
    }

    pub fn groups(&self) -> &[FileGroup] {
        &self.groups
    }

    /// The group (position in `groups`) of each arrangement entry.
    pub fn arrangement(&self) -> &[usize] {
        &self.arrangement
    }

    /// Cues in the whole file (what Playback's highest slide number plus one must equal).
    pub fn cue_total(&self) -> usize {
        self.groups.iter().map(|g| g.cues).sum()
    }

    /// Cues the arrangement plays in all, repeats counted (the flat slide numbers run `0..flat_total()`).
    pub fn flat_total(&self) -> usize {
        self.arrangement.iter().map(|g| self.groups[*g].cues).sum()
    }

    /// The file group a raw cue index belongs to.
    pub fn group_of_raw(&self, raw: usize) -> Option<usize> {
        if raw >= self.cue_total() {
            return None;
        }
        // The last group that starts at or before `raw` and has cues (empty groups share a start with the next).
        (0..self.groups.len())
            .rev()
            .find(|g| self.groups[*g].cues > 0 && self.group_start[*g] <= raw)
    }

    /// Of the arrangement entries that hold `group`, the one nearest section position `k` (the earlier on a tie).
    pub fn entry_for(&self, group: usize, k: usize) -> Option<usize> {
        self.arrangement
            .iter()
            .enumerate()
            .filter(|(_, g)| **g == group)
            .map(|(p, _)| p)
            .min_by_key(|p| (p.abs_diff(k), *p))
    }

    /// ProPresenter's slide number for raw cue `raw` as played in arrangement entry `entry`.
    pub fn flat_index(&self, entry: usize, raw: usize) -> Option<usize> {
        let group = *self.arrangement.get(entry)?;
        let inside = raw.checked_sub(self.group_start[group])?;
        (inside < self.groups[group].cues).then(|| self.entry_base[entry] + inside)
    }

    /// A stable fingerprint of the arrangement StagePilot follows: the ordered ids of the groups the `Playback` arrangement plays
    /// (the map only exists while `Playback` is the selected arrangement). Slides added to or removed from a group, or a group the
    /// arrangement does not play, do not change it (the map is read again from the file every time); another order, another length
    /// or another group do. Version [`HASH_VERSION`].
    pub fn arrangement_hash(&self) -> String {
        arrangement_hash_of(
            self.arrangement
                .iter()
                .map(|g| self.groups[*g].uuid.as_str()),
        )
    }
}

/// [`SongMap::arrangement_hash`] of the groups with these ids, in playing order.
pub(crate) fn arrangement_hash_of<'a>(groups: impl Iterator<Item = &'a str>) -> String {
    let mut text = String::from("stagepilot-follow-arrangement-2\nselected Playback\n");
    for uuid in groups {
        text.push_str(&format!("a {}\n", uuid.to_ascii_lowercase()));
    }
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// Where a schedule entry came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    /// A Playback lyric cue.
    Cue,
}

/// One slide to fire: at `time_s` (Playback's played clock) trigger slide `flat_index` of the `Playback` arrangement.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    pub time_s: f64,
    /// ProPresenter's slide number in the selected (`Playback`) arrangement.
    pub flat_index: usize,
    /// The raw cue index in the song file (Playback's slide number).
    pub raw: usize,
    /// The arrangement entry this slide was placed in (the pointer of [`walk`]).
    pub section_index: usize,
    /// The Playback section this slide fires in by time (what the status shows, and what a person's click holds until it ends).
    pub playback_section: usize,
    pub kind: StepKind,
}

/// Which timing a song is followed by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Cues,
}

/// Why Playback's cues are not used for a song.
#[derive(Debug, Clone, PartialEq)]
pub enum CueProblem {
    /// Click is only supported as part of a cue-free opening count-in.
    ClickNotLeadIn,
    /// The library has no lyric cues for the song.
    NoCues,
    /// Fewer than `MIN_CUES`.
    TooFew { cues: usize },
    /// The highest slide number is not the file's cue total minus one: the Playback template does not fit the file.
    Mismatch { max_slide: u32, file_cues: usize },
    /// A time that is not a number.
    BadTime,
    /// A cue is later than the end of the song.
    AfterEnd { time_s: f64, slide: u32 },
    /// A cue falls in no section.
    NoSection { time_s: f64, slide: u32 },
    /// The arrangement has cuts, no cue is past its end, and neither the cues as they are nor mapped through the cuts clearly fit
    /// the section names: the list's clock is not known.
    ClockUnknown,
    /// Slides were added to (or taken out of) the song and nothing says which ones are the lyric slides Playback counts.
    AddedText,
    /// The file divides the words into slides in another way than Playback's cues count them, section by section.
    Divided,
    /// The slides the cues name belong to other sections than the ones that play at their times.
    Elsewhere,
    /// ProPresenter has the song open with other groups than its file: a change that is not saved yet.
    NotSaved,
}

impl CueProblem {
    /// Whether another import of the song can say which slides the cues mean ([`key`]). `clocked`: the times each section plays of the
    /// original recording are known, so the clock was judged by the slides the numbers were taken for.
    ///
    /// * The numbers do not fit the slides, or land in other sections: that is what a key is for.
    /// * No cues, too few, or cues with bad times: there is nothing to follow. A Click in the song is about the sections.
    /// * Slides that were changed and cannot be told from the lyrics, or are not saved: no import says which are the song's own.
    pub fn a_key_can_help(&self, clocked: bool) -> bool {
        match self {
            Self::Mismatch { .. } | Self::Divided | Self::Elsewhere | Self::NoSection { .. } => {
                true
            }
            Self::ClockUnknown | Self::AfterEnd { .. } => clocked,
            Self::NoCues
            | Self::TooFew { .. }
            | Self::BadTime
            | Self::ClickNotLeadIn
            | Self::AddedText
            | Self::NotSaved => false,
        }
    }

    /// A short plain phrase for the status line.
    pub fn words(&self) -> String {
        match self {
            Self::NoCues => "no cues".to_string(),
            Self::TooFew { cues } => format!("only {cues} cues (at least {MIN_CUES} are needed)"),
            Self::Mismatch {
                max_slide,
                file_cues,
            } => format!(
                "template does not match the file (cues go to slide {max_slide}, the file has {file_cues})"
            ),
            Self::BadTime => "a cue has no usable time".to_string(),
            Self::AfterEnd { .. } => "cue after the song end".to_string(),
            Self::NoSection { .. } => "a cue is in no section".to_string(),
            Self::ClickNotLeadIn => "Click is not part of the opening count-in or has lyric cues".into(),
            Self::ClockUnknown => "cannot tell which clock these cues use".to_string(),
            Self::AddedText => {
                "slides were changed in ProPresenter and StagePilot cannot tell which are the lyrics"
                    .to_string()
            }
            Self::NotSaved => {
                "the song was changed in ProPresenter and is not saved yet".to_string()
            }
            Self::Divided => {
                "the song's slides are divided in another way than Playback's cues count them"
                    .to_string()
            }
            Self::Elsewhere => {
                "the cues do not fit this arrangement: their slides belong to other sections"
                    .to_string()
            }
        }
    }
}

/// Why a song cannot be followed.
#[derive(Debug, Clone, PartialEq)]
pub enum Unfollowable {
    /// The song file cannot be mapped (see `MapError`): not the arrangement StagePilot wrote.
    File(MapError),
    /// Playback has no lyric cues that can be placed.
    Cues(CueProblem),
    /// Playback has no usable section.
    NoSections,
    /// The `Playback` arrangement does not have one entry per Playback section, so it is not the copy of this arrangement.
    ArrangementDiffers { entries: usize, sections: usize },
}

/// What is known about one song: how it is followed and the slides to fire.
#[derive(Debug, Clone, PartialEq)]
pub struct Schedule {
    pub source: Source,
    /// Ordered by `time_s`.
    pub steps: Vec<Step>,
    pub arrangement_hash: String,
    /// Set when the cues were used with the file's extra slides taken into account (see [`align`]).
    pub alignment: Option<Alignment>,
    /// Playback's lines per slide (1, 2 or 4) worked out from the cues, whether or not they were used (see [`lines::infer`]).
    pub playback_lines: Option<usize>,
    /// The highest slide number among the cues given, whether or not they were used (for the plan's summary line).
    pub cue_max_slide: Option<u32>,
    /// Cues not used because no entry of the `Playback` arrangement holds their slide (a cut section's own lyrics) or they lie in a
    /// cut of the original recording (0 when all are used).
    pub skipped_cues: usize,
    /// Of `skipped_cues`, the cues at or after the end of the arranged song (the clocks are the same one, Playback stops first, so
    /// they can never be reached).
    pub after_end_cues: usize,
    /// The list was made while the song was not loaded in Playback (the original recording's clock) and its times were mapped
    /// through the arrangement's cuts ([`clock`]).
    pub clock_repaired: bool,
}

/// The section position `k` for a time: the latest section with `start - 2 s <= time_s` that the time is also before the end of.
pub fn section_at(sections: &[Section], time_s: f64) -> Result<usize, CueProblemAt> {
    let k = sections
        .iter()
        .rposition(|s| s.start - SECTION_LEAD_S <= time_s);
    match k {
        Some(k) if time_s < sections[k].end => Ok(k),
        Some(_) => {
            if sections.last().is_some_and(|s| time_s >= s.end) {
                Err(CueProblemAt::AfterEnd)
            } else {
                Err(CueProblemAt::NoSection)
            }
        }
        None => Err(CueProblemAt::NoSection),
    }
}

/// Why `section_at` found no section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CueProblemAt {
    AfterEnd,
    NoSection,
}

/// Most cues the file may have beyond the highest slide number Playback sends plus one (blank or background slides someone added
/// to the song). More than that is not a person adding a slide: it is a Lyrics Bus template that does not fit the file (a 2 or
/// 4 Line template against a 1 Line file leaves many slides unnumbered).
pub const MAX_EXTRA_CUES: usize = 8;

/// How the file's extra cues were worked around (see [`align`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alignment {
    /// The cues the file has beyond Playback's numbering: file cue total minus (highest slide + 1).
    pub extras: usize,
    /// Per file group: the cues the file has in front of what Playback counts there (the shift `d` of the design).
    pub shifts: Vec<usize>,
    /// The arrangement entry (the Playback section) whose first slide is worth a look: the first one whose group could not be
    /// placed with certainty (extras inside the group), else the first section that has a cue.
    pub check_section: usize,
    /// Whether the place of the extras inside some group had to be guessed (from which slides have text).
    pub uncertain: bool,
    /// Set when the cues were mapped by lines because Playback's template and the file count lines per slide differently (see
    /// [`lines::by_lines`]); then `extras`, `shifts` and `uncertain` do not apply.
    pub lines: Option<LineFit>,
    /// Set when the cues were mapped section by section ([`by_section::by_sections`]): Playback's slides of each section are
    /// spread over the file's slides of that section; then `extras`, `shifts` and `uncertain` do not apply either.
    pub by_section: bool,
}

/// The slides to fire for a song followed by Playback's cues.
#[derive(Debug, Clone, PartialEq)]
pub struct CuePlan {
    pub steps: Vec<Step>,
    /// Cues left out: strays ([`walk`]), cues inside a cut and cues after the end of the arranged song ([`clock`]).
    pub skipped: usize,
    /// Of `skipped`, the cues after the end of the arranged song (see [`clock`]).
    pub after_end: usize,
    /// The times were mapped from the original recording's clock.
    pub repaired: bool,
    /// `None` for the exact layout (nothing was added to the file).
    pub alignment: Option<Alignment>,
}

/// Checks Playback's cues against the file (rules 3 and 4) and turns them into steps.
pub fn cue_steps(
    map: &SongMap,
    sections: &[Section],
    cues: &[LyricCue],
) -> Result<Vec<Step>, CueProblem> {
    cue_plan(map, sections, cues).map(|plan| plan.steps)
}

/// [`cue_plan_in`] for cues whose clock is taken as it is (the library gave no original times).
pub fn cue_plan(
    map: &SongMap,
    sections: &[Section],
    cues: &[LyricCue],
) -> Result<CuePlan, CueProblem> {
    cue_plan_in(map, sections, &[], cues)
}

/// The cues in time order without duplicates, or why there are none to use.
fn sorted_cues(cues: &[LyricCue]) -> Result<Vec<LyricCue>, CueProblem> {
    if cues.is_empty() {
        return Err(CueProblem::NoCues);
    }
    if cues.iter().any(|c| !c.time_s.is_finite()) {
        return Err(CueProblem::BadTime);
    }
    let mut sorted: Vec<LyricCue> = cues.to_vec();
    sorted.sort_by(|a, b| a.time_s.total_cmp(&b.time_s).then(a.slide.cmp(&b.slide)));
    sorted.dedup_by(|a, b| a.time_s == b.time_s && a.slide == b.slide);
    if sorted.len() < MIN_CUES {
        return Err(CueProblem::TooFew { cues: sorted.len() });
    }
    Ok(sorted)
}

/// A cue list as it is read: on the played clock, with the sections as the copy's arrangement has them.
struct Read {
    clocked: clock::Clocked,
    /// The opening Click and Count Off are one section, as they are one blank entry of the arrangement.
    sections: Vec<Section>,
    lead_in: usize,
}

fn read_cues(
    map: &SongMap,
    sections: &[Section],
    original: &[Option<(f64, f64)>],
    cues: &[LyricCue],
) -> Result<Read, CueProblem> {
    let sorted = sorted_cues(cues)?;
    let lead_in = click_lead_in(sections.iter().map(|s| s.name.as_str()))?;
    // One function reads the clock and checks the opening Click, for the preview as well (BUILD-25A).
    let clocked = clock::repair_for(Some(map), sections, original, &sorted, lead_in)?;
    if clocked.cues.len() < MIN_CUES {
        return Err(CueProblem::TooFew {
            cues: clocked.cues.len(),
        });
    }
    Ok(Read {
        clocked,
        sections: entry_sections(sections, lead_in),
        lead_in,
    })
}

/// The sections as the copy's arrangement has them: the opening Click and Count Off (`lead_in` of them) are one.
fn entry_sections(sections: &[Section], lead_in: usize) -> Vec<Section> {
    if lead_in == 0 {
        return sections.to_vec();
    }
    let mut combined = vec![Section {
        name: "Count Off".into(),
        start: sections[0].start,
        end: sections[lead_in - 1].end,
    }];
    combined.extend_from_slice(&sections[lead_in..]);
    combined
}

/// A song's cues with their times and the sections of its arrangement, as the library gives them.
#[derive(Debug, Clone, Copy)]
pub struct TimedCues<'a> {
    pub sections: &'a [Section],
    pub original: &'a [Option<(f64, f64)>],
    pub cues: &'a [LyricCue],
}

/// The file slides (raw cue indexes) a song shows, in playing order, as the follower reads its cues: what the import builds the
/// arrangement from. `map` needs no arrangement.
pub(crate) fn slides_played(map: &SongMap, song: TimedCues<'_>) -> Result<Vec<usize>, CueProblem> {
    let read = read_cues(map, song.sections, song.original, song.cues)?;
    let cues = &read.clocked.cues;
    let max_slide = cues.iter().map(|c| c.slide).max().unwrap_or(0);
    let total = map.cue_total();
    let extras = total
        .checked_sub(max_slide as usize + 1)
        .filter(|extras| *extras <= MAX_EXTRA_CUES)
        .ok_or(CueProblem::Mismatch {
            max_slide,
            file_cues: total,
        })?;
    let shift = if extras > 0 {
        walk::settle(map, &read.sections, cues, extras)?
    } else {
        Default::default()
    };
    Ok(cues
        .iter()
        .map(|c| c.slide as usize + shift.get(&c.slide).copied().unwrap_or(0))
        .collect())
}

/// Whether the steps are in the sections their slides belong to, by name (a step just before a section may be that section's). A
/// `Chorus 2` in a section `Chorus` is right (the file may have one Chorus only), and a group no section is named after says nothing.
/// A song that is followed right has nearly every step in its section (97 to 100 % on nine real songs, the wrong ones 26 to 67 %).
fn in_their_sections(map: &SongMap, sections: &[Section], steps: &[Step]) -> bool {
    let (counted, wrong) = section_names(map, sections, steps);
    wrong < MIN_CUES || wrong * 4 <= counted
}

/// The steps of groups some section is named after, and how many of them are in none of their sections.
fn section_names(map: &SongMap, sections: &[Section], steps: &[Step]) -> (usize, usize) {
    let word = crate::pro_file::base_word;
    let names: Vec<String> = sections.iter().map(|s| word(&s.name)).collect();
    let (mut counted, mut wrong) = (0, 0);
    for step in steps {
        let Some(group) = map.group_of_raw(step.raw) else {
            continue;
        };
        let name = word(&map.groups()[group].name);
        if name.is_empty() || !names.contains(&name) {
            continue;
        }
        counted += 1;
        wrong += usize::from(!walk::by_time(sections, step.time_s).any(|k| names[k] == name));
    }
    (counted, wrong)
}

/// The cues read on a file whose slides ARE Playback's numbers (a fresh import, [`key`]): the ordinary clock, layout and section rules,
/// but a number is its slide and nothing else, so no lines are counted, nothing is spread over a section and no slide is an added one.
/// `alike`: per group the one to show for it (itself, or one with the same slides that the arrangement plays). The steps are in the
/// arrangement's entries; [`Step::playback_section`] is not worked out.
///
/// Stricter than [`cue_plan_in`]: nothing in the file was changed, so nearly every step is in its section when the numbers are right (97 to
/// 100 % on real songs), and a cue whose group plays at its time has a slide to show.
fn read_by_number(
    map: &SongMap,
    song: TimedCues<'_>,
    alike: &[usize],
) -> Result<CuePlan, CueProblem> {
    let read = read_cues(map, song.sections, song.original, song.cues)?;
    let (sections, cues) = (read.sections.as_slice(), &read.clocked.cues);
    let max_slide = cues.iter().map(|c| c.slide).max().unwrap_or(0);
    let mismatch = CueProblem::Mismatch {
        max_slide,
        file_cues: map.cue_total(),
    };
    let extras = map
        .cue_total()
        .checked_sub(max_slide as usize + 1)
        .filter(|extras| *extras <= MAX_EXTRA_CUES)
        .ok_or(mismatch.clone())?;
    if walk::settle(map, sections, cues, extras)?
        .values()
        .any(|shift| *shift > 0)
    {
        return Err(CueProblem::Divided);
    }
    let raw_of = |cue: &LyricCue| {
        let raw = cue.slide as usize;
        map.group_of_raw(raw).map_or(raw, |g| {
            raw - map.group_start[g] + map.group_start[alike[g]]
        })
    };
    let entries = walk::walk(map, cues, &|c| map.group_of_raw(raw_of(c)));
    let (steps, strays) = walk::steps_of(map, sections, cues, &entries, &raw_of);
    walk::enough(&steps, strays, mismatch)?;
    let (counted, wrong) = section_names(map, sections, &steps);
    let word = crate::pro_file::base_word;
    let left_out = cues.iter().zip(&entries).any(|(cue, entry)| {
        let name = map.group_of_raw(raw_of(cue));
        let name = name.map(|g| word(&map.groups()[g].name));
        entry.is_none()
            && walk::by_time(sections, cue.time_s).all(|k| Some(word(&sections[k].name)) == name)
    });
    if wrong * 10 > counted || counted * 2 < steps.len() || left_out {
        return Err(CueProblem::Elsewhere);
    }
    Ok(CuePlan {
        steps,
        skipped: strays + read.clocked.strays + read.clocked.after_end,
        after_end: read.clocked.after_end,
        repaired: read.clocked.repaired,
        alignment: None,
    })
}

/// [`cue_steps`] with how the numbers were matched to the file.
///
/// `original` holds, per section, the original recording's `(from, to)` seconds (empty when not known): with it the cue list's
/// clock is checked first ([`clock::repair`]). The exact layout (the highest slide number plus one is the file's cue total) is
/// tried first and is unchanged: the slide number is the global raw index. When the file has more cues than that, up to
/// [`MAX_EXTRA_CUES`] more, [`align`] matches the numbers to the file. Anything else is a `Mismatch`. Cues are placed by order,
/// never by time ([`walk`]).
pub fn cue_plan_in(
    map: &SongMap,
    sections: &[Section],
    original: &[Option<(f64, f64)>],
    cues: &[LyricCue],
) -> Result<CuePlan, CueProblem> {
    // Keep the actual section timing for clock repair and for the status/hold indices, but let the
    // cue mapper see the same single blank entry as the copy's ProPresenter arrangement.
    let playback_sections = sections;
    let Read {
        clocked,
        sections,
        lead_in,
    } = read_cues(map, sections, original, cues)?;
    let sections = sections.as_slice();
    let (sorted, repaired, cut_strays, after_end) = (
        clocked.cues,
        clocked.repaired,
        clocked.strays,
        clocked.after_end,
    );
    let total = map.cue_total();
    let max_slide = sorted.iter().map(|c| c.slide).max().unwrap_or(0);
    let mismatch = CueProblem::Mismatch {
        max_slide,
        file_cues: total,
    };
    // Revision 3: Playback's lines per slide against the file's. When they differ, or the file's slides are not the ones that
    // many lines make (a 3-line slide among 2-line ones), the song is followed by lines.
    let file_lines = map.lines_per_slide();
    let playback_lines = lines::infer(map, sections, &sorted);
    let mut planned = None;
    if let Some(playback) = playback_lines {
        let differ = file_lines != Some(playback);
        if differ || !lines::slides_match(map, playback) {
            let by_lines = lines::by_lines(
                map,
                sections,
                &sorted,
                playback,
                file_lines.unwrap_or(playback),
                mismatch.clone(),
            );
            if by_lines.is_ok() || differ {
                planned = Some(by_lines);
            }
        }
    }
    let planned =
        planned.unwrap_or_else(|| exact_or_aligned(map, sections, &sorted, mismatch.clone()));
    // Last try: a series that is no whole number of lines per slide (a real 4 Line series) is followed section by section when
    // every section fits; else the first refusal stands and the song is not followed. A file that is divided in another way is not such
    // a series: which of a section's slides a cue means is not known.
    let planned = match planned {
        Err(CueProblem::Divided) => Err(CueProblem::Divided),
        Err(problem) => {
            by_section::by_sections(map, sections, &sorted, mismatch).map_err(|_| problem)
        }
        done => done,
    };
    let planned = planned.and_then(|plan| {
        if in_their_sections(map, sections, &plan.steps) {
            Ok(plan)
        } else {
            Err(CueProblem::Elsewhere)
        }
    });
    // A file with a line cut or joined in a group or two: the numbers are shared out by group (AG-39).
    let planned = planned.or_else(|problem| {
        numbering::by_groups(map, sections, &sorted, problem.clone()).and_then(|plan| {
            if in_their_sections(map, sections, &plan.steps) {
                Ok(plan)
            } else {
                Err(problem)
            }
        })
    });
    planned.map(|mut plan| {
        seats::settle(map, sections, &mut plan.steps);
        if lead_in > 1 {
            for step in &mut plan.steps {
                step.playback_section = if step.playback_section == 0 {
                    walk::playback_section(&playback_sections[..lead_in], step.time_s)
                } else {
                    step.playback_section + lead_in - 1
                };
            }
            if let Some(alignment) = &mut plan.alignment {
                if alignment.check_section > 0 {
                    alignment.check_section += lead_in - 1;
                }
            }
        }
        plan.skipped += cut_strays + after_end;
        plan.after_end = after_end;
        plan.repaired = repaired;
        plan
    })
}

/// Rules 3 and 4 and Revision 2: the exact layout, else the cues aligned with the file's extra slides.
fn exact_or_aligned(
    map: &SongMap,
    sections: &[Section],
    sorted: &[LyricCue],
    mismatch: CueProblem,
) -> Result<CuePlan, CueProblem> {
    let total = map.cue_total();
    let max_slide = sorted.iter().map(|c| c.slide).max().unwrap_or(0);
    let numbered = max_slide as usize + 1;
    if total == 0 || numbered > total {
        return Err(mismatch);
    }
    let extras = total - numbered;
    if extras > MAX_EXTRA_CUES {
        return Err(mismatch);
    }
    if numbered != total {
        return walk::align(map, sections, sorted, extras, mismatch);
    }
    walk::exact(map, sections, sorted, mismatch)
}

/// How many entries the add made before AG-35 for the copy of these sections and cues ([`crate::pro_file::resolve_by_cues`], else one
/// per section with the opening Click and Count Off sharing the blank one): the number an older copy had when nothing changed in Playback.
fn entries_made_for(
    map: &SongMap,
    sections: &[Section],
    cues: &[LyricCue],
    lead_in: usize,
) -> usize {
    entries_made(map, sections, cues, lead_in, None)
}

/// [`entries_made_for`] for a copy made now: the cues are read with their times (`timed`).
fn entries_made(
    map: &SongMap,
    sections: &[Section],
    cues: &[LyricCue],
    lead_in: usize,
    timed: Option<TimedCues<'_>>,
) -> usize {
    let names: Vec<String> = if lead_in > 0 {
        std::iter::once("Count Off".to_string())
            .chain(sections[lead_in..].iter().map(|s| s.name.clone()))
            .collect()
    } else {
        sections.iter().map(|s| s.name.clone()).collect()
    };
    let by_names = sections.len() - lead_in.saturating_sub(1);
    let Ok(sorted) = sorted_cues(cues) else {
        return by_names;
    };
    let slides: Vec<u32> = sorted.iter().map(|c| c.slide).collect();
    // The add always leaves a blank group (Count Off) in the copy; a file without one is not a copy of this song.
    let Some(blank) = map
        .groups()
        .iter()
        .position(|g| crate::pro_file::normalise(&g.name).is_empty())
    else {
        return by_names;
    };
    let cues = crate::pro_file::CopyCues {
        slides: &slides,
        timed,
    };
    crate::pro_file::cue_entries(map.groups(), blank, &names, cues)
        .map_or(by_names, |entries| entries.len())
}

/// The follow schedule for a song. Missing or unusable cues never produce a schedule.
pub fn build_schedule(
    map: &SongMap,
    sections: &[Section],
    cues: &[LyricCue],
) -> Result<Schedule, Unfollowable> {
    build_schedule_in(map, sections, &[], cues)
}

/// [`build_schedule`] with the original recording's `(from, to)` seconds per section (empty when not known), so a cue list made on
/// the original clock can be repaired ([`clock`]). Cue-built copies need not have one entry per Playback section.
pub fn build_schedule_in(
    map: &SongMap,
    sections: &[Section],
    original: &[Option<(f64, f64)>],
    cues: &[LyricCue],
) -> Result<Schedule, Unfollowable> {
    if sections.is_empty() {
        return Err(Unfollowable::NoSections);
    }
    let plan = cue_plan_in(map, sections, original, cues).map_err(|problem| {
        // The copy has one blank entry for the opening Click and Count Off together; a Click that is not part of the opening is a
        // fact about the sections, not about the arrangement.
        let lead_in = match click_lead_in(sections.iter().map(|s| s.name.as_str())) {
            Ok(lead_in) => lead_in,
            Err(problem) => return Unfollowable::Cues(problem),
        };
        // Name the real problem. A changed arrangement can only cause cues that do not fit the copy (a slide in no place, a cue in no
        // section), and is told from a cue problem by the copy having another number of entries than the same rule makes for the
        // sections Playback has NOW: a copy made from the cues has fewer entries than Playback has sections by design (a group no
        // cue uses is left out), so a plain "fewer entries than sections" is no proof of anything (BUILD-25B). A copy with one entry
        // per section agrees with Playback, whatever the cues would make (AG-36).
        let entries = map.arrangement.len();
        let agrees =
            entries == sections.len() || entries == sections.len() - lead_in.saturating_sub(1);
        if !agrees
            && matches!(
                problem,
                CueProblem::Mismatch { .. } | CueProblem::NoSection { .. }
            )
        {
            let timed = Some(TimedCues {
                sections,
                original,
                cues,
            });
            if entries != entries_made_for(map, sections, cues, lead_in)
                && entries != entries_made(map, sections, cues, lead_in, timed)
            {
                return Unfollowable::ArrangementDiffers {
                    entries,
                    sections: sections.len(),
                };
            }
        }
        Unfollowable::Cues(problem)
    })?;
    Ok(Schedule {
        source: Source::Cues,
        steps: plan.steps,
        arrangement_hash: map.arrangement_hash(),
        alignment: plan.alignment,
        playback_lines: infer_playback_lines_in(map, sections, original, cues),
        cue_max_slide: cues.iter().map(|c| c.slide).max(),
        skipped_cues: plan.skipped,
        after_end_cues: plan.after_end,
        clock_repaired: plan.repaired,
    })
}

/// Playback's lines per slide (1, 2 or 4), worked out from the cues as they come (see [`lines::infer`]); `None` when no template
/// stands out, or the cues cannot be placed.
pub fn infer_playback_lines(
    map: &SongMap,
    sections: &[Section],
    cues: &[LyricCue],
) -> Option<usize> {
    infer_playback_lines_in(map, sections, &[], cues)
}

fn infer_playback_lines_in(
    map: &SongMap,
    sections: &[Section],
    original: &[Option<(f64, f64)>],
    cues: &[LyricCue],
) -> Option<usize> {
    let sorted = sorted_cues(cues).ok()?;
    let lead_in = click_lead_in(sections.iter().map(|s| s.name.as_str())).ok()?;
    let clocked = clock::repair_for(Some(map), sections, original, &sorted, lead_in).ok()?;
    lines::infer(map, sections, &clocked.cues)
}

/// `build_schedule` straight from a song file: its `Playback` arrangement must be the selected one.
pub fn schedule_for_song(
    song: &Song,
    sections: &[Section],
    cues: &[LyricCue],
) -> Result<Schedule, Unfollowable> {
    let map = SongMap::from_song(song).map_err(Unfollowable::File)?;
    build_schedule(&map, sections, cues)
}

#[cfg(test)]
mod after_end_tests;
#[cfg(test)]
mod align_tests;
#[cfg(test)]
mod click_clock_tests;
#[cfg(test)]
mod count_off_tests;
#[cfg(test)]
mod lines_tests;
#[cfg(test)]
mod rig_tests;
#[cfg(test)]
mod tests;
