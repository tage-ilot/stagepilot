//! Which clock a cue list uses (BUILD-20, root cause R2).
//!
//! Playback writes the lyric cues when the Lyrics Bus template is chosen, and maps them through the song's arrangement (cuts, in
//! seconds) only when that song is the LOADED song at that moment. The same song and the same cues come out on the ARRANGED clock
//! (what Playback plays) when it was loaded and on the ORIGINAL recording's clock when it was not (measured: the last cue of "Jesus
//! Be The Name" is at 503.06 s loaded, at 533.06 s not loaded, on an arrangement that is 514.3 s long). An arrangement with nothing
//! cut has one clock and nothing to decide.
//!
//! * A cue later than the arrangement's end that a played part has there in the recording is proof of the original clock (a cue of a part
//!   that is CUT is not: Playback leaves those where they are when it loads the song, [`super::left_behind`]): the list is mapped through the arrangement's own
//!   segments (`orig_start + trim_start .. orig_end - trim_end` laid end to end, the helper's `performed_segments`).
//! * A reading in which a section never shows its own slide loses to one that shows it (AG-36).
//! * Otherwise both readings are scored by how many cues' slide groups carry the name of the section the cue falls in (cues within
//!   one lead of a section start are left out of the count: Playback sends a section's first slide early). One reading is used only
//!   when it is at least twice as good as the other. MultiTracks' section names and its lyric groups are authored apart, so for some
//!   songs the names say nothing (Jesus Be The Name: 30 % against 44 %); then the second look is the tail: the last lyric cue
//!   (the Ending slide) comes a few seconds before the end of the clock it was made on (7 to 13 s in all three songs measured), so
//!   the reading whose tail is the only one no longer than [`MAX_TAIL_S`] is the clock (when both are that short, the shorter one
//!   proves nothing: a list on the original clock whose cut is shorter than the usual tail looks the same). When neither
//!   look is clear the clock is not known and the song is not followed. A tail never wins against names that fit the other reading.
//!
//! # An opening Click (BUILD-25A)
//!
//! Playback puts a click track in FRONT of some songs (a section named `Click`, borrowed from the END of the recording: Angels'
//! `Click` plays the original's 227.8 to 231.9 s at 0 to 4.1 s). It is not part of the recording, it is time INSERTED at the front: every
//! section after it plays 4.1 s later than it sits in the recording. [`edit_of`] only knows cuts, repeats and reorders and calls a
//! shifted-later piece `Other`, so the original clock of such a song was never repaired, and the Click check ran on a list that was
//! still on the original clock (its first cue, a bar before the first Intro, lay "inside" the Click, so the song was refused).
//! [`repair_for`] is the ONE place that reads such a song, for the preview (no song file: `map` is `None`) and for the follower
//! alike: the sections after the Click are re-based by the Click's length (so they sit where they do in the recording when nothing is
//! cut), the existing analysis maps the list through any cuts, and the Click's length is put back on every time. The two readings
//! (the list as it is = the played clock, Holy-like: the song was loaded when the template was chosen; the list on the recording's
//! clock plus the Click) are told apart as above, names then tail, and when neither look is clear the clock is unknown. The Click
//! check is made on the cues on the PLAYED clock, after that.
//!
//! # Cues after the end of an arrangement that was not cut (BUILD-25B)
//!
//! When every section's recording range is known and equal to its played range ([`Edit::None`] with the ranges given), the original
//! and the played clock are ONE clock and Playback stops at the end of the last section: a cue at or after that end can never be
//! reached. It is left out (and said so, [`Clocked::after_end`]) instead of refusing the whole song: MultiTracks cues the lyrics of a
//! whole recording, the arrangement may end before them (the real Holy: the arrangement ends at 309.2 s, the file's last Verse and
//! its Ending are cued at 314.7 to 336.2 s and are not in it). Where the ranges are not known, or the arrangement was cut,
//! repeated or reordered, a cue past the end is the proof of ANOTHER clock (or of a broken list) and stays refused / repaired as
//! before.
//!
//! # Pieces played twice or in another order (AG-35)
//!
//! [`edit_of`] calls such an arrangement [`Edit::Other`]. When every section is as long as its piece of the recording the list can be
//! read through it all the same ([`super::pieces`]): as the recording's clock, where every piece shows its own cues at its own place,
//! or as the played clock, where Playback gives the cues of a repeated piece to one of its plays. When both readings show the same
//! there is nothing to decide; a cue past the end that a piece plays is proof of the recording's clock (one that no piece plays may be a
//! broken list: then only the names can say so); else names and tail decide as above, and a reading the names speak against is never
//! taken for its tail. Two plays of one piece that show different slides speak against the played clock, and cues that no piece plays
//! against the recording's, when the names have nothing against the other reading. When a section is not as long as its piece (a loop)
//! the recording's clock cannot be mapped, and the list is read as it is only when the names say that it fits. When nothing is clear the
//! clock is unknown: a list on the recording's clock runs ahead of the song by every repeat before it.
//!
//! A cue that lies inside a CUT of the original recording has no place on the arranged clock. Playback anchors such a cue before
//! the next kept start by the distance it had (when that is within [`SECTION_LEAD_MAX_S`], the first cue of a section a bar early);
//! any other cue in a cut is a stray: skipped and counted.

use super::{
    click_has_cues, is_click, left_behind, pieces, CueProblem, LyricCue, Section, SongMap,
    MIN_CUES, SECTION_LEAD_MAX_S,
};

/// One kept piece of the original recording and where it starts on the arranged clock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment {
    pub from: f64,
    pub to: f64,
    pub start: f64,
}

/// The longest tail (the last cue to the end of the song) that an Ending slide leaves (3.9 to 13.4 s measured on four songs).
const MAX_TAIL_S: f64 = 20.0;

/// Slack when comparing seconds that went through a database and the helper.
const EPS: f64 = 0.02;

/// What the arrangement did to the recording.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    /// Nothing is known (the library gave no original times) or nothing was cut: one clock.
    None,
    /// Pieces cut out, the rest in order: the original clock can be mapped to the arranged one.
    Cuts(Vec<Segment>),
    /// Repeats, another order or lengths that do not add up: a time on the original clock can mean several places.
    Other,
}

/// The arrangement's own segments, from the sections and the original `(from, to)` of each (`from` and `to` already hold the trims).
pub fn edit_of(sections: &[Section], original: &[Option<(f64, f64)>]) -> Edit {
    if original.len() != sections.len() || sections.is_empty() {
        return Edit::None;
    }
    let mut segments = Vec::with_capacity(sections.len());
    for (section, span) in sections.iter().zip(original) {
        let Some((from, to)) = *span else {
            return Edit::None;
        };
        if !from.is_finite() || !to.is_finite() || to <= from {
            return Edit::None;
        }
        segments.push(Segment {
            from,
            to,
            start: section.start,
        });
    }
    let mut cut = false;
    let mut before: Option<Segment> = None;
    for (i, s) in segments.iter().enumerate() {
        let section_len = sections[i].end - s.start;
        if (section_len - (s.to - s.from)).abs() > 0.1 {
            return Edit::Other;
        }
        if let Some(b) = before {
            // Kept pieces follow each other in the recording and in the arrangement.
            if s.from < b.to - EPS || (s.start - (b.start + (b.to - b.from))).abs() > 0.1 {
                return Edit::Other;
            }
        }
        if s.from - s.start > EPS {
            cut = true;
        } else if s.from - s.start < -EPS {
            return Edit::Other;
        }
        before = Some(*s);
    }
    if cut {
        Edit::Cuts(segments)
    } else {
        Edit::None
    }
}

/// Whether the arrangement's played clock and the recording's clock are PROVEN to be one: the recording's range is known for every
/// section and each equals its played range ([`Edit::None`] says so only when ranges were given; without them it also says "nothing
/// known", which proves nothing).
pub fn one_clock(sections: &[Section], original: &[Option<(f64, f64)>]) -> bool {
    !sections.is_empty()
        && original.len() == sections.len()
        && original.iter().all(|span| {
            span.is_some_and(|(from, to)| from.is_finite() && to.is_finite() && to > from)
        })
        && edit_of(sections, original) == Edit::None
}

/// A time on the original recording's clock as the arranged clock has it: inside a kept piece at its place; inside a cut and within
/// [`SECTION_LEAD_MAX_S`] of the next kept start, that same distance before it; else `None` (a stray).
pub fn to_arranged(segments: &[Segment], t: f64) -> Option<f64> {
    if let Some(s) = segments.iter().find(|s| s.from <= t && t < s.to) {
        return Some(s.start + (t - s.from));
    }
    let next = segments.iter().find(|s| s.from > t)?;
    let distance = next.from - t;
    (distance <= SECTION_LEAD_MAX_S).then(|| (next.start - distance).max(0.0))
}

/// The cues to follow and what was done to them.
#[derive(Debug, Clone, PartialEq)]
pub struct Clocked {
    pub cues: Vec<LyricCue>,
    /// The list was on the original clock and its times were mapped.
    pub repaired: bool,
    /// Cues inside a cut that were left out.
    pub strays: usize,
    /// Cues at or after the end of an arrangement whose two clocks are the same one, left out (never reachable).
    pub after_end: usize,
}

pub(super) fn sorted_by_time(mut cues: Vec<LyricCue>) -> Vec<LyricCue> {
    cues.sort_by(|a, b| a.time_s.total_cmp(&b.time_s).then(a.slide.cmp(&b.slide)));
    cues.dedup_by(|a, b| a.time_s == b.time_s && a.slide == b.slide);
    cues
}

/// How a reading fits, as `(matched, counted)`: of the cues far enough from a section start, how many have a slide whose group is
/// named like the section the cue falls in.
fn score(map: &SongMap, sections: &[Section], readings: &[(f64, u32)]) -> (usize, usize) {
    score_by(sections, readings, &|slide| {
        let group = map.group_of_raw(slide as usize)?;
        Some(map.groups()[group].name.as_str())
    })
}

/// [`score`] with the name of the group a slide number is in given (`None`: not counted).
fn score_by<'a>(
    sections: &[Section],
    readings: &[(f64, u32)],
    name_of: &dyn Fn(u32) -> Option<&'a str>,
) -> (usize, usize) {
    let (mut matched, mut counted) = (0usize, 0usize);
    for (time_s, slide) in readings {
        let near_start = sections
            .iter()
            .any(|s| s.start - SECTION_LEAD_MAX_S <= *time_s && *time_s <= s.start);
        if near_start {
            continue;
        }
        let Some(section) = sections
            .iter()
            .find(|s| s.start <= *time_s && *time_s < s.end)
        else {
            continue;
        };
        let Some(name) = name_of(*slide) else {
            continue;
        };
        counted += 1;
        if name.trim().eq_ignore_ascii_case(section.name.trim()) {
            matched += 1;
        }
    }
    (matched, counted)
}

/// [`score`] as a share (0 when nothing was counted).
fn fit(map: &SongMap, sections: &[Section], readings: &[(f64, u32)]) -> f64 {
    let (matched, counted) = score(map, sections, readings);
    if counted == 0 {
        0.0
    } else {
        matched as f64 / counted as f64
    }
}

/// The cues on the arranged clock, or why that cannot be said. `cues` are sorted by time without duplicates. `original` holds, per
/// section, the original recording's `(from, to)` (empty when the library did not give them: then nothing is changed).
pub fn repair(
    map: &SongMap,
    sections: &[Section],
    original: &[Option<(f64, f64)>],
    cues: &[LyricCue],
) -> Result<Clocked, CueProblem> {
    let plain = || Clocked {
        cues: cues.to_vec(),
        repaired: false,
        strays: 0,
        after_end: 0,
    };
    let Some(end) = sections.last().map(|s| s.end) else {
        return Ok(plain());
    };
    let after = cues.iter().find(|c| c.time_s >= end);
    let after_end = cues.iter().filter(|c| c.time_s >= end).count();
    let segments = match edit_of(sections, original) {
        Edit::Cuts(segments) => segments,
        edit => {
            if edit == Edit::Other {
                if let Some(segments) = pieces::pieces(sections, original) {
                    return through_repeats(map, sections, &segments, cues, end);
                }
            }
            return match after {
                // One proven clock: the cues past the end cannot be reached, they are left out and counted.
                Some(_) if one_clock(sections, original) => {
                    let kept: Vec<LyricCue> =
                        cues.iter().filter(|c| c.time_s < end).copied().collect();
                    if kept.len() < MIN_CUES {
                        Err(CueProblem::TooFew { cues: kept.len() })
                    } else {
                        Ok(Clocked {
                            cues: kept,
                            repaired: false,
                            strays: 0,
                            after_end,
                        })
                    }
                }
                Some(cue) => Err(CueProblem::AfterEnd {
                    time_s: cue.time_s,
                    slide: cue.slide,
                }),
                None if edit == Edit::Other && !names_fit(map, sections, cues) => {
                    Err(CueProblem::ClockUnknown)
                }
                None => Ok(plain()),
            };
        }
    };
    let remapped = || {
        let sung = left_behind::without_cut_leads(map, sections, &segments, cues);
        let mut strays = cues.len() - sung.len();
        let mut out = Vec::with_capacity(cues.len());
        for cue in &sung {
            match to_arranged(&segments, cue.time_s) {
                Some(time_s) => out.push(LyricCue {
                    time_s,
                    slide: cue.slide,
                }),
                None => strays += 1,
            }
        }
        Clocked {
            cues: sorted_by_time(out),
            repaired: true,
            strays,
            after_end: 0,
        }
    };
    if left_behind::proves_recording(map, sections, &segments, cues, end) {
        return Ok(remapped());
    }
    // Either clock could be the one: nothing is later than the end, or only cues of a part that is cut, which Playback leaves where they
    // are when it loads the song. Score both.
    let loaded = left_behind::loaded(map, sections, &segments, cues, end);
    let recording = remapped();
    let plain = || {
        if loaded.mixed {
            return Err(CueProblem::ClockUnknown);
        }
        Ok(Clocked {
            cues: loaded.cues.clone(),
            repaired: false,
            strays: loaded.behind,
            after_end: 0,
        })
    };
    let recorded = pieces::recorded(sections, &segments);
    match left_behind::which(
        map,
        sections,
        &recorded,
        cues,
        &loaded.cues,
        &recording.cues,
    ) {
        Some(left_behind::Clock::Played) => return plain(),
        Some(left_behind::Clock::Recording) => return Ok(recording),
        None => {}
    }
    if after_end > 0 && pieces::same_list(&loaded.cues, &recording.cues) {
        return Ok(recording);
    }
    let as_is: Vec<(f64, u32)> = timed(cues).into_iter().filter(|(t, _)| *t < end).collect();
    let mapped = timed(&recording.cues);
    let (a, b) = (fit(map, sections, &as_is), fit(map, sections, &mapped));
    if b > 0.0 && b >= 2.0 * a {
        return Ok(remapped());
    }
    if a > 0.0 && a >= 2.0 * b {
        return plain();
    }
    // The names do not say: look at how long the song goes on after its last cue on each clock. A song ends a few seconds after its
    // Ending slide (3.9 to 13.4 s in the four songs measured); a tail longer than [`MAX_TAIL_S`] is not an Ending slide's. A reading
    // is taken only when it is the ONLY one with such a tail. When both are plausible (a small cut, or a list on the original clock
    // whose cut is shorter than the usual tail) the shorter tail proves nothing: following the wrong clock fires every slide after
    // the cut late, so the song is not followed instead (reviewed: a cut of 8 s on the original clock came out as "as it is").
    let tail = |readings: &[(f64, u32)]| {
        readings
            .iter()
            .map(|(t, _)| *t)
            .fold(None, |last: Option<f64>, t| {
                Some(last.map_or(t, |l| l.max(t)))
            })
            .map(|last| end - last)
    };
    let plausible = |tail: Option<f64>| tail.is_some_and(|t| (0.0..=MAX_TAIL_S).contains(&t));
    // A reading is not taken for its tail when the names fit the other one and it has more cues in a wrong section than that (AG-36: a
    // cut of one short section left a list on the recording's clock looking as if it was on the played one).
    let better = left_behind::fewer_wrong(
        map,
        sections,
        &recorded,
        cues,
        &loaded.cues,
        &recording.cues,
    );
    match (plausible(tail(&as_is)), plausible(tail(&mapped))) {
        (true, false) if better != Some(left_behind::Clock::Recording) => plain(),
        (false, true) if better != Some(left_behind::Clock::Played) => Ok(remapped()),
        _ => Err(CueProblem::ClockUnknown),
    }
}

fn timed(cues: &[LyricCue]) -> Vec<(f64, u32)> {
    cues.iter().map(|c| (c.time_s, c.slide)).collect()
}

/// [`score`] of `list` with the slide numbers settled on the clock where `cues` have the times of `numbered_on`.
fn settled_score(
    map: &SongMap,
    sections: &[Section],
    list: &[LyricCue],
    numbered_on: &[Section],
    cues: &[LyricCue],
) -> (usize, usize) {
    let groups = pieces::groups_of(map, numbered_on, cues);
    score_by(sections, &timed(list), &|slide| {
        Some(map.groups()[*groups.get(&slide)?].name.as_str())
    })
}

/// Whether the names say that a list is on the clock of these sections: nearly every slide is in a section it is named after.
fn names_fit(map: &SongMap, sections: &[Section], cues: &[LyricCue]) -> bool {
    let (matched, counted) = settled_score(map, sections, cues, sections, cues);
    matched >= MIN_CUES && (counted - matched) * 10 <= counted
}

/// The cues of an arrangement that plays pieces twice or in another order (see the module doc).
fn through_repeats(
    map: &SongMap,
    sections: &[Section],
    segments: &[Segment],
    cues: &[LyricCue],
    end: f64,
) -> Result<Clocked, CueProblem> {
    let loaded = left_behind::loaded(map, sections, segments, cues, end);
    let played = pieces::with_repeats(map, sections, segments, &loaded.cues);
    let original = pieces::to_played(map, sections, segments, cues);
    let as_played = || {
        if loaded.mixed {
            return Err(CueProblem::ClockUnknown);
        }
        Ok(Clocked {
            cues: played.cues.clone(),
            repaired: false,
            strays: loaded.behind,
            after_end: 0,
        })
    };
    let as_original = || {
        if original.unsure || original.strays * 2 > cues.len() {
            return Err(CueProblem::ClockUnknown);
        }
        Ok(Clocked {
            cues: original.cues.clone(),
            repaired: true,
            strays: original.strays,
            after_end: 0,
        })
    };
    let after = cues.iter().find(|c| c.time_s >= end);
    if left_behind::proves_recording(map, sections, segments, cues, end) {
        return as_original();
    }
    if after.is_none() && !original.unsure && pieces::same_list(&played.cues, &original.cues) {
        return as_played();
    }
    // Each reading with the slide numbers settled on its own clock.
    let recorded = pieces::recorded(sections, segments);
    let a = settled_score(map, sections, cues, sections, cues);
    let b = settled_score(map, sections, &original.cues, &recorded, cues);
    let says = left_behind::which(map, sections, &recorded, cues, &played.cues, &original.cues);
    // A section that never shows its own slide on the recording's clock, and does on the played one: the song was loaded.
    if says == Some(left_behind::Clock::Played) && !played.conflict {
        return as_played();
    }
    let share = |(matched, counted): (usize, usize)| matched as f64 / counted.max(1) as f64;
    let wrong = |(matched, counted): (usize, usize)| counted - matched;
    let clearly = |this, other| {
        (share(this) > 0.0 && share(this) >= 2.0 * share(other))
            || (wrong(other) >= MIN_CUES && wrong(other) >= 2 * wrong(this))
    };
    if let Some(cue) = after {
        return if clearly(b, a) || says == Some(left_behind::Clock::Recording) {
            as_original()
        } else if clearly(a, b) && names_fit(map, sections, cues) {
            as_played()
        } else {
            Err(CueProblem::AfterEnd {
                time_s: cue.time_s,
                slide: cue.slide,
            })
        };
    }
    match (clearly(a, b), clearly(b, a)) {
        (true, false) => return as_played(),
        (false, true) => return as_original(),
        _ => {}
    }
    // Two plays of one piece that show different slides speak against the played clock, cues that no piece plays against the
    // recording's; either counts only when the names have nothing against the other reading.
    if played.conflict && wrong(a) > 0 && wrong(b) == 0 {
        return as_original();
    }
    if !played.conflict
        && a.0 >= MIN_CUES
        && wrong(a) == 0
        && wrong(b) + original.strays >= MIN_CUES
    {
        return as_played();
    }
    match (
        plausible_tail(end, &timed(cues)),
        plausible_tail(end, &timed(&original.cues)),
    ) {
        (true, false) if wrong(a) <= wrong(b) && !played.conflict => as_played(),
        (false, true) if wrong(b) <= wrong(a) => as_original(),
        _ => Err(CueProblem::ClockUnknown),
    }
}

/// Seconds the opening Click sections (the Click ones of the first `lead_in` sections) add in front of the recording.
pub fn inserted_by_click(sections: &[Section], lead_in: usize) -> f64 {
    sections
        .iter()
        .take(lead_in)
        .filter(|s| is_click(&s.name))
        .map(|s| s.end - s.start)
        .sum()
}

/// The sections after the opening Click and their original `(from, to)`.
type AfterClick = (Vec<Section>, Vec<Option<(f64, f64)>>);

/// Sections after the opening Click (Count Off stays: it is the recording's own), re-based by the Click's length, with their original
/// `(from, to)`; `None` when the library gave no usable original times for them.
fn after_click(
    sections: &[Section],
    original: &[Option<(f64, f64)>],
    lead_in: usize,
) -> Option<AfterClick> {
    if original.len() != sections.len() {
        return None;
    }
    let (mut rest, mut spans, mut shift) = (Vec::new(), Vec::new(), 0.0);
    for (i, (section, span)) in sections.iter().zip(original).enumerate() {
        if i < lead_in && is_click(&section.name) {
            shift += section.end - section.start;
            continue;
        }
        let (from, to) = (*span)?;
        if !from.is_finite() || !to.is_finite() || to <= from {
            return None;
        }
        rest.push(Section {
            name: section.name.clone(),
            start: section.start - shift,
            end: section.end - shift,
        });
        spans.push(*span);
    }
    (!rest.is_empty()).then_some((rest, spans))
}

/// The cues on the arranged clock (see the module doc for an opening Click), or why that cannot be said. `lead_in` is the number of
/// opening Click / Count Off sections ([`super::click_lead_in`]); zero is a song with no Click, read by [`repair`]. `map` is `None`
/// where the song file is not at hand (the preview): the names cannot be scored, so a clock that only the names could tell is
/// `ClockUnknown` there, and the caller says nothing about it. The check that no cue lies inside a Click (on the played clock) is
/// made here, so the preview and the follower cannot disagree about it.
pub fn repair_for(
    map: Option<&SongMap>,
    sections: &[Section],
    original: &[Option<(f64, f64)>],
    cues: &[LyricCue],
    lead_in: usize,
) -> Result<Clocked, CueProblem> {
    let cues = sorted_by_time(cues.to_vec());
    let plain = Clocked {
        cues: cues.clone(),
        repaired: false,
        strays: 0,
        after_end: 0,
    };
    if lead_in == 0 {
        return match map {
            Some(map) => repair(map, sections, original, &cues),
            None => Ok(plain),
        };
    }
    let checked = |clocked: Clocked| {
        if click_has_cues(&sections[..lead_in.min(sections.len())], &clocked.cues) {
            Err(CueProblem::ClickNotLeadIn)
        } else {
            Ok(clocked)
        }
    };
    let inserted = inserted_by_click(sections, lead_in);
    let (Some(end), Some((rest, spans))) = (
        sections.last().map(|s| s.end),
        after_click(sections, original, lead_in).filter(|_| inserted > EPS),
    ) else {
        // No original times: nothing says the list is on another clock, it is read as it is (as for any song).
        return checked(match map {
            Some(map) => repair(map, sections, original, &cues)?,
            None => plain,
        });
    };
    // Nothing cut after the Click: a cue at or after the end cannot be reached on the played clock, nor on the recording's (the Click's
    // length is only added to it): it is left out, as for a song with no Click.
    let (cues, dropped) = if edit_of(&rest, &spans) == Edit::None {
        let kept: Vec<LyricCue> = cues.iter().filter(|c| c.time_s < end).copied().collect();
        let dropped = cues.len() - kept.len();
        (kept, dropped)
    } else {
        (cues, 0)
    };
    if dropped > 0 && cues.len() < MIN_CUES {
        return Err(CueProblem::TooFew { cues: cues.len() });
    }
    let mut plain = Clocked {
        cues: cues.clone(),
        repaired: false,
        strays: 0,
        after_end: dropped,
    };
    // What Playback left behind of the parts that are cut, when it loaded the song, is no part of the played list.
    let cut = match (map, edit_of(&rest, &spans)) {
        (Some(map), Edit::Cuts(segments)) => Some((map, segments)),
        (Some(map), Edit::Other) => pieces::pieces(&rest, &spans).map(|segments| (map, segments)),
        _ => None,
    };
    let (mut proven, mut mixed) = (true, false);
    if let Some((map, segments)) = &cut {
        proven = left_behind::proves_recording(map, &rest, segments, &cues, end);
        let loaded = left_behind::loaded(map, sections, segments, &cues, end);
        plain.strays = loaded.behind;
        plain.cues = loaded.cues;
        mixed = loaded.mixed;
    }
    // The list on the recording's clock, as the played clock has it: through the cuts and repeats (if any), then the Click in front.
    let mut unsure = false;
    let (original_cues, strays) = match edit_of(&rest, &spans) {
        Edit::Cuts(segments) => {
            let sung = match map {
                Some(map) => left_behind::without_cut_leads(map, &rest, &segments, &cues),
                None => cues.clone(),
            };
            let mut strays = cues.len() - sung.len();
            let mut out = Vec::with_capacity(cues.len());
            for cue in &sung {
                match to_arranged(&segments, cue.time_s) {
                    Some(time_s) => out.push(LyricCue {
                        time_s: time_s + inserted,
                        slide: cue.slide,
                    }),
                    None => strays += 1,
                }
            }
            (out, strays)
        }
        Edit::Other => {
            // Without the song file the slides have no groups, so nothing says which cue leads into which piece.
            let Some(map) = map else {
                return Err(CueProblem::ClockUnknown);
            };
            let Some(segments) = pieces::pieces(&rest, &spans) else {
                return if names_fit(map, sections, &cues) {
                    checked(plain)
                } else {
                    Err(CueProblem::ClockUnknown)
                };
            };
            let mut back = pieces::to_played(map, &rest, &segments, &cues);
            for cue in &mut back.cues {
                cue.time_s += inserted;
            }
            unsure = back.unsure;
            let after_the_click = &sections[sections.len() - rest.len()..];
            plain.cues = pieces::with_repeats(map, after_the_click, &segments, &plain.cues).cues;
            (back.cues, back.strays)
        }
        Edit::None => (
            cues.iter()
                .map(|c| LyricCue {
                    time_s: c.time_s + inserted,
                    slide: c.slide,
                })
                .collect(),
            0,
        ),
    };
    let original_clock = || {
        if unsure {
            return Err(CueProblem::ClockUnknown);
        }
        checked(Clocked {
            cues: sorted_by_time(original_cues.clone()),
            repaired: true,
            strays,
            after_end: dropped,
        })
    };
    let played_clock = || {
        if mixed {
            return Err(CueProblem::ClockUnknown);
        }
        checked(plain.clone())
    };
    // Cues past the end that only a part that is cut explains: Playback leaves them there, so the two readings are compared.
    if let Some((map, segments)) = cut.filter(|_| !proven && cues.iter().any(|c| c.time_s >= end)) {
        let recorded = pieces::recorded(&rest, &segments);
        match left_behind::which(map, sections, &recorded, &cues, &plain.cues, &original_cues) {
            Some(left_behind::Clock::Played) => return played_clock(),
            Some(left_behind::Clock::Recording) => return original_clock(),
            None => {}
        }
    }
    // A cue later than the song's end cannot be on that clock.
    let played_past = cues.iter().find(|c| c.time_s >= end);
    let original_past = original_cues.iter().any(|c| c.time_s >= end);
    match (played_past, original_past) {
        (Some(cue), true) => {
            return Err(CueProblem::AfterEnd {
                time_s: cue.time_s,
                slide: cue.slide,
            })
        }
        (Some(_), false) => return original_clock(),
        (None, true) => return played_clock(),
        (None, false) => {}
    }
    let Some(map) = map else {
        return Err(CueProblem::ClockUnknown);
    };
    let as_is = timed(&cues);
    let moved: Vec<(f64, u32)> = original_cues.iter().map(|c| (c.time_s, c.slide)).collect();
    let (a, b) = (fit(map, sections, &as_is), fit(map, sections, &moved));
    if b > 0.0 && b >= 2.0 * a {
        return original_clock();
    }
    if a > 0.0 && a >= 2.0 * b {
        return played_clock();
    }
    // Moving a list by the Click's few seconds only changes the verdict of the cues near the section starts (a section's first slide
    // is sent early), so the shares above seldom differ by a factor of two even when one reading is plainly wrong (Angels: 68 % and
    // 96 %). The cues that are in the wrong section are what tells the clocks apart: a reading is refused when it has at least
    // [`MIN_CUES`] of them and twice as many as the other.
    let bad = |readings: &[(f64, u32)]| {
        let (matched, counted) = score(map, sections, readings);
        counted - matched
    };
    let (played_bad, original_bad) = (bad(&as_is), bad(&moved));
    if played_bad >= MIN_CUES && played_bad >= 2 * original_bad {
        return original_clock();
    }
    if original_bad >= MIN_CUES && original_bad >= 2 * played_bad {
        return played_clock();
    }
    match (plausible_tail(end, &as_is), plausible_tail(end, &moved)) {
        (true, false) => played_clock(),
        (false, true) => original_clock(),
        _ => Err(CueProblem::ClockUnknown),
    }
}

/// Whether the song goes on after its last cue for no longer than an Ending slide's tail.
fn plausible_tail(end: f64, readings: &[(f64, u32)]) -> bool {
    readings
        .iter()
        .map(|(t, _)| *t)
        .reduce(f64::max)
        .is_some_and(|last| (0.0..=MAX_TAIL_S).contains(&(end - last)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(name: &str, start: f64, end: f64) -> Section {
        Section {
            name: name.into(),
            start,
            end,
        }
    }

    /// Count Off 0-5 (original 0-5), the original's 5-15 cut, Verse 15-25 (arranged 5-15), Chorus 25-35 (arranged 15-25).
    fn cut_once() -> (Vec<Section>, Vec<Option<(f64, f64)>>) {
        (
            vec![
                section("Count Off", 0.0, 5.0),
                section("Verse", 5.0, 15.0),
                section("Chorus", 15.0, 25.0),
            ],
            vec![Some((0.0, 5.0)), Some((15.0, 25.0)), Some((25.0, 35.0))],
        )
    }

    #[test]
    fn nothing_cut_is_one_clock() {
        let sections = vec![section("A", 0.0, 10.0), section("B", 10.0, 20.0)];
        let original = vec![Some((0.0, 10.0)), Some((10.0, 20.0))];
        assert_eq!(edit_of(&sections, &original), Edit::None);
        assert_eq!(edit_of(&sections, &[]), Edit::None);
        assert_eq!(edit_of(&sections, &[None, None]), Edit::None);
    }

    #[test]
    fn a_cut_gives_segments_and_repeats_do_not() {
        let (sections, original) = cut_once();
        let Edit::Cuts(segments) = edit_of(&sections, &original) else {
            panic!("cuts");
        };
        assert_eq!(segments.len(), 3);
        assert_eq!(
            segments[1],
            Segment {
                from: 15.0,
                to: 25.0,
                start: 5.0
            }
        );
        // A section played twice has no single arranged time for an original one.
        let sections = vec![section("A", 0.0, 10.0), section("A", 10.0, 20.0)];
        let original = vec![Some((0.0, 10.0)), Some((0.0, 10.0))];
        assert_eq!(edit_of(&sections, &original), Edit::Other);
    }

    #[test]
    fn times_are_mapped_through_the_kept_pieces() {
        let (sections, original) = cut_once();
        let Edit::Cuts(segments) = edit_of(&sections, &original) else {
            panic!("cuts");
        };
        assert_eq!(to_arranged(&segments, 2.0), Some(2.0));
        assert_eq!(to_arranged(&segments, 16.5), Some(6.5));
        assert_eq!(to_arranged(&segments, 25.0), Some(15.0));
        // In the cut and within one lead of the next kept start: that distance before it.
        assert_eq!(to_arranged(&segments, 12.0), Some(2.0));
        // In the cut, far from the next kept start: no place.
        assert_eq!(to_arranged(&segments, 8.0), None);
        // After the last kept piece.
        assert_eq!(to_arranged(&segments, 36.0), None);
    }

    #[test]
    fn a_cue_anchored_before_the_first_start_stays_on_the_clock() {
        let segments = [Segment {
            from: 10.0,
            to: 20.0,
            start: 0.0,
        }];
        assert_eq!(to_arranged(&segments, 8.0), Some(0.0));
    }

    fn group(name: &str, cues: usize) -> crate::follow::FileGroup {
        crate::follow::FileGroup {
            uuid: name.into(),
            name: name.into(),
            cues,
            has_text: vec![true; cues],
            lines: vec![1; cues],
        }
    }

    /// Verse (slides 0-1) and Chorus (2-3) on an arrangement that cut 10 s out of the Verse's front: Count Off 0-5 (original 0-5),
    /// Verse 5-15 (original 15-25), Chorus 15-25 (original 25-35).
    type Song = (SongMap, Vec<Section>, Vec<Option<(f64, f64)>>);

    fn song() -> Song {
        let (sections, original) = cut_once();
        let map = SongMap::new(
            vec![group("Count Off", 1), group("Verse", 2), group("Chorus", 2)],
            vec![0, 1, 2],
        )
        .unwrap();
        (map, sections, original)
    }

    fn cue(time_s: f64, slide: u32) -> LyricCue {
        LyricCue { time_s, slide }
    }

    #[test]
    fn a_cue_past_the_end_proves_the_original_clock_and_the_list_is_mapped() {
        let (map, sections, original) = song();
        // Original clock: the Chorus' last cue at 33 s is past the arrangement's 25 s.
        let cues = [cue(16.0, 1), cue(18.0, 2), cue(26.0, 3), cue(33.0, 4)];
        let got = repair(&map, &sections, &original, &cues).unwrap();
        assert!(got.repaired);
        assert_eq!(got.strays, 0);
        assert_eq!(
            got.cues.iter().map(|c| c.time_s).collect::<Vec<_>>(),
            [6.0, 8.0, 16.0, 23.0]
        );
        // A cue deep inside a cut is a stray and is counted.
        let cues = [cue(8.0, 1), cue(18.0, 2), cue(26.0, 3), cue(33.0, 4)];
        let got = repair(&map, &sections, &original, &cues).unwrap();
        assert_eq!((got.cues.len(), got.strays), (3, 1));
    }

    #[test]
    fn without_the_original_times_a_cue_past_the_end_is_refused_as_before() {
        let (map, sections, _) = song();
        let cues = [cue(1.0, 0), cue(26.0, 3)];
        assert_eq!(
            repair(&map, &sections, &[], &cues),
            Err(CueProblem::AfterEnd {
                time_s: 26.0,
                slide: 3
            })
        );
    }

    #[test]
    fn names_decide_when_one_reading_is_clearly_better() {
        let (map, sections, original) = song();
        // On the arranged clock the Verse cues (slides 1) fall in the Verse (5-15) and the Chorus cues in the Chorus (15-25).
        let cues = [
            cue(7.0, 1),
            cue(10.0, 2),
            cue(12.0, 1),
            cue(17.0, 3),
            cue(20.0, 4),
            cue(22.0, 3),
        ];
        // Slides: group Verse is raw 1-2, Chorus raw 3-4.
        let got = repair(&map, &sections, &original, &cues).unwrap();
        assert!(!got.repaired, "{got:?}");
        assert_eq!(got.cues.len(), 6);
    }

    #[test]
    fn when_nothing_says_which_clock_the_song_is_not_followed_by_cues() {
        let (map, sections, original) = song();
        // Slides of no group the sections are named after, and a tail that is long on both clocks.
        let map2 =
            SongMap::new(vec![group("Other", 1), group("Elsewhere", 4)], vec![0, 1]).unwrap();
        let _ = map;
        // All three cues are early: the song goes on 22 s after the last one on either reading.
        let cues = [cue(1.0, 1), cue(2.0, 2), cue(3.0, 3)];
        assert_eq!(
            repair(&map2, &sections, &original, &cues),
            Err(CueProblem::ClockUnknown)
        );
        assert_eq!(
            CueProblem::ClockUnknown.words(),
            "cannot tell which clock these cues use"
        );
    }

    #[test]
    fn the_tail_decides_only_when_one_reading_has_an_endings_tail() {
        // Count Off 0-5 (original 0-5), Verse arranged 5-15 (original 25-35, a 20 s cut), Chorus arranged 15-25 (original 35-45).
        let sections = vec![
            section("Count Off", 0.0, 5.0),
            section("Verse", 5.0, 15.0),
            section("Chorus", 15.0, 25.0),
        ];
        let original = vec![Some((0.0, 5.0)), Some((25.0, 35.0)), Some((35.0, 45.0))];
        let map = SongMap::new(vec![group("Other", 1), group("Elsewhere", 4)], vec![0, 1]).unwrap();
        // Names match nothing. As it is the last cue is 2 s before the end; mapped through the cut it would be 21 s before it:
        // only the first reading has an Ending slide's tail.
        let cues = [cue(3.0, 1), cue(4.0, 2), cue(23.0, 3)];
        let got = repair(&map, &sections, &original, &cues).unwrap();
        assert!(!got.repaired);
        // Past the end proves the original clock (that is not the tail's doing).
        let cues = [cue(6.0, 1), cue(8.0, 2), cue(26.0, 3)];
        assert!(repair(&map, &sections, &original, &cues).unwrap().repaired);
    }

    #[test]
    fn when_both_tails_are_plausible_the_song_is_not_followed() {
        // A 10 s cut: as it is the last cue is 2 s before the end, mapped 12 s: both could be an Ending slide's tail, so the shorter
        // one proves nothing (an original-clock list with a cut shorter than the usual tail looks exactly like this).
        let (_, sections, original) = song();
        let map = SongMap::new(vec![group("Other", 1), group("Elsewhere", 4)], vec![0, 1]).unwrap();
        let cues = [cue(6.0, 1), cue(8.0, 2), cue(23.0, 3)];
        assert_eq!(
            repair(&map, &sections, &original, &cues),
            Err(CueProblem::ClockUnknown)
        );
    }

    /// An original-clock list with a SMALL cut and no cue past the end. Count Off 0-5, Verse arranged 5-15
    /// (original 13-23: an 8 s cut), Chorus arranged 15-25 (original 23-33). Names say nothing. The list is on the ORIGINAL clock
    /// (the last cue is 10 s before the original end, at 23 s), so reading it as it is would fire every slide after the cut 8 s late.
    /// Either repairing it or refusing is acceptable; following it as it is is not.
    #[test]
    fn small_cut_on_the_original_clock_is_never_followed_as_it_is() {
        let sections = vec![
            section("Count Off", 0.0, 5.0),
            section("Verse", 5.0, 15.0),
            section("Chorus", 15.0, 25.0),
        ];
        let original = vec![Some((0.0, 5.0)), Some((13.0, 23.0)), Some((23.0, 33.0))];
        let map = SongMap::new(vec![group("Other", 1), group("Elsewhere", 4)], vec![0, 1]).unwrap();
        let cues = [cue(14.0, 1), cue(18.0, 2), cue(23.0, 3)];
        match repair(&map, &sections, &original, &cues) {
            Ok(got) => assert!(got.repaired, "followed as it is: {got:?}"),
            Err(CueProblem::ClockUnknown) => {}
            Err(other) => panic!("{other:?}"),
        }
    }
}
