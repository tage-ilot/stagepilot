//! AG-19c: the song information a ProPresenter copy carries (original key, album, artist, notes, and the CCLI facts as a fallback).
//! One rule: what the song file already has stays; else Playback's value; else Planning Center's; else blank. Each field is tried
//! with only one source, both sources that agree, both that disagree, and neither. Made-up songs only; no real ProPresenter.

use serde_json::json;
use stagepilot_propresenter::link::add_songs::{
    AddSongs, ApplyOutcome, Event, Guard, Place, PlanRequest, Progress, SongAction, Timing,
    WantedSong,
};
use stagepilot_propresenter::link::api::fake::{FakeApi, Loading};
use stagepilot_propresenter::link::fake::FakeHost;
use stagepilot_propresenter::pro_file::metadata::{
    clean, describe, notes_line, CopyMetadata, Existing, PlanningCenterFacts, PlaybackFacts, MARKER,
};
use stagepilot_propresenter::pro_file::synthetic::{SyntheticCcli, SyntheticSong};
use stagepilot_propresenter::pro_file::{build_copy_for_cues, Copy, CopyRequest, KeyScale, Song};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

const NOW: i64 = 1_800_000_000;
const SECTIONS: [&str; 3] = ["Intro", "Verse 1", "Chorus"];

fn base() -> SyntheticSong {
    SyntheticSong::new("Alpha")
        .id(1001)
        .seed(0xA100_0000)
        .group("Intro", &["i"])
        .group("Verse 1", &["v"])
        .group("Chorus", &["c"])
        .arrangement("Full", &[0, 1, 2])
        .selected(0)
}

const C: KeyScale = KeyScale {
    key: 7,
    minor: false,
};

fn copy(file: &[u8], meta: &CopyMetadata) -> Copy {
    let sections: Vec<String> = SECTIONS.iter().map(|s| (*s).to_string()).collect();
    let mut n = 0u32;
    build_copy_for_cues(
        file,
        &CopyRequest {
            sections: &sections,
            key: Some("Eb"),
            arrangement_name: "Playback",
            now: NOW,
            metadata: Some(meta),
        },
        None,
        &[],
        &mut || {
            n += 1;
            format!("DDDDDDDD-0000-4000-8000-{n:012X}")
        },
    )
    .expect("the copy is made")
}

fn pb(original: Option<&str>, artist: Option<&str>, album: Option<&str>) -> CopyMetadata {
    CopyMetadata {
        playback: PlaybackFacts {
            key: Some("Eb".into()),
            original_key: original.map(str::to_string),
            artist: artist.map(str::to_string),
            album: album.map(str::to_string),
            bpm: Some(72.0),
            meter: Some("4/4".into()),
            arrangement: Some("Default".into()),
        },
        ..CopyMetadata::default()
    }
}

fn pco(number: Option<&str>, author: Option<&str>, copyright: Option<&str>) -> CopyMetadata {
    CopyMetadata {
        planning_center: Some(PlanningCenterFacts {
            ccli_number: number.map(str::to_string),
            author: author.map(str::to_string),
            copyright: copyright.map(str::to_string),
        }),
        ..CopyMetadata::default()
    }
}

fn after(bytes: &[u8]) -> Existing {
    Existing::of_bytes(bytes).expect("a song")
}

fn lines(copy: &Copy) -> String {
    copy.metadata
        .iter()
        .flat_map(|r| r.lines())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The top-level records of a song file as `(number, whole record bytes)`.
fn top(data: &[u8]) -> Vec<(u32, Vec<u8>)> {
    fn varint(d: &[u8], at: &mut usize) -> u64 {
        let mut v = 0u64;
        let mut shift = 0;
        loop {
            let b = d[*at];
            *at += 1;
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return v;
            }
            shift += 7;
        }
    }
    let mut out = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let start = at;
        let tag = varint(data, &mut at);
        match tag & 7 {
            0 => {
                varint(data, &mut at);
            }
            1 => at += 8,
            5 => at += 4,
            2 => {
                let len = varint(data, &mut at) as usize;
                at += len;
            }
            other => panic!("wire type {other}"),
        }
        out.push(((tag >> 3) as u32, data[start..at].to_vec()));
    }
    out
}

fn record(data: &[u8], number: u32) -> Option<Vec<u8>> {
    top(data)
        .into_iter()
        .find(|(n, _)| *n == number)
        .map(|(_, b)| b)
}

/// The records inside the `ccli` record (14).
fn ccli(data: &[u8]) -> Vec<(u32, Vec<u8>)> {
    let Some(rec) = record(data, 14) else {
        return Vec::new();
    };
    // Skip the tag byte(s) and the length to reach the payload.
    let mut at = 0;
    while rec[at] & 0x80 != 0 {
        at += 1;
    }
    at += 1;
    while rec[at] & 0x80 != 0 {
        at += 1;
    }
    at += 1;
    top(&rec[at..])
}

fn ccli_numbers(data: &[u8]) -> Vec<u32> {
    ccli(data).into_iter().map(|(n, _)| n).collect()
}

fn full_ccli() -> SyntheticCcli {
    SyntheticCcli {
        author: Some("File Author".into()),
        artist_credits: Some("File Artist".into()),
        song_title: Some("Alpha".into()),
        publisher: Some("File Publisher".into()),
        copyright_year: Some(1999),
        song_number: Some(111),
        display: true,
        album: Some("File Album".into()),
        artwork: true,
    }
}

// ---- original key, album, artist (Playback's) -----------------------------------------------------------------------------

#[test]
fn the_original_key_comes_from_playback_only_where_the_file_has_none() {
    // Playback only: the file has the user's key and no original.
    let blank = base().key(C, "C").user_key_only().build();
    assert_eq!(after(&blank).original_key, None);
    let made = copy(&blank, &pb(Some("G"), None, None));
    assert_eq!(after(&made.bytes).original_key.as_deref(), Some("G"));
    assert!(lines(&made).contains("Original key: G (from Playback)."));
    // The key the copy plays in is still written as before, in the user's key.
    assert_eq!(Song::read(&made.bytes).unwrap().music.user_text, "Eb");
    // The file has one: it stays, and the preview names the difference.
    let filled = base().key(C, "C").build();
    let kept = copy(&filled, &pb(Some("G"), None, None));
    assert_eq!(after(&kept.bytes).original_key.as_deref(), Some("C"));
    assert!(lines(&kept).contains("Original key: C (from MultiTracks file)."));
    assert!(lines(&kept).contains(
        "Playback has a different Original key (G); the MultiTracks file's (C) is used."
    ));
    // Both say the same: no difference is named.
    let same = copy(&filled, &pb(Some("C"), None, None));
    assert!(!lines(&same).contains("different"), "{}", lines(&same));
    // Neither: blank, and a key StagePilot does not know is not written and says so.
    let none = copy(&blank, &pb(None, None, None));
    assert_eq!(after(&none.bytes).original_key, None);
    assert!(lines(&none).contains("Original key: left blank."));
    let odd = copy(&blank, &pb(Some("H7"), None, None));
    assert_eq!(after(&odd.bytes).original_key, None);
    assert!(lines(&odd).contains("\"H7\" is not one StagePilot knows"));
}

#[test]
fn album_and_artist_come_from_playback_only_where_the_file_has_none() {
    let plain = base().key(C, "C").build();
    let made = copy(
        &plain,
        &pb(None, Some("Phil Wickham"), Some("Hymn of Heaven")),
    );
    let a = after(&made.bytes);
    assert_eq!(a.artist_credits.as_deref(), Some("Phil Wickham"));
    assert_eq!(a.album.as_deref(), Some("Hymn of Heaven"));
    assert_eq!(
        ccli_numbers(&made.bytes),
        vec![2, 8],
        "only these two ccli fields are written"
    );
    assert!(lines(&made).contains("Artist: Phil Wickham (from Playback)."));
    assert!(lines(&made).contains("Album: Hymn of Heaven (from Playback)."));
    // The file has them: they stay.
    let has = base().key(C, "C").ccli(full_ccli()).build();
    let kept = copy(
        &has,
        &pb(None, Some("Phil Wickham"), Some("Hymn of Heaven")),
    );
    let a = after(&kept.bytes);
    assert_eq!(a.artist_credits.as_deref(), Some("File Artist"));
    assert_eq!(a.album.as_deref(), Some("File Album"));
    assert!(lines(&kept)
        .contains("Playback has a different Artist (Phil Wickham); the MultiTracks file's (File Artist) is used."));
    // Neither.
    let none = copy(&plain, &pb(None, None, None));
    assert_eq!(after(&none.bytes).artist_credits, None);
    assert_eq!(after(&none.bytes).album, None);
    assert!(
        lines(&none).contains("Artist: left blank.") && lines(&none).contains("Album: left blank.")
    );
    // A blank artist or one that is only control characters is blank.
    let empty = copy(&plain, &pb(None, Some(" \n\u{0} "), Some("")));
    assert_eq!(ccli_numbers(&empty.bytes), Vec::<u32>::new());
}

#[test]
fn the_notes_line_is_written_where_blank_renewed_where_ours_and_kept_where_a_person_wrote() {
    let meta = pb(Some("C"), None, None);
    // Blank: the line.
    let plain = base().key(C, "C").build();
    let made = copy(&plain, &meta);
    let line = after(&made.bytes).notes.unwrap();
    assert_eq!(
        line,
        "[StagePilot] Key Eb (original C) | 72 BPM | Meter 4/4 | Arrangement Default"
    );
    assert!(lines(&made).contains(&format!("Notes: {line} (from Playback).")));
    // StagePilot's own earlier line is renewed.
    let ours = base()
        .key(C, "C")
        .notes("[StagePilot] Key A | 60 BPM")
        .build();
    let renewed = copy(&ours, &meta);
    assert_eq!(after(&renewed.bytes).notes.as_deref(), Some(line.as_str()));
    // A person's notes are never touched, and nothing is added next to them.
    for text in ["Play it softly.", "Play it softly.\n[StagePilot] Key A"] {
        let theirs = base().key(C, "C").notes(text).build();
        let kept = copy(&theirs, &meta);
        assert_eq!(after(&kept.bytes).notes.as_deref(), Some(text));
        assert!(lines(&kept)
            .contains("The notes already have text, so StagePilot's line is not added."));
    }
    // Playback says nothing: blank.
    let none = copy(&plain, &CopyMetadata::default());
    assert_eq!(after(&none.bytes).notes, None);
    // The one line is built from Playback only and never carries text from outside as a second mark.
    let evil = PlaybackFacts {
        arrangement: Some("A\n[StagePilot] B\u{202E}".into()),
        ..meta.playback.clone()
    };
    let text = notes_line(&evil).unwrap();
    assert_eq!(text.matches(MARKER).count(), 1, "{text}");
    assert!(!text.contains(['\n', '\u{202E}']));
}

// ---- the CCLI facts (Planning Center only as a fallback) ----------------------------------------------------------------

const PCO_COPYRIGHT: &str = "© 2015 Fixture Music";

#[test]
fn ccli_facts_from_planning_center_fill_only_a_file_that_has_none() {
    let plain = base().key(C, "C").build();
    let made = copy(
        &plain,
        &pco(Some("7115744"), Some("Phil Wickham"), Some(PCO_COPYRIGHT)),
    );
    let a = after(&made.bytes);
    assert_eq!(a.song_number, Some(7_115_744));
    assert_eq!(a.author.as_deref(), Some("Phil Wickham"));
    assert_eq!(a.publisher.as_deref(), Some("Fixture Music"));
    assert_eq!(a.copyright_year, Some(2015));
    // `display` and the song title are not written: the copy shows no copyright unless the base file did.
    assert_eq!(ccli_numbers(&made.bytes), vec![1, 4, 5, 6]);
    let said = lines(&made);
    for field in [
        "CCLI number: 7115744",
        "Author: Phil Wickham",
        "Publisher: Fixture Music",
        "Copyright year: 2015",
    ] {
        assert!(
            said.contains(&format!("{field} (from Planning Center).")),
            "{said}"
        );
    }
    assert!(said.contains("CCLI number from Planning Center: check it. A wrong number can file a wrong usage report with CCLI."));
    // Neither the file nor Planning Center: blank, and no ccli record is made.
    let none = copy(&plain, &pco(None, None, None));
    assert_eq!(record(&none.bytes, 14), None);
    assert!(lines(&none).contains("CCLI number: left blank."));
    let no_pco = copy(&plain, &pb(None, None, None));
    assert_eq!(record(&no_pco.bytes, 14), None);
}

#[test]
fn a_ccli_fact_the_file_has_always_wins_and_planning_center_is_named_when_it_differs() {
    let has = base().key(C, "C").ccli(full_ccli()).build();
    let source_ccli = ccli(&has);
    // They disagree on every field: the file's values stay, byte for byte, and each difference is named.
    let made = copy(
        &has,
        &pco(Some("7115744"), Some("Phil Wickham"), Some(PCO_COPYRIGHT)),
    );
    assert_eq!(
        ccli(&made.bytes),
        source_ccli,
        "the ccli record is exactly the file's"
    );
    let a = after(&made.bytes);
    assert_eq!((a.song_number, a.copyright_year), (Some(111), Some(1999)));
    let said = lines(&made);
    assert!(said.contains("Planning Center has a different CCLI number (7115744); the MultiTracks file's (111) is used."), "{said}");
    assert!(said.contains("Planning Center has a different Author (Phil Wickham); the MultiTracks file's (File Author) is used."));
    assert!(said.contains("Planning Center has a different Publisher (Fixture Music); the MultiTracks file's (File Publisher) is used."));
    assert!(said.contains("Planning Center has a different Copyright year (2015); the MultiTracks file's (1999) is used."));
    assert!(
        !said.contains("check it"),
        "nothing is taken from Planning Center: {said}"
    );
    // They agree: nothing is named.
    let agree = copy(
        &has,
        &pco(
            Some("111"),
            Some("file  author"),
            Some("1999 File Publisher"),
        ),
    );
    assert!(!lines(&agree).contains("different"), "{}", lines(&agree));
    assert_eq!(ccli(&agree.bytes), source_ccli);
    // Only some fields are blank: Planning Center fills exactly those, the rest of the record is untouched.
    let part = base()
        .key(C, "C")
        .ccli(SyntheticCcli {
            song_number: Some(111),
            display: true,
            artwork: true,
            song_title: Some("Alpha".into()),
            ..SyntheticCcli::default()
        })
        .build();
    let made = copy(
        &part,
        &pco(Some("7115744"), Some("Phil Wickham"), Some(PCO_COPYRIGHT)),
    );
    let a = after(&made.bytes);
    assert_eq!(a.song_number, Some(111), "the number the file has stays");
    assert_eq!(a.author.as_deref(), Some("Phil Wickham"));
    assert_eq!(a.publisher.as_deref(), Some("Fixture Music"));
    assert_eq!(a.copyright_year, Some(2015));
    let inner = ccli(&made.bytes);
    for number in [3, 7, 9] {
        assert_eq!(
            inner.iter().find(|(n, _)| *n == number),
            ccli(&part).iter().find(|(n, _)| *n == number),
            "ccli field {number} (title, display, artwork) is the file's"
        );
    }
}

#[test]
fn each_ccli_field_is_decided_on_its_own() {
    for (what, file, number, author, copyright, expect) in [
        // the file has only the author: the rest comes from Planning Center
        (
            "author",
            SyntheticCcli {
                author: Some("F".into()),
                ..SyntheticCcli::default()
            },
            "7115744",
            "P",
            "2015 Pub",
            (Some(7_115_744), Some("F"), Some("Pub"), Some(2015)),
        ),
        (
            "publisher",
            SyntheticCcli {
                publisher: Some("F".into()),
                ..SyntheticCcli::default()
            },
            "7115744",
            "P",
            "2015 Pub",
            (Some(7_115_744), Some("P"), Some("F"), Some(2015)),
        ),
        (
            "year",
            SyntheticCcli {
                copyright_year: Some(1990),
                ..SyntheticCcli::default()
            },
            "7115744",
            "P",
            "2015 Pub",
            (Some(7_115_744), Some("P"), Some("Pub"), Some(1990)),
        ),
        (
            "number",
            SyntheticCcli {
                song_number: Some(5),
                ..SyntheticCcli::default()
            },
            "7115744",
            "P",
            "2015 Pub",
            (Some(5), Some("P"), Some("Pub"), Some(2015)),
        ),
    ] {
        let file = base().key(C, "C").ccli(file).build();
        let made = copy(&file, &pco(Some(number), Some(author), Some(copyright)));
        let a = after(&made.bytes);
        assert_eq!(
            (
                a.song_number,
                a.author.as_deref(),
                a.publisher.as_deref(),
                a.copyright_year
            ),
            expect,
            "{what}"
        );
    }
}

#[test]
fn a_planning_center_number_that_is_not_a_number_is_not_written() {
    let plain = base().key(C, "C").build();
    for bad in [
        "ABC",
        "0",
        "-5",
        "12 34",
        "99999999999",
        "7115744; DROP",
        "１２３",
    ] {
        let made = copy(&plain, &pco(Some(bad), None, None));
        assert_eq!(after(&made.bytes).song_number, None, "{bad}");
        assert_eq!(record(&made.bytes, 14), None, "{bad}");
        assert!(
            lines(&made).contains("is not a number StagePilot can use"),
            "{bad}"
        );
    }
}

// ---- hostile text, bytes that must not change ----------------------------------------------------------------------------

#[test]
fn hostile_text_from_either_side_is_inert() {
    let plain = base().key(C, "C").build();
    let evil = "Evil\r\n\u{0}\u{1b}[31m\u{202E}x\u{200B}y [StagePilot] z";
    let mut meta = pb(Some("C"), Some(evil), Some(&"A".repeat(5000)));
    meta.planning_center = Some(PlanningCenterFacts {
        ccli_number: Some("7115744".into()),
        author: Some(format!("{evil}{}", "B".repeat(5000))),
        copyright: Some(format!("2015 {evil}")),
    });
    let made = copy(&plain, &meta);
    let a = after(&made.bytes);
    for (what, text) in [
        ("artist", a.artist_credits.clone().unwrap()),
        ("album", a.album.clone().unwrap()),
        ("author", a.author.clone().unwrap()),
        ("publisher", a.publisher.clone().unwrap()),
        ("notes", a.notes.clone().unwrap()),
    ] {
        assert!(
            !text
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{202E}' | '\u{200B}')),
            "{what}: {text:?}"
        );
        assert!(text.chars().count() <= 300, "{what} is capped");
        if what != "notes" {
            assert!(
                !text.to_lowercase().contains("[stagepilot]"),
                "{what}: {text}"
            );
            assert!(text.chars().count() <= 200, "{what} is capped at 200");
        }
    }
    assert_eq!(a.notes.unwrap().matches(MARKER).count(), 1);
    // The preview is as clean as the file.
    let said = lines(&made);
    assert!(!said
        .chars()
        .any(|c| (c.is_control() && c != '\n') || c == '\u{202E}'));
    assert_eq!(clean("a\u{0}b", 10).as_deref(), Some("a b"));
}

#[test]
fn what_is_not_song_information_stays_exactly_the_files_bytes() {
    let file = base()
        .key(C, "C")
        .notes("a person's note")
        .ccli(full_ccli())
        .build();
    let made = copy(
        &file,
        &CopyMetadata {
            planning_center: pco(Some("7115744"), Some("P"), Some(PCO_COPYRIGHT)).planning_center,
            ..pb(Some("G"), Some("Artist"), Some("Album"))
        },
    );
    // Category (6), the unknown records (40, 41, 42) and the whole ccli record are the file's own bytes.
    for number in [6, 7, 40, 41, 42, 14] {
        assert_eq!(
            record(&made.bytes, number),
            record(&file, number),
            "record {number} is the file's"
        );
    }
    // Nothing is written to the display switch: it is still on (the file had it on) and the title and artwork are there.
    let numbers = ccli_numbers(&made.bytes);
    assert!(numbers.contains(&3) && numbers.contains(&7) && numbers.contains(&9));
    // A file with the display switch off stays off: no field 7 appears.
    let off = base()
        .key(C, "C")
        .ccli(SyntheticCcli {
            display: false,
            ..SyntheticCcli::default()
        })
        .build();
    let made = copy(&off, &pco(Some("7115744"), Some("P"), Some(PCO_COPYRIGHT)));
    assert!(
        !ccli_numbers(&made.bytes).contains(&7),
        "{:?}",
        ccli_numbers(&made.bytes)
    );
    // No metadata (or none known) gives the same bytes as a copy made without a request for any.
    let sections: Vec<String> = SECTIONS.iter().map(|s| (*s).to_string()).collect();
    let make = || {
        let mut ids = 0u32;
        move || {
            ids += 1;
            format!("DDDDDDDD-0000-4000-8000-{ids:012X}")
        }
    };
    let request = |meta| CopyRequest {
        sections: &sections,
        key: Some("Eb"),
        arrangement_name: "Playback",
        now: NOW,
        metadata: meta,
    };
    let without = build_copy_for_cues(&file, &request(None), None, &[], &mut make()).unwrap();
    let empty = build_copy_for_cues(
        &file,
        &request(Some(&CopyMetadata::default())),
        None,
        &[],
        &mut make(),
    )
    .unwrap();
    assert_eq!(without.bytes, empty.bytes);
    assert!(empty.metadata.is_empty());
}

#[test]
fn the_preview_lines_are_the_lines_of_the_copy() {
    let file = base()
        .key(C, "C")
        .user_key_only()
        .ccli(SyntheticCcli {
            song_number: Some(111),
            ..SyntheticCcli::default()
        })
        .build();
    let meta = CopyMetadata {
        planning_center: pco(Some("7115744"), Some("P"), Some(PCO_COPYRIGHT)).planning_center,
        ..pb(Some("G"), Some("Artist"), None)
    };
    let preview = describe(Existing::of_bytes(&file).as_ref(), &meta).join("\n");
    assert_eq!(preview, lines(&copy(&file, &meta)));
    // Before an import there is no file to read: the lines say the file's own values stay.
    let before = describe(None, &meta);
    assert!(before[0].contains("The imported file's own song information stays"));
    // Nothing known outside the file: nothing to say.
    assert!(describe(Existing::of_bytes(&file).as_ref(), &CopyMetadata::default()).is_empty());
    // A Planning Center song that could not be read is said once, and its facts are not used.
    let problem = CopyMetadata {
        planning_center_problem: Some(
            "Planning Center's CCLI facts are not used: the song could not be read just now."
                .into(),
        ),
        ..pb(None, None, None)
    };
    assert!(describe(None, &problem)
        .iter()
        .any(|l| l.contains("could not be read just now")));
    // Planning Center says nothing and Playback nothing: the field table has all eight rows.
    assert_eq!(copy(&file, &meta).metadata.len(), 8);
}

// ---- through the add-songs engine ----------------------------------------------------------------------------------------

#[derive(Default)]
struct Log(Mutex<Vec<Event>>);

impl Progress for Log {
    fn event(&self, event: Event) {
        self.0.lock().unwrap().push(event);
    }
}

struct Quiet;

impl Guard for Quiet {
    fn check(&self) -> Result<(), String> {
        Ok(())
    }
}

fn wanted(meta: CopyMetadata) -> WantedSong {
    WantedSong {
        ref_id: "1".into(),
        title: "Alpha".into(),
        position: 1,
        content_id: Some(1001),
        content_type_id: None,
        key: Some("Eb".into()),
        sections: SECTIONS.iter().map(|s| (*s).to_string()).collect(),
        cues: Vec::new(),
        follow: None,
        rental_expired: false,
        as_is: false,
        plan_name: None,
        custom: None,
        lines_per_slide: None,
        lyric_cue_type_id: None,
        metadata: meta,
    }
}

struct Rig {
    host: Arc<FakeHost>,
    engine: AddSongs,
    playlist: String,
    _backups: tempfile::TempDir,
}

fn rig(file: &[u8]) -> Rig {
    let host = Arc::new(FakeHost::new().with_file("Songs", "Alpha.pro", file));
    let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
    let playlist = api.add_playlist("Sunday", None, vec![FakeApi::header_item("Worship", 0.2)]);
    let backups = tempfile::tempdir().unwrap();
    let n = Arc::new(AtomicU32::new(0));
    let engine = AddSongs::new(
        host.clone(),
        api,
        backups.path().join("backups"),
        Arc::new(|| NOW),
        Arc::new(move || {
            let i = n.fetch_add(1, Ordering::SeqCst) + 1;
            format!("DDDDDDDD-0000-4000-8000-{i:012X}")
        }),
    )
    .with_timing(Timing::quick());
    Rig {
        host,
        engine,
        playlist,
        _backups: backups,
    }
}

fn request(rig: &Rig, meta: CopyMetadata) -> PlanRequest {
    PlanRequest {
        songs: vec![wanted(meta)],
        playlist_id: rig.playlist.clone(),
        place: Place::End,
        sources: Default::default(),
        fallbacks: Default::default(),
    }
}

#[tokio::test]
async fn a_copy_carries_the_information_and_a_copy_that_is_there_is_not_made_again_for_it() {
    let file = base().key(C, "C").user_key_only().build();
    let rig = rig(&file);
    let meta = CopyMetadata {
        planning_center: pco(Some("7115744"), Some("Phil Wickham"), Some(PCO_COPYRIGHT))
            .planning_center,
        ..pb(Some("G"), Some("Phil Wickham"), Some("Hymn of Heaven"))
    };
    let first = request(&rig, meta.clone());
    let plan = rig.engine.preview(&first).await.unwrap();
    assert_eq!(plan.songs[0].action, SongAction::Copy);
    let said = plan.songs[0].metadata.join("\n");
    assert!(said.contains("Original key: G (from Playback)."), "{said}");
    assert!(
        said.contains("CCLI number: 7115744 (from Planning Center)."),
        "{said}"
    );
    let log = Log::default();
    let report = rig
        .engine
        .apply(&first, &plan.plan_id, &[], &Quiet, &log)
        .await
        .unwrap();
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    let made = rig.host.file("Playback", "Alpha (1).pro").unwrap();
    let a = after(&made);
    assert_eq!(a.original_key.as_deref(), Some("G"));
    assert_eq!(a.album.as_deref(), Some("Hymn of Heaven"));
    assert_eq!(a.song_number, Some(7_115_744));
    assert!(a.notes.unwrap().starts_with(MARKER));
    assert_eq!(
        rig.host.file("Songs", "Alpha.pro").unwrap(),
        file,
        "the Songs library file is never touched"
    );
    let events: Vec<String> = log
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|e| e.text.clone())
        .collect();
    assert!(
        events
            .iter()
            .any(|t| t.contains("Song information filled in: original key (from Playback)")),
        "{events:?}"
    );
    // The same sections and key with other information: "No change needed", no second copy.
    let other = request(
        &rig,
        CopyMetadata {
            planning_center: None,
            ..pb(Some("D"), Some("Someone Else"), None)
        },
    );
    let again = rig.engine.preview(&other).await.unwrap();
    assert_eq!(again.songs[0].action, SongAction::Reuse);
    assert_eq!(again.songs[0].file.as_deref(), Some("Alpha (1)"));
    assert!(
        again.songs[0].metadata.is_empty(),
        "a copy that is there says nothing new"
    );
    // Another key is a new numbered copy, made from the song again, with the information.
    let mut moved = first.clone();
    moved.songs[0].key = Some("F#".into());
    let plan = rig.engine.preview(&moved).await.unwrap();
    assert_eq!(plan.songs[0].action, SongAction::Copy);
    assert_eq!(plan.songs[0].file.as_deref(), Some("Alpha (2)"));
    assert!(!plan.songs[0].metadata.is_empty());
}

#[tokio::test]
async fn a_song_that_is_imported_first_says_the_files_own_values_stay() {
    let host = Arc::new(FakeHost::new());
    let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
    let playlist = api.add_playlist("Sunday", None, vec![]);
    let engine = AddSongs::new(
        host,
        api,
        tempfile::tempdir().unwrap().keep(),
        Arc::new(|| NOW),
        Arc::new(|| "DDDDDDDD-0000-4000-8000-000000000001".to_string()),
    )
    .with_timing(Timing::quick());
    let plan = engine
        .preview(&PlanRequest {
            songs: vec![wanted(pb(Some("G"), Some("Artist"), None))],
            playlist_id: playlist,
            place: Place::End,
            sources: Default::default(),
            fallbacks: Default::default(),
        })
        .await
        .unwrap();
    // Whether this host can import or not, a song with no file never claims what the file will hold.
    let song = &plan.songs[0];
    if song.action == SongAction::ImportThenCopy {
        assert!(song.metadata[0].contains("The imported file's own song information stays"));
    } else {
        assert!(song.metadata.is_empty(), "{:?}", song.metadata);
    }
    let _ = json!({});
}
