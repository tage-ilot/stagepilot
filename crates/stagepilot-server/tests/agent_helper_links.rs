//! AG-23: your AI can diagnose every connection, restart the helper links and update them when they do not update by themselves.
//! Fakes only: a fake Library Link, ProPresenter Link and Lightkey helper (axum servers on loopback ports) that check what the real ones
//! check (the HMAC of the request and the hash of its body, the project's signature on an update) and that can go away and come back,
//! with a canary secret in every answer that must never reach any answer an AI or the window gets. No rig, no real helper.

#[path = "support/order_rig.rs"]
mod order_rig;

use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{header, HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use order_rig::{agent, LIBRARY_KEY};
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use stagepilot_core::config::{
    IntegrationModes, LightingMethod, LightkeySettings, LightsSettings, TimerOutput,
};
use stagepilot_core::helper_update::UpdateBundle;
use stagepilot_core::settings::{PersistentSettings, SettingsService};
use stagepilot_core::state::TimerStatus;
use stagepilot_lights::lightkey_link::{HttpFailure, LightkeyHttp};
use stagepilot_osc::fake::FakeOscBackend;
use stagepilot_osc::OscBackend;
use stagepilot_playback::helper_assets::BUNDLED_HELPER_VERSION as LIBRARY_BUNDLED;
use stagepilot_propresenter::link::helper::sign as ppl_sign;
use stagepilot_server::helper_update::HelperKind;
use stagepilot_server::playback_library::{sign, sign_post};
use stagepilot_server::{build_app, AppOptions, OutputBackends, Runtime};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const RESTART: &str = "restart_link";
const UPDATE: &str = "update_link";
const KEY: &str = LIBRARY_KEY;
/// A secret that sits in every answer of every fake helper. It must never be in anything an AI or the window gets back.
const CANARY: &str = "CANARY-HELPER-SECRET-9f3a7c21d4e5";
const TEST_SEED: [u8; 32] = [7; 32];
const OTHER_SEED: [u8; 32] = [9; 32];
const SONGS: [(i64, &str); 3] = [(11, "Song 1"), (12, "Song 0"), (13, "Song 2")];

// ---- a bundle the tests sign with a throwaway key --------------------------------------------------------------------------

fn keypair(seed: [u8; 32]) -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&seed).unwrap()
}

fn public_of(seed: [u8; 32]) -> [u8; 32] {
    <[u8; 32]>::try_from(keypair(seed).public_key().as_ref()).unwrap()
}

fn leak(bytes: Vec<u8>) -> &'static [u8] {
    Box::leak(bytes.into_boxed_slice())
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn source(version: &str) -> Vec<u8> {
    format!("\"\"\"stand-in\"\"\"\n__version__ = \"{version}\"\n").into_bytes()
}

fn bundle(version: &str, names: &[&'static str], seed: Option<[u8; 32]>) -> UpdateBundle {
    let files: Vec<(&'static str, &'static [u8])> = names
        .iter()
        .map(|name| (*name, leak(source(version))))
        .collect();
    let mut lines: Vec<String> = files
        .iter()
        .map(|(name, bytes)| format!("{}  {name}\n", sha256_hex(bytes)))
        .collect();
    lines.push(format!("{}  install.sh\n", sha256_hex(b"#!/bin/sh\n")));
    lines.sort();
    let sums = leak(lines.concat().into_bytes());
    let signature = seed.map_or(vec![], |seed| {
        STANDARD
            .encode(keypair(seed).sign(sums).as_ref())
            .into_bytes()
    });
    UpdateBundle {
        version: version.to_string(),
        files,
        sums,
        signature: leak(signature),
    }
}

fn names_of(kind: HelperKind) -> &'static [&'static str] {
    match kind {
        HelperKind::LibraryLink => &["playback_library.py"],
        HelperKind::ProPresenterLink => &["propresenter_link.py"],
        HelperKind::Lightkey => &["lightkey_api.py", "lightkey_cues.py"],
    }
}

fn version_in(text: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.strip_prefix("__version__ = \""))
        .and_then(|rest| rest.strip_suffix('"'))
        .map(str::to_string)
}

/// What a real helper checks in `POST /update` after authentication: the signature, the checksums, the names, that it is newer.
fn check_update(
    body: &[u8],
    trusted: &[u8; 32],
    names: &[&str],
    running: &str,
) -> Result<String, String> {
    let request: Value = serde_json::from_slice(body).map_err(|_| "not JSON".to_string())?;
    let files = request["files"].as_object().ok_or("no files")?;
    let sums = request["sums"].as_str().ok_or("no sums")?;
    let signature = STANDARD
        .decode(request["sig"].as_str().ok_or("no sig")?)
        .map_err(|_| "bad base64")?;
    UnparsedPublicKey::new(&ED25519, trusted)
        .verify(sums.as_bytes(), &signature)
        .map_err(|_| "The update is not signed by the StagePilot project.".to_string())?;
    let mut version = None;
    for (name, encoded) in files {
        let bytes = STANDARD
            .decode(encoded.as_str().ok_or("bad file")?)
            .map_err(|_| "bad base64")?;
        let listed = sums
            .lines()
            .find_map(|line| line.strip_suffix(&format!("  {name}")))
            .ok_or("A file in the update is not in the signed list.")?;
        if listed != sha256_hex(&bytes) {
            return Err("A file in the update does not match the signed checksums.".into());
        }
        if name.ends_with("api.py") || name.ends_with("_library.py") || name.ends_with("_link.py") {
            version = version_in(&String::from_utf8_lossy(&bytes));
        }
    }
    let mut got: Vec<&str> = files.keys().map(String::as_str).collect();
    got.sort_unstable();
    let mut want = names.to_vec();
    want.sort_unstable();
    if got != want {
        return Err("The update does not hold exactly the files this helper takes.".into());
    }
    let version = version.ok_or("no version")?;
    if stagepilot_core::helper_update::parse_version(&version)
        <= stagepilot_core::helper_update::parse_version(running)
    {
        return Err("The update is not newer than the version that runs.".into());
    }
    Ok(version)
}

// ---- a fake helper ------------------------------------------------------------------------------------------------------------

/// What `POST /restart` answers.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Says {
    /// 202 and goes away for a while, then comes back with a fresh uptime.
    Restarts,
    /// 409, busy with something it must not be cut in the middle of.
    Busy,
    /// 404: an older helper has no such endpoint.
    NoSuchEndpoint,
}

struct State_ {
    kind: HelperKind,
    version: String,
    updater: bool,
    /// `"restart": 1` in `/health` (none: an older helper).
    restart_level: Option<u32>,
    says: Says,
    /// It answers to this StagePilot's key (otherwise it answers the bare `auth: required`).
    knows_the_key: bool,
    open_files: u32,
    file_limit: u32,
    uptime_base: u64,
    started: Instant,
    /// Not answering between these two moments (the connection breaks), and for how long after a restart.
    gone: Option<(Instant, Instant)>,
    gone_for: Duration,
    /// When a restart that was accepted takes effect (a fresh uptime): after the helper was away.
    fresh_at: Option<Instant>,
    recording: bool,
    /// Every `POST /restart`: signed, body length.
    restarts: Vec<(bool, usize)>,
    /// Every `POST /update`: signed.
    updates: Vec<bool>,
    hits: Vec<String>,
    trusted: [u8; 32],
    applied: Option<(Instant, String)>,
}

#[derive(Clone)]
struct Fake(Arc<Mutex<State_>>);

impl Fake {
    fn new(kind: HelperKind, version: &str) -> Self {
        Self(Arc::new(Mutex::new(State_ {
            kind,
            version: version.to_string(),
            updater: true,
            restart_level: Some(1),
            says: Says::Restarts,
            knows_the_key: true,
            open_files: 40,
            file_limit: 4096,
            uptime_base: 5000,
            started: Instant::now(),
            gone: None,
            gone_for: Duration::from_millis(300),
            fresh_at: None,
            recording: false,
            restarts: vec![],
            updates: vec![],
            hits: vec![],
            trusted: public_of(TEST_SEED),
            applied: None,
        })))
    }

    fn set(&self, f: impl FnOnce(&mut State_)) {
        f(&mut self.0.lock().unwrap());
    }

    fn restarts(&self) -> Vec<(bool, usize)> {
        self.0.lock().unwrap().restarts.clone()
    }

    fn updates(&self) -> Vec<bool> {
        self.0.lock().unwrap().updates.clone()
    }

    fn hits(&self) -> Vec<String> {
        self.0.lock().unwrap().hits.clone()
    }

    /// Stops answering for good (the connection breaks).
    fn go_away(&self) {
        self.set(|h| h.gone = Some((Instant::now(), Instant::now() + Duration::from_secs(3600))));
    }

    fn come_back(&self) {
        self.set(|h| h.gone = None);
    }

    async fn serve(&self) -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = Router::new().fallback(answer).with_state(self.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        port
    }
}

fn json_response(status: u16, value: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap(),
        [(header::CONTENT_TYPE, "application/json")],
        value.to_string(),
    )
        .into_response()
}

/// A connection that breaks while the answer is being sent: what a helper that is restarting looks like from outside.
fn broken() -> Response {
    let stream = futures_util::stream::once(async {
        Err::<Bytes, std::io::Error>(std::io::Error::other("the helper is gone"))
    });
    Response::builder()
        .status(200)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from_stream(stream))
        .unwrap()
}

fn signed_request(
    kind: HelperKind,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> bool {
    let target = uri
        .path_and_query()
        .map_or(uri.path().to_string(), |t| t.as_str().to_string());
    let text = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    match kind {
        HelperKind::LibraryLink => match (text("x-pbl-time"), text("x-pbl-sig")) {
            (Some(time), Some(sig)) => time.parse::<u64>().is_ok_and(|time| {
                let want = if *method == Method::POST {
                    sign_post(KEY, &target, time, body)
                } else {
                    sign(KEY, &target, time)
                };
                want == sig
            }),
            _ => false,
        },
        HelperKind::ProPresenterLink => match (text("x-ppl-time"), text("x-ppl-sig")) {
            (Some(time), Some(sig)) => time.parse::<u64>().is_ok_and(|time| {
                let covered = matches!(*method, Method::PUT | Method::POST).then_some(body);
                ppl_sign(KEY, method.as_str(), &target, time, covered) == sig
            }),
            _ => false,
        },
        // The Lightkey helper has no key: the local network is its gate.
        HelperKind::Lightkey => true,
    }
}

async fn answer(
    State(fake): State<Fake>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut h = fake.0.lock().unwrap();
    let now = Instant::now();
    if let Some((from, until)) = h.gone {
        if now >= from && now < until {
            return broken();
        }
    }
    if let Some(at) = h.fresh_at {
        if now >= at {
            h.started = at;
            h.uptime_base = 0;
            h.fresh_at = None;
        }
    }
    // An update that was accepted takes effect after a moment.
    if let Some((at, version)) = h.applied.clone() {
        if now >= at {
            h.version = version;
            h.applied = None;
        }
    }
    h.hits.push(format!("{method} {}", uri.path()));
    let kind = h.kind;
    let signed = signed_request(kind, &method, &uri, &headers, &body);
    let keyed = kind != HelperKind::Lightkey;
    let uptime = if now < h.started {
        0
    } else {
        h.uptime_base + (now - h.started).as_secs()
    };
    match (method.clone(), uri.path()) {
        (Method::GET, "/health") => {
            if keyed && !(signed && h.knows_the_key) {
                return json_response(
                    200,
                    json!({"ok": true, "version": h.version, "auth": "required", "key": CANARY}),
                );
            }
            let mut health = json!({
                "ok": true, "version": h.version, "database": "ok", "songs": 1, "setlists": 1,
                "key": CANARY, "token": CANARY,
            });
            match kind {
                HelperKind::LibraryLink => {
                    health["auth"] = json!("key");
                }
                HelperKind::ProPresenterLink => {
                    health["auth"] = json!("key");
                    health["name"] = json!("propresenter-link");
                    health["data_folder"] = json!("/Users/x/Documents/ProPresenter");
                    health["data_folder_exists"] = json!(true);
                    health["libraries"] = json!(["Playback", "Songs"]);
                    health["playback_library_exists"] = json!(true);
                }
                HelperKind::Lightkey => {
                    health["lightkey"] = json!(true);
                }
            }
            if h.updater {
                health["updater"] = json!(1);
            }
            if let Some(level) = h.restart_level {
                health["restart"] = json!(level);
                health["resources"] = json!({
                    "open_files": h.open_files, "file_limit": h.file_limit, "connections": 3, "uptime_s": uptime,
                    "restarts_24h": 0, "last_restart": null, "path": format!("/Users/x/{CANARY}"), "secret": CANARY,
                });
            }
            json_response(200, health)
        }
        (Method::GET, "/record") => json_response(200, json!({"recording": h.recording})),
        (Method::POST, "/restart") => {
            h.restarts.push((signed, body.len()));
            if keyed && !signed {
                return json_response(401, json!({"error": "key required"}));
            }
            match h.says {
                Says::NoSuchEndpoint => json_response(404, json!({"error": "not found"})),
                Says::Busy => json_response(
                    409,
                    json!({"error": "busy", "message": "a remote-switch step is running", "key": CANARY}),
                ),
                Says::Restarts => {
                    let from = now + Duration::from_millis(100);
                    let until = from + h.gone_for;
                    h.gone = Some((from, until));
                    h.fresh_at = Some(until);
                    json_response(202, json!({"restarting": true}))
                }
            }
        }
        (Method::POST, "/update") => {
            h.updates.push(signed);
            if keyed && !signed {
                return json_response(401, json!({"error": "key required"}));
            }
            let trusted = h.trusted;
            let running = h.version.clone();
            match check_update(&body, &trusted, names_of(kind), &running) {
                Ok(version) => {
                    h.applied = Some((now + Duration::from_millis(40), version.clone()));
                    json_response(
                        200,
                        json!({"updating": true, "from": running, "to": version}),
                    )
                }
                Err(error) => json_response(422, json!({"error": error})),
            }
        }
        _ => json_response(404, json!({"error": "not found"})),
    }
}

// ---- StagePilot with one helper -----------------------------------------------------------------------------------------------

struct Ctx {
    router: Router,
    runtime: Arc<Runtime>,
    cookie: String,
    bearer: String,
    playback: Option<stagepilot_playback::testkit::FakePlayback>,
}

impl Ctx {
    async fn tool(&self, name: &str, args: Value) -> (StatusCode, Value) {
        agent::tool(&self.router, &self.bearer, name, args).await
    }

    async fn read(&self, name: &str, args: Value) -> Value {
        let (code, body) = self.tool(name, args).await;
        assert_eq!(code, StatusCode::OK, "{name}: {body}");
        body
    }

    async fn step(&self, tool: &str, args: Value) -> (StatusCode, Value) {
        agent::propose(&self.router, &self.bearer, tool, args).await
    }

    async fn run(&self, tool: &str, args: Value) -> Value {
        let (code, made) = self.step(tool, args).await;
        assert_eq!(code, StatusCode::OK, "{tool}: {made}");
        let id = agent::approve(&self.router, &self.cookie, &made).await;
        agent::finish(&self.router, &self.cookie, &id).await
    }

    async fn refused(&self, tool: &str, args: Value, reason: &str) {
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

    async fn call(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        agent::request(&self.router, method, path, Some(&self.cookie), None, body).await
    }

    /// The diagnosis of one connection.
    async fn diagnosis(&self, name: &str) -> Value {
        let all = self.read("diagnose_connections", json!({})).await;
        all["connections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .unwrap_or_else(|| panic!("no {name} in {all}"))
            .clone()
    }

    fn updater(&self) -> &stagepilot_server::helper_update::HelperUpdater {
        &self.runtime.helper_updater
    }

    /// Shortens the wait for a helper to come back.
    fn quick(&self) {
        self.updater()
            .set_restart_timing_for_test(Duration::from_secs(3), Duration::from_millis(40));
    }
}

fn result_of(view: &Value) -> Value {
    view["steps"][0]["result"].clone()
}

fn human(view: &Value) -> String {
    let words = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|t| t.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    view["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            let p = &s["preview"];
            let mut lines = vec![p["summary"].as_str().unwrap_or_default().to_string()];
            lines.extend(words(&p["changes"]));
            lines.extend(words(&p["warnings"]));
            lines.join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_no_secret(value: &Value, what: &str) {
    let text = value.to_string();
    for secret in [CANARY, KEY, "/Users/x"] {
        assert!(!text.contains(secret), "{what}: leaked {secret}: {text}");
    }
}

/// The Library Link: the whole world of `order_rig` with the Library Link's address pointed at this fake.
async fn library(fake: &Fake) -> Ctx {
    let r = order_rig::rig(&SONGS).await;
    let port = fake.serve().await;
    let (code, _) = r
        .call(
            "PUT",
            "/api/v1/playback-library/settings",
            Some(json!({"address": format!("127.0.0.1:{port}")})),
        )
        .await;
    assert_eq!(code, StatusCode::OK);
    let ctx = Ctx {
        router: r.router.clone(),
        runtime: r.runtime.clone(),
        cookie: r.cookie.clone(),
        bearer: r.bearer.clone(),
        playback: Some(r.playback),
    };
    ctx.quick();
    library_status(&ctx).await;
    ctx
}

async fn library_status(ctx: &Ctx) -> Value {
    // The status asks the helper again only after a while: move the clock on, so what the fake says now is what is read.
    ctx.runtime
        .playback_library
        .advance_clock(Duration::from_secs(60));
    let (_, status) = ctx
        .call(
            "GET",
            "/api/v1/playback-library/status?check=1",
            Value::Null,
        )
        .await;
    status
}

/// The same bundles everywhere: signed by the test key, newer than any helper a test starts with.
fn trust_test_bundles(ctx: &Ctx, library: &str) {
    ctx.updater().replace_bundles_for_test(
        bundle(library, names_of(HelperKind::LibraryLink), Some(TEST_SEED)),
        bundle("0.6.2", names_of(HelperKind::Lightkey), Some(TEST_SEED)),
        bundle(
            "0.1.8",
            names_of(HelperKind::ProPresenterLink),
            Some(TEST_SEED),
        ),
        &public_of(TEST_SEED),
    );
}

/// The bundles as a working tree before the release carries them: no signature (the release machine signs, so a tree after a release
/// does carry real ones, and these tests must not depend on which of the two they are built from).
fn unsigned_tree_bundles(ctx: &Ctx) {
    ctx.updater().replace_bundles_for_test(
        bundle("0.6.2", names_of(HelperKind::LibraryLink), None),
        bundle("0.6.2", names_of(HelperKind::Lightkey), None),
        bundle("0.1.8", names_of(HelperKind::ProPresenterLink), None),
        &public_of(TEST_SEED),
    );
}

fn accepted(entry: &Value) -> Vec<String> {
    entry["helper"]["can_do"]["accepted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_string())
        .collect()
}

fn why_not(entry: &Value, step: &str) -> String {
    entry["helper"]["can_do"]["not_now"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["step"] == step)
        .map(|n| n["why"].as_str().unwrap().to_string())
        .unwrap_or_default()
}

// ====================================================================================================================
// The diagnosis
// ====================================================================================================================

#[tokio::test(flavor = "multi_thread")]
async fn diagnose_answers_for_every_connection_and_the_library_link_in_each_state() {
    let fake = Fake::new(HelperKind::LibraryLink, LIBRARY_BUNDLED);
    let r = library(&fake).await;

    // Every connection is named, with a state; the ones that are not set up say so.
    let all = r.read("diagnose_connections", json!({})).await;
    let names: Vec<&str> = all["connections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    for name in [
        "planning_center",
        "playback_api",
        "library_link",
        "propresenter",
        "propresenter_link",
        "lightkey_helper",
        "midi",
    ] {
        assert!(names.contains(&name), "{name} missing from {names:?}");
    }
    assert_eq!(names.len(), 7, "{names:?}");
    for entry in all["connections"].as_array().unwrap() {
        assert!(
            ["ok", "degraded", "down", "not_set_up"].contains(&entry["state"].as_str().unwrap()),
            "{entry}"
        );
    }
    assert_eq!(r.diagnosis("propresenter").await["state"], "not_set_up");
    assert_eq!(
        r.diagnosis("propresenter_link").await["state"],
        "not_set_up"
    );
    assert_eq!(r.diagnosis("lightkey_helper").await["state"], "not_set_up");
    // The connections that have nothing to restart are diagnosed only.
    assert!(r.diagnosis("planning_center").await.get("helper").is_none());
    assert!(r.diagnosis("playback_api").await.get("helper").is_none());

    // ok: it runs what StagePilot carries; a restart would be accepted, an update has nothing to do.
    let ok = r.diagnosis("library_link").await;
    assert_eq!(ok["state"], "ok", "{ok}");
    assert_eq!(ok["problem"], Value::Null);
    assert_eq!(ok["helper"]["running_version"], LIBRARY_BUNDLED);
    assert_eq!(ok["helper"]["restart_supported"], true);
    assert_eq!(ok["helper"]["resources"]["open_files"], 40);
    assert_eq!(accepted(&ok), [RESTART]);
    assert!(why_not(&ok, UPDATE).contains("already runs"), "{ok}");
    assert_no_secret(&all, "ok");

    // degraded: almost out of open files.
    fake.set(|h| h.open_files = 3900);
    library_status(&r).await;
    let pressure = r.diagnosis("library_link").await;
    assert_eq!(pressure["state"], "degraded", "{pressure}");
    assert!(pressure["problem"].as_str().unwrap().contains("open files"));
    let summary = r.read("diagnose_connections", json!({})).await["summary"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        summary.contains("Library Link: It is almost out of open files")
            && summary.contains("restart_link"),
        "{summary}"
    );
    fake.set(|h| h.open_files = 40);

    // outdated and too old to restart: the words say update it, and why that cannot be done by StagePilot (the tree carries no signature).
    unsigned_tree_bundles(&r);
    fake.set(|h| {
        h.version = "0.6.1".into();
        h.restart_level = None;
    });
    library_status(&r).await;
    let old = r.diagnosis("library_link").await;
    assert_eq!(old["state"], "degraded", "{old}");
    assert!(accepted(&old).is_empty(), "{old}");
    assert!(
        why_not(&old, RESTART).contains("too old to restart: update it"),
        "{old}"
    );
    assert!(why_not(&old, UPDATE).contains("not signed"), "{old}");
    assert_eq!(old["helper"]["restart_supported"], false);
    assert!(old["helper"].get("resources").is_none_or(Value::is_null));

    // With a signed copy newer than the helper: the update would be accepted. After three failed attempts StagePilot says it gave up.
    trust_test_bundles(&r, "0.6.2");
    r.updater().mark_gave_up_for_test(HelperKind::LibraryLink);
    library_status(&r).await;
    let gave_up = r.diagnosis("library_link").await;
    assert_eq!(gave_up["helper"]["update"]["mode"], "manual", "{gave_up}");
    assert_eq!(gave_up["helper"]["update_gave_up"], true);
    assert!(
        gave_up["problem"]
            .as_str()
            .unwrap()
            .contains("could not update itself"),
        "{gave_up}"
    );
    assert_eq!(accepted(&gave_up), [UPDATE]);
    fake.set(|h| h.updater = false);
    library_status(&r).await;
    let by_hand = r.diagnosis("library_link").await;
    assert!(
        why_not(&by_hand, UPDATE).contains("setup command is needed"),
        "{by_hand}"
    );
    fake.set(|h| {
        h.version = "0.6.2".into();
        h.restart_level = Some(1);
        h.updater = true;
    });

    // Something is playing: both are refused with the same words an AI and a person get.
    r.runtime
        .store
        .mutate(|s| s.timer.status = TimerStatus::Running);
    library_status(&r).await;
    let playing = r.diagnosis("library_link").await;
    assert!(
        why_not(&playing, RESTART).contains("Not now: the song timer is running"),
        "{playing}"
    );
    r.runtime
        .store
        .mutate(|s| s.timer.status = TimerStatus::Idle);

    // down: it was in use and does not answer now.
    fake.go_away();
    library_status(&r).await;
    let down = r.diagnosis("library_link").await;
    assert_eq!(down["state"], "down", "{down}");
    assert!(
        why_not(&down, RESTART).contains("does not answer"),
        "{down}"
    );
    fake.come_back();

    // Never a secret, in any answer.
    assert_no_secret(&r.read("diagnose_connections", json!({})).await, "diagnose");
    r.runtime.stop().await;
}

// ====================================================================================================================
// Restarting
// ====================================================================================================================

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_is_previewed_signed_sent_once_and_waited_for_and_the_answer_says_so() {
    let fake = Fake::new(HelperKind::LibraryLink, LIBRARY_BUNDLED);
    let r = library(&fake).await;
    fake.set(|h| h.open_files = 2600);
    library_status(&r).await;
    let (code, made) = r.step(RESTART, json!({"link": "library_link"})).await;
    assert_eq!(code.as_u16(), 200, "{made}");
    // Nothing was sent by asking: the check only asked the helper how it is.
    assert!(fake.restarts().is_empty(), "{:?}", fake.hits());
    let id = agent::approve(&r.router, &r.cookie, &made).await;
    let view = agent::finish(&r.router, &r.cookie, &id).await;
    assert_eq!(view["status"], "done", "{view}");
    let words = human(&view);
    for want in [
        "Restart the Library Link",
        LIBRARY_BUNDLED,
        "because its open files are high",
        "There is no restore",
    ] {
        assert!(words.contains(want), "{want} in {words}");
    }
    assert_eq!(view["steps"][0]["args"], json!({"link": "library_link"}));
    // One signed POST with an empty body; the answer is waited for.
    assert_eq!(fake.restarts(), [(true, 0)]);
    let result = result_of(&view);
    assert_eq!(result["restarted"], true, "{result}");
    assert_eq!(result["back"], true);
    assert_eq!(result["version"], LIBRARY_BUNDLED);
    assert!(
        result["uptime_s"].as_u64().unwrap() < 60,
        "a fresh uptime: {result}"
    );
    assert_eq!(result["open_files"], 2600);
    assert!(result["back_after_s"].as_u64().is_some());
    assert!(
        result["tell_the_user"]
            .as_str()
            .unwrap()
            .contains("restarted"),
        "{result}"
    );
    assert_no_secret(&view, "the finished request");
    // The audit row of an automatic run, and the journal says only which link.
    let (_, audit) = r
        .call("GET", "/api/v1/agent-admin/audit?limit=100", Value::Null)
        .await;
    assert!(
        audit
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["tool"] == "mcp_auto_run" && a["ok"] == true),
        "{audit}"
    );
    assert_no_secret(&audit, "the audit");
    // The same two things for a person: the dashboard route restarts it too, and answers the same keys.
    let (code, route) = r
        .call(
            "POST",
            "/api/v1/playback-library/helper/restart",
            Value::Null,
        )
        .await;
    assert_eq!(code.as_u16(), 200, "{route}");
    for key in [
        "restarted",
        "back",
        "version",
        "uptime_s",
        "open_files",
        "tell_the_user",
        "link",
    ] {
        assert_eq!(
            route.get(key).is_some(),
            result.get(key).is_some(),
            "{key}: {route} / {result}"
        );
    }
    assert_eq!(fake.restarts().len(), 2);
    assert_no_secret(&route, "the route");
    // An AI's bearer never reaches the route.
    for bearer in [&r.bearer] {
        let (code, _) = agent::request(
            &r.router,
            "POST",
            "/api/v1/playback-library/helper/restart",
            None,
            Some(bearer),
            Value::Null,
        )
        .await;
        assert_eq!(code.as_u16(), 401);
    }
    assert_eq!(fake.restarts().len(), 2);
    r.runtime.stop().await;
}

/// Playback says a song is playing (its heartbeat reaches StagePilot within a moment).
async fn start_playing(ctx: &Ctx) {
    ctx.playback.as_ref().unwrap().state.lock().unwrap().playing = true;
    for _ in 0..300 {
        if ctx
            .runtime
            .playback
            .status()
            .heartbeat
            .is_some_and(|h| h.playing)
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("Playback never said a song is playing");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_is_refused_and_nothing_is_sent_when_any_guard_says_no() {
    let fake = Fake::new(HelperKind::LibraryLink, "0.6.2");
    let r = library(&fake).await;
    let args = json!({"link": "library_link"});

    // It answers, but not to this StagePilot's key.
    fake.set(|h| h.knows_the_key = false);
    library_status(&r).await;
    r.refused(RESTART, args.clone(), "not to this StagePilot's key")
        .await;
    fake.set(|h| h.knows_the_key = true);

    // An older helper (no `restart` in its health): the words say update it first.
    fake.set(|h| h.restart_level = None);
    library_status(&r).await;
    r.refused(RESTART, args.clone(), "too old to restart: update it first")
        .await;
    fake.set(|h| h.restart_level = Some(1));

    // The timer runs; a song plays.
    r.runtime
        .store
        .mutate(|s| s.timer.status = TimerStatus::Running);
    r.refused(RESTART, args.clone(), "Not now: the song timer is running")
        .await;
    r.runtime
        .store
        .mutate(|s| s.timer.status = TimerStatus::Idle);
    start_playing(&r).await;
    r.refused(
        RESTART,
        args.clone(),
        "Not now: a song is playing. Wait until it has finished, then ask again.",
    )
    .await;
    r.playback.as_ref().unwrap().state.lock().unwrap().playing = false;
    for _ in 0..300 {
        if !r
            .runtime
            .playback
            .status()
            .heartbeat
            .is_some_and(|h| h.playing)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Its address is not on the local network: not even the question goes there.
    let (code, _) = r
        .call(
            "PUT",
            "/api/v1/playback-library/settings",
            json!({"address": "203.0.113.7:8765"}),
        )
        .await;
    assert_eq!(code.as_u16(), 200);
    r.refused(RESTART, args.clone(), "not on the local network")
        .await;
    let address_before = fake.hits().len();
    r.refused(UPDATE, args.clone(), "not on the local network")
        .await;
    assert_eq!(fake.hits().len(), address_before);

    // Nothing was sent to the helper by any of this.
    assert!(
        fake.restarts().is_empty() && fake.updates().is_empty(),
        "{:?}",
        fake.hits()
    );

    // Back on the fake: the helper itself says it is busy (409), and an older helper that says it can restart but has no such endpoint (404).
    let port = {
        let hits = fake.hits();
        assert!(!hits.is_empty());
        fake.serve().await
    };
    let (code, _) = r
        .call(
            "PUT",
            "/api/v1/playback-library/settings",
            json!({"address": format!("127.0.0.1:{port}")}),
        )
        .await;
    assert_eq!(code.as_u16(), 200);
    library_status(&r).await;
    fake.set(|h| h.says = Says::Busy);
    let view = r.run(RESTART, args.clone()).await;
    assert_eq!(view["steps"][0]["status"], "failed", "{view}");
    let said = view.to_string();
    assert!(
        said.contains("is busy") && said.contains("remote-switch"),
        "{said}"
    );
    assert_no_secret(&view, "a busy helper");
    fake.set(|h| h.says = Says::NoSuchEndpoint);
    let view = r.run(RESTART, args.clone()).await;
    assert_eq!(view["steps"][0]["status"], "failed", "{view}");
    assert!(view.to_string().contains("too old to restart"), "{view}");
    assert_eq!(
        fake.restarts(),
        [(true, 0), (true, 0)],
        "each was sent once, signed, with no body"
    );
    fake.set(|h| h.says = Says::Restarts);

    // Allow MCP actions off: nothing is created and nothing is sent.
    agent::allow(&r.router, &r.cookie, false).await;
    let (code, off) = r.step(RESTART, args.clone()).await;
    assert_eq!(code.as_u16(), 200, "{off}");
    assert_eq!(
        (off["started"].as_bool(), off["mcp_actions"].as_str()),
        (Some(false), Some("off"))
    );
    assert!(off.get("proposal_id").is_none());
    assert_eq!(fake.restarts().len(), 2);
    r.runtime.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_that_changed_between_asking_and_running_is_stale_and_nothing_is_sent() {
    let fake = Fake::new(HelperKind::LibraryLink, "0.6.2");
    let r = library(&fake).await;
    let made = agent::waiting(
        &r.router,
        &r.runtime,
        &r.cookie,
        RESTART,
        json!({"link": "library_link"}),
    )
    .await;
    // The helper is replaced by an older one (or a person updated it) before the request runs.
    fake.set(|h| h.version = "0.6.9".into());
    let id = agent::approve(&r.router, &r.cookie, &made).await;
    let view = agent::finish(&r.router, &r.cookie, &id).await;
    assert_eq!(view["steps"][0]["status"], "stale", "{view}");
    assert!(fake.restarts().is_empty(), "{:?}", fake.hits());
    r.runtime.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_that_does_not_come_back_is_reported_honestly_with_back_false() {
    let fake = Fake::new(HelperKind::LibraryLink, "0.6.2");
    let r = library(&fake).await;
    r.updater()
        .set_restart_timing_for_test(Duration::from_millis(500), Duration::from_millis(40));
    fake.set(|h| h.gone_for = Duration::from_secs(3600));
    let view = r.run(RESTART, json!({"link": "library_link"})).await;
    let result = result_of(&view);
    assert_eq!(result["back"], false, "{view}");
    assert_eq!(result["restarted"], false);
    assert_eq!(result["restart_sent"], true);
    assert!(
        result["last_error"]
            .as_str()
            .unwrap()
            .contains("did not answer again"),
        "{result}"
    );
    assert!(
        result["tell_the_user"]
            .as_str()
            .unwrap()
            .contains("did not answer again within"),
        "{result}"
    );
    assert_eq!(fake.restarts().len(), 1);
    r.runtime.stop().await;
}

// ====================================================================================================================
// Updating
// ====================================================================================================================

#[tokio::test(flavor = "multi_thread")]
async fn an_update_clears_the_gave_up_mark_and_installs_only_the_signed_copy_stagepilot_carries() {
    let fake = Fake::new(HelperKind::LibraryLink, "0.6.1");
    let r = library(&fake).await;
    trust_test_bundles(&r, "0.6.2");
    r.updater().mark_gave_up_for_test(HelperKind::LibraryLink);
    assert!(
        r.updater().update_notes(HelperKind::LibraryLink).0,
        "StagePilot gave up"
    );
    library_status(&r).await;
    let (code, made) = r.step(UPDATE, json!({"link": "library_link"})).await;
    assert_eq!(code.as_u16(), 200, "{made}");
    assert!(fake.updates().is_empty(), "asking sends nothing");
    let id = agent::approve(&r.router, &r.cookie, &made).await;
    let view = agent::finish(&r.router, &r.cookie, &id).await;
    let words = human(&view);
    for want in [
        "Update the Library Link on the Playback computer from version 0.6.1 to 0.6.2",
        "had given up",
        "There is no restore",
    ] {
        assert!(words.contains(want), "{want} in {words}");
    }
    let result = result_of(&view);
    assert_eq!(result["result"], "updated", "{view}");
    assert_eq!(
        (result["from"].as_str(), result["to"].as_str()),
        (Some("0.6.1"), Some("0.6.2"))
    );
    assert_eq!(fake.updates(), [true], "one signed POST");
    assert!(
        !r.updater().update_notes(HelperKind::LibraryLink).0,
        "the mark was cleared"
    );
    assert_no_secret(&view, "the update");

    // Automatic updates are switched off: this one request is allowed anyway, and the preview says so.
    fake.set(|h| h.version = "0.6.0".into());
    let mut next = r.runtime.settings_service.snapshot();
    next.helper_auto_update = false;
    r.runtime.settings_service.save(next).unwrap();
    assert!(!r.updater().auto_update_on());
    library_status(&r).await;
    let view = r.run(UPDATE, json!({"link": "library_link"})).await;
    assert!(
        human(&view).contains("Automatic updates of helpers are switched off"),
        "{view}"
    );
    assert_eq!(result_of(&view)["result"], "updated", "{view}");
    assert_eq!(fake.updates(), [true, true]);
    assert!(
        !r.runtime.settings_service.snapshot().helper_auto_update,
        "it did not switch automatic updates on"
    );

    // Already current: said, nothing sent.
    library_status(&r).await;
    let view = r.run(UPDATE, json!({"link": "library_link"})).await;
    assert_eq!(result_of(&view)["result"], "already_current", "{view}");
    assert_eq!(fake.updates().len(), 2);
    r.runtime.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unsigned_or_wrongly_signed_copy_is_never_sent_and_the_helper_may_still_refuse() {
    let fake = Fake::new(HelperKind::LibraryLink, "0.6.1");
    let r = library(&fake).await;
    unsigned_tree_bundles(&r);
    library_status(&r).await;
    let args = json!({"link": "library_link"});
    // The copy this working tree carries has no signature (the release machine signs): it is never sent.
    r.refused(UPDATE, args.clone(), "not signed by the StagePilot project")
        .await;
    // A copy signed by another key than the one StagePilot trusts.
    r.updater().replace_bundles_for_test(
        bundle("0.6.2", names_of(HelperKind::LibraryLink), Some(OTHER_SEED)),
        bundle("0.6.2", names_of(HelperKind::Lightkey), Some(OTHER_SEED)),
        bundle(
            "0.1.8",
            names_of(HelperKind::ProPresenterLink),
            Some(OTHER_SEED),
        ),
        &public_of(TEST_SEED),
    );
    r.refused(UPDATE, args.clone(), "not signed by the StagePilot project")
        .await;
    assert!(
        fake.updates().is_empty(),
        "no bytes left: {:?}",
        fake.hits()
    );
    // Signed, but the helper trusts another key: StagePilot sent it, the helper refused, and the answer says why.
    trust_test_bundles(&r, "0.6.2");
    fake.set(|h| h.trusted = public_of(OTHER_SEED));
    let view = r.run(UPDATE, args.clone()).await;
    let result = result_of(&view);
    assert_eq!(result["result"], "not_updated", "{view}");
    assert!(
        result["reason"]
            .as_str()
            .unwrap()
            .contains("not signed by the StagePilot project"),
        "{result}"
    );
    assert_eq!(fake.updates(), [true]);
    r.runtime.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_ai_never_supplies_a_file_a_version_an_address_a_key_or_a_url() {
    let fake = Fake::new(HelperKind::LibraryLink, "0.6.1");
    let r = library(&fake).await;
    trust_test_bundles(&r, "0.6.2");
    for step in [RESTART, UPDATE] {
        for extra in [
            json!({"link": "library_link", "url": "http://203.0.113.9/helper.py"}),
            json!({"link": "library_link", "version": "9.9.9"}),
            json!({"link": "library_link", "address": "203.0.113.9"}),
            json!({"link": "library_link", "key": "x"}),
            json!({"link": "library_link", "files": {"playback_library.py": "cHJpbnQoMSk="}}),
            json!({"link": "library_link", "body": "x", "sums": "x", "sig": "x"}),
        ] {
            r.refused(step, extra, "takes only link").await;
        }
        r.refused(step, json!({"link": "midi"}), "link is one of")
            .await;
        r.refused(step, json!({"link": "propresenter"}), "link is one of")
            .await;
        r.refused(step, json!({}), "takes only link").await;
        r.refused(step, json!({"link": 7}), "takes only link").await;
    }
    assert!(
        fake.hits().iter().all(|h| h.starts_with("GET ")),
        "nothing but reads: {:?}",
        fake.hits()
    );
    // A restart and an update of the same link in one request: the update restarts it by itself.
    let (code, body) = agent::tool(
        &r.router,
        &r.bearer,
        "propose_setup",
        json!({"title": "Both", "reason": "r", "steps": [
            {"tool": UPDATE, "why": "w", "args": {"link": "library_link"}},
            {"tool": RESTART, "why": "w", "args": {"link": "library_link"}},
        ]}),
    )
    .await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["detail"].as_str().unwrap().contains("once"), "{body}");
    assert!(fake.updates().is_empty());
    r.runtime.stop().await;
}

// ====================================================================================================================
// What the AI is told it may do, and the routes
// ====================================================================================================================

#[tokio::test(flavor = "multi_thread")]
async fn the_capabilities_list_the_two_steps_for_a_helper_that_is_set_up_and_the_read_for_everyone()
{
    let fake = Fake::new(HelperKind::LibraryLink, "0.6.2");
    let r = library(&fake).await;
    let (_, reader) = agent::token(&r.router, &r.runtime, "read").await;
    let caps = r.read("list_capabilities", json!({})).await;
    let entry = |caps: &Value, name: &str| {
        caps["connections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .unwrap()
            .clone()
    };
    let steps = json!([RESTART, UPDATE]);
    let library = entry(&caps, "playback_library");
    assert!(library["agent_can_propose"]
        .as_array()
        .unwrap()
        .iter()
        .all(|s| steps.as_array().unwrap().contains(s) || s.as_str().is_some()));
    for step in [RESTART, UPDATE] {
        assert!(
            library["agent_can_propose"]
                .as_array()
                .unwrap()
                .contains(&json!(step)),
            "{library}"
        );
        assert!(entry(&caps, "propresenter")["agent_can_propose"]
            .as_array()
            .unwrap()
            .contains(&json!(step)));
        assert!(
            !entry(&caps, "lightkey")["agent_can_propose"]
                .as_array()
                .unwrap()
                .contains(&json!(step)),
            "Lighting is not set up"
        );
    }
    for name in [
        "planning_center",
        "playback",
        "playback_library",
        "propresenter",
        "lightkey",
        "midi",
    ] {
        assert!(
            entry(&caps, name)["read_tools"]
                .as_array()
                .unwrap()
                .contains(&json!("diagnose_connections")),
            "{name}"
        );
    }
    assert!(
        caps["agent_cannot_do"].to_string().contains("restart_link"),
        "{caps}"
    );
    // A token that may only read gets the read and no step.
    let (_, read_caps) = agent::tool(&r.router, &reader, "list_capabilities", json!({})).await;
    assert!(entry(&read_caps, "playback_library")["agent_can_propose"]
        .as_array()
        .unwrap()
        .is_empty());
    let (code, diagnosis) =
        agent::tool(&r.router, &reader, "diagnose_connections", json!({})).await;
    assert_eq!(code.as_u16(), 200);
    assert_eq!(diagnosis["connections"].as_array().unwrap().len(), 7);
    // Takes no arguments.
    let (code, _) = agent::tool(
        &r.router,
        &reader,
        "diagnose_connections",
        json!({"name": "library_link"}),
    )
    .await;
    assert_eq!(code.as_u16(), 400);
    // The same answer over MCP and over REST.
    let (_, over_mcp) = agent::request(
        &r.router, "POST", "/mcp", None, Some(&r.bearer),
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "diagnose_connections", "arguments": {}}}),
    )
    .await;
    assert_eq!(over_mcp["result"]["isError"], false, "{over_mcp}");
    let rest = r.read("diagnose_connections", json!({})).await;
    assert_eq!(
        over_mcp["result"]["structuredContent"]["connections"]
            .as_array()
            .unwrap()
            .len(),
        rest["connections"].as_array().unwrap().len()
    );
    assert_eq!(
        over_mcp["result"]["structuredContent"]["summary"],
        rest["summary"]
    );
    assert_no_secret(&over_mcp, "mcp");
    r.runtime.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_six_routes_are_classified_for_their_step_and_an_ais_bearer_is_refused_on_each() {
    let fake = Fake::new(HelperKind::LibraryLink, "0.6.2");
    let r = library(&fake).await;
    let rows: Vec<_> = stagepilot_server::classified_connection_routes_for_test()
        .into_iter()
        .filter(|(_, _, class)| *class == "helper")
        .collect();
    let mut paths: Vec<&str> = rows.iter().map(|(_, p, _)| *p).collect();
    paths.sort_unstable();
    assert_eq!(
        paths,
        [
            "/api/v1/lights/lightkey/helper/restart",
            "/api/v1/lights/lightkey/helper/update",
            "/api/v1/playback-library/helper/restart",
            "/api/v1/playback-library/helper/update",
            "/api/v1/propresenter-link/helper/restart",
            "/api/v1/propresenter-link/helper/update",
        ]
    );
    let (_, reader) = agent::token(&r.router, &r.runtime, "read").await;
    for (method, path, _) in &rows {
        assert_eq!(*method, "POST");
        for bearer in [&r.bearer, &reader] {
            let (code, body) =
                agent::request(&r.router, method, path, None, Some(bearer), Value::Null).await;
            assert_eq!(code.as_u16(), 401, "{path}: {body}");
        }
    }
    assert!(fake.restarts().is_empty() && fake.updates().is_empty());
    // The lights table has the two rows too (the one that rejects a tool for anything that fires).
    let lights = stagepilot_server::classified_routes_for_test();
    assert!(lights.contains(&("POST", "/api/v1/lights/lightkey/helper/restart")));
    r.runtime.stop().await;
}

// ====================================================================================================================
// The Lightkey helper (no key: the local network is its gate) and the ProPresenter Link (keyed like the Library Link)
// ====================================================================================================================

/// The link's own view of the helper (what `/health` says), the way the Lightkey link reads it: in process, from the same fake.
struct LinkView(Fake);

#[async_trait]
impl LightkeyHttp for LinkView {
    async fn get_json(&self, url: &str, _query: &[(&str, String)]) -> Result<Value, HttpFailure> {
        let h = self.0 .0.lock().unwrap();
        if url.ends_with("/time") {
            return Ok(json!({"t": 1000.0}));
        }
        if url.ends_with("/health") {
            let mut health =
                json!({"ok": true, "lightkey": true, "version": h.version, "key": CANARY});
            if h.updater {
                health["updater"] = json!(1);
            }
            if let Some(level) = h.restart_level {
                health["restart"] = json!(level);
                health["resources"] = json!({"open_files": h.open_files, "file_limit": h.file_limit, "uptime_s": 5000,
                    "restarts_24h": 0, "last_restart": null, "path": format!("/Users/x/{CANARY}")});
            }
            return Ok(health);
        }
        Ok(json!({"events": [], "state": {"online": true, "active": [], "seq": 3}}))
    }

    async fn post_json(&self, _url: &str) -> Result<(u16, Value), HttpFailure> {
        Ok((200, json!({"ok": true})))
    }
}

async fn lightkey(fake: &Fake) -> Ctx {
    let port = fake.serve().await;
    let service = SettingsService::ephemeral_persistent(PersistentSettings {
        timezone: "UTC".into(),
        lights: LightsSettings {
            enabled: true,
            method: LightingMethod::Osc,
            osc_host: "127.0.0.1".into(),
            lightkey: LightkeySettings {
                api_url: format!("http://127.0.0.1:{port}"),
                ..LightkeySettings::default()
            },
            ..LightsSettings::default()
        },
        ..PersistentSettings::default()
    });
    let osc = Arc::new(FakeOscBackend::default());
    let view = fake.clone();
    let backends = OutputBackends {
        osc: Arc::new(move || osc.clone() as Arc<dyn OscBackend>),
        lightkey_http: Arc::new(move || Arc::new(LinkView(view.clone()))),
        ..OutputBackends::fake_midi()
    };
    let runtime = Runtime::with_backends(Arc::new(service), false, backends);
    runtime.start().await;
    let router = build_app(runtime.clone(), AppOptions { web_root: None });
    let (cookie, bearer) = agent::token(&router, &runtime, "propose").await;
    let ctx = Ctx {
        router,
        runtime,
        cookie,
        bearer,
        playback: None,
    };
    ctx.quick();
    for _ in 0..500 {
        let status = ctx.runtime.outputs.lights.lightkey_status().await;
        if status.link == stagepilot_lights::lightkey::LightkeyLink::Connected
            && status.helper.is_some()
        {
            return ctx;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the Lightkey link never connected");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_lightkey_helper_is_diagnosed_and_restarted_while_the_lights_and_takes_are_quiet() {
    let fake = Fake::new(HelperKind::Lightkey, "0.6.2");
    let r = lightkey(&fake).await;
    let ok = r.diagnosis("lightkey_helper").await;
    assert_eq!(ok["state"], "ok", "{ok}");
    assert_eq!(accepted(&ok), [RESTART], "{ok}");
    assert!(
        ok["note"]["osc"]["state"].is_string(),
        "its OSC output is diagnosed with it: {ok}"
    );
    assert_no_secret(&ok, "the lightkey diagnosis");
    // A take is being recorded (the helper says so itself): nothing is sent.
    fake.set(|h| h.recording = true);
    r.refused(
        RESTART,
        json!({"link": "lightkey_helper"}),
        "a take is being recorded",
    )
    .await;
    assert!(fake.restarts().is_empty());
    fake.set(|h| h.recording = false);
    // An older helper has no restart.
    fake.set(|h| h.restart_level = None);
    tokio::time::sleep(Duration::from_millis(50)).await;
    r.refused(
        RESTART,
        json!({"link": "lightkey_helper"}),
        "too old to restart",
    )
    .await;
    fake.set(|h| h.restart_level = Some(1));
    // Quiet: it is restarted (no body, no key: the helper's gate is the local network) and waited for.
    let view = r.run(RESTART, json!({"link": "lightkey_helper"})).await;
    let result = result_of(&view);
    assert_eq!(result["back"], true, "{view}");
    assert_eq!(fake.restarts(), [(true, 0)]);
    assert_no_secret(&view, "the lightkey restart");
    // The same for a person.
    let (code, route) = r
        .call(
            "POST",
            "/api/v1/lights/lightkey/helper/restart",
            Value::Null,
        )
        .await;
    assert_eq!(code.as_u16(), 200, "{route}");
    assert_eq!(route["back"], true);
    // By hand: an older helper that can update itself gets the signed copy (the Lightkey helper has no key; its gate is the local network).
    trust_test_bundles(&r, "0.6.2");
    r.updater().replace_bundles_for_test(
        bundle("0.6.2", names_of(HelperKind::LibraryLink), Some(TEST_SEED)),
        bundle("0.6.3", names_of(HelperKind::Lightkey), Some(TEST_SEED)),
        bundle(
            "0.1.8",
            names_of(HelperKind::ProPresenterLink),
            Some(TEST_SEED),
        ),
        &public_of(TEST_SEED),
    );
    let (code, route) = r
        .call("POST", "/api/v1/lights/lightkey/helper/update", Value::Null)
        .await;
    assert_eq!(code.as_u16(), 200, "{route}");
    assert_eq!(route["result"], "updated", "{route}");
    assert_eq!(
        (route["from"].as_str(), route["to"].as_str()),
        (Some("0.6.2"), Some("0.6.3"))
    );
    assert_eq!(fake.updates().len(), 1);
    // The helper goes away: the diagnosis says down.
    fake.go_away();
    let down = r.read("diagnose_connections", json!({})).await;
    assert!(down["summary"].is_string());
    r.runtime.stop().await;
}

async fn propresenter(fake: &Fake) -> Ctx {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let port = fake.serve().await;
    let service = SettingsService::ephemeral_persistent(PersistentSettings {
        timezone: "UTC".into(),
        integration_modes: IntegrationModes {
            timer_output: TimerOutput::Propresenter,
            ..IntegrationModes::default()
        },
        propresenter: stagepilot_core::config::ProPresenterSettings {
            enabled: true,
            host: "127.0.0.1".into(),
            port: 1025,
            ..stagepilot_core::config::ProPresenterSettings::default()
        },
        ..PersistentSettings::default()
    });
    let runtime = Runtime::with_backends(Arc::new(service), false, OutputBackends::fake_midi());
    runtime
        .propresenter_link
        .set_own_address_check(Arc::new(|_| false));
    runtime.propresenter_link.set_helper_port(port);
    runtime.propresenter_link.set_key_for_test(KEY);
    runtime.start().await;
    let router = build_app(runtime.clone(), AppOptions { web_root: None });
    let (cookie, bearer) = agent::token(&router, &runtime, "propose").await;
    let ctx = Ctx {
        router,
        runtime,
        cookie,
        bearer,
        playback: None,
    };
    ctx.quick();
    let (_, status) = ctx
        .call(
            "GET",
            "/api/v1/propresenter-link/status?check=1",
            Value::Null,
        )
        .await;
    assert_eq!(status["mode"], "helper", "{status}");
    ctx
}

async fn link_status(ctx: &Ctx) {
    ctx.runtime
        .propresenter_link
        .advance_clock(Duration::from_secs(60));
    ctx.call(
        "GET",
        "/api/v1/propresenter-link/status?check=1",
        Value::Null,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_propresenter_link_is_diagnosed_updated_and_restarted_with_its_own_signature() {
    let fake = Fake::new(HelperKind::ProPresenterLink, "0.1.7");
    fake.set(|h| h.restart_level = None);
    let r = propresenter(&fake).await;
    unsigned_tree_bundles(&r);
    let old = r.diagnosis("propresenter_link").await;
    assert_eq!(old["state"], "degraded", "{old}");
    assert_eq!(old["helper"]["running_version"], "0.1.7");
    // The plain words every connection carries.
    assert_eq!(
        (
            old["status"].as_str(),
            old["ok"].as_bool(),
            old["mark"].as_str()
        ),
        (Some("degraded"), Some(false), Some("⚠")),
        "{old}"
    );
    assert!(
        why_not(&old, RESTART).contains("too old to restart: update it first"),
        "{old}"
    );
    assert!(
        why_not(&old, UPDATE).contains("not signed"),
        "the tree carries no signature: {old}"
    );
    assert_no_secret(&old, "the ProPresenter Link diagnosis");

    // With a signed copy it is updated by hand (the ProPresenter Link's own signature, the update's own check at the helper).
    trust_test_bundles(&r, "0.6.2");
    let (code, route) = r
        .call(
            "POST",
            "/api/v1/propresenter-link/helper/update",
            Value::Null,
        )
        .await;
    assert_eq!(code.as_u16(), 200, "{route}");
    assert_eq!(route["result"], "updated", "{route}");
    assert_eq!(
        (route["from"].as_str(), route["to"].as_str()),
        (Some("0.1.7"), Some("0.1.8"))
    );
    assert_eq!(fake.updates(), [true]);
    assert_no_secret(&route, "the update route");

    // Now it can restart: the AI's step and the person's route send the same signed, empty request.
    fake.set(|h| h.restart_level = Some(1));
    link_status(&r).await;
    let view = r.run(RESTART, json!({"link": "propresenter_link"})).await;
    let result = result_of(&view);
    assert_eq!(result["back"], true, "{view}");
    assert_eq!(result["version"], "0.1.8");
    assert_eq!(fake.restarts(), [(true, 0)], "signed, no body");
    assert_no_secret(&view, "the ProPresenter restart");
    let (code, route) = r
        .call(
            "POST",
            "/api/v1/propresenter-link/helper/restart",
            Value::Null,
        )
        .await;
    assert_eq!(code.as_u16(), 200, "{route}");
    assert_eq!(route["back"], true);
    assert_eq!(fake.restarts().len(), 2);
    r.runtime.stop().await;
}
