//! ProPresenter keeps a song it has opened in memory by its file name (AG-36): a new copy never gets a name that was used before, a copy
//! that ProPresenter plays as an older file is made again or not added, and such an item is never followed.

use serde_json::{json, Value};
use stagepilot_propresenter::follow::binding::MemoryBindingStore;
use stagepilot_propresenter::follow::prepare::{
    Preparer, Readiness, SongInput, OLD_COPY_ADVICE, OLD_COPY_OPEN,
};
use stagepilot_propresenter::follow::{LyricCue, Section};
use stagepilot_propresenter::link::add_songs::{
    AddSongs, ApplyOutcome, ApplyReport, Event, Guard, Place, PlanRequest, Progress, SongAction,
    SongStatus, Timing, WantedSong, OLD_COPY_CODE,
};
use stagepilot_propresenter::link::api::fake::{entry_uuid, FakeApi, Loading};
use stagepilot_propresenter::link::fake::FakeHost;
use stagepilot_propresenter::pro_file::synthetic::SyntheticSong;
use stagepilot_propresenter::pro_file::{presentation_uuid, with_presentation_uuid, Song};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// A made-up song; the arrangement plays `order`.
fn song(name: &str, order: &[usize]) -> Vec<u8> {
    SyntheticSong::new("Harbour")
        .id(1001)
        .seed(0xA100_0000)
        .group_with_blanks("", &[None])
        .group("Verse 1", &["v one", "v two"])
        .group("Chorus", &["c one", "c two"])
        .group("Bridge", &["b one"])
        .arrangement(name, order)
        .selected(0)
        .build()
}

fn wanted(names: &[&str]) -> WantedSong {
    WantedSong {
        ref_id: "1".into(),
        title: "Harbour".into(),
        position: 1,
        content_id: Some(1001),
        content_type_id: None,
        key: None,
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
struct Log(Mutex<Vec<String>>);

impl Progress for Log {
    fn event(&self, event: Event) {
        self.0.lock().unwrap().push(event.text);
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
    playlist: String,
    backups: tempfile::TempDir,
}

/// The song in Songs, and `copies` of an old arrangement in Playback that ProPresenter has open and that are then removed in Finder.
fn rig(copies: &[&str], lists_removed: bool) -> Rig {
    let mut host =
        FakeHost::new().with_file("Songs", "Harbour.pro", &song("Full", &[0, 1, 2, 3, 2]));
    host = host.with_library("Playback");
    for name in copies {
        host = host.with_file(
            "Playback",
            &format!("{name}.pro"),
            &song("Playback", &[0, 1]),
        );
    }
    let host = Arc::new(host);
    let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
    api.keep_open_files(lists_removed);
    for name in copies {
        host.change_file("Playback", &format!("{name}.pro"), None);
    }
    let playlist = api.add_playlist("Sunday", None, vec![FakeApi::header_item("Worship", 0.2)]);
    Rig {
        host,
        api,
        playlist,
        backups: tempfile::tempdir().unwrap(),
    }
}

impl Rig {
    fn engine(&self) -> AddSongs {
        static N: AtomicU32 = AtomicU32::new(0);
        AddSongs::new(
            self.host.clone(),
            self.api.clone(),
            self.backups.path().to_path_buf(),
            Arc::new(|| 1_800_000_000),
            Arc::new(|| {
                let i = N.fetch_add(1, Ordering::SeqCst) + 1;
                format!("DDDDDDDD-0000-4000-8000-{i:012X}")
            }),
        )
        .with_timing(Timing::quick())
    }

    fn request(&self) -> PlanRequest {
        PlanRequest {
            songs: vec![wanted(&["Count Off", "Verse 1", "Chorus", "Bridge"])],
            playlist_id: self.playlist.clone(),
            place: Place::End,
            sources: Default::default(),
            fallbacks: Default::default(),
        }
    }

    async fn planned_name(&self, engine: &AddSongs) -> String {
        let plan = engine.preview(&self.request()).await.unwrap();
        assert_eq!(plan.songs[0].action, SongAction::Copy);
        plan.songs[0].file.clone().unwrap()
    }

    async fn add(&self) -> (ApplyReport, Vec<String>) {
        let engine = self.engine();
        let request = self.request();
        let plan = engine.preview(&request).await.unwrap();
        let log = Log::default();
        let report = engine
            .apply(&request, &plan.plan_id, &[], &Quiet, &log)
            .await
            .unwrap();
        (report, log.0.into_inner().unwrap())
    }

    fn uuid_in_file(&self, name: &str) -> String {
        let bytes = self.host.file("Playback", &format!("{name}.pro")).unwrap();
        presentation_uuid(&bytes).unwrap()
    }

    fn rows(&self) -> Vec<(String, String)> {
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        self.api
            .stored(&self.playlist)
            .iter()
            .filter(|i| i["type"] == "presentation")
            .map(|i| {
                (
                    text(&i["id"]["name"]),
                    text(&i["presentation_info"]["presentation_uuid"]),
                )
            })
            .collect()
    }
}

#[tokio::test]
async fn a_new_copy_never_gets_the_name_of_a_removed_one() {
    // ProPresenter still lists the removed copy.
    let listed = rig(&["Harbour (1)"], true);
    assert_eq!(listed.planned_name(&listed.engine()).await, "Harbour (2)");
    let (report, _) = listed.add().await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    let uuid = listed.uuid_in_file("Harbour (2)");
    assert_eq!(listed.rows(), [("Harbour (2)".to_string(), uuid)]);

    // It does not, but StagePilot remembers the song.
    let bound = rig(&[], false);
    let engine = bound
        .engine()
        .with_used_names(vec!["HARBOUR (1).pro".into()]);
    assert_eq!(bound.planned_name(&engine).await, "Harbour (2)");

    // Or a playlist backup has it. Names without a number, and files that are no backup, say nothing.
    let saved = rig(&[], false);
    let item = |name: &str| FakeApi::presentation_item("X", name, "Playback", 0.0);
    let backup = json!({"items": [item("Harbour (1)"), item("Harbour"), item("Harbour (3)")]});
    let write = |name: &str, text: &str| std::fs::write(saved.backups.path().join(name), text);
    write("Sunday-20260101-100000.json", &backup.to_string()).unwrap();
    write("Sunday-20260101-110000.json", "{ half").unwrap();
    assert_eq!(saved.planned_name(&saved.engine()).await, "Harbour (4)");

    // Nothing was ever there: the first number.
    let clean = rig(&[], false);
    assert_eq!(clean.planned_name(&clean.engine()).await, "Harbour (1)");
}

#[tokio::test]
async fn a_copy_that_propresenter_plays_as_an_older_file_is_made_again_under_a_new_name() {
    let rig = rig(&["Harbour (1)"], false);
    let (report, log) = rig.add().await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert_eq!(report.songs[0].status, SongStatus::Added);
    assert_eq!(report.songs[0].file.as_deref(), Some("Harbour (2)"));
    assert!(
        log.iter()
            .any(|t| t.contains("made again as \"Harbour (2)\"")),
        "{log:?}"
    );
    let uuid = rig.uuid_in_file("Harbour (2)");
    assert_ne!(uuid, rig.uuid_in_file("Harbour (1)"));
    assert_eq!(rig.rows(), [("Harbour (2)".to_string(), uuid)]);
    // The same song: the arrangement that was asked for is the one that is selected.
    let made = Song::read(&rig.host.file("Playback", "Harbour (2).pro").unwrap()).unwrap();
    let selected = made.selected_arrangement().unwrap();
    assert_eq!(
        made.arrangement_group_names(selected),
        ["", "Verse 1", "Chorus", "Bridge"]
    );

    // The next look finds the good copy in the playlist, not the one ProPresenter has another version of.
    let plan = rig.engine().preview(&rig.request()).await.unwrap();
    assert_eq!(plan.songs[0].file.as_deref(), Some("Harbour (2)"));
    assert!(plan.songs[0].already_in_playlist);
}

#[tokio::test]
async fn when_the_new_name_does_not_help_the_song_is_not_added_and_says_why() {
    let rig = rig(&["Harbour (1)", "Harbour (2)"], false);
    let (report, _) = rig.add().await;
    assert_eq!(report.outcome, ApplyOutcome::Stopped, "{report:#?}");
    let song = &report.songs[0];
    assert_eq!(song.status, SongStatus::Failed);
    assert_eq!(song.code.as_deref(), Some(OLD_COPY_CODE));
    assert!(song.text.contains("Restart ProPresenter"), "{}", song.text);
    assert!(!report.message.contains("all as planned"));
    assert!(rig.rows().is_empty() && rig.api.puts().is_empty());
    // Only once: no third file.
    assert_eq!(rig.host.files_of("Playback").len(), 2);

    // After a restart the copy that is there is used.
    rig.api.restart();
    let (report, _) = rig.add().await;
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    let (name, uuid) = rig.rows().remove(0);
    assert_eq!(uuid, rig.uuid_in_file(&name));
    assert_eq!(rig.host.files_of("Playback").len(), 2);
}

#[tokio::test]
async fn a_row_that_reads_back_as_an_older_file_is_not_reported_as_added() {
    let rig = rig(&[], false);
    let older = "AAAAAAAA-0000-4000-8000-000000000001";
    rig.api.corrupt_reads(Some(Arc::new(move |items| {
        for item in items.iter_mut().filter(|i| i["type"] == "presentation") {
            item["presentation_info"]["presentation_uuid"] = json!(older);
        }
    })));
    let (report, _) = rig.add().await;
    assert_eq!(report.outcome, ApplyOutcome::DoneWithDifferences);
    assert_eq!(report.songs[0].status, SongStatus::Failed);
    assert_eq!(report.songs[0].code.as_deref(), Some(OLD_COPY_CODE));
    assert!(!report.message.contains("all as planned"));
}

// ---- following ------------------------------------------------------------------------------------------------------------

const FILE: &str = "Harbour (1).pro";

fn input() -> SongInput {
    let section = |name: &str, start: f64, end: f64| Section {
        name: name.into(),
        start,
        end,
    };
    let cue = |(time_s, slide): (f64, u32)| LyricCue { time_s, slide };
    SongInput {
        lyric_cue_type_id: None,
        key: "k".into(),
        title: "Harbour".into(),
        playback_song_id: Some(11),
        content_id: Some(1001),
        sections: vec![
            section("Count Off", 0.0, 4.0),
            section("Verse 1", 4.0, 20.0),
            section("Chorus", 20.0, 36.0),
            section("Bridge", 36.0, 44.0),
        ],
        original: Vec::new(),
        cues: [(4.0, 1), (12.0, 2), (20.0, 3), (28.0, 4), (36.0, 5)]
            .map(cue)
            .to_vec(),
    }
}

/// How the song is judged with `item` in the playlist.
async fn judged(host: &Arc<FakeHost>, api: &Arc<FakeApi>, item: Value) -> Readiness {
    // The playlist is the active one because its other song was shown.
    let other = entry_uuid("Songs", "Other.pro");
    let other = FakeApi::presentation_item(&other, "Other", "Full", 0.0);
    let playlist = api.add_playlist("Sunday", None, vec![item, other]);
    api.focus_playlist(&playlist, 1);
    Preparer::new(Arc::new(MemoryBindingStore::default()))
        .prepare(&**host, &**api, &[input()], true)
        .await
        .remove(0)
        .readiness
}

fn playing(order: &[usize]) -> (Arc<FakeHost>, Arc<FakeApi>) {
    let host = Arc::new(
        FakeHost::new()
            .with_file("Playback", FILE, &song("Playback", order))
            .with_file("Songs", "Other.pro", &song("Full", &[0, 1])),
    );
    let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
    (host, api)
}

fn item(uuid: &str) -> Value {
    FakeApi::presentation_item(uuid, "Harbour (1)", "Playback", 0.0)
}

#[tokio::test]
async fn a_song_that_propresenter_plays_as_an_older_file_is_not_followed() {
    let (host, api) = playing(&[0, 1, 2]);
    let old = entry_uuid("Playback", FILE);
    api.keep_open_files(true);
    let new = "BBBBBBBB-0000-4000-8000-000000000001";
    let bytes = with_presentation_uuid(&song("Playback", &[0, 1, 2, 3]), new).unwrap();
    host.change_file("Playback", FILE, Some(bytes));
    let readiness = judged(&host, &api, item(&old)).await;
    assert_eq!(readiness, Readiness::OldCopyOpen);
    assert_eq!(readiness.following(), None);
    assert_eq!(readiness.text(), OLD_COPY_OPEN);
    assert_eq!(readiness.advice().as_deref(), Some(OLD_COPY_ADVICE));
    // ProPresenter was restarted: the item is the file.
    api.restart();
    assert_eq!(judged(&host, &api, item(new)).await, Readiness::Cues);
}

#[tokio::test]
async fn an_item_that_only_looks_different_is_followed_as_before() {
    let order = [0, 1, 2, 3];
    let uuid = entry_uuid("Playback", FILE);
    // Another letter case.
    let (host, api) = playing(&order);
    let lower = item(&uuid.to_lowercase());
    assert_eq!(judged(&host, &api, lower).await, Readiness::Cues);
    // ProPresenter has not opened the item: it states no presentation, only the item's own id.
    let (host, api) = playing(&order);
    let mut unopened = item("CCCCCCCC-0000-4000-8000-000000000001");
    unopened["presentation_info"] = json!({"presentation_uuid": "", "arrangement_name": ""});
    assert_eq!(judged(&host, &api, unopened).await, Readiness::Cues);
    // A person duplicated the file in Finder: two files with one uuid, and ProPresenter knows this one by its own.
    let (host, api) = playing(&order);
    host.change_file("Playback", "Harbour copy.pro", host.file("Playback", FILE));
    let own = item("CCCCCCCC-0000-4000-8000-000000000002");
    assert_eq!(judged(&host, &api, own).await, Readiness::Cues);
}
