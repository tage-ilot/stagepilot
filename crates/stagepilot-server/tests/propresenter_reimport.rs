//! **Reimport song** (AG-40) through the server: a song whose cues count the slides of a 2-line import while the church has one line per
//! slide. A fresh import tells what the numbers mean; the song, its row and the outputs stay as they are.

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use stagepilot_core::config::TimerOutput;
use stagepilot_core::settings::{PersistentSettings, SettingsService};
use stagepilot_core::state::TimerStatus;
use stagepilot_playback::library::{
    LibraryPlan, LibraryPlanSong, LibrarySection, LibrarySong, LibraryState, LyricCue, PlanMatch,
};
use stagepilot_propresenter::link::add_songs::Timing;
use stagepilot_propresenter::link::api::fake::{entry_uuid, FakeApi, Loading};
use stagepilot_propresenter::link::api::Layers;
use stagepilot_propresenter::link::fake::FakeHost;
use stagepilot_propresenter::pro_file::synthetic::PairedSong;
use stagepilot_server::{build_app, AppOptions, OutputBackends, Runtime};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const STATUS: &str = "/api/v1/propresenter-follow/status";
const REIMPORT: &str = "/api/v1/propresenter-follow/reimport";
const SONG: PairedSong = PairedSong {
    title: "Lanterns",
    id: 4001,
};
const COPY: &str = "Lanterns (1).pro";
const KEY_FILE: &str = "Lanterns (StagePilot key, 2 lines)";

fn library_song(cues: Vec<(f64, u32)>) -> LibrarySong {
    let sections = SONG.sections().into_iter();
    let mut song = LibrarySong {
        setlist_song_id: Some(11),
        content_id: Some(SONG.id),
        content_type_id: Some(26),
        lyric_cue_type_id: None,
        position: 1,
        title: SONG.title.into(),
        key: Some("Eb".into()),
        key_original: Some("C".into()),
        key_was: None,
        key_changed_at: None,
        has_waveform: false,
        bpm: Some(70.0),
        metadata: Default::default(),
        scan_length_s: None,
        countdown_length_s: None,
        length_source: None,
        arrangement: Some("Default".into()),
        section_count: None,
        sections: sections
            .map(|(name, start, end)| LibrarySection {
                name: name.into(),
                start,
                end,
                original: None,
            })
            .collect(),
        artwork: None,
        rental_expires_utc: None,
        lyric_cues: vec![],
        lyric_cue_count: 0,
        lyric_cue_max_slide: None,
    };
    let cues = cues.into_iter();
    song.set_lyric_cues(
        cues.map(|(time_s, slide)| LyricCue { time_s, slide })
            .collect(),
    );
    song
}

fn plan(cues: Vec<(f64, u32)>) -> LibraryPlan {
    LibraryPlan {
        enabled: true,
        state: LibraryState::Ready,
        message: None,
        plan_date: Some("2026-11-29".into()),
        setlist: None,
        newest: None,
        songs: vec![LibraryPlanSong {
            key: "song-1".into(),
            title: "Lanterns (the plan's name)".into(),
            plan_position: 1,
            plan_seconds: None,
            plan_key: None,
            status: PlanMatch::Matched,
            confidence: None,
            matched_by_planning_center_id: false,
            library: Some(library_song(cues)),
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

/// Files and their bytes, rows, triggers and playlist writes.
type Untouched = (Vec<(String, Vec<u8>)>, Vec<Value>, usize, usize);

struct World {
    rt: Arc<Runtime>,
    app: Router,
    api: Arc<FakeApi>,
    host: Arc<FakeHost>,
    playlist: String,
    _backups: tempfile::TempDir,
}

/// The church's songs, with every version MultiTracks has in `versions` (lines per slide).
async fn world(versions: &[u8]) -> World {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let settings = SettingsService::ephemeral_persistent(PersistentSettings::default());
    let rt = Runtime::with_backends(Arc::new(settings), false, OutputBackends::fake_midi());
    let mut next = rt.settings_service.snapshot();
    next.integration_modes.timer_output = TimerOutput::Propresenter;
    next.propresenter.host = "127.0.0.1".into();
    next.propresenter.presenter_follow.enabled = true;
    rt.settings_service.save(next).unwrap();
    rt.propresenter_link
        .set_own_address_check(Arc::new(|_| true));
    let host = Arc::new(
        FakeHost::new()
            .with_file("Playback", COPY, &SONG.copy(1).build())
            .with_file("Songs", "Lanterns.pro", &SONG.import(1, 40)),
    );
    for lines in versions {
        host.set_import_version(SONG.id, *lines, &SONG.import(*lines, 60));
    }
    rt.propresenter_link.set_local_host_for_test(host.clone());
    let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
    let row = FakeApi::presentation_item(
        &entry_uuid("Playback", COPY),
        COPY.trim_end_matches(".pro"),
        "Playback",
        0.0,
    );
    let rows = vec![FakeApi::header_item("Worship", 0.2), row];
    let playlist = api.add_playlist("Sunday", None, rows);
    api.focus_playlist(&playlist, 1);
    let backups = tempfile::tempdir().unwrap();
    let songs = &rt.propresenter_add_songs;
    songs.set_api_for_test(Some(api.clone()));
    songs.set_timing_for_test(Timing::quick());
    songs.set_backup_dir_for_test(backups.path().into());
    songs.set_plan_for_test(Some(plan(SONG.cues())));
    rt.propresenter_follow
        .set_probe_for_test(Some(Arc::new(|| Some((11, 0.0, false)))));
    let app = build_app(rt.clone(), AppOptions { web_root: None });
    let world = World {
        rt,
        app,
        api,
        host,
        playlist,
        _backups: backups,
    };
    world.look().await;
    world
}

impl World {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
            .unwrap();
        request.extensions_mut().insert(ConnectInfo(
            "127.0.0.1:50000".parse::<SocketAddr>().unwrap(),
        ));
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn look(&self) {
        self.rt.propresenter_follow.work_out_again();
        self.rt
            .propresenter_follow
            .read_if_due_for_test(&self.rt)
            .await;
    }

    async fn song(&self) -> Value {
        self.call("GET", STATUS, None).await.1["songs"][0].clone()
    }

    async fn press(&self) -> (StatusCode, Value) {
        self.call("POST", REIMPORT, Some(json!({"song": "song-1"})))
            .await
    }

    /// Presses the button and waits until the job has ended.
    async fn reimport(&self) -> Value {
        let (status, body) = self.press().await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        for _ in 0..500 {
            let song = self.song().await;
            if song["reimport"]["running"] == false {
                return song;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the reimport did not finish");
    }

    /// Everything that must be as it was: the files (but the key files), the playlist's rows, and what was triggered or written.
    fn untouched(&self) -> Untouched {
        let mut files = self.host.files_of("Playback");
        files.extend(self.host.files_of("Songs"));
        files.retain(|(name, _)| !name.contains("StagePilot key"));
        (
            files,
            self.api.stored(&self.playlist),
            self.api.triggers().len(),
            self.api.puts().len(),
        )
    }

    fn asked(&self) -> Vec<u8> {
        let requests = self.host.import_requests();
        requests.iter().filter_map(|r| r.lines_per_slide).collect()
    }
}

fn text(song: &Value) -> &str {
    song["reimport"]["text"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn one_press_learns_the_count_and_changes_nothing_a_person_sees() {
    let w = world(&[1, 2]).await;
    let before = w.untouched();
    let settings = w.rt.settings_service.snapshot().to_file_value();
    let song = w.song().await;
    assert_eq!(song["code"], "cues_do_not_match", "{song}");
    assert_eq!(
        song["reimport"],
        json!({"offered": true, "running": false, "text": null})
    );

    let (status, body) = w.press().await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(
        body["songs"][0]["reimport"],
        json!({"offered": false, "running": true, "text": "Getting the song from MultiTracks"})
    );
    // A second press, and an import, while it runs.
    let (status, body) = w.press().await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("busy"))
    );
    let mut song = w.song().await;
    for _ in 0..500 {
        if song["reimport"]["running"] == false {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
        song = w.song().await;
    }
    assert_eq!(song["code"], "cues_by_key", "{song}");
    assert_eq!(song["following"], "cues");
    assert_eq!(song["reimport"]["offered"], false);
    assert_eq!(
        text(&song),
        format!("“{KEY_FILE}” is now in ProPresenter’s Songs library. StagePilot does not need it any more, so you can delete it.")
    );
    // One import, of Playback's song by its own title; the file that is there is one line per slide, so that was not asked for.
    let requests = w.host.import_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].lines_per_slide, Some(2));
    assert_eq!(requests[0].title.as_deref(), Some("Lanterns"));
    assert_eq!(requests[0].playlist, None);
    assert_eq!(w.untouched(), before);
    assert_eq!(w.rt.settings_service.snapshot().to_file_value(), settings);

    // The file is only for that one time.
    w.host
        .change_file("Songs", &format!("{KEY_FILE}.pro"), None);
    w.look().await;
    assert_eq!(w.song().await["code"], "cues_by_key");
    let (status, body) = w.press().await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("not_offered"))
    );

    // Playback has other cues now: the button is back. With the old ones the key serves again.
    let songs = &w.rt.propresenter_add_songs;
    let mut other = SONG.cues();
    let numbers: Vec<u32> = other.iter().map(|c| c.1).rev().collect();
    other.iter_mut().zip(numbers).for_each(|(cue, n)| cue.1 = n);
    songs.set_plan_for_test(Some(plan(other)));
    w.look().await;
    let song = w.song().await;
    assert_eq!(song["following"], Value::Null, "{song}");
    assert_eq!(song["reimport"]["offered"], true, "{song}");
    songs.set_plan_for_test(Some(plan(SONG.cues())));
    w.look().await;
    assert_eq!(w.song().await["code"], "cues_by_key");
}

#[tokio::test]
async fn versions_that_do_not_help_are_each_asked_for_once_and_said_plainly() {
    // MultiTracks has other words, so no other version can help either.
    let w = world(&[]).await;
    let other = |_: &str, line: &str| line.replace("Paper", "Silver");
    w.host
        .set_import_version(SONG.id, 2, &SONG.import_with(2, 61, other));
    let before = w.untouched();
    let song = w.reimport().await;
    assert_eq!(song["code"], "cues_do_not_match");
    assert_eq!(song["reimport"]["offered"], false);
    assert!(
        text(&song).starts_with("MultiTracks’ version has other words than this song"),
        "{song}"
    );
    assert!(text(&song).ends_with("so you can delete it."), "{song}");
    assert_eq!(w.asked(), [2]);
    assert_eq!(w.untouched(), before);

    // The numbers of the only other version do not fit; 4 is what the dialog refuses.
    let w = world(&[]).await;
    w.host.set_import_version(SONG.id, 2, &SONG.import(4, 62));
    let song = w.reimport().await;
    assert_eq!(w.asked(), [2, 4]);
    assert_eq!(song["reimport"]["offered"], false);
    assert!(
        text(&song)
            .starts_with("MultiTracks’ versions of this song do not fit Playback’s cues either."),
        "{song}"
    );
    // A person changed the song's words in ProPresenter: it is worth another press.
    let edited = SONG.copy_edited(1, &[0, 1, 2, 3, 2, 4, 5, 2, 6], |name, slides| {
        if name == "Bridge" {
            slides[0] = Some("Lower than chimney smoke");
        }
    });
    let edited = FakeHost::new().with_file("Playback", COPY, &edited.build());
    let bytes = edited.file("Playback", COPY);
    w.host.change_file("Playback", COPY, bytes);
    w.look().await;
    let song = w.song().await;
    assert_eq!(
        song["reimport"],
        json!({"offered": true, "running": false, "text": null}),
        "{song}"
    );
}

#[tokio::test]
async fn the_dialog_refusing_the_first_version_goes_on_to_the_next() {
    let w = world(&[4]).await;
    let song = w.reimport().await;
    assert_eq!(w.asked(), [2, 4]);
    assert_eq!(song["code"], "cues_do_not_match");
    assert_eq!(song["reimport"]["offered"], false);
    assert!(text(&song).contains("(StagePilot key, 4 lines)"), "{song}");
}

#[tokio::test]
async fn nothing_starts_while_a_song_plays_or_the_screen_cannot_be_used() {
    let w = world(&[2]).await;
    let refused = |code: &'static str, words: &'static str| {
        let w = &w;
        async move {
            let (status, body) = w.press().await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], code, "{body}");
            assert!(body["detail"].as_str().unwrap().contains(words), "{body}");
            assert_eq!(w.song().await["reimport"]["offered"], true);
        }
    };
    let set = |status| w.rt.store.mutate(|s| s.timer.status = status);
    let was = w.rt.store.snapshot().timer.status;
    set(TimerStatus::Running);
    refused("song_playing", "A song is playing").await;
    set(was);
    w.api.set_layers(Layers {
        slide: true,
        ..Layers::default()
    });
    refused("screen", "slides").await;
    w.api.set_layers(Layers::default());
    w.host.set_locked(Some(true));
    refused("screen", "locked").await;
    w.host.set_locked(Some(false));
    w.host.set_import(
        false,
        Some("StagePilot may not control ProPresenter on screen."),
    );
    refused("screen", "may not control").await;
    w.host.set_import(true, None);
    assert!(w.host.import_requests().is_empty());

    for (body, status) in [
        (json!({"song": "song-9"}), StatusCode::NOT_FOUND),
        (json!({"song": 1}), StatusCode::UNPROCESSABLE_ENTITY),
        (
            json!({"song": "song-1", "lines": 2}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let (got, answer) = w.call("POST", REIMPORT, Some(body)).await;
        assert_eq!(got, status, "{answer}");
    }
    // Nothing is kept from that: the button works.
    assert_eq!(w.reimport().await["code"], "cues_by_key");
}

#[tokio::test]
async fn an_import_that_fails_or_brings_another_song_says_why_and_can_be_tried_again() {
    let w = world(&[]).await;
    let wrong = PairedSong {
        title: "Lanterns",
        id: 9,
    };
    w.host.set_import_version(SONG.id, 2, &wrong.import(2, 63));
    let song = w.reimport().await;
    assert_eq!(song["code"], "cues_do_not_match");
    assert_eq!(song["reimport"]["offered"], true);
    assert!(
        text(&song).contains("a different song (MultiTracks number 9)"),
        "{song}"
    );
    assert!(text(&song).contains(KEY_FILE), "{song}");
    // The right one the next time, under a name that is free.
    w.host.set_import_version(SONG.id, 2, &SONG.import(2, 64));
    let song = w.reimport().await;
    assert_eq!(song["code"], "cues_by_key");
    assert!(
        text(&song).contains("(StagePilot key, 2 lines, no 2)"),
        "{song}"
    );
}

#[tokio::test]
async fn a_key_file_that_is_there_already_is_read_instead_of_importing() {
    let w = world(&[2]).await;
    w.host.change_file(
        "Songs",
        &format!("{KEY_FILE}.pro"),
        Some(SONG.import(2, 65)),
    );
    // Not even the screen is needed.
    w.host.set_locked(Some(true));
    let song = w.reimport().await;
    assert_eq!(song["code"], "cues_by_key", "{song}");
    assert!(w.host.import_requests().is_empty());
}

#[tokio::test]
async fn the_switch_off_offers_nothing() {
    let w = world(&[2]).await;
    let mut next = w.rt.settings_service.snapshot();
    next.propresenter.presenter_follow.enabled = false;
    w.rt.settings_service.save(next).unwrap();
    w.look().await;
    for song in w.call("GET", STATUS, None).await.1["songs"]
        .as_array()
        .unwrap()
    {
        assert_ne!(song["reimport"]["offered"], true, "{song}");
    }
    let (status, _) = w.press().await;
    assert!(status.is_client_error());
}

/// A later import of the song, through the routes the window and Live mode use.
#[tokio::test]
async fn a_later_import_takes_the_song_and_never_its_key_file() {
    let w = world(&[2]).await;
    w.reimport().await;
    let empty = w.api.add_playlist("Next week", None, vec![]);
    let ask = json!({"setlist_song_ids": [11], "playlist_id": empty, "place": "end"});
    let (status, plan) = w
        .call(
            "POST",
            "/api/v1/propresenter-link/add-songs/preview",
            Some(ask),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    let said = plan.to_string();
    assert!(!said.contains("StagePilot key"), "{said}");
    assert!(said.contains("Lanterns.pro"), "{said}");
    // The preview says of the copy what the follower will.
    assert!(said.contains("cues_by_key"), "{said}");
}
