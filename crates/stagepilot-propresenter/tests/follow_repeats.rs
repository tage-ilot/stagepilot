//! Lyric cues and an arrangement that plays a piece of the recording twice, or in another order (AG-35), and lists that fit the
//! arrangement or the file so badly that following them would show wrong lyrics. A made-up song with made-up numbers.

use stagepilot_propresenter::follow::{
    build_schedule_in, FileGroup, LyricCue, Schedule, Section, SongMap, Unfollowable,
};

type Original = Vec<Option<(f64, f64)>>;

/// The recording: name, start, end.
const RECORDING: [(&str, f64, f64); 7] = [
    ("Count Off", 0.0, 6.0),
    ("Verse", 6.0, 22.0),
    ("Bridge", 22.0, 38.0),
    ("Bridge", 38.0, 54.0),
    ("Tag", 54.0, 62.0),
    ("Chorus", 62.0, 78.0),
    ("Ending", 78.0, 88.0),
];
const COUNT: usize = 0;
const VERSE: usize = 1;
const FIRST_BRIDGE: usize = 2;
const BRIDGE: usize = 3;
const TAG: usize = 4;
const CHORUS: usize = 5;
const ENDING: usize = 6;

/// The groups of the file, one per part of the recording: slides 0 | 1-3 | 4-5 | 6-8 | 9 | 10-12 | 13.
const SLIDES: [usize; 7] = [1, 3, 2, 3, 1, 3, 1];

/// The cues on the recording's clock. The first slide of the Verse, both Bridges, the Tag and the Chorus come before their section.
const CUES: [(f64, u32); 13] = [
    (5.0, 1),
    (10.0, 2),
    (16.0, 3),
    (21.0, 4),
    (30.0, 5),
    (36.5, 6),
    (42.0, 7),
    (47.0, 8),
    (52.0, 9),
    (60.5, 10),
    (66.0, 11),
    (72.0, 12),
    (78.1, 13),
];

fn file(names: &[&str], slides: &[usize], arrangement: &[usize]) -> SongMap {
    let groups = names
        .iter()
        .zip(slides)
        .enumerate()
        .map(|(g, (name, cues))| FileGroup {
            uuid: format!("g{g}"),
            name: if *name == "Count Off" { "" } else { *name }.to_string(),
            cues: *cues,
            has_text: vec![g != 0; *cues],
            lines: vec![usize::from(g != 0); *cues],
        })
        .collect();
    SongMap::new(groups, arrangement.to_vec())
        .unwrap()
        .with_lines_per_slide(Some(1))
}

/// The copy an earlier StagePilot made: every group once, in the recording's order.
fn copy() -> SongMap {
    file(
        &RECORDING.map(|(name, _, _)| name),
        &SLIDES,
        &[0, 1, 2, 3, 4, 5, 6],
    )
}

/// The arrangement that plays these parts of the recording one after the other.
fn arranged(parts: &[usize]) -> (Vec<Section>, Original) {
    let mut at = 0.0;
    parts
        .iter()
        .map(|part| {
            let (name, from, to) = RECORDING[*part];
            let start = at;
            at += to - from;
            let section = Section {
                name: name.to_string(),
                start,
                end: at,
            };
            (section, Some((from, to)))
        })
        .unzip()
}

fn list(cues: &[(f64, u32)]) -> Vec<LyricCue> {
    cues.iter()
        .map(|(time_s, slide)| LyricCue {
            time_s: *time_s,
            slide: *slide,
        })
        .collect()
}

/// What is shown when, in tenths of a second.
fn shown(schedule: &Schedule) -> Vec<(i64, usize)> {
    schedule
        .steps
        .iter()
        .map(|s| ((s.time_s * 10.0).round() as i64, s.raw))
        .collect()
}

fn follow(parts: &[usize], cues: &[(f64, u32)]) -> Result<Schedule, Unfollowable> {
    let (sections, original) = arranged(parts);
    build_schedule_in(&copy(), &sections, &original, &list(cues))
}

fn refusal(result: Result<Schedule, Unfollowable>) -> String {
    match result {
        Err(Unfollowable::Cues(problem)) => problem.words(),
        other => panic!("not refused: {other:?}"),
    }
}

/// The second Bridge is played twice, and once more after the Chorus.
const REPEATED: [usize; 9] = [
    COUNT,
    VERSE,
    FIRST_BRIDGE,
    BRIDGE,
    BRIDGE,
    TAG,
    CHORUS,
    BRIDGE,
    ENDING,
];

/// Every play of the Bridge (at 38, 54 and 94 s) has its three slides, the first one 1.5 s before it. The Tag's slide (2 s before the
/// Tag) comes only where the Tag comes next, at 70 s.
const REPEATED_SHOWN: [(i64, usize); 19] = [
    (50, 1),
    (100, 2),
    (160, 3),
    (210, 4),
    (300, 5),
    (365, 6),
    (420, 7),
    (470, 8),
    (525, 6),
    (580, 7),
    (630, 8),
    (680, 9),
    (765, 10),
    (820, 11),
    (880, 12),
    (925, 6),
    (980, 7),
    (1030, 8),
    (1101, 13),
];

#[test]
fn a_list_on_the_recordings_clock_is_followed_through_every_repeat() {
    let schedule = follow(&REPEATED, &CUES).unwrap();
    assert!(schedule.clock_repaired);
    assert_eq!(schedule.skipped_cues, 0);
    assert_eq!(shown(&schedule), REPEATED_SHOWN);
}

#[test]
fn a_list_on_the_played_clock_is_not_mapped_again_and_a_play_without_cues_gets_them() {
    // Playback, with the song loaded, gives the cues of a repeated piece to its last play only.
    let made_while_loaded: Vec<(f64, u32)> = REPEATED_SHOWN
        .iter()
        .filter(|(time, slide)| !(6..=8).contains(slide) || *time > 900)
        .map(|(time, slide)| (*time as f64 / 10.0, *slide as u32))
        .collect();
    assert_eq!(made_while_loaded.len(), CUES.len());
    let schedule = follow(&REPEATED, &made_while_loaded).unwrap();
    assert!(!schedule.clock_repaired);
    assert_eq!(shown(&schedule), REPEATED_SHOWN);
    // A list that has every play already stays as it is.
    let whole: Vec<(f64, u32)> = REPEATED_SHOWN
        .iter()
        .map(|(time, slide)| (*time as f64 / 10.0, *slide as u32))
        .collect();
    let schedule = follow(&REPEATED, &whole).unwrap();
    assert!(!schedule.clock_repaired);
    assert_eq!(shown(&schedule), REPEATED_SHOWN);
}

#[test]
fn a_repeat_near_the_end_is_told_by_the_time_after_the_last_cue() {
    // Only the Ending's cue is in a wrong section when the list is read as it is, which proves nothing. But then 26 s would follow it.
    let schedule = follow(
        &[
            COUNT,
            VERSE,
            FIRST_BRIDGE,
            BRIDGE,
            TAG,
            CHORUS,
            CHORUS,
            ENDING,
        ],
        &CUES,
    )
    .unwrap();
    assert!(schedule.clock_repaired);
    let shown = shown(&schedule);
    assert_eq!(
        shown[9..],
        [
            (605, 10),
            (660, 11),
            (720, 12),
            (765, 10),
            (820, 11),
            (880, 12),
            (941, 13)
        ]
    );
}

#[test]
fn another_order_is_followed_and_the_cues_of_parts_that_are_not_played_are_left_out() {
    let schedule = follow(&[COUNT, CHORUS, VERSE, ENDING], &CUES).unwrap();
    assert!(schedule.clock_repaired);
    // The Verse's first slide leads into the Verse, not into the Chorus that now follows the Count Off.
    assert_eq!(
        shown(&schedule),
        [
            (45, 10),
            (100, 11),
            (160, 12),
            (210, 1),
            (260, 2),
            (320, 3),
            (381, 13)
        ]
    );
    // Slides 4 to 9: both Bridges and the Tag.
    assert_eq!(schedule.skipped_cues, 6);
}

#[test]
fn a_repeat_that_moves_no_cue_needs_no_decision() {
    let schedule = follow(
        &[
            COUNT,
            VERSE,
            FIRST_BRIDGE,
            BRIDGE,
            TAG,
            CHORUS,
            ENDING,
            ENDING,
        ],
        &CUES,
    )
    .unwrap();
    assert!(!schedule.clock_repaired);
    assert_eq!(schedule.steps.len(), CUES.len() + 1);
    assert_eq!(shown(&schedule)[12..], [(781, 13), (881, 13)]);
}

#[test]
fn when_neither_clock_is_clear_the_song_is_not_followed() {
    // The Tag twice: 8 s. One cue is in a wrong section when the list is read as it is, and both tails are an Ending's (18 and 10 s).
    let parts = [COUNT, VERSE, FIRST_BRIDGE, BRIDGE, TAG, TAG, CHORUS, ENDING];
    assert_eq!(
        refusal(follow(&parts, &CUES)),
        "cannot tell which clock these cues use"
    );
}

#[test]
fn a_loop_is_followed_only_when_the_names_say_that_the_list_fits() {
    let (mut sections, original) =
        arranged(&[COUNT, VERSE, FIRST_BRIDGE, BRIDGE, TAG, CHORUS, ENDING]);
    // The Chorus goes round twice inside its section: its 16 s of the recording take 32 s.
    sections[CHORUS].end += 16.0;
    sections[ENDING].start += 16.0;
    sections[ENDING].end += 16.0;
    let build = |cues: &[LyricCue]| build_schedule_in(&copy(), &sections, &original, cues);
    assert_eq!(
        refusal(build(&list(&CUES))),
        "cannot tell which clock these cues use"
    );
    let mut played = CUES;
    played[12].0 += 16.0;
    assert_eq!(build(&list(&played)).unwrap().steps.len(), CUES.len());
}

#[test]
fn a_cue_after_the_end_that_a_repeat_explains_proves_the_recordings_clock() {
    // The Verse twice, the second Bridge and the Tag left out: 70 s, and the Chorus has a cue at 72 s of the recording.
    let schedule = follow(&[COUNT, VERSE, VERSE, FIRST_BRIDGE, CHORUS], &CUES).unwrap();
    assert!(schedule.clock_repaired);
    assert_eq!(
        shown(&schedule),
        [
            (50, 1),
            (100, 2),
            (160, 3),
            (210, 1),
            (260, 2),
            (320, 3),
            (370, 4),
            (460, 5),
            (525, 10),
            (580, 11),
            (640, 12)
        ]
    );
    assert_eq!(schedule.skipped_cues, 5);
}

#[test]
fn a_list_made_for_another_arrangement_is_not_followed() {
    // The song as it was recorded, and a list made (with the song loaded) for an arrangement without the Verse: 16 s early.
    let early: Vec<(f64, u32)> = CUES[3..].iter().map(|(t, s)| (t - 16.0, *s)).collect();
    let whole = [COUNT, VERSE, FIRST_BRIDGE, BRIDGE, TAG, CHORUS, ENDING];
    assert_eq!(
        refusal(follow(&whole, &early)),
        "the cues do not fit this arrangement: their slides belong to other sections"
    );
    // The list of the whole song is followed as before.
    let schedule = follow(&whole, &CUES).unwrap();
    assert!(!schedule.clock_repaired);
    assert_eq!(schedule.steps.len(), CUES.len());
}

#[test]
fn a_file_divided_into_slides_in_another_way_is_not_followed() {
    let names = [
        "Count Off",
        "Verse",
        "Chorus",
        "Verse",
        "Chorus",
        "Bridge",
        "Chorus",
        "Ending",
    ];
    let cued = [1, 4, 4, 4, 4, 3, 4, 1];
    let sections: Vec<Section> = names
        .iter()
        .enumerate()
        .map(|(k, name)| Section {
            name: name.to_string(),
            start: k as f64 * 20.0,
            end: (k + 1) as f64 * 20.0,
        })
        .collect();
    let mut slide = 0;
    let mut cues = Vec::new();
    for (k, count) in cued.iter().enumerate() {
        for i in 0..*count {
            if k > 0 {
                cues.push((k as f64 * 20.0 - 1.0 + i as f64 * 4.5, slide));
            }
            slide += 1;
        }
    }
    let all: Vec<usize> = (0..names.len()).collect();
    let build = |slides: &[usize]| {
        build_schedule_in(&file(&names, slides, &all), &sections, &[], &list(&cues))
    };
    assert_eq!(build(&cued).unwrap().steps.len(), cues.len());
    // Every Chorus has five slides in the file. The sections say which Chorus a cue is in, but not which four of the five it means.
    assert_eq!(
        refusal(build(&[1, 4, 5, 4, 5, 3, 5, 1])),
        "the song's slides are divided in another way than Playback's cues count them"
    );
}
