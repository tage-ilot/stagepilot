//! The StagePilot Companion as the Mac App Store edition of StagePilot meets it: pairing through the route, the Companion's state in
//! the Presenter Link status, a wrong code that changes nothing, and the direct-download edition that needs none. The Companion is
//! the real server of `stagepilot-companion` on a loopback port with a stand-in screen; no ProPresenter, no screen, no rig.

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use stagepilot_companion::{bind, serve, Companion};
use stagepilot_core::config::TimerOutput;
use stagepilot_core::settings::{MemoryCredentialStore, PersistentSettings, SettingsService};
use stagepilot_propresenter::link::companion::pairing_code;
use stagepilot_propresenter::link::screen::{Screen, NO_ACCESS};
use stagepilot_propresenter::link::{LinkError, SelectOutcome};
use stagepilot_server::{build_app, AppOptions, OutputBackends, Runtime};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tower::ServiceExt;

struct StandIn {
    allowed: AtomicBool,
}

#[async_trait]
impl Screen for StandIn {
    async fn access(&self) -> (bool, Option<String>) {
        if self.allowed.load(Ordering::Relaxed) {
            (true, None)
        } else {
            (false, Some(NO_ACCESS.to_string()))
        }
    }
    async fn import(&self, _: &str, _: &str, _: &str) -> Result<(), LinkError> {
        Ok(())
    }
    async fn select_library(&self, _: &str) -> SelectOutcome {
        SelectOutcome {
            tried: true,
            detail: None,
        }
    }
}

async fn companion(allowed: bool) -> (u16, String) {
    let screen = Arc::new(StandIn {
        allowed: AtomicBool::new(allowed),
    });
    let companion = Arc::new(Companion::new(
        screen,
        Arc::new(MemoryCredentialStore::default()),
    ));
    let key = companion.make_key().unwrap();
    let (listener, port) = bind(None).await.unwrap();
    tokio::spawn(serve(listener, companion));
    (port, key)
}

fn app(companion_edition: bool) -> (Arc<Runtime>, Router) {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let service = SettingsService::ephemeral_persistent(PersistentSettings::default());
    let mut next = service.snapshot();
    next.integration_modes.timer_output = TimerOutput::Propresenter;
    next.propresenter.host = "127.0.0.1".into();
    service.save(next).unwrap();
    let rt = Runtime::with_backends(Arc::new(service), false, OutputBackends::fake_midi());
    if companion_edition {
        rt.propresenter_link.force_companion_for_test();
    }
    let app = build_app(rt.clone(), AppOptions { web_root: None });
    (rt, app)
}

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value, String) {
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
        String::from_utf8_lossy(&bytes).to_string(),
    )
}

const STATUS: &str = "/api/v1/propresenter-link/status?check=1";
const PAIR: &str = "/api/v1/propresenter-link/companion";

#[tokio::test]
async fn without_a_pairing_the_status_says_the_companion_is_not_installed_and_nothing_else_breaks()
{
    let (_, app) = app(true);
    let (code, body, _) = call(&app, "GET", STATUS, None).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(body["mode"], "local");
    assert_eq!(body["companion"]["state"], "not_installed");
    assert_eq!(
        body["companion"]["message"],
        "The Companion is not installed."
    );
    assert!(body["companion"]["install_url"]
        .as_str()
        .unwrap()
        .starts_with("https://"));
    // The fallback stays: nothing can be loaded from ProPresenter's search, and the status says why in plain words.
    assert_eq!(body["can_import"], false);
}

#[tokio::test]
async fn pairing_with_the_code_of_the_window_makes_the_companion_ready_and_the_code_is_never_answered(
) {
    let (port, key) = companion(true).await;
    let (_, app) = app(true);
    let code = pairing_code(port, &key);
    let (status, body, text) = call(&app, "POST", PAIR, Some(json!({ "code": code }))).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(body["state"], "ready");
    assert!(!text.contains(&key));
    let (_, body, text) = call(&app, "GET", STATUS, None).await;
    assert_eq!(body["companion"]["state"], "ready");
    assert!(!text.contains(&key));
    // Forgetting the pairing: the next status is "not installed" again.
    let (status, _, _) = call(&app, "DELETE", PAIR, None).await;
    assert_eq!(status, StatusCode::OK);
    let (_, body, _) = call(&app, "GET", STATUS, None).await;
    assert_eq!(body["companion"]["state"], "not_installed");
}

#[tokio::test]
async fn a_wrong_or_unreadable_code_changes_nothing_and_says_what_to_check() {
    let (port, key) = companion(true).await;
    let (_, app) = app(true);
    let wrong = pairing_code(port, &"A".repeat(key.len()));
    let (status, body, text) = call(&app, "POST", PAIR, Some(json!({ "code": wrong }))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        body["detail"].as_str().unwrap().contains("did not accept"),
        "{text}"
    );
    for bad in [
        json!({ "code": "nonsense" }),
        json!({ "code": 5 }),
        json!({}),
    ] {
        let (status, _, _) = call(&app, "POST", PAIR, Some(bad)).await;
        assert!(status == StatusCode::UNPROCESSABLE_ENTITY || status == StatusCode::BAD_REQUEST);
    }
    // A working pairing survives a wrong code typed afterwards.
    let (status, _, _) = call(
        &app,
        "POST",
        PAIR,
        Some(json!({ "code": pairing_code(port, &key) })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(&app, "POST", PAIR, Some(json!({ "code": wrong }))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (_, body, _) = call(&app, "GET", STATUS, None).await;
    assert_eq!(body["companion"]["state"], "ready");
}

#[tokio::test]
async fn a_companion_that_waits_for_the_permission_says_so_in_its_own_words() {
    let (port, key) = companion(false).await;
    let (_, app) = app(true);
    let (status, body, _) = call(
        &app,
        "POST",
        PAIR,
        Some(json!({ "code": pairing_code(port, &key) })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["state"], "needs_access");
    assert!(body["message"].as_str().unwrap().contains("Companion"));
}

#[tokio::test]
async fn the_direct_download_edition_has_no_companion_in_its_status_and_refuses_to_pair() {
    let (port, key) = companion(true).await;
    let (_, app) = app(false);
    let (_, body, _) = call(&app, "GET", STATUS, None).await;
    assert!(body.get("companion").is_none(), "{body}");
    let (status, _, _) = call(
        &app,
        "POST",
        PAIR,
        Some(json!({ "code": pairing_code(port, &key) })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
}
