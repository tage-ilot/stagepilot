//! Local desktop owner of Gliding lyrics. Options are stored separately from general
//! settings: applying a settings snapshot cannot overwrite them or reconnect an output.
use serde::{Deserialize, Serialize};
use stagepilot_core::{config::ProPresenterSettings, settings::SettingsService};
use stagepilot_propresenter::{
    gliding_api::{Screen, MAX_SCREENS},
    gliding_helper::Helper,
    gliding_layout::{self, Installed, LayoutChoice, Scene},
    gliding_live::{Lease, Live, State},
    gliding_setup::{self, atomic_write, read_limited},
    link::api::HttpApi,
};
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::{sync::Mutex, task::JoinHandle};
use uuid::Uuid;

#[cfg(all(target_os = "macos", not(feature = "mas")))]
#[path = "gliding_lyrics_native.rs"]
mod native;

pub(crate) type Result<T> = std::result::Result<T, &'static str>;
const UPDATE: &str = "Your stage layout changed. Update Gliding lyrics.";
const SAVE: &str = "StagePilot could not save Gliding lyrics settings.";
const HELPER: &str = "The Gliding lyrics helper is not installed.";

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Change {
    pub enabled: Option<bool>,
    pub seconds: Option<f64>,
    pub screens: Option<Vec<String>>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Options {
    pub enabled: bool,
    pub seconds: f64,
    pub screens: Vec<String>,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            enabled: false,
            seconds: 1.,
            screens: vec![],
        }
    }
}
impl Options {
    fn clean(mut self) -> Result<Self> {
        if !self.seconds.is_finite() || self.screens.len() > MAX_SCREENS {
            return Err("Choose a glide time and valid stage screens.");
        }
        self.seconds = (self.seconds.clamp(0.5, 5.) * 10.).round() / 10.;
        for id in &mut self.screens {
            *id = Uuid::parse_str(id)
                .map_err(|_| "Choose valid stage screens.")?
                .to_string();
        }
        self.screens.sort_unstable();
        self.screens.dedup();
        Ok(self)
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct Saved {
    options: Options,
    installed: Option<Installed>,
    screens: Vec<Screen>,
}

#[derive(Serialize)]
pub(crate) struct View {
    pub options: Options,
    pub available: bool,
    pub installed: bool,
    pub running: bool,
    pub starting: bool,
    pub restoring: bool,
    pub update: bool,
    pub status: &'static str,
    pub screens: Vec<ScreenChoice>,
    pub layouts: Vec<LayoutChoice>,
    pub original: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct ScreenChoice {
    id: String,
    name: String,
    eligible: bool,
}

#[derive(Clone)]
struct Room {
    exe: PathBuf,
    root: PathBuf,
}

#[derive(Default)]
struct Inner {
    saved: Saved,
    live: Option<Live>,
    endpoint: Option<(String, u16)>,
    helper: Option<Helper>,
    stamp: Option<SystemTime>,
    scene: Option<Arc<Scene>>,
    update: bool,
    note: Option<&'static str>,
    stopping: bool,
}

pub(crate) struct GlidingLyrics {
    path: Option<PathBuf>,
    room: Option<Room>,
    inner: Mutex<Inner>,
    monitor: std::sync::Mutex<Option<JoinHandle<()>>>,
}

impl GlidingLyrics {
    pub fn new(settings: &SettingsService, memory_only: bool) -> Self {
        let path = (!memory_only).then(|| {
            stagepilot_core::settings::default_settings_path(settings.environ())
                .with_file_name("gliding-lyrics.json")
        });
        #[cfg(all(target_os = "macos", not(feature = "mas")))]
        let room = (!memory_only)
            .then(|| {
                let exe = PathBuf::from(std::env::var_os("STAGEPILOT_STAGE_LYRICS_BINARY")?);
                let home = PathBuf::from(std::env::var_os("HOME")?);
                (exe.is_absolute() && exe.is_file()).then(|| Room {
                    exe,
                    root: home.join("Documents/ProPresenter"),
                })
            })
            .flatten();
        #[cfg(not(all(target_os = "macos", not(feature = "mas"))))]
        let room = None;
        Self::at(path, room)
    }

    fn at(path: Option<PathBuf>, room: Option<Room>) -> Self {
        let mut saved: Saved = path
            .as_ref()
            .and_then(|p| read_limited(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        saved.options = saved.options.clean().unwrap_or_default();
        // A restart never engages a generated layout. Only the person's switch can arm it.
        saved.options.enabled = false;
        Self {
            path,
            room,
            inner: Mutex::new(Inner {
                saved,
                ..Inner::default()
            }),
            monitor: std::sync::Mutex::new(None),
        }
    }
    fn eligible(&self, pp: &ProPresenterSettings) -> Result<&Room> {
        gliding_setup::eligible(
            cfg!(target_os = "macos") || self.room.is_some(),
            cfg!(feature = "mas"),
            &pp.host,
        )?;
        let room = self.room.as_ref().ok_or(HELPER)?;
        if !pp.enabled {
            return Err("Connect ProPresenter before using Gliding lyrics.");
        }
        Ok(room)
    }
    fn save(&self, saved: &Saved) -> Result<()> {
        if let Some(path) = &self.path {
            let dir = path.parent().ok_or(SAVE)?;
            std::fs::create_dir_all(dir).map_err(|_| SAVE)?;
            atomic_write(path, &serde_json::to_vec(saved).map_err(|_| SAVE)?).map_err(|_| SAVE)?;
        }
        Ok(())
    }
    fn ensure_helper(&self, inner: &mut Inner, room: &Room) -> Result<()> {
        if inner.helper.is_some() {
            return Ok(());
        }
        let scene = inner.scene.clone().ok_or(UPDATE)?;
        let state = self
            .path
            .as_ref()
            .ok_or(SAVE)?
            .with_file_name("stage-lyrics-source");
        std::fs::create_dir_all(&state).map_err(|_| HELPER)?;
        inner.helper = Some(Helper::start(
            room.exe.clone(),
            state,
            scene,
            inner.saved.options.seconds,
        ));
        Ok(())
    }
    fn layout_file(room: &Room) -> PathBuf {
        room.root.join("Configuration/Stage")
    }
    fn refresh(inner: &mut Inner, room: &Room) {
        let Some(installed) = &inner.saved.installed else {
            return;
        };
        let path = Self::layout_file(room);
        let stamp = path.metadata().and_then(|m| m.modified()).ok();
        if stamp.is_some() && stamp == inner.stamp {
            return;
        }
        match read_limited(&path)
            .ok()
            .and_then(|b| gliding_layout::refresh(&b, installed).ok())
        {
            Some((scene, changed)) => {
                let scene = Arc::new(scene);
                if let Some(helper) = &inner.helper {
                    helper.scene.send_replace(Some(scene.clone()));
                }
                inner.scene = Some(scene);
                inner.update = changed;
                inner.stamp = stamp;
            }
            None => {
                inner.update = true;
                inner.stamp = None;
            }
        }
    }
    fn collect(&self, inner: &mut Inner) {
        let Some(state) = inner.live.as_ref().map(|l| *l.status.borrow()) else {
            return;
        };
        if let State::Off(why) | State::Restoring(why) = state {
            inner.note = Some(why);
            if inner.saved.options.enabled {
                inner.saved.options.enabled = false;
                let _ = self.save(&inner.saved);
            }
            if matches!(state, State::Off(_)) {
                inner.live = None;
                inner.endpoint = None;
            }
        }
    }
    pub fn start(self: &Arc<Self>, settings: Arc<SettingsService>) {
        if self.room.is_none() {
            return;
        }
        let this = Arc::downgrade(self);
        let task = tokio::spawn(async move {
            loop {
                let Some(this) = this.upgrade() else { return };
                let pp = settings.effective_propresenter_settings();
                let mut i = this.inner.lock().await;
                if i.stopping {
                    return;
                }
                this.collect(&mut i);
                if let Ok(room) = this.eligible(&pp) {
                    Self::refresh(&mut i, room);
                    if i.saved.installed.is_some() {
                        let _ = this.ensure_helper(&mut i, room);
                    }
                }
                if i.update
                    || this.eligible(&pp).is_err()
                    || i.endpoint
                        .as_ref()
                        .is_some_and(|(host, port)| host != &pp.host || *port != pp.port)
                {
                    if let Some(live) = &mut i.live {
                        live.request_stop();
                    }
                }
                drop(i);
                drop(this);
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        });
        *self.monitor.lock().unwrap_or_else(|e| e.into_inner()) = Some(task);
    }
    pub async fn stop(&self) {
        if let Some(task) = self
            .monitor
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            task.abort();
        }
        let mut i = self.inner.lock().await;
        i.stopping = true;
        if let Some(live) = &mut i.live {
            live.stop().await;
        }
        self.collect(&mut i);
        if let Some(helper) = &mut i.helper {
            helper.close().await;
        }
        i.helper = None;
    }

    pub async fn view(&self, pp: &ProPresenterSettings) -> View {
        let mut i = self.inner.lock().await;
        self.collect(&mut i);
        let eligibility = self.eligible(pp);
        let installed = i.saved.installed.as_ref();
        let state = i.live.as_ref().map(|l| *l.status.borrow());
        let starting = matches!(state, Some(State::Starting));
        let restoring = matches!(state, Some(State::Restoring(_)));
        let running = matches!(state, Some(State::On));
        let layouts = eligibility
            .ok()
            .and_then(|room| read_limited(&Self::layout_file(room)).ok())
            .and_then(|b| gliding_layout::choices(&b).ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|l| installed.is_none_or(|i| !i.copy_id.eq_ignore_ascii_case(&l.id)))
            .take(128)
            .collect();
        View {
            options: i.saved.options.clone(),
            available: eligibility.is_ok(),
            installed: installed.is_some(),
            starting,
            restoring,
            running,
            update: i.update,
            status: if let Err(e) = eligibility {
                e
            } else if restoring {
                stagepilot_propresenter::gliding_live::RESTORING
            } else if i.update {
                UPDATE
            } else if running {
                "Gliding lyrics is on."
            } else if starting {
                "Checking the stage picture…"
            } else {
                i.note.unwrap_or(if installed.is_some() {
                    "Gliding lyrics is off."
                } else {
                    "Not set up."
                })
            },
            screens: i
                .saved
                .screens
                .iter()
                .map(|s| ScreenChoice {
                    id: s.id.clone(),
                    name: s.name.clone(),
                    eligible: installed
                        .is_some_and(|i| i.original_id.eq_ignore_ascii_case(&s.layout)),
                })
                .collect(),
            original: installed.map(|i| i.original_id.clone()),
            layouts,
        }
    }

    pub async fn options(&self, pp: &ProPresenterSettings, change: Change) -> Result<()> {
        let mut i = self.inner.lock().await;
        self.collect(&mut i);
        if i.stopping {
            return Err("StagePilot is closing.");
        }
        let mut next = i.saved.clone();
        next.options.enabled = change.enabled.unwrap_or(next.options.enabled);
        next.options.seconds = change.seconds.unwrap_or(next.options.seconds);
        if let Some(screens) = change.screens {
            next.options.screens = screens;
        }
        next.options = next.options.clean()?;
        if i.live.is_some() && !next.options.enabled {
            if let Some(live) = &mut i.live {
                live.request_stop();
            }
        }
        if next.options.enabled {
            if let Some(live) = &i.live {
                if !matches!(*live.status.borrow(), State::On | State::Starting) {
                    return Err("Wait for ProPresenter to restore your stage layout.");
                }
                if next.options.screens != i.saved.options.screens {
                    return Err("Turn Gliding lyrics off before changing stage screens.");
                }
            } else {
                let room = self.eligible(pp)?;
                if change.enabled != Some(true) {
                    return Err("Turn Gliding lyrics on to switch the stage layout.");
                }
                Self::refresh(&mut i, room);
                let Some(installed) = i.saved.installed.as_ref() else {
                    return Err("Set up Gliding lyrics first.");
                };
                if i.update {
                    return Err(UPDATE);
                }
                let api = Arc::new(HttpApi::gliding_local(pp)?);
                next.screens = api.gliding_screens().await?;
                let mut screens = vec![];
                if next.options.screens.is_empty() && next.screens.len() == 1 {
                    screens.clone_from(&next.screens);
                } else {
                    for id in &next.options.screens {
                        screens.push(
                            next.screens
                                .iter()
                                .find(|s| &s.id == id)
                                .cloned()
                                .ok_or("A selected stage screen is no longer available.")?,
                        );
                    }
                }
                let lease = Lease::new(api, screens, installed)?;
                self.ensure_helper(&mut i, room)?;
                self.save(&next)?;
                let helper = i.helper.as_ref().ok_or(HELPER)?;
                helper.seconds.send_replace(next.options.seconds);
                i.live = Some(Live::launch(lease, helper, room.root.clone()));
                i.endpoint = Some((pp.host.clone(), pp.port));
                i.note = None;
                i.saved = next;
                return Ok(());
            }
        }
        self.save(&next)?;
        i.saved = next;
        if let Some(h) = &i.helper {
            h.seconds.send_replace(i.saved.options.seconds);
        }
        Ok(())
    }

    pub async fn configure(&self, pp: &ProPresenterSettings, layout: Option<String>) -> Result<()> {
        let room = self.eligible(pp)?;
        #[cfg(all(target_os = "macos", not(feature = "mas")))]
        {
            self.configure_native(pp, room, layout).await
        }
        #[cfg(not(all(target_os = "macos", not(feature = "mas"))))]
        {
            let _ = (room, layout);
            Err(gliding_setup::MAC_ONLY)
        }
    }
}

#[cfg(all(test, not(feature = "mas")))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn off_and_not_set_up_never_open_a_presenter_connection() {
        let dir = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let pp = ProPresenterSettings {
            enabled: true,
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
            ..Default::default()
        };
        let path = dir.path().join("gliding-lyrics.json");
        let room = Room {
            exe: dir.path().join("unused"),
            root: dir.path().to_owned(),
        };
        let service = GlidingLyrics::at(Some(path.clone()), Some(room.clone()));
        assert!(!service.view(&pp).await.installed);
        assert_eq!(
            service
                .options(
                    &pp,
                    Change {
                        enabled: Some(true),
                        ..Default::default()
                    }
                )
                .await,
            Err("Set up Gliding lyrics first.")
        );
        service
            .options(
                &pp,
                Change {
                    seconds: Some(3.1),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let reloaded = GlidingLyrics::at(Some(path), Some(room));
        assert_eq!(reloaded.view(&pp).await.options.seconds, 3.1);
        assert!(
            tokio::time::timeout(Duration::from_millis(70), listener.accept())
                .await
                .is_err()
        );
    }
}
