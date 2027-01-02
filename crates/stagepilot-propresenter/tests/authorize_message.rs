//! AG-42: ProPresenter's message "Unable to authorize the presentation for use with the MultiTracks organization". Every step that has
//! ProPresenter load a song of an import presses its Retry and loads the song again, at most three times, and never anything else.

use serde_json::Value;
use stagepilot_propresenter::link::add_songs::{
    AddSongs, ApplyOutcome, ApplyReport, Event, Guard, Left, NotReady, Opened, Place, PlanRequest,
    Progress, SongAction, SongStatus, Timing, WantedSong,
};
use stagepilot_propresenter::link::api::fake::{entry_uuid, FakeApi, Loading};
use stagepilot_propresenter::link::api::{Layers, ProPresenterApi};
use stagepilot_propresenter::link::fake::FakeHost;
use stagepilot_propresenter::link::screen::AuthorizePanel;
use stagepilot_propresenter::pro_file::synthetic::SyntheticSong;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

const PLAYLIST: &str = "Sunday";
const SENTENCE: &str = "ProPresenter has not authorized Harbour with MultiTracks yet. Press Retry in ProPresenter, then load the song again.";
const REFUSED: Left = Left {
    why: NotReady::NotAuthorized,
    again: false,
};

fn song(id: u64, name: &str, seed: u32) -> Vec<u8> {
    SyntheticSong::new(name)
        .id(id)
        .seed(seed)
        .group_with_blanks("", &[None])
        .group("Verse 1", &["v one", "v two"])
        .group("Chorus", &["c one", "c two"])
        .arrangement("Full", &[0, 1, 2])
        .selected(0)
        .build()
}

fn harbour(id: u64) -> WantedSong {
    WantedSong {
        ref_id: "1".into(),
        title: "Harbour".into(),
        position: 1,
        content_id: Some(id),
        content_type_id: Some(26),
        key: None,
        sections: ["Count Off", "Verse 1", "Chorus"].map(String::from).into(),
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
impl Progress for Quiet {
    fn event(&self, _: Event) {}
}

fn slides() -> Layers {
    Layers {
        slide: true,
        ..Layers::default()
    }
}

struct Rig {
    host: Arc<FakeHost>,
    api: Arc<FakeApi>,
    playlist: String,
    backups: tempfile::TempDir,
}

/// Harbour (1001) is in the Songs library, 2002 is a song only an import brings. Lantern, a person's own, is in the playlist.
fn rig() -> Rig {
    let host = FakeHost::new()
        .with_file("Songs", "Harbour.pro", &song(1001, "Harbour", 0xA100_0000))
        .with_file("Songs", "Lantern.pro", &song(1002, "Lantern", 0xB100_0000))
        .with_library("Playback");
    host.set_import_song(2002, &song(2002, "Harbour", 0xC100_0000));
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

    async fn add(&self, id: u64, action: SongAction) -> ApplyReport {
        let engine = self.engine();
        let request = PlanRequest {
            songs: vec![harbour(id)],
            playlist_id: self.playlist.clone(),
            place: Place::End,
            sources: Default::default(),
            fallbacks: Default::default(),
        };
        let plan = engine.preview(&request).await.unwrap();
        assert_eq!(plan.songs[0].action, action);
        engine
            .apply(&request, &plan.plan_id, &[], &Quiet, &Quiet)
            .await
            .unwrap()
    }

    async fn open(&self, file: &str) -> Opened {
        self.engine()
            .open_own_row(&self.playlist, PLAYLIST, file, &Quiet)
            .await
    }

    fn rows(&self) -> Vec<Value> {
        self.api.stored(&self.playlist)
    }

    /// The names of the rows that were clicked, in order.
    fn clicks(&self) -> Vec<String> {
        let clicks = self.host.item_selects();
        clicks.into_iter().map(|c| c.item).collect()
    }

    /// The message is on screen, and the API answers 403 for the file, until Retry was pressed this often.
    fn refuse_until(&self, file: Option<&str>, presses: usize) {
        self.host.set_authorize_panel(Some(AuthorizePanel::Retry));
        if let Some(file) = file {
            self.api.forbid_presentation("Playback", file);
        }
        let (api, host) = (self.api.clone(), Arc::downgrade(&self.host));
        let file = file.map(str::to_string);
        self.host.on_authorize_retry(move |n| {
            if n == presses {
                if let Some(file) = &file {
                    api.forbid_presentation_times("Playback", file, 0);
                }
                if let Some(host) = host.upgrade() {
                    host.set_authorize_panel(Some(AuthorizePanel::None));
                }
            }
        });
    }

    /// Copies go in on ProPresenter's screen, as on a real computer, and each new row is then clicked once.
    fn copies_go_in_on_screen(&self) {
        self.api.set_unopened_copies(true);
        let (api, playlist) = (self.api.clone(), self.playlist.clone());
        self.host.on_screen_add(move |ask| {
            assert!(api.add_with_arrangement(&playlist, &ask.library, &ask.item, "Playback"));
            if let Some(after) = &ask.after {
                api.move_after(&playlist, &ask.item, Some(after));
            }
            Ok(())
        });
    }

    fn nothing_was_shown(&self) {
        assert!(self.api.triggers().is_empty());
        assert!(self.api.slides_triggered().is_empty());
    }
}

/// A row that waits to be opened, with the clicks made so far forgotten by the tests through their number.
async fn with_a_row() -> (Rig, String, usize) {
    let rig = rig();
    let report = rig.add(1001, SongAction::Copy).await;
    let file = report.songs[0].file.clone().unwrap();
    let clicks = rig.clicks().len();
    (rig, file, clicks)
}

// ---- opening a row (Live mode, and the rows an import left) -----------------------------------------------------------------------

#[tokio::test]
async fn retry_and_loading_the_song_again_helps_the_first_or_the_third_time() {
    for presses in [1, 3] {
        let (rig, file, before) = with_a_row().await;
        let rows = rig.rows();
        rig.refuse_until(Some(&file), presses);
        assert_eq!(rig.open(&file).await, Opened::Open, "{presses}");
        assert_eq!(rig.host.authorize_presses(), presses);
        // The click that loads it, then for each Retry another row and the song's row again.
        let mut want = vec![file.clone()];
        for _ in 0..presses {
            want.extend(["Lantern".to_string(), file.clone()]);
        }
        assert_eq!(rig.clicks()[before..], want[..]);
        assert_eq!(rig.rows(), rows, "the playlist is as it was");
        rig.nothing_was_shown();
    }
}

#[tokio::test]
async fn a_message_that_never_goes_away_ends_after_three_rounds() {
    let (rig, file, _) = with_a_row().await;
    rig.refuse_until(Some(&file), usize::MAX);
    assert_eq!(rig.open(&file).await, Opened::Refused(REFUSED));
    assert_eq!(rig.host.authorize_presses(), 3);
    rig.nothing_was_shown();
}

/// A copy that StagePilot made answers 404: then only the message on screen counts.
#[tokio::test]
async fn the_message_counts_without_a_403_and_a_404_without_the_message_is_nothing() {
    let (rig, file, before) = with_a_row().await;
    rig.api.unopen("Playback", &file);
    assert_eq!(rig.open(&file).await, Opened::Open);
    assert_eq!(rig.clicks()[before..], *std::slice::from_ref(&file));
    assert_eq!(rig.host.authorize_presses(), 0);
    rig.refuse_until(None, 1);
    assert_eq!(rig.open(&file).await, Opened::Open);
    assert_eq!(rig.host.authorize_presses(), 1);
}

#[tokio::test]
async fn with_a_continue_in_it_nothing_is_pressed() {
    let (rig, file, before) = with_a_row().await;
    rig.api.forbid_presentation("Playback", &file);
    rig.host.set_authorize_panel(Some(AuthorizePanel::Licence));
    let licence = Left {
        why: NotReady::LicenceQuestion,
        again: false,
    };
    assert_eq!(rig.open(&file).await, Opened::Refused(licence));
    assert_eq!(rig.host.authorize_presses(), 0);
    assert_eq!(rig.clicks()[before..], [file]);
}

/// A 403 never presses anything by itself: not without the message, not with one that is not as expected, not where it cannot be read.
#[tokio::test]
async fn a_403_without_the_message_as_expected_presses_nothing() {
    for panel in [
        Some(AuthorizePanel::None),
        Some(AuthorizePanel::Unclear),
        None,
    ] {
        let (rig, file, _) = with_a_row().await;
        rig.api.forbid_presentation("Playback", &file);
        rig.host.set_authorize_panel(panel);
        let opened = rig.open(&file).await;
        assert!(matches!(opened, Opened::Refused(_)), "{panel:?} {opened:?}");
        assert_eq!(rig.host.authorize_presses(), 0, "{panel:?}");
        assert!(!rig.clicks().contains(&"Lantern".to_string()));
    }
}

#[tokio::test]
async fn a_slide_that_goes_live_between_the_look_and_the_press_stops_it() {
    // Free before the click on the row and right after it, live when Retry is to be pressed.
    let (rig, file, before) = with_a_row().await;
    rig.refuse_until(Some(&file), 1);
    rig.api.set_layers(slides());
    rig.api
        .queue_layers(vec![Ok(Layers::default()), Ok(Layers::default())]);
    assert!(matches!(rig.open(&file).await, Opened::Later(_)));
    assert_eq!(rig.host.authorize_presses(), 0);
    assert_eq!(rig.clicks().len(), before + 1);

    // Live between Retry and the click on the other row.
    let (rig, file, before) = with_a_row().await;
    rig.refuse_until(Some(&file), 3);
    rig.api.set_layers(slides());
    rig.api.queue_layers(vec![Ok(Layers::default()); 4]);
    assert!(matches!(rig.open(&file).await, Opened::Later(_)));
    assert_eq!(rig.host.authorize_presses(), 1);
    assert_eq!(rig.clicks().len(), before + 1);

    // Live as Retry is pressed: said, and nothing more is clicked.
    let (rig, file, before) = with_a_row().await;
    rig.refuse_until(Some(&file), 3);
    let api = rig.api.clone();
    rig.host
        .on_authorize_retry(move |_| api.set_layers(slides()));
    assert!(matches!(rig.open(&file).await, Opened::Unsure(_)));
    assert_eq!(rig.host.authorize_presses(), 1);
    assert_eq!(rig.clicks().len(), before + 1);
}

#[tokio::test]
async fn somebody_who_takes_the_mouse_after_the_click_stops_it() {
    let (rig, file, before) = with_a_row().await;
    rig.refuse_until(Some(&file), 1);
    // The pointer: before the click, as the click left it, and then somewhere else.
    rig.host
        .set_pointer(vec![Some((9, 9)), Some((9, 9)), Some((700, 500))]);
    let host = Arc::downgrade(&rig.host);
    rig.host.on_item_select(move |_| {
        if let Some(host) = host.upgrade() {
            host.set_idle(Some(0));
        }
    });
    assert!(matches!(rig.open(&file).await, Opened::Later(_)));
    assert_eq!(rig.host.authorize_presses(), 0);
    assert_eq!(rig.clicks().len(), before + 1);
}

// ---- the rows an import clicks ----------------------------------------------------------------------------------------------------

#[tokio::test]
async fn an_import_that_clicks_its_new_row_does_the_same() {
    for presses in [1, 3] {
        let rig = rig();
        rig.copies_go_in_on_screen();
        rig.refuse_until(None, presses);
        let report = rig.add(1001, SongAction::Copy).await;
        assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
        assert_eq!(report.songs[0].warning, None);
        assert_eq!(report.songs[0].left, None);
        assert_eq!(rig.host.authorize_presses(), presses);
        rig.nothing_was_shown();
    }
}

#[tokio::test]
async fn an_import_ends_well_with_a_warning_when_it_never_helps_or_a_person_must_answer() {
    for (panel, left, presses) in [
        (AuthorizePanel::Retry, NotReady::NotAuthorized, 3),
        (AuthorizePanel::Licence, NotReady::LicenceQuestion, 0),
    ] {
        let rig = rig();
        rig.copies_go_in_on_screen();
        rig.host.set_authorize_panel(Some(panel));
        let report = rig.add(1001, SongAction::Copy).await;
        assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
        let song = &report.songs[0];
        assert_eq!(song.status, SongStatus::Added);
        assert_eq!(
            song.warning.as_deref(),
            Some(left.words("Harbour").as_str())
        );
        assert_eq!(
            song.left,
            Some(Left {
                why: left,
                again: false
            })
        );
        assert_eq!(rig.host.authorize_presses(), presses);
        rig.nothing_was_shown();
    }
    assert_eq!(NotReady::NotAuthorized.words("Harbour"), SENTENCE);
}

/// The guards stop it in the middle of an import: the row is left for later.
#[tokio::test]
async fn an_import_that_may_not_press_now_leaves_the_row_for_later() {
    let rig = rig();
    rig.copies_go_in_on_screen();
    rig.host.set_authorize_panel(Some(AuthorizePanel::Retry));
    let host = Arc::downgrade(&rig.host);
    rig.host.on_item_select(move |_| {
        if let Some(host) = host.upgrade() {
            host.set_locked(Some(true));
        }
    });
    let report = rig.add(1001, SongAction::Copy).await;
    let song = &report.songs[0];
    assert_eq!(song.status, SongStatus::Added);
    assert_eq!(song.warning.as_deref(), Some(SENTENCE));
    assert_eq!(song.left.map(|left| left.again), Some(true));
    assert_eq!(rig.host.authorize_presses(), 0);
}

// ---- ProPresenter's own import, and a file that is there already -------------------------------------------------------------------

#[tokio::test]
async fn the_search_import_presses_retry_and_imports_once() {
    for (presses, pressed) in [(1, 1), (3, 3), (usize::MAX, 3)] {
        let rig = rig();
        rig.refuse_until(None, presses);
        let report = rig.add(2002, SongAction::ImportThenCopy).await;
        assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
        assert_eq!(report.songs[0].status, SongStatus::Added);
        let warning = (presses == usize::MAX).then_some(SENTENCE);
        assert_eq!(report.songs[0].warning.as_deref(), warning);
        assert_eq!(rig.host.authorize_presses(), pressed);
        assert_eq!(rig.host.imports().len(), 1, "no new import");
        // It is in no playlist yet: there is no row to click.
        assert!(rig.clicks().is_empty());
    }
}

#[tokio::test]
async fn a_file_that_is_there_already_and_is_added_again_gets_the_same() {
    for (presses, pressed) in [(1, 1), (usize::MAX, 3)] {
        let (rig, file, _) = with_a_row().await;
        let without: Vec<Value> = rig
            .rows()
            .into_iter()
            .filter(|i| i["id"]["name"] != file.as_str())
            .collect();
        rig.api.put_playlist(&rig.playlist, &without).await.unwrap();
        rig.refuse_until(Some(&file), presses);
        let report = rig.add(1001, SongAction::Reuse).await;
        assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
        assert_eq!(report.songs[0].file.as_deref(), Some(file.as_str()));
        let refused = presses == usize::MAX;
        assert_eq!(
            report.songs[0].warning.as_deref(),
            refused.then_some(SENTENCE)
        );
        assert_eq!(report.songs[0].left, refused.then_some(REFUSED));
        assert_eq!(rig.host.authorize_presses(), pressed);
        rig.nothing_was_shown();
    }
}

// ---- when it is over ---------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn it_is_over_when_propresenter_answers_normally_and_a_404_is_no_answer() {
    let (rig, file, _) = with_a_row().await;
    let uuid = rig
        .engine()
        .own_rows(&rig.playlist, std::slice::from_ref(&file))
        .await;
    let uuid = uuid.unwrap()[0].uuid.clone();
    let engine = rig.engine();
    rig.api.forbid_presentation("Playback", &file);
    assert!(!engine.authorized_again(&uuid).await);
    rig.api.forbid_presentation_times("Playback", &file, 0);
    assert!(engine.authorized_again(&uuid).await);
    rig.api.unopen("Playback", &file);
    assert!(!engine.authorized_again(&uuid).await);
    // In ProPresenter's window, first with the message and then without.
    assert_eq!(rig.open(&file).await, Opened::Open);
    rig.host.set_authorize_panel(Some(AuthorizePanel::Retry));
    assert!(!engine.authorized_again(&uuid).await);
    rig.host.set_authorize_panel(Some(AuthorizePanel::None));
    assert!(engine.authorized_again(&uuid).await);
    assert_eq!(rig.host.authorize_presses(), 0, "it only reads");
}
