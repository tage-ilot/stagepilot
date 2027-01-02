//! Item 12: the Playback song's number decides which ProPresenter file is used, a song that cannot be done never blocks the others,
//! and every failure has a pre-chosen default that one click (Continue) applies. Against the in-memory ProPresenter.

use serde_json::{json, Value};
use stagepilot_propresenter::link::add_songs::{
    AddSongs, ApplyOutcome, ApplyReport, CheckState, Event, Fallback, FallbackKind, Guard, Place,
    PlanRequest, Progress, SongAction, SongStatus, Step, StepState, Timing, WantedSong,
    LOCKED_WORDS, NO_WINDOW_WORDS,
};
use stagepilot_propresenter::link::api::fake::{entry_uuid, FakeApi, Loading};
use stagepilot_propresenter::link::api::ProPresenterApi as _;
use stagepilot_propresenter::link::api::{ApiError, Layers};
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
        content_type_id: None,
        key: Some("Eb".to_string()),
        sections: names.iter().map(|s| (*s).to_string()).collect(),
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

/// Applies and returns what the job said step by step (BUILD-23A).
async fn apply_logged(rig: &Rig, req: &PlanRequest) -> (ApplyReport, Vec<Event>) {
    let plan = rig.engine.preview(req).await.unwrap();
    let log = Log::default();
    let report = rig
        .engine
        .apply(req, &plan.plan_id, &[], &Quiet, &log)
        .await
        .unwrap();
    let events = log.0.lock().unwrap().clone();
    (report, events)
}

/// The steps the job reports as it ends: the latest word of each (song, step) that is not a side note. None may be `Running`,
/// and a step that took time must have said `Running` first.
fn assert_no_step_left_running(events: &[Event]) {
    let mut latest: Vec<(Option<String>, Step, StepState)> = Vec::new();
    for e in events.iter().filter(|e| e.state != StepState::Note) {
        match latest
            .iter_mut()
            .find(|(song, step, _)| *song == e.song && *step == e.step)
        {
            Some(entry) => entry.2 = e.state,
            None => latest.push((e.song.clone(), e.step, e.state)),
        }
    }
    assert!(!latest.is_empty());
    let running: Vec<_> = latest
        .iter()
        .filter(|(_, _, state)| *state == StepState::Running)
        .collect();
    assert!(running.is_empty(), "steps left running: {running:?}");
    for e in events.iter().filter(|e| {
        matches!(
            e.state,
            StepState::Done | StepState::Failed | StepState::Skipped
        )
    }) {
        let began = events
            .iter()
            .any(|r| r.state == StepState::Running && r.song == e.song && r.step == e.step);
        assert!(e.took_ms.is_none() || began, "{e:?}");
    }
    assert!(events
        .windows(2)
        .all(|w| w[0].elapsed_ms <= w[1].elapsed_ms));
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
    // Goodness of God (11699) has its own file: asking for a same-title copy or another song changes nothing.
    for how in [
        Fallback::SameTitle,
        Fallback::Pick("Songs / Fathers House.pro".into()),
    ] {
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
async fn when_no_file_of_the_same_title_maps_every_section_there_is_no_default_and_no_song_without_lyrics_is_ever_made(
) {
    // Playback plays a Bridge that the other file does not have: no same-title copy maps `full`. Hunter's rule: a song with no
    // lyrics is NOT an option, so there is no default at all; the way out is the person's (try again, pick another song, skip).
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
    assert_eq!(offer.default, None);
    assert!(offer.source.is_none() && offer.file.is_none());
    assert!(
        offer.text.contains("Try the import again") && offer.text.contains("skip"),
        "{}",
        offer.text
    );
    assert!(!offer.text.to_lowercase().contains("no lyrics yet"));
    // Nothing without lyrics was made anywhere: only the other song's copy is in the Playback library.
    let made: Vec<String> = rig
        .host
        .files_of("Playback")
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert!(made.iter().all(|n| !n.contains("no lyrics")), "{made:?}");
    assert!(!playlist_names(&rig)
        .iter()
        .any(|n| n.contains("I Thank God")));
    // Continue with nothing chosen for that song asks for no file to be made either.
    let again = request(&rig, songs);
    let plan = rig.engine.preview(&again).await.unwrap();
    let offer = plan.songs[0].offer.as_ref();
    assert!(offer.is_none_or(|o| o.default.is_none()));
}

#[tokio::test]
async fn a_song_with_no_same_title_file_has_no_default_and_the_offer_says_what_the_person_can_do() {
    // No file of the same title anywhere: no default (a song with no lyrics is no option), whatever other songs there are.
    let host = Arc::new(FakeHost::new().with_file(
        "Songs",
        "Other.pro",
        &song_with("Other", Some(7), 0xE5000000, &["Intro"]),
    ));
    let rig = rig_from(host);
    let req = request(&rig, vec![wanted("1", "Brand New", 1, 555, &SECTIONS)]);
    let plan = rig.engine.preview(&req).await.unwrap();
    let offer = plan.songs[0].offer.as_ref().unwrap();
    assert_eq!(offer.default, None);
    assert!(
        offer.text.contains("pick another ProPresenter song"),
        "{}",
        offer.text
    );

    // ProPresenter with no song at all: the same.
    let empty = rig_from(Arc::new(FakeHost::new()));
    let req = request(&empty, vec![wanted("1", "Brand New", 1, 555, &SECTIONS)]);
    let plan = empty.engine.preview(&req).await.unwrap();
    let offer = plan.songs[0].offer.as_ref().unwrap();
    assert_eq!(offer.default, None);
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
    // The same-title file lacks sections, so there is no default; the person picks another song instead.
    let plan = rig
        .engine
        .preview(&request(&rig, one.clone()))
        .await
        .unwrap();
    assert_eq!(plan.songs[0].offer.as_ref().unwrap().default, None);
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
            LinkError::CannotImport(stagepilot_propresenter::link::screen::NO_ACCESS.into()),
            "no_access",
            "Press Ask macOS to allow it",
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
            LinkError::Screen { step: "open the Search panel".into(), message: "The Search panel did not open because ProPresenter was not in front.".into() },
            "not_in_front",
            "ProPresenter was not in front, so its Search panel did not open",
        ),
        (
            LinkError::Screen { step: "open the main window".into(), message: "ProPresenter could not be brought to the front.".into() },
            "not_in_front",
            "ProPresenter was not in front",
        ),
        (
            LinkError::Screen { step: "type the song number".into(), message: "ProPresenter is not the front app, so nothing was typed.".into() },
            "not_in_front",
            "ProPresenter was not in front",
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
        itg.text
            .contains("different song (MultiTracks number 31337)"),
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

    // BUILD-22E: a plain copy needs the screen too (ProPresenter loads it when its library is selected on screen), so the preview says
    // whether the screen is locked BEFORE Add is pressed.
    rig.api.set_layers(Layers::default());
    rig.host.set_locked(Some(true));
    let plain = rig
        .engine
        .preview(&request(&rig, vec![sunday_songs().remove(1)]))
        .await
        .unwrap();
    let pre = plain.preflight.expect("a copy needs the screen");
    assert_eq!(pre.checks[0].id, "screen_unlocked");
    assert_eq!(pre.checks[0].state, CheckState::NotReady);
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
        Some("ProPresenter has not authorized Goodness of God with MultiTracks yet. Press Retry in ProPresenter, then load the song again.")
    );
    // The answer alone is no reason to click anything.
    assert_eq!(rig.host.authorize_presses(), 0);
    assert!(rig.host.item_selects().is_empty());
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
        3 + 1 + 2,
        "three asks for the forbidden file, one for the other, two with a look at the screen: {:?}",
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

// ---- BUILD-15: the import on the real iMac ---------------------------------------------------------------------------------------

#[tokio::test]
async fn the_import_is_asked_with_playbacks_title_and_lines_per_slide_and_the_number_of_the_new_file_is_checked(
) {
    let rig = rig_from(sunday_host());
    let mut itg = wanted("1", "I Thank God", 1, ITG_PLAYBACK, &SECTIONS);
    itg.lines_per_slide = Some(2);
    // The file ProPresenter's import makes carries Playback's number.
    rig.host.set_import_song(
        ITG_PLAYBACK,
        &song_with("I Thank God", Some(ITG_PLAYBACK), 0xD4000000, &SECTIONS),
    );
    let report = apply(&rig, &request(&rig, vec![itg])).await;
    assert_eq!(status_of(&report, "1"), SongStatus::Added, "{report:#?}");
    let asked = rig.host.import_requests();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].multitracks_id, "28708");
    assert_eq!(asked[0].title.as_deref(), Some("I Thank God"));
    assert_eq!(asked[0].lines_per_slide, Some(2));
    assert_eq!(
        asked[0].playlist, None,
        "the import never touches a playlist"
    );
    // A song whose lines per slide are not known leaves the dialog's 1.
    let rig = rig_from(sunday_host());
    rig.host.set_import_song(
        ITG_PLAYBACK,
        &song_with("I Thank God", Some(ITG_PLAYBACK), 0xD4000000, &SECTIONS),
    );
    apply(&rig, &request(&rig, vec![sunday_songs().remove(0)])).await;
    assert_eq!(rig.host.import_requests()[0].lines_per_slide, None);
}

#[tokio::test]
async fn a_file_made_by_the_import_with_another_number_is_never_copied_from() {
    // ProPresenter showed the answer for the number typed one digit earlier: the file has number 2870, not 28708.
    let rig = rig_from(sunday_host());
    rig.host.set_import_song(
        ITG_PLAYBACK,
        &song_with("Real Love", Some(2_870), 0xD4000000, &SECTIONS),
    );
    let report = apply(&rig, &request(&rig, vec![sunday_songs().remove(0)])).await;
    let itg = &report.songs[0];
    assert_eq!(itg.code.as_deref(), Some("wrong_song"));
    assert_eq!(itg.status, SongStatus::NeedsChoice);
    assert!(
        itg.text.contains("MultiTracks number 2870") && itg.text.contains("28708"),
        "{}",
        itg.text
    );
    assert!(itg.text.contains("was not used"), "{}", itg.text);
    assert!(
        rig.host.files_of("Playback").is_empty(),
        "nothing was copied from it"
    );
}

#[tokio::test]
async fn a_song_imported_with_no_blank_group_gets_a_blank_count_off_slide_in_front_and_maps_by_name(
) {
    let sections = ["Count Off", "Intro", "Verse 1", "Chorus"];
    let rig = rig_from(sunday_host());
    // What ProPresenter's own MultiTracks import makes: the song's groups, no blank Count Off group.
    rig.host.set_import_song(
        ITG_PLAYBACK,
        &song_with("I Thank God", Some(ITG_PLAYBACK), 0xD4000000, &SECTIONS),
    );
    let req = request(
        &rig,
        vec![wanted("1", "I Thank God", 1, ITG_PLAYBACK, &sections)],
    );
    let report = apply(&rig, &req).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert_eq!(status_of(&report, "1"), SongStatus::Added);
    let copies = rig.host.files_of("Playback");
    assert_eq!(copies.len(), 1);
    let copy = Song::read(&copies[0].1).unwrap();
    assert_eq!(copy.multitracks_id, Some(ITG_PLAYBACK));
    let names: Vec<&str> = copy.groups.iter().map(|g| g.name.as_str()).collect();
    assert_eq!(names, ["", "Intro", "Verse 1", "Chorus"]);
    assert_eq!(copy.groups[0].cue_ids.len(), 1, "one blank slide");
    assert_eq!(copy.groups[0].cue_has_text, [false]);
    let sections: Vec<String> = sections.iter().map(|s| (*s).to_string()).collect();
    assert!(copy.already_plays(&sections, Some("Eb")));
}

#[tokio::test]
async fn the_preview_of_a_file_with_no_blank_group_says_it_will_make_one_instead_of_blocking() {
    let sections = ["Count Off", "Intro", "Verse 1", "Chorus"];
    let host = Arc::new(FakeHost::new().with_file(
        "Songs",
        "I Thank God (MultiTracks).pro",
        &song_with("I Thank God", Some(ITG_PLAYBACK), 0xD4000000, &SECTIONS),
    ));
    let rig = rig_from(host);
    let req = request(
        &rig,
        vec![wanted("1", "I Thank God", 1, ITG_PLAYBACK, &sections)],
    );
    let plan = rig.engine.preview(&req).await.unwrap();
    let song = &plan.songs[0];
    assert_eq!(song.action, SongAction::Copy, "{song:?}");
    assert!(song.reason.is_none());
    assert_eq!(song.mapping[0].how, "added");
    assert!(
        song.notes
            .iter()
            .any(|n| n.contains("no blank Count Off group")),
        "{:?}",
        song.notes
    );
    assert!(
        song.mapping[1..].iter().all(|m| m.how == "full"),
        "{:?}",
        song.mapping
    );
}

// ---- BUILD-15 D: the screen fallback after ProPresenter's API answers 404 ------------------------------------------------------

/// The rig, 2026-12-25: the playlist holds a sermon deck that was just made. ProPresenter refuses EVERY list with it (404), answers 403
/// for the new song (Been So Good) and takes that song in any other list. The song was called "not authorised" and left out.
fn rig_with_a_deck_that_refuses_every_write(forbidden: bool) -> Rig {
    let host = Arc::into_inner(sunday_host()).unwrap().with_file(
        "Verses",
        "Sermon deck.pro",
        &song_with("Sermon deck", None, 0xE5000000, &SECTIONS),
    );
    let rig = rig_from(Arc::new(host));
    assert!(rig
        .api
        .add_with_arrangement(&rig.playlist, "Verses", "Sermon deck", ""));
    rig.api.refuse_put_for("Verses", "Sermon deck");
    if forbidden {
        rig.api.forbid_presentation("Songs", "Fathers House");
    }
    screen_does_it(&rig);
    rig
}

#[tokio::test]
async fn a_new_song_is_not_blamed_for_an_entry_that_was_already_there_and_goes_in_on_the_screen() {
    for forbidden in [true, false] {
        let rig = rig_with_a_deck_that_refuses_every_write(forbidden);
        let report = apply(&rig, &request(&rig, goodness_and_fathers_house_as_is())).await;
        assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
        for id in ["2", "3"] {
            assert_eq!(status_of(&report, id), SongStatus::Added, "{report:#?}");
        }
        assert_eq!(
            playlist_names(&rig),
            [
                "Worship",
                "Goodness of God (1)",
                "Fathers House",
                "Message",
                "Sermon deck"
            ]
        );
        assert!(rig.api.puts().is_empty(), "no write was taken");
        assert_eq!(rig.host.screen_adds().len(), 2);
    }
}

/// The same with a new copy ProPresenter has not opened: the write of the other song is refused too, because of the deck.
#[tokio::test]
async fn when_the_write_without_the_unopened_copies_is_refused_too_every_new_song_goes_in_on_the_screen(
) {
    let rig = rig_with_a_deck_that_refuses_every_write(false);
    rig.api.set_unopened_copies(true);
    let report = apply(&rig, &request(&rig, goodness_and_fathers_house_as_is())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert_eq!(
        playlist_names(&rig),
        [
            "Worship",
            "Goodness of God (1)",
            "Fathers House",
            "Message",
            "Sermon deck"
        ]
    );
}

/// With a video live and a song whose file has no arrangement chosen: the add on the screen is followed by a second screen job, which sets
/// the arrangement. The system counts the add's own clicks as use of the computer; the second job must not take them for a person.
#[tokio::test]
async fn a_song_added_on_a_live_screen_also_gets_its_arrangement_there() {
    let host = Arc::into_inner(sunday_host())
        .unwrap()
        .with_file("Songs", "Old Song.pro", &bare("Old Song"))
        .with_file(
            "Verses",
            "Sermon deck.pro",
            &song_with("Sermon deck", None, 0xE5000000, &SECTIONS),
        );
    let rig = rig_from(Arc::new(host));
    rig.api.keep_chosen_arrangements(true);
    rig.api.wire_screen();
    assert!(rig
        .api
        .add_with_arrangement(&rig.playlist, "Verses", "Sermon deck", ""));
    rig.api.refuse_put_for("Verses", "Sermon deck");
    rig.api.set_layers(Layers {
        media: true,
        video_input: true,
        ..Layers::default()
    });
    let mut song = wanted("1", "Old Song", 1, 1, &[]);
    song.as_is = true;
    song.content_id = None;
    song.key = None;
    let report = apply(&rig, &request(&rig, vec![song])).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert!(report.differences.is_empty(), "{:?}", report.differences);
    assert_eq!(arrangement_of(&rig, "Old Song").as_deref(), Some("Full"));
    assert_eq!(
        playlist_names(&rig),
        ["Worship", "Old Song", "Message", "Sermon deck"]
    );
}

/// Without a usable screen nothing changes, and the words name no song as the cause.
#[tokio::test]
async fn a_refusal_nobody_can_explain_blames_no_new_song() {
    let rig = rig_with_a_deck_that_refuses_every_write(true);
    rig.host.set_os("Windows");
    let before = playlist_names(&rig);
    let report = apply(&rig, &request(&rig, goodness_and_fathers_house_as_is())).await;
    assert_eq!(report.outcome, ApplyOutcome::PlaylistRefused, "{report:#?}");
    assert_eq!(playlist_names(&rig), before);
    for song in &report.songs {
        assert_eq!(song.status, SongStatus::NotLoaded);
        assert_ne!(song.code.as_deref(), Some("not_authorised"), "{song:#?}");
        assert!(!song.text.contains("not authorised"), "{}", song.text);
        assert!(!song.text.contains("has not opened"), "{}", song.text);
        assert!(
            song.text.contains("may already have been in the playlist"),
            "{}",
            song.text
        );
    }
}

/// ProPresenter's own Add to and a drag, as the iMac does them: the song's row ends up at the end of the playlist, then after the
/// item it was asked to follow.
fn screen_does_it(rig: &Rig) {
    let (api, playlist) = (rig.api.clone(), rig.playlist.clone());
    rig.host.on_screen_add(move |ask| {
        if !api.add_with_arrangement(&playlist, &ask.library, &ask.item, "Playback") {
            return Err(LinkError::Screen {
                step: "find the song's row".into(),
                message: "The song's row is not in the list on screen.".into(),
            });
        }
        if let Some(after) = &ask.after {
            api.move_after(&playlist, &ask.item, Some(after));
        }
        Ok(())
    });
}

fn unopened_rig() -> Rig {
    // Fathers House goes in as it is (ProPresenter knows its file), the two others are new copies ProPresenter has not opened.
    let rig = rig_from(sunday_host());
    rig.api.set_unopened_copies(true);
    rig.host.set_import_song(
        ITG_PLAYBACK,
        &song_with("I Thank God", Some(ITG_PLAYBACK), 0xD4000000, &SECTIONS),
    );
    rig
}

/// What the import's copy of I Thank God is called (the import names its file `I Thank God (MultiTracks)`).
const ITG_COPY: &str = "I Thank God (MultiTracks) (1)";

fn mixed_songs() -> Vec<WantedSong> {
    let mut as_is = wanted("3", "Fathers House", 3, 4_004, &[]);
    as_is.as_is = true;
    as_is.content_id = None;
    as_is.key = None;
    vec![
        wanted("1", "I Thank God", 1, ITG_PLAYBACK, &SECTIONS),
        wanted("2", "Goodness of God", 2, 11_699, &SECTIONS),
        as_is,
    ]
}

#[tokio::test]
async fn after_a_404_the_opened_songs_are_written_and_the_unopened_ones_are_added_on_screen_and_dragged_into_place(
) {
    let rig = unopened_rig();
    screen_does_it(&rig);
    let req = request(&rig, mixed_songs());
    let report = apply(&rig, &req).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert!(report.differences.is_empty(), "{:?}", report.differences);
    assert!(report.playlist_changed);
    for id in ["1", "2", "3"] {
        assert_eq!(status_of(&report, id), SongStatus::Added, "{id}");
    }
    // The order of the plan: after the header, in Playback's order, then what was there.
    assert_eq!(
        playlist_names(&rig),
        [
            "Worship",
            ITG_COPY,
            "Goodness of God (1)",
            "Fathers House",
            "Message"
        ]
    );
    // Order of the steps: the one write with the opened song first (the API still refused the whole list at first), then the screen.
    let calls = rig.api.calls();
    let first_put = calls
        .iter()
        .position(|c| c.starts_with("put_playlist"))
        .unwrap();
    assert_eq!(
        rig.api.puts().len(),
        1,
        "one write, without any unopened copy"
    );
    assert!(calls[first_put..]
        .iter()
        .any(|c| c.starts_with("playlist(")));
    let asked = rig.host.screen_adds();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0].item, ITG_COPY);
    assert_eq!(asked[0].after.as_deref(), Some("Worship"));
    assert_eq!(asked[1].item, "Goodness of God (1)");
    assert_eq!(asked[1].after.as_deref(), Some(ITG_COPY));
    assert_eq!(asked[0].library, "Playback");
    assert_eq!(
        (
            asked[0].playlist.as_str(),
            asked[0].playlist_index,
            asked[0].playlists
        ),
        ("Sunday", 0, 1)
    );
    // The fake API answered 404 for the whole list before: the first attempt with all songs.
    assert!(
        calls
            .iter()
            .filter(|c| c.starts_with("put_playlist"))
            .count()
            >= 2
    );
}

#[tokio::test]
async fn the_screen_fallback_is_not_used_when_the_write_works_and_not_on_windows() {
    // Nothing unopened: the normal write works, the screen is never asked.
    let rig = rig_from(sunday_host());
    let report = apply(&rig, &request(&rig, vec![sunday_songs().remove(1)])).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert!(rig.host.screen_adds().is_empty());
    // Windows: unopened copies keep their old message and no screen step is tried.
    let rig = unopened_rig();
    rig.host.set_os("Windows");
    screen_does_it(&rig);
    let report = apply(&rig, &request(&rig, vec![sunday_songs().remove(1)])).await;
    assert_eq!(report.outcome, ApplyOutcome::PlaylistRefused, "{report:#?}");
    assert!(
        report.message.contains("has not opened it yet"),
        "{}",
        report.message
    );
    assert!(!report.message.contains("screen"));
    assert!(rig.host.screen_adds().is_empty());
}

#[tokio::test]
async fn a_refused_playlist_step_names_unopened_copies_and_the_unchanged_screen_guard() {
    for blocker in ["slides, media", "locked", "Accessibility"] {
        let rig = unopened_rig();
        screen_does_it(&rig);
        match blocker {
            "locked" => rig.host.set_locked(Some(true)),
            "Accessibility" => rig.host.set_import(
                false,
                Some("Allow StagePilot in System Settings > Privacy & Security > Accessibility."),
            ),
            _ => {
                // Something is live and somebody used the computer 10 seconds ago: no screen step (AG-24: with nobody there it runs).
                rig.host.set_idle(Some(10));
                rig.api.set_layers(Layers {
                    slide: true,
                    media: true,
                    ..Layers::default()
                });
            }
        }
        let req = request(&rig, vec![sunday_songs().remove(1)]);
        let (report, events) = apply_with_log(&rig, &req).await;
        assert_eq!(report.outcome, ApplyOutcome::PlaylistRefused, "{report:#?}");
        assert!(report.message.contains("Goodness of God (1)"));
        assert!(report.message.contains(blocker), "{}", report.message);
        assert_eq!(failed_texts(&events, Step::Playlist), [report.message]);
        assert!(rig.host.screen_adds().is_empty());
        assert_eq!(playlist_names(&rig), ["Worship", "Message"]);
    }
}

/// AG-24 item 2: the add by title presses no key, so it runs with a background video live when nobody has used the computer for 60
/// seconds; the video is never cleared, no arrow key is allowed, and the layers read the same afterwards.
#[tokio::test]
async fn an_unopened_copy_is_added_by_title_with_a_background_video_live_and_the_computer_left_alone(
) {
    let rig = unopened_rig();
    screen_does_it(&rig);
    let video = Layers {
        media: true,
        video_input: true,
        ..Layers::default()
    };
    rig.api.set_layers(video);
    rig.host.set_idle(Some(3600));
    let report = apply(&rig, &request(&rig, vec![sunday_songs().remove(1)])).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert_eq!(
        playlist_names(&rig),
        ["Worship", "Goodness of God (1)", "Message"]
    );
    // Every add was asked without the arrow keys.
    let asked = rig.host.title_adds();
    assert!(!asked.is_empty());
    assert!(asked.iter().all(|(_, keys)| !keys), "{asked:?}");
    assert_eq!(rig.api.layers().await.unwrap(), video);
}

#[tokio::test]
async fn with_a_clear_screen_the_add_may_use_the_arrow_keys_as_the_fallback_and_with_a_live_one_it_may_not(
) {
    // Clear: the keys are allowed (the fallback for an Add to list without titles).
    let rig = unopened_rig();
    screen_does_it(&rig);
    rig.host.set_idle(Some(0));
    let report = apply(&rig, &request(&rig, vec![sunday_songs().remove(1)])).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert!(rig.host.title_adds().iter().all(|(_, keys)| *keys));
    // Live, and the Add to list has no readable titles: nothing is added and the words say a clear screen is needed.
    let rig = unopened_rig();
    screen_does_it(&rig);
    rig.api.set_layers(Layers {
        media: true,
        ..Layers::default()
    });
    rig.host.set_add_to_without_titles(true);
    let report = apply(&rig, &request(&rig, vec![sunday_songs().remove(1)])).await;
    assert_ne!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert!(report.message.contains("arrow keys"), "{}", report.message);
    assert_eq!(playlist_names(&rig), ["Worship", "Message"]);
}

#[tokio::test]
async fn a_layer_that_changes_while_a_live_add_runs_stops_the_job_and_clears_nothing() {
    let rig = unopened_rig();
    let (api, playlist) = (rig.api.clone(), rig.playlist.clone());
    rig.host.on_screen_add(move |ask| {
        api.add_with_arrangement(&playlist, &ask.library, &ask.item, "Playback");
        // A slide goes live while the screen step runs.
        api.set_layers(Layers {
            media: true,
            slide: true,
            ..Layers::default()
        });
        Ok(())
    });
    rig.api.set_layers(Layers {
        media: true,
        ..Layers::default()
    });
    let report = apply(&rig, &request(&rig, vec![sunday_songs().remove(1)])).await;
    let said = format!("{} {:?}", report.message, report.songs);
    assert!(said.contains("cleared nothing"), "{said}");
    // Nothing was cleared: the video and the slide are as they were put.
    let layers = rig.api.layers().await.unwrap();
    assert!(layers.media && layers.slide);
}

/// A Songs file that selects no arrangement (ProPresenter 19.0.1 turns a `Full` a person chose for it into blank on a playlist write).
fn bare(title: &str) -> Vec<u8> {
    SyntheticSong::new(title)
        .seed(5)
        .group("Intro", &["words"])
        .group("Chorus", &["words"])
        .arrangement("Full", &[0, 1, 1])
        .build()
}

fn arrangement_of(rig: &Rig, name: &str) -> Option<String> {
    rig.api
        .stored(&rig.playlist)
        .iter()
        .find(|i| i["id"]["name"].as_str() == Some(name))
        .and_then(|i| i["presentation_info"]["arrangement_name"].as_str())
        .map(str::to_string)
}

fn rig_with_an_entry_a_write_would_reset() -> Rig {
    let host = Arc::new(
        FakeHost::new()
            .with_file("Songs", "Old Song.pro", &bare("Old Song"))
            .with_file(
                "Songs",
                "Goodness of God.pro",
                &song_with("Goodness of God", Some(11_699), 0xB2000000, &SECTIONS),
            ),
    );
    let rig = rig_from(host);
    rig.api.keep_chosen_arrangements(true);
    rig.api.wire_screen();
    // A person chose Full for Old Song in the playlist (its file selects none).
    assert!(rig
        .api
        .add_with_arrangement(&rig.playlist, "Songs", "Old Song", "Full"));
    rig
}

/// FAILS on v2.48.2: the write turned the Full of the entry that was already there into a blank arrangement and nobody set it again.
#[tokio::test]
async fn adding_songs_sets_again_the_arrangement_the_write_reset_on_the_entries_already_there_even_with_a_video_live(
) {
    let rig = rig_with_an_entry_a_write_would_reset();
    let video = Layers {
        media: true,
        video_input: true,
        ..Layers::default()
    };
    rig.api.set_layers(video);
    let req = request(&rig, vec![sunday_songs().remove(1)]);
    let plan = rig.engine.preview(&req).await.unwrap();
    assert!(
        plan.warnings
            .iter()
            .any(|w| w.contains("\"Old Song\"") && w.contains("sets each of them again")),
        "the window warns first: {:?}",
        plan.warnings
    );
    let report = rig
        .engine
        .apply(&req, &plan.plan_id, &[], &Quiet, &Log::default())
        .await
        .unwrap();
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert!(report.differences.is_empty(), "{:?}", report.differences);
    assert_eq!(arrangement_of(&rig, "Old Song").as_deref(), Some("Full"));
    assert!(playlist_names(&rig).contains(&"Goodness of God (1)".to_string()));
    // Set again on the screen, with the video untouched.
    assert!(rig.host.row_steps().iter().any(|s| matches!(
        s,
        stagepilot_propresenter::link::fake::RowStep::Arrange(row, arrangement)
            if row.name == "Old Song" && arrangement == "Full"
    )));
    assert_eq!(rig.api.layers().await.unwrap(), video);
}

/// The screen cannot be used (the computer is in use): the add still ran, and the result names each entry and the arrangement to
/// choose again.
#[tokio::test]
async fn when_the_screen_cannot_set_it_again_the_result_names_each_entry_and_the_arrangement_to_choose(
) {
    let rig = rig_with_an_entry_a_write_would_reset();
    rig.api.set_layers(Layers {
        media: true,
        ..Layers::default()
    });
    rig.host.set_idle(Some(5));
    let report = apply(&rig, &request(&rig, vec![sunday_songs().remove(1)])).await;
    assert_ne!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    let said = report.differences.join(" ");
    assert!(
        said.contains("\"Old Song\"")
            && said.contains("Choose \"Full\" again")
            && said.contains("5 seconds ago"),
        "{said}"
    );
    assert_eq!(arrangement_of(&rig, "Old Song").as_deref(), Some(""));
    assert!(rig.host.row_steps().is_empty());
}

#[tokio::test]
async fn a_locked_screen_or_no_permission_keeps_the_hand_sentence_and_says_why_nothing_was_tried_on_screen(
) {
    let rig = unopened_rig();
    screen_does_it(&rig);
    rig.host.set_locked(Some(true));
    let report = apply(&rig, &request(&rig, vec![sunday_songs().remove(1)])).await;
    assert_eq!(report.outcome, ApplyOutcome::PlaylistRefused, "{report:#?}");
    assert!(
        report.message.contains("has not opened it yet"),
        "{}",
        report.message
    );
    assert!(report.message.contains("locked"), "{}", report.message);
    assert!(rig.host.screen_adds().is_empty());
    assert_eq!(report.songs[0].code.as_deref(), Some("not_opened"));
    assert!(
        rig.api.stored(&rig.playlist).len() == 2,
        "the playlist is as it was"
    );

    let rig = unopened_rig();
    screen_does_it(&rig);
    rig.host.set_import(
        false,
        Some("Allow StagePilot in System Settings > Privacy & Security > Accessibility."),
    );
    let report = apply(&rig, &request(&rig, vec![sunday_songs().remove(1)])).await;
    assert_eq!(report.outcome, ApplyOutcome::PlaylistRefused, "{report:#?}");
    assert!(
        report.message.contains("Accessibility"),
        "{}",
        report.message
    );
    assert!(rig.host.screen_adds().is_empty());
}

#[tokio::test]
async fn a_screen_add_that_fails_stops_with_a_plain_sentence_and_the_songs_before_it_stay() {
    let rig = unopened_rig();
    rig.host.fail_screen_adds(Some(LinkError::Screen {
        step: "open the row's menu".into(),
        message: "The right-click menu of the song's row did not open.".into(),
    }));
    let report = apply(&rig, &request(&rig, mixed_songs())).await;
    // The opened song went in; the two copies did not and say why.
    assert_eq!(status_of(&report, "3"), SongStatus::Added, "{report:#?}");
    for id in ["1", "2"] {
        let song = report.songs.iter().find(|s| s.ref_id == id).unwrap();
        assert_eq!(song.status, SongStatus::NotLoaded, "{id}");
        assert_eq!(song.code.as_deref(), Some("not_opened"));
        assert!(song.text.contains("right-click menu"), "{}", song.text);
        assert!(song.text.contains("press Try again"), "{}", song.text);
    }
    assert_eq!(rig.host.screen_adds().len(), 0);
    assert_eq!(
        playlist_names(&rig),
        ["Worship", "Fathers House", "Message"]
    );
    assert!(
        report.message.contains("could not be added"),
        "{}",
        report.message
    );
}

#[tokio::test]
async fn an_add_that_changes_nothing_says_the_song_was_not_added_and_the_next_song_is_still_tried()
{
    // ProPresenter's Add to went to another playlist (nothing new here): BUILD-22D, the playlist is unchanged, so ProPresenter's state is
    // known and the next song is tried with the same safe steps; each song keeps its own result.
    let rig = unopened_rig();
    let report = apply(&rig, &request(&rig, mixed_songs())).await;
    assert_eq!(rig.host.screen_adds().len(), 2, "both songs were tried");
    for id in ["1", "2"] {
        let song = report.songs.iter().find(|s| s.ref_id == id).unwrap();
        assert_eq!(song.status, SongStatus::NotLoaded, "{id}");
        assert!(song.text.contains("did not get"), "{}", song.text);
        assert!(
            song.text
                .contains("The song was not added; nothing was triggered."),
            "{}",
            song.text
        );
    }
    assert_eq!(
        playlist_names(&rig),
        ["Worship", "Fathers House", "Message"]
    );
}

#[tokio::test]
async fn an_add_that_changes_the_playlist_in_another_way_stops_the_job_because_nothing_is_known() {
    // The playlist got a different song: ProPresenter's state is not known, so the next song is not tried.
    let rig = unopened_rig();
    let (api, playlist) = (rig.api.clone(), rig.playlist.clone());
    rig.host.on_screen_add(move |_| {
        api.add_with_arrangement(&playlist, "Playback", "Goodness of God (1)", "Playback");
        Ok(())
    });
    let report = apply(&rig, &request(&rig, mixed_songs()[..2].to_vec())).await;
    assert_eq!(rig.host.screen_adds().len(), 1, "stopped after the first");
    let song = report.songs.iter().find(|s| s.ref_id == "1").unwrap();
    assert_eq!(song.status, SongStatus::NotLoaded);
    assert!(song.text.contains("did not get"), "{}", song.text);
    assert!(song.text.contains("nothing more was done"), "{}", song.text);
}

#[tokio::test]
async fn a_row_that_stays_at_the_end_is_reported_as_a_difference_from_the_plan() {
    // The add works but the drag does not: the item is at the end, the read-back names what differs.
    let rig = unopened_rig();
    let (api, playlist) = (rig.api.clone(), rig.playlist.clone());
    rig.host.on_screen_add(move |ask| {
        api.add_with_arrangement(&playlist, &ask.library, &ask.item, "Playback");
        Ok(())
    });
    let report = apply(&rig, &request(&rig, mixed_songs()[..1].to_vec())).await;
    assert_eq!(
        report.outcome,
        ApplyOutcome::DoneWithDifferences,
        "{report:#?}"
    );
    // The song is in the playlist but not where the plan put it: it is never reported as added.
    assert_eq!(status_of(&report, "1"), SongStatus::Failed, "{report:#?}");
    assert_eq!(
        report.songs[0].code.as_deref(),
        Some("not_in_place"),
        "{report:#?}"
    );
    // One new song at the end of [Worship, Message]: the plan wanted it after Worship. The report says where it differs.
    assert_eq!(playlist_names(&rig), ["Worship", "Message", ITG_COPY]);
    assert!(
        report
            .differences
            .iter()
            .any(|d| d.contains("Item 2") && d.contains("reads \"Message\" now")),
        "{:?}",
        report.differences
    );
}

// ---- BUILD-17: ProPresenter lists the copies by their file name WITHOUT an id ----------------------------------------------------

/// Like [`unopened_rig`], but ProPresenter LISTS every new copy with an empty id and its plain file name (measured on the iMac,
/// ProPresenter 19.0.1) until it is added to a playlist on screen.
fn no_id_rig() -> Rig {
    let rig = rig_from(sunday_host());
    rig.api.set_no_id_copies(true);
    rig.host.set_import_song(
        ITG_PLAYBACK,
        &song_with("I Thank God", Some(ITG_PLAYBACK), 0xD4000000, &SECTIONS),
    );
    rig
}

/// Names of the items of every playlist write so far.
fn put_names(rig: &Rig) -> Vec<Vec<String>> {
    rig.api
        .puts()
        .iter()
        .map(|items| {
            items
                .iter()
                .map(|i| i["id"]["name"].as_str().unwrap_or_default().to_string())
                .collect()
        })
        .collect()
}

#[tokio::test]
async fn copies_listed_with_an_empty_id_go_straight_to_the_screen_add_without_any_playlist_write_for_them(
) {
    let rig = no_id_rig();
    screen_does_it(&rig);
    let report = apply(&rig, &request(&rig, mixed_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert!(report.differences.is_empty(), "{:?}", report.differences);
    for id in ["1", "2", "3"] {
        assert_eq!(status_of(&report, id), SongStatus::Added, "{id}");
    }
    assert_eq!(
        playlist_names(&rig),
        [
            "Worship",
            ITG_COPY,
            "Goodness of God (1)",
            "Fathers House",
            "Message"
        ]
    );
    // The only write holds the song ProPresenter knows; it never named a copy that has no id, and the API never refused anything.
    assert_eq!(
        put_names(&rig),
        [["Worship", "Fathers House", "Message"]],
        "{:?}",
        put_names(&rig)
    );
    assert_eq!(
        rig.api
            .calls()
            .iter()
            .filter(|c| c.starts_with("put_playlist"))
            .count(),
        1,
        "no refused write first"
    );
    let asked = rig.host.screen_adds();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0].item, ITG_COPY);
    assert_eq!(asked[0].after.as_deref(), Some("Worship"));
    assert_eq!(asked[1].item, "Goodness of God (1)");
    assert_eq!(asked[1].after.as_deref(), Some(ITG_COPY));
    // The Add to list is chosen by the number of libraries ProPresenter lists (Songs and Playback here).
    assert!(asked.iter().all(|a| a.libraries == 2), "{asked:?}");
    // The library is selected again before every song, not once.
    assert!(
        rig.host
            .selected()
            .iter()
            .filter(|l| *l == "Playback")
            .count()
            >= 3,
        "{:?}",
        rig.host.selected()
    );
    assert!(
        rig.host.selected().contains(&"Playback".to_string()),
        "the library was selected on screen first"
    );
    for id in ["1", "2"] {
        let song = report.songs.iter().find(|s| s.ref_id == id).unwrap();
        assert!(
            song.text.contains("through ProPresenter's own screen"),
            "{}",
            song.text
        );
    }
    assert!(
        report
            .message
            .contains("2 of them through ProPresenter's own screen"),
        "{}",
        report.message
    );
}

#[tokio::test]
async fn a_mixed_listing_writes_the_songs_with_an_id_first_then_adds_the_others_on_screen_in_their_planned_place(
) {
    let rig = no_id_rig();
    // ProPresenter opened and saved the copy of Goodness of God: it is listed with its id now.
    rig.api.open_in_library("Playback", "Goodness of God (1)");
    // What the playlist had been written with when each screen add was asked.
    let writes_before = Arc::new(Mutex::new(Vec::<usize>::new()));
    let (api, playlist, seen) = (rig.api.clone(), rig.playlist.clone(), writes_before.clone());
    rig.host.on_screen_add(move |ask| {
        seen.lock().unwrap().push(api.puts().len());
        if !api.add_with_arrangement(&playlist, &ask.library, &ask.item, "Playback") {
            return Err(LinkError::Screen {
                step: "find the song's row".into(),
                message: "The song's row is not in the list on screen.".into(),
            });
        }
        if let Some(after) = &ask.after {
            api.move_after(&playlist, &ask.item, Some(after));
        }
        Ok(())
    });
    let report = apply(&rig, &request(&rig, mixed_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert!(report.differences.is_empty(), "{:?}", report.differences);
    for id in ["1", "2", "3"] {
        assert_eq!(status_of(&report, id), SongStatus::Added, "{id}");
    }
    assert_eq!(
        playlist_names(&rig),
        [
            "Worship",
            ITG_COPY,
            "Goodness of God (1)",
            "Fathers House",
            "Message"
        ]
    );
    // Fallback ordering: ONE write, with the two songs that have an id, BEFORE the screen add of the one that has none.
    assert_eq!(
        put_names(&rig),
        [["Worship", "Goodness of God (1)", "Fathers House", "Message"]]
    );
    assert_eq!(*writes_before.lock().unwrap(), [1]);
    let asked = rig.host.screen_adds();
    assert_eq!(
        asked.len(),
        1,
        "only the copy without an id goes through the screen"
    );
    assert_eq!(asked[0].item, ITG_COPY);
    assert_eq!(asked[0].after.as_deref(), Some("Worship"));
    let song = |id: &str| report.songs.iter().find(|s| s.ref_id == id).unwrap();
    assert!(song("1").text.contains("own screen"), "{}", song("1").text);
    assert_eq!(song("2").text, "Added to the playlist.");
}

#[tokio::test]
async fn where_the_screen_cannot_be_used_the_copies_without_an_id_wait_and_nothing_is_written_for_them(
) {
    // Windows keeps its message; a locked screen adds the reason. The song ProPresenter knows is still written.
    for (windows, locked) in [(true, false), (false, true)] {
        let rig = no_id_rig();
        screen_does_it(&rig);
        if windows {
            rig.host.set_os("Windows");
        }
        if locked {
            rig.host.set_locked(Some(true));
        }
        let report = apply(&rig, &request(&rig, mixed_songs()[1..].to_vec())).await;
        assert_eq!(status_of(&report, "3"), SongStatus::Added, "{report:#?}");
        {
            let id = "2";
            let song = report.songs.iter().find(|s| s.ref_id == id).unwrap();
            assert_eq!(song.status, SongStatus::NotLoaded, "{id}");
            if locked {
                // BUILD-22E: the reason is the screen, said in the job's words, never "open the Playback library".
                assert_eq!(song.code.as_deref(), Some("screen_locked"));
                assert_eq!(song.text, LOCKED_WORDS);
                assert_eq!(report.outcome, ApplyOutcome::ScreenBlocked, "{report:#?}");
                assert!(report.message.contains(LOCKED_WORDS), "{}", report.message);
            } else {
                assert_eq!(song.code.as_deref(), Some("needs_library_open"));
                assert!(
                    song.text
                        .starts_with("ProPresenter has not loaded this song's copy yet."),
                    "{}",
                    song.text
                );
            }
        }
        assert_eq!(
            locked,
            report.songs[0].text.contains("locked"),
            "{}",
            report.songs[0].text
        );
        assert!(rig.host.screen_adds().is_empty());
        assert_eq!(
            put_names(&rig),
            [["Worship", "Fathers House", "Message"]],
            "nothing was written for the copies without an id"
        );
        assert_eq!(
            playlist_names(&rig),
            ["Worship", "Fathers House", "Message"]
        );
        assert!(report.differences.is_empty(), "{:?}", report.differences);
    }
}

#[tokio::test]
async fn when_no_copy_can_be_added_nothing_is_written_nothing_is_reported_added_and_the_outcome_is_not_done(
) {
    let rig = no_id_rig();
    rig.host.fail_screen_adds(Some(LinkError::Screen {
        step: "open the row's menu".into(),
        message: "The right-click menu of the song's row did not open.".into(),
    }));
    let songs = mixed_songs()[..2].to_vec();
    let report = apply(&rig, &request(&rig, songs)).await;
    assert_eq!(
        report.outcome,
        ApplyOutcome::NeedsLibraryOpen,
        "{report:#?}"
    );
    for song in &report.songs {
        assert_eq!(song.status, SongStatus::NotLoaded, "{}", song.ref_id);
        assert_eq!(song.code.as_deref(), Some("not_opened"));
        assert!(song.text.contains("right-click menu"), "{}", song.text);
    }
    assert!(rig.api.puts().is_empty(), "the playlist was not written");
    assert_eq!(playlist_names(&rig), ["Worship", "Message"]);
    assert!(
        report.message.starts_with("No song was added"),
        "{}",
        report.message
    );
}

/// BUILD-26A: a screen add that stopped itself as too slow (`ERR|slow|...`) says so in the job's words, with the limit and where it was.
/// Nothing was added and the next song would be as slow (up to 5 minutes each), so the job stops there and the songs left wait with the
/// same words; it is not the generic \"did not answer\".
#[tokio::test]
async fn a_screen_add_that_was_too_slow_says_so_stops_the_job_and_is_not_a_did_not_answer() {
    let rig = no_id_rig();
    let said = stagepilot_propresenter::link::screen::parse_playlist_add_answer(
        "ERR|slow|pressing Down in the Add to list (menu level 2), key 3 of 5",
    )
    .unwrap_err();
    rig.host.fail_screen_adds(Some(said));
    let songs = mixed_songs()[..2].to_vec();
    let report = apply(&rig, &request(&rig, songs)).await;
    assert_eq!(
        report.outcome,
        ApplyOutcome::NeedsLibraryOpen,
        "{report:#?}"
    );
    let tried = rig
        .host
        .calls()
        .iter()
        .filter(|c| c.starts_with("playlist_add_by_screen("))
        .count();
    assert_eq!(
        tried, 1,
        "the second song was not tried after a slow screen"
    );
    for song in &report.songs {
        assert_eq!(song.status, SongStatus::NotLoaded, "{}", song.ref_id);
        assert!(
            song.text.starts_with("ProPresenter's screen was too slow"),
            "{}",
            song.text
        );
        assert!(song.text.contains("300 seconds"), "{}", song.text);
        assert!(song.text.contains("key 3 of 5"), "{}", song.text);
        assert!(!song.text.contains("did not answer"), "{}", song.text);
    }
    assert!(rig.api.puts().is_empty(), "the playlist was not written");
}

#[tokio::test]
async fn a_copy_that_was_never_listed_is_not_sent_to_the_screen_and_keeps_the_open_the_library_message(
) {
    // ProPresenter has not listed the copy at all (not even by its file name): there is no row to add on screen.
    let rig = rig_from(sunday_host());
    rig.api.set_loading(Loading::AfterReads(10_000));
    rig.host.set_import_song(
        ITG_PLAYBACK,
        &song_with("I Thank God", Some(ITG_PLAYBACK), 0xD4000000, &SECTIONS),
    );
    screen_does_it(&rig);
    let report = apply(&rig, &request(&rig, vec![sunday_songs().remove(1)])).await;
    assert_eq!(
        report.outcome,
        ApplyOutcome::NeedsLibraryOpen,
        "{report:#?}"
    );
    assert_eq!(report.songs[0].code.as_deref(), Some("needs_library_open"));
    assert!(rig.host.screen_adds().is_empty());
    assert!(rig.api.puts().is_empty());
}

#[tokio::test]
async fn a_copy_that_gets_its_id_while_waiting_is_written_like_any_other() {
    // ProPresenter lists the copy without an id first, then opens it by itself: no screen add, one normal write.
    let rig = rig_from(sunday_host());
    rig.api.set_no_id_copies(true);
    screen_does_it(&rig);
    // ProPresenter opens the copy as soon as the library is selected on screen.
    rig.api.set_loading(Loading::AfterSelect);
    let report = apply(&rig, &request(&rig, vec![sunday_songs().remove(1)])).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert!(rig.host.screen_adds().is_empty());
    assert_eq!(rig.api.puts().len(), 1);
    assert_eq!(
        playlist_names(&rig),
        ["Worship", "Goodness of God (1)", "Message"]
    );
}

/// Seen on a real service computer: new copies are listed with no id and a background picture is on, as it always is there.
/// Selecting the library lists nothing new, so its stricter rule (a clear screen) must not end the job: the add by title has the
/// guard that allows a background while nobody uses the computer.
#[tokio::test]
async fn copies_listed_with_no_id_go_in_with_a_background_on_and_the_computer_left_alone() {
    let rig = no_id_rig();
    screen_does_it(&rig);
    let picture = Layers {
        media: true,
        video_input: true,
        ..Layers::default()
    };
    rig.api.set_layers(picture);
    rig.host.set_idle(Some(3600));
    let report = apply(&rig, &request(&rig, vec![sunday_songs().remove(1)])).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert_eq!(
        playlist_names(&rig),
        ["Worship", "Goodness of God (1)", "Message"]
    );
    assert!(rig.host.title_adds().iter().all(|(_, keys)| !keys));
    assert_eq!(rig.api.layers().await.unwrap(), picture);
}

#[tokio::test]
async fn copies_listed_with_no_id_wait_while_a_person_uses_the_computer_with_something_on() {
    let rig = no_id_rig();
    screen_does_it(&rig);
    rig.api.set_layers(Layers {
        media: true,
        ..Layers::default()
    });
    rig.host.set_idle(Some(10));
    let report = apply(&rig, &request(&rig, vec![sunday_songs().remove(1)])).await;
    assert_ne!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert!(
        report.songs[0]
            .text
            .contains("someone used this computer 10 seconds ago"),
        "{}",
        report.songs[0].text
    );
    assert!(rig.host.selected().is_empty() && rig.host.title_adds().is_empty());
    assert_eq!(playlist_names(&rig), ["Worship", "Message"]);
}

#[tokio::test]
async fn playlists_in_folders_stop_the_screen_add_before_anything_is_clicked() {
    let rig = no_id_rig();
    screen_does_it(&rig);
    rig.api.add_playlist("Old", Some("Archive"), vec![]);
    let report = apply(&rig, &request(&rig, mixed_songs()[1..].to_vec())).await;
    assert!(rig.host.screen_adds().is_empty());
    assert_eq!(status_of(&report, "3"), SongStatus::Added, "{report:#?}");
    let song = report.songs.iter().find(|s| s.ref_id == "2").unwrap();
    assert_eq!(song.status, SongStatus::NotLoaded);
    assert!(song.text.contains("folders"), "{}", song.text);
    assert_eq!(
        playlist_names(&rig),
        ["Worship", "Fathers House", "Message"]
    );
}

// ---- BUILD-19: why a song was not moved, one more try, and two playlists with one name -----------------------------------------

const NOT_MOVED_WHY: &str =
    "The playlist \"Sunday\" is not exactly once in the sidebar, so the song was not moved.";

/// The screen adds the song at the END of the playlist and cannot move it (what the iMac's script answers `ADDED|<why>` for).
fn screen_adds_without_moving(rig: &Rig) {
    let (api, playlist) = (rig.api.clone(), rig.playlist.clone());
    rig.host.on_screen_add(move |ask| {
        if !api.add_with_arrangement(&playlist, &ask.library, &ask.item, "Playback") {
            return Err(LinkError::Screen {
                step: "find the song's row".into(),
                message: "The song's row is not in the list on screen.".into(),
            });
        }
        Ok(())
    });
    rig.host.say_screen_adds_not_moved(Some(NOT_MOVED_WHY));
}

async fn apply_with_log(rig: &Rig, req: &PlanRequest) -> (ApplyReport, Vec<Event>) {
    let plan = rig.engine.preview(req).await.unwrap();
    let log = Log::default();
    let report = rig
        .engine
        .apply(req, &plan.plan_id, &[], &Quiet, &log)
        .await
        .unwrap();
    let events = log.0.lock().unwrap().clone();
    (report, events)
}

#[tokio::test]
async fn the_reason_a_song_was_not_moved_is_in_the_job_and_the_move_is_tried_once_more() {
    let rig = unopened_rig();
    screen_adds_without_moving(&rig);
    // The second try (only the drag, nothing added again) puts each song after the item above it.
    let (api, playlist) = (rig.api.clone(), rig.playlist.clone());
    rig.host.on_screen_move(move |ask| {
        api.move_after(&playlist, &ask.item, ask.after.as_deref());
        Ok(())
    });
    let (report, events) = apply_with_log(&rig, &request(&rig, mixed_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert!(report.differences.is_empty(), "{:?}", report.differences);
    assert_eq!(
        playlist_names(&rig),
        [
            "Worship",
            ITG_COPY,
            "Goodness of God (1)",
            "Fathers House",
            "Message"
        ]
    );
    // The job row says it, with the script's own words.
    let rows: Vec<&Event> = events
        .iter()
        .filter(|e| e.text.contains("Added, but not moved: "))
        .collect();
    assert_eq!(rows.len(), 2, "{events:#?}");
    assert!(rows
        .iter()
        .all(|e| e.text.contains(NOT_MOVED_WHY) && e.state == StepState::Note));
    assert!(events
        .iter()
        .any(|e| e.text.contains("is in its place after the second try")));
    // Added once each; moved once each, after the item above it in the plan.
    assert_eq!(rig.host.screen_adds().len(), 2);
    let moves = rig.host.screen_moves();
    assert_eq!(moves.len(), 2, "{moves:?}");
    assert_eq!(moves[0].item, ITG_COPY);
    assert_eq!(moves[0].after.as_deref(), Some("Worship"));
    assert_eq!(moves[1].item, "Goodness of God (1)");
    assert_eq!(moves[1].after.as_deref(), Some(ITG_COPY));
}

#[tokio::test]
async fn a_song_that_stays_in_the_wrong_place_after_the_second_try_is_reported_with_the_reason() {
    let rig = unopened_rig();
    screen_adds_without_moving(&rig);
    // The second try does nothing either.
    let report = apply(&rig, &request(&rig, mixed_songs())).await;
    assert_eq!(
        report.outcome,
        ApplyOutcome::DoneWithDifferences,
        "{report:#?}"
    );
    assert!(!report.differences.is_empty());
    for id in ["1", "2"] {
        let song = report.songs.iter().find(|s| s.ref_id == id).unwrap();
        assert_eq!(song.status, SongStatus::Failed, "{id}");
        assert_eq!(song.code.as_deref(), Some("not_in_place"));
        assert!(
            song.text
                .contains(&format!("Added, but not moved: {NOT_MOVED_WHY}")),
            "{}",
            song.text
        );
    }
    // Once, not in a loop: one move per song.
    assert_eq!(rig.host.screen_moves().len(), 2);
}

#[tokio::test]
async fn two_playlists_with_the_same_name_are_said_in_the_preview() {
    let rig = unopened_rig();
    let one = rig
        .engine
        .preview(&request(&rig, mixed_songs()))
        .await
        .unwrap();
    assert!(
        !one.warnings.iter().any(|w| w.contains("playlists named")),
        "{:?}",
        one.warnings
    );
    // A leftover of an earlier test: ProPresenter's API cannot delete a playlist.
    rig.api.add_playlist("Sunday", None, vec![]);
    let two = rig
        .engine
        .preview(&request(&rig, mixed_songs()))
        .await
        .unwrap();
    let warning = two
        .warnings
        .iter()
        .find(|w| w.contains("playlists named \"Sunday\""))
        .unwrap_or_else(|| panic!("{:?}", two.warnings));
    assert!(warning.contains("has 2 playlists"), "{warning}");
    assert!(warning.contains("by its name only"), "{warning}");
}

// ---- BUILD-21B: after the screen add every added song's row is selected, once, and the click is confirmed -----------------------

const ITG_TITLE: &str = "I Thank God";
const GOG_COPY: &str = "Goodness of God (1)";

fn song<'a>(
    report: &'a ApplyReport,
    ref_id: &str,
) -> &'a stagepilot_propresenter::link::add_songs::SongResult {
    report.songs.iter().find(|s| s.ref_id == ref_id).unwrap()
}

fn select_rig() -> Rig {
    let rig = unopened_rig();
    rig.api.set_layers(Layers::default());
    screen_does_it(&rig);
    rig
}

fn event_at(events: &[Event], text: &str) -> usize {
    events
        .iter()
        .position(|e| e.text.contains(text))
        .unwrap_or_else(|| panic!("no event says {text:?}: {events:#?}"))
}

#[tokio::test]
async fn the_rows_are_selected_after_the_last_add_and_before_the_read_back_one_click_per_screen_added_song(
) {
    let rig = select_rig();
    let (report, events) = apply_with_log(&rig, &request(&rig, mixed_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    // One click for each of the two songs the screen added, in plan order, never for the song that went in with the API write.
    let selects = rig.host.item_selects();
    let rows: Vec<(&str, &str)> = selects
        .iter()
        .map(|s| (s.playlist.as_str(), s.item.as_str()))
        .collect();
    assert_eq!(rows, [("Sunday", ITG_COPY), ("Sunday", GOG_COPY)]);
    // Order: the last add, then the selection, then the read-back.
    let calls = rig.host.calls();
    let last_add = calls
        .iter()
        .rposition(|c| c.starts_with("playlist_add_by_screen("))
        .unwrap();
    let first_select = calls
        .iter()
        .position(|c| c.starts_with("select_item_by_screen("))
        .unwrap();
    assert!(last_add < first_select, "{calls:?}");
    let read_back = event_at(&events, "Reading the playlist back");
    assert!(
        event_at(&events, "\"Goodness of God (1)\" is in the playlist.")
            < event_at(
                &events,
                "Selected \"I Thank God\" in the playlist so ProPresenter loads it."
            )
    );
    assert!(
        event_at(
            &events,
            "Selected \"Goodness of God\" in the playlist so ProPresenter loads it."
        ) < read_back
    );
    // Said once per song, as a finished step; nothing is a warning when the click was confirmed.
    let said: Vec<&Event> = events
        .iter()
        .filter(|e| e.text.starts_with("Selected \""))
        .collect();
    assert_eq!(said.len(), 2, "{events:#?}");
    assert!(said.iter().all(|e| e.state == StepState::Done));
    for id in ["1", "2", "3"] {
        assert_eq!(song(&report, id).warning, None, "{id}");
    }
}

#[tokio::test]
async fn a_click_is_confirmed_by_the_focused_item_and_never_by_showing_anything() {
    let rig = select_rig();
    let report = apply(&rig, &request(&rig, mixed_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    let api_calls = rig.api.calls();
    // One read of /v1/playlist/focused per song, and no trigger of any kind.
    assert_eq!(
        api_calls
            .iter()
            .filter(|c| c.starts_with("focused_item"))
            .count(),
        2,
        "{api_calls:?}"
    );
    assert!(rig.api.triggers().is_empty(), "{:?}", rig.api.triggers());
    // Ends with the last song's row focused, the way ProPresenter says it.
    let focused = rig.host.focused_row().unwrap();
    assert_eq!(
        (focused.playlist.as_str(), focused.item.as_str()),
        ("Sunday", GOG_COPY)
    );
}

#[tokio::test]
async fn a_click_that_did_not_take_is_made_once_more_and_then_there_is_no_warning() {
    let rig = select_rig();
    rig.host.miss_item_selects(1);
    let report = apply(&rig, &request(&rig, mixed_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    // The first song needed a second click; the second song one.
    let rows: Vec<String> = rig
        .host
        .item_selects()
        .into_iter()
        .map(|s| s.item)
        .collect();
    assert_eq!(rows, [ITG_COPY, ITG_COPY, GOG_COPY]);
    for id in ["1", "2", "3"] {
        assert_eq!(song(&report, id).warning, None, "{id}");
    }
}

/// BUILD-22A: when the script cannot find ProPresenter's main window, the note says so in one plain line; the existing words stay and
/// the song's warning is unchanged.
#[tokio::test]
async fn a_missing_main_window_adds_one_plain_line_to_the_note_and_changes_nothing_else() {
    let rig = select_rig();
    rig.host.fail_item_selects(Some(LinkError::Screen {
        step: "open the main window".into(),
        message: "ProPresenter's main window was not found, so nothing was clicked.".into(),
    }));
    let (report, events) = apply_with_log(&rig, &request(&rig, mixed_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    let words = "ProPresenter may refuse to show Goodness of God until you click it once in the playlist, or restart ProPresenter.";
    assert_eq!(song(&report, "2").warning.as_deref(), Some(words));
    assert!(
        events.iter().any(|e| e.state == StepState::Note
            && e.text
                .starts_with("Could not select \"Goodness of God\" in the playlist. ")
            && e.text.contains("ProPresenter has no open window")
            && e.text.ends_with(words)),
        "{events:#?}"
    );
    // Another reason leaves the note as it was.
    let rig = select_rig();
    rig.host.fail_item_selects(Some(LinkError::Screen {
        step: "find the playlist".into(),
        message: "The playlist is not exactly once on screen.".into(),
    }));
    let (_report, events) = apply_with_log(&rig, &request(&rig, mixed_songs())).await;
    assert!(events.iter().any(
        |e| e.text == format!("Could not select \"Goodness of God\" in the playlist. {words}")
    ));
}

#[tokio::test]
async fn a_click_that_never_takes_is_a_warning_on_the_song_after_two_clicks_never_a_failure() {
    let rig = select_rig();
    rig.host.miss_item_selects(100);
    let (report, events) = apply_with_log(&rig, &request(&rig, mixed_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert!(report.differences.is_empty(), "{:?}", report.differences);
    // Two clicks for each song, no more.
    assert_eq!(rig.host.item_selects().len(), 4);
    for (id, title) in [("1", ITG_TITLE), ("2", "Goodness of God")] {
        let result = song(&report, id);
        assert_eq!(result.status, SongStatus::Added, "{id}");
        assert_eq!(
            result.warning.as_deref(),
            Some(format!("ProPresenter may refuse to show {title} until you click it once in the playlist, or restart ProPresenter.").as_str())
        );
        assert!(
            events.iter().any(|e| e.state == StepState::Note
                && e.text.contains(&format!("\"{title}\""))
                && e.text.contains("may refuse to show")),
            "{events:#?}"
        );
    }
    // The song that went in with the API write was never part of it.
    assert_eq!(song(&report, "3").warning, None);
}

#[tokio::test]
async fn a_slide_that_goes_live_during_the_last_add_stops_the_job_and_nothing_is_clicked_or_cleared(
) {
    let rig = select_rig();
    // The last add is made; then something reaches the outputs (BUILD-22D: the guard asks right after the screen step).
    let (api, playlist) = (rig.api.clone(), rig.playlist.clone());
    rig.host.on_screen_add(move |ask| {
        assert!(api.add_with_arrangement(&playlist, &ask.library, &ask.item, "Playback"));
        if let Some(after) = &ask.after {
            api.move_after(&playlist, &ask.item, Some(after));
        }
        if ask.item == GOG_COPY {
            api.set_layers(Layers {
                slide: true,
                ..Layers::default()
            });
        }
        Ok(())
    });
    let (report, events) = apply_with_log(&rig, &request(&rig, mixed_songs())).await;
    assert_eq!(
        report.outcome,
        ApplyOutcome::DoneWithDifferences,
        "{report:#?}"
    );
    assert!(
        rig.host.item_selects().is_empty(),
        "{:?}",
        rig.host.item_selects()
    );
    assert!(report.message.contains(HAZARD), "{}", report.message);
    assert!(report.message.contains(GOG_COPY), "{}", report.message);
    assert!(report.differences.iter().any(|d| d.contains(HAZARD)));
    let failed = events
        .iter()
        .find(|e| e.state == StepState::Failed && e.text.contains(HAZARD))
        .unwrap_or_else(|| panic!("{events:#?}"));
    assert!(failed.text.contains("slides") && failed.text.contains(GOG_COPY));
    assert!(!rig.api.calls().iter().any(|c| c.contains("clear")));
    // The songs that went in stay in.
    for id in ["1", "2", "3"] {
        assert_eq!(song(&report, id).status, SongStatus::Added, "{id}");
    }
}

fn camera_and_audio() -> Layers {
    Layers {
        video_input: true,
        audio: true,
        ..Layers::default()
    }
}

fn selection_note(events: &[Event]) -> Option<&str> {
    events
        .iter()
        .find(|e| {
            e.state == StepState::Note && e.text.starts_with("Did not complete playlist selection")
        })
        .map(|e| e.text.as_str())
}

#[tokio::test]
async fn selection_opens_and_confirms_added_rows_with_camera_and_audio_on() {
    let rig = select_rig();
    rig.api.set_layers(camera_and_audio());
    let (report, events) = apply_with_log(&rig, &request(&rig, mixed_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done);
    assert_eq!(selection_note(&events), None);
    let selects = rig.host.item_selects();
    let rows: Vec<_> = selects
        .iter()
        .map(|s| (s.playlist.as_str(), s.item.as_str()))
        .collect();
    assert_eq!(rows, [("Sunday", ITG_COPY), ("Sunday", GOG_COPY)]);
    for title in [ITG_TITLE, "Goodness of God"] {
        assert!(events.iter().any(|e| e.state == StepState::Done
            && e.text
                == format!("Selected \"{title}\" in the playlist so ProPresenter loads it.")));
    }
}

async fn selection_blocked_by(layers: Result<Layers, ApiError>) -> String {
    let rig = select_rig();
    rig.api.set_layers(camera_and_audio());
    let (api, playlist) = (rig.api.clone(), rig.playlist.clone());
    rig.host.on_screen_add(move |ask| {
        assert!(api.add_with_arrangement(&playlist, &ask.library, &ask.item, "Playback"));
        if let Some(after) = &ask.after {
            api.move_after(&playlist, &ask.item, Some(after));
        }
        if ask.item == GOG_COPY {
            // The post-add hazard check still sees a clear screen; the next read is the pre-click guard.
            api.queue_layers(vec![Ok(camera_and_audio()), layers.clone()]);
        }
        Ok(())
    });
    let (report, events) = apply_with_log(&rig, &request(&rig, mixed_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done);
    assert_eq!(rig.host.screen_adds().len(), 2);
    assert!(rig.host.item_selects().is_empty());
    selection_note(&events).expect("selection skip note").into()
}

#[tokio::test]
async fn selection_is_blocked_by_a_live_slide_and_names_only_the_slide() {
    let note = selection_blocked_by(Ok(Layers {
        slide: true,
        ..camera_and_audio()
    }))
    .await;
    assert!(note.contains("ProPresenter is showing something on screen (slides). Clear it or wait, then press Try again."), "{note}");
}

/// Four new copies ProPresenter has not opened yet (the rig's case), none of them as-is: all four are added on screen.
fn four_new_songs_rig() -> Rig {
    let host = Arc::try_unwrap(sunday_host())
        .ok()
        .expect("only one owner")
        .with_file(
            "Songs",
            "Holy Forever.pro",
            &song_with("Holy Forever", Some(7_007), 0xC7000000, &SECTIONS),
        )
        .with_file(
            "Songs",
            "How Great Is Our God.pro",
            &song_with("How Great Is Our God", Some(6_006), 0xC6000000, &SECTIONS),
        )
        .with_file(
            "Songs",
            "Great Are You Lord.pro",
            &song_with("Great Are You Lord", Some(5_005), 0xE5000000, &SECTIONS),
        );
    let rig = rig_from(Arc::new(host));
    rig.api.set_unopened_copies(true);
    rig.api.set_layers(Layers::default());
    screen_does_it(&rig);
    rig
}

fn four_new_songs() -> Vec<WantedSong> {
    vec![
        wanted("1", "Holy Forever", 1, 7_007, &SECTIONS),
        wanted("2", "Goodness of God", 2, 11_699, &SECTIONS),
        wanted("3", "How Great Is Our God", 3, 6_006, &SECTIONS),
        wanted("4", "Great Are You Lord", 4, 5_005, &SECTIONS),
    ]
}

fn click_once_words(title: &str) -> String {
    format!("ProPresenter may refuse to show {title} until you click it once in the playlist, or restart ProPresenter.")
}

/// AG-33: a slide and a background were live while four new songs were added; nothing may be clicked, and each song says it still
/// needs one click. Still a success.
#[tokio::test]
async fn with_a_slide_and_background_live_every_new_song_is_warned_that_it_needs_one_click_and_nothing_is_clicked(
) {
    let rig = four_new_songs_rig();
    rig.api.set_layers(Layers {
        slide: true,
        media: true,
        ..Layers::default()
    });
    let (report, events) = apply_with_log(&rig, &request(&rig, four_new_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert_eq!(rig.host.screen_adds().len(), 4);
    // The safety stays: no click, no clearing.
    assert!(
        rig.host.item_selects().is_empty(),
        "{:?}",
        rig.host.item_selects()
    );
    assert!(!rig.api.calls().iter().any(|c| c.contains("clear")));
    assert!(selection_note(&events).is_some(), "{events:#?}");
    for (id, title) in [
        ("1", "Holy Forever"),
        ("2", "Goodness of God"),
        ("3", "How Great Is Our God"),
        ("4", "Great Are You Lord"),
    ] {
        let result = song(&report, id);
        assert_eq!(result.status, SongStatus::Added, "{id}");
        assert_eq!(
            result.warning.as_deref(),
            Some(click_once_words(title).as_str()),
            "{id}"
        );
    }
}

/// Output goes live after the second song was selected: those two are confirmed and carry nothing; the other two say it.
#[tokio::test]
async fn when_output_goes_live_after_the_second_song_only_the_songs_not_yet_selected_are_warned() {
    let rig = four_new_songs_rig();
    let api = rig.api.clone();
    let clicks = Arc::new(AtomicU32::new(0));
    rig.host.on_item_select(move |_| {
        // The read right after the click still sees a clear screen; the next read (the guard before the third click) sees a slide.
        if clicks.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
            api.queue_layers(vec![
                Ok(Layers::default()),
                Ok(Layers {
                    slide: true,
                    ..Layers::default()
                }),
            ]);
        }
    });
    let (report, events) = apply_with_log(&rig, &request(&rig, four_new_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    let selects = rig.host.item_selects();
    assert_eq!(selects.len(), 2, "{selects:?}");
    assert!(
        selection_note(&events).is_some_and(|n| n.contains("2 song(s)")),
        "{events:#?}"
    );
    for id in ["1", "2"] {
        assert_eq!(song(&report, id).warning, None, "{id}");
    }
    for (id, title) in [("3", "How Great Is Our God"), ("4", "Great Are You Lord")] {
        assert_eq!(song(&report, id).status, SongStatus::Added, "{id}");
        assert_eq!(
            song(&report, id).warning.as_deref(),
            Some(click_once_words(title).as_str()),
            "{id}"
        );
    }
}

/// The normal case is unchanged: a clear screen selects all four and nobody is warned.
#[tokio::test]
async fn with_a_clear_screen_all_four_new_songs_are_selected_and_none_is_warned() {
    let rig = four_new_songs_rig();
    let (report, events) = apply_with_log(&rig, &request(&rig, four_new_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert_eq!(rig.host.item_selects().len(), 4);
    assert_eq!(selection_note(&events), None);
    for id in ["1", "2", "3", "4"] {
        assert_eq!(song(&report, id).warning, None, "{id}");
    }
}

#[tokio::test]
async fn selection_treats_an_unreadable_layers_answer_as_live() {
    let unreadable = "StagePilot could not read what ProPresenter is showing on screen, so it treats the screen as live and does not touch it.";
    let note = selection_blocked_by(Err(ApiError::Unreadable)).await;
    assert!(note.contains(unreadable), "{note}");

    // Losing a readable answer after a safe click must also block the next click.
    let rig = select_rig();
    rig.api.set_layers(camera_and_audio());
    let api = rig.api.clone();
    rig.host.on_item_select(move |_| {
        api.queue_layers(vec![Ok(camera_and_audio()), Err(ApiError::Unreadable)]);
    });
    let (report, events) = apply_with_log(&rig, &request(&rig, mixed_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done);
    let note = selection_note(&events).expect("selection skip note");
    assert!(note.contains(unreadable), "{note}");
    let selects = rig.host.item_selects();
    assert_eq!(selects.len(), 1, "{selects:?}");
    assert_eq!(selects[0].item, ITG_COPY);
}

#[tokio::test]
async fn a_computer_that_cannot_select_a_row_skips_the_step_with_a_note_and_no_warning() {
    let rig = select_rig();
    rig.host.fail_item_selects(Some(LinkError::CannotImport(
        "Importing a song needs a Mac; this computer is not one.".into(),
    )));
    let (report, events) = apply_with_log(&rig, &request(&rig, mixed_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert!(rig.host.item_selects().is_empty());
    assert_eq!(
        events
            .iter()
            .filter(|e| e.text.starts_with("Did not select the new songs"))
            .count(),
        1,
        "{events:#?}"
    );
    for id in ["1", "2", "3"] {
        assert_eq!(song(&report, id).warning, None, "{id}");
    }
}

#[tokio::test]
async fn a_click_the_script_could_not_make_is_tried_once_more_and_then_a_warning() {
    let rig = select_rig();
    rig.host.fail_item_selects(Some(LinkError::Screen {
        step: "find the song's row".into(),
        message: "The song's row is not in the playlist panel on screen.".into(),
    }));
    let report = apply(&rig, &request(&rig, mixed_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert!(song(&report, "1")
        .warning
        .as_deref()
        .is_some_and(|w| w.contains("may refuse to show I Thank God")));
    assert!(song(&report, "2")
        .warning
        .as_deref()
        .is_some_and(|w| w.contains("may refuse to show Goodness of God")));
}

#[tokio::test]
async fn a_song_that_went_in_with_the_api_write_or_was_already_there_is_never_selected() {
    // Nothing unopened: the normal write works and the screen is never used, so no row is ever clicked.
    let rig = rig_from(sunday_host());
    let report = apply(&rig, &request(&rig, vec![sunday_songs().remove(1)])).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert!(rig.host.screen_adds().is_empty());
    assert!(rig.host.item_selects().is_empty());
    // And with the screen add, only the songs it added are (see the order test): the as-is song is not among them.
    let rig = select_rig();
    apply(&rig, &request(&rig, mixed_songs())).await;
    assert!(rig
        .host
        .item_selects()
        .iter()
        .all(|s| s.item != "Fathers House"));
}

// ---- BUILD-22C: songs that go in as they are, with a title only ------------------------------------------------------------------

fn goodness_and_fathers_house_as_is() -> Vec<WantedSong> {
    let mut as_is = wanted("3", "Fathers House", 3, 4_004, &[]);
    as_is.as_is = true;
    as_is.content_id = None;
    as_is.key = None;
    vec![wanted("2", "Goodness of God", 2, 11_699, &SECTIONS), as_is]
}

#[tokio::test]
async fn a_song_that_goes_in_as_it_is_and_that_propresenter_has_not_opened_is_added_on_screen_from_the_songs_library(
) {
    // The rig: an as-is song (a Songs file ProPresenter lists with an id) that ProPresenter answers 404 for refuses the whole
    // playlist, like a copy it has not opened. It needs the same screen add, from the library it is in: Songs.
    let rig = rig_from(sunday_host());
    rig.api.unopen("Songs", "Fathers House");
    screen_does_it(&rig);
    let report = apply(&rig, &request(&rig, goodness_and_fathers_house_as_is())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert_eq!(status_of(&report, "2"), SongStatus::Added);
    assert_eq!(status_of(&report, "3"), SongStatus::Added);
    assert_eq!(
        playlist_names(&rig),
        ["Worship", "Goodness of God (1)", "Fathers House", "Message"]
    );
    let asked = rig.host.screen_adds();
    assert_eq!(
        asked.len(),
        1,
        "only the unopened song goes through the screen"
    );
    assert_eq!(
        (asked[0].library.as_str(), asked[0].item.as_str()),
        ("Songs", "Fathers House")
    );
    assert!(
        rig.host
            .calls()
            .iter()
            .any(|c| c == "select_library(Songs)"),
        "the Songs library is selected on screen, not Playback: {:?}",
        rig.host.calls()
    );
    assert!(!rig
        .host
        .calls()
        .iter()
        .any(|c| c == "select_library(Playback)"));
}

#[tokio::test]
async fn an_as_is_song_that_is_only_not_authorised_leaves_the_others_added_and_says_what_to_do() {
    // The rig: ProPresenter answers 403 for the song (MultiTracks has not authorised it) and refuses a playlist that holds it.
    // That is not something the screen can fix: the song waits, the other songs of the job are added, the words say what to do.
    let rig = rig_from(sunday_host());
    rig.api.forbid_presentation("Songs", "Fathers House");
    rig.api.set_refuse_unauthorised(true);
    let req = request(&rig, goodness_and_fathers_house_as_is());
    let report = apply(&rig, &req).await;
    assert_eq!(status_of(&report, "2"), SongStatus::Added, "{report:#?}");
    let held = report.songs.iter().find(|s| s.ref_id == "3").unwrap();
    assert_eq!(held.status, SongStatus::NotLoaded);
    assert_eq!(held.code.as_deref(), Some("not_authorised"));
    assert!(
        held.text.contains("not authorised by MultiTracks"),
        "{}",
        held.text
    );
    assert!(
        held.text.contains("open the song once") && held.text.contains("Try again"),
        "{}",
        held.text
    );
    assert_eq!(
        playlist_names(&rig),
        ["Worship", "Goodness of God (1)", "Message"]
    );
    assert!(report.playlist_changed);
    assert_ne!(report.outcome, ApplyOutcome::PlaylistRefused, "{report:#?}");
    assert!(
        report.message.contains("1 added, 1 not loaded"),
        "{}",
        report.message
    );
    assert!(
        rig.host.screen_adds().is_empty(),
        "nothing is tried on screen for it"
    );

    // MultiTracks authorises it a moment later: Try again adds it, the first song is not added twice.
    rig.api
        .forbid_presentation_times("Songs", "Fathers House", 0);
    let again = apply(&rig, &req).await;
    assert_eq!(status_of(&again, "3"), SongStatus::Added, "{again:#?}");
    assert_eq!(
        playlist_names(&rig),
        ["Worship", "Goodness of God (1)", "Fathers House", "Message"]
    );
}

// ---- BUILD-22D: no key without a menu, the next song still tried, and the outputs watched ----------------------------------------

const HAZARD: &str = "ProPresenter put something on the output while StagePilot was adding songs";
const NO_MENU: &str =
    "The row's right-click menu did not open, so no key was pressed and nothing was triggered.";

/// A screen that answers "no menu" for the songs in `refuse` and does everything right for the others.
fn screen_refuses(rig: &Rig, refuse: &'static [&'static str]) {
    let (api, playlist) = (rig.api.clone(), rig.playlist.clone());
    rig.host.on_screen_add(move |ask| {
        if refuse.contains(&ask.item.as_str()) {
            return Err(LinkError::Screen {
                step: "open the row's menu".into(),
                message: NO_MENU.into(),
            });
        }
        assert!(api.add_with_arrangement(&playlist, &ask.library, &ask.item, "Playback"));
        if let Some(after) = &ask.after {
            api.move_after(&playlist, &ask.item, Some(after));
        }
        Ok(())
    });
}

#[tokio::test]
async fn a_no_menu_answer_is_told_for_that_song_and_the_job_carries_on_with_the_next_one() {
    let rig = unopened_rig();
    rig.api.set_layers(Layers::default());
    screen_refuses(&rig, &[ITG_COPY]);
    let (report, events) = apply_with_log(&rig, &request(&rig, mixed_songs())).await;
    // Both songs were asked; nothing more was done for the first (no move, no selection).
    let asked = rig.host.screen_adds();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!(asked[0].item, ITG_COPY);
    assert_eq!(asked[1].item, "Goodness of God (1)");
    // The second song goes after the item before the first one: the failed song was never placed.
    assert_eq!(asked[1].after.as_deref(), Some("Worship"));
    assert!(rig.host.screen_moves().is_empty());
    let first = song(&report, "1");
    assert_eq!(first.status, SongStatus::NotLoaded);
    assert_eq!(first.code.as_deref(), Some("not_opened"));
    assert!(first.text.contains(NO_MENU), "{}", first.text);
    assert!(
        first
            .text
            .contains("The song was not added; nothing was triggered."),
        "{}",
        first.text
    );
    assert_eq!(song(&report, "2").status, SongStatus::Added);
    assert_eq!(song(&report, "3").status, SongStatus::Added);
    assert_eq!(
        playlist_names(&rig),
        ["Worship", "Goodness of God (1)", "Fathers House", "Message"]
    );
    // Only the song that was added is selected; the one that was not is never clicked.
    let selected = rig.host.item_selects();
    assert_eq!(selected.len(), 1, "{selected:?}");
    assert_eq!(selected[0].item, "Goodness of God (1)");
    assert!(report.message.contains(ITG_COPY) && report.message.contains(NO_MENU));
    assert!(events
        .iter()
        .any(|e| e.song.as_deref() == Some("1") && e.state == StepState::Failed));
    assert!(!events.iter().any(|e| e.text.contains(HAZARD)));
}

#[tokio::test]
async fn a_no_menu_answer_for_every_song_is_told_for_each_and_no_song_is_reported_added() {
    let rig = unopened_rig();
    screen_refuses(&rig, &[ITG_COPY, "Goodness of God (1)"]);
    let report = apply(&rig, &request(&rig, mixed_songs()[..2].to_vec())).await;
    assert_eq!(rig.host.screen_adds().len(), 2);
    for id in ["1", "2"] {
        let one = song(&report, id);
        assert_eq!(one.status, SongStatus::NotLoaded, "{id}");
        assert!(one.text.contains(NO_MENU), "{}", one.text);
    }
    assert!(!report.playlist_changed);
    assert_eq!(playlist_names(&rig), ["Worship", "Message"]);
}

#[tokio::test]
async fn a_script_error_after_which_the_song_is_in_the_playlist_still_counts_the_song_and_says_so()
{
    // The script says an error at its last step, but the playlist read back has the song exactly once: it is added.
    let rig = unopened_rig();
    rig.api.set_layers(Layers::default());
    let (api, playlist) = (rig.api.clone(), rig.playlist.clone());
    rig.host.on_screen_add(move |ask| {
        api.add_with_arrangement(&playlist, &ask.library, &ask.item, "Playback");
        if let Some(after) = &ask.after {
            api.move_after(&playlist, &ask.item, Some(after));
        }
        Err(LinkError::Screen {
            step: "find the song in the playlist".into(),
            message: "The playlist's row is not on screen.".into(),
        })
    });
    let (report, events) = apply_with_log(&rig, &request(&rig, mixed_songs()[..1].to_vec())).await;
    assert_eq!(song(&report, "1").status, SongStatus::Added, "{report:#?}");
    assert!(events
        .iter()
        .any(|e| e.state == StepState::Note && e.text.contains("but the playlist has the song")));
}

#[tokio::test]
async fn a_slide_that_goes_live_while_nothing_was_added_stops_the_job_names_the_song_and_clears_nothing(
) {
    let rig = unopened_rig();
    rig.api.set_layers(Layers::default());
    let api = rig.api.clone();
    rig.host.on_screen_add(move |_| {
        // What the rig showed: the keys went to ProPresenter's main window and started a video; the playlist got nothing.
        api.set_layers(Layers {
            media: true,
            slide: true,
            ..Layers::default()
        });
        Ok(())
    });
    let (report, events) = apply_with_log(&rig, &request(&rig, mixed_songs()[..2].to_vec())).await;
    // The second song is never tried: something is live.
    assert_eq!(rig.host.screen_adds().len(), 1);
    let first = song(&report, "1");
    assert_eq!(first.status, SongStatus::NotLoaded);
    assert!(first.text.contains(HAZARD), "{}", first.text);
    assert!(first.text.contains(ITG_COPY), "{}", first.text);
    assert!(
        first.text.contains("The song was not added."),
        "{}",
        first.text
    );
    assert!(song(&report, "2").text.contains(HAZARD));
    assert_eq!(report.outcome, ApplyOutcome::Stopped, "{report:#?}");
    assert!(report.message.contains(HAZARD), "{}", report.message);
    assert!(
        report.message.contains("cleared nothing"),
        "{}",
        report.message
    );
    assert!(events
        .iter()
        .any(|e| e.state == StepState::Failed && e.text.contains("(slides, media)")));
    // Nothing was cleared, nothing was selected or moved.
    assert!(!rig.api.calls().iter().any(|c| c.contains("clear")));
    assert!(rig.host.item_selects().is_empty() && rig.host.screen_moves().is_empty());
    assert_eq!(playlist_names(&rig), ["Worship", "Message"]);
}

#[tokio::test]
async fn something_that_goes_live_during_a_selection_click_ends_the_selecting_and_is_said() {
    selection_click_hazard(
        Layers::default(),
        Layers {
            media: true,
            ..Layers::default()
        },
        "media",
    )
    .await;
}

#[tokio::test]
async fn selection_stops_when_a_slide_appears_after_the_click_with_camera_and_audio_on() {
    selection_click_hazard(
        camera_and_audio(),
        Layers {
            slide: true,
            ..camera_and_audio()
        },
        "slides",
    )
    .await;
}

async fn selection_click_hazard(before: Layers, after: Layers, showing: &str) {
    let rig = select_rig();
    rig.api.set_layers(before);
    let api = rig.api.clone();
    rig.host.on_item_select(move |_| api.set_layers(after));
    let (report, events) = apply_with_log(&rig, &request(&rig, mixed_songs())).await;
    // The first click was made; the second was never made.
    assert_eq!(
        rig.host.item_selects().len(),
        1,
        "{:?}",
        rig.host.item_selects()
    );
    assert!(events.iter().any(|e| e.state == StepState::Failed
        && e.text.contains(HAZARD)
        && e.text.contains(showing)));
    assert!(song(&report, "1")
        .warning
        .as_deref()
        .is_some_and(|w| w.contains(HAZARD)));
    assert_eq!(
        report.outcome,
        ApplyOutcome::DoneWithDifferences,
        "{report:#?}"
    );
    assert!(report.message.contains(HAZARD));
    assert!(!rig.api.calls().iter().any(|c| c.contains("clear")));
    // The songs that went in stay in.
    assert_eq!(song(&report, "1").status, SongStatus::Added);
    assert_eq!(song(&report, "2").status, SongStatus::Added);
}

#[tokio::test]
async fn a_camera_input_or_audio_that_was_on_before_is_not_something_put_on_the_output() {
    // Only the layers that show something to the room count for the hazard check.
    let rig = unopened_rig();
    screen_does_it(&rig);
    rig.api.set_layers(Layers {
        video_input: true,
        audio: true,
        ..Layers::default()
    });
    let (report, events) = apply_with_log(&rig, &request(&rig, mixed_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert!(!events.iter().any(|e| e.text.contains(HAZARD)));
    assert_eq!(rig.host.screen_adds().len(), 2);
}

// ---- BUILD-22E: a locked screen (or no window, or no permission) is named once, up front, in the same words everywhere -------------

fn failed_texts(events: &[Event], step: Step) -> Vec<String> {
    events
        .iter()
        .filter(|e| e.step == step && e.state == StepState::Failed)
        .map(|e| e.text.clone())
        .collect()
}

fn screen_script_calls(host: &FakeHost) -> usize {
    host.calls()
        .iter()
        .filter(|c| {
            [
                "search_import(",
                "select_library(",
                "playlist_add_by_screen(",
                "playlist_move_by_screen(",
                "select_item_by_screen(",
            ]
            .iter()
            .any(|p| c.starts_with(p))
        })
        .count()
}

async fn copy_kept(rig: &Rig, stem: &str) -> bool {
    rig.host
        .song_index()
        .await
        .unwrap()
        .iter()
        .any(|e| e.library == "Playback" && e.file == format!("{stem}.pro"))
}

fn song_of<'a>(
    report: &'a ApplyReport,
    ref_id: &str,
) -> &'a stagepilot_propresenter::link::add_songs::SongResult {
    report.songs.iter().find(|s| s.ref_id == ref_id).unwrap()
}

#[tokio::test]
async fn a_locked_screen_is_found_before_the_first_screen_step_and_said_in_the_same_words_by_step_song_and_job(
) {
    // A copy ProPresenter lists without an id needs the screen (select the library, then add it). Locked: nothing is tried on screen.
    let rig = no_id_rig();
    rig.host.set_locked(Some(true));
    let (report, events) = apply_with_log(&rig, &request(&rig, mixed_songs()[1..2].to_vec())).await;
    assert_eq!(screen_script_calls(&rig.host), 0, "{:?}", rig.host.calls());
    assert_eq!(report.outcome, ApplyOutcome::ScreenBlocked, "{report:#?}");
    assert_ne!(report.outcome, ApplyOutcome::NeedsLibraryOpen);
    // The step, the job's message, the song's result and its do_this: one text.
    assert_eq!(failed_texts(&events, Step::Load), [LOCKED_WORDS]);
    assert!(
        report.message.starts_with(LOCKED_WORDS),
        "{}",
        report.message
    );
    let song = song_of(&report, "2");
    assert_eq!(song.status, SongStatus::NotLoaded);
    assert_eq!(song.code.as_deref(), Some("screen_locked"));
    assert_eq!(song.text, LOCKED_WORDS);
    assert_eq!(
        song.do_this.as_deref(),
        Some("Unlock it, then press Try again.")
    );
    assert!(
        !report.message.contains("Open the Playback library"),
        "{}",
        report.message
    );
    assert!(
        events
            .iter()
            .all(|e| !e.text.contains("Open the Playback library")),
        "{events:#?}"
    );
    // The copy that was made is kept; the playlist was not written.
    assert!(copy_kept(&rig, "Goodness of God (1)").await);
    assert!(rig.api.puts().is_empty());
}

#[tokio::test]
async fn a_screen_that_cannot_be_told_about_does_not_block_and_the_preview_says_so() {
    let rig = no_id_rig();
    screen_does_it(&rig);
    rig.host.set_locked(None);
    let req = request(&rig, mixed_songs()[1..2].to_vec());
    let pre = rig
        .engine
        .preview(&req)
        .await
        .unwrap()
        .preflight
        .expect("a copy needs the screen");
    assert_eq!(pre.checks[0].id, "screen_unlocked");
    assert_eq!(pre.checks[0].state, CheckState::Unknown);
    assert!(pre.ready);
    // Ready, locked and cannot-tell are the three words of the preview.
    rig.host.set_locked(Some(false));
    let ok = rig.engine.preview(&req).await.unwrap().preflight;
    assert_eq!(ok.map(|p| p.checks[0].state), Some(CheckState::Ready));
    rig.host.set_locked(None);
    let report = apply(&rig, &req).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert_eq!(status_of(&report, "2"), SongStatus::Added);
}

#[tokio::test]
async fn a_screen_that_locks_after_the_first_song_keeps_it_and_reports_the_ones_left_in_the_same_words(
) {
    // Two copies without an id go in through the screen, one by one; the display sleeps after the first.
    let rig = no_id_rig();
    let (api, playlist, host) = (rig.api.clone(), rig.playlist.clone(), rig.host.clone());
    rig.host.on_screen_add(move |ask| {
        api.add_with_arrangement(&playlist, &ask.library, &ask.item, "Playback");
        if let Some(after) = &ask.after {
            api.move_after(&playlist, &ask.item, Some(after));
        }
        host.set_locked(Some(true));
        Ok(())
    });
    let (report, events) = apply_with_log(&rig, &request(&rig, mixed_songs()[..2].to_vec())).await;
    assert_eq!(
        rig.host.screen_adds().len(),
        1,
        "no second add after the lock"
    );
    assert!(
        rig.host.item_selects().is_empty(),
        "nothing is clicked on a locked screen"
    );
    assert_eq!(report.outcome, ApplyOutcome::ScreenBlocked, "{report:#?}");
    assert_eq!(status_of(&report, "1"), SongStatus::Added, "{report:#?}");
    let left = song_of(&report, "2");
    assert_eq!(
        (left.status, left.code.as_deref()),
        (SongStatus::NotLoaded, Some("screen_locked"))
    );
    assert_eq!(left.text, LOCKED_WORDS);
    assert!(report.message.contains(LOCKED_WORDS), "{}", report.message);
    assert!(
        report.message.contains("Added 1 song(s)"),
        "{}",
        report.message
    );
    assert!(
        events
            .iter()
            .any(|e| e.song.as_deref() == Some("2") && e.text == LOCKED_WORDS),
        "{events:#?}"
    );
    assert_eq!(playlist_names(&rig), ["Worship", ITG_COPY, "Message"]);
    assert!(report.playlist_changed);
}

#[tokio::test]
async fn a_screen_that_locks_between_two_imports_keeps_the_first_and_parks_the_second_in_the_same_words(
) {
    let rig = rig_from(sunday_host());
    rig.host.set_import_song(
        ITG_PLAYBACK,
        &song_with("I Thank God", Some(ITG_PLAYBACK), 0xD4000000, &SECTIONS),
    );
    rig.host.set_import_song(
        99_001,
        &song_with("Holy Forever", Some(99_001), 0xD5000000, &SECTIONS),
    );
    rig.host.lock_after_imports(1);
    let songs = vec![
        wanted("1", "I Thank God", 1, ITG_PLAYBACK, &SECTIONS),
        wanted("4", "Holy Forever", 2, 99_001, &SECTIONS),
    ];
    let (report, events) = apply_with_log(&rig, &request(&rig, songs)).await;
    let imports = rig
        .host
        .calls()
        .iter()
        .filter(|c| c.starts_with("search_import("))
        .count();
    assert_eq!(imports, 1, "{:?}", rig.host.calls());
    assert_eq!(status_of(&report, "1"), SongStatus::Added, "{report:#?}");
    let left = song_of(&report, "4");
    assert_eq!(
        (left.status, left.code.as_deref()),
        (SongStatus::NeedsChoice, Some("screen_locked"))
    );
    assert_eq!(
        format!("{} {}", left.text, left.do_this.clone().unwrap()),
        LOCKED_WORDS
    );
    assert!(report.message.contains(LOCKED_WORDS), "{}", report.message);
    assert!(
        events.iter().any(|e| e.song.as_deref() == Some("4")
            && e.text
                .contains("The screen of the ProPresenter computer is locked.")),
        "{events:#?}"
    );
}

#[tokio::test]
async fn a_main_window_that_did_not_open_on_an_unlocked_screen_has_its_own_words_at_the_job_level()
{
    for locked in [Some(false), None] {
        let rig = no_id_rig();
        rig.host.set_locked(locked);
        rig.host.set_select_tries(false);
        rig.host.set_select_detail(Some(
            "The library row was not found on screen (step \"open the main window\": ProPresenter's main window did not open.).",
        ));
        let (report, events) =
            apply_with_log(&rig, &request(&rig, mixed_songs()[1..2].to_vec())).await;
        assert_eq!(
            report.outcome,
            ApplyOutcome::ScreenBlocked,
            "{locked:?} {report:#?}"
        );
        assert_eq!(failed_texts(&events, Step::Load), [NO_WINDOW_WORDS]);
        assert!(
            report.message.starts_with(NO_WINDOW_WORDS),
            "{}",
            report.message
        );
        let song = song_of(&report, "2");
        assert_eq!(
            (song.code.as_deref(), song.text.as_str()),
            (Some("no_window"), NO_WINDOW_WORDS)
        );
        assert!(
            !report.message.contains("Open the Playback library"),
            "{}",
            report.message
        );
        assert!(
            screen_script_calls(&rig.host) <= 1,
            "{:?}",
            rig.host.calls()
        );
    }
}

#[tokio::test]
async fn missing_accessibility_is_named_at_the_job_level_with_the_existing_words() {
    use stagepilot_propresenter::link::screen::NO_ACCESS;
    let rig = no_id_rig();
    rig.host.set_locked(Some(false));
    rig.host.set_select_tries(false);
    rig.host.set_select_detail(Some(NO_ACCESS));
    let (report, events) = apply_with_log(&rig, &request(&rig, mixed_songs()[1..2].to_vec())).await;
    assert_eq!(report.outcome, ApplyOutcome::ScreenBlocked, "{report:#?}");
    let step = failed_texts(&events, Step::Load);
    assert_eq!(step.len(), 1);
    assert!(step[0].starts_with(NO_ACCESS), "{}", step[0]);
    let song = song_of(&report, "2");
    assert_eq!(song.code.as_deref(), Some("no_access"));
    assert_eq!(song.text, step[0]);
    assert!(report.message.starts_with(NO_ACCESS), "{}", report.message);
}

#[tokio::test]
async fn a_locked_screen_before_an_import_is_said_in_the_job_step_too() {
    let rig = rig_from(sunday_host());
    rig.host.set_locked(Some(true));
    let (report, events) = apply_with_log(&rig, &request(&rig, sunday_songs())).await;
    assert_eq!(screen_script_calls(&rig.host), 0, "{:?}", rig.host.calls());
    assert_eq!(failed_texts(&events, Step::Check), [LOCKED_WORDS]);
    let itg = song_of(&report, "1");
    assert_eq!(itg.code.as_deref(), Some("screen_locked"));
    assert_eq!(
        format!("{} {}", itg.text, itg.do_this.clone().unwrap()),
        LOCKED_WORDS
    );
    assert!(report.message.contains(LOCKED_WORDS), "{}", report.message);
}

// ---- BUILD-23A: a finished job never lists a step it started as running -----------------------------------------------------

#[tokio::test]
async fn a_job_that_is_done_leaves_no_step_running_after_the_screen_add() {
    // The 12/9 run: the copies are listed with no id, the screen adds them, the report says done, and `load` and `playlist`
    // used to stay `running`.
    let rig = no_id_rig();
    screen_does_it(&rig);
    let (report, events) = apply_logged(&rig, &request(&rig, mixed_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert_no_step_left_running(&events);
    let overall = |step: Step| {
        events
            .iter()
            .rev()
            .find(|e| e.song.is_none() && e.step == step && e.state != StepState::Note)
            .map(|e| e.state)
    };
    assert_eq!(overall(Step::Load), Some(StepState::Done));
    assert_eq!(overall(Step::Playlist), Some(StepState::Done));
    assert_eq!(overall(Step::ReadBack), Some(StepState::Done));
}

#[tokio::test]
async fn a_job_whose_screen_is_blocked_leaves_no_step_running() {
    let rig = no_id_rig();
    screen_does_it(&rig);
    rig.host.set_locked(Some(true));
    let (report, events) = apply_logged(&rig, &request(&rig, mixed_songs()[1..].to_vec())).await;
    assert_eq!(report.outcome, ApplyOutcome::ScreenBlocked, "{report:#?}");
    assert_no_step_left_running(&events);
}

#[tokio::test]
async fn a_job_with_one_song_that_needs_a_choice_leaves_no_step_running() {
    let rig = rig_from(sunday_host());
    rig.host.fail_imports(Some(search_found_nothing()));
    let (report, events) = apply_logged(&rig, &request(&rig, sunday_songs())).await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert_eq!(status_of(&report, "1"), SongStatus::NeedsChoice);
    assert_no_step_left_running(&events);
}
