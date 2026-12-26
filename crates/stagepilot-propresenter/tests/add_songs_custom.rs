//! A custom arrangement (a person's or an AI's own group order) against an in-memory ProPresenter: built into a NEW file by the copy
//! builder, with or without Playback data; an unknown group name is refused with the names the file has; no file in `Songs` is changed.

use serde_json::json;
use stagepilot_propresenter::link::add_songs::{
    AddSongs, ApplyOutcome, CustomArrangement, Event, Guard, Place, PlanRequest, Progress,
    SongAction, Timing, WantedSong,
};
use stagepilot_propresenter::link::api::fake::{FakeApi, Loading};
use stagepilot_propresenter::link::fake::FakeHost;
use stagepilot_propresenter::pro_file::synthetic::SyntheticSong;
use stagepilot_propresenter::pro_file::{KeyScale, Song};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

const NOW: i64 = 1_800_000_000;

fn alpha() -> Vec<u8> {
    // groups: 0 blank, 1 Intro, 2 Verse 1, 3 Chorus, 4 Bridge
    SyntheticSong::new("Alpha")
        .id(1001)
        .seed(0xA1000000)
        .group("", &["count"])
        .group("Intro", &["intro words"])
        .group("Verse 1", &["verse one words"])
        .group("Chorus", &["chorus words"])
        .group("Bridge", &["bridge words"])
        .arrangement("Full", &[0, 1, 2, 3, 2, 3, 4, 3])
        .selected(0)
        .key(
            KeyScale {
                key: 7,
                minor: false,
            },
            "C",
        )
        .build()
}

fn song_numbered(title: &str, id: u64, seed: u32) -> Vec<u8> {
    SyntheticSong::new(title)
        .id(id)
        .seed(seed)
        .group("Intro", &["i"])
        .group("Verse 1", &["v"])
        .group("Chorus", &["c"])
        .arrangement("Full", &[0, 1, 2])
        .selected(0)
        .build()
}

fn sections(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| (*s).to_string()).collect()
}

fn wanted(ref_id: &str, title: &str, position: u32, id: Option<u64>, names: &[&str]) -> WantedSong {
    WantedSong {
        ref_id: ref_id.to_string(),
        title: title.to_string(),
        position,
        content_id: id,
        content_type_id: None,
        key: Some("Eb".to_string()),
        sections: sections(names),
        cues: Vec::new(),
        follow: None,
        rental_expired: false,
        as_is: false,
        plan_name: None,
        custom: None,
        lines_per_slide: None,
        lyric_cue_type_id: None,
        metadata: Default::default(),
    }
}

/// A song named by its title alone: the one entry of the Songs library with that title, as it is.
fn titled(ref_id: &str, title: &str, position: u32) -> WantedSong {
    WantedSong {
        ref_id: ref_id.to_string(),
        title: title.to_string(),
        position,
        content_id: None,
        content_type_id: None,
        key: None,
        sections: Vec::new(),
        cues: Vec::new(),
        follow: None,
        rental_expired: false,
        as_is: true,
        plan_name: None,
        custom: None,
        lines_per_slide: None,
        lyric_cue_type_id: None,
        metadata: Default::default(),
    }
}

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

struct Rig {
    host: Arc<FakeHost>,
    api: Arc<FakeApi>,
    engine: AddSongs,
    playlist: String,
    _backups: tempfile::TempDir,
}

fn counter() -> Arc<dyn Fn() -> String + Send + Sync> {
    let n = Arc::new(AtomicU32::new(0));
    Arc::new(move || {
        let i = n.fetch_add(1, Ordering::SeqCst) + 1;
        format!("DDDDDDDD-0000-4000-8000-{i:012X}")
    })
}

/// A ProPresenter with the songs Alpha (1001) and Beta (1002) in Songs, a Sunday playlist and nothing else.
fn standard_host() -> Arc<FakeHost> {
    Arc::new(
        FakeHost::new()
            .with_file("Songs", "Alpha.pro", &alpha())
            .with_file(
                "Songs",
                "Beta.pro",
                &song_numbered("Beta", 1002, 0xB2000000),
            ),
    )
}

fn rig(loading: Loading) -> Rig {
    rig_from(standard_host(), loading)
}

fn rig_from(host: Arc<FakeHost>, loading: Loading) -> Rig {
    let api = Arc::new(FakeApi::new(host.clone(), loading));
    api.wire_screen();
    let alpha_uuid = stagepilot_propresenter::link::api::fake::entry_uuid("Songs", "Alpha.pro");
    let playlist = api.add_playlist(
        "Sunday",
        None,
        vec![
            FakeApi::header_item("Welcome", 0.1),
            FakeApi::presentation_item(&alpha_uuid, "Alpha", "Default", 12.5),
            FakeApi::header_item("Worship", 0.2),
            FakeApi::presentation_item(&alpha_uuid, "Alpha", "Default", 80.0),
            FakeApi::header_item("Message", 0.3),
            json!({"id": {"uuid": "", "name": "Sermon placeholder", "index": 0}, "type": "placeholder", "is_hidden": true, "is_pco": false}),
        ],
    );
    let backups = tempfile::tempdir().unwrap();
    let engine = AddSongs::new(
        host.clone(),
        api.clone(),
        backups.path().join("propresenter-playlist-backups"),
        Arc::new(|| NOW),
        counter(),
    )
    .with_timing(Timing::quick());
    Rig {
        host,
        api,
        engine,
        playlist,
        _backups: backups,
    }
}

fn request(rig: &Rig, songs: Vec<WantedSong>, place: Place) -> PlanRequest {
    PlanRequest {
        songs,
        playlist_id: rig.playlist.clone(),
        place,
        sources: Default::default(),
        fallbacks: Default::default(),
    }
}

fn custom(mut song: WantedSong, name: &str, groups: &[&str]) -> WantedSong {
    song.custom = Some(CustomArrangement {
        name: name.to_string(),
        groups: sections(groups),
    });
    song
}

fn songs_snapshot(rig: &Rig) -> Vec<(String, Vec<u8>)> {
    rig.host.files_of("Songs")
}

#[tokio::test]
async fn a_custom_arrangement_is_built_into_a_new_file_and_the_song_file_is_untouched() {
    let rig = rig(Loading::Immediately);
    let before = songs_snapshot(&rig);
    let req = request(
        &rig,
        vec![custom(
            wanted("1", "Alpha", 1, Some(1001), &["Verse 1", "Chorus"]),
            "Short",
            &["Verse 1", "Chorus", "Bridge", "Chorus"],
        )],
        Place::End,
    );
    let plan = rig.engine.preview(&req).await.unwrap();
    let song = &plan.songs[0];
    assert_eq!(song.action, SongAction::Copy, "{:?}", song.reason);
    assert_eq!(song.arrangement, ["Verse 1", "Chorus", "Bridge", "Chorus"]);
    assert_eq!(song.arrangement_name.as_deref(), Some("Short"));
    assert_eq!(
        song.groups,
        ["Count Off", "Intro", "Verse 1", "Chorus", "Bridge"]
    );
    let report = rig
        .engine
        .apply(&req, &plan.plan_id, &[], &Quiet, &Log::default())
        .await
        .unwrap();
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    let files = rig.host.files_of("Playback");
    assert_eq!(files.len(), 1, "one new file");
    let copy = Song::read(&files[0].1).unwrap();
    let selected = copy.selected_arrangement().unwrap();
    assert_eq!(selected.name, "Short");
    assert_eq!(
        copy.arrangement_group_names(selected),
        ["Verse 1", "Chorus", "Bridge", "Chorus"]
    );
    assert!(
        copy.arrangements.iter().any(|a| a.name == "Full"),
        "the song's own arrangements are kept"
    );
    assert_eq!(songs_snapshot(&rig), before, "no file of Songs changed");
    // (AG-24 item 3b: the copy took the place of the Songs row of Alpha.)
    let copy_item = rig
        .api
        .stored(&rig.playlist)
        .into_iter()
        .find(|i| i["id"]["name"] == "Alpha (1)")
        .unwrap();
    assert_eq!(copy_item["presentation_info"]["arrangement_name"], "Short");
    // Asked again, the copy that already plays it is used: nothing new is made.
    let again = rig.engine.preview(&req).await.unwrap();
    assert_eq!(again.songs[0].action, SongAction::Reuse);
    assert_eq!(again.songs[0].arrangement_name.as_deref(), Some("Short"));
}

#[tokio::test]
async fn a_song_named_by_its_title_alone_gets_a_custom_copy_instead_of_being_added_as_it_is() {
    let rig = rig(Loading::Immediately);
    let before = songs_snapshot(&rig);
    let req = request(
        &rig,
        vec![custom(
            titled("t1", "Beta", 1),
            "Two verses",
            &["Verse 1", "Chorus", "Verse 1", "Chorus"],
        )],
        Place::End,
    );
    let plan = rig.engine.preview(&req).await.unwrap();
    assert_eq!(
        plan.songs[0].action,
        SongAction::Copy,
        "{:?}",
        plan.songs[0].reason
    );
    assert_eq!(plan.songs[0].source.as_deref(), Some("Songs / Beta.pro"));
    let report = rig
        .engine
        .apply(&req, &plan.plan_id, &[], &Quiet, &Log::default())
        .await
        .unwrap();
    assert_eq!(report.outcome, ApplyOutcome::Done);
    let files = rig.host.files_of("Playback");
    assert_eq!(files.len(), 1);
    let copy = Song::read(&files[0].1).unwrap();
    let selected = copy.selected_arrangement().unwrap();
    assert_eq!(selected.name, "Two verses");
    assert_eq!(
        copy.arrangement_group_names(selected),
        ["Verse 1", "Chorus", "Verse 1", "Chorus"]
    );
    assert_eq!(songs_snapshot(&rig), before, "no file of Songs changed");
}

#[tokio::test]
async fn an_unknown_group_name_is_refused_with_the_names_the_file_has_and_nothing_is_written() {
    let rig = rig(Loading::Immediately);
    for song in [
        custom(
            wanted("1", "Alpha", 1, Some(1001), &["Verse 1"]),
            "X",
            &["Verse 1", "Verse 2"],
        ),
        custom(titled("t1", "Alpha", 1), "X", &["Verse 1", "Verse 2"]),
    ] {
        let req = request(&rig, vec![song], Place::End);
        let plan = rig.engine.preview(&req).await.unwrap();
        let row = &plan.songs[0];
        assert_eq!(row.action, SongAction::Blocked, "{:?}", row.reason);
        let reason = row.reason.clone().unwrap();
        assert!(reason.contains("Verse 2"), "{reason}");
        for name in ["Count Off", "Intro", "Verse 1", "Chorus", "Bridge"] {
            assert!(reason.contains(&format!("\"{name}\"")), "{reason}");
        }
        assert!(!plan.can_apply);
    }
    assert!(rig.host.files_of("Playback").is_empty());
}

#[tokio::test]
async fn an_arrangement_name_the_file_already_has_is_refused() {
    let rig = rig(Loading::Immediately);
    let req = request(
        &rig,
        vec![custom(
            wanted("1", "Alpha", 1, Some(1001), &["Verse 1"]),
            "Full",
            &["Verse 1", "Chorus"],
        )],
        Place::End,
    );
    let plan = rig.engine.preview(&req).await.unwrap();
    assert_eq!(plan.songs[0].action, SongAction::Blocked);
    assert!(plan.songs[0]
        .reason
        .as_deref()
        .unwrap()
        .contains("already has an arrangement named"));
}

#[tokio::test]
async fn a_custom_arrangement_for_a_song_that_would_first_be_imported_is_refused_not_guessed() {
    let rig = rig(Loading::Immediately);
    let req = request(
        &rig,
        vec![custom(
            wanted("1", "Gamma", 1, Some(7777), &["Verse 1"]),
            "X",
            &["Verse 1"],
        )],
        Place::End,
    );
    let plan = rig.engine.preview(&req).await.unwrap();
    assert_eq!(plan.songs[0].action, SongAction::Blocked);
    assert!(plan.songs[0]
        .reason
        .as_deref()
        .unwrap()
        .contains("group names are not known"));
}

#[tokio::test]
async fn a_song_added_as_it_is_says_its_groups_and_the_arrangement_it_plays() {
    let rig = rig(Loading::Immediately);
    let req = request(&rig, vec![titled("t1", "Alpha", 1)], Place::End);
    let plan = rig.engine.preview(&req).await.unwrap();
    let song = &plan.songs[0];
    assert_eq!(song.action, SongAction::AsIs);
    assert_eq!(song.arrangement_name.as_deref(), Some("Full"));
    assert_eq!(
        song.arrangement,
        [
            "Count Off",
            "Intro",
            "Verse 1",
            "Chorus",
            "Verse 1",
            "Chorus",
            "Bridge",
            "Chorus"
        ]
    );
    assert_eq!(
        song.groups,
        ["Count Off", "Intro", "Verse 1", "Chorus", "Bridge"]
    );
}
