//! BUILD-18: a screen step that needs Accessibility asks macOS once by itself and says why it did not run. A stand-in for the system
//! (no macOS, no prompt, no rig); the one installed stand-in is shared, so this file is one test.

use stagepilot_core::permissions::{self, SystemPermissions};
use stagepilot_propresenter::link::screen::{MacScreen, Screen, NO_ACCESS};
use stagepilot_propresenter::link::{ImportRequest, LinkError};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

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

fn request() -> ImportRequest {
    ImportRequest {
        multitracks_id: "212".into(),
        name: "Song".into(),
        playlist: None,
        title: None,
        lines_per_slide: None,
    }
}

#[tokio::test]
async fn a_screen_step_asks_macos_once_by_itself_and_names_the_way_forward() {
    let system = Arc::new(System::default());
    permissions::install(Arc::new(Shared(system.clone())));
    let dir = tempfile::tempdir().unwrap();
    let screen = MacScreen::new(dir.path().to_path_buf());

    let first = screen.select_library("Playback").await;
    assert!(!first.tried);
    assert_eq!(first.detail.as_deref(), Some(NO_ACCESS));
    assert_eq!(
        *system.calls.lock().unwrap(),
        ["reset Accessibility", "prompt"],
        "the stale entry goes first, then the prompt, from this process"
    );

    // The next steps say the same words and ask nothing more by themselves.
    let again = screen.select_library("Playback").await;
    assert_eq!(again.detail.as_deref(), Some(NO_ACCESS));
    assert_eq!(
        screen.import_request(&request()).await,
        Err(LinkError::CannotImport(NO_ACCESS.into()))
    );
    assert_eq!(system.calls.lock().unwrap().len(), 2);

    // The look at the screen never raises a prompt: it only says why (inside the app, on a Mac).
    let (can, why) = screen.access().await;
    assert!(!can);
    if cfg!(target_os = "macos") {
        assert_eq!(why.as_deref(), Some(NO_ACCESS));
    }
    assert_eq!(system.calls.lock().unwrap().len(), 2);
}
