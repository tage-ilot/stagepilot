//! The Mac App Store edition (`--features mas`) on the server side: ProPresenter's folder is the one the person chose (a
//! security-scoped bookmark), never the default `~/Documents/ProPresenter`; the folder is opened around each read; the route that
//! saves the choice exists only in this edition. Run with `cargo test -p stagepilot-server --features mas --test mas_edition`.
//! The shell's real bookmark calls are the sandbox's own and are not part of this test: a stand-in plays them.
#![cfg(feature = "mas")]

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use stagepilot_core::config::TimerOutput;
use stagepilot_core::settings::PersistentSettings;
use stagepilot_core::settings::SettingsService;
use stagepilot_propresenter::link::folder_scope::{install, SecurityScope};
use stagepilot_server::{build_app, AppOptions, OutputBackends, Runtime};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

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

/// Plays the system's bookmark calls: one bookmark text means one folder; every open access is counted.
struct Stand {
    folder: PathBuf,
    open: Arc<AtomicUsize>,
    opened: Arc<AtomicUsize>,
    asked: Mutex<Vec<String>>,
}

struct Held(Arc<AtomicUsize>);
impl Drop for Held {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl SecurityScope for Stand {
    fn resolve(&self, bookmark: &str) -> Result<PathBuf, String> {
        self.asked.lock().unwrap().push(bookmark.to_string());
        if bookmark == "QUJD" {
            Ok(self.folder.clone())
        } else {
            Err("The folder you chose was moved or deleted.".into())
        }
    }
    fn begin(&self, _folder: &Path) -> Option<Box<dyn Send + Sync>> {
        self.open.fetch_add(1, Ordering::SeqCst);
        self.opened.fetch_add(1, Ordering::SeqCst);
        Some(Box::new(Held(self.open.clone())))
    }
}

#[tokio::test]
async fn the_chosen_folder_is_the_only_folder_and_the_choice_has_its_own_route() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let service = SettingsService::ephemeral_persistent(PersistentSettings::default());
    let rt = Runtime::with_backends(Arc::new(service), false, OutputBackends::fake_midi());
    let app = build_app(rt.clone(), AppOptions { web_root: None });
    // ProPresenter on this computer.
    let mut next = rt.settings_service.snapshot();
    next.integration_modes.timer_output = TimerOutput::Propresenter;
    next.propresenter.host = "127.0.0.1".into();
    // A path saved by an older edition or imported from the direct-download edition is not used.
    next.propresenter.link.data_folder = Some("/Users/someone/Documents/ProPresenter".into());
    rt.settings_service.save(next).unwrap();

    // 1. Nothing chosen yet: the status says to choose it, in plain words, and nothing reads the default folder.
    let (code, status) = call(
        &app,
        "GET",
        "/api/v1/propresenter-link/status?check=1",
        None,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(status["mode"], "local");
    assert_eq!(status["folder_access"], "not_chosen");
    assert_eq!(status["state"], "not_answering");
    assert!(status["message"]
        .as_str()
        .unwrap()
        .contains("Choose the ProPresenter folder"));
    assert_eq!(status["libraries"], json!([]));

    // 2. The route refuses what is not a folder with a bookmark, and saves nothing.
    for bad in [
        json!({}),
        json!({"path": "/Users/x/PP"}),
        json!({"path": "relative/path", "bookmark": "QUJD"}),
        json!({"path": "/Users/x/PP", "bookmark": "not base64 !!"}),
        json!({"path": "/Users/x/PP", "bookmark": "   "}),
    ] {
        let (code, _) = call(
            &app,
            "PUT",
            "/api/v1/propresenter-link/folder",
            Some(bad.clone()),
        )
        .await;
        assert!(code == StatusCode::UNPROCESSABLE_ENTITY, "{bad}: {code}");
    }
    assert_eq!(
        rt.settings_service
            .snapshot()
            .propresenter
            .link
            .data_folder_bookmark,
        None
    );

    // 3. The shell's scope is installed, the person chose a folder: it is saved, resolved and read.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("Libraries/Playback")).unwrap();
    std::fs::create_dir_all(dir.path().join("Libraries/Songs")).unwrap();
    let (open, opened) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    assert!(install(Arc::new(Stand {
        folder: dir.path().to_path_buf(),
        open: open.clone(),
        opened: opened.clone(),
        asked: Mutex::new(vec![]),
    })));
    let (code, _) = call(
        &app,
        "PUT",
        "/api/v1/propresenter-link/folder",
        Some(json!({"path": "/Volumes/Church/ProPresenter", "bookmark": "QUJD"})),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let saved = rt.settings_service.snapshot().propresenter.link;
    assert_eq!(
        saved.data_folder.as_deref(),
        Some("/Volumes/Church/ProPresenter")
    );
    assert_eq!(saved.data_folder_bookmark.as_deref(), Some("QUJD"));
    let (_, status) = call(
        &app,
        "GET",
        "/api/v1/propresenter-link/status?check=1",
        None,
    )
    .await;
    assert_eq!(status["folder_access"], "chosen", "{status}");
    assert_eq!(status["state"], "ready");
    assert_eq!(status["libraries"], json!(["Playback", "Songs"]));
    assert_eq!(status["data_folder"], dir.path().display().to_string());
    assert!(
        opened.load(Ordering::SeqCst) >= 1,
        "the read opened the access"
    );
    assert_eq!(open.load(Ordering::SeqCst), 0, "and closed it again");
    // The bookmark is not part of any answer.
    let (_, text_status) = call(&app, "GET", "/api/v1/propresenter-link/status", None).await;
    assert!(!text_status.to_string().contains("QUJD"));

    // 4. A bookmark the system no longer opens: lost, said in words, and the person is asked to choose again.
    let (code, _) = call(
        &app,
        "PUT",
        "/api/v1/propresenter-link/folder",
        Some(json!({"path": "/Volumes/Gone/ProPresenter", "bookmark": "REVG"})),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let (_, status) = call(
        &app,
        "GET",
        "/api/v1/propresenter-link/status?check=1",
        None,
    )
    .await;
    assert_eq!(status["folder_access"], "lost");
    assert!(status["message"]
        .as_str()
        .unwrap()
        .contains("Choose it again"));
}
