//! The world for the song order and Planning Center plan item tests: a fake Planning Center server that keeps a plan's
//! items in order (and records every request, so a test can prove what was and was not sent), a fake Playback Library
//! Link helper, the fake Playback API, and an AI access. Fakes only; no rig, no real service.
#![allow(dead_code)]

use axum::body::Body;
use axum::extract::{ConnectInfo, Request as AxumRequest, State};
use axum::http::{header, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::{Duration as ChronoDuration, NaiveDate, Utc};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use stagepilot_core::config::{IntegrationModes, ServiceSource};
use stagepilot_core::settings::{
    PersistentPlanningCenterSettings, PersistentSettings, SettingsService,
};
use stagepilot_core::state::ConnectionStatus;
use stagepilot_pco::runtime::PcoOptions;
use stagepilot_playback::testkit::FakePlayback;
use stagepilot_server::playback_library::note_in_use;
use stagepilot_server::{build_app, AppOptions, Runtime};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tower::ServiceExt;
use url::Url;

#[path = "agent.rs"]
pub mod agent;

pub const PCO_CANARY: &str = "CANARY_ORDER_PCO_SECRET";
pub const LIBRARY_KEY: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCdE";
pub const PLAN: &str = "plan-1";
pub const OTHER_PLAN: &str = "plan-2";

// ---- the fake Planning Center ---------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct NoteRow {
    pub id: String,
    pub category: String,
    pub content: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub length: Option<i64>,
    pub song: Option<String>,
    pub description: Option<String>,
    pub key_id: Option<String>,
    pub key_name: Option<String>,
    pub arrangement: Option<String>,
    pub notes: Vec<NoteRow>,
}

pub fn row(id: &str, title: &str, kind: &str, length: Option<i64>) -> Row {
    Row {
        id: id.into(),
        title: title.into(),
        kind: kind.into(),
        length,
        song: (kind == "song").then(|| format!("s-{id}")),
        description: None,
        key_id: None,
        key_name: None,
        arrangement: (kind == "song").then(|| "arr1".to_string()),
        notes: vec![],
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ReorderMode {
    /// Applies a permutation of the plan's items and answers 204.
    Normal,
    /// Applies it, then answers 500 (the write is uncertain to the caller).
    ErrorAfterApply,
    /// Answers 500 without applying anything.
    ErrorNoApply,
    /// Answers 200 and applies nothing.
    IgnoresIt,
    /// Answers 403.
    Forbidden,
}

pub struct PcoState {
    /// (plan id, title, service type id)
    pub plans: Vec<(String, String, String)>,
    pub items: BTreeMap<String, Vec<Row>>,
    pub log: Vec<(String, String)>,
    pub posts: Vec<(String, Value)>,
    pub reorder: ReorderMode,
    pub fail_create_at: Option<usize>,
    pub creates: usize,
    pub on_create: Option<Arc<dyn Fn(usize) + Send + Sync>>,
    /// Planning Center song id -> its title.
    pub songs: BTreeMap<String, String>,
    pub starts_at: String,
    pub next: u32,
    /// A console edit that moves the plan's order the moment the next item list is read.
    pub shuffle_on_read: Option<Vec<String>>,
    /// (song id, arrangement id) -> the Keys that arrangement has: (key id, name).
    pub keys: BTreeMap<(String, String), Vec<(String, String)>>,
    /// The service type's item note categories: (id, name).
    pub categories: Vec<(String, String)>,
    /// The Nth item PATCH / note write (0-based) answers 500 without applying anything.
    pub fail_write_at: Option<usize>,
    pub item_writes: usize,
    /// Every item PATCH / note write answers 403.
    pub forbid_writes: bool,
    /// A hook run after the Nth item write was applied (a person editing at the same moment, a revoke).
    pub on_item_write: Option<Arc<dyn Fn(usize) + Send + Sync>>,
    /// Planning Center song id -> more attributes its Song answers with (`ccli_number`, `author`, `copyright`).
    pub song_facts: BTreeMap<String, Value>,
    /// A PATCH of an item's `title` answers 200 but changes nothing (Planning Center takes a song item's name from the song).
    pub keeps_titles: bool,
}

pub type Pco = Arc<Mutex<PcoState>>;

fn item_json(row: &Row, sequence: usize) -> Value {
    let mut value = json!({"type": "Item", "id": row.id, "vendor_private": PCO_CANARY,
        "attributes": {"title": row.title, "item_type": row.kind, "sequence": sequence, "length": row.length,
            "description": row.description, "key_name": row.key_name}});
    let mut relationships = serde_json::Map::new();
    if let Some(song) = &row.song {
        relationships.insert("song".into(), json!({"data": {"type": "Song", "id": song}}));
    }
    if let Some(arrangement) = &row.arrangement {
        relationships.insert(
            "arrangement".into(),
            json!({"data": {"type": "Arrangement", "id": arrangement}}),
        );
    }
    if let Some(key) = &row.key_id {
        relationships.insert("key".into(), json!({"data": {"type": "Key", "id": key}}));
    }
    if !row.notes.is_empty() {
        relationships.insert(
            "item_notes".into(),
            json!({"data": row.notes.iter().map(|n| json!({"type": "ItemNote", "id": n.id})).collect::<Vec<_>>()}),
        );
    }
    if !relationships.is_empty() {
        value["relationships"] = Value::Object(relationships);
    }
    value
}

fn notes_included(rows: &[Row]) -> Vec<Value> {
    rows.iter()
        .flat_map(|r| r.notes.iter())
        .map(|n| {
            json!({"type": "ItemNote", "id": n.id,
                "attributes": {"content": n.content, "category_name": n.category},
                "relationships": {"item_note_category": {"data": {"type": "ItemNoteCategory", "id": n.category}}}})
        })
        .collect()
}

async fn pco_handler(State(pco): State<Pco>, request: AxumRequest) -> Response {
    let method = request.method().to_string();
    let path = request.uri().path().to_string();
    let bytes = request.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let mut s = pco.lock().unwrap();
    s.log.push((method.clone(), path.clone()));
    let respond = |status: u16, body: Value| {
        Response::builder()
            .status(status)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let page = |data: Vec<Value>| json!({"data": data, "meta": {"total_count": null}});
    if method == "DELETE" {
        return respond(405, json!({}));
    }
    if path.ends_with("/service_types") {
        return respond(
            200,
            page(vec![
                json!({"type": "ServiceType", "id": "42", "attributes": {"name": "Weekend", "sequence": 1}}),
                json!({"type": "ServiceType", "id": "7", "attributes": {"name": "Other", "sequence": 2}}),
            ]),
        );
    }
    if let Some(st) = path
        .strip_prefix("/services/v2/service_types/")
        .and_then(|r| r.strip_suffix("/plans"))
    {
        let plans: Vec<Value> = s.plans.iter().filter(|(_, _, t)| t == st).map(|(id, title, _)| {
            json!({"type": "Plan", "id": id, "attributes": {"title": title, "dates": "", "sort_date": s.starts_at}})
        }).collect();
        return respond(200, page(plans));
    }
    if path.ends_with("/item_note_categories") {
        return respond(
            200,
            page(
                s.categories
                    .iter()
                    .map(|(id, name)| json!({"type": "ItemNoteCategory", "id": id, "attributes": {"name": name}}))
                    .collect(),
            ),
        );
    }
    if path.ends_with("/plan_times") {
        return respond(
            200,
            page(vec![
                json!({"type": "PlanTime", "id": "t1", "attributes": {"starts_at": s.starts_at, "time_type": "service", "name": ""}}),
            ]),
        );
    }
    if let Some(rest) = path.split("/plans/").nth(1) {
        let mut parts = rest.split('/');
        let plan = parts.next().unwrap_or_default().to_string();
        let tail: Vec<&str> = parts.clone().collect();
        if let ["items", item, "item_notes"] | ["items", item, "item_notes", _] = tail.as_slice() {
            let item = item.to_string();
            let note_id = tail.get(3).map(|n| n.to_string());
            s.posts.push((path.clone(), body.clone()));
            let index = s.item_writes;
            s.item_writes += 1;
            if s.forbid_writes {
                return respond(403, json!({}));
            }
            if s.fail_write_at == Some(index) {
                return respond(500, json!({}));
            }
            let content = body["data"]["attributes"]["content"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let category = body["data"]["attributes"]["item_note_category_id"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            s.next += 1;
            let new_id = format!("note{}", s.next);
            let Some(row) = s
                .items
                .get_mut(&plan)
                .and_then(|l| l.iter_mut().find(|r| r.id == item))
            else {
                return respond(404, json!({}));
            };
            let made = match (method.as_str(), &note_id) {
                ("POST", None) => {
                    row.notes.push(NoteRow {
                        id: new_id.clone(),
                        category,
                        content,
                    });
                    Some(new_id)
                }
                ("PATCH", Some(id)) => match row.notes.iter_mut().find(|n| &n.id == id) {
                    Some(n) => {
                        n.content = content;
                        Some(id.clone())
                    }
                    None => None,
                },
                _ => None,
            };
            let hook = s.on_item_write.clone();
            drop(s);
            if let Some(hook) = hook {
                hook(index);
            }
            return match made {
                Some(id) => respond(
                    if method == "POST" { 201 } else { 200 },
                    json!({"data": {"type": "ItemNote", "id": id}}),
                ),
                None => respond(404, json!({})),
            };
        }
        match (parts.next(), parts.next()) {
            (Some("items"), None) if method == "GET" => {
                if let Some(order) = s.shuffle_on_read.take() {
                    let list = s.items.get_mut(&plan).unwrap();
                    list.sort_by_key(|r| {
                        order.iter().position(|i| *i == r.id).unwrap_or(usize::MAX)
                    });
                }
                let list = s.items.get(&plan).cloned().unwrap_or_default();
                let mut answer = page(
                    list.iter()
                        .enumerate()
                        .map(|(i, r)| item_json(r, i + 1))
                        .collect(),
                );
                answer["included"] = json!(notes_included(&list));
                return respond(200, answer);
            }
            (Some("items"), None) if method == "POST" => {
                s.posts.push((path.clone(), body.clone()));
                let index = s.creates;
                s.creates += 1;
                if s.fail_create_at == Some(index) {
                    return respond(500, json!({}));
                }
                let attrs = &body["data"]["attributes"];
                s.next += 1;
                let id = format!("n{}", s.next);
                let song = attrs["song_id"].as_str().map(str::to_string);
                let title = match &song {
                    Some(song) => s.songs.get(song).cloned().unwrap_or_default(),
                    None => attrs["title"].as_str().unwrap_or_default().to_string(),
                };
                let kind = if song.is_some() {
                    "song".to_string()
                } else {
                    attrs["item_type"].as_str().unwrap_or("item").to_string()
                };
                let made = Row {
                    id,
                    title,
                    kind,
                    length: attrs["length"].as_i64(),
                    song,
                    description: None,
                    key_id: None,
                    key_name: None,
                    arrangement: None,
                    notes: vec![],
                };
                let list = s.items.entry(plan.clone()).or_default();
                list.push(made.clone());
                let sequence = list.len();
                let hook = s.on_create.clone();
                drop(s);
                if let Some(hook) = hook {
                    hook(index);
                }
                return respond(201, json!({"data": item_json(&made, sequence)}));
            }
            (Some("items"), Some(id)) => {
                let id = id.to_string();
                if method == "PATCH" {
                    s.posts.push((path.clone(), body.clone()));
                    let attrs = body["data"]["attributes"].clone();
                    let touches_item = attrs.get("description").is_some()
                        || attrs.get("key_id").is_some()
                        || attrs.get("title").is_some();
                    let keeps_titles = s.keeps_titles;
                    if touches_item {
                        let index = s.item_writes;
                        s.item_writes += 1;
                        if s.forbid_writes {
                            return respond(403, json!({}));
                        }
                        if s.fail_write_at == Some(index) {
                            return respond(500, json!({}));
                        }
                    }
                    let keys = s.keys.clone();
                    if let Some(row) = s
                        .items
                        .get_mut(&plan)
                        .and_then(|l| l.iter_mut().find(|r| r.id == id))
                    {
                        if attrs.get("length").is_some() {
                            row.length = attrs["length"].as_i64();
                        }
                        if let Some(text) = attrs.get("description") {
                            row.description = text.as_str().map(str::to_string);
                        }
                        if let Some(text) = attrs.get("title").and_then(Value::as_str) {
                            if !keeps_titles {
                                row.title = text.to_string();
                            }
                        }
                        if let Some(key) = attrs.get("key_id").and_then(Value::as_str) {
                            let found = keys.iter().find_map(|((_, _), list)| {
                                list.iter().find(|(k, _)| k == key).map(|(_, n)| n.clone())
                            });
                            row.key_id = Some(key.to_string());
                            row.key_name = found;
                        }
                    }
                    if touches_item {
                        let hook = s.on_item_write.clone();
                        let index = s.item_writes - 1;
                        let list = s.items.get(&plan).cloned().unwrap_or_default();
                        let answer = match list.iter().position(|r| r.id == id) {
                            Some(i) => respond(200, json!({"data": item_json(&list[i], i + 1)})),
                            None => respond(404, json!({})),
                        };
                        drop(s);
                        if let Some(hook) = hook {
                            hook(index);
                        }
                        return answer;
                    }
                }
                let list = s.items.get(&plan).cloned().unwrap_or_default();
                return match list.iter().position(|r| r.id == id) {
                    Some(i) => respond(200, json!({"data": item_json(&list[i], i + 1)})),
                    None => respond(404, json!({})),
                };
            }
            (Some("item_reorder"), None) if method == "POST" => {
                s.posts.push((path.clone(), body.clone()));
                let ids: Vec<String> = body["data"]["attributes"]["sequence"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let mode = s.reorder;
                if mode == ReorderMode::Forbidden {
                    return respond(403, json!({}));
                }
                if mode == ReorderMode::ErrorNoApply {
                    return respond(500, json!({}));
                }
                if mode == ReorderMode::IgnoresIt {
                    return respond(200, json!({}));
                }
                let list = s.items.get_mut(&plan).unwrap();
                let mut have: Vec<&String> = list.iter().map(|r| &r.id).collect();
                let mut want: Vec<&String> = ids.iter().collect();
                have.sort();
                want.sort();
                if have != want {
                    // What a real Planning Center does with a partial or foreign list is NOT verified; the fake refuses.
                    return respond(422, json!({}));
                }
                list.sort_by_key(|r| ids.iter().position(|i| *i == r.id).unwrap());
                return respond(
                    if mode == ReorderMode::ErrorAfterApply {
                        500
                    } else {
                        204
                    },
                    json!({}),
                );
            }
            _ => {}
        }
    }
    if let Some(rest) = path.strip_prefix("/services/v2/songs/") {
        let parts: Vec<&str> = rest.split('/').collect();
        let id = parts[0];
        return match (
            parts.get(1).copied(),
            parts.get(2).copied(),
            parts.get(3).copied(),
            s.songs.get(id),
        ) {
            (None, _, _, Some(title)) => {
                let mut attributes = json!({"title": title, "author": "Writer"});
                if let Some(more) = s.song_facts.get(id).and_then(Value::as_object) {
                    for (key, value) in more {
                        attributes[key] = value.clone();
                    }
                }
                respond(
                    200,
                    json!({"data": {"type": "Song", "id": id, "attributes": attributes}}),
                )
            }
            (Some("arrangements"), None, _, Some(_)) => respond(
                200,
                page(vec![
                    json!({"type": "Arrangement", "id": "arr1", "attributes": {"name": "Default"}}),
                ]),
            ),
            (Some("arrangements"), Some(arr), Some("keys"), Some(_)) => {
                let keys = s
                    .keys
                    .get(&(id.to_string(), arr.to_string()))
                    .cloned()
                    .unwrap_or_default();
                respond(
                    200,
                    page(
                        keys.iter()
                            .map(|(kid, name)| json!({"type": "Key", "id": kid, "attributes": {"name": null, "starting_key": name}}))
                            .collect(),
                    ),
                )
            }
            (Some("attachments"), _, _, Some(_)) => respond(200, page(vec![])),
            _ => respond(404, json!({})),
        };
    }
    respond(404, json!({}))
}

pub async fn start_pco(initial: Vec<(String, Vec<Row>)>) -> (Pco, Url, NaiveDate) {
    let tomorrow = Utc::now() + ChronoDuration::days(1);
    let state = PcoState {
        plans: vec![
            (PLAN.into(), "Sunday".into(), "42".into()),
            (OTHER_PLAN.into(), "Youth".into(), "7".into()),
        ],
        items: initial.into_iter().collect(),
        log: vec![],
        posts: vec![],
        reorder: ReorderMode::Normal,
        fail_create_at: None,
        creates: 0,
        on_create: None,
        songs: BTreeMap::from([
            ("77".to_string(), "Closer".to_string()),
            ("78".to_string(), "Something Else".to_string()),
        ]),
        starts_at: tomorrow.format("%Y-%m-%dT12:00:00Z").to_string(),
        next: 100,
        shuffle_on_read: None,
        keys: BTreeMap::new(),
        categories: vec![],
        fail_write_at: None,
        item_writes: 0,
        forbid_writes: false,
        on_item_write: None,
        song_facts: BTreeMap::new(),
        keeps_titles: false,
    };
    let pco: Pco = Arc::new(Mutex::new(state));
    let app = Router::new().fallback(pco_handler).with_state(pco.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (
        pco,
        Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap(),
        tomorrow.date_naive(),
    )
}

/// What the loaded plan holds: a header, two songs around a plain item, a header and two more songs.
pub fn sunday() -> Vec<Row> {
    vec![
        row("h1", "Welcome", "header", None),
        row("i1", "Song 0", "song", Some(275)),
        row("x1", "Announcements", "item", Some(120)),
        row("i2", "Song 1", "song", Some(266)),
        row("h2", "Message", "header", None),
        row("i3", "Song 2", "song", Some(250)),
        row("i4", "Song 3", "song", Some(400)),
    ]
}

pub fn youth() -> Vec<Row> {
    vec![
        row("y1", "Opener", "song", Some(200)),
        row("y2", "Closer Song", "song", Some(210)),
    ]
}

// ---- the fake Library Link helper -------------------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct Helper(pub Arc<Mutex<Behaviour>>);

#[derive(Default)]
pub struct Behaviour {
    pub hits: Vec<(String, String)>,
    pub revision: String,
    pub generation: u32,
    pub current: Option<Value>,
}

pub fn lib_item(id: i64, order: usize, title: &str, scan_length: f64) -> Value {
    json!({
        "setlist_song_id": id, "content_id": 5_000_000 + id, "order": order, "title": title, "artist": "Artist",
        "key": {"id": 3, "name": "Ab"}, "key_original": {"id": 1, "name": "C"},
        "bpm": 65.0, "bpm_original": 65.0, "length_s": scan_length + 3.0, "scan_length_s": scan_length,
        "arrangement": "Default", "planning_center_song_id": null, "rental_expires_utc": null
    })
}

/// A setlist the way the helper lists it, in Playback's order: (song number, title).
pub fn setlist(date: &NaiveDate, songs: &[(i64, &str)]) -> Value {
    let items: Vec<Value> = songs
        .iter()
        .enumerate()
        .map(|(i, (id, title))| lib_item(*id, i + 1, title, 280.0 + i as f64 * 10.0))
        .collect();
    json!({"setlist_id": 4, "title": "Sunday", "performance_date": date.to_string(), "items": items})
}

async fn helper_answer(
    State(helper): State<Helper>,
    method: axum::http::Method,
    uri: axum::http::Uri,
) -> Response {
    let mut b = helper.0.lock().unwrap();
    b.hits.push((method.to_string(), uri.path().to_string()));
    let json_ok = |v: Value| {
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            v.to_string(),
        )
            .into_response()
    };
    match uri.path() {
        "/health" => json_ok(json!({
            "ok": true, "version": "0.1.1", "database": "ok", "detail": "", "songs": 12,
            "setlists": 3, "library_revision": b.revision
        })),
        "/setlists/current" => match &b.current {
            Some(list) => json_ok(list.clone()),
            None => StatusCode::NOT_FOUND.into_response(),
        },
        path if path.starts_with("/setlists/") && b.current.is_some() => {
            json_ok(b.current.clone().unwrap())
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

impl Helper {
    pub fn set_setlist(&self, list: Value) {
        let mut b = self.0.lock().unwrap();
        b.current = Some(list);
        b.generation += 1;
        b.revision = format!("rev-{}", b.generation);
    }

    pub fn posts(&self) -> usize {
        self.0
            .lock()
            .unwrap()
            .hits
            .iter()
            .filter(|(m, _)| m != "GET")
            .count()
    }
}

// ---- the world ----------------------------------------------------------------------------------------------------------

pub struct Rig {
    pub router: Router,
    pub runtime: Arc<Runtime>,
    pub pco: Pco,
    pub helper: Helper,
    pub playback: FakePlayback,
    pub date: NaiveDate,
    pub cookie: String,
    pub bearer: String,
}

pub async fn rig(songs: &[(i64, &str)]) -> Rig {
    let (pco, api, date) = start_pco(vec![
        (PLAN.to_string(), sunday()),
        (OTHER_PLAN.to_string(), youth()),
    ])
    .await;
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
    // It reads the Library Link in the background, and these tests count what a step asks of it.
    runtime.propresenter_follow.stop();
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
    let router = build_app(runtime.clone(), AppOptions { web_root: None });
    let playback = FakePlayback::start().await;
    playback.auto_beat(Duration::from_millis(50));
    {
        let mut state = playback.state.lock().unwrap();
        state.songs = songs.iter().map(|(id, _)| *id).collect();
        state.song = songs[0].0;
        state.version = 1;
    }
    let helper = Helper::default();
    helper.set_setlist(setlist(&date, songs));
    let address = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = Router::new()
            .fallback(helper_answer)
            .with_state(helper.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("127.0.0.1:{port}")
    };
    let (cookie, bearer) = agent::token(&router, &runtime, "propose").await;
    let r = Rig {
        router,
        runtime,
        pco,
        helper,
        playback,
        date,
        cookie,
        bearer,
    };
    let (code, body) = r
        .call(
            "PUT",
            "/api/v1/playback-api/settings",
            Some(
                json!({"enabled": true, "host": "127.0.0.1", "port": r.playback.port,
                "auto_scan": false, "fast_transport": true}),
            ),
        )
        .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    for _ in 0..1500 {
        let (_, status) = r.call("GET", "/api/v1/playback-api/status", None).await;
        if status["connected"] == true && r.runtime.playback.library_evidence().1.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (code, _) = r
        .call(
            "PUT",
            "/api/v1/playback-library/settings",
            Some(json!({"address": address})),
        )
        .await;
    assert_eq!(code, StatusCode::OK);
    r.runtime.playback_library.set_key_for_test(LIBRARY_KEY);
    let (_, status) = r
        .call("GET", "/api/v1/playback-library/status?check=1", None)
        .await;
    assert_eq!(status["active"], true, "{status}");
    note_in_use(&r.runtime, true).await;
    r
}

impl Rig {
    pub async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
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
        let response = self.router.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes();
        (
            parts.status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// An AI tool call with the propose access.
    pub async fn tool(&self, name: &str, args: Value) -> (StatusCode, Value) {
        agent::tool(&self.router, &self.bearer, name, args).await
    }

    pub async fn read(&self, name: &str, args: Value) -> Value {
        let (code, body) = self.tool(name, args).await;
        assert_eq!(code, StatusCode::OK, "{name}: {body}");
        body
    }

    /// A one-step request. Returns the status and body of `propose_setup` (a refusal is a 422 with `detail`).
    pub async fn step(&self, tool: &str, args: Value) -> (StatusCode, Value) {
        agent::propose(&self.router, &self.bearer, tool, args).await
    }

    /// Runs a one-step request to its end and returns the finished view.
    pub async fn run(&self, tool: &str, args: Value) -> Value {
        let (code, made) = self.step(tool, args).await;
        assert_eq!(code, StatusCode::OK, "{tool}: {made}");
        let id = agent::approve(&self.router, &self.cookie, &made).await;
        agent::finish(&self.router, &self.cookie, &id).await
    }

    pub async fn refused(&self, tool: &str, args: Value, reason: &str) {
        let (code, body) = self.step(tool, args.clone()).await;
        assert_eq!(
            code,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{tool} {args}: {body}"
        );
        let detail = body["detail"].as_str().unwrap_or_default();
        assert!(
            detail.contains(reason),
            "{tool}: wanted \"{reason}\" in \"{detail}\""
        );
    }

    /// The plan's item ids in Planning Center's order, as the fake keeps them.
    pub fn remote(&self, plan: &str) -> Vec<String> {
        self.pco.lock().unwrap().items[plan]
            .iter()
            .map(|r| r.id.clone())
            .collect()
    }

    pub fn remote_rows(&self, plan: &str) -> Vec<Row> {
        self.pco.lock().unwrap().items[plan].clone()
    }

    /// Every request the fake Planning Center saw: (method, path).
    pub fn pco_log(&self) -> Vec<(String, String)> {
        self.pco.lock().unwrap().log.clone()
    }

    /// Requests that are not reads.
    pub fn pco_writes(&self) -> Vec<(String, String)> {
        self.pco_log()
            .into_iter()
            .filter(|(m, _)| m != "GET")
            .collect()
    }

    /// What was sent to Playback so far (every command is a transport command).
    pub fn sent_to_playback(&self) -> Vec<String> {
        self.playback.received_kinds()
    }

    /// The person's view of a request that waits (its steps with their previews).
    pub async fn view(&self, made: &Value) -> Value {
        let id = made["proposal_id"].as_str().unwrap();
        let (code, view) = agent::request(
            &self.router,
            "GET",
            &format!("{}/proposals/{id}", agent::ADMIN),
            Some(&self.cookie),
            None,
            Value::Null,
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{view}");
        // Keep the id the way `propose_setup` says it, for `agent::approve`.
        let mut view = view;
        view["proposal_id"] = json!(id);
        view["digest"] = made["digest"].clone();
        view
    }

    /// After the plan is read again the connection says so for a moment.
    pub async fn until_connected(&self) {
        for _ in 0..1500 {
            let state = self.runtime.store.snapshot();
            if state.planning_center_status == ConnectionStatus::Connected && state.plan.is_some() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("Planning Center never came back");
    }

    pub fn date(&self) -> String {
        self.date.to_string()
    }

    pub fn args(&self, extra: Value) -> Value {
        let mut base = json!({"plan_id": PLAN, "expected_date": self.date()});
        if let (Some(map), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
            map.extend(extra.clone());
        }
        base
    }
}
