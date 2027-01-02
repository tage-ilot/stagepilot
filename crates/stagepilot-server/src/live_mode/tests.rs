//! Live mode with a made-up clock and made-up hands: what it does, in which order, and what it never does.

use super::*;
use chrono::TimeZone;
use std::sync::atomic::{AtomicBool, Ordering};

const PLAYLIST: &str = "PL-1";

#[derive(Default)]
struct State {
    look: Option<Result<Look, String>>,
    playing: Option<bool>,
    window: Option<String>,
    lines: Option<LiveLines>,
    /// What the next imports answer; then every song goes in.
    imports: Vec<Result<Imported, Stop>>,
    swap: Option<Swap>,
    open: Option<Open>,
    lengths: Vec<Result<Written, Stop>>,
    follow: Vec<String>,
    /// The picture once the plan was read again (somebody changed something in the middle).
    after_reload: Option<Look>,
    /// The playlists ProPresenter has; none set: the one of the import.
    playlists: Vec<String>,
    unreadable: bool,
    did: Vec<String>,
    written: Vec<Lengths>,
}

struct Fake {
    on: AtomicBool,
    state: Mutex<State>,
}

impl Fake {
    fn new(look: Look) -> Self {
        Self {
            on: AtomicBool::new(true),
            state: Mutex::new(State {
                look: Some(Ok(look)),
                playing: Some(false),
                ..State::default()
            }),
        }
    }
    fn set(&self, change: impl FnOnce(&mut State)) {
        change(&mut lock(&self.state));
    }
    fn show(&self, look: Look) {
        self.set(|s| s.look = Some(Ok(look)));
    }
    /// What was done since the last question.
    fn did(&self) -> Vec<String> {
        std::mem::take(&mut lock(&self.state).did)
    }
    fn note(&self, what: impl Into<String>) {
        lock(&self.state).did.push(what.into());
    }
    fn imports(&self) -> Vec<String> {
        self.did()
            .into_iter()
            .filter(|d| d.starts_with("import"))
            .collect()
    }
}

/// The copy StagePilot would have for the song as it is: another key or other sections are another file.
fn copy_of(song: &SeenSong) -> String {
    format!("{} <{}>", song.title, song.picture)
}

#[async_trait]
impl Hands for Fake {
    fn on(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }
    fn today(&self, now: DateTime<Utc>) -> NaiveDate {
        now.date_naive()
    }
    fn clock(&self, at: DateTime<Utc>) -> String {
        at.format("%-I:%M %p").to_string()
    }
    fn playing(&self) -> Option<bool> {
        lock(&self.state).playing
    }
    fn window(&self, _now: DateTime<Utc>) -> Result<(), String> {
        lock(&self.state).window.clone().map_or(Ok(()), Err)
    }
    async fn look(&self, _fresh: bool) -> Result<Look, String> {
        lock(&self.state).look.clone().unwrap()
    }
    async fn reload_plan(&self) -> Result<(), String> {
        self.note("reload");
        self.set(|s| {
            if let Some(look) = s.after_reload.take() {
                s.look = Some(Ok(look));
            }
        });
        Ok(())
    }
    async fn save_order(&self) -> Result<(), String> {
        self.note("order");
        Ok(())
    }
    async fn lines(&self) -> LiveLines {
        self.note("lines");
        lock(&self.state).lines.clone().unwrap_or(LiveLines::Done)
    }
    async fn has_playlist(&self, playlist_id: &str) -> Result<bool, String> {
        let state = lock(&self.state);
        if state.unreadable {
            return Err("Waiting for ProPresenter’s playlists.".into());
        }
        Ok(if state.playlists.is_empty() {
            playlist_id == PLAYLIST
        } else {
            state.playlists.iter().any(|p| p == playlist_id)
        })
    }
    async fn new_playlist(&self, name: &str) -> Result<(String, String), Stop> {
        self.note(format!("make {name}"));
        let mut state = lock(&self.state);
        let made = state
            .playlists
            .iter()
            .filter(|p| p.starts_with("made"))
            .count();
        let id = format!("made-{}", made + 1);
        state.playlists.push(id.clone());
        Ok((id, name.into()))
    }
    async fn import(
        &self,
        ids: &[i64],
        to: &LastImport,
        _counting: Counting<'_>,
    ) -> Result<Imported, Stop> {
        if to.playlist_id == PLAYLIST && lock(&self.state).playlists.is_empty() {
            self.note(format!("import {ids:?}"));
        } else {
            let place = to.header.as_deref().unwrap_or("end");
            self.note(format!("import {ids:?} into {} {place}", to.playlist_id));
        }
        let mut state = lock(&self.state);
        if !state.imports.is_empty() {
            return state.imports.remove(0);
        }
        let look = state.look.clone().unwrap().unwrap();
        let placed = look
            .songs
            .iter()
            .filter(|s| ids.contains(&s.id.unwrap()))
            .map(|s| Placed {
                content_id: s.content_id.unwrap(),
                title: s.title.clone(),
                file: copy_of(s),
            })
            .collect();
        Ok(Imported {
            placed,
            ..Imported::default()
        })
    }
    async fn swap(&self, old: &OwnRow, new_file: &str, _move_new: bool) -> Swap {
        self.note(format!("swap {} for {new_file}", old.file));
        lock(&self.state).swap.clone().unwrap_or(Swap::Done)
    }
    async fn open(&self, row: &OwnRow) -> Open {
        self.note(format!("open {}", row.file));
        lock(&self.state).open.clone().unwrap_or(Open::Done)
    }
    async fn prepare_follow(&self, playlist_id: &str, _files: BTreeSet<String>) {
        assert!(playlist_id == PLAYLIST || playlist_id.starts_with("made-"));
        self.note("follow");
    }
    fn follow_notes(&self) -> Vec<String> {
        lock(&self.state).follow.clone()
    }
    async fn write_lengths(&self, lengths: &Lengths) -> Result<Written, Stop> {
        self.note("lengths");
        let mut state = lock(&self.state);
        state.written.push(lengths.clone());
        if state.lengths.is_empty() {
            return Ok(Written {
                songs: lengths.items.len(),
                left: vec![],
            });
        }
        state.lengths.remove(0)
    }
}

// ---- the made-up week ------------------------------------------------------------------------------------------------------------

fn at(seconds: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 29, 20, 0, 0).unwrap() + Span::seconds(seconds)
}

const HOUR: i64 = 3600;

fn day(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

fn song(id: i64, title: &str, key: &str, sections: &str) -> SeenSong {
    SeenSong {
        id: Some(id),
        content_id: Some(1000 + id as u64),
        title: title.into(),
        is_song: true,
        key: Some(key.into()),
        key_known: true,
        picture: format!("{key} {sections}"),
        has_sections: true,
        cues: "1 line".into(),
        plan_item: Some(format!("item-{id}")),
        length_s: Some(200.0 + id as f64),
        length_skipped: false,
    }
}

/// Harbour and Lantern, next Sunday, both in the plan.
fn two() -> Look {
    Look {
        setlist_id: 70,
        title: "January 3rd".into(),
        date: Some(day(2027, 1, 3)),
        plan: Some(SeenPlan {
            id: "plan-1".into(),
            service_type_id: Some("type-1".into()),
            date: day(2027, 1, 3),
        }),
        is_the_plans: true,
        songs: vec![
            song(1, "Harbour", "G", "V C"),
            song(2, "Lantern", "D", "V C B"),
        ],
        unpaired: vec![],
    }
}

fn live() -> LiveMode {
    let live = LiveMode::new(None);
    live.remember_import(PLAYLIST, Some("Worship"));
    live
}

/// Ticks every five seconds from `from` to `to` (both included), as the task does.
async fn ticks(live: &LiveMode, hands: &Fake, from: i64, to: i64) {
    for s in (from..=to).step_by(5) {
        live.tick(hands, at(s)).await;
    }
}

fn text(live: &LiveMode) -> String {
    lock(&live.line).text.clone()
}
fn notes(live: &LiveMode) -> String {
    lock(&live.line).notes.join(" | ")
}

fn own(song: &SeenSong) -> OwnRow {
    OwnRow {
        setlist_id: 70,
        playlist_id: PLAYLIST.into(),
        content_id: song.content_id.unwrap(),
        title: song.title.clone(),
        file: copy_of(song),
        uuid: "U".into(),
        opened: true,
        tries: 0,
        refused: None,
        swap_tries: 0,
        replaced_by: None,
        left: None,
    }
}

const NOTHING: [&str; 0] = [];

// ---- noticing --------------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn off_does_nothing_at_all_and_says_so() {
    let (live, hands) = (live(), Fake::new(two()));
    hands.on.store(false, Ordering::SeqCst);
    ticks(&live, &hands, 0, 600).await;
    ticks(&live, &hands, 5 * HOUR, 5 * HOUR + 60).await;
    assert_eq!(hands.did(), NOTHING);
    let status = live.status(false);
    assert_eq!(status["enabled"], json!(false));
    assert_eq!(status["state"], json!("off"));
}

#[tokio::test]
async fn a_loaded_setlist_settles_for_a_minute_and_then_everything_is_done_in_order_once() {
    let (live, hands) = (live(), Fake::new(two()));
    ticks(&live, &hands, 0, 55).await;
    assert_eq!(hands.did(), NOTHING);
    assert!(
        text(&live).starts_with("Playback changed. Waiting"),
        "{}",
        text(&live)
    );
    ticks(&live, &hands, 60, 600).await;
    assert_eq!(
        hands.did(),
        ["reload", "order", "lines", "import [1, 2]", "follow"]
    );
    assert_eq!(
        text(&live),
        "Ready: 2 songs in ProPresenter. Lengths go to Planning Center at 12:00 AM."
    );
    assert_eq!(lock(&live.line).state, Phase::Ready);
}

#[tokio::test]
async fn a_change_while_waiting_starts_the_minute_again() {
    let (live, hands) = (live(), Fake::new(two()));
    ticks(&live, &hands, 0, 50).await;
    let mut look = two();
    look.songs.push(song(3, "Meadow", "E", "V"));
    hands.show(look);
    ticks(&live, &hands, 55, 110).await;
    assert_eq!(hands.imports(), NOTHING);
    ticks(&live, &hands, 115, 120).await;
    assert_eq!(hands.imports(), ["import [1, 2, 3]"]);
}

#[tokio::test]
async fn a_key_change_alone_and_a_section_change_alone_import_again_and_the_old_row_gives_way() {
    for changed in [
        song(1, "Harbour", "A", "V C"),
        song(1, "Harbour", "G", "V C C"),
    ] {
        let (live, hands) = (live(), Fake::new(two()));
        ticks(&live, &hands, 0, 60).await;
        live.remember_rows(vec![own(&two().songs[0]), own(&two().songs[1])]);
        hands.did();
        let mut look = two();
        look.songs[0] = changed.clone();
        hands.show(look);
        ticks(&live, &hands, 300, 360).await;
        let swap = format!(
            "swap {} for {}",
            copy_of(&two().songs[0]),
            copy_of(&changed)
        );
        assert_eq!(
            hands.did(),
            [
                "reload",
                "order",
                "lines",
                "import [1, 2]",
                swap.as_str(),
                "follow"
            ]
        );
        // The row is gone: it is not asked about again.
        ticks(&live, &hands, 365, 900).await;
        assert_eq!(hands.did(), NOTHING);
    }
}

#[tokio::test]
async fn a_change_in_the_middle_of_a_run_is_not_imported_until_it_has_settled() {
    let (live, hands) = (live(), Fake::new(two()));
    let mut second = two();
    second.songs[0] = song(1, "Harbour", "A", "V C");
    hands.set(|s| s.after_reload = Some(second));
    // Seen at 60 s in the run; the next look at 65 s starts the minute.
    ticks(&live, &hands, 0, 120).await;
    assert_eq!(hands.imports(), NOTHING);
    ticks(&live, &hands, 125, 130).await;
    assert_eq!(hands.imports(), ["import [1, 2]"]);
}

#[tokio::test]
async fn nothing_is_done_while_music_plays_and_a_song_that_starts_in_the_middle_only_delays_it() {
    let (live, hands) = (live(), Fake::new(two()));
    hands.set(|s| s.playing = Some(true));
    ticks(&live, &hands, 0, 300).await;
    assert_eq!(hands.did(), NOTHING);
    assert!(text(&live).starts_with("Waiting for Playback to stop."));
    // Not connected: StagePilot cannot tell, so it does not act either.
    hands.set(|s| s.playing = None);
    ticks(&live, &hands, 305, 400).await;
    assert_eq!(hands.did(), NOTHING);
    // It starts while songs are added: the job stops by itself, and the rest follows when it is quiet.
    hands.set(|s| {
        s.playing = Some(false);
        s.imports = vec![Err(Stop::Later("A song is playing.".into()))];
    });
    live.tick(&hands, at(405)).await;
    assert_eq!(hands.imports().len(), 1);
    assert!(text(&live).starts_with("A song is playing."));
    hands.set(|s| s.playing = Some(true));
    ticks(&live, &hands, 410, 600).await;
    assert_eq!(hands.imports(), NOTHING);
    hands.set(|s| s.playing = Some(false));
    ticks(&live, &hands, 605, 700).await;
    assert_eq!(hands.imports(), ["import [1, 2]"]);
}

#[tokio::test]
async fn only_songs_that_are_in_the_plan_and_in_the_setlist_are_imported_and_the_others_are_named()
{
    let mut look = two();
    // In Playback, not in the plan.
    look.songs[1].plan_item = None;
    // A soundbed is no song: nothing is said about it.
    look.songs.push(SeenSong {
        is_song: false,
        plan_item: None,
        ..song(3, "Soft Piano Soundbed", "C", "")
    });
    // In the plan, not in Playback.
    look.unpaired = vec!["“Meadow” is in the service plan but not in Playback’s setlist.".into()];
    let (live, hands) = (live(), Fake::new(look));
    ticks(&live, &hands, 0, 60).await;
    assert_eq!(hands.imports(), ["import [1]"]);
    let said = notes(&live);
    assert!(said.contains("“Meadow” is in the service plan"), "{said}");
    assert!(
        said.contains("“Lantern” is in Playback but not in the service plan"),
        "{said}"
    );
    assert!(!said.contains("Soundbed"), "{said}");
    assert_eq!(lock(&live.line).state, Phase::NeedsPerson);
}

#[tokio::test]
async fn a_key_stagepilot_cannot_read_is_said() {
    let mut look = two();
    look.songs[0].key = Some("H#".into());
    look.songs[0].key_known = false;
    let (live, hands) = (live(), Fake::new(look));
    ticks(&live, &hands, 0, 60).await;
    assert!(notes(&live).contains("can’t read the key “H#” of “Harbour”"));
}

#[tokio::test]
async fn a_past_or_foreign_setlist_is_left_alone_with_its_reason() {
    let past = Look {
        date: Some(day(2026, 12, 27)),
        ..two()
    };
    let past_plan = Look {
        plan: Some(SeenPlan {
            date: day(2026, 12, 27),
            ..two().plan.unwrap()
        }),
        date: None,
        ..two()
    };
    let foreign = Look {
        is_the_plans: false,
        ..two()
    };
    let mut unmatched = two();
    unmatched.songs.iter_mut().for_each(|s| s.plan_item = None);
    let no_plan = Look {
        plan: None,
        ..two()
    };
    for (look, says) in [
        (past, "is from the past"),
        (past_plan, "service plan is from the past"),
        (foreign, "is not the setlist of the service on January 3"),
        (unmatched, "No song of"),
        (no_plan, "Waiting for a service plan."),
    ] {
        let (live, hands) = (live(), Fake::new(look));
        ticks(&live, &hands, 0, 300).await;
        ticks(&live, &hands, 5 * HOUR, 5 * HOUR + 10).await;
        assert_eq!(hands.did(), NOTHING, "{says}");
        assert!(text(&live).contains(says), "{}", text(&live));
    }
}

#[tokio::test]
async fn the_service_window_stops_the_import_and_the_lengths() {
    let (live, hands) = (live(), Fake::new(two()));
    hands.set(|s| s.window = Some("Waiting until the service is over.".into()));
    ticks(&live, &hands, 0, 300).await;
    ticks(&live, &hands, 5 * HOUR, 5 * HOUR + 60).await;
    assert_eq!(hands.did(), NOTHING);
    assert!(text(&live).contains("The lengths for Planning Center wait"));
    hands.set(|s| s.window = None);
    live.tick(&hands, at(5 * HOUR + 65)).await;
    assert_eq!(hands.did().last().unwrap(), "lengths");
}

#[tokio::test]
async fn without_an_earlier_import_the_songs_go_into_a_playlist_of_its_own_once_for_each_setlist() {
    let (live, hands) = (LiveMode::new(None), Fake::new(two()));
    hands.set(|s| s.playlists = vec!["somebodys".into()]);
    ticks(&live, &hands, 0, 300).await;
    let did = hands.did();
    let made: Vec<_> = did.iter().filter(|d| d.starts_with("make")).collect();
    assert_eq!(made, ["make January 3rd (StagePilot)"], "{did:?}");
    assert!(
        did.contains(&"import [1, 2] into made-1 end".to_string()),
        "{did:?}"
    );
    assert!(text(&live).contains("in the playlist “January 3rd (StagePilot)”"));

    // A change goes into the same one.
    let mut look = two();
    look.songs[0].picture = "another key".into();
    hands.show(look);
    ticks(&live, &hands, 305, 400).await;
    let did = hands.did();
    assert!(!did.iter().any(|d| d.starts_with("make")), "{did:?}");
    assert!(did.contains(&"import [1, 2] into made-1 end".to_string()));

    // Another setlist gets another one.
    let mut look = two();
    look.setlist_id += 1;
    hands.show(look);
    ticks(&live, &hands, 405, 500).await;
    assert!(hands
        .did()
        .contains(&"import [1, 2] into made-2 end".to_string()));

    // A person's import says where the songs go from then on.
    live.remember_import(PLAYLIST, Some("Worship"));
    hands.set(|s| s.playlists.push(PLAYLIST.into()));
    ticks(&live, &hands, 505, 510).await;
    assert!(hands
        .did()
        .contains(&format!("import [1, 2] into {PLAYLIST} Worship")));
    assert!(!text(&live).contains("in the playlist"));
}

#[tokio::test]
async fn a_playlist_that_is_gone_is_replaced_by_one_of_its_own_but_not_while_it_cannot_be_read() {
    let (live, hands) = (live(), Fake::new(two()));
    hands.set(|s| s.unreadable = true);
    ticks(&live, &hands, 0, 200).await;
    let did = hands.did();
    assert!(
        !did.iter()
            .any(|d| d.starts_with("make") || d.starts_with("import")),
        "{did:?}"
    );
    hands.set(|s| {
        s.unreadable = false;
        s.playlists = vec!["somebodys".into()];
    });
    ticks(&live, &hands, 205, 400).await;
    let did = hands.did();
    assert_eq!(did.iter().filter(|d| d.starts_with("make")).count(), 1);
    assert_eq!(
        did.iter().filter(|d| d.starts_with("import")).count(),
        1,
        "once: {did:?}"
    );
}

#[tokio::test]
async fn a_playlist_deleted_after_the_songs_were_added_is_noticed_with_nothing_else_changed() {
    let (live, hands) = (LiveMode::new(None), Fake::new(two()));
    hands.set(|s| s.playlists = vec!["somebodys".into()]);
    ticks(&live, &hands, 0, 300).await;
    let makes = |did: &[String]| did.iter().filter(|d| d.starts_with("make")).count();
    assert_eq!(makes(&hands.did()), 1);
    // An answer that cannot be read is no proof.
    hands.set(|s| {
        s.playlists.pop();
        s.unreadable = true;
    });
    ticks(&live, &hands, 305, 500).await;
    assert_eq!(makes(&hands.did()), 0);
    assert!(text(&live).starts_with("Ready"));
    hands.set(|s| s.unreadable = false);
    ticks(&live, &hands, 505, 700).await;
    let did = hands.did();
    assert_eq!(makes(&did), 1, "{did:?}");
    let imports = did.iter().filter(|d| d.starts_with("import")).count();
    assert_eq!(imports, 1, "{did:?}");
    assert!(text(&live).starts_with("Ready"));
}

#[tokio::test]
async fn songs_that_waited_in_a_deleted_playlist_are_not_spoken_of_any_more() {
    let (live, hands) = (LiveMode::new(None), Fake::new(two()));
    hands.set(|s| {
        s.playlists = vec!["somebodys".into()];
        s.open = Some(Open::Later("Slides are on screen.".into()));
    });
    ticks(&live, &hands, 0, 100).await;
    live.remember_rows(vec![OwnRow {
        playlist_id: "made-1".into(),
        opened: false,
        ..own(&two().songs[0])
    }]);
    ticks(&live, &hands, 105, 200).await;
    assert!(notes(&live).contains("has not opened “Harbour"));
    // The next one gets an id of its own, as in ProPresenter.
    hands.set(|s| {
        s.playlists.retain(|p| p != "made-1");
        s.playlists.push("made-by-somebody".into());
    });
    ticks(&live, &hands, 205, 500).await;
    assert!(text(&live).starts_with("Ready"), "{}", text(&live));
    let made = hands.did();
    assert!(made.contains(&"import [1, 2] into made-2 end".into()));
    assert!(!notes(&live).contains("Harbour"), "{}", notes(&live));
}

#[tokio::test]
async fn no_playlist_is_made_when_there_is_no_song_for_it() {
    let mut look = two();
    look.songs.iter_mut().for_each(|s| s.has_sections = false);
    let (live, hands) = (LiveMode::new(None), Fake::new(look));
    ticks(&live, &hands, 0, 200).await;
    let did = hands.did();
    assert!(!did.iter().any(|d| d.starts_with("make")), "{did:?}");
    assert_eq!(did.iter().filter(|d| *d == "reload").count(), 1, "{did:?}");
}

// ---- lyric lines, failures, rows -------------------------------------------------------------------------------------------------

#[tokio::test]
async fn lyric_lines_are_waited_for_and_then_the_songs_go_in_without_them() {
    let (live, hands) = (live(), Fake::new(two()));
    hands.set(|s| s.lines = Some(LiveLines::Waiting("Someone is using Playback.".into())));
    ticks(&live, &hands, 0, 60 + LINES_PATIENCE_S - 20).await;
    let did = hands.did();
    assert!(!did.iter().any(|d| d.starts_with("import")), "{did:?}");
    assert_eq!(did.iter().filter(|d| *d == "reload").count(), 1);
    ticks(
        &live,
        &hands,
        60 + LINES_PATIENCE_S,
        60 + LINES_PATIENCE_S + 20,
    )
    .await;
    assert_eq!(hands.imports(), ["import [1, 2]"]);
    assert!(notes(&live).contains("Lyric lines are not set yet: Someone is using Playback."));
}

#[tokio::test]
async fn a_song_that_fails_does_not_stop_the_others_and_is_tried_a_bounded_number_of_times() {
    let (live, hands) = (live(), Fake::new(two()));
    let partly = || {
        Ok(Imported {
            placed: vec![Placed {
                content_id: 1001,
                title: "Harbour".into(),
                file: copy_of(&two().songs[0]),
            }],
            left: vec!["“Lantern” was not added: no file.".into()],
            again: true,
        })
    };
    hands.set(|s| s.imports = (0..20).map(|_| partly()).collect());
    ticks(&live, &hands, 0, 65).await;
    assert!(text(&live).starts_with("1 song in ProPresenter. “Lantern” was not added"));
    ticks(&live, &hands, 70, 2 * HOUR).await;
    assert_eq!(hands.imports().len(), IMPORT_TRIES as usize);
    assert!(text(&live).starts_with("Ready: 1 song in ProPresenter."));
    assert!(notes(&live).contains("“Lantern” was not added"));
}

#[tokio::test]
async fn an_import_that_never_works_ends_after_its_tries() {
    let hands = Fake::new(two());
    for failed in [
        Stop::Failed("No answer.".into()),
        Stop::Later("No answer.".into()),
    ] {
        hands.set(|s| s.imports = vec![Err(failed); 20]);
        let mode = live();
        ticks(&mode, &hands, 0, 2 * HOUR).await;
        assert_eq!(hands.imports().len(), IMPORT_TRIES as usize);
        assert!(notes(&mode).contains("No answer."));
    }
}

#[tokio::test]
async fn a_row_on_screen_waits_and_an_unsafe_one_is_left_and_said() {
    let (live, hands) = (live(), Fake::new(two()));
    let old = OwnRow {
        file: "Harbour (1)".into(),
        ..own(&two().songs[0])
    };
    live.remember_rows(vec![old, own(&two().songs[0])]);
    hands.set(|s| s.swap = Some(Swap::Later("It is on screen now.".into())));
    ticks(&live, &hands, 0, 60).await;
    assert!(notes(&live).contains("The older row “Harbour (1)” is taken out when"));
    hands.did();
    ticks(&live, &hands, 65, 240).await;
    assert_eq!(hands.did().len(), 3, "once a minute, not at every look");
    hands.set(|s| s.swap = Some(Swap::NotSafe("Someone changed it.".into())));
    ticks(&live, &hands, 245, 900).await;
    assert_eq!(hands.did().len(), 1, "an unsafe row is never tried again");
    assert!(notes(&live).contains("still in the playlist: Someone changed it."));
}

#[tokio::test]
async fn an_on_screen_row_still_waiting_after_its_last_attempt_is_left_for_a_person() {
    let (live, hands) = (live(), Fake::new(two()));
    live.remember_rows(vec![OwnRow {
        file: "Older".into(),
        ..own(&two().songs[0])
    }]);
    hands.set(|s| s.swap = Some(Swap::Later("It is on screen now.".into())));
    ticks(&live, &hands, 0, 2 * HOUR).await;
    assert_eq!(
        hands.did().iter().filter(|d| d.starts_with("swap")).count(),
        usize::from(SWAP_TRIES)
    );
    assert!(notes(&live).contains("still in the playlist: It is on screen now."));
}

#[tokio::test]
async fn rows_of_another_setlist_playlist_or_song_are_never_given_away() {
    let (live, hands) = (live(), Fake::new(two()));
    let other = OwnRow {
        file: "Other".into(),
        ..own(&two().songs[0])
    };
    live.remember_rows(vec![
        OwnRow {
            setlist_id: 69,
            ..other.clone()
        },
        OwnRow {
            playlist_id: "PL-0".into(),
            ..other.clone()
        },
        OwnRow {
            content_id: 9,
            ..other
        },
    ]);
    ticks(&live, &hands, 0, 300).await;
    assert!(!hands.did().iter().any(|d| d.starts_with("swap")));
}

#[tokio::test]
async fn a_new_copy_is_opened_with_a_bounded_number_of_clicks() {
    let (live, hands) = (live(), Fake::new(two()));
    live.remember_rows(vec![OwnRow {
        opened: false,
        ..own(&two().songs[0])
    }]);
    hands.set(|s| s.open = Some(Open::Unsure("403".into())));
    ticks(&live, &hands, 0, 1800).await;
    let opens = hands.did().iter().filter(|d| d.starts_with("open")).count();
    assert_eq!(opens, OPEN_TRIES as usize);
    assert!(notes(&live).contains("Click “Harbour"));
}

#[tokio::test]
async fn while_something_is_on_screen_a_new_copy_waits_and_is_opened_afterwards() {
    let (live, hands) = (live(), Fake::new(two()));
    live.remember_rows(vec![OwnRow {
        opened: false,
        ..own(&two().songs[0])
    }]);
    hands.set(|s| s.open = Some(Open::Later("Slides are on screen.".into())));
    ticks(&live, &hands, 0, 1800).await;
    assert!(notes(&live)
        .contains("StagePilot does it when nothing is on screen and nobody uses the computer"));
    assert!(!notes(&live).contains("Click “Harbour"));
    hands.set(|s| s.open = None);
    ticks(&live, &hands, 1805, 1900).await;
    assert!(!notes(&live).contains("Harbour"), "{}", notes(&live));
}

#[tokio::test]
async fn what_auto_presenter_cannot_follow_is_said_under_the_switch() {
    let (live, hands) = (live(), Fake::new(two()));
    let why = "Auto-Presenter, “Lantern”: cannot tell which clock these cues use";
    hands.set(|s| s.follow = vec![why.into()]);
    ticks(&live, &hands, 0, 60).await;
    assert!(notes(&live).contains(why));
}

// ---- the lengths -----------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_lengths_are_written_once_four_hours_after_the_last_change() {
    let (live, hands) = (live(), Fake::new(two()));
    ticks(&live, &hands, 0, 60).await;
    // A change after an hour: four hours from there.
    let mut look = two();
    look.songs[1].length_s = Some(250.0);
    look.songs[1].picture = "D V C B B".into();
    look.unpaired = vec!["“Meadow” in the service plan is not surely the song.".into()];
    hands.show(look);
    ticks(&live, &hands, HOUR, HOUR + 60).await;
    hands.did();
    ticks(&live, &hands, 5 * HOUR - 60, 5 * HOUR - 5).await;
    assert_eq!(hands.did(), NOTHING);
    ticks(&live, &hands, 5 * HOUR, 12 * HOUR).await;
    assert_eq!(hands.did(), ["lengths"], "once, however long it goes on");
    let written = lock(&hands.state).written.remove(0);
    assert_eq!(written.plan_id, "plan-1");
    assert_eq!(written.plan_date, day(2027, 1, 3));
    assert_eq!(written.service_type_id.as_deref(), Some("type-1"));
    let items: Vec<_> = written
        .items
        .iter()
        .map(|(item, length)| (item.as_str(), *length))
        .collect();
    assert_eq!(items, [("item-1", 201.0), ("item-2", 250.0)]);
    let said = text(&live);
    assert!(
        said.contains("Lengths of 2 songs went to Planning Center at 1:00 AM."),
        "{said}"
    );
    assert_eq!(notes(&live).matches("“Meadow”").count(), 1, "named once");
}

#[tokio::test]
async fn playing_starts_the_four_hours_again() {
    let (live, hands) = (live(), Fake::new(two()));
    ticks(&live, &hands, 0, 60).await;
    hands.set(|s| s.playing = Some(true));
    ticks(&live, &hands, 3 * HOUR, 4 * HOUR + 30).await;
    hands.set(|s| s.playing = Some(false));
    hands.did();
    ticks(&live, &hands, 4 * HOUR + 35, 8 * HOUR - 65).await;
    assert_eq!(hands.did(), NOTHING);
    ticks(&live, &hands, 8 * HOUR, 8 * HOUR + 60).await;
    assert_eq!(hands.did(), ["lengths"]);
}

#[tokio::test]
async fn a_restart_neither_loses_nor_repeats_the_import_or_the_lengths() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("live-mode.json");
    let hands = Fake::new(two());
    let first = LiveMode::new(Some(path.clone()));
    first.remember_import(PLAYLIST, None);
    ticks(&first, &hands, 0, 60).await;
    drop(first);
    hands.did();
    let second = LiveMode::new(Some(path.clone()));
    ticks(&second, &hands, 2 * HOUR, 2 * HOUR + 300).await;
    assert_eq!(hands.did(), NOTHING, "the songs are in already");
    // Playback is off by then: what the write needs was kept.
    hands.set(|s| s.look = Some(Err("Waiting for the Library Link.".into())));
    ticks(&second, &hands, 4 * HOUR, 4 * HOUR + 60).await;
    assert_eq!(hands.did(), ["lengths"]);
    drop(second);
    let third = LiveMode::new(Some(path.clone()));
    hands.show(two());
    ticks(&third, &hands, 5 * HOUR, 12 * HOUR).await;
    assert_eq!(hands.did(), NOTHING, "written once");
    // A damaged file remembers nothing and stops nothing.
    std::fs::write(&path, b"{not json").unwrap();
    assert_eq!(LiveMode::new(Some(path)).saved(), Saved::default());
}

#[tokio::test]
async fn a_length_write_that_fails_is_tried_a_bounded_number_of_times() {
    let (live, hands) = (live(), Fake::new(two()));
    let failed = || Err(Stop::Failed("No answer.".into()));
    hands.set(|s| s.lengths = (0..20).map(|_| failed()).collect());
    ticks(&live, &hands, 0, 60).await;
    hands.did();
    ticks(&live, &hands, 4 * HOUR, 12 * HOUR).await;
    assert_eq!(hands.did().len(), LENGTHS_TRIES as usize);
    assert!(text(&live).contains("Lengths were not sent to Planning Center: No answer."));
}

#[tokio::test]
async fn lengths_are_not_written_after_the_service() {
    let (live, hands) = (live(), Fake::new(two()));
    ticks(&live, &hands, 0, 60).await;
    hands.did();
    // StagePilot was off for a week.
    live.tick(&hands, at(7 * 24 * HOUR)).await;
    assert_eq!(hands.did(), NOTHING);
    assert_eq!(live.saved().lengths.unwrap().state, LengthsState::Skipped);
}

#[tokio::test]
async fn switching_off_forgets_what_waits_and_keeps_which_rows_are_stagepilots() {
    let (live, hands) = (live(), Fake::new(two()));
    ticks(&live, &hands, 0, 60).await;
    live.remember_rows(vec![own(&two().songs[0])]);
    hands.did();
    hands.on.store(false, Ordering::SeqCst);
    ticks(&live, &hands, 65, 70).await;
    let saved = live.saved();
    assert_eq!(saved.lengths, None);
    assert_eq!(saved.activity, None);
    assert_eq!(saved.done, None);
    assert_eq!(saved.rows.len(), 1);
    ticks(&live, &hands, 4 * HOUR, 5 * HOUR).await;
    assert_eq!(hands.did(), NOTHING);
}
