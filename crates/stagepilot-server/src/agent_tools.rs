//! Agent read projections. Read the same runtime services as the dashboard; none of their
//! settings objects, wire payloads, or diagnostic messages is an agent response type.

use crate::{
    agent_connections, agent_habits, agent_helper_links, agent_lengths, agent_lights, agent_order,
    agent_parity, agent_pco_order, agent_playlist, agent_presentation_pictures, agent_proposals,
    agent_readiness, agent_reads, agent_routines, agent_setup, agent_uploads, agent_versevision,
    app::backend_healthy,
    pco_routes::picker_plugin,
    propresenter_add_songs::{find_titles, read_playlists},
    Runtime,
};
use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use stagepilot_agent::{
    registry::{safe_text, Caller, Registry, ToolContext, ToolError, ToolFuture, ToolSpec},
    tokens::Scope,
};
use stagepilot_core::{
    config::{LightingMethod, MidiSource, ServiceSource, TimerOutput},
    state::{
        ApplicationState, ApplicationStatus, ConnectionStatus, PluginStatus, ServiceLoadStatus,
        ServicePlan, Song, TimerStatus,
    },
};
use stagepilot_lights::lightkey::LightkeyLink;
use stagepilot_playback::library::{LibrarySetlist, LibrarySong, LibraryState, PlanMatch};
use stagepilot_propresenter::follow::engine::FollowState;
use std::{collections::BTreeMap, sync::Arc, sync::OnceLock};

/// What the tools run against: the runtime, owned, so a tool can start work that outlives its call.
pub(crate) struct Ctx(pub Arc<Runtime>);

macro_rules! tools {
    ($($name:ident: $title:literal, $description:literal;)+) => {
        pub(crate) fn registry() -> &'static Registry {
            static REGISTRY: OnceLock<Registry> = OnceLock::new();
            REGISTRY.get_or_init(|| {
                let mut tools = vec![$(
                    ToolSpec::read(stringify!($name), $title, $description, |ctx, caller, args| {
                        if args.is_empty() { ctx.read(caller, stringify!($name)) }
                        else { Box::pin(async { Err(ToolError::InvalidArguments) }) }
                    }),
                )+];
                let mut find = ToolSpec::read(FIND_SONGS, "Find ProPresenter songs", "Look up up to 25 titles: found, missing or several copies. Does not change ProPresenter.", |ctx, caller, args| ctx.act(caller, FIND_SONGS, args));
                find.input_schema = json!({"type":"object","additionalProperties":false,"required":["titles"],"properties":{"titles":{"type":"array","minItems":1,"maxItems":25,"items":{"type":"string","maxLength":120}}}});
                tools.push(find);
                tools.extend(agent_reads::specs());
                tools.extend(agent_lights::specs());
                tools.extend(agent_order::specs());
                tools.extend(agent_parity::specs());
                tools.extend(agent_readiness::specs());
                tools.extend(agent_versevision::specs());
                tools.push(agent_presentation_pictures::spec());
                tools.extend(agent_uploads::specs());
                tools.extend(agent_proposals::specs());
                tools.extend(agent_habits::specs());
                tools.extend(agent_routines::specs());
                Registry::new(tools)
            })
        }

        impl ToolContext for Ctx {
            fn act<'a>(
                &'a self,
                caller: &'a Caller,
                name: &'static str,
                args: serde_json::Map<String, Value>,
            ) -> ToolFuture<'a> {
                if name == FIND_SONGS {
                    Box::pin(async move {
                        if args.len() != 1 || !args.contains_key("titles") {
                            return Err(ToolError::InvalidArguments);
                        }
                        let response = find_titles(&self.0, args.get("titles"), 25).await;
                        if !response.0.is_success() {
                            let reason = stagepilot_agent::proposals::clean_text(response.1["detail"].as_str().unwrap_or("Could not look up songs in ProPresenter."), 300, false);
                            if response.1["code"] == "invalid" {
                                return Err(ToolError::Rejected(reason));
                            }
                            return Ok(json!({"available": false, "reason": reason, "titles": []}));
                        }
                        Ok(stagepilot_agent::engine::result_value(&response.1))
                    })
                } else if agent_reads::NAMES.contains(&name) {
                    Box::pin(agent_reads::act(&self.0, caller, name, args))
                } else if agent_lights::NAMES.contains(&name) {
                    Box::pin(agent_lights::act(&self.0, caller, name, args))
                } else if agent_order::NAMES.contains(&name) {
                    Box::pin(agent_order::act(&self.0, caller, name, args))
                } else if agent_parity::NAMES.contains(&name) {
                    Box::pin(agent_parity::act(&self.0, caller, name, args))
                } else if agent_readiness::NAMES.contains(&name) {
                    Box::pin(agent_readiness::act(&self.0, caller, args))
                } else if agent_uploads::NAMES.contains(&name) {
                    Box::pin(agent_uploads::act(&self.0, caller, name, args))
                } else if name == agent_presentation_pictures::LIST {
                    Box::pin(agent_presentation_pictures::list(&self.0, args))
                } else if agent_versevision::NAMES.contains(&name) {
                    Box::pin(agent_versevision::act(&self.0, caller, name, args))
                } else if agent_habits::NAMES.contains(&name) {
                    Box::pin(agent_habits::act(&self.0, caller, name, args))
                } else if agent_routines::NAMES.contains(&name) {
                    Box::pin(agent_routines::act(&self.0, caller, name, args))
                } else {
                    Box::pin(agent_proposals::act(&self.0, caller, name, args))
                }
            }

            fn read(&self, caller: &Caller, name: &'static str) -> ToolFuture<'_> {
                let caller_scope = caller.scope;
                Box::pin(async move {
                    let rt: &Runtime = &self.0;
                    let mut bounds = Bounds::for_scope(caller_scope);
                    let result = match name {
                        $(stringify!($name) => $name(rt, &mut bounds).await?,)+
                        _ => return Err(ToolError::NotFound),
                    };
                    let mut result = result;
                    if bounds.truncated { result["truncated"] = Value::Bool(true); }
                    Ok(result)
                })
            }
        }
    };
}

tools! {
    list_capabilities: "Connections", "See which StagePilot connections are set up and what is available to read.";
    get_overview: "Overview", "Read backend health, service readiness, Now playing, Up next, and the timer.";
    get_service_plan: "Service plan", "Read the loaded items, song lengths, service type, and selection.";
    list_planning_center_service_types_and_plans: "Services", "List service types and the plans in the dashboard picker, including demo plans in demo mode.";
    get_playback_status: "Playback status", "Read the live Playback input and its current song position.";
    get_playback_library_plan: "Playback library plan", "Read the Playback Library Link's setlist and song matches for the loaded plan.";
    get_planning_center_lengths_status: "Planning Center lengths", "Preview which saved lengths would change, or see why the update is not available. Never writes.";
    get_propresenter_status: "ProPresenter status", "Read the connection, available timers and looks.";
    list_propresenter_playlists: "ProPresenter playlists", "Read playlists and headers on the configured ProPresenter computer.";
    get_auto_presenter_status: "Auto-Presenter status", "Read live Auto-Presenter state and position, plus per-song readiness, fix advice, the saved lyric line choice and the Playback setlist check.";
    get_lights_status: "Lighting status", "Read lighting output and Lightkey replay status.";
    get_midi_status: "MIDI status", "Read the MIDI input selection and recent notes.";
    get_settings_summary: "Settings summary", "Read a limited set of StagePilot settings and credential-presence flags.";
    get_recent_events: "Recent events", "Read recent event types and times, without raw payloads or diagnostics.";
}

const FIND_SONGS: &str = "find_propresenter_songs";

async fn get_planning_center_lengths_status(rt: &Runtime, _: &mut Bounds) -> Answer {
    Ok(agent_lengths::status(rt).await)
}

pub(crate) type Answer = Result<Value, ToolError>;
const LIST_LIMIT: usize = 64;
const TEXT_LIMIT: usize = 384;

/// A name as the read tools show it: credential-shaped text removed and cut at the same length as [`Bounds::text`].
pub(crate) fn shown_text(input: &str) -> String {
    let mut text = safe_text(input);
    if text.len() > TEXT_LIMIT {
        text.truncate(text.floor_char_boundary(TEXT_LIMIT));
    }
    text
}

pub(crate) struct Bounds {
    pub(crate) truncated: bool,
    scope: Scope,
}

impl Bounds {
    pub(crate) fn for_scope(scope: Scope) -> Self {
        Self {
            truncated: false,
            scope,
        }
    }

    pub(crate) fn text(&mut self, input: &str) -> String {
        let mut text = safe_text(input);
        if text.len() > TEXT_LIMIT {
            text.truncate(text.floor_char_boundary(TEXT_LIMIT));
            self.truncated = true;
        }
        text
    }

    pub(crate) fn list<'a, T, U>(
        &mut self,
        items: &'a [T],
        project: impl FnMut(&mut Self, &'a T) -> U,
    ) -> Vec<U> {
        self.list_with_limit(items, LIST_LIMIT, project)
    }

    pub(crate) fn list_with_limit<'a, T, U>(
        &mut self,
        items: &'a [T],
        limit: usize,
        mut project: impl FnMut(&mut Self, &'a T) -> U,
    ) -> Vec<U> {
        self.truncated |= items.len() > limit;
        items
            .iter()
            .take(limit)
            .map(|item| project(self, item))
            .collect()
    }
}

fn value(body: impl Serialize) -> Answer {
    serde_json::to_value(body).map_err(|_| ToolError::Unavailable)
}

#[derive(Serialize)]
struct NotConfigured {
    configured: bool,
    reason: &'static str,
}
pub(crate) fn absent(reason: &'static str) -> Answer {
    value(NotConfigured {
        configured: false,
        reason,
    })
}

#[derive(Serialize)]
struct Configured<T> {
    configured: bool,
    #[serde(flatten)]
    data: T,
}
fn present(data: impl Serialize) -> Answer {
    value(Configured {
        configured: true,
        data,
    })
}

pub(crate) const NO_PLAN: &str = "Not set up: no service plan is loaded.";
pub(crate) const NO_PCO: &str = "Not set up: connect Planning Center or select demo Services.";
pub(crate) const NO_PLAYBACK: &str =
    "Not set up: choose and connect the Playback API in Playback / MIDI.";
pub(crate) const NO_LIBRARY: &str = "Not set up: connect the Playback Library Link.";
pub(crate) const NO_PP: &str = "Not set up: connect ProPresenter in Presentation.";
pub(crate) const NO_FOLLOW: &str = "Not set up: turn on Auto-Presenter in Presentation.";
pub(crate) const NO_LIGHTS: &str = "Not set up: choose a lighting output.";
pub(crate) const NO_MIDI: &str = "Not set up: choose a MIDI input in Playback / MIDI.";

pub(crate) fn playback_configured(rt: &Runtime) -> bool {
    let config = rt.playback.config();
    rt.settings.integration_modes.midi_source == MidiSource::PlaybackApi
        && config.enabled
        && (config.host.is_some_and(|h| !h.is_empty())
            || rt.playback.connection().playback_api.connected)
}
pub(crate) fn library_configured(
    settings: &stagepilot_core::config::PlaybackLibrarySettings,
) -> bool {
    settings.enabled != Some(false) && !settings.address.trim().is_empty()
}
pub(crate) fn pp_configured(rt: &Runtime) -> bool {
    let settings = rt.settings_service.effective_snapshot_propresenter();
    settings.enabled && !settings.host.trim().is_empty()
}
pub(crate) fn lights_configured(rt: &Runtime) -> bool {
    rt.settings_service.with_persistent(|p| {
        p.lights.enabled
            && match p.lights.method {
                LightingMethod::Osc => !p.lights.osc_host.trim().is_empty(),
                LightingMethod::Midi => p
                    .lights
                    .output_name
                    .as_ref()
                    .is_some_and(|name| !name.trim().is_empty()),
            }
    })
}
pub(crate) fn midi_configured(rt: &Runtime) -> bool {
    rt.settings.integration_modes.midi_source == MidiSource::Real && rt.outputs.midi().is_some()
}

#[derive(Serialize)]
struct Capability {
    name: &'static str,
    configured: bool,
    connected: bool,
    can_read: bool,
    can_propose: bool,
    /// The setup steps this connection can be asked for in a proposal, for a token that may propose.
    agent_can_propose: Vec<&'static str>,
    /// The read tools that answer about this connection (they say `configured: false` while it is not set up).
    read_tools: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
}
impl Capability {
    fn new(name: &'static str, configured: bool, connected: bool, reason: &'static str) -> Self {
        Self {
            name,
            configured,
            connected: configured && connected,
            can_read: configured,
            can_propose: false,
            agent_can_propose: Vec::new(),
            read_tools: Vec::new(),
            reason: (!configured).then_some(reason),
        }
    }

    fn reads(mut self, tools: &[&'static str]) -> Self {
        self.read_tools = tools.to_vec();
        self.read_tools.push(agent_reads::CONNECTIONS);
        self.read_tools.push(agent_reads::DIAGNOSE);
        self
    }

    /// Also these steps (the connection settings steps are offered whether or not the connection is set up yet).
    fn also_proposes(mut self, scope: Scope, steps: &[&'static str]) -> Self {
        if scope.allows(Scope::Propose) {
            self.agent_can_propose.extend_from_slice(steps);
            self.can_propose = !self.agent_can_propose.is_empty();
        }
        self
    }

    fn proposes(mut self, scope: Scope, steps: &[&'static str]) -> Self {
        if scope.allows(Scope::Propose) {
            self.agent_can_propose = steps.to_vec();
            self.can_propose = !steps.is_empty();
        }
        self
    }
}

/// Said to every agent in plain words, whatever its token may do.
/// The one duty `list_capabilities` states: a key that was already set is changed only with the user told.
const AGENT_MUST_TELL: &str = "When set_planning_center_item_key changes a key that was already set, tell the user in your answer, for example \"I changed the key of Song X from G to Ab\" (the step result lists changed_keys and gives the sentence). When update_planning_center_item_titles changes song names, tell the user which names changed, for example \"I changed the name Song X to Song X (Acoustic)\" (the step result lists changed_names and gives the sentence), and say so when Planning Center kept the old name.";

const AGENT_CANNOT_DO: [&str; 8] = [
    "Start, stop, or move the timer.",
    "Fire triggers, or change what is live on the screens, layers, or lights.",
    "Read or change passwords, keys, tokens, or PINs, or add or remove users.",
    "Change Remote Access.",
    "Install a helper that is not there, or update StagePilot itself. For a helper link that is already installed (the Library Link, the ProPresenter Link, the Lightkey helper) it may only restart it or update it with the signed copy StagePilot carries: restart_link and update_link, listed under agent_can_propose when they apply.",
    "Send diagnostics, or read or write files or run commands on the computer.",
    "Approve, reject, pause, or undo requests, or turn 'Allow MCP actions' or any other switch on or off: only a person does that, in StagePilot.",
    "Change anything that is not listed under agent_can_propose.",
];

/// What StagePilot has noticed about how this person sets up a service: only whether it is learning
/// and which tools read it. The habits themselves come from `suggest_setup`.
#[derive(Serialize)]
struct Habits {
    learning: &'static str,
    tools: Vec<&'static str>,
}

/// Saved setups the AI can ask to run again: how many exist and which tools to use.
#[derive(Serialize)]
struct Routines {
    count: usize,
    tools: Vec<&'static str>,
    /// "on" or "off": the person's "Allow agentic routines" switch (a run needs it as well as `mcp_actions`).
    agentic: &'static str,
}

#[derive(Serialize)]
struct Capabilities<'a> {
    mode: ServiceSource,
    /// Can web AI apps (claude.ai, ChatGPT) reach StagePilot through Remote Access right now?
    remote: bool,
    /// "on" or "off": the person's "Allow MCP actions" switch. When on, `propose_setup` and `run_routine` act at
    /// once and nobody approves them; when off they create nothing. Only reported here; no tool can change it.
    mcp_actions: &'static str,
    connections: &'a [Capability],
    habits: Habits,
    routines: Routines,
    /// Plain sentences for each of the person's switches that is off and matters here (empty when none): which
    /// switch, where it is, and what it lets you do. Only the person can turn a switch on.
    turn_on_hints: Vec<&'static str>,
    agent_cannot_do: [&'static str; 8],
    /// What the AI must say to the person after it acts (not a limit, a duty).
    agent_must_tell_the_user: [&'static str; 1],
}

/// The plan steps that can be asked for now: the picker exists, and reloading has a source.
fn service_steps(rt: &Runtime) -> Vec<&'static str> {
    let mut steps = Vec::new();
    if picker_plugin(rt).is_some() {
        steps.push(agent_setup::SELECT_PLAN);
        steps.push(agent_setup::UNPIN_PLAN);
    }
    if rt.live_service_source() == ServiceSource::Demo || rt.pco.effective().is_configured() {
        steps.push(agent_setup::RELOAD_PLAN);
    }
    steps
}

async fn list_capabilities(rt: &Runtime, b: &mut Bounds) -> Answer {
    let scope = b.scope;
    let library = crate::playback_library::effective_settings(rt);
    let lights_method = rt.settings_service.with_persistent(|p| p.lights.method);
    let pp = rt.settings_service.effective_snapshot_propresenter();
    let pco = rt.pco.effective();
    let playback = rt.playback.connection();
    let (pco_connected, midi_connected, pp_connected, lights_connected, plan_loaded) =
        rt.store.with_state(|s| {
            (
                s.planning_center_status == ConnectionStatus::Connected,
                s.midi_status == ConnectionStatus::Connected,
                s.propresenter_status == ConnectionStatus::Connected,
                s.lights_status == ConnectionStatus::Connected,
                s.plan.is_some(),
            )
        });
    let library_set = library_configured(&library);
    let lights = lights_configured(rt);
    let lightkey = lights && lights_method == LightingMethod::Osc;
    let library_online = library_set
        && rt.playback_library.status(&library, false).await.state == LibraryState::Ready;
    let lightkey_online =
        lightkey && rt.outputs.lights.lightkey_status().await.link == LightkeyLink::Connected;
    let learning = rt
        .agent
        .store_if_present()
        .map_or("off", |store| agent_habits::learning_word(&store));
    let mut habit_tools = vec![agent_habits::SUGGEST, agent_habits::LIST_PREFS];
    if scope.allows(Scope::Propose) {
        habit_tools.push(agent_habits::REMEMBER);
    }
    let routine_count = rt
        .agent
        .store_if_present()
        .and_then(|store| store.agent_routines(stagepilot_agent::store::now()).ok())
        .map_or(0, |list| list.len());
    let mut routine_tools = vec![agent_routines::LIST];
    if scope.allows(Scope::Propose) {
        routine_tools.push(agent_routines::RUN);
    }
    let (mcp_actions, agentic) = rt.agent.store_if_present().map_or(("off", "off"), |store| {
        (
            if store.mcp_actions().unwrap_or(false) {
                "on"
            } else {
                "off"
            },
            if store.routines_global() { "on" } else { "off" },
        )
    });
    let mut turn_on_hints = Vec::new();
    if mcp_actions == "off" {
        turn_on_hints.push("'Allow MCP actions' is off: setup changes (propose_setup, run_routine) create nothing until the user turns it on under Model context protocol access in StagePilot.");
    }
    if agentic == "off" {
        turn_on_hints.push("'Allow agentic routines' is off: run_routine does nothing until the user turns it on under MCP Preferences in StagePilot.");
    }
    if learning == "off" {
        turn_on_hints.push("'Allow persistent local context' is off: suggest_setup has no habits to offer until the user turns it on under MCP Preferences in StagePilot.");
    }
    value(Capabilities {
        turn_on_hints,
        mcp_actions,
        routines: Routines {
            count: routine_count,
            tools: routine_tools,
            agentic,
        },
        habits: Habits {
            learning,
            tools: habit_tools,
        },
        mode: rt.live_service_source(),
        remote: rt
            .remote_wiring()
            .access
            .is_some_and(|access| access.web_ai_on()),
        connections: &[
            Capability::new("service_plan", plan_loaded, plan_loaded, NO_PLAN)
                .reads(&["get_service_plan"])
                .proposes(scope, &service_steps(rt)),
            Capability::new(
                "planning_center",
                pco.is_configured(),
                pco_connected && !rt.settings.uses_demo_service(),
                NO_PCO,
            )
            .reads(&[
                "list_planning_center_service_types_and_plans",
                "get_planning_center_lengths_status",
                agent_reads::PLAN_DETAILS,
                agent_reads::TEAM,
                agent_reads::PCO_SONG,
                agent_reads::PCO_ARRANGEMENTS,
            ])
            .proposes(
                scope,
                if pco.is_configured() {
                    &agent_pco_order::PROPOSES
                } else {
                    &[]
                },
            )
            .also_proposes(scope, &agent_connections::STEPS),
            Capability::new(
                "playback",
                playback_configured(rt),
                playback.playback_api.connected,
                NO_PLAYBACK,
            )
            .reads(&["get_playback_status"])
            .also_proposes(scope, &agent_connections::STEPS),
            Capability::new("playback_library", library_set, library_online, NO_LIBRARY)
                .reads(&[
                    "get_playback_library_plan",
                    agent_reads::SETLISTS,
                    agent_reads::SETLIST,
                    agent_reads::SONGS,
                    agent_reads::SONG,
                    agent_reads::ACCESS,
                    agent_order::GET,
                    agent_order::CHOICES,
                    agent_parity::GAP_REPORT,
                ])
                .proposes(
                    scope,
                    if library_set {
                        &agent_order::PROPOSES
                    } else {
                        &[]
                    },
                )
                .also_proposes(
                    scope,
                    if library_set {
                        &agent_helper_links::STEPS
                    } else {
                        &[]
                    },
                ),
            Capability::new("propresenter", pp_configured(rt), pp_connected, NO_PP)
                .reads(&[
                    "get_propresenter_status",
                    "list_propresenter_playlists",
                    FIND_SONGS,
                    agent_parity::LIBRARY_SONGS,
                    agent_parity::PLAYLIST_ITEMS,
                    agent_parity::PREVIEW_ADD,
                ])
                .proposes(
                    scope,
                    if pp_configured(rt) {
                        &[
                            agent_setup::ADD_SONGS,
                            agent_playlist::ARRANGE,
                            agent_playlist::RESTORE,
                        ]
                    } else {
                        &[]
                    },
                )
                .also_proposes(scope, &agent_connections::STEPS)
                .also_proposes(scope, &agent_helper_links::STEPS),
            Capability::new(
                "auto_presenter",
                pp_configured(rt) && pp.presenter_follow.enabled,
                matches!(
                    rt.propresenter_follow.current_status().state,
                    FollowState::Ready | FollowState::Following | FollowState::Held
                ),
                NO_FOLLOW,
            )
            .reads(&["get_auto_presenter_status"])
            .proposes(
                scope,
                if pp_configured(rt) {
                    &[agent_setup::AUTO_PRESENTER]
                } else {
                    &[]
                },
            ),
            // VerseVision always runs inside StagePilot; whether it can import is what get_versevision_status says.
            Capability::new(
                "versevision",
                true,
                false,
                "VerseVision runs inside StagePilot.",
            )
            .reads(&[
                agent_versevision::STATUS,
                agent_versevision::IMPORTS,
                agent_presentation_pictures::LIST,
            ])
            .proposes(
                scope,
                &[
                    agent_setup::IMPORT_VERSES,
                    agent_setup::IMPORT_POINTS,
                    agent_setup::IMPORT_MEDIA,
                    agent_presentation_pictures::EDIT,
                    agent_uploads::UPLOAD_CHUNK,
                    agent_uploads::LIST_UPLOADS,
                    agent_uploads::DELETE_UPLOAD,
                ],
            ),
            // The saved cues, pads and note settings are data: an AI may read and edit them whether or not Lighting is
            // connected. It can never fire, test, record, release or change the connection (see agent_lights).
            Capability::new("lights", lights, lights_connected, NO_LIGHTS)
                .reads(&[
                    "get_lights_status",
                    agent_lights::GET_CUE_MAP,
                    agent_lights::GET_PADS,
                    agent_lights::GET_SETTINGS,
                ])
                .proposes(scope, &agent_lights::STEPS),
            Capability::new("lightkey", lightkey, lightkey_online, NO_LIGHTS)
                .reads(&["get_lights_status"])
                .also_proposes(
                    scope,
                    if lightkey {
                        &agent_helper_links::STEPS
                    } else {
                        &[]
                    },
                ),
            Capability::new("midi", midi_configured(rt), midi_connected, NO_MIDI)
                .reads(&["get_midi_status"])
                .also_proposes(scope, &agent_connections::STEPS),
            Capability::new(
                "timer",
                true,
                rt.settings.integration_modes.timer_output == TimerOutput::Simulated
                    || pp_connected,
                NO_PP,
            )
            .reads(&["get_overview"]),
        ],
        agent_cannot_do: AGENT_CANNOT_DO,
        agent_must_tell_the_user: [AGENT_MUST_TELL],
    })
}

#[derive(Serialize)]
struct SongSummary {
    id: String,
    title: String,
    duration_seconds: Option<u32>,
    order: u32,
    service_sequence: Option<u32>,
    is_generic: bool,
}
fn song(b: &mut Bounds, s: &Song) -> SongSummary {
    SongSummary {
        id: b.text(&s.id),
        title: b.text(&s.title),
        duration_seconds: s.duration_seconds,
        order: s.order,
        service_sequence: s.service_sequence,
        is_generic: s.is_generic,
    }
}
#[derive(Serialize)]
struct PlanSummary {
    id: String,
    title: String,
    date: NaiveDate,
    service_type: String,
    song_count: usize,
}
fn plan(b: &mut Bounds, p: &ServicePlan) -> PlanSummary {
    PlanSummary {
        id: b.text(&p.id),
        title: b.text(&p.title),
        date: p.date,
        service_type: b.text(&p.service_type),
        song_count: p.songs.len(),
    }
}
#[derive(Serialize)]
struct Timer {
    status: TimerStatus,
    duration_seconds: Option<u32>,
    started_at: Option<DateTime<Utc>>,
    position_seconds: Option<f64>,
    remaining_seconds: Option<u32>,
}
#[derive(Serialize)]
struct Plugin {
    name: String,
    status: PluginStatus,
}
#[derive(Serialize)]
struct Overview {
    health: &'static str,
    header_verdict: &'static str,
    application_status: ApplicationStatus,
    plugins: Vec<Plugin>,
    plan: Option<PlanSummary>,
    now_playing: Option<SongSummary>,
    up_next: Option<SongSummary>,
    timer: Timer,
}

/// The required checks from dashboardReadiness.ts, using server state rather than browser
/// socket status and optional window-only warnings. Do not use this as a live safety gate.
fn header_verdict(rt: &Runtime, state: &ApplicationState, timer_found: bool) -> &'static str {
    let effective = rt.pco.effective();
    let pco_ready = effective.is_configured()
        && effective.service_type_id.is_some()
        && rt.live_service_source() == ServiceSource::PlanningCenter;
    let service_ready = pco_ready
        && state.service_load.status == ServiceLoadStatus::Loaded
        && !state.service_load.is_stale
        && state
            .plan
            .as_ref()
            .is_some_and(|p| Some(p.date) == state.service_load.target_date);
    let has_songs = state.plan.as_ref().is_some_and(|p| !p.songs.is_empty());
    let lengths_ready = service_ready
        && has_songs
        && state.plan.as_ref().is_some_and(|p| {
            p.songs
                .iter()
                .all(|s| s.duration_seconds.is_some_and(|n| n > 0))
        });
    let playback = rt.playback.connection();
    let input_ready =
        rt.settings.integration_modes.midi_source != MidiSource::Simulated && playback.connected;
    use stagepilot_playback::mapping::OrderMode;
    let scan_required = playback.active_source.as_str() == "playback_api"
        && match rt.playback.order_view().0 {
            OrderMode::Learned => false,
            OrderMode::None if rt.playback.config().learn_order => false,
            _ => {
                rt.playback.mapper_stale()
                    || rt.playback.plan_changed()
                    || rt.playback.mapper_view().0.is_empty()
            }
        };
    let presentation_set = pp_configured(rt);
    let presentation_ready =
        presentation_set && state.propresenter_status == ConnectionStatus::Connected;
    if rt.settings_service.degraded().is_some()
        || (service_ready && has_songs && !lengths_ready)
        || (pco_ready && state.planning_center_status == ConnectionStatus::Error)
        || (presentation_set && state.propresenter_status == ConnectionStatus::Error)
        || (presentation_ready && !timer_found)
    {
        "error"
    } else if lengths_ready
        && state.planning_center_status == ConnectionStatus::Connected
        && input_ready
        && !scan_required
        && presentation_ready
        && timer_found
        && state.application_status == ApplicationStatus::Running
    {
        "ready"
    } else {
        "check_system"
    }
}

async fn get_overview(rt: &Runtime, b: &mut Bounds) -> Answer {
    let plugins = rt.plugins.health().await;
    let timer_found = match rt.outputs.propresenter() {
        Some(p) => p.snapshot(false).await.timer_found,
        None => false,
    };
    let s = rt.store.snapshot();
    value(Overview {
        health: if backend_healthy(rt, &s, &plugins) {
            "healthy"
        } else {
            "degraded"
        },
        header_verdict: header_verdict(rt, &s, timer_found),
        application_status: s.application_status,
        plugins: b.list(&plugins, |b, p| Plugin {
            name: b.text(&p.name),
            status: p.status,
        }),
        plan: s.plan.as_ref().map(|p| plan(b, p)),
        now_playing: s.playing_song.as_ref().map(|s| song(b, s)),
        up_next: s.up_next_song.as_ref().map(|s| song(b, s)),
        timer: Timer {
            status: s.timer.status,
            duration_seconds: s.timer.duration_seconds,
            started_at: s.timer.started_at,
            position_seconds: s.timer.position_seconds,
            remaining_seconds: s.timer.remaining_seconds,
        },
    })
}

#[derive(Serialize)]
struct Selection {
    pinned: bool,
    plan_id: Option<String>,
    date: Option<NaiveDate>,
}
#[derive(Serialize)]
struct Item {
    id: String,
    title: String,
    item_type: String,
    sequence: u32,
    duration_seconds: Option<u32>,
}
#[derive(Serialize)]
struct Service {
    plan: PlanSummary,
    service_type_id: Option<String>,
    service_times: Vec<String>,
    duration_source: String,
    source: ServiceSource,
    status: ServiceLoadStatus,
    stale: bool,
    selection: Option<Selection>,
    songs: Vec<SongSummary>,
    other_items: Vec<Item>,
}
async fn get_service_plan(rt: &Runtime, b: &mut Bounds) -> Answer {
    rt.store.with_state(|s| {
        let Some(p) = &s.plan else {
            return absent(NO_PLAN);
        };
        present(Service {
            plan: plan(b, p),
            service_type_id: p.service_type_id.as_deref().map(|id| b.text(id)),
            service_times: b.list(&p.service_times, |b, t| b.text(t)),
            duration_source: b.text(&p.duration_source),
            source: rt.live_service_source(),
            status: s.service_load.status,
            stale: s.service_load.is_stale,
            selection: s.selection.as_ref().map(|s| Selection {
                pinned: s.pinned,
                plan_id: s.plan_id.as_deref().map(|id| b.text(id)),
                date: s.date,
            }),
            songs: b.list(&p.songs, song),
            other_items: b.list(&s.service_load.skipped_items, |b, i| Item {
                id: b.text(&i.item_id),
                title: b.text(&i.title),
                item_type: b.text(&i.item_type),
                sequence: i.sequence,
                duration_seconds: i.duration_seconds,
            }),
        })
    })
}

#[derive(Serialize)]
struct Named {
    id: String,
    name: String,
}
#[derive(Serialize)]
struct ListedPlan {
    id: String,
    title: String,
    date: NaiveDate,
    service_type_id: String,
}
#[derive(Serialize)]
struct Plans {
    source: ServiceSource,
    service_types: Vec<Named>,
    plans: Vec<ListedPlan>,
    upcoming_id: Option<String>,
    pinned_id: Option<String>,
}
async fn list_planning_center_service_types_and_plans(rt: &Runtime, b: &mut Bounds) -> Answer {
    let source = rt.live_service_source();
    let pco = rt.pco.effective();
    if source == ServiceSource::PlanningCenter && !pco.is_configured() {
        return absent(NO_PCO);
    }
    // The setup screen can list service types before the operator picks one. In that
    // case there is no plan picker for a selected type yet, but it is still a valid read.
    let list = if source == ServiceSource::Demo || pco.service_type_id.is_some() {
        let plugin = picker_plugin(rt).ok_or(ToolError::Unavailable)?;
        Some(
            plugin
                .plan_picker()
                .ok_or(ToolError::Unavailable)?
                .upcoming_plans()
                .await
                .map_err(|_| ToolError::Unavailable)?,
        )
    } else {
        None
    };
    let types = if source == ServiceSource::Demo {
        list.iter()
            .flat_map(|list| &list.plans)
            .map(|p| (p.service_type_id.clone(), p.service_type_name.clone()))
            .collect::<BTreeMap<_, _>>()
            .into_iter()
            .collect::<Vec<_>>()
    } else {
        rt.pco
            .setup
            .list_service_types()
            .await
            .map_err(|_| ToolError::Unavailable)?
            .into_iter()
            .map(|t| (t.id, t.name))
            .collect()
    };
    present(Plans {
        source,
        service_types: b.list(&types, |b, (id, name)| Named {
            id: b.text(id),
            name: b.text(name),
        }),
        plans: b.list(
            list.as_ref().map_or(&[], |list| list.plans.as_slice()),
            |b, p| ListedPlan {
                id: b.text(&p.id),
                title: b.text(&p.title),
                date: p.date,
                service_type_id: b.text(&p.service_type_id),
            },
        ),
        upcoming_id: list
            .as_ref()
            .and_then(|list| list.upcoming_id.as_deref())
            .map(|id| b.text(id)),
        pinned_id: list
            .as_ref()
            .and_then(|list| list.pinned_id.as_deref())
            .map(|id| b.text(id)),
    })
}

#[derive(Serialize)]
struct Playback {
    connected: bool,
    active_source: &'static str,
    loading_setlist: bool,
    song_id: Option<i64>,
    position_seconds: Option<f64>,
    playing: Option<bool>,
}
async fn get_playback_status(rt: &Runtime, _: &mut Bounds) -> Answer {
    if !playback_configured(rt) {
        return absent(NO_PLAYBACK);
    }
    let connection = rt.playback.connection();
    let status = rt.playback.status();
    present(Playback {
        connected: connection.playback_api.connected,
        active_source: connection.active_source.as_str(),
        loading_setlist: status.loading_setlist,
        song_id: status.heartbeat.map(|h| h.song_id),
        position_seconds: status.heartbeat.map(|h| h.position),
        playing: status.heartbeat.map(|h| h.playing),
    })
}

#[derive(Serialize)]
struct Setlist {
    id: Option<i64>,
    title: String,
    date: Option<String>,
    song_count: u32,
}
fn setlist(b: &mut Bounds, s: &LibrarySetlist) -> Setlist {
    Setlist {
        id: s.id,
        title: b.text(&s.title),
        date: s.date.as_deref().map(|d| b.text(d)),
        song_count: s.songs,
    }
}
#[derive(Serialize)]
struct LibraryTrack<'a> {
    #[serde(flatten)]
    recording: agent_reads::RecordingRead<'a>,
    bpm: Option<f64>,
    content_id: Option<u64>,
    title: String,
    position: u32,
    countdown_seconds: Option<f64>,
}
fn track<'a>(b: &mut Bounds, s: &'a LibrarySong) -> LibraryTrack<'a> {
    LibraryTrack {
        recording: agent_reads::recording(b, &s.metadata),
        bpm: s.bpm,
        content_id: s.content_id,
        title: b.text(&s.title),
        position: s.position,
        countdown_seconds: s.countdown_length_s,
    }
}
#[derive(Serialize)]
struct MatchedSong<'a> {
    pairing_reason: Option<&'static str>,
    key: String,
    title: String,
    plan_position: u32,
    plan_seconds: Option<u32>,
    status: PlanMatch,
    library: Option<LibraryTrack<'a>>,
}
#[derive(Serialize)]
struct LibraryPlan<'a> {
    state: LibraryState,
    stale: bool,
    setlist: Option<Setlist>,
    songs: Vec<MatchedSong<'a>>,
    playback_only: Vec<LibraryTrack<'a>>,
}
async fn get_playback_library_plan(rt: &Runtime, b: &mut Bounds) -> Answer {
    // The saved address may be empty: StagePilot then uses the Playback address (the same rule as the dashboard).
    let settings = crate::playback_library::effective_settings(rt);
    if !library_configured(&settings) {
        return absent(NO_LIBRARY);
    }
    let loaded = rt.store.with_state(|s| s.plan.clone());
    let p = rt
        .playback_library
        .plan(&settings, loaded.as_ref(), false)
        .await;
    let mut answer = present(LibraryPlan {
        state: p.state,
        stale: p.stale,
        setlist: p.setlist.as_ref().map(|s| setlist(b, s)),
        songs: b.list(&p.songs, |b, s| MatchedSong {
            pairing_reason: s
                .matched_by_planning_center_id
                .then_some("planning_center_song_id"),
            key: b.text(&s.key),
            title: b.text(&s.title),
            plan_position: s.plan_position,
            plan_seconds: s.plan_seconds,
            status: s.status,
            library: s.library.as_ref().map(|s| track(b, s)),
        }),
        playback_only: b.list(&p.playback_only, track),
    })?;
    for (key, total) in [
        ("playback_only", p.playback_only.len()),
        ("songs", p.songs.len()),
    ] {
        agent_reads::fit(&mut answer, key, b);
        let shown = answer[key].as_array().map_or(0, Vec::len);
        if total > shown {
            answer[format!("{key}_note")] = json!(format!("{} more not shown", total - shown));
        }
    }
    Ok(answer)
}

#[derive(Serialize)]
struct Presentation {
    status: ConnectionStatus,
    timer_found: bool,
    timers: Vec<Named>,
    looks: Vec<Named>,
    selected_timer_id: Option<String>,
    current_look_id: Option<String>,
}
async fn get_propresenter_status(rt: &Runtime, b: &mut Bounds) -> Answer {
    if !pp_configured(rt) {
        return absent(NO_PP);
    }
    let Some(plugin) = rt.outputs.propresenter() else {
        return absent(NO_PP);
    };
    let s = plugin.snapshot(false).await;
    present(Presentation {
        status: s.connection_status,
        timer_found: s.timer_found,
        timers: b.list(&s.timers, |b, t| Named {
            id: b.text(&t.id),
            name: b.text(&t.name),
        }),
        looks: b.list(&s.looks, |b, l| Named {
            id: b.text(&l.id),
            name: b.text(&l.name),
        }),
        selected_timer_id: s.selected_timer_id.as_deref().map(|id| b.text(id)),
        current_look_id: s.current_look_id.as_deref().map(|id| b.text(id)),
    })
}

#[derive(Serialize)]
struct Playlist {
    id: String,
    name: String,
    folder: Option<String>,
    headers: Vec<String>,
}
#[derive(Serialize)]
struct Playlists {
    playlists: Vec<Playlist>,
}
async fn list_propresenter_playlists(rt: &Runtime, b: &mut Bounds) -> Answer {
    if !pp_configured(rt) {
        return absent(NO_PP);
    }
    let list = read_playlists(rt)
        .await
        .map_err(|_| ToolError::Unavailable)?;
    present(Playlists {
        playlists: b.list_with_limit(&list, 48, |b, p| Playlist {
            id: b.text(&p.id),
            name: b.text(&p.name),
            folder: p.folder.as_deref().map(|f| b.text(f)),
            headers: b.list_with_limit(&p.headers, 16, |b, h| b.text(h)),
        }),
    })
}

#[derive(Serialize)]
struct AutoPresenter {
    state: FollowState,
    offset_ms: i32,
    song_title: Option<String>,
    section: Option<String>,
    slide: Option<usize>,
}
#[derive(Serialize)]
struct LyricCheckRow {
    title: String,
    state: &'static str,
    text: String,
}

#[derive(Serialize)]
struct LyricCheck {
    lines: u8,
    legacy_import_only: bool,
    running: bool,
    message: String,
    songs: Vec<LyricCheckRow>,
}

async fn get_auto_presenter_status(rt: &Runtime, b: &mut Bounds) -> Answer {
    let settings = rt.settings_service.effective_snapshot_propresenter();
    let mut answer = if !settings.enabled || !settings.presenter_follow.enabled {
        let mut answer = absent(NO_FOLLOW)?;
        answer["offset_ms"] = json!(settings.presenter_follow.offset_ms);
        answer
    } else {
        let s = rt.propresenter_follow.current_status();
        present(AutoPresenter {
            state: s.state,
            offset_ms: settings.presenter_follow.offset_ms,
            song_title: s.song_title.as_deref().map(|s| b.text(s)),
            section: s.section.as_ref().map(|s| b.text(&s.name)),
            slide: s.slide,
        })?
    };
    let check = rt.lyric_lines.status(rt);
    answer["lyric_lines"] = json!(LyricCheck {
        lines: check.lines,
        legacy_import_only: check.legacy_import_only,
        running: check.running,
        message: b.text(check.message),
        songs: b.list_with_limit(&check.songs, 20, |b, row| LyricCheckRow {
            title: b.text(&row.title),
            state: row.state,
            text: b.text(row.text),
        }),
    });
    answer["per_song"] = agent_parity::auto_presenter_songs(rt, b);
    Ok(answer)
}

#[derive(Serialize)]
struct Lightkey {
    link: LightkeyLink,
    replay: bool,
    recording: bool,
}
#[derive(Serialize)]
struct Lights {
    method: LightingMethod,
    status: ConnectionStatus,
    last_cue_at: Option<DateTime<Utc>>,
    lightkey: Option<Lightkey>,
}
async fn get_lights_status(rt: &Runtime, _: &mut Bounds) -> Answer {
    if !lights_configured(rt) {
        return absent(NO_LIGHTS);
    }
    let s = rt.outputs.lights.snapshot(false).await;
    let lightkey = if s.method == LightingMethod::Osc {
        let l = rt.outputs.lights.lightkey_status().await;
        Some(Lightkey {
            link: l.link,
            replay: l.replay,
            recording: l.recording,
        })
    } else {
        None
    };
    present(Lights {
        method: s.method,
        status: s.connection_status,
        last_cue_at: s.last_cue_at,
        lightkey,
    })
}

#[derive(Serialize)]
struct MidiInput {
    name: String,
    selected: bool,
    connected: bool,
}
#[derive(Serialize)]
struct MidiNote {
    timestamp: DateTime<Utc>,
    channel: u8,
    note: u8,
    velocity: u8,
    simulated: bool,
}
#[derive(Serialize)]
struct Midi {
    status: ConnectionStatus,
    channel: u8,
    note: u8,
    selected_input: Option<String>,
    inputs: Vec<MidiInput>,
    recent_notes: Vec<MidiNote>,
}
async fn get_midi_status(rt: &Runtime, b: &mut Bounds) -> Answer {
    if !midi_configured(rt) {
        return absent(NO_MIDI);
    }
    let Some(midi) = rt.outputs.midi() else {
        return absent(NO_MIDI);
    };
    let s = midi.input_snapshot(false).await;
    if !s.enabled || s.selected_input_name.is_none() && s.configured_input_name.is_none() {
        return absent(NO_MIDI);
    }
    let notes = midi.recent_messages().await;
    present(Midi {
        status: rt.store.with_state(|s| s.midi_status),
        channel: s.channel,
        note: s.note,
        selected_input: s.selected_input_name.as_deref().map(|s| b.text(s)),
        inputs: b.list(&s.inputs, |b, i| MidiInput {
            name: b.text(&i.name),
            selected: i.selected,
            connected: i.connected,
        }),
        recent_notes: b.list(&notes, |_, m| MidiNote {
            timestamp: m.timestamp,
            channel: m.channel,
            note: m.note,
            velocity: m.velocity,
            simulated: m.simulated,
        }),
    })
}

#[derive(Serialize)]
struct Presence {
    configured: bool,
}
#[derive(Serialize)]
struct Settings {
    timezone: String,
    service_source: ServiceSource,
    midi_source: MidiSource,
    timer_output: TimerOutput,
    lights_enabled: bool,
    lighting_method: LightingMethod,
    auto_presenter_enabled: bool,
    dashboard_pin: Presence,
    planning_center_sign_in: Presence,
}
async fn get_settings_summary(rt: &Runtime, b: &mut Bounds) -> Answer {
    let pp = rt.settings_service.effective_snapshot_propresenter();
    let sign_in = rt.pco.effective().is_configured();
    let modes = &rt.settings.integration_modes;
    rt.settings_service.with_persistent(|p| {
        value(Settings {
            timezone: b.text(&rt.settings.timezone),
            service_source: rt.live_service_source(),
            midi_source: modes.midi_source,
            timer_output: modes.timer_output,
            lights_enabled: p.lights.enabled,
            lighting_method: p.lights.method,
            auto_presenter_enabled: pp.presenter_follow.enabled,
            dashboard_pin: Presence {
                configured: p.web_dashboard_pin_enabled,
            },
            planning_center_sign_in: Presence {
                configured: sign_in,
            },
        })
    })
}

#[derive(Serialize)]
struct Event {
    kind: String,
    timestamp: DateTime<Utc>,
}
#[derive(Serialize)]
struct Events {
    events: Vec<Event>,
}
async fn get_recent_events(rt: &Runtime, b: &mut Bounds) -> Answer {
    rt.store.with_state(|s| {
        value(Events {
            events: b.list(&s.recent_events, |b, e| Event {
                kind: b.text(&e.event_type),
                timestamp: e.timestamp,
            }),
        })
    })
}
