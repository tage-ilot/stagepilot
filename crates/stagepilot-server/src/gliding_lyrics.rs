//! Local desktop owner of Gliding lyrics. Options are stored separately from general
//! settings: applying a settings snapshot cannot overwrite them or reconnect an output.
use serde::{Deserialize, Serialize};
use stagepilot_core::{config::ProPresenterSettings, settings::SettingsService};
use stagepilot_propresenter::{
    gliding_api::Screen,
    gliding_helper::Helper,
    gliding_layout::{self, Installed, LayoutChoice, Scene, MAX_LAYOUTS},
    gliding_live::{Follow, Lease, Live, State, OFF},
    gliding_setup::{self, atomic_write, read_limited},
    link::api::HttpApi,
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};
use tokio::{sync::Mutex, task::JoinHandle};
use uuid::Uuid;

#[cfg(all(target_os = "macos", not(feature = "mas")))]
#[path = "gliding_lyrics_native.rs"]
mod native;

pub(crate) type Result<T> = std::result::Result<T, &'static str>;
const UPDATE: &str =
    "Your stage layout changed in ProPresenter. Choose Update to animate it again.";
const INTERRUPTED: &str =
    "Stage Screen Animated Movement setup was interrupted. Choose Update or Remove.";
const CHOOSE: &str = "Choose the two stage screens to animate.";
const NO_LAYOUT: &str = "Shows a layout that is not set up for this.";
/// As many screens as can have a layout of their own.
const MAX_ANIMATED: usize = MAX_LAYOUTS;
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
        if !self.seconds.is_finite() {
            return Err("Choose a glide time.");
        }
        self.seconds = (self.seconds.clamp(0.5, 5.) * 10.).round() / 10.;
        for id in &mut self.screens {
            *id = Uuid::parse_str(id)
                .map_err(|_| "Choose valid stage screens.")?
                .to_string();
        }
        if self.screens.len() == 2 && self.screens[0] == self.screens[1] {
            self.screens.pop();
        }
        if self.screens.len() > MAX_ANIMATED {
            return Err("Choose at most two stage screens.");
        }
        Ok(self)
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct Saved {
    options: Options,
    installed: Vec<Installed>,
    screens: Vec<Screen>,
    /// What an interrupted setup or removal may have left in ProPresenter's files.
    #[serde(default)]
    interrupted: Vec<Installed>,
    /// Which of the layouts that are set up each screen showed first, by the id of the screen. It may show
    /// another one now, or not be connected.
    #[serde(default)]
    homes: HashMap<String, String>,
}
impl Saved {
    fn shown(&self, s: &Screen) -> Option<&Installed> {
        self.installed.iter().find(|i| {
            [&i.original_id, &i.copy_id]
                .iter()
                .any(|id| id.eq_ignore_ascii_case(&s.layout))
        })
    }
    /// Says whether there was something new to keep.
    fn remember(&mut self, screens: &[Screen]) -> bool {
        let mut homes = self.homes.clone();
        homes.retain(|_, home| self.installed.iter().any(|i| &i.original_id == home));
        for s in screens {
            // What a screen shows for a while does not change what was set up for it.
            if let (Some(i), false) = (self.shown(s), homes.contains_key(&s.id)) {
                homes.insert(s.id.clone(), i.original_id.clone());
            }
        }
        let new = homes != self.homes;
        self.homes = homes;
        new
    }
    /// The layout that is set up for this screen. One nobody else has is its own; of several we do not guess.
    fn home(&self, s: &Screen) -> Option<&Installed> {
        let known = |id: &String| self.installed.iter().find(|i| &i.original_id == id);
        let own = self.homes.get(&s.id).and_then(known);
        if let Some(i) = own.or_else(|| self.shown(s)) {
            return Some(i);
        }
        let mut free = self
            .installed
            .iter()
            .filter(|i| !self.homes.values().any(|home| *home == i.original_id));
        free.next().filter(|_| free.next().is_none())
    }
}

#[derive(Serialize)]
pub(crate) struct View {
    pub options: Options,
    pub available: bool,
    pub installed: bool,
    pub running: bool,
    pub starting: bool,
    pub restoring: bool,
    /// No layout can be animated before a setup or a restart of ProPresenter.
    pub update: bool,
    /// The person changed a layout: the next start of ProPresenter brings it in.
    pub changed: bool,
    pub status: &'static str,
    pub screens: Vec<ScreenChoice>,
    pub layouts: Vec<LayoutChoice>,
    /// The layouts it is set up for.
    pub originals: Vec<String>,
    /// Those of them that a screen needs which is not connected now.
    pub away: Vec<String>,
}

#[derive(Serialize)]
pub(crate) struct ScreenChoice {
    id: String,
    name: String,
    layout: String,
    /// The layout that is set up for it, also while it shows another one.
    set_up: Option<String>,
    state: &'static str,
    /// Why this screen is on its regular layout while it could be animated.
    note: Option<&'static str>,
}

/// Up to two stage screens need no choice, but one can be left out. Of more, the person names the two.
fn animated(screens: &[Screen], chosen: &[String]) -> Result<Vec<Screen>> {
    let chosen: Vec<_> = chosen
        .iter()
        .filter_map(|id| screens.iter().find(|s| &s.id == id).cloned())
        .collect();
    if !chosen.is_empty() {
        Ok(chosen)
    } else if screens.len() <= MAX_ANIMATED {
        Ok(screens.to_vec())
    } else {
        Err(CHOOSE)
    }
}

#[derive(Clone)]
struct Room {
    exe: PathBuf,
    root: PathBuf,
}

struct OnScreen {
    id: String,
    /// Which of `saved.installed` it shows.
    layout: usize,
    live: Live,
}

#[derive(Default)]
struct Inner {
    saved: Saved,
    /// One for each animated screen: each falls back alone.
    lives: Vec<OnScreen>,
    notes: HashMap<String, &'static str>,
    endpoint: Option<(String, u16)>,
    /// In the order of `saved.installed`, as are the scenes.
    /// Without a scene, because the layout is gone, there is no helper.
    helpers: Vec<Option<Helper>>,
    stamp: Option<SystemTime>,
    scenes: Vec<Option<Arc<Scene>>>,
    /// The layouts of a person that have changed since the setup, in the same order.
    changed: Vec<bool>,
    /// When somebody last looked at the settings.
    seen: Option<Instant>,
    choices: Option<(SystemTime, Vec<LayoutChoice>)>,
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
    /// Why the setup is not the latest one.
    fn outdated(&self) -> Option<&'static str> {
        if self.saved.interrupted.is_empty() {
            self.changed.contains(&true).then_some(UPDATE)
        } else {
            Some(INTERRUPTED)
        }
    }
    /// A layout that changed or is gone is no reason to refuse the other one.
    fn usable(&self, layout: usize) -> bool {
        self.saved.interrupted.is_empty() && self.changed.get(layout) == Some(&false)
    }
    fn request_stop(&self) {
        for s in &self.lives {
            s.live.request_stop();
        }
    }
    fn states(&self) -> impl Iterator<Item = State> + '_ {
        self.lives.iter().map(|s| *s.live.status.borrow())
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
    /// may have run since. The next setup or Remove takes out exactly what it had added.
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
        let left = if leaves.is_empty() {
            &saved.installed
        } else {
            &leaves
        };
        for i in left {
            if !next.interrupted.contains(i) {
                next.interrupted.push(i.clone());
            }
        }
        if next.installed.is_empty() {
            next.installed = leaves;
        }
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
    /// The memory of one video source: who is connected to it.
    fn source_folder(&self, slot: usize) -> Result<PathBuf> {
        let name = match slot {
            0 => "stage-lyrics-source".to_owned(),
            n => format!("stage-lyrics-source-{}", n + 1),
        };
        let folder = self.path.as_ref().ok_or(SAVE)?.with_file_name(name);
        std::fs::create_dir_all(&folder).map_err(|_| HELPER)?;
        Ok(folder)
    }
    fn ensure_helpers(&self, inner: &mut Inner, room: &Room) -> Result<()> {
        inner
            .helpers
            .resize_with(inner.saved.installed.len(), || None);
        for (n, installed) in inner.saved.installed.iter().enumerate() {
            let scene = inner.scenes.get(n).cloned().flatten();
            if let (None, Some(scene)) = (&inner.helpers[n], scene) {
                inner.helpers[n] = Some(Helper::start(
                    room.exe.clone(),
                    self.source_folder(installed.slot)?,
                    installed.source_name(),
                    scene,
                    inner.saved.options.seconds,
                ));
            }
        }
        Ok(())
    }
    fn layout_file(room: &Room) -> PathBuf {
        room.root.join("Configuration/Stage")
    }
    fn refresh(inner: &mut Inner, room: &Room) {
        if inner.saved.installed.is_empty() {
            return;
        }
        let path = Self::layout_file(room);
        let stamp = path.metadata().and_then(|m| m.modified()).ok();
        if stamp.is_some() && stamp == inner.stamp {
            return;
        }
        inner.scenes.resize(inner.saved.installed.len(), None);
        let Ok(file) = read_limited(&path) else {
            inner.changed = vec![true; inner.saved.installed.len()];
            inner.stamp = None;
            return;
        };
        inner.changed.clear();
        for (n, installed) in inner.saved.installed.iter().enumerate() {
            // A layout that cannot be used any more keeps its last picture until its screen is back.
            let Ok((scene, changed)) = gliding_layout::refresh(&file, installed) else {
                inner.changed.push(true);
                continue;
            };
            let scene = Some(Arc::new(scene));
            if let Some(Some(helper)) = inner.helpers.get(n) {
                helper.scene.send_replace(scene.clone());
            }
            inner.scenes[n] = scene;
            inner.changed.push(changed);
        }
        inner.stamp = stamp;
    }
    /// ProPresenter reads its layouts only when it starts. What the person has changed goes into the generated
    /// layouts as soon as ProPresenter is closed, so the next start shows it without any setup. Gives the new
    /// file and what is set up then.
    #[cfg(any(test, all(target_os = "macos", not(feature = "mas"))))]
    fn changes(inner: &Inner, room: &Room) -> Option<(Vec<u8>, Vec<u8>, Vec<Installed>)> {
        if inner.outdated() != Some(UPDATE) || inner.lives.iter().any(|s| s.live.active()) {
            return None;
        }
        let before = read_limited(&Self::layout_file(room)).ok()?;
        let workspace = read_limited(&room.root.join("Configuration/Workspace")).ok()?;
        let (after, installed) =
            gliding_layout::rebuild(&before, &workspace, &inner.saved.installed).ok()??;
        Some((before, after, installed))
    }
    /// Only while ProPresenter is closed. The change counts as brought in (`commit`) only if ProPresenter is
    /// still closed after this: then whatever starts later reads the new file.
    #[cfg(any(test, all(target_os = "macos", not(feature = "mas"))))]
    fn write_changes(&self, room: &Room, before: &[u8], after: &[u8]) -> Result<()> {
        let kept = self.path.as_ref().ok_or(SAVE)?;
        atomic_write(&kept.with_file_name("gliding-lyrics-last-stage"), before)
            .map_err(|_| SAVE)?;
        let file = Self::layout_file(room);
        if !read_limited(&file).is_ok_and(|now| now == before) {
            return Err(UPDATE);
        }
        atomic_write(&file, after).map_err(|_| SAVE)
    }
    #[cfg(any(test, all(target_os = "macos", not(feature = "mas"))))]
    fn commit(&self, inner: &mut Inner, room: &Room, installed: Vec<Installed>) -> Result<()> {
        inner.saved.installed = installed;
        inner.stamp = None;
        Self::refresh(inner, room);
        if inner.note == Some(UPDATE) {
            inner.note = None;
        }
        inner.notes.retain(|_, why| *why != UPDATE);
        self.save(&inner.saved)
    }
    fn collect(&self, inner: &mut Inner) {
        if inner.lives.is_empty() {
            return;
        }
        let usable: Vec<_> = (0..inner.saved.installed.len())
            .map(|n| inner.usable(n))
            .collect();
        let (notes, note) = (&mut inner.notes, &mut inner.note);
        inner.lives.retain(|s| {
            let state = *s.live.status.borrow();
            if let State::Off(why) | State::Restoring(why) = state {
                let stale = why == OFF && usable.get(s.layout) == Some(&false);
                let why = if stale { UPDATE } else { why };
                notes.insert(s.id.clone(), why);
                *note = Some(why);
            }
            !matches!(state, State::Off(_))
        });
        // It is on as long as one screen is. A screen that fell back stays so until the person turns all on again.
        let on = inner
            .states()
            .any(|s| matches!(s, State::On | State::Starting));
        if !on && inner.saved.options.enabled {
            inner.saved.options.enabled = false;
            let _ = self.save(&inner.saved);
        }
        if inner.lives.is_empty() {
            inner.endpoint = None;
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
                    let _ = this.ensure_helpers(&mut i, room);
                }
                // Only the screens that show a changed layout.
                for s in &i.lives {
                    if !i.usable(s.layout) {
                        s.live.request_stop();
                    }
                }
                #[cfg(all(target_os = "macos", not(feature = "mas")))]
                if let Ok(room) = this.eligible(&pp) {
                    this.apply_while_closed(&mut i, room).await;
                }
                if this.eligible(&pp).is_err()
                    || i.endpoint
                        .as_ref()
                        .is_some_and(|(host, port)| host != &pp.host || *port != pp.port)
                {
                    i.request_stop();
                }
                // The screens to choose from follow ProPresenter. Before the setup only as long as somebody
                // looks at the settings.
                let asked = i.seen.is_some_and(|t| t.elapsed() < Duration::from_secs(5));
                let look = (round.is_multiple_of(4) || asked && i.saved.screens.is_empty())
                    && (asked || !i.saved.installed.is_empty())
                    && this.eligible(&pp).is_ok();
                round = round.wrapping_add(1);
                drop(i);
                if look {
                    if let Ok(api) = HttpApi::gliding_local(&pp) {
                        if let Ok(screens) = api.gliding_screens().await {
                            let mut i = this.inner.lock().await;
                            if !i.stopping {
                                Self::leave_empty_layout(&i, &api, &screens).await;
                                if i.saved.remember(&screens) {
                                    let _ = this.save(&i.saved);
                                }
                                if i.lives.is_empty() {
                                    i.saved.screens = screens;
                                }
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
    /// down while it was on, and a switch can arrive after we gave it up: put the person's layout back, here as
    /// after every fault. A screen that is on or on its way back looks after itself.
    async fn leave_empty_layout(i: &Inner, api: &HttpApi, screens: &[Screen]) {
        for s in screens {
            if i.lives.iter().any(|on| on.id == s.id) {
                continue;
            }
            let ours = |s: &Screen| {
                let copy = |i: &&Installed| s.layout.eq_ignore_ascii_case(&i.copy_id);
                i.saved.installed.iter().find(copy)
            };
            if ours(s).is_none() {
                continue;
            }
            // The list may be a second old by now, and the person may have chosen another layout since.
            let Ok(now) = api.gliding_screens().await else {
                return;
            };
            if let Some(installed) = now.iter().find(|n| n.id == s.id).and_then(ours) {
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
        i.request_stop(); // all at once, then wait for each
        for s in &mut i.lives {
            s.live.stop().await;
        }
        self.collect(&mut i);
        for helper in i.helpers.iter_mut().flatten() {
            helper.close().await;
        }
        i.helpers.clear();
    }

    pub async fn view(&self, pp: &ProPresenterSettings) -> View {
        let mut i = self.inner.lock().await;
        i.seen = Some(Instant::now());
        self.collect(&mut i);
        let eligibility = self.eligible(pp);
        let all = eligibility
            .map(|room| Self::choices(&mut i, room))
            .unwrap_or_default();
        let outdated = i.outdated();
        let installed = &i.saved.installed;
        let starting = i.states().any(|s| matches!(s, State::Starting));
        let restoring = i.states().any(|s| matches!(s, State::Restoring(_)));
        let running = i.states().any(|s| matches!(s, State::On));
        let layouts = all
            .into_iter()
            .filter(|l| {
                !installed
                    .iter()
                    .chain(&i.saved.interrupted)
                    .any(|i| i.copy_id.eq_ignore_ascii_case(&l.id))
            })
            .take(128)
            .collect();
        View {
            options: i.saved.options.clone(),
            available: eligibility.is_ok(),
            installed: !installed.is_empty(),
            starting,
            restoring,
            running,
            changed: outdated == Some(UPDATE),
            update: outdated.is_some() && !(0..installed.len()).any(|n| i.usable(n)),
            status: if let Err(e) = eligibility {
                e
            } else if restoring && !running {
                stagepilot_propresenter::gliding_live::RESTORING
            } else if let Some(why) = outdated {
                why
            } else if running {
                "Stage Screen Animated Movement is on."
            } else if starting {
                "Checking the stage picture…"
            } else {
                i.note.unwrap_or(if installed.is_empty() {
                    "Not set up."
                } else {
                    "Stage Screen Animated Movement is off."
                })
            },
            screens: i
                .saved
                .screens
                .iter()
                .map(|s| {
                    let live = i.lives.iter().find(|on| on.id == s.id);
                    ScreenChoice {
                        id: s.id.clone(),
                        name: s.name.clone(),
                        layout: s.layout.clone(),
                        set_up: i.saved.home(s).map(|i| i.original_id.to_ascii_lowercase()),
                        state: match live.map(|on| *on.live.status.borrow()) {
                            Some(State::On) => "on",
                            Some(State::Starting) => "starting",
                            Some(State::Restoring(_)) => "restoring",
                            Some(State::Off(_)) | None => "regular",
                        },
                        note: i.notes.get(&s.id).copied(),
                    }
                })
                .collect(),
            originals: installed
                .iter()
                .map(|i| i.original_id.to_ascii_lowercase())
                .collect(),
            away: i
                .saved
                .homes
                .iter()
                .filter(|(id, _)| !i.saved.screens.iter().any(|s| &s.id == *id))
                .map(|(_, home)| home.to_ascii_lowercase())
                .collect(),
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
        if !next.options.enabled {
            i.request_stop();
        } else if !i.lives.is_empty() {
            if !i.lives.iter().any(|s| s.live.active()) {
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
                return Err("Turn Stage Screen Animated Movement on to switch the stage layout.");
            }
            Self::refresh(&mut i, room);
            if i.saved.installed.is_empty() {
                return Err("Set up Stage Screen Animated Movement first.");
            }
            if let Some(why) = i
                .outdated()
                .filter(|_| !(0..i.saved.installed.len()).any(|n| i.usable(n)))
            {
                return Err(why);
            }
            let api = Arc::new(HttpApi::gliding_local(pp)?);
            next.screens = api.gliding_screens().await?;
            i.saved.screens.clone_from(&next.screens);
            next.remember(&next.screens.clone());
            self.ensure_helpers(&mut i, room)?;
            let mut notes = HashMap::new();
            let mut leases = vec![];
            for s in animated(&next.screens, &next.options.screens)? {
                let shown = |i: &Installed| i.original_id.eq_ignore_ascii_case(&s.layout);
                let n = next.installed.iter().position(shown);
                if n.is_some_and(|n| !i.usable(n)) {
                    notes.insert(s.id, UPDATE);
                } else if let Some(n) = n {
                    let id = s.id.clone();
                    leases.push((n, id, Lease::new(api.clone(), vec![s], &next.installed[n])?));
                } else {
                    notes.insert(s.id, NO_LAYOUT);
                }
            }
            if leases.is_empty() && notes.values().any(|why| *why == UPDATE) {
                return Err(UPDATE);
            }
            if leases.is_empty() {
                return Err("Show a layout you set up here on the stage screen, then turn Stage Screen Animated Movement on.");
            }
            // Only the helpers that draw something now.
            let mut used: Vec<_> = leases.iter().map(|(n, ..)| *n).collect();
            used.sort_unstable();
            used.dedup();
            let helpers = used
                .iter()
                .map(|&n| i.helpers[n].as_ref().ok_or(HELPER))
                .collect::<Result<Vec<_>>>()?;
            self.save(&next)?;
            for h in &helpers {
                h.seconds.send_replace(next.options.seconds);
            }
            let follow = Follow::start(api, room.root.clone(), &helpers);
            let lives = leases
                .into_iter()
                .filter_map(|(n, id, lease)| {
                    let place = used.iter().position(|&u| u == n)?;
                    Some(OnScreen {
                        id,
                        layout: n,
                        live: Live::launch(lease, helpers[place], &follow, place),
                    })
                })
                .collect();
            i.lives = lives;
            i.endpoint = Some((pp.host.clone(), pp.port));
            i.note = None;
            i.notes = notes;
            i.saved = next;
            return Ok(());
        }
        self.save(&next)?;
        i.saved = next;
        for h in i.helpers.iter().flatten() {
            h.seconds.send_replace(i.saved.options.seconds);
        }
        Ok(())
    }

    /// No layouts: remove it.
    pub async fn configure(&self, pp: &ProPresenterSettings, layouts: Vec<String>) -> Result<()> {
        let room = self.eligible(pp)?;
        #[cfg(all(target_os = "macos", not(feature = "mas")))]
        {
            self.configure_native(pp, room, layouts).await
        }
        #[cfg(not(all(target_os = "macos", not(feature = "mas"))))]
        {
            let _ = (room, layouts);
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
            copy_design: String::new(),
            slot: 0,
        };
        let (x, y) = (layout(10), layout(20));
        let z = layout(30);
        // (set up before, what the change was to leave, set up after the start, left to clean up)
        for (before, leaves, after, left) in [
            (vec![], vec![&y, &z], vec![&y, &z], vec![&y, &z]),
            (vec![&x], vec![&y, &z], vec![&x], vec![&y, &z]),
            (vec![&x, &z], vec![], vec![&x, &z], vec![&x, &z]),
            (vec![&y, &z], vec![&y, &z], vec![&y, &z], vec![]),
            (vec![], vec![], vec![], vec![]),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("gliding-lyrics.json");
            let folder = dir.path().join("gliding-lyrics-recovery");
            let saved = Saved {
                installed: before.into_iter().cloned().collect(),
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
                assert_eq!(i.saved.installed.iter().collect::<Vec<_>>(), after);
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

    #[test]
    fn two_screens_need_no_choice_and_of_more_the_person_names_two() {
        let screen = |n: &str| Screen {
            id: n.into(),
            name: n.into(),
            layout: String::new(),
        };
        let all = ["a", "b", "c"].map(screen);
        let ids =
            |r: Result<Vec<Screen>>| r.map(|v| v.into_iter().map(|s| s.id).collect::<Vec<_>>());
        let chosen = |c: &[&str]| c.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(ids(animated(&all[..1], &[])), Ok(chosen(&["a"])));
        assert_eq!(
            ids(animated(&all[..2], &chosen(&["gone"]))),
            Ok(chosen(&["a", "b"]))
        );
        assert_eq!(
            ids(animated(&all[..2], &chosen(&["b"]))),
            Ok(chosen(&["b"]))
        );
        assert_eq!(ids(animated(&all, &[])), Err(CHOOSE));
        assert_eq!(ids(animated(&all, &chosen(&["gone"]))), Err(CHOOSE));
        assert_eq!(
            ids(animated(&all, &chosen(&["c", "a"]))),
            Ok(chosen(&["c", "a"]))
        );
        let options = |screens: &[u8]| Options {
            screens: screens
                .iter()
                .map(|n| format!("12345678-0000-4000-8000-0000000000{n:02}"))
                .collect(),
            ..Options::default()
        };
        assert_eq!(options(&[1, 1]).clean().unwrap().screens.len(), 1);
        assert_eq!(
            options(&[2, 1]).clean().unwrap().screens,
            options(&[2, 1]).screens
        );
        assert!(options(&[1, 2, 3]).clean().is_err());
    }

    #[test]
    fn a_changed_layout_is_brought_in_while_propresenter_is_closed() {
        fn part(n: u8, b: &[u8]) -> Vec<u8> {
            let mut out = vec![n << 3 | 2];
            let mut length = b.len();
            while length > 127 {
                out.push((length & 127) as u8 | 128);
                length >>= 7;
            }
            out.push(length as u8);
            out.extend(b);
            out
        }
        let id = |n: u8| {
            part(
                1,
                format!("12345678-0000-4000-8000-0000000000{n:02}").as_bytes(),
            )
        };
        let pair = |x: f64, y: f64| {
            let (x, y) = (x.to_le_bytes(), y.to_le_bytes());
            [&[9][..], &x, &[17], &y].concat()
        };
        let bounds = [part(1, &pair(0., 0.)), part(2, &pair(800., 200.))].concat();
        // One box with the current words.
        let graphics = [part(1, &id(2)), part(3, &bounds)].concat();
        let words = [part(1, &graphics), part(6, &part(10, b""))].concat();
        let slide = [
            part(1, &words),
            part(6, &pair(1920., 1080.)),
            part(7, &id(1)),
        ]
        .concat();
        let original = [part(1, &id(1)), part(2, b"Band"), part(3, &slide)].concat();
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("Configuration");
        std::fs::create_dir(&config).unwrap();
        let set_up = gliding_layout::install(
            &part(2, &original),
            b"",
            "12345678-0000-4000-8000-000000000001",
            0,
        )
        .unwrap();
        let (stage, workspace, installed) = (set_up.stage, set_up.workspace, set_up.installed);
        let path = dir.path().join("gliding-lyrics.json");
        let saved = Saved {
            installed: vec![installed.clone()],
            ..Saved::default()
        };
        std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        std::fs::write(config.join("Stage"), &stage).unwrap();
        std::fs::write(config.join("Workspace"), &workspace).unwrap();
        let room = Room {
            exe: dir.path().join("unused"),
            root: dir.path().to_owned(),
        };
        let service = GlidingLyrics::at(Some(path.clone()), Some(room.clone()));
        let mut i = service.inner.try_lock().unwrap();
        GlidingLyrics::refresh(&mut i, &room);
        assert!(i.usable(0) && GlidingLyrics::changes(&i, &room).is_none());

        let at = stage.windows(4).position(|w| w == b"Band").unwrap();
        let edited = [&stage[..at], b"Trio", &stage[at + 4..]].concat();
        std::fs::write(config.join("Stage"), &edited).unwrap();
        i.stamp = None;
        GlidingLyrics::refresh(&mut i, &room);
        assert_eq!(i.outdated(), Some(UPDATE));
        let (before, after, new) = GlidingLyrics::changes(&i, &room).unwrap();
        service.write_changes(&room, &before, &after).unwrap();
        // ProPresenter may have started just before that, with the old file: not current yet.
        i.stamp = None;
        GlidingLyrics::refresh(&mut i, &room);
        assert_eq!(i.outdated(), Some(UPDATE));
        service.commit(&mut i, &room, new).unwrap();
        assert!(i.usable(0) && i.outdated().is_none());
        assert_ne!(std::fs::read(config.join("Stage")).unwrap(), edited);
        assert_eq!(std::fs::read(config.join("Workspace")).unwrap(), workspace);
        let kept = dir.path().join("gliding-lyrics-last-stage");
        assert_eq!(std::fs::read(kept).unwrap(), edited);
        drop(i);
        let again = GlidingLyrics::at(Some(path), Some(room.clone()));
        let mut i = again.inner.try_lock().unwrap();
        GlidingLyrics::refresh(&mut i, &room);
        assert!(i.usable(0));
        assert_eq!(i.saved.installed[0].copy_id, installed.copy_id);

        // Written by somebody else in the meantime: not touched.
        std::fs::write(config.join("Stage"), &edited).unwrap();
        i.saved.installed = vec![installed];
        i.stamp = None;
        GlidingLyrics::refresh(&mut i, &room);
        let (before, after, _) = GlidingLyrics::changes(&i, &room).unwrap();
        std::fs::write(config.join("Stage"), &stage).unwrap();
        assert!(again.write_changes(&room, &before, &after).is_err());
        assert_eq!(std::fs::read(config.join("Stage")).unwrap(), stage);
    }

    #[test]
    fn a_screen_keeps_the_layout_set_up_for_it_and_one_changed_layout_leaves_the_other_usable() {
        let layout = |n: &str| Installed {
            original_id: n.into(),
            copy_id: format!("{n}-copy"),
            input_id: String::new(),
            other_design: String::new(),
            copy_design: String::new(),
            slot: 0,
        };
        let screen = |id: &str, layout: &str| Screen {
            id: id.into(),
            name: id.into(),
            layout: layout.into(),
        };
        let mut saved = Saved {
            installed: vec![layout("band"), layout("choir")],
            ..Saved::default()
        };
        let home = |saved: &Saved, s: &Screen| saved.home(s).map(|i| i.original_id.clone());
        let (b, c) = (screen("B", "notes"), screen("C", "notes"));
        assert_eq!(home(&saved, &c), None, "two are free: no guess");
        assert!(saved.remember(&[screen("B", "band"), c.clone()]));
        assert_eq!(
            home(&saved, &c).as_deref(),
            Some("choir"),
            "the only free one"
        );
        assert!(saved.remember(&[screen("C", "choir-copy")]));
        // B is not connected and C shows something else for now.
        assert!(!saved.remember(std::slice::from_ref(&c)));
        assert_eq!(home(&saved, &c).as_deref(), Some("choir"));
        assert_eq!(home(&saved, &b).as_deref(), Some("band"));
        // Somebody else's layout for a moment is not its own.
        assert!(!saved.remember(&[screen("C", "band")]));
        assert_eq!(home(&saved, &screen("C", "band")).as_deref(), Some("choir"));
        assert_eq!(home(&saved, &c).as_deref(), Some("choir"));
        saved.installed.pop();
        assert!(saved.remember(&[]));
        assert_eq!(home(&saved, &c), None);

        let mut i = Inner {
            saved,
            changed: vec![false, true],
            ..Inner::default()
        };
        assert!(i.usable(0) && !i.usable(1) && !i.usable(2));
        assert_eq!(i.outdated(), Some(UPDATE));
        i.saved.interrupted = vec![layout("old")];
        assert!(!i.usable(0));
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
            copy_design: String::new(),
            slot: 0,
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
            let row = |n, layout: u8| serde_json::json!({"screen": {"uuid": id(n), "name": "S"}, "layout": {"uuid": id(layout)}});
            // Screen 13 was on our layout too, but the person has chosen another one since.
            let map =
                serde_json::json!([row(10, 1), row(11, 0), row(12, 5), row(13, 7)]).to_string();
            while let Ok(Ok((mut s, _))) =
                tokio::time::timeout(Duration::from_millis(600), listener.accept()).await
            {
                let mut b = [0; 2048];
                let n = s.read(&mut b).await.unwrap();
                let line = String::from_utf8_lossy(&b[..n]);
                let path = line.split(' ').nth(1).unwrap().to_owned();
                let answer = if path == "/v1/stage/layout_map" {
                    format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{map}", map.len())
                } else {
                    asked.push(path);
                    "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".into()
                };
                let _ = s.write_all(answer.as_bytes()).await;
            }
            asked
        });
        let screen = |n, layout: u8| Screen {
            id: id(n),
            name: String::new(),
            layout: id(layout),
        };
        let screens = [screen(10, 1), screen(13, 1), screen(11, 0), screen(12, 5)];
        let mut i = Inner::default();
        GlidingLyrics::leave_empty_layout(&i, &api, &screens).await; // not set up: nothing of ours
        i.saved.installed = vec![installed];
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
