//! BUILD-18: the Presenter Link card asks macOS for Accessibility through `POST /api/v1/propresenter-link/permission`, and the
//! status shows where it stands (waiting for the person, then allowed by itself). A stand-in for the system; no prompt, no rig.

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use stagepilot_core::config::TimerOutput;
use stagepilot_core::permissions::{self, SystemPermissions};
use stagepilot_core::settings::{PersistentSettings, SettingsService};
use stagepilot_server::{build_app, AppOptions, OutputBackends, Runtime};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

#[derive(Default)]
struct System {
    trusted: AtomicBool,
    calls: Mutex<Vec<String>>,
}

struct Shared(Arc<System>);

impl SystemPermissions for Shared {
    fn accessibility_trusted(&self) -> bool {
        self.0.trusted.load(Ordering::SeqCst)
    }
    fn raise_accessibility_prompt(&self) -> bool {
        self.0.calls.lock().unwrap().push("prompt".into());
        self.accessibility_trusted()
    }
    fn reset(&self, service: &str) -> bool {
        self.0
            .calls
            .lock()
            .unwrap()
            .push(format!("reset {service}"));
        true
    }
    fn open_accessibility_pane(&self) -> bool {
        self.0.calls.lock().unwrap().push("pane".into());
        true
    }
}

async fn call(app: &axum::Router, method: &str, path: &str) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::empty())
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

#[tokio::test]
async fn the_card_asks_macos_waits_and_turns_to_allowed_by_itself() {
    let app_data = tempfile::tempdir().unwrap();
    let folder = app_data.path().join("ProPresenter");
    std::fs::create_dir_all(folder.join("Libraries/Playback")).unwrap();
    let settings = SettingsService::ephemeral_persistent(PersistentSettings::default());
    let mut next = settings.snapshot();
    next.integration_modes.timer_output = TimerOutput::Propresenter;
    next.propresenter.host = "127.0.0.1".into();
    next.propresenter.link.data_folder = Some(folder.display().to_string());
    settings.save(next).unwrap();
    let rt = Runtime::with_backends(Arc::new(settings), false, OutputBackends::fake_midi());
    let app = build_app(rt, AppOptions { web_root: None });
    let status = "/api/v1/propresenter-link/status";
    let ask = "/api/v1/propresenter-link/permission";

    // Outside the app nothing can be asked: one plain sentence, and no permission in the status.
    let (code, body) = call(&app, "POST", ask).await;
    assert_eq!(code, StatusCode::CONFLICT, "{body}");
    assert!(
        body["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("StagePilot app"),
        "{body}"
    );
    let (_, body) = call(&app, "GET", status).await;
    assert_eq!(body["mode"], "local");
    assert!(body.get("permission").is_none(), "{body}");

    // Inside the app, not allowed yet.
    let system = Arc::new(System::default());
    permissions::install(Arc::new(Shared(system.clone())));
    let (_, body) = call(&app, "GET", status).await;
    assert_eq!(body["permission"]["state"], "not_allowed", "{body}");
    assert_eq!(body["permission"]["asked"], false);
    assert!(
        system.calls.lock().unwrap().is_empty(),
        "looking at the status asks nothing"
    );

    // The button: reset first, then the prompt, then waiting.
    let (code, body) = call(&app, "POST", ask).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "waiting");
    assert_eq!(body["prompt_raised"], true);
    assert_eq!(
        body["message"],
        "Waiting for you: answer the macOS prompt, then switch StagePilot on in the pane that opens."
    );
    assert_eq!(
        *system.calls.lock().unwrap(),
        ["reset Accessibility", "prompt"]
    );

    // A second press inside the minute resets and asks nothing, and says when it can ask again.
    let (_, body) = call(&app, "POST", ask).await;
    assert_eq!(body["state"], "waiting");
    assert_eq!(body["prompt_raised"], false);
    assert!(body["retry_after_s"].as_u64().unwrap() <= 60);
    assert_eq!(system.calls.lock().unwrap().len(), 2);
    let (_, body) = call(&app, "GET", status).await;
    assert_eq!(body["permission"]["state"], "waiting");

    // The person switches StagePilot on: the next status says Allowed, with no restart and no new prompt.
    system.trusted.store(true, Ordering::SeqCst);
    let (_, body) = call(&app, "GET", status).await;
    assert_eq!(body["permission"]["state"], "allowed", "{body}");
    assert_eq!(body["permission"]["message"], "Allowed.");
    assert_eq!(system.calls.lock().unwrap().len(), 2);
}
