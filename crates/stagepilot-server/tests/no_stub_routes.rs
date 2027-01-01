//! t4: no `/api/v1` route may answer with a hard-coded 503 "not ported yet" stub.
//!
//! In rc.4 the Planning Center length routes always answered 503 although the service behind them
//! existed, and no test noticed because the stub was also the documented "not connected" answer.
//! This test scans the route sources. A 503 with a fixed message is only allowed when it is a
//! real condition check, and each one must be listed here so a new one is a conscious decision.

use std::fs;
use std::path::Path;

#[tokio::test]
async fn gliding_lyrics_has_a_real_platform_gate() {
    use axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use stagepilot_core::settings::{PersistentSettings, SettingsService};
    use stagepilot_server::{app::COOKIE_NAME, build_app, AppOptions, Runtime};
    use std::sync::Arc;
    use tower::ServiceExt;

    let settings = PersistentSettings {
        web_dashboard_pin_enabled: true,
        ..Default::default()
    };
    let runtime = Runtime::new(
        Arc::new(SettingsService::ephemeral_persistent(settings)),
        false,
    );
    let cookie = format!("{COOKIE_NAME}={}", runtime.sessions.create());
    let app = build_app(runtime, AppOptions { web_root: None });
    let path = "/api/v1/propresenter/gliding-lyrics";
    let reason = if cfg!(all(target_os = "macos", not(feature = "mas"))) {
        "The Stage Screen Animated Movement helper is not installed."
    } else {
        "On a Mac with ProPresenter on the same computer"
    };
    for (method, uri, body, code) in [
        ("GET", path.to_owned(), "", 200),
        (
            "POST",
            format!("{path}/setup"),
            r#"{"action":"remove","confirmed":true}"#,
            409,
        ),
    ] {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("cookie", &cookie)
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), code);
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        if method == "GET" {
            assert_eq!(answer["available"], false);
        }
        assert!(answer.to_string().contains(reason), "{answer}");
    }
}

/// Wording a stub uses. None of it may appear in the server's route code.
const STUB_PHRASES: &[&str] = &[
    "not ported",
    "not available in this build",
    "not implemented",
    "pc_unavailable",
    "is a stub",
    "stubbed",
];

/// Fixed-message 503s that are real conditions (the condition is named next to each one).
const ALLOWED_FIXED_503: &[&str] = &[
    // pco_routes.rs: the build has no Planning Center OAuth client id.
    "This build of StagePilot cannot sign in to Planning Center.",
    // pco_routes.rs: loading the selected plan failed.
    "Planning Center could not process the plan selection.",
    // playback_library.rs: writing the selected setlist to local storage failed.
    "StagePilot could not save the Playback setlist choice.",
    // routes_outputs.rs: writing the choice to local storage failed.
    "StagePilot could not save the countdown setting.",
];

fn sources() -> Vec<(String, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files: Vec<_> = fs::read_dir(&dir)
        .expect("src directory")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "rs"))
        .collect();
    files.sort();
    files
        .into_iter()
        .map(|p| {
            let text = fs::read_to_string(&p).expect("readable source");
            (p.file_name().unwrap().to_string_lossy().into_owned(), text)
        })
        .collect()
}

/// Collapse whitespace so a call split over several lines is one string.
fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn no_route_source_carries_stub_wording() {
    for (name, text) in sources() {
        let lower = text.to_lowercase();
        for phrase in STUB_PHRASES {
            assert!(
                !lower.contains(phrase),
                "{name} contains the stub wording {phrase:?}: wire the real service instead"
            );
        }
    }
}

#[test]
fn every_fixed_message_503_is_a_listed_condition() {
    for (name, text) in sources() {
        let flat = squash(&text);
        for call in ["http_error(503, \"", "http_error( 503, \""] {
            let mut rest = flat.as_str();
            while let Some(at) = rest.find(call) {
                let after = &rest[at + call.len()..];
                let message = after.split('"').next().unwrap_or_default();
                assert!(
                    ALLOWED_FIXED_503.contains(&message),
                    "{name}: a route answers a fixed 503 {message:?}. If it is a real condition, \
                     list it in ALLOWED_FIXED_503; if it stands in for an unported feature, wire \
                     the feature"
                );
                rest = after;
            }
        }
    }
}
