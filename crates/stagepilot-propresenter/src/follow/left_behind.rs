//! Cues Playback leaves behind when it loads a song (AG-36).
//!
//! When Playback LOADS a song it moves the lyric cues of every part it plays to where that part plays now (the first slide of a section,
//! which comes a moment before it, goes with its section). The cues of a part that is cut stay in the list at their times in the
//! recording. So a loaded list holds cues that nothing will sing: past the end of the arrangement, or in the middle of another section
//! (measured on three songs; in one of them the first cue of the cut part and the Ending's own cue stood on the same second).
//!
//! Such a cue is told by two things together: at its time the RECORDING has a part that is not played, and what plays at that time is
//! another section than its slide's. Past the end of the arrangement the first is enough. Which section a slide belongs to counts only
//! when the other cues, the ones that cannot have been left behind, are where they belong. When a section still goes back and forth in
//! its slides after that, some that were left behind are of the same section and nothing says which: the list is not read this way
//! ([`Loaded::mixed`]).
//!
//! It also means that a cue past the end does not prove that the whole list is on the recording's clock ([`super::clock`]): only a cue
//! that a played part explains does ([`proves_recording`]). For the others the two readings are compared ([`which`]).

use super::clock::Segment;
use super::{pieces, walk, LyricCue, Section, SongMap, MIN_CUES, SECTION_LEAD_MAX_S};
use crate::pro_file::{base_word, normalise};
use std::collections::BTreeMap;

/// What the slides of a list and the sections say about each other.
struct Names<'a> {
    map: &'a SongMap,
    sections: &'a [Section],
    of_section: Vec<String>,
    of_group: Vec<String>,
    /// The file group of every slide number.
    group: BTreeMap<u32, usize>,
    /// The copy has one entry per section, so it says which of several groups of one name a section plays.
    one_each: bool,
}

impl<'a> Names<'a> {
    /// `cues` have their times on the clock of `numbered_on`.
    fn new(
        map: &'a SongMap,
        sections: &'a [Section],
        numbered_on: &[Section],
        cues: &[LyricCue],
    ) -> Self {
        let of_section: Vec<String> = sections.iter().map(|s| normalise(&s.name)).collect();
        let of_group: Vec<String> = map.groups().iter().map(|g| normalise(&g.name)).collect();
        let entries = map.arrangement();
        let agrees =
            |(g, name): (&usize, &String)| of_group[*g] == *name || !of_group.contains(name);
        let one_each =
            entries.len() == sections.len() && entries.iter().zip(&of_section).all(agrees);
        Self {
            map,
            sections,
            group: pieces::groups_of(map, numbered_on, cues),
            of_section,
            of_group,
            one_each,
        }
    }

    /// Whether a slide belongs to section `k`: its group is the one the copy plays there; when the copy does not say, it has the section's
    /// name, or the same word (`Chorus 2` in `Chorus`) when no section has exactly its name. `None`: no section is named after it, which
    /// says nothing.
    fn belongs(&self, slide: u32, k: usize) -> Option<bool> {
        let g = *self.group.get(&slide)?;
        if self.one_each {
            return Some(self.map.arrangement()[k] == g);
        }
        let name = Some(&self.of_group[g]).filter(|n| !n.is_empty())?;
        if self.of_section.contains(name) {
            return Some(self.of_section[k] == *name);
        }
        let word = base_word(name);
        self.of_section
            .iter()
            .any(|s| base_word(s) == word)
            .then(|| base_word(&self.of_section[k]) == word)
    }

    /// Whether the cue comes in a section its slide belongs to: the one it is in, or the one it comes a moment before.
    fn fits(&self, cue: &LyricCue) -> Option<bool> {
        let t = cue.time_s;
        let here = self.sections.iter().position(|s| s.start <= t && t < s.end);
        let mut said = None;
        for k in here.into_iter().chain(walk::by_time(self.sections, t)) {
            match self.belongs(cue.slide, k) {
                Some(true) => return Some(true),
                other => said = said.or(other),
            }
        }
        said
    }

    /// How many cues are in a section their slide belongs to, and how many are not.
    fn count<'c>(&self, cues: impl Iterator<Item = &'c LyricCue>) -> (usize, usize) {
        let (mut right, mut wrong) = (0, 0);
        for cue in cues {
            match self.fits(cue) {
                Some(true) => right += 1,
                Some(false) => wrong += 1,
                None => {}
            }
        }
        (right, wrong)
    }

    /// How many sections show no slide of their own in `shown`, although the whole list `cues` has a cue for such a slide.
    fn silent(&self, shown: &[LyricCue], cues: &[LyricCue]) -> usize {
        let silent = |k: &usize| {
            let s = &self.sections[*k];
            let own = |c: &LyricCue| self.belongs(c.slide, *k) == Some(true);
            let during =
                |c: &LyricCue| s.start - SECTION_LEAD_MAX_S <= c.time_s && c.time_s < s.end;
            cues.iter().any(own) && !shown.iter().any(|c| during(c) && own(c))
        };
        (0..self.sections.len()).filter(silent).count()
    }

    /// Whether a cue that may have been left behind (`cut`) stands among those of a section it could belong to: the section goes back in
    /// its own slides (`11, 12, 11, 13`), other than to sing all of it once more, or has one after the first slide of the next section.
    fn mixes(&self, cues: &[LyricCue], cut: &dyn Fn(f64) -> bool) -> bool {
        // The first and the last slide of a group that the list has.
        let ends = |slide: u32| {
            let own = |s: &&u32| self.group.get(s) == self.group.get(&slide);
            let first = self.group.keys().find(own).copied();
            let last = self.group.keys().rfind(own).copied();
            (first.unwrap_or(slide), last.unwrap_or(slide))
        };
        (0..self.sections.len()).any(|k| {
            let s = &self.sections[k];
            let inside: Vec<&LyricCue> = cues
                .iter()
                .filter(|c| s.start <= c.time_s && c.time_s < s.end)
                .collect();
            let own = |c: &LyricCue| self.belongs(c.slide, k) == Some(true);
            let next = |c: &LyricCue| {
                k + 1 < self.sections.len() && !own(c) && self.belongs(c.slide, k + 1) == Some(true)
            };
            let after_the_next = inside
                .windows(2)
                .any(|pair| next(pair[0]) && own(pair[1]) && cut(pair[1].time_s));
            let own: Vec<&LyricCue> = inside.into_iter().filter(|c| own(c)).collect();
            after_the_next
                || own.windows(2).any(|pair| {
                    let (a, b) = (pair[0], pair[1]);
                    let once_more = a.slide == ends(a.slide).1
                        && b.slide == ends(b.slide).0
                        && b.time_s - a.time_s >= ONCE_MORE_S;
                    b.slide < a.slide && !once_more && (cut(a.time_s) || cut(b.time_s))
                })
        })
    }
}

/// The least time a slide is up before the section starts again from its first one.
const ONCE_MORE_S: f64 = 1.0;

/// Nearly every cue is where it belongs.
fn trusted((right, wrong): (usize, usize)) -> bool {
    right >= MIN_CUES && wrong * 10 <= right + wrong
}

/// The played piece that has the second `t` of the recording.
fn piece_at(segments: &[Segment], t: f64) -> Option<usize> {
    segments.iter().position(|s| s.from <= t && t < s.to)
}

/// Whether `t` is a moment before the end of piece `k` where the recording goes on with a part that is not played: a cue there may
/// already be the first one of that part.
fn before_a_cut(segments: &[Segment], k: usize, t: f64) -> bool {
    let end = segments[k].to;
    t >= end - SECTION_LEAD_MAX_S && !segments.iter().any(|s| (s.from - end).abs() <= 0.05)
}

/// Whether a cue at or after the arrangement's end proves that the list is on the recording's clock: a part that is played has it there,
/// or it is the first slide of a part that is played and comes a moment before it. (Playback moves both when it loads the song, so a
/// loaded list has none.) `sections` are the pieces' own.
pub(super) fn proves_recording(
    map: &SongMap,
    sections: &[Section],
    segments: &[Segment],
    cues: &[LyricCue],
    end: f64,
) -> bool {
    if cues.iter().all(|c| c.time_s < end) {
        return false;
    }
    let names = Names::new(map, sections, &pieces::recorded(sections, segments), cues);
    cues.iter().filter(|c| c.time_s >= end).any(|c| {
        let t = c.time_s;
        match piece_at(segments, t) {
            Some(k) => !before_a_cut(segments, k, t) || names.belongs(c.slide, k) != Some(false),
            None => segments.iter().enumerate().any(|(k, s)| {
                s.from - SECTION_LEAD_MAX_S <= t
                    && t < s.from
                    && names.belongs(c.slide, k) == Some(true)
            }),
        }
    })
}

/// Whether `cue` goes on from the cue before it: the next slide of the same group.
fn goes_on(names: &Names, before: Option<&LyricCue>, cue: &LyricCue) -> bool {
    before.is_some_and(|before| {
        before.slide.checked_add(1) == Some(cue.slide)
            && names.group.get(&before.slide) == names.group.get(&cue.slide)
    })
}

/// A list on the recording's clock without the first slides of parts that are cut: such a slide comes a moment before its part, so it
/// sits at the end of the part before it, which is played, and would flash there. `sections` are the pieces' own.
pub(super) fn without_cut_leads(
    map: &SongMap,
    sections: &[Section],
    segments: &[Segment],
    cues: &[LyricCue],
) -> Vec<LyricCue> {
    let recorded = pieces::recorded(sections, segments);
    let names = Names::new(map, sections, &recorded, cues);
    let sure = Names::new(map, &recorded, &recorded, cues);
    let certain = |c: &&LyricCue| {
        piece_at(segments, c.time_s).is_some_and(|k| !before_a_cut(segments, k, c.time_s))
    };
    if !trusted(sure.count(cues.iter().filter(certain))) {
        return cues.to_vec();
    }
    let leads_into_a_cut = |i: usize| {
        let cue = &cues[i];
        piece_at(segments, cue.time_s).is_some_and(|k| {
            before_a_cut(segments, k, cue.time_s)
                && names.belongs(cue.slide, k) == Some(false)
                && (k + 1 == sections.len() || names.belongs(cue.slide, k + 1) != Some(true))
                && !goes_on(&names, i.checked_sub(1).map(|b| &cues[b]), cue)
        })
    };
    (0..cues.len())
        .filter(|i| !leads_into_a_cut(*i))
        .map(|i| cues[i])
        .collect()
}

/// A list read as Playback has it after loading the song.
pub(super) struct Loaded {
    /// Without the cues that were left behind.
    pub cues: Vec<LyricCue>,
    /// How many those are.
    pub behind: usize,
    /// Some that were left behind are still in it, among those of a section of their own name: it cannot be followed.
    pub mixed: bool,
}

/// See the module doc. `cues` are in time order; `segments` the played parts of the recording.
pub(super) fn loaded(
    map: &SongMap,
    sections: &[Section],
    segments: &[Segment],
    cues: &[LyricCue],
    end: f64,
) -> Loaded {
    let names = Names::new(map, sections, sections, cues);
    let cut = |t: f64| piece_at(segments, t).is_none_or(|k| before_a_cut(segments, k, t));
    let certain = cues.iter().filter(|c| c.time_s < end && !cut(c.time_s));
    let known = trusted(names.count(certain));
    let mut kept: Vec<LyricCue> = Vec::with_capacity(cues.len());
    for cue in cues {
        if cue.time_s >= end {
            continue;
        }
        if known && cut(cue.time_s) && names.fits(cue) == Some(false) {
            // A line that is sung a moment into the next section goes on from the slide before it: that one is the song's.
            let start = sections[walk::playback_section(sections, cue.time_s)].start;
            if !goes_on(&names, kept.last(), cue) || cue.time_s >= start + SECTION_LEAD_MAX_S {
                continue;
            }
        }
        kept.push(*cue);
    }
    Loaded {
        behind: cues.len() - kept.len(),
        mixed: known && names.mixes(&kept, &cut),
        cues: kept,
    }
}

/// The clock of a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Clock {
    Played,
    Recording,
}

/// Which reading of `cues` is the right one: `played` (the list as it is, without what was left behind) or `recording` (mapped through
/// the arrangement). A reading in which a section that is played never shows its own slide, although the list has a cue for it, loses to
/// one that shows it, unless more of the other cues are in a wrong section there. `None`: that does not say.
pub(super) fn which(
    map: &SongMap,
    sections: &[Section],
    recorded: &[Section],
    cues: &[LyricCue],
    played: &[LyricCue],
    recording: &[LyricCue],
) -> Option<Clock> {
    let as_played = Names::new(map, sections, sections, cues);
    let as_recorded = Names::new(map, sections, recorded, cues);
    let (a, b) = (
        as_played.count(played.iter()),
        as_recorded.count(recording.iter()),
    );
    let (quiet_a, quiet_b) = (
        as_played.silent(played, cues),
        as_recorded.silent(recording, cues),
    );
    if trusted(a) && a.1 <= b.1 && quiet_a < quiet_b {
        return Some(Clock::Played);
    }
    if trusted(b) && b.1 <= a.1 && quiet_b < quiet_a {
        return Some(Clock::Recording);
    }
    None
}

/// The reading that has fewer cues in a wrong section, when nearly all of its cues are in a right one.
pub(super) fn fewer_wrong(
    map: &SongMap,
    sections: &[Section],
    recorded: &[Section],
    cues: &[LyricCue],
    played: &[LyricCue],
    recording: &[LyricCue],
) -> Option<Clock> {
    let a = Names::new(map, sections, sections, cues).count(played.iter());
    let b = Names::new(map, sections, recorded, cues).count(recording.iter());
    if trusted(a) && a.1 < b.1 {
        return Some(Clock::Played);
    }
    (trusted(b) && b.1 < a.1).then_some(Clock::Recording)
}
