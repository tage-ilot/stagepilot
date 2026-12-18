//! Reorder a Planning Center plan to match Playback's setlist: the server side of the shared core in
//! `stagepilot_pco::order`. A person reaches it through `/api/v1/playback-api/planning-center-order/{preview,confirm,
//! restore}` (same guards as `/planning-center-lengths`: the origin rule, the PIN, a Viewer is refused); an AI reaches
//! it through the setup steps in `agent_pco_order`, which call the very same functions here.
//!
//! This file also holds the one "right plan" check. A plan is only changed when the caller names it by id AND by date
//! (and by service type or title when that day has more than one plan), it is the loaded plan or one the dashboard's
//! own list shows, and the date, service type and title it has are the ones named. Nothing here deletes anything.

use crate::{
    agent_tools::NO_PCO,
    pco_routes::picker_plugin,
    playback_library::effective_settings,
    propresenter_add_songs::{AgentGate, PLAYING_WORDS},
    runtime::Runtime,
    validation::{http_error, ok, Json},
};
use axum::{body::Bytes, extract::State, routing::post, Router};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use stagepilot_core::{
    config::ServiceSource,
    state::{ConnectionStatus, ServicePlan, Song, TimerStatus},
};
use stagepilot_pco::order::{
    self, plan_reorder, playback_order, MemoryRecords, OrderError, OrderItem, OrderRecord,
    OrderRecords, OrderService, Outcome, ReorderDone, ReorderPlan, Target, WriteAllowed,
};
use stagepilot_playback::library::{LibraryState, PlanMatch};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

type Rt = Arc<Runtime>;

pub(crate) const TIMER_RUNNING: &str =
    "Stop the timer first; the plan is not changed while it is running.";
pub(crate) const BUSY: &str = "Wait for the scan or Planning Center changes to finish.";
pub(crate) const DEMO: &str =
    "Demo Services cannot be changed. Connect Planning Center to reorder a real plan.";
const MAX_IDS: usize = 300;
const BASE: &str = "/api/v1/playback-api/planning-center-order";

// ---- the records file -------------------------------------------------------------------------------------------

/// `planning-center-order-undo.json` beside the settings file (`STAGEPILOT_PCO_ORDER_UNDO_PATH` moves it): the write-ahead
/// records of the reorders, written like `playback-pairs.json` (a temporary file, fsync, rename). Ids, a plan label and
/// times only; nothing secret.
pub fn default_records_path(environ: &BTreeMap<String, String>) -> PathBuf {
    if let Some(value) = environ
        .get("STAGEPILOT_PCO_ORDER_UNDO_PATH")
        .filter(|v| !v.is_empty())
    {
        return PathBuf::from(value);
    }
    stagepilot_core::settings::default_settings_path(environ)
        .with_file_name("planning-center-order-undo.json")
}

#[derive(Serialize, Deserialize)]
struct FileBody {
    schema_version: u8,
    records: Vec<OrderRecord>,
}

pub struct FileRecords {
    path: PathBuf,
}

impl FileRecords {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }
}

impl OrderRecords for FileRecords {
    fn load(&self) -> Vec<OrderRecord> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => match serde_json::from_str::<FileBody>(&text) {
                Ok(body) => body.records,
                Err(_) => {
                    tracing::warn!("planning_center_order_records_damaged");
                    Vec::new()
                }
            },
            Err(_) => Vec::new(),
        }
    }

    fn save(&self, records: &[OrderRecord]) -> Result<(), String> {
        let body = FileBody {
            schema_version: 1,
            records: records.to_vec(),
        };
        let text = serde_json::to_string_pretty(&body).map_err(|e| e.to_string())?;
        let path: &Path = &self.path;
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let temporary = parent.join(format!(".{name}.{}.tmp", uuid::Uuid::new_v4().simple()));
        let write = || -> std::io::Result<()> {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temporary, path)
        };
        write().map_err(|e| {
            let _ = std::fs::remove_file(&temporary);
            e.to_string()
        })
    }
}

/// The reorder and add writer, wired to the live Planning Center settings and to Playback. Records are kept in a file
/// beside the settings unless the runtime holds everything in memory (tests, demo).
pub fn order_service(
    store: &stagepilot_core::store::StateStore,
    pco: &Arc<stagepilot_pco::runtime::PcoRuntime>,
    playback: &Arc<stagepilot_playback::plugin::PlaybackPlugin>,
    records: Option<PathBuf>,
) -> OrderService {
    let effective = {
        let pco = pco.clone();
        Arc::new(move || pco.effective())
    };
    let records: Arc<dyn OrderRecords> = match records {
        Some(path) => Arc::new(FileRecords::new(path)),
        None => Arc::new(MemoryRecords::default()),
    };
    let mut service = OrderService::new(store.clone(), pco.factory.clone(), effective, records);
    let playback = playback.clone();
    service.is_playing = Arc::new(move || playback.status().heartbeat.is_some_and(|h| h.playing));
    service
}

// ---- the right plan ---------------------------------------------------------------------------------------------

/// Which plan the caller means, in words that can be checked.
#[derive(Clone, Debug)]
pub(crate) struct Named {
    pub plan_id: String,
    pub expected_date: NaiveDate,
    pub expected_service_type: Option<String>,
    pub expected_title: Option<String>,
}

/// The plan, once it is known to be the one named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Resolved {
    pub target: Target,
    pub title: String,
    pub service_type: String,
    pub date: NaiveDate,
}

impl Resolved {
    /// The first line of every preview.
    pub fn label(&self) -> String {
        format!(
            "Plan: {}, {}, {}",
            stagepilot_agent::proposals::clean_text(&self.title, 90, false),
            stagepilot_agent::proposals::clean_text(&self.service_type, 60, false),
            self.date
        )
    }
}

fn same_text(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

pub(crate) fn timer_idle(rt: &Runtime) -> bool {
    rt.store
        .with_state(|s| s.timer.status != TimerStatus::Running)
}

/// Nothing is written while the timer runs or Playback is playing (the plan is going), or a scan or a Planning Center
/// write is running. Read now, never remembered.
pub(crate) fn ensure_quiet(rt: &Runtime) -> Result<(), String> {
    if !timer_idle(rt) {
        return Err(TIMER_RUNNING.into());
    }
    if rt.playback.status().heartbeat.is_some_and(|h| h.playing) {
        return Err(PLAYING_WORDS.into());
    }
    if rt.playback.discovery_snapshot().state.as_str() == "running" {
        return Err(BUSY.into());
    }
    Ok(())
}

/// The "still allowed" check, asked before every request of a write (and before the first). An AI's request also asks the
/// owner's cut-off (Revoke MCP Access, a switch it depended on).
pub(crate) fn write_guard(rt: &Rt, gate: Option<AgentGate>) -> WriteAllowed {
    let weak = Arc::downgrade(rt);
    Arc::new(move || {
        let rt = weak
            .upgrade()
            .ok_or_else(|| "StagePilot is shutting down.".to_string())?;
        ensure_quiet(&rt)?;
        if let Some(gate) = &gate {
            gate.check()?;
        }
        Ok(())
    })
}

pub(crate) async fn resolve(rt: &Runtime, named: &Named) -> Result<Resolved, String> {
    resolve_named(rt, named, true).await
}

pub(crate) async fn resolve_named(
    rt: &Runtime,
    named: &Named,
    writing: bool,
) -> Result<Resolved, String> {
    resolve_with(rt, named, writing, false).await
}

/// For a length restore, do not trust the dashboard's cached list or a loaded plan that no longer
/// appears in the fresh list. A failed listing cannot prove the target is still the same plan.
pub(crate) async fn resolve_fresh(rt: &Runtime, named: &Named) -> Result<Resolved, String> {
    resolve_with(rt, named, true, true).await
}

async fn resolve_with(
    rt: &Runtime,
    named: &Named,
    writing: bool,
    fresh: bool,
) -> Result<Resolved, String> {
    if rt.live_service_source() == ServiceSource::Demo {
        return Err(DEMO.into());
    }
    if !rt.pco.effective().is_configured() {
        return Err(NO_PCO.into());
    }
    if rt.store.snapshot().planning_center_status != ConnectionStatus::Connected {
        return Err(order::NOT_CONNECTED.into());
    }
    let loaded: Option<ServicePlan> = if fresh {
        None
    } else {
        rt.store.snapshot().plan
    };
    // Every plan the dashboard's picker shows on the named date (the loaded one included), to tell a day with more than
    // one service from a day with one.
    let listed = if fresh {
        let unavailable = || {
            "Planning Center could not verify the current service list. Try again later."
                .to_string()
        };
        Some(
            rt.pco
                .plugin()
                .ok_or_else(unavailable)?
                .fresh_picker_plans()
                .await
                .map_err(|_| unavailable())?,
        )
    } else {
        let plugin = picker_plugin(rt);
        match plugin.as_ref().and_then(|p| p.plan_picker()) {
            Some(picker) => picker.upcoming_plans().await.ok().map(|l| l.plans),
            None => None,
        }
    };
    struct Candidate {
        id: String,
        title: String,
        date: NaiveDate,
        service_type_id: String,
        service_type: String,
    }
    let mut candidates: Vec<Candidate> = listed
        .unwrap_or_default()
        .into_iter()
        .map(|p| Candidate {
            id: p.id,
            title: p.title,
            date: p.date,
            service_type_id: p.service_type_id,
            service_type: p.service_type_name,
        })
        .collect();
    if let Some(plan) = loaded.as_ref() {
        if let Some(service_type_id) = plan.service_type_id.clone() {
            if !candidates.iter().any(|c| c.id == plan.id) {
                candidates.push(Candidate {
                    id: plan.id.clone(),
                    title: plan.title.clone(),
                    date: plan.date,
                    service_type_id,
                    service_type: plan.service_type.clone(),
                });
            }
        }
    }
    let Some(found) = candidates.iter().find(|c| c.id == named.plan_id) else {
        if fresh {
            return Err("That plan is not in the current service list. Use list_planning_center_service_types_and_plans for ids.".into());
        }
        return Err("That plan is not the loaded plan or one in the list of upcoming services. Use list_planning_center_service_types_and_plans for ids.".into());
    };
    if found.date != named.expected_date {
        return Err(format!(
            "That plan is dated {}, not {}. Nothing was changed.",
            found.date, named.expected_date
        ));
    }
    if let Some(want) = &named.expected_service_type {
        if !same_text(want, &found.service_type) && want.trim() != found.service_type_id {
            return Err(format!(
                "That plan is in the service type \"{}\", not \"{}\". Nothing was changed.",
                stagepilot_agent::proposals::clean_text(&found.service_type, 60, false),
                stagepilot_agent::proposals::clean_text(want, 60, false)
            ));
        }
    }
    if let Some(want) = &named.expected_title {
        if !same_text(want, &found.title) {
            return Err(format!(
                "That plan is titled \"{}\", not \"{}\". Nothing was changed.",
                stagepilot_agent::proposals::clean_text(&found.title, 90, false),
                stagepilot_agent::proposals::clean_text(want, 90, false)
            ));
        }
    }
    let same_day = candidates
        .iter()
        .filter(|c| c.date == named.expected_date)
        .count();
    if writing
        && same_day > 1
        && named.expected_service_type.is_none()
        && named.expected_title.is_none()
    {
        return Err(format!(
            "More than one plan is dated {}. Say which one with expected_service_type or expected_title. Nothing was changed.",
            named.expected_date
        ));
    }
    Ok(Resolved {
        target: Target {
            service_type_id: found.service_type_id.clone(),
            plan_id: found.id.clone(),
        },
        title: found.title.clone(),
        service_type: found.service_type.clone(),
        date: found.date,
    })
}

// ---- what Playback has, by item ----------------------------------------------------------------------------------

/// The song items of a plan the way the plan load makes them (a song, or an item that links a song; a header, media and
/// an empty title are left out), so Playback's matcher reads the same list the Song order section does.
pub(crate) fn songs_of(items: &[OrderItem]) -> Vec<Song> {
    let mut songs: Vec<Song> = Vec::new();
    for item in items {
        let kind = item.item_type.as_str();
        let is_song =
            kind == "song" || (kind != "header" && kind != "media" && item.song_id.is_some());
        if !is_song || item.title.is_empty() {
            continue;
        }
        let mut song = Song::new(
            &item.id,
            &item.title,
            item.length.and_then(|l| u32::try_from(l).ok()),
            songs.len() as u32 + 1,
        );
        song.service_sequence = u32::try_from(item.sequence).ok();
        song.is_generic = item.song_id.is_none();
        song.source_song_id = item.song_id.clone();
        songs.push(song);
    }
    songs
}

pub(crate) fn plan_for(resolved: &Resolved, items: &[OrderItem]) -> ServicePlan {
    ServicePlan {
        id: resolved.target.plan_id.clone(),
        title: resolved.title.clone(),
        date: resolved.date,
        service_type: resolved.service_type.clone(),
        service_type_id: Some(resolved.target.service_type_id.clone()),
        service_times: vec![],
        duration_source: "Scheduled item length".to_string(),
        songs: songs_of(items),
    }
}

/// The Playback library's answer for the plan the items make: its setlist for the plan's date (or the one a person
/// chose) with every plan song's match, and the setlist's songs the plan lacks.
pub(crate) async fn library_for(
    rt: &Runtime,
    resolved: &Resolved,
    items: &[OrderItem],
) -> Result<(ServicePlan, stagepilot_playback::library::LibraryPlan), String> {
    let settings = effective_settings(rt);
    if !crate::agent_tools::library_configured(&settings) {
        return Err(crate::agent_tools::NO_LIBRARY.into());
    }
    let plan = plan_for(resolved, items);
    let answer = rt
        .playback_library
        .plan(&settings, Some(&plan), false)
        .await;
    if answer.state != LibraryState::Ready || !answer.enabled || answer.setlist.is_none() {
        return Err(answer.message.unwrap_or_else(|| {
            format!(
                "Playback has no setlist for {}. Choose one first, or send item_ids_in_order.",
                resolved.date
            )
        }));
    }
    Ok((plan, answer))
}

/// Playback's place for every plan item Playback has (matched by name, or paired by a person). Skipped songs and
/// songs that are only alike are left out.
pub(crate) async fn playback_positions(
    rt: &Runtime,
    resolved: &Resolved,
    items: &[OrderItem],
) -> Result<BTreeMap<String, u32>, String> {
    let (plan, answer) = library_for(rt, resolved, items).await?;
    let skipped = rt.playback.config().skipped_plan_song_ids;
    let mut positions = BTreeMap::new();
    for (index, entry) in answer.songs.iter().enumerate() {
        let Some(song) = plan.songs.get(index) else {
            continue;
        };
        if skipped.contains(&song.id) || entry.status != PlanMatch::Matched {
            continue;
        }
        if let Some(library) = &entry.library {
            positions.insert(song.id.clone(), library.position);
        }
    }
    Ok(positions)
}

// ---- the request, for a person and for an AI ----------------------------------------------------------------------

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReorderArgs {
    pub plan_id: String,
    pub expected_date: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_service_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_title: Option<String>,
    #[serde(default, rename = "match", skip_serializing_if = "Option::is_none")]
    pub match_: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_ids_in_order: Option<Vec<String>>,
}

pub(crate) fn id_text_ok(id: &str) -> bool {
    crate::agent_setup::id_ok(id)
}

fn plain_name(text: &str, what: &str) -> Result<String, String> {
    let cleaned = stagepilot_agent::proposals::clean_text(text, 121, false);
    if cleaned.trim().is_empty() || cleaned.chars().count() > 120 {
        return Err(format!("{what} must be 1 to 120 plain characters."));
    }
    Ok(cleaned.trim().to_string())
}

impl ReorderArgs {
    /// Strict and normalised, once, when the request is made.
    pub fn checked(mut self) -> Result<Self, String> {
        if !id_text_ok(&self.plan_id) {
            return Err("plan_id may use only letters, digits, '_' and '-' (at most 128).".into());
        }
        self.expected_date = NaiveDate::parse_from_str(self.expected_date.trim(), "%Y-%m-%d")
            .map_err(|_| "expected_date must look like 2026-12-20.".to_string())?
            .to_string();
        if let Some(text) = self.expected_service_type.take() {
            self.expected_service_type = Some(plain_name(&text, "expected_service_type")?);
        }
        if let Some(text) = self.expected_title.take() {
            self.expected_title = Some(plain_name(&text, "expected_title")?);
        }
        match (&self.match_, &self.item_ids_in_order) {
            (Some(word), None) if word == "playback_order" => {}
            (None, Some(ids)) => {
                if ids.is_empty() || ids.len() > MAX_IDS || !ids.iter().all(|i| id_text_ok(i)) {
                    return Err(format!(
                        "item_ids_in_order lists the plan's items by id (1 to {MAX_IDS}, letters, digits, '_' and '-')."
                    ));
                }
            }
            _ => {
                return Err(
                    "Send match: \"playback_order\", or item_ids_in_order (a list of every item id of the plan in the order you want), not both."
                        .into(),
                )
            }
        }
        Ok(self)
    }

    pub fn named(&self) -> Named {
        Named {
            plan_id: self.plan_id.clone(),
            expected_date: NaiveDate::parse_from_str(&self.expected_date, "%Y-%m-%d")
                .unwrap_or_default(),
            expected_service_type: self.expected_service_type.clone(),
            expected_title: self.expected_title.clone(),
        }
    }
}

/// Everything one reorder looks at, read now.
pub(crate) struct Checked {
    pub resolved: Resolved,
    pub items: Vec<OrderItem>,
    pub plan: ReorderPlan,
    pub order_note: String,
}

pub(crate) fn explain(error: &OrderError) -> String {
    match error {
        OrderError::Value(text) => text.clone(),
        OrderError::Pco(error) => match error {
            stagepilot_pco::errors::PcoError::Permission(_)
            | stagepilot_pco::errors::PcoError::Authentication(_)
            | stagepilot_pco::errors::PcoError::Api { status: 401 | 403 } => {
                order::DENIED_MESSAGE.into()
            }
            stagepilot_pco::errors::PcoError::Configuration(text) => text.clone(),
            _ => "Planning Center could not be read or did not answer. Try again later.".into(),
        },
    }
}

pub(crate) async fn check_reorder(rt: &Runtime, args: &ReorderArgs) -> Result<Checked, String> {
    ensure_quiet(rt)?;
    let resolved = resolve(rt, &args.named()).await?;
    let items = rt
        .order
        .items(&resolved.target)
        .await
        .map_err(|e| explain(&e))?;
    let (wanted, note) = match (&args.match_, &args.item_ids_in_order) {
        (Some(_), None) => {
            let positions = playback_positions(rt, &resolved, &items).await?;
            if positions.is_empty() {
                return Err("None of the plan's items is matched to a song in Playback's setlist, so there is nothing to match the order to.".into());
            }
            let wanted = playback_order(&items, &positions);
            let left = items.len() - positions.len();
            (
                wanted,
                format!(
                    "{} of the plan's items are in Playback's setlist; the other {left} keep their places.",
                    positions.len()
                ),
            )
        }
        (None, Some(ids)) => (ids.clone(), "In the order given.".to_string()),
        _ => return Err("Send match or item_ids_in_order, not both.".into()),
    };
    let plan = plan_reorder(&items, &wanted).map_err(|e| explain(&e))?;
    Ok(Checked {
        resolved,
        items,
        plan,
        order_note: note,
    })
}

pub(crate) fn row_lines(plan: &ReorderPlan, limit: usize) -> Vec<String> {
    let mut lines: Vec<String> = plan
        .rows
        .iter()
        .take(limit)
        .map(|r| {
            let title = stagepilot_agent::proposals::clean_text(&r.title, 80, false);
            if r.from == r.to {
                format!("{}. {title} ({}): stays.", r.to, r.item_type)
            } else {
                format!(
                    "{}. {title} ({}): moves from {} to {}.",
                    r.to, r.item_type, r.from, r.to
                )
            }
        })
        .collect();
    if plan.rows.len() > limit {
        lines.push(format!("...and {} more items.", plan.rows.len() - limit));
    }
    lines
}

// ---- the person's routes ------------------------------------------------------------------------------------------

pub fn routes() -> Router<Rt> {
    Router::new()
        .route(&format!("{BASE}/preview"), post(preview))
        .route(&format!("{BASE}/confirm"), post(confirm))
        .route(&format!("{BASE}/restore"), post(restore))
}

fn failure(error: &OrderError) -> Json {
    http_error(409, &explain(error))
}

fn done_json(done: &ReorderDone) -> Value {
    json!({
        "outcome": done.outcome,
        "message": done.message,
        "moved": done.moved,
        "order_now": done.order_now,
    })
}

async fn preview(State(rt): State<Rt>, body: Bytes) -> Json {
    let args: ReorderArgs = match serde_json::from_slice(&body) {
        Ok(args) => args,
        Err(_) => {
            return http_error(
                422,
                "Send {plan_id, expected_date, expected_service_type?, expected_title?, match: \"playback_order\" | item_ids_in_order}.",
            )
        }
    };
    let args = match args.checked() {
        Ok(args) => args,
        Err(why) => return http_error(422, &why),
    };
    let checked = match check_reorder(&rt, &args).await {
        Ok(checked) => checked,
        Err(why) => return http_error(409, &why),
    };
    let label = checked.resolved.label();
    let held = match rt
        .order
        .preview(&checked.resolved.target, &label, &checked.plan.after)
        .await
    {
        Ok(held) => held,
        Err(error) => return failure(&error),
    };
    ok(json!({
        "token": held.token,
        "plan": label,
        "moved": held.moved,
        "message": if held.moved == 0 { "The plan is already in that order." } else { "" },
        "note": checked.order_note,
        "items": held.rows,
        "expires_in_seconds": 300,
    }))
}

fn confirmation(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let map = value.as_object()?;
    if map.keys().any(|k| k != "token" && k != "confirm")
        || map.get("confirm") != Some(&json!(true))
    {
        return None;
    }
    map.get("token")?.as_str().map(str::to_string)
}

async fn confirm(State(rt): State<Rt>, body: Bytes) -> Json {
    let Some(token) = confirmation(&body) else {
        return http_error(422, "Send {token, confirm: true}.");
    };
    if let Err(why) = ensure_quiet(&rt) {
        return http_error(409, &why);
    }
    let _running = crate::playback_routes::LengthsRunning::start(&rt);
    let target = rt.order.held_target(&token);
    match rt.order.confirm(&token, &write_guard(&rt, None)).await {
        Ok(done) => {
            if let (Outcome::Done, Some(target)) = (done.outcome, target) {
                reload_if_loaded(&rt, &target.plan_id).await;
            }
            ok(done_json(&done))
        }
        Err(error) => failure(&error),
    }
}

async fn restore(State(rt): State<Rt>, body: Bytes) -> Json {
    let confirmed = serde_json::from_slice::<Value>(&body)
        .ok()
        .is_some_and(|v| v.get("confirm") == Some(&json!(true)));
    if !confirmed {
        return http_error(
            400,
            "Confirm putting the old order back with {confirm: true}.",
        );
    }
    if let Err(why) = ensure_quiet(&rt) {
        return http_error(409, &why);
    }
    let _running = crate::playback_routes::LengthsRunning::start(&rt);
    let plans: Vec<String> = rt.order.records().into_iter().map(|r| r.plan_id).collect();
    match rt.order.restore_all(&write_guard(&rt, None)).await {
        Ok(done) => {
            for plan_id in plans {
                reload_if_loaded(&rt, &plan_id).await;
            }
            ok(json!({"results": done.iter().map(done_json).collect::<Vec<_>>()}))
        }
        Err(error) => failure(&error),
    }
}

/// A write reloads the loaded plan, and the connection says "connecting" until that read is done. A step that follows
/// another write of the same press (the names after a reorder, the song times after the names) waits for it, at most
/// 20 seconds, so it is not refused for the reload it is itself the consequence of. Reading changes nothing.
pub(crate) async fn settle_reload(rt: &Runtime) {
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    for _ in 0..200 {
        if rt.store.snapshot().planning_center_status != ConnectionStatus::Connecting {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// When the plan that changed is the loaded one, StagePilot reads it again (never while the timer runs). Reading
/// changes nothing in Planning Center.
pub(crate) async fn reload_if_loaded(rt: &Rt, plan_id: &str) {
    let loaded = rt.store.snapshot().plan.is_some_and(|p| p.id == plan_id);
    if loaded && timer_idle(rt) {
        // A reorder StagePilot just made must not read as a different plan to the song scan (Playback's order and the lengths still hold).
        rt.playback.follow_next_reload(plan_id);
        let _ = crate::app::run_action(rt, stagepilot_core::events::ActionName::ReloadPlan).await;
    }
}
