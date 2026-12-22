//! AG-23: what is wrong with a connection, restarting a helper link and updating it by hand. One piece of code for the dashboard
//! (`POST .../helper/restart` and `.../helper/update`) and for an AI (the read `diagnose_connections` and the checked steps
//! `restart_link` and `update_link`, see `agent_helper_links`).
//!
//! The three helper links are the Library Link (Playback computer), the ProPresenter Link and the Lightkey helper. What may be done to
//! one is exactly two things, and the caller names only the link:
//! * **restart**: the signed `POST /restart` of helpers 0.6.2 / 0.1.8 (the Lightkey helper has no key: it answers only the local
//!   network). Only when the helper answers, says it can restart, is on the local network (also after a name lookup), and nothing is
//!   going on: no song, no timer, no recording, no add-songs job, no Playback scan.
//! * **update**: the one evaluation `helper_update` makes when StagePilot starts, run once on request (`HelperUpdater::update_now`): the
//!   signed bundle StagePilot carries, under every rule there. Nobody supplies a file, a version, an address, a key or a URL.
//!
//! Nothing here names a key, a path or a credential: the answers are allow-list structs and words.

use crate::{
    agent_tools::{
        library_configured, lights_configured, midi_configured, playback_configured, pp_configured,
    },
    helper_update::{lan_target, HelperKind, Outcome, Target},
    playback_library::{base_url, effective_settings, Failure},
    validation::{http_error, ok, Json},
    Runtime,
};
use axum::{extract::State, routing::post, Router};
use serde_json::{json, Value};
use stagepilot_agent::proposals::clean_text;
use stagepilot_core::{
    config::ServiceSource,
    helper_resources::{parse_resources, restart_supported, HelperResources},
    helper_update::version_is_older,
    state::ConnectionStatus,
};
use stagepilot_lights::lightkey::LightkeyLink;
use stagepilot_playback::library::{
    helper_state_for, HelperState as LibraryHelperState, LibraryState,
};
use stagepilot_propresenter::link::{
    status::{LinkMode, LinkState},
    LinkError,
};
use std::sync::Arc;

type Rt = Arc<Runtime>;

/// Open files at this share of the limit or more: the helper is about to stall.
const PRESSURE_PERCENT: u64 = 85;
/// Open files at this share of the limit or more: worth a restart if somebody asks why it is slow.
const HIGH_PERCENT: u64 = 60;

fn say(text: &str) -> String {
    clean_text(text, 200, false)
}

// ---- what is known about one helper --------------------------------------------------------------------------------------

/// What can be told about one helper at one moment: from what StagePilot last saw (`diagnose`) or from a question asked just now
/// (the guards of a restart and of an update).
#[derive(Clone, Debug)]
pub(crate) struct Facts {
    pub kind: HelperKind,
    /// A computer (an address) is chosen for it, and for the ProPresenter Link it is another computer.
    pub set_up: bool,
    pub answers: bool,
    /// It answers to this StagePilot's key (the Lightkey helper has none: it counts when it answers).
    pub key_ok: bool,
    pub running: Option<String>,
    pub bundled: String,
    pub updater: bool,
    pub restart: bool,
    pub resources: Option<HelperResources>,
    pub last_update_error: Option<String>,
    /// `Err` with the words when the address is not on the local network.
    pub address: Result<(), &'static str>,
    /// The Lightkey helper's own word: a take is being recorded (or it could not be asked).
    pub recording: bool,
}

impl Facts {
    fn new(kind: HelperKind, bundled: String) -> Self {
        Self {
            kind,
            set_up: false,
            answers: false,
            key_ok: false,
            running: None,
            bundled,
            updater: false,
            restart: false,
            resources: None,
            last_update_error: None,
            address: Ok(()),
            recording: false,
        }
    }

    pub(crate) fn older(&self) -> bool {
        version_is_older(self.running.as_deref(), &self.bundled)
    }

    /// Open files as a share of the limit, in percent.
    fn pressure(&self) -> Option<u64> {
        let resources = self.resources.as_ref()?;
        let (open, limit) = (
            u64::from(resources.open_files?),
            u64::from(resources.file_limit?),
        );
        (limit > 0).then(|| open * 100 / limit)
    }
}

/// What a helper that does not answer needs.
fn silent(kind: HelperKind) -> String {
    format!(
        "The {} does not answer, so there is nothing StagePilot can restart or update. If it is installed, start it on the {}; otherwise run the setup command there.",
        kind.title(),
        kind.computer()
    )
}

fn not_my_key(kind: HelperKind) -> String {
    format!(
        "The {} answers but not to this StagePilot's key, so StagePilot may not restart or update it. Run the setup command on the {}.",
        kind.title(),
        kind.computer()
    )
}

/// Why nothing may be done now, in words (the same sentence for the dashboard and an AI).
pub(crate) fn busy_words(what: &str) -> String {
    format!("Not now: {what}. Wait until it has finished, then ask again.")
}

/// `Ok` when a restart would be accepted for these facts, else the first reason in words. `quiet` is why nothing may happen now.
pub(crate) fn can_restart(
    facts: &Facts,
    quiet: Option<&str>,
    updating: bool,
) -> Result<(), String> {
    let kind = facts.kind;
    if !facts.set_up {
        return Err(format!("The {} is not set up.", kind.title()));
    }
    if let Err(why) = facts.address {
        return Err(format!("Its address is not on the local network. {why}"));
    }
    if !facts.answers {
        return Err(silent(kind));
    }
    if !facts.key_ok {
        return Err(not_my_key(kind));
    }
    if !facts.restart {
        return Err(if facts.updater {
            format!(
                "The {} is too old to restart: update it first (update_link).",
                kind.title()
            )
        } else {
            format!(
                "The {} is too old to restart and cannot update itself yet: the setup command is needed on the {}.",
                kind.title(),
                kind.computer()
            )
        });
    }
    if updating {
        return Err(format!("The {} is being updated right now.", kind.title()));
    }
    if let Some(what) = quiet {
        return Err(busy_words(what));
    }
    Ok(())
}

/// `Ok` when an update would be sent for these facts, else the first reason in words. `current` is also an `Err`: the caller tells
/// the two apart with `Facts::older`.
pub(crate) fn can_update(
    facts: &Facts,
    quiet: Option<&str>,
    updating: bool,
    signed: bool,
) -> Result<(), String> {
    let kind = facts.kind;
    if !facts.set_up {
        return Err(format!("The {} is not set up.", kind.title()));
    }
    if let Err(why) = facts.address {
        return Err(format!("Its address is not on the local network. {why}"));
    }
    if !facts.answers {
        return Err(silent(kind));
    }
    if !facts.key_ok {
        return Err(not_my_key(kind));
    }
    if !facts.older() {
        return Err(format!(
            "The {} already runs the version StagePilot carries ({}).",
            kind.title(),
            facts.bundled
        ));
    }
    if stagepilot_core::distribution::IS_MAS {
        return Err(format!(
            "This edition of StagePilot never sends code to another computer: run the setup command on the {}.",
            kind.computer()
        ));
    }
    if !facts.updater {
        return Err(format!(
            "The setup command is needed: the {} does not update itself yet. Run it on the {}.",
            kind.title(),
            kind.computer()
        ));
    }
    if !signed {
        return Err(format!(
            "The copy of the {} that this StagePilot carries is not signed by the StagePilot project, so it is never sent.",
            kind.title()
        ));
    }
    if updating {
        return Err(format!(
            "An update of the {} is being sent right now.",
            kind.title()
        ));
    }
    if let Some(what) = quiet {
        return Err(busy_words(what));
    }
    Ok(())
}

/// Why nothing may be restarted or updated right now (`None`: it is quiet): a song, the timer, a recording, an add-songs job, a
/// Playback scan, and for the Lightkey helper also its own take and a replay.
pub(crate) async fn not_quiet(rt: &Runtime, facts: &Facts) -> Option<String> {
    if let Some(what) = rt.helper_updater.quiet_blocker().await {
        return Some(what.to_string());
    }
    if rt.propresenter_add_songs.job_running() {
        return Some("songs are being added to ProPresenter".into());
    }
    if rt.playback.discovery_snapshot().state.as_str() == "running" {
        return Some("Playback is being scanned for its song order".into());
    }
    if facts.kind == HelperKind::Lightkey {
        if facts.recording {
            return Some("a take is being recorded".into());
        }
        let status = rt.outputs.lights.lightkey_status().await;
        if status.replaying_song.is_some() || status.holding_fixtures.is_some() {
            return Some("the lights are replaying a song".into());
        }
    }
    None
}

// ---- facts from what StagePilot last saw ---------------------------------------------------------------------------------

/// What each helper's status says, without asking the helper anything (the address is checked, which may look a name up).
pub(crate) async fn cached_facts(rt: &Rt, kind: HelperKind) -> Facts {
    let mut facts = Facts::new(kind, rt.helper_updater.bundled_version(kind));
    match kind {
        HelperKind::LibraryLink => {
            let settings = effective_settings(rt);
            facts.set_up = library_configured(&settings);
            if !facts.set_up {
                return facts;
            }
            let status = rt.playback_library.status(&settings, false).await;
            let helper = &status.helper;
            facts.answers = !matches!(
                helper.state,
                LibraryHelperState::NotInstalled | LibraryHelperState::Unreachable
            );
            facts.key_ok = matches!(
                helper.state,
                LibraryHelperState::Ready | LibraryHelperState::Outdated
            );
            facts.running = helper.version.clone();
            facts.updater = helper.updater;
            facts.restart = helper.restart;
            facts.resources = helper.resources.clone();
            facts.last_update_error = helper.last_update_error.clone();
            if let Some(base) = base_url(&settings.address) {
                if let Err(why) = lan_target(&base).await {
                    facts.address = Err(why);
                }
            }
        }
        HelperKind::ProPresenterLink => {
            let status = rt.propresenter_link.status(false).await;
            facts.set_up = status.mode == Some(LinkMode::Helper);
            if !facts.set_up {
                return facts;
            }
            facts.answers = matches!(
                status.state,
                LinkState::Ready | LinkState::Outdated | LinkState::NeedsCommand
            );
            facts.key_ok = matches!(status.state, LinkState::Ready | LinkState::Outdated);
            facts.running = status.version.clone();
            facts.updater = status.updater;
            facts.restart = status.restart;
            facts.resources = status.resources.clone();
            facts.last_update_error = status.last_update_error.clone();
            if let Some(base) = rt.propresenter_link.helper_base().await {
                if let Err(why) = lan_target(&base).await {
                    facts.address = Err(why);
                }
            }
        }
        HelperKind::Lightkey => {
            let status = rt.outputs.lights.lightkey_status().await;
            facts.set_up = status.link != LightkeyLink::Off;
            if !facts.set_up {
                return facts;
            }
            if let Some(helper) = status
                .helper
                .as_ref()
                .filter(|_| status.link == LightkeyLink::Connected)
            {
                facts.answers = true;
                facts.key_ok = true;
                facts.running = helper.version.clone();
                facts.updater = helper.updater;
                facts.restart = helper.restart;
                facts.resources = helper.resources.clone();
                facts.last_update_error = helper.last_update_error.clone();
            }
            facts.recording = crate::helper_update::take_in_progress(&status);
            if let Err(why) = lan_target(&status.api_url).await {
                facts.address = Err(why);
            }
        }
    }
    facts
}

// ---- facts from a question asked just now --------------------------------------------------------------------------------

/// The helper asked right now, at an address that was checked: its facts and where to send a request. `target` is `None` when the
/// helper is not set up or its address is not on the local network (nothing was asked then).
pub(crate) async fn fresh_facts(rt: &Rt, kind: HelperKind) -> (Facts, Option<Target>) {
    let mut facts = Facts::new(kind, rt.helper_updater.bundled_version(kind));
    match kind {
        HelperKind::LibraryLink => {
            let settings = effective_settings(rt);
            facts.set_up = library_configured(&settings);
            let Some(base) = base_url(&settings.address).filter(|_| facts.set_up) else {
                facts.set_up = false;
                return (facts, None);
            };
            let target = match lan_target(&base).await {
                Ok(target) => target,
                Err(why) => {
                    facts.address = Err(why);
                    return (facts, None);
                }
            };
            match rt
                .playback_library
                .fresh_health(&target.url, &target.host)
                .await
            {
                Ok(health) => {
                    facts.answers = true;
                    facts.key_ok = health.auth.as_deref() == Some("key")
                        && matches!(
                            helper_state_for(&health),
                            LibraryHelperState::Ready | LibraryHelperState::Outdated
                        );
                    facts.running = health.version;
                    facts.updater = health.updater.is_some_and(|level| level >= 1);
                    facts.restart = health.restart;
                    facts.resources = health.resources;
                    facts.last_update_error = health.last_update_error;
                }
                Err(Failure::NoAnswer) => {}
                Err(_) => facts.answers = true,
            }
            (facts, Some(target))
        }
        HelperKind::ProPresenterLink => {
            let Some(base) = rt.propresenter_link.helper_base().await else {
                return (facts, None);
            };
            facts.set_up = true;
            let target = match lan_target(&base).await {
                Ok(target) => target,
                Err(why) => {
                    facts.address = Err(why);
                    return (facts, None);
                }
            };
            match rt
                .propresenter_link
                .fresh_health(&target.url, &target.host)
                .await
            {
                Ok(health) => {
                    facts.answers = true;
                    facts.key_ok = health.auth.as_deref() == Some("key");
                    facts.running = health.version.clone();
                    facts.updater = health.updater.is_some_and(|level| level >= 1);
                    let seen = json!({"restart": health.restart, "resources": health.resources});
                    facts.restart = restart_supported(&seen);
                    facts.resources = parse_resources(&seen);
                    facts.last_update_error = health.last_update_error;
                }
                Err(LinkError::NoAnswer) => {}
                Err(_) => facts.answers = true,
            }
            (facts, Some(target))
        }
        HelperKind::Lightkey => {
            let status = rt.outputs.lights.lightkey_status().await;
            facts.set_up = status.link != LightkeyLink::Off;
            if !facts.set_up {
                return (facts, None);
            }
            let target = match lan_target(&status.api_url).await {
                Ok(target) => target,
                Err(why) => {
                    facts.address = Err(why);
                    return (facts, None);
                }
            };
            if let Some(health) = rt.helper_updater.lightkey_get(&target, "/health").await {
                facts.answers = true;
                facts.key_ok = true;
                facts.running = health
                    .get("version")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                facts.updater = health
                    .get("updater")
                    .and_then(Value::as_u64)
                    .is_some_and(|level| level >= 1);
                facts.restart = restart_supported(&health);
                facts.resources = parse_resources(&health);
                facts.last_update_error = health
                    .get("last_update_error")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                // The helper's own word about a take; no answer counts as busy, like the automatic update.
                facts.recording = !matches!(
                    rt.helper_updater.lightkey_get(&target, "/record").await,
                    Some(record) if record.get("recording") == Some(&Value::Bool(false))
                );
            }
            (facts, Some(target))
        }
    }
}

// ---- the diagnosis -------------------------------------------------------------------------------------------------------

/// A connection that is working, one that works badly, one that does not, one that is not set up.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Health {
    Ok,
    Degraded,
    Down,
    NotSetUp,
}

impl Health {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Degraded => "degraded",
            Self::Down => "down",
            Self::NotSetUp => "not_set_up",
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::Down => 0,
            Self::Degraded => 1,
            Self::NotSetUp => 2,
            Self::Ok => 3,
        }
    }
}

/// One connection's diagnosis.
pub(crate) struct Diagnosis {
    pub name: &'static str,
    pub title: &'static str,
    pub state: Health,
    pub problem: Option<String>,
    pub last_seen: Option<String>,
    pub last_error: Option<String>,
    pub helper: Option<Value>,
    pub extra: Option<Value>,
}

impl Diagnosis {
    fn new(name: &'static str, title: &'static str, state: Health) -> Self {
        Self {
            name,
            title,
            state,
            problem: None,
            last_seen: None,
            last_error: None,
            helper: None,
            extra: None,
        }
    }

    fn problem(mut self, text: impl AsRef<str>) -> Self {
        self.problem = Some(say(text.as_ref()));
        self
    }

    fn error(mut self, text: Option<String>) -> Self {
        self.last_error = text.map(|t| say(&t)).filter(|t| !t.is_empty());
        self
    }

    fn seen(mut self, text: Option<String>) -> Self {
        self.last_seen = text;
        self
    }

    pub(crate) fn json(&self) -> Value {
        let mut out = json!({
            "name": self.name,
            "state": self.state.word(),
            "problem": self.problem,
            "last_seen": self.last_seen,
            "last_error": self.last_error,
        });
        crate::connection_status::from_health(
            self.name,
            self.state.word(),
            self.problem.as_deref(),
        )
        .put(&mut out);
        if let Some(helper) = &self.helper {
            out["helper"] = helper.clone();
        }
        if let Some(extra) = &self.extra {
            out["note"] = extra.clone();
        }
        out
    }
}

/// The part of a helper's diagnosis that only helpers have: versions, the update state, what it says about its own files, and
/// exactly which of the two actions would be accepted now.
async fn helper_part(rt: &Rt, kind: HelperKind, facts: &Facts, update: Option<Value>) -> Value {
    let (gave_up, updating) = rt.helper_updater.update_notes(kind);
    let quiet = if facts.answers {
        not_quiet(rt, facts).await
    } else {
        None
    };
    let signed = rt.helper_updater.bundle_signed(kind);
    let restart = can_restart(facts, quiet.as_deref(), updating);
    let update_rule = can_update(facts, quiet.as_deref(), updating, signed);
    let mut accepted: Vec<&str> = Vec::new();
    let mut not_now: Vec<Value> = Vec::new();
    for (step, answer) in [
        (crate::agent_helper_links::RESTART, restart),
        (crate::agent_helper_links::UPDATE, update_rule),
    ] {
        match answer {
            Ok(()) => accepted.push(step),
            Err(why) => not_now.push(json!({"step": step, "why": say(&why)})),
        }
    }
    json!({
        "link": kind.link_name(),
        "running_version": facts.running,
        "bundled_version": facts.bundled,
        "update": update,
        "update_gave_up": gave_up,
        "last_update_error": facts.last_update_error.as_ref().map(|t| say(t)),
        "resources": facts.resources,
        "restart_supported": facts.restart,
        "updates_itself": facts.updater,
        "can_do": {"accepted": accepted, "not_now": not_now},
    })
}

/// The problem of a helper that works, in one sentence, when it has one.
fn working_but(facts: &Facts, update_message: Option<&str>, gave_up: bool) -> Option<String> {
    if let Some(percent) = facts.pressure().filter(|p| *p >= PRESSURE_PERCENT) {
        let _ = percent;
        return Some("It is almost out of open files. Restart it.".to_string());
    }
    if gave_up {
        return Some(
            update_message
                .map(str::to_string)
                .unwrap_or_else(|| "It could not update itself.".into()),
        );
    }
    if facts.older() {
        return Some(format!(
            "It runs {} and StagePilot carries {}.",
            facts.running.as_deref().unwrap_or("an old version"),
            facts.bundled
        ));
    }
    None
}

/// The Library Link, the ProPresenter Link and the Lightkey helper, as they were last seen.
pub(crate) async fn diagnose_helper(rt: &Rt, kind: HelperKind) -> Diagnosis {
    let facts = cached_facts(rt, kind).await;
    let (name, title) = (kind.link_name(), kind.title());
    let (gave_up, _) = rt.helper_updater.update_notes(kind);
    // Each helper's own sentence and its own view of the update.
    let (mut diag, update) = match kind {
        HelperKind::LibraryLink => {
            let settings = effective_settings(rt);
            if !facts.set_up {
                (Diagnosis::new(name, title, Health::NotSetUp), None)
            } else {
                let mut status = rt.playback_library.status(&settings, false).await;
                status.helper.update = rt.helper_updater.playback_view(&status.helper);
                let update = status.helper.update.clone();
                let message = update.as_ref().and_then(|u| u.message.clone());
                let seen = status.checked_at.clone();
                let base = Diagnosis::new(name, title, Health::Ok).seen(seen);
                let diag = match status.helper.state {
                    LibraryHelperState::NotInstalled => {
                        let mut d = Diagnosis::new(name, title, Health::NotSetUp);
                        d.extra = Some(json!(say(&status.helper.message)));
                        d
                    }
                    LibraryHelperState::NeedsKey => base
                        .with_state(Health::Down)
                        .problem(&status.helper.message)
                        .error(Some(status.helper.message.clone())),
                    LibraryHelperState::Unreachable => base
                        .with_state(Health::Down)
                        .problem(&status.message)
                        .error(Some(status.message.clone())),
                    LibraryHelperState::Ready | LibraryHelperState::Outdated => {
                        match status.state {
                            LibraryState::Problem | LibraryState::Waiting => base
                                .with_state(Health::Degraded)
                                .problem(&status.message)
                                .error(Some(status.message.clone())),
                            _ => match working_but(&facts, message.as_deref(), gave_up) {
                                Some(why) => base.with_state(Health::Degraded).problem(why),
                                None => base,
                            },
                        }
                    }
                };
                (diag, update)
            }
        }
        HelperKind::ProPresenterLink => {
            let status = rt.propresenter_link.status(false).await;
            if status.mode != Some(LinkMode::Helper) {
                let mut d = Diagnosis::new(name, title, Health::NotSetUp);
                d.extra = Some(json!(
                    "No other computer is chosen for ProPresenter's files, so there is no helper link to diagnose."
                ));
                (d, None)
            } else {
                let update = rt.helper_updater.propresenter_view(&status);
                let message = update.as_ref().and_then(|u| u.message.clone());
                let base = Diagnosis::new(name, title, Health::Ok);
                let diag = match status.state {
                    LinkState::NotInstalled | LinkState::Checking => {
                        Diagnosis::new(name, title, Health::NotSetUp)
                    }
                    LinkState::NeedsCommand => base
                        .with_state(Health::Down)
                        .problem(&status.message)
                        .error(Some(status.message.clone())),
                    LinkState::NotAnswering | LinkState::Waiting => base
                        .with_state(Health::Down)
                        .problem(&status.message)
                        .error(Some(status.message.clone())),
                    LinkState::Ready | LinkState::Outdated => {
                        match working_but(&facts, message.as_deref(), gave_up) {
                            Some(why) => base.with_state(Health::Degraded).problem(why),
                            None => base,
                        }
                    }
                };
                (diag, update)
            }
        }
        HelperKind::Lightkey => {
            let status = rt.outputs.lights.lightkey_status().await;
            let mut status = status;
            rt.helper_updater.annotate_lightkey(&mut status);
            let update = status.helper.as_ref().and_then(|h| h.update.clone());
            let message = update.as_ref().and_then(|u| u.message.clone());
            if status.link == LightkeyLink::Off {
                (Diagnosis::new(name, title, Health::NotSetUp), None)
            } else {
                let words = status.message.clone().or(status.detail.clone());
                let base = Diagnosis::new(name, title, Health::Ok);
                let diag =
                    match status.link {
                        LightkeyLink::Connected => {
                            match working_but(&facts, message.as_deref(), gave_up) {
                                Some(why) => base.with_state(Health::Degraded).problem(why),
                                None => base,
                            }
                        }
                        LightkeyLink::LightkeyClosed => base
                            .with_state(Health::Degraded)
                            .problem(words.clone().unwrap_or_else(|| {
                                "The helper is up but Lightkey is closed.".into()
                            }))
                            .error(words),
                        _ => {
                            base.with_state(Health::Down)
                                .problem(words.clone().unwrap_or_else(|| {
                                    "The Lightkey helper does not answer.".into()
                                }))
                                .error(words)
                        }
                    };
                (diag, update)
            }
        }
    };
    if facts.set_up && facts.answers {
        // Its last restart, in its own words, belongs to the diagnosis whatever else is going on.
        if let Some(last) = facts
            .resources
            .as_ref()
            .and_then(|r| r.last_restart.clone())
        {
            diag.extra.get_or_insert_with(|| {
                json!(format!(
                    "It last restarted at {}: {}.",
                    last.at, last.reason
                ))
            });
        }
    }
    if facts.set_up {
        diag.helper = Some(helper_part(rt, kind, &facts, update.map(|u| json!(u))).await);
    }
    diag
}

impl Diagnosis {
    fn with_state(mut self, state: Health) -> Self {
        self.state = state;
        self
    }
}

fn last_seen_of(health: Option<&stagepilot_core::state::PluginHealth>) -> Option<String> {
    health
        .and_then(|h| h.last_activity_at)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

/// One simple connection (no helper): configured and connected, or not.
fn simple(
    name: &'static str,
    title: &'static str,
    configured: bool,
    status: ConnectionStatus,
    last_error: Option<String>,
    last_seen: Option<String>,
) -> Diagnosis {
    let diag = Diagnosis::new(name, title, Health::NotSetUp);
    if !configured {
        return diag;
    }
    let (state, problem) = match status {
        ConnectionStatus::Connected | ConnectionStatus::Ready => (Health::Ok, None),
        ConnectionStatus::Connecting => (
            Health::Degraded,
            Some(format!("StagePilot is still connecting to {title}.")),
        ),
        ConnectionStatus::Disconnected | ConnectionStatus::Error => (
            Health::Down,
            Some(format!("StagePilot is not connected to {title}.")),
        ),
    };
    let mut diag = diag
        .with_state(state)
        .error(last_error.clone())
        .seen(last_seen);
    if let Some(problem) = problem {
        diag = diag.problem(match &last_error {
            Some(error) if !error.trim().is_empty() => format!("{problem} {error}"),
            _ => problem,
        });
    }
    diag
}

/// Every connection, worst first, with a summary line for each one that needs attention.
pub(crate) async fn diagnose_all(rt: &Rt) -> Value {
    let plugins = rt.plugins.health().await;
    let plugin = |name: &str| plugins.iter().find(|p| p.name == name);
    let state = rt.store.snapshot();
    let demo = rt.settings.uses_demo_service();
    let source = rt.live_service_source();
    let mut all: Vec<Diagnosis> = Vec::new();

    let pco = rt.pco.effective();
    let pco_set = pco.is_configured() && source == ServiceSource::PlanningCenter;
    let pco_error = plugin("planning_center")
        .and_then(|h| h.last_error.clone())
        .or_else(|| {
            (state.service_load.status == stagepilot_core::state::ServiceLoadStatus::Error)
                .then(|| state.service_load.message.clone())
                .flatten()
        });
    let mut planning = simple(
        "planning_center",
        "Planning Center",
        pco_set || demo,
        if demo {
            ConnectionStatus::Connected
        } else {
            state.planning_center_status
        },
        pco_error,
        state
            .last_successful_plan_reload_at
            .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
    );
    if demo {
        planning.extra = Some(json!(
            "Demo Services is selected; no real Planning Center is read."
        ));
    }
    all.push(planning);

    let health = plugin("playback_api");
    let connection = rt.playback.connection();
    all.push(simple(
        "playback_api",
        "Playback",
        playback_configured(rt),
        if connection.playback_api.connected {
            ConnectionStatus::Connected
        } else {
            ConnectionStatus::Disconnected
        },
        rt.playback
            .status()
            .last_error
            .clone()
            .or(health.and_then(|h| h.last_error.clone())),
        last_seen_of(health),
    ));

    all.push(diagnose_helper(rt, HelperKind::LibraryLink).await);

    let health = plugin("propresenter");
    all.push(simple(
        "propresenter",
        "ProPresenter",
        pp_configured(rt),
        state.propresenter_status,
        health.and_then(|h| h.last_error.clone()),
        last_seen_of(health),
    ));

    all.push(diagnose_helper(rt, HelperKind::ProPresenterLink).await);

    let mut lightkey = diagnose_helper(rt, HelperKind::Lightkey).await;
    let lights = lights_configured(rt);
    let osc = rt
        .settings_service
        .with_persistent(|p| p.lights.method == stagepilot_core::config::LightingMethod::Osc);
    let health = plugin("lights");
    let osc_diag = simple(
        "lightkey_osc",
        "Lighting (OSC)",
        lights && osc,
        state.lights_status,
        health.and_then(|h| h.last_error.clone()),
        last_seen_of(health),
    );
    lightkey.extra = Some(json!({
        "osc": {"state": osc_diag.state.word(), "problem": osc_diag.problem, "last_error": osc_diag.last_error},
        "note": lightkey.extra,
    }));
    all.push(lightkey);

    let health = plugin("midi_playback");
    all.push(simple(
        "midi",
        "MIDI",
        midi_configured(rt),
        state.midi_status,
        health.and_then(|h| h.last_error.clone()),
        last_seen_of(health),
    ));

    all.sort_by_key(|d| d.state.rank());
    let mut lines: Vec<String> = Vec::new();
    for d in &all {
        let Some(problem) = &d.problem else { continue };
        let mut line = format!("{}: {}", d.title, problem.trim_end_matches('.'));
        if let Some(helper) = &d.helper {
            let accepted: Vec<&str> = helper["can_do"]["accepted"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if d.state != Health::Ok && !accepted.is_empty() {
                line.push_str(&format!(
                    ", {} would be accepted now",
                    accepted.join(" and ")
                ));
            }
        }
        lines.push(line);
    }
    let summary = if lines.is_empty() {
        "Every connection that is set up is working. Ones marked not_configured are optional and fine to leave.".to_string()
    } else {
        lines.join("; ") + "."
    };
    json!({
        "summary": say(&summary),
        "connections": all.iter().map(Diagnosis::json).collect::<Vec<_>>(),
        "what_you_may_do": "For the Library Link, the ProPresenter Link and the Lightkey helper only: restart_link and update_link inside propose_setup (give only the link name). can_do says which would be accepted now. Nothing else here can be restarted or updated.",
    })
}

// ---- restarting ----------------------------------------------------------------------------------------------------------

/// What `restart_now` found out.
pub(crate) struct Restarted {
    pub json: Value,
}

fn clip_helper_words(answer: &Value) -> String {
    say(answer
        .get("message")
        .or(answer.get("error"))
        .and_then(Value::as_str)
        .unwrap_or(""))
}

/// The helper's refusal of a restart, in words.
fn refusal(kind: HelperKind, status: u16, answer: &Value) -> String {
    let title = kind.title();
    let said = clip_helper_words(answer);
    match status {
        401 | 403 => format!(
            "The {title} did not accept the restart request ({status}): its key does not match this StagePilot's. Run the setup command on the {}.",
            kind.computer()
        ),
        404 => format!("The {title} is too old to restart: update it first."),
        409 => busy_words(&format!(
            "the {title} is busy{}",
            if said.is_empty() { String::new() } else { format!(" ({said})") }
        )),
        429 => format!("The {title} accepted a restart a moment ago. Wait half a minute, then ask again."),
        _ => format!("The {title} did not accept the restart ({status})."),
    }
}

/// Sends `POST /restart` and waits for the helper to answer again. The guards are checked here, right before it is sent; nothing is sent
/// when one of them says no (`Err` with the words, and the reason as a plain sentence).
pub(crate) async fn restart_now(rt: &Rt, kind: HelperKind) -> Result<Restarted, String> {
    let (facts, target) = fresh_facts(rt, kind).await;
    let (_, updating) = rt.helper_updater.update_notes(kind);
    let quiet = if facts.answers {
        not_quiet(rt, &facts).await
    } else {
        None
    };
    can_restart(&facts, quiet.as_deref(), updating)?;
    let Some(target) = target else {
        return Err(silent(kind));
    };
    if !rt.helper_updater.mark_restarting(kind, true) {
        return Err(format!(
            "The {} is being restarted right now.",
            kind.title()
        ));
    }
    let result = restart_inner(rt, kind, &facts, &target).await;
    rt.helper_updater.mark_restarting(kind, false);
    result
}

async fn send_restart(rt: &Rt, kind: HelperKind, target: &Target) -> Result<(u16, Value), ()> {
    match kind {
        HelperKind::LibraryLink => rt
            .playback_library
            .post_restart(&target.url, &target.host)
            .await
            .map_err(|_| ()),
        HelperKind::ProPresenterLink => rt
            .propresenter_link
            .post_restart(&target.url, &target.host)
            .await
            .map_err(|_| ()),
        HelperKind::Lightkey => rt.helper_updater.lightkey_restart(target).await,
    }
}

async fn restart_inner(
    rt: &Rt,
    kind: HelperKind,
    before: &Facts,
    target: &Target,
) -> Result<Restarted, String> {
    tracing::info!(helper = kind.link_name(), "helper_restart_sending");
    let (status, answer) = send_restart(rt, kind, target)
        .await
        .map_err(|()| format!("The {} did not answer the restart request.", kind.title()))?;
    if status != 202 && status != 200 {
        return Err(refusal(kind, status, &answer));
    }
    let (wait, poll) = rt.helper_updater.restart_timing();
    let began = std::time::Instant::now();
    let before_uptime = before.resources.as_ref().and_then(|r| r.uptime_s);
    let mut gone = false;
    let mut last_error = String::from("the helper never stopped answering, so it did not restart");
    loop {
        tokio::time::sleep(poll).await;
        let (now, _) = fresh_facts(rt, kind).await;
        let uptime = now.resources.as_ref().and_then(|r| r.uptime_s);
        if !now.answers {
            gone = true;
            last_error = format!("the {} did not answer again yet", kind.title());
        } else if matches!((before_uptime, uptime), (Some(b), Some(u)) if u < b) {
            gone = true;
        }
        if gone && now.answers && now.key_ok {
            // What the window shows should say it is back at once, not at the next look.
            refresh_status(rt, kind).await;
            let back_after_s = began.elapsed().as_secs();
            let words = format!(
                "The {} restarted and answers again after about {back_after_s} seconds{}.",
                kind.title(),
                now.running
                    .as_deref()
                    .map(|v| format!(" (version {v})"))
                    .unwrap_or_default()
            );
            return Ok(Restarted {
                json: json!({
                    "link": kind.link_name(),
                    "restarted": true,
                    "back": true,
                    "back_after_s": back_after_s,
                    "version": now.running,
                    "uptime_s": uptime,
                    "open_files": now.resources.as_ref().and_then(|r| r.open_files),
                    "file_limit": now.resources.as_ref().and_then(|r| r.file_limit),
                    "message": words,
                    "tell_the_user": words,
                }),
            });
        }
        if began.elapsed() >= wait {
            let words = format!(
                "StagePilot asked the {} to restart, but it did not answer again within {} seconds: {last_error}. Check the {}.",
                kind.title(),
                wait.as_secs(),
                kind.computer()
            );
            return Ok(Restarted {
                json: json!({
                    "link": kind.link_name(),
                    "restarted": false,
                    "restart_sent": true,
                    "back": false,
                    "last_error": say(&last_error),
                    "message": words,
                    "tell_the_user": words,
                }),
            });
        }
    }
}

async fn refresh_status(rt: &Rt, kind: HelperKind) {
    match kind {
        HelperKind::LibraryLink => {
            let settings = effective_settings(rt);
            let _ = rt.playback_library.status(&settings, true).await;
        }
        HelperKind::ProPresenterLink => {
            let _ = rt.propresenter_link.status(true).await;
        }
        HelperKind::Lightkey => {}
    }
}

// ---- updating ------------------------------------------------------------------------------------------------------------

/// What an update request came to.
pub(crate) struct Updated {
    pub json: Value,
}

/// The guards, then the one evaluation `helper_update` makes. A request that cannot go ahead is `not_updated` with the first reason in
/// words, `already_current` when the helper runs what StagePilot carries, `updated` (old -> new) when the helper reports the new version.
pub(crate) async fn update_now(rt: &Rt, kind: HelperKind) -> Updated {
    let title = kind.title();
    let (facts, _) = fresh_facts(rt, kind).await;
    let (_, updating) = rt.helper_updater.update_notes(kind);
    let quiet = if facts.answers {
        not_quiet(rt, &facts).await
    } else {
        None
    };
    let signed = rt.helper_updater.bundle_signed(kind);
    let json_for = |result: &str, extra: Value| -> Value {
        let mut out = json!({"link": kind.link_name(), "result": result});
        if let (Some(map), Some(more)) = (out.as_object_mut(), extra.as_object()) {
            map.extend(more.clone());
        }
        out
    };
    if facts.set_up && facts.answers && facts.key_ok && !facts.older() {
        let words = format!(
            "The {title} already runs the version StagePilot carries ({}).",
            facts.bundled
        );
        return Updated {
            json: json_for(
                "already_current",
                json!({"version": facts.running, "message": words, "tell_the_user": words}),
            ),
        };
    }
    if let Err(why) = can_update(&facts, quiet.as_deref(), updating, signed) {
        return Updated {
            json: json_for(
                "not_updated",
                json!({"reason": say(&why), "message": say(&why), "tell_the_user": say(&why)}),
            ),
        };
    }
    let from = facts.running.clone();
    let outcome = rt.helper_updater.update_now(kind).await;
    refresh_status(rt, kind).await;
    let json = match outcome {
        Outcome::Updated(to) => {
            let words = format!(
                "The {title} was updated from {} to {to}.",
                from.as_deref().unwrap_or("an old version")
            );
            json_for(
                "updated",
                json!({"from": from, "to": to, "message": words, "tell_the_user": words}),
            )
        }
        Outcome::Current => {
            let words = format!(
                "The {title} already runs the version StagePilot carries ({}).",
                facts.bundled
            );
            json_for(
                "already_current",
                json!({"version": facts.running, "message": words, "tell_the_user": words}),
            )
        }
        other => {
            let why = not_updated_words(kind, &other);
            json_for(
                "not_updated",
                json!({"reason": say(&why), "message": say(&why), "tell_the_user": say(&why)}),
            )
        }
    };
    Updated { json }
}

fn not_updated_words(kind: HelperKind, outcome: &Outcome) -> String {
    let title = kind.title();
    match outcome {
        Outcome::Off => "Automatic updates are off and this edition does not send code.".to_string(),
        Outcome::Unreachable => silent(kind),
        Outcome::Current => format!("The {title} is current."),
        Outcome::NotCapable => format!(
            "The setup command is needed: the {title} does not update itself yet. Run it on the {}.",
            kind.computer()
        ),
        Outcome::Unsigned => format!(
            "The copy of the {title} that this StagePilot carries is not signed by the StagePilot project, so it is never sent."
        ),
        Outcome::NotQuiet(what) => busy_words(what),
        Outcome::Refused(why) => format!("Its address is not on the local network. {why}"),
        Outcome::Waiting => "A failed attempt is being waited out.".to_string(),
        Outcome::GaveUp => format!(
            "The {title} could not update itself. Run the setup command on the {}.",
            kind.computer()
        ),
        Outcome::Updated(_) => String::new(),
        Outcome::Failed(why) => format!("The update of the {title} did not work: {why}"),
        Outcome::AlreadyRunning => format!("An update of the {title} is being sent right now."),
    }
}

// ---- the dashboard routes ------------------------------------------------------------------------------------------------

fn route_failure(why: &str) -> Json {
    http_error(409, why)
}

async fn restart_route(rt: Rt, kind: HelperKind) -> Json {
    match restart_now(&rt, kind).await {
        Ok(done) => ok(done.json),
        Err(why) => route_failure(&why),
    }
}

async fn update_route(rt: Rt, kind: HelperKind) -> Json {
    ok(update_now(&rt, kind).await.json)
}

async fn restart_library(State(rt): State<Rt>) -> Json {
    restart_route(rt, HelperKind::LibraryLink).await
}
async fn update_library(State(rt): State<Rt>) -> Json {
    update_route(rt, HelperKind::LibraryLink).await
}
async fn restart_propresenter(State(rt): State<Rt>) -> Json {
    restart_route(rt, HelperKind::ProPresenterLink).await
}
async fn update_propresenter(State(rt): State<Rt>) -> Json {
    update_route(rt, HelperKind::ProPresenterLink).await
}
async fn restart_lightkey(State(rt): State<Rt>) -> Json {
    restart_route(rt, HelperKind::Lightkey).await
}
async fn update_lightkey(State(rt): State<Rt>) -> Json {
    update_route(rt, HelperKind::Lightkey).await
}

/// The six dashboard routes. Same guards as `helper-install` (the origin rule, the PIN, a Viewer is refused: they sit in front of the whole
/// router), no body is read, and nothing a person types decides what is sent.
pub fn api_routes() -> Router<Rt> {
    Router::new()
        .route(
            "/api/v1/playback-library/helper/restart",
            post(restart_library),
        )
        .route(
            "/api/v1/playback-library/helper/update",
            post(update_library),
        )
        .route(
            "/api/v1/propresenter-link/helper/restart",
            post(restart_propresenter),
        )
        .route(
            "/api/v1/propresenter-link/helper/update",
            post(update_propresenter),
        )
        .route(
            "/api/v1/lights/lightkey/helper/restart",
            post(restart_lightkey),
        )
        .route(
            "/api/v1/lights/lightkey/helper/update",
            post(update_lightkey),
        )
}

/// Why the plan names for a restart, without numbers that change from one look to the next.
pub(crate) fn why_restart(facts: &Facts, problem: Option<&str>) -> String {
    if let Some(problem) = problem {
        return problem.trim_end_matches('.').to_string();
    }
    if facts.pressure().is_some_and(|p| p >= HIGH_PERCENT) {
        return "its open files are high".into();
    }
    "nothing is wrong that StagePilot can see; it was asked to".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(kind: HelperKind) -> Facts {
        Facts {
            kind,
            set_up: true,
            answers: true,
            key_ok: true,
            running: Some("0.6.1".into()),
            bundled: "0.6.2".into(),
            updater: true,
            restart: true,
            resources: None,
            last_update_error: None,
            address: Ok(()),
            recording: false,
        }
    }

    #[test]
    fn a_restart_is_accepted_only_when_every_guard_holds_and_each_refusal_says_why() {
        let f = facts(HelperKind::LibraryLink);
        assert_eq!(can_restart(&f, None, false), Ok(()));
        let no = |f: &Facts, quiet: Option<&str>, updating: bool| {
            can_restart(f, quiet, updating).unwrap_err()
        };
        assert!(no(
            &Facts {
                set_up: false,
                ..f.clone()
            },
            None,
            false
        )
        .contains("not set up"));
        // An address that is not on the local network is said before anything else about it: it is never asked.
        let far = Facts {
            address: Err("The computer is not on this local network."),
            answers: false,
            ..f.clone()
        };
        assert!(no(&far, None, false).contains("not on the local network"));
        assert!(no(
            &Facts {
                answers: false,
                ..f.clone()
            },
            None,
            false
        )
        .contains("does not answer"));
        assert!(no(
            &Facts {
                key_ok: false,
                ..f.clone()
            },
            None,
            false
        )
        .contains("not to this StagePilot's key"));
        assert!(no(
            &Facts {
                restart: false,
                ..f.clone()
            },
            None,
            false
        )
        .contains("too old to restart: update it first"));
        let stuck = Facts {
            restart: false,
            updater: false,
            ..f.clone()
        };
        assert!(no(&stuck, None, false).contains("setup command is needed"));
        assert!(no(&f, None, true).contains("being updated"));
        assert_eq!(
            no(&f, Some("a song is playing"), false),
            "Not now: a song is playing. Wait until it has finished, then ask again."
        );
    }

    #[test]
    fn an_update_is_accepted_only_for_an_older_helper_that_updates_itself_and_a_signed_copy() {
        let f = facts(HelperKind::Lightkey);
        assert_eq!(can_update(&f, None, false, true), Ok(()));
        let no = |f: &Facts, signed: bool| can_update(f, None, false, signed).unwrap_err();
        assert!(no(
            &Facts {
                running: Some("0.6.2".into()),
                ..f.clone()
            },
            true
        )
        .contains("already runs"));
        assert!(no(
            &Facts {
                updater: false,
                ..f.clone()
            },
            true
        )
        .contains("setup command is needed"));
        assert!(no(&f, false).contains("not signed by the StagePilot project"));
        assert!(no(
            &Facts {
                address: Err("The computer is not on this local network."),
                ..f.clone()
            },
            true
        )
        .contains("not on the local network"));
        assert!(
            can_update(&f, Some("a take is being recorded"), false, true)
                .unwrap_err()
                .starts_with("Not now: a take is being recorded.")
        );
        assert!(can_update(&f, None, true, true)
            .unwrap_err()
            .contains("being sent right now"));
    }

    #[test]
    fn the_names_an_ai_may_use_are_exactly_the_three_helpers_and_pressure_is_a_share_of_the_limit()
    {
        for name in ["library_link", "propresenter_link", "lightkey_helper"] {
            assert_eq!(HelperKind::parse(name).unwrap().link_name(), name);
        }
        for name in ["", "Library Link", "library", "midi", "../library_link"] {
            assert!(HelperKind::parse(name).is_none(), "{name}");
        }
        let mut f = facts(HelperKind::LibraryLink);
        f.resources =
            parse_resources(&json!({"resources": {"open_files": 220, "file_limit": 256}}));
        assert_eq!(f.pressure(), Some(85));
        assert!(why_restart(&f, None).contains("open files are high"));
        assert_eq!(
            why_restart(&f, Some("It is almost out of open files. Restart it.")),
            "It is almost out of open files. Restart it"
        );
    }
}
