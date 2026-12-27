//! Adding the songs Playback plays to a ProPresenter playlist, through the routes: the preview, the apply as a job, the one job at a
//! time, the guards (a song playing, the Link, the plan that must still be true, the PIN and the origin), the input checks and the
//! playlist list. ProPresenter's files and API are in-memory stand-ins (the engine itself is tested in the propresenter crate).

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use stagepilot_core::config::TimerOutput;
use stagepilot_core::settings::{PersistentSettings, RuntimeSettings, SettingsService};
use stagepilot_core::state::TimerStatus;
use stagepilot_playback::library::{
    LibraryPlan, LibraryPlanSong, LibrarySection, LibrarySong, LibraryState, LyricCue,
    MatchConfidence, PlanMatch,
};
use stagepilot_propresenter::link::add_songs::Timing;
use stagepilot_propresenter::link::api::fake::{entry_uuid, FakeApi, Loading};
use stagepilot_propresenter::link::api::ProPresenterApi as _;
use stagepilot_propresenter::link::api::{ApiError, Layers};
use stagepilot_propresenter::link::fake::FakeHost;
use stagepilot_propresenter::pro_file::synthetic::SyntheticSong;
use stagepilot_propresenter::pro_file::Song;
use stagepilot_server::{build_app, AppOptions, OutputBackends, Runtime};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

fn song_file(title: &str, id: u64, seed: u32) -> Vec<u8> {
    SyntheticSong::new(title)
        .id(id)
        .seed(seed)
        .group("Intro", &["i"])
        .group("Verse 1", &["v"])
        .group("Chorus", &["c"])
        .arrangement("Full", &[0, 1, 2, 1, 2])
        .selected(0)
        .build()
}

fn lib_song(
    sid: i64,
    content: Option<u64>,
    position: u32,
    title: &str,
    sections: &[&str],
) -> LibrarySong {
    LibrarySong {
        setlist_song_id: Some(sid),
        content_id: content,
        content_type_id: None,
        lyric_cue_type_id: None,
        position,
        title: title.to_string(),
        key: Some("Eb".to_string()),
        key_original: Some("C".to_string()),
        key_was: None,
        key_changed_at: None,
        has_waveform: false,
        bpm: Some(70.0),
        metadata: Default::default(),
        scan_length_s: None,
        countdown_length_s: None,
        length_source: None,
        arrangement: Some("Default".to_string()),
        section_count: Some(sections.len() as u32),
        sections: sections
            .iter()
            .enumerate()
            .map(|(i, name)| LibrarySection {
                name: (*name).to_string(),
                start: i as f64 * 10.0,
                end: i as f64 * 10.0 + 9.0,
                original: None,
            })
            .collect(),
        artwork: None,
        rental_expires_utc: None,
        lyric_cues: Vec::new(),
        lyric_cue_count: 0,
        lyric_cue_max_slide: None,
    }
}

fn lib_plan(songs: Vec<LibrarySong>) -> LibraryPlan {
    LibraryPlan {
        enabled: true,
        state: LibraryState::Ready,
        message: None,
        plan_date: Some("2026-11-22".into()),
        setlist: None,
        newest: None,
        songs: songs
            .into_iter()
            .map(|song| LibraryPlanSong {
                key: format!("k{}", song.position),
                title: song.title.clone(),
                plan_position: song.position,
                plan_seconds: None,
                plan_key: None,
                status: PlanMatch::Matched,
                confidence: None,
                matched_by_planning_center_id: false,
                library: Some(song),
                candidate: None,
                pair_choices: vec![],
            })
            .collect(),
        playback_only: vec![],
        chosen: false,
        setlists: vec![],
        stale: false,
        checked_at: None,
    }
}

struct World {
    rt: Arc<Runtime>,
    app: Router,
    host: Arc<FakeHost>,
    api: Arc<FakeApi>,
    playlist: String,
    backups: tempfile::TempDir,
}

fn save_host(rt: &Runtime) {
    let mut next = rt.settings_service.snapshot();
    next.integration_modes.timer_output = TimerOutput::Propresenter;
    next.propresenter.host = "127.0.0.1".to_string();
    rt.settings_service.save(next).unwrap();
}

async fn world(loading: Loading) -> World {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let settings = SettingsService::ephemeral_persistent(PersistentSettings::default());
    let rt = Runtime::with_backends(Arc::new(settings), false, OutputBackends::fake_midi());
    save_host(&rt);
    rt.propresenter_link
        .set_own_address_check(Arc::new(|_| true));
    let host = Arc::new(
        FakeHost::new()
            .with_file("Songs", "Alpha.pro", &song_file("Alpha", 1001, 0xA1000000))
            .with_file("Songs", "Beta.pro", &song_file("Beta", 1002, 0xB2000000))
            .with_file(
                "Songs",
                "Echo (Live).pro",
                &song_file("Echo", 3030, 0xE1000000),
            )
            .with_file(
                "Songs",
                "Echo (Studio).pro",
                &song_file("Echo", 3030, 0xE2000000),
            ),
    );
    host.set_import_song(2002, &song_file("Delta", 2002, 0xD4000000));
    rt.propresenter_link.set_local_host_for_test(host.clone());
    let api = Arc::new(FakeApi::new(host.clone(), loading));
    api.wire_screen();
    let alpha = entry_uuid("Songs", "Alpha.pro");
    let playlist = api.add_playlist(
        "Sunday",
        None,
        vec![
            FakeApi::header_item("Welcome", 0.1),
            FakeApi::presentation_item(&alpha, "Alpha", "", 12.5),
            FakeApi::header_item("Worship", 0.2),
            FakeApi::header_item("Message", 0.3),
        ],
    );
    let backups = tempfile::tempdir().unwrap();
    let service = &rt.propresenter_add_songs;
    service.set_api_for_test(Some(api.clone()));
    service.set_timing_for_test(Timing::quick());
    service.set_backup_dir_for_test(backups.path().join("propresenter-playlist-backups"));
    service.set_plan_for_test(Some(lib_plan(vec![
        lib_song(11, Some(1001), 1, "Alpha", &["Intro", "Verse 1", "Chorus"]),
        lib_song(12, Some(2002), 2, "Delta", &["Intro", "Chorus"]),
        lib_song(13, Some(1002), 3, "Beta", &["Chorus", "Intro"]),
        lib_song(14, None, 4, "No Number", &["Intro"]),
        lib_song(15, Some(3030), 5, "Echo", &["Intro", "Chorus"]),
    ])));
    let app = build_app(rt.clone(), AppOptions { web_root: None });
    World {
        rt,
        app,
        host,
        api,
        playlist,
        backups,
    }
}

async fn call(app: &Router, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    let (status, value, _) = raw(app, method, path, body.map(|b| b.to_string()), &[]).await;
    (status, value)
}

async fn raw(
    app: &Router,
    method: &str,
    path: &str,
    body: Option<String>,
    headers: &[(&str, &str)],
) -> (StatusCode, Value, String) {
    let mut builder = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let mut request = match body {
        Some(b) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(b)),
        None => builder.body(Body::empty()),
    }
    .unwrap();
    request.extensions_mut().insert(ConnectInfo(
        "127.0.0.1:50000".parse::<SocketAddr>().unwrap(),
    ));
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        String::from_utf8_lossy(&bytes).to_string(),
    )
}

#[path = "support/agent.rs"]
mod agent;

const PREVIEW: &str = "/api/v1/propresenter-link/add-songs/preview";
const APPLY: &str = "/api/v1/propresenter-link/add-songs/apply";

fn ask(w: &World, ids: &[i64], place: Value) -> Value {
    let mut body = json!({"setlist_song_ids": ids, "playlist_id": w.playlist});
    for (k, v) in place.as_object().unwrap() {
        body[k] = v.clone();
    }
    body
}

fn worship() -> Value {
    json!({"after_header": "Worship"})
}

async fn finished(app: &Router, job: &str) -> Value {
    for _ in 0..400 {
        let (status, body) = call(
            app,
            "GET",
            &format!("/api/v1/propresenter-link/add-songs/jobs/{job}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        if body["state"] != "running" {
            return body;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the job did not finish");
}

#[tokio::test]
async fn a_preview_says_what_would_happen_and_changes_nothing() {
    let w = world(Loading::Immediately).await;
    let (status, plan) = call(
        &w.app,
        "POST",
        PREVIEW,
        Some(ask(&w, &[13, 11, 12], worship())),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(plan["plan_id"].as_str().unwrap().len(), 32);
    let songs = plan["songs"].as_array().unwrap();
    let shown: Vec<(&str, &str, &str)> = songs
        .iter()
        .map(|s| {
            (
                s["ref_id"].as_str().unwrap(),
                s["action"].as_str().unwrap(),
                s["file"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("11", "copy", "Alpha (1)"),
            ("12", "import_then_copy", "Delta (1)"),
            ("13", "copy", "Beta (1)")
        ],
        "setlist order, whatever order was asked"
    );
    assert_eq!(plan["playlist"]["name"], "Sunday");
    assert_eq!(
        plan["playlist"]["insert_at"], 3,
        "the end of the Worship section: before the header Message"
    );
    assert_eq!(plan["to_add"], 3);
    assert_eq!(plan["can_apply"], true);
    // Nothing was written anywhere.
    assert!(w.host.files_of("Playback").is_empty());
    assert!(w.api.puts().is_empty());
    assert!(w.host.imports().is_empty());
    let calls = w.host.calls().join(" ");
    assert!(
        !calls.contains("create_file")
            && !calls.contains("ensure_library")
            && !calls.contains("search_import")
    );
    // By content number too.
    let (status, again) = call(
        &w.app,
        "POST",
        PREVIEW,
        Some(json!({"content_ids": [1001, 2002, 1002], "playlist_id": w.playlist, "place": "end"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["playlist"]["insert_at"], 4);
    // A song that is not in the setlist, or a playlist that is not there.
    let (status, body) = call(&w.app, "POST", PREVIEW, Some(ask(&w, &[11, 99], worship()))).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("unknown_song"))
    );
    assert_eq!(body["songs"], json!(["99"]));
    let mut other = ask(&w, &[11], worship());
    other["playlist_id"] = json!("00000000-0000-4000-8000-0000000000FF");
    let (status, body) = call(&w.app, "POST", PREVIEW, Some(other)).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("playlist_not_found"))
    );
    // The error shape is the existing one (`detail`), with a code beside it.
    assert!(body["detail"].as_str().unwrap().contains("playlist"));
}

#[tokio::test]
async fn the_preview_and_result_say_if_the_copy_can_follow_without_blocking_either_song() {
    let w = world(Loading::Immediately).await;
    // The source file has no Playback arrangement or blank Count Off: assess the actual cue-built copy, not its source.
    let mut alpha = lib_song(
        11,
        Some(1001),
        1,
        "Alpha",
        &["Count Off", "Intro", "Verse 1", "Chorus"],
    );
    alpha.set_lyric_cues(vec![
        LyricCue {
            time_s: 11.0,
            slide: 1,
        },
        LyricCue {
            time_s: 21.0,
            slide: 2,
        },
        LyricCue {
            time_s: 31.0,
            slide: 3,
        },
    ]);
    let beta = lib_song(13, Some(1002), 2, "Beta", &["Chorus", "Intro"]);
    w.rt.propresenter_add_songs
        .set_plan_for_test(Some(lib_plan(vec![alpha, beta])));
    let (status, preview) =
        call(&w.app, "POST", PREVIEW, Some(ask(&w, &[11, 13], worship()))).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["to_add"], 2);
    let songs = preview["songs"].as_array().unwrap();
    assert_eq!(songs[0]["action"], "copy");
    assert_eq!(
        songs[0]["auto_presenter"],
        json!({
            "works": true, "code": "cues", "text": "Following by Playback cues", "advice": null
        })
    );
    assert_eq!(songs[1]["action"], "copy");
    assert_eq!(
        songs[1]["auto_presenter"],
        json!({
            "works": false, "code": "no_cues", "text": "Not available: Playback has no lyric cues for this song",
            "advice": r#"In Playback open the song, Lyrics Bus, and choose a ProPresenter 1 Line Template. If Playback only offers "Request Production Cues", MultiTracks has not made cues for this song yet."#,
        })
    );
    let (status, started) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": preview["plan_id"], "skip": []})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    let job = finished(&w.app, started["job_id"].as_str().unwrap()).await;
    for (i, song) in songs.iter().enumerate() {
        let added = &job["report"]["songs"][i];
        assert_eq!(added["status"], "added", "{job}");
        assert_eq!(added["auto_presenter"], song["auto_presenter"]);
        assert_eq!(
            job["songs"][i]["result"]["auto_presenter"],
            song["auto_presenter"]
        );
    }
    let mut next = w.rt.settings_service.snapshot();
    next.propresenter.presenter_follow.enabled = true;
    w.rt.settings_service.save(next).unwrap();
    w.rt.propresenter_follow.spawn(Arc::downgrade(&w.rt));
    let follow_status = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let (_, value) = call(&w.app, "GET", "/api/v1/propresenter-follow/status", None).await;
            if value["summary"]["total"] == 2 {
                break value;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the follower did not read the added songs");
    for (i, preview_song) in songs.iter().enumerate() {
        let card = &follow_status["songs"][i];
        let verdict = &preview_song["auto_presenter"];
        assert_eq!(json!(card["following"] == "cues"), verdict["works"]);
        for field in ["code", "text", "advice"] {
            assert_eq!(card[field], verdict[field]);
        }
    }
}

#[tokio::test]
async fn review_a_song_with_cues_that_is_not_in_propresenter_yet_is_not_called_unavailable() {
    let w = world(Loading::Immediately).await;
    // Delta (2002) has no file in ProPresenter: the plan is import_then_copy, so the copy cannot be judged before the import.
    let mut delta = lib_song(12, Some(2002), 1, "Delta", &["Intro", "Chorus"]);
    delta.set_lyric_cues(vec![
        LyricCue {
            time_s: 1.0,
            slide: 0,
        },
        LyricCue {
            time_s: 11.0,
            slide: 1,
        },
        LyricCue {
            time_s: 15.0,
            slide: 2,
        },
    ]);
    w.rt.propresenter_add_songs
        .set_plan_for_test(Some(lib_plan(vec![delta])));
    let (status, preview) = call(&w.app, "POST", PREVIEW, Some(ask(&w, &[12], worship()))).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    let song = &preview["songs"][0];
    assert_eq!(song["action"], "import_then_copy", "{preview}");
    let verdict = &song["auto_presenter"];
    // Playback HAS cues for this song: the preview must never claim the song is "not in the playlist" or "not available".
    assert_ne!(verdict["code"], "not_in_playlist", "{verdict}");
    assert_ne!(verdict["code"], "no_cues", "{verdict}");
    assert!(
        !verdict["text"]
            .as_str()
            .unwrap_or("")
            .starts_with("Not available"),
        "{verdict}"
    );
    // Its copy exists only after the import: the preview says so plainly and does not promise.
    assert_eq!(verdict["code"], "checked_after_import", "{verdict}");
    assert_eq!(verdict["works"], false, "{verdict}");
}

#[tokio::test]
async fn a_song_paired_by_hand_is_found_by_playbacks_number_and_added_under_the_plan_songs_own_name(
) {
    let w = world(Loading::Immediately).await;
    let mut plan = lib_plan(vec![
        lib_song(11, Some(1001), 1, "Alpha", &["Intro", "Verse 1", "Chorus"]),
        lib_song(12, Some(2002), 2, "Delta", &["Intro", "Chorus"]),
        lib_song(13, Some(1002), 3, "Beta", &["Chorus", "Intro"]),
    ]);
    // The plan calls Playback's Alpha and Delta something else; a person paired them. Beta matches by name.
    for (i, name) in [(0, "Our Own Alpha"), (1, "Our Own Delta")] {
        plan.songs[i].title = name.to_string();
        plan.songs[i].confidence = Some(MatchConfidence::ByHand);
    }
    w.rt.propresenter_add_songs.set_plan_for_test(Some(plan));
    let (status, preview) = call(
        &w.app,
        "POST",
        PREVIEW,
        Some(ask(&w, &[11, 12, 13], worship())),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    let shown: Vec<(&str, &str, &str, &str)> = preview["songs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["title"].as_str().unwrap(),
                s["action"].as_str().unwrap(),
                s["file"].as_str().unwrap(),
                s["source"].as_str().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            (
                "Our Own Alpha",
                "copy",
                "Our Own Alpha (1)",
                "Songs / Alpha.pro"
            ),
            ("Our Own Delta", "import_then_copy", "Our Own Delta (1)", ""),
            ("Beta", "copy", "Beta (1)", "Songs / Beta.pro"),
        ],
        "found by Playback's number, named after the plan song"
    );
    assert_eq!(preview["songs"][0]["content_id"], 1001);
    assert_eq!(preview["songs"][1]["import_as"], "Our Own Delta");
    let job = run_job(&w, &[11, 12, 13]).await;
    assert_eq!(job["state"], "done", "{job}");
    let names: Vec<String> = w
        .host
        .files_of("Playback")
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    assert_eq!(
        names,
        [
            "Beta (1).pro",
            "Our Own Alpha (1).pro",
            "Our Own Delta (1).pro"
        ]
    );
}

#[tokio::test]
async fn apply_is_a_job_that_adds_the_songs_and_reports_each_song_and_step() {
    let w = world(Loading::AfterReads(1)).await;
    let (_, plan) = call(
        &w.app,
        "POST",
        PREVIEW,
        Some(ask(&w, &[11, 12, 13], worship())),
    )
    .await;
    let (status, started) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": plan["plan_id"], "skip": []})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    let job_id = started["job_id"].as_str().unwrap().to_string();
    let job = finished(&w.app, &job_id).await;
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["report"]["outcome"], "done", "{}", job["report"]);
    assert_eq!(job["report"]["differences"], json!([]));
    // Following Playback needs to know where each song went: the job remembered every song it added or found.
    let bindings = w.rt.propresenter_follow.bindings();
    let mut ids: Vec<u64> = bindings.keys().copied().collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![1001, 1002, 2002], "{bindings:?}");
    assert!(bindings.values().all(|b| b.playlist_id == w.playlist));
    assert!(job["report"]["version"]
        .as_str()
        .unwrap()
        .contains("ProPresenter 19.0.1"));
    let backup = job["report"]["backup"].as_str().unwrap();
    assert!(
        std::path::Path::new(backup).starts_with(w.backups.path()),
        "{backup}"
    );
    // Overall steps and per-song steps are there in plain words.
    let overall: Vec<&str> = job["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["step"].as_str().unwrap())
        .collect();
    assert_eq!(
        overall,
        [
            "check",
            "backup",
            "library",
            "load",
            "playlist",
            "read_back"
        ]
    );
    let delta = job["songs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["ref_id"] == "12")
        .unwrap();
    let steps: Vec<&str> = delta["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["step"].as_str().unwrap())
        .collect();
    assert_eq!(steps, ["import", "copy"]);
    assert_eq!(delta["result"]["status"], "added");
    assert_eq!(delta["result"]["file"], "Delta (1)");
    // The playlist: three new songs at the end of the Worship section, everything else as it was.
    let stored = w.api.stored(&w.playlist);
    let names: Vec<&str> = stored
        .iter()
        .map(|i| i["id"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "Welcome",
            "Alpha (1)",
            "Worship",
            "Delta (1)",
            "Beta (1)",
            "Message"
        ]
    );
    // AG-24 item 3b: Alpha's Songs row was switched to its Playback copy in the same place (a new row), so the old row's duration is gone with it.
    assert_eq!(stored[1]["id"]["name"], "Alpha (1)");
    let copy = Song::read(&w.host.file("Playback", "Delta (1).pro").unwrap()).unwrap();
    assert_eq!(copy.selected_arrangement().unwrap().name, "Playback");
    assert_eq!(copy.music.user_text, "Eb");
    // The job is still there to look at, and an unknown one is not.
    let (status, _) = call(
        &w.app,
        "GET",
        "/api/v1/propresenter-link/add-songs/jobs/00000000000000000000000000000000",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &w.app,
        "GET",
        "/api/v1/propresenter-link/add-songs/jobs/not-a-job",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn only_one_job_runs_at_a_time() {
    let w = world(Loading::Immediately).await;
    w.rt.propresenter_add_songs.set_timing_for_test(Timing {
        read_back: Duration::from_millis(500),
        ..Timing::quick()
    });
    let (_, plan) = call(&w.app, "POST", PREVIEW, Some(ask(&w, &[11], worship()))).await;
    let body = json!({"plan_id": plan["plan_id"], "skip": []});
    let (status, started) = call(&w.app, "POST", APPLY, Some(body.clone())).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    let (status, busy) = call(&w.app, "POST", APPLY, Some(body)).await;
    assert_eq!(
        (status, busy["code"].as_str()),
        (StatusCode::CONFLICT, Some("busy")),
        "{busy}"
    );
    let job = finished(&w.app, started["job_id"].as_str().unwrap()).await;
    assert_eq!(job["report"]["outcome"], "done");
    // When it has finished, the place is free again (the plan is stale by now, which is its own answer).
    let (status, again) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": plan["plan_id"]})),
    )
    .await;
    assert_ne!(again["code"].as_str(), Some("busy"), "{status} {again}");
}

#[tokio::test]
async fn nothing_starts_while_a_song_is_playing() {
    let w = world(Loading::Immediately).await;
    let (_, plan) = call(&w.app, "POST", PREVIEW, Some(ask(&w, &[11], worship()))).await;
    w.rt.store.mutate(|s| s.timer.status = TimerStatus::Running);
    let (status, body) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": plan["plan_id"]})),
    )
    .await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("song_playing")),
        "{body}"
    );
    assert!(body["detail"].as_str().unwrap().contains("song is playing"));
    assert!(w.host.files_of("Playback").is_empty());
    assert!(w.api.puts().is_empty());
    assert!(
        !w.backups
            .path()
            .join("propresenter-playlist-backups")
            .exists(),
        "no backup, nothing at all"
    );
    // A song that stopped lets it go on.
    w.rt.store.mutate(|s| s.timer.status = TimerStatus::Stopped);
    let (status, body) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": plan["plan_id"]})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    finished(&w.app, body["job_id"].as_str().unwrap()).await;
}

#[tokio::test]
async fn a_plan_that_is_not_true_any_more_is_refused() {
    let w = world(Loading::Immediately).await;
    let (_, plan) = call(&w.app, "POST", PREVIEW, Some(ask(&w, &[11], worship()))).await;
    // An unknown or malformed plan.
    let (status, body) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": "0".repeat(32)})),
    )
    .await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("unknown_plan"))
    );
    // Someone changes the playlist in ProPresenter after the preview.
    let mut items = w.api.stored(&w.playlist);
    items.push(FakeApi::presentation_item(
        &entry_uuid("Songs", "Beta.pro"),
        "Beta",
        "",
        5.0,
    ));
    stagepilot_propresenter::link::api::ProPresenterApi::put_playlist(&*w.api, &w.playlist, &items)
        .await
        .unwrap();
    let (status, body) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": plan["plan_id"]})),
    )
    .await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("plan_changed")),
        "{body}"
    );
    assert!(w.host.files_of("Playback").is_empty());
    // Playback's arrangement changes after the preview: the same.
    let (_, plan) = call(&w.app, "POST", PREVIEW, Some(ask(&w, &[11], worship()))).await;
    w.rt.propresenter_add_songs
        .set_plan_for_test(Some(lib_plan(vec![lib_song(
            11,
            Some(1001),
            1,
            "Alpha",
            &["Intro", "Chorus"],
        )])));
    let (status, body) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": plan["plan_id"]})),
    )
    .await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("plan_changed")),
        "{body}"
    );
}

#[tokio::test]
async fn songs_that_cannot_be_added_must_be_left_out_by_name() {
    let w = world(Loading::Immediately).await;
    let (_, plan) = call(&w.app, "POST", PREVIEW, Some(ask(&w, &[11, 14], worship()))).await;
    assert_eq!(plan["songs"][1]["action"], "blocked");
    assert!(plan["songs"][1]["reason"]
        .as_str()
        .unwrap()
        .contains("MultiTracks number"));
    assert_eq!(plan["stuck"], 1);
    let (status, body) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": plan["plan_id"]})),
    )
    .await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("songs_blocked")),
        "{body}"
    );
    assert_eq!(body["songs"], json!(["14"]));
    let (status, body) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": plan["plan_id"], "skip": ["77"]})),
    )
    .await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("unknown_skip"))
    );
    let (status, body) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": plan["plan_id"], "skip": ["14"]})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let job = finished(&w.app, body["job_id"].as_str().unwrap()).await;
    assert_eq!(job["report"]["outcome"], "done");
    let left_out = job["report"]["songs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["ref_id"] == "14")
        .unwrap();
    assert_eq!(left_out["status"], "skipped");
}

#[tokio::test]
async fn a_library_that_will_not_load_asks_to_be_opened_and_try_again_works() {
    let w = world(Loading::AfterReads(100_000)).await;
    let (_, plan) = call(&w.app, "POST", PREVIEW, Some(ask(&w, &[11], worship()))).await;
    let (_, started) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": plan["plan_id"]})),
    )
    .await;
    let job = finished(&w.app, started["job_id"].as_str().unwrap()).await;
    assert_eq!(job["report"]["outcome"], "needs_library_open", "{job}");
    assert!(job["report"]["message"]
        .as_str()
        .unwrap()
        .contains("Open the Playback library in ProPresenter once, then press Try again"));
    assert!(w.api.puts().is_empty());
    // The person opens it; "Try again" is a new preview and apply, and the file made before is used.
    w.api.set_loading(Loading::Immediately);
    let (_, plan) = call(&w.app, "POST", PREVIEW, Some(ask(&w, &[11], worship()))).await;
    assert_eq!(plan["songs"][0]["action"], "reuse");
    let (_, started) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": plan["plan_id"]})),
    )
    .await;
    let job = finished(&w.app, started["job_id"].as_str().unwrap()).await;
    assert_eq!(job["report"]["outcome"], "done", "{job}");
    assert_eq!(w.host.files_of("Playback").len(), 1);
}

#[tokio::test]
async fn a_refused_playlist_write_is_a_result_with_the_backup_kept() {
    let w = world(Loading::Immediately).await;
    w.api.fail_put(Some(ApiError::NotFound));
    w.host.set_os("Windows"); // on a Mac the song goes in through ProPresenter's screen instead
    let (_, plan) = call(&w.app, "POST", PREVIEW, Some(ask(&w, &[11], worship()))).await;
    let (_, started) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": plan["plan_id"]})),
    )
    .await;
    let job = finished(&w.app, started["job_id"].as_str().unwrap()).await;
    assert_eq!(job["report"]["outcome"], "playlist_refused");
    assert_eq!(job["report"]["playlist_changed"], false);
    let backup = job["report"]["backup"].as_str().unwrap();
    assert!(std::path::Path::new(backup).exists());
    assert!(job["report"]["message"].as_str().unwrap().contains(backup));
}

#[tokio::test]
async fn without_a_ready_link_nothing_is_asked_of_propresenter() {
    // No ProPresenter computer chosen.
    let settings = SettingsService::ephemeral_persistent(PersistentSettings::default());
    let rt = Runtime::with_backends(Arc::new(settings), false, OutputBackends::fake_midi());
    let app = build_app(rt.clone(), AppOptions { web_root: None });
    let body = json!({"setlist_song_ids": [1], "playlist_id": "x", "place": "end"});
    let (status, answer) = call(&app, "POST", PREVIEW, Some(body.clone())).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (StatusCode::CONFLICT, Some("no_propresenter")),
        "{answer}"
    );
    let (status, answer) = call(&app, "GET", "/api/v1/propresenter-link/playlists", None).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (StatusCode::CONFLICT, Some("no_propresenter"))
    );
    // A computer that is not this one and has no helper.
    save_host(&rt);
    rt.propresenter_link
        .set_own_address_check(Arc::new(|_| false));
    rt.propresenter_link.set_helper_port(1);
    let (status, answer) = call(&app, "POST", PREVIEW, Some(body)).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (StatusCode::CONFLICT, Some("link_not_ready")),
        "{answer}"
    );
    assert!(!answer["detail"].as_str().unwrap().is_empty());
    let (status, answer) = call(
        &app,
        "POST",
        APPLY,
        Some(json!({"plan_id": "0".repeat(32)})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
}

#[tokio::test]
async fn every_input_is_checked_and_no_path_is_taken() {
    let w = world(Loading::Immediately).await;
    let id = &w.playlist;
    let bad = |body: Value| {
        let app = w.app.clone();
        async move {
            let (status, answer) = call(&app, "POST", PREVIEW, Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
            assert!(answer["detail"].as_str().is_some_and(|d| !d.is_empty()));
        }
    };
    bad(json!({"playlist_id": id, "place": "end"})).await;
    bad(json!({"setlist_song_ids": [], "playlist_id": id, "place": "end"})).await;
    bad(json!({"setlist_song_ids": ["11"], "playlist_id": id, "place": "end"})).await;
    bad(json!({"setlist_song_ids": [-5], "playlist_id": id, "place": "end"})).await;
    bad(
        json!({"setlist_song_ids": [11], "content_ids": [1001], "playlist_id": id, "place": "end"}),
    )
    .await;
    bad(json!({"setlist_song_ids": vec![11; 61], "playlist_id": id, "place": "end"})).await;
    bad(json!({"setlist_song_ids": [11], "playlist_id": "../../etc/passwd", "place": "end"})).await;
    bad(json!({"setlist_song_ids": [11], "playlist_id": id})).await;
    bad(json!({"setlist_song_ids": [11], "playlist_id": id, "place": "end", "after_header": "x"}))
        .await;
    bad(json!({"setlist_song_ids": [11], "playlist_id": id, "after_header": "x\u{7}"})).await;
    // Nothing from the caller names a file, a library or a folder.
    for field in ["path", "file", "library", "folder", "backup_dir", "source"] {
        let mut body = json!({"setlist_song_ids": [11], "playlist_id": id, "place": "end"});
        body[field] = json!("/etc");
        bad(body).await;
    }
    let (status, _) = call(&w.app, "POST", APPLY, Some(json!({"plan_id": "short"}))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": "a".repeat(32), "skip": [1]})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": "a".repeat(32), "skip": ["../x"]})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": "a".repeat(32), "extra": 1})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _, _) = raw(&w.app, "POST", PREVIEW, Some("[1, 2]".into()), &[]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _, _) = raw(&w.app, "POST", PREVIEW, Some("x".repeat(20_000)), &[]).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let (status, _, _) = raw(&w.app, "POST", APPLY, Some("not json".into()), &[]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    // Other methods are not routes.
    let (status, _) = call(&w.app, "GET", PREVIEW, None).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    let (status, _) = call(
        &w.app,
        "DELETE",
        "/api/v1/propresenter-link/add-songs/jobs/00000000000000000000000000000000",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn the_playlist_list_has_the_headers_and_is_kept_for_ten_seconds() {
    let w = world(Loading::Immediately).await;
    w.api.add_playlist(
        "Evening",
        Some("Services"),
        vec![
            FakeApi::header_item("Opening", 0.1),
            FakeApi::header_item("Closing", 0.2),
        ],
    );
    let (status, body) = call(&w.app, "GET", "/api/v1/propresenter-link/playlists", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let list = body["playlists"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["name"], "Sunday");
    assert_eq!(list[0]["headers"], json!(["Welcome", "Worship", "Message"]));
    assert_eq!(list[0]["id"], json!(w.playlist));
    assert_eq!(list[1]["folder"], "Services");
    assert_eq!(list[1]["headers"], json!(["Opening", "Closing"]));
    let asked = w
        .api
        .calls()
        .iter()
        .filter(|c| c.as_str() == "playlists")
        .count();
    let (_, again) = call(&w.app, "GET", "/api/v1/propresenter-link/playlists", None).await;
    assert_eq!(again, body);
    assert_eq!(
        w.api
            .calls()
            .iter()
            .filter(|c| c.as_str() == "playlists")
            .count(),
        asked,
        "the second ask is served from what was read less than ten seconds ago"
    );
    // ProPresenter not answering is one plain sentence and a 502.
    let fresh = world(Loading::Immediately).await;
    fresh.api.set_down(true);
    let (status, body) = call(
        &fresh.app,
        "GET",
        "/api/v1/propresenter-link/playlists",
        None,
    )
    .await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::BAD_GATEWAY, Some("propresenter_unreachable"))
    );
    assert!(body["detail"].as_str().unwrap().contains("Network"));
}

#[tokio::test]
async fn the_pin_and_the_origin_rules_of_the_other_write_routes_apply() {
    // A dashboard with a PIN: nobody who is not signed in gets a preview, a job or the playlists.
    let rt = Runtime::new(
        Arc::new(SettingsService::ephemeral(RuntimeSettings::demo())),
        true,
    );
    let app = build_app(rt.clone(), AppOptions { web_root: None });
    let lan =
        |app: &Router, method: &'static str, path: &'static str, body: Option<&'static str>| {
            let app = app.clone();
            async move {
                let mut request = Request::builder()
                    .method(method)
                    .uri(path)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.unwrap_or("")))
                    .unwrap();
                request.extensions_mut().insert(ConnectInfo(
                    "192.168.4.77:50000".parse::<SocketAddr>().unwrap(),
                ));
                app.oneshot(request).await.unwrap().status()
            }
        };
    let preview = r#"{"setlist_song_ids":[1],"playlist_id":"x","place":"end"}"#;
    assert_eq!(
        lan(&app, "POST", PREVIEW, Some(preview)).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        lan(&app, "POST", APPLY, Some(r#"{"plan_id":"x"}"#)).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        lan(&app, "GET", "/api/v1/propresenter-link/playlists", None).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        lan(
            &app,
            "GET",
            "/api/v1/propresenter-link/add-songs/jobs/00000000000000000000000000000000",
            None
        )
        .await,
        StatusCode::UNAUTHORIZED
    );
    // A page from another site cannot post to it, even from this computer.
    let w = world(Loading::Immediately).await;
    let (status, _, text) = raw(
        &w.app,
        "POST",
        PREVIEW,
        Some(ask(&w, &[11], worship()).to_string()),
        &[
            ("origin", "http://evil.example"),
            ("host", "127.0.0.1:8100"),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{text}");
    assert!(
        w.host.calls().is_empty(),
        "nothing was asked of ProPresenter's computer"
    );
}

// ---- guesses and the screen, through the routes ------------------------------------------------------------------------------

/// A song with two different blank groups (Count Off) and two different Interludes.
fn gamma() -> Vec<u8> {
    SyntheticSong::new("Gamma")
        .id(3003)
        .seed(0xC3000000)
        .group("", &["count a"])
        .group("", &["count b"])
        .group("Intro", &["intro"])
        .group("Verse 1", &["verse"])
        .group("Interlude", &["interlude x"])
        .group("Interlude", &["interlude y"])
        .arrangement("Full", &[2, 3, 4, 5])
        .selected(0)
        .build()
}

async fn run_job(w: &World, ids: &[i64]) -> Value {
    let (status, plan) = call(&w.app, "POST", PREVIEW, Some(ask(w, ids, worship()))).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    let (status, started) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": plan["plan_id"]})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    finished(&w.app, started["job_id"].as_str().unwrap()).await
}

#[tokio::test]
async fn guessed_sections_are_listed_in_the_preview_and_in_the_result_and_never_block() {
    let w = world(Loading::Immediately).await;
    w.host.set_import_song(3003, &gamma());
    let sections = [
        "Count Off",
        "Intro",
        "Verse 1",
        "Interlude",
        "Interlude",
        "Interlude",
    ];
    w.rt.propresenter_add_songs
        .set_plan_for_test(Some(lib_plan(vec![
            lib_song(21, Some(3003), 1, "Gamma", &sections),
            lib_song(11, Some(1001), 2, "Alpha", &["Intro", "Verse 1"]),
        ])));
    // Before the import the sections cannot be matched: the preview says so and has no guesses yet.
    let (_, plan) = call(&w.app, "POST", PREVIEW, Some(ask(&w, &[21], worship()))).await;
    assert_eq!(plan["songs"][0]["action"], "import_then_copy");
    assert_eq!(plan["songs"][0]["guesses"], json!([]));
    assert_eq!(plan["can_apply"], true);
    let job = run_job(&w, &[21]).await;
    assert_eq!(job["report"]["outcome"], "done", "{job}");
    let guesses = &job["report"]["songs"][0]["guesses"];
    assert_eq!(guesses.as_array().unwrap().len(), 2, "{guesses}");
    assert_eq!(guesses[0]["section"], "Count Off");
    assert_eq!(guesses[0]["group_name"], "");
    assert_eq!(guesses[1]["section"], "Interlude");
    assert_eq!(guesses[1]["position"], 3);
    assert_eq!(guesses[1]["group_index"], 2);
    assert_eq!(guesses[1]["rule"], "last_reused");
    assert!(guesses[1]["text"].as_str().unwrap().starts_with(
        "Interlude (3rd use) uses the 2nd \"Interlude\" group: check it in ProPresenter."
    ));
    assert_eq!(job["songs"][0]["result"]["guesses"], *guesses);
}

#[tokio::test]
async fn nothing_on_screen_is_touched_while_propresenter_shows_something_and_try_again_works() {
    let w = world(Loading::Immediately).await;
    w.api.set_layers(Layers {
        video_input: true,
        slide: true,
        ..Layers::default()
    });
    let job = run_job(&w, &[12]).await;
    let report = &job["report"];
    assert_eq!(report["outcome"], "live_on_screen", "{job}");
    assert!(report["message"]
        .as_str()
        .unwrap()
        .contains("ProPresenter is showing something on screen (slides). Clear it or wait, then press Try again."));
    assert_eq!(report["songs"][0]["code"], "live_on_screen");
    assert_eq!(report["playlist_changed"], false);
    assert!(w
        .host
        .calls()
        .iter()
        .all(|c| !c.starts_with("search_import") && !c.starts_with("select_library")));
    assert!(w.api.puts().is_empty());
    // The slides are cleared (a camera input stays on): Try again.
    w.api.set_layers(Layers {
        video_input: true,
        ..Layers::default()
    });
    let job = run_job(&w, &[12]).await;
    assert_eq!(job["report"]["outcome"], "done", "{job}");
    assert_eq!(w.host.imports().len(), 1);
}

// ---- songs asked for by title alone (no Playback data) --------------------------------------------------------------------------

const TITLES: &str = "/api/v1/propresenter-link/add-songs/titles";

#[tokio::test]
async fn titles_are_looked_up_and_added_as_they_are_with_no_playback_data_at_all() {
    let w = world(Loading::Immediately).await;
    // Playback is not asked: with no plan at all the title route still works.
    w.rt.propresenter_add_songs.set_plan_for_test(None);
    let (status, found) = call(
        &w.app,
        "POST",
        TITLES,
        Some(json!({"titles": ["beta", "Nowhere Song"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(
        found,
        json!({"titles": [
            {"title": "beta", "state": "found"},
            {"title": "Nowhere Song", "state": "missing"},
        ]})
    );
    let body = json!({"titles": ["Nowhere Song", "Beta"], "playlist_id": w.playlist, "after_header": "Worship"});
    let (status, plan) = call(&w.app, "POST", PREVIEW, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    let songs = plan["songs"].as_array().unwrap();
    let shown: Vec<(&str, &str, &str)> = songs
        .iter()
        .map(|s| {
            (
                s["ref_id"].as_str().unwrap(),
                s["title"].as_str().unwrap(),
                s["action"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [("t1", "Nowhere Song", "blocked"), ("t2", "Beta", "as_is")]
    );
    assert!(songs[0]["reason"]
        .as_str()
        .unwrap()
        .contains("Playback's data is needed to import it"));
    assert_eq!(
        (plan["to_add"].as_u64(), plan["stuck"].as_u64()),
        (Some(1), Some(1))
    );
    // The missing one is left out by name, then the job adds Beta as it is.
    let (status, started) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": plan["plan_id"], "skip": ["t1"]})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    let job = finished(&w.app, started["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["report"]["outcome"], "done", "{job}");
    let statuses: Vec<&str> = job["report"]["songs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses, ["skipped", "added"]);
    assert!(w.host.imports().is_empty());
    assert!(w.host.files_of("Playback").is_empty());
    let names: Vec<String> = w
        .api
        .stored(&w.playlist)
        .iter()
        .map(|i| i["id"]["name"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(names, ["Welcome", "Alpha", "Worship", "Beta", "Message"]);
}

/// AG-24 item 3b: a title is looked up in Playback's setlist first; one match gives that song's tracks data, so it is made as a Playback copy
/// like a song asked for by its number (Delta has no file in Songs: it is imported and copied), not added from Songs as it is.
#[tokio::test]
async fn a_title_that_playback_knows_gets_its_tracks_data_and_a_playback_arrangement() {
    let w = world(Loading::Immediately).await;
    let body = json!({"titles": ["delta", "Nowhere Song"], "playlist_id": w.playlist, "after_header": "Worship"});
    let (status, plan) = call(&w.app, "POST", PREVIEW, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    let songs = plan["songs"].as_array().unwrap();
    assert_eq!(songs[0]["ref_id"], "t1");
    assert_eq!(songs[0]["title"], "delta");
    assert_eq!(songs[0]["action"], "import_then_copy", "{plan}");
    assert_eq!(songs[0]["content_id"], 2002);
    // A title Playback does not know stays a title.
    assert_eq!(songs[1]["action"], "blocked");
}

#[tokio::test]
async fn the_title_inputs_are_checked_too() {
    let w = world(Loading::Immediately).await;
    let id = &w.playlist;
    let bad = |path: &'static str, body: Value| {
        let app = w.app.clone();
        async move {
            let (status, answer) = call(&app, "POST", path, Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
            assert!(answer["detail"].as_str().is_some_and(|d| !d.is_empty()));
        }
    };
    bad(TITLES, json!({})).await;
    bad(TITLES, json!({"titles": []})).await;
    bad(TITLES, json!({"titles": ["A", "a"]})).await;
    bad(TITLES, json!({"titles": [5]})).await;
    bad(TITLES, json!({"titles": ["bell\u{7}"]})).await;
    bad(TITLES, json!({"titles": ["x".repeat(121)]})).await;
    let (code, too_many) = call(
        &w.app,
        "POST",
        TITLES,
        Some(json!({"titles": vec!["x"; 61]})),
    )
    .await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(too_many["detail"], "titles must have 1 to 60 song titles.");
    bad(TITLES, json!({"titles": ["A"], "path": "/etc"})).await;
    bad(
        PREVIEW,
        json!({"titles": [], "playlist_id": id, "place": "end"}),
    )
    .await;
    bad(
        PREVIEW,
        json!({"titles": ["A"], "setlist_song_ids": [11], "playlist_id": id, "place": "end"}),
    )
    .await;
    bad(
        PREVIEW,
        json!({"titles": ["A"], "content_ids": [1001], "playlist_id": id, "place": "end"}),
    )
    .await;
    // Without a ready Link nothing is asked of ProPresenter for titles either.
    let settings = SettingsService::ephemeral_persistent(PersistentSettings::default());
    let rt = Runtime::with_backends(Arc::new(settings), false, OutputBackends::fake_midi());
    let app = build_app(rt, AppOptions { web_root: None });
    let (status, answer) = call(&app, "POST", TITLES, Some(json!({"titles": ["A"]}))).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (StatusCode::CONFLICT, Some("no_propresenter")),
        "{answer}"
    );
}

#[tokio::test]
async fn a_pick_goes_in_the_preview_is_part_of_the_plan_and_is_what_apply_does() {
    let w = world(Loading::Immediately).await;
    let live = "Songs / Echo (Live).pro";
    let studio = "Songs / Echo (Studio).pro";
    let with = |sources: Value| {
        let mut body = ask(&w, &[15], worship());
        body["sources"] = sources;
        body
    };
    // Nobody picked: two files are this song, in short words, and both are listed.
    let (status, plain) = call(&w.app, "POST", PREVIEW, Some(ask(&w, &[15], worship()))).await;
    assert_eq!(status, StatusCode::OK, "{plain}");
    assert_eq!(plain["songs"][0]["action"], "needs_choice");
    assert_eq!(
        plain["songs"][0]["reason"],
        "Two files are this song. Pick one."
    );
    assert_eq!(plain["songs"][0]["choices"], json!([live, studio]));
    assert_eq!(plain["songs"][0]["chosen_by"], Value::Null);
    // A pick for song 15 (its setlist number): used, said, and another pick is another plan.
    let (status, picked) = call(&w.app, "POST", PREVIEW, Some(with(json!({"15": studio})))).await;
    assert_eq!(status, StatusCode::OK, "{picked}");
    let song = &picked["songs"][0];
    assert_eq!(
        (
            song["action"].as_str(),
            song["source"].as_str(),
            song["chosen_by"].as_str(),
            song["chosen_file"].as_str()
        ),
        (Some("copy"), Some(studio), Some("pick"), Some(studio))
    );
    assert_eq!(song["choices"], json!([live, studio]));
    let (_, other) = call(&w.app, "POST", PREVIEW, Some(with(json!({"15": live})))).await;
    assert_ne!(picked["plan_id"], other["plan_id"]);
    // What does not fit is ignored, never an error: a wrong type, another song's key, a file that is none of its files.
    for junk in [
        json!("Songs / Echo (Live).pro"),
        json!([live]),
        json!({"15": 7}),
        json!({"15": null}),
        json!({"15": "Songs / Beta.pro"}),
        json!({"99": live, "": live}),
        json!({"15": "x".repeat(500)}),
        json!({"15": "bad\u{7}"}),
    ] {
        let (status, answer) = call(&w.app, "POST", PREVIEW, Some(with(junk.clone()))).await;
        assert_eq!(status, StatusCode::OK, "{junk}: {answer}");
        assert_eq!(answer["songs"][0]["action"], "needs_choice", "{junk}");
    }
    // Apply takes the plan_id and does what was previewed with the pick: the copy is made from the picked file.
    let (_, preview) = call(&w.app, "POST", PREVIEW, Some(with(json!({"15": studio})))).await;
    let (status, started) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": preview["plan_id"]})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    let done = finished(&w.app, started["job_id"].as_str().unwrap()).await;
    assert_eq!(done["report"]["outcome"], "done", "{done}");
    let made: Vec<String> = w
        .host
        .files_of("Playback")
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    assert_eq!(made, ["Echo (Studio) (1).pro"]);
    // The old id of another pick still refers to ITS pick only; the plan without a pick is another plan again.
    assert_ne!(plain["plan_id"], preview["plan_id"]);
}

const SONGS: &str = "/api/v1/propresenter-link/add-songs/songs";

#[tokio::test]
async fn a_song_that_needs_a_choice_is_continued_through_a_second_preview_and_apply_and_the_chooser_lists_songs(
) {
    let w = world(Loading::Immediately).await;
    // Delta (2002) has no file in ProPresenter and the import fails: the other song is added, Delta waits for its choice.
    w.host
        .fail_imports(Some(stagepilot_propresenter::link::LinkError::Screen {
            step: "read the search result".into(),
            message: "The search found no song with this number.".into(),
        }));
    let (status, preview) =
        call(&w.app, "POST", PREVIEW, Some(ask(&w, &[11, 12], worship()))).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["songs"][1]["action"], "import_then_copy");
    // No other file has Delta's sections: there is NO default (a song with no lyrics is never made).
    assert!(preview["songs"][1]["offer"]["default"].is_null());
    assert_eq!(preview["preflight"]["checks"].as_array().unwrap().len(), 3);
    let (status, started) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": preview["plan_id"]})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    let done = finished(&w.app, started["job_id"].as_str().unwrap()).await;
    let report = &done["report"];
    assert_eq!(report["outcome"], "done", "{done}");
    assert_eq!(report["songs"][0]["status"], "added");
    assert_eq!(report["songs"][1]["status"], "needs_choice");
    assert_eq!(report["songs"][1]["code"], "search_empty");
    assert!(report["songs"][1]["do_this"]
        .as_str()
        .unwrap()
        .contains("MultiTracks"));
    assert!(report["message"]
        .as_str()
        .unwrap()
        .starts_with("1 added, 1 needs your choice."));

    // Continue: the same songs again with another ProPresenter song picked for Delta, a second apply on the second plan.
    let mut again = ask(&w, &[11, 12], worship());
    again["fallbacks"] = json!({"12": {"kind": "pick", "file": "Songs / Alpha.pro"}});
    let (status, second) = call(&w.app, "POST", PREVIEW, Some(again.clone())).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_ne!(second["plan_id"], preview["plan_id"]);
    assert_eq!(second["songs"][1]["action"], "copy");
    assert_eq!(second["songs"][1]["via"], "pick");
    assert_eq!(second["songs"][0]["already_in_playlist"], true);
    let (_, started) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": second["plan_id"]})),
    )
    .await;
    let done = finished(&w.app, started["job_id"].as_str().unwrap()).await;
    assert_eq!(done["report"]["outcome"], "done", "{done}");
    assert_eq!(done["report"]["songs"][1]["status"], "added");
    let made: Vec<String> = w
        .host
        .files_of("Playback")
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    assert!(made.contains(&"Delta (1).pro".to_string()), "{made:?}");
    assert!(made.iter().all(|n| !n.contains("no lyrics")), "{made:?}");
    // The copy carries Playback's number for Delta.
    let copy = Song::read(&w.host.file("Playback", "Delta (1).pro").unwrap()).unwrap();
    assert_eq!(copy.multitracks_id, Some(2002));

    // What does not fit is ignored, never an error.
    // (The skeleton of an earlier version is one of those: it makes no file.)
    for junk in [
        json!("skeleton"),
        json!({"12": "skeleton"}),
        json!({"12": {"kind": "skeleton"}}),
        json!({"12": {"kind": "other"}}),
        json!({"12": {"kind": "pick"}}),
        json!({"12": {"kind": "pick", "file": 7}}),
        json!({"": {"kind": "same_title"}}),
    ] {
        let mut body = ask(&w, &[12], worship());
        body["fallbacks"] = junk.clone();
        let (status, answer) = call(&w.app, "POST", PREVIEW, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{junk}: {answer}");
    }

    // The chooser: the files of the Songs library, nothing else.
    let (status, list) = call(&w.app, "GET", SONGS, None).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let files: Vec<&str> = list["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    assert!(
        files.contains(&"Songs / Alpha.pro") && files.iter().all(|f| f.starts_with("Songs / ")),
        "{files:?}"
    );
}

const AGENT_ADD: &str = "add_songs_to_propresenter_playlist";

fn load_service(w: &World) {
    w.rt.store.mutate(|s| {
        s.plan = Some(stagepilot_core::state::ServicePlan {
            id: "plan-1".into(),
            title: "Sunday Worship".into(),
            date: chrono::NaiveDate::from_ymd_opt(2026, 12, 20).unwrap(),
            service_type: "Weekend".into(),
            service_type_id: Some("T1".into()),
            service_times: vec!["10:00".into()],
            duration_source: "Scheduled item length".into(),
            songs: vec![],
        });
    });
}

async fn journal_settles(w: &World, n: usize) -> Vec<(String, String, String)> {
    for _ in 0..150 {
        if w.rt.agent_journal_for_test().len() >= n {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    let rows = w.rt.agent_journal_for_test();
    assert_eq!(rows.len(), n, "{rows:?}");
    rows
}

#[tokio::test]
async fn a_dashboard_add_is_journaled_once_when_it_finishes_well() {
    let w = world(Loading::AfterReads(1)).await;
    let _ = agent::token(&w.app, &w.rt, "read").await;
    load_service(&w);
    let (status, plan) = call(&w.app, "POST", PREVIEW, Some(ask(&w, &[11], worship()))).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    let (status, started) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": plan["plan_id"], "skip": []})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    let job = finished(&w.app, started["job_id"].as_str().unwrap()).await;
    assert_eq!(job["report"]["outcome"], "done", "{job}");
    assert_eq!(
        journal_settles(&w, 1).await,
        [(
            "dashboard".to_string(),
            "add_songs_to_propresenter_playlist".to_string(),
            "manual".to_string()
        )]
    );
}

#[tokio::test]
async fn an_approved_add_is_journaled_as_a_decision_and_never_as_the_persons_own_add() {
    let w = world(Loading::AfterReads(1)).await;
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    load_service(&w);
    let (code, made) = agent::propose(&w.app, &bearer, AGENT_ADD, ask(&w, &[11], worship())).await;
    assert_eq!(code, StatusCode::OK, "{made}");
    let id = agent::approve(&w.app, &cookie, &made).await;
    let view = agent::finish(&w.app, &cookie, &id).await;
    assert_eq!(view["status"], "done", "{view}");
    assert_eq!(
        journal_settles(&w, 1).await,
        [(
            "agent_proposal".to_string(),
            "add_songs_to_propresenter_playlist".to_string(),
            "approved".to_string()
        )]
    );
}

#[tokio::test]
async fn agent_add_songs_approves_the_worship_section_and_reports_each_song() {
    let w = world(Loading::AfterReads(1)).await;
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    let helper_canary = "CANARY_AGENT_ADD_HELPER_KEY";
    w.rt.playback_library.set_key_for_test(helper_canary);
    let mut args = ask(&w, &[11, 12, 13], worship());
    // Unknown source picks never affect the job; even their human view must redact credentials.
    args["sources"] = json!({"unused": format!("Bearer {helper_canary}")});
    let (code, made) = agent::propose(&w.app, &bearer, AGENT_ADD, args).await;
    assert_eq!(code, StatusCode::OK, "{made}");
    assert!(made["steps"][0]["summary"]
        .as_str()
        .unwrap()
        .contains("Worship"));
    // One line per song, then the song information each copy will carry (AG-19c).
    let changes = made["steps"][0]["changes"].as_array().unwrap();
    assert!(changes.len() > 3, "{changes:?}");
    assert!(changes[..3]
        .iter()
        .all(|c| !c.as_str().unwrap().contains("song information")));
    assert!(changes[3..]
        .iter()
        .all(|c| c.as_str().unwrap().contains("song information")));
    assert!(made["steps"][0]["warnings"]
        .to_string()
        .contains("45 seconds"));
    let id = agent::approve(&w.app, &cookie, &made).await;
    let human = agent::finish(&w.app, &cookie, &id).await;
    let (code, seen) = agent::tool(&w.app, &bearer, "get_proposal", json!({"id": id})).await;
    assert_eq!(code, StatusCode::OK, "{seen}");
    assert_eq!(seen["status"], "done", "{seen}");
    assert_eq!(seen["steps"][0]["result"], human["steps"][0]["result"]);
    let report = &seen["steps"][0]["result"];
    assert!(report["undo"].as_str().unwrap().contains("cannot undo"));
    assert_eq!(
        report["songs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["status"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["added", "added", "added"]
    );
    let stored = w.api.stored(&w.playlist);
    let names: Vec<_> = stored
        .iter()
        .map(|i| i["id"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "Welcome",
            "Alpha (1)",
            "Worship",
            "Delta (1)",
            "Beta (1)",
            "Message"
        ]
    );
    let (undo, _) = agent::request(
        &w.app,
        "POST",
        &format!("{}/proposals/{id}/undo", agent::ADMIN),
        Some(&cookie),
        None,
        Value::Null,
    )
    .await;
    assert_eq!(undo, StatusCode::CONFLICT);
    assert!(!json!([made, human, seen])
        .to_string()
        .contains(helper_canary));
}

#[tokio::test]
async fn agent_add_songs_refuses_a_missing_header_or_blocked_song_before_approval() {
    let w = world(Loading::Immediately).await;
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    for (args, why) in [
        (
            ask(&w, &[11], json!({"after_header":"Missing Header"})),
            "Missing Header",
        ),
        (
            json!({"playlist_id":w.playlist, "titles":["Beta", "Missing Song"], "place":"end"}),
            "Missing Song",
        ),
    ] {
        let (code, result) = agent::propose(&w.app, &bearer, AGENT_ADD, args).await;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "{result}");
        assert!(result["detail"].as_str().unwrap().contains(why), "{result}");
    }
    let (_, summary) = agent::request(
        &w.app,
        "GET",
        &format!("{}/proposals/summary", agent::ADMIN),
        Some(&cookie),
        None,
        Value::Null,
    )
    .await;
    assert_eq!(summary["pending"], 0);
    assert!(w.api.puts().is_empty() && w.host.imports().is_empty());
}

#[tokio::test]
async fn agent_add_songs_stales_on_removed_song_renamed_playlist_and_live_layer() {
    // AG-24: something live on the screen is no reason for a song that is added by writing the playlist (see the next test): the
    // live layer is only a reason for the typed import, which is refused when the request is made and stales when it runs.
    for change in ["song", "rename", "layer"] {
        let w = world(Loading::Immediately).await;
        let (cookie, _bearer) = agent::token(&w.app, &w.rt, "propose").await;
        // A request that waits holds still while the world changes (one the switch approved would already be
        // running; its Stale stop is proved in `stagepilot-agent`'s engine tests with the same executor).
        let ids: &[i64] = if change == "layer" { &[12] } else { &[11] };
        let made = agent::waiting(&w.app, &w.rt, &cookie, AGENT_ADD, ask(&w, ids, worship())).await;
        let renamed_api = Arc::new(FakeApi::new(w.host.clone(), Loading::Immediately));
        let reason = match change {
            "song" => {
                w.rt.propresenter_add_songs
                    .set_plan_for_test(Some(lib_plan(vec![lib_song(
                        12,
                        Some(2002),
                        1,
                        "Delta",
                        &["Intro", "Chorus"],
                    )])));
                "not in Playback"
            }
            "rename" => {
                let id =
                    renamed_api.add_playlist("Sunday renamed", None, w.api.stored(&w.playlist));
                assert_eq!(id, w.playlist);
                w.rt.propresenter_add_songs
                    .set_api_for_test(Some(renamed_api.clone()));
                "changed"
            }
            _ => {
                w.api.set_layers(Layers {
                    slide: true,
                    ..Layers::default()
                });
                "showing slides"
            }
        };
        let id = agent::approve(&w.app, &cookie, &made).await;
        let view = agent::finish(&w.app, &cookie, &id).await;
        assert_eq!(view["steps"][0]["status"], "stale", "{change}: {view}");
        assert!(
            view["steps"][0]["result"]["message"]
                .as_str()
                .unwrap()
                .contains(reason),
            "{change}: {view}"
        );
        assert!(
            w.api.puts().is_empty() && renamed_api.puts().is_empty() && w.host.imports().is_empty()
        );
        assert!(w.host.file("Playback", "Alpha (1).pro").is_none());
    }
}

/// AG-24 item 2: a copy that goes in by writing the playlist needs no clear screen; only a song that has to be imported through
/// ProPresenter's Search (it types a number there) does, and the refusal names that song.
#[tokio::test]
async fn agent_add_songs_may_run_with_a_background_video_live_but_a_typed_import_needs_a_clear_screen(
) {
    let w = world(Loading::Immediately).await;
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    let video = Layers {
        media: true,
        video_input: true,
        ..Layers::default()
    };
    w.api.set_layers(video);
    // Delta has no file in ProPresenter: it is typed into the Search, so it needs a clear screen. Said by name; nothing is written.
    let (code, body) = agent::propose(&w.app, &bearer, AGENT_ADD, ask(&w, &[12], worship())).await;
    assert!(code.is_client_error(), "{body}");
    let text = body.to_string();
    assert!(
        text.contains("Delta") && text.contains("must be imported through ProPresenter's Search"),
        "{text}"
    );
    assert!(w.api.puts().is_empty() && w.host.imports().is_empty());
    // Alpha has a file: its copy is written into the playlist with the video still playing.
    let (code, made) = agent::propose(&w.app, &bearer, AGENT_ADD, ask(&w, &[11], worship())).await;
    assert_eq!(code, StatusCode::OK, "{made}");
    let run = agent::approve(&w.app, &cookie, &made).await;
    let view = agent::finish(&w.app, &cookie, &run).await;
    assert_eq!(view["status"], "done", "{view}");
    assert_eq!(
        w.api.layers().await.unwrap(),
        video,
        "the video was not touched"
    );
    assert!(w.host.screen_adds().is_empty(), "no screen step was needed");
}

#[tokio::test]
async fn agent_finds_titles_with_a_read_token_but_cannot_see_or_propose_either_write_step() {
    let w = world(Loading::Immediately).await;
    let host = FakeHost::new()
        .with_file("Songs", "Alpha.pro", &song_file("Alpha", 1001, 0xA1000000))
        .with_file("Songs", "Beta.pro", &song_file("Beta", 1002, 0xB2000000))
        .with_file("Songs", "B.eta.pro", &song_file("Beta", 2222, 0xB6000000));
    w.rt.propresenter_link
        .set_local_host_for_test(Arc::new(host));
    let (_, reader) = agent::token(&w.app, &w.rt, "read").await;
    let (code, titles) = agent::tool(
        &w.app,
        &reader,
        "find_propresenter_songs",
        json!({"titles":["Beta","Alpha","Nowhere"]}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{titles}");
    assert_eq!(
        titles["titles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["state"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["several", "found", "missing"]
    );
    let (code, _) = agent::tool(
        &w.app,
        &reader,
        "find_propresenter_songs",
        json!({"titles": vec!["A"; 26]}),
    )
    .await;
    assert!(code.is_client_error());
    let (_, tools) = agent::request(
        &w.app,
        "GET",
        agent::TOOLS,
        None,
        Some(&reader),
        Value::Null,
    )
    .await;
    let (_, capabilities) = agent::tool(&w.app, &reader, "list_capabilities", json!({})).await;
    for step in [AGENT_ADD, "update_planning_center_song_lengths"] {
        assert!(!tools.to_string().contains(step) && !capabilities.to_string().contains(step));
        assert_eq!(
            agent::propose(&w.app, &reader, step, json!({})).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            agent::tool(&w.app, &reader, step, json!({})).await.0,
            StatusCode::NOT_FOUND
        );
    }
    assert!(!tools.to_string().contains("propose_setup"));
    assert!(w.api.puts().is_empty());
}

#[tokio::test]
async fn agent_get_proposal_shows_job_progress_and_the_actual_final_refusal() {
    let w = world(Loading::AfterReads(12)).await;
    w.rt.propresenter_add_songs.set_timing_for_test(Timing {
        poll: Duration::from_millis(750),
        select_after: Duration::from_secs(15),
        give_up: Duration::from_secs(25),
        ..Timing::quick()
    });
    w.api.fail_put(Some(ApiError::NotFound));
    w.host.set_os("Windows"); // on a Mac the song goes in through ProPresenter's screen instead
    let before = w.api.stored(&w.playlist);
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    let (code, made) = agent::propose(&w.app, &bearer, AGENT_ADD, ask(&w, &[11], worship())).await;
    assert_eq!(code, StatusCode::OK, "{made}");
    let id = agent::approve(&w.app, &cookie, &made).await;
    let progress = tokio::time::timeout(Duration::from_secs(9), async {
        loop {
            let (code, seen) = agent::tool(&w.app, &bearer, "get_proposal", json!({"id":id})).await;
            assert_eq!(code, StatusCode::OK, "{seen}");
            let message = seen["steps"][0]["result"]["message"]
                .as_str()
                .unwrap_or_default();
            if seen["status"] == "running" && !message.is_empty() && message != "Still running." {
                break message.to_owned();
            }
            assert!(
                matches!(seen["status"].as_str(), Some("approved" | "running")),
                "{seen}"
            );
            tokio::time::sleep(Duration::from_millis(125)).await;
        }
    })
    .await
    .expect("the proposal did not receive progress from the ProPresenter job");
    assert!(
        progress.to_lowercase().contains("read") || progress.to_lowercase().contains("load"),
        "{progress}"
    );
    let view = agent::finish(&w.app, &cookie, &id).await;
    assert_eq!(view["status"], "failed", "{view}");
    let result = &view["steps"][0]["result"];
    assert!(
        result["message"]
            .as_str()
            .unwrap()
            .contains("ProPresenter refused the new playlist (404)"),
        "{result}"
    );
    assert_eq!(result["songs"][0]["status"], "failed");
    assert_eq!(w.api.stored(&w.playlist), before);
}

/// Two identical requests at the same moment: the playlist is written once. The second is a different request by
/// then (the first's Playback copy already changed what it would do), waits behind it and is stopped as stale.
#[tokio::test]
async fn two_identical_requests_at_the_same_moment_write_the_playlist_once() {
    let w = world(Loading::AfterReads(1)).await;
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    let (a, b) = tokio::join!(
        agent::propose(&w.app, &bearer, AGENT_ADD, ask(&w, &[11], worship())),
        agent::propose(&w.app, &bearer, AGENT_ADD, ask(&w, &[11], worship())),
    );
    assert_eq!(
        (a.0, b.0),
        (StatusCode::OK, StatusCode::OK),
        "{} {}",
        a.1,
        b.1
    );
    let ids = [
        a.1["proposal_id"].as_str().unwrap(),
        b.1["proposal_id"].as_str().unwrap(),
    ];
    let mut ended = Vec::new();
    for id in ids {
        ended.push(
            agent::finish(&w.app, &cookie, id).await["status"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    ended.sort();
    // The invariant is that the playlist is written once. Both requests are approved the moment they are made now, and the
    // executor runs them one after the other: whether the second one is stopped as stale or finds nothing left to do
    // depends on how fast the first finishes, so only the playlist itself is pinned exactly.
    let added = w
        .api
        .stored(&w.playlist)
        .iter()
        .filter(|i| i["id"]["name"].as_str() == Some("Alpha (1)"))
        .count();
    assert_eq!(added, 1, "the song was added once; ended {ended:?}");
    assert!(
        ended.iter().any(|s| s == "done"),
        "at least one request ran: {ended:?}"
    );
    assert!(
        ended
            .iter()
            .all(|s| s == "done" || s == "stale" || s == "failed"),
        "{ended:?}"
    );
}

/// A saved add-songs routine adds that week's songs at once, and only while BOTH switches are on: its check still
/// carries the same standing notices (and no others).
#[tokio::test]
async fn a_saved_add_songs_routine_adds_that_weeks_songs_at_once_only_while_both_switches_are_on() {
    let w = world(Loading::AfterReads(1)).await;
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    load_service(&w);
    // Six more songs ProPresenter can import: one for the approved run and one for each run after it.
    let mut songs = vec![
        lib_song(11, Some(1001), 1, "Alpha", &["Intro", "Verse 1", "Chorus"]),
        lib_song(12, Some(2002), 2, "Delta", &["Intro", "Chorus"]),
    ];
    for n in 0..5u64 {
        w.host.set_import_song(
            2100 + n,
            &song_file(&format!("Week {n}"), 2100 + n, 0xC0000000 + n as u32),
        );
        songs.push(lib_song(
            21 + n as i64,
            Some(2100 + n),
            3 + n as u32,
            &format!("Week {n}"),
            &["Intro", "Chorus"],
        ));
    }
    w.rt.propresenter_add_songs
        .set_plan_for_test(Some(lib_plan(songs)));
    let admin = |method: &'static str, path: String, body: Value| {
        let (app, cookie) = (w.app.clone(), cookie.clone());
        async move { agent::request(&app, method, &path, Some(&cookie), None, body).await }
    };
    // One run (it runs at once: the switch is on), then the person saves it as a routine where the AI picks the songs.
    let (code, made) = agent::propose(&w.app, &bearer, AGENT_ADD, ask(&w, &[21], worship())).await;
    assert_eq!(code, StatusCode::OK, "{made}");
    let id = agent::approve(&w.app, &cookie, &made).await;
    assert_eq!(agent::finish(&w.app, &cookie, &id).await["status"], "done");
    let (code, routine) = admin(
        "POST",
        format!("{}/routines", agent::ADMIN),
        json!({"proposal_id": id, "name": "Sunday songs", "variable": ["songs"]}),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{routine}");
    let rid = routine["id"].as_str().unwrap().to_string();
    assert!(routine["steps"][0]
        .as_str()
        .unwrap()
        .contains("after \"Worship\""));
    let run = |n: i64| {
        let (app, bearer, rid) = (w.app.clone(), bearer.clone(), rid.clone());
        async move {
            agent::tool(
                &app,
                &bearer,
                "run_routine",
                json!({"routine_id": rid, "values": {"setlist_song_ids": [n]}}),
            )
            .await
        }
    };
    let puts_before = w.api.puts().len();
    // Allow agentic routines off: a plain answer that names it, and nothing is added.
    let (code, _) = admin(
        "PUT",
        format!("{}/routines/global", agent::ADMIN),
        json!({"enabled": false}),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let (code, answer) = run(22).await;
    assert_eq!(code, StatusCode::OK, "{answer}");
    assert_eq!(
        (
            answer["started"].clone(),
            answer["agentic_routines"].clone()
        ),
        (json!(false), json!("off"))
    );
    assert!(answer["message"]
        .as_str()
        .unwrap()
        .contains("Allow agentic routines"));
    // Allow MCP actions off (routines on): the plain answer names that one.
    admin(
        "PUT",
        format!("{}/routines/global", agent::ADMIN),
        json!({"enabled": true}),
    )
    .await;
    agent::allow(&w.app, &cookie, false).await;
    let (code, answer) = run(22).await;
    assert_eq!(code, StatusCode::OK, "{answer}");
    assert_eq!(
        (answer["started"].clone(), answer["mcp_actions"].clone()),
        (json!(false), json!("off"))
    );
    assert_eq!(
        w.api.puts().len(),
        puts_before,
        "nothing was added while a switch was off"
    );
    assert_eq!(
        admin("GET", format!("{}/proposals", agent::ADMIN), Value::Null)
            .await
            .1
            .as_array()
            .unwrap()
            .len(),
        1,
        "and no request was made"
    );
    agent::allow(&w.app, &cookie, true).await;
    // Both on: the next week's songs are added without anyone approving.
    let (code, made) = run(25).await;
    assert_eq!(code, StatusCode::OK, "{made}");
    assert_eq!(made["ran_automatically"], true, "{made}");
    let id = made["proposal_id"].as_str().unwrap();
    let view = agent::finish(&w.app, &cookie, id).await;
    assert_eq!(view["status"], "done", "{view}");
    let approved = view["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "approved")
        .unwrap();
    assert_eq!(
        approved["detail"],
        "Approved automatically because Allow MCP actions was on."
    );
    let names: Vec<String> = w
        .api
        .stored(&w.playlist)
        .iter()
        .map(|i| i["id"]["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.iter().any(|n| n.starts_with("Week 4")), "{names:?}");
    // The journal counts it as approved as shown (decision: auto).
    assert!(w.rt.agent_journal_auto_for_test() > 0);
    // Only the notices every add-songs check carries were on it: nothing else was waved through.
    let warnings = view["steps"][0]["preview"]["warnings"].as_array().unwrap();
    assert!(
        warnings.iter().all(|t| {
            let t = t.as_str().unwrap();
            t.contains("cannot undo") || t.contains("45 seconds")
        }),
        "{warnings:?}"
    );
}

// ---- AG-17: an AI reads the Songs library's file names and one playlist's items ----------------------------------------

#[tokio::test]
async fn an_ai_reads_the_songs_library_names_and_a_playlists_items_and_changes_nothing() {
    let w = world(Loading::Immediately).await;
    let (_, reader) = agent::token(&w.app, &w.rt, "read").await;
    let (code, library) = agent::tool(
        &w.app,
        &reader,
        "list_propresenter_library_songs",
        json!({}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{library}");
    assert_eq!(library["available"], true, "{library}");
    let files: Vec<&str> = library["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    assert_eq!(
        files,
        [
            "Songs / Alpha.pro",
            "Songs / Beta.pro",
            "Songs / Echo (Live).pro",
            "Songs / Echo (Studio).pro"
        ],
        "names only, sorted"
    );
    assert_eq!(library["more_not_shown"], 0);
    // Narrowed, case-insensitively; and a page can start later.
    let (_, echo) = agent::tool(
        &w.app,
        &reader,
        "list_propresenter_library_songs",
        json!({"contains": "ECHO"}),
    )
    .await;
    assert_eq!(echo["matching"], 2, "{echo}");
    let (_, later) = agent::tool(
        &w.app,
        &reader,
        "list_propresenter_library_songs",
        json!({"offset": 3}),
    )
    .await;
    assert_eq!(
        later["files"],
        json!(["Songs / Echo (Studio).pro"]),
        "{later}"
    );
    // The playlist's items, in order, with only a kind and a name.
    let (code, items) = agent::tool(
        &w.app,
        &reader,
        "get_propresenter_playlist_items",
        json!({"playlist_id": w.playlist}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{items}");
    let rows: Vec<(String, String)> = items["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["kind"].as_str().unwrap().into(),
                i["name"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("header", "Welcome"),
            ("song", "Alpha"),
            ("header", "Worship"),
            ("header", "Message")
        ]
        .map(|(k, n)| (k.to_string(), n.to_string()))
    );
    assert!(
        !items.to_string().contains("uuid"),
        "no ProPresenter ids beyond the playlist's own: {items}"
    );
    // Nothing was written anywhere.
    assert!(w.api.puts().is_empty());
    // A playlist ProPresenter does not list, and bad input, are refused with a reason.
    for args in [
        json!({"playlist_id": "made-up-id"}),
        json!({}),
        json!({"playlist_id": ""}),
        json!({"playlist_id": w.playlist, "x": 1}),
    ] {
        let (code, body) = agent::tool(
            &w.app,
            &reader,
            "get_propresenter_playlist_items",
            args.clone(),
        )
        .await;
        assert!(code.is_client_error(), "{args}: {body}");
    }
    let (code, _) = agent::tool(
        &w.app,
        &reader,
        "list_propresenter_library_songs",
        json!({"offset": -1}),
    )
    .await;
    assert!(code.is_client_error());
    // Both are reads: they are on the read scope and are not steps.
    let (_, caps) = agent::tool(&w.app, &reader, "list_capabilities", json!({})).await;
    assert!(
        caps.to_string().contains("list_propresenter_library_songs"),
        "{caps}"
    );
}

#[tokio::test]
async fn the_library_list_and_the_playlist_items_are_capped_and_say_how_many_more_are_not_shown() {
    let w = world(Loading::Immediately).await;
    let mut host = FakeHost::new();
    for n in 0..130 {
        host = host.with_file(
            "Songs",
            &format!("Song {n:03}.pro"),
            &song_file("Alpha", 1001, 0xA1000000),
        );
    }
    w.rt.propresenter_link
        .set_local_host_for_test(Arc::new(host));
    let long = w.api.add_playlist(
        "Long",
        None,
        (0..160)
            .map(|n| FakeApi::header_item(&format!("H{n}"), 0.1))
            .collect(),
    );
    let (_, reader) = agent::token(&w.app, &w.rt, "read").await;
    let (_, library) = agent::tool(
        &w.app,
        &reader,
        "list_propresenter_library_songs",
        json!({}),
    )
    .await;
    assert_eq!(library["files"].as_array().unwrap().len(), 100, "{library}");
    assert_eq!(library["more_not_shown"], 30, "{library}");
    assert_eq!(library["truncated"], true);
    let (_, items) = agent::tool(
        &w.app,
        &reader,
        "get_propresenter_playlist_items",
        json!({"playlist_id": long}),
    )
    .await;
    assert_eq!(items["items"].as_array().unwrap().len(), 150, "{items}");
    assert_eq!(items["more_not_shown"], 10, "{items}");
    assert_eq!(items["item_count"], 160);
}

// ---- AG 2.49: loading a whole service: the preview read tool, custom arrangements, arranging the playlist ------------------

const ARRANGE: &str = "arrange_propresenter_playlist";
const RESTORE_LIST: &str = "restore_propresenter_playlist";

/// A playlist of Welcome, Alpha, Beta, Worship, Echo (Live), Alpha (the same file twice).
fn lineup(w: &World) -> String {
    let uuid = |file: &str| entry_uuid("Songs", file);
    w.api.add_playlist(
        "Lineup",
        None,
        vec![
            FakeApi::header_item("Welcome", 0.1),
            FakeApi::presentation_item(&uuid("Alpha.pro"), "Alpha", "Full", 10.0),
            FakeApi::presentation_item(&uuid("Beta.pro"), "Beta", "Full", 20.0),
            FakeApi::header_item("Worship", 0.2),
            FakeApi::presentation_item(&uuid("Echo (Live).pro"), "Echo (Live)", "Full", 30.0),
            FakeApi::presentation_item(&uuid("Alpha.pro"), "Alpha", "Full", 40.0),
        ],
    )
}

fn names(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .map(|i| i["id"]["name"].as_str().unwrap_or_default().to_string())
        .collect()
}

fn library_files(w: &World) -> Vec<(String, Vec<u8>)> {
    let mut all = w.host.files_of("Songs");
    all.extend(w.host.files_of("Playback"));
    all
}

fn nothing_shown_or_deleted(w: &World) {
    assert!(w.api.triggers().is_empty(), "{:?}", w.api.triggers());
    let calls = w.host.calls().join(" ");
    assert!(
        !calls.contains("delete")
            && !calls.contains("create_file")
            && !calls.contains("search_import"),
        "{calls}"
    );
}

#[tokio::test]
async fn arrange_moves_and_removes_entries_only_keeps_the_old_list_and_restore_puts_it_back() {
    let w = world(Loading::Immediately).await;
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    let id = lineup(&w);
    let files = library_files(&w);
    let expected = json!([
        "Welcome",
        "Alpha",
        "Beta",
        "Worship",
        "Echo (Live)",
        "Alpha"
    ]);
    // The two Alphas are named by position; the others by name. Beta goes first, Echo is taken out.
    let args = json!({
        "playlist_id": id, "expected": expected,
        "remove": ["Echo (Live)"],
        "order": ["Welcome", "Beta", 2, "Worship", 6],
    });
    let (code, made) = agent::propose(&w.app, &bearer, ARRANGE, args).await;
    assert_eq!(code, StatusCode::OK, "{made}");
    let run = agent::approve(&w.app, &cookie, &made).await;
    let view = agent::finish(&w.app, &cookie, &run).await;
    assert_eq!(view["status"], "done", "{view}");
    let result = &view["steps"][0]["result"];
    assert_eq!(
        names(&w.api.stored(&id)),
        ["Welcome", "Beta", "Alpha", "Worship", "Alpha"]
    );
    assert_eq!(
        result["previous_items"],
        json!([
            "Welcome",
            "Alpha",
            "Beta",
            "Worship",
            "Echo (Live)",
            "Alpha"
        ]),
        "the previous list is in the outcome: {result}"
    );
    assert_eq!(result["removed"], json!(["Echo (Live)"]));
    assert_eq!(result["restore"]["restore_with"], RESTORE_LIST);
    assert_eq!(result["restore"]["proposal_id"], run.as_str());
    // Only the playlist's entries changed: no library file, no trigger, nothing shown, nothing deleted or made.
    assert_eq!(library_files(&w), files, "no library file changed");
    nothing_shown_or_deleted(&w);
    assert_eq!(w.api.puts().len(), 1, "one write of the entries");
    // The read tool shows the new order.
    let (_, items) = agent::tool(
        &w.app,
        &bearer,
        "get_propresenter_playlist_items",
        json!({"playlist_id": id}),
    )
    .await;
    assert_eq!(items["items"][1]["name"], "Beta", "{items}");
    // A person changes the playlist: the restore leaves it alone and says so.
    let (code, restore) =
        agent::propose(&w.app, &bearer, RESTORE_LIST, json!({"proposal_id": run})).await;
    assert_eq!(code, StatusCode::OK, "{restore}");
    let back = agent::approve(&w.app, &cookie, &restore).await;
    let done = agent::finish(&w.app, &cookie, &back).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(
        names(&w.api.stored(&id)),
        [
            "Welcome",
            "Alpha",
            "Beta",
            "Worship",
            "Echo (Live)",
            "Alpha"
        ],
        "the earlier list is back"
    );
    assert_eq!(
        library_files(&w),
        files,
        "restore changes no library file either"
    );
    nothing_shown_or_deleted(&w);
    // Asked again, the list already is the earlier one: nothing more is written.
    let writes = w.api.puts().len();
    let (code, again) =
        agent::propose(&w.app, &bearer, RESTORE_LIST, json!({"proposal_id": run})).await;
    assert_eq!(code, StatusCode::OK, "{again}");
    let again_id = agent::approve(&w.app, &cookie, &again).await;
    assert_eq!(
        agent::finish(&w.app, &cookie, &again_id).await["status"],
        "done"
    );
    assert_eq!(w.api.puts().len(), writes, "no second write");
    // A request that is not an arrange request has nothing to restore.
    let (code, refused) = agent::propose(
        &w.app,
        &bearer,
        RESTORE_LIST,
        json!({"proposal_id": "a".repeat(32)}),
    )
    .await;
    assert!(code.is_client_error(), "{refused}");
}

#[tokio::test]
async fn restore_leaves_a_playlist_a_person_changed_since_alone() {
    let w = world(Loading::Immediately).await;
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    let id = lineup(&w);
    let (_, made) = agent::propose(
        &w.app,
        &bearer,
        ARRANGE,
        json!({"playlist_id": id, "expected": ["Welcome", "Alpha", "Beta", "Worship", "Echo (Live)", "Alpha"], "remove": ["Beta"]}),
    )
    .await;
    let run = agent::approve(&w.app, &cookie, &made).await;
    assert_eq!(agent::finish(&w.app, &cookie, &run).await["status"], "done");
    // A person adds Beta (1)... here: puts another entry at the end by hand.
    assert!(w.api.add_by_hand(&id, "Songs", "Beta"));
    let writes = w.api.puts().len();
    let (code, refused) =
        agent::propose(&w.app, &bearer, RESTORE_LIST, json!({"proposal_id": run})).await;
    assert!(code.is_client_error(), "{refused}");
    assert!(refused.to_string().contains("changed since"), "{refused}");
    assert_eq!(w.api.puts().len(), writes);
}

// ---- AG-24: the playlist keeps every entry's arrangement, also when ProPresenter's own write would reset it -----------------------

/// Songs files that select no arrangement (a person chose `Full` in the playlist) and a Playback copy ProPresenter's write refuses.
fn bare_song(title: &str, id: u64) -> Vec<u8> {
    SyntheticSong::new(title)
        .id(id)
        .seed(7)
        .group("Intro", &["i"])
        .group("Chorus", &["c"])
        .arrangement("Full", &[0, 1, 1])
        .arrangement("Playback", &[0, 1])
        .build()
}

fn playback_copy(title: &str, id: u64) -> Vec<u8> {
    SyntheticSong::new(title)
        .id(id)
        .seed(9)
        .group("Intro", &["i"])
        .group("Chorus", &["c"])
        .arrangement("Full", &[0, 1, 1])
        .arrangement("Playback", &[0, 1])
        .selected(1)
        .build()
}

fn arrangements(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .map(|i| {
            i["presentation_info"]["arrangement_name"]
                .as_str()
                .unwrap_or("-")
                .to_string()
        })
        .collect()
}

/// `Lineup`: Welcome (header), Alpha [Full], Beta [Full], Worship (header), Echo (1) [Playback]. ProPresenter 19.0.1 behaves as measured:
/// a playlist write resets `Full` (the Songs files select none) and is refused for the Playback copy `Echo (1)`. A background video is live
/// and nobody has used the computer for an hour.
async fn screen_world() -> (World, Arc<FakeHost>, Arc<FakeApi>, String) {
    let w = world(Loading::Immediately).await;
    let host = Arc::new(
        FakeHost::new()
            .with_library("Playback")
            .with_file("Songs", "Alpha.pro", &bare_song("Alpha", 1001))
            .with_file("Songs", "Beta.pro", &bare_song("Beta", 1002))
            .with_file("Playback", "Echo (1).pro", &playback_copy("Echo", 3030)),
    );
    w.rt.propresenter_link.set_local_host_for_test(host.clone());
    let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
    api.keep_chosen_arrangements(true);
    api.wire_screen();
    api.refuse_put_for("Playback", "Echo (1)");
    w.rt.propresenter_add_songs
        .set_api_for_test(Some(api.clone()));
    let item = |library: &str, name: &str, arrangement: &str| {
        FakeApi::presentation_item(
            &entry_uuid(library, &format!("{name}.pro")),
            name,
            arrangement,
            10.0,
        )
    };
    let id = api.add_playlist(
        "Lineup",
        None,
        vec![
            FakeApi::header_item("Welcome", 0.1),
            item("Songs", "Alpha", "Full"),
            item("Songs", "Beta", "Full"),
            FakeApi::header_item("Worship", 0.2),
            item("Playback", "Echo (1)", "Playback"),
        ],
    );
    api.set_layers(Layers {
        media: true,
        video_input: true,
        ..Layers::default()
    });
    (w, host, api, id)
}

const SCREEN_NOW: [&str; 5] = ["Welcome", "Alpha", "Beta", "Worship", "Echo (1)"];

/// The rig, 2026-12-25 (2.48.3-rc.2): an entry that is already there makes ProPresenter refuse every write, and ProPresenter answers
/// 403 for the new song. The song goes in on the screen, in its section, with a video live, and every arrangement stays.
#[tokio::test]
async fn an_ai_adds_a_song_to_a_playlist_propresenter_refuses_to_write() {
    let (w, host, api, _) = screen_world().await;
    let item = |library: &str, name: &str, arrangement: &str| {
        let uuid = entry_uuid(library, &format!("{name}.pro"));
        FakeApi::presentation_item(&uuid, name, arrangement, 10.0)
    };
    let list = vec![
        FakeApi::header_item("Worship", 0.2),
        item("Songs", "Alpha", "Full"),
        FakeApi::header_item("Sermon", 0.1),
        item("Playback", "Echo (1)", "Playback"),
    ];
    let id = api.add_playlist("Evening", None, list);
    api.forbid_presentation("Playback", "Beta (1)");
    let video = api.layers().await.unwrap();
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    let (code, made) = agent::propose(
        &w.app,
        &bearer,
        AGENT_ADD,
        json!({"playlist_id": id, "titles": ["Beta"], "after_header": "Worship"}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{made}");
    let run = agent::approve(&w.app, &cookie, &made).await;
    let view = agent::finish(&w.app, &cookie, &run).await;
    assert_eq!(view["status"], "done", "{view}");
    assert!(
        !view
            .to_string()
            .contains("not authorised by MultiTracks yet"),
        "{view}"
    );
    let now: Vec<(String, String)> = api
        .stored(&id)
        .iter()
        .map(|i| {
            let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
            (
                text(&i["id"]["name"]),
                text(&i["presentation_info"]["arrangement_name"]),
            )
        })
        .collect();
    let want = [
        ("Worship", ""),
        ("Alpha", "Full"),
        ("Beta (1)", "Playback"),
        ("Sermon", ""),
        ("Echo (1)", "Playback"),
    ];
    assert_eq!(now, want.map(|(a, b)| (a.to_string(), b.to_string())));
    assert!(api.puts().is_empty());
    assert_eq!(host.screen_adds().len(), 1);
    assert_eq!(api.layers().await.unwrap(), video);
}

/// FAILS on v2.48.2: the old arrange wrote the whole list (which turned every `Full` into a blank arrangement), refused the playlist
/// because of the Playback copy, and told a person to open the library once.
#[tokio::test]
async fn arrange_keeps_every_arrangement_and_works_with_a_playback_copy_the_write_refuses() {
    let (w, host, api, id) = screen_world().await;
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    let video = api.layers().await.unwrap();
    // Beta first, Echo (1) taken out of the section and put right after Welcome.
    let (code, made) = agent::propose(
        &w.app,
        &bearer,
        ARRANGE,
        json!({"playlist_id": id, "expected": SCREEN_NOW, "order": ["Welcome", "Echo (1)", "Beta", "Alpha", "Worship"]}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{made}");
    let preview = made.to_string();
    assert!(
        preview.contains("on ProPresenter's own screen") && preview.contains("no key"),
        "the preview says how it is made: {preview}"
    );
    let run = agent::approve(&w.app, &cookie, &made).await;
    let view = agent::finish(&w.app, &cookie, &run).await;
    assert_eq!(view["status"], "done", "{view}");
    assert_eq!(view["steps"][0]["result"]["made_by"], "screen", "{view}");
    let stored = api.stored(&id);
    assert_eq!(
        names(&stored),
        ["Welcome", "Echo (1)", "Beta", "Alpha", "Worship"]
    );
    assert_eq!(
        arrangements(&stored),
        ["-", "Playback", "Full", "Full", "-"]
    );
    assert!(
        api.puts().is_empty(),
        "nothing was written with the playlist write"
    );
    assert!(!host.row_steps().is_empty());
    // The video was live all the time, and no key was needed or allowed.
    assert_eq!(api.layers().await.unwrap(), video);
    assert!(host.title_adds().is_empty());
    nothing_shown_or_deleted(&w);
}

#[tokio::test]
async fn remove_and_restore_put_a_playback_copy_back_with_its_place_and_arrangement() {
    let (w, host, api, id) = screen_world().await;
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    let video = api.layers().await.unwrap();
    let (code, made) = agent::propose(
        &w.app,
        &bearer,
        ARRANGE,
        json!({"playlist_id": id, "expected": SCREEN_NOW, "remove": ["Echo (1)", "Beta"]}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{made}");
    let run = agent::approve(&w.app, &cookie, &made).await;
    let view = agent::finish(&w.app, &cookie, &run).await;
    assert_eq!(view["status"], "done", "{view}");
    assert_eq!(names(&api.stored(&id)), ["Welcome", "Alpha", "Worship"]);
    assert_eq!(arrangements(&api.stored(&id))[1], "Full");
    let before = names(&api.stored(&id));
    assert_eq!(before.len(), 3);
    // Restore: Beta and Echo (1) are added again (Add to by title, no key: a video is live), moved to their places, arranged.
    let (code, restore) =
        agent::propose(&w.app, &bearer, RESTORE_LIST, json!({"proposal_id": run})).await;
    assert_eq!(code, StatusCode::OK, "{restore}");
    let back = agent::approve(&w.app, &cookie, &restore).await;
    let done = agent::finish(&w.app, &cookie, &back).await;
    assert_eq!(done["status"], "done", "{done}");
    let stored = api.stored(&id);
    assert_eq!(names(&stored), SCREEN_NOW);
    assert_eq!(
        arrangements(&stored),
        ["-", "Full", "Full", "-", "Playback"]
    );
    assert!(api.puts().is_empty());
    assert!(!host.title_adds().is_empty());
    assert!(
        host.title_adds().iter().all(|(_, keys)| !keys),
        "no arrow key with a video live"
    );
    assert_eq!(api.layers().await.unwrap(), video);
}

/// FAILS on v2.48.2 (the write turned every `Full` blank): the write is used only when it provably loses nothing.
#[tokio::test]
async fn a_write_that_keeps_every_arrangement_is_still_used_and_one_that_would_reset_one_is_not() {
    let w = world(Loading::Immediately).await;
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    let id = lineup(&w);
    // The Songs files of this world select `Full`: the write keeps it, so the write is used.
    let (code, made) = agent::propose(
        &w.app,
        &bearer,
        ARRANGE,
        json!({"playlist_id": id, "expected": ["Welcome", "Alpha", "Beta", "Worship", "Echo (Live)", "Alpha"], "order": ["Welcome", "Beta", 2, "Worship", "Echo (Live)", 6]}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{made}");
    let run = agent::approve(&w.app, &cookie, &made).await;
    let view = agent::finish(&w.app, &cookie, &run).await;
    assert_eq!(
        view["steps"][0]["result"]["made_by"], "playlist_write",
        "{view}"
    );
    assert_eq!(w.api.puts().len(), 1);
    // The arrangements read back are the ones before.
    assert_eq!(
        arrangements(&w.api.stored(&id)),
        ["-", "Full", "Full", "-", "Full", "Full"]
    );
}

/// The failure says that the restore can put the earlier list back, so the restore must accept that playlist, which is neither the
/// earlier list nor the one that was written. An entry somebody added since is never written over.
#[tokio::test]
async fn a_write_that_reads_back_differently_can_be_restored_but_never_over_a_new_entry() {
    let w = world(Loading::Immediately).await;
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    let id = lineup(&w);
    w.api.corrupt_reads(Some(Arc::new(|items: &mut Vec<Value>| {
        items[1]["presentation_info"]["arrangement_name"] = json!("");
    })));
    let (code, made) = agent::propose(
        &w.app,
        &bearer,
        ARRANGE,
        json!({"playlist_id": id, "expected": ["Welcome", "Alpha", "Beta", "Worship", "Echo (Live)", "Alpha"], "order": ["Welcome", "Beta", 2, "Worship", "Echo (Live)", 6]}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{made}");
    let run = agent::approve(&w.app, &cookie, &made).await;
    let view = agent::finish(&w.app, &cookie, &run).await;
    assert_eq!(view["status"], "failed", "{view}");
    assert!(view.to_string().contains(&run), "names the request: {view}");
    let (code, restore) =
        agent::propose(&w.app, &bearer, RESTORE_LIST, json!({"proposal_id": run})).await;
    assert_eq!(code, StatusCode::OK, "{restore}");
    let back = agent::approve(&w.app, &cookie, &restore).await;
    agent::finish(&w.app, &cookie, &back).await;
    let written = w.api.puts().len();
    // Somebody added an entry since.
    w.api.corrupt_reads(Some(Arc::new(|items: &mut Vec<Value>| {
        items.push(FakeApi::header_item("Added by hand", 0.9));
    })));
    let (code, refused) =
        agent::propose(&w.app, &bearer, RESTORE_LIST, json!({"proposal_id": run})).await;
    assert!(code.is_client_error(), "{refused}");
    assert!(refused.to_string().contains("Added by hand"), "{refused}");
    assert_eq!(w.api.puts().len(), written, "nothing more was written");
}

#[tokio::test]
async fn a_screen_arrange_is_refused_before_anything_changes_when_the_screen_cannot_be_used() {
    let (w, host, api, id) = screen_world().await;
    let (_, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    let args = json!({"playlist_id": id, "expected": SCREEN_NOW, "order": ["Welcome", "Beta", "Alpha", "Worship", "Echo (1)"]});
    let refused = |args: Value, needle: &'static str| {
        let (app, bearer) = (w.app.clone(), bearer.clone());
        async move {
            let (code, body) = agent::propose(&app, &bearer, ARRANGE, args).await;
            assert!(code.is_client_error(), "{body}");
            assert!(
                body.to_string().contains(needle),
                "wanted {needle:?}: {body}"
            );
        }
    };
    // Something is live and somebody used the computer 10 seconds ago.
    host.set_idle(Some(10));
    refused(args.clone(), "10 seconds ago").await;
    // The time cannot be told: counts as in use.
    host.set_idle(None);
    refused(
        args.clone(),
        "cannot tell whether someone is using this computer",
    )
    .await;
    host.set_idle(Some(3600));
    // The pointer cannot be read.
    host.set_pointer(vec![None]);
    refused(args.clone(), "cannot read where the mouse pointer is").await;
    host.set_pointer(vec![Some((5, 5))]);
    // The screen is locked.
    host.set_locked(Some(true));
    refused(args.clone(), "locked").await;
    host.set_locked(Some(false));
    // StagePilot is not allowed to control ProPresenter.
    host.set_import(
        false,
        Some("Allow StagePilot in System Settings > Privacy & Security > Accessibility."),
    );
    refused(args.clone(), "Accessibility").await;
    host.set_import(true, None);
    // A header cannot be taken out on screen, and the write would reset the arrangements: said, nothing changed.
    refused(
        json!({"playlist_id": id, "expected": SCREEN_NOW, "remove": ["Welcome"]}),
        "header",
    )
    .await;
    // Everything above changed nothing.
    assert!(host.row_steps().is_empty());
    assert!(api.puts().is_empty());
    assert_eq!(names(&api.stored(&id)), SCREEN_NOW);
    // And with the screen clear, the idle time is no reason (the arrow keys are never needed here).
    host.set_idle(Some(0));
    api.set_layers(Layers::default());
    let (code, made) = agent::propose(&w.app, &bearer, ARRANGE, args).await;
    assert_eq!(code, StatusCode::OK, "{made}");
}

#[tokio::test]
async fn a_layer_that_changes_while_a_screen_arrange_runs_stops_it_and_restore_goes_on_from_there()
{
    let (w, host, api, id) = screen_world().await;
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    // A slide goes live after the first step.
    api.change_after_screen_steps(
        Some(Layers {
            media: true,
            slide: true,
            video_input: true,
            ..Layers::default()
        }),
        None,
    );
    let (code, made) = agent::propose(
        &w.app,
        &bearer,
        ARRANGE,
        json!({"playlist_id": id, "expected": SCREEN_NOW, "order": ["Welcome", "Echo (1)", "Beta", "Alpha", "Worship"]}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{made}");
    let run = agent::approve(&w.app, &cookie, &made).await;
    let view = agent::finish(&w.app, &cookie, &run).await;
    assert_eq!(view["status"], "failed", "{view}");
    let text = view.to_string();
    assert!(
        text.contains("cleared nothing") && text.contains("restore_propresenter_playlist"),
        "{text}"
    );
    assert_eq!(host.row_steps().len(), 1, "no step after the change");
    let layers = api.layers().await.unwrap();
    assert!(layers.slide && layers.media, "nothing was cleared");
    // The playlist is half way; the entries are all still there with their arrangements, and the restore puts the earlier list back.
    assert_eq!(api.stored(&id).len(), 5);
    api.change_after_screen_steps(None, None);
    // Somebody put a slide up a moment ago: not before the computer was left alone for a minute.
    let ask = json!({"proposal_id": run});
    let (code, early) = agent::propose(&w.app, &bearer, RESTORE_LIST, ask.clone()).await;
    assert!(code.is_client_error(), "{early}");
    assert!(
        early.to_string().contains("someone used this computer"),
        "{early}"
    );
    assert_eq!(host.row_steps().len(), 1, "nothing was touched");
    host.set_idle(Some(3600));
    let (code, restore) = agent::propose(&w.app, &bearer, RESTORE_LIST, ask).await;
    assert_eq!(code, StatusCode::OK, "{restore}");
    let back = agent::approve(&w.app, &cookie, &restore).await;
    assert_eq!(
        agent::finish(&w.app, &cookie, &back).await["status"],
        "done"
    );
    let stored = api.stored(&id);
    assert_eq!(names(&stored), SCREEN_NOW);
    assert_eq!(
        arrangements(&stored),
        ["-", "Full", "Full", "-", "Playback"]
    );
}

#[tokio::test]
async fn arrange_refuses_what_it_cannot_do_honestly_and_changes_nothing() {
    let w = world(Loading::Immediately).await;
    let (_, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    let id = lineup(&w);
    let now = json!([
        "Welcome",
        "Alpha",
        "Beta",
        "Worship",
        "Echo (Live)",
        "Alpha"
    ]);
    let files = library_files(&w);
    let before = names(&w.api.stored(&id));
    let refused = |args: Value, needle: &'static str| {
        let (app, bearer) = (w.app.clone(), bearer.clone());
        async move {
            let (code, body) = agent::propose(&app, &bearer, ARRANGE, args).await;
            assert!(code.is_client_error(), "{body}");
            assert!(
                body.to_string().contains(needle),
                "wanted {needle:?}: {body}"
            );
        }
    };
    // The playlist is not what the AI read.
    refused(
        json!({"playlist_id": id, "expected": ["Welcome", "Alpha", "Beta"], "remove": ["Beta"]}),
        "does not read as expected",
    )
    .await;
    // A name that is on two entries needs a position.
    refused(
        json!({"playlist_id": id, "expected": now, "remove": ["Alpha"]}),
        "names 2 entries",
    )
    .await;
    // An order that leaves an entry out says which.
    refused(
        json!({"playlist_id": id, "expected": now, "order": ["Welcome", "Beta", 2, "Worship", 6]}),
        "Echo (Live)",
    )
    .await;
    // An entry named in both lists, a name that is not there, a position past the end, the same entry twice.
    refused(
        json!({"playlist_id": id, "expected": now, "remove": ["Beta"], "order": ["Welcome", 2, "Beta", "Worship", "Echo (Live)", 6]}),
        "which remove takes out",
    )
    .await;
    refused(
        json!({"playlist_id": id, "expected": now, "remove": ["Nothing here"]}),
        "no entry is named",
    )
    .await;
    refused(
        json!({"playlist_id": id, "expected": now, "remove": [9]}),
        "not in the playlist",
    )
    .await;
    refused(
        json!({"playlist_id": id, "expected": now, "remove": ["Beta", 3]}),
        "listed twice",
    )
    .await;
    // Every entry removed, or nothing asked, or a made-up playlist, or a field it does not have.
    refused(
        json!({"playlist_id": id, "expected": now, "remove": [1, 2, 3, 4, 5, 6]}),
        "empty",
    )
    .await;
    refused(json!({"playlist_id": id, "expected": now}), "Give order").await;
    refused(
        json!({"playlist_id": "made-up-id", "expected": now, "remove": [1]}),
        "no playlist with that id",
    )
    .await;
    refused(
        json!({"playlist_id": id, "expected": now, "remove": [1], "delete_files": true}),
        "not accepted",
    )
    .await;
    // Behind an add step of the same request the names are not known yet.
    let (code, body) = agent::tool(
        &w.app,
        &bearer,
        "propose_setup",
        json!({"title": "Load", "reason": "Load the service", "steps": [
            {"tool": AGENT_ADD, "why": "Add", "args": ask(&w, &[11], json!({"place": "end"}))},
            {"tool": ARRANGE, "why": "Order", "args": {"playlist_id": w.playlist, "expected": ["Welcome"], "remove": [1]}},
        ]}),
    )
    .await;
    assert!(
        code.is_client_error() && body.to_string().contains("new request"),
        "{body}"
    );
    assert_eq!(names(&w.api.stored(&id)), before);
    assert!(w.api.puts().is_empty(), "nothing was written");
    assert_eq!(library_files(&w), files);
    // A read token cannot propose either step.
    let (_, reader) = agent::token(&w.app, &w.rt, "read").await;
    for step in [ARRANGE, RESTORE_LIST] {
        let (code, _) = agent::propose(&w.app, &reader, step, json!({})).await;
        assert!(code.is_client_error(), "{step}");
    }
}

#[tokio::test]
async fn arrange_moves_an_entry_propresenter_has_not_opened_on_the_screen_and_gives_no_open_the_library_advice(
) {
    let w = world(Loading::Immediately).await;
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    let id = lineup(&w);
    w.api.wire_screen();
    // ProPresenter lists Beta but has not opened it: it answers 404 to any playlist that holds it (AG-24: the GET does not say so).
    w.api.unopen("Songs", "Beta");
    let files = library_files(&w);
    let (code, made) = agent::propose(
        &w.app,
        &bearer,
        ARRANGE,
        json!({"playlist_id": id, "expected": ["Welcome", "Alpha", "Beta", "Worship", "Echo (Live)", "Alpha"], "order": ["Welcome", "Beta", 2, "Worship", "Echo (Live)", 6]}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{made}");
    let text = made.to_string();
    assert!(
        !text.contains("A person must open that library") && !text.contains("has not opened"),
        "no advice that is not true: {text}"
    );
    let run = agent::approve(&w.app, &cookie, &made).await;
    let view = agent::finish(&w.app, &cookie, &run).await;
    assert_eq!(view["status"], "done", "{view}");
    assert_eq!(view["steps"][0]["result"]["made_by"], "screen", "{view}");
    assert_eq!(
        names(&w.api.stored(&id)),
        [
            "Welcome",
            "Beta",
            "Alpha",
            "Worship",
            "Echo (Live)",
            "Alpha"
        ]
    );
    assert!(w.api.puts().is_empty());
    assert_eq!(library_files(&w), files);
    nothing_shown_or_deleted(&w);
}

#[tokio::test]
async fn arrange_is_stale_when_the_playlist_changes_between_check_and_run() {
    let w = world(Loading::Immediately).await;
    let (cookie, _) = agent::token(&w.app, &w.rt, "propose").await;
    let id = lineup(&w);
    let now = json!([
        "Welcome",
        "Alpha",
        "Beta",
        "Worship",
        "Echo (Live)",
        "Alpha"
    ]);
    let args = json!({"playlist_id": id, "expected": now, "remove": ["Beta"]});
    // The world changes between the check and the run (a request that waits for a person, as before "Allow MCP actions").
    let made = agent::waiting(&w.app, &w.rt, &cookie, ARRANGE, args).await;
    w.api.add_by_hand(&id, "Songs", "Beta");
    let run = agent::approve(&w.app, &cookie, &made).await;
    let view = agent::finish(&w.app, &cookie, &run).await;
    assert_eq!(view["status"], "failed", "{view}");
    assert_eq!(view["steps"][0]["status"], "stale", "{view}");
    assert!(
        view.to_string().contains("does not read as expected"),
        "{view}"
    );
    assert!(w.api.puts().is_empty(), "the stale step wrote nothing");
}

#[tokio::test]
async fn the_playlist_items_say_each_songs_arrangement_and_a_header_has_none() {
    let w = world(Loading::Immediately).await;
    let (_, reader) = agent::token(&w.app, &w.rt, "read").await;
    let id = lineup(&w);
    let (code, items) = agent::tool(
        &w.app,
        &reader,
        "get_propresenter_playlist_items",
        json!({"playlist_id": id}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{items}");
    let rows = items["items"].as_array().unwrap();
    assert!(
        rows[0].get("arrangement").is_none(),
        "a header has none: {items}"
    );
    assert_eq!(rows[1]["arrangement"], "Full", "{items}");
    // The standard playlist's Alpha is stored with a blank arrangement: it reads as null, never as an empty text.
    let (_, plain) = agent::tool(
        &w.app,
        &reader,
        "get_propresenter_playlist_items",
        json!({"playlist_id": w.playlist}),
    )
    .await;
    assert!(
        plain["items"][1]["arrangement"].is_string() || plain["items"][1]["arrangement"].is_null(),
        "{plain}"
    );
    assert_ne!(plain["items"][1]["arrangement"], json!(""), "{plain}");
}

#[tokio::test]
async fn the_preview_tool_says_what_each_song_would_get_with_the_files_group_names_and_writes_nothing(
) {
    let w = world(Loading::Immediately).await;
    let (_, reader) = agent::token(&w.app, &w.rt, "read").await;
    let files = library_files(&w);
    let args = json!({
        "setlist_song_ids": [11, 12, 13], "playlist_id": w.playlist, "after_header": "Worship",
        "arrangements": {"11": {"name": "Two verses", "groups": ["Verse 1", "Chorus", "Verse 1", "Chorus"]}},
    });
    let (code, preview) = agent::tool(
        &w.app,
        &reader,
        "preview_add_songs_to_propresenter",
        args.clone(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{preview}");
    assert_eq!(preview["writes"], false);
    assert_eq!(preview["would_add"], 3, "{preview}");
    let alpha = &preview["songs"][0];
    assert_eq!(alpha["ref_id"], "11");
    assert_eq!(alpha["action"], "copy", "{alpha}");
    assert_eq!(alpha["arrangement_name"], "Two verses");
    assert_eq!(
        alpha["arrangement_order"],
        json!(["Verse 1", "Chorus", "Verse 1", "Chorus"])
    );
    assert_eq!(
        alpha["group_names"],
        json!(["Intro", "Verse 1", "Chorus"]),
        "the file's group names: {alpha}"
    );
    assert!(
        alpha["what_happens"].as_str().unwrap().contains("new file"),
        "{alpha}"
    );
    assert_eq!(preview["songs"][1]["action"], "import_then_copy");
    // Only the allow-listed fields: no credential, no folder of this computer.
    let canary = "CANARY_PREVIEW_HELPER_KEY";
    w.rt.playback_library.set_key_for_test(canary);
    let (_, again) = agent::tool(
        &w.app,
        &reader,
        "preview_add_songs_to_propresenter",
        args.clone(),
    )
    .await;
    let shown = again.to_string();
    assert!(!shown.contains(canary), "{shown}");
    assert!(
        !shown.contains(&w.backups.path().to_string_lossy().to_string()),
        "{shown}"
    );
    assert_eq!(
        preview["songs"][2]["arrangement_order"],
        json!(["Chorus", "Intro"])
    );
    assert_eq!(preview["playlist"]["name"], "Sunday");
    // Nothing was written, imported or made.
    assert_eq!(library_files(&w), files);
    assert!(w.api.puts().is_empty() && w.host.imports().is_empty());
    let calls = w.host.calls().join(" ");
    assert!(
        !calls.contains("create_file")
            && !calls.contains("ensure_library")
            && !calls.contains("search_import"),
        "{calls}"
    );
    // Same arguments, and the same refusals as the step: a group the file does not have is refused with the names it has.
    let mut bad = args.clone();
    bad["arrangements"]["11"]["groups"] = json!(["Verse 2", "Chorus"]);
    let (_, preview) = agent::tool(&w.app, &reader, "preview_add_songs_to_propresenter", bad).await;
    let song = &preview["songs"][0];
    assert_eq!(song["action"], "blocked", "{song}");
    assert!(
        song["reason"].as_str().unwrap().contains("Verse 2")
            && song["reason"].as_str().unwrap().contains("\"Verse 1\""),
        "{song}"
    );
    assert!(song["needs_a_person"].is_string());
    assert_eq!(preview["needs_a_person"][0]["ref_id"], "11");
    assert!(
        preview["step_would_be_refused"].is_string(),
        "the add step would be refused: {preview}"
    );
    // An arrangement for a song that is not in the request is refused.
    let mut stray = args.clone();
    stray["arrangements"] = json!({"99": {"groups": ["Chorus"]}});
    let (code, body) =
        agent::tool(&w.app, &reader, "preview_add_songs_to_propresenter", stray).await;
    assert!(
        code.is_client_error() && body.to_string().contains("not one of the songs"),
        "{body}"
    );
    // Unknown arguments are refused, as for the step.
    let mut extra = args;
    extra["delete"] = json!(true);
    let (code, _) = agent::tool(&w.app, &reader, "preview_add_songs_to_propresenter", extra).await;
    assert!(code.is_client_error());
}

#[tokio::test]
async fn a_custom_arrangement_through_the_add_step_makes_a_new_file_and_never_edits_the_song_file()
{
    let w = world(Loading::AfterReads(1)).await;
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    load_service(&w);
    let songs_before = w.host.files_of("Songs");
    let mut args = ask(&w, &[11], worship());
    args["arrangements"] =
        json!({"11": {"name": "Short", "groups": ["Verse 1", "Chorus", "Verse 1", "Chorus"]}});
    let (code, made) = agent::propose(&w.app, &bearer, AGENT_ADD, args).await;
    assert_eq!(code, StatusCode::OK, "{made}");
    assert!(
        made.to_string().contains("Short"),
        "the approver sees the arrangement: {made}"
    );
    let id = agent::approve(&w.app, &cookie, &made).await;
    let view = agent::finish(&w.app, &cookie, &id).await;
    assert_eq!(view["status"], "done", "{view}");
    assert_eq!(
        w.host.files_of("Songs"),
        songs_before,
        "the song's own file is not edited"
    );
    let made_files = w.host.files_of("Playback");
    assert_eq!(made_files.len(), 1);
    let copy = Song::read(&made_files[0].1).unwrap();
    let selected = copy.selected_arrangement().unwrap();
    assert_eq!(selected.name, "Short");
    assert_eq!(
        copy.arrangement_group_names(selected),
        ["Verse 1", "Chorus", "Verse 1", "Chorus"]
    );
    // The playlist item reads back with that arrangement.
    let (_, reader) = agent::token(&w.app, &w.rt, "read").await;
    let (_, items) = agent::tool(
        &w.app,
        &reader,
        "get_propresenter_playlist_items",
        json!({"playlist_id": w.playlist}),
    )
    .await;
    assert!(items.to_string().contains("\"Short\""), "{items}");
    // An unknown group name refuses the whole request, with the names the file has; no file is made.
    let mut bad = ask(&w, &[13], worship());
    bad["arrangements"] = json!({"13": {"groups": ["Verse 9"]}});
    let (code, refused) = agent::propose(&w.app, &bearer, AGENT_ADD, bad).await;
    assert!(code.is_client_error(), "{refused}");
    let text = refused.to_string();
    assert!(
        text.contains("Verse 9") && text.contains("\\\"Verse 1\\\""),
        "{text}"
    );
    assert_eq!(w.host.files_of("Playback").len(), 1);
}

#[tokio::test]
async fn a_404_on_the_write_itself_is_reported_as_it_is_with_nothing_changed_when_the_screen_cannot_be_used(
) {
    let w = world(Loading::Immediately).await;
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    let id = lineup(&w);
    let files = library_files(&w);
    // Every check passes, then ProPresenter refuses the write as a whole. StagePilot may not control ProPresenter's screen here.
    w.api.fail_put(Some(ApiError::NotFound));
    w.host.set_import(
        false,
        Some("Allow StagePilot in System Settings > Privacy & Security > Accessibility."),
    );
    let (code, made) = agent::propose(
        &w.app,
        &bearer,
        ARRANGE,
        json!({"playlist_id": id, "expected": ["Welcome", "Alpha", "Beta", "Worship", "Echo (Live)", "Alpha"], "remove": ["Beta"]}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{made}");
    let run = agent::approve(&w.app, &cookie, &made).await;
    let view = agent::finish(&w.app, &cookie, &run).await;
    assert_eq!(view["status"], "failed", "{view}");
    let text = view.to_string();
    assert!(
        text.contains("refused to write the playlist (404") && text.contains("Nothing was changed"),
        "{text}"
    );
    assert_eq!(
        names(&w.api.stored(&id)),
        [
            "Welcome",
            "Alpha",
            "Beta",
            "Worship",
            "Echo (Live)",
            "Alpha"
        ]
    );
    assert_eq!(library_files(&w), files);
    nothing_shown_or_deleted(&w);
}

/// AG-24 item 3: the same 404, with the screen usable: the change is made on ProPresenter's own screen, one proven step at a time.
#[tokio::test]
async fn a_404_on_the_write_falls_back_to_the_screen_when_it_can_be_used() {
    let w = world(Loading::Immediately).await;
    let (cookie, bearer) = agent::token(&w.app, &w.rt, "propose").await;
    let id = lineup(&w);
    w.api.wire_screen();
    w.api.fail_put(Some(ApiError::NotFound));
    let (code, made) = agent::propose(
        &w.app,
        &bearer,
        ARRANGE,
        json!({"playlist_id": id, "expected": ["Welcome", "Alpha", "Beta", "Worship", "Echo (Live)", "Alpha"], "remove": ["Beta"]}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{made}");
    let run = agent::approve(&w.app, &cookie, &made).await;
    let view = agent::finish(&w.app, &cookie, &run).await;
    assert_eq!(view["status"], "done", "{view}");
    assert_eq!(view["steps"][0]["result"]["made_by"], "screen", "{view}");
    assert_eq!(
        names(&w.api.stored(&id)),
        ["Welcome", "Alpha", "Worship", "Echo (Live)", "Alpha"]
    );
    assert!(w.api.puts().is_empty(), "the write was refused every time");
    assert_eq!(w.host.row_steps().len(), 1, "one remove, read back");
}
