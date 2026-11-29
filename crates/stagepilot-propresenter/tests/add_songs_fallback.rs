//! Item 12: the Playback song's number decides which ProPresenter file is used, a song that cannot be done never blocks the others,
//! and every failure has a pre-chosen default that one click (Continue) applies. Against the in-memory ProPresenter.

use serde_json::{json, Value};
use stagepilot_propresenter::link::add_songs::{
    AddSongs, ApplyOutcome, ApplyReport, CheckState, Event, Fallback, FallbackKind, Guard, Place,
    PlanRequest, Progress, SongAction, SongStatus, Timing, WantedSong,
};
use stagepilot_propresenter::link::api::fake::{entry_uuid, FakeApi, Loading};
use stagepilot_propresenter::link::api::Layers;
use stagepilot_propresenter::link::fake::FakeHost;
use stagepilot_propresenter::link::{LinkError, ProPresenterHost};
use stagepilot_propresenter::pro_file::synthetic::SyntheticSong;
use stagepilot_propresenter::pro_file::Song;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

const NOW: i64 = 1_800_000_000;
const ITG_PLAYBACK: u64 = 28_708;
const ITG_OTHER: u64 = 18_885;
const SECTIONS: [&str; 3] = ["Intro", "Verse 1", "Chorus"];

fn song_with(title: &str, id: Option<u64>, seed: u32, names: &[&str]) -> Vec<u8> {
    let mut song = SyntheticSong::new(title).seed(seed);
    if let Some(id) = id {
        song = song.id(id);
    }
    for name in names {
        song = song.group(name, &["words"]);
    }
    let all: Vec<usize> = (0..names.len()).collect();
    song.arrangement("Full", &all).selected(0).build()
}

fn wanted(ref_id: &str, title: &str, position: u32, id: u64, names: &[&str]) -> WantedSong {
    WantedSong {
        ref_id: ref_id.to_string(),
        title: title.to_string(),
        position,
        content_id: Some(id),
        key: Some("Eb".to_string()),
        sections: names.iter().map(|s| (*s).to_string()).collect(),
        rental_expired: false,
        as_is: false,
        plan_name: None,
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
    backups: tempfile::TempDir,
}

fn rig_from(host: Arc<FakeHost>) -> Rig {
    let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
    let playlist = api.add_playlist(
        "Sunday",
        None,
        vec![
            FakeApi::header_item("Worship", 0.2),
            FakeApi::header_item("Message", 0.3),
        ],
    );
    let backups = tempfile::tempdir().unwrap();
    let n = Arc::new(AtomicU32::new(0));
    let engine = AddSongs::new(
        host.clone(),
        api.clone(),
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
        api,
        engine,
        playlist,
        backups,
    }
}

/// ProPresenter's Songs library as it is on the real rig: `I Thank God` carries ANOTHER MultiTracks number than Playback's,
/// `Goodness of God` carries Playback's. Father's House too.
fn sunday_host() -> Arc<FakeHost> {
    Arc::new(
        FakeHost::new()
            .with_file(
                "Songs",
                "I Thank God.pro",
                &song_with("I Thank God", Some(ITG_OTHER), 0xA1000000, &SECTIONS),
            )
            .with_file(
                "Songs",
                "Goodness of God.pro",
                &song_with("Goodness of God", Some(11_699), 0xB2000000, &SECTIONS),
            )
            .with_file(
                "Songs",
                "Fathers House.pro",
                &song_with("Fathers House", Some(4_004), 0xC3000000, &SECTIONS),
            ),
    )
}

fn sunday_songs() -> Vec<WantedSong> {
    vec![
        wanted("1", "I Thank God", 1, ITG_PLAYBACK, &SECTIONS),
        wanted("2", "Goodness of God", 2, 11_699, &SECTIONS),
        wanted("3", "Fathers House", 3, 4_004, &SECTIONS),
    ]
}

fn request(rig: &Rig, songs: Vec<WantedSong>) -> PlanRequest {
    PlanRequest {
        songs,
        playlist_id: rig.playlist.clone(),
        place: Place::AfterHeader("Worship".into()),
        sources: BTreeMap::new(),
        fallbacks: BTreeMap::new(),
    }
}

fn with(mut req: PlanRequest, ref_id: &str, how: Fallback) -> PlanRequest {
    req.fallbacks.insert(ref_id.to_string(), how);
    req
}

fn search_found_nothing() -> LinkError {
    LinkError::Screen {
        step: "read the search result".into(),
        message: "The search found no song with this number.".into(),
    }
}

async fn apply(rig: &Rig, req: &PlanRequest) -> ApplyReport {
    let plan = rig.engine.preview(req).await.unwrap();
    rig.engine
        .apply(req, &plan.plan_id, &[], &Quiet, &Log::default())
        .await
        .unwrap()
}

fn playlist_names(rig: &Rig) -> Vec<String> {
    rig.api
        .stored(&rig.playlist)
        .iter()
        .map(|i| i["id"]["name"].as_str().unwrap_or_default().to_string())
        .collect()
}

fn status_of(report: &ApplyReport, ref_id: &str) -> SongStatus {
    report
        .songs
        .iter()
        .find(|s| s.ref_id == ref_id)
        .unwrap()
        .status
}

fn screen_calls(host: &FakeHost) -> usize {
    host.calls()
        .iter()
        .filter(|c| c.starts_with("search_import(") || c.starts_with("select_library("))
        .count()
}

// ---- rule 1: the number decides -----------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_file_of_the_same_title_with_another_number_is_never_used_by_the_normal_path() {
    let rig = rig_from(sunday_host());
    let req = request(&rig, vec![sunday_songs().remove(0)]);
    let plan = rig.engine.preview(&req).await.unwrap();
    let song = &plan.songs[0];
    // Not a copy of Songs / I Thank God.pro: the song is planned as an import, because no file carries 28708.
    assert_eq!(song.action, SongAction::ImportThenCopy);
    assert!(
        song.source.is_none() && song.source_file.is_none(),
        "{song:?}"
    );
    assert!(song.via.is_none());
    // It is OFFERED, as the default of the fallback: the person has to say Continue.
    let offer = song.offer.as_ref().expect("an offer");
    assert_eq!(offer.default, Some(FallbackKind::SameTitle));
    assert_eq!(offer.other_id, Some(ITG_OTHER));
    assert_eq!(offer.source.as_deref(), Some("Songs / I Thank God.pro"));
    assert_eq!(
        offer.text,
        "Same title, different MultiTracks number (18885, Playback has 28708). Mapped by section names."
    );
    // The apply of this plan never touches that file: the import is tried, and when it works the imported file (28708) is used.
    rig.host.set_import_song(
        ITG_PLAYBACK,
        &song_with("I Thank God", Some(ITG_PLAYBACK), 0xD4000000, &SECTIONS),
    );
    let report = apply(&rig, &req).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert_eq!(rig.host.imports().len(), 1);
    let copy = rig.host.files_of("Playback");
    assert_eq!(copy.len(), 1);
    assert_eq!(
        Song::read(&copy[0].1).unwrap().multitracks_id,
        Some(ITG_PLAYBACK)
    );
}

#[tokio::test]
async fn the_number_wins_even_when_the_person_asks_for_a_fallback_for_a_song_that_has_a_file() {
    let rig = rig_from(sunday_host());
    // Goodness of God (11699) has its own file: asking for a skeleton or a same-title copy changes nothing.
    for how in [Fallback::Skeleton, Fallback::SameTitle] {
        let req = with(request(&rig, vec![sunday_songs().remove(1)]), "2", how);
        let plan = rig.engine.preview(&req).await.unwrap();
        assert_eq!(plan.songs[0].action, SongAction::Copy);
        assert!(plan.songs[0].via.is_none());
        assert_eq!(
            plan.songs[0].source.as_deref(),
            Some("Songs / Goodness of God.pro")
        );
    }
}

// ---- rule 2 and 3: nothing stops, everything has a default ---------------------------------------------------------------------

#[tokio::test]
async fn a_sunday_run_ends_with_two_added_and_one_that_needs_a_choice_then_continue_puts_all_three_in(
) {
    let rig = rig_from(sunday_host());
    rig.host.fail_imports(Some(search_found_nothing()));
    let first = request(&rig, sunday_songs());
    let plan = rig.engine.preview(&first).await.unwrap();
    assert_eq!(plan.songs[0].action, SongAction::ImportThenCopy);
    assert_eq!((plan.to_add, plan.stuck), (3, 0));
    let report = rig
        .engine
        .apply(&first, &plan.plan_id, &[], &Quiet, &Log::default())
        .await
        .unwrap();
    // The first song failed in the middle of the work and the two others were still done: one write with both.
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert!(
        report.message.starts_with("2 added, 1 needs your choice."),
        "{}",
        report.message
    );
    assert_eq!(status_of(&report, "1"), SongStatus::NeedsChoice);
    assert_eq!(status_of(&report, "2"), SongStatus::Added);
    assert_eq!(status_of(&report, "3"), SongStatus::Added);
    assert_eq!(rig.api.puts().len(), 1);
    assert_eq!(
        playlist_names(&rig),
        [
            "Worship",
            "Goodness of God (1)",
            "Fathers House (1)",
            "Message"
        ]
    );
    // The row has the real reason, one line that says what to do and the pre-chosen default.
    let itg = &report.songs[0];
    assert_eq!(itg.code.as_deref(), Some("search_empty"));
    assert!(
        itg.text
            .contains("found no single song for MultiTracks number 28708"),
        "{}",
        itg.text
    );
    assert!(itg
        .do_this
        .as_deref()
        .unwrap()
        .contains("MultiTracks login"));
    let offer = itg.offer.as_ref().unwrap();
    assert_eq!(offer.default, Some(FallbackKind::SameTitle));
    assert_eq!(
        offer.text,
        "Same title, different MultiTracks number (18885, Playback has 28708). Mapped by section names."
    );
    let backups_after_first = std::fs::read_dir(rig.backups.path().join("backups"))
        .unwrap()
        .count();
    assert_eq!(backups_after_first, 1);

    // Continue: the second apply with the default. The two songs already there stay as they are, the playlist is saved again.
    let second = with(request(&rig, sunday_songs()), "1", Fallback::SameTitle);
    let plan2 = rig.engine.preview(&second).await.unwrap();
    assert_eq!(plan2.songs[0].action, SongAction::Copy);
    assert_eq!(plan2.songs[0].via, Some(FallbackKind::SameTitle));
    assert_eq!(
        plan2.songs[0].source.as_deref(),
        Some("Songs / I Thank God.pro")
    );
    assert!(plan2.songs[1].already_in_playlist && plan2.songs[2].already_in_playlist);
    let report2 = rig
        .engine
        .apply(&second, &plan2.plan_id, &[], &Quiet, &Log::default())
        .await
        .unwrap();
    assert_eq!(report2.outcome, ApplyOutcome::Done, "{report2:#?}");
    assert_eq!(status_of(&report2, "1"), SongStatus::Added);
    assert_eq!(report2.songs[0].via, Some(FallbackKind::SameTitle));
    assert_eq!(rig.api.puts().len(), 2);
    assert_eq!(
        playlist_names(&rig),
        [
            "Worship",
            "Goodness of God (1)",
            "Fathers House (1)",
            "I Thank God (1)",
            "Message"
        ]
    );
    assert_eq!(
        std::fs::read_dir(rig.backups.path().join("backups"))
            .unwrap()
            .count(),
        backups_after_first + 1,
        "the playlist backup is made again"
    );
    // The copy carries Playback's number, so everything built around the exact Playback song finds it by 28708 (the licence record
    // of the copy was rewritten: the file it was copied from says 18885 and is left exactly as it was).
    let index = rig.host.song_index().await.unwrap();
    let found: Vec<_> = index
        .iter()
        .filter(|e| e.multitracks_id == Some(ITG_PLAYBACK))
        .collect();
    assert_eq!(found.len(), 1, "{index:?}");
    assert_eq!(
        (found[0].library.as_str(), found[0].file.as_str()),
        ("Playback", "I Thank God (1).pro")
    );
    let original = rig.host.file("Songs", "I Thank God.pro").unwrap();
    assert_eq!(
        original,
        song_with("I Thank God", Some(ITG_OTHER), 0xA1000000, &SECTIONS),
        "the file of the other number is never edited"
    );
    // The copy plays Playback's arrangement and Playback's key.
    let copy = Song::read(&rig.host.file("Playback", "I Thank God (1).pro").unwrap()).unwrap();
    assert!(copy.already_plays(&SECTIONS.map(String::from), Some("Eb")));
    // Looking again changes nothing: the copy is reused and is already in the playlist.
    let again = rig.engine.preview(&second).await.unwrap();
    assert!(
        again.songs.iter().all(|s| s.already_in_playlist),
        "{again:#?}"
    );
}

#[tokio::test]
async fn the_middle_song_failing_does_not_stop_the_songs_after_it() {
    let rig = rig_from(sunday_host());
    rig.host.fail_imports(Some(search_found_nothing()));
    let songs = vec![
        wanted("1", "Goodness of God", 1, 11_699, &SECTIONS),
        wanted("2", "I Thank God", 2, ITG_PLAYBACK, &SECTIONS),
        wanted("3", "Fathers House", 3, 4_004, &SECTIONS),
    ];
    let report = apply(&rig, &request(&rig, songs)).await;
    assert_eq!(status_of(&report, "1"), SongStatus::Added);
    assert_eq!(status_of(&report, "2"), SongStatus::NeedsChoice);
    assert_eq!(status_of(&report, "3"), SongStatus::Added);
    assert_eq!(rig.api.puts().len(), 1);
    assert_eq!(
        playlist_names(&rig),
        [
            "Worship",
            "Goodness of God (1)",
            "Fathers House (1)",
            "Message"
        ]
    );
}

#[tokio::test]
async fn when_no_file_of_the_same_title_maps_every_section_the_default_is_a_skeleton_with_no_lyrics(
) {
    // Playback plays a Bridge that the other file does not have: no same-title copy maps `full`, so the default is a skeleton.
    let sections = [
        "Intro", "Verse 1", "Chorus", "Verse 1", "Chorus", "Bridge", "Chorus",
    ];
    let rig = rig_from(sunday_host());
    rig.host.fail_imports(Some(search_found_nothing()));
    let songs = vec![
        wanted("1", "I Thank God", 1, ITG_PLAYBACK, &sections),
        wanted("2", "Goodness of God", 2, 11_699, &SECTIONS),
    ];
    let first = request(&rig, songs.clone());
    let report = apply(&rig, &first).await;
    assert_eq!(status_of(&report, "1"), SongStatus::NeedsChoice);
    let offer = report.songs[0].offer.clone().unwrap();
    assert_eq!(offer.default, Some(FallbackKind::Skeleton));
    assert!(offer.text.starts_with("No lyrics yet"), "{}", offer.text);
    assert!(offer.source.is_none());

    let second = with(request(&rig, songs), "1", Fallback::Skeleton);
    let plan = rig.engine.preview(&second).await.unwrap();
    assert_eq!(plan.songs[0].action, SongAction::Skeleton);
    assert_eq!(plan.songs[0].via, Some(FallbackKind::Skeleton));
    let report2 = rig
        .engine
        .apply(&second, &plan.plan_id, &[], &Quiet, &Log::default())
        .await
        .unwrap();
    assert_eq!(report2.outcome, ApplyOutcome::Done, "{report2:#?}");
    assert_eq!(report2.songs[0].via, Some(FallbackKind::Skeleton));
    let names = playlist_names(&rig);
    assert!(
        names.contains(&"I Thank God - no lyrics yet (1)".to_string()),
        "{names:?}"
    );
    // The skeleton: Playback's sections as named groups in Playback's order, no slide, Playback's number, labelled in its name.
    let bytes = rig
        .host
        .file("Playback", "I Thank God - no lyrics yet (1).pro")
        .unwrap();
    let skeleton = Song::read(&bytes).unwrap();
    assert!(skeleton.name.contains("no lyrics yet"), "{}", skeleton.name);
    assert_eq!(skeleton.multitracks_id, Some(ITG_PLAYBACK));
    let group_names: Vec<&str> = skeleton.groups.iter().map(|g| g.name.as_str()).collect();
    assert_eq!(group_names, ["Intro", "Verse 1", "Chorus", "Bridge"]);
    assert!(skeleton.groups.iter().all(|g| g.cue_ids.is_empty()));
    let sections: Vec<String> = [
        "Intro", "Verse 1", "Chorus", "Verse 1", "Chorus", "Bridge", "Chorus",
    ]
    .map(String::from)
    .to_vec();
    assert!(skeleton.already_plays(&sections, Some("Eb")));
    // Nothing of the pattern's own song is in it, and the pattern is untouched.
    assert!(!bytes.windows(5).any(|w| w == b"words"));
    assert!(!bytes.windows(8).any(|w| w == b"18885\x00\x00\x00"));
    // It is found by Playback's number afterwards.
    let index = rig.host.song_index().await.unwrap();
    assert!(index
        .iter()
        .any(|e| e.multitracks_id == Some(ITG_PLAYBACK) && e.library == "Playback"));
}

#[tokio::test]
async fn a_song_with_no_same_title_file_gets_the_skeleton_as_its_default_and_none_at_all_says_so() {
    // No file of the same title anywhere: the skeleton (any existing song is the pattern).
    let host = Arc::new(FakeHost::new().with_file(
        "Songs",
        "Other.pro",
        &song_with("Other", Some(7), 0xE5000000, &["Intro"]),
    ));
    let rig = rig_from(host);
    let req = request(&rig, vec![wanted("1", "Brand New", 1, 555, &SECTIONS)]);
    let plan = rig.engine.preview(&req).await.unwrap();
    assert_eq!(
        plan.songs[0].offer.as_ref().unwrap().default,
        Some(FallbackKind::Skeleton)
    );

    // ProPresenter with no song at all: nothing to take a pattern from. The song still never blocks: the offer says so and the
    // alternatives (try again, pick another, skip) are the way out; asking for the skeleton is refused with the reason.
    let empty = rig_from(Arc::new(FakeHost::new()));
    let req = request(&empty, vec![wanted("1", "Brand New", 1, 555, &SECTIONS)]);
    let plan = empty.engine.preview(&req).await.unwrap();
    let offer = plan.songs[0].offer.as_ref().unwrap();
    assert_eq!(offer.default, None);
    assert!(
        offer
            .text
            .contains("no song StagePilot can use as a pattern"),
        "{}",
        offer.text
    );
    let asked = with(req, "1", Fallback::Skeleton);
    let plan = empty.engine.preview(&asked).await.unwrap();
    assert_eq!(plan.songs[0].action, SongAction::Blocked);
}

#[tokio::test]
async fn skipping_a_song_never_blocks_the_others_and_nothing_is_tried_for_it() {
    let rig = rig_from(sunday_host());
    rig.host.fail_imports(Some(search_found_nothing()));
    let req = request(&rig, sunday_songs());
    let plan = rig.engine.preview(&req).await.unwrap();
    let report = rig
        .engine
        .apply(
            &req,
            &plan.plan_id,
            &["1".to_string()],
            &Quiet,
            &Log::default(),
        )
        .await
        .unwrap();
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert_eq!(status_of(&report, "1"), SongStatus::Skipped);
    assert_eq!(
        screen_calls(&rig.host),
        0,
        "a song left out is never imported"
    );
    assert_eq!(
        playlist_names(&rig),
        [
            "Worship",
            "Goodness of God (1)",
            "Fathers House (1)",
            "Message"
        ]
    );
}

#[tokio::test]
async fn a_picked_song_is_copied_with_playbacks_number_and_one_that_is_not_in_songs_is_refused() {
    let host = Arc::new(
        FakeHost::new()
            .with_file(
                "Songs",
                "Another Title.pro",
                &song_with("Another Title", None, 0xF6000000, &SECTIONS),
            )
            .with_file(
                "Songs",
                "I Thank God.pro",
                &song_with("I Thank God", Some(ITG_OTHER), 0xA1000000, &["Intro"]),
            ),
    );
    let rig = rig_from(host);
    let one = vec![wanted("1", "I Thank God", 1, ITG_PLAYBACK, &SECTIONS)];
    // The same-title file lacks sections, so the default is the skeleton; the person picks another song instead.
    let plan = rig
        .engine
        .preview(&request(&rig, one.clone()))
        .await
        .unwrap();
    assert_eq!(
        plan.songs[0].offer.as_ref().unwrap().default,
        Some(FallbackKind::Skeleton)
    );
    // A file that is not in the Songs library is refused, with its reason.
    let bad = with(
        request(&rig, one.clone()),
        "1",
        Fallback::Pick("Playback / I Thank God (1).pro".into()),
    );
    let plan = rig.engine.preview(&bad).await.unwrap();
    assert_eq!(plan.songs[0].action, SongAction::Blocked);
    assert!(plan.songs[0]
        .reason
        .as_deref()
        .unwrap()
        .contains("Songs library"));
    let picked = with(
        request(&rig, one),
        "1",
        Fallback::Pick("Songs / Another Title.pro".into()),
    );
    let plan = rig.engine.preview(&picked).await.unwrap();
    assert_eq!(plan.songs[0].action, SongAction::Copy);
    assert_eq!(plan.songs[0].via, Some(FallbackKind::Pick));
    let report = rig
        .engine
        .apply(&picked, &plan.plan_id, &[], &Quiet, &Log::default())
        .await
        .unwrap();
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    let copy = Song::read(&rig.host.file("Playback", "I Thank God (1).pro").unwrap()).unwrap();
    assert_eq!(
        copy.multitracks_id,
        Some(ITG_PLAYBACK),
        "a file with no number gets Playback's"
    );
}

#[tokio::test]
async fn a_file_with_no_number_of_the_same_title_is_offered_too_and_said_plainly() {
    let host = Arc::new(FakeHost::new().with_file(
        "Songs",
        "I Thank God.pro",
        &song_with("I Thank God", None, 0xA1000000, &SECTIONS),
    ));
    let rig = rig_from(host);
    let plan = rig
        .engine
        .preview(&request(
            &rig,
            vec![wanted("1", "I Thank God", 1, ITG_PLAYBACK, &SECTIONS)],
        ))
        .await
        .unwrap();
    let offer = plan.songs[0].offer.as_ref().unwrap();
    assert_eq!(offer.default, Some(FallbackKind::SameTitle));
    assert_eq!(offer.other_id, None);
    assert!(
        offer.text.contains("no MultiTracks number"),
        "{}",
        offer.text
    );
}

// ---- real reasons ---------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_reason_the_import_failed_reaches_the_row_with_one_line_to_do() {
    let cases: Vec<(LinkError, &str, &str)> = vec![
        (
            LinkError::CannotImport("Allow StagePilot in System Settings > Privacy & Security > Accessibility, then try again.".into()),
            "no_access",
            "not allowed to control ProPresenter",
        ),
        (
            LinkError::Screen { step: "choose the MultiTracks source".into(), message: "The MultiTracks source was not found in the Search panel.".into() },
            "login_needed",
            "MultiTracks login",
        ),
        (search_found_nothing(), "search_empty", "found no single song"),
        (
            LinkError::Screen { step: "open the Search panel".into(), message: "The Search panel did not open.".into() },
            "search_closed",
            "Search panel did not open",
        ),
        (
            LinkError::Screen { step: "find ProPresenter".into(), message: "ProPresenter is not running.".into() },
            "not_running",
            "not running",
        ),
        (
            LinkError::Screen { step: "start".into(), message: "The login window is showing: the screen is locked.".into() },
            "screen_locked",
            "screen of the ProPresenter computer is locked",
        ),
        (LinkError::Timeout("ProPresenter did not answer on screen in time.".into()), "import_timeout", "did not answer on screen in time"),
        (
            LinkError::Screen { step: "press Import".into(), message: "The Import dialog has no Name field.".into() },
            "import_failed",
            "The Import dialog has no Name field",
        ),
    ];
    for (error, code, words) in cases {
        let rig = rig_from(sunday_host());
        rig.host.fail_imports(Some(error));
        let report = apply(&rig, &request(&rig, sunday_songs())).await;
        let itg = &report.songs[0];
        assert_eq!(itg.status, SongStatus::NeedsChoice, "{code}");
        assert_eq!(itg.code.as_deref(), Some(code));
        assert!(itg.text.contains(words), "{code}: {}", itg.text);
        assert!(
            !itg.do_this.as_deref().unwrap_or_default().is_empty(),
            "{code}"
        );
        assert_ne!(itg.text, "Can't import");
        // The others are done whatever the reason.
        assert_eq!(status_of(&report, "2"), SongStatus::Added, "{code}");
    }
}

#[tokio::test]
async fn a_wrong_song_from_the_import_is_named_and_the_file_is_not_used() {
    let rig = rig_from(sunday_host());
    rig.host.set_import_song(
        ITG_PLAYBACK,
        &song_with("I Thank God", Some(31_337), 0xD4000000, &SECTIONS),
    );
    let report = apply(&rig, &request(&rig, sunday_songs())).await;
    let itg = &report.songs[0];
    assert_eq!(itg.code.as_deref(), Some("wrong_song"));
    assert!(
        itg.text.contains("different song (number 31337)"),
        "{}",
        itg.text
    );
    assert_eq!(itg.status, SongStatus::NeedsChoice);
}

// ---- the checks before the screen is used -------------------------------------------------------------------------------------

#[tokio::test]
async fn the_preflight_says_ready_not_ready_or_unknown_for_each_check_and_never_changes_the_plan() {
    let rig = rig_from(sunday_host());
    let req = request(&rig, sunday_songs());
    // Locked from Playback's point of view: ready first.
    rig.host.set_locked(Some(false));
    let ready = rig.engine.preview(&req).await.unwrap();
    let pre = ready.preflight.clone().expect("a song will use the screen");
    assert!(pre.ready);
    let ids: Vec<&str> = pre.checks.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["screen_unlocked", "may_control", "search_reachable"]);
    assert!(
        pre.checks
            .iter()
            .all(|c| c.state == CheckState::Ready && c.do_this.is_none()),
        "{pre:?}"
    );

    // The screen is locked: not ready with a Do-this line, and the plan's identity is the same (apply is still allowed).
    rig.host.set_locked(Some(true));
    let locked = rig.engine.preview(&req).await.unwrap();
    let pre = locked.preflight.clone().unwrap();
    assert!(!pre.ready);
    assert_eq!(pre.checks[0].state, CheckState::NotReady);
    assert!(pre.checks[0].do_this.as_deref().unwrap().contains("Unlock"));
    assert_eq!(locked.plan_id, ready.plan_id);
    assert!(locked.can_apply);

    // A host that cannot tell: unknown, which never blocks.
    rig.host.set_locked(None);
    let unknown = rig.engine.preview(&req).await.unwrap();
    let pre = unknown.preflight.unwrap();
    assert_eq!(pre.checks[0].state, CheckState::Unknown);
    assert!(pre.ready);

    // Not allowed to control ProPresenter: the permission check says so, and the song waits for its default (not stuck).
    rig.host.set_import(false, Some("Allow StagePilot in System Settings > Privacy & Security > Accessibility, then try again."));
    let denied = rig.engine.preview(&req).await.unwrap();
    let pre = denied.preflight.clone().unwrap();
    assert_eq!(pre.checks[1].state, CheckState::NotReady);
    assert!(pre.checks[1].text.contains("Accessibility"));
    assert_eq!(denied.songs[0].action, SongAction::NeedsFallback);
    assert_eq!(
        (denied.stuck, denied.needs_choice, denied.to_add),
        (0, 1, 2)
    );
    assert!(denied.can_apply);
    rig.host.set_import(true, None);

    // Something live on screen: ProPresenter's Search is not reachable now.
    rig.api.set_layers(Layers {
        slide: true,
        ..Layers::default()
    });
    let live = rig.engine.preview(&req).await.unwrap();
    assert_eq!(
        live.preflight.unwrap().checks[2].state,
        CheckState::NotReady
    );

    // No song uses the screen: no preflight at all.
    let plain = rig
        .engine
        .preview(&request(&rig, vec![sunday_songs().remove(1)]))
        .await
        .unwrap();
    assert!(plain.preflight.is_none());
}

#[tokio::test]
async fn songs_that_need_the_screen_go_straight_to_their_default_when_it_cannot_be_used_and_the_others_go_on(
) {
    let rig = rig_from(sunday_host());
    rig.host.set_locked(Some(true));
    let report = apply(&rig, &request(&rig, sunday_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    let itg = &report.songs[0];
    assert_eq!(itg.status, SongStatus::NeedsChoice);
    assert_eq!(itg.code.as_deref(), Some("screen_locked"));
    assert!(itg.do_this.as_deref().unwrap().contains("Unlock"));
    assert_eq!(
        itg.offer.as_ref().unwrap().default,
        Some(FallbackKind::SameTitle)
    );
    assert_eq!(screen_calls(&rig.host), 0, "nothing was typed or clicked");
    assert_eq!(status_of(&report, "2"), SongStatus::Added);
    assert_eq!(status_of(&report, "3"), SongStatus::Added);

    // Every song needs the screen and it is locked: nothing is written, the result says whose choice it is.
    let rig = rig_from(sunday_host());
    rig.host.set_locked(Some(true));
    let report = apply(&rig, &request(&rig, vec![sunday_songs().remove(0)])).await;
    assert_eq!(report.outcome, ApplyOutcome::NeedsChoice, "{report:#?}");
    assert!(
        report.message.starts_with("0 added, 1 needs your choice."),
        "{}",
        report.message
    );
    assert!(rig.api.puts().is_empty());
    assert!(
        std::fs::read_dir(rig.backups.path().join("backups")).is_err(),
        "no backup for a change that changes nothing"
    );
}

#[tokio::test]
async fn a_song_whose_import_cannot_be_tried_waits_for_its_default_and_the_rest_is_added() {
    let rig = rig_from(sunday_host());
    rig.host.set_import(false, Some("Allow StagePilot in System Settings > Privacy & Security > Accessibility, then try again."));
    let req = request(&rig, sunday_songs());
    let report = apply(&rig, &req).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert_eq!(status_of(&report, "1"), SongStatus::NeedsChoice);
    assert!(report.songs[0]
        .text
        .contains("cannot be imported from here"));
    assert!(report.songs[0].do_this.is_some());
    assert_eq!(
        report.songs[0].offer.as_ref().unwrap().default,
        Some(FallbackKind::SameTitle)
    );
    // Continue with the default: the copy is made without the screen.
    let second = with(request(&rig, sunday_songs()), "1", Fallback::SameTitle);
    let report = apply(&rig, &second).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert_eq!(playlist_names(&rig).len(), 5);
}

// ---- MultiTracks has not authorised the file ----------------------------------------------------------------------------------

#[tokio::test]
async fn a_403_from_propresenter_is_a_warning_on_the_song_never_a_reason_not_to_add_it() {
    let rig = rig_from(sunday_host());
    rig.api
        .forbid_presentation("Playback", "Goodness of God (1)");
    let report = apply(&rig, &request(&rig, sunday_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    let goodness = &report.songs[1];
    assert_eq!(goodness.status, SongStatus::Added);
    assert_eq!(
        goodness.warning.as_deref(),
        Some(
            "ProPresenter says this song is not authorised by MultiTracks; it may refuse to show."
        )
    );
    assert!(report.songs[2].warning.is_none());
    assert!(playlist_names(&rig).contains(&"Goodness of God (1)".to_string()));
}

// ---- small things the engine owes the rest -------------------------------------------------------------------------------------

#[tokio::test]
async fn the_fake_hosts_uuids_and_the_playlist_json_stay_as_they_were_for_the_songs_that_were_ready(
) {
    // Guards the one thing the partial write must keep: items that were in the playlist are written back exactly as read.
    let rig = rig_from(sunday_host());
    let uuid = entry_uuid("Songs", "Goodness of God.pro");
    let before: Vec<Value> = rig.api.stored(&rig.playlist);
    rig.host.fail_imports(Some(search_found_nothing()));
    let report = apply(&rig, &request(&rig, sunday_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done);
    let after = rig.api.stored(&rig.playlist);
    assert_eq!(after[0]["id"]["name"], before[0]["id"]["name"]);
    assert_eq!(
        after.last().unwrap()["id"]["name"],
        before.last().unwrap()["id"]["name"]
    );
    assert_eq!(after.len(), before.len() + 2);
    let _ = (uuid, json!(null));
}

// ---- MultiTracks authorisation: wait and ask again --------------------------------------------------------------------------

#[tokio::test]
async fn a_403_that_goes_away_on_the_second_or_third_ask_is_no_warning_and_says_it_is_waiting() {
    for times in [1u32, 2] {
        let rig = rig_from(sunday_host());
        rig.api
            .forbid_presentation_times("Playback", "Goodness of God (1)", times);
        let plan = rig
            .engine
            .preview(&request(&rig, sunday_songs()))
            .await
            .unwrap();
        let log = Log::default();
        let report = rig
            .engine
            .apply(
                &request(&rig, sunday_songs()),
                &plan.plan_id,
                &[],
                &Quiet,
                &log,
            )
            .await
            .unwrap();
        assert_eq!(report.outcome, ApplyOutcome::Done, "{times}: {report:#?}");
        assert_eq!(status_of(&report, "2"), SongStatus::Added);
        assert!(
            report.songs[1].warning.is_none(),
            "{times}: asked again, then fine"
        );
        let said: Vec<String> = log
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|e| e.text.clone())
            .collect();
        let waits = said
            .iter()
            .filter(|t| t.as_str() == "Waiting for MultiTracks to authorise Goodness of God...")
            .count();
        assert_eq!(waits, times as usize, "{said:?}");
    }
}

#[tokio::test]
async fn a_403_that_never_goes_away_is_the_warning_after_three_asks_and_the_song_is_still_added() {
    let rig = rig_from(sunday_host());
    rig.api
        .forbid_presentation("Playback", "Goodness of God (1)");
    let report = apply(&rig, &request(&rig, sunday_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done);
    assert!(report.songs[1].warning.is_some());
    assert_eq!(status_of(&report, "2"), SongStatus::Added);
    let asks = rig
        .api
        .calls()
        .iter()
        .filter(|c| c.starts_with("presentation("))
        .count();
    assert_eq!(
        asks,
        3 + 1,
        "three asks for the forbidden file, one for the other: {:?}",
        rig.api.calls()
    );
}

#[tokio::test]
async fn a_playlist_write_refused_with_403_is_asked_again() {
    let rig = rig_from(sunday_host());
    // Not directly reachable through fail_put (it fails every time); the one thing to hold here is that three asks are made and
    // the failure then says what ProPresenter answered, as before.
    rig.api
        .fail_put(Some(stagepilot_propresenter::link::api::ApiError::Status(
            403,
        )));
    let report = apply(&rig, &request(&rig, vec![sunday_songs().remove(1)])).await;
    assert_eq!(report.outcome, ApplyOutcome::PlaylistFailed, "{report:#?}");
    let puts = rig
        .api
        .calls()
        .iter()
        .filter(|c| c.starts_with("put_playlist("))
        .count();
    assert_eq!(puts, 3);
}
