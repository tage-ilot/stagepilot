//! The fakes the VerseVision tests share: a made-up ProPresenter library folder (real files in a temporary folder), an
//! in-memory Bible, StagePilot's in-memory ProPresenter playlist API. No real library, no real Bible service.
#![allow(dead_code)]

use super::agent;
use serde_json::{json, Value};
use stagepilot_core::settings::{
    MemoryCredentialStore, PersistentSettings, SettingsFileStore, SettingsService,
};
use stagepilot_propresenter::link::api::fake::{entry_uuid, FakeApi, Loading};
use stagepilot_propresenter::link::fake::FakeHost;
use stagepilot_server::{build_app, AppOptions, OutputBackends, Runtime};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use versevision_core::bibles::InMemoryBible;
use versevision_core::config::AppConfig;
use versevision_pp::clock::SystemClock;
use versevision_pp::errors::VvResult;
use versevision_pp::process::FixedProbe;
use versevision_pp::transport::{LocalTransport, Transport};
use versevision_web::{BibleHandle, TransportFactory};

pub const VERSES: &str = "import_verses_to_propresenter";
pub const POINTS: &str = "import_sermon_points_to_propresenter";
pub const SAMPLE: &[u8] = include_bytes!("../fixtures/versevision/Sample.pro");
pub const CANARY: &str = "CANARY_BIBLE_KEY_ZX81_never_shown";
pub const LICENSED: &str = "For God so loved the world, that he gave his one and only Son";
pub const NAME: &str = "John 3.16-18 (NIV)";

/// VerseVision's settings as the page's template setup saves them (the template is the Sample presentation of the library).
pub fn config(root: &Path) -> String {
    format!(
        r#"[propresenter]
host = "127.0.0.1"
port = 1
timeout_seconds = 1.0

[node]
type = "local"
library_root = "{root}/Libraries"
theme_root = "{root}/Themes"

[presentation_template]
presentation_uuid = "P1"
presentation_name = "Sample"
cue_uuid = "F94169B4-CB51-43C7-9851-EB802EAE7FA9"
reference_object = "Reference"
body_object = "Verse"
style_fingerprint = "f77d14c989584cd1977f3d9b47b1dcb5a9dcc0c05e5636845ffbd83a8669e170"
point_cue_uuid = "AD76111D-58E1-4023-8011-8FD4EEBC7748"
point_object = "Sermon Point"
point_style_fingerprint = "d536252b926bfac893800355d8eea011bd228e5deca09a00bf469b4e0476974b"

[output]
library = "Verses"

[bible]
default_version = "NIV"
"#,
        root = root.display().to_string().replace('\\', "/")
    )
}

pub fn bible() -> InMemoryBible {
    InMemoryBible::from_json(
        &json!({
            "NIV John 3:16": format!("{LICENSED}."),
            "NIV John 3:17": "For God did not send his Son into the world to condemn the world.",
            "NIV John 3:18": "Whoever believes in him is not condemned.",
            "NIV Psalms 23:1": "The Lord is my shepherd, I lack nothing.",
            "ESV John 3:16": "ESV: For God so loved the world.",
        })
        .to_string(),
    )
    .unwrap()
}

/// What the VerseVision engine asked of ProPresenter's files and API, so a test can say what it never did.
pub struct Recording {
    pub inner: LocalTransport,
    pub calls: Arc<Mutex<Vec<String>>>,
    /// While closed, writing a file waits (a test changes the world in the middle of an import).
    pub gate: Arc<AtomicBool>,
    pub simulation: Option<Arc<dyn SwapSimulation>>,
}

/// The ProPresenter side of a running swap, with the actual library files still on disk.
pub trait SwapSimulation: Send + Sync {
    fn get(&self, route: &str) -> VvResult<Value>;
    fn put(&self, route: &str, body: &Value) -> VvResult<()>;
    fn before_delete(&self, _remote: &Path) -> VvResult<()> {
        Ok(())
    }
    fn before_backup(&self) {}
}

impl Recording {
    pub fn note(&self, what: &str) {
        self.calls.lock().unwrap().push(what.to_string());
    }
}

impl Transport for Recording {
    fn description(&self) -> String {
        self.inner.description()
    }
    fn api_get(&self, route: &str) -> VvResult<Value> {
        self.note(&format!("api_get {route}"));
        match &self.simulation {
            Some(fake) => fake.get(route),
            None => self.inner.api_get(route),
        }
    }
    fn api_put(&self, route: &str, body: &Value) -> VvResult<()> {
        self.note(&format!("api_put {route}"));
        match &self.simulation {
            Some(fake) => fake.put(route, body),
            None => self.inner.api_put(route, body),
        }
    }
    fn is_running(&self) -> bool {
        self.inner.is_running()
    }
    fn quit_app(&self) -> VvResult<()> {
        self.note("quit_app");
        self.inner.quit_app()
    }
    fn launch_app(&self) -> VvResult<()> {
        self.note("launch_app");
        self.inner.launch_app()
    }
    fn fetch_file(&self, remote: &str, local: &Path) -> VvResult<String> {
        self.inner.fetch_file(remote, local)
    }
    fn install_file(&self, local: &Path, remote: &str, sha: &str) -> VvResult<String> {
        self.note("install_file");
        self.inner.install_file(local, remote, sha)
    }
    fn find_presentation(&self, name: &str, library: Option<&str>) -> Vec<String> {
        self.inner.find_presentation(name, library)
    }
    fn library_folder(&self, library: &str) -> String {
        self.inner.library_folder(library)
    }
    fn fetch_themes(&self, dest: &Path) -> VvResult<()> {
        self.inner.fetch_themes(dest)
    }
    fn create_file(&self, local: &Path, remote: &str) -> VvResult<String> {
        self.note(&format!(
            "create_file {}",
            Path::new(remote).file_name().unwrap().to_string_lossy()
        ));
        while self.gate.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.inner.create_file(local, remote)
    }
    fn delete_created_file(&self, remote: &str, cues: usize) -> VvResult<String> {
        self.note("delete_created_file");
        self.inner.delete_created_file(remote, cues)
    }
    fn rename_file(&self, old: &str, new: &str) -> VvResult<()> {
        self.note("rename_file");
        self.inner.rename_file(old, new)
    }
    fn delete_file(&self, remote: &str, sha: &str) -> VvResult<String> {
        self.note("delete_file");
        if let Some(fake) = &self.simulation {
            fake.before_delete(Path::new(remote))?;
        }
        self.inner.delete_file(remote, sha)
    }
    fn backup_file(&self, remote: &str) -> VvResult<String> {
        self.note("backup_file");
        if let Some(fake) = &self.simulation {
            fake.before_backup();
        }
        self.inner.backup_file(remote)
    }
    fn restore_backup(&self, backup: &str, remote: &str) -> VvResult<()> {
        self.note("restore_backup");
        self.inner.restore_backup(backup, remote)
    }
}

pub struct World {
    pub rt: Arc<Runtime>,
    pub app: axum::Router,
    pub dir: tempfile::TempDir,
    pub host: Arc<FakeHost>,
    pub api: Arc<FakeApi>,
    pub playlist: String,
    pub calls: Arc<Mutex<Vec<String>>>,
    pub probe: Arc<FixedProbe>,
    pub gate: Arc<AtomicBool>,
    pub cookie: String,
    pub bearer: String,
}

impl World {
    pub fn library(&self) -> PathBuf {
        self.dir.path().join("Libraries").join("Verses")
    }

    pub fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.library())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".pro"))
            .collect();
        names.sort();
        names
    }

    pub fn history(&self) -> Vec<Value> {
        let path = self.dir.path().join("versevision/data/imports.json");
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok())
            .unwrap_or_default()
    }

    pub fn engine_calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    pub async fn step(&self, tool: &str, args: Value) -> (u16, Value) {
        let (code, body) = agent::propose(&self.app, &self.bearer, tool, args).await;
        (code.as_u16(), body)
    }

    /// Ask, let it run, and return what the proposal came to.
    pub async fn run(&self, tool: &str, args: Value) -> (Value, Value) {
        let (code, made) = self.step(tool, args).await;
        assert_eq!(code, 200, "{made}");
        let id = agent::approve(&self.app, &self.cookie, &made).await;
        let view = agent::finish(&self.app, &self.cookie, &id).await;
        (made, view)
    }

    pub async fn tool(&self, name: &str, args: Value) -> (u16, Value) {
        let (code, body) = agent::tool(&self.app, &self.bearer, name, args).await;
        (code.as_u16(), body)
    }
}

pub async fn world_with(template: bool, playlist_items: bool) -> World {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let dir = tempfile::tempdir().unwrap();
    let service = SettingsService::new(
        Box::new(SettingsFileStore::new(dir.path().join("settings.json"))),
        Box::new(MemoryCredentialStore::default()),
        Default::default(),
    );
    service.load();
    let rt = Runtime::with_backends(Arc::new(service), true, OutputBackends::fake_midi());
    let mut settings: PersistentSettings = rt.settings_service.snapshot();
    settings.propresenter.enabled = true;
    settings.propresenter.host = "127.0.0.1".to_string();
    settings.integration_modes.timer_output = stagepilot_core::config::TimerOutput::Propresenter;
    rt.settings_service.save(settings).unwrap();

    // ProPresenter's library on this computer, with the template presentation in it.
    let library = dir.path().join("Libraries/Verses");
    std::fs::create_dir_all(&library).unwrap();
    std::fs::write(library.join("Sample.pro"), SAMPLE).unwrap();
    let root = dir.path().join("versevision");
    std::fs::create_dir_all(root.join("config")).unwrap();
    if template {
        std::fs::write(root.join("config/config.toml"), config(dir.path())).unwrap();
    }
    // A Bible key that must never be seen anywhere.
    std::fs::create_dir_all(root.join("keys")).unwrap();
    std::fs::write(
        root.join("keys/keys.env"),
        format!("ESV_API_KEY={CANARY}\nAPI_BIBLE_KEY={CANARY}\n"),
    )
    .unwrap();

    let calls = Arc::new(Mutex::new(Vec::new()));
    let probe = Arc::new(FixedProbe::new(false));
    let gate = Arc::new(AtomicBool::new(false));
    let factory: TransportFactory = {
        let (calls, probe, gate) = (calls.clone(), probe.clone(), gate.clone());
        Arc::new(move |config: &AppConfig| {
            Box::new(Recording {
                inner: LocalTransport::new(
                    &config.propresenter,
                    &config.node,
                    Arc::new(SystemClock::new()),
                    probe.clone(),
                    std::env::temp_dir(),
                ),
                calls: calls.clone(),
                gate: gate.clone(),
                simulation: None,
            })
        })
    };
    rt.versevision_agent.set_transport_for_test(Some(factory));
    rt.versevision_agent
        .set_bible_for_test(Some(Arc::new(|_config: &AppConfig| {
            BibleHandle::Memory(bible())
        })));
    rt.versevision_agent
        .set_listing_wait_for_test(2, Duration::from_millis(10));

    // StagePilot's view of ProPresenter: a playlist with sections, and files it lists by name.
    let host = Arc::new(
        FakeHost::new()
            .with_library("Verses")
            .with_file("Songs", "Existing.pro", b"x")
            .with_file("Verses", &format!("{NAME}.pro"), b"x")
            .with_file("Verses", "Psalm 23.1 (NIV).pro", b"x")
            .with_file("Verses", "Sunday Media.pro", b"x")
            .with_file("Verses", "Sermon Points - Grace Alone.pro", b"x"),
    );
    let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
    api.wire_screen();
    rt.propresenter_link.set_local_host_for_test(host.clone());
    let existing = entry_uuid("Songs", "Existing.pro");
    let playlist = api.add_playlist(
        "Sunday",
        None,
        if playlist_items {
            vec![
                FakeApi::header_item("Welcome", 0.1),
                FakeApi::header_item("Worship", 0.2),
                FakeApi::presentation_item(&existing, "Existing", "", 12.5),
                FakeApi::header_item("Message", 0.3),
            ]
        } else {
            vec![]
        },
    );
    let backups = dir.path().join("playlist-backups");
    rt.propresenter_add_songs
        .set_api_for_test(Some(api.clone()));
    rt.propresenter_add_songs.set_backup_dir_for_test(backups);

    let app = build_app(rt.clone(), AppOptions { web_root: None });
    let (cookie, bearer) = agent::token(&app, &rt, "propose").await;
    World {
        rt,
        app,
        dir,
        host,
        api,
        playlist,
        calls,
        probe,
        gate,
        cookie,
        bearer,
    }
}

pub async fn world() -> World {
    world_with(true, true).await
}

pub fn john() -> Value {
    json!({"references": ["John 3:16-18"]})
}

pub fn digest(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

/// Every file under `dir`, text only.
pub fn all_text(dir: &Path) -> String {
    let mut out = String::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for entry in std::fs::read_dir(&next).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if !path.to_string_lossy().ends_with("keys.env") {
                out.push_str(&String::from_utf8_lossy(
                    &std::fs::read(&path).unwrap_or_default(),
                ));
            }
        }
    }
    out
}

pub fn nothing_triggered(w: &World) {
    let calls = w.engine_calls();
    for forbidden in [
        "quit_app",
        "launch_app",
        "api_put",
        "install_file",
        "rename_file",
        "delete_file",
        "backup_file",
        "restore_backup",
    ] {
        assert!(
            !calls.iter().any(|c| c.starts_with(forbidden)),
            "VerseVision did {forbidden}: {calls:?}"
        );
    }
    assert!(w.api.triggers().is_empty(), "something was triggered");
    assert!(w.host.imports().is_empty());
}
