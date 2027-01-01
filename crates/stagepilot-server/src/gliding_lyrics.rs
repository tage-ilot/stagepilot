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
const UPDATE: &str = "Your stage layout changed. Update Stage Screen Animated Movement.";
const INTERRUPTED: &str =
    "Stage Screen Animated Movement setup was interrupted. Choose Update or Remove.";
const SAVE: &str = "StagePilot could not save Stage Screen Animated Movement settings.";
const HELPER: &str = "The Stage Screen Animated Movement helper is not installed.";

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
    /// What an interrupted setup or removal may have left in ProPresenter's files.
    #[serde(default)]
    interrupted: Vec<Installed>,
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
    choices: Option<(SystemTime, Vec<LayoutChoice>)>,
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

impl Inner {
    /// Why the generated layout may not be used now.
    fn outdated(&self) -> Option<&'static str> {
        if self.saved.interrupted.is_empty() {
            self.update.then_some(UPDATE)
        } else {
            Some(INTERRUPTED)
        }
    }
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
        let this = Self {
            path,
            room,
            inner: Mutex::default(),
            monitor: std::sync::Mutex::new(None),
        };
        this.recover(&mut saved);
        Self {
            inner: Mutex::new(Inner {
                saved,
                ..Inner::default()
            }),
            ..this
        }
    }
    fn recovery(&self) -> Option<PathBuf> {
        Some(
            self.path
                .as_ref()?
                .with_file_name("gliding-lyrics-recovery"),
        )
    }
    /// A setup which StagePilot did not live to finish. Its files are not put back blindly: ProPresenter
    /// may have run since. The next Update or Remove takes out exactly what it had added.
    fn recover(&self, saved: &mut Saved) {
        let Some(folder) = self.recovery() else {
            return;
        };
        let Some(leaves) = gliding_setup::interrupted(&folder) else {
            return;
        };
        // A finished change leaves nothing to clean up in the settings. If something is noted there, we were
        // stopped right here the last time, and these are still the files from before.
        if leaves == saved.installed && saved.interrupted.is_empty() {
            let _ = std::fs::remove_dir_all(folder); // finished; only the tidying up was missing
            return;
        }
        let mut next = saved.clone();
        if let Some(left) = leaves.clone().or_else(|| saved.installed.clone()) {
            if !next.interrupted.contains(&left) {
                next.interrupted.push(left);
            }
        }
        next.installed = next.installed.or(leaves);
        if self.save(&next).is_ok() {
            *saved = next;
            let _ = gliding_setup::set_aside(&folder);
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
            return Err("Connect ProPresenter before using Stage Screen Animated Movement.");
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
            let mut round = 0u32;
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
                if i.outdated().is_some()
                    || this.eligible(&pp).is_err()
                    || i.endpoint
                        .as_ref()
                        .is_some_and(|(host, port)| host != &pp.host || *port != pp.port)
                {
                    if let Some(live) = &mut i.live {
                        live.request_stop();
                    }
                }
                // While it is off, the screens to choose from follow ProPresenter.
                let look = round.is_multiple_of(4)
                    && i.live.is_none()
                    && i.saved.installed.is_some()
                    && this.eligible(&pp).is_ok();
                round = round.wrapping_add(1);
                drop(i);
                if look {
                    if let Ok(api) = HttpApi::gliding_local(&pp) {
                        if let Ok(screens) = api.gliding_screens().await {
                            let mut i = this.inner.lock().await;
                            if i.live.is_none() && !i.stopping {
                                Self::leave_empty_layout(&i, &api, &screens).await;
                                i.saved.screens = screens;
                            }
                        }
                    }
                }
                drop(this);
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        });
        *self.monitor.lock().unwrap_or_else(|e| e.into_inner()) = Some(task);
    }
    /// Without us the generated layout shows no lyrics at all. ProPresenter starts with it when the Mac went
    /// down while it was on: put the person's layout back, here as after every fault.
    async fn leave_empty_layout(i: &Inner, api: &HttpApi, screens: &[Screen]) {
        let Some(installed) = &i.saved.installed else {
            return;
        };
        for s in screens {
            if s.layout.eq_ignore_ascii_case(&installed.copy_id) {
                api.gliding_set_layout(&s.id, &installed.original_id).await;
            }
        }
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
        let all = eligibility
            .map(|room| Self::choices(&mut i, room))
            .unwrap_or_default();
        let outdated = i.outdated();
        let installed = i.saved.installed.as_ref();
        let state = i.live.as_ref().map(|l| *l.status.borrow());
        let starting = matches!(state, Some(State::Starting));
        let restoring = matches!(state, Some(State::Restoring(_)));
        let running = matches!(state, Some(State::On));
        let layouts = all
            .into_iter()
            .filter(|l| {
                !installed
                    .into_iter()
                    .chain(&i.saved.interrupted)
                    .any(|i| i.copy_id.eq_ignore_ascii_case(&l.id))
            })
            .take(128)
            .collect();
        View {
            options: i.saved.options.clone(),
            available: eligibility.is_ok(),
            installed: installed.is_some(),
            starting,
            restoring,
            running,
            update: outdated.is_some(),
            status: if let Err(e) = eligibility {
                e
            } else if restoring {
                stagepilot_propresenter::gliding_live::RESTORING
            } else if let Some(why) = outdated {
                why
            } else if running {
                "Stage Screen Animated Movement is on."
            } else if starting {
                "Checking the stage picture…"
            } else {
                i.note.unwrap_or(if installed.is_some() {
                    "Stage Screen Animated Movement is off."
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

    /// The dashboard asks every second or so: read the file again only when it has changed.
    fn choices(inner: &mut Inner, room: &Room) -> Vec<LayoutChoice> {
        let path = Self::layout_file(room);
        let Some(stamp) = path.metadata().and_then(|m| m.modified()).ok() else {
            return vec![];
        };
        if let Some((_, known)) = inner.choices.as_ref().filter(|(t, _)| *t == stamp) {
            return known.clone();
        }
        let choices = read_limited(&path)
            .ok()
            .and_then(|b| gliding_layout::choices(&b).ok())
            .unwrap_or_default();
        inner.choices = Some((stamp, choices.clone()));
        choices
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
                    return Err(
                        "Turn Stage Screen Animated Movement off before changing stage screens.",
                    );
                }
            } else {
                let room = self.eligible(pp)?;
                if change.enabled != Some(true) {
                    return Err(
                        "Turn Stage Screen Animated Movement on to switch the stage layout.",
                    );
                }
                Self::refresh(&mut i, room);
                let Some(installed) = i.saved.installed.as_ref() else {
                    return Err("Set up Stage Screen Animated Movement first.");
                };
                if let Some(why) = i.outdated() {
                    return Err(why);
                }
                let api = Arc::new(HttpApi::gliding_local(pp)?);
                next.screens = api.gliding_screens().await?;
                let installed = installed.clone();
                i.saved.screens.clone_from(&next.screens);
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
                let lease = Lease::new(api, screens, &installed)?;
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
    async fn an_interrupted_setup_is_found_at_the_next_start_and_keeps_the_old_files() {
        let id = |n: u8| format!("12345678-0000-4000-8000-0000000000{n:02}");
        let layout = |n| Installed {
            original_id: id(0),
            copy_id: id(n),
            input_id: id(n + 1),
            other_design: String::new(),
        };
        let (x, y) = (layout(10), layout(20));
        // (set up before, what the change was to leave, set up after the start, left to clean up)
        for (before, leaves, after, left) in [
            (None, Some(&y), Some(&y), vec![&y]),
            (Some(&x), Some(&y), Some(&x), vec![&y]),
            (Some(&x), None, Some(&x), vec![&x]),
            (Some(&y), Some(&y), Some(&y), vec![]),
            (None, None, None, vec![]),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("gliding-lyrics.json");
            let folder = dir.path().join("gliding-lyrics-recovery");
            let saved = Saved {
                installed: before.cloned(),
                ..Saved::default()
            };
            std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
            std::fs::create_dir(&folder).unwrap();
            std::fs::write(folder.join("Stage"), "before").unwrap();
            std::fs::write(
                folder.join("change.json"),
                serde_json::to_vec(&leaves).unwrap(),
            )
            .unwrap();
            for _ in 0..2 {
                let service = GlidingLyrics::at(Some(path.clone()), None);
                let i = service.inner.lock().await;
                assert_eq!(i.saved.installed.as_ref(), after);
                assert_eq!(i.saved.interrupted.iter().collect::<Vec<_>>(), left);
                assert_eq!(i.outdated().is_some(), !left.is_empty());
                assert!(!folder.exists());
                let kept = std::fs::read_dir(dir.path())
                    .unwrap()
                    .filter_map(|e| std::fs::read(e.unwrap().path().join("Stage")).ok())
                    .count();
                assert_eq!(kept, usize::from(!left.is_empty()));
            }
            // Stopped again after noting it, before the old files were moved: they are not thrown away.
            if !left.is_empty() {
                let kept = std::fs::read_dir(dir.path())
                    .unwrap()
                    .map(|e| e.unwrap().path())
                    .find(|p| p.join("Stage").exists())
                    .unwrap();
                std::fs::rename(kept, &folder).unwrap();
                let service = GlidingLyrics::at(Some(path.clone()), None);
                let i = service.inner.lock().await;
                assert_eq!(i.saved.interrupted.iter().collect::<Vec<_>>(), left);
                let kept = std::fs::read_dir(dir.path()).unwrap();
                assert!(kept
                    .map(|e| e.unwrap().path())
                    .any(|p| p != folder && p.join("Stage").exists()));
            }
        }
    }

    /// The Mac went down while it was on, and ProPresenter starts with the layout that is empty without us.
    #[tokio::test]
    async fn an_empty_generated_layout_is_left_and_any_other_layout_is_not_touched() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let id = |n: u8| format!("12345678-0000-4000-8000-0000000000{n:02}");
        let installed = Installed {
            original_id: id(0),
            copy_id: id(1),
            input_id: id(2),
            other_design: String::new(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = HttpApi::gliding_local(&ProPresenterSettings {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
            ..Default::default()
        })
        .unwrap();
        let asked = tokio::spawn(async move {
            let mut asked = vec![];
            while let Ok(Ok((mut s, _))) =
                tokio::time::timeout(Duration::from_millis(600), listener.accept()).await
            {
                let mut b = [0; 2048];
                let n = s.read(&mut b).await.unwrap();
                let line = String::from_utf8_lossy(&b[..n]);
                asked.push(line.split(' ').nth(1).unwrap().to_owned());
                let _ = s
                    .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                    .await;
            }
            asked
        });
        let screen = |n, layout: u8| Screen {
            id: id(n),
            name: String::new(),
            layout: id(layout),
        };
        let screens = [screen(10, 1), screen(11, 0), screen(12, 5)];
        let mut i = Inner::default();
        GlidingLyrics::leave_empty_layout(&i, &api, &screens).await; // not set up: nothing of ours
        i.saved.installed = Some(installed);
        GlidingLyrics::leave_empty_layout(&i, &api, &screens).await;
        assert_eq!(
            asked.await.unwrap(),
            [format!("/v1/stage/screen/{}/layout/{}", id(10), id(0))]
        );
    }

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
            Err("Set up Stage Screen Animated Movement first.")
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
