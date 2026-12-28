//! An opening Click and a cue list on the ORIGINAL recording's clock (BUILD-25A). Real numbers of three songs of the 2026-12-13
//! setlist (no words): "Angels" (a `Click` borrowed from the end of the recording is played in front of everything, and the cue list
//! was made while the song was not loaded: the recording's clock), "Holy / Agnus Dei" (no cut, the played clock) and "Crowns Down"
//! (a cut, the recording's clock, no Click). The song files are made up.

use super::align_tests::Layout;
use super::clock::{edit_of, inserted_by_click, repair_for, Edit};
use super::*;
use serde_json::Value;

const REAL: &str = include_str!("../../tests/fixtures/angels-1212.fixture.json");

/// What the library gives for a song: the played sections, the recording's `(from, to)` of each (trims in) and the cues.
pub(super) struct Real {
    pub(super) sections: Vec<Section>,
    pub(super) original: Vec<Option<(f64, f64)>>,
    pub(super) cues: Vec<LyricCue>,
}

pub(super) fn real(song: &str) -> Real {
    let v: Value = serde_json::from_str(REAL).unwrap();
    let song = &v[song];
    let rows = song["sections"].as_array().unwrap();
    let n = |row: &Value, i: usize| row[i].as_f64().unwrap();
    Real {
        sections: rows
            .iter()
            .map(|r| Section {
                name: r[0].as_str().unwrap().to_string(),
                start: n(r, 5),
                end: n(r, 6),
            })
            .collect(),
        original: rows
            .iter()
            .map(|r| Some((n(r, 1) + n(r, 3), n(r, 2) - n(r, 4))))
            .collect(),
        cues: song["cues"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| LyricCue {
                time_s: c[0].as_f64().unwrap(),
                slide: c[1].as_u64().unwrap() as u32,
            })
            .collect(),
    }
}

/// The Angels file as the Presenter Link's copy has it: the blank Count Off first (slide 0), every other slide one line of its own
/// (slides 1 to 27, "a 1 Line file"), and the arrangement of the 21 entries (the Click and the Count Off share the blank one).
pub(super) fn angels_layout() -> Layout {
    let groups: [(&str, usize); 12] = [
        ("Count Off", 1),
        ("Intro", 1),
        ("Verse 1", 4),
        ("Chorus", 1),
        ("Vamp", 1),
        ("Verse 2", 4),
        ("Interlude", 1),
        ("Bridge", 6),
        ("Verse 3", 4),
        ("Chorus", 2),
        ("Outro", 2),
        ("Ending", 1),
    ];
    Layout {
        groups: groups
            .iter()
            .enumerate()
            .map(|(g, (name, slides))| {
                (
                    g as u32,
                    name.to_string(),
                    (0..*slides)
                        .map(|c| (g != 0).then(|| format!("g{g}c{c}")))
                        .collect(),
                )
            })
            .collect(),
        arrangement: vec![
            0, 1, 1, 2, 3, 4, 5, 3, 3, 6, 7, 8, 9, 9, 7, 7, 10, 10, 10, 10, 11,
        ],
    }
}

fn angels_map() -> SongMap {
    SongMap::from_song(&angels_layout().song()).unwrap()
}

fn empty_map() -> SongMap {
    SongMap::new(Vec::new(), Vec::new()).unwrap()
}

#[test]
fn the_real_angels_numbers_say_what_was_proven() {
    let angels = real("angels");
    assert_eq!((angels.sections.len(), angels.cues.len()), (22, 44));
    assert_eq!(
        click_lead_in(angels.sections.iter().map(|s| s.name.as_str())),
        Ok(2)
    );
    let click = &angels.sections[0];
    assert_eq!((click.start, click.end), (0.0, 4.068));
    // The Click is not the recording's: its piece comes from the END of it (227.8 to 231.9 s).
    assert!(angels.original[0].unwrap().0 > 227.0);
    assert!((inserted_by_click(&angels.sections, 2) - 4.068).abs() < 1e-9);
    // Every section after it plays 4.068 s later than it sits in the recording.
    for (s, o) in angels
        .sections
        .iter()
        .zip(&angels.original)
        .skip(1)
        .take(18)
    {
        assert!((s.start - o.unwrap().0 - 4.068).abs() < 0.01, "{s:?} {o:?}");
    }
    // The cue list is on the RECORDING's clock: the first cue (3.559 s) lies "inside" the Click's played 0 to 4.068 s, and it is a
    // bar before the first Intro of the recording (4.067 s) ...
    assert_eq!((angels.cues[0].time_s, angels.cues[0].slide), (3.559, 1));
    assert!(click_has_cues(&angels.sections[..2], &angels.cues));
    // ... and the old analysis could not read the arrangement (the Click's piece is out of order, the rest starts later than in the
    // recording, the last Outro is played twice): it is `Other`, so nothing was ever repaired.
    assert_eq!(edit_of(&angels.sections, &angels.original), Edit::Other);
}

#[test]
fn angels_is_read_on_the_recordings_clock_with_the_click_put_back() {
    let angels = real("angels");
    let got = repair_for(
        Some(&angels_map()),
        &angels.sections,
        &angels.original,
        &angels.cues,
        2,
    )
    .unwrap();
    assert!(got.repaired);
    // The recording's 207.5 to 223.7 s (both Outros, 4 cues) is played twice, the second time 16.271 s later, and the Ending after it.
    // Before AG-35 the list was only moved by the Click: the Ending came where the second pass of the Outro starts.
    let repeat = 16.271;
    let outro = angels.cues.len() - 5;
    assert_eq!((got.cues.len(), got.strays), (44 + 4, 0));
    for (i, before) in angels.cues.iter().enumerate() {
        let plays: &[f64] = match i {
            i if i < outro => &[0.0],
            43 => &[repeat],
            _ => &[0.0, repeat],
        };
        for later in plays {
            let time_s = before.time_s + 4.068 + later;
            assert!(
                got.cues
                    .iter()
                    .any(|c| c.slide == before.slide && (c.time_s - time_s).abs() < 0.002),
                "slide {} at {time_s}: {:?}",
                before.slide,
                got.cues
            );
        }
    }
    // The first slide now fires 0.508 s before the first Intro (8.135 s), inside the Count Off, as every section's first slide does.
    assert!((got.cues[0].time_s - 7.627).abs() < 1e-9);
    assert!(!click_has_cues(&angels.sections[..2], &got.cues));
}

#[test]
fn angels_is_followed_the_first_slide_comes_before_the_first_intro_and_the_schedule_runs_forward() {
    let angels = real("angels");
    let map = angels_map();
    let schedule = build_schedule_in(&map, &angels.sections, &angels.original, &angels.cues)
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(schedule.clock_repaired);
    let first = &schedule.steps[0];
    // The song starts on the blank lead-in (flat slide 0, shown until the first step), and its first lyric slide is the first slide
    // of the Intro, 0.508 s before the Intro's start on the played clock.
    assert!(first.time_s > 0.0);
    assert!((first.time_s - 7.627).abs() < 1e-9, "{}", first.time_s);
    assert_eq!((first.flat_index, first.raw), (1, 1));
    assert!(angels.sections[2].start - first.time_s > 0.4);
    assert!(angels.sections[2].start - first.time_s < 0.6);
    // Monotonic, every cue used.
    assert!(schedule
        .steps
        .windows(2)
        .all(|w| w[0].time_s <= w[1].time_s));
    // 44 cues, and the 4 of the Outros that are played twice (AG-35).
    assert_eq!(schedule.steps.len() + schedule.skipped_cues, 48);
    assert_eq!(schedule.skipped_cues, 0);
    // The Click and the Count Off are two Playback sections but one blank slide; the first slide is the Intro's (the status shows
    // the section a slide belongs to).
    assert_eq!(first.playback_section, 2);
    // Verse 1's first slide (slide 2) fires 0.5 s before Verse 1 starts, 24.406 s.
    let verse = schedule.steps.iter().find(|s| s.raw == 2).unwrap();
    assert!((verse.time_s - (19.814 + 4.068)).abs() < 1e-9);
}

#[test]
fn angels_without_a_song_file_the_clock_cannot_be_decided_so_the_preview_does_not_block() {
    let angels = real("angels");
    // No map: the names cannot be scored. Nothing proves the list is on the played clock, so it is not refused.
    assert_eq!(
        repair_for(None, &angels.sections, &angels.original, &angels.cues, 2),
        Err(CueProblem::ClockUnknown)
    );
}

/// Click 0-4 (played; the recording's 200-204), Count Off 4-8 (0-4), Intro 8-28 (4-24), Verse 28-48 (24-44), Chorus 48-68 (44-64),
/// Bridge 68-88 (64-84). Slides: 0 the blank Count Off, 1 Intro, 2-3 Verse, 4-5 Chorus, 6 Bridge.
type Synthetic = (Layout, Vec<Section>, Vec<Option<(f64, f64)>>);

fn synthetic() -> Synthetic {
    let layout = Layout {
        groups: vec![
            (0, "Count Off".into(), vec![None]),
            (1, "Intro".into(), vec![Some("i0".into())]),
            (
                2,
                "Verse".into(),
                vec![Some("v0".into()), Some("v1".into())],
            ),
            (
                3,
                "Chorus".into(),
                vec![Some("c0".into()), Some("c1".into())],
            ),
            (4, "Bridge".into(), vec![Some("b0".into())]),
        ],
        arrangement: vec![0, 1, 2, 3, 4],
    };
    let section = |name: &str, start: f64, end: f64| Section {
        name: name.into(),
        start,
        end,
    };
    (
        layout,
        vec![
            section("Click", 0.0, 4.0),
            section("Count Off", 4.0, 8.0),
            section("Intro", 8.0, 28.0),
            section("Verse", 28.0, 48.0),
            section("Chorus", 48.0, 68.0),
            section("Bridge", 68.0, 88.0),
        ],
        vec![
            Some((200.0, 204.0)),
            Some((0.0, 4.0)),
            Some((4.0, 24.0)),
            Some((24.0, 44.0)),
            Some((44.0, 64.0)),
            Some((64.0, 84.0)),
        ],
    )
}

fn cue(time_s: f64, slide: u32) -> LyricCue {
    LyricCue { time_s, slide }
}

/// The same song's cues on the played clock: each section's first slide half a second early, the others inside, the last slides of
/// the Intro, Verse and Chorus a few seconds before their section ends.
fn played_cues() -> Vec<LyricCue> {
    vec![
        cue(2.0, 1), // inside the Click
        cue(25.0, 1),
        cue(27.5, 2),
        cue(36.0, 3),
        cue(45.0, 3),
        cue(47.5, 4),
        cue(56.0, 5),
        cue(65.0, 5),
        cue(67.5, 6),
        cue(79.0, 6),
    ]
}

#[test]
fn a_cue_really_inside_the_click_on_the_played_clock_still_blocks() {
    let (layout, sections, original) = synthetic();
    let map = SongMap::from_song(&layout.song()).unwrap();
    // The played clock: the Verse's first slide is half a second before the Verse, and so on; one cue at 2.0 s is in the Click. Read
    // as the recording's clock (4 s later) the last slides of the Intro, Verse and Chorus would be in the next section: the names
    // say it is the played clock, and a Click that carries a cue is refused as before.
    let cues = played_cues();
    assert_eq!(
        repair_for(Some(&map), &sections, &original, &cues, 2),
        Err(CueProblem::ClickNotLeadIn)
    );
    assert_eq!(
        build_schedule_in(&map, &sections, &original, &cues).unwrap_err(),
        Unfollowable::Cues(CueProblem::ClickNotLeadIn)
    );
    // The preview has no song file, so it cannot say which clock this is: it does not refuse (the Auto-Presenter verdict says
    // whether the song can be followed) ...
    assert_eq!(
        repair_for(None, &sections, &original, &cues, 2),
        Err(CueProblem::ClockUnknown)
    );
    // ... unless the list cannot be the recording's: read 4 s later its last cue lies past the end of the song.
    let mut late = cues.clone();
    late.push(cue(86.0, 6));
    assert_eq!(
        repair_for(None, &sections, &original, &late, 2),
        Err(CueProblem::ClickNotLeadIn)
    );
    assert_eq!(
        repair_for(Some(&map), &sections, &original, &late, 2),
        Err(CueProblem::ClickNotLeadIn)
    );
}

#[test]
fn the_same_song_on_the_recordings_clock_is_not_in_the_click() {
    let (layout, sections, original) = synthetic();
    let map = SongMap::from_song(&layout.song()).unwrap();
    // The recording's clock (4 s earlier than the played one): the Intro's slide at 3.5 s lies "inside" the Click, the Verse's first
    // slide at 23.5 s is in the played Intro, and so on. The names say this is the recording's clock.
    let cues = [
        cue(3.5, 1),
        cue(23.5, 2),
        cue(32.0, 3),
        cue(43.5, 4),
        cue(52.0, 5),
        cue(63.5, 6),
        cue(75.0, 6),
    ];
    assert!(click_has_cues(&sections[..2], &cues));
    let got = repair_for(Some(&map), &sections, &original, &cues, 2).unwrap();
    assert!(got.repaired);
    assert_eq!(
        got.cues.iter().map(|c| c.time_s).collect::<Vec<_>>(),
        [7.5, 27.5, 36.0, 47.5, 56.0, 67.5, 79.0]
    );
    let schedule = build_schedule_in(&map, &sections, &original, &cues).unwrap();
    assert!(schedule.clock_repaired);
    assert_eq!(schedule.steps[0].time_s, 7.5);
    // The preview cannot tell the clocks apart without the names, and so does not refuse.
    assert_eq!(
        repair_for(None, &sections, &original, &cues, 2),
        Err(CueProblem::ClockUnknown)
    );
}

#[test]
fn a_click_after_the_opening_still_blocks_whatever_the_clock() {
    let (layout, mut sections, mut original) = synthetic();
    let map = SongMap::from_song(&layout.song()).unwrap();
    sections[4].name = "Click".into();
    original[4] = Some((200.0, 220.0));
    let cues = [cue(7.5, 1), cue(27.5, 2), cue(36.0, 3), cue(79.0, 6)];
    assert_eq!(
        build_schedule_in(&map, &sections, &original, &cues).unwrap_err(),
        Unfollowable::Cues(CueProblem::ClickNotLeadIn)
    );
}

/// 20 s of the recording are cut out after the Intro (the Verse's piece is 44-64 s, not 24-44), and the opening Click is put back
/// after the cuts are mapped.
#[test]
fn a_click_with_a_real_cut_elsewhere_still_repairs() {
    let (layout, sections, mut original) = synthetic();
    let map = SongMap::from_song(&layout.song()).unwrap();
    original[3] = Some((44.0, 64.0));
    original[4] = Some((64.0, 84.0));
    original[5] = Some((84.0, 104.0));
    // The old analysis, on the sections as they are played, cannot read this (every piece starts later than in the recording) ...
    assert_eq!(edit_of(&sections, &original), Edit::Other);
    // ... but after the Click is taken off and the rest is re-based it is a plain cut.
    let rest: Vec<Section> = sections[1..]
        .iter()
        .map(|s| Section {
            name: s.name.clone(),
            start: s.start - 4.0,
            end: s.end - 4.0,
        })
        .collect();
    assert!(matches!(edit_of(&rest, &original[1..]), Edit::Cuts(_)));
    // On the recording's clock: the Intro's slide at 3.0 s, the Verse's first slide 2 s into the cut (42 s), slides in the pieces,
    // and the Bridge's slide at 98 s, later than the played song's end (88 s): the recording's clock.
    let cues = [
        cue(3.0, 1),
        cue(18.0, 1),
        cue(42.0, 2),
        cue(50.0, 3),
        cue(62.0, 4),
        cue(70.0, 5),
        cue(98.0, 6),
    ];
    let got = repair_for(Some(&map), &sections, &original, &cues, 2).unwrap();
    assert!(got.repaired);
    assert_eq!(got.strays, 0);
    // 42 s is 2 s before the Verse's piece: 26 s on the played clock (the Verse starts at 28 s).
    assert_eq!(
        got.cues.iter().map(|c| c.time_s).collect::<Vec<_>>(),
        [7.0, 22.0, 26.0, 34.0, 46.0, 54.0, 82.0]
    );
    // The same list is followed, and the preview alone does not refuse it.
    assert!(
        build_schedule_in(&map, &sections, &original, &cues)
            .unwrap()
            .clock_repaired
    );
    assert_eq!(
        repair_for(None, &sections, &original, &cues, 2).map(|c| c.repaired),
        Ok(true)
    );
}

#[test]
fn holy_has_no_click_and_no_cut_so_its_cues_after_the_end_are_left_out() {
    // Holy / Agnus Dei has no Click and no cut: the played and the recording's clock are one clock (BUILD-25B). Its list runs past the
    // end of the arrangement (the cues go to 336.2 s, the song is 309.2 s long): those four can never be reached and are left out
    // (before BUILD-25B the whole song was refused for them).
    let holy = real("holy");
    assert_eq!(
        click_lead_in(holy.sections.iter().map(|s| s.name.as_str())),
        Ok(0)
    );
    let map = empty_map();
    let got = clock::repair(&map, &holy.sections, &holy.original, &holy.cues).unwrap();
    assert_eq!(
        (got.cues.len(), got.after_end, got.strays, got.repaired),
        (holy.cues.len() - 4, 4, 0, false)
    );
    assert!(got.cues.iter().all(|c| c.time_s < 309.182));
    assert_eq!(
        repair_for(Some(&map), &holy.sections, &holy.original, &holy.cues, 0),
        Ok(got)
    );
    // The part of the list inside the song is on the played clock and stays as it is.
    let inside: Vec<LyricCue> = holy
        .cues
        .iter()
        .copied()
        .filter(|c| c.time_s < 309.0)
        .collect();
    let got = repair_for(Some(&map), &holy.sections, &holy.original, &inside, 0).unwrap();
    assert!(!got.repaired);
    assert_eq!((got.cues, got.strays, got.after_end), (inside, 0, 0));
    // Without the recording's times nothing proves the clocks are one: a cue past the end stays refused.
    assert_eq!(
        clock::repair(&map, &holy.sections, &[], &holy.cues),
        Err(CueProblem::AfterEnd {
            time_s: 314.717,
            slide: 52
        })
    );
}

#[test]
fn crowns_down_is_unchanged_repaired_with_two_strays() {
    let crowns = real("crowns_down");
    let map = empty_map();
    let got = clock::repair(&map, &crowns.sections, &crowns.original, &crowns.cues).unwrap();
    assert!(got.repaired);
    assert_eq!((got.cues.len(), got.strays), (crowns.cues.len() - 2, 2));
    assert_eq!(
        repair_for(
            Some(&map),
            &crowns.sections,
            &crowns.original,
            &crowns.cues,
            0
        ),
        Ok(got)
    );
}

#[test]
fn no_original_times_the_list_is_read_as_it_is_as_before() {
    let angels = real("angels");
    // The library gave no recording times: nothing says the list is on another clock, so the first cue is in the Click.
    assert_eq!(
        repair_for(Some(&angels_map()), &angels.sections, &[], &angels.cues, 2),
        Err(CueProblem::ClickNotLeadIn)
    );
    assert_eq!(
        repair_for(None, &angels.sections, &[], &angels.cues, 2),
        Err(CueProblem::ClickNotLeadIn)
    );
}
