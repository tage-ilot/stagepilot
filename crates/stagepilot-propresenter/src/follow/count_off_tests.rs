//! Real numbers from the Dec 6 setlist (2026-12-02): the cues and sections of two songs, no words. "The Christ And Cornerstone
//! (Live)": the first lyric cue fires a bar inside the Count Off. "Jesus Be The Name": the template has cues the arrangement
//! does not reach.

use super::align_tests::Layout;
use super::*;
use serde_json::Value;

const CHRIST: &str = include_str!("../../tests/fixtures/christ-cornerstone.fixture.json");
const JESUS: &str = include_str!("../../tests/fixtures/jesus-be-the-name-cues.fixture.json");

fn section(name: &str, start: f64, end: f64) -> Section {
    Section {
        name: name.to_string(),
        start,
        end,
    }
}

fn cue(time_s: f64, slide: u32) -> LyricCue {
    LyricCue { time_s, slide }
}

fn sections_and_cues(json: &str) -> (Value, Vec<Section>, Vec<LyricCue>) {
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
    (v, sections, cues)
}

/// The Christ song: every slide but the Count Off (the blank first group, the one StagePilot adds to a copy or the file's own)
/// has text of its own; `count_off_slides` blank slides are in it.
fn christ(count_off_slides: usize) -> (SongMap, Vec<Section>, Vec<LyricCue>) {
    let (v, sections, cues) = sections_and_cues(CHRIST);
    let groups = v["groups"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(g, pair)| {
            let n = if g == 0 {
                count_off_slides
            } else {
                pair[1].as_u64().unwrap() as usize
            };
            let slides = (0..n)
                .map(|c| (g != 0).then(|| format!("g{g}c{c}")))
                .collect();
            (g as u32, pair[0].as_str().unwrap().to_string(), slides)
        })
        .collect();
    let arrangement = v["arrangement"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g.as_u64().unwrap() as usize)
        .collect();
    let layout = Layout {
        groups,
        arrangement,
    };
    (SongMap::from_song(&layout.song()).unwrap(), sections, cues)
}

#[test]
fn the_first_cue_a_bar_inside_the_count_off_belongs_to_the_first_verse() {
    let (map, sections, cues) = christ(1);
    assert_eq!(cues.len(), 97);
    // The first cue is slide 3 (the first slide of Verse 1) 3.14 s before Verse 1 starts, inside the Count Off (0 - 6.76 s).
    assert_eq!((cues[0].slide, cues[0].time_s), (3, 3.62));
    assert_eq!(section_at(&sections, 3.62), Ok(0));
    let schedule = build_schedule(&map, &sections, &cues, None).unwrap();
    assert_eq!(schedule.cue_problem, None);
    assert_eq!(schedule.source, Source::Cues);
    // Slides 1 and 2 (the Intro group, which the Playback arrangement does not play) are cued four times inside Verse 1: there is no
    // slide number for them, so those four are left out and counted; the other 93 are all placed.
    assert_eq!(schedule.skipped_cues, 4);
    assert_eq!(schedule.steps.len(), 93);
    assert_eq!(schedule.cue_max_slide, Some(70));
    let first = &schedule.steps[0];
    assert_eq!(
        (first.raw, first.section_index, first.flat_index),
        (3, 1, 1)
    );
    // Every other cue of the song is on a section that plays its group, in time order.
    let used: Vec<&LyricCue> = cues.iter().filter(|c| c.slide > 2).collect();
    for (step, cue) in schedule.steps.iter().zip(used) {
        assert_eq!(step.time_s, cue.time_s);
        assert_eq!(
            map.arrangement()[step.section_index],
            map.group_of_raw(step.raw).unwrap()
        );
    }
}

#[test]
fn the_first_cue_goes_to_the_entry_that_plays_its_slide_whatever_its_time() {
    // Without the Intro cues, Verse 1's first slide is the first cue of the song: it is Verse 1's, not the Count Off's, whether it
    // comes 3 s early or 5.7 s early. The cue names its slide; time only says when to fire.
    let (map, sections, cues) = christ(1);
    let mut cues: Vec<LyricCue> = cues.into_iter().filter(|c| c.slide > 2).collect();
    let steps = cue_steps(&map, &sections, &cues).unwrap();
    assert_eq!(steps[0].section_index, 1);
    cues[0].time_s = 1.0;
    let steps = cue_steps(&map, &sections, &cues).unwrap();
    assert_eq!((steps[0].section_index, steps[0].time_s), (1, 1.0));
    // The Playback section by time is only what the status shows.
    assert_eq!(steps[0].playback_section, 0);
    let layout = Layout {
        groups: vec![
            (0, "A".into(), vec![Some("a0".into()), Some("a1".into())]),
            (1, "B".into(), vec![Some("b0".into()), Some("b1".into())]),
        ],
        arrangement: vec![0, 1],
    };
    let map = SongMap::from_song(&layout.song()).unwrap();
    // B's first slide fires while A's short section is still running (a section is never a key).
    let short = [section("A", 0.0, 3.0), section("B", 3.0, 10.0)];
    let cues = [cue(0.5, 0), cue(2.0, 1), cue(2.9, 2), cue(6.0, 3)];
    let steps = cue_steps(&map, &short, &cues).unwrap();
    assert_eq!(
        steps.iter().map(|s| s.section_index).collect::<Vec<_>>(),
        [0, 0, 1, 1]
    );
}

#[test]
fn the_cues_of_jesus_be_the_name_run_past_the_end_of_the_arrangement() {
    // 133 cues, the arrangement ends at 514.305 s. The first 128 end with slide 83 at 510.66 s; then the template goes back to
    // slide 68 (a repeat of the last chorus the arrangement does not have) and ends with slide 84 at 533 s: a real mismatch,
    // not a measuring slip, so the song is followed by bars (the safe way).
    let (_, sections, cues) = sections_and_cues(JESUS);
    let empty = SongMap::new(Vec::new(), Vec::new()).unwrap();
    assert_eq!((cues.len(), sections.len()), (133, 30));
    let end = sections.last().unwrap().end;
    let after: Vec<&LyricCue> = cues.iter().filter(|c| c.time_s >= end).collect();
    assert_eq!(
        after.iter().map(|c| c.slide).collect::<Vec<_>>(),
        [68, 69, 70, 71, 84]
    );
    let before = cues.iter().rposition(|c| c.time_s < end).unwrap();
    assert_eq!(cues[before].slide, 83);
    assert_eq!(
        clock::repair(&empty, &sections, &[], &cues),
        Err(CueProblem::AfterEnd {
            time_s: 515.563,
            slide: 68
        })
    );
}
