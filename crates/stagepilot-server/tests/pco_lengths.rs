//! HTTP tests of the Planning Center length routes (`/api/v1/playback-api/planning-center-lengths/*`)
//! against a fake Planning Center server (B5). The routes were hard-coded 503 stubs in rc.4.
//!
//! The fake speaks just enough of the Services API: service types, one plan with four songs,
//! plan times, items, and `PATCH` of one item's length. Its item lengths are the "remote" state, so
//! the tests can assert what was really written and what restore put back.

use axum::body::Body;
use axum::extract::{ConnectInfo, Request as AxumRequest, State};
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use stagepilot_core::config::{IntegrationModes, ServiceSource, SetlistId};
use stagepilot_core::settings::{
    PersistentPlanningCenterSettings, PersistentSettings, SettingsService,
};
use stagepilot_core::state::ConnectionStatus;
use stagepilot_pco::runtime::PcoOptions;
use stagepilot_playback::testkit::FakePlayback;
use stagepilot_server::{build_app, AppOptions, Runtime};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tower::ServiceExt;
use url::Url;

#[path = "support/agent.rs"]
mod agent;

const PCO_CANARY: &str = "CANARY_AGENT_LENGTHS_PCO_SECRET";
const BASE: &str = "/api/v1/playback-api/planning-center-lengths";
/// Measured Playback lengths and the lengths Planning Center holds now, per song.
/// 279.53 -> 280, 265.85 -> 266 (already 266), 260.17 -> 260, 410.83 -> 411.
const MEASURED: [f64; 4] = [279.53, 265.85, 260.17, 410.83];
const PLAN_LENGTHS: [i64; 4] = [275, 266, 250, 400];
const IDS: [&str; 4] = ["i1", "i2", "i3", "i4"];

// ---- fake Planning Center ----------------------------------------------------------------------

#[derive(Clone, Default)]
struct Fake {
    /// Remote item lengths.
    lengths: Arc<Mutex<BTreeMap<String, i64>>>,
    /// `(method, path)` log.
    log: Arc<Mutex<Vec<(String, String)>>>,
    /// Status every request answers with instead of normal service when set.
    fail: Arc<Mutex<Option<u16>>>,
    /// A console edit visible to the per-item GET, but not the earlier plan preview.
    conflict_on_item_read: Arc<Mutex<Option<(&'static str, i64)>>>,
    /// Starts of the plan: tomorrow at noon UTC (so it is always inside the look-ahead window).
    starts_at: String,
}

fn item(id: &str, title: &str, sequence: i64, length: i64) -> Value {
    json!({"type": "Item", "id": id, "vendor_private": PCO_CANARY,
        "attributes": {"title": title, "item_type": "song", "sequence": sequence, "length": length},
        "relationships": {"song": {"data": {"type": "Song", "id": format!("s-{id}")}}}})
}

async fn fake_handler(State(fake): State<Fake>, request: AxumRequest) -> Response {
    let method = request.method().to_string();
    let path = request.uri().path().to_string();
    fake.log
        .lock()
        .unwrap()
        .push((method.clone(), path.clone()));
    let respond = |status: u16, body: Value| {
        Response::builder()
            .status(status)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    if let Some(status) = *fake.fail.lock().unwrap() {
        return respond(status, json!({"errors": []}));
    }
    let page = |data: Vec<Value>| json!({"data": data, "meta": {"total_count": null}});
    if path.ends_with("/service_types") {
        return respond(
            200,
            page(vec![
                json!({"type": "ServiceType", "id": "42", "attributes": {"name": "Weekend", "sequence": 1}}),
                json!({"type": "ServiceType", "id": "7", "attributes": {"name": "Other", "sequence": 2}}),
                json!({"type": "ServiceType", "id": "9", "attributes": {"name": "Old", "sequence": 3,
                    "archived_at": "2026-01-01T00:00:00Z"}}),
            ]),
        );
    }
    if path.contains("/service_types/42/plans") && path.ends_with("/plans") {
        return respond(
            200,
            page(vec![json!({"type": "Plan", "id": "plan-1",
                "attributes": {"title": "Sunday", "dates": "", "sort_date": null}})]),
        );
    }
    if path.ends_with("/plan_times") {
        return respond(
            200,
            page(vec![json!({"type": "PlanTime", "id": "t1",
                "attributes": {"starts_at": fake.starts_at, "time_type": "service", "name": ""}})]),
        );
    }
    if path.ends_with("/items") {
        let lengths = fake.lengths.lock().unwrap().clone();
        return respond(
            200,
            page(
                IDS.iter()
                    .enumerate()
                    .map(|(i, id)| item(id, &format!("Song {i}"), i as i64 + 1, lengths[*id]))
                    .collect(),
            ),
        );
    }
    if let Some(id) = path
        .rsplit("/items/")
        .next()
        .filter(|_| path.contains("/items/"))
    {
        let id = id.to_string();
        if method == "PATCH" {
            let bytes = request.into_body().collect().await.unwrap().to_bytes();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            let length = body["data"]["attributes"]["length"].as_i64().unwrap();
            fake.lengths.lock().unwrap().insert(id.clone(), length);
        }
        if method == "GET" {
            let mut conflict = fake.conflict_on_item_read.lock().unwrap();
            if conflict.as_ref().is_some_and(|(target, _)| *target == id) {
                let (_, edited) = conflict.take().unwrap();
                fake.lengths.lock().unwrap().insert(id.clone(), edited);
            }
        }
        let length = fake.lengths.lock().unwrap()[&id];
        let n = IDS.iter().position(|i| *i == id).unwrap();
        return respond(
            200,
            json!({"data": item(&id, &format!("Song {n}"), n as i64 + 1, length)}),
        );
    }
    respond(404, json!({}))
}

async fn start_fake() -> (Fake, Url) {
    let tomorrow = Utc::now() + ChronoDuration::days(1);
    let fake = Fake {
        lengths: Arc::new(Mutex::new(
            IDS.iter()
                .zip(PLAN_LENGTHS)
                .map(|(id, length)| ((*id).to_string(), length))
                .collect(),
        )),
        starts_at: tomorrow.format("%Y-%m-%dT12:00:00Z").to_string(),
        ..Fake::default()
    };
    let app = axum::Router::new()
        .fallback(fake_handler)
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (
        fake,
        Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap(),
    )
}

// ---- the application under test ----------------------------------------------------------------

struct Rig {
    router: axum::Router,
    runtime: Arc<Runtime>,
    fake: Fake,
    /// A connected Playback whose heartbeat matches the saved scan, so the scan is not stale.
    playback: FakePlayback,
}

async fn rig() -> Rig {
    rig_with(|_| {}).await
}

/// The same rig with the saved Playback settings adjusted first (the person's skips and pairs).
async fn rig_with(tune: impl FnOnce(&mut stagepilot_core::config::PlaybackApiSettings)) -> Rig {
    let (fake, api) = start_fake().await;
    let mut persistent = PersistentSettings {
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
    persistent.playback_api.song_order = vec![11, 12, 13, 14];
    persistent.playback_api.song_lengths = MEASURED.iter().map(|l| Some(*l)).collect();
    persistent.playback_api.captured_at = Some(Utc::now());
    persistent.playback_api.captured_version = Some(1);
    persistent.playback_api.setlist_id = Some(SetlistId::Int(5));
    tune(&mut persistent.playback_api);
    let service = Arc::new(SettingsService::ephemeral_with_secret(
        persistent,
        Some(PCO_CANARY.into()),
    ));
    let options = PcoOptions {
        memory_tokens: true,
        api_base: Some(api),
        ..PcoOptions::default()
    };
    let runtime = Runtime::with_pco(service, false, options);
    runtime.start().await;
    // The real Planning Center plugin reads the plan (and re-reads it after a write) from the fake.
    for _ in 0..1500 {
        let state = runtime.store.snapshot();
        if state.planning_center_status == ConnectionStatus::Connected && state.plan.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        runtime.store.snapshot().plan.is_some(),
        "the plan was not loaded"
    );
    let playback = FakePlayback::start().await;
    playback.auto_beat(Duration::from_millis(50));
    {
        let mut state = playback.state.lock().unwrap();
        state.songs = vec![11, 12, 13, 14];
        state.song = 11;
        state.version = 1;
    }
    let rig = Rig {
        router: build_app(runtime.clone(), AppOptions { web_root: None }),
        runtime,
        fake,
        playback,
    };
    rig.connect_playback().await;
    rig
}

impl Rig {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let builder = Request::builder().method(method).uri(path);
        let mut request = match body {
            Some(b) => builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(b.to_string())),
            None => builder.body(Body::empty()),
        }
        .unwrap();
        let peer: SocketAddr = "127.0.0.1:50000".parse().unwrap();
        request.extensions_mut().insert(ConnectInfo(peer));
        let response = self.router.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes();
        (
            parts.status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// Point Playback at the fake and wait until the saved scan is confirmed by a heartbeat.
    async fn connect_playback(&self) {
        let (code, body) = self
            .call(
                "PUT",
                "/api/v1/playback-api/settings",
                Some(
                    json!({"enabled": true, "host": "127.0.0.1", "port": self.playback.port,
                    "auto_scan": false, "fast_transport": true}),
                ),
            )
            .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        for _ in 0..1500 {
            let (_, status) = self.call("GET", "/api/v1/playback-api/status", None).await;
            if status["connected"] == true && status["stale"] == false {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let (_, status) = self.call("GET", "/api/v1/playback-api/status", None).await;
        panic!("Playback never confirmed the saved scan: {status}");
    }

    fn remote(&self, id: &str) -> i64 {
        self.fake.lengths.lock().unwrap()[id]
    }

    fn patches(&self) -> usize {
        self.fake
            .log
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == "PATCH")
            .count()
    }

    async fn choose(&self) {
        let (code, body) = self
            .call(
                "PUT",
                &format!("{BASE}/category"),
                Some(json!({"service_type_id": "42"})),
            )
            .await;
        assert_eq!(code, StatusCode::OK, "{body}");
    }

    async fn preview(&self) -> Value {
        let (code, body) = self.call("POST", &format!("{BASE}/preview"), None).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        body
    }
}

// ---- tests -------------------------------------------------------------------------------------

#[tokio::test]
async fn categories_lists_the_active_service_types() {
    let r = rig().await;
    let (code, body) = r.call("GET", &format!("{BASE}/categories"), None).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let mut ids: Vec<&str> = body
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, ["42", "7"], "archived service types are not offered");
    let weekend = body
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "42")
        .unwrap();
    assert_eq!(
        weekend,
        &json!({"id": "42", "name": "Weekend", "sequence": 1, "archived": false})
    );
}

#[tokio::test]
async fn choosing_a_category_is_saved_in_the_playback_settings() {
    let r = rig().await;
    let (code, body) = r
        .call(
            "PUT",
            &format!("{BASE}/category"),
            Some(json!({"service_type_id": "7"})),
        )
        .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(body["planning_center_update_service_type_id"], "7");
    let saved = r.runtime.settings_service.snapshot().playback_api;
    assert_eq!(
        saved.planning_center_update_service_type_id.as_deref(),
        Some("7")
    );
    // The running Playback plugin sees it too (the scan key and the status use it).
    assert_eq!(
        r.runtime
            .playback
            .config()
            .planning_center_update_service_type_id
            .as_deref(),
        Some("7")
    );
}

#[tokio::test]
async fn choosing_an_unknown_or_archived_category_is_a_409() {
    let r = rig().await;
    for id in ["nope", "9"] {
        let (code, body) = r
            .call(
                "PUT",
                &format!("{BASE}/category"),
                Some(json!({"service_type_id": id})),
            )
            .await;
        assert_eq!(code, StatusCode::CONFLICT, "{id}: {body}");
        assert_eq!(
            body,
            json!({"detail": "Choose an available Planning Center category."})
        );
    }
    let saved = r.runtime.settings_service.snapshot().playback_api;
    assert_eq!(saved.planning_center_update_service_type_id, None);
}

#[tokio::test]
async fn preview_shows_each_song_with_the_rounded_measured_length() {
    let r = rig().await;
    r.choose().await;
    let preview = r.preview().await;
    assert_eq!(preview["category"], "Weekend");
    assert_eq!(preview["plan_title"], "Sunday");
    assert!(!preview["token"].as_str().unwrap().is_empty());
    let rows: Vec<(i64, i64, &str)> = preview["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["old_length"].as_i64().unwrap(),
                i["new_length"].as_i64().unwrap(),
                i["status"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (275, 280, "updated"),
            (266, 266, "skipped"),
            (250, 260, "updated"),
            (400, 411, "updated"),
        ]
    );
    assert_eq!(preview["items"][1]["reason"], "Already the same.");
    assert_eq!(r.patches(), 0, "a preview never writes");
}

/// The Update Services window must open when the song times are done (or the scan has none), so the order and the song names can still be
/// offered: the PREVIEW answers 200 in those two cases. The CONFIRM stays as strict as ever and writes nothing.
#[tokio::test]
async fn the_preview_opens_when_the_lengths_are_already_applied_but_the_confirm_is_still_refused() {
    let r = rig().await;
    r.choose().await;
    let preview = r.preview().await;
    let token = preview["token"].as_str().unwrap().to_string();
    let (code, body) = r
        .call(
            "POST",
            &format!("{BASE}/confirm"),
            Some(json!({"token": token, "confirm": true})),
        )
        .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert!(r.runtime.playback.lengths_applied());
    let writes = r.patches();
    // A new preview now answers (it names the plan and its rows) ...
    let again = r.preview().await;
    assert_eq!(again["plan_title"], "Sunday", "{again}");
    // ... but the old reason still refuses to write, with its words.
    let (code, body) = r
        .call(
            "POST",
            &format!("{BASE}/confirm"),
            Some(json!({"token": again["token"], "confirm": true})),
        )
        .await;
    assert_eq!(code, StatusCode::CONFLICT, "{body}");
    assert!(
        body["detail"]
            .as_str()
            .unwrap()
            .contains("already has these lengths"),
        "{body}"
    );
    assert_eq!(r.patches(), writes, "nothing was written");
}

#[tokio::test]
async fn the_preview_opens_when_the_scan_has_no_lengths_but_the_confirm_is_still_refused() {
    let r = rig_with(|c| c.song_lengths = vec![None; 4]).await;
    r.choose().await;
    let preview = r.preview().await;
    assert_eq!(preview["plan_title"], "Sunday", "{preview}");
    assert!(
        preview["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["status"] != "updated"),
        "{preview}"
    );
    let (code, body) = r
        .call(
            "POST",
            &format!("{BASE}/confirm"),
            Some(json!({"token": preview["token"], "confirm": true})),
        )
        .await;
    assert_eq!(code, StatusCode::CONFLICT, "{body}");
    assert!(
        body["detail"].as_str().unwrap().contains("no song lengths"),
        "{body}"
    );
    assert_eq!(r.patches(), 0);
}

#[tokio::test]
async fn confirm_with_the_wrong_token_is_a_409_and_writes_nothing() {
    let r = rig().await;
    r.choose().await;
    r.preview().await;
    let (code, body) = r
        .call(
            "POST",
            &format!("{BASE}/confirm"),
            Some(json!({"token": "not-the-token", "confirm": true})),
        )
        .await;
    assert_eq!(code, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body,
        json!({"detail": "The scan or Playback changed. Preview the plan again."})
    );
    assert_eq!(r.patches(), 0);
}

#[tokio::test]
async fn confirm_without_a_preview_is_a_409() {
    let r = rig().await;
    r.choose().await;
    let (code, body) = r
        .call(
            "POST",
            &format!("{BASE}/confirm"),
            Some(json!({"token": "x", "confirm": true})),
        )
        .await;
    assert_eq!(code, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Preview the plan again before updating."})
    );
}

#[tokio::test]
async fn confirm_writes_the_new_lengths_with_undo_data_and_restore_puts_them_back() {
    let r = rig().await;
    r.choose().await;
    let preview = r.preview().await;
    let token = preview["token"].as_str().unwrap();

    let (code, body) = r
        .call(
            "POST",
            &format!("{BASE}/confirm"),
            Some(json!({"token": token, "confirm": true})),
        )
        .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(body["planning_center_lengths"]["operation"], "update");
    assert_eq!(body["planning_center_lengths"]["status"], "done");
    assert_eq!(body["planning_center_undo_available"], true);
    assert_eq!(
        [
            r.remote("i1"),
            r.remote("i2"),
            r.remote("i3"),
            r.remote("i4")
        ],
        [280, 266, 260, 411]
    );
    assert_eq!(
        r.patches(),
        3,
        "the song that already matched is not written"
    );
    let undo = r
        .runtime
        .settings_service
        .snapshot()
        .planning_center_length_undo;
    let mut recorded: Vec<(&str, i64, i64)> = undo
        .iter()
        .map(|u| (u.item_id.as_str(), u.old_length, u.new_length))
        .collect();
    recorded.sort_unstable();
    assert_eq!(
        recorded,
        [("i1", 275, 280), ("i3", 250, 260), ("i4", 400, 411)]
    );
    // This scan is now written: the next preview is refused until the songs are scanned again.
    assert!(
        r.runtime.playback.lengths_applied(),
        "{:?} / {:?}",
        r.runtime.playback.config().lengths_applied_key,
        body["planning_center_lengths"]
    );

    let (code, body) = r
        .call(
            "POST",
            &format!("{BASE}/restore"),
            Some(json!({"confirm": true})),
        )
        .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(body["planning_center_lengths"]["operation"], "restore");
    assert_eq!(body["planning_center_lengths"]["status"], "done");
    assert_eq!(
        [
            r.remote("i1"),
            r.remote("i2"),
            r.remote("i3"),
            r.remote("i4")
        ],
        PLAN_LENGTHS
    );
    assert_eq!(body["planning_center_undo_available"], false);
    assert!(r
        .runtime
        .settings_service
        .snapshot()
        .planning_center_length_undo
        .is_empty());
}

#[tokio::test]
async fn planning_center_errors_are_reported_as_what_they_are() {
    let r = rig().await;
    r.choose().await;
    // The account may not read: 403 with the "not allowed" text, for every route that reads.
    *r.fake.fail.lock().unwrap() = Some(403);
    let (code, body) = r.call("GET", &format!("{BASE}/categories"), None).await;
    assert_eq!(code, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        body["detail"],
        stagepilot_pco::lengths::DENIED_MESSAGE,
        "{body}"
    );
    let (code, body) = r.call("POST", &format!("{BASE}/preview"), None).await;
    assert_eq!(code, StatusCode::FORBIDDEN, "{body}");
    // A Planning Center outage is "try again later", not a stub: the same request works again
    // as soon as Planning Center does.
    *r.fake.fail.lock().unwrap() = Some(500);
    let (code, body) = r.call("GET", &format!("{BASE}/categories"), None).await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(body["detail"].as_str().unwrap().contains("Try again later"));
    let (code, _) = r.call("POST", &format!("{BASE}/preview"), None).await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE);
    *r.fake.fail.lock().unwrap() = None;
    let (code, body) = r.call("GET", &format!("{BASE}/categories"), None).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    r.preview().await;
}

#[tokio::test]
async fn a_hand_pair_and_a_skip_decide_which_plan_song_gets_each_length_and_undo_puts_them_back() {
    // The person paired plan song 1 (i1) with Playback's third song and skipped plan song 2 (i2, no track in
    // Playback). Playback's fourth song is left over. The undecided songs follow in place: i3 gets the first
    // Playback song, i4 the second.
    let r = rig_with(|settings| {
        settings.paired_song_ids.insert("i1".into(), 13);
        settings.skipped_plan_song_ids = vec!["i2".into()];
    })
    .await;
    r.choose().await;
    let preview = r.preview().await;
    let rows: Vec<(String, i64)> = preview["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["status"].as_str().unwrap().to_string(),
                i["new_length"].as_i64().unwrap_or(-1),
            )
        })
        .collect();
    assert_eq!(rows[0], ("updated".into(), 260), "{preview}");
    assert_eq!(rows[1].0, "skipped", "{preview}");
    assert_eq!(rows[2], ("updated".into(), 280), "{preview}");
    assert_eq!(rows[3], ("updated".into(), 266), "{preview}");
    let token = preview["token"].as_str().unwrap();
    let (code, body) = r
        .call(
            "POST",
            &format!("{BASE}/confirm"),
            Some(json!({"token": token, "confirm": true})),
        )
        .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(
        [
            r.remote("i1"),
            r.remote("i2"),
            r.remote("i3"),
            r.remote("i4")
        ],
        [260, 266, 280, 266],
        "the length of Playback's third song went to plan song 1"
    );
    let (code, body) = r
        .call(
            "POST",
            &format!("{BASE}/restore"),
            Some(json!({"confirm": true})),
        )
        .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(
        [
            r.remote("i1"),
            r.remote("i2"),
            r.remote("i3"),
            r.remote("i4")
        ],
        PLAN_LENGTHS,
        "the undo restores the paired plan song too"
    );
}

#[tokio::test]
async fn a_preview_made_before_a_pair_changed_is_refused() {
    let r = rig().await;
    r.choose().await;
    let preview = r.preview().await;
    let token = preview["token"].as_str().unwrap().to_string();
    let mut pairs = BTreeMap::new();
    pairs.insert("i1".to_string(), 13_i64);
    r.runtime.playback.save_pairs(pairs).await.unwrap();
    let (code, body) = r
        .call(
            "POST",
            &format!("{BASE}/confirm"),
            Some(json!({"token": token, "confirm": true})),
        )
        .await;
    assert_eq!(code, StatusCode::CONFLICT, "{body}");
    assert_eq!(r.patches(), 0);
}

const LENGTHS_STEP: &str = "update_planning_center_song_lengths";

#[tokio::test]
async fn agent_lengths_preview_writes_only_its_items_and_undo_restores_exactly_once() {
    let r = rig().await;
    let (cookie, bearer) = agent::token(&r.router, &r.runtime, "propose").await;
    let mut settings = r.runtime.settings_service.snapshot();
    // One older write to a different item, and an older write to a target item. Agent undo
    // restores the value this proposal saw, and never consumes either older dashboard record.
    for (id, old, new) in [("i1", 269, 275), ("i2", 255, 266)] {
        settings.planning_center_length_undo.push(
            stagepilot_core::settings::PlanningCenterLengthUndo {
                service_type_id: "42".into(),
                plan_id: "plan-1".into(),
                item_id: id.into(),
                title: id.into(),
                old_length: old,
                new_length: new,
                written_at: Utc::now() - ChronoDuration::days(1),
                pending_from_length: None,
            },
        );
    }
    let initial_undo = settings.planning_center_length_undo.clone();
    r.runtime.settings_service.save(settings).unwrap();
    let (code, preview) = agent::tool(
        &r.router,
        &bearer,
        "get_planning_center_lengths_status",
        json!({}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{preview}");
    assert_eq!(preview["change_count"], 3);
    assert_eq!(preview["items"][0]["old_seconds"], 275);
    assert_eq!(preview["items"][0]["new_seconds"], 280);
    // Off: nothing is made and nothing is written to Planning Center.
    agent::allow(&r.router, &cookie, false).await;
    let (code, off) = agent::propose(
        &r.router,
        &bearer,
        LENGTHS_STEP,
        json!({"category_id":"42"}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{off}");
    assert_eq!(
        (off["started"].clone(), off["mcp_actions"].clone()),
        (json!(false), json!("off"))
    );
    assert_eq!(r.patches(), 0);
    agent::allow(&r.router, &cookie, true).await;
    let (code, made) = agent::propose(
        &r.router,
        &bearer,
        LENGTHS_STEP,
        json!({"category_id":"42"}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{made}");
    // The song-length write is part of what the switch allows: it runs at once, with the same checked preview.
    assert_eq!(made["ran_automatically"], true);
    assert!(made["steps"][0]["summary"]
        .as_str()
        .unwrap()
        .contains("This changes the lengths saved in Planning Center"));
    assert_eq!(made["steps"][0]["changes"].as_array().unwrap().len(), 3);
    let id = agent::approve(&r.router, &cookie, &made).await;
    let view = agent::finish(&r.router, &cookie, &id).await;
    assert_eq!(view["status"], "done", "{view}");
    assert_eq!(view["steps"][0]["result"]["undo_available"], true);
    assert_eq!(
        [
            r.remote("i1"),
            r.remote("i2"),
            r.remote("i3"),
            r.remote("i4")
        ],
        [280, 266, 260, 411]
    );
    assert_eq!(r.patches(), 3);
    let path = format!("{}/proposals/{id}/undo", agent::ADMIN);
    let (code, refused) = agent::request(
        &r.router,
        "POST",
        &path,
        Some(&cookie),
        Some(&bearer),
        Value::Null,
    )
    .await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
    assert_eq!(r.patches(), 3);
    let undo = || agent::request(&r.router, "POST", &path, Some(&cookie), None, Value::Null);
    let (code, restored) = undo().await;
    assert_eq!(code, StatusCode::OK, "{restored}");
    assert_eq!(restored["items"].as_array().unwrap().len(), 3);
    assert_eq!(undo().await.0, StatusCode::CONFLICT);
    assert_eq!(
        [
            r.remote("i1"),
            r.remote("i2"),
            r.remote("i3"),
            r.remote("i4")
        ],
        PLAN_LENGTHS
    );
    assert_eq!(r.patches(), 6);
    let undo_left = r
        .runtime
        .settings_service
        .snapshot()
        .planning_center_length_undo;
    assert_eq!(undo_left.len(), 2);
    assert!(initial_undo.iter().all(|item| undo_left.contains(item)));
    let final_view = agent::tool(&r.router, &bearer, "get_proposal", json!({"id":id}))
        .await
        .1;
    assert_eq!(final_view["steps"][0]["result"]["undo_available"], false);
    let audit = agent::request(
        &r.router,
        "GET",
        &format!("{}/audit", agent::ADMIN),
        Some(&cookie),
        None,
        Value::Null,
    )
    .await
    .1;
    let all = json!([preview, made, view, restored, refused, final_view, audit]).to_string();
    assert!(!all.contains(PCO_CANARY) && !all.contains(bearer.trim_start_matches("Bearer ")));
    // The approved request is journaled as the person's decision (then as changed afterwards, as
    // they undid it) and never as something they did by hand.
    let mut journal = r.runtime.agent_journal_for_test();
    for _ in 0..100 {
        if !journal.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        journal = r.runtime.agent_journal_for_test();
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        r.runtime.agent_journal_for_test(),
        [(
            "agent_proposal".to_string(),
            "update_planning_center_song_lengths".to_string(),
            "undone".to_string()
        )]
    );
}

#[tokio::test]
async fn agent_lengths_conflict_at_the_per_item_check_does_not_overwrite_the_edit() {
    let r = rig_with(|config| config.song_lengths[1..].fill(None)).await;
    let (cookie, bearer) = agent::token(&r.router, &r.runtime, "propose").await;
    // The edit lands at the per-item check, which happens only when the step runs (the preview does not read items).
    *r.fake.conflict_on_item_read.lock().unwrap() = Some(("i1", 289));
    let (code, made) = agent::propose(&r.router, &bearer, LENGTHS_STEP, json!({})).await;
    assert_eq!(code, StatusCode::OK, "{made}");
    let id = agent::approve(&r.router, &cookie, &made).await;
    let view = agent::finish(&r.router, &cookie, &id).await;
    assert_eq!(view["status"], "failed", "{view}");
    let shown = &view["steps"][0]["result"];
    assert_eq!(shown["undo_available"], false);
    assert!(
        shown["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["title"] == "Song 0"
                && i["status"] == "skipped"
                && i["reason"].as_str().unwrap().contains("Someone changed")),
        "{view}"
    );
    assert_eq!(r.remote("i1"), 289);
    assert_eq!(r.patches(), 0);
}

#[tokio::test]
async fn agent_length_reads_do_not_invalidate_the_dashboards_preview_token() {
    let r = rig().await;
    let before = r.preview().await;
    let (_, reader) = agent::token(&r.router, &r.runtime, "read").await;
    let (code, preview) = agent::tool(
        &r.router,
        &reader,
        "get_planning_center_lengths_status",
        json!({}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{preview}");
    assert_eq!(preview["change_count"], 3);
    assert_eq!(r.patches(), 0);
    let (code, dashboard) = r
        .call(
            "POST",
            &format!("{BASE}/confirm"),
            Some(json!({"token":before["token"], "confirm":true})),
        )
        .await;
    assert_eq!(code, StatusCode::OK, "{dashboard}");
    assert_eq!(r.patches(), 3);
    // A person confirming the lengths on the dashboard is one journal row.
    for _ in 0..100 {
        if !r.runtime.agent_journal_for_test().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        r.runtime.agent_journal_for_test(),
        [(
            "dashboard".to_string(),
            "update_planning_center_song_lengths".to_string(),
            "manual".to_string()
        )]
    );
}
