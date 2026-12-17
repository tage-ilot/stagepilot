//! The setup steps an approved proposal can run. Each one calls the same code the dashboard
//! route calls (`change_selection`, `run_action`, `apply_settings`, `choose_setlist_for`): there is
//! no HTTP loopback and no second copy of the logic. A step can only be reached through a proposal.

use crate::{
    agent_connections,
    agent_habits::Source,
    agent_lengths, agent_lights, agent_order, agent_pco_order,
    agent_tools::{library_configured, pp_configured, NO_LIBRARY, NO_PCO, NO_PP},
    agent_versevision, agent_versevision_media,
    app::{apply_settings, run_action},
    pco_routes::{change_selection, picker_plugin},
    playback_library::{choose_setlist_for, effective_settings},
    propresenter_add_songs,
    validation::Json,
    Runtime,
};
use chrono::NaiveDate;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use stagepilot_agent::{
    engine::{BoxFuture, Job, JobPoll, Planned, SetupSteps, StepError, StepOutcome},
    proposals::{Preview, RunStep},
};
use stagepilot_core::{
    config::ServiceSource, events::ActionName, service_pin::PICKER_PAST_DAYS, state::TimerStatus,
};
use stagepilot_playback::library::{LibrarySetlist, LibraryState};
use std::sync::Arc;

pub const SELECT_PLAN: &str = "select_planning_center_plan";
pub const RELOAD_PLAN: &str = "reload_service_plan";
pub const AUTO_PRESENTER: &str = "set_auto_presenter";
pub const CHOOSE_SETLIST: &str = "choose_playback_setlist";
pub const ADD_SONGS: &str = "add_songs_to_propresenter_playlist";
pub const UPDATE_LENGTHS: &str = "update_planning_center_song_lengths";
pub const IMPORT_VERSES: &str = agent_versevision::IMPORT_VERSES;
pub const IMPORT_POINTS: &str = agent_versevision::IMPORT_POINTS;
pub const IMPORT_MEDIA: &str = agent_versevision_media::IMPORT_MEDIA;
pub const TOOLS: &[&str] = &[
    SELECT_PLAN,
    RELOAD_PLAN,
    AUTO_PRESENTER,
    CHOOSE_SETLIST,
    ADD_SONGS,
    UPDATE_LENGTHS,
    IMPORT_VERSES,
    IMPORT_POINTS,
    IMPORT_MEDIA,
    agent_lights::UPDATE_CUE_MAP,
    agent_lights::UPDATE_PADS,
    agent_lights::UPDATE_SETTINGS,
    agent_lights::RESTORE_CUE_MAP,
    agent_lights::RESTORE_PADS,
    agent_lights::RESTORE_SETTINGS,
    agent_order::SET_PAIR,
    agent_order::CLEAR_PAIR,
    agent_order::SET_SKIPS,
    agent_order::SCAN,
    agent_order::RESTORE,
    agent_pco_order::REORDER,
    agent_pco_order::ADD,
    agent_pco_order::RESTORE,
    agent_connections::UPDATE,
    agent_connections::RESTORE,
];

/// Warnings a step's check always carries and that are no news (the second only when the screen
/// steps are needed). A routine may run without asking with these and no others.
#[allow(dead_code)] // kept for the guarded auto-run of AG-5b, which nothing calls since AG-9
pub(crate) const STANDING: &[(&str, &str)] = &[
    (ADD_SONGS, propresenter_add_songs::NO_AGENT_UNDO),
    (ADD_SONGS, propresenter_add_songs::SCREEN_STEPS_NOTE),
];

const TIMER_RUNNING: &str = "Stop the timer first; setup changes are not made while it is running.";
const NO_PLAN: &str = "No service plan is loaded.";

pub(crate) struct RuntimeSteps(pub Arc<Runtime>);

fn err<T>(text: &str) -> Result<T, StepError> {
    Err(StepError(text.to_string()))
}

pub(crate) fn id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn strict<T: serde::de::DeserializeOwned>(args: Map<String, Value>) -> Result<T, StepError> {
    serde_json::from_value(Value::Object(args))
        .map_err(|_| StepError("Those arguments are not accepted by this step.".into()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectArgs {
    plan_id: Option<String>,
    date: Option<String>,
    service_type_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AutoArgs {
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetlistArgs {
    setlist_id: Option<i64>,
}

/// What a dashboard-shaped answer says in words.
fn words(answer: &Json) -> String {
    match &answer.1["detail"] {
        Value::String(text) => text.clone(),
        Value::Array(_) => "StagePilot did not accept that change.".to_string(),
        _ => answer.1["message"]
            .as_str()
            .unwrap_or("StagePilot could not make that change.")
            .to_string(),
    }
}

fn outcome(answer: &Json, extra: Value) -> Result<StepOutcome, StepError> {
    if !answer.0.is_success() {
        return Err(StepError(words(answer)));
    }
    let mut result = json!({"message": answer.1["message"].as_str().unwrap_or("Done.")});
    if let (Value::Object(into), Value::Object(from)) = (&mut result, extra) {
        into.extend(from);
    }
    Ok(StepOutcome::Done(result))
}

fn follows_plan_change(earlier: &[Planned]) -> bool {
    earlier.iter().any(|s| s.tool == SELECT_PLAN)
}

impl RuntimeSteps {
    fn timer_idle(&self) -> bool {
        self.0
            .store
            .with_state(|s| s.timer.status != TimerStatus::Running)
    }

    fn loaded_plan(&self) -> Option<(String, String, String)> {
        self.0.store.with_state(|s| {
            s.plan
                .as_ref()
                .map(|p| (p.id.clone(), p.title.clone(), p.date.to_string()))
        })
    }

    async fn select_preview(
        &self,
        args: &Map<String, Value>,
    ) -> Result<(Preview, String), StepError> {
        let rt = &self.0;
        let want: SelectArgs = strict(args.clone())?;
        let Some(plugin) = picker_plugin(rt) else {
            return err(NO_PCO);
        };
        let Some(picker) = plugin.plan_picker() else {
            return err(NO_PCO);
        };
        if !self.timer_idle() {
            return err(TIMER_RUNNING);
        }
        let list = picker.upcoming_plans().await.map_err(StepError)?;
        let today = picker.today();
        let same_type = |p: &stagepilot_core::service_pin::UpcomingPlan| {
            want.service_type_id
                .as_deref()
                .is_none_or(|t| p.service_type_id == t)
        };
        let plan = if let Some(id) = &want.plan_id {
            list.plans.iter().find(|p| &p.id == id && same_type(p))
        } else {
            let date: NaiveDate = want
                .date
                .as_deref()
                .and_then(|d| d.parse().ok())
                .ok_or_else(|| StepError("Give plan_id, or a date as YYYY-MM-DD.".into()))?;
            let mut on_date = list.plans.iter().filter(|p| p.date == date && same_type(p));
            let first = on_date.next();
            if on_date.next().is_some() {
                return err(
                    "More than one service is on that date; give plan_id or service_type_id.",
                );
            }
            first
        };
        let Some(plan) = plan else {
            return err("That service is not in the list of upcoming services.");
        };
        if plan.date < today - chrono::Duration::days(PICKER_PAST_DAYS) {
            return err("That service date has passed.");
        }
        let loaded = self.loaded_plan();
        let mut warnings = Vec::new();
        if loaded.as_ref().is_some_and(|(id, _, _)| *id == plan.id) {
            warnings.push("This service is already loaded; nothing will change.".to_string());
        }
        if plan.date < today {
            warnings.push("That service date is in the past.".to_string());
        }
        Ok((
            Preview {
                summary: format!("Switch the service to \"{}\" ({}).", plan.title, plan.date),
                changes: vec![
                    format!("Service type: {}", plan.service_type_name),
                    match loaded {
                        Some((_, title, date)) => format!("Loaded now: \"{title}\" ({date})"),
                        None => "Nothing is loaded now.".to_string(),
                    },
                ],
                warnings,
                writes_external: false,
                content_digest: None,
            },
            plan.id.clone(),
        ))
    }

    async fn reload_preview(&self, earlier: &[Planned]) -> Result<Preview, StepError> {
        let rt = &self.0;
        let source = rt.live_service_source();
        if source == ServiceSource::PlanningCenter && !rt.pco.effective().is_configured() {
            return err(NO_PCO);
        }
        if !self.timer_idle() {
            return err(TIMER_RUNNING);
        }
        let from = match source {
            ServiceSource::Demo => "the demo services",
            ServiceSource::PlanningCenter => "Planning Center",
        };
        if follows_plan_change(earlier) {
            return Ok(Preview {
                summary: format!("Reload the service plan from {from} after the switch."),
                changes: vec![],
                warnings: vec![],
                writes_external: false,
                content_digest: None,
            });
        }
        let Some((_, title, date)) = self.loaded_plan() else {
            return err(NO_PLAN);
        };
        Ok(Preview {
            summary: format!("Reload the service plan from {from}."),
            changes: vec![format!("Loaded now: \"{title}\" ({date})")],
            warnings: vec![],
            writes_external: false,
            content_digest: None,
        })
    }

    fn auto_preview(&self, enabled: bool) -> Result<Preview, StepError> {
        let rt = &self.0;
        if !pp_configured(rt) {
            return err(NO_PP);
        }
        let now = rt
            .settings_service
            .with_persistent(|p| p.propresenter.presenter_follow.enabled);
        let name = |on: bool| if on { "on" } else { "off" };
        Ok(Preview {
            summary: format!("Turn Auto-Presenter {}.", name(enabled)),
            changes: vec![format!("Auto-Presenter is {} now.", name(now))],
            warnings: if now == enabled {
                vec![format!(
                    "Auto-Presenter is already {}; nothing will change.",
                    name(enabled)
                )]
            } else {
                vec![]
            },
            writes_external: false,
            content_digest: None,
        })
    }

    /// The setlists Playback offers for the loaded plan, when it can be read right now.
    async fn setlist_candidates(
        &self,
    ) -> Result<(String, Vec<LibrarySetlist>, bool, Option<LibrarySetlist>), StepError> {
        let rt = &self.0;
        let settings = effective_settings(rt);
        if !library_configured(&settings) {
            return err(NO_LIBRARY);
        }
        let Some(plan) = rt.store.with_state(|s| s.plan.clone()) else {
            return err(NO_PLAN);
        };
        let answer = rt
            .playback_library
            .plan(&settings, Some(&plan), false)
            .await;
        if answer.state != LibraryState::Ready {
            return Err(StepError(
                answer
                    .message
                    .unwrap_or_else(|| "Playback's library is not ready.".to_string()),
            ));
        }
        let mut found: Vec<LibrarySetlist> = Vec::new();
        for setlist in answer
            .setlist
            .iter()
            .chain(answer.newest.iter())
            .chain(answer.setlists.iter())
        {
            if !found.iter().any(|f| f.id == setlist.id) {
                found.push(setlist.clone());
            }
        }
        Ok((plan.title, found, answer.chosen, answer.setlist))
    }

    async fn setlist_preview(
        &self,
        id: Option<i64>,
        earlier: &[Planned],
    ) -> Result<Preview, StepError> {
        if !library_configured(&effective_settings(&self.0)) {
            return err(NO_LIBRARY);
        }
        if follows_plan_change(earlier) {
            // The plan is about to change in this same proposal, so Playback cannot be asked about it
            // yet. The step checks again, strictly, when it runs.
            return Ok(Preview {
                summary: match id {
                    Some(id) => {
                        format!("Use Playback setlist number {id} for the plan chosen above.")
                    }
                    None => "Go back to the Playback setlist on the date of the plan chosen above."
                        .into(),
                },
                changes: vec![],
                warnings: vec!["It is checked again once that plan is loaded.".into()],
                writes_external: false,
                content_digest: None,
            });
        }
        let (plan_title, found, chosen, current) = self.setlist_candidates().await?;
        let current_line = match &current {
            Some(s) => format!(
                "Matched now: \"{}\"{}",
                s.title,
                if chosen { " (chosen by a person)" } else { "" }
            ),
            None => "No Playback setlist is matched now.".to_string(),
        };
        let Some(id) = id else {
            return Ok(Preview {
                summary: format!(
                    "Go back to the Playback setlist on the date of \"{plan_title}\"."
                ),
                changes: vec![current_line],
                warnings: if chosen {
                    vec![]
                } else {
                    vec!["No setlist was chosen by hand; nothing will change.".into()]
                },
                writes_external: false,
                content_digest: None,
            });
        };
        let Some(setlist) = found.iter().find(|s| s.id == Some(id)) else {
            return Err(StepError(format!(
                "Playback has no setlist number {id} for this plan."
            )));
        };
        Ok(Preview {
            summary: format!(
                "Use Playback setlist \"{}\" ({} songs) for \"{plan_title}\".",
                setlist.title, setlist.songs
            ),
            changes: vec![
                current_line,
                format!(
                    "Setlist date: {}",
                    setlist.date.as_deref().unwrap_or("unknown")
                ),
            ],
            warnings: if current.as_ref().is_some_and(|c| c.id == Some(id)) {
                vec!["That setlist is already matched.".into()]
            } else {
                vec![]
            },
            writes_external: false,
            content_digest: None,
        })
    }
}

/// The add step's arguments with `use_song_order` replaced by the song numbers it means, right now.
async fn with_song_order(
    rt: &Arc<Runtime>,
    args: &Map<String, Value>,
) -> Result<Map<String, Value>, StepError> {
    let ids = agent_order::song_order_ids(rt).await?;
    let mut ready = args.clone();
    ready.remove("use_song_order");
    ready.insert("setlist_song_ids".into(), json!(ids));
    Ok(ready)
}

impl SetupSteps for RuntimeSteps {
    fn tools(&self) -> &'static [&'static str] {
        TOOLS
    }

    fn prepare(
        &self,
        tool: &str,
        args: Map<String, Value>,
    ) -> Result<Map<String, Value>, StepError> {
        let value = match tool {
            SELECT_PLAN => {
                let a: SelectArgs = strict(args)?;
                if a.plan_id.is_some() == a.date.is_some() {
                    return err("Give exactly one of plan_id or date.");
                }
                if a.plan_id.as_deref().is_some_and(|id| !id_ok(id))
                    || a.service_type_id.as_deref().is_some_and(|id| !id_ok(id))
                {
                    return err("An id may use only letters, digits, '_' and '-' (at most 128).");
                }
                let date = a
                    .date
                    .as_deref()
                    .map(|d| {
                        NaiveDate::parse_from_str(d, "%Y-%m-%d")
                            .map(|d| d.to_string())
                            .map_err(|_| StepError("A date must look like 2026-12-20.".into()))
                    })
                    .transpose()?;
                let mut out = Map::new();
                if let Some(v) = a.plan_id {
                    out.insert("plan_id".into(), json!(v));
                }
                if let Some(v) = date {
                    out.insert("date".into(), json!(v));
                }
                if let Some(v) = a.service_type_id {
                    out.insert("service_type_id".into(), json!(v));
                }
                return Ok(out);
            }
            RELOAD_PLAN => {
                let NoArgs {} = strict(args)?;
                json!({})
            }
            AUTO_PRESENTER => {
                let a: AutoArgs = strict(args)?;
                json!({"enabled": a.enabled})
            }
            CHOOSE_SETLIST => {
                if !args.contains_key("setlist_id") {
                    return err("Give setlist_id: a Playback setlist number, or null for the one on the plan's date.");
                }
                let a: SetlistArgs = strict(args)?;
                if a.setlist_id.is_some_and(|id| id < 0) {
                    return err("setlist_id must be a whole number.");
                }
                json!({"setlist_id": a.setlist_id})
            }
            ADD_SONGS => {
                if args.contains_key("use_song_order") {
                    // "Use the song order": the songs are the plan's songs as the Song order section pairs them, in
                    // plan order, worked out when the step is checked and again when it runs.
                    if args.get("use_song_order") != Some(&json!(true))
                        || ["setlist_song_ids", "content_ids", "titles"]
                            .iter()
                            .any(|k| args.contains_key(*k))
                    {
                        return err("use_song_order is true and is sent instead of setlist_song_ids, content_ids or titles.");
                    }
                    let mut probe = args.clone();
                    probe.remove("use_song_order");
                    probe.insert("setlist_song_ids".into(), json!([1]));
                    propresenter_add_songs::validate_agent_add(&probe)?;
                    return Ok(args);
                }
                propresenter_add_songs::validate_agent_add(&args)?;
                return Ok(args);
            }
            UPDATE_LENGTHS => {
                return Ok(agent_lengths::category(&args)?.map_or_else(Map::new, |id| {
                    Map::from_iter([("category_id".into(), json!(id))])
                }));
            }
            IMPORT_VERSES | IMPORT_POINTS => return agent_versevision::prepare(tool, args),
            IMPORT_MEDIA => return agent_versevision_media::prepare(args),
            t if agent_lights::STEPS.contains(&t) => return agent_lights::prepare(t, args),
            t if agent_order::STEPS.contains(&t) => return agent_order::prepare(t, args),
            t if agent_pco_order::STEPS.contains(&t) => return agent_pco_order::prepare(t, args),
            t if agent_connections::STEPS.contains(&t) => {
                return agent_connections::prepare(t, args)
            }
            _ => return err("That is not a setup step."),
        };
        Ok(value.as_object().cloned().unwrap_or_default())
    }

    fn context<'a>(
        &'a self,
        planned: &'a [Planned],
    ) -> BoxFuture<'a, Option<stagepilot_agent::journal::Context>> {
        Box::pin(crate::agent_habits::proposal_context(self, planned))
    }

    fn dry_run<'a>(
        &'a self,
        tool: &'a str,
        args: &'a Map<String, Value>,
        earlier: &'a [Planned],
    ) -> BoxFuture<'a, Result<Preview, StepError>> {
        Box::pin(async move {
            match tool {
                SELECT_PLAN => Ok(self.select_preview(args).await?.0),
                RELOAD_PLAN => self.reload_preview(earlier).await,
                AUTO_PRESENTER => {
                    let a: AutoArgs = strict(args.clone())?;
                    self.auto_preview(a.enabled)
                }
                CHOOSE_SETLIST => {
                    let a: SetlistArgs = strict(args.clone())?;
                    if earlier.iter().any(|p| p.tool == CHOOSE_SETLIST) {
                        return err("One request chooses the Playback setlist once. Put the second choice in a new request.");
                    }
                    self.setlist_preview(a.setlist_id, earlier).await
                }
                ADD_SONGS => {
                    if args.contains_key("use_song_order") {
                        if agent_order::follows_order_change(earlier) {
                            return Ok(Preview {
                                summary: "Add the plan's songs to the ProPresenter playlist in the song order set above.".into(),
                                changes: vec![],
                                warnings: vec![agent_order::PLACEHOLDER.into(), propresenter_add_songs::NO_AGENT_UNDO.into()],
                                writes_external: true,
                                content_digest: None,
                            });
                        }
                        let ready = with_song_order(&self.0, args).await?;
                        return propresenter_add_songs::agent_add_preview(&self.0, &ready).await;
                    }
                    propresenter_add_songs::agent_add_preview(&self.0, args).await
                }
                UPDATE_LENGTHS => agent_lengths::preview(&self.0, args, earlier).await,
                IMPORT_VERSES | IMPORT_POINTS => {
                    agent_versevision::preview(&self.0, tool, args).await
                }
                IMPORT_MEDIA => agent_versevision_media::preview(&self.0, args).await,
                t if agent_lights::STEPS.contains(&t) => {
                    agent_lights::dry_run(&self.0, t, args, earlier).await
                }
                t if agent_order::STEPS.contains(&t) => {
                    agent_order::dry_run(&self.0, t, args, earlier).await
                }
                t if agent_pco_order::STEPS.contains(&t) => {
                    agent_pco_order::dry_run(&self.0, t, args, earlier).await
                }
                t if agent_connections::STEPS.contains(&t) => {
                    agent_connections::dry_run(&self.0, t, args, earlier).await
                }
                _ => err("That is not a setup step."),
            }
        })
    }

    fn execute<'a>(
        &'a self,
        tool: &'a str,
        args: &'a Map<String, Value>,
        preview: &'a Preview,
        run: &'a str,
    ) -> BoxFuture<'a, Result<StepOutcome, StepError>> {
        Box::pin(async move {
            let rt = &self.0;
            match tool {
                SELECT_PLAN => {
                    // Resolve again so a date means the plan the person was shown.
                    let (_, plan_id) = self.select_preview(args).await?;
                    let _serialised = rt.pco.lock.lock().await;
                    let answer = change_selection(rt, Some(plan_id), Source::AgentProposal).await;
                    let loaded = self.loaded_plan();
                    outcome(
                        &answer,
                        json!({"plan": loaded.map(|(id, title, date)| json!({"id": id, "title": title, "date": date}))}),
                    )
                }
                RELOAD_PLAN => {
                    if !self.timer_idle() {
                        return err(TIMER_RUNNING);
                    }
                    let answer = run_action(rt, ActionName::ReloadPlan).await;
                    if answer.1["accepted"] == false {
                        return Err(StepError(words(&answer)));
                    }
                    outcome(&answer, json!({}))
                }
                AUTO_PRESENTER => {
                    let a: AutoArgs = strict(args.clone())?;
                    let _serialised = rt.reconcile.lock().await;
                    let mut requested = rt.settings_service.snapshot();
                    requested.propresenter.presenter_follow.enabled = a.enabled;
                    let answer =
                        apply_settings(rt, requested, true, true, Source::AgentProposal).await;
                    if !answer.0.is_success() {
                        return Err(StepError(words(&answer)));
                    }
                    Ok(StepOutcome::Done(json!({
                        "message": format!("Auto-Presenter is now {}.", if a.enabled { "on" } else { "off" }),
                        "enabled": a.enabled,
                    })))
                }
                CHOOSE_SETLIST => {
                    let a: SetlistArgs = strict(args.clone())?;
                    if let Some(id) = a.setlist_id {
                        // The dashboard route trusts its own chooser; an AI's number is checked here.
                        let (_, found, _, _) = self.setlist_candidates().await?;
                        if !found.iter().any(|s| s.id == Some(id)) {
                            return Err(StepError(format!(
                                "Playback has no setlist number {id} for this plan."
                            )));
                        }
                    }
                    // The copy of the old choice comes first: if it cannot be kept, nothing is changed.
                    let snapshot = agent_order::keep_setlist(rt, run, a.setlist_id)?;
                    let answer = choose_setlist_for(rt, a.setlist_id, Source::AgentProposal).await;
                    if !answer.0.is_success() {
                        return Err(StepError(words(&answer)));
                    }
                    Ok(StepOutcome::Done(json!({
                        "message": match a.setlist_id {
                            Some(id) => format!("Playback setlist number {id} is chosen."),
                            None => "Back to the Playback setlist on the plan's date.".to_string(),
                        },
                        "setlist_id": a.setlist_id,
                        "snapshot": snapshot,
                    })))
                }
                ADD_SONGS => {
                    if args.contains_key("use_song_order") {
                        let ready = with_song_order(rt, args).await?;
                        // A step checked ahead of an earlier step is checked strictly now: its own fresh preview is the
                        // one it runs against.
                        let fresh;
                        let approved = if agent_order::is_placeholder(preview) {
                            fresh = propresenter_add_songs::agent_add_preview(rt, &ready).await?;
                            &fresh
                        } else {
                            preview
                        };
                        return propresenter_add_songs::agent_add_start(rt, &ready, approved, run)
                            .await;
                    }
                    propresenter_add_songs::agent_add_start(rt, args, preview, run).await
                }
                UPDATE_LENGTHS => agent_lengths::execute(rt, args, preview).await,
                IMPORT_VERSES | IMPORT_POINTS => {
                    agent_versevision::start(rt, tool, args, preview, run).await
                }
                IMPORT_MEDIA => agent_versevision_media::start(rt, args, preview, run).await,
                t if agent_lights::STEPS.contains(&t) => {
                    agent_lights::execute(rt, t, args, preview, run).await
                }
                t if agent_order::STEPS.contains(&t) => {
                    agent_order::execute(rt, t, args, preview, run).await
                }
                t if agent_pco_order::STEPS.contains(&t) => {
                    agent_pco_order::execute(rt, t, args, preview, run).await
                }
                t if agent_connections::STEPS.contains(&t) => {
                    agent_connections::execute(rt, t, args, preview, run).await
                }
                _ => err("That is not a setup step."),
            }
        })
    }

    fn job_timing(&self, tool: &str) -> (std::time::Duration, std::time::Duration) {
        if tool == IMPORT_MEDIA {
            // Copying big files and converting a movie can take a long time.
            (
                std::time::Duration::from_secs(1),
                std::time::Duration::from_secs(45 * 60),
            )
        } else if tool == IMPORT_VERSES || tool == IMPORT_POINTS {
            (
                std::time::Duration::from_secs(1),
                std::time::Duration::from_secs(10 * 60),
            )
        } else {
            (
                std::time::Duration::from_secs(2),
                std::time::Duration::from_secs(20 * 60),
            )
        }
    }

    fn web_apps_allowed(&self) -> bool {
        self.0
            .remote_wiring()
            .access
            .is_some_and(|access| access.web_ai_on())
    }

    fn changed(&self, tool: &str) -> &'static str {
        match tool {
            ADD_SONGS => propresenter_add_songs::AGENT_PLAN_CHANGED,
            UPDATE_LENGTHS => agent_lengths::CHANGED,
            IMPORT_VERSES | IMPORT_POINTS | IMPORT_MEDIA => agent_versevision::CHANGED,
            t if agent_lights::STEPS.contains(&t) => agent_lights::CHANGED,
            t if agent_order::STEPS.contains(&t) => agent_order::CHANGED,
            t if agent_pco_order::STEPS.contains(&t) => agent_pco_order::CHANGED,
            t if agent_connections::STEPS.contains(&t) => agent_connections::CHANGED,
            _ => stagepilot_agent::proposals::STALE_MESSAGE,
        }
    }

    fn poll<'a>(&'a self, tool: &'a str, job: &'a Job) -> BoxFuture<'a, JobPoll> {
        Box::pin(async move {
            if tool == ADD_SONGS {
                propresenter_add_songs::agent_add_poll(&self.0, &job.id)
            } else if tool == IMPORT_VERSES || tool == IMPORT_POINTS || tool == IMPORT_MEDIA {
                agent_versevision::poll(&self.0, &job.id)
            } else {
                JobPoll::Failed(json!({"message": "This step has no background job."}))
            }
        })
    }

    fn ended<'a>(&'a self, steps: &'a [RunStep]) -> BoxFuture<'a, ()> {
        Box::pin(agent_versevision_media::ended(&self.0, steps))
    }
}
