//! Findings from the rig (2026-11-27): the real song "Father's House" in Playback's 1, 2 and 4 Line templates. Numbers only (the
//! fixtures hold sections, cue times and slide numbers, group names and sizes); the song file is made up, every cue a text of its
//! own, one line each, as the real file has.
//!
//! What this song has that the Oh My Soul fixture lacks: groups of 1 and 2 lines, a 7-line Bridge, two `Tag` groups played four
//! times (the first one three times in a row, then the second), and cues that fire up to 3.4 s (one bar) before their section.

use super::align_tests::Layout;
use super::lines_tests::{assert_follows, lines_fit};
use super::prepare::Readiness;
use super::*;
use serde_json::Value;

const STRUCTURE: &str = include_str!("../../tests/fixtures/fh-structure.fixture.json");
const ONE_LINE: &str = include_str!("../../tests/fixtures/fh-cues-1line.fixture.json");
const TWO_LINE: &str = include_str!("../../tests/fixtures/fh-cues-2line.fixture.json");

/// The `Playback` arrangement as positions in the file's groups. The four `Tag` entries are the file's two `Tag` groups (13 and
/// 14) in the order Playback's cues show: slides 76 and 77 three times, then 78 and 79.
const ARRANGEMENT: [usize; 19] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 13, 13, 14, 15, 16,
];
/// Section positions of the four `Tag` entries and the first flat slide of the first one.
const TAGS: std::ops::Range<usize> = 13..17;
const FIRST_TAG_FLAT: usize = 76;

fn layout() -> Layout {
    let v: Value = serde_json::from_str(STRUCTURE).unwrap();
    let groups = v["groups"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(g, pair)| {
            let cues = pair[1].as_u64().unwrap() as usize;
            let slides = (0..cues)
                .map(|c| (g != 0).then(|| format!("g{g}c{c}")))
                .collect();
            (g as u32, pair[0].as_str().unwrap().to_string(), slides)
        })
        .collect();
    Layout {
        groups,
        arrangement: ARRANGEMENT.to_vec(),
    }
}

fn read(json: &str) -> (Vec<Section>, Vec<LyricCue>) {
    let v: Value = serde_json::from_str(json).unwrap();
    let sections = v["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| Section {
            name: s[0].as_str().unwrap().to_string(),
            start: s[1].as_f64().unwrap(),
            end: s[2].as_f64().unwrap(),
        })
        .collect();
    let cues = v["cues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| LyricCue {
            time_s: c[0].as_f64().unwrap(),
            slide: c[1].as_u64().unwrap() as u32,
        })
        .collect();
    (sections, cues)
}

/// Real 4 Line cues from Playback for this song (2026-11-27, Names style): how many cues each section of the arrangement has. It
/// is NOT the 2 Line series halved: a verse has 4 cues, a chorus 3, a bridge 2, each tag 1, every one-slide section 1; the Count Off
/// has none. 39 cues, slides 1 to 37 (the Count Off is slide 0).
const FOUR_LINE_CUES: [usize; 19] = [0, 1, 4, 4, 3, 1, 4, 4, 3, 1, 2, 2, 2, 1, 1, 1, 1, 3, 1];

/// The 4 Line series. Only the numbers per section were kept, so the times are the real 1 Line recording's: the cue of a section
/// that stands where Playback's `j`-th of `c` slides starts is the 1 Line cue `j * m / c` of the `m` that section has (so the first
/// cue of a section keeps its real time, up to a bar before the section), and the slide numbers are Playback's: groups one after
/// the other, a group as long as its first play, a repeat starting where the group started.
fn four_line() -> (Vec<Section>, Vec<LyricCue>) {
    let (sections, one) = read(ONE_LINE);
    let layout = layout();
    // The real 4 Line series is described per Playback section, so the 1 Line cues are put in sections by TIME here (the oracle of
    // how Playback numbered them), not by the walk.
    let in_section = super::by_time::late_sections(&sections, &one, &|_, _| false).unwrap();
    let mut per_section: Vec<Vec<f64>> = vec![Vec::new(); sections.len()];
    for (cue, k) in one.iter().zip(in_section) {
        per_section[k].push(cue.time_s);
    }
    let mut start: Vec<Option<usize>> = vec![None; layout.groups.len()];
    let mut next = 0;
    for (k, g) in layout.arrangement.iter().enumerate() {
        if start[*g].is_none() {
            start[*g] = Some(next);
            next += FOUR_LINE_CUES[k].max(usize::from(*g == 0));
        }
    }
    let mut cues = Vec::new();
    for (k, g) in layout.arrangement.iter().enumerate() {
        let (c, m) = (FOUR_LINE_CUES[k], per_section[k].len());
        for j in 0..c {
            cues.push(LyricCue {
                time_s: per_section[k][j * m / c],
                slide: (start[*g].unwrap() + j) as u32,
            });
        }
    }
    (sections, cues)
}

fn series(n: usize) -> (Vec<Section>, Vec<LyricCue>) {
    match n {
        1 => read(ONE_LINE),
        2 => read(TWO_LINE),
        _ => four_line(),
    }
}

#[test]
fn the_recordings_have_the_numbers_the_rig_reported() {
    let layout = layout();
    assert_eq!(layout.raw().len(), 89);
    let (_, one) = series(1);
    let (_, two) = series(2);
    let (_, four) = series(4);
    assert_eq!([one.len(), two.len(), four.len()], [92, 48, 39]);
    assert_eq!(one.iter().map(|c| c.slide).max(), Some(88));
    assert_eq!(two.iter().map(|c| c.slide).max(), Some(46));
    assert_eq!(four.iter().map(|c| c.slide).max(), Some(37));
}

#[test]
fn the_1_and_2_line_templates_follow_the_real_one_line_song_by_cues() {
    let layout = layout();
    for n in [1, 2] {
        let (sections, cues) = series(n);
        let label = format!("{n} Line");
        let map = SongMap::from_song(&layout.song()).unwrap();
        assert_eq!(map.lines_per_slide(), Some(1), "{label}");
        let schedule = assert_follows(&layout, &sections, &cues, n, &label);
        assert_eq!(schedule.playback_lines, Some(n), "{label}");
        if n == 1 {
            assert_eq!(schedule.alignment, None, "{label}: the exact layout");
        } else {
            assert_eq!(
                lines_fit(&schedule),
                Some(LineFit {
                    playback: n,
                    file: 1
                }),
                "{label}"
            );
        }
    }
}

/// The 4 Line series (39 real cue counts) against the 1-line file: followed by section, and the file's slides come in exactly the
/// order the 1 Line series shows them, each once.
#[test]
fn the_real_4_line_series_is_followed_by_section_and_shows_every_slide_once_in_order() {
    let layout = layout();
    let map = SongMap::from_song(&layout.song()).unwrap();
    let (sections, cues) = series(4);
    let schedule = build_schedule(&map, &sections, &cues, None).unwrap();
    assert_eq!(schedule.source, Source::Cues, "{:?}", schedule.cue_problem);
    let alignment = schedule.alignment.as_ref().expect("an alignment");
    assert!(alignment.by_section, "{alignment:?}");
    assert_eq!(alignment.lines, None);
    let flat = |s: &Schedule| s.steps.iter().map(|x| x.flat_index).collect::<Vec<_>>();
    // Every slide of the arrangement (the Count Off's blank is slide 0) once, in order.
    assert_eq!(flat(&schedule), (1..=92).collect::<Vec<_>>());
    // Never before its cue's section's own range, never out of time order.
    assert!(schedule
        .steps
        .windows(2)
        .all(|w| w[0].time_s <= w[1].time_s));
    // Slides of the file per Playback slide, by section: a verse (8 slides, 4 cues) 2 each, a chorus (8, 3) 2, 3, 3, a bridge
    // (8, 2) 4 each, the 7-slide bridge 3 and 4, a tag (2, 1) both, an intro (2, 1) both.
    let per_cue = |section: usize| -> Vec<usize> {
        let mut out: Vec<usize> = Vec::new();
        let mut last = None;
        for cue in cues.iter().filter(|c| {
            schedule
                .steps
                .iter()
                .any(|s| s.time_s == c.time_s && s.section_index == section)
        }) {
            let at = schedule
                .steps
                .iter()
                .position(|s| s.time_s == cue.time_s)
                .unwrap();
            if let Some(l) = last {
                out.push(at - l);
            }
            last = Some(at);
        }
        out
    };
    assert_eq!(
        per_cue(2),
        vec![2, 2, 2],
        "Verse 1 (the last cue's share is what is left)"
    );
    assert_eq!(per_cue(4), vec![2, 3], "Chorus");
    assert_eq!(per_cue(10), vec![4], "Bridge");
    assert_eq!(per_cue(12), vec![3], "the 7-slide Bridge");
    // The words: a check, followed by cues, advice for the file's own template.
    let readiness = Readiness::CuesBySection;
    assert_eq!(
        readiness.text(),
        "Aligned by section (Playback has fewer slides than the file)"
    );
    assert_eq!(readiness.code(), "cues_by_section");
    assert_eq!(readiness.following(), Some("cues"));
    assert_eq!(
        readiness.advice_for(Some(1)).as_deref(),
        Some("Matching the template is still best: in Playback choose a ProPresenter 1 Line Template for this song")
    );
}

/// Cues that do not fit the file section by section are never followed: bars with the plain sentence, no wrong slide.
#[test]
fn a_4_line_series_that_does_not_fit_the_file_section_by_section_is_followed_by_bars() {
    let layout = layout();
    let map = SongMap::from_song(&layout.song()).unwrap();
    let (sections, cues) = series(4);
    let refused = |cues: &[LyricCue], why: &str| {
        let schedule = build_schedule(&map, &sections, cues, None).unwrap();
        assert_eq!(
            schedule.source,
            Source::Bars,
            "{why}: {:?}",
            schedule.alignment
        );
        assert!(
            matches!(schedule.cue_problem, Some(CueProblem::Mismatch { .. })),
            "{why}: {:?}",
            schedule.cue_problem
        );
        assert!(schedule.alignment.is_none(), "{why}");
    };
    // A slide number that is not the one after the last in its section.
    let mut jump = cues.clone();
    jump[5].slide += 3;
    refused(&jump, "a number jumps inside a section");
    // A section with more cues than its group has slides (the Ending is one slide): the song is not this file.
    let mut crowded = cues.clone();
    let last = *crowded.last().unwrap();
    crowded.push(LyricCue {
        time_s: last.time_s + 1.0,
        slide: last.slide + 1,
    });
    refused(&crowded, "two cues for a one-slide section");
    // A section with words and no cue: the section-by-section mapping does not follow cues that stop short of the file (the other
    // mappings are asked first and may still take such a series, as they always did).
    let mut stopped = cues.clone();
    stopped.truncate(20);
    let mismatch = CueProblem::Mismatch {
        max_slide: 0,
        file_cues: 0,
    };
    assert!(by_section::by_sections(&map, &sections, &stopped, mismatch.clone()).is_err());
    assert!(by_section::by_sections(&map, &sections, &cues, mismatch).is_ok());
    // A repeat that starts at another slide than its group did.
    let mut moved = cues.clone();
    let tag = moved.iter().rposition(|c| c.slide == 32).unwrap();
    moved[tag].slide = 31;
    refused(&moved, "a repeat starting elsewhere");
    // Only one cue for a verse of eight slides: more than four slides to one cue.
    let verse = [(20.281, 47.323), (47.323, 74.366)];
    let thin: Vec<LyricCue> = cues
        .iter()
        .filter(|c| {
            !verse
                .iter()
                .any(|(a, b)| c.time_s > *a + 0.5 && c.time_s < *b)
        })
        .copied()
        .collect();
    refused(&thin, "one cue stands for a whole verse");
}

#[test]
fn the_first_slide_of_a_repeat_goes_to_that_repeat_not_the_one_before() {
    let layout = layout();
    let map = SongMap::from_song(&layout.song()).unwrap();
    let (sections, cues) = series(1);
    let schedule = build_schedule(&map, &sections, &cues, None).unwrap();
    assert_eq!(schedule.source, Source::Cues);
    // The cues of the four Tag sections (the first slide of a repeat arrives 3.2 s before its section starts).
    let tags: Vec<(f64, usize)> = schedule
        .steps
        .iter()
        .filter(|s| (287.0..318.0).contains(&s.time_s))
        .map(|s| (s.time_s, s.flat_index))
        .collect();
    // The first Tag is played three times in a row with the same two slides (76, 77), the second Tag once (78, 79 in the file's
    // order; slides 82 to 84 follow). Placed by order, a repeat of the slides the entry holds stays in that entry: the same slide
    // text is shown wherever the repeat is, so the flat numbers are the first play's, not the third's.
    let want = [
        (287.486, 76),
        (293.224, 77),
        (294.246, 76),
        (299.984, 77),
        (301.007, 76),
        (306.745, 77),
        (307.627, 82),
        (313.478, 83),
        (315.15, 84),
    ];
    assert_eq!(tags, want);
    // What the audience sees is the same either way: the text of each flat slide is the text of the cue's own raw slide.
    for step in &schedule.steps {
        assert_eq!(
            map.group_of_raw(step.raw),
            map.arrangement().get(step.section_index).copied(),
            "{step:?}"
        );
    }
    // Every step's section is the repeat its flat slide belongs to (arrangement order).
    for step in &schedule.steps {
        let entry = step.section_index;
        let end = map
            .entry_base
            .get(entry + 1)
            .copied()
            .unwrap_or(map.flat_total());
        assert!(
            (map.entry_base[entry]..end).contains(&step.flat_index),
            "{step:?}"
        );
    }
    assert_eq!(TAGS.len(), 4);
    assert_eq!(FIRST_TAG_FLAT, map.entry_base[TAGS.start]);
}
