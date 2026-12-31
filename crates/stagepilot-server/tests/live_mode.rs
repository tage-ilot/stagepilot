//! Live mode (AG-38) end to end: the switch and its route, and one made-up week through the real steps of the server with a made-up clock,
//! an in-memory ProPresenter, a loopback Playback and a loopback Planning Center.

use axum::body::Body;
use axum::extract::{ConnectInfo, Request as AxumRequest, State};
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use chrono::{DateTime, Duration as Span, Utc};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use stagepilot_core::config::{IntegrationModes, ServiceSource, TimerOutput};
use stagepilot_core::settings::{
    PersistentPlanningCenterSettings, PersistentSettings, SettingsService,
};
use stagepilot_pco::runtime::PcoOptions;
use stagepilot_playback::library::{
    LibraryPlan, LibraryPlanSong, LibrarySection, LibrarySetlist, LibrarySong, LibraryState,
    PlanMatch,
};
use stagepilot_playback::testkit::FakePlayback;
use stagepilot_propresenter::link::add_songs::Timing;
use stagepilot_propresenter::link::api::fake::{entry_uuid, FakeApi, Loading};
use stagepilot_propresenter::link::api::ProPresenterApi;
use stagepilot_propresenter::link::fake::FakeHost;
use stagepilot_propresenter::pro_file::synthetic::SyntheticSong;
use stagepilot_server::{build_app, AppOptions, Runtime};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tower::ServiceExt;
use url::Url;

const LIVE: &str = "/api/v1/playback-api/live-mode";
const TITLES: [&str; 4] = ["Harbour", "Lantern", "Meadow", "Orchard"];
const IDS: [&str; 4] = ["i1", "i2", "i3", "i4"];

// ---- Planning Center -------------------------------------------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Pco {
    lengths: Arc<Mutex<BTreeMap<String, i64>>>,
    /// Every request that is not a read: method, path and body.
    writes: Arc<Mutex<Vec<(String, String, Value)>>>,
    starts_at: String,
    /// How long the list of plans takes to come, in milliseconds.
    slow_ms: Arc<AtomicU64>,
}

fn item(n: usize, length: i64) -> Value {
    json!({"type": "Item", "id": IDS[n],
        "attributes": {"title": TITLES[n], "item_type": "song", "sequence": n + 1, "length": length},
        "relationships": {"song": {"data": {"type": "Song", "id": format!("s-{n}")}}}})
}

async fn answer(State(pco): State<Pco>, request: AxumRequest) -> Response {
    let method = request.method().to_string();
    let path = request.uri().path().to_string();
    let bytes = request.into_body().collect().await.unwrap().to_bytes();
    let sent: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let page = |data: Vec<Value>| json!({"data": data, "meta": {"total_count": null}});
    let one = IDS
        .iter()
        .position(|id| path.ends_with(&format!("/items/{id}")));
    if method != "GET" {
        pco.writes
            .lock()
            .unwrap()
            .push((method.clone(), path.clone(), sent.clone()));
        if let (Some(n), Some(length)) = (one, sent["data"]["attributes"]["length"].as_i64()) {
            pco.lengths.lock().unwrap().insert(IDS[n].into(), length);
        }
    }
    if path.ends_with("/plans") {
        tokio::time::sleep(Duration::from_millis(pco.slow_ms.load(Ordering::SeqCst))).await;
    }
    let lengths = pco.lengths.lock().unwrap().clone();
    let body = if path.ends_with("/service_types") {
        page(vec![json!({"type": "ServiceType", "id": "42",
            "attributes": {"name": "Weekend", "sequence": 1}})])
    } else if path.ends_with("/plans") {
        page(vec![json!({"type": "Plan", "id": "plan-1",
            "attributes": {"title": "Sunday", "dates": "", "sort_date": null}})])
    } else if path.ends_with("/plan_times") {
        page(vec![json!({"type": "PlanTime", "id": "t1",
            "attributes": {"starts_at": pco.starts_at, "time_type": "service", "name": ""}})])
    } else if path.ends_with("/items") {
        page((0..4).map(|n| item(n, lengths[IDS[n]])).collect())
    } else if let Some(n) = one {
        json!({"data": item(n, lengths[IDS[n]])})
    } else {
        json!({"data": []})
    };
    Response::builder()
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

// ---- the application -------------------------------------------------------------------------------------------------------------

struct Rig {
    rt: Arc<Runtime>,
    app: axum::Router,
    pco: Pco,
    api: Arc<FakeApi>,
    host: Arc<FakeHost>,
    playlist: String,
    /// The service: tomorrow at noon.
    service: DateTime<Utc>,
    _playback: FakePlayback,
    _backups: tempfile::TempDir,
}

fn file(title: &str, id: u64) -> Vec<u8> {
    SyntheticSong::new(title)
        .id(id)
        .seed(id as u32 * 0x10_0000)
        .group("Verse 1", &["v"])
        .group("Chorus", &["c"])
        .arrangement("Full", &[0, 1, 0, 1])
        .selected(0)
        .build()
}

fn own(n: usize, key: &str) -> LibrarySong {
    let section = |name: &str, at: f64| LibrarySection {
        name: name.into(),
        start: at,
        end: at + 100.0,
        original: None,
    };
    LibrarySong {
        setlist_song_id: Some(11 + n as i64),
        content_id: Some(1001 + n as u64),
        content_type_id: Some(26),
        lyric_cue_type_id: None,
        position: n as u32 + 1,
        title: TITLES[n].into(),
        key: Some(key.into()),
        key_original: Some("C".into()),
        key_was: None,
        key_changed_at: None,
        has_waveform: false,
        bpm: Some(70.0),
        metadata: Default::default(),
        scan_length_s: None,
        countdown_length_s: Some(200.4),
        length_source: None,
        arrangement: Some("Default".into()),
        section_count: Some(2),
        sections: vec![section("Verse 1", 0.0), section("Chorus", 100.0)],
        artwork: None,
        rental_expires_utc: None,
        lyric_cues: vec![],
        lyric_cue_count: 0,
        lyric_cue_max_slide: None,
    }
}

/// Playback's setlist for the service: Harbour (in this key) and Lantern are the plan's; Meadow is not in it; Orchard is in it but not
/// surely the plan's.
fn library(service: DateTime<Utc>, key: &str) -> LibraryPlan {
    let row = |n: usize, status: PlanMatch, library: Option<LibrarySong>| LibraryPlanSong {
        key: format!("s-{n}"),
        title: TITLES[n].into(),
        plan_position: n as u32 + 1,
        plan_seconds: None,
        plan_key: None,
        status,
        confidence: None,
        matched_by_planning_center_id: false,
        library,
        candidate: None,
        pair_choices: vec![],
    };
    LibraryPlan {
        enabled: true,
        state: LibraryState::Ready,
        message: None,
        plan_date: Some(service.format("%Y-%m-%d").to_string()),
        setlist: Some(LibrarySetlist {
            id: Some(70),
            title: "Next Sunday".into(),
            date: Some(service.format("%Y-%m-%d").to_string()),
            songs: 3,
        }),
        newest: None,
        songs: vec![
            row(0, PlanMatch::Matched, Some(own(0, key))),
            row(1, PlanMatch::Matched, Some(own(1, "D"))),
            row(2, PlanMatch::Missing, None),
            row(3, PlanMatch::Uncertain, None),
        ],
        playback_only: vec![own(3, "E")],
        chosen: false,
        setlists: vec![],
        stale: false,
        checked_at: None,
    }
}

async fn rig() -> Rig {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let service = (Utc::now() + Span::days(1))
        .date_naive()
        .and_hms_opt(12, 0, 0)
        .unwrap()
        .and_utc();
    let pco = Pco {
        lengths: Arc::new(Mutex::new(
            IDS.iter().map(|id| ((*id).to_string(), 300)).collect(),
        )),
        starts_at: service.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        ..Pco::default()
    };
    let server = axum::Router::new().fallback(answer).with_state(pco.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, server).await;
    });
    let persistent = PersistentSettings {
        integration_modes: IntegrationModes {
            service_source: ServiceSource::PlanningCenter,
            ..IntegrationModes::default()
        },
        timezone: "UTC".into(),
        planning_center: PersistentPlanningCenterSettings {
            app_id: Some("test-app".into()),
            service_type_id: Some("42".into()),
            ..PersistentPlanningCenterSettings::default()
        },
        ..PersistentSettings::default()
    };
    let rt = Runtime::with_pco(
        Arc::new(SettingsService::ephemeral_with_secret(
            persistent,
            Some("test-secret".into()),
        )),
        false,
        PcoOptions {
            memory_tokens: true,
            api_base: Some(Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap()),
            ..PcoOptions::default()
        },
    );
    rt.start().await;
    for _ in 0..1500 {
        if rt.store.snapshot().plan.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(rt.store.snapshot().plan.is_some(), "the plan was not read");
    rt.settings_service
        .change(|s| {
            s.integration_modes.timer_output = TimerOutput::Propresenter;
            s.propresenter.host = "127.0.0.1".into();
        })
        .unwrap();

    let mut host = FakeHost::new();
    for (n, title) in TITLES.iter().enumerate() {
        host = host.with_file(
            "Songs",
            &format!("{title}.pro"),
            &file(title, 1001 + n as u64),
        );
    }
    let host = Arc::new(host);
    let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
    api.wire_screen();
    // A row a person added: the song's own file, in the section.
    let harbour = entry_uuid("Songs", "Harbour.pro");
    let playlist = api.add_playlist(
        "Sunday",
        None,
        vec![
            FakeApi::header_item("Worship", 0.2),
            FakeApi::presentation_item(&harbour, "Harbour", "Full", 0.0),
            FakeApi::header_item("Message", 0.3),
        ],
    );
    rt.propresenter_link
        .set_own_address_check(Arc::new(|_| true));
    rt.propresenter_link.set_local_host_for_test(host.clone());
    let backups = tempfile::tempdir().unwrap();
    let songs = &rt.propresenter_add_songs;
    songs.set_api_for_test(Some(api.clone()));
    songs.set_timing_for_test(Timing::quick());
    songs.set_backup_dir_for_test(backups.path().into());
    songs.set_plan_for_test(Some(library(service, "G")));
    songs.set_stopped_for_for_test(Some(Some(Duration::from_secs(120))));
    let app = build_app(rt.clone(), AppOptions { web_root: None });
    Rig {
        rt,
        app,
        pco,
        api,
        host,
        playlist,
        service,
        _playback: FakePlayback::start().await,
        _backups: backups,
    }
}

impl Rig {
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

    async fn switch(&self, on: bool) {
        let (status, body) = self.call("PUT", LIVE, Some(json!({"enabled": on}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["enabled"], on);
    }

    async fn said(&self) -> String {
        self.call("GET", LIVE, None).await.1.to_string()
    }

    /// A person imports one song by hand, after the header Worship.
    async fn import_by_hand(&self, id: i64) {
        let (status, plan) = self
            .call(
                "POST",
                "/api/v1/propresenter-link/add-songs/preview",
                Some(
                    json!({"setlist_song_ids": [id], "playlist_id": self.playlist,
                    "after_header": "Worship"}),
                ),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{plan}");
        let (status, job) = self
            .call(
                "POST",
                "/api/v1/propresenter-link/add-songs/apply",
                Some(json!({"plan_id": plan["plan_id"]})),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{job}");
        let path = format!(
            "/api/v1/propresenter-link/add-songs/jobs/{}",
            job["job_id"].as_str().unwrap()
        );
        for _ in 0..400 {
            if self.call("GET", &path, None).await.1["state"] != "running" {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the import did not finish");
    }

    fn rows(&self) -> Vec<String> {
        self.rows_of(&self.playlist)
    }

    fn rows_of(&self, playlist: &str) -> Vec<String> {
        self.api
            .stored(playlist)
            .iter()
            .map(|i| {
                let name = i["id"]["name"].as_str().unwrap();
                match i["presentation_info"]["arrangement_name"].as_str() {
                    Some(arrangement) if !arrangement.is_empty() => {
                        format!("{name} [{arrangement}]")
                    }
                    _ => name.to_string(),
                }
            })
            .collect()
    }

    fn writes(&self) -> Vec<(String, String, Value)> {
        self.pco.writes.lock().unwrap().clone()
    }
}

// ---- the tests -------------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_switch_is_off_at_first_and_only_its_own_route_changes_it() {
    let rig = rig().await;
    let (status, body) = rig.call("GET", LIVE, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["enabled"], false);
    assert_eq!(body["state"], "off");
    // Off is not written into the settings file, so a file of an older version and a new one are the same.
    let saved = serde_json::to_value(rig.rt.settings_service.snapshot()).unwrap();
    assert_eq!(saved.get("live_mode"), None);
    let older: PersistentSettings = serde_json::from_value(saved).unwrap();
    assert!(!older.live_mode);
    // The settings page's save cannot switch it on.
    let (_, page) = rig.call("GET", "/api/v1/settings", None).await;
    let mut page = page.get("persistent").cloned().unwrap_or(page);
    page["live_mode"] = json!(true);
    rig.call("PUT", "/api/v1/settings", Some(page)).await;
    assert!(!rig.rt.settings_service.snapshot().live_mode);
    // What is not exactly the switch is refused.
    for wrong in [
        json!({}),
        json!({"enabled": "yes"}),
        json!({"enabled": true, "now": true}),
        json!([true]),
    ] {
        let (status, _) = rig.call("PUT", LIVE, Some(wrong)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    rig.switch(true).await;
    assert!(rig.rt.settings_service.snapshot().live_mode);
    rig.switch(false).await;
    assert!(!rig.rt.settings_service.snapshot().live_mode);
    rig.rt.stop().await;
}

#[tokio::test]
async fn a_week_with_live_mode() {
    let rig = rig().await;
    let start = Utc::now();
    let tick = |s: i64| rig.rt.live_mode_tick_for_test(start + Span::seconds(s));
    let by_hand = ["Worship", "Harbour [Full]", "Message"];

    // Off: nothing.
    tick(0).await;
    tick(61).await;
    assert_eq!(rig.rows(), by_hand);

    // Once by hand, then Live mode adds the rest: Lantern. Not Meadow (not in Playback's setlist) and not Orchard (not surely the plan's),
    // though ProPresenter has a file of both.
    rig.import_by_hand(12).await;
    rig.switch(true).await;
    tick(200).await;
    tick(265).await;
    let first = [
        "Worship",
        "Harbour [Full]",
        "Lantern (1) [Playback]",
        "Harbour (1) [Playback]",
        "Message",
    ];
    assert_eq!(rig.rows(), first, "{}", rig.said().await);
    let said = rig.said().await;
    assert!(said.contains("Ready: 2 songs in ProPresenter."), "{said}");
    assert!(said.contains("“Meadow” is in the service plan"), "{said}");
    assert!(said.contains("“Orchard”"), "{said}");

    // Only the key changes: a new copy in the old one's place. The person's own row of the same song stays.
    rig.rt
        .propresenter_add_songs
        .set_plan_for_test(Some(library(rig.service, "A")));
    tick(300).await;
    tick(365).await;
    let second = [
        "Worship",
        "Harbour [Full]",
        "Lantern (1) [Playback]",
        "Harbour (2) [Playback]",
        "Message",
    ];
    assert_eq!(rig.rows(), second, "{}", rig.said().await);
    let puts = rig.api.puts().len();
    tick(500).await;
    assert_eq!(
        rig.api.puts().len(),
        puts,
        "nothing changed, nothing is done"
    );
    assert!(rig.api.triggers().is_empty(), "no output was touched");

    // Four hours after the last change the lengths go to the plan, once, and only what is surely the plan's.
    let due = 300 + 4 * 3600;
    tick(due - 10).await;
    assert_eq!(rig.writes(), []);
    tick(due + 10).await;
    let writes = rig.writes();
    assert_eq!(writes.len(), 2, "{writes:?} {}", rig.said().await);
    for ((method, path, body), id) in writes.iter().zip(["i1", "i2"]) {
        assert_eq!(method, "PATCH");
        assert!(
            path.ends_with(&format!("/plans/plan-1/items/{id}")),
            "{path}"
        );
        let attributes = body["data"]["attributes"].as_object().unwrap();
        assert_eq!(attributes.len(), 1, "only the length: {body}");
        assert_eq!(attributes["length"], 200);
    }
    tick(due + 3600).await;
    tick(due + 7200).await;
    assert_eq!(rig.writes().len(), 2, "once");
    // The lengths from before are kept for the existing restore.
    let kept = rig
        .rt
        .settings_service
        .snapshot()
        .planning_center_length_undo;
    let kept: Vec<_> = kept
        .iter()
        .map(|u| (u.item_id.as_str(), u.old_length, u.new_length))
        .collect();
    assert_eq!(kept, [("i1", 300, 200), ("i2", 300, 200)]);

    // StagePilot closing is not the person switching it off: what is kept for the next start stays.
    let said = rig.said().await;
    assert!(said.contains("went to Planning Center"), "{said}");
    rig.rt.stop().await;
    tick(due + 7205).await;
    assert_eq!(rig.said().await, said);
}

#[tokio::test]
async fn with_no_import_before_the_songs_go_into_a_new_playlist_and_no_other_is_touched() {
    let rig = rig().await;
    let start = Utc::now();
    let tick = |s: i64| rig.rt.live_mode_tick_for_test(start + Span::seconds(s));
    let names = || async {
        let listed = rig.api.playlists().await.unwrap();
        listed
            .into_iter()
            .map(|p| (p.name, p.uuid))
            .collect::<Vec<_>>()
    };
    let (before, rows) = (names().await, rig.rows());
    rig.switch(true).await;
    tick(0).await;
    tick(61).await;
    let after = names().await;
    assert_eq!(after.len(), before.len() + 1, "{}", rig.said().await);
    let (name, id) = after.iter().find(|p| !before.contains(p)).unwrap();
    assert!(name.ends_with(" (StagePilot)"), "{name}");
    assert_eq!(
        rig.rows_of(id),
        ["Harbour (1) [Playback]", "Lantern (1) [Playback]"],
        "{}",
        rig.said().await
    );
    assert_eq!(rig.rows(), rows, "the person's playlist stays as it was");
    let said = rig.said().await;
    assert!(
        said.contains(&format!("in the playlist “{name}”")),
        "{said}"
    );
    // Nothing changed: no second one.
    tick(200).await;
    tick(400).await;
    assert_eq!(names().await.len(), after.len());
    assert!(rig.api.triggers().is_empty(), "no output was touched");
    rig.rt.stop().await;
}

#[tokio::test]
async fn the_first_run_waits_for_a_service_plan_that_takes_a_while_to_come() {
    let rig = rig().await;
    let start = Utc::now();
    let tick = |s: i64| rig.rt.live_mode_tick_for_test(start + Span::seconds(s));
    let before = rig.api.playlists().await.unwrap();
    rig.switch(true).await;
    rig.pco.slow_ms.store(1500, Ordering::SeqCst);
    tick(0).await;
    // One run, with no later one that could make up for it.
    tick(61).await;
    let said = rig.said().await;
    assert!(!said.contains("A song is playing"), "{said}");
    let after = rig.api.playlists().await.unwrap();
    let new = after
        .iter()
        .find(|p| !before.iter().any(|b| b.uuid == p.uuid))
        .expect("a playlist of its own");
    assert_eq!(
        rig.rows_of(&new.uuid),
        ["Harbour (1) [Playback]", "Lantern (1) [Playback]"],
        "{said}"
    );
    rig.rt.stop().await;
}

#[tokio::test]
async fn the_countdown_goes_on_after_a_song_unless_a_person_says_so() {
    const COUNTDOWN: &str = "/api/v1/propresenter/countdown";
    let rig = rig().await;
    let (_, body) = rig.call("GET", COUNTDOWN, None).await;
    assert_eq!(body, json!({"keep_counting": true}));
    let saved = serde_json::to_value(rig.rt.settings_service.snapshot()).unwrap();
    assert_eq!(saved.get("stop_countdown_with_song"), None);
    for wrong in [json!({}), json!({"keep_counting": 1}), json!([])] {
        let (status, _) = rig.call("PUT", COUNTDOWN, Some(wrong)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let past_zero = |rt: &Runtime| {
        rt.store.mutate(|s| {
            s.timer = serde_json::from_value(json!({"status": "running", "duration_seconds": 100,
                "started_at": Utc::now() - Span::seconds(110), "position_seconds": 0.0}))
            .unwrap();
        });
    };
    past_zero(&rig.rt);
    rig.rt
        .state_service
        .stop_timer_at(110.0, "playback_api")
        .await;
    assert!(rig.rt.store.snapshot().timer.song_over);
    // The song is over for everything that waits for it: an import by hand goes through.
    rig.import_by_hand(12).await;
    assert!(rig.rows().iter().any(|r| r == "Lantern (1) [Playback]"));

    let (_, body) = rig
        .call("PUT", COUNTDOWN, Some(json!({"keep_counting": false})))
        .await;
    assert_eq!(body, json!({"keep_counting": false}));
    // Another save from an older window does not switch it back.
    let (_, page) = rig.call("GET", "/api/v1/settings", None).await;
    let mut page = page.get("persistent").cloned().unwrap_or(page);
    page.as_object_mut()
        .unwrap()
        .remove("stop_countdown_with_song");
    rig.call("PUT", "/api/v1/settings", Some(page)).await;
    assert!(rig.rt.settings_service.snapshot().stop_countdown_with_song);
    past_zero(&rig.rt);
    rig.rt
        .state_service
        .stop_timer_at(110.0, "playback_api")
        .await;
    assert!(!rig.rt.store.snapshot().timer.song_over);
    rig.rt.stop().await;
}

#[tokio::test]
async fn nothing_is_done_in_the_service_window() {
    let rig = rig().await;
    rig.import_by_hand(12).await;
    rig.switch(true).await;
    let before = rig.rows();
    for minutes in [0, 2, 30, 60] {
        rig.rt
            .live_mode_tick_for_test(rig.service + Span::minutes(minutes))
            .await;
    }
    assert_eq!(rig.rows(), before);
    assert_eq!(rig.writes(), []);
    let said = rig.said().await;
    assert!(said.contains("Waiting until the service is over"), "{said}");
    rig.rt.stop().await;
}

/// The last changes before a service count too: Live mode goes on until it starts.
#[tokio::test]
async fn a_change_in_the_last_hour_before_the_service_still_goes_in() {
    let rig = rig().await;
    rig.switch(true).await;
    for minutes in [20, 18] {
        rig.rt
            .live_mode_tick_for_test(rig.service - Span::minutes(minutes))
            .await;
    }
    let said = rig.said().await;
    assert!(said.contains("Ready: 2 songs in ProPresenter"), "{said}");
    rig.rt.stop().await;
}

#[tokio::test]
async fn a_persons_import_names_the_songs_that_are_not_in_the_setlist_and_still_takes_them() {
    let rig = rig().await;
    let preview = "/api/v1/propresenter-link/add-songs/preview";
    let ask =
        |titles: Value| json!({"titles": titles, "playlist_id": rig.playlist, "place": "end"});
    let (status, plan) = rig
        .call("POST", preview, Some(ask(json!(["Harbour", "Meadow"]))))
        .await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(plan["not_in_setlist"], json!(["Meadow"]));
    assert_eq!(plan["songs"][1]["action"], "as_is");
    assert_eq!(plan["can_apply"], true);
    let (_, plan) = rig
        .call("POST", preview, Some(ask(json!(["Harbour"]))))
        .await;
    assert_eq!(plan.get("not_in_setlist"), None);
    rig.rt.stop().await;
}

/// AG-40: a file that was imported only as a key lies beside the song, whose own file has another name. Live mode takes the song without
/// asking which, and it never imports a key by itself.
#[tokio::test]
async fn a_key_file_is_no_song_for_live_mode() {
    let rig = rig().await;
    let lantern = file("Lantern", 1002);
    let put = |name: &str, bytes| rig.host.change_file("Songs", name, bytes);
    put("Lantern.pro", None);
    put("Lantern Acoustic.pro", Some(lantern.clone()));
    put("Lantern (StagePilot key, 2 lines).pro", Some(lantern));
    let start = Utc::now();
    rig.switch(true).await;
    for s in [0, 65] {
        rig.rt
            .live_mode_tick_for_test(start + Span::seconds(s))
            .await;
    }
    let said = rig.said().await;
    assert!(said.contains("Ready: 2 songs in ProPresenter"), "{said}");
    assert!(!said.contains("StagePilot key"), "{said}");
    let made = rig.host.files_of("Playback");
    let made: Vec<&str> = made.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(made, ["Harbour (1).pro", "Lantern Acoustic (1).pro"]);
    assert!(rig.host.import_requests().is_empty());
}
