//! The routes a window asks again and again while nothing happens (the Playback status twice a second, ProPresenter, the follower, the
//! Library Link, the header) must never copy the saved settings. On the rig the settings file was 49 MB (every song's lighting data) and a
//! whole copy of it per poll made StagePilot busy and its memory move all day while it sat idle.

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use stagepilot_core::settings::{PersistentSettings, SettingsService};
use stagepilot_server::{build_app, AppOptions, OutputBackends, Runtime};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;
use tower::ServiceExt;

/// About 50 MB of saved settings: 20 000 songs' lighting data with a long name each (what the rig's settings.json was).
fn fifty_megabytes() -> PersistentSettings {
    let mut base = PersistentSettings::default();
    let name = "x".repeat(2_500);
    for i in 0..20_000 {
        let key = format!("song-{i}");
        base.lights.cue_maps.insert(
            key.clone(),
            serde_json::from_value(serde_json::json!({"song_key": key, "song_title": name}))
                .unwrap(),
        );
    }
    base
}

/// What the window asks for on its own, on any view (the paths of a 30 minute capture of the real frontend).
const POLLED: &[&str] = &[
    "/api/v1/state",
    "/api/v1/health",
    "/api/v1/access",
    "/api/v1/playback-api/status",
    "/api/v1/playback-api/events",
    "/api/v1/propresenter",
    "/api/v1/propresenter-follow/status",
    "/api/v1/propresenter-link/status",
    "/api/v1/playback-library/status",
    "/api/v1/playback-library/plan",
    "/api/v1/planning-center/status",
    "/api/v1/midi/messages",
    "/api/v1/lights",
    "/api/v1/remote-access",
];

async fn get(app: &axum::Router, path: &str, origin: Option<&str>) -> StatusCode {
    let mut builder = Request::builder().method("GET").uri(path);
    if let Some(origin) = origin {
        builder = builder.header(header::ORIGIN, origin);
    }
    let mut request = builder.body(Body::empty()).unwrap();
    request.extensions_mut().insert(ConnectInfo(
        "127.0.0.1:50000".parse::<SocketAddr>().unwrap(),
    ));
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let _ = response.into_body().collect().await;
    status
}

#[tokio::test]
async fn the_polled_routes_never_copy_the_settings_however_big_they_are() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let settings = SettingsService::ephemeral_persistent(fifty_megabytes());
    // The dashboard guard is on, as in the desktop and the headless server.
    let rt = Runtime::with_backends(Arc::new(settings), true, OutputBackends::fake_midi());
    let app = build_app(rt.clone(), AppOptions { web_root: None });

    let t = Instant::now();
    for _ in 0..10 {
        let _ = rt.settings_service.snapshot();
    }
    println!(
        "one whole copy of the 50 MB settings: {:?}",
        t.elapsed() / 10
    );
    let mut offenders = vec![];
    let began = Instant::now();
    // The desktop window (its own origin: the guard lets it in) and a browser window (no PIN: the guard looks at the settings first).
    for origin in [Some("http://tauri.localhost"), None] {
        for path in POLLED {
            let before = rt.settings_service.copies();
            for _ in 0..5 {
                get(&app, path, origin).await;
            }
            let copies = rt.settings_service.copies() - before;
            if copies > 0 {
                offenders.push(format!(
                    "{path} ({}): {copies} copies in 5 asks",
                    origin.unwrap_or("browser")
                ));
            }
        }
    }
    println!(
        "{} asks with 50 MB of settings: {:?}",
        2 * 5 * POLLED.len(),
        began.elapsed()
    );
    assert!(
        offenders.is_empty(),
        "a poll copied the whole settings (every song's rows): {offenders:#?}"
    );
}
