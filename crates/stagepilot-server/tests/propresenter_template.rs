//! BUILD-21C through the routes: the import sets a song's Lyrics Bus template in Playback only when the person allowed it, asks the Library
//! Link (a fake here, a real axum server on loopback) with a signed request, waits for the cues to show in the Library Link data and builds the
//! copy from them. Every answer that is not a success leaves the song imported as before. ProPresenter's files and API are in-memory stand-ins;
//! Playback's screen is the helper's business (its tests are in `scripts/playback-helper-tests`).

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap, Method, Request, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use stagepilot_core::config::TimerOutput;
use stagepilot_core::settings::{PersistentSettings, SettingsService};
use stagepilot_core::state::TimerStatus;
use stagepilot_playback::library::{
    LibraryPlan, LibraryPlanSong, LibrarySection, LibrarySong, LibraryState, MatchConfidence,
    PlanMatch,
};
use stagepilot_propresenter::link::add_songs::Timing;
use stagepilot_propresenter::link::api::fake::{entry_uuid, FakeApi, Loading};
use stagepilot_propresenter::link::fake::FakeHost;
use stagepilot_propresenter::pro_file::synthetic::SyntheticSong;
use stagepilot_propresenter::pro_file::Song;
use stagepilot_server::playback_library::sign_post;
use stagepilot_server::{build_app, AppOptions, OutputBackends, Runtime};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tower::ServiceExt;

const KEY: &str = "0123456789-0123456789-0123456789-0123456789";
const PREVIEW: &str = "/api/v1/propresenter-link/add-songs/preview";
const APPLY: &str = "/api/v1/propresenter-link/add-songs/apply";
const ONE_LINE: &str = "ProPresenter 1 Line Template";
const SECTIONS: [&str; 5] = ["Count Off", "Verse 1", "Chorus", "Bridge", "Chorus"];

fn song_file() -> Vec<u8> {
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
        .build()
}

fn alpha(cue_type: Option<i64>, kind: Option<u32>) -> LibrarySong {
    LibrarySong {
        setlist_song_id: Some(11),
        content_id: Some(1001),
        content_type_id: kind,
        lyric_cue_type_id: cue_type,
        position: 1,
        title: "Alpha".to_string(),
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
        section_count: Some(SECTIONS.len() as u32),
        sections: SECTIONS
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

fn lib_plan(song: LibrarySong) -> LibraryPlan {
    LibraryPlan {
        enabled: true,
        state: LibraryState::Ready,
        message: None,
        plan_date: Some("2026-11-22".into()),
        setlist: None,
        newest: None,
        songs: vec![LibraryPlanSong {
            key: "k1".into(),
            title: song.title.clone(),
            plan_position: song.position,
            plan_seconds: None,
            plan_key: None,
            status: PlanMatch::Matched,
            confidence: None::<MatchConfidence>,
            matched_by_planning_center_id: false,
            library: Some(song),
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

// ---- the fake Library Link ---------------------------------------------------------------------------------------------------

#[derive(Default)]
struct Behaviour {
    /// What `POST /lyrics-bus` answers (status, body); `None`: 404, as a helper before 0.6.0 does.
    answer: Option<(u16, Value)>,
    /// What `/songs/11` says as the song's lyric cues (slide numbers): the Lyrics bus, note 19, after the template was set.
    cues: Vec<u32>,
    /// The cues only show after this many asks (the helper's copy of the database is a few seconds behind).
    cues_after: usize,
    song_asks: usize,
    posts: Vec<(Value, HeaderMap)>,
    gets: Vec<String>,
    open: Option<Value>,
    version: Option<&'static str>,
    by_song: std::collections::HashMap<i64, &'static str>,
    own_cues: Vec<i64>,
}

#[derive(Clone, Default)]
struct Helper(Arc<Mutex<Behaviour>>);

impl Helper {
    fn set(&self, f: impl FnOnce(&mut Behaviour)) {
        f(&mut self.0.lock().unwrap());
    }

    fn posts(&self) -> Vec<(Value, HeaderMap)> {
        self.0.lock().unwrap().posts.clone()
    }

    async fn serve(&self) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = Router::new()
            .fallback(helper_answer)
            .with_state(self.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://127.0.0.1:{port}")
    }
}

async fn helper_answer(
    State(helper): State<Helper>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut b = helper.0.lock().unwrap();
    b.gets.push(format!("{method} {}", uri.path()));
    if method == Method::POST && uri.path() == "/lyrics-bus" {
        let sent: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let id = sent["setlist_song_id"].as_i64().unwrap();
        b.posts.push((sent.clone(), headers));
        if b.open.is_some() {
            let outcome = *b.by_song.get(&id).unwrap_or(&"set");
            if outcome == "set" {
                for song in b.open.as_mut().unwrap()["items"].as_array_mut().unwrap() {
                    if song["setlist_song_id"] == id {
                        song["lyric_cue_type_id"] =
                            json!(match sent["template_lines"].as_u64().unwrap() {
                                1 => 0,
                                2 => 1,
                                _ => 2,
                            });
                    }
                }
            }
            // `refused:<reason>` or `failed:<reason>`; "recent" is a song that was set or had no template, "recent:<state>" says how it ended.
            let (state, why, last) = match outcome {
                "refused" => ("refused", "user_busy", None),
                "failed" => ("failed", "timeout", None),
                "recent" => ("refused", "recent", Some("set")),
                other => match other.split_once(':') {
                    Some(("recent", last)) => ("refused", "recent", Some(last)),
                    Some((state, why)) => (state, why, None),
                    None => (other, "", None),
                },
            };
            let mut said = json!({"state": state, "why": why, "text":"CANARY: password=secret007"});
            if let Some(last) = last {
                said["last"] = json!(last);
            }
            if last.is_some_and(|l| l != "set") {
                said["retry_after_s"] = json!(415);
            }
            return axum::Json(said).into_response();
        }
        return match b.answer.clone() {
            Some((status, answer)) => (
                StatusCode::from_u16(status).unwrap(),
                [(header::CONTENT_TYPE, "application/json")],
                answer.to_string(),
            )
                .into_response(),
            None => (StatusCode::METHOD_NOT_ALLOWED, "{\"error\":\"read-only\"}").into_response(),
        };
    }
    if let Some(open) = b.open.as_ref() {
        match uri.path() {
            "/health" => return axum::Json(json!({"ok": true, "database": "ok", "version": b.version.unwrap_or("0.7.0"), "auth": "key"})).into_response(),
            "/setlists/current" => return axum::Json(open.clone()).into_response(),
            path if path.starts_with("/songs/") => {
                let id = path[7..].parse::<i64>().unwrap();
                if let Some(song) = open["items"].as_array().unwrap().iter().find(|s| s["setlist_song_id"] == id) {
                    let kind = song["lyric_cue_type_id"].as_i64().unwrap();
                    let midi = if b.own_cues.contains(&id) { json!([{"bus_id":1,"note":60,"velocity":1,"time_s":0.2}]) }
                    else if kind >= 0 { json!([{"bus_id":1,"note":19,"velocity":1,"time_s":0.2}]) }
                    else { json!([]) };
                    return axum::Json(json!({"midi": midi, "lyric_cue_type_id": kind})).into_response();
                }
            }
            _ => {}
        }
    }
    if uri.path() == "/songs/11" {
        b.song_asks += 1;
        let shown = b.song_asks > b.cues_after;
        let midi: Vec<Value> = if shown {
            b.cues
                .iter()
                .enumerate()
                .map(|(i, slide)| json!({"time_s": i as f64 * 10.0 + 1.0, "note": 19, "velocity": slide, "bus_id": 1}))
                .collect()
        } else {
            Vec::new()
        };
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            json!({"midi": midi}).to_string(),
        )
            .into_response();
    }
    (StatusCode::NOT_FOUND, "{}").into_response()
}

// ---- the world -----------------------------------------------------------------------------------------------------------------

struct World {
    rt: Arc<Runtime>,
    app: Router,
    host: Arc<FakeHost>,
    helper: Helper,
    playlist: String,
    _backups: tempfile::TempDir,
}

struct Setup {
    demo_mode: bool,
    allowed: bool,
    cue_type: Option<i64>,
    kind: Option<u32>,
    stopped_for: Option<Option<Duration>>,
}

impl Setup {
    fn standard() -> Self {
        Self {
            demo_mode: false,
            allowed: true,
            cue_type: Some(-1),
            kind: Some(26),
            stopped_for: Some(Some(Duration::from_secs(660))),
        }
    }
}

async fn world(setup: Setup) -> World {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let helper = Helper::default();
    helper.set(|b| {
        b.answer = Some((200, json!({"state": "set", "cues": 5})));
        b.cues = vec![2, 3, 2, 3, 4];
    });
    let address = helper.serve().await;
    let mut saved = PersistentSettings::default();
    if !setup.demo_mode {
        saved.integration_modes.service_source =
            stagepilot_core::config::ServiceSource::PlanningCenter;
    }
    let settings = SettingsService::ephemeral_persistent(saved);
    let rt = Runtime::with_backends(Arc::new(settings), false, OutputBackends::fake_midi());
    let mut next = rt.settings_service.snapshot();
    next.integration_modes.timer_output = TimerOutput::Propresenter;
    next.propresenter.host = "127.0.0.1".to_string();
    next.propresenter.presenter_follow.allow_template_change = setup.allowed;
    next.playback_library.address = address;
    next.playback_library.enabled = Some(true);
    rt.settings_service.save(next).unwrap();
    rt.playback_library.set_key_for_test(KEY);
    rt.propresenter_link
        .set_own_address_check(Arc::new(|_| true));
    let host = Arc::new(FakeHost::new().with_file("Songs", "Alpha.pro", &song_file()));
    rt.propresenter_link.set_local_host_for_test(host.clone());
    let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
    api.wire_screen();
    let alpha_uuid = entry_uuid("Songs", "Alpha.pro");
    let playlist = api.add_playlist(
        "Sunday",
        None,
        vec![
            FakeApi::header_item("Welcome", 0.1),
            FakeApi::presentation_item(&alpha_uuid, "Alpha", "", 12.5),
            FakeApi::header_item("Worship", 0.2),
            FakeApi::header_item("Message", 0.3),
        ],
    );
    let backups = tempfile::tempdir().unwrap();
    let service = &rt.propresenter_add_songs;
    service.set_api_for_test(Some(api.clone()));
    service.set_timing_for_test(Timing::quick());
    service.set_backup_dir_for_test(backups.path().join("propresenter-playlist-backups"));
    service.set_plan_for_test(Some(lib_plan(alpha(setup.cue_type, setup.kind))));
    service.set_stopped_for_for_test(setup.stopped_for);
    service.set_cue_wait_for_test(Duration::from_millis(5), Duration::from_millis(200));
    let app = build_app(rt.clone(), AppOptions { web_root: None });
    World {
        rt,
        app,
        host,
        helper,
        playlist,
        _backups: backups,
    }
}

async fn call(app: &Router, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    let builder = Request::builder().method(method).uri(path);
    let mut request = match body {
        Some(b) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(b.to_string())),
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
    )
}

async fn preview(w: &World) -> Value {
    let (status, plan) = call(
        &w.app,
        "POST",
        PREVIEW,
        Some(
            json!({"setlist_song_ids": [11], "playlist_id": w.playlist, "after_header": "Worship"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    plan
}

/// Previews, applies and waits for the job: its JSON.
async fn import(w: &World) -> Value {
    let plan = preview(w).await;
    let (status, started) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": plan["plan_id"]})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    let job = started["job_id"].as_str().unwrap().to_string();
    for _ in 0..600 {
        let (_, body) = call(
            &w.app,
            "GET",
            &format!("/api/v1/propresenter-link/add-songs/jobs/{job}"),
            None,
        )
        .await;
        if body["state"] != "running" {
            return body;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the job did not finish");
}

fn arrangement_of_copy(w: &World) -> Vec<String> {
    let files = w.host.files_of("Playback");
    assert_eq!(files.len(), 1, "one copy was made");
    let copy = Song::read(&files[0].1).unwrap();
    let selected = copy.selected_arrangement().unwrap();
    copy.arrangement_group_names(selected)
        .iter()
        .map(|n| n.to_string())
        .collect()
}

fn by_names() -> Vec<String> {
    ["", "Verse 1", "Chorus", "Bridge", "Chorus"]
        .iter()
        .map(|n| n.to_string())
        .collect()
}

// ---- the plan: always before it happens ---------------------------------------------------------------------------------------

#[tokio::test]
async fn the_preview_says_what_could_be_fixed_and_how_when_the_setting_is_off() {
    let w = world(Setup {
        allowed: false,
        ..Setup::standard()
    })
    .await;
    let plan = preview(&w).await;
    let verdict = &plan["songs"][0]["auto_presenter"];
    assert_eq!(verdict["code"], "no_cues", "{plan}");
    assert_eq!(verdict["fix"], "set_template");
    assert_eq!(verdict["template"], ONE_LINE);
    let said = verdict["fix_words"].as_str().unwrap();
    assert!(said.contains("could set the Lyrics Bus"), "{said}");
    assert!(said.contains("Lyric lines per slide"), "{said}");
    assert!(plan["songs"][0]["notes"]
        .as_array()
        .unwrap()
        .iter()
        .all(|n| !n.as_str().unwrap().contains("StagePilot will set")));
    assert!(
        w.helper.posts().is_empty(),
        "a preview never asks Playback for anything"
    );
}

#[tokio::test]
async fn the_preview_with_the_setting_on_says_what_will_be_done_in_the_one_sentence() {
    let w = world(Setup::standard()).await;
    let plan = preview(&w).await;
    let sentence = format!(
        "StagePilot will set the Lyrics Bus in Playback to {ONE_LINE} for this song (Playback must be idle)."
    );
    assert!(
        plan["songs"][0]["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n == &json!(sentence)),
        "{plan}"
    );
    assert_eq!(plan["songs"][0]["auto_presenter"]["fix_words"], sentence);
    assert!(w.helper.posts().is_empty());
    assert!(
        w.helper.0.lock().unwrap().gets.is_empty(),
        "nothing was read from the Library Link either"
    );
}

#[tokio::test]
async fn no_fix_is_offered_for_a_song_that_is_not_user_cues_or_not_a_multitracks_song() {
    for setup in [
        Setup {
            cue_type: Some(0),
            ..Setup::standard()
        },
        Setup {
            cue_type: None,
            ..Setup::standard()
        },
        Setup {
            kind: Some(33),
            ..Setup::standard()
        },
        Setup {
            kind: None,
            ..Setup::standard()
        },
    ] {
        let w = world(setup).await;
        let plan = preview(&w).await;
        assert!(
            plan["songs"][0]["auto_presenter"].get("fix").is_none(),
            "{plan}"
        );
    }
}

// ---- the apply ----------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn with_the_setting_off_nothing_is_asked_of_the_library_link_and_the_song_is_imported_as_before(
) {
    let w = world(Setup {
        allowed: false,
        ..Setup::standard()
    })
    .await;
    let job = import(&w).await;
    assert_eq!(job["report"]["outcome"], "done", "{job}");
    assert!(w.helper.posts().is_empty());
    assert!(w.helper.0.lock().unwrap().gets.is_empty(), "no read either");
    assert!(job["report"]["songs"][0].get("template").is_none());
    assert_eq!(arrangement_of_copy(&w), by_names());
}

#[tokio::test]
async fn the_template_is_set_through_a_signed_request_and_the_copy_is_built_from_the_new_cues() {
    let w = world(Setup::standard()).await;
    // The helper's copy of the database is a moment behind: the first asks do not show the cues yet.
    w.helper.set(|b| b.cues_after = 2);
    let job = import(&w).await;
    assert_eq!(job["report"]["outcome"], "done", "{job}");
    let song = &job["report"]["songs"][0];
    assert_eq!(song["status"], "added", "{song}");
    assert_eq!(song["template"]["state"], "template_set", "{song}");
    assert_eq!(song["template"]["cues"], 5);
    assert_eq!(song["template"]["template"], ONE_LINE);
    // The one request, and what it says.
    let posts = w.helper.posts();
    assert_eq!(posts.len(), 1);
    let (body, headers) = &posts[0];
    assert_eq!(body["setlist_song_id"], 11);
    assert_eq!(body["content_id"], 1001);
    assert_eq!(body["title"], "Alpha");
    assert_eq!(body["position"], 1);
    assert_eq!(body["template_lines"], 1);
    assert!(
        body["playback_stopped_for_s"].as_f64().unwrap() >= 30.0,
        "{body}"
    );
    assert_eq!(body.as_object().unwrap().len(), 6, "{body}");
    // Signed with the helper's key over the method, the target, the time and the body: and the key is nowhere in it.
    let stamp: u64 = headers["x-pbl-time"].to_str().unwrap().parse().unwrap();
    assert_eq!(
        headers["x-pbl-sig"].to_str().unwrap(),
        sign_post(KEY, "/lyrics-bus", stamp, body.to_string().as_bytes()),
    );
    assert!(!body.to_string().contains(KEY));
    // The cues were waited for, then the copy was made from them: not by the section names.
    assert!(w.helper.0.lock().unwrap().song_asks >= 3);
    let arrangement = arrangement_of_copy(&w);
    let by_cues: Vec<String> = ["Verse 1", "Chorus", "Verse 1", "Chorus", "Bridge"]
        .iter()
        .map(|n| n.to_string())
        .collect();
    assert!(
        arrangement.ends_with(&by_cues),
        "the copy plays the cues' order, not the section names: {arrangement:?}"
    );
    assert_ne!(arrangement, by_names());
    let steps = job["songs"][0]["steps"].as_array().unwrap();
    let names: Vec<&str> = steps.iter().map(|s| s["step"].as_str().unwrap()).collect();
    let at = |name: &str| names.iter().position(|n| *n == name).unwrap_or(usize::MAX);
    assert!(at("template") < at("copy"), "{names:?}");
}

async fn left_as_before(answer: Option<(u16, Value)>, state: &str, said: &str) {
    let w = world(Setup::standard()).await;
    w.helper.set(|b| b.answer = answer);
    let job = import(&w).await;
    assert_eq!(
        job["report"]["outcome"], "done",
        "never a failed job: {job}"
    );
    let song = &job["report"]["songs"][0];
    assert_eq!(song["status"], "added", "never a skipped song: {song}");
    assert_eq!(song["template"]["state"], state, "{song}");
    let text = song["template"]["text"].as_str().unwrap();
    assert!(text.contains(said), "{text}");
    assert_eq!(
        song["auto_presenter"]["code"], "no_cues",
        "A's words stand: {song}"
    );
    assert_eq!(arrangement_of_copy(&w), by_names());
}

#[tokio::test]
async fn a_song_playback_offers_no_template_for_stays_not_available() {
    left_as_before(
        Some((200, json!({"state": "not_offered", "why": "no_templates_offered", "text": "Playback offers no ProPresenter template."}))),
        "template_not_offered",
        "offers no ProPresenter template",
    )
    .await;
}

#[tokio::test]
async fn a_refusal_by_the_library_link_says_why_and_changes_nothing() {
    left_as_before(
        Some((
            200,
            json!({"state": "refused", "why": "user_busy", "text": "Someone is using this Mac."}),
        )),
        "template_refused",
        "Someone is using this Mac.",
    )
    .await;
}

#[tokio::test]
async fn a_failure_on_playbacks_screen_says_why() {
    left_as_before(
        Some((200, json!({"state": "failed", "why": "timeout", "text": "Playback's window answered too slowly: the screen was put back."}))),
        "template_failed",
        "answered too slowly",
    )
    .await;
}

#[tokio::test]
async fn a_library_link_before_0_6_0_is_told_so_in_plain_words() {
    left_as_before(None, "template_refused", "older than 0.6.0").await;
}

#[tokio::test]
async fn a_key_the_library_link_does_not_accept_is_a_refusal() {
    left_as_before(
        Some((401, json!({"error": "key required"}))),
        "template_refused",
        "did not accept",
    )
    .await;
}

#[tokio::test]
async fn cues_that_never_show_in_the_library_link_data_leave_the_song_as_before() {
    let w = world(Setup::standard()).await;
    w.helper.set(|b| b.cues = Vec::new());
    let job = import(&w).await;
    assert_eq!(job["report"]["outcome"], "done", "{job}");
    let song = &job["report"]["songs"][0];
    assert_eq!(song["template"]["state"], "template_failed", "{song}");
    assert!(
        song["template"]["text"]
            .as_str()
            .unwrap()
            .contains("did not show"),
        "{song}"
    );
    assert_eq!(song["status"], "added");
    assert_eq!(arrangement_of_copy(&w), by_names());
}

#[tokio::test]
async fn playback_that_has_not_been_stopped_for_thirty_seconds_is_refused_before_any_request() {
    for stopped in [Some(Some(Duration::from_secs(29))), Some(None)] {
        let w = world(Setup {
            stopped_for: stopped,
            ..Setup::standard()
        })
        .await;
        let job = import(&w).await;
        assert_eq!(job["report"]["outcome"], "done", "{job}");
        let song = &job["report"]["songs"][0];
        assert_eq!(song["template"]["state"], "template_refused", "{song}");
        assert_eq!(song["status"], "added");
        assert!(
            w.helper.posts().is_empty(),
            "refused before any helper call"
        );
        assert!(w.helper.0.lock().unwrap().gets.is_empty());
    }
}

#[tokio::test]
async fn a_running_service_timer_is_refused_before_any_request() {
    let w = world(Setup::standard()).await;
    let plan = preview(&w).await;
    w.rt.store.mutate(|s| s.timer.status = TimerStatus::Running);
    let (status, body) = call(
        &w.app,
        "POST",
        APPLY,
        Some(json!({"plan_id": plan["plan_id"]})),
    )
    .await;
    // The whole job already refuses a running timer: a song is playing.
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("song_playing")),
        "{body}"
    );
    assert!(w.helper.posts().is_empty());
}

const STATUS: &str = "/api/v1/propresenter-follow/status";
const CHECK: &str = "/api/v1/propresenter-follow/check-lyrics";

fn setlist(id: i64, songs: &[(i64, i64)]) -> Value {
    json!({"setlist_id":id,"title":"Practice", "items":songs.iter().map(|(id, kind)| json!({
        "setlist_song_id":id, "content_id":id+1000, "title":format!("Song {id}"),
        "content_type_id":26, "lyric_cue_type_id":kind,
    })).collect::<Vec<_>>()})
}

fn preference(w: &World, lines: u8) {
    w.rt.settings_service
        .change(|s| {
            s.propresenter.presenter_follow.lyric_lines_per_slide = Some(lines);
            s.timezone = "UTC".into();
        })
        .unwrap();
}

fn service(w: &World, ahead: i64) {
    let start = chrono::Utc::now() + chrono::Duration::minutes(ahead);
    w.rt.store.mutate(|s| {
        s.plan = Some(stagepilot_core::state::ServicePlan {
            id: "planned".into(),
            title: "Service".into(),
            date: start.date_naive(),
            service_type: "Worship".into(),
            service_type_id: None,
            service_times: vec![start.format("%H:%M").to_string()],
            duration_source: "Plan".into(),
            songs: vec![],
        });
        s.service_load.status = stagepilot_core::state::ServiceLoadStatus::Loaded;
        s.service_load.target_date = Some(start.date_naive());
    });
}

async fn automatic(w: &World) -> Value {
    w.rt.playback_library.advance_clock(Duration::from_secs(61));
    w.rt.check_lyric_lines_for_test().await;
    call(&w.app, "GET", STATUS, None).await.1["lyric_lines"].clone()
}

#[tokio::test]
async fn the_saved_line_choice_checks_new_setlists_without_an_import_and_protects_own_cues() {
    let w = world(Setup::standard()).await;
    service(&w, 121);
    w.helper.set(|b| {
        b.open = Some(setlist(
            314,
            &[(11, -1), (12, 1), (13, -1), (14, -1), (15, 0)],
        ));
        b.own_cues = vec![13];
        b.by_song.insert(14, "not_offered");
    });
    automatic(&w).await;
    assert!(
        w.helper.posts().is_empty(),
        "legacy choice does not run by itself"
    );
    preference(&w, 1);
    let report = automatic(&w).await;
    let outcomes: Vec<_> = report["songs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["state"].as_str().unwrap())
        .collect();
    assert_eq!(
        outcomes,
        ["set", "set", "own_cues", "not_offered"],
        "{report}"
    );
    let posts = w.helper.posts();
    assert_eq!(posts.len(), 3);
    assert_eq!(posts[0].0["setlist_song_id"], 11);
    assert_eq!(posts[0].0["template_lines"], 1);
    assert!(posts[0].0.get("replace_template").is_none());
    assert_eq!(posts[1].0["setlist_song_id"], 12);
    assert_eq!(posts[1].0["replace_template"], true);
    assert_eq!(posts[2].0["setlist_song_id"], 14);
    assert!(w.host.files_of("Playback").is_empty(), "no import happened");
    automatic(&w).await;
    assert_eq!(
        w.helper.posts().len(),
        3,
        "never retry unavailable every pass"
    );
    w.helper
        .set(|b| b.open = Some(setlist(315, &[(25, -1), (14, -1)])));
    let report = automatic(&w).await;
    assert_eq!(report["songs"][0]["state"], "set", "{report}");
    assert_eq!(w.helper.posts().len(), 4);
    assert_eq!(w.helper.posts()[3].0["setlist_song_id"], 25);
}

#[tokio::test]
async fn automatic_checks_wait_in_the_service_window_with_no_schedule_or_while_playback_or_a_timer_runs(
) {
    let w = world(Setup::standard()).await;
    w.helper.set(|b| b.open = Some(setlist(314, &[(11, -1)])));
    preference(&w, 1);
    let report = automatic(&w).await;
    assert!(report["songs"][0]["text"]
        .as_str()
        .unwrap()
        .contains("tell when"));
    for minutes in [59, 0, -30] {
        service(&w, minutes);
        assert_eq!(automatic(&w).await["songs"][0]["state"], "waiting");
    }
    service(&w, 121);
    w.rt.propresenter_add_songs
        .set_stopped_for_for_test(Some(None));
    assert!(automatic(&w).await["songs"][0]["text"]
        .as_str()
        .unwrap()
        .contains("playing"));
    w.rt.propresenter_add_songs
        .set_stopped_for_for_test(Some(Some(Duration::from_secs(32))));
    w.rt.store.mutate(|s| s.timer.status = TimerStatus::Running);
    assert!(automatic(&w).await["songs"][0]["text"]
        .as_str()
        .unwrap()
        .contains("service timer"));
    assert!(w.helper.posts().is_empty());
    let (_, _) = call(&w.app, "POST", CHECK, None).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if call(&w.app, "GET", STATUS, None).await.1["lyric_lines"]["running"] == false {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        w.helper.posts().is_empty(),
        "Check now still obeys the timer guard"
    );
}

#[tokio::test]
async fn check_now_can_use_the_window_but_the_keyboard_refusal_stops_the_pass() {
    let w = world(Setup::standard()).await;
    preference(&w, 1);
    service(&w, 30);
    w.helper.set(|b| {
        b.open = Some(setlist(314, &[(11, -1), (12, -1)]));
        b.by_song.insert(11, "refused");
    });
    automatic(&w).await;
    assert!(w.helper.posts().is_empty());
    assert_eq!(call(&w.app, "POST", CHECK, None).await.0, StatusCode::OK);
    let done = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let status = call(&w.app, "GET", STATUS, None).await.1["lyric_lines"].clone();
            if status["running"] == false {
                break status;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(w.helper.posts().len(), 1, "the next song is not tried");
    assert!(
        done["songs"][0]["text"]
            .as_str()
            .unwrap()
            .contains("keyboard"),
        "{done}"
    );
    assert!(!done.to_string().contains("secret007"));
    assert_eq!(done["songs"][1]["state"], "waiting");
}

async fn check_now(w: &World) -> Value {
    w.rt.playback_library.advance_clock(Duration::from_secs(61));
    assert_eq!(call(&w.app, "POST", CHECK, None).await.0, StatusCode::OK);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let status = call(&w.app, "GET", STATUS, None).await.1["lyric_lines"].clone();
            if status["running"] == false {
                break status;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

/// A rehearsal is in no plan: a short pause is enough for a person's Check now, never for a check that starts by itself.
#[tokio::test]
async fn a_pause_in_a_rehearsal_is_not_enough_for_an_automatic_check_but_is_for_check_now() {
    let w = world(Setup::standard()).await;
    w.helper.set(|b| b.open = Some(setlist(314, &[(11, -1)])));
    preference(&w, 1);
    service(&w, 121);
    let stopped = |s: u64| {
        w.rt.propresenter_add_songs
            .set_stopped_for_for_test(Some(Some(Duration::from_secs(s))));
    };
    for seconds in [45, 599] {
        stopped(seconds);
        let report = automatic(&w).await;
        assert_eq!(report["songs"][0]["state"], "waiting", "{report}");
        assert!(report["songs"][0]["text"]
            .as_str()
            .unwrap()
            .contains("10 minutes"));
    }
    assert!(w.helper.posts().is_empty());
    stopped(45);
    check_now(&w).await;
    assert_eq!(w.helper.posts().len(), 1);
}

#[tokio::test]
async fn check_now_asks_again_about_a_template_that_was_not_offered_before() {
    let w = world(Setup::standard()).await;
    preference(&w, 1);
    service(&w, 121);
    w.helper.set(|b| {
        b.open = Some(setlist(314, &[(14, -1), (15, -1)]));
        b.by_song.insert(14, "not_offered");
    });
    for _ in 0..2 {
        let report = automatic(&w).await;
        assert_eq!(report["songs"][0]["state"], "not_offered", "{report}");
        assert_eq!(w.helper.posts().len(), 2, "asked once for each song");
    }
    // MultiTracks made the cues since. Only a person's Check now asks again.
    w.helper.set(|b| b.by_song.clear());
    let report = check_now(&w).await;
    assert_eq!(report["songs"][0]["state"], "set", "{report}");
    assert_eq!(w.helper.posts().len(), 3);
}

#[tokio::test]
async fn a_song_tried_minutes_ago_does_not_hold_up_the_other_songs() {
    let w = world(Setup::standard()).await;
    preference(&w, 1);
    service(&w, 121);
    w.helper.set(|b| {
        b.open = Some(setlist(314, &[(11, -1), (12, -1)]));
        b.by_song.insert(11, "recent");
    });
    let report = automatic(&w).await;
    assert_eq!(report["songs"][0]["state"], "waiting", "{report}");
    assert!(report["songs"][0]["text"]
        .as_str()
        .unwrap()
        .contains("10 minutes"));
    assert_eq!(report["songs"][1]["state"], "set", "{report}");
}

#[tokio::test]
async fn a_demo_service_is_not_evidence_that_the_real_playback_computer_is_safe_to_use() {
    let w = world(Setup {
        demo_mode: true,
        ..Setup::standard()
    })
    .await;
    preference(&w, 1);
    service(&w, 121);
    w.helper.set(|b| b.open = Some(setlist(314, &[(11, -1)])));
    let report = automatic(&w).await;
    assert!(report["songs"][0]["text"]
        .as_str()
        .unwrap()
        .contains("tell when"));
    assert!(w.helper.posts().is_empty());
}

#[tokio::test]
async fn a_failure_stops_the_pass_and_is_not_retried_in_a_loop() {
    let w = world(Setup::standard()).await;
    preference(&w, 1);
    service(&w, 121);
    w.helper.set(|b| {
        b.open = Some(setlist(314, &[(11, -1), (12, -1)]));
        b.by_song.insert(11, "failed");
    });
    for _ in 0..2 {
        let report = automatic(&w).await;
        assert_eq!(report["songs"][0]["state"], "failed", "{report}");
        assert_eq!(report["songs"][1]["state"], "waiting");
        assert!(!report.to_string().contains("secret007"));
        assert_eq!(w.helper.posts().len(), 1);
    }
}

#[tokio::test]
async fn an_old_helper_handles_user_cues_but_cannot_change_an_existing_template() {
    let w = world(Setup::standard()).await;
    preference(&w, 1);
    service(&w, 121);
    w.helper.set(|b| {
        b.open = Some(setlist(314, &[(11, 1), (12, -1)]));
        b.version = Some("0.6.2");
    });
    let report = automatic(&w).await;
    assert_eq!(report["songs"][0]["state"], "update_helper", "{report}");
    assert_eq!(report["songs"][1]["state"], "set");
    let posts = w.helper.posts();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].0["setlist_song_id"], 12);
    assert!(posts[0].0.get("replace_template").is_none());
}

#[tokio::test]
async fn the_import_uses_the_saved_choice_even_when_the_file_has_one_line() {
    let w = world(Setup::standard()).await;
    preference(&w, 4);
    w.helper.set(|b| b.open = Some(setlist(314, &[(11, -1)])));
    let job = import(&w).await;
    assert_eq!(
        job["report"]["songs"][0]["template"]["template"], "ProPresenter 4 Line Template",
        "{job}"
    );
    assert_eq!(w.helper.posts()[0].0["template_lines"], 4);
}

#[tokio::test]
async fn a_song_that_was_stopped_moments_ago_does_not_send_the_pass_to_the_next_song() {
    let w = world(Setup::standard()).await;
    preference(&w, 1);
    service(&w, 121);
    w.helper.set(|b| {
        b.open = Some(setlist(314, &[(11, -1), (12, -1)]));
        b.by_song.insert(11, "recent:refused");
    });
    let by_itself = automatic(&w).await;
    let by_a_person = check_now(&w).await;
    for report in [by_itself, by_a_person] {
        assert_eq!(report["songs"][0]["state"], "waiting", "{report}");
        let said = report["songs"][0]["text"].as_str().unwrap();
        assert!(said.contains("in 7 minutes"), "{said}");
        assert_eq!(report["songs"][1]["state"], "waiting", "{report}");
        let other = report["songs"][1]["text"].as_str().unwrap();
        assert!(other.contains("another song"), "{other}");
    }
    let posts = w.helper.posts();
    assert_eq!(posts.len(), 2);
    assert!(posts.iter().all(|p| p.0["setlist_song_id"] == 11));
}

#[tokio::test]
async fn check_now_asks_the_library_link_to_try_the_same_song_again() {
    let w = world(Setup::standard()).await;
    preference(&w, 1);
    service(&w, 121);
    w.helper.set(|b| {
        b.open = Some(setlist(314, &[(11, -1), (12, -1)]));
        b.by_song.insert(11, "refused:no_lyrics_bus_row");
        b.version = Some("0.7.1");
    });
    automatic(&w).await;
    check_now(&w).await;
    let posts = w.helper.posts();
    assert_eq!(posts.len(), 2);
    assert!(
        posts[0].0.get("check_now").is_none(),
        "only a person's press says so"
    );
    assert_eq!(posts[1].0["check_now"], true);
    assert_eq!(posts[1].0["setlist_song_id"], 11);
    // An older helper refuses a field it does not know.
    w.helper.set(|b| b.version = Some("0.7.0"));
    check_now(&w).await;
    assert!(w.helper.posts()[2].0.get("check_now").is_none());
}

#[tokio::test]
async fn each_reason_is_said_in_words_that_help() {
    for (answer, words) in [
        ("refused:no_lyrics_bus_row", "didn’t find Lyrics Bus"),
        (
            "refused:user_busy",
            "keyboard and mouse alone for a full minute",
        ),
        ("refused:wrong_song", "doesn’t match this song"),
        ("refused:needs_permission", "Accessibility"),
        ("refused:playback_not_running", "isn’t open"),
        ("failed:no_update", "Nothing was saved"),
        ("refused:something_new", "Look at Playback’s screen"),
    ] {
        let w = world(Setup::standard()).await;
        preference(&w, 1);
        service(&w, 121);
        w.helper.set(|b| {
            b.open = Some(setlist(314, &[(11, -1), (12, -1)]));
            b.by_song.insert(11, answer);
        });
        let report = automatic(&w).await;
        let said = report["songs"][0]["text"].as_str().unwrap();
        assert!(said.contains(words), "{answer}: {said}");
        assert!(!report.to_string().contains("secret007"));
        assert_eq!(w.helper.posts().len(), 1, "the next song is not tried");
    }
}
