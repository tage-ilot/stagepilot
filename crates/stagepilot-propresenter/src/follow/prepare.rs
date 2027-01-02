//! Turns what StagePilot knows about each plan song into "can it be followed, and how": the song's Playback data (sections,
//! lyric cues), where it lives in ProPresenter (the binding), the song file read through the Presenter Link host and the
//! schedule (`super::build_schedule`). Slow (it reads ProPresenter's playlist and files), so it never runs on the following
//! path: the follower only reads its last result.

use super::binding::{
    bindings_of_items, playlist_items, stated_uuids, Binding, BindingStore, FileCache, LookError,
    PlaylistItem,
};
use super::key::{words_of_map, worth_importing, SongKey};
use super::slides::{merge_live, Live, Own, Unsure};
use super::{
    build_schedule_in, Alignment, CueProblem, LyricCue, Schedule, Section, SongMap, TimedCues,
    Unfollowable, MIN_CUES,
};
use crate::link::api::{ApiError, LiveGroup, ProPresenterApi};
use crate::link::ProPresenterHost;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use ts_rs::TS;

/// What the status shows for a song, in church-operator words (`SPEC.md`, "Per-song readiness").
pub const FOLLOWING_BY_CUES: &str = "Following by Playback cues";
/// A series whose cues per section are not the file's slides (a real 4 Line template): each section is spread over its slides.
pub const CUES_BY_SECTION: &str =
    "Aligned by section (the file is divided into slides differently than Playback)";
/// Which slides a number stands for is known from another import of the song ([`super::key`]); lines that share a number are timed.
pub const TIMED_BY_WORDS: &str =
    "Following by Playback cues; some lines are timed by their words, check them once in rehearsal";
pub const NO_CUES_TEXT: &str = "Not available: Playback has no lyric cues for this song";
/// The Lyrics Bus template that fits a file whose text slides usually have `lines` lines (what the advice names).
pub fn template_phrase(lines: Option<usize>) -> String {
    match lines {
        // The usual case keeps the words it always had.
        Some(1) => "a ProPresenter 1 Line Template".to_string(),
        Some(n @ (2 | 4)) => format!("the ProPresenter {n} Line Template"),
        _ => "a ProPresenter Line Template that matches the file".to_string(),
    }
}

/// Playback's Lyrics Bus choice (`lyric_cue_type_id`) that is the ProPresenter 1 Line Template. The numbers of the 2 and 4 Line ones are
/// not measured, so nothing is concluded from them.
const ONE_LINE_TEMPLATE: i64 = 0;

/// The name of the Playback template for a file with `lines` lines per slide, when it is one of Playback's three.
pub fn template_name(lines: Option<usize>) -> Option<String> {
    matches!(lines, Some(1 | 2 | 4))
        .then(|| format!("ProPresenter {} Line Template", lines.unwrap_or(0)))
}
pub const ARRANGEMENT_CHANGED: &str = "Arrangement was changed in ProPresenter";
/// What to do when added slides cannot be told from the lyric slides. The first group works because it never holds a lyric.
pub const ADDED_TEXT_ADVICE: &str = "In ProPresenter move the slides you added into the song's first group (the blank one before the lyrics) or delete them, and put back lyric slides that were taken out";
pub const NOT_SAVED_ADVICE: &str =
    "Save the song in ProPresenter. StagePilot looks at it again by itself";
pub const DIVIDED_ADVICE: &str = "Click this song's slides by hand. A new import of the song from MultiTracks may divide it like Playback: import it again with Playback's lyric lines per slide, add it to the playlist again and look here";
pub const ELSEWHERE_ADVICE: &str = "Open this setlist in Playback, load the song and choose its Lyrics Bus template again, so that the cues are made for this arrangement";
/// ProPresenter has another file in memory under this song's file name, and plays that one (AG-36).
pub const OLD_COPY_OPEN: &str =
    "Not available: ProPresenter still plays an older copy of this song that it has in memory";
pub const OLD_COPY_ADVICE: &str = "Restart ProPresenter, then look here again. If this stays, take the song out of the playlist and add it again with StagePilot";
pub const NOT_IN_PLAYLIST: &str = "Not in the ProPresenter playlist";
/// ProPresenter has no active playlist (`GET /v1/playlist/active` says `playlist: null`: at startup and after "clear layers"), so a
/// song with no remembered binding cannot be looked for. That is not a miss: one click on an item of the service playlist fixes it.
pub const NO_ACTIVE_PLAYLIST: &str =
    "ProPresenter has not shown anything from a playlist yet; click any item of the service playlist once";
/// Import preview only: the song is not in ProPresenter yet, so its copy (and so the verdict) exists only after the import.
pub const CHECKED_AFTER_IMPORT: &str = "Checked after the import";
pub const LINK_NOT_READY: &str = "ProPresenter Link not ready";
pub const SWITCH_OFF: &str = "Switch is off";
/// Two more cases the design list does not name.
pub const NOT_IN_PLAYBACK: &str = "Not in Playback's setlist";
pub const SECTIONS_CHANGED: &str =
    "The song's sections changed in Playback since it was added to ProPresenter";
pub const LIBRARY_NOT_READY: &str = "Playback's Library Link not ready";
pub const NO_SECTIONS: &str = "Playback has not given this song's sections yet";

/// What a plan song needs to be judged, taken from the Playback library plan.
#[derive(Debug, Clone, PartialEq)]
pub struct SongInput {
    /// The plan song's key (`LibraryPlanSong::key`).
    pub key: String,
    pub title: String,
    /// Playback's own number for the song in its setlist (what its heartbeat names); `None` when the song is not in Playback.
    pub playback_song_id: Option<i64>,
    /// The MultiTracks number.
    pub content_id: Option<u64>,
    pub sections: Vec<Section>,
    /// Per section, the part of the original recording it plays, `(from, to)` seconds (empty when not known): with it a cue list made
    /// on the original clock is repaired ([`super::clock`]).
    pub original: Vec<Option<(f64, f64)>>,
    pub cues: Vec<LyricCue>,
    /// Playback's Lyrics Bus choice for the song (-1 User Cues, 0 the 1 Line Template); `None` when it is not known.
    pub lyric_cue_type_id: Option<i64>,
}

impl SongInput {
    fn timed(&self) -> TimedCues<'_> {
        TimedCues {
            sections: &self.sections,
            original: &self.original,
            cues: &self.cues,
        }
    }
}

/// Whether and how a song is followed.
#[derive(Debug, Clone, PartialEq)]
pub enum Readiness {
    Cues,
    /// Followed by cues, but the file has slides Playback does not number (blank or background slides someone added), so the
    /// numbers were matched to the file by [`super::align`]: Check. `section` is the one whose first slide is worth a look.
    CuesAligned {
        section: String,
    },
    /// Followed by cues that Playback numbers with another number of lines per slide than the file has: mapped by lines. Check.
    CuesByLines {
        playback: usize,
        file: usize,
    },
    /// Followed by cues whose count per section is not the file's, whatever the lines (a real 4 Line series): each section's
    /// slides are spread over the file's slides of that section. Check.
    CuesBySection,
    /// Followed by cues and the song's key ([`super::key`]): `timed` slides share a number with the one before. Check once.
    CuesByKey {
        timed: usize,
    },
    /// Followed by cues, with something to say about them: the list was on the original recording's clock and its times were
    /// repaired, and/or `skipped` cues were left out (their slide is in no entry of the arrangement, like a cut Intro's lyrics, or
    /// they lie inside a cut): those are not fired and the slide before stays up. `base` is how the cues were matched to the file.
    CuesNoted {
        base: Box<Readiness>,
        notes: CueNotes,
    },
    /// Followed by cues, but `gone` of the song's slides that have a cue are no longer in the file: they are not shown, the slide before
    /// stays up. Check.
    SlidesGone {
        base: Box<Readiness>,
        gone: usize,
    },
    /// No usable lyric cues. Keep the file's lines per slide even though there is no schedule.
    CuesUnavailable {
        problem: CueProblem,
        lines: Option<usize>,
    },
    NotInPlayback,
    NotInPlaylist,
    /// ProPresenter has no active playlist, so the song could not be looked for (see [`NO_ACTIVE_PLAYLIST`]).
    NoActivePlaylist,
    /// Import preview only (a song that is imported first): the copy does not exist yet, so the card gives the verdict after the add.
    CheckedAfterImport,
    ArrangementChanged,
    /// The playlist item is another presentation than the song's file (see [`OLD_COPY_OPEN`]).
    OldCopyOpen,
    SectionsChanged,
    NoSections,
    LinkNotReady,
    /// Playback's Library Link does not answer, so the song's sections and cues are not known.
    LibraryNotReady,
    SwitchOff,
}

/// What was done to a cue list on the way to following it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CueNotes {
    /// The cues were made while the song was not loaded in Playback: their times were mapped through the arrangement's cuts.
    pub repaired: bool,
    /// Cues left out: no slide of the arrangement shows them, or they lie inside a cut.
    pub skipped: usize,
    /// Cues left out because they come at or after the end of the arranged song (Playback stops first).
    pub after_end: usize,
}

impl CueNotes {
    /// The words in brackets after the status: `the cues were made while this song was not loaded in Playback: times repaired; 1 cue
    /// of a cut section skipped`.
    pub fn words(&self) -> String {
        let mut parts = Vec::new();
        if self.repaired {
            parts.push(
                "the cues were made while this song was not loaded in Playback: times repaired"
                    .to_string(),
            );
        }
        if self.skipped > 0 {
            parts.push(format!(
                "{} cue{} of a cut section skipped",
                self.skipped,
                if self.skipped == 1 { "" } else { "s" }
            ));
        }
        if self.after_end > 0 {
            parts.push(if self.after_end == 1 {
                "1 cue after the end of the arranged song was left out".to_string()
            } else {
                format!(
                    "{} cues after the end of the arranged song were left out",
                    self.after_end
                )
            });
        }
        parts.join("; ")
    }
}

impl Readiness {
    /// The words shown for the song.
    pub fn text(&self) -> String {
        match self {
            Self::Cues => FOLLOWING_BY_CUES.to_string(),
            Self::CuesAligned { section } => format!(
                "{FOLLOWING_BY_CUES}, aligned with extra slides (check the first slide of {})",
                if section.trim().is_empty() {
                    "Count Off"
                } else {
                    section.trim()
                }
            ),
            Self::CuesByLines { playback, file } => format!(
                "Aligned by lines (Playback {playback} per slide, the file {file} per slide)"
            ),
            Self::CuesBySection => CUES_BY_SECTION.to_string(),
            Self::CuesByKey { timed: 0 } => FOLLOWING_BY_CUES.to_string(),
            Self::CuesByKey { .. } => TIMED_BY_WORDS.to_string(),
            Self::CuesNoted { base, notes } => format!("{} ({})", base.text(), notes.words()),
            Self::SlidesGone { base, gone } => format!(
                "{} ({gone} lyric slide{} no longer in the song: the slide before stays up)",
                base.text(),
                if *gone == 1 { " is" } else { "s are" }
            ),
            Self::CuesUnavailable { problem, .. } => match problem {
                CueProblem::NoCues => NO_CUES_TEXT.to_string(),
                CueProblem::TooFew { cues } => format!(
                    "Not available: only {cues} lyric cues (at least {MIN_CUES} are needed)"
                ),
                CueProblem::Mismatch { max_slide, file_cues } => format!(
                    "Not available: the cues do not match the file (cues go to slide {max_slide}, file has {file_cues} cues)"
                ),
                other => format!("Not available: the cues cannot be placed ({})", other.words()),
            },
            Self::NotInPlayback => NOT_IN_PLAYBACK.to_string(),
            Self::NotInPlaylist => NOT_IN_PLAYLIST.to_string(),
            Self::NoActivePlaylist => NO_ACTIVE_PLAYLIST.to_string(),
            Self::CheckedAfterImport => CHECKED_AFTER_IMPORT.to_string(),
            Self::ArrangementChanged => ARRANGEMENT_CHANGED.to_string(),
            Self::OldCopyOpen => OLD_COPY_OPEN.to_string(),
            Self::SectionsChanged => SECTIONS_CHANGED.to_string(),
            Self::NoSections => NO_SECTIONS.to_string(),
            Self::LinkNotReady => LINK_NOT_READY.to_string(),
            Self::LibraryNotReady => LIBRARY_NOT_READY.to_string(),
            Self::SwitchOff => SWITCH_OFF.to_string(),
        }
    }

    /// A second line that says what to do, when there is something to do, for a file whose slides have one line of text.
    pub fn advice(&self) -> Option<String> {
        self.advice_for(match self {
            Self::CuesUnavailable { lines, .. } => *lines,
            _ => Some(1),
        })
    }

    /// [`Self::advice`] naming the Playback template that fits a file whose text slides usually have `lines` lines.
    pub fn advice_for(&self, lines: Option<usize>) -> Option<String> {
        match self {
            Self::CuesUnavailable { problem, .. } => Some(match problem {
                CueProblem::NoCues => format!(
                    "In Playback open the song, Lyrics Bus, and choose {}. If Playback only offers \"Request Production Cues\", MultiTracks has not made cues for this song yet.",
                    template_phrase(lines)
                ),
                CueProblem::TooFew { .. } | CueProblem::Mismatch { .. } => format!(
                    "In Playback choose {} for this song", template_phrase(lines)
                ),
                CueProblem::AddedText => ADDED_TEXT_ADVICE.into(),
                CueProblem::NotSaved => NOT_SAVED_ADVICE.into(),
                CueProblem::Divided => DIVIDED_ADVICE.into(),
                CueProblem::Elsewhere => ELSEWHERE_ADVICE.into(),
                _ => "Open the song in Playback and check its Lyrics Bus cues".into(),
            }),
            Self::CuesNoted { base, .. } | Self::SlidesGone { base, .. } => base.advice_for(lines),
            Self::CuesByLines { .. } | Self::CuesBySection => Some(format!(
                "Matching the template is still best: in Playback choose {} for this song",
                template_phrase(lines)
            )),
            Self::OldCopyOpen => Some(OLD_COPY_ADVICE.into()),
            _ => None,
        }
    }

    /// [`Self::advice_for`] a song whose Lyrics Bus choice in Playback may be known: to choose the template it already uses is no advice.
    pub fn advice_knowing(&self, lines: Option<usize>, choice: Option<i64>) -> Option<String> {
        let uses_it = lines == Some(1) && choice == Some(ONE_LINE_TEMPLATE);
        if uses_it && self.advises_a_template() {
            return None;
        }
        self.advice_for(lines)
    }

    /// Whether [`Self::advice_for`] is to choose a template in Playback.
    fn advises_a_template(&self) -> bool {
        match self {
            Self::CuesUnavailable { problem, .. } => matches!(
                problem,
                CueProblem::NoCues | CueProblem::TooFew { .. } | CueProblem::Mismatch { .. }
            ),
            Self::CuesNoted { base, .. } | Self::SlidesGone { base, .. } => {
                base.advises_a_template()
            }
            Self::CuesByLines { .. } | Self::CuesBySection => true,
            _ => false,
        }
    }

    /// Whether the song is refused for a reason a key can help with ([`CueProblem::a_key_can_help`]).
    fn a_key_can_help(&self, song: &SongInput) -> bool {
        let clocked = song.original.iter().any(Option::is_some);
        matches!(self, Self::CuesUnavailable { problem, .. } if problem.a_key_can_help(clocked))
    }

    /// `cues` when the song is followed, else `None`.
    pub fn following(&self) -> Option<&'static str> {
        match self {
            Self::Cues
            | Self::CuesAligned { .. }
            | Self::CuesByLines { .. }
            | Self::CuesBySection
            | Self::CuesByKey { .. }
            | Self::CuesNoted { .. }
            | Self::SlidesGone { .. } => Some("cues"),
            _ => None,
        }
    }

    /// A short code for the window.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Cues => "cues",
            Self::CuesAligned { .. } => "cues_aligned",
            Self::CuesByLines { .. } => "cues_by_lines",
            Self::CuesBySection => "cues_by_section",
            Self::CuesByKey { timed: 0 } => "cues",
            Self::CuesByKey { .. } => "cues_by_key",
            Self::CuesNoted { notes, .. } if notes.repaired => "cues_repaired",
            Self::CuesNoted { .. } | Self::SlidesGone { .. } => "cues_skipping",
            Self::CuesUnavailable { problem, .. } => match problem {
                CueProblem::NoCues => "no_cues",
                CueProblem::TooFew { .. } => "too_few_cues",
                CueProblem::Mismatch { .. } => "cues_do_not_match",
                _ => "cues_unusable",
            },
            Self::NotInPlayback => "not_in_playback",
            Self::NotInPlaylist => "not_in_playlist",
            Self::NoActivePlaylist => "no_active_playlist",
            Self::CheckedAfterImport => "checked_after_import",
            Self::ArrangementChanged => "arrangement_changed",
            Self::OldCopyOpen => "old_copy_open",
            Self::SectionsChanged => "sections_changed",
            Self::NoSections => "no_sections",
            Self::LinkNotReady => "link_not_ready",
            Self::LibraryNotReady => "library_not_ready",
            Self::SwitchOff => "switch_off",
        }
    }
}

/// The same readiness words used by the follower and the Presenter Link import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct AutoPresenterVerdict {
    pub works: bool,
    pub code: String,
    pub text: String,
    pub advice: Option<String>,
    /// `set_template` when the import can set a different Lyrics Bus template in Playback, or fill empty User Cues.
    /// A saved preference wins over the file’s line count. Left out otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fix: Option<String>,
    /// The template that fix would set, in Playback's own words (`ProPresenter 1 Line Template`).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub template: Option<String>,
    /// What the preview says about the fix, before it happens: that StagePilot will do it, or that it could and how to switch that on.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fix_words: Option<String>,
    /// The file's usual lines per slide, when it was read. Not sent anywhere: the fix needs it to name the template.
    #[serde(skip)]
    #[ts(skip)]
    pub lines: Option<usize>,
}

/// The one fix StagePilot can offer for a song that is not available.
pub const FIX_SET_TEMPLATE: &str = "set_template";

impl AutoPresenterVerdict {
    pub fn new(readiness: &Readiness, lines: Option<usize>) -> Self {
        Self {
            works: readiness.following().is_some(),
            code: readiness.code().into(),
            text: readiness.text(),
            advice: readiness.advice_for(lines),
            fix: None,
            template: None,
            fix_words: None,
            lines,
        }
    }

    /// The verdict of a song whose Lyrics Bus choice in Playback may be known ([`Readiness::advice_knowing`]).
    pub fn knowing(readiness: &Readiness, lines: Option<usize>, choice: Option<i64>) -> Self {
        Self {
            advice: readiness.advice_knowing(lines, choice),
            ..Self::new(readiness, lines)
        }
    }
}

/// Status rollup in the same order as the plan, with one reason per unavailable song.
#[derive(Debug, Default, Serialize, TS)]
#[ts(export)]
pub struct FollowSummary {
    pub followable: u32,
    pub total: u32,
    pub not_available: Vec<NotAvailableSong>,
}

#[derive(Debug, Serialize, TS)]
#[ts(export)]
pub struct NotAvailableSong {
    pub key: String,
    pub title: String,
    pub code: String,
    pub text: String,
    pub advice: Option<String>,
}

/// What the window shows of **Reimport song** next to a song.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct ReimportStatus {
    /// The button is there: another import may say how Playback counts this song.
    pub offered: bool,
    pub running: bool,
    /// What is happening, or how it ended.
    pub text: Option<String>,
}

/// Judge exactly the same arrangement and cue data, whether preparing the live schedule or previewing an import.
pub(crate) fn assess(map: &SongMap, song: &SongInput) -> (Readiness, Option<Schedule>) {
    let schedule = build_schedule_in(map, &song.sections, &song.original, &song.cues);
    verdict_of(schedule, map.lines_per_slide(), song)
}

/// [`assess`], and when the cues do not fit the file, the keys the song has ([`super::key`]).
pub(crate) fn assess_keyed(
    map: &SongMap,
    song: &SongInput,
    keys: &[SongKey],
) -> (Readiness, Option<Schedule>) {
    let (readiness, schedule) = assess(map, song);
    match by_key(&readiness, map, &words_of_map(map), song, &|| keys.to_vec()) {
        Some((base, schedule)) => (noted(base, &schedule), Some(schedule)),
        None => (readiness, schedule),
    }
}

/// What the first key that fits says, for a song whose cues were refused for a reason a key can help with.
fn by_key(
    refused: &Readiness,
    map: &SongMap,
    words: &[String],
    song: &SongInput,
    keys: &dyn Fn() -> Vec<SongKey>,
) -> Option<(Readiness, Schedule)> {
    if !refused.a_key_can_help(song) {
        return None;
    }
    let own = |key: &&SongKey| Some(key.content_id) == song.content_id;
    let read = |key: &SongKey| key.read(map, words, song.timed()).ok();
    keys().iter().filter(own).find_map(read).map(|keyed| {
        let timed = keyed.timed;
        (Readiness::CuesByKey { timed }, keyed.schedule)
    })
}

/// [`assess`] for a file someone may have changed: the song is judged on its own slides, then pointed at where they are now.
fn assess_own(
    own: &Own,
    song: &SongInput,
    keys: &dyn Fn() -> Vec<SongKey>,
) -> (Readiness, Option<Schedule>) {
    let mut gone = 0;
    let schedule = build_schedule_in(&own.map, &song.sections, &song.original, &song.cues)
        .and_then(|schedule| {
            let (schedule, missing) = own.translate(schedule).map_err(Unfollowable::Cues)?;
            gone = missing;
            Ok(schedule)
        });
    let (mut readiness, mut schedule) = verdict_of(schedule, own.map.lines_per_slide(), song);
    let keyed = by_key(&readiness, &own.map, &own.words, song, keys)
        .and_then(|(base, schedule)| Some((base, own.translate(schedule).ok()?)));
    if let Some((base, (steps, missing))) = keyed {
        gone = missing;
        readiness = noted(base, &steps);
        schedule = Some(steps);
    }
    if gone == 0 {
        return (readiness, schedule);
    }
    let base = Box::new(readiness);
    (Readiness::SlidesGone { base, gone }, schedule)
}

fn verdict_of(
    schedule: Result<Schedule, Unfollowable>,
    lines: Option<usize>,
    song: &SongInput,
) -> (Readiness, Option<Schedule>) {
    let schedule = match schedule {
        Ok(schedule) => schedule,
        Err(error) => {
            let readiness = match error {
                Unfollowable::NoSections => Readiness::NoSections,
                Unfollowable::ArrangementDiffers { .. } => Readiness::SectionsChanged,
                Unfollowable::File(_) => Readiness::ArrangementChanged,
                Unfollowable::Cues(problem) => Readiness::CuesUnavailable { problem, lines },
            };
            return (readiness, None);
        }
    };
    let base = match &schedule.alignment {
        None => Readiness::Cues,
        Some(Alignment {
            lines: Some(fit), ..
        }) => Readiness::CuesByLines {
            playback: fit.playback,
            file: fit.file,
        },
        Some(Alignment {
            by_section: true, ..
        }) => Readiness::CuesBySection,
        Some(alignment) => Readiness::CuesAligned {
            section: song
                .sections
                .get(alignment.check_section)
                .map(|section| section.name.clone())
                .unwrap_or_default(),
        },
    };
    (noted(base, &schedule), Some(schedule))
}

/// `base` with what was done to the cue list.
fn noted(base: Readiness, schedule: &Schedule) -> Readiness {
    let notes = CueNotes {
        repaired: schedule.clock_repaired,
        // `skipped_cues` counts the cues after the arranged end too; they have their own words.
        skipped: schedule.skipped_cues - schedule.after_end_cues,
        after_end: schedule.after_end_cues,
    };
    if notes == CueNotes::default() {
        base
    } else {
        Readiness::CuesNoted {
            base: Box::new(base),
            notes,
        }
    }
}

/// Everything the follower needs for one followable song.
#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    pub key: String,
    pub title: String,
    pub schedule: Schedule,
    pub binding: Binding,
    /// The name of each section (arrangement entry), in playing order.
    pub section_names: Vec<String>,
    /// The usual lines of text per slide in the song file (which Playback Lyrics Bus template fits it).
    pub lines_per_slide: Option<usize>,
    /// Playback's lines per slide (its Lyrics Bus template: 1, 2 or 4), worked out from its cues; `None` when it has none or they
    /// do not say.
    pub playback_lines: Option<usize>,
}

/// One plan song's verdict.
#[derive(Debug, Clone, PartialEq)]
pub struct SongStatus {
    pub key: String,
    pub title: String,
    pub playback_song_id: Option<i64>,
    pub readiness: Readiness,
    /// Present when the song is followed.
    pub prepared: Option<Arc<Prepared>>,
    /// ProPresenter answers 403 for the song's file: MultiTracks has not authorised it, so ProPresenter may refuse to show it. A
    /// warning only: the song is followed as before.
    pub not_authorised: bool,
    /// What the cues were judged on, when it came to that.
    pub judged: Option<Arc<Judged>>,
    /// The lines per slide worth another import to learn how Playback counts this song, the likeliest first. Empty: **Reimport song** is
    /// not offered.
    pub worth_importing: Vec<u8>,
}

/// The presentation and its slides that a song's cues were judged on.
#[derive(Debug, Clone, PartialEq)]
pub struct Judged {
    presentation_uuid: String,
    file: String,
    own: Own,
}

impl Judged {
    /// Whether `key` makes this song one that is followed, or why not.
    pub fn fits(&self, key: &SongKey, song: &SongInput) -> Result<(), super::key::KeyMiss> {
        let keyed = key.read(&self.own.map, &self.own.words, song.timed())?;
        self.own
            .translate(keyed.schedule)
            .map(|_| ())
            .map_err(super::key::KeyMiss::Cues)
    }
}

impl SongStatus {
    /// This verdict for a song that is being followed since `before`: when only the new cue list cannot be placed, and the presentation
    /// and its slides are the same as before, the schedule that runs goes on (AG-36: Playback writes the cues anew when it loads the
    /// song, and a song must not stop in the middle for that). The caller has seen that Playback's sections are the same.
    pub fn or_as_before(self, before: &SongStatus) -> SongStatus {
        let cues_only = matches!(
            self.readiness,
            Readiness::CuesUnavailable { .. } | Readiness::SectionsChanged
        );
        if cues_only
            && before.prepared.is_some()
            && self.judged.is_some()
            && self.judged == before.judged
        {
            return SongStatus {
                not_authorised: self.not_authorised,
                ..before.clone()
            };
        }
        self
    }

    /// The usual lines of text per slide in the song's file, when the file was read.
    pub fn lines_per_slide(&self) -> Option<usize> {
        match &self.readiness {
            Readiness::CuesUnavailable { lines, .. } => *lines,
            _ => self.prepared.as_ref().and_then(|p| p.lines_per_slide),
        }
    }

    /// Playback's lines per slide as its cues say, when they do.
    pub fn playback_lines(&self) -> Option<usize> {
        self.prepared.as_ref().and_then(|p| p.playback_lines)
    }

    /// The second line that says what to do, naming the template that fits the file.
    pub fn advice(&self) -> Option<String> {
        self.readiness.advice_for(self.lines_per_slide())
    }
}

/// The reader of ProPresenter's playlists and song files.
pub struct Preparer {
    store: Arc<dyn BindingStore>,
    cache: tokio::sync::Mutex<FileCache>,
}

/// What one pass has already read, so each playlist is read once however many songs ask.
#[derive(Default)]
struct Looked {
    playlists: HashMap<String, Option<Vec<PlaylistItem>>>,
    /// The presentation uuids the items of those playlists state.
    stated: std::collections::BTreeSet<String>,
    /// The groups of the presentation on screen (`Some(None)`: asked, and there is none).
    on_screen: Option<Option<(String, Vec<LiveGroup>)>>,
    /// The followable songs of the active playlist (`Err`: it could not be read).
    active: Option<Result<Vec<Binding>, ()>>,
    /// ProPresenter said it has no active playlist.
    no_active_playlist: bool,
}

enum Lookup {
    Found(Binding),
    Missing,
    /// ProPresenter has no active playlist: the song could not be looked for.
    NoActivePlaylist,
    Down,
}

impl Preparer {
    pub fn new(store: Arc<dyn BindingStore>) -> Self {
        Self {
            store,
            cache: tokio::sync::Mutex::new(FileCache::default()),
        }
    }

    pub fn store(&self) -> &Arc<dyn BindingStore> {
        &self.store
    }

    /// Reads the playlist of a job that has just added songs and remembers the songs it can bind (`only`: the files the job
    /// added or found, with `.pro`). Returns how many were remembered.
    pub async fn remember_playlist(
        &self,
        host: &dyn ProPresenterHost,
        api: &dyn ProPresenterApi,
        playlist_id: &str,
        only: &std::collections::BTreeSet<String>,
    ) -> Result<usize, LookError> {
        let mut cache = self.cache.lock().await;
        cache.refresh(host).await?;
        let playlist = api.playlist(playlist_id).await?;
        let found = bindings_of_items(
            host,
            &mut cache,
            playlist_id,
            &playlist_items(&playlist),
            Some(only),
        )
        .await?;
        let mut kept = 0;
        let stored = self.store.all();
        for binding in found {
            let binding = knowing(host, &mut cache, binding, &stored).await;
            if self.store.remember(binding).is_ok() {
                kept += 1;
            }
        }
        Ok(kept)
    }

    /// Every song with the same reason, nothing read from anywhere (a song Playback does not have is said so instead).
    pub fn unavailable(songs: &[SongInput], why: Readiness) -> Vec<SongStatus> {
        songs
            .iter()
            .map(|song| SongStatus {
                key: song.key.clone(),
                title: song.title.clone(),
                playback_song_id: song.playback_song_id,
                readiness: if song.playback_song_id.is_none() && why != Readiness::SwitchOff {
                    Readiness::NotInPlayback
                } else {
                    why.clone()
                },
                prepared: None,
                not_authorised: false,
                judged: None,
                worth_importing: Vec::new(),
            })
            .collect()
    }

    /// Judges every song. `link_ready`: the ProPresenter Link and API are set up (nothing is read from ProPresenter when not).
    pub async fn prepare(
        &self,
        host: &dyn ProPresenterHost,
        api: &dyn ProPresenterApi,
        songs: &[SongInput],
        link_ready: bool,
    ) -> Vec<SongStatus> {
        let verdict = |song: &SongInput, readiness: Readiness| SongStatus {
            key: song.key.clone(),
            title: song.title.clone(),
            playback_song_id: song.playback_song_id,
            readiness,
            prepared: None,
            not_authorised: false,
            judged: None,
            worth_importing: Vec::new(),
        };
        if !link_ready {
            return Self::unavailable(songs, Readiness::LinkNotReady);
        }
        let mut cache = self.cache.lock().await;
        if cache.refresh(host).await.is_err() {
            return songs
                .iter()
                .map(|s| verdict(s, Readiness::LinkNotReady))
                .collect();
        }
        let stored = self.store.all();
        let mut looked = Looked::default();
        let mut out = Vec::with_capacity(songs.len());
        for song in songs {
            if song.playback_song_id.is_none() {
                out.push(verdict(song, Readiness::NotInPlayback));
                continue;
            }
            let Some(content_id) = song.content_id else {
                out.push(verdict(song, Readiness::NotInPlaylist));
                continue;
            };
            let lookup = self
                .binding_for(
                    host,
                    api,
                    content_id,
                    stored.get(&content_id),
                    &mut cache,
                    &mut looked,
                )
                .await;
            let binding = match lookup {
                Lookup::Found(b) => b,
                Lookup::Missing => {
                    out.push(verdict(song, Readiness::NotInPlaylist));
                    continue;
                }
                Lookup::NoActivePlaylist => {
                    out.push(verdict(song, Readiness::NoActivePlaylist));
                    continue;
                }
                Lookup::Down => {
                    out.push(verdict(song, Readiness::LinkNotReady));
                    continue;
                }
            };
            match self
                .judge(host, api, song, binding, &mut cache, &mut looked)
                .await
            {
                Ok((readiness, prepared, not_authorised, judged)) => {
                    let wants_key = readiness.a_key_can_help(song);
                    out.push(SongStatus {
                        key: song.key.clone(),
                        title: song.title.clone(),
                        playback_song_id: song.playback_song_id,
                        readiness,
                        prepared: prepared.map(Arc::new),
                        not_authorised,
                        worth_importing: judged
                            .as_ref()
                            .filter(|j| !j.own.check && wants_key)
                            .map(|j| worth_importing(&j.own.map, &song.cues))
                            .unwrap_or_default(),
                        judged: judged.map(Arc::new),
                    });
                }
                Err(readiness) => out.push(verdict(song, readiness)),
            }
        }
        out
    }

    /// The song's binding: the remembered one while its item is still in its playlist, else the one found in the active playlist
    /// (and then remembered).
    async fn binding_for(
        &self,
        host: &dyn ProPresenterHost,
        api: &dyn ProPresenterApi,
        content_id: u64,
        remembered: Option<&Binding>,
        cache: &mut FileCache,
        looked: &mut Looked,
    ) -> Lookup {
        if let Some(binding) = remembered {
            if !looked.playlists.contains_key(&binding.playlist_id) {
                let read = match api.playlist(&binding.playlist_id).await {
                    Ok(value) => {
                        looked.stated.extend(stated_uuids(&value));
                        Some(playlist_items(&value))
                    }
                    Err(ApiError::NotFound) => None,
                    Err(_) => return Lookup::Down,
                };
                looked.playlists.insert(binding.playlist_id.clone(), read);
            }
            let item = looked
                .playlists
                .get(&binding.playlist_id)
                .and_then(Option::as_ref)
                .and_then(|items| {
                    items
                        .iter()
                        .find(|i| i.presentation_uuid == binding.presentation_uuid)
                });
            if let Some(item) = item {
                let mut binding = binding.clone();
                binding.item_index = item.index;
                return Lookup::Found(binding);
            }
        }
        if looked.active.is_none() {
            looked.active = Some(match api.active_playlist().await {
                Ok(None) => {
                    looked.no_active_playlist = true;
                    Ok(Vec::new())
                }
                Ok(Some(found)) => {
                    let id = &found.playlist_uuid;
                    match api.playlist(id).await {
                        Ok(value) => {
                            looked.stated.extend(stated_uuids(&value));
                            bindings_of_items(host, cache, id, &playlist_items(&value), None)
                                .await
                                .map_err(|_| ())
                        }
                        Err(_) => Err(()),
                    }
                }
                Err(_) => Err(()),
            });
        }
        match looked.active.as_ref() {
            Some(Ok(list)) => match list.iter().find(|b| b.content_id == content_id) {
                Some(found) => {
                    let known = remembered.map(|b| (b.content_id, b.clone())).into_iter();
                    let found = knowing(host, cache, found.clone(), &known.collect()).await;
                    let _ = self.store.remember(found.clone());
                    Lookup::Found(found)
                }
                None if looked.no_active_playlist => Lookup::NoActivePlaylist,
                None => Lookup::Missing,
            },
            Some(Err(())) => Lookup::Down,
            None => Lookup::Missing,
        }
    }

    /// Reads the song's file and builds its schedule; the file must play the arrangement the binding remembers. The last value says
    /// that ProPresenter answers 403 for the song (MultiTracks has not authorised it).
    async fn judge(
        &self,
        host: &dyn ProPresenterHost,
        api: &dyn ProPresenterApi,
        song: &SongInput,
        binding: Binding,
        cache: &mut FileCache,
        looked: &mut Looked,
    ) -> Result<(Readiness, Option<Prepared>, bool, Option<Judged>), Readiness> {
        let parsed = match cache.parsed(host, &binding.file).await {
            Ok(Some(parsed)) => parsed,
            // The copy is gone or is not a song any more.
            Ok(None) => return Err(Readiness::NotInPlaylist),
            Err(_) => return Err(Readiness::LinkNotReady),
        };
        let Ok(map) = parsed.map.as_ref() else {
            return Err(Readiness::ArrangementChanged);
        };
        if parsed.multitracks_id != Some(binding.content_id) {
            return Err(Readiness::ArrangementChanged);
        }
        // The item must be THIS file. Its uuid only says so when ProPresenter states it as the presentation's.
        let item_uuid = &binding.presentation_uuid;
        if looked.stated.contains(&item_uuid.to_ascii_uppercase())
            && cache
                .plays_an_older_file(host, &binding.file, item_uuid)
                .await
        {
            return Err(Readiness::OldCopyOpen);
        }
        let mut binding = binding;
        if binding.bring_up_to_date(map, &parsed.slides) {
            let _ = self.store.remember(binding.clone());
        }
        // What ProPresenter has open may be newer than the file (a change that is not saved yet), and it numbers the slides by that.
        // When it does not say, the file stands.
        let open = api.presentation_groups(&binding.presentation_uuid).await;
        let not_authorised = matches!(open, Err(ApiError::Status(403)));
        // For a song that was just added it may not say (404); for the one on screen it always does.
        let open = match open {
            Ok(None) => {
                if looked.on_screen.is_none() {
                    looked.on_screen =
                        Some(api.active_presentation_groups().await.unwrap_or_default());
                }
                let shown = looked.on_screen.as_ref().and_then(Option::as_ref);
                Ok(shown
                    .filter(|(uuid, _)| uuid.eq_ignore_ascii_case(&binding.presentation_uuid))
                    .map(|(_, groups)| groups.clone()))
            }
            other => other,
        };
        let cannot = |problem| {
            let lines = map.lines_per_slide();
            Ok((
                Readiness::CuesUnavailable { problem, lines },
                None,
                not_authorised,
                None,
            ))
        };
        let live = match open {
            Ok(Some(open)) => merge_live(map, &parsed.slides, &open),
            _ => Live::Same,
        };
        let own = match &live {
            Live::Same => binding.own(map, &parsed.slides),
            Live::Newer(map, slides) => binding.own(map, slides).map(|mut own| {
                own.check = true;
                own
            }),
            Live::Unknown if song.cues.is_empty() => binding.own(map, &parsed.slides),
            Live::Unknown => return cannot(CueProblem::NotSaved),
        };
        let own = match own {
            Ok(own) => own,
            Err(Unsure::Arrangement) => return Err(Readiness::ArrangementChanged),
            Err(Unsure::Slides) => return cannot(CueProblem::AddedText),
        };
        let (readiness, schedule) = assess_own(&own, song, &|| self.store.keys());
        let judged = Judged {
            presentation_uuid: binding.presentation_uuid.clone(),
            file: binding.file.clone(),
            own,
        };
        let prepared = schedule.map(|schedule| Prepared {
            key: song.key.clone(),
            title: song.title.clone(),
            playback_lines: schedule.playback_lines,
            schedule,
            binding,
            section_names: song.sections.iter().map(|s| s.name.clone()).collect(),
            lines_per_slide: map.lines_per_slide(),
        });
        Ok((readiness, prepared, not_authorised, Some(judged)))
    }
}

/// A binding just made from the file, with what the remembered one knows of the song's own slides.
async fn knowing(
    host: &dyn ProPresenterHost,
    cache: &mut FileCache,
    binding: Binding,
    stored: &std::collections::BTreeMap<u64, Binding>,
) -> Binding {
    match cache.parsed(host, &binding.file).await {
        Ok(Some(parsed)) => match parsed.map.as_ref() {
            Ok(map) => {
                let old = stored.get(&binding.content_id);
                binding.knowing(old, map, &parsed.slides)
            }
            Err(_) => binding,
        },
        _ => binding,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noted(base: Readiness, repaired: bool, skipped: usize) -> Readiness {
        Readiness::CuesNoted {
            base: Box::new(base),
            notes: CueNotes {
                repaired,
                skipped,
                after_end: 0,
            },
        }
    }

    #[test]
    fn the_status_says_what_was_done_to_the_cues() {
        assert_eq!(
            noted(Readiness::Cues, true, 1).text(),
            "Following by Playback cues (the cues were made while this song was not loaded in Playback: times repaired; 1 cue of a cut section skipped)"
        );
        assert_eq!(
            noted(Readiness::Cues, true, 0).text(),
            "Following by Playback cues (the cues were made while this song was not loaded in Playback: times repaired)"
        );
        assert_eq!(
            noted(Readiness::Cues, false, 4).text(),
            "Following by Playback cues (4 cues of a cut section skipped)"
        );
        assert_eq!(
            noted(
                Readiness::CuesAligned {
                    section: "Verse 1".into()
                },
                false,
                1
            )
            .text(),
            "Following by Playback cues, aligned with extra slides (check the first slide of Verse 1) (1 cue of a cut section skipped)"
        );
    }

    #[test]
    fn the_codes_and_the_follow_kind_of_a_noted_song() {
        assert_eq!(noted(Readiness::Cues, true, 0).code(), "cues_repaired");
        assert_eq!(noted(Readiness::Cues, true, 2).code(), "cues_repaired");
        assert_eq!(noted(Readiness::Cues, false, 2).code(), "cues_skipping");
        assert_eq!(noted(Readiness::Cues, false, 2).following(), Some("cues"));
        assert_eq!(noted(Readiness::Cues, false, 2).advice(), None);
    }

    #[test]
    fn all_cue_problems_are_unavailable_with_exact_words_and_advice() {
        let template_advice = "In Playback choose the ProPresenter 2 Line Template for this song";
        let check_advice = "Open the song in Playback and check its Lyrics Bus cues";
        for (problem, code, text, advice) in [
            (CueProblem::NoCues, "no_cues", "Not available: Playback has no lyric cues for this song", "In Playback open the song, Lyrics Bus, and choose the ProPresenter 2 Line Template. If Playback only offers \"Request Production Cues\", MultiTracks has not made cues for this song yet."),
            (CueProblem::TooFew { cues: 2 }, "too_few_cues", "Not available: only 2 lyric cues (at least 3 are needed)", template_advice),
            (CueProblem::Mismatch { max_slide: 30, file_cues: 54 }, "cues_do_not_match", "Not available: the cues do not match the file (cues go to slide 30, file has 54 cues)", template_advice),
            (CueProblem::BadTime, "cues_unusable", "Not available: the cues cannot be placed (a cue has no usable time)", check_advice),
            (CueProblem::AfterEnd { time_s: 50.0, slide: 2 }, "cues_unusable", "Not available: the cues cannot be placed (cue after the song end)", check_advice),
            (CueProblem::NoSection { time_s: 20.0, slide: 2 }, "cues_unusable", "Not available: the cues cannot be placed (a cue is in no section)", check_advice),
            (CueProblem::ClockUnknown, "cues_unusable", "Not available: the cues cannot be placed (cannot tell which clock these cues use)", check_advice),
            (CueProblem::Divided, "cues_unusable", "Not available: the cues cannot be placed (the song's slides are divided in another way than Playback's cues count them)", DIVIDED_ADVICE),
            (CueProblem::Elsewhere, "cues_unusable", "Not available: the cues cannot be placed (the cues do not fit this arrangement: their slides belong to other sections)", ELSEWHERE_ADVICE),
        ] {
            let readiness = Readiness::CuesUnavailable { problem, lines: Some(2) };
            let got = AutoPresenterVerdict::new(&readiness, Some(2));
            assert_eq!(readiness.following(), None);
            assert!(!got.works);
            assert_eq!(got.code, code);
            assert_eq!(got.text, text);
            assert_eq!(got.advice.as_deref(), Some(advice));
        }
    }

    /// AG-42: to choose the template the song already uses is no advice. Nothing is guessed: another template, the person's own cues, an
    /// unknown choice or a file with other lines keep it, and so does every other advice.
    #[test]
    fn the_template_a_song_already_uses_is_not_advised() {
        let unavailable = |problem| Readiness::CuesUnavailable {
            problem,
            lines: Some(1),
        };
        for readiness in [
            unavailable(CueProblem::NoCues),
            Readiness::CuesBySection,
            noted(Readiness::CuesBySection, true, 0),
        ] {
            let as_today = readiness.advice_for(Some(1));
            assert!(as_today
                .as_ref()
                .is_some_and(|a| a.contains("1 Line Template")));
            assert_eq!(readiness.advice_knowing(Some(1), Some(0)), None);
            for choice in [None, Some(-1), Some(1), Some(2)] {
                assert_eq!(readiness.advice_knowing(Some(1), choice), as_today);
            }
            for lines in [None, Some(2), Some(4)] {
                let advice = readiness.advice_for(lines);
                assert_eq!(readiness.advice_knowing(lines, Some(0)), advice);
            }
        }
        let other = unavailable(CueProblem::NotSaved);
        assert_eq!(
            other.advice_knowing(Some(1), Some(0)).as_deref(),
            Some(NOT_SAVED_ADVICE)
        );
    }
}
