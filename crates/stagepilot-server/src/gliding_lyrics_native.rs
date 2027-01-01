//! Native setup only for the direct-download Mac edition. Confirmed requests own the
//! transaction until rollback or commit, even if the window is closed.
use super::*;
use async_trait::async_trait;
use serde_json::Value;
use stagepilot_propresenter::{
    gliding_native,
    gliding_setup::{LocalFiles, Operation, Outcome, Presenter},
};

impl GlidingLyrics {
    pub(super) async fn apply_while_closed(&self, i: &mut Inner, room: &Room) {
        let closed = || async { gliding_native::running().await == Ok(false) };
        if i.outdated().is_none() || !closed().await {
            return;
        }
        let Some((before, after, installed)) = Self::changes(i, room) else {
            return;
        };
        // Closed after the write too: otherwise we do not know which file it has read, and Update stays.
        if closed().await && self.write_changes(room, &before, &after).is_ok() && closed().await {
            let _ = self.commit(i, room, installed);
        }
    }
    pub(super) async fn configure_native(
        &self,
        pp: &ProPresenterSettings,
        room: &Room,
        layouts: Vec<String>,
    ) -> Result<()> {
        let mut i = self.inner.lock().await;
        if i.stopping {
            return Err("StagePilot is closing.");
        }
        self.collect(&mut i);
        if !i.lives.is_empty() {
            return Err(
                "Turn Stage Screen Animated Movement off and wait for your stage layout before changing setup.",
            );
        }
        self.recover(&mut i.saved);
        let old: Vec<_> = i
            .saved
            .installed
            .iter()
            .chain(&i.saved.interrupted)
            .cloned()
            .collect();
        let mut originals: Vec<String> = vec![];
        for id in layouts {
            let id = Uuid::parse_str(&id).map_err(|_| "Choose a stage layout.")?;
            if !originals.contains(&id.to_string()) {
                originals.push(id.to_string());
            }
        }
        if originals.len() > MAX_LAYOUTS {
            return Err("Choose at most two stage layouts.");
        }
        let operation = if originals.is_empty() {
            if old.is_empty() {
                return Err("Stage Screen Animated Movement is not set up.");
            }
            Operation::Remove(&old)
        } else {
            let choices = gliding_layout::choices(
                &read_limited(&Self::layout_file(room))
                    .map_err(|_| "Could not read the ProPresenter stage layouts.")?,
            )?;
            for id in &originals {
                let choice = choices
                    .iter()
                    .find(|c| c.id.eq_ignore_ascii_case(id))
                    .ok_or("Choose a stage layout.")?;
                if let Some(why) = choice.unavailable {
                    return Err(why);
                }
            }
            Operation::Install {
                originals: &originals,
                previous: &old,
            }
        };
        let folder = self.path.as_ref().ok_or(SAVE)?.parent().ok_or(SAVE)?;
        std::fs::create_dir_all(folder).map_err(|_| SAVE)?;
        let files = LocalFiles {
            configuration: room.root.join("Configuration"),
            recovery: self.recovery().ok_or(SAVE)?,
        };
        let states = (0..MAX_LAYOUTS)
            .map(|slot| self.source_folder(slot))
            .collect::<Result<Vec<_>>>()?;
        if !gliding_native::unlocked().await {
            return Err("Unlock the Mac before changing Stage Screen Animated Movement setup.");
        }
        for mut helper in i.helpers.drain(..).flatten() {
            helper.close().await;
        }
        let presenter = SetupMac {
            api: HttpApi::gliding_local(pp)?,
            workspace: files.configuration.join("Workspace"),
            exe: room.exe.clone(),
            states,
            seconds: i.saved.options.seconds,
            timers: Mutex::new(vec![]),
            ready: Mutex::new(vec![]),
            screens: std::sync::Mutex::new(vec![]),
        };
        let mut next = i.saved.clone();
        let result = gliding_setup::transact(Ok(()), &presenter, &files, operation, |outcome| {
            next.options.enabled = false;
            next.interrupted.clear();
            next.installed = match outcome {
                Outcome::Installed(all) => all.iter().map(|(i, _)| i.clone()).collect(),
                Outcome::Removed { .. } => vec![],
            };
            next.screens =
                std::mem::take(&mut *presenter.screens.lock().unwrap_or_else(|e| e.into_inner()));
            next.remember(&next.screens.clone());
            next.options
                .screens
                .retain(|id| next.screens.iter().any(|s| &s.id == id));
            self.save(&next)
        })
        .await;
        match result {
            Ok(Outcome::Installed(all)) => {
                i.saved = next;
                i.helpers = presenter.ready.into_inner().into_iter().map(Some).collect();
                i.changed = vec![false; all.len()];
                i.scenes = all
                    .into_iter()
                    .map(|(_, scene)| Some(Arc::new(scene)))
                    .collect();
                i.notes.clear();
                i.stamp = None;
                i.note = Some("Ready. Stage Screen Animated Movement is off.");
                Ok(())
            }
            Ok(Outcome::Removed { input_left }) => {
                i.saved = next;
                i.scenes.clear();
                i.changed.clear();
                i.notes.clear();
                i.stamp = None;
                i.note = Some(if input_left {
                    "Removed the layout. The video input stayed so other inputs do not move."
                } else {
                    "Stage Screen Animated Movement was removed."
                });
                Ok(())
            }
            Err(e) => {
                // The change may have reached the settings file before it was taken back.
                let _ = self.save(&i.saved);
                i.note = Some(e);
                Err(e)
            }
        }
    }
}

struct SetupMac {
    api: HttpApi,
    workspace: PathBuf,
    exe: PathBuf,
    states: Vec<PathBuf>,
    seconds: f64,
    timers: Mutex<Vec<Value>>,
    ready: Mutex<Vec<Helper>>,
    screens: std::sync::Mutex<Vec<Screen>>,
}

const TIMER_FIELDS: &[&str] = &[
    "allows_overrun",
    "countdown",
    "count_down_to_time",
    "elapsed",
];
const TIMER_ERROR: &str = "StagePilot could not check or restore the ProPresenter timers.";
fn timer_id(v: &Value) -> Option<Uuid> {
    Uuid::parse_str(v.get("id")?.get("uuid")?.as_str()?).ok()
}

#[async_trait]
impl Presenter for SetupMac {
    async fn unlocked(&self) -> bool {
        gliding_native::unlocked().await
    }
    async fn running(&self) -> Result<bool> {
        gliding_native::running().await
    }
    async fn start(&self) -> Result<()> {
        gliding_native::start().await
    }
    async fn quit(&self) -> Result<()> {
        for mut h in self.ready.lock().await.drain(..) {
            h.close().await;
        }
        gliding_native::quit().await
    }
    async fn remember_timers(&self) -> Result<()> {
        let before = self.api.gliding_timers().await.map_err(|_| TIMER_ERROR)?;
        if before.iter().any(|v| timer_id(v).is_none()) {
            return Err(TIMER_ERROR);
        }
        *self.timers.lock().await = before;
        Ok(())
    }
    async fn await_api_and_restore_timers(&self) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                if let Ok(Ok(_)) =
                    tokio::time::timeout(Duration::from_secs(2), self.api.gliding_timers()).await
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        })
        .await
        .map_err(|_| "ProPresenter did not answer after restarting.")?;
        // ProPresenter's own calendar can set a timer about a second after it answers.
        tokio::time::sleep(Duration::from_secs(3)).await;
        let after = self.api.gliding_timers().await.map_err(|_| TIMER_ERROR)?;
        let before = self.timers.lock().await;
        let mut changed = false;
        for old in before.iter() {
            let id = timer_id(old).ok_or(TIMER_ERROR)?;
            let new = after
                .iter()
                .find(|v| timer_id(v) == Some(id))
                .ok_or(TIMER_ERROR)?;
            if TIMER_FIELDS.iter().any(|k| old.get(k) != new.get(k)) {
                self.api
                    .gliding_restore_timer(&id.to_string(), old)
                    .await
                    .map_err(|_| TIMER_ERROR)?;
                changed = true;
            }
        }
        if changed {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Ok(())
    }
    async fn verify(&self, outcome: &Outcome) -> Result<()> {
        let Outcome::Installed(all) = outcome else {
            return Ok(());
        };
        let workspace = read_limited(&self.workspace)
            .map_err(|_| "ProPresenter's video inputs could not be checked.")?;
        let layouts = self
            .api
            .gliding_layouts()
            .await
            .map_err(|_| "ProPresenter did not report the new stage layout.")?;
        for (installed, _) in all {
            if !gliding_layout::input_is_registered(&workspace, installed)? {
                return Err(
                    "ProPresenter's Stage Screen Animated Movement video input was not found.",
                );
            }
            let known = |id: &str| layouts.iter().any(|l| l.eq_ignore_ascii_case(id));
            if !known(&installed.copy_id) || !known(&installed.original_id) {
                return Err("ProPresenter did not report the new stage layout.");
            }
        }
        *self.screens.lock().unwrap_or_else(|e| e.into_inner()) =
            self.api.gliding_screens().await?;
        for (installed, scene) in all {
            let mut helper = Helper::start(
                self.exe.clone(),
                self.states.get(installed.slot).ok_or(HELPER)?.clone(),
                installed.source_name(),
                Arc::new(scene.clone()),
                self.seconds,
            );
            // Setup must not switch any screen. `watched` is not a per-screen ack; lease activation checks it with the screen map and new feed.
            let ready = tokio::time::timeout(
                Duration::from_secs(4),
                helper
                    .report
                    .wait_for(|r| r.as_ref().is_some_and(|r| r.song == "idle")),
            )
            .await
            .is_ok_and(|r| r.is_ok());
            if !ready {
                helper.close().await;
                return Err("The Stage Screen Animated Movement helper did not start drawing.");
            }
            self.ready.lock().await.push(helper);
        }
        Ok(())
    }
}
