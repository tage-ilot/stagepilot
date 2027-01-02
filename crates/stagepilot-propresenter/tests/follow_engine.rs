//! Following Playback with the lyrics in ProPresenter, against the fake ProPresenter (`FakeApi` on a `FakeHost` of made-up song
//! files) and the numeric fixture of a real 54-cue song (times, slide numbers, section names and group cue counts; no words).
//! The follower is driven step by step with its own clock, so every trigger and its flat slide number can be asserted exactly,
//! and the fake says which RAW cue of the file each flat number really showed (it flattens the file's arrangement on its own).

use serde_json::Value;
use stagepilot_propresenter::follow::binding::{Binding, BindingStore, MemoryBindingStore};
use stagepilot_propresenter::follow::engine::{
    FollowState, Follower, Input, PlaybackNow, SongView, Timing, HOLD_REASON,
};
use stagepilot_propresenter::follow::prepare::{
    Preparer, Readiness, SongInput, SongStatus, ARRANGEMENT_CHANGED, FOLLOWING_BY_CUES,
    LINK_NOT_READY, NOT_IN_PLAYLIST, NO_ACTIVE_PLAYLIST, NO_CUES_TEXT,
};
use stagepilot_propresenter::follow::{CueProblem, LyricCue, Section, HASH_VERSION};
use stagepilot_propresenter::link::api::fake::{entry_uuid, FakeApi, Loading, Trigger};
use stagepilot_propresenter::link::api::ApiError;
use stagepilot_propresenter::link::fake::FakeHost;
use stagepilot_propresenter::pro_file::synthetic::SyntheticSong;
use std::collections::BTreeSet;
use std::sync::Arc;

const FIXTURE: &str = include_str!("fixtures/oh-my-soul-lyric-cues.fixture.json");
const TEMPLATES: &str = include_str!("fixtures/oh-my-soul-templates.fixture.json");
/// The `Playback` arrangement of the fixture song: one entry per Playback section, as a position in the file's groups.
const ARRANGEMENT: [usize; 23] = [
    0, 1, 2, 3, 4, 5, 6, 7, 4, 8, 5, 9, 10, 10, 11, 12, 13, 14, 8, 8, 15, 16, 17,
];

struct Fixture {
    cues: Vec<LyricCue>,
    sections: Vec<Section>,
    groups: Vec<(String, usize)>,
}

fn fixture() -> Fixture {
    let v: Value = serde_json::from_str(FIXTURE).unwrap();
    Fixture {
        cues: v["cues"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| LyricCue {
                time_s: c["time_s"].as_f64().unwrap(),
                slide: c["slide"].as_u64().unwrap() as u32,
            })
            .collect(),
        sections: v["sections"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| Section {
                name: s["name"].as_str().unwrap().to_string(),
                start: s["start_s"].as_f64().unwrap(),
                end: s["end_s"].as_f64().unwrap(),
            })
            .collect(),
        groups: v["file_groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| {
                (
                    g["name"].as_str().unwrap().to_string(),
                    g["cues"].as_u64().unwrap() as usize,
                )
            })
            .collect(),
    }
}

fn oh_my_soul() -> SyntheticSong {
    let f = fixture();
    let mut song = SyntheticSong::new("Oh My Soul").id(1001).seed(1);
    for (i, (name, cues)) in f.groups.iter().enumerate() {
        let slides: Vec<Option<&str>> = (0..*cues)
            .map(|_| if i == 0 { None } else { Some("la") })
            .collect();
        song = song.group_with_blanks(name, &slides);
    }
    song.arrangement("Playback", &ARRANGEMENT).selected(0)
}

/// A small song with no cues: Count Off, a 2-slide verse and a 3-slide chorus; the Playback arrangement plays them once.
fn plain_song(title: &str, id: u64, seed: u32) -> SyntheticSong {
    SyntheticSong::new(title)
        .id(id)
        .seed(seed)
        .group_with_blanks("", &[None])
        .group("Verse", &["v1", "v2"])
        .group("Chorus", &["c1", "c2", "c3"])
        .arrangement("Playback", &[0, 1, 2])
        .selected(0)
}

fn plain_sections() -> Vec<Section> {
    vec![
        Section {
            name: "Count Off".into(),
            start: 0.0,
            end: 4.0,
        },
        Section {
            name: "Verse".into(),
            start: 4.0,
            end: 12.0,
        },
        Section {
            name: "Chorus".into(),
            start: 12.0,
            end: 24.0,
        },
    ]
}

struct Rig {
    host: Arc<FakeHost>,
    api: Arc<FakeApi>,
    playlist: String,
    store: Arc<MemoryBindingStore>,
    preparer: Preparer,
}

/// A playlist `Sunday` with `Oh My Soul` (item 0), `Second Song` (item 1) and `Plain Song` (item 2), all `Playback` copies.
fn rig() -> Rig {
    rig_with(oh_my_soul())
}

/// [`rig`] with another file for `Oh My Soul` (one with slides added, say).
fn rig_with(oh_my_soul: SyntheticSong) -> Rig {
    install_log();
    let host = Arc::new(
        FakeHost::new()
            .with_library("Playback")
            .with_file("Playback", "Oh My Soul.pro", &oh_my_soul.build())
            .with_file(
                "Playback",
                "Second Song.pro",
                &plain_song("Second Song", 1002, 2).build(),
            )
            .with_file(
                "Playback",
                "Plain Song.pro",
                &plain_song("Plain Song", 1003, 3).build(),
            ),
    );
    let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
    let item = |name: &str| {
        FakeApi::presentation_item(
            &entry_uuid("Playback", &format!("{name}.pro")),
            name,
            "Playback",
            0.0,
        )
    };
    let playlist = api.add_playlist(
        "Sunday",
        None,
        vec![item("Oh My Soul"), item("Second Song"), item("Plain Song")],
    );
    let store = Arc::new(MemoryBindingStore::default());
    let preparer = Preparer::new(store.clone());
    Rig {
        host,
        api,
        playlist,
        store,
        preparer,
    }
}

fn inputs(with_cues: bool) -> Vec<SongInput> {
    let f = fixture();
    vec![
        SongInput {
            lyric_cue_type_id: None,
            key: "oms".into(),
            title: "Oh My Soul".into(),
            playback_song_id: Some(11),
            content_id: Some(1001),
            sections: f.sections.clone(),
            original: Vec::new(),
            cues: if with_cues {
                f.cues.clone()
            } else {
                Vec::new()
            },
        },
        SongInput {
            lyric_cue_type_id: None,
            key: "second".into(),
            title: "Second Song".into(),
            playback_song_id: Some(12),
            content_id: Some(1002),
            sections: plain_sections(),
            original: Vec::new(),
            cues: [(4.0, 1), (8.0, 2), (12.0, 3), (16.0, 4), (20.0, 5)]
                .into_iter()
                .map(|(time_s, slide)| LyricCue { time_s, slide })
                .collect(),
        },
        SongInput {
            lyric_cue_type_id: None,
            key: "plain".into(),
            title: "Plain Song".into(),
            playback_song_id: Some(13),
            content_id: Some(1003),
            sections: plain_sections(),
            original: Vec::new(),
            cues: Vec::new(),
        },
    ]
}

fn view(status: &SongStatus) -> SongView {
    SongView {
        key: status.key.clone(),
        title: status.title.clone(),
        readiness_text: status.readiness.text(),
        prepared: status.prepared.clone(),
    }
}

/// The three songs, found in the active playlist (as when the person has not used the Presenter Link on this computer).
async fn songs(rig: &Rig, with_cues: bool) -> Vec<SongView> {
    rig.api.focus_playlist(&rig.playlist, 0);
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &inputs(with_cues), true)
        .await;
    rig.api.clear_calls();
    statuses.iter().map(view).collect()
}

struct Clock {
    now: f64,
    position: f64,
}

impl Clock {
    fn start(position: f64) -> Self {
        Self { now: 0.0, position }
    }
}

/// Runs `secs` seconds of 100 ms steps. While playing the position moves with the clock; otherwise it stays.
async fn advance(
    follower: &mut Follower,
    api: &FakeApi,
    song: &SongView,
    clock: &mut Clock,
    secs: f64,
    playing: bool,
    offset_ms: i32,
) {
    let steps = (secs * 10.0).round() as usize;
    for _ in 0..steps {
        clock.now += 0.1;
        if playing {
            clock.position += 0.1;
        }
        let input = Input {
            now: clock.now,
            enabled: true,
            offset_ms,
            playback: Some(PlaybackNow {
                position: clock.position,
                playing,
                ..PlaybackNow::default()
            }),
            song: Some(song),
        };
        follower.step(api, &input).await;
    }
}

/// `item:<index>` and `slide:<n>`, in order.
fn log(api: &FakeApi) -> Vec<String> {
    api.triggers()
        .iter()
        .map(|t| match t {
            Trigger::Item { index, .. } => format!("item:{index}"),
            Trigger::Slide(n) => format!("slide:{n}"),
        })
        .collect()
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(ToString::to_string).collect()
}

// ---- the scripted run ---------------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_real_song_is_followed_through_play_pause_seek_loop_stop_new_song_and_play_from_the_middle(
) {
    let rig = rig();
    let all = songs(&rig, true).await;
    let (oms, second) = (&all[0], &all[1]);
    assert_eq!(oms.readiness_text, FOLLOWING_BY_CUES);
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(0.0);

    // Play from the top: the item (cue 0, the blank Count Off) and then the cues at 3.53 s and 8.17 s (flat slides 1 and 2).
    advance(&mut follower, &rig.api, oms, &mut clock, 9.0, true, 0).await;
    assert_eq!(log(&rig.api), strings(&["item:0", "slide:1", "slide:2"]));
    assert_eq!(rig.api.raw_on_screen(), Some(2));
    assert_eq!(follower.handle().status().state, FollowState::Following);

    // Pause: nothing is triggered for as long as it lasts, and the slide stays.
    advance(&mut follower, &rig.api, oms, &mut clock, 5.0, false, 0).await;
    assert_eq!(log(&rig.api).len(), 3);
    assert_eq!(rig.api.raw_on_screen(), Some(2));

    // A scrub into the verse while paused shows its slide (the cue at 11.12 s is flat slide 3), and Play shows nothing twice.
    clock.position = 14.0;
    advance(&mut follower, &rig.api, oms, &mut clock, 2.0, false, 0).await;
    assert_eq!(
        log(&rig.api),
        strings(&["item:0", "slide:1", "slide:2", "slide:3"])
    );
    advance(&mut follower, &rig.api, oms, &mut clock, 14.0, true, 0).await;
    // Then 15.13 s, 19.33 s, 23.12 s and 27.48 s (the second Verse 1 starts at 28.23 s).
    assert_eq!(
        log(&rig.api),
        strings(&[
            "item:0", "slide:1", "slide:2", "slide:3", "slide:4", "slide:5", "slide:6", "slide:7"
        ])
    );
    assert_eq!(rig.api.raw_on_screen(), Some(7));

    // Play on to 40 s (cues at 31.18, 35.5 and 39.3 s), then Playback loops the section back to 28.3 s.
    let before = log(&rig.api).len();
    let to_forty = 40.0 - clock.position;
    advance(&mut follower, &rig.api, oms, &mut clock, to_forty, true, 0).await;
    assert_eq!(
        &log(&rig.api)[before..],
        strings(&["slide:8", "slide:9", "slide:10"])
    );
    clock.position = 28.3;
    advance(&mut follower, &rig.api, oms, &mut clock, 5.0, true, 0).await;
    assert_eq!(
        &log(&rig.api)[before + 3..],
        strings(&["slide:7", "slide:8"]),
        "the loop is followed back to the section's first slide and on"
    );

    // Pause and rewind to the top: the song's first slide, once, and not its playlist item.
    let count = log(&rig.api).len();
    advance(&mut follower, &rig.api, oms, &mut clock, 1.0, false, 0).await;
    clock.position = 0.0;
    advance(&mut follower, &rig.api, oms, &mut clock, 4.0, false, 0).await;
    assert_eq!(&log(&rig.api)[count..], strings(&["slide:0"]));
    assert_eq!(rig.api.raw_on_screen(), Some(0));
    let count = count + 1;

    // A new song starts: its playlist item is shown (item 1) and its cues take over from there (flat slide 1 at 4 s).
    let mut clock = Clock::start(0.0);
    advance(&mut follower, &rig.api, second, &mut clock, 5.0, true, 0).await;
    assert_eq!(&log(&rig.api)[count..], strings(&["item:1", "slide:1"]));
    assert_eq!(rig.api.active_file().as_deref(), Some("Second Song"));

    // Play from the middle: the item first, then the slide wanted at 90 s at once (the second Chorus: cue 11 at flat 24).
    let count = log(&rig.api).len();
    let mut clock = Clock::start(90.0);
    advance(&mut follower, &rig.api, oms, &mut clock, 0.3, true, 0).await;
    assert_eq!(&log(&rig.api)[count..], strings(&["item:0", "slide:24"]));
    assert_eq!(rig.api.raw_on_screen(), Some(11));
}

#[tokio::test]
async fn every_cue_of_the_real_song_shows_the_raw_cue_playback_meant() {
    // Played right through, each trigger's flat number must show exactly the raw cue Playback's cue named. The fake works the
    // raw index out from the file's own arrangement, independently of the schedule.
    let rig = rig();
    let all = songs(&rig, true).await;
    let f = fixture();
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(0.0);
    let mut raws: Vec<usize> = Vec::new();
    for cue in &f.cues {
        let to = cue.time_s + 0.05;
        let secs = to - clock.position;
        advance(
            &mut follower,
            &rig.api,
            &all[0],
            &mut clock,
            (secs * 10.0).ceil() / 10.0,
            true,
            0,
        )
        .await;
        raws.push(rig.api.raw_on_screen().unwrap());
    }
    let wanted: Vec<usize> = f.cues.iter().map(|c| c.slide as usize).collect();
    assert_eq!(raws, wanted);
}

#[tokio::test]
async fn a_song_with_no_cues_triggers_nothing_and_the_next_song_follows() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(0.0);
    advance(&mut follower, &rig.api, &all[2], &mut clock, 22.0, true, 0).await;
    assert!(rig.api.calls().is_empty(), "{:?}", rig.api.calls());
    assert_eq!(follower.handle().status().state, FollowState::NotFollowed);
    assert_eq!(
        follower.handle().status().message,
        "Not available: Playback has no lyric cues for this song"
    );

    clock.position = 0.0;
    advance(&mut follower, &rig.api, &all[0], &mut clock, 9.0, true, 0).await;
    assert_eq!(log(&rig.api), strings(&["item:0", "slide:1", "slide:2"]));
    assert_eq!(follower.handle().status().state, FollowState::Following);
}

#[tokio::test]
async fn seeking_into_a_cue_less_song_triggers_nothing() {
    let rig = rig();
    let all = songs(&rig, false).await;
    assert_eq!(all[0].readiness_text, NO_CUES_TEXT);
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(4.5);
    advance(&mut follower, &rig.api, &all[0], &mut clock, 0.2, true, 0).await;
    assert!(rig.api.calls().is_empty());
    assert_eq!(follower.handle().status().state, FollowState::NotFollowed);
}

#[tokio::test]
async fn the_offset_moves_every_slide_change() {
    for (offset_ms, first_at) in [(0, 4.0), (500, 3.5), (-500, 4.5), (2000, 2.0)] {
        let rig = rig();
        let all = songs(&rig, true).await;
        let second = &all[1];
        let mut follower = Follower::new(Timing::default());
        let mut clock = Clock::start(0.0);
        // Up to just before the slide: only the item.
        advance(
            &mut follower,
            &rig.api,
            second,
            &mut clock,
            first_at - 0.15,
            true,
            offset_ms,
        )
        .await;
        assert_eq!(
            log(&rig.api),
            strings(&["item:1"]),
            "offset {offset_ms}: too early"
        );
        advance(
            &mut follower,
            &rig.api,
            second,
            &mut clock,
            0.3,
            true,
            offset_ms,
        )
        .await;
        assert_eq!(
            log(&rig.api),
            strings(&["item:1", "slide:1"]),
            "offset {offset_ms}: the slide is due at {first_at} s"
        );
    }
}

// ---- scrubbing while paused --------------------------------------------------------------------------------------------

/// `Oh My Soul` played to 12 s (flat slide 3) and paused there for a second.
async fn paused_at_twelve(rig: &Rig, song: &SongView) -> (Follower, Clock) {
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(10.0);
    advance(&mut follower, &rig.api, song, &mut clock, 2.0, true, 0).await;
    advance(&mut follower, &rig.api, song, &mut clock, 1.0, false, 0).await;
    assert_eq!(log(&rig.api), strings(&["item:0", "slide:2", "slide:3"]));
    (follower, clock)
}

#[tokio::test]
async fn a_drag_shows_only_the_slide_where_it_ends() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let (mut follower, mut clock) = paused_at_twelve(&rig, &all[0]).await;
    for _ in 0..20 {
        clock.position += 1.4;
        advance(&mut follower, &rig.api, &all[0], &mut clock, 0.1, false, 0).await;
    }
    assert_eq!(
        log(&rig.api).len(),
        3,
        "still dragging, at {}",
        clock.position
    );
    // 40 s: the cue at 39.3 s is flat slide 10.
    advance(&mut follower, &rig.api, &all[0], &mut clock, 1.0, false, 0).await;
    assert_eq!(&log(&rig.api)[3..], strings(&["slide:10"]));
    // A small step after that is followed too: 38 s is flat slide 9.
    clock.position = 38.0;
    advance(&mut follower, &rig.api, &all[0], &mut clock, 1.0, false, 0).await;
    assert_eq!(&log(&rig.api)[4..], strings(&["slide:9"]));
}

#[tokio::test]
async fn a_corrected_position_after_a_pause_is_no_scrub() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let (mut follower, mut clock) = paused_at_twelve(&rig, &all[0]).await;
    // The cue is at 11.12 s: a report 0.95 s earlier is before it.
    clock.position = 11.05;
    advance(&mut follower, &rig.api, &all[0], &mut clock, 3.0, false, 0).await;
    assert_eq!(log(&rig.api).len(), 3);
}

#[tokio::test]
async fn a_scrub_while_paused_never_takes_the_screen_from_a_person() {
    let rig = rig();
    let all = songs(&rig, true).await;
    // Another presentation (a sermon), then another slide of the song. In the last case the click comes just before the scrub.
    for case in 0..3 {
        let (mut follower, mut clock) = paused_at_twelve(&rig, &all[0]).await;
        if case == 0 {
            assert!(rig.api.open_presentation("Second Song"));
        } else {
            rig.api.click_slide(9);
        }
        let shown = rig.api.on_screen();
        if case < 2 {
            advance(&mut follower, &rig.api, &all[0], &mut clock, 1.0, false, 0).await;
        }
        for position in [40.0, 0.0, 30.0, 90.0] {
            clock.position = position;
            advance(&mut follower, &rig.api, &all[0], &mut clock, 2.0, false, 0).await;
        }
        assert_eq!(log(&rig.api).len(), 3, "case {case}");
        assert_eq!(rig.api.on_screen(), shown, "case {case}");
        assert_eq!(follower.handle().status().state, FollowState::Held);
        // Play in another section than the click's: the song has the screen again.
        advance(&mut follower, &rig.api, &all[0], &mut clock, 1.0, true, 0).await;
        assert_eq!(rig.api.active_file().as_deref(), Some("Oh My Soul"));
        assert_eq!(follower.handle().status().state, FollowState::Following);
        rig.api.clear_calls();
    }
}

#[tokio::test]
async fn a_song_that_was_only_loaded_shows_nothing_when_it_is_scrubbed() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(0.0);
    for position in [0.0, 40.0, 90.0, 0.0] {
        clock.position = position;
        advance(&mut follower, &rig.api, &all[0], &mut clock, 2.0, false, 0).await;
    }
    assert!(log(&rig.api).is_empty());
}

#[tokio::test]
async fn a_song_that_ended_keeps_its_last_slide_when_playback_goes_back_to_the_top() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(11.0);
    advance(&mut follower, &rig.api, &all[1], &mut clock, 12.0, true, 0).await;
    assert_eq!(log(&rig.api).last().map(String::as_str), Some("slide:5"));
    let count = log(&rig.api).len();
    clock.position = 0.0;
    advance(&mut follower, &rig.api, &all[1], &mut clock, 3.0, false, 0).await;
    assert_eq!(log(&rig.api).len(), count);
    // Back into the song is a person's scrub.
    clock.position = 13.0;
    advance(&mut follower, &rig.api, &all[1], &mut clock, 1.0, false, 0).await;
    assert_eq!(&log(&rig.api)[count..], strings(&["slide:3"]));
}

// ---- the operator ------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_click_in_propresenter_holds_the_song_until_the_next_section_and_then_it_follows_again() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let oms = &all[0];
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(10.0);
    advance(&mut follower, &rig.api, oms, &mut clock, 2.0, true, 0).await;
    assert_eq!(log(&rig.api), strings(&["item:0", "slide:2", "slide:3"]));

    // A person clicks another slide of the song.
    rig.api.click_slide(9);
    advance(&mut follower, &rig.api, oms, &mut clock, 0.5, true, 0).await;
    let status = follower.handle().status();
    assert_eq!(status.state, FollowState::Held);
    assert_eq!(status.hold_reason.as_deref(), Some(HOLD_REASON));
    assert_eq!(
        HOLD_REASON,
        "Paused: someone changed the slide in ProPresenter"
    );
    // The rest of the verse goes by (cues at 15.13, 19.33, 23.12 s): nothing is triggered, the person's slide stays.
    advance(&mut follower, &rig.api, oms, &mut clock, 14.0, true, 0).await;
    assert_eq!(log(&rig.api).len(), 3);
    assert_eq!(rig.api.on_screen().map(|s| s.1), Some(9));
    assert_eq!(follower.handle().status().state, FollowState::Held);
    // The second Verse 1 (its first cue is at 27.48 s) ends the hold and its first slide is shown.
    advance(&mut follower, &rig.api, oms, &mut clock, 2.0, true, 0).await;
    assert_eq!(log(&rig.api).last().map(String::as_str), Some("slide:7"));
    assert_eq!(log(&rig.api).len(), 4);
    let status = follower.handle().status();
    assert_eq!(status.state, FollowState::Following);
    assert_eq!(status.hold_reason, None);
    assert_eq!(rig.api.raw_on_screen(), Some(7));
}

#[tokio::test]
async fn a_hold_survives_a_loop_of_its_section_and_a_seek_to_another_section_ends_it() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let oms = &all[0];
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(13.0);
    advance(&mut follower, &rig.api, oms, &mut clock, 1.0, true, 0).await;
    rig.api.click_slide(1);
    advance(&mut follower, &rig.api, oms, &mut clock, 0.6, true, 0).await;
    assert_eq!(follower.handle().status().state, FollowState::Held);
    let count = log(&rig.api).len();
    // Playback loops this section: 25 s back to 13 s. Still the same section.
    clock.position = 13.0;
    advance(&mut follower, &rig.api, oms, &mut clock, 8.0, true, 0).await;
    assert_eq!(log(&rig.api).len(), count);
    assert_eq!(follower.handle().status().state, FollowState::Held);
    // A jump into the Intro is another section: the hold ends and the Intro's slide is shown.
    clock.position = 5.0;
    advance(&mut follower, &rig.api, oms, &mut clock, 0.2, true, 0).await;
    assert_eq!(follower.handle().status().state, FollowState::Following);
    assert_eq!(log(&rig.api).last().map(String::as_str), Some("slide:1"));
}

#[tokio::test]
async fn another_song_opened_in_propresenter_is_a_click_too() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(10.0);
    advance(&mut follower, &rig.api, &all[0], &mut clock, 2.0, true, 0).await;
    assert!(rig.api.open_presentation("Second Song"));
    advance(&mut follower, &rig.api, &all[0], &mut clock, 14.0, true, 0).await;
    assert_eq!(follower.handle().status().state, FollowState::Held);
    assert_eq!(rig.api.active_file().as_deref(), Some("Second Song"));
    assert_eq!(rig.api.slides_triggered(), vec![2, 3]);
    // At the next section the song's own presentation comes back (the item first), then its slide.
    advance(&mut follower, &rig.api, &all[0], &mut clock, 2.0, true, 0).await;
    assert_eq!(
        &log(&rig.api)[3..],
        strings(&["item:0", "slide:7"]),
        "the wrong presentation was on screen"
    );
    assert_eq!(rig.api.active_file().as_deref(), Some("Oh My Soul"));
}

#[tokio::test]
async fn a_wrong_presentation_is_shown_again_at_most_once_every_two_seconds() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(24.0);
    advance(&mut follower, &rig.api, &all[0], &mut clock, 1.0, true, 0).await;
    // Someone opens another song: held until the next section (its first cue is at 27.48 s) ...
    assert!(rig.api.open_presentation("Second Song"));
    advance(&mut follower, &rig.api, &all[0], &mut clock, 2.0, true, 0).await;
    assert_eq!(follower.handle().status().state, FollowState::Held);
    // ... where the song's item is shown again, but ProPresenter ignores the item triggers from now on.
    rig.api.ignore_item_triggers(true);
    rig.api.clear_calls();
    // For six seconds (5.6 s of them in the new section) the item is asked for no more than once per two seconds, and no slide
    // is triggered into the wrong song.
    advance(&mut follower, &rig.api, &all[0], &mut clock, 6.0, true, 0).await;
    let items = rig.api.item_triggers();
    assert!((2..=3).contains(&items), "{:?}", log(&rig.api));
    assert!(rig.api.slides_triggered().is_empty(), "{:?}", log(&rig.api));
    // Between the tries nothing is asked, so it is not a loop of reads either.
    let reads = rig
        .api
        .calls()
        .iter()
        .filter(|c| c.starts_with("active_presentation"))
        .count();
    // (Each try also asks every 50 ms for up to 0.6 s whether the item has come up: 13 reads.)
    assert!(
        reads <= 10 + 13 * items,
        "{reads} reads: {:?}",
        rig.api.calls()
    );
    assert_eq!(rig.api.active_file().as_deref(), Some("Second Song"));
    assert_eq!(follower.handle().status().state, FollowState::Following);
}

// ---- ProPresenter switches late ------------------------------------------------------------------------------------------

#[tokio::test]
async fn an_item_that_propresenter_switches_100_ms_late_is_shown_once_and_counted_as_good() {
    let rig = rig();
    let all = songs(&rig, true).await;
    // The rig run: the trigger is answered, the presentation is the active one about 105 ms later.
    // Another song is on screen, so the item really has to switch it.
    assert!(rig.api.open_presentation("Second Song"));
    rig.api
        .switch_items_after(std::time::Duration::from_millis(100));
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(61.0);
    // 6 s of steps is far past the 2 s the item used to be shown again after.
    advance(&mut follower, &rig.api, &all[0], &mut clock, 6.0, true, 0).await;
    assert_eq!(rig.api.item_triggers(), 1, "{:?}", log(&rig.api));
    assert_eq!(&log(&rig.api)[..2], strings(&["item:0", "slide:15"]));
    let items: Vec<_> = follower
        .handle()
        .recent_triggers()
        .into_iter()
        .filter(|r| r.slide == 0)
        .collect();
    assert_eq!(items.len(), 1, "{items:?}");
    assert!(items[0].ok, "{items:?}");
    assert_eq!(follower.handle().status().state, FollowState::Following);
}

#[tokio::test]
async fn an_item_that_shows_up_after_the_wait_is_not_triggered_again() {
    let rig = rig();
    let all = songs(&rig, true).await;
    // Later than the 0.6 s the item is waited for: that try counts as failed ...
    assert!(rig.api.open_presentation("Second Song"));
    rig.api
        .switch_items_after(std::time::Duration::from_millis(800));
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(61.0);
    advance(&mut follower, &rig.api, &all[0], &mut clock, 0.1, true, 0).await;
    assert_eq!(rig.api.item_triggers(), 1);
    let first = follower.handle().recent_triggers();
    assert!(!first[0].ok, "{first:?} {:?}", rig.api.calls());
    // ... but ProPresenter did switch. At the next try the item is on screen, so it is not triggered a second time.
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    advance(&mut follower, &rig.api, &all[0], &mut clock, 4.0, true, 0).await;
    assert_eq!(rig.api.item_triggers(), 1, "{:?}", log(&rig.api));
    assert_eq!(rig.api.active_file().as_deref(), Some("Oh My Soul"));
    assert_eq!(follower.handle().status().state, FollowState::Following);
    assert!(
        !rig.api.slides_triggered().is_empty(),
        "{:?}",
        log(&rig.api)
    );
}

// ---- failures ----------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn five_failed_triggers_pause_following_until_try_again() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(0.0);
    advance(&mut follower, &rig.api, &all[0], &mut clock, 4.0, true, 0).await;
    assert_eq!(log(&rig.api), strings(&["item:0", "slide:1"]));
    rig.api.fail_triggers(Some(ApiError::Status(500)));
    // The cue at 8.17 s cannot be shown. It is tried once a second, five times, and then not any more.
    advance(&mut follower, &rig.api, &all[0], &mut clock, 15.0, true, 0).await;
    // One earlier success, then five tries a second apart (slide 2 until the cue at 11.12 s makes slide 3 the wanted one).
    assert_eq!(rig.api.slides_triggered(), vec![1, 2, 2, 2, 3, 3]);
    let status = follower.handle().status();
    assert_eq!(status.state, FollowState::Paused);
    assert!(status.message.starts_with("Paused:"), "{}", status.message);
    assert!(status.message.contains("Try again"), "{}", status.message);
    // Nothing more is asked of ProPresenter while paused, not even to read.
    rig.api.clear_calls();
    advance(&mut follower, &rig.api, &all[0], &mut clock, 10.0, true, 0).await;
    assert!(rig.api.calls().is_empty(), "{:?}", rig.api.calls());

    // Try again clears the pause: the wanted slide is shown at the next step.
    rig.api.fail_triggers(None);
    follower.handle().try_again();
    advance(&mut follower, &rig.api, &all[0], &mut clock, 0.1, true, 0).await;
    assert_eq!(follower.handle().status().state, FollowState::Following);
    assert_eq!(rig.api.slides_triggered().len(), 1);
    assert_eq!(
        rig.api.raw_on_screen(),
        Some(7),
        "29 s: the verse's second half"
    );
}

#[tokio::test]
async fn a_failure_pause_ends_with_the_next_song_and_a_good_trigger_forgets_earlier_failures() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(0.0);
    advance(&mut follower, &rig.api, &all[0], &mut clock, 1.0, true, 0).await;
    // Four failures, then it works again: not paused.
    rig.api
        .fail_triggers(Some(ApiError::NoAnswer("it is not there".into())));
    advance(&mut follower, &rig.api, &all[0], &mut clock, 6.0, true, 0).await;
    assert_eq!(
        follower.handle().status().state,
        FollowState::Following,
        "four failures do not pause"
    );
    rig.api.fail_triggers(None);
    advance(&mut follower, &rig.api, &all[0], &mut clock, 2.0, true, 0).await;
    assert_eq!(follower.handle().status().state, FollowState::Following);
    // Five failures in a row pause; the next song starts following again.
    rig.api.fail_triggers(Some(ApiError::Status(503)));
    advance(&mut follower, &rig.api, &all[0], &mut clock, 12.0, true, 0).await;
    assert_eq!(follower.handle().status().state, FollowState::Paused);
    rig.api.fail_triggers(None);
    let mut clock = Clock::start(0.0);
    advance(&mut follower, &rig.api, &all[1], &mut clock, 0.3, true, 0).await;
    assert_eq!(follower.handle().status().state, FollowState::Following);
    assert_eq!(log(&rig.api).last().map(String::as_str), Some("item:1"));
}

// ---- off, and nothing to follow ------------------------------------------------------------------------------------------

#[tokio::test]
async fn with_the_switch_off_the_fake_sees_no_call_at_all() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(0.0);
    for _ in 0..300 {
        clock.now += 0.1;
        clock.position += 0.1;
        let input = Input {
            now: clock.now,
            enabled: false,
            offset_ms: 0,
            playback: Some(PlaybackNow {
                position: clock.position,
                playing: true,
                ..PlaybackNow::default()
            }),
            song: Some(&all[0]),
        };
        follower.step(&*rig.api, &input).await;
    }
    assert!(rig.api.calls().is_empty(), "{:?}", rig.api.calls());
    assert!(rig.api.triggers().is_empty());
    assert_eq!(follower.handle().status().state, FollowState::Off);
    assert_eq!(follower.handle().status().message, "Switch is off");
}

#[tokio::test]
async fn a_song_that_cannot_be_followed_and_no_song_at_all_send_nothing() {
    let rig = rig();
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &inputs(true), true)
        .await; // no active playlist: nothing could be looked at (BUILD-22C: not a miss)
    rig.api.clear_calls();
    let not_there = view(&statuses[0]);
    assert_eq!(not_there.prepared, None);
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(5.0);
    advance(
        &mut follower,
        &rig.api,
        &not_there,
        &mut clock,
        3.0,
        true,
        0,
    )
    .await;
    assert!(rig.api.calls().is_empty());
    let status = follower.handle().status();
    assert_eq!(status.state, FollowState::NotFollowed);
    assert_eq!(status.message, NO_ACTIVE_PLAYLIST);
    assert_eq!(status.song_title.as_deref(), Some("Oh My Soul"));
    // Playback with no song, and a song that is not in the plan.
    for (playback, song) in [
        (None, None),
        (
            Some(PlaybackNow {
                position: 1.0,
                playing: true,
                ..PlaybackNow::default()
            }),
            None,
        ),
    ] {
        follower
            .step(
                &*rig.api,
                &Input {
                    now: 99.0,
                    enabled: true,
                    offset_ms: 0,
                    playback,
                    song,
                },
            )
            .await;
        assert_eq!(follower.handle().status().state, FollowState::Idle);
    }
    assert!(rig.api.calls().is_empty());
}

#[tokio::test]
async fn a_song_that_is_loaded_but_not_playing_shows_nothing_yet() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(0.0);
    advance(&mut follower, &rig.api, &all[0], &mut clock, 2.0, false, 0).await;
    assert!(rig.api.triggers().is_empty());
    assert_eq!(follower.handle().status().state, FollowState::Ready);
}

// ---- finding and judging the songs --------------------------------------------------------------------------------------

#[tokio::test]
async fn songs_are_found_in_the_active_playlist_and_the_binding_is_remembered() {
    let rig = rig();
    rig.api.focus_playlist(&rig.playlist, 1);
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &inputs(true), true)
        .await;
    let readiness: Vec<String> = statuses.iter().map(|s| s.readiness.text()).collect();
    assert_eq!(
        readiness,
        vec![FOLLOWING_BY_CUES, FOLLOWING_BY_CUES, NO_CUES_TEXT]
    );
    let remembered = rig.store.all();
    assert_eq!(remembered.len(), 3);
    assert_eq!(remembered[&1002].item_index, 1);
    assert_eq!(remembered[&1002].file, "Second Song.pro");
    assert_eq!(remembered[&1001].playlist_id, rig.playlist);
    assert_eq!(remembered[&1001].group_cues.iter().sum::<usize>(), 54);
}

/// BUILD-22C (rig 2026-12-09): a song with no remembered binding said "Not in the ProPresenter playlist" when ProPresenter simply had
/// no active playlist (`GET /v1/playlist/active` -> `playlist: null`: at startup, after "clear layers"). The words say what is true;
/// a song that really is not in the active playlist keeps the old words.
#[tokio::test]
async fn no_active_playlist_is_not_said_to_be_a_missing_song() {
    let rig = rig();
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &inputs(true), true)
        .await;
    for status in &statuses[..2] {
        assert_eq!(status.readiness.code(), "no_active_playlist");
        assert_eq!(status.readiness.text(), NO_ACTIVE_PLAYLIST);
    }
    assert!(NO_ACTIVE_PLAYLIST.contains("click any item of the service playlist once"));
    // Once an item of the playlist was triggered, the same songs are found.
    rig.api.focus_playlist(&rig.playlist, 0);
    let found = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &inputs(true), true)
        .await;
    assert!(found[..2].iter().all(|s| s.prepared.is_some()));
    // A real miss: the playlist is active, and the song (another number) is not in it.
    let mut other = inputs(true);
    other[0].content_id = Some(999_999);
    let rig = self::rig();
    rig.api.focus_playlist(&rig.playlist, 0);
    let miss = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &other, true)
        .await;
    assert_eq!(miss[0].readiness.code(), "not_in_playlist");
    assert_eq!(miss[0].readiness.text(), NOT_IN_PLAYLIST);
}

#[tokio::test]
async fn a_remembered_binding_needs_no_active_playlist_and_follows_the_item_when_it_moves() {
    let rig = rig();
    let only: BTreeSet<String> = ["Oh My Soul.pro", "Second Song.pro", "Plain Song.pro"]
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        rig.preparer
            .remember_playlist(&*rig.host, &*rig.api, &rig.playlist, &only)
            .await
            .unwrap(),
        3
    );
    assert_eq!(rig.store.all().len(), 3);
    // The Presenter Link remembered them: nothing is asked of the active playlist.
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &inputs(true), true)
        .await;
    assert!(statuses[..2].iter().all(|s| s.prepared.is_some()));
    assert_eq!(statuses[2].readiness.code(), "no_cues");
    assert!(statuses[2].prepared.is_none());
    assert!(!rig.api.calls().iter().any(|c| c == "active_playlist"));
    // A header put in front moves every item by one: the items are found again where they are now.
    let mut items: Vec<Value> = rig.api.stored(&rig.playlist);
    items.insert(0, FakeApi::header_item("Worship", 0.5));
    stagepilot_propresenter::link::api::ProPresenterApi::put_playlist(
        &*rig.api,
        &rig.playlist,
        &items,
    )
    .await
    .unwrap();
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &inputs(true), true)
        .await;
    let moved = statuses[1].prepared.as_ref().unwrap();
    assert_eq!(moved.binding.item_index, 2);
    // ...and the follower shows the item at the index it has now.
    let all: Vec<SongView> = statuses.iter().map(view).collect();
    rig.api.clear_calls();
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(0.0);
    advance(&mut follower, &rig.api, &all[1], &mut clock, 0.2, true, 0).await;
    assert_eq!(log(&rig.api), strings(&["item:2"]));
}

#[tokio::test]
async fn a_song_that_is_not_in_the_playlist_or_the_link_is_not_ready_is_not_followed() {
    let rig = rig();
    // No active playlist and nothing remembered (the real miss is `no_active_playlist_is_not_said_to_be_a_missing_song`).
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &inputs(true), true)
        .await;
    assert!(statuses
        .iter()
        .all(|s| s.readiness == Readiness::NoActivePlaylist));
    // The link is not ready: nothing is read from ProPresenter at all.
    rig.api.clear_calls();
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &inputs(true), false)
        .await;
    assert!(statuses
        .iter()
        .all(|s| s.readiness.text() == LINK_NOT_READY));
    assert!(rig.api.calls().is_empty());
    // ProPresenter's API is down: the remembered songs cannot be checked.
    let only: BTreeSet<String> = ["Oh My Soul.pro".to_string()].into_iter().collect();
    rig.preparer
        .remember_playlist(&*rig.host, &*rig.api, &rig.playlist, &only)
        .await
        .unwrap();
    rig.api.set_down(true);
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &inputs(true), true)
        .await;
    assert_eq!(statuses[0].readiness, Readiness::LinkNotReady);
    // A song with no MultiTracks number cannot be in the playlist as a Playback copy; one Playback does not have says so.
    rig.api.set_down(false);
    let mut odd = inputs(true);
    odd[1].content_id = None;
    odd[2].playback_song_id = None;
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &odd, true)
        .await;
    assert_eq!(statuses[1].readiness, Readiness::NotInPlaylist);
    assert_eq!(statuses[2].readiness, Readiness::NotInPlayback);
}

#[tokio::test]
async fn an_arrangement_changed_after_the_song_was_added_is_not_followed() {
    let rig = rig();
    let only: BTreeSet<String> = ["Oh My Soul.pro".to_string(), "Second Song.pro".to_string()]
        .into_iter()
        .collect();
    rig.preparer
        .remember_playlist(&*rig.host, &*rig.api, &rig.playlist, &only)
        .await
        .unwrap();
    // Someone edits the song in ProPresenter: the verse is played twice now.
    let edited = SyntheticSong::new("Second Song")
        .id(1002)
        .seed(2)
        .group_with_blanks("", &[None])
        .group("Verse", &["v1", "v2"])
        .group("Chorus", &["c1", "c2", "c3"])
        .arrangement("Playback", &[0, 1, 2, 1])
        .selected(0)
        .build();
    let host = Arc::new(
        FakeHost::new()
            .with_library("Playback")
            .with_file("Playback", "Oh My Soul.pro", &oh_my_soul().build())
            .with_file("Playback", "Second Song.pro", &edited),
    );
    let preparer = Preparer::new(rig.store.clone());
    let statuses = preparer
        .prepare(&*host, &*rig.api, &inputs(true), true)
        .await;
    assert_eq!(statuses[0].readiness, Readiness::Cues);
    assert_eq!(statuses[1].readiness.text(), ARRANGEMENT_CHANGED);
    assert_eq!(statuses[1].prepared, None);
    // The same when another arrangement is selected.
    let other = SyntheticSong::new("Oh My Soul")
        .id(1001)
        .seed(1)
        .group_with_blanks("", &[None])
        .group("Verse", &["v1"])
        .arrangement("Playback", &[0, 1])
        .arrangement("Full", &[0, 1, 1])
        .selected(1)
        .build();
    let host = Arc::new(FakeHost::new().with_library("Playback").with_file(
        "Playback",
        "Oh My Soul.pro",
        &other,
    ));
    let preparer = Preparer::new(rig.store.clone());
    let statuses = preparer
        .prepare(&*host, &*rig.api, &inputs(true), true)
        .await;
    assert_eq!(statuses[0].readiness.text(), ARRANGEMENT_CHANGED);
}

#[tokio::test]
async fn cues_that_do_not_fit_the_file_are_said_in_plain_words_and_not_followed() {
    let rig = rig();
    rig.api.focus_playlist(&rig.playlist, 0);
    let mut odd = inputs(true);
    // A 2 Line template: the cues stop at slide 30 while the file has 54 slides.
    odd[0].cues.retain(|c| c.slide <= 30);
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &odd, true)
        .await;
    assert_eq!(
        statuses[0].readiness.text(),
        "Not available: the cues do not match the file (cues go to slide 30, file has 54 cues)"
    );
    assert_eq!(statuses[0].readiness.following(), None);
    assert!(statuses[0].prepared.is_none());
    // No cues at all: not available, with the advice for Playback.
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &inputs(false), true)
        .await;
    assert_eq!(statuses[0].readiness.text(), NO_CUES_TEXT);
    assert_eq!(
        statuses[0].readiness.advice().as_deref(),
        Some("In Playback open the song, Lyrics Bus, and choose a ProPresenter 1 Line Template. If Playback only offers \"Request Production Cues\", MultiTracks has not made cues for this song yet.")
    );
    // Playback gives no sections, or sections that no longer fit the copy.
    let mut odd = inputs(true);
    odd[1].sections.clear();
    // The third song's cues do not fit its file (BUILD-25B: with no cues, or cues that only fail in another way, there is nothing that says the
    // sections changed): with the copy's one entry per section that is the cue problem, with a section gone it is a changed arrangement.
    odd[2].cues = vec![(4.0, 1), (8.0, 2), (12.0, 3), (16.0, 4), (20.0, 99)]
        .into_iter()
        .map(|(time_s, slide)| LyricCue { time_s, slide })
        .collect();
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &odd, true)
        .await;
    assert!(matches!(
        statuses[2].readiness,
        Readiness::CuesUnavailable {
            problem: CueProblem::Mismatch { .. },
            ..
        }
    ));
    odd[1].sections.clear();
    odd[2].sections.remove(1);
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &odd, true)
        .await;
    assert_eq!(statuses[1].readiness, Readiness::NoSections);
    assert_eq!(statuses[2].readiness, Readiness::SectionsChanged);
}

// ---- extra slides in the song file --------------------------------------------------------------------------------------------

/// The fixture song with blank background slides added: `at_start` as a new first group that the `Playback` arrangement does not
/// play, `in_count_off` more in the Count Off group in front of its own blank slide, `in_intro` at the start of the Intro group.
fn oh_my_soul_with_extras(at_start: usize, in_count_off: usize, in_intro: usize) -> SyntheticSong {
    let f = fixture();
    let mut song = SyntheticSong::new("Oh My Soul").id(1001).seed(1);
    let offset = usize::from(at_start > 0);
    if at_start > 0 {
        song = song.group_with_key(900, "Background", &vec![None; at_start]);
    }
    for (i, (name, cues)) in f.groups.iter().enumerate() {
        let mut slides: Vec<Option<&str>> = (0..*cues)
            .map(|_| if i == 0 { None } else { Some("la") })
            .collect();
        let extra = match i {
            0 => in_count_off,
            1 => in_intro,
            _ => 0,
        };
        for _ in 0..extra {
            slides.insert(0, None);
        }
        song = song.group_with_key(i as u32, name, &slides);
    }
    let arrangement: Vec<usize> = ARRANGEMENT.iter().map(|g| g + offset).collect();
    song.arrangement("Playback", &arrangement).selected(0)
}

/// Plays the song right through, one check just after each Playback cue: the trigger log and, for each cue, the RAW cue index
/// of the file that is on screen (the fake works it out from the file's own arrangement).
async fn play_through(song: SyntheticSong) -> (Vec<String>, Vec<usize>, SongView) {
    let rig = rig_with(song);
    let all = songs(&rig, true).await;
    assert!(
        all[0].readiness_text.starts_with(FOLLOWING_BY_CUES),
        "{}",
        all[0].readiness_text
    );
    let f = fixture();
    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(0.0);
    let mut raws = Vec::new();
    for cue in &f.cues {
        let secs = cue.time_s + 0.05 - clock.position;
        advance(
            &mut follower,
            &rig.api,
            &all[0],
            &mut clock,
            (secs * 10.0).ceil() / 10.0,
            true,
            0,
        )
        .await;
        raws.push(rig.api.raw_on_screen().unwrap());
    }
    (log(&rig.api), raws, all[0].clone())
}

#[tokio::test]
async fn the_fixture_with_two_extra_background_slides_at_the_start_triggers_the_exact_same_lyric_slides(
) {
    let f = fixture();
    let (plain_log, plain_raws, _) = play_through(oh_my_soul()).await;
    assert_eq!(
        plain_raws,
        f.cues.iter().map(|c| c.slide as usize).collect::<Vec<_>>(),
        "nothing added: the raw cue Playback named"
    );
    assert_eq!(
        &plain_log[..4],
        &strings(&["item:0", "slide:1", "slide:2", "slide:3"])[..]
    );

    // Two blank slides in front of the Count Off's own: every slide of the arrangement is two further on, and so is every raw cue.
    let (log_in_count_off, raws, view) = play_through(oh_my_soul_with_extras(0, 2, 0)).await;
    assert_eq!(
        &log_in_count_off[..4],
        &strings(&["item:0", "slide:3", "slide:4", "slide:5"])[..],
        "Playback's slide 1 is the Intro's first slide, now the file's slide 3"
    );
    let want: Vec<String> = plain_log
        .iter()
        .map(|entry| match entry.strip_prefix("slide:") {
            Some(n) => format!("slide:{}", n.parse::<usize>().unwrap() + 2),
            None => entry.clone(),
        })
        .collect();
    assert_eq!(log_in_count_off, want);
    let want_raws: Vec<usize> = f.cues.iter().map(|c| c.slide as usize + 2).collect();
    assert_eq!(raws, want_raws);
    assert!(
        view.readiness_text.contains("aligned with extra slides"),
        "{}",
        view.readiness_text
    );

    // Two blank slides as a new first group the arrangement does not play: the numbers ProPresenter has do not move, the file's
    // own cue indexes do.
    let (log_new_group, raws, view) = play_through(oh_my_soul_with_extras(2, 0, 0)).await;
    assert_eq!(log_new_group, plain_log);
    assert_eq!(raws, want_raws);
    assert_eq!(
        view.readiness_text,
        "Following by Playback cues, aligned with extra slides (check the first slide of Intro)"
    );
    let prepared = view.prepared.as_ref().unwrap();
    assert_eq!(prepared.schedule.alignment.as_ref().unwrap().extras, 2);
    assert_eq!(
        prepared.schedule.source,
        stagepilot_propresenter::follow::Source::Cues
    );

    // Two blank slides at the start of the Intro, in front of the first lyric slide, are in the middle of the arrangement.
    let (log_in_intro, raws, _) = play_through(oh_my_soul_with_extras(0, 0, 2)).await;
    assert_eq!(
        &log_in_intro[..4],
        &strings(&["item:0", "slide:3", "slide:4", "slide:5"])[..]
    );
    assert_eq!(raws, want_raws);
}

#[tokio::test]
async fn a_binding_saved_before_the_hash_changed_is_rebuilt_silently() {
    let rig = rig();
    let only: BTreeSet<String> = ["Oh My Soul.pro".to_string()].into_iter().collect();
    rig.preparer
        .remember_playlist(&*rig.host, &*rig.api, &rig.playlist, &only)
        .await
        .unwrap();
    // What an older StagePilot saved: a hash that counted every group's slides, and no version.
    let saved = rig.store.all()[&1001].clone();
    assert_eq!(saved.hash_version, HASH_VERSION);
    let old = Binding {
        arrangement_hash: "hash-of-the-slide-counts".into(),
        hash_version: 0,
        ..saved.clone()
    };
    rig.store.remember(old).unwrap();
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &inputs(true), true)
        .await;
    assert_eq!(statuses[0].readiness, Readiness::Cues);
    assert_eq!(
        rig.store.all()[&1001],
        saved,
        "remembered again with the new hash"
    );
    // The next pass compares the new hash.
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &inputs(true), true)
        .await;
    assert_eq!(statuses[0].readiness, Readiness::Cues);
}

#[tokio::test]
async fn slides_added_after_the_song_was_added_keep_it_followed_and_a_new_order_does_not() {
    let rig = rig();
    let only: BTreeSet<String> = ["Oh My Soul.pro".to_string()].into_iter().collect();
    rig.preparer
        .remember_playlist(&*rig.host, &*rig.api, &rig.playlist, &only)
        .await
        .unwrap();
    let with_file = |song: SyntheticSong| {
        Arc::new(FakeHost::new().with_library("Playback").with_file(
            "Playback",
            "Oh My Soul.pro",
            &song.build(),
        ))
    };
    // Two slides added in front of the Intro, and a new group at the front: still the same arrangement.
    for song in [
        oh_my_soul_with_extras(0, 0, 2),
        oh_my_soul_with_extras(1, 1, 0),
    ] {
        let host = with_file(song);
        let preparer = Preparer::new(rig.store.clone());
        let statuses = preparer
            .prepare(&*host, &*rig.api, &inputs(true), true)
            .await;
        assert!(
            matches!(statuses[0].readiness, Readiness::CuesAligned { .. }),
            "{:?}",
            statuses[0].readiness
        );
        assert_eq!(statuses[0].readiness.following(), Some("cues"));
        assert_eq!(statuses[0].readiness.code(), "cues_aligned");
        assert!(statuses[0].prepared.is_some());
    }
    // The same slides, played in another order: not the arrangement StagePilot wrote.
    let mut swapped = ARRANGEMENT;
    swapped.swap(2, 3);
    let f = fixture();
    let mut song = SyntheticSong::new("Oh My Soul").id(1001).seed(1);
    for (i, (name, cues)) in f.groups.iter().enumerate() {
        let slides: Vec<Option<&str>> = (0..*cues)
            .map(|_| if i == 0 { None } else { Some("la") })
            .collect();
        song = song.group_with_blanks(name, &slides);
    }
    let host = with_file(song.arrangement("Playback", &swapped).selected(0));
    let preparer = Preparer::new(rig.store.clone());
    let statuses = preparer
        .prepare(&*host, &*rig.api, &inputs(true), true)
        .await;
    assert_eq!(statuses[0].readiness, Readiness::ArrangementChanged);
    assert_eq!(statuses[0].prepared, None);
}

#[tokio::test]
async fn the_advice_names_the_template_that_fits_the_file() {
    // A song whose slides have two lines each: Count Off, then a 6-slide Verse and a 6-slide Chorus.
    let two_lines = |title: &str, id: u64, lines: &str| {
        let slide = |n: usize| format!("w{n}{lines}x{n}");
        let verse: Vec<String> = (0..6).map(slide).collect();
        let chorus: Vec<String> = (6..12).map(slide).collect();
        let verse: Vec<&str> = verse.iter().map(String::as_str).collect();
        let chorus: Vec<&str> = chorus.iter().map(String::as_str).collect();
        SyntheticSong::new(title)
            .id(id)
            .seed(5)
            .group_with_blanks("", &[None])
            .group("Verse", &verse)
            .group("Chorus", &chorus)
            .arrangement("Playback", &[0, 1, 2])
            .selected(0)
    };
    for (lines, template) in [
        ("", "a ProPresenter 1 Line Template"),
        ("\n", "the ProPresenter 2 Line Template"),
        (
            "\ny\n",
            "a ProPresenter Line Template that matches the file",
        ),
    ] {
        let host = Arc::new(FakeHost::new().with_library("Playback").with_file(
            "Playback",
            "Plain Song.pro",
            &two_lines("Plain Song", 1003, lines).build(),
        ));
        let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
        let playlist = api.add_playlist(
            "Sunday",
            None,
            vec![FakeApi::presentation_item(
                &entry_uuid("Playback", "Plain Song.pro"),
                "Plain Song",
                "Playback",
                0.0,
            )],
        );
        api.focus_playlist(&playlist, 0);
        let preparer = Preparer::new(Arc::new(MemoryBindingStore::default()));
        let song = |cues: Vec<LyricCue>| SongInput {
            lyric_cue_type_id: None,
            key: "plain".into(),
            title: "Plain Song".into(),
            playback_song_id: Some(13),
            content_id: Some(1003),
            sections: plain_sections(),
            original: Vec::new(),
            cues,
        };
        // No cues.
        let no_cues = preparer
            .prepare(&*host, &*api, &[song(Vec::new())], true)
            .await;
        assert_eq!(
            no_cues[0].advice().as_deref(),
            Some(format!("In Playback open the song, Lyrics Bus, and choose {template}. If Playback only offers \"Request Production Cues\", MultiTracks has not made cues for this song yet.").as_str())
        );
        // Cues that stop far short of the file's 13 slides: the numbers do not fit, and the advice names the same template.
        let short = vec![
            LyricCue {
                time_s: 4.5,
                slide: 1,
            },
            LyricCue {
                time_s: 8.0,
                slide: 2,
            },
            LyricCue {
                time_s: 14.0,
                slide: 3,
            },
        ];
        let mismatch = preparer.prepare(&*host, &*api, &[song(short)], true).await;
        assert_eq!(
            mismatch[0].readiness.text(),
            "Not available: the cues do not match the file (cues go to slide 3, file has 13 cues)"
        );
        assert_eq!(
            mismatch[0].advice().as_deref(),
            Some(format!("In Playback choose {template} for this song").as_str())
        );
    }
}

// ---- Playback numbers 4 lines per slide, the file has one line per slide ------------------------------------------------------

#[tokio::test]
async fn the_four_line_series_against_the_one_line_file_triggers_each_cue_of_every_four_lines_in_turn(
) {
    let f = fixture();
    let series: Vec<LyricCue> = serde_json::from_str::<Value>(TEMPLATES).unwrap()["four_line"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| LyricCue {
            time_s: pair[0].as_f64().unwrap(),
            slide: pair[1].as_u64().unwrap() as u32,
        })
        .collect();
    let rig = rig();
    rig.api.focus_playlist(&rig.playlist, 0);
    let mut wanted_songs = inputs(true);
    wanted_songs[0].cues = series.clone();
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &wanted_songs, true)
        .await;
    rig.api.clear_calls();
    let oms = view(&statuses[0]);
    assert_eq!(
        oms.readiness_text,
        "Aligned by lines (Playback 4 per slide, the file 1 per slide)"
    );
    assert_eq!(statuses[0].readiness.code(), "cues_by_lines");
    assert_eq!(statuses[0].playback_lines(), Some(4));
    assert_eq!(statuses[0].lines_per_slide(), Some(1));
    // Never a refusal: the song is followed by its cues.
    assert_eq!(statuses[0].readiness.following(), Some("cues"));

    // The expected triggers, worked out by hand from the line counts: every group has one line per cue, so Playback's group of
    // `c` cues has ceil(c / 4) slides (the blank Count Off one); slide `s` of the group shows cues 4 * s to 4 * s + 3.
    let sizes: Vec<usize> = f.groups.iter().map(|g| g.1).collect();
    let mut group_start = Vec::new();
    let mut slide_start = Vec::new();
    let (mut raw, mut slide) = (0, 0);
    for (g, size) in sizes.iter().enumerate() {
        group_start.push(raw);
        slide_start.push(slide);
        raw += size;
        slide += if g == 0 { 1 } else { size.div_ceil(4) };
    }
    let mut entry_base = Vec::new();
    let mut flat = 0;
    for g in ARRANGEMENT {
        entry_base.push(flat);
        flat += sizes[g];
    }
    let (mut want_flat, mut want_raw) = (Vec::new(), Vec::new());
    for cue in &series {
        let entry = f
            .sections
            .iter()
            .rposition(|s| s.start - 2.0 <= cue.time_s)
            .unwrap();
        let group = ARRANGEMENT[entry];
        let first = (cue.slide as usize - slide_start[group]) * 4;
        for inside in first..(first + 4).min(sizes[group]) {
            want_flat.push(entry_base[entry] + inside);
            want_raw.push(group_start[group] + inside);
        }
    }
    // The first slides, as a person can read them: the Intro (cues 1, 2), then the four lines of the first verse (cues 3 to 6).
    assert_eq!(&want_raw[..6], &[1, 2, 3, 4, 5, 6]);

    let mut follower = Follower::new(Timing::default());
    let mut clock = Clock::start(0.0);
    let (mut seen, mut got_raw) = (0, Vec::new());
    for _ in 0..2600 {
        advance(&mut follower, &rig.api, &oms, &mut clock, 0.1, true, 0).await;
        let now = log(&rig.api).len();
        if now != seen {
            assert_eq!(
                now,
                seen + 1,
                "one trigger at a time, never two in one step"
            );
            seen = now;
            got_raw.push(rig.api.raw_on_screen().unwrap());
        }
    }
    let log = log(&rig.api);
    assert_eq!(log[0], "item:0");
    assert_eq!(
        &log[1..9],
        &strings(&[
            "slide:1", "slide:2", "slide:3", "slide:4", "slide:5", "slide:6", "slide:7", "slide:8"
        ])[..]
    );
    let want_log: Vec<String> = std::iter::once("item:0".to_string())
        .chain(want_flat.iter().map(|n| format!("slide:{n}")))
        .collect();
    assert_eq!(log, want_log);
    // The fake works the raw cue out from the file's own arrangement: each trigger showed the cue of the lines.
    assert_eq!(&got_raw[1..], &want_raw[..]);
}

// ---- the first slide the moment the song starts; the numbers for the rig -----------------------------------------------------

/// One step at `now` with Playback where the test says (and `starts` as the follower's start counter).
async fn look(
    follower: &mut Follower,
    api: &FakeApi,
    song: &SongView,
    now: f64,
    playback: PlaybackNow,
) {
    let input = Input {
        now,
        enabled: true,
        offset_ms: 0,
        playback: Some(playback),
        song: Some(song),
    };
    follower.step(api, &input).await;
}

fn at(position: f64, playing: bool, starts: u64) -> PlaybackNow {
    PlaybackNow {
        position,
        playing,
        age_s: 0.0,
        starts,
    }
}

#[tokio::test]
async fn the_item_is_shown_in_the_step_that_learns_of_the_start_and_once_per_start() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let (oms, second) = (&all[0], &all[1]);
    let mut follower = Follower::new(Timing::default());
    // Loaded and stopped (or merely selected): nothing is triggered, however long it lasts.
    for i in 0..30 {
        look(
            &mut follower,
            &rig.api,
            oms,
            f64::from(i) * 0.1,
            at(0.0, false, 0),
        )
        .await;
    }
    assert!(log(&rig.api).is_empty());
    assert_eq!(follower.handle().status().state, FollowState::Ready);

    // The start signal (Playback's transportPlay, before any heartbeat: the position is the one the event carries, 0 s): the
    // item (cue 0, the first slide with its background) is triggered in this very step.
    look(&mut follower, &rig.api, oms, 3.0, at(0.0, true, 1)).await;
    assert_eq!(log(&rig.api), strings(&["item:0"]));
    assert_eq!(follower.handle().status().state, FollowState::Following);

    // Playing on (the position moves with the clock, a heartbeat is one more anchor): the item is not shown again, the cues
    // at 3.53 s and 8.17 s are slides 1 and 2.
    let mut now = 3.0;
    let mut position = 0.0;
    while position < 9.0 {
        now += 0.1;
        position += 0.1;
        look(&mut follower, &rig.api, oms, now, at(position, true, 1)).await;
    }
    assert_eq!(log(&rig.api), strings(&["item:0", "slide:1", "slide:2"]));

    // Pause and resume of the same song (`starts` does not move): nothing is shown again, and while paused the line says that
    // nothing is followed.
    for _ in 0..20 {
        now += 0.1;
        look(&mut follower, &rig.api, oms, now, at(position, false, 1)).await;
    }
    let status = follower.handle().status();
    assert_eq!(
        (status.state, status.message.as_str()),
        (
            FollowState::Ready,
            "Ready: waiting for Playback to play the song"
        )
    );
    assert_eq!(status.slide, Some(2), "the slide on screen is still known");
    for _ in 0..20 {
        now += 0.1;
        position += 0.1;
        look(&mut follower, &rig.api, oms, now, at(position, true, 1)).await;
    }
    assert_eq!(log(&rig.api), strings(&["item:0", "slide:1", "slide:2"]));
    assert_eq!(follower.handle().status().state, FollowState::Following);

    // The same song starts again from the top (`starts` moved): its item is shown again at once, not on a later beat.
    now += 0.1;
    look(&mut follower, &rig.api, oms, now, at(0.0, true, 2)).await;
    assert_eq!(
        log(&rig.api),
        strings(&["item:0", "slide:1", "slide:2", "item:0"])
    );

    // The next song of the service: its own item in the step that learns of the start.
    now += 0.1;
    look(&mut follower, &rig.api, second, now, at(0.0, true, 3)).await;
    assert_eq!(log(&rig.api)[4..], strings(&["item:1"]));
    assert_eq!(rig.api.active_file().as_deref(), Some("Second Song"));
}

#[tokio::test]
async fn a_song_started_in_the_middle_shows_the_item_and_then_the_wanted_slide_in_one_step() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default());
    // Seek to 90 s while stopped, then play: the signal carries 90 s.
    look(&mut follower, &rig.api, &all[0], 0.0, at(90.0, false, 0)).await;
    assert!(log(&rig.api).is_empty());
    look(&mut follower, &rig.api, &all[0], 0.1, at(90.0, true, 0)).await;
    assert_eq!(log(&rig.api), strings(&["item:0", "slide:24"]));
}

#[tokio::test]
async fn a_start_for_a_song_that_cannot_be_followed_or_with_the_switch_off_triggers_nothing() {
    let rig = rig();
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &inputs(true), true)
        .await; // no active playlist: not found
    rig.api.clear_calls();
    let not_there = view(&statuses[0]);
    let mut follower = Follower::new(Timing::default());
    look(&mut follower, &rig.api, &not_there, 0.0, at(0.0, true, 1)).await;
    assert!(rig.api.calls().is_empty());
    // Switch off: the start is not looked at either.
    let all = songs(&rig, true).await;
    let input = Input {
        now: 1.0,
        enabled: false,
        offset_ms: 0,
        playback: Some(at(0.0, true, 2)),
        song: Some(&all[0]),
    };
    follower.step(&*rig.api, &input).await;
    assert!(rig.api.calls().is_empty());
    assert!(follower.handle().recent_triggers().is_empty());
}

/// A clock that moves 40 ms at every reading: the answer of a trigger is the time between two readings.
fn ticking(step_s: f64) -> stagepilot_propresenter::follow::engine::Clock {
    let now = Arc::new(std::sync::Mutex::new(0.0_f64));
    Arc::new(move || {
        let mut now = now.lock().unwrap();
        *now += step_s;
        *now
    })
}

#[tokio::test]
async fn every_trigger_is_written_down_with_its_lateness_the_answer_time_and_when_the_poll_saw_it()
{
    use stagepilot_propresenter::follow::engine::{TriggerKind, TriggerWhy};
    let rig = rig();
    let all = songs(&rig, true).await;
    // A frozen clock: the lateness is the position's own (nothing else passes while a step runs).
    let mut follower = Follower::new(Timing::default()).with_clock(Arc::new(|| 0.0));
    // The start signal was received 30 ms before this step looked at it.
    let first = PlaybackNow {
        age_s: 0.03,
        ..at(0.0, true, 1)
    };
    look(&mut follower, &rig.api, &all[0], 10.0, first).await;
    // 70 ms after the cue at 3.53 s (flat slide 1).
    look(&mut follower, &rig.api, &all[0], 10.1, at(3.6, true, 1)).await;
    look(&mut follower, &rig.api, &all[0], 10.2, at(3.7, true, 1)).await;
    let recent = follower.handle().recent_triggers();
    assert_eq!(recent.len(), 2, "{recent:?}");
    let (item, slide) = (&recent[0], &recent[1]);
    assert_eq!(
        (item.seq, item.kind, item.why, item.slide, item.ok),
        (1, TriggerKind::Item, TriggerWhy::Play, 0, true)
    );
    assert_eq!(item.late_ms, Some(30.0), "since the signal came in");
    // The poll saw the item (slide 0) on its first look after it, 100 ms later (the fast poll while one waits to be seen).
    assert_eq!(item.seen_ms, Some(100.0));
    assert_eq!(
        (slide.seq, slide.kind, slide.why, slide.slide),
        (2, TriggerKind::Slide, TriggerWhy::Cue, 1)
    );
    assert_eq!(
        slide.late_ms,
        Some(70.0),
        "the position minus the cue's time"
    );
    assert_eq!(slide.seen_ms, Some(100.0));
    assert_eq!(item.song, "Oh My Soul");

    // A seek far past a cue is a catch-up, and it says so.
    look(&mut follower, &rig.api, &all[0], 10.3, at(30.0, true, 1)).await;
    let last = follower.handle().recent_triggers().pop().unwrap();
    assert_eq!(last.why, TriggerWhy::CatchUp);
    assert_eq!(last.seen_ms, None, "not seen yet");
}

#[tokio::test]
async fn the_answer_time_is_what_the_clock_measured_around_the_request_and_only_twenty_are_kept() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default()).with_clock(ticking(0.04));
    look(&mut follower, &rig.api, &all[0], 0.0, at(0.0, true, 1)).await;
    look(&mut follower, &rig.api, &all[0], 0.1, at(3.6, true, 1)).await;
    let recent = follower.handle().recent_triggers();
    assert_eq!(
        recent.iter().map(|r| r.answer_ms).collect::<Vec<_>>(),
        vec![40.0, 40.0]
    );
    // Seek between two slides: every step triggers one. Only the last twenty stay, oldest first.
    let mut now = 0.2;
    for i in 0..30 {
        now += 0.1;
        let position = if i % 2 == 0 { 9.0 } else { 3.6 };
        look(&mut follower, &rig.api, &all[0], now, at(position, true, 1)).await;
    }
    let recent = follower.handle().recent_triggers();
    assert_eq!(recent.len(), 20);
    assert_eq!(recent.last().unwrap().seq, 32);
    assert_eq!(recent.first().unwrap().seq, 13);
}

#[tokio::test]
async fn a_failed_trigger_is_written_down_as_failed() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default());
    rig.api.fail_triggers(Some(ApiError::Status(500)));
    look(&mut follower, &rig.api, &all[0], 0.0, at(0.0, true, 1)).await;
    let recent = follower.handle().recent_triggers();
    assert_eq!(recent.len(), 1);
    assert!(!recent[0].ok);
    assert_eq!(recent[0].seen_ms, None);
}

#[tokio::test]
async fn the_position_moves_on_by_itself_so_a_slide_never_waits_for_a_heartbeat() {
    // No new anchor for 10 s: the caller's extrapolated position is all the follower gets, and every cue is triggered on the
    // first 100 ms step after it, however far the last heartbeat is.
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default()).with_clock(Arc::new(|| 0.0));
    let mut now = 0.0;
    let mut position = 0.0;
    look(&mut follower, &rig.api, &all[0], now, at(position, true, 1)).await;
    while position < 12.0 {
        now += 0.1;
        position += 0.1;
        let aged = PlaybackNow {
            age_s: position,
            ..at(position, true, 1)
        };
        look(&mut follower, &rig.api, &all[0], now, aged).await;
    }
    let slides: Vec<_> = follower
        .handle()
        .recent_triggers()
        .into_iter()
        .filter(|r| r.slide > 0)
        .collect();
    assert_eq!(slides.len(), 3, "{slides:?}");
    for r in slides {
        assert!(r.late_ms.unwrap() <= 100.0, "{r:?}");
    }
}

#[tokio::test]
async fn a_403_from_propresenter_is_a_warning_on_the_song_and_it_is_still_followed() {
    let rig = rig();
    rig.api.focus_playlist(&rig.playlist, 0);
    // MultiTracks has not authorised Second Song's file: ProPresenter answers 403 for it.
    rig.api.forbid_presentation("Playback", "Second Song");
    let statuses = rig
        .preparer
        .prepare(&*rig.host, &*rig.api, &inputs(true), true)
        .await;
    assert!(!statuses[0].not_authorised);
    assert!(statuses[1].not_authorised);
    assert!(!statuses[2].not_authorised);
    // Nothing else changes: the song is judged and followed as before.
    assert!(statuses[1].prepared.is_some());
    assert_eq!(statuses[1].readiness.following(), Some("cues"));
}

// ---- MultiTracks authorisation: the first 403 is never a failure ---------------------------------------------------------

fn quick_authorise() -> Timing {
    Timing {
        authorise_wait_s: 0.01,
        ..Timing::default()
    }
}

#[tokio::test]
async fn a_403_on_the_first_trigger_is_asked_again_quietly_and_following_goes_on() {
    for forbidden in [1u32, 2] {
        let rig = rig();
        let all = songs(&rig, true).await;
        let mut follower = Follower::new(quick_authorise());
        let mut clock = Clock::start(0.0);
        // MultiTracks has not authorised the song yet: the first one or two answers are 403.
        rig.api.forbid_triggers(forbidden);
        advance(&mut follower, &rig.api, &all[0], &mut clock, 4.0, true, 0).await;
        let status = follower.handle().status();
        assert_eq!(
            status.state,
            FollowState::Following,
            "{forbidden}: {}",
            status.message
        );
        assert_eq!(rig.api.slides_triggered().last(), Some(&1), "{forbidden}");
        let records = follower.handle().recent_triggers();
        assert!(records.iter().all(|r| r.ok), "{forbidden}: {records:?}");
    }
}

#[tokio::test]
async fn a_song_that_stays_403_after_the_tries_does_not_stop_the_next_song() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(quick_authorise());
    let mut clock = Clock::start(0.0);
    rig.api.forbid_triggers(u32::MAX);
    advance(&mut follower, &rig.api, &all[0], &mut clock, 12.0, true, 0).await;
    // Three tries in all for each trigger, then it counts as one failed trigger, and five of those pause THIS song only.
    assert_ne!(follower.handle().status().state, FollowState::Following);
    rig.api.forbid_triggers(0);
    let mut clock = Clock::start(0.0);
    advance(&mut follower, &rig.api, &all[1], &mut clock, 0.3, true, 0).await;
    assert_eq!(follower.handle().status().state, FollowState::Following);
}

// ---- BUILD-21B: a 403 that stays is named by song; every presentation flip is logged ------------------------------------------

const NOT_SHOWN_ADVICE: &str =
    "In ProPresenter click the song once in the playlist, or restart ProPresenter, then press Try again.";

#[tokio::test]
async fn a_song_that_stays_403_is_named_in_the_pause_and_the_next_song_still_follows() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(quick_authorise());
    let mut clock = Clock::start(0.0);
    rig.api.forbid_triggers(u32::MAX);
    advance(&mut follower, &rig.api, &all[0], &mut clock, 12.0, true, 0).await;
    let status = follower.handle().status();
    assert_eq!(status.state, FollowState::Paused, "{}", status.message);
    assert_eq!(
        status.message,
        format!("Paused: ProPresenter would not show Oh My Soul. {NOT_SHOWN_ADVICE}")
    );
    // The song's own verdict says the same, by its key, for the songs list.
    assert_eq!(
        follower.handle().not_shown_songs(),
        [("oms".to_string(), "Oh My Soul".to_string())]
    );
    // A failed song never stops the next one; the first one keeps saying it would not be shown.
    rig.api.forbid_triggers(0);
    let mut clock = Clock::start(0.0);
    advance(&mut follower, &rig.api, &all[1], &mut clock, 0.3, true, 0).await;
    assert_eq!(follower.handle().status().state, FollowState::Following);
    assert_eq!(follower.handle().not_shown_songs().len(), 1);
    // After the person's remedy and Try again, the song is shown and no longer named.
    let mut clock = Clock::start(0.0);
    follower.handle().try_again();
    advance(&mut follower, &rig.api, &all[0], &mut clock, 0.5, true, 0).await;
    assert_eq!(follower.handle().status().state, FollowState::Following);
    assert!(follower.handle().not_shown_songs().is_empty());
}

#[tokio::test]
async fn a_403_that_goes_away_is_no_pause_and_names_no_song() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(quick_authorise());
    let mut clock = Clock::start(0.0);
    rig.api.forbid_triggers(1);
    advance(&mut follower, &rig.api, &all[0], &mut clock, 4.0, true, 0).await;
    let status = follower.handle().status();
    assert_eq!(status.state, FollowState::Following, "{}", status.message);
    assert!(
        !status.message.contains("would not show"),
        "{}",
        status.message
    );
    assert!(follower.handle().not_shown_songs().is_empty());
}

/// What the code wrote to the backend log while `body` ran on this thread: (level, message, fields).
type Logged = Vec<(String, String, Vec<(String, String)>)>;

thread_local! {
    /// The lines of the test that runs on this thread, while it asks for them.
    static LINES: std::cell::RefCell<Option<Logged>> = const { std::cell::RefCell::new(None) };
}

/// The one log of this test program, as the backend has one. A subscriber of one thread only (`with_default`) lost lines: `tracing` asks
/// for each log line ONCE whether anybody wants it, on the thread that comes to it first, and that was often a test without a log. The
/// line was then switched off for every thread. So it is there before any test logs ([`rig_with`]).
fn install_log() {
    use tracing::field::{Field, Visit};
    struct Fields(Vec<(String, String)>);
    impl Visit for Fields {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0
                .push((field.name().to_string(), format!("{value:?}")));
        }
    }
    struct Collect;
    impl tracing::Subscriber for Collect {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            LINES.with_borrow_mut(|lines| {
                let Some(lines) = lines else { return };
                let mut fields = Fields(Vec::new());
                event.record(&mut fields);
                let (message, rest): (Vec<_>, Vec<_>) =
                    fields.0.into_iter().partition(|(n, _)| n == "message");
                lines.push((
                    event.metadata().level().to_string(),
                    message
                        .into_iter()
                        .map(|(_, v)| v)
                        .next()
                        .unwrap_or_default(),
                    rest,
                ));
            });
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| tracing::subscriber::set_global_default(Collect).unwrap());
}

fn capture_log(body: impl FnOnce()) -> Logged {
    install_log();
    LINES.set(Some(Vec::new()));
    body();
    LINES.take().unwrap()
}

fn field<'a>(line: &'a (String, String, Vec<(String, String)>), name: &str) -> &'a str {
    line.2
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
        .unwrap_or_else(|| panic!("no field {name}: {line:?}"))
}

fn run_on_one_thread(future: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future);
}

#[test]
fn an_item_trigger_that_ends_on_another_song_is_logged_with_both_songs_and_the_time() {
    let lines = capture_log(|| {
        run_on_one_thread(async {
            let rig = rig();
            let all = songs(&rig, true).await;
            // Another song is on screen and ProPresenter accepts the trigger but does not switch to the song's presentation.
            assert!(rig.api.open_presentation("Second Song"));
            rig.api.ignore_item_triggers(true);
            let mut follower = Follower::new(Timing {
                settle_s: 0.2,
                ..quick_authorise()
            });
            let mut clock = Clock::start(0.0);
            advance(&mut follower, &rig.api, &all[0], &mut clock, 0.2, true, 0).await;
        });
    });
    let flips: Vec<_> = lines
        .iter()
        .filter(|l| l.1 == "presenter_follow_presentation_not_the_one_asked")
        .collect();
    assert!(!flips.is_empty(), "{lines:?}");
    let line = flips[0];
    assert_eq!(line.0, "WARN");
    assert_eq!(field(line, "song"), "Oh My Soul");
    assert_eq!(field(line, "asked_name"), "Oh My Soul");
    assert_eq!(
        field(line, "asked_uuid"),
        entry_uuid("Playback", "Oh My Soul.pro")
    );
    assert_eq!(field(line, "found_name"), "Second Song");
    assert_eq!(
        field(line, "found_uuid"),
        entry_uuid("Playback", "Second Song.pro")
    );
    let elapsed: u64 = field(line, "elapsed_ms").parse().unwrap();
    assert!((150..2000).contains(&elapsed), "{elapsed}");
    assert!(field(line, "seen").contains(&entry_uuid("Playback", "Second Song.pro")));
}

#[test]
fn a_change_of_presentation_that_stagepilot_did_not_make_is_logged_once_with_both_names_and_the_slide(
) {
    let lines = capture_log(|| {
        run_on_one_thread(async {
            let rig = rig();
            let all = songs(&rig, true).await;
            let mut follower = Follower::new(quick_authorise());
            let mut clock = Clock::start(0.0);
            advance(&mut follower, &rig.api, &all[0], &mut clock, 2.0, true, 0).await;
            assert_eq!(follower.handle().status().state, FollowState::Following);
            // Someone (or something) opens another song; the poll goes on for a few seconds.
            assert!(rig.api.open_presentation("Second Song"));
            advance(&mut follower, &rig.api, &all[0], &mut clock, 3.0, true, 0).await;
        });
    });
    let flips: Vec<_> = lines
        .iter()
        .filter(|l| l.1 == "presenter_follow_presentation_changed_by_someone_else")
        .collect();
    assert_eq!(flips.len(), 1, "{lines:?}");
    let line = flips[0];
    assert_eq!(line.0, "INFO");
    assert_eq!(field(line, "song"), "Oh My Soul");
    assert_eq!(field(line, "found_name"), "Second Song");
    assert_eq!(field(line, "last_triggered_name"), "Oh My Soul");
    assert_eq!(
        field(line, "found_uuid"),
        entry_uuid("Playback", "Second Song.pro")
    );
    assert_eq!(
        field(line, "last_triggered_uuid"),
        entry_uuid("Playback", "Oh My Soul.pro")
    );
    assert_eq!(field(line, "slide"), "0");
    let since: u64 = field(line, "since_our_trigger_ms").parse().unwrap();
    assert!((1..10_000).contains(&since), "{since}");
}

// ---- nothing disturbs a live service ---------------------------------------------------------------------------------------

/// Plays from `position` in 100 ms steps with this start count; gives back the time and position reached.
async fn play(
    follower: &mut Follower,
    api: &FakeApi,
    song: &SongView,
    (mut now, mut position): (f64, f64),
    secs: f64,
    starts: u64,
) -> (f64, f64) {
    for _ in 0..(secs * 10.0).round() as usize {
        now += 0.1;
        position += 0.1;
        look(follower, api, song, now, at(position, true, starts)).await;
    }
    (now, position)
}

/// Following `song` is paused because ProPresenter did not answer for a while; it is back now.
async fn paused_by_failures(follower: &mut Follower, rig: &Rig, song: &SongView) -> f64 {
    let (now, position) = play(follower, &rig.api, song, (0.0, 0.0), 4.0, 1).await;
    rig.api.set_down(true);
    let (now, _) = play(follower, &rig.api, song, (now, position), 14.0, 1).await;
    assert_eq!(follower.handle().status().state, FollowState::Paused);
    rig.api.set_down(false);
    rig.api.clear_calls();
    now
}

#[tokio::test]
async fn a_new_start_of_the_same_song_ends_a_failure_pause() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default());
    let now = paused_by_failures(&mut follower, &rig, &all[0]).await;
    // Stopped, then started again from the top.
    look(
        &mut follower,
        &rig.api,
        &all[0],
        now + 1.0,
        at(0.0, false, 1),
    )
    .await;
    assert_eq!(follower.handle().status().state, FollowState::Paused);
    play(&mut follower, &rig.api, &all[0], (now + 1.0, 0.0), 9.0, 2).await;
    assert_eq!(log(&rig.api), strings(&["item:0", "slide:1", "slide:2"]));
    assert_eq!(follower.handle().status().state, FollowState::Following);
    // The count is new as well: four failures do not pause.
    rig.api.fail_triggers(Some(ApiError::Status(500)));
    play(&mut follower, &rig.api, &all[0], (now + 10.0, 9.0), 6.0, 2).await;
    assert_eq!(follower.handle().status().state, FollowState::Following);
}

#[tokio::test]
async fn a_failure_pause_also_ends_after_a_song_outside_the_plan_played_in_between() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default());
    let now = paused_by_failures(&mut follower, &rig, &all[0]).await;
    // A song that is not in the plan is started and plays.
    let outside = Input {
        now: now + 1.0,
        enabled: true,
        offset_ms: 0,
        playback: Some(at(3.0, true, 2)),
        song: None,
    };
    follower.step(&*rig.api, &outside).await;
    assert_eq!(follower.handle().status().state, FollowState::Idle);
    // Back to the plan song: loaded first, and then played (its own start may already be counted while it is loaded).
    look(
        &mut follower,
        &rig.api,
        &all[0],
        now + 2.0,
        at(0.0, false, 3),
    )
    .await;
    assert!(log(&rig.api).is_empty());
    play(&mut follower, &rig.api, &all[0], (now + 2.0, 0.0), 4.0, 3).await;
    assert_eq!(log(&rig.api), strings(&["item:0", "slide:1"]));
    assert_eq!(follower.handle().status().state, FollowState::Following);
}

#[tokio::test]
async fn pausing_and_resuming_is_no_new_start_so_a_failure_pause_stays() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default());
    let now = paused_by_failures(&mut follower, &rig, &all[0]).await;
    look(
        &mut follower,
        &rig.api,
        &all[0],
        now + 1.0,
        at(18.0, false, 1),
    )
    .await;
    play(&mut follower, &rig.api, &all[0], (now + 1.0, 18.0), 3.0, 1).await;
    assert!(log(&rig.api).is_empty());
    assert_eq!(follower.handle().status().state, FollowState::Paused);
}

#[tokio::test]
async fn a_cue_right_after_a_click_does_not_take_the_screen_back() {
    // The verse's cues are at 11.12, 15.13 and 19.33 s. The poll looked a moment ago, then the person acts, then the cue comes:
    // no poll in between has seen the click.
    for other_song in [true, false] {
        let rig = rig();
        let all = songs(&rig, true).await;
        let mut follower = Follower::new(Timing::default());
        look(&mut follower, &rig.api, &all[0], 10.0, at(13.0, true, 1)).await;
        look(&mut follower, &rig.api, &all[0], 15.8, at(14.8, true, 1)).await;
        assert_eq!(log(&rig.api), strings(&["item:0", "slide:3"]));
        if other_song {
            assert!(rig.api.open_presentation("Second Song"));
        } else {
            rig.api.click_slide(9);
        }
        let shown = rig.api.on_screen();
        look(&mut follower, &rig.api, &all[0], 15.95, at(15.15, true, 1)).await;
        assert_eq!(log(&rig.api).len(), 2, "{:?}", log(&rig.api));
        assert_eq!(rig.api.on_screen(), shown);
        let status = follower.handle().status();
        assert_eq!(status.state, FollowState::Held);
        assert_eq!(status.hold_reason.as_deref(), Some(HOLD_REASON));
        // As after any other click: the next section takes over again.
        play(&mut follower, &rig.api, &all[0], (15.95, 15.15), 13.0, 1).await;
        assert_eq!(follower.handle().status().state, FollowState::Following);
        assert_eq!(rig.api.active_file().as_deref(), Some("Oh My Soul"));
        assert_eq!(rig.api.raw_on_screen(), Some(7));
    }
}

#[tokio::test]
async fn a_new_song_is_shown_over_whatever_the_song_before_left_on_screen() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default());
    let (now, _) = play(&mut follower, &rig.api, &all[0], (0.0, 0.0), 9.0, 1).await;
    // The first song's last slide is still up when the second starts in the middle: item, then the slide wanted.
    rig.api.clear_calls();
    look(
        &mut follower,
        &rig.api,
        &all[1],
        now + 5.0,
        at(9.0, true, 2),
    )
    .await;
    assert_eq!(log(&rig.api), strings(&["item:1", "slide:2"]));
    assert_eq!(follower.handle().status().state, FollowState::Following);
}

#[tokio::test]
async fn a_slow_answer_is_not_mistaken_for_a_click() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default());
    let began = std::time::Instant::now();
    let now = || began.elapsed().as_secs_f64();
    look(&mut follower, &rig.api, &all[0], now(), at(9.0, true, 1)).await;
    assert_eq!(log(&rig.api), strings(&["item:0", "slide:2"]));
    // The answer to the next cue takes 0.7 s (longer than the grace time), and the slide comes up 0.2 s after the answer.
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    look(&mut follower, &rig.api, &all[0], now(), at(9.5, true, 1)).await;
    rig.api.set_delay(std::time::Duration::from_millis(700));
    rig.api
        .switch_slides_after(std::time::Duration::from_millis(200));
    look(&mut follower, &rig.api, &all[0], now(), at(11.2, true, 1)).await;
    rig.api.set_delay(std::time::Duration::ZERO);
    assert_eq!(log(&rig.api).last().map(String::as_str), Some("slide:3"));
    look(&mut follower, &rig.api, &all[0], now(), at(12.6, true, 1)).await;
    assert_eq!(follower.handle().status().state, FollowState::Following);
    // Once the slide is up and the grace time is over, a click still counts.
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    look(&mut follower, &rig.api, &all[0], now(), at(13.3, true, 1)).await;
    assert_eq!(follower.handle().status().state, FollowState::Following);
    rig.api.click_slide(9);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    look(&mut follower, &rig.api, &all[0], now(), at(13.6, true, 1)).await;
    assert_eq!(follower.handle().status().state, FollowState::Held);
}

#[tokio::test]
async fn a_slide_that_came_up_without_an_answer_is_not_mistaken_for_a_click() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default());
    let at_nine = play(&mut follower, &rig.api, &all[0], (0.0, 0.0), 9.0, 1).await;
    rig.api.lose_slide_answers(true);
    let (now, position) = play(&mut follower, &rig.api, &all[0], at_nine, 2.3, 1).await;
    rig.api.lose_slide_answers(false);
    assert_eq!(rig.api.slides_triggered(), [1, 2, 3]);
    play(&mut follower, &rig.api, &all[0], (now, position), 2.0, 1).await;
    assert_eq!(follower.handle().status().state, FollowState::Following);
    assert_eq!(rig.api.slides_triggered(), [1, 2, 3], "it is up already");
}

#[tokio::test]
async fn a_403_is_asked_again_in_a_later_step_and_only_for_the_same_start_and_cue() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default()); // 3 s between the tries
    rig.api.forbid_triggers(1);
    // One try per step, the step does not wait the 3 s.
    let began = std::time::Instant::now();
    let (now, position) = play(&mut follower, &rig.api, &all[0], (0.0, 0.0), 2.5, 1).await;
    assert!(began.elapsed() < std::time::Duration::from_secs(2));
    assert_eq!(log(&rig.api), strings(&["item:0"]));
    assert_eq!(follower.handle().status().state, FollowState::Following);
    let (now, position) = play(&mut follower, &rig.api, &all[0], (now, position), 1.0, 1).await;
    assert_eq!(log(&rig.api), strings(&["item:0", "item:0"]));

    // A slide's 403: the next cue (8.17 s) comes before the second try (3.53 s + 3 s is before it, so seek), only it is asked.
    rig.api.clear_calls();
    rig.api.forbid_triggers(1);
    look(
        &mut follower,
        &rig.api,
        &all[0],
        now + 0.1,
        at(4.0, true, 1),
    )
    .await;
    look(
        &mut follower,
        &rig.api,
        &all[0],
        now + 0.2,
        at(8.3, true, 1),
    )
    .await;
    play(&mut follower, &rig.api, &all[0], (now + 0.2, 8.3), 2.5, 1).await;
    assert_eq!(log(&rig.api), strings(&["slide:1", "slide:2"]));
    assert!(position < 4.0);

    // A new start asks at once, with tries of its own.
    rig.api.clear_calls();
    rig.api.forbid_triggers(1);
    look(
        &mut follower,
        &rig.api,
        &all[0],
        now + 10.0,
        at(0.0, true, 2),
    )
    .await;
    look(
        &mut follower,
        &rig.api,
        &all[0],
        now + 10.1,
        at(0.0, true, 3),
    )
    .await;
    assert_eq!(log(&rig.api), strings(&["item:0", "item:0"]));
    assert_eq!(rig.api.active_file().as_deref(), Some("Oh My Soul"));
}

#[tokio::test]
async fn nothing_is_shown_once_the_caller_says_the_step_is_out_of_date() {
    let rig = rig();
    let all = songs(&rig, true).await;
    let mut follower = Follower::new(Timing::default());
    let input = |now: f64, position: f64| Input {
        now,
        enabled: true,
        offset_ms: 0,
        playback: Some(at(position, true, 1)),
        song: Some(&all[0]),
    };
    follower
        .step_while(&*rig.api, &input(0.0, 0.0), &|| false)
        .await;
    assert!(log(&rig.api).is_empty(), "no item");
    // It is no failure, and the next step may show it at once.
    follower
        .step_while(&*rig.api, &input(0.1, 0.1), &|| true)
        .await;
    assert_eq!(log(&rig.api), strings(&["item:0"]));
    follower
        .step_while(&*rig.api, &input(4.0, 4.0), &|| false)
        .await;
    assert_eq!(log(&rig.api), strings(&["item:0"]), "no slide");
}
