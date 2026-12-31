//! Which of the times a group is played each slide belongs to.
//!
//! The ways to read the cues ([`super::walk`], [`super::lines`], ...) settle WHICH slide of the file is shown and when. For a group that is
//! played more than once the words are the same in each of its entries, so the audience cannot see which one was meant. The band can:
//! a stage screen shows the NEXT slide of the arrangement below the current one. On the first `Chorus` of two, the end of the second
//! pass said that the Chorus comes again, while the Bridge came. So the entries are chosen last, for the whole song at once.
//!
//! A file can also hold a group twice: two groups with the very same words, of which Playback's cues name one and the arrangement plays
//! the other. Those count as one group here ([`twins`]).
//!
//! The words that are shown never change, and never a time: only which time they are played.

use super::{Section, SongMap, Step, SECTION_LEAD_MAX_S};
use crate::pro_file::base_word;

/// A slide outside the time of its entry's section, when the arrangement has one entry per section.
const ELSEWHERE: usize = 40;
/// Back to an earlier entry; the same slide again, or an earlier one, without leaving the entry.
const BACK: usize = 60;
const AGAIN: usize = 30;
/// How long after the end of its section a slide may still come.
const LATE_S: f64 = 0.5;
/// Going into the other group with the same words. With [`AGAIN`] it is more than [`ELSEWHERE`]: a cue that is only early keeps the slide
/// it names. It is less than [`BACK`]: the other group is there to keep the song going forward.
const TWIN: usize = 20;

/// What it costs to show slide `raw` in entry `to` after slide `before` in entry `from`: a song is played forward.
fn step_cost(from: usize, before: usize, to: usize, raw: usize) -> usize {
    match to.cmp(&from) {
        std::cmp::Ordering::Equal if raw > before => 0,
        std::cmp::Ordering::Equal => AGAIN,
        std::cmp::Ordering::Greater => to - from - 1,
        std::cmp::Ordering::Less => BACK + from - to,
    }
}

/// The groups that show the same as `group`: itself, and any of its kind (`Chorus 1`, `Chorus 2`) with exactly its words, slide by slide. A group without words has none: an
/// instrumental part looks like another one, but its chords can be others.
fn twins(map: &SongMap, group: usize) -> Vec<usize> {
    let words = |g: usize| {
        let start = map.group_start[g];
        let slides = map.texts().get(start..start + map.groups()[g].cues)?;
        let sung = slides.iter().any(|t| !t.words.is_empty());
        sung.then(|| slides.iter().map(|t| t.words.as_str()).collect::<Vec<_>>())
    };
    let kind = |g: usize| base_word(&map.groups()[g].name);
    let own = words(group);
    (0..map.groups().len())
        .filter(|g| *g == group || (own.is_some() && kind(*g) == kind(group) && words(*g) == own))
        .collect()
}

/// A place a step can have: the entry of the arrangement and the slide of the file it shows there.
#[derive(Clone, Copy)]
struct Seat {
    entry: usize,
    raw: usize,
    /// It is in another group than the cue's.
    twin: bool,
}

/// Puts every step in the entry it is most likely played in: in order, and at the time of its section when `sections` are the entries one
/// by one (else the times say nothing about an entry). A step whose slide no entry holds, which no reading makes, leaves all as it is.
pub(super) fn settle(map: &SongMap, sections: &[Section], steps: &mut [Step]) {
    let arrangement = map.arrangement();
    let one_each = arrangement.len() == sections.len();
    let twins: Vec<Vec<usize>> = (0..map.groups().len()).map(|g| twins(map, g)).collect();
    let seats: Option<Vec<Vec<Seat>>> = steps
        .iter()
        .map(|step| {
            let group = map.group_of_raw(step.raw)?;
            let place = step.raw - map.group_start[group];
            let held: Vec<Seat> = (0..arrangement.len())
                .filter(|e| twins[group].contains(&arrangement[*e]))
                .map(|entry| Seat {
                    entry,
                    raw: map.group_start[arrangement[entry]] + place,
                    twin: arrangement[entry] != group,
                })
                .collect();
            (!held.is_empty()).then_some(held)
        })
        .collect();
    let Some(seats) = seats else {
        return;
    };
    let elsewhere = |entry: usize, time_s: f64| {
        let away = one_each
            && !(sections[entry].start - SECTION_LEAD_MAX_S..sections[entry].end + LATE_S)
                .contains(&time_s);
        usize::from(away) * ELSEWHERE
    };
    // Per step and entry: the least cost up to here, and the entry (its place in the list) of the step before.
    let mut table: Vec<Vec<(usize, usize)>> = Vec::with_capacity(steps.len());
    for (i, step) in steps.iter().enumerate() {
        let row = seats[i].iter().map(|seat| {
            let own = elsewhere(seat.entry, step.time_s);
            let Some(before) = i.checked_sub(1) else {
                return (own + seat.entry + usize::from(seat.twin) * TWIN, 0);
            };
            let ways = seats[before].iter().zip(&table[before]).enumerate();
            ways.map(|(k, (from, (cost, _)))| {
                let goes_on = from.twin && from.entry == seat.entry && from.raw < seat.raw;
                let twin = usize::from(seat.twin && !goes_on) * TWIN;
                let cost = cost + twin + step_cost(from.entry, from.raw, seat.entry, seat.raw);
                (cost + own, k)
            })
            .min()
            .unwrap_or((own, 0))
        });
        let row = row.collect();
        table.push(row);
    }
    let Some(last) = table.last() else {
        return;
    };
    let mut k = (0..last.len()).min_by_key(|k| last[*k].0).unwrap_or(0);
    for i in (0..steps.len()).rev() {
        let Seat { entry, raw, .. } = seats[i][k];
        if let Some(flat_index) = map.flat_index(entry, raw) {
            let step = &mut steps[i];
            (step.section_index, step.flat_index, step.raw) = (entry, flat_index, raw);
        }
        k = table[i][k].1;
    }
}

#[cfg(test)]
mod tests {
    use super::super::numbering::SlideText;
    use super::super::{cue_plan, FileGroup, LyricCue, StepKind};
    use super::*;

    fn map(groups: &[(&str, usize)], arrangement: &[usize]) -> SongMap {
        let groups = groups
            .iter()
            .enumerate()
            .map(|(i, (name, cues))| FileGroup {
                uuid: format!("g{i}"),
                name: (*name).into(),
                cues: *cues,
                has_text: vec![true; *cues],
                lines: vec![1; *cues],
            });
        SongMap::new(groups.collect(), arrangement.to_vec()).unwrap()
    }

    fn sections(rows: &[(&str, f64, f64)]) -> Vec<Section> {
        let row = |(name, start, end): &(&str, f64, f64)| Section {
            name: (*name).into(),
            start: *start,
            end: *end,
        };
        rows.iter().map(row).collect()
    }

    fn step(time_s: f64, raw: usize) -> Step {
        Step {
            time_s,
            flat_index: 0,
            raw,
            section_index: 0,
            playback_section: 0,
            kind: StepKind::Cue,
        }
    }

    fn entries(map: &SongMap, sections: &[Section], cues: &[(f64, usize)]) -> Vec<usize> {
        let mut steps: Vec<Step> = cues.iter().map(|(t, raw)| step(*t, *raw)).collect();
        settle(map, sections, &mut steps);
        for (step, (time_s, raw)) in steps.iter().zip(cues) {
            assert_eq!((step.time_s, step.raw), (*time_s, *raw));
            assert_eq!(
                map.flat_index(step.section_index, *raw),
                Some(step.flat_index)
            );
        }
        steps.iter().map(|s| s.section_index).collect()
    }

    /// The shape of a real song: Verse, Chorus twice, Bridge twice, Chorus, and the first slide of a section comes before its start.
    #[test]
    fn a_chorus_that_is_played_twice_moves_on_to_its_second_time() {
        let map = map(
            &[("Verse", 2), ("Chorus", 3), ("Bridge", 2)],
            &[0, 1, 1, 2, 2, 1],
        );
        let played = sections(&[
            ("Verse", 0.0, 20.0),
            ("Chorus", 20.0, 40.0),
            ("Chorus", 40.0, 60.0),
            ("Bridge", 60.0, 70.0),
            ("Bridge", 70.0, 80.0),
            ("Chorus", 80.0, 100.0),
        ]);
        let cues = [
            (1.0, 0),
            (10.0, 1),
            (17.8, 2),
            (26.0, 3),
            (37.5, 4),
            (38.0, 2),
            (46.0, 3),
            (57.0, 4),
            (59.0, 5),
            (66.5, 6),
            (69.0, 5),
            (75.0, 6),
            (79.0, 2),
            (90.0, 3),
        ];
        let want = [0, 0, 1, 1, 1, 2, 2, 2, 3, 3, 4, 4, 5, 5];
        assert_eq!(entries(&map, &played, &cues), want);
        // The order alone says it too, for a copy that has not one entry per section.
        assert_eq!(entries(&map, &played[..3], &cues), want);
        // And through the reading of real cues, where every slide number is the file's.
        let cues: Vec<LyricCue> = cues
            .iter()
            .map(|(time_s, raw)| LyricCue {
                time_s: *time_s,
                slide: *raw as u32,
            })
            .collect();
        let plan = cue_plan(&map, &played, &cues).unwrap();
        let got: Vec<usize> = plan.steps.iter().map(|s| s.section_index).collect();
        assert_eq!(got, want);
        // The slide after the last one of the second Chorus is the Bridge, not the Chorus again.
        assert_eq!(plan.steps[7].flat_index + 1, plan.steps[8].flat_index);
    }

    #[test]
    fn a_section_that_repeats_its_own_slides_stays_in_its_place() {
        // One Chorus that sings its two slides twice, then a Verse, then the other Chorus.
        let map = map(&[("Chorus", 2), ("Verse", 2)], &[0, 1, 0]);
        let played = sections(&[
            ("Chorus", 0.0, 40.0),
            ("Verse", 40.0, 60.0),
            ("Chorus", 60.0, 80.0),
        ]);
        let cues = [
            (1.0, 0),
            (10.0, 1),
            (20.0, 0),
            (30.0, 1),
            (39.0, 2),
            (50.0, 3),
            (59.0, 0),
            (70.0, 1),
        ];
        assert_eq!(entries(&map, &played, &cues), [0, 0, 0, 0, 1, 1, 2, 2]);
        // The same with the second Chorus next to it: the time tells the repeat inside from the second time.
        let map = self::map(&[("Chorus", 2)], &[0, 0]);
        let played = sections(&[("Chorus", 0.0, 40.0), ("Chorus", 40.0, 60.0)]);
        let cues = [
            (1.0, 0),
            (10.0, 1),
            (20.0, 0),
            (30.0, 1),
            (38.0, 0),
            (50.0, 1),
        ];
        assert_eq!(entries(&map, &played, &cues), [0, 0, 0, 0, 1, 1]);
    }

    /// Two real songs: the file has the Chorus twice, the cues always name the first one, and the arrangement plays the other one later.
    #[test]
    fn a_group_with_the_same_words_is_the_same_group() {
        let says = |words: &[&str]| -> Vec<SlideText> {
            let text = |w: &&str| SlideText {
                words: (*w).into(),
                goes_on: false,
            };
            words.iter().map(text).collect()
        };
        let plain = map(&[("Chorus", 2), ("Verse", 1), ("Chorus", 2)], &[0, 1, 2]);
        let played = sections(&[
            ("Chorus", 0.0, 20.0),
            ("Verse", 20.0, 40.0),
            ("Chorus", 40.0, 60.0),
        ]);
        let run = |words: &[&str]| {
            let map = plain.clone().with_texts(says(words));
            let mut steps = vec![
                step(1.0, 0),
                step(9.0, 1),
                step(19.0, 2),
                step(39.0, 0),
                step(50.0, 1),
            ];
            settle(&map, &played, &mut steps);
            steps
                .iter()
                .map(|s| (s.section_index, s.raw))
                .collect::<Vec<_>>()
        };
        let same = run(&["a", "b", "v", "a", "b"]);
        assert_eq!(same, [(0, 0), (0, 1), (1, 2), (2, 3), (2, 4)]);
        // One other word, or no words at all: the group the cue names is shown, wherever that is.
        let named = [(0, 0), (0, 1), (1, 2), (0, 0), (0, 1)];
        assert_eq!(run(&["a", "b", "v", "a", "c"]), named);
        assert_eq!(run(&["", "", "v", "", ""]), named);
        assert_eq!(run(&[]), named);
    }

    #[test]
    fn a_slide_no_entry_holds_changes_nothing() {
        let map = map(&[("Verse", 1), ("Chorus", 1)], &[0, 0]);
        let mut steps = vec![step(1.0, 0), step(2.0, 1)];
        let before = steps.clone();
        settle(&map, &[], &mut steps);
        assert_eq!(steps, before);
        settle(&map, &[], &mut []);
    }
}
