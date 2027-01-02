//! AG-38 (Live mode): the newest copy of a song takes the place of the row an earlier copy of StagePilot has, and only of that row; a new
//! copy is opened by one click on its row and checked by a read; a key change alone is a new copy.

use serde_json::Value;
use stagepilot_propresenter::link::add_songs::{
    AddSongs, Event, Guard, Left, NotReady, Opened, OwnRow, Place, PlanRequest, Progress,
    SongAction, SongStatus, Swapped, Timing, WantedSong,
};
use stagepilot_propresenter::link::api::fake::{entry_uuid, FakeApi, Loading};
use stagepilot_propresenter::link::api::{Layers, ProPresenterApi};
use stagepilot_propresenter::link::fake::{FakeHost, RowStep};
use stagepilot_propresenter::link::ScreenRow;
use stagepilot_propresenter::pro_file::synthetic::SyntheticSong;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

const PLAYLIST: &str = "Sunday";
const SHORT: [&str; 3] = ["Count Off", "Verse 1", "Chorus"];
const LONG: [&str; 4] = ["Count Off", "Verse 1", "Chorus", "Bridge"];

fn song(id: u64, name: &str, seed: u32) -> Vec<u8> {
    SyntheticSong::new(name)
        .id(id)
        .seed(seed)
        .group_with_blanks("", &[None])
        .group("Verse 1", &["v one", "v two"])
        .group("Chorus", &["c one", "c two"])
        .group("Bridge", &["b one"])
        .arrangement("Full", &[0, 1, 2, 3, 2])
        .selected(0)
        .build()
}

fn wanted(names: &[&str], key: Option<&str>) -> WantedSong {
    WantedSong {
        ref_id: "1".into(),
        title: "Harbour".into(),
        position: 1,
        content_id: Some(1001),
        content_type_id: Some(26),
        key: key.map(str::to_string),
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

struct Quiet;
impl Guard for Quiet {
    fn check(&self) -> Result<(), String> {
        Ok(())
    }
}
struct Playing;
impl Guard for Playing {
    fn check(&self) -> Result<(), String> {
        Err("A song is playing.".into())
    }
}
/// A slide goes live right after the guard said yes.
struct GoesLive(Arc<FakeApi>);
impl Guard for GoesLive {
    fn check(&self) -> Result<(), String> {
        self.0.set_layers(slides());
        Ok(())
    }
}
#[derive(Default)]
struct Log(Mutex<Vec<String>>);
impl Progress for Log {
    fn event(&self, event: Event) {
        self.0.lock().unwrap().push(event.text);
    }
}

struct Rig {
    host: Arc<FakeHost>,
    api: Arc<FakeApi>,
    playlist: String,
    backups: tempfile::TempDir,
}

/// A playlist with a person's own rows before and after the section the songs go in.
fn rig() -> Rig {
    let host = FakeHost::new()
        .with_file("Songs", "Harbour.pro", &song(1001, "Harbour", 0xA100_0000))
        .with_file("Songs", "Lantern.pro", &song(1002, "Lantern", 0xB100_0000))
        .with_library("Playback");
    let host = Arc::new(host);
    let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
    api.wire_screen();
    let lantern = entry_uuid("Songs", "Lantern.pro");
    let playlist = api.add_playlist(
        PLAYLIST,
        None,
        vec![
            FakeApi::header_item("Worship", 0.2),
            FakeApi::presentation_item(&lantern, "Lantern", "Full", 0.0),
            FakeApi::header_item("Message", 0.3),
        ],
    );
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

    /// Adds the song as Playback plays it now: the new row, as StagePilot remembers it.
    async fn add(&self, names: &[&str], key: Option<&str>) -> OwnRow {
        let engine = self.engine();
        let request = PlanRequest {
            songs: vec![wanted(names, key)],
            playlist_id: self.playlist.clone(),
            place: Place::AfterHeader("Worship".into()),
            sources: Default::default(),
            fallbacks: Default::default(),
        };
        let plan = engine.preview(&request).await.unwrap();
        assert_eq!(plan.songs[0].action, SongAction::Copy, "{plan:#?}");
        let report = engine
            .apply(&request, &plan.plan_id, &[], &Quiet, &Log::default())
            .await
            .unwrap();
        assert_eq!(report.songs[0].status, SongStatus::Added, "{report:#?}");
        let file = report.songs[0].file.clone().unwrap();
        let rows = engine.own_rows(&self.playlist, &[file]).await.unwrap();
        rows[0].clone()
    }

    fn rows(&self) -> Vec<String> {
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        self.api
            .stored(&self.playlist)
            .iter()
            .map(|i| {
                let arrangement = text(&i["presentation_info"]["arrangement_name"]);
                match arrangement.is_empty() {
                    true => text(&i["id"]["name"]),
                    false => format!("{} [{arrangement}]", text(&i["id"]["name"])),
                }
            })
            .collect()
    }

    fn backups(&self) -> usize {
        std::fs::read_dir(self.backups.path()).unwrap().count()
    }
}

fn slides() -> Layers {
    Layers {
        slide: true,
        ..Layers::default()
    }
}

const FIRST: &str = "Harbour (1) [Playback]";
const SECOND: &str = "Harbour (2) [Playback]";
const FOREIGN: &str = "Lantern [Full]";

/// Two versions of the song, the second one last in the section; a person put another row between them.
async fn twice(rig: &Rig) -> (OwnRow, OwnRow) {
    let first = rig.add(&SHORT, Some("G")).await;
    rig.api
        .add_with_arrangement(&rig.playlist, "Songs", "Lantern", "Full");
    let rows = rig.rows();
    assert!(rows.contains(&FIRST.to_string()), "{rows:?}");
    let second = rig.add(&LONG, Some("G")).await;
    assert_ne!(first, second);
    (first, second)
}

#[tokio::test]
async fn the_newest_copy_takes_the_place_of_the_row_stagepilot_added_and_no_other_row_moves() {
    for by_screen in [false, true] {
        let rig = rig();
        let (first, second) = twice(&rig).await;
        let before = rig.rows();
        let saved = rig.backups();
        if by_screen {
            // The rig: ProPresenter refuses a list that holds a presentation it has just made.
            rig.api.refuse_put_for("Playback", &second.file);
        }
        let done = rig
            .engine()
            .swap_own_row(&rig.playlist, &first, &second.file, true, &Quiet)
            .await;
        assert_eq!(done, Swapped::Done, "by screen: {by_screen}");
        // The same list with the old row's place taken by the new copy, and the new copy's old place gone.
        let expected: Vec<String> = before
            .iter()
            .filter(|r| *r != SECOND)
            .map(|r| if r == FIRST { SECOND.into() } else { r.clone() })
            .collect();
        assert_eq!(rig.rows(), expected, "by screen: {by_screen}");
        assert_eq!(rig.rows().iter().filter(|r| *r == FOREIGN).count(), 2);
        assert_eq!(rig.backups(), saved + 1, "the playlist is saved first");
        // Nothing is left to do.
        let again = rig
            .engine()
            .swap_own_row(&rig.playlist, &first, &second.file, true, &Quiet)
            .await;
        assert_eq!(again, Swapped::Gone);
    }
}

#[tokio::test]
async fn a_row_that_is_on_screen_is_left_until_it_is_not() {
    let rig = rig();
    let (first, second) = twice(&rig).await;
    let before = rig.rows();
    assert!(rig.api.set_active_file("Playback", &first.file));
    rig.api.set_layers(slides());
    let swap = || async {
        rig.engine()
            .swap_own_row(&rig.playlist, &first, &second.file, true, &Quiet)
            .await
    };
    assert!(matches!(swap().await, Swapped::Later(why) if why.contains("on screen")));
    // ProPresenter does not say whose slide it is, or what it shows at all: as if it was this one.
    rig.api.clear_active();
    assert!(matches!(swap().await, Swapped::Later(_)));
    rig.api.set_layers_unreadable();
    assert!(matches!(swap().await, Swapped::Later(_)));
    // A song plays: nothing is touched either.
    let playing = rig
        .engine()
        .swap_own_row(&rig.playlist, &first, &second.file, true, &Playing)
        .await;
    assert!(matches!(playing, Swapped::Later(_)));
    assert_eq!(rig.rows(), before);
    rig.api.set_layers(Layers::default());
    assert_eq!(swap().await, Swapped::Done);
}

#[tokio::test]
async fn a_row_someone_changed_or_added_is_never_touched() {
    let rig = rig();
    // ProPresenter's own rule: what a person chooses for a row stays.
    rig.api.keep_chosen_arrangements(true);
    let (first, second) = twice(&rig).await;
    let other = OwnRow {
        uuid: "0000".into(),
        ..first.clone()
    };
    let before = rig.rows();
    let engine = rig.engine();
    // A row of the same name with another presentation is not the one StagePilot added.
    let swapped = engine
        .swap_own_row(&rig.playlist, &other, &second.file, true, &Quiet)
        .await;
    assert!(matches!(swapped, Swapped::NotSafe(_)), "{swapped:?}");
    // Someone chose another arrangement for StagePilot's row: it is theirs now.
    let names: Vec<String> = rig
        .api
        .stored(&rig.playlist)
        .iter()
        .map(|i| i["id"]["name"].as_str().unwrap().to_string())
        .collect();
    let at = names.iter().position(|n| *n == first.file).unwrap();
    let arrange = |arrangement: &str| {
        let row = ScreenRow {
            playlist: PLAYLIST.into(),
            position: at as u32,
            name: first.file.clone(),
            rows: names.clone(),
        };
        rig.api
            .screen_step(&RowStep::Arrange(row, arrangement.into()))
            .unwrap();
    };
    arrange("Full");
    let swapped = engine
        .swap_own_row(&rig.playlist, &first, &second.file, true, &Quiet)
        .await;
    assert!(
        matches!(&swapped, Swapped::NotSafe(why) if why.contains("someone changed it")),
        "{swapped:?}"
    );
    arrange("Playback");
    // The new copy is not in the playlist: the old one is never taken out for nothing.
    let swapped = engine
        .swap_own_row(&rig.playlist, &first, "Harbour (9)", true, &Quiet)
        .await;
    assert!(matches!(swapped, Swapped::NotSafe(_)), "{swapped:?}");
    assert_eq!(rig.rows(), before);
    // The same copy twice: which one is StagePilot's?
    rig.api
        .add_with_arrangement(&rig.playlist, "Playback", &first.file, "Playback");
    let before = rig.rows();
    let swapped = engine
        .swap_own_row(&rig.playlist, &first, &second.file, true, &Quiet)
        .await;
    assert!(
        matches!(&swapped, Swapped::NotSafe(why) if why.contains("more than once")),
        "{swapped:?}"
    );
    assert_eq!(rig.rows(), before);
}

#[tokio::test]
async fn a_key_change_alone_gives_a_new_copy() {
    let rig = rig();
    let first = rig.add(&SHORT, Some("G")).await;
    let second = rig.add(&SHORT, Some("A")).await;
    assert_ne!(first.file, second.file);
    // The same key again: the copy that has it is used, nothing is made.
    let request = PlanRequest {
        songs: vec![wanted(&SHORT, Some("G"))],
        playlist_id: rig.playlist.clone(),
        place: Place::End,
        sources: Default::default(),
        fallbacks: Default::default(),
    };
    let plan = rig.engine().preview(&request).await.unwrap();
    assert_eq!(plan.songs[0].action, SongAction::Reuse);
    assert_eq!(plan.songs[0].file.as_deref(), Some(first.file.as_str()));
}

#[tokio::test]
async fn one_click_opens_a_new_copy_and_a_read_says_so() {
    let rig = rig();
    let row = rig.add(&SHORT, None).await;
    let open = |guard: &'static dyn Guard| {
        let (engine, playlist, file) = (rig.engine(), rig.playlist.clone(), row.file.clone());
        async move { engine.open_own_row(&playlist, PLAYLIST, &file, guard).await }
    };
    rig.api.forbid_presentation("Playback", &row.file);
    // Still 403 after the click: said, never taken for open.
    let clicks = rig.host.item_selects().len();
    assert_eq!(
        open(&Quiet).await,
        Opened::Refused(Left {
            why: NotReady::NotAuthorized,
            again: true
        })
    );
    assert_eq!(
        rig.host.item_selects().len(),
        clicks + 2,
        "two tries, no loop"
    );
    // Something is on screen, or a song plays: nothing is clicked.
    let clicks = rig.host.item_selects().len();
    rig.api.set_layers(slides());
    assert!(matches!(open(&Quiet).await, Opened::Later(_)));
    rig.api.set_layers(Layers::default());
    assert!(matches!(open(&Playing).await, Opened::Later(_)));
    // It goes on screen between that check and the click.
    let late = GoesLive(rig.api.clone());
    let opened = rig
        .engine()
        .open_own_row(&rig.playlist, PLAYLIST, &row.file, &late)
        .await;
    assert!(matches!(opened, Opened::Later(_)), "{opened:?}");
    assert_eq!(rig.host.item_selects().len(), clicks);
    rig.api.set_layers(Layers::default());
    // Somebody uses the computer: later. It cannot be told whether: not at all, and not for ever.
    rig.host.set_pointer(vec![Some((640, 480))]);
    rig.host.set_idle(Some(5));
    assert!(matches!(open(&Quiet).await, Opened::Later(_)));
    rig.host.set_idle(None);
    assert!(matches!(open(&Quiet).await, Opened::Unsure(_)));
    rig.host.set_idle(Some(3600));
    assert_eq!(rig.host.item_selects().len(), clicks);
    // The click opens it (403 until then). No slide and no item is triggered.
    rig.api.forbid_presentation_times("Playback", &row.file, 0);
    assert_eq!(open(&Quiet).await, Opened::Open);
    assert_eq!(rig.host.item_selects().len(), clicks + 1);
    assert!(rig.api.triggers().is_empty());
}

/// The rig, 2026-12-30: the copies of a setlist played without a fault, but `GET /v1/presentation/{uuid}` said 404 for each of them.
#[tokio::test]
async fn a_copy_that_the_window_shows_is_open_although_its_own_address_says_404() {
    let rig = rig();
    let row = rig.add(&SHORT, None).await;
    rig.api.unopen("Playback", &row.file);
    assert_eq!(rig.api.presentation_opened(&row.uuid).await, Ok(false));
    let engine = rig.engine();
    let clicks = rig.host.item_selects().len();
    let opened = engine
        .open_own_row(&rig.playlist, PLAYLIST, &row.file, &Quiet)
        .await;
    assert_eq!(opened, Opened::Open);
    assert_eq!(rig.host.item_selects().len(), clicks + 1, "one click");
    // The row took the click, but the window still shows another song: not open.
    rig.api.keep_presentation_open(Some("ANOTHER-1"));
    let opened = engine
        .open_own_row(&rig.playlist, PLAYLIST, &row.file, &Quiet)
        .await;
    assert!(matches!(opened, Opened::Unsure(_)), "{opened:?}");
    assert!(rig.api.triggers().is_empty());
}
