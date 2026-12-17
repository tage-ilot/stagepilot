//! AG-19c through the server: a ProPresenter copy takes Playback's song information first, and the CCLI facts of the paired
//! Planning Center song only where neither the song file nor Playback has them. The person's route and the AI's approved step give
//! the same information, the AI sees the same lines before it approves, and Planning Center is only ever read. Fakes only: a fake
//! Planning Center that logs every request, in-memory ProPresenter files and API, a plan held in memory for the Library Link.

#![cfg(unix)]

#[path = "support/order_rig.rs"]
mod order_rig;

use order_rig::*;
use serde_json::{json, Value};
use stagepilot_core::config::TimerOutput;
use stagepilot_playback::library::{
    LibraryPlan, LibraryPlanSong, LibrarySection, LibrarySong, LibraryState, PlanMatch,
    RecordingMetadata,
};
use stagepilot_propresenter::link::add_songs::Timing;
use stagepilot_propresenter::link::api::fake::{FakeApi, Loading};
use stagepilot_propresenter::link::fake::FakeHost;
use stagepilot_propresenter::pro_file::metadata::Existing;
use stagepilot_propresenter::pro_file::synthetic::{SyntheticCcli, SyntheticSong};
use stagepilot_propresenter::pro_file::KeyScale;
use std::sync::Arc;
use std::time::Duration;

const ADD: &str = "add_songs_to_propresenter_playlist";
const PREVIEW: &str = "/api/v1/propresenter-link/add-songs/preview";
const APPLY: &str = "/api/v1/propresenter-link/add-songs/apply";
/// The plan's Planning Center song (the fake plan's first song item has this song).
const PLAN_SONG: &str = "s-i1";

fn alpha() -> Vec<u8> {
    SyntheticSong::new("Alpha")
        .id(1001)
        .seed(0xA100_0000)
        .group("Intro", &["i"])
        .group("Verse 1", &["v"])
        .group("Chorus", &["c"])
        .arrangement("Full", &[0, 1, 2])
        .selected(0)
        .key(
            KeyScale {
                key: 7,
                minor: false,
            },
            "C",
        )
        .user_key_only()
        .ccli(SyntheticCcli {
            author: Some("File Author".into()),
            display: true,
            ..SyntheticCcli::default()
        })
        .build()
}

fn lib_song(pc_song: Option<&str>) -> LibrarySong {
    LibrarySong {
        setlist_song_id: Some(11),
        content_id: Some(1001),
        content_type_id: None,
        lyric_cue_type_id: None,
        position: 1,
        title: "Alpha".into(),
        key: Some("Eb".into()),
        key_original: Some("G".into()),
        key_was: None,
        key_changed_at: None,
        has_waveform: false,
        bpm: Some(72.0),
        metadata: RecordingMetadata {
            artist: Some("Phil Wickham".into()),
            album: Some("Hymn of Heaven".into()),
            planning_center_song_id: pc_song.map(str::to_string),
            ..RecordingMetadata::default()
        },
        scan_length_s: None,
        countdown_length_s: None,
        length_source: None,
        arrangement: Some("Default".into()),
        section_count: Some(3),
        sections: ["Intro", "Verse 1", "Chorus"]
            .iter()
            .enumerate()
            .map(|(i, name)| LibrarySection {
                name: (*name).to_string(),
                start: i as f64,
                end: i as f64 + 0.5,
                original: None,
            })
            .collect(),
        artwork: None,
        rental_expires_utc: None,
        lyric_cues: Vec::new(),
        lyric_cue_count: 0,
        lyric_cue_max_slide: None,
    }
}

fn lib_plan(song: LibrarySong, key: &str) -> LibraryPlan {
    LibraryPlan {
        enabled: true,
        state: LibraryState::Ready,
        message: None,
        plan_date: None,
        setlist: None,
        newest: None,
        songs: vec![LibraryPlanSong {
            key: key.into(),
            title: song.title.clone(),
            plan_position: 1,
            plan_seconds: None,
            plan_key: None,
            status: PlanMatch::Matched,
            confidence: None,
            matched_by_planning_center_id: false,
            library: Some(song),
            candidate: None,
            pair_choices: vec![],
        }],
        playback_only: vec![],
        chosen: false,
        setlists: vec![],
        stale: false,
        checked_at: None,
    }
}

struct Pp {
    host: Arc<FakeHost>,
    playlist: String,
    _backups: tempfile::TempDir,
}

/// A rig with a fake Planning Center that has the plan's first song, ProPresenter's files and API, and Playback's plan.
async fn world(facts: Option<Value>, pc_song: Option<&str>, plan_key: &str) -> (Rig, Pp) {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let r = rig(&[(11, "Alpha")]).await;
    {
        let mut pco = r.pco.lock().unwrap();
        if let Some(facts) = facts {
            pco.songs.insert(PLAN_SONG.into(), "Song 0".into());
            pco.song_facts.insert(PLAN_SONG.into(), facts);
        }
    }
    let mut next = r.runtime.settings_service.snapshot();
    next.integration_modes.timer_output = TimerOutput::Propresenter;
    next.propresenter.host = "127.0.0.1".to_string();
    r.runtime.settings_service.save(next).unwrap();
    r.runtime
        .propresenter_link
        .set_own_address_check(Arc::new(|_| true));
    let host = Arc::new(FakeHost::new().with_file("Songs", "Alpha.pro", &alpha()));
    r.runtime
        .propresenter_link
        .set_local_host_for_test(host.clone());
    let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
    let playlist = api.add_playlist("Sunday", None, vec![FakeApi::header_item("Worship", 0.2)]);
    let backups = tempfile::tempdir().unwrap();
    let service = &r.runtime.propresenter_add_songs;
    service.set_api_for_test(Some(api));
    service.set_timing_for_test(Timing::quick());
    service.set_backup_dir_for_test(backups.path().join("backups"));
    service.set_plan_for_test(Some(lib_plan(lib_song(pc_song), plan_key)));
    (
        r,
        Pp {
            host,
            playlist,
            _backups: backups,
        },
    )
}

fn facts() -> Value {
    json!({"ccli_number": 7115744, "author": "Phil Wickham Writer", "copyright": "© 2015 Fixture Music"})
}

fn ask(pp: &Pp) -> Value {
    json!({"setlist_song_ids": [11], "playlist_id": pp.playlist, "after_header": "Worship"})
}

async fn person(r: &Rig, pp: &Pp) -> (Value, Existing) {
    let (status, plan) = r.call("POST", PREVIEW, Some(ask(pp))).await;
    assert_eq!(status, 200, "{plan}");
    let (status, started) = r
        .call(
            "POST",
            APPLY,
            Some(json!({"plan_id": plan["plan_id"], "skip": []})),
        )
        .await;
    assert_eq!(status, 202, "{started}");
    let job = started["job_id"].as_str().unwrap().to_string();
    for _ in 0..500 {
        let (_, body) = r
            .call(
                "GET",
                &format!("/api/v1/propresenter-link/add-songs/jobs/{job}"),
                None,
            )
            .await;
        if body["state"] != "running" {
            assert_eq!(body["report"]["outcome"], "done", "{body}");
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let bytes = pp.host.file("Playback", "Alpha (1).pro").expect("the copy");
    (plan, Existing::of_bytes(&bytes).unwrap())
}

fn lines(plan: &Value) -> String {
    plan["songs"][0]["metadata"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn a_copy_takes_playback_first_and_planning_center_only_for_what_is_blank() {
    // Playback says its song is Planning Center song "999" (there is none); the loaded plan's own song is the one that is read.
    let (r, pp) = world(Some(facts()), Some("999"), PLAN_SONG).await;
    let loaded = r.runtime.store.snapshot().plan.expect("the plan is loaded");
    assert_eq!(loaded.songs[0].source_song_id.as_deref(), Some(PLAN_SONG));
    let before = pp.host.file("Songs", "Alpha.pro").unwrap();
    let (plan, made) = person(&r, &pp).await;
    let said = lines(&plan);
    for expect in [
        "Original key: G (from Playback).",
        "Artist: Phil Wickham (from Playback).",
        "Album: Hymn of Heaven (from Playback).",
        "Author: File Author (from MultiTracks file).",
        "Planning Center has a different Author (Phil Wickham Writer); the MultiTracks file's (File Author) is used.",
        "CCLI number: 7115744 (from Planning Center).",
        "CCLI number from Planning Center: check it. A wrong number can file a wrong usage report with CCLI.",
        "Publisher: Fixture Music (from Planning Center).",
        "Copyright year: 2015 (from Planning Center).",
    ] {
        assert!(said.contains(expect), "{expect}\n{said}");
    }
    assert!(
        !said.contains("not used"),
        "Planning Center was read: {said}"
    );
    assert_eq!(made.original_key.as_deref(), Some("G"));
    assert_eq!(made.artist_credits.as_deref(), Some("Phil Wickham"));
    assert_eq!(made.author.as_deref(), Some("File Author"));
    assert_eq!(made.song_number, Some(7_115_744));
    assert_eq!(made.publisher.as_deref(), Some("Fixture Music"));
    assert_eq!(made.copyright_year, Some(2015));
    assert!(made
        .notes
        .unwrap()
        .starts_with("[StagePilot] Key Eb (original G) | 72 BPM"));
    // The Songs library file is untouched, and Planning Center was only read.
    assert_eq!(pp.host.file("Songs", "Alpha.pro").unwrap(), before);
    assert!(r.pco_writes().is_empty(), "{:?}", r.pco_writes());
    assert!(r
        .pco_log()
        .iter()
        .any(|(m, p)| m == "GET" && p == &format!("/services/v2/songs/{PLAN_SONG}")));
}

#[tokio::test]
async fn the_ai_sees_the_same_lines_and_the_approved_step_makes_the_same_information() {
    let (a, pa) = world(Some(facts()), None, PLAN_SONG).await;
    let (b, pb) = world(Some(facts()), None, PLAN_SONG).await;
    let (_, by_person) = person(&a, &pa).await;
    let (code, made) = b.step(ADD, ask(&pb)).await;
    assert_eq!(code, 200, "{made}");
    let changes = made["steps"][0]["changes"].to_string();
    for expect in [
        "Alpha: song information: CCLI number: 7115744 (from Planning Center).",
        "Alpha: song information: CCLI number from Planning Center: check it.",
        "Alpha: song information: Artist: Phil Wickham (from Playback).",
        "Alpha: song information: Author: File Author (from MultiTracks file).",
    ] {
        assert!(changes.contains(expect), "{expect}: {changes}");
    }
    let id = agent::approve(&b.router, &b.cookie, &made).await;
    let view = agent::finish(&b.router, &b.cookie, &id).await;
    assert_eq!(view["status"], "done", "{view}");
    let bytes = pb.host.file("Playback", "Alpha (1).pro").expect("the copy");
    assert_eq!(Existing::of_bytes(&bytes).unwrap(), by_person);
    assert!(b.pco_writes().is_empty(), "{:?}", b.pco_writes());
}

#[tokio::test]
async fn a_planning_center_that_cannot_answer_leaves_ccli_blank_and_says_so() {
    // The song is not in the fake Planning Center: it answers 404.
    let (r, pp) = world(None, None, PLAN_SONG).await;
    let (plan, made) = person(&r, &pp).await;
    let said = lines(&plan);
    assert!(
        said.contains(
            "Planning Center's CCLI facts are not used: the song could not be read just now."
        ),
        "{said}"
    );
    assert_eq!(made.song_number, None);
    assert_eq!(made.publisher, None);
    // Playback's part is still there.
    assert_eq!(made.original_key.as_deref(), Some("G"));
    assert_eq!(made.album.as_deref(), Some("Hymn of Heaven"));
    assert!(r.pco_writes().is_empty());
}

#[tokio::test]
async fn a_song_with_no_planning_center_pair_asks_planning_center_nothing() {
    let (r, pp) = world(Some(facts()), None, "no-such-plan-song").await;
    let (plan, made) = person(&r, &pp).await;
    let said = lines(&plan);
    assert!(said.contains("CCLI number: left blank."), "{said}");
    assert!(!said.contains("not used"), "{said}");
    assert_eq!(made.song_number, None);
    assert!(
        !r.pco_log()
            .iter()
            .any(|(_, p)| p.starts_with("/services/v2/songs/")),
        "{:?}",
        r.pco_log()
    );
}

#[tokio::test]
async fn playbacks_own_planning_center_song_number_is_used_when_the_plan_has_none() {
    let (r, pp) = world(Some(facts()), Some(PLAN_SONG), "no-such-plan-song").await;
    let (_, made) = person(&r, &pp).await;
    assert_eq!(made.song_number, Some(7_115_744));
}

#[tokio::test]
async fn a_change_in_planning_center_after_the_ai_looked_stops_the_step_as_stale() {
    let (r, pp) = world(Some(facts()), None, PLAN_SONG).await;
    let made = agent::waiting(&r.router, &r.runtime, &r.cookie, ADD, ask(&pp)).await;
    {
        let mut pco = r.pco.lock().unwrap();
        pco.song_facts.insert(
            PLAN_SONG.into(),
            json!({"ccli_number": 1234567, "author": "Phil Wickham Writer", "copyright": "© 2015 Fixture Music"}),
        );
    }
    let id = agent::approve(&r.router, &r.cookie, &made).await;
    let view = agent::finish(&r.router, &r.cookie, &id).await;
    assert_eq!(view["steps"][0]["status"], "stale", "{view}");
    assert!(pp.host.files_of("Playback").is_empty());
}
