//! Cues after the end of the arranged song, and the label of a cue problem (BUILD-25B). Real numbers of \"Holy / Agnus Dei\" (no
//! words): the arrangement Playback plays ends at 309.2 s, four of the 55 cues lie at 314.7 to 336.2 s, and the copy StagePilot made
//! has 13 arrangement entries for Playback's 14 sections (a copy built from the cues leaves a group out that no cue uses).

use super::click_clock_tests::real;
use super::clock::{self, one_clock, repair_for};
use super::prepare::{assess, Readiness, SongInput};
use super::*;
use serde_json::Value;

const HOLY_FILE: &str = include_str!("../../tests/fixtures/holy-1212.structure.json");

/// The copy StagePilot made for Holy: its groups (names and slide counts, no words) and its `Playback` arrangement.
fn holy_map() -> SongMap {
    let v: Value = serde_json::from_str(HOLY_FILE).unwrap();
    let groups = v["groups"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let has_text: Vec<bool> = g["has_text"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t.as_bool().unwrap())
                .collect();
            let lines: Vec<usize> = g["lines"]
                .as_array()
                .unwrap()
                .iter()
                .map(|l| l.as_u64().unwrap() as usize)
                .collect();
            FileGroup {
                uuid: format!("g{i}"),
                name: g["name"].as_str().unwrap().to_string(),
                cues: has_text.len(),
                has_text,
                lines,
            }
        })
        .collect();
    let arrangement = v["arrangement"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g.as_u64().unwrap() as usize)
        .collect();
    SongMap::new(groups, arrangement)
        .unwrap()
        .with_lines_per_slide(v["usual_lines"].as_u64().map(|l| l as usize))
}

fn section(name: &str, start: f64, end: f64) -> Section {
    Section {
        name: name.into(),
        start,
        end,
    }
}

fn cue(time_s: f64, slide: u32) -> LyricCue {
    LyricCue { time_s, slide }
}

fn group(name: &str, cues: usize) -> FileGroup {
    FileGroup {
        uuid: name.into(),
        name: name.into(),
        cues,
        has_text: vec![!name.is_empty(); cues],
        lines: vec![usize::from(!name.is_empty()); cues],
    }
}

fn input(
    sections: Vec<Section>,
    original: Vec<Option<(f64, f64)>>,
    cues: Vec<LyricCue>,
) -> SongInput {
    SongInput {
        lyric_cue_type_id: None,
        key: "k".into(),
        title: "T".into(),
        playback_song_id: Some(1),
        content_id: Some(1),
        sections,
        original,
        cues,
    }
}

// ---- the real Holy -----------------------------------------------------------------------------------------------------------

#[test]
fn the_real_holy_is_followed_and_says_four_cues_after_the_end_were_left_out() {
    let holy = real("holy");
    let map = holy_map();
    assert_eq!((holy.sections.len(), holy.cues.len()), (14, 55));
    assert_eq!(map.arrangement().len(), 13);
    // The arrangement ends at 309.182 s; the last four cues (slides 52 to 55) are after it.
    let end = holy.sections.last().unwrap().end;
    assert_eq!(end, 309.182);
    let late: Vec<(f64, u32)> = holy
        .cues
        .iter()
        .filter(|c| c.time_s >= end)
        .map(|c| (c.time_s, c.slide))
        .collect();
    assert_eq!(
        late,
        [(314.717, 52), (322.101, 53), (329.82, 54), (336.235, 55)]
    );
    // Every section plays the part of the recording it comes from: one clock.
    assert!(one_clock(&holy.sections, &holy.original));

    let schedule = build_schedule_in(&map, &holy.sections, &holy.original, &holy.cues).unwrap();
    // AG-34: with the 4 last cues left out the file seemed to have 4 slides more than Playback numbers, and because the blank slide
    // in front has a cue here, all 49 cues that were placed showed the slide AFTER the one Playback meant. Now every cue shows the slide
    // its number says, and each section's first cue shows that section's first slide.
    assert_eq!(schedule.steps.len(), 50);
    for step in &schedule.steps {
        assert!(
            holy.cues
                .iter()
                .any(|c| c.time_s == step.time_s && c.slide as usize == step.raw),
            "{step:?}"
        );
    }
    // The one of the last Verse, which is not in the arrangement, and the 4 after the end.
    assert_eq!((schedule.skipped_cues, schedule.after_end_cues), (5, 4));
    assert!(!schedule.clock_repaired);
    assert!(schedule.steps.iter().all(|s| s.time_s < end));

    let (readiness, followed) = assess(
        &map,
        &input(
            holy.sections.clone(),
            holy.original.clone(),
            holy.cues.clone(),
        ),
    );
    assert_eq!(
        readiness.text(),
        "Following by Playback cues, aligned with extra slides (check the first slide of Intro) (1 cue of a cut section skipped; 4 cues after the end of the arranged song were left out)"
    );
    assert_eq!(readiness.code(), "cues_skipping");
    assert_eq!(readiness.following(), Some("cues"));
    assert_eq!(followed.unwrap().steps.len(), 50);

    // Without the recording's times nothing proves the two clocks are one: a cue after the end is still refused, and the label is that
    // problem's, not "the sections changed" (13 entries against 14 sections is how a copy of the cues looks).
    assert_eq!(
        build_schedule_in(&map, &holy.sections, &[], &holy.cues),
        Err(Unfollowable::Cues(CueProblem::AfterEnd {
            time_s: 314.717,
            slide: 52
        }))
    );
    let (readiness, _) = assess(
        &map,
        &input(holy.sections.clone(), Vec::new(), holy.cues.clone()),
    );
    assert_eq!(readiness.code(), "cues_unusable");
    assert_eq!(
        readiness.text(),
        "Not available: the cues cannot be placed (cue after the song end)"
    );
}

#[test]
fn what_is_left_out_is_counted_in_the_notes_in_plain_words() {
    let notes = |skipped, after_end| {
        Readiness::CuesNoted {
            base: Box::new(Readiness::Cues),
            notes: prepare::CueNotes {
                repaired: false,
                skipped,
                after_end,
            },
        }
        .text()
    };
    assert_eq!(
        notes(0, 1),
        "Following by Playback cues (1 cue after the end of the arranged song was left out)"
    );
    assert_eq!(
        notes(0, 4),
        "Following by Playback cues (4 cues after the end of the arranged song were left out)"
    );
    assert_eq!(
        notes(1, 4),
        "Following by Playback cues (1 cue of a cut section skipped; 4 cues after the end of the arranged song were left out)"
    );
}

// ---- when the clocks are not proven to be one ----------------------------------------------------------------------------------

type Cut = (SongMap, Vec<Section>, Vec<Option<(f64, f64)>>);

/// Count Off 0-5 (recording 0-5), the recording's 5-25 cut, Verse 5-15 (recording 25-35), Chorus 15-25 (recording 35-45).
fn cut_in_the_middle() -> Cut {
    (
        SongMap::new(
            vec![group("", 1), group("Verse", 2), group("Chorus", 2)],
            vec![0, 1, 2],
        )
        .unwrap(),
        vec![
            section("Count Off", 0.0, 5.0),
            section("Verse", 5.0, 15.0),
            section("Chorus", 15.0, 25.0),
        ],
        vec![Some((0.0, 5.0)), Some((25.0, 35.0)), Some((35.0, 45.0))],
    )
}

#[test]
fn a_song_cut_in_the_middle_keeps_what_a_cue_after_the_end_meant_before() {
    let (map, sections, original) = cut_in_the_middle();
    assert!(!one_clock(&sections, &original));
    // Cues on the recording's clock: the last (at 44 s) is past the arrangement's 25 s, which proves that clock; the list is mapped
    // through the cut and nothing is left out as "after the end".
    let cues = [cue(26.0, 1), cue(30.0, 2), cue(38.0, 3), cue(44.0, 4)];
    let got = clock::repair(&map, &sections, &original, &cues).unwrap();
    assert!(got.repaired);
    assert_eq!((got.after_end, got.strays), (0, 0));
    assert_eq!(
        got.cues.iter().map(|c| c.time_s).collect::<Vec<_>>(),
        [6.0, 10.0, 18.0, 24.0]
    );
    assert_eq!(
        repair_for(Some(&map), &sections, &original, &cues, 0),
        Ok(got)
    );
    // Repeats and another order are not a clock either: a cue after the end is refused as before.
    let repeated = vec![
        section("Count Off", 0.0, 5.0),
        section("Verse", 5.0, 15.0),
        section("Verse", 15.0, 25.0),
    ];
    let spans = vec![Some((0.0, 5.0)), Some((5.0, 15.0)), Some((5.0, 15.0))];
    assert!(!one_clock(&repeated, &spans));
    let cues = [cue(6.0, 1), cue(10.0, 2), cue(26.0, 3)];
    let refused = Err(CueProblem::AfterEnd {
        time_s: 26.0,
        slide: 3,
    });
    assert_eq!(clock::repair(&map, &repeated, &spans, &cues), refused);
    assert_eq!(repair_for(Some(&map), &repeated, &spans, &cues, 0), refused);
}

#[test]
fn a_cue_after_the_end_of_a_song_with_unknown_original_ranges_is_still_refused() {
    let (map, sections, _) = cut_in_the_middle();
    let cues = [cue(1.0, 0), cue(6.0, 1), cue(10.0, 2), cue(26.0, 3)];
    let refused = Err(CueProblem::AfterEnd {
        time_s: 26.0,
        slide: 3,
    });
    // No ranges at all, ranges for only some of the sections, and a range that is no range.
    for original in [
        Vec::new(),
        vec![None, None, None],
        vec![Some((0.0, 5.0)), None, Some((5.0, 15.0))],
        vec![Some((0.0, 5.0)), Some((5.0, 5.0)), Some((15.0, 25.0))],
        vec![Some((0.0, 5.0)), Some((5.0, 15.0))],
    ] {
        assert!(!one_clock(&sections, &original), "{original:?}");
        assert_eq!(
            clock::repair(&map, &sections, &original, &cues),
            refused,
            "{original:?}"
        );
        assert_eq!(
            repair_for(Some(&map), &sections, &original, &cues, 0),
            refused,
            "{original:?}"
        );
        assert_eq!(
            build_schedule_in(&map, &sections, &original, &cues),
            Err(Unfollowable::Cues(CueProblem::AfterEnd {
                time_s: 26.0,
                slide: 3
            })),
            "{original:?}"
        );
    }
    // The same song with every range known and nothing cut: the cue after the end is left out.
    let known = vec![Some((0.0, 5.0)), Some((5.0, 15.0)), Some((15.0, 25.0))];
    let got = clock::repair(&map, &sections, &known, &cues).unwrap();
    assert_eq!((got.cues.len(), got.after_end, got.repaired), (3, 1, false));
    // ... and fewer than MIN_CUES are left: too few, as before.
    let two = [cue(6.0, 1), cue(10.0, 2), cue(26.0, 3)];
    assert_eq!(
        clock::repair(&map, &sections, &known, &two),
        Err(CueProblem::TooFew { cues: 2 })
    );
    assert_eq!(
        build_schedule_in(&map, &sections, &known, &two),
        Err(Unfollowable::Cues(CueProblem::TooFew { cues: 2 }))
    );
}

#[test]
fn after_a_click_nothing_cut_leaves_the_cues_after_the_end_out_too() {
    // Click 0-4 (borrowed from the end of the recording), Count Off 4-8 (recording 0-4), Verse 8-18 (4-14), Chorus 18-28 (14-24):
    // after the Click nothing is cut, and the Click only adds 4 s in front.
    let sections = vec![
        section("Click", 0.0, 4.0),
        section("Count Off", 4.0, 8.0),
        section("Verse", 8.0, 18.0),
        section("Chorus", 18.0, 28.0),
    ];
    let original = vec![
        Some((100.0, 104.0)),
        Some((0.0, 4.0)),
        Some((4.0, 14.0)),
        Some((14.0, 24.0)),
    ];
    let map = SongMap::new(
        vec![group("", 1), group("Verse", 2), group("Chorus", 2)],
        vec![0, 1, 2],
    )
    .unwrap();
    // On the played clock: slides 1 and 2 in the Verse, 3 and 4 in the Chorus, and one cue at 30 s after the song's 28 s.
    let cues = [cue(10.0, 1), cue(14.0, 2), cue(20.0, 3), cue(24.0, 4)];
    let late = [
        cue(10.0, 1),
        cue(14.0, 2),
        cue(20.0, 3),
        cue(24.0, 4),
        cue(30.0, 4),
    ];
    let got = repair_for(Some(&map), &sections, &original, &cues, 2).unwrap();
    let with_late = repair_for(Some(&map), &sections, &original, &late, 2).unwrap();
    assert_eq!((with_late.after_end, got.after_end), (1, 0));
    assert_eq!(
        (&with_late.cues, with_late.repaired),
        (&got.cues, got.repaired)
    );
    // Fewer than MIN_CUES left: too few.
    assert_eq!(
        repair_for(
            Some(&map),
            &sections,
            &original,
            &late[..2]
                .iter()
                .copied()
                .chain([cue(30.0, 4)])
                .collect::<Vec<_>>(),
            2
        ),
        Err(CueProblem::TooFew { cues: 2 })
    );
    // Without the song's ranges the cue is refused as before (nothing says what the clocks are).
    assert!(matches!(
        repair_for(Some(&map), &sections, &[], &late, 2),
        Err(CueProblem::AfterEnd { .. })
    ));
}

// ---- the label of a cue problem ---------------------------------------------------------------------------------------------------

#[test]
fn a_copy_of_the_cues_with_fewer_entries_than_sections_is_not_a_changed_arrangement() {
    // The copy was made from the cues: Bridge is a section Playback has, no cue uses it, the copy has no entry for it (3 against 4).
    let (_, sections, original) = cut_in_the_middle();
    let mut sections = sections;
    sections.push(section("Bridge", 25.0, 35.0));
    let mut original = original;
    original.push(Some((45.0, 55.0)));
    let map = SongMap::new(
        vec![group("", 1), group("X", 2), group("Y", 2)],
        vec![0, 1, 2],
    )
    .unwrap();
    assert!(map.arrangement().len() < sections.len());
    // A list whose clock nothing says (all early, names that match nothing): the verdict is that, not "sections changed".
    let cues = vec![cue(1.0, 1), cue(2.0, 2), cue(3.0, 3)];
    assert_eq!(
        build_schedule_in(&map, &sections, &original, &cues),
        Err(Unfollowable::Cues(CueProblem::ClockUnknown))
    );
    let (readiness, _) = assess(
        &map,
        &input(sections.clone(), original.clone(), cues.clone()),
    );
    assert_eq!(readiness.code(), "cues_unusable");
    assert_eq!(
        readiness.text(),
        "Not available: the cues cannot be placed (cannot tell which clock these cues use)"
    );
    // The other cue problems that no changed arrangement can cause are never the sections' either.
    assert_eq!(
        build_schedule_in(&map, &sections, &original, &[]),
        Err(Unfollowable::Cues(CueProblem::NoCues))
    );
    assert_eq!(
        build_schedule_in(&map, &sections, &original, &cues[..2]),
        Err(Unfollowable::Cues(CueProblem::TooFew { cues: 2 }))
    );
    assert_eq!(
        build_schedule_in(
            &map,
            &sections,
            &original,
            &[cue(f64::NAN, 1), cue(1.0, 1), cue(2.0, 2)]
        ),
        Err(Unfollowable::Cues(CueProblem::BadTime))
    );
}

#[test]
fn a_cue_problem_a_changed_arrangement_can_cause_is_told_from_the_copys_own_shape() {
    let holy = real("holy");
    let map = holy_map();
    // The same rule the add used makes the 13 entries the copy has from these sections and cues (14 sections, one unused group left
    // out), and 14 by names when the cues' numbers do not fit the file.
    assert_eq!(entries_made_for(&map, &holy.sections, &holy.cues, 0), 13);
    assert_eq!(
        entries_made_for(&map, &holy.sections, &[cue(1.0, 200)], 0),
        14
    );
    // Slide 200 is in no file: the numbers do not fit. Playback's sections are as the copy was made from them: 14 sections and the
    // copy's 13 entries would not have been made from them by names, but the numbers do not fit, so the add would have used the
    // names: 14 entries. The copy has 13: it is not the copy of these sections.
    let mut cues: Vec<LyricCue> = holy
        .cues
        .iter()
        .copied()
        .filter(|c| c.time_s < 309.0)
        .collect();
    let last = cues.len() - 1;
    cues[last].slide = 200;
    assert_eq!(
        build_schedule_in(&map, &holy.sections, &holy.original, &cues),
        Err(Unfollowable::ArrangementDiffers {
            entries: 13,
            sections: 14
        })
    );
    // With 13 sections (one of them gone) the same cues are 13 entries by names: that is what the copy has, so the cues are the problem.
    let mut sections = holy.sections.clone();
    sections.remove(1);
    let original: Vec<Option<(f64, f64)>> = Vec::new();
    assert!(matches!(
        build_schedule_in(&map, &sections, &original, &cues),
        Err(Unfollowable::Cues(CueProblem::Mismatch { .. }))
    ));
}
