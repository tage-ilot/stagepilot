//! The Companion's server in this process, a stand-in for ProPresenter's screen behind it, and `CompanionScreen` (what StagePilot
//! uses) against it over real HTTP on loopback. Nothing here touches a screen, ProPresenter or the keychain.

use async_trait::async_trait;
use stagepilot_companion::{bind, serve, Companion, VERSION};
use stagepilot_core::settings::{CredentialStore, MemoryCredentialStore};
use stagepilot_propresenter::link::companion::{
    pairing_code, sign_request, CompanionScreen, CompanionState, COMPANION_NO_ACCESS, HEADER_NONCE,
    HEADER_SIG, HEADER_TIME, OPERATIONS,
};
use stagepilot_propresenter::link::screen::{parse_found, parse_import_answer, Screen, NO_ACCESS};
use stagepilot_propresenter::link::{
    ImportRequest, LinkError, ScreenAdd, ScreenSelect, SelectOutcome,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// ProPresenter's screen as the scripts would answer: the same one-line answers (`OK|..`, `ERR|step|why`, `FOUND|x|y`) that the
/// real `MacScreen` reads, run through the same parsers, so the answers a step gives here are the ones the real scripts give.
struct FakeScreen {
    calls: Mutex<Vec<String>>,
    allowed: Mutex<bool>,
    locked: Mutex<Option<bool>>,
    import_answer: Mutex<String>,
    slow: Mutex<Duration>,
    /// Why every add says its song was not moved (`None`: it was).
    not_moved: Mutex<Option<String>>,
}

impl FakeScreen {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(vec![]),
            allowed: Mutex::new(true),
            locked: Mutex::new(Some(false)),
            import_answer: Mutex::new("OK|Song.pro".into()),
            slow: Mutex::new(Duration::ZERO),
            not_moved: Mutex::new(None),
        })
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl Screen for FakeScreen {
    async fn access(&self) -> (bool, Option<String>) {
        if *self.allowed.lock().unwrap() {
            (true, None)
        } else {
            (false, Some(NO_ACCESS.to_string()))
        }
    }
    async fn import(&self, id: &str, name: &str, playlist: &str) -> Result<(), LinkError> {
        self.import_request(&ImportRequest {
            multitracks_id: id.into(),
            name: name.into(),
            playlist: Some(playlist.into()),
            title: None,
            lines_per_slide: None,
        })
        .await
    }
    async fn import_request(&self, request: &ImportRequest) -> Result<(), LinkError> {
        self.calls.lock().unwrap().push(format!(
            "import {}|{}|{}|{}|{:?}",
            request.multitracks_id,
            request.name,
            request.playlist.clone().unwrap_or_default(),
            request.title.clone().unwrap_or_default(),
            request.lines_per_slide
        ));
        let wait = *self.slow.lock().unwrap();
        tokio::time::sleep(wait).await;
        let answer = self.import_answer.lock().unwrap().clone();
        parse_import_answer(&answer)
    }
    async fn playlist_move(&self, request: &ScreenAdd) -> Result<Option<String>, LinkError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("move {}|{}", request.item, request.playlist));
        Ok(self.not_moved.lock().unwrap().clone())
    }
    async fn playlist_add(&self, request: &ScreenAdd) -> Result<Option<String>, LinkError> {
        self.calls.lock().unwrap().push(format!(
            "add {}|{}|{}|{}|{}|{:?}",
            request.library,
            request.item,
            request.playlist,
            request.playlist_index,
            request.playlists,
            request.after
        ));
        Ok(self.not_moved.lock().unwrap().clone())
    }
    async fn select_item(&self, request: &ScreenSelect) -> Result<(), LinkError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("select_item {}|{}", request.playlist, request.item));
        Ok(())
    }
    async fn select_library(&self, name: &str) -> SelectOutcome {
        self.calls.lock().unwrap().push(format!("select {name}"));
        match parse_found("FOUND|120|340") {
            Some(_) => SelectOutcome {
                tried: true,
                detail: None,
            },
            None => SelectOutcome {
                tried: false,
                detail: Some("not found".into()),
            },
        }
    }
    async fn locked(&self) -> Option<bool> {
        *self.locked.lock().unwrap()
    }
}

struct Rig {
    screen: Arc<FakeScreen>,
    companion: Arc<Companion>,
    port: u16,
    key: String,
    /// What the Companion's clock says (seconds); `CompanionScreen` uses the real one unless a test moves it.
    now: Arc<AtomicU64>,
}

fn real_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

async fn rig() -> Rig {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let screen = FakeScreen::new();
    let now = Arc::new(AtomicU64::new(real_seconds()));
    let clock = now.clone();
    let companion = Arc::new(
        Companion::new(screen.clone(), Arc::new(MemoryCredentialStore::default()))
            .with_clock(Box::new(move || clock.load(Ordering::Relaxed))),
    );
    let key = companion.make_key().unwrap();
    let (listener, port) = bind(None).await.unwrap();
    tokio::spawn(serve(listener, companion.clone()));
    Rig {
        screen,
        companion,
        port,
        key,
        now,
    }
}

fn client_for(code: &str, now: &Arc<AtomicU64>) -> CompanionScreen {
    let store = MemoryCredentialStore::default();
    store.set_secret(code).unwrap();
    let clock = now.clone();
    CompanionScreen::new(Arc::new(store))
        .with_clock(Box::new(move || clock.load(Ordering::Relaxed)))
}

fn paired(rig: &Rig) -> CompanionScreen {
    client_for(&pairing_code(rig.port, &rig.key), &rig.now)
}

struct Raw {
    status: u16,
    body: serde_json::Value,
}

/// One request exactly as given: the tests make bad ones with it, which `CompanionScreen` never would.
#[allow(clippy::too_many_arguments)] // a test helper that must be able to build any bad request
async fn raw(
    port: u16,
    method: &str,
    path: &str,
    key: &str,
    time: u64,
    nonce: &str,
    body: &[u8],
    host: Option<&str>,
) -> Raw {
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let signature = sign_request(key, method, path, time, nonce, body);
    let mut request = http
        .request(
            method.parse().unwrap(),
            format!("http://127.0.0.1:{port}{path}"),
        )
        .header(HEADER_TIME, time.to_string())
        .header(HEADER_NONCE, nonce)
        .header(HEADER_SIG, signature)
        .body(body.to_vec());
    if let Some(host) = host {
        request = request.header("host", host);
    }
    let response = request.send().await.unwrap();
    Raw {
        status: response.status().as_u16(),
        body: response
            .text()
            .await
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(serde_json::Value::Null),
    }
}

#[tokio::test]
async fn stagepilot_drives_the_screen_through_the_companion() {
    let rig = rig().await;
    let screen = paired(&rig);
    let status = screen.status().await;
    assert_eq!(status.state, CompanionState::Ready, "{status:?}");
    assert_eq!(status.version.as_deref(), Some(VERSION));
    assert_eq!(screen.access().await, (true, None));
    assert_eq!(screen.locked().await, Some(false));
    *rig.screen.locked.lock().unwrap() = Some(true);
    assert_eq!(screen.locked().await, Some(true));
    *rig.screen.locked.lock().unwrap() = None;
    assert_eq!(screen.locked().await, None);
    assert_eq!(
        screen.select_library("Playback").await,
        SelectOutcome {
            tried: true,
            detail: None
        }
    );
    screen
        .import_request(&ImportRequest {
            multitracks_id: "123456".into(),
            name: "Song Name".into(),
            playlist: Some("Sunday".into()),
            title: Some("Song".into()),
            lines_per_slide: Some(2),
        })
        .await
        .unwrap();
    screen
        .playlist_add(&ScreenAdd {
            library: "Playback".into(),
            item: "Song Name".into(),
            playlist: "Sunday".into(),
            playlist_index: 1,
            playlists: 3,
            libraries: 2,
            after: Some("Last".into()),
        })
        .await
        .unwrap();
    // The reason a song was not moved crosses the wire, for an add and for the move that tries again.
    *rig.screen.not_moved.lock().unwrap() =
        Some("The playlist is not exactly once in the sidebar.".into());
    let ask = ScreenAdd {
        library: "Playback".into(),
        item: "Song Name".into(),
        playlist: "Sunday".into(),
        playlist_index: 1,
        playlists: 3,
        libraries: 2,
        after: Some("Last".into()),
    };
    let why = Some("The playlist is not exactly once in the sidebar.".to_string());
    assert_eq!(screen.playlist_add(&ask).await.unwrap(), why);
    assert_eq!(screen.playlist_move(&ask).await.unwrap(), why);
    assert_eq!(
        rig.screen.calls(),
        vec![
            "select Playback".to_string(),
            "import 123456|Song Name|Sunday|Song|Some(2)".to_string(),
            "add Playback|Song Name|Sunday|1|3|Some(\"Last\")".to_string(),
            "add Playback|Song Name|Sunday|1|3|Some(\"Last\")".to_string(),
            "move Song Name|Sunday".to_string(),
        ]
    );
}

#[tokio::test]
async fn selecting_a_playlist_row_crosses_the_wire_and_a_bad_name_never_reaches_the_screen() {
    let rig = rig().await;
    let screen = paired(&rig);
    screen
        .select_item(&ScreenSelect {
            playlist: "Sunday".into(),
            item: "Song Name (1)".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        rig.screen.calls(),
        vec!["select_item Sunday|Song Name (1)".to_string()]
    );
    // A name with a control character is refused by the Companion before any screen job.
    let refused = screen
        .select_item(&ScreenSelect {
            playlist: "Sunday".into(),
            item: "Song\nName".into(),
        })
        .await;
    assert!(refused.is_err());
    assert_eq!(rig.screen.calls().len(), 1);
}

#[tokio::test]
async fn a_step_that_stops_keeps_its_name_and_a_missing_permission_names_the_companion() {
    let rig = rig().await;
    let screen = paired(&rig);
    *rig.screen.import_answer.lock().unwrap() =
        "ERR|type the song number|The Search panel has no text field.".into();
    let error = screen.import("123", "Song", "").await.unwrap_err();
    assert_eq!(
        error,
        LinkError::Screen {
            step: "type the song number".into(),
            message: "The Search panel has no text field.".into()
        }
    );
    // The script's own "check" answer is the missing permission.
    *rig.screen.import_answer.lock().unwrap() = "ERR|check|x".into();
    assert_eq!(
        screen.import("123", "Song", "").await.unwrap_err(),
        LinkError::CannotImport(COMPANION_NO_ACCESS.to_string())
    );
    *rig.screen.allowed.lock().unwrap() = false;
    let fresh = paired(&rig);
    let status = fresh.status().await;
    assert_eq!(status.state, CompanionState::NeedsAccess);
    assert_eq!(status.message, COMPANION_NO_ACCESS);
    assert_eq!(
        fresh.access().await,
        (false, Some(COMPANION_NO_ACCESS.to_string()))
    );
    // Nothing is tried on a screen that may not be controlled.
    let before = rig.screen.calls().len();
    assert!(!fresh.select_library("Playback").await.tried);
    assert_eq!(rig.screen.calls().len(), before);
}

#[tokio::test]
async fn a_wrong_key_is_refused_and_nothing_is_done() {
    let rig = rig().await;
    let wrong = "0".repeat(64);
    let screen = client_for(&pairing_code(rig.port, &wrong), &rig.now);
    assert_eq!(
        screen.import("123", "Song", "").await.unwrap_err(),
        LinkError::Refused(401)
    );
    assert_eq!(screen.status().await.state, CompanionState::NeedsPairing);
    assert!(rig.screen.calls().is_empty());
    // The right key on the wrong port: nothing answers.
    let (closed, _) = bind(None).await.unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let silent = client_for(&pairing_code(port, &rig.key), &rig.now);
    assert_eq!(silent.status().await.state, CompanionState::NotAnswering);
}

#[tokio::test]
async fn a_request_can_be_used_once() {
    let rig = rig().await;
    let time = real_seconds();
    let first = raw(
        rig.port,
        "POST",
        "/v1/check_access",
        &rig.key,
        time,
        "nonce-aaaa-1",
        b"{}",
        None,
    )
    .await;
    assert_eq!(first.status, 200, "{:?}", first.body);
    let again = raw(
        rig.port,
        "POST",
        "/v1/check_access",
        &rig.key,
        time,
        "nonce-aaaa-1",
        b"{}",
        None,
    )
    .await;
    assert_eq!(
        (again.status, again.body["code"].as_str()),
        (401, Some("replay"))
    );
    let other = raw(
        rig.port,
        "POST",
        "/v1/check_access",
        &rig.key,
        time,
        "nonce-aaaa-2",
        b"{}",
        None,
    )
    .await;
    assert_eq!(other.status, 200);
}

#[tokio::test]
async fn a_clock_that_is_off_by_more_than_a_minute_is_refused() {
    let rig = rig().await;
    let now = rig.now.load(Ordering::Relaxed);
    for (offset, ok) in [
        (0i64, true),
        (59, true),
        (-59, true),
        (61, false),
        (-61, false),
        (3600, false),
    ] {
        let time = now.checked_add_signed(offset).unwrap();
        let nonce = format!("clock-nonce-{offset}");
        let answer = raw(
            rig.port,
            "POST",
            "/v1/check_access",
            &rig.key,
            time,
            &nonce,
            b"{}",
            None,
        )
        .await;
        assert_eq!(answer.status == 200, ok, "{offset}: {:?}", answer.body);
        if !ok {
            assert_eq!(answer.body["code"], "clock");
        }
    }
    // Through the client: its clock an hour ahead.
    let screen = paired(&rig);
    rig.now.store(now + 3600, Ordering::Relaxed);
    let late = client_for(
        &pairing_code(rig.port, &rig.key),
        &Arc::new(AtomicU64::new(now)),
    );
    assert_eq!(
        late.import("1", "x", "").await.unwrap_err(),
        LinkError::Refused(401)
    );
    drop(screen);
}

#[tokio::test]
async fn a_changed_body_a_bad_signature_and_a_missing_one_are_refused() {
    let rig = rig().await;
    let time = real_seconds();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!("http://127.0.0.1:{}/v1/search_import", rig.port);
    let body = br#"{"multitracks_id":"123","name":"Song"}"#;
    let signature = sign_request(
        &rig.key,
        "POST",
        "/v1/search_import",
        time,
        "body-nonce-1",
        body,
    );
    let swapped = br#"{"multitracks_id":"999","name":"Song"}"#;
    let answer = http
        .post(&url)
        .header(HEADER_TIME, time.to_string())
        .header(HEADER_NONCE, "body-nonce-1")
        .header(HEADER_SIG, &signature)
        .body(swapped.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status().as_u16(), 401);
    let unsigned = http.post(&url).body(body.to_vec()).send().await.unwrap();
    assert_eq!(unsigned.status().as_u16(), 401);
    let junk = http
        .post(&url)
        .header(HEADER_TIME, "soon")
        .header(HEADER_NONCE, "x")
        .header(HEADER_SIG, "nothex")
        .send()
        .await
        .unwrap();
    assert_eq!(junk.status().as_u16(), 401);
    assert!(rig.screen.calls().is_empty());
}

#[tokio::test]
async fn the_companion_refuses_every_operation_that_is_not_in_its_list() {
    let rig = rig().await;
    assert_eq!(
        OPERATIONS,
        [
            "check_access",
            "screen_is_free",
            "select_library",
            "search_import",
            "playlist_add",
            "playlist_move",
            "select_item"
        ]
    );
    let time = real_seconds();
    let mut n = 0;
    // Signed with the right key, so the only thing wrong is the operation.
    for path in [
        "/v1/run_script",
        "/v1/exec",
        "/v1/shell",
        "/v1/osascript",
        "/v1/check_access/extra",
        "/v1/",
        "/v1",
        "/v2/check_access",
        "/check_access",
        "/v1/%2e%2e/check_access",
        "/v1/CHECK_ACCESS",
        "/",
    ] {
        n += 1;
        let answer = raw(
            rig.port,
            "POST",
            path,
            &rig.key,
            time,
            &format!("refuse-nonce-{n}"),
            br#"{"script":"do shell script \"id\""}"#,
            None,
        )
        .await;
        assert!(
            matches!(answer.status, 404 | 400),
            "{path}: {} {:?}",
            answer.status,
            answer.body
        );
    }
    // A listed operation with the wrong method.
    let get = raw(
        rig.port,
        "GET",
        "/v1/check_access",
        &rig.key,
        time,
        "refuse-nonce-get",
        b"",
        None,
    )
    .await;
    assert_eq!(get.status, 405);
    // Not signed at all: 401 for any /v1 path, so nothing about the list leaks.
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    for path in ["run_script", "check_access"] {
        let answer = http
            .post(format!("http://127.0.0.1:{}/v1/{path}", rig.port))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status().as_u16(), 401, "{path}");
    }
    assert!(
        rig.screen.calls().is_empty(),
        "nothing reached the screen: {:?}",
        rig.screen.calls()
    );
}

#[tokio::test]
async fn only_checked_values_reach_the_scripts() {
    let rig = rig().await;
    let time = real_seconds();
    let mut n = 0;
    for (path, body) in [
        (
            "/v1/search_import",
            r#"{"multitracks_id":"12; rm -rf /","name":"Song"}"#,
        ),
        (
            "/v1/search_import",
            r#"{"multitracks_id":"123","name":"a/../b"}"#,
        ),
        (
            "/v1/search_import",
            r#"{"multitracks_id":"123","name":"x","playlist":"a\nb"}"#,
        ),
        (
            "/v1/search_import",
            r#"{"multitracks_id":"123","name":"x","lines_per_slide":3}"#,
        ),
        ("/v1/search_import", r#"{"name":"x"}"#),
        ("/v1/search_import", "not json"),
        ("/v1/select_library", r#"{"name":"../Songs"}"#),
        ("/v1/select_library", r#"{"name":""}"#),
        (
            "/v1/playlist_add",
            r#"{"library":"Playback","item":"a\u0007","playlist":"p","playlist_index":0,"playlists":1,"after":null}"#,
        ),
    ] {
        n += 1;
        let answer = raw(
            rig.port,
            "POST",
            path,
            &rig.key,
            time,
            &format!("value-nonce-{n}"),
            body.as_bytes(),
            None,
        )
        .await;
        assert_eq!(answer.status, 400, "{path} {body}: {:?}", answer.body);
    }
    assert!(rig.screen.calls().is_empty(), "{:?}", rig.screen.calls());
}

#[tokio::test]
async fn a_request_that_names_another_host_is_refused() {
    let rig = rig().await;
    let time = real_seconds();
    let answer = raw(
        rig.port,
        "POST",
        "/v1/check_access",
        &rig.key,
        time,
        "host-nonce-1",
        b"{}",
        Some("evil.example:80"),
    )
    .await;
    assert_eq!(answer.status, 403);
    let health = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("http://127.0.0.1:{}/health", rig.port))
        .header("host", "evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(health.status().as_u16(), 403);
}

#[tokio::test]
async fn health_says_the_name_and_version_and_nothing_secret() {
    let rig = rig().await;
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let answer = http
        .get(format!("http://127.0.0.1:{}/health", rig.port))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status().as_u16(), 200);
    let text = answer.text().await.unwrap();
    assert!(!text.contains(&rig.key));
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["app"], "StagePilot Companion");
    assert_eq!(body["version"], VERSION);
    assert_eq!(body["paired"], true);
    // No other unsigned route, and no query on health.
    for path in [
        "/",
        "/v1/check_access",
        "/health/x",
        "/health?x=1",
        "/status",
    ] {
        let other = http
            .get(format!("http://127.0.0.1:{}{path}", rig.port))
            .send()
            .await
            .unwrap();
        assert!(matches!(other.status().as_u16(), 401 | 404), "{path}");
    }
}

#[tokio::test]
async fn one_screen_job_at_a_time() {
    let rig = rig().await;
    *rig.screen.slow.lock().unwrap() = Duration::from_millis(600);
    let a = paired(&rig);
    let b = paired(&rig);
    let first = tokio::spawn(async move { a.import("111", "One", "").await });
    tokio::time::sleep(Duration::from_millis(150)).await;
    let second = b.import("222", "Two", "").await;
    assert!(matches!(second, Err(LinkError::Busy(_))), "{second:?}");
    assert_eq!(first.await.unwrap(), Ok(()));
}

#[tokio::test]
async fn a_new_key_ends_the_old_pairing_and_a_removed_key_ends_all() {
    let rig = rig().await;
    let old = paired(&rig);
    assert_eq!(old.status().await.state, CompanionState::Ready);
    assert!(rig.companion.paired_seen());
    let new_key = rig.companion.make_key().unwrap();
    assert_ne!(new_key, rig.key);
    assert!(
        !rig.companion.paired_seen(),
        "a new key has not been used yet"
    );
    // The first look is remembered for a while; a fresh client asks again.
    assert_eq!(
        paired(&rig).status().await.state,
        CompanionState::NeedsPairing
    );
    let fresh = client_for(&pairing_code(rig.port, &new_key), &rig.now);
    assert_eq!(fresh.status().await.state, CompanionState::Ready);
    assert!(rig.companion.paired_seen());
    rig.companion.remove_key().unwrap();
    assert!(!rig.companion.has_key());
    let answer = raw(
        rig.port,
        "POST",
        "/v1/check_access",
        &new_key,
        real_seconds(),
        "removed-nonce-1",
        b"{}",
        None,
    )
    .await;
    assert_eq!(
        (answer.status, answer.body["code"].as_str()),
        (401, Some("not_paired"))
    );
}

/// A Companion older than StagePilot needs: only the answer to `check_access` matters.
#[tokio::test]
async fn an_old_companion_is_asked_to_be_updated_and_is_not_used() {
    use axum::routing::post;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let key = "k".repeat(40);
    let app = axum::Router::new().route(
        "/v1/check_access",
        post(|| async {
            axum::Json(serde_json::json!({ "ok": true, "version": "0.0.1", "api": 1 }))
        }),
    );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    let screen = client_for(
        &pairing_code(port, &key),
        &Arc::new(AtomicU64::new(real_seconds())),
    );
    let status = screen.status().await;
    assert_eq!(status.state, CompanionState::Outdated);
    assert!(
        status.message.starts_with("Update the Companion"),
        "{}",
        status.message
    );
    assert_eq!(status.version.as_deref(), Some("0.0.1"));
    assert!(!screen.access().await.0);
}
