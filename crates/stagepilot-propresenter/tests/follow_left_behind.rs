//! Lyric cues after Playback LOADED a song (AG-36): the cues of the parts it plays are moved to where they play now, the cues of a part
//! that is cut stay behind at their times in the recording. The same schedule must come out before and after loading. A made-up song
//! with made-up numbers.

use stagepilot_propresenter::follow::{
    build_schedule_in, CueProblem, FileGroup, LyricCue, Schedule, Section, SongMap, Unfollowable,
};

type Original = Vec<Option<(f64, f64)>>;

/// The recording: name, start, end, and its cues (the first one of most parts comes a moment before the part).
type Part = (&'static str, f64, f64, &'static [(f64, u32)]);
const RECORDING: [Part; 9] = [
    ("Count Off", 0.0, 4.0, &[]),
    ("Verse", 4.0, 24.0, &[(3.2, 1), (9.0, 2), (15.0, 3)]),
    ("Chorus", 24.0, 44.0, &[(23.5, 4), (29.0, 5), (36.0, 6)]),
    ("Bridge", 44.0, 60.0, &[(43.1, 7), (49.0, 8), (55.0, 9)]),
    (
        "Rap",
        60.0,
        84.0,
        &[(60.0, 10), (65.0, 11), (71.0, 12), (78.0, 13)],
    ),
    ("Chorus", 84.0, 104.0, &[(83.0, 14), (90.0, 15), (97.0, 16)]),
    ("Tag", 104.0, 112.0, &[(104.0, 17), (107.0, 18)]),
    ("Verse", 112.0, 132.0, &[(111.4, 1), (117.0, 2), (123.0, 3)]),
    ("Ending", 132.0, 140.0, &[(132.0, 19)]),
];
const COUNT: usize = 0;
const VERSE: usize = 1;
const CHORUS: usize = 2;
const BRIDGE: usize = 3;
const RAP: usize = 4;
const LAST_CHORUS: usize = 5;
const TAG: usize = 6;
const VERSE_AGAIN: usize = 7;
const ENDING: usize = 8;

/// The file: the Verse is one group although it is sung twice; the two Choruses are two groups with one name.
const GROUPS: [(&str, usize); 8] = [
    ("", 1),
    ("Verse", 3),
    ("Chorus", 3),
    ("Bridge", 3),
    ("Rap", 4),
    ("Chorus", 3),
    ("Tag", 2),
    ("Ending", 1),
];

fn group_of(part: usize) -> usize {
    match part {
        VERSE_AGAIN => VERSE,
        ENDING => 7,
        other => other,
    }
}

/// The copy with these groups as its arrangement.
fn copy_with(entries: Vec<usize>) -> SongMap {
    let groups = GROUPS
        .iter()
        .enumerate()
        .map(|(g, (name, cues))| FileGroup {
            uuid: format!("g{g}"),
            name: name.to_string(),
            cues: *cues,
            has_text: vec![g != 0; *cues],
            lines: vec![usize::from(g != 0); *cues],
        })
        .collect();
    SongMap::new(groups, entries)
        .unwrap()
        .with_lines_per_slide(Some(1))
}

fn copy(parts: &[usize]) -> SongMap {
    copy_with(parts.iter().map(|p| group_of(*p)).collect())
}

fn arranged(parts: &[usize]) -> (Vec<Section>, Original) {
    let mut at = 0.0;
    parts
        .iter()
        .map(|part| {
            let (name, from, to, _) = RECORDING[*part];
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

fn cue(time_s: f64, slide: u32) -> LyricCue {
    LyricCue { time_s, slide }
}

/// The list as it is before the song is loaded: every cue at its time in the recording.
fn before() -> Vec<LyricCue> {
    RECORDING
        .iter()
        .flat_map(|part| part.3.iter().map(|(t, s)| cue(*t, *s)))
        .collect()
}

/// The list after Playback loaded the song: a part that is played has its cues where its last play is, a part that is cut keeps them.
fn after(parts: &[usize]) -> Vec<LyricCue> {
    let (sections, _) = arranged(parts);
    let mut list: Vec<LyricCue> = RECORDING
        .iter()
        .enumerate()
        .flat_map(|(p, part)| {
            let play = parts.iter().rposition(|played| *played == p);
            let moved = play.map_or(0.0, |k| sections[k].start - part.1);
            part.3.iter().map(move |(t, s)| cue(t + moved, *s))
        })
        .collect();
    list.sort_by(|a, b| a.time_s.total_cmp(&b.time_s).then(a.slide.cmp(&b.slide)));
    list
}

fn follow(parts: &[usize], cues: &[LyricCue]) -> Result<Schedule, Unfollowable> {
    let (sections, original) = arranged(parts);
    build_schedule_in(&copy(parts), &sections, &original, cues)
}

/// What is shown when (tenths of a second, slide of the file, ProPresenter's number of it).
fn shown(schedule: &Schedule) -> Vec<(i64, usize, usize)> {
    let tenths = |t: f64| (t * 10.0).round() as i64;
    let steps = schedule.steps.iter();
    steps
        .map(|s| (tenths(s.time_s), s.raw, s.flat_index))
        .collect()
}

/// The same slides at the same times from both lists, and that many cues left out of each.
fn same_before_and_after(parts: &[usize], left_out: usize) -> Vec<(i64, usize, usize)> {
    let first = follow(parts, &before()).expect("before loading");
    let loaded = follow(parts, &after(parts)).expect("after loading");
    assert_eq!(shown(&loaded), shown(&first));
    assert!(first.clock_repaired && !loaded.clock_repaired);
    assert_eq!(
        (first.skipped_cues, loaded.skipped_cues),
        (left_out, left_out)
    );
    assert_eq!(first.arrangement_hash, loaded.arrangement_hash);
    shown(&loaded)
}

/// The end of the song without the Rap, the last Chorus, the Tag and the second Verse: 68 s.
const SHORT: [usize; 5] = [COUNT, VERSE, CHORUS, BRIDGE, ENDING];

#[test]
fn a_song_whose_cut_part_ends_after_the_arrangement_is_the_same_before_and_after_loading() {
    let list = after(&SHORT);
    // The first cue of the cut part and the Ending's own cue are on the same second, the others are later than the song.
    let at_60: Vec<u32> = list
        .iter()
        .filter(|c| c.time_s == 60.0)
        .map(|c| c.slide)
        .collect();
    assert_eq!(at_60, [10, 19]);
    assert!(list.iter().filter(|c| c.time_s >= 68.0).count() > 5);
    let shown = same_before_and_after(&SHORT, 12);
    assert_eq!(shown.len(), 10);
    assert_eq!(shown[9], (600, 19, 10));
}

#[test]
fn cues_of_a_cut_part_never_come_in_the_middle_of_another_one() {
    // The Bridge and the Rap are out: their cues, 43 to 78 s, now stand in the last Chorus, the Tag and the second Verse.
    let parts = [COUNT, VERSE, CHORUS, LAST_CHORUS, TAG, VERSE_AGAIN, ENDING];
    let shown = same_before_and_after(&parts, 7);
    assert!(!shown.iter().any(|(_, raw, _)| (7..=13).contains(raw)));
    assert_eq!(shown.len(), 15);
}

#[test]
fn the_copy_says_which_of_two_choruses_is_the_one_that_is_cut() {
    // The first Chorus is out, and 23.5 to 36 s, where its cues stay, now is in the Bridge and the Rap; then the last one is out.
    same_before_and_after(
        &[COUNT, VERSE, BRIDGE, RAP, LAST_CHORUS, TAG, ENDING],
        3 + 3,
    );
    // Without everything between the two Choruses the last one plays where the Bridge was.
    same_before_and_after(&[COUNT, VERSE, CHORUS, LAST_CHORUS, ENDING], 12);
    // The first Chorus and the Bridge are out: the last Chorus plays from 48 s, after the Rap.
    same_before_and_after(&[COUNT, VERSE, RAP, LAST_CHORUS, TAG, ENDING], 9);
}

#[test]
fn a_part_that_is_cut_and_one_that_is_repeated() {
    // The Rap, the last Chorus and the Tag are out, the Bridge is sung twice: Playback gives the cues to the last Bridge only.
    let parts = [COUNT, VERSE, CHORUS, BRIDGE, BRIDGE, VERSE_AGAIN, ENDING];
    let shown = same_before_and_after(&parts, 9);
    let bridges = shown.iter().filter(|(_, raw, _)| (7..=9).contains(raw));
    assert_eq!(bridges.count(), 6);
    assert_eq!(shown.last().unwrap().0, 960);
}

#[test]
fn a_click_in_front_of_a_loaded_song_changes_nothing_about_it() {
    // Four seconds of click before the Count Off, taken from the end of the recording. The Click and the Count Off are one entry.
    let (mut sections, mut original) = arranged(&SHORT);
    for section in &mut sections {
        section.start += 4.0;
        section.end += 4.0;
    }
    sections.insert(
        0,
        Section {
            name: "Click".into(),
            start: 0.0,
            end: 4.0,
        },
    );
    original.insert(0, Some((136.0, 140.0)));
    let cut = [RAP, LAST_CHORUS, TAG, VERSE_AGAIN];
    let left = |c: &LyricCue| {
        cut.iter().any(|p| {
            RECORDING[*p]
                .3
                .iter()
                .any(|(t, s)| *t == c.time_s && *s == c.slide)
        })
    };
    let mut loaded = after(&SHORT);
    for cue in &mut loaded {
        if !left(cue) {
            cue.time_s += 4.0;
        }
    }
    loaded.sort_by(|a, b| a.time_s.total_cmp(&b.time_s).then(a.slide.cmp(&b.slide)));
    let build = |cues: &[LyricCue]| {
        build_schedule_in(&copy(&SHORT), &sections, &original, cues).map(|s| shown(&s))
    };
    let shown = build(&loaded).unwrap();
    assert_eq!(shown.len(), 10);
    assert_eq!(shown[9], (640, 19, 10));
    assert_eq!(build(&before()).unwrap(), shown);
}

#[test]
fn when_nothing_says_which_of_two_choruses_a_cue_is_of_the_song_is_not_followed() {
    // The copy was made from the cues without an entry for the Tag, so its entries do not say which Chorus plays in a section; the cues
    // of the first Chorus stand among those of the last one.
    let parts = [COUNT, VERSE, LAST_CHORUS, TAG, ENDING];
    let (sections, original) = arranged(&parts);
    let map = copy_with(vec![0, 1, 5, 7]);
    let list = after(&parts);
    let in_the_chorus: Vec<u32> = list
        .iter()
        .filter(|c| 24.0 <= c.time_s && c.time_s < 43.0)
        .map(|c| c.slide)
        .collect();
    assert_eq!(in_the_chorus, [5, 15, 6, 16]);
    match build_schedule_in(&map, &sections, &original, &list) {
        Err(Unfollowable::Cues(CueProblem::ClockUnknown)) => {}
        Ok(schedule) => panic!("followed: {:?}", shown(&schedule)),
        Err(other) => panic!("{other:?}"),
    }
}

#[test]
fn a_cue_past_the_end_that_a_played_part_has_still_proves_the_recordings_clock() {
    // The Ending's own cue is at 132 s of the recording, long after the 68 s that are played.
    let schedule = follow(&SHORT, &before()).unwrap();
    assert!(schedule.clock_repaired);
    // The same when that cue comes a moment before the Ending.
    let mut early = before();
    early.last_mut().unwrap().time_s = 131.5;
    let schedule = follow(&SHORT, &early).unwrap();
    assert!(schedule.clock_repaired);
    assert_eq!(shown(&schedule)[9], (595, 19, 10));
}

#[test]
fn an_arrangement_with_one_entry_per_section_is_never_called_changed() {
    // Cues that name a slide the file does not have: a cue problem, whatever number of entries they would have made.
    let (sections, original) = arranged(&SHORT);
    let mut cues = before();
    cues.retain(|c| c.slide < 7);
    cues.push(cue(50.0, 90));
    match build_schedule_in(&copy(&SHORT), &sections, &original, &cues) {
        Err(Unfollowable::Cues(CueProblem::Mismatch { max_slide: 90, .. })) => {}
        other => panic!("{other:?}"),
    }
    // A copy with another number of entries still is.
    let other = copy_with(vec![0, 1, 2, 3, 4, 5, 6, 1, 7, 7, 7]);
    let result = build_schedule_in(&other, &sections, &original, &cues);
    assert!(
        matches!(result, Err(Unfollowable::ArrangementDiffers { .. })),
        "{result:?}"
    );
}
