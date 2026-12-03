//! The 12/6 corpus (BUILD-20): the real cue lists and arrangements of three songs of one setlist, numbers only (no lyrics): the
//! song JSON Playback's helper gave, and the structure of each song's ProPresenter copy. Every real song must have all its
//! non-stray cues placed or a stated reason, and never a wrong slide.
//!
//! * Holy Forever: arrangement not edited, 67 cues, all placed by walking the copy's arrangement in order.
//! * The Christ And Cornerstone: Intro cut (27.04 s), cues on the arranged clock; slides 1 2 1 2 are the cut Intro's.
//! * Jesus Be The Name, same 133 cues twice: made while the song was loaded in Playback (arranged clock) and while it was not
//!   (the original recording's clock, 533.06 s on a 514.3 s arrangement).

use serde_json::Value;
use stagepilot_propresenter::follow::{
    build_schedule_in, FileGroup, LyricCue, Schedule, Section, SongMap, Source,
};

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/real_1206/");

struct Song {
    map: SongMap,
    sections: Vec<Section>,
    original: Vec<Option<(f64, f64)>>,
    cues: Vec<LyricCue>,
}

fn read(name: &str) -> String {
    std::fs::read_to_string(format!("{DIR}{name}")).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// The groups in file order and the `Playback` arrangement of a structure dump.
fn structure(name: &str) -> SongMap {
    let text = read(name);
    let mut groups: Vec<FileGroup> = Vec::new();
    let mut starts: Vec<usize> = Vec::new();
    let mut arrangement: Vec<usize> = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let line = line.trim_end();
        if let Some(rest) = line.strip_prefix("  ") {
            // `D1E2566A 'Verse 1' slides 3 - 10 (8)`
            if let (Some(open), Some(close)) = (rest.find('\''), rest.rfind('\'')) {
                if rest.contains(" slides ") && open < close {
                    let uuid = rest[..open].trim().to_string();
                    let group_name = rest[open + 1..close].to_string();
                    let tail = &rest[close + 1..];
                    let count: usize = tail[tail.rfind('(').unwrap() + 1..tail.rfind(')').unwrap()]
                        .parse()
                        .unwrap();
                    let first: usize = tail.split_whitespace().nth(1).unwrap().parse().unwrap();
                    starts.push(first);
                    // The group with no name is the blank first one (the Count Off): no text.
                    let text = !group_name.is_empty();
                    groups.push(FileGroup {
                        uuid,
                        name: group_name,
                        cues: count,
                        has_text: vec![text; count],
                        lines: vec![usize::from(text); count],
                    });
                }
            }
        }
        if line.starts_with("ARRANGEMENT 'Playback'") {
            let list = lines.next().unwrap();
            for entry in list
                .trim()
                .trim_matches(|c| c == '[' || c == ']')
                .split(", ")
            {
                let entry = entry.trim_matches('\'');
                let at: usize = entry[entry.rfind('@').unwrap() + 1..].parse().unwrap();
                arrangement.push(starts.iter().position(|s| *s == at).unwrap());
            }
        }
    }
    SongMap::new(groups, arrangement)
        .unwrap()
        .with_lines_per_slide(Some(1))
}

fn song(structure_file: &str, json_file: &str) -> Song {
    let v: Value = serde_json::from_str(&read(json_file)).unwrap();
    let num = |x: &Value| x.as_f64().unwrap_or(0.0);
    let mut sections = Vec::new();
    let mut original = Vec::new();
    for s in v["arrangement_detail"]["sections"].as_array().unwrap() {
        sections.push(Section {
            name: s["name"].as_str().unwrap().to_string(),
            start: num(&s["performed_start"]),
            end: num(&s["performed_end"]),
        });
        original.push(Some((
            num(&s["orig_start"]) + num(&s["trim_start"]),
            num(&s["orig_end"]) - num(&s["trim_end"]),
        )));
    }
    let cues = v["midi"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["bus_id"] == 1 && m["note"] == 19)
        .map(|m| LyricCue {
            time_s: m["time_s"].as_f64().unwrap(),
            slide: m["velocity"].as_u64().unwrap() as u32,
        })
        .collect();
    Song {
        map: structure(structure_file),
        sections,
        original,
        cues,
    }
}

fn follow(song: &Song) -> Schedule {
    build_schedule_in(&song.map, &song.sections, &song.original, &song.cues, None).unwrap()
}

/// The raw cue each flat slide number of the arrangement is, worked out apart from `SongMap::flat_index`.
fn raw_at_flat(map: &SongMap, flat: usize) -> usize {
    let mut base = 0;
    for group in map.arrangement() {
        let cues = map.groups()[*group].cues;
        if flat < base + cues {
            let first: usize = map.groups()[..*group].iter().map(|g| g.cues).sum();
            return first + (flat - base);
        }
        base += cues;
    }
    panic!("flat slide {flat} is past the arrangement");
}

/// The property: every step fires the slide its cue names, and every cue not left out has a step.
fn assert_never_a_wrong_slide(song: &Song, schedule: &Schedule) {
    assert_eq!(schedule.source, Source::Cues, "{:?}", schedule.cue_problem);
    for step in &schedule.steps {
        assert_eq!(
            raw_at_flat(&song.map, step.flat_index),
            step.raw,
            "{step:?}"
        );
        assert!(
            song.cues.iter().any(|c| c.slide as usize == step.raw),
            "no cue for {step:?}"
        );
    }
    assert_eq!(
        schedule.steps.len() + schedule.skipped_cues,
        song.cues.len(),
        "every cue is placed or counted"
    );
}

/// The slides that were left out: cues with no step at their (repaired) time, by slide number.
fn left_out(song: &Song, schedule: &Schedule) -> Vec<u32> {
    let mut used: Vec<(usize, usize)> = schedule.steps.iter().map(|s| (s.raw, 0)).collect();
    let mut out = Vec::new();
    // The multiset of slides cued minus the multiset of slides fired.
    for cue in &song.cues {
        match used.iter().position(|(raw, _)| *raw == cue.slide as usize) {
            Some(i) => {
                used.swap_remove(i);
            }
            None => out.push(cue.slide),
        }
    }
    out.sort_unstable();
    out
}

#[test]
fn holy_forever_places_67_of_67_by_walking_the_arrangement() {
    let song = song("holy-file-structure.txt", "holy-forever-song.json");
    assert_eq!(song.cues.len(), 67);
    let schedule = follow(&song);
    assert_never_a_wrong_slide(&song, &schedule);
    assert_eq!(schedule.steps.len(), 67);
    assert_eq!(schedule.skipped_cues, 0);
    assert!(!schedule.clock_repaired, "nothing was cut: one clock");
    // Every step is in time order, and the entries only move on (no backward jump in an unedited song).
    assert!(schedule
        .steps
        .windows(2)
        .all(|w| w[0].time_s <= w[1].time_s));
    assert!(schedule
        .steps
        .windows(2)
        .all(|w| w[0].section_index <= w[1].section_index));
}

#[test]
fn christ_and_cornerstone_shows_93_of_97_and_skips_exactly_the_four_intro_cues() {
    let song = song(
        "christ-cornerstone-file-structure.txt",
        "christ-cornerstone-song.json",
    );
    assert_eq!(song.cues.len(), 97);
    let schedule = follow(&song);
    assert_never_a_wrong_slide(&song, &schedule);
    assert_eq!(schedule.steps.len(), 93);
    assert_eq!(schedule.skipped_cues, 4);
    assert_eq!(left_out(&song, &schedule), [1, 1, 2, 2]);
    assert!(
        !schedule.clock_repaired,
        "this list is on the arranged clock"
    );
    // The first Verse 1 cue comes 3.14 s inside the Count Off, which has no cue: it is still Verse 1's.
    assert_eq!(
        (schedule.steps[0].raw, schedule.steps[0].section_index),
        (3, 1)
    );
}

#[test]
fn jesus_be_the_name_made_while_loaded_shows_132_of_133_and_skips_exactly_slide_1() {
    let song = song("jesus-file-structure.txt", "jesus-song-loaded.json");
    assert_eq!(song.cues.len(), 133);
    let schedule = follow(&song);
    assert_never_a_wrong_slide(&song, &schedule);
    assert_eq!(schedule.steps.len(), 132);
    assert_eq!(schedule.skipped_cues, 1);
    assert_eq!(left_out(&song, &schedule), [1]);
    // The section names say nothing for this song; the tail (the last cue 11.2 s before the end, against 41 s the other way) does.
    assert!(!schedule.clock_repaired);
    // Playback numbers 85 slides of the file's 92 (the last chorus lines are never cued): that stays accepted.
    assert!(schedule.alignment.is_some());
}

#[test]
fn jesus_be_the_name_made_while_not_loaded_is_repaired_to_the_loaded_list() {
    let loaded = song("jesus-file-structure.txt", "jesus-song-loaded.json");
    let unloaded = song("jesus-file-structure.txt", "jesus-song.json");
    assert_eq!(unloaded.cues.len(), 133);
    assert!(unloaded.cues.last().unwrap().time_s > unloaded.sections.last().unwrap().end);
    let want = follow(&loaded);
    let got = follow(&unloaded);
    assert_never_a_wrong_slide(&unloaded, &got);
    assert!(got.clock_repaired, "the original clock was recognised");
    // Two cues are left out: the Intro's slide 1 (as in the loaded list) and the one slide 34 cue that lies inside the second cut,
    // 15 s before the next kept start: Playback left that one at its original second (172.5 s, where another section starts);
    // a cue that far inside a cut has no place, so it is a stray here. The loaded list also has slide 34 at 157.5 s.
    assert_eq!(got.steps.len(), 131);
    assert_eq!(got.skipped_cues, 2);
    assert_eq!(left_out(&unloaded, &got), [1, 34]);
    // The same entries and slides as the list Playback made while the song was loaded, apart from that one cue.
    let shape = |s: &Schedule, skip_at: Option<f64>| {
        s.steps
            .iter()
            .filter(|x| skip_at.is_none_or(|t| x.time_s != t))
            .map(|x| (x.raw, x.flat_index, x.section_index))
            .collect::<Vec<_>>()
    };
    assert_eq!(shape(&got, None), shape(&want, Some(172.5)));
    // And the same times (within 10 ms): the 131 cues inside kept ranges and the one Playback anchored 1.3 s before the first
    // verse inside the first cut.
    let times: Vec<f64> = want
        .steps
        .iter()
        .filter(|x| x.time_s != 172.5)
        .map(|x| x.time_s)
        .collect();
    assert_eq!(times.len(), got.steps.len());
    for (a, b) in got.steps.iter().zip(&times) {
        assert!((a.time_s - b).abs() < 0.010, "{a:?} against {b}");
    }
    assert!(got.steps.windows(2).all(|w| w[0].time_s <= w[1].time_s));
}

#[test]
fn the_unrepaired_list_would_have_run_past_the_end() {
    // Without the original times the list cannot be told from a broken one: it is refused (followed by bars), as it was.
    let song = song("jesus-file-structure.txt", "jesus-song.json");
    let plain = build_schedule_in(&song.map, &song.sections, &[], &song.cues, None).unwrap();
    assert_eq!(plain.source, Source::Bars);
}
