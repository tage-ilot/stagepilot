//! Which clock a cue list uses (BUILD-20, root cause R2).
//!
//! Playback writes the lyric cues when the Lyrics Bus template is chosen, and maps them through the song's arrangement (cuts, in
//! seconds) only when that song is the LOADED song at that moment. The same song and the same cues come out on the ARRANGED clock
//! (what Playback plays) when it was loaded and on the ORIGINAL recording's clock when it was not (measured: the last cue of "Jesus
//! Be The Name" is at 503.06 s loaded, at 533.06 s not loaded, on an arrangement that is 514.3 s long). An arrangement with nothing
//! cut has one clock and nothing to decide.
//!
//! * A cue later than the arrangement's end is proof of the original clock: the list is mapped through the arrangement's own
//!   segments (`orig_start + trim_start .. orig_end - trim_end` laid end to end, the helper's `performed_segments`).
//! * Otherwise both readings are scored by how many cues' slide groups carry the name of the section the cue falls in (cues within
//!   one lead of a section start are left out of the count: Playback sends a section's first slide early). One reading is used only
//!   when it is at least twice as good as the other. MultiTracks' section names and its lyric groups are authored apart, so for some
//!   songs the names say nothing (Jesus Be The Name: 30 % against 44 %); then the second look is the tail: the last lyric cue
//!   (the Ending slide) comes a few seconds before the end of the clock it was made on (7 to 13 s in all three songs measured), so
//!   the reading whose tail is the only one no longer than [`MAX_TAIL_S`] is the clock (when both are that short, the shorter one
//!   proves nothing: a list on the original clock whose cut is shorter than the usual tail looks the same). When neither
//!   look is clear the clock is not known and the song is followed by bars.
//!
//! A cue that lies inside a CUT of the original recording has no place on the arranged clock. Playback anchors such a cue before
//! the next kept start by the distance it had (when that is within [`SECTION_LEAD_MAX_S`], the first cue of a section a bar early);
//! any other cue in a cut is a stray: skipped and counted.

use super::{CueProblem, LyricCue, Section, SongMap, SECTION_LEAD_MAX_S};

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
}

fn sorted_by_time(mut cues: Vec<LyricCue>) -> Vec<LyricCue> {
    cues.sort_by(|a, b| a.time_s.total_cmp(&b.time_s).then(a.slide.cmp(&b.slide)));
    cues.dedup_by(|a, b| a.time_s == b.time_s && a.slide == b.slide);
    cues
}

/// How well a reading fits: of the cues far enough from a section start, the share whose slide's group is named like the section.
fn fit(map: &SongMap, sections: &[Section], readings: &[(f64, u32)]) -> f64 {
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
        let Some(group) = map.group_of_raw(*slide as usize) else {
            continue;
        };
        counted += 1;
        if map.groups()[group]
            .name
            .trim()
            .eq_ignore_ascii_case(section.name.trim())
        {
            matched += 1;
        }
    }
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
    };
    let Some(end) = sections.last().map(|s| s.end) else {
        return Ok(plain());
    };
    let after = cues.iter().find(|c| c.time_s >= end);
    let after_end = cues.iter().filter(|c| c.time_s >= end).count();
    let segments = match edit_of(sections, original) {
        Edit::Cuts(segments) => segments,
        Edit::None | Edit::Other => {
            return match after {
                Some(cue) => Err(CueProblem::AfterEnd {
                    time_s: cue.time_s,
                    slide: cue.slide,
                }),
                None => Ok(plain()),
            };
        }
    };
    let remapped = || {
        let mut strays = 0;
        let mut out = Vec::with_capacity(cues.len());
        for cue in cues {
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
        }
    };
    if after_end > 0 {
        return Ok(remapped());
    }
    // Nothing is later than the end: either clock could be the one. Score both.
    let as_is: Vec<(f64, u32)> = cues.iter().map(|c| (c.time_s, c.slide)).collect();
    let mapped: Vec<(f64, u32)> = cues
        .iter()
        .filter_map(|c| to_arranged(&segments, c.time_s).map(|t| (t, c.slide)))
        .collect();
    let (a, b) = (fit(map, sections, &as_is), fit(map, sections, &mapped));
    if b > 0.0 && b >= 2.0 * a {
        return Ok(remapped());
    }
    if a > 0.0 && a >= 2.0 * b {
        return Ok(plain());
    }
    // The names do not say: look at how long the song goes on after its last cue on each clock. A song ends a few seconds after its
    // Ending slide (3.9 to 13.4 s in the four songs measured); a tail longer than [`MAX_TAIL_S`] is not an Ending slide's. A reading
    // is taken only when it is the ONLY one with such a tail. When both are plausible (a small cut, or a list on the original clock
    // whose cut is shorter than the usual tail) the shorter tail proves nothing: following the wrong clock fires every slide after
    // the cut late, so the song is followed by bars instead (reviewed: a cut of 8 s on the original clock came out as "as it is").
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
    match (plausible(tail(&as_is)), plausible(tail(&mapped))) {
        (true, false) => Ok(plain()),
        (false, true) => Ok(remapped()),
        _ => Err(CueProblem::ClockUnknown),
    }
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
    fn when_both_tails_are_plausible_the_song_is_followed_by_bars() {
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
    /// Either repairing it or refusing (bars) is acceptable; following it as it is is not.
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
