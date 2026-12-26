//! AG-24 item 3b: which arrangement a song gets. A song with tracks data gets a `Playback` arrangement (a copy, never an edit of the `Songs`
//! file); one without gets its own file with `Full`, with the reason; a row of the `Songs` original is switched to the copy in place;
//! a similar group stands in for a missing one only in the right song.

use stagepilot_propresenter::link::add_songs::{
    AddSongs, ApplyOutcome, Event, Guard, Place, PlanRequest, Progress, SongAction, Timing,
    WantedSong,
};
use stagepilot_propresenter::link::api::fake::{FakeApi, Loading};
use stagepilot_propresenter::link::fake::FakeHost;

fn worship() -> Place {
    Place::AfterHeader("Worship".into())
}
use stagepilot_propresenter::pro_file::synthetic::SyntheticSong;
use stagepilot_propresenter::pro_file::KeyScale;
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

/// A song whose file has `Full` and selects another arrangement (`Short`), so a write that resets the arrangement shows `Short`.
fn song_numbered(title: &str, id: u64, seed: u32) -> Vec<u8> {
    SyntheticSong::new(title)
        .id(id)
        .seed(seed)
        .group("Intro", &["i"])
        .group("Verse 1", &["v"])
        .group("Chorus", &["c"])
        .arrangement("Full", &[0, 1, 2])
        .arrangement("Short", &[0, 2])
        .selected(1)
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
    api.keep_chosen_arrangements(true);
    api.wire_screen();
    let alpha_uuid = stagepilot_propresenter::link::api::fake::entry_uuid("Songs", "Alpha.pro");
    let playlist = api.add_playlist(
        "Sunday",
        None,
        vec![
            FakeApi::header_item("Welcome", 0.1),
            FakeApi::header_item("Worship", 0.2),
            FakeApi::presentation_item(&alpha_uuid, "Alpha", "Full", 80.0),
            FakeApi::header_item("Message", 0.3),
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

fn names(rig: &Rig) -> Vec<String> {
    rig.api
        .stored(&rig.playlist)
        .iter()
        .map(|i| i["id"]["name"].as_str().unwrap_or_default().to_string())
        .collect()
}

fn arrangement_of(rig: &Rig, name: &str) -> Option<String> {
    rig.api
        .stored(&rig.playlist)
        .iter()
        .find(|i| i["id"]["name"].as_str() == Some(name))
        .and_then(|i| i["presentation_info"]["arrangement_name"].as_str())
        .map(str::to_string)
}

async fn add(
    rig: &Rig,
    songs: Vec<WantedSong>,
) -> stagepilot_propresenter::link::add_songs::ApplyReport {
    let req = request(rig, songs, worship());
    let plan = rig.engine.preview(&req).await.unwrap();
    rig.engine
        .apply(&req, &plan.plan_id, &[], &Quiet, &Log::default())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_setlist_song_with_sections_gets_a_playback_arrangement_in_a_copy_and_the_songs_file_is_untouched(
) {
    let rig = rig(Loading::Immediately);
    let songs_before = rig.host.files_of("Songs");
    let report = add(
        &rig,
        vec![wanted("1", "Beta", 1, Some(1002), &["Intro", "Chorus"])],
    )
    .await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert_eq!(
        arrangement_of(&rig, "Beta (1)").as_deref(),
        Some("Playback")
    );
    assert_eq!(
        rig.host.files_of("Songs"),
        songs_before,
        "no file in Songs is edited"
    );
}

#[tokio::test]
async fn a_title_with_no_tracks_data_goes_in_from_songs_with_full_and_says_why() {
    let rig = rig(Loading::Immediately);
    let req = request(&rig, vec![titled("t1", "Beta", 1)], worship());
    let plan = rig.engine.preview(&req).await.unwrap();
    let note = plan.songs[0].notes.join(" ");
    assert!(
        note.contains("Full") && note.contains("no tracks data"),
        "the preview names Full and the reason: {note}"
    );
    assert_eq!(plan.songs[0].arrangement_name.as_deref(), Some("Full"));
    let songs_before = rig.host.files_of("Songs");
    let report = rig
        .engine
        .apply(&req, &plan.plan_id, &[], &Quiet, &Log::default())
        .await
        .unwrap();
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    // The Songs file selects Short; the entry reads Full because StagePilot set it on ProPresenter's screen (the file is not edited).
    assert_eq!(arrangement_of(&rig, "Beta").as_deref(), Some("Full"));
    assert!(!rig.host.row_steps().is_empty());
    assert_eq!(rig.host.files_of("Songs"), songs_before);
}

#[tokio::test]
async fn a_song_with_empty_sections_gets_full_with_the_reason_instead_of_stopping() {
    let rig = rig(Loading::Immediately);
    let req = request(
        &rig,
        vec![wanted("1", "Beta", 1, Some(1002), &[])],
        worship(),
    );
    let plan = rig.engine.preview(&req).await.unwrap();
    assert_eq!(
        plan.songs[0].action,
        SongAction::AsIs,
        "{:?}",
        plan.songs[0].reason
    );
    assert!(
        plan.songs[0]
            .notes
            .join(" ")
            .contains("Playback has no sections for this song"),
        "{:?}",
        plan.songs[0].notes
    );
    let report = rig
        .engine
        .apply(&req, &plan.plan_id, &[], &Quiet, &Log::default())
        .await
        .unwrap();
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert_eq!(arrangement_of(&rig, "Beta").as_deref(), Some("Full"));
}

#[tokio::test]
async fn a_full_row_is_switched_to_the_playback_copy_in_place_and_asking_after_playback_is_back_switches_it(
) {
    let rig = rig(Loading::Immediately);
    // First by title with no data: Beta goes in from Songs with Full, at the end of the Worship section.
    let first = add(&rig, vec![titled("t1", "Beta", 1)]).await;
    assert_eq!(first.outcome, ApplyOutcome::Done, "{first:#?}");
    assert_eq!(
        names(&rig),
        ["Welcome", "Worship", "Alpha", "Beta", "Message"].map(String::from)
    );
    // Playback's data is there now.
    let req = request(
        &rig,
        vec![wanted("1", "Beta", 1, Some(1002), &["Intro", "Chorus"])],
        worship(),
    );
    let plan = rig.engine.preview(&req).await.unwrap();
    assert!(
        plan.songs[0].notes.join(" ").contains("switched to"),
        "{:?}",
        plan.songs[0].notes
    );
    let report = rig
        .engine
        .apply(&req, &plan.plan_id, &[], &Quiet, &Log::default())
        .await
        .unwrap();
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    // The copy stands where the Songs row stood, the row is gone, nothing is there twice.
    assert_eq!(
        names(&rig),
        ["Welcome", "Worship", "Alpha", "Beta (1)", "Message"].map(String::from)
    );
    assert_eq!(
        arrangement_of(&rig, "Beta (1)").as_deref(),
        Some("Playback")
    );
    assert!(report.message.contains("switched"), "{}", report.message);
}

#[tokio::test]
async fn a_row_with_an_arrangement_a_person_chose_is_left_alone_and_reported() {
    let rig = rig(Loading::Immediately);
    // A person added Beta from the Songs library and chose `2 verses` for the row.
    assert!(rig
        .api
        .add_with_arrangement(&rig.playlist, "Songs", "Beta", "2 verses"));
    let req = request(
        &rig,
        vec![wanted("1", "Beta", 1, Some(1002), &["Intro", "Chorus"])],
        worship(),
    );
    let plan = rig.engine.preview(&req).await.unwrap();
    assert!(plan.songs[0].already_in_playlist);
    assert!(
        plan.songs[0].notes.join(" ").contains("Left alone"),
        "{:?}",
        plan.songs[0].notes
    );
    assert_eq!(plan.to_add, 0);
    assert_eq!(arrangement_of(&rig, "Beta").as_deref(), Some("2 verses"));
}

// ---- rule 3: a similar group stands in for a missing one, in the right song only -------------------------------------------------

#[tokio::test]
async fn a_section_with_no_group_reuses_a_similar_one_in_the_right_song_and_says_so() {
    let rig = rig(Loading::Immediately);
    let req = request(
        &rig,
        vec![wanted(
            "1",
            "Beta",
            1,
            Some(1002),
            &["Intro", "Verse 3", "Chorus 2"],
        )],
        worship(),
    );
    let plan = rig.engine.preview(&req).await.unwrap();
    let song = &plan.songs[0];
    assert_eq!(song.action, SongAction::Copy, "{:?}", song.reason);
    let said = song.notes.join(" ");
    assert!(
        said.contains(
            "Verse 3 is not in this song's file: Verse 1 is used instead. Check the words."
        ),
        "{said}"
    );
    assert!(
        said.contains("Chorus 2 is not in this song's file: Chorus is used instead."),
        "{said}"
    );
    let report = rig
        .engine
        .apply(&req, &plan.plan_id, &[], &Quiet, &Log::default())
        .await
        .unwrap();
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    // A second add finds the same copy.
    let again = rig.engine.preview(&req).await.unwrap();
    assert_eq!(
        again.songs[0].action,
        SongAction::Reuse,
        "{:?}",
        again.songs[0]
    );
    assert!(again.songs[0].already_in_playlist);
}

#[tokio::test]
async fn nothing_similar_still_stops_and_names_the_sections() {
    let rig = rig(Loading::Immediately);
    let req = request(
        &rig,
        vec![wanted("1", "Beta", 1, Some(1002), &["Intro", "Bridge"])],
        worship(),
    );
    let plan = rig.engine.preview(&req).await.unwrap();
    assert!(
        plan.songs[0].action.is_stuck(),
        "{:?}",
        plan.songs[0].action
    );
    assert!(plan.songs[0].reason.as_deref().unwrap().contains("Bridge"));
}

#[tokio::test]
async fn a_same_title_file_with_another_number_nobody_confirmed_keeps_the_stop() {
    let rig = rig(Loading::Immediately);
    // Playback says Beta is song 7777; the Songs file called Beta is number 1002 and nobody confirmed it.
    let req = request(
        &rig,
        vec![wanted("1", "Beta", 1, Some(7777), &["Intro", "Verse 3"])],
        worship(),
    );
    let plan = rig.engine.preview(&req).await.unwrap();
    assert_ne!(
        plan.songs[0].action,
        SongAction::Copy,
        "{:?}",
        plan.songs[0]
    );
}
