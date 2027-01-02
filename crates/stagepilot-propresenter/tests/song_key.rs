//! AG-40: a song with one line per slide whose cues count the slides of a 2-line import, followed by the key an import gives. The songs are
//! made up; the pairs of lines are not regular, as in the real song this was found with.

use stagepilot_propresenter::follow::binding::{
    BindingStore, FileBindingStore, MemoryBindingStore,
};
use stagepilot_propresenter::follow::key::{KeyMiss, SongKey};
use stagepilot_propresenter::follow::prepare::{Preparer, SongInput, SongStatus};
use stagepilot_propresenter::follow::{CueProblem, LyricCue, Section, SongMap, TimedCues};
use stagepilot_propresenter::link::api::fake::{entry_uuid, FakeApi, Loading};
use stagepilot_propresenter::link::fake::FakeHost;
use stagepilot_propresenter::pro_file::synthetic::PairedSong;
use stagepilot_propresenter::pro_file::{words_of, Song};
use std::sync::Arc;

const SONG: PairedSong = PairedSong {
    title: "Lanterns",
    id: 4001,
};

fn input(cues: Vec<(f64, u32)>) -> SongInput {
    let sections = SONG.sections().into_iter();
    SongInput {
        lyric_cue_type_id: None,
        key: "k".into(),
        title: SONG.title.into(),
        playback_song_id: Some(11),
        content_id: Some(SONG.id),
        sections: sections
            .map(|(name, start, end)| Section {
                name: name.into(),
                start,
                end,
            })
            .collect(),
        original: Vec::new(),
        cues: cues
            .into_iter()
            .map(|(time_s, slide)| LyricCue { time_s, slide })
            .collect(),
    }
}

fn key(lines: u8) -> SongKey {
    SongKey::from_song(
        SONG.id,
        lines,
        &Song::read(&SONG.import(lines, 90)).unwrap(),
    )
}

/// The song as `bytes`, in the active playlist, judged with what `store` knows.
async fn judge(
    bytes: &[u8],
    file: &str,
    store: Arc<dyn BindingStore>,
    song: SongInput,
) -> SongStatus {
    let host = Arc::new(
        FakeHost::new()
            .with_library("Playback")
            .with_file("Playback", file, bytes),
    );
    let api = FakeApi::new(host.clone(), Loading::Immediately);
    let name = file.trim_end_matches(".pro");
    let item = FakeApi::presentation_item(&entry_uuid("Playback", file), name, "Playback", 0.0);
    let playlist = api.add_playlist("Sunday", None, vec![item]);
    api.focus_playlist(&playlist, 0);
    let mut judged = Preparer::new(store)
        .prepare(&*host, &api, &[song], true)
        .await;
    judged.remove(0)
}

fn knowing(keys: Vec<SongKey>) -> Arc<MemoryBindingStore> {
    let store = MemoryBindingStore::default();
    for key in keys {
        store.learn(key).unwrap();
    }
    Arc::new(store)
}

async fn keyed(bytes: &[u8], keys: Vec<SongKey>, song: SongInput) -> SongStatus {
    judge(bytes, "Lanterns (1).pro", knowing(keys), song).await
}

fn text(words: &str) -> String {
    words_of(words.as_bytes())
}

/// Per step its time and the words ProPresenter shows then.
fn shown(status: &SongStatus, bytes: &[u8]) -> Vec<(f64, String)> {
    let song = Song::read(bytes).unwrap();
    let played = song.selected_arrangement().unwrap();
    let flat: Vec<String> = played
        .group_ids
        .iter()
        .flat_map(|id| {
            let group = song.groups.iter().find(|g| g.uuid.eq_ignore_ascii_case(id));
            group.unwrap().cue_words()
        })
        .collect();
    let steps = &status.prepared.as_ref().expect("followed").schedule.steps;
    let step = |s: &stagepilot_propresenter::follow::Step| (s.time_s, flat[s.flat_index].clone());
    steps.iter().map(step).collect()
}

#[tokio::test]
async fn the_key_shows_every_line_in_its_turn_and_the_first_of_a_number_on_its_cue() {
    let bytes = SONG.copy(1).build();
    let before = keyed(&bytes, vec![], input(SONG.cues())).await;
    assert_eq!(before.readiness.code(), "cues_do_not_match");
    assert_eq!(
        before.worth_importing,
        [2, 4],
        "it is the 1-line import already"
    );

    let status = keyed(&bytes, vec![key(2)], input(SONG.cues())).await;
    assert_eq!(status.readiness.code(), "cues_by_key");
    assert_eq!(
        status.readiness.text(),
        "Following by Playback cues; some lines are timed by their words, check them once in rehearsal"
    );
    assert!(status.worth_importing.is_empty());
    let shown = shown(&status, &bytes);
    let sung = SONG.sung();
    assert_eq!(shown[0], (0.0, String::new()), "the Count Off");
    let words: Vec<String> = sung.iter().map(|(.., line)| text(line)).collect();
    let said: Vec<String> = shown[1..].iter().map(|(_, w)| w.clone()).collect();
    assert_eq!(said, words);
    for (time_s, _) in SONG.cues() {
        assert!(
            shown.iter().any(|(t, _)| *t == time_s),
            "nothing at {time_s}"
        );
    }
    // What is worked out from the words, against the times the lines really have.
    let off: Vec<f64> = shown[1..]
        .iter()
        .zip(&sung)
        .map(|((t, _), (real, ..))| t - real)
        .filter(|off| *off != 0.0)
        .collect();
    let mean = off.iter().map(|o| o.abs()).sum::<f64>() / off.len() as f64;
    let most = off.iter().fold(0.0_f64, |m, o| m.max(o.abs()));
    println!(
        "{} lines timed by their words: {mean:.2} s off on average, {most:.2} s at most",
        off.len()
    );
    assert_eq!(off.len(), 16);
    assert!(mean < 0.7 && most < 1.3, "{mean} {most}");
}

#[tokio::test]
async fn a_cue_that_stays_up_through_an_instrumental_part_does_not_hold_the_second_line() {
    let bytes = SONG.copy(1).build();
    let status = keyed(&bytes, vec![key(2)], input(SONG.cues())).await;
    let shown = shown(&status, &bytes);
    // The last two lines of Verse 3 share a cue, and 24 seconds without words come behind them.
    let last = shown
        .iter()
        .position(|(_, w)| *w == text("Under a single star"))
        .unwrap();
    let (first, second, next) = (shown[last - 1].0, shown[last].0, shown[last + 1].0);
    assert!(next - first > 28.0);
    assert!(
        second - first > 2.0 && second - first < 5.0,
        "{}",
        second - first
    );
}

#[tokio::test]
async fn any_other_words_or_a_slide_in_two_numbers_is_no_key() {
    let read =
        |lines, bytes: &[u8]| SongKey::from_song(SONG.id, lines, &Song::read(bytes).unwrap());
    let changed = |from: &'static str, to: &'static str| {
        let bytes = SONG.import_with(2, 90, |_, line| line.replace(from, to));
        read(2, &bytes)
    };
    let bytes = SONG.copy(1).build();
    let map = SongMap::from_song(&Song::read(&bytes).unwrap()).unwrap();
    let words: Vec<String> = map.texts().iter().map(|t| t.words.clone()).collect();
    let song = input(SONG.cues());
    let timed = TimedCues {
        sections: &song.sections,
        original: &[],
        cues: &song.cues,
    };
    // Another word in the last group, a word more, and two lines that changed places.
    for other in [
        changed("Knows the way", "Knows a way"),
        changed("Paper and pine", "Paper and pine now"),
        read(
            2,
            &SONG.import_with(2, 90, |_, line| match line {
                "Copper and cloud" => "Paper and pine".into(),
                "Paper and pine" => "Copper and cloud".into(),
                line => line.into(),
            }),
        ),
    ] {
        assert_eq!(other.read(&map, &words, timed).err(), Some(KeyMiss::Words));
        let status = keyed(&bytes, vec![other], input(SONG.cues())).await;
        assert_eq!(status.readiness.code(), "cues_do_not_match");
        assert_eq!(status.worth_importing, [2, 4]);
    }
    // Capitals and marks are no other words.
    let marks = read(
        2,
        &SONG.import_with(2, 90, |_, line| line.to_uppercase() + ","),
    );
    assert!(marks.read(&map, &words, timed).is_ok());
    // A song with two lines per slide: a number of a 1-line import would be half a slide.
    let two = SongMap::from_song(&Song::read(&SONG.copy(1).build()).unwrap()).unwrap();
    let mut joined = words.clone();
    joined[1] = words[1].clone() + &words[2];
    joined[2] = String::new();
    assert_eq!(
        key(1).read(&two, &joined, timed).err(),
        Some(KeyMiss::Split)
    );
}

#[tokio::test]
async fn only_numbers_that_fit_the_cues_are_a_key() {
    let bytes = SONG.copy(1).build();
    for lines in [1, 4] {
        let status = keyed(&bytes, vec![key(lines)], input(SONG.cues())).await;
        assert!(status.prepared.is_none(), "{lines} lines");
    }
    // Cues that go through the same numbers in another order: they land in the wrong sections.
    let numbers: Vec<u32> = SONG.cues().iter().map(|c| c.1).rev().collect();
    let backwards = SONG
        .cues()
        .into_iter()
        .zip(numbers)
        .map(|((t, _), n)| (t, n));
    let status = keyed(&bytes, vec![key(2)], input(backwards.collect())).await;
    assert!(status.prepared.is_none(), "{}", status.readiness.text());
}

#[tokio::test]
async fn the_key_is_kept_over_a_restart_and_serves_a_later_copy_and_another_arrangement() {
    let dir = std::env::temp_dir().join(format!("sp-song-key-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("presenter-follow-bindings.json");
    let first = SONG.copy(1).build();
    let store = Arc::new(FileBindingStore::new(&path));
    store.learn(key(2)).unwrap();
    assert!(judge(&first, "Lanterns (1).pro", store, input(SONG.cues()))
        .await
        .prepared
        .is_some());
    // No word of the song is in the file.
    let saved = std::fs::read_to_string(&path).unwrap().to_lowercase();
    for word in ["lanterns over", "lanternsover", "harbour", "valley"] {
        assert!(!saved.contains(word), "{word}");
    }
    // StagePilot was closed; next month's copy has another file, other ids and a shorter arrangement.
    let again = || Arc::new(FileBindingStore::new(&path));
    let later = SONG.copy(7).build();
    let status = judge(&later, "Lanterns (2).pro", again(), input(SONG.cues())).await;
    assert_eq!(status.readiness.code(), "cues_by_key");
    let bridge = SONG.sections()[6];
    assert_eq!(bridge.0, "Bridge");
    let long = bridge.2 - bridge.1;
    let mut short = input(SONG.cues());
    short.sections.remove(6);
    short.sections[6..]
        .iter_mut()
        .for_each(|s| (s.start, s.end) = (s.start - long, s.end - long));
    short
        .cues
        .retain(|c| !(bridge.1 - 1.0..bridge.2 - 1.0).contains(&c.time_s));
    short
        .cues
        .iter_mut()
        .filter(|c| c.time_s > bridge.1)
        .for_each(|c| c.time_s -= long);
    let cut = SONG.copy_playing(9, &[0, 1, 2, 3, 2, 4, 2, 6]).build();
    let status = judge(&cut, "Lanterns (3).pro", again(), short).await;
    assert_eq!(
        status.readiness.code(),
        "cues_by_key",
        "{}",
        status.readiness.text()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Playback's order of the groups in the file, the Count Off first.
const PLAYED: [usize; 9] = [0, 1, 2, 3, 2, 4, 5, 2, 6];

/// The song was added by StagePilot; then a person changed its file.
async fn after_edit(
    keys: Vec<SongKey>,
    edit: impl Fn(&str, &mut Vec<Option<&'static str>>),
) -> (SongStatus, Vec<u8>) {
    let store = knowing(keys);
    let first = SONG.copy(1).build();
    judge(
        &first,
        "Lanterns (1).pro",
        store.clone(),
        input(SONG.cues()),
    )
    .await;
    let edited = SONG.copy_edited(1, &PLAYED, edit).build();
    let status = judge(&edited, "Lanterns (1).pro", store, input(SONG.cues())).await;
    (status, edited)
}

#[tokio::test]
async fn slides_a_person_added_or_took_out_are_handled_as_the_follower_does() {
    let words: Vec<String> = SONG.sung().iter().map(|(.., line)| text(line)).collect();
    // A background in a verse, a welcome text in front, a text between two lines that share a number.
    let (status, edited) = after_edit(vec![key(2)], |name, slides| match name {
        "" => slides.push(Some("Welcome to church")),
        "Verse 1" => slides.insert(1, None),
        "Verse 2" => slides.insert(4, Some("Please stand")),
        _ => {}
    })
    .await;
    assert_eq!(
        status.readiness.code(),
        "cues_by_key",
        "{}",
        status.readiness.text()
    );
    let said = shown(&status, &edited).into_iter().skip(1).map(|(_, w)| w);
    assert_eq!(said.collect::<Vec<_>>(), words);
    // A lyric slide that is gone, or says something else: the words are not the key's any more, and the button is back.
    for edit in [
        (|name, slides| {
            if name == "Verse 1" {
                slides.remove(1);
            }
        }) as fn(&str, &mut Vec<Option<&'static str>>),
        |name, slides| {
            if name == "Bridge" {
                slides[0] = Some("Lower than chimney smoke");
            }
        },
    ] {
        let (status, _) = after_edit(vec![key(2)], edit).await;
        assert_eq!(status.readiness.code(), "cues_do_not_match");
        assert_eq!(status.worth_importing, [2, 4]);
    }
}

#[tokio::test]
async fn the_button_is_there_only_for_a_song_a_key_can_help() {
    let bytes = SONG.copy(1).build();
    let some = |change: &dyn Fn(&mut SongInput)| {
        let mut song = input(SONG.cues());
        change(&mut song);
        song
    };
    for (song, code, offered) in [
        (some(&|_| ()), "cues_do_not_match", true),
        (some(&|s| s.cues.clear()), "no_cues", false),
        (some(&|s| s.cues.truncate(2)), "too_few_cues", false),
        (
            some(&|s| s.cues[3].time_s = f64::NAN),
            "cues_unusable",
            false,
        ),
        (some(&|s| s.sections.clear()), "no_sections", false),
        (some(&|s| s.sections.truncate(4)), "cues_unusable", false),
        // Two sections are one now.
        (
            some(&|s| s.sections[3].end = s.sections.remove(4).end),
            "sections_changed",
            false,
        ),
        (some(&|s| s.content_id = None), "not_in_playlist", false),
        (some(&|s| s.content_id = Some(5)), "not_in_playlist", false),
        (
            some(&|s| s.playback_song_id = None),
            "not_in_playback",
            false,
        ),
        // More slides than the song has lines: no import has them.
        (some(&|s| s.cues[3].slide = 90), "cues_do_not_match", false),
    ] {
        let status = keyed(&bytes, vec![], song).await;
        assert_eq!(status.readiness.code(), code);
        assert_eq!(!status.worth_importing.is_empty(), offered, "{code}");
    }
    let (status, _) = after_edit(vec![key(2)], |_, _| ()).await;
    assert!(status.worth_importing.is_empty(), "it is followed");
    // The arrangement is another one than when it was added.
    let store = knowing(vec![]);
    judge(
        &bytes,
        "Lanterns (1).pro",
        store.clone(),
        input(SONG.cues()),
    )
    .await;
    let moved = SONG.copy_playing(1, &[0, 2, 1, 3, 2, 4, 5, 2, 6]).build();
    let status = judge(&moved, "Lanterns (1).pro", store, input(SONG.cues())).await;
    assert_eq!(status.readiness.code(), "arrangement_changed");
    assert!(status.worth_importing.is_empty());
}

#[tokio::test]
async fn a_change_that_is_not_saved_yet_gets_no_button() {
    let bytes = SONG.copy(1).build();
    let host = Arc::new(FakeHost::new().with_library("Playback").with_file(
        "Playback",
        "Lanterns.pro",
        &bytes,
    ));
    let api = FakeApi::new(host.clone(), Loading::Immediately);
    let item = FakeApi::presentation_item(
        &entry_uuid("Playback", "Lanterns.pro"),
        "Lanterns",
        "Playback",
        0.0,
    );
    let playlist = api.add_playlist("Sunday", None, vec![item]);
    api.focus_playlist(&playlist, 0);
    let preparer = Preparer::new(knowing(vec![]));
    let song = [input(SONG.cues())];
    let before = preparer.prepare(&*host, &api, &song, true).await.remove(0);
    assert_eq!(before.worth_importing, [2, 4]);
    let edited = SONG.copy_edited(1, &PLAYED, |name, slides| {
        if name == "Verse 1" {
            slides.insert(0, None);
        }
    });
    api.edit_without_saving("Playback", "Lanterns", &edited.build());
    let open = preparer.prepare(&*host, &api, &song, true).await.remove(0);
    assert!(open.worth_importing.is_empty(), "{}", open.readiness.text());
}

#[test]
fn every_cue_problem_is_one_a_key_helps_with_or_not_on_purpose() {
    let at = (1.0, 2);
    let (never, clock, always) = ([false, false], [false, true], [true, true]);
    for (problem, helps) in [
        (
            CueProblem::Mismatch {
                max_slide: 9,
                file_cues: 30,
            },
            always,
        ),
        (CueProblem::Divided, always),
        (CueProblem::Elsewhere, always),
        (
            CueProblem::NoSection {
                time_s: at.0,
                slide: at.1,
            },
            always,
        ),
        (CueProblem::ClockUnknown, clock),
        (
            CueProblem::AfterEnd {
                time_s: at.0,
                slide: at.1,
            },
            clock,
        ),
        (CueProblem::NoCues, never),
        (CueProblem::TooFew { cues: 2 }, never),
        (CueProblem::BadTime, never),
        (CueProblem::ClickNotLeadIn, never),
        (CueProblem::AddedText, never),
        (CueProblem::NotSaved, never),
    ] {
        let got = [false, true].map(|clocked| problem.a_key_can_help(clocked));
        assert_eq!(got, helps, "{problem:?}");
    }
}
