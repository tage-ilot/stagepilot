//! The Playback input plugin: port of `plugins/playback_api/plugin.py` (`PlaybackInputPlugin`),
//! as a supervised plugin of `stagepilot-core`'s [`PluginManager`].
//!
//! It owns the connection lifecycle (client start/stop/reconfigure), normalises what Playback
//! sends into [`Observation`]s, lets the source arbiter decide whether the Playback API or MIDI
//! drives StagePilot, executes the mapped action through the arbitrated dispatcher, and publishes
//! `connection.changed` onto the event bus. Scanning, song-order discovery and the settings it
//! persists are here too; the HTTP routes that call them are a later card.
//!
//! Differences from Python that are on purpose (see `docs/archive/rust-migration/phase3b.md`):
//! * Python's `MidiPlaybackPlugin` wrapper (`midi_source = real`) is the MIDI input plugin in `stagepilot-midi`;
//!   this plugin only exposes [`PlaybackPlugin::set_midi_connected`] and
//!   [`PlaybackPlugin::midi_guard`] for it to plug into.
//! * Planning Center length writing is its own service; this plugin only exposes the
//!   `lengths_running` flag it needs ([`PlaybackPlugin::set_lengths_running`]).
//! * Mapper decisions are synchronous (state is a snapshot read), so the Python "re-check the
//!   generation after the await" steps collapse into one atomic decision.

use crate::arbiter::{
    monotonic_clock, ActionDispatcher, ActionName as PbAction, ActionOutcome as PbOutcome,
    ArbitratedDispatcher, PlaybackConnection, PlaybackSourceArbiter, Source, StateView, TimerCall,
};
use crate::client::{ConnectionOptions, PlaybackClient, PlaybackStatus};
use crate::discovery::{discover_song_order, DiscoveryError, DiscoveryOptions};
use crate::find::{
    scan_network, CancelToken, ScanCandidate, ScanHooks, ScanOutcome, ScanReport, SystemNetwork,
    DEFAULT_TIMEOUT, SCAN_BLOCK_DETAIL,
};
use crate::library_order::LibraryOrder;
use crate::mapping::{LearnedSong, Mapper, Observation, OrderMode, Plan};
use crate::normalizer::{Heartbeat, PlaybackEvent, SetlistId};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use stagepilot_core::bus::EventBus;
use stagepilot_core::config::{
    LightsSettings, MidiSource, OrderSource, PlaybackApiSettings, SetlistId as CfgSetlistId,
};
use stagepilot_core::events::{new_event, EventPayload, EventType, Integration};
use stagepilot_core::plugin::Plugin;
use stagepilot_core::settings::{
    with_changes, PersistentSettings, SettingsFileError, SettingsService,
};
use stagepilot_core::state::{ConnectionStatus, PluginHealth, PluginStatus, ServicePlan};
use stagepilot_core::state_service::{SongClock, StateService};
use stagepilot_core::store::StateStore;
use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio::task::JoinHandle;

pub const PLUGIN_NAME: &str = "playback_api";
pub const PLUGIN_VERSION: &str = "0.1.0";
pub const NOT_FOUND_REASON: &str = "Couldn't find Playback. Check that Playback is open, Remote Connections is on, and both computers are on the same network.";
pub const UNREACHABLE_REASON: &str =
    "Looking for Playback… If it stays offline, turn on Remote Connections.";
/// Opens the macOS Local Network privacy pane.
pub const LOCAL_NETWORK_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork";
const QUEUE_CAPACITY: usize = 64;
const HISTORY_CAPACITY: usize = 100;
const LOG_CAPACITY: usize = 200;
const TICK: Duration = Duration::from_millis(50);
/// The `reason` of the stop StagePilot derives from heartbeats that say Playback is not playing.
pub const NOT_PLAYING_REASON: &str = "not-playing";

/// Plain-language message and ONE concrete next step per scan failure class.
pub fn scan_message(error_class: &str) -> String {
    match error_class {
        "permission_denied" => format!(
            "{SCAN_BLOCK_DETAIL}. Quit StagePilot, open System Settings > Privacy & Security > Local Network, turn StagePilot off and on again, then reopen StagePilot and scan again."
        ),
        "no_route" => "This computer has no route to that address. Check that it is on the same Wi-Fi or network as Playback.".into(),
        "refused" => "That computer answered, but Playback isn't accepting connections. In Playback, turn on Remote Connections.".into(),
        "timed_out" => "Nothing answered in time. Check the address and that Playback is open on that computer.".into(),
        "not_playback" => "Something answered, but it didn't behave like Playback. Check the address, and that Remote Connections is on in Playback.".into(),
        "invalid_address" => "That isn't a valid address. Enter a computer name or an address like 192.0.2.10.".into(),
        _ => "Something unexpected went wrong while scanning. Copy the diagnostic details.".into(),
    }
}

static RECENT_LOG: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// INFO log plus a bounded in-memory copy for the diagnostics bundle.
pub fn playback_log(event: &str, fields: Value) {
    let mut line = json!({ "event": event });
    if let (Some(a), Some(b)) = (line.as_object_mut(), fields.as_object()) {
        for (k, v) in b {
            a.insert(k.clone(), v.clone());
        }
    }
    let text = line.to_string();
    tracing::info!(target: "playback", "{text}");
    let mut log = RECENT_LOG.lock().unwrap_or_else(|p| p.into_inner());
    log.push_back(text);
    while log.len() > LOG_CAPACITY {
        log.pop_front();
    }
}

pub fn recent_log() -> Vec<String> {
    RECENT_LOG
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .cloned()
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Python-compatible keys (`json.dumps` default separators and ASCII escaping)
// ---------------------------------------------------------------------------------------------

fn py_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `json.dumps(value)` for the shapes the scan/applied keys use.
fn py_dumps(v: &Value) -> String {
    match v {
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(py_dumps).collect::<Vec<_>>().join(", ")
        ),
        Value::String(s) => py_str(s),
        other => other.to_string(),
    }
}

/// Identity of the plan the scanned lengths were measured for (not its durations).
pub fn plan_key(plan: &ServicePlan) -> String {
    py_dumps(&json!([
        plan.service_type_id,
        plan.id,
        plan.songs.iter().map(|s| s.id.clone()).collect::<Vec<_>>()
    ]))
}

/// The parts of a saved scan key (`scan_key`): the update category, the service type, the plan and its song ids in order.
struct ScanKey {
    category: Value,
    service_type: Value,
    plan_id: String,
    ids: Vec<String>,
}

fn parse_scan_key(key: &str) -> Option<ScanKey> {
    let outer: Value = serde_json::from_str(key).ok()?;
    let outer = outer.as_array()?;
    let inner: Value = serde_json::from_str(outer.get(1)?.as_str()?).ok()?;
    let inner = inner.as_array()?;
    Some(ScanKey {
        category: outer.first()?.clone(),
        service_type: inner.first()?.clone(),
        plan_id: inner.get(1)?.as_str()?.to_string(),
        ids: inner
            .get(2)?
            .as_array()?
            .iter()
            .map(|v| v.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>()?,
    })
}

fn isoformat(at: DateTime<Utc>) -> String {
    let micros = at.timestamp_subsec_micros();
    let base = at.format("%Y-%m-%dT%H:%M:%S");
    if micros == 0 {
        format!("{base}+00:00")
    } else {
        format!("{base}.{micros:06}+00:00")
    }
}

fn to_cfg(id: &SetlistId) -> CfgSetlistId {
    match id {
        SetlistId::Int(i) => CfgSetlistId::Int(*i),
        SetlistId::Str(s) => CfgSetlistId::Text(s.clone()),
    }
}

fn from_cfg(id: &CfgSetlistId) -> SetlistId {
    match id {
        CfgSetlistId::Int(i) => SetlistId::Int(*i),
        CfgSetlistId::Text(s) => SetlistId::Str(s.clone()),
    }
}

// ---------------------------------------------------------------------------------------------
// Errors, snapshots
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaybackError {
    /// The operator must resolve a live-state conflict first (Python `DiscoveryConflict`).
    Conflict(String),
    /// Rejected input (Python `ValueError`).
    Invalid(String),
    /// The settings file could not be written.
    Save(String),
}

impl From<SettingsFileError> for PlaybackError {
    fn from(error: SettingsFileError) -> Self {
        Self::Save(error.to_string())
    }
}

/// The measured lengths belong to a setlist that is gone.
fn forget_lengths(config: &mut PlaybackApiSettings) {
    config.song_lengths = vec![];
    config.lengths_measured_at = None;
}

impl std::fmt::Display for PlaybackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlaybackError::Conflict(m) | PlaybackError::Invalid(m) | PlaybackError::Save(m) => {
                f.write_str(m)
            }
        }
    }
}

impl std::error::Error for PlaybackError {}

fn conflict<T>(message: &str) -> Result<T, PlaybackError> {
    Err(PlaybackError::Conflict(message.to_string()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanState {
    Idle,
    Scanning,
    Found,
    NotFound,
}

impl ScanState {
    pub fn as_str(self) -> &'static str {
        match self {
            ScanState::Idle => "idle",
            ScanState::Scanning => "scanning",
            ScanState::Found => "found",
            ScanState::NotFound => "not_found",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoveryState {
    Idle,
    Running,
    Failed,
    Done,
}

impl DiscoveryState {
    pub fn as_str(self) -> &'static str {
        match self {
            DiscoveryState::Idle => "idle",
            DiscoveryState::Running => "running",
            DiscoveryState::Failed => "failed",
            DiscoveryState::Done => "done",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScanSnapshot {
    pub state: ScanState,
    pub candidates: Vec<ScanCandidate>,
    pub reason: Option<String>,
    pub current: usize,
    pub total: usize,
    pub phase: Option<String>,
    pub error_class: Option<String>,
    pub typed: bool,
    pub elapsed: f64,
    pub last_scan: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct DiscoverySnapshot {
    pub state: DiscoveryState,
    pub progress: usize,
    pub song: usize,
    pub total: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MonitorEntry {
    pub event: PlaybackEvent,
    pub discovery: bool,
    pub at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------------------------
// Seams for tests
// ---------------------------------------------------------------------------------------------

pub type Observer = Arc<dyn Fn(&PlaybackStatus, &[PlaybackEvent]) + Send + Sync>;
pub type ClientFactory =
    Arc<dyn Fn(ConnectionOptions, Observer) -> Result<PlaybackClient, String> + Send + Sync>;

pub fn default_client_factory() -> ClientFactory {
    Arc::new(|options, observer| {
        PlaybackClient::start(options, Some(observer)).map_err(|e| e.to_string())
    })
}

/// The network scan, replaceable in tests.
pub trait Scanner: Send + Sync {
    fn scan(
        &self,
        host: Option<String>,
        port: u16,
        hooks: ScanHooks,
    ) -> Pin<Box<dyn Future<Output = ScanReport> + Send>>;
}

pub struct SystemScanner;

impl Scanner for SystemScanner {
    fn scan(
        &self,
        host: Option<String>,
        port: u16,
        hooks: ScanHooks,
    ) -> Pin<Box<dyn Future<Output = ScanReport> + Send>> {
        Box::pin(async move {
            scan_network(
                &SystemNetwork,
                host.as_deref(),
                port,
                true,
                DEFAULT_TIMEOUT,
                &hooks,
            )
            .await
        })
    }
}

/// A test seam: called with each observation just before its plan runs; a returned future is
/// awaited first (a test makes it never finish to stand in for a hung downstream step).
#[doc(hidden)]
pub type DispatchHook =
    Arc<dyn Fn(&Observation) -> Option<Pin<Box<dyn Future<Output = ()> + Send>>> + Send + Sync>;

/// How long the consumer of Playback events may spend on each thing it awaits, and when the
/// watchdog steps in. The defaults are the operator-facing values; tests shorten them.
#[derive(Debug, Clone, Copy)]
pub struct ConsumerLimits {
    /// Waiting for the dispatch lock (held by a reconfigure or stop in progress).
    pub lock_wait: Duration,
    /// Publishing the Playback connection before an item runs.
    pub connection_step: Duration,
    /// One queued item from start to finish (the mapper's action and everything it awaits).
    pub item_timeout: Duration,
    /// The watchdog's period.
    pub watchdog_interval: Duration,
    /// No item finished for this long while items wait: the watchdog recovers the consumer.
    pub stall_after: Duration,
    /// Playback reports "not playing" this long while the timer runs: stop the timer.
    pub not_playing_stop_after: Duration,
    /// Items slower than this are logged at INFO.
    pub slow_item: Duration,
}

impl Default for ConsumerLimits {
    fn default() -> Self {
        Self {
            lock_wait: Duration::from_secs(10),
            connection_step: Duration::from_secs(5),
            item_timeout: Duration::from_secs(25),
            watchdog_interval: Duration::from_secs(1),
            stall_after: Duration::from_secs(30),
            not_playing_stop_after: Duration::from_secs(10),
            slow_item: Duration::from_secs(2),
        }
    }
}

#[derive(Clone)]
pub struct PluginOptions {
    pub client_factory: ClientFactory,
    pub scanner: Arc<dyn Scanner>,
    pub step_timeout: Duration,
    pub max_steps: usize,
    pub consumer: ConsumerLimits,
    #[doc(hidden)]
    pub dispatch_hook: Option<DispatchHook>,
}

impl Default for PluginOptions {
    fn default() -> Self {
        Self {
            client_factory: default_client_factory(),
            scanner: Arc::new(SystemScanner),
            step_timeout: Duration::from_secs(5),
            max_steps: 200,
            consumer: ConsumerLimits::default(),
            dispatch_hook: None,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Adapters from the core state service
// ---------------------------------------------------------------------------------------------

pub struct CoreDispatcher(StateService);

impl CoreDispatcher {
    pub fn new(service: StateService) -> Self {
        Self(service)
    }
}

fn outcome(o: stagepilot_core::state_service::ActionOutcome) -> PbOutcome {
    PbOutcome::new(o.accepted, o.message)
}

impl ActionDispatcher for CoreDispatcher {
    async fn dispatch(&self, action: PbAction, source: &str) -> PbOutcome {
        match stagepilot_core::events::ActionName::parse(action.as_str()) {
            Some(a) => outcome(self.0.dispatch(a, source).await),
            None => PbOutcome::new(false, "unknown action"),
        }
    }
    async fn dispatch_song_position(&self, position: i64, source: &str) -> PbOutcome {
        outcome(self.0.dispatch_song_position(position, source).await)
    }
    async fn timer(&self, call: TimerCall, source: &str) -> PbOutcome {
        outcome(match call {
            TimerCall::Resume(s) => self.0.resume_timer_at(s, source).await,
            TimerCall::Seek(s) => self.0.seek_timer(s, source).await,
            TimerCall::Stop(s) => self.0.stop_timer_at(s, source).await,
        })
    }
}

pub struct CoreState(StateStore);

impl CoreState {
    pub fn new(store: StateStore) -> Self {
        Self(store)
    }
}

impl StateView for CoreState {
    async fn current_song_index(&self) -> Option<i64> {
        self.0.snapshot().current_song_index.map(|i| i as i64)
    }
}

// ---------------------------------------------------------------------------------------------
// The plugin
// ---------------------------------------------------------------------------------------------

enum Item {
    Connection,
    /// The observation and when its heartbeat was received.
    Observation(Observation, DateTime<Utc>),
}

/// How old Playback's last word on the song may be to be believed when the timer is brought back in line (seconds).
const PLAYBACK_VIEW_MAX_AGE_S: f64 = 10.0;

impl Item {
    fn song_id(&self) -> Option<i64> {
        match self {
            Item::Connection => None,
            Item::Observation(o, _) => o.event.song_id,
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Item::Connection => "connection",
            Item::Observation(..) => "observation",
        }
    }
}

/// What the consumer is doing, for the watchdog and the logs.
struct Progress {
    step: &'static str,
    song_id: Option<i64>,
    /// When the consumer last finished (or gave up on) an item.
    last_done: Instant,
    /// The task running the current item, so the watchdog can drop a stuck step.
    item_task: Option<tokio::task::AbortHandle>,
}

/// Counters for the consumer's own recoveries (tests and diagnostics).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsumerStats {
    pub step_timeouts: u64,
    pub watchdog_recoveries: u64,
    pub slow_items: u64,
    pub not_playing_stops: u64,
}

fn plan_step(plan: &Plan) -> &'static str {
    match plan {
        Plan::Stop => "stop_timer",
        Plan::StopAt(_) => "stop_timer_at",
        Plan::Restart => "restart_current",
        Plan::Position(_) => "start_song_position",
        Plan::ResumeAt(_) => "resume_timer_at",
        Plan::SeekTo(_) => "seek_timer",
    }
}

struct Shared {
    midi_source: MidiSource,
    config: PlaybackApiSettings,
    mapper: Mapper,
    client: Option<Arc<PlaybackClient>>,
    queue: VecDeque<(u64, Item, Instant)>,
    history: VecDeque<MonitorEntry>,
    generation: u64,
    running: bool,
    active: bool,
    connection: bool,
    heartbeat: Option<Heartbeat>,
    loading_setlist: bool,
    seen_serial: u64,
    drift: crate::resync::DriftWatch,
    published: Option<(bool, String)>,
    ownership_revision: u64,
    consumer: Option<JoinHandle<()>>,
    ticker: Option<JoinHandle<()>>,
    watchdog: Option<JoinHandle<()>>,
    progress: Progress,
    stats: ConsumerStats,
    /// Since when the heartbeats say Playback is not playing (None while it plays).
    not_playing_since: Option<Instant>,
    // scan
    scan: ScanSnapshot,
    scan_started_at: Option<Instant>,
    scan_cancel: CancelToken,
    scan_task: Option<JoinHandle<()>>,
    // discovery
    discovery: DiscoveryState,
    discovery_total: usize,
    discovery_error: Option<String>,
    discovery_cancel: CancelToken,
    discovery_abort: Option<tokio::task::AbortHandle>,
    /// Why the Library Link's order is not in use, as one plain line (information only).
    library_note: Option<String>,
    /// Where the song is between heartbeats (see `anchor`): the earliest signal of a start or a seek.
    tracker: crate::anchor::PositionTracker,
}

struct Inner {
    bus: EventBus,
    store: StateStore,
    state_service: StateService,
    settings: Arc<SettingsService>,
    options: PluginOptions,
    arbiter: Arc<Mutex<PlaybackSourceArbiter>>,
    dispatcher: ArbitratedDispatcher<CoreDispatcher, CoreState>,
    shared: Arc<Mutex<Shared>>,
    wake: Notify,
    lifecycle: AsyncMutex<()>,
    dispatch_lock: AsyncMutex<()>,
    connection_lock: AsyncMutex<()>,
    discovery_run: AsyncMutex<()>,
    lengths_running: AtomicBool,
    progress: Arc<AtomicUsize>,
    song: Arc<AtomicUsize>,
    /// StagePilot is about to read this plan again after writing to it (a reorder): until the time, a change of only the
    /// ORDER of the same songs is its own write, not a different plan.
    follow_reload: Mutex<Option<(String, Instant)>>,
}

/// Ends a discovery whatever happens to its task. If the task finished normally the state is
/// already `Done` or `Failed` and only the mapper is released; if it panicked, was aborted or the
/// runtime shut down, the state would otherwise stay `Running` for good and refuse every later
/// scan, so it is set to `Failed` with a plain-language reason.
struct DiscoveryGuard {
    shared: Arc<Mutex<Shared>>,
    /// Set under the state lock together with the final state, so a later scan that has
    /// already started is never touched by this guard's drop.
    finished: bool,
}

impl Drop for DiscoveryGuard {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let mut s = lock(&self.shared);
        if s.discovery == DiscoveryState::Running {
            s.discovery = DiscoveryState::Failed;
            s.discovery_error = Some(
                "Song order discovery stopped before it finished; no result saved. \
                 Check Playback selection."
                    .into(),
            );
        }
        s.mapper.set_discovery(false);
        s.discovery_abort = None;
    }
}

/// The Playback input plugin. Cheap to clone; clones share one plugin.
#[derive(Clone)]
pub struct PlaybackPlugin {
    inner: Arc<Inner>,
}

fn fresh_scan() -> ScanSnapshot {
    ScanSnapshot {
        state: ScanState::Idle,
        candidates: vec![],
        reason: None,
        current: 0,
        total: 0,
        phase: None,
        error_class: None,
        typed: false,
        elapsed: 0.0,
        last_scan: None,
    }
}

impl PlaybackPlugin {
    pub fn new(
        bus: EventBus,
        store: StateStore,
        state_service: StateService,
        settings: Arc<SettingsService>,
        options: PluginOptions,
    ) -> Self {
        let effective = settings.effective_snapshot();
        let selected = effective.integration_modes.midi_source == MidiSource::PlaybackApi;
        let mut mapper = Mapper::new();
        mapper.set_learning(effective.playback_api.learn_order);
        let saved = &effective.playback_api;
        if !saved.song_order.is_empty() {
            if let Some(version) = saved.captured_version {
                let _ = mapper.install_order(
                    &saved.song_order,
                    version,
                    saved.setlist_id.as_ref().map(from_cfg),
                );
                mapper.set_skips(&saved.skipped_song_ids, &saved.skipped_plan_song_ids);
                mapper.set_pairs(&saved.paired_song_ids);
            }
        }
        let mut arbiter = PlaybackSourceArbiter::new(monotonic_clock());
        arbiter.midi_allowed = !selected;
        let arbiter = Arc::new(Mutex::new(arbiter));
        let shared = Arc::new(Mutex::new(Shared {
            midi_source: effective.integration_modes.midi_source,
            config: effective.playback_api.clone(),
            mapper,
            client: None,
            queue: VecDeque::new(),
            history: VecDeque::new(),
            generation: 0,
            running: false,
            active: false,
            connection: false,
            heartbeat: None,
            loading_setlist: false,
            seen_serial: 0,
            drift: crate::resync::DriftWatch::default(),
            published: None,
            ownership_revision: 0,
            consumer: None,
            ticker: None,
            watchdog: None,
            progress: Progress {
                step: "idle",
                song_id: None,
                last_done: Instant::now(),
                item_task: None,
            },
            stats: ConsumerStats::default(),
            not_playing_since: None,
            scan: fresh_scan(),
            scan_started_at: None,
            scan_cancel: CancelToken::new(),
            scan_task: None,
            discovery: DiscoveryState::Idle,
            discovery_total: 0,
            discovery_error: None,
            discovery_cancel: CancelToken::new(),
            discovery_abort: None,
            library_note: None,
            tracker: crate::anchor::PositionTracker::default(),
        }));
        let mut dispatcher = ArbitratedDispatcher::new(
            arbiter.clone(),
            CoreDispatcher::new(state_service.clone()),
            CoreState::new(store.clone()),
        );
        // Where Playback's song stands, for the timer after ProPresenter comes back (BUILD-22C): only a recent view counts.
        let s = shared.clone();
        state_service.set_playback_probe(Some(Arc::new(move || {
            let s = lock(&s);
            if !s.active {
                return None;
            }
            s.tracker
                .moment(Instant::now())
                .filter(|m| m.age_s <= PLAYBACK_VIEW_MAX_AGE_S)
                .map(|m| stagepilot_core::state_service::PlaybackNow {
                    playing: m.playing,
                    position_seconds: m.position,
                })
        })));
        let s = shared.clone();
        dispatcher.suppressed = Box::new(move || lock(&s).mapper.discovery);
        let s = shared.clone();
        dispatcher.api_mapping_revision = Box::new(move || lock(&s).mapper.revision() as i64);
        Self {
            inner: Arc::new(Inner {
                bus,
                store,
                state_service,
                settings,
                options,
                arbiter,
                dispatcher,
                shared,
                wake: Notify::new(),
                lifecycle: AsyncMutex::new(()),
                dispatch_lock: AsyncMutex::new(()),
                connection_lock: AsyncMutex::new(()),
                discovery_run: AsyncMutex::new(()),
                lengths_running: AtomicBool::new(false),
                progress: Arc::new(AtomicUsize::new(0)),
                song: Arc::new(AtomicUsize::new(0)),
                follow_reload: Mutex::new(None),
            }),
        }
    }

    // ---- read side (for the routes card) ----------------------------------------------------

    pub fn selected(&self) -> bool {
        self.inner.selected()
    }

    pub fn status(&self) -> PlaybackStatus {
        self.inner.status()
    }

    /// Connect to Playback now rather than at the next one-second retry, when it is not connected (the Library Link has just
    /// switched on Playback's Remote Connections). Nothing happens when Playback is connected or not in use.
    pub fn retry_connection(&self) {
        let client = lock(&self.inner.shared).client.clone();
        if let Some(client) = client {
            client.retry_now();
        }
    }

    /// Where Playback's song is right now: the newest of the last heartbeat and the transport and seek events that came after it,
    /// moved on while it plays. `None` without a connection or a song. See `anchor`.
    pub fn moment(&self) -> Option<crate::anchor::Moment> {
        let s = lock(&self.inner.shared);
        if !s.active {
            return None;
        }
        s.tracker.moment(Instant::now())
    }

    /// How long Playback's heartbeats have continuously said it is not playing, for Lyrics Bus changes.
    /// A dropped connection or loading setlist breaks the observation; time spent disconnected does not count as quiet.
    pub fn stopped_for(&self) -> Option<Duration> {
        let s = lock(&self.inner.shared);
        let heartbeat = s.heartbeat?;
        if heartbeat.playing || !s.active || !s.connection || s.loading_setlist {
            return None;
        }
        s.not_playing_since
            .map(|since| Instant::now().duration_since(since))
    }

    pub fn connection(&self) -> PlaybackConnection {
        self.inner.connection().0
    }

    /// The one plain sentence the frontend shows (never composed client-side).
    pub fn connection_reason(&self) -> String {
        self.inner.connection().1
    }

    /// How often the consumer had to drop a stuck step, be recovered by the watchdog, or ran
    /// slow (information for diagnostics and tests).
    pub fn consumer_stats(&self) -> ConsumerStats {
        lock(&self.inner.shared).stats
    }

    pub fn events(&self) -> Vec<MonitorEntry> {
        lock(&self.inner.shared).history.iter().cloned().collect()
    }

    pub fn scan_snapshot(&self) -> ScanSnapshot {
        let mut s = lock(&self.inner.shared);
        if s.scan.state == ScanState::Scanning {
            if let Some(started) = s.scan_started_at {
                s.scan.elapsed = started.elapsed().as_secs_f64();
            }
        }
        s.scan.clone()
    }

    pub fn discovery_snapshot(&self) -> DiscoverySnapshot {
        let s = lock(&self.inner.shared);
        DiscoverySnapshot {
            state: s.discovery,
            progress: self.inner.progress.load(Ordering::SeqCst),
            song: self.inner.song.load(Ordering::SeqCst),
            total: s.discovery_total,
            error: s.discovery_error.clone(),
        }
    }

    /// The saved playback settings as the running plugin sees them.
    pub fn config(&self) -> PlaybackApiSettings {
        lock(&self.inner.shared).config.clone()
    }

    /// Where the song pairing comes from, the learned pairings and the operator note.
    pub fn order_view(&self) -> (OrderMode, Vec<LearnedSong>, Option<String>) {
        let plan_songs = self
            .inner
            .store
            .snapshot()
            .plan
            .map_or(0, |p| p.songs.len());
        let s = lock(&self.inner.shared);
        (
            s.mapper.order_mode(),
            s.mapper.learned_songs(),
            s.mapper.learned_note(plan_songs),
        )
    }

    /// Where the saved order came from, for the status: `library`, `scan`, `learned` or `none`. A
    /// saved order with no recorded source is a scan.
    pub fn order_source(&self) -> &'static str {
        let s = lock(&self.inner.shared);
        match s.mapper.order_mode() {
            OrderMode::Scanned => match s.config.order_source {
                Some(OrderSource::Library) => "library",
                _ => "scan",
            },
            OrderMode::Learned => "learned",
            OrderMode::None => "none",
        }
    }

    /// The one plain line saying why the Library Link's order is not used, when it is not.
    pub fn library_note(&self) -> Option<String> {
        lock(&self.inner.shared).library_note.clone()
    }

    pub fn set_library_note(&self, note: Option<String>) {
        lock(&self.inner.shared).library_note = note;
    }

    /// What the Library Link's order is decided from on the Playback side: whether the API is
    /// connected, its latest heartbeat and whether it is still loading a setlist.
    pub fn library_evidence(&self) -> (bool, Option<Heartbeat>, bool) {
        let connected = self
            .inner
            .with_arbiter(|a| a.snapshot().playback_api.connected);
        let s = lock(&self.inner.shared);
        (connected && s.active, s.heartbeat, s.loading_setlist)
    }

    /// The skips saved in Song arrangement (Playback songs by number, plan songs by id): the pairing the
    /// countdown uses is read with them.
    pub fn saved_skips(&self) -> (Vec<i64>, Vec<String>) {
        let s = lock(&self.inner.shared);
        (
            s.config.skipped_song_ids.clone(),
            s.config.skipped_plan_song_ids.clone(),
        )
    }

    /// The plan songs the person paired with a Playback song by hand (plan song id -> Playback song number): the
    /// pair map the countdown, the lengths and the Library order check all read first.
    pub fn saved_pairs(&self) -> BTreeMap<String, i64> {
        lock(&self.inner.shared).config.paired_song_ids.clone()
    }

    /// The API is selected, enabled and has a client: the only time an order is worth deciding.
    pub fn wants_library_order(&self) -> bool {
        let s = lock(&self.inner.shared);
        s.midi_source == MidiSource::PlaybackApi && s.config.enabled
    }

    pub fn mapper_stale(&self) -> bool {
        lock(&self.inner.shared).mapper.stale
    }

    /// The mapper's scanned song order and captured setlist version.
    pub fn mapper_view(&self) -> (Vec<i64>, Option<i64>) {
        let s = lock(&self.inner.shared);
        (s.mapper.song_order.clone(), s.mapper.captured_version)
    }

    /// Publish `connection.changed` if the connection state changed (the status routes do this
    /// before they read).
    pub async fn publish_connection(&self) {
        self.inner.publish_connection().await;
    }

    pub fn mapper_revision(&self) -> u64 {
        lock(&self.inner.shared).mapper.revision()
    }

    // ---- MIDI / Planning Center seams -------------------------------------------------------

    pub async fn set_midi_connected(&self, connected: bool) {
        self.inner.with_arbiter(|a| a.midi_connected = connected);
        self.inner.publish_connection().await;
    }

    /// Why a MIDI action must be ignored right now, if it must (Python `_midi_guard`).
    pub fn midi_guard(&self) -> Option<String> {
        if lock(&self.inner.shared).discovery == DiscoveryState::Running {
            return Some("ignored: song order discovery active".into());
        }
        if self.inner.selected() {
            return Some("ignored: MIDI is not the selected connection method".into());
        }
        if self.inner.with_arbiter(|a| a.snapshot().active_source) == Source::PlaybackApi {
            return Some("ignored: Playback API active".into());
        }
        None
    }

    /// The current ownership revision (Python `ownership_revision`).
    pub fn ownership_revision(&self) -> u64 {
        self.inner.with_arbiter(|a| {
            a.snapshot();
            a.revision
        })
    }

    pub fn set_lengths_running(&self, running: bool) {
        self.inner.lengths_running.store(running, Ordering::SeqCst);
    }

    // ---- plan keys --------------------------------------------------------------------------

    /// True when the loaded plan or update category differs from what was scanned.
    pub fn plan_changed(&self) -> bool {
        let saved = lock(&self.inner.shared).config.scan_plan_key.clone();
        let current = self
            .inner
            .scan_key(self.inner.store.snapshot().plan.as_ref());
        match (saved, current) {
            (Some(a), Some(b)) if a != b => !self.follow_own_reorder(&a, b),
            _ => false,
        }
    }

    /// StagePilot is about to read `plan_id` again because it wrote to it. If that plan is the one the scan was made for and
    /// the scan is still current, a change of only the ORDER of its songs within the next minute is StagePilot's own reorder:
    /// the scan (Playback's order and the song lengths) stays valid and follows it. Anything else still reads as a changed plan.
    pub fn follow_next_reload(&self, plan_id: &str) {
        let saved = lock(&self.inner.shared).config.scan_plan_key.clone();
        let follow = saved
            .as_deref()
            .and_then(parse_scan_key)
            .is_some_and(|k| k.plan_id == plan_id)
            && !self.plan_changed();
        *lock(&self.inner.follow_reload) = follow.then(|| {
            (
                plan_id.to_string(),
                Instant::now() + Duration::from_secs(60),
            )
        });
    }

    /// True (and the saved key now names the new order) when `current` differs from `saved` only by the order of the same
    /// songs of the plan `follow_next_reload` was told about.
    fn follow_own_reorder(&self, saved: &str, current: String) -> bool {
        let Some(plan_id) = lock(&self.inner.follow_reload)
            .as_ref()
            .filter(|(_, until)| Instant::now() < *until)
            .map(|(id, _)| id.clone())
        else {
            return false;
        };
        let (Some(was), Some(now)) = (parse_scan_key(saved), parse_scan_key(&current)) else {
            return false;
        };
        let mut was_ids = was.ids.clone();
        let mut now_ids = now.ids.clone();
        was_ids.sort();
        now_ids.sort();
        if was.plan_id != plan_id
            || now.plan_id != plan_id
            || was.category != now.category
            || was.service_type != now.service_type
            || was_ids != now_ids
        {
            return false;
        }
        if self
            .inner
            .note(|config| config.scan_plan_key = Some(current.clone()))
            .is_err()
        {
            return false;
        }
        // One reload, one follow: a later change of the order is somebody else's.
        *lock(&self.inner.follow_reload) = None;
        true
    }

    pub fn scan_plan_is_current(&self) -> bool {
        !self.plan_changed()
    }

    fn applied_key(&self, plan_id: &str) -> Option<String> {
        let captured = lock(&self.inner.shared).config.captured_at?;
        Some(py_dumps(&json!([isoformat(captured), plan_id])))
    }

    /// Remember (persistently) that this scan's lengths were fully written to this plan.
    pub fn mark_lengths_applied(&self, plan_id: &str) -> Result<(), PlaybackError> {
        let Some(key) = self.applied_key(plan_id) else {
            return Ok(());
        };
        self.inner
            .note(|config| config.lengths_applied_key = Some(key.clone()))
    }

    /// Remember (persistently) which Planning Center category the length update targets.
    /// The Playback status and the scan key use it straight away (Python `choose_length_category`).
    pub fn set_update_service_type(&self, service_type_id: &str) -> Result<(), PlaybackError> {
        self.inner.note(|config| {
            config.planning_center_update_service_type_id = Some(service_type_id.to_string());
        })
    }

    pub fn lengths_applied(&self) -> bool {
        let Some(plan) = self.inner.store.snapshot().plan else {
            return false;
        };
        let saved = lock(&self.inner.shared).config.lengths_applied_key.clone();
        saved.is_some() && saved == self.applied_key(&plan.id)
    }

    // ---- settings ---------------------------------------------------------------------------

    /// Save settings the operator edited and apply them (Python `save_settings`).
    pub async fn save_settings(&self, settings: PersistentSettings) -> Result<(), PlaybackError> {
        let base = self.inner.settings.general_snapshot();
        self.change_settings(base, settings).await
    }

    /// [`Self::save_settings`] for settings made from `base` a moment ago: only what they changed is saved, so a save that
    /// landed in between is kept.
    pub async fn change_settings(
        &self,
        mut base: PersistentSettings,
        mut settings: PersistentSettings,
    ) -> Result<(), PlaybackError> {
        let _life = self.inner.lifecycle.lock().await;
        self.inner.check_idle()?;
        let old = &base.playback_api;
        let new = &settings.playback_api;
        if (
            &new.song_order,
            new.captured_version,
            new.captured_at,
            &new.setlist_id,
            &new.song_lengths,
            new.lengths_measured_at,
            new.discovery_duration_seconds,
        ) != (
            &old.song_order,
            old.captured_version,
            old.captured_at,
            &old.setlist_id,
            &old.song_lengths,
            old.lengths_measured_at,
            old.discovery_duration_seconds,
        ) {
            return Err(PlaybackError::Invalid(
                "Song order can only be changed by Discover Song Order.".into(),
            ));
        }
        // Lighting is written by its own routes and by captures, never by the general settings
        // page. A page opened before a capture still holds the old copy, so keep what is saved.
        base.lights = LightsSettings::default();
        settings.lights = LightsSettings::default();
        self.inner.settings.update(|saved| {
            let lights = std::mem::take(&mut saved.lights);
            let mut next = with_changes(&base, &settings, saved);
            next.lights = lights;
            next.planning_center_length_undo =
                std::mem::take(&mut saved.planning_center_length_undo);
            let (next_playback, saved_playback) = (&mut next.playback_api, &saved.playback_api);
            next_playback.planning_center_update_service_type_id = saved_playback
                .planning_center_update_service_type_id
                .clone();
            next_playback.scan_plan_key = saved_playback.scan_plan_key.clone();
            next_playback.order_source = saved_playback.order_source;
            // The person's pairs are kept by the Library Link's look, never by the general settings page.
            next_playback.paired_song_ids = saved_playback.paired_song_ids.clone();
            next_playback.lengths_applied_key = saved_playback.lengths_applied_key.clone();
            options_of(next_playback, true)
                .validate()
                .map_err(invalid)?;
            *saved = next;
            Ok::<(), PlaybackError>(())
        })?;
        self.inner.reconfigure_locked(self.inner.effective()).await
    }

    /// Save which songs are skipped. The order of either list is never touched.
    pub async fn save_arrangement(
        &self,
        skipped_song_ids: Vec<i64>,
        skipped_plan_song_ids: Vec<String>,
    ) -> Result<(), PlaybackError> {
        let _life = self.inner.lifecycle.lock().await;
        self.inner.check_idle()?;
        let current = self.inner.settings.snapshot();
        let plan = self.inner.store.snapshot().plan;
        // Without a saved song order a service song can still be skipped (it has no track in Playback), which is
        // what lets the Library Link's order be used. Nothing to skip or to forget, or a Playback song (its number
        // comes from the scan), still needs the scan first.
        if current.playback_api.song_order.is_empty()
            && (!skipped_song_ids.is_empty()
                || (skipped_plan_song_ids.is_empty()
                    && current.playback_api.skipped_plan_song_ids.is_empty()))
        {
            return Err(PlaybackError::Invalid(
                "Scan songs first, then choose which songs to skip.".into(),
            ));
        }
        if plan.is_none() && !skipped_plan_song_ids.is_empty() {
            return Err(PlaybackError::Invalid(
                "Load a service plan before skipping one of its songs.".into(),
            ));
        }
        if let Some(plan) = &plan {
            if !skipped_plan_song_ids
                .iter()
                .all(|id| plan.songs.iter().any(|s| &s.id == id))
            {
                return Err(PlaybackError::Invalid(
                    "A skipped song is not in the loaded service plan.".into(),
                ));
            }
        }
        let mut updated = current.playback_api.clone();
        updated.skipped_song_ids = skipped_song_ids.clone();
        updated.skipped_plan_song_ids = skipped_plan_song_ids.clone();
        let mut errors = Vec::new();
        updated.validate(&[], &mut errors);
        if !errors.is_empty() {
            return Err(PlaybackError::Invalid("Invalid skipped songs.".into()));
        }
        // Skips change which plan song each measured length belongs to, so a previous Planning
        // Center write no longer describes this arrangement.
        updated.lengths_applied_key = None;
        self.inner.save_playback(&current.playback_api, &updated)?;
        let mut s = lock(&self.inner.shared);
        s.config = updated;
        s.mapper
            .set_skips(&skipped_song_ids, &skipped_plan_song_ids);
        Ok(())
    }

    /// Save the pair map (plan song id -> Playback song number) and give it to the countdown at once. It does not
    /// need a saved song order: the pairs are the person's decision whether or not Playback was scanned. Returns
    /// whether anything changed. A change means the measured lengths now belong to other plan songs, so the
    /// record of a Planning Center write no longer describes this pairing (the same as for a skip).
    pub async fn save_pairs(&self, paired: BTreeMap<String, i64>) -> Result<bool, PlaybackError> {
        let _life = self.inner.lifecycle.lock().await;
        self.inner.check_idle()?;
        let before = lock(&self.inner.shared).config.clone();
        let mut updated = before.clone();
        if updated.paired_song_ids == paired {
            return Ok(false);
        }
        updated.paired_song_ids = paired.clone();
        updated.normalise();
        let mut errors = Vec::new();
        updated.validate(&[], &mut errors);
        if !errors.is_empty() {
            return Err(PlaybackError::Invalid("Invalid paired songs.".into()));
        }
        updated.lengths_applied_key = None;
        self.inner.save_playback(&before, &updated)?;
        let mut s = lock(&self.inner.shared);
        s.config = updated.clone();
        s.mapper.set_pairs(&updated.paired_song_ids);
        Ok(true)
    }

    /// The saved song order exactly as it is now (order, lengths, version, setlist, source and times), so a later call
    /// can put it back.
    pub fn saved_order(&self) -> SavedOrder {
        let c = lock(&self.inner.shared).config.clone();
        SavedOrder {
            song_order: c.song_order,
            captured_version: c.captured_version,
            setlist_id: c.setlist_id,
            scan_plan_key: c.scan_plan_key,
            captured_at: c.captured_at,
            song_lengths: c.song_lengths,
            discovery_duration_seconds: c.discovery_duration_seconds,
            lengths_measured_at: c.lengths_measured_at,
            order_source: c.order_source,
        }
    }

    /// Put a saved order back as it was. Nothing is sent to Playback. Returns `Ok(false)` (nothing written) while a
    /// scan or an update runs, or Playback is playing; `Err` for an order that cannot stand (empty, no version).
    pub async fn restore_saved_order(&self, saved: SavedOrder) -> Result<bool, PlaybackError> {
        let inner = &self.inner;
        let _life = inner.lifecycle.lock().await;
        if inner.check_idle().is_err() {
            return Ok(false);
        }
        if lock(&inner.shared).heartbeat.is_some_and(|h| h.playing) {
            return Ok(false);
        }
        let Some(version) = saved.captured_version else {
            return Err(PlaybackError::Invalid(
                "The earlier order has no version, so it cannot be put back.".into(),
            ));
        };
        if saved.song_order.is_empty() || saved.song_order.len() != saved.song_lengths.len() {
            return Err(PlaybackError::Invalid(
                "There was no saved order before, so there is nothing to put back.".into(),
            ));
        }
        let before = lock(&inner.shared).config.clone();
        let mut config = before.clone();
        config.scan_plan_key = saved.scan_plan_key.clone();
        config.song_order = saved.song_order.clone();
        config.captured_version = Some(version);
        config.setlist_id = saved.setlist_id.clone();
        config.captured_at = saved.captured_at;
        config.song_lengths = saved.song_lengths.clone();
        config.discovery_duration_seconds = saved.discovery_duration_seconds;
        config.lengths_measured_at = saved.lengths_measured_at;
        config.order_source = saved.order_source;
        // The record of an earlier Planning Center write described the order that is gone.
        config.lengths_applied_key = None;
        config
            .skipped_song_ids
            .retain(|id| saved.song_order.contains(id));
        inner.save_playback(&before, &config)?;
        let mut s = lock(&inner.shared);
        s.config = config.clone();
        s.discovery_total = saved.song_order.len();
        s.mapper
            .install_order(
                &saved.song_order,
                version,
                config.setlist_id.as_ref().map(from_cfg),
            )
            .map_err(PlaybackError::Save)?;
        s.mapper.set_skips(&[], &config.skipped_plan_song_ids);
        s.mapper.set_pairs(&config.paired_song_ids);
        let heartbeat = s.heartbeat;
        s.mapper.observe(heartbeat, &[], None);
        Ok(true)
    }

    /// Apply new effective settings (Python `reconfigure`).
    pub async fn reconfigure(&self) -> Result<(), PlaybackError> {
        let _life = self.inner.lifecycle.lock().await;
        if lock(&self.inner.shared).discovery == DiscoveryState::Running {
            return conflict("Wait for Discover Song Order before changing inputs.");
        }
        self.inner.reconfigure_locked(self.inner.effective()).await
    }

    // ---- the Library Link's order -----------------------------------------------------------

    /// Save the Library Link's order the way a finished scan is saved (`order_source` `library`).
    /// Returns whether anything was written. Nothing is written, and `Ok(false)` comes back, when:
    /// * a scan or an update is running, or Playback is playing (tried again at the next look);
    /// * the API no longer says what the order was decided from (its setlist version, or a selected
    ///   song that is in the order);
    /// * a person's own scan still stands: the plan and the API's setlist version are the ones the
    ///   scan was made for;
    /// * the order, lengths, version, plan and setlist already saved are exactly these.
    pub async fn apply_library_order(&self, wanted: &LibraryOrder) -> Result<bool, PlaybackError> {
        Ok(self.save_library_order(wanted, false).await? == LibrarySave::Written)
    }

    /// A person pressed "Scan Playback Songs" and the Library Link works: the same save as
    /// `apply_library_order`, except that it also replaces an order a scan made (the press asks for exactly
    /// this) and that it does not wait for Playback to stop: nothing is stepped, so a song that is playing is
    /// not disturbed. The order, lengths and version of a song order that already is the library's are not
    /// written again.
    pub async fn apply_library_order_on_request(
        &self,
        wanted: &LibraryOrder,
    ) -> Result<LibrarySave, PlaybackError> {
        self.save_library_order(wanted, true).await
    }

    async fn save_library_order(
        &self,
        wanted: &LibraryOrder,
        on_request: bool,
    ) -> Result<LibrarySave, PlaybackError> {
        let inner = &self.inner;
        let _life = inner.lifecycle.lock().await;
        if inner.check_idle().is_err() {
            return Ok(LibrarySave::Declined);
        }
        let heartbeat = lock(&inner.shared).heartbeat;
        let still_true = heartbeat.is_some_and(|h| {
            (on_request || !h.playing)
                && h.setlist_version == Some(wanted.version)
                && wanted.order.contains(&h.song_id)
        });
        if !still_true || wanted.order.len() != wanted.lengths.len() {
            return Ok(LibrarySave::Declined);
        }
        let plan = inner.store.snapshot().plan;
        let key = inner.scan_key(plan.as_ref());
        let setlist_id = inner.status().setlist_id.as_ref().map(to_cfg);
        let config = lock(&inner.shared).config.clone();
        if !config.song_order.is_empty() {
            let source = config.order_source.unwrap_or(OrderSource::Scan);
            let same_plan = match (&config.scan_plan_key, &key) {
                (Some(saved), Some(now)) => saved == now,
                _ => true,
            };
            let same_version = config.captured_version == Some(wanted.version);
            if !on_request && source == OrderSource::Scan && same_plan && same_version {
                return Ok(LibrarySave::Declined);
            }
            if source == OrderSource::Library
                && same_plan
                && same_version
                && config.song_order == wanted.order
                && config.song_lengths == wanted.lengths
                && config.setlist_id == setlist_id
            {
                return Ok(LibrarySave::AlreadySaved);
            }
        }
        inner
            .install_captured(Captured {
                order: wanted.order.clone(),
                lengths: wanted.lengths.clone(),
                version: wanted.version,
                source: OrderSource::Library,
                duration: None,
            })
            .map_err(PlaybackError::Save)?;
        Ok(LibrarySave::Written)
    }

    // ---- scanning ---------------------------------------------------------------------------

    /// Start a scan. Turns Playback on and selects it if exactly one is found.
    pub async fn find(&self, host: Option<&str>) -> Result<PlaybackStatus, PlaybackError> {
        let host = host.map(|h| h.trim().to_string()).filter(|h| !h.is_empty());
        let port = lock(&self.inner.shared).config.port;
        if host.is_some() {
            ConnectionOptions {
                host_override: host.clone(),
                port,
                ..Default::default()
            }
            .validate()
            .map_err(invalid)?;
        }
        if lock(&self.inner.shared).discovery == DiscoveryState::Running {
            return conflict("Wait for Discover Song Order before scanning.");
        }
        // Cancel before taking the lifecycle lock: the old scan may be waiting on it.
        self.inner.cancel_scan().await;
        let _life = self.inner.lifecycle.lock().await;
        let cancel = CancelToken::new();
        {
            let mut s = lock(&self.inner.shared);
            s.scan_cancel = cancel.clone();
            s.scan.state = ScanState::Scanning;
            s.scan.candidates = vec![];
            s.scan.reason = None;
            s.scan.current = 0;
            s.scan.total = 0;
            s.scan.error_class = None;
            s.scan.typed = host.is_some();
            s.scan.phase = Some(match &host {
                Some(h) => format!("Connecting to {h}…"),
                None => "This computer".into(),
            });
            s.scan_started_at = Some(Instant::now());
            s.scan.elapsed = 0.0;
        }
        let inner = self.inner.clone();
        let task = tokio::spawn(async move { inner.run_scan(host, cancel).await });
        lock(&self.inner.shared).scan_task = Some(task);
        Ok(self.inner.status())
    }

    pub async fn cancel_scan(&self) {
        self.inner.cancel_scan().await;
        let mut s = lock(&self.inner.shared);
        if s.scan.state == ScanState::Scanning {
            s.scan.state = ScanState::Idle;
            s.scan.reason = Some("Scan cancelled.".into());
        }
    }

    // ---- song-order discovery ---------------------------------------------------------------

    /// Walk the whole setlist and remember its order and lengths (Python `discover_song_order`).
    /// Pre-condition failures are `Err(Conflict)`; failures during the walk are recorded in
    /// [`discovery_snapshot`](Self::discovery_snapshot) and return `Ok`.
    ///
    /// The walk runs in a task owned by the plugin, not by the caller. A caller that stops
    /// waiting (a closed HTTP request, a dropped future) does not stop the walk: it still
    /// returns the song to the start, restores the selection and ends as `Done` or `Failed`.
    pub async fn discover_song_order(&self) -> Result<(), PlaybackError> {
        let inner = &self.inner;
        let (client, cancel, guard) = {
            let _life = inner.lifecycle.lock().await;
            if lock(&inner.shared).discovery == DiscoveryState::Running
                || inner.lengths_running.load(Ordering::SeqCst)
            {
                return conflict(
                    "Song order discovery or Planning Center update is already running.",
                );
            }
            inner.check_discovery()?;
            let _dispatch = inner.lock_dispatch().await;
            let cancel = CancelToken::new();
            let client = {
                let mut s = lock(&inner.shared);
                s.mapper.set_discovery(true);
                s.discovery = DiscoveryState::Running;
                s.discovery_total = if s.mapper.stale {
                    0
                } else {
                    s.mapper.song_order.len()
                };
                s.discovery_error = None;
                s.discovery_cancel = cancel.clone();
                s.client.clone()
            };
            // From here on every exit path (done, failed, panic, abort, runtime shutdown)
            // leaves the state out of `Running`.
            let guard = DiscoveryGuard {
                shared: inner.shared.clone(),
                finished: false,
            };
            inner.progress.store(0, Ordering::SeqCst);
            inner.song.store(0, Ordering::SeqCst);
            (client, cancel, guard)
        };
        let task = {
            let inner = self.inner.clone();
            tokio::spawn(async move { inner.run_discovery(client, cancel, guard).await })
        };
        lock(&inner.shared).discovery_abort = Some(task.abort_handle());
        // A caller that goes away drops only this wait; the task carries on. A panic inside the
        // task is already recorded as `Failed` by the guard.
        let _ = task.await;
        Ok(())
    }

    /// Hard-stop the discovery task, as a runtime shutdown would: no walk back, no result. The
    /// state still ends as `Failed` and the mapper is released. For tests of that path only.
    #[doc(hidden)]
    pub fn abort_discovery_task(&self) {
        if let Some(abort) = lock(&self.inner.shared).discovery_abort.take() {
            abort.abort();
        }
    }

    /// Abort a running discovery (it restores the original selection on the way out).
    pub fn cancel_discovery(&self) {
        lock(&self.inner.shared).discovery_cancel.cancel();
    }
}

fn invalid(e: crate::client::ClientError) -> PlaybackError {
    PlaybackError::Invalid(e.to_string())
}

fn options_of(config: &PlaybackApiSettings, selected: bool) -> ConnectionOptions {
    ConnectionOptions {
        enabled: config.enabled && selected,
        host_override: config.host.clone(),
        port: config.port,
        fast_transport: config.fast_transport,
        auto_scan: config.auto_scan,
        ..Default::default()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Inner {
    fn selected(&self) -> bool {
        lock(&self.shared).midi_source == MidiSource::PlaybackApi
    }

    fn with_arbiter<R>(&self, f: impl FnOnce(&mut PlaybackSourceArbiter) -> R) -> R {
        f(&mut lock(&self.arbiter))
    }

    fn effective(&self) -> (MidiSource, PlaybackApiSettings) {
        self.settings.effective_playback_api()
    }

    fn status(&self) -> PlaybackStatus {
        let s = lock(&self.shared);
        match &s.client {
            Some(c) => c.status(),
            None => PlaybackStatus {
                port: s.config.port,
                ..Default::default()
            },
        }
    }

    fn check_idle(&self) -> Result<(), PlaybackError> {
        if lock(&self.shared).discovery == DiscoveryState::Running
            || self.lengths_running.load(Ordering::SeqCst)
        {
            return conflict("Wait for song discovery or Planning Center changes to finish.");
        }
        Ok(())
    }

    /// Persist what `config` changed of `before` on top of the saved `playback_api` (every Python `_service.save` site).
    fn save_playback(
        &self,
        before: &PlaybackApiSettings,
        config: &PlaybackApiSettings,
    ) -> Result<(), PlaybackError> {
        self.settings
            .change(|s| s.playback_api = with_changes(before, config, &s.playback_api))?;
        Ok(())
    }

    /// Remember one thing in the saved settings and in the running ones; everything else stays as it is in each.
    fn note(&self, change: impl Fn(&mut PlaybackApiSettings)) -> Result<(), PlaybackError> {
        self.settings.change(|s| change(&mut s.playback_api))?;
        change(&mut lock(&self.shared).config);
        Ok(())
    }

    fn scan_key(&self, plan: Option<&ServicePlan>) -> Option<String> {
        let plan = plan?;
        let category = lock(&self.shared)
            .config
            .planning_center_update_service_type_id
            .clone()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.settings
                    .with_persistent(|p| p.planning_center.service_type_id.clone())
                    .filter(|s| !s.is_empty())
            });
        Some(py_dumps(&json!([category, plan_key(plan)])))
    }

    // ---- connection -------------------------------------------------------------------------

    /// The arbiter's view with the one plain sentence the frontend shows.
    fn connection(&self) -> (PlaybackConnection, String) {
        let result = self.with_arbiter(|a| a.snapshot());
        let status = self.status();
        let s = lock(&self.shared);
        let selected = s.midi_source == MidiSource::PlaybackApi;
        let reason = if s.scan.state == ScanState::Scanning {
            "Looking for Playback…".to_string()
        } else if result.active_source == Source::PlaybackApi {
            let name = match status.host.as_deref() {
                Some("127.0.0.1") => Some("this computer"),
                other => other,
            };
            match name {
                Some(n) if !n.is_empty() => format!("Connected to Playback on {n}."),
                _ => "Connected to Playback.".into(),
            }
        } else if result.active_source == Source::None {
            if s.scan.state == ScanState::NotFound {
                NOT_FOUND_REASON.to_string()
            } else if selected && s.config.enabled {
                match status.last_error.as_deref() {
                    Some(e) if e == SCAN_BLOCK_DETAIL => {
                        format!("Disconnected. {SCAN_BLOCK_DETAIL}. Open Local Network settings to fix it.")
                    }
                    Some(_) => format!("Disconnected. {UNREACHABLE_REASON}"),
                    None => "Disconnected. Looking for Playback…".into(),
                }
            } else {
                "Disconnected. Choose Scan Network to find Playback.".into()
            }
        } else {
            result.reason.to_string()
        };
        (result, reason)
    }

    async fn publish_connection(&self) {
        let _guard = self.connection_lock.lock().await;
        let (connection, reason) = self.connection();
        let revision = self.with_arbiter(|a| a.revision);
        let key = (connection.connected, reason.clone());
        {
            let mut s = lock(&self.shared);
            if s.ownership_revision != revision {
                s.mapper.discard_pending();
                s.ownership_revision = revision;
            }
            if s.published.as_ref() == Some(&key) {
                return;
            }
        }
        self.bus
            .publish(new_event(
                EventType::ConnectionChanged,
                "playback_connection",
                EventPayload::Connection {
                    integration: Integration::Midi,
                    status: if connection.connected {
                        ConnectionStatus::Connected
                    } else {
                        ConnectionStatus::Disconnected
                    },
                    detail: Some(reason),
                },
            ))
            .await;
        lock(&self.shared).published = Some(key);
    }

    async fn tick(self: Arc<Self>) {
        loop {
            self.publish_connection().await;
            tokio::time::sleep(TICK).await;
        }
    }

    // ---- lifecycle --------------------------------------------------------------------------

    async fn start(self: &Arc<Self>) -> Result<(), String> {
        let _life = self.lifecycle.lock().await;
        {
            let mut s = lock(&self.shared);
            if s.running {
                return Ok(());
            }
            s.running = true;
            s.progress.last_done = Instant::now();
            s.consumer = Some(tokio::spawn(self.clone().consume()));
            s.ticker = Some(tokio::spawn(self.clone().tick()));
            s.watchdog = Some(tokio::spawn(self.clone().watchdog()));
        }
        self.publish_connection().await;
        self.start_selected().await
    }

    async fn start_selected(self: &Arc<Self>) -> Result<(), String> {
        let (selected, enabled, config) = {
            let s = lock(&self.shared);
            (
                s.midi_source == MidiSource::PlaybackApi,
                s.config.enabled,
                s.config.clone(),
            )
        };
        self.with_arbiter(|a| a.midi_allowed = !selected);
        if selected && enabled {
            let generation = {
                let mut s = lock(&self.shared);
                s.active = true;
                s.seen_serial = 0;
                s.not_playing_since = None;
                s.tracker.clear();
                s.generation
            };
            let weak: Weak<Inner> = Arc::downgrade(self);
            let observer: Observer = Arc::new(move |status, events| {
                if let Some(inner) = weak.upgrade() {
                    inner.observe(generation, status, events);
                }
            });
            let client = (self.options.client_factory)(options_of(&config, true), observer)?;
            lock(&self.shared).client = Some(Arc::new(client));
        }
        Ok(())
    }

    async fn stop_selected(self: &Arc<Self>) {
        let client = {
            let mut s = lock(&self.shared);
            s.active = false;
            s.generation += 1;
            s.tracker.clear();
            s.mapper.discard_pending();
            s.client.clone()
        };
        self.with_arbiter(|a| a.observe_api(false, false));
        self.publish_connection().await;
        if let Some(client) = client {
            client.shutdown().await;
        }
        {
            let mut s = lock(&self.shared);
            s.heartbeat = None;
            s.connection = false;
            s.queue.clear();
        }
        self.with_arbiter(|a| a.midi_connected = false);
        self.publish_connection().await;
    }

    async fn stop(self: &Arc<Self>) {
        self.cancel_scan().await;
        // Cancel a running discovery and wait for it to restore the selection.
        lock(&self.shared).discovery_cancel.cancel();
        let _run = self.discovery_run.lock().await;
        let _life = self.lifecycle.lock().await;
        let (ticker, watchdog) = {
            let mut s = lock(&self.shared);
            s.running = false;
            (s.ticker.take(), s.watchdog.take())
        };
        if let Some(w) = watchdog {
            w.abort();
            let _ = w.await;
        }
        if let Some(t) = ticker {
            t.abort();
            let _ = t.await;
        }
        {
            // Finish any action already in flight before releasing input resources.
            let _dispatch = self.lock_dispatch().await;
            self.stop_selected().await;
        }
        let consumer = lock(&self.shared).consumer.take();
        if let Some(c) = consumer {
            c.abort();
            let _ = c.await;
        }
    }

    async fn reconfigure_locked(
        self: &Arc<Self>,
        new: (MidiSource, PlaybackApiSettings),
    ) -> Result<(), PlaybackError> {
        let same = {
            let s = lock(&self.shared);
            s.midi_source == new.0 && s.config == new.1
        };
        if same {
            return Ok(());
        }
        let _dispatch = self.lock_dispatch().await;
        self.stop_selected().await;
        let running = {
            let mut s = lock(&self.shared);
            s.midi_source = new.0;
            s.mapper.set_learning(new.1.learn_order);
            s.config = new.1;
            s.client = None;
            s.running
        };
        if running {
            self.start_selected()
                .await
                .map_err(PlaybackError::Invalid)?;
        }
        Ok(())
    }

    // ---- observation ------------------------------------------------------------------------

    /// Called from the client for every published status (Python `_observe`).
    fn observe(&self, generation: u64, status: &PlaybackStatus, events: &[PlaybackEvent]) {
        let mut stale_lengths = false;
        let wake = {
            let mut s = lock(&self.shared);
            if !s.active || generation != s.generation {
                return;
            }
            let received = Instant::now();
            s.tracker.observe(
                received,
                status.connected && !status.loading_setlist,
                status.heartbeat,
                status.heartbeat_serial,
                events,
            );
            let fresh = status.heartbeat.is_some() && status.heartbeat_serial != s.seen_serial;
            if fresh {
                s.heartbeat = status.heartbeat;
                s.seen_serial = status.heartbeat_serial;
            }
            s.loading_setlist = status.connected && status.loading_setlist;
            if s.loading_setlist {
                // No song yet: forget the previous one; not an unknown id, so the saved
                // order stays valid.
                s.heartbeat = None;
            }
            if !status.connected {
                s.heartbeat = None;
                s.mapper.discard_pending();
            }
            self.with_arbiter(|a| a.observe_api(status.connected, fresh));
            let revision = self.with_arbiter(|a| a.revision);
            if s.ownership_revision != revision {
                s.mapper.discard_pending();
                s.ownership_revision = revision;
            }
            let hb = if fresh { status.heartbeat } else { None };
            let setlist = if status.connected {
                status.setlist_id.as_ref()
            } else {
                None
            };
            let snapshot = self.store.snapshot();
            let plan_id = snapshot.plan.as_ref().map(|p| p.id.clone());
            s.mapper.note_plan(plan_id.as_deref());
            s.drift.note_events(events);
            let mut observations = s.mapper.observe(hb, events, setlist);
            if let Some(resync) = self.position_resync(&mut s, hb, !events.is_empty(), &snapshot) {
                observations.push(resync);
            }
            if let Some(stop) = self.not_playing_stop(&mut s, hb, !events.is_empty(), &snapshot) {
                observations.push(stop);
            }
            if s.heartbeat.is_none() {
                s.not_playing_since = None;
            }
            if s.mapper.stale
                && s.discovery != DiscoveryState::Running
                && !s.config.song_lengths.is_empty()
                && status.connected
            {
                forget_lengths(&mut s.config);
                stale_lengths = true;
            }
            let at = Utc::now();
            for o in &observations {
                s.history.push_back(MonitorEntry {
                    event: o.event.clone(),
                    discovery: o.discovery,
                    at,
                });
            }
            while s.history.len() > HISTORY_CAPACITY {
                s.history.pop_front();
            }
            if status.connected != s.connection {
                s.connection = status.connected;
                self.put(&mut s, generation, Item::Connection);
            }
            if self.with_arbiter(|a| a.allows(Source::PlaybackApi)) {
                for o in observations {
                    self.put(&mut s, generation, Item::Observation(o, at));
                }
            }
            true
        };
        if stale_lengths {
            if let Err(error) = self
                .settings
                .change(|s| forget_lengths(&mut s.playback_api))
            {
                tracing::warn!(%error, "playback_clear_stale_lengths_failed");
            }
        }
        if wake {
            self.wake.notify_one();
        }
    }

    /// The safety net for the song position: a playing heartbeat that is more than 3 s from
    /// the timer's position for two heartbeats in a row makes the timer (and so ProPresenter
    /// and the lights) follow Playback. Never acts while an event or queued work is in flight,
    /// since those move the timer themselves.
    fn position_resync(
        &self,
        s: &mut Shared,
        heartbeat: Option<Heartbeat>,
        has_events: bool,
        state: &stagepilot_core::state::ApplicationState,
    ) -> Option<Observation> {
        let h = heartbeat?;
        let timer = crate::resync::timer_position(&state.timer, Utc::now());
        let comparable = h.playing
            && !has_events
            && s.queue.is_empty()
            && !s.mapper.stale
            && !s.mapper.discovery
            && s.mapper.song_is_current(h.song_id, state)
            // Section loops and jumps are monitor-only: Playback moved itself, not a fault.
            && !s.drift.is_suspended_for(h.song_id);
        let Some(app) = timer.filter(|_| comparable) else {
            s.drift.reset();
            return None;
        };
        if !s.drift.check(h.position, app) {
            return None;
        }
        playback_log(
            "playback_position_resync",
            json!({
                "song_id": h.song_id,
                "playback_position": h.position,
                "app_position": app,
            }),
        );
        let event = PlaybackEvent::resync(
            Utc::now().timestamp_millis() as f64 / 1000.0,
            h.song_id,
            h.position,
        );
        Some(s.mapper.resync_observation(event))
    }

    /// The safety net for a song that ended on its own: Playback says it is not playing (the
    /// heartbeats, so it does not depend on any event having been handled) for
    /// `not_playing_stop_after` while the timer still runs, so the timer is stopped. Playback
    /// moving to the next song and stopping there sends `song.ended` and `song.changed` only,
    /// which start and stop nothing, and nothing else would stop the countdown (or, past zero, note
    /// that its song is over and let it run on: `StateService::set_keep_counting`). Unlike
    /// [`position_resync`](Self::position_resync) it does not wait for the queue to be empty. A
    /// countdown started by hand after Playback went quiet is not stopped.
    fn not_playing_stop(
        &self,
        s: &mut Shared,
        heartbeat: Option<Heartbeat>,
        has_events: bool,
        state: &stagepilot_core::state::ApplicationState,
    ) -> Option<Observation> {
        let h = heartbeat?;
        let now = Instant::now();
        if h.playing {
            s.not_playing_since = None;
            return None;
        }
        let since = *s.not_playing_since.get_or_insert(now);
        let quiet = now.duration_since(since);
        if has_events
            || quiet < self.options.consumer.not_playing_stop_after
            || s.mapper.discovery
            || !state.timer.song_runs()
        {
            return None;
        }
        let quiet_since = chrono::Duration::from_std(quiet)
            .ok()
            .map(|d| Utc::now() - d);
        if let (Some(started), Some(quiet_since)) = (state.timer.started_at, quiet_since) {
            if started > quiet_since {
                return None;
            }
        }
        // Another full interval before trying again, in case this stop does not take.
        s.not_playing_since = Some(now);
        s.stats.not_playing_stops += 1;
        playback_log(
            "playback_not_playing_stop",
            json!({
                "song_id": h.song_id,
                "playback_position": h.position,
                "not_playing_seconds": (quiet.as_secs_f64() * 10.0).round() / 10.0,
            }),
        );
        let event = PlaybackEvent::not_playing(
            Utc::now().timestamp_millis() as f64 / 1000.0,
            h.song_id,
            h.position,
        );
        Some(s.mapper.resync_observation(event))
    }

    fn put(&self, s: &mut Shared, generation: u64, item: Item) {
        if s.queue.len() >= QUEUE_CAPACITY {
            // Never replay overflow later. Monitor remains independently bounded.
            s.discovery_error = Some("Playback event queue full; an event was dropped.".into());
            return;
        }
        s.queue.push_back((generation, item, Instant::now()));
    }

    fn set_step(&self, step: &'static str, song_id: Option<i64>) {
        let mut s = lock(&self.shared);
        s.progress.step = step;
        s.progress.song_id = song_id;
    }

    async fn next_item(&self) -> (u64, Item, Instant) {
        self.set_step("idle", None);
        loop {
            if let Some(item) = lock(&self.shared).queue.pop_front() {
                return item;
            }
            self.wake.notified().await;
        }
    }

    /// The consumer: one queued item at a time, every wait bounded. A step that hangs or
    /// panics is dropped with one log line and the next item is taken, so one bad step can
    /// never leave every later Playback event unhandled.
    async fn consume(self: Arc<Self>) {
        loop {
            let (generation, item, queued_at) = self.next_item().await;
            self.run_item(generation, item, queued_at).await;
        }
    }

    async fn run_item(self: &Arc<Self>, generation: u64, item: Item, queued_at: Instant) {
        let limits = self.options.consumer;
        let (kind, song_id) = (item.kind(), item.song_id());
        let started = Instant::now();
        self.set_step("dispatch_lock", song_id);
        let Ok(guard) = tokio::time::timeout(limits.lock_wait, self.dispatch_lock.lock()).await
        else {
            // A reconfigure or stop holds the lock; what was queued belongs to the old setup.
            self.note_timeout("dispatch_lock", song_id, started);
            return self.finish_item(kind, song_id, queued_at, started);
        };
        let live = {
            let s = lock(&self.shared);
            s.active && generation == s.generation
        };
        if live {
            let me = self.clone();
            let mut task = tokio::spawn(async move { me.process(item).await });
            lock(&self.shared).progress.item_task = Some(task.abort_handle());
            match tokio::time::timeout(limits.item_timeout, &mut task).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) if error.is_panic() => {
                    let step = lock(&self.shared).progress.step;
                    tracing::error!(target: "playback", song_id, step, "playback_consumer_item_panicked");
                }
                // Dropped by the watchdog.
                Ok(Err(_)) => {}
                Err(_) => {
                    task.abort();
                    let step = lock(&self.shared).progress.step;
                    self.note_timeout(step, song_id, started);
                }
            }
        }
        drop(guard);
        self.finish_item(kind, song_id, queued_at, started);
    }

    fn note_timeout(&self, step: &'static str, song_id: Option<i64>, started: Instant) {
        lock(&self.shared).stats.step_timeouts += 1;
        tracing::warn!(
            target: "playback",
            song_id,
            step,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "playback_consumer_step_timeout: dropped the step and carried on with the next item"
        );
    }

    fn finish_item(
        &self,
        kind: &'static str,
        song_id: Option<i64>,
        queued_at: Instant,
        started: Instant,
    ) {
        let elapsed = started.elapsed();
        let slow = elapsed > self.options.consumer.slow_item;
        let step = {
            let mut s = lock(&self.shared);
            s.progress.last_done = Instant::now();
            s.progress.item_task = None;
            if slow {
                s.stats.slow_items += 1;
            }
            s.progress.step
        };
        if slow {
            playback_log(
                "playback_consumer_item_slow",
                json!({
                    "kind": kind,
                    "song_id": song_id,
                    "last_step": step,
                    "waited_ms": started.duration_since(queued_at).as_millis() as u64,
                    "elapsed_ms": elapsed.as_millis() as u64,
                }),
            );
        }
    }

    async fn process(self: Arc<Self>, item: Item) {
        match item {
            Item::Connection => {
                self.set_step("publish_connection", None);
                self.publish_connection().await;
            }
            Item::Observation(observation, received_at) => {
                if self.with_arbiter(|a| a.allows(Source::PlaybackApi)) {
                    let song_id = observation.event.song_id;
                    self.set_step("publish_connection", song_id);
                    let limit = self.options.consumer.connection_step;
                    let step_started = Instant::now();
                    if tokio::time::timeout(limit, self.publish_connection())
                        .await
                        .is_err()
                    {
                        self.note_timeout("publish_connection", song_id, step_started);
                    }
                    self.dispatch(&observation, received_at).await;
                }
            }
        }
    }

    /// Looks every `watchdog_interval`. Items are waiting, none has finished for `stall_after`:
    /// drop the stuck step, release the dispatch lock and start a fresh consumer. Items of an
    /// older generation are dropped first (the existing generation rule).
    async fn watchdog(self: Arc<Self>) {
        loop {
            tokio::time::sleep(self.options.consumer.watchdog_interval).await;
            self.watchdog_check();
        }
    }

    fn watchdog_check(self: &Arc<Self>) {
        let stall = self.options.consumer.stall_after;
        let now = Instant::now();
        let mut s = lock(&self.shared);
        if !s.running || !s.active {
            return;
        }
        let generation = s.generation;
        s.queue.retain(|(g, _, _)| *g == generation);
        let dead = s.consumer.as_ref().is_none_or(|c| c.is_finished());
        let waiting = s.queue.front().map(|(_, _, at)| now.duration_since(*at));
        let stalled =
            waiting.is_some_and(|w| w > stall && now.duration_since(s.progress.last_done) > stall);
        if !dead && !stalled {
            return;
        }
        s.stats.watchdog_recoveries += 1;
        tracing::warn!(
            target: "playback",
            queue_len = s.queue.len(),
            oldest_item_ms = waiting.map(|w| w.as_millis() as u64),
            step = s.progress.step,
            song_id = s.progress.song_id,
            consumer_dead = dead,
            "playback_consumer_stalled: dropping the stuck step and restarting the consumer"
        );
        self.restart_consumer(&mut s);
    }

    /// Drop the step in flight (which releases the dispatch lock it holds) and start a fresh
    /// consumer on what is still queued.
    fn restart_consumer(self: &Arc<Self>, s: &mut Shared) {
        if let Some(task) = s.progress.item_task.take() {
            task.abort();
        }
        if let Some(consumer) = s.consumer.take() {
            consumer.abort();
        }
        s.progress.last_done = Instant::now();
        if s.running {
            s.consumer = Some(tokio::spawn(self.clone().consume()));
        }
    }

    /// The dispatch lock for a reconfigure, a stop or a discovery. The consumer holds it while
    /// an item runs; if that item is stuck, waiting here for good would hang the settings save
    /// or the shutdown too. After `lock_wait` the stuck step is dropped and the lock is taken.
    async fn lock_dispatch(self: &Arc<Self>) -> tokio::sync::MutexGuard<'_, ()> {
        let limit = self.options.consumer.lock_wait;
        if let Ok(guard) = tokio::time::timeout(limit, self.dispatch_lock.lock()).await {
            return guard;
        }
        {
            let mut s = lock(&self.shared);
            s.stats.step_timeouts += 1;
            tracing::warn!(
                target: "playback",
                step = s.progress.step,
                song_id = s.progress.song_id,
                waited_ms = limit.as_millis() as u64,
                "playback_dispatch_lock_stuck: dropping the step in flight"
            );
            self.restart_consumer(&mut s);
        }
        self.dispatch_lock.lock().await
    }

    /// Execute what the mapper decides (Python `PlaybackMapper.dispatch`).
    async fn dispatch(&self, observation: &Observation, received_at: DateTime<Utc>) {
        let state = self.store.snapshot();
        let decision = lock(&self.shared).mapper.decide(observation, &state);
        if let Some(index) = decision.restore_up_next {
            // A provisional binding was released before the song really played.
            let _ = self.state_service.restore_up_next(index);
        }
        let Some(plan) = decision.plan else { return };
        if observation.event.reason.as_deref() == Some(NOT_PLAYING_REASON) {
            // Decided from a heartbeat some moments ago: still only if Playback is still not
            // playing and the timer still runs.
            let playing = lock(&self.shared).heartbeat.is_some_and(|h| h.playing);
            if playing || !state.timer.song_runs() {
                return;
            }
        }
        self.set_step(plan_step(&plan), observation.event.song_id);
        if let Some(hook) = &self.options.dispatch_hook {
            if let Some(wait) = hook(observation) {
                wait.await;
            }
        }
        let source = "playback_api";
        let d = &self.dispatcher;
        // Playback reported this position when the heartbeat arrived; tell the countdown so it
        // counts from then and not from whenever this action finishes.
        let clock = observation
            .event
            .position
            .map(|position_seconds| SongClock {
                position_seconds,
                observed_at: received_at,
            });
        let clocked = clock.is_some()
            && matches!(
                plan,
                Plan::Restart | Plan::Position(_) | Plan::ResumeAt(_) | Plan::SeekTo(_)
            );
        if clocked {
            self.state_service.set_song_clock(clock);
        }
        let _ = match plan {
            Plan::Stop => d.dispatch(PbAction::StopTimer, source).await,
            Plan::StopAt(p) => d.stop_timer_at(p, source).await,
            Plan::Restart => d.dispatch(PbAction::RestartCurrent, source).await,
            Plan::Position(n) => d.dispatch_song_position(n, source).await,
            Plan::ResumeAt(p) => d.resume_timer_at(p, source).await,
            Plan::SeekTo(p) => d.seek_timer(p, source).await,
        };
        if clocked {
            self.state_service.set_song_clock(None);
        }
    }

    // ---- scanning ---------------------------------------------------------------------------

    async fn cancel_scan(&self) {
        let task = {
            let mut s = lock(&self.shared);
            s.scan_cancel.cancel();
            s.scan_task.take()
        };
        if let Some(task) = task {
            let _ = task.await;
        }
    }

    fn finish_scan(&self, state: ScanState, reason: Option<String>) {
        let mut s = lock(&self.shared);
        if let Some(started) = s.scan_started_at {
            s.scan.elapsed = started.elapsed().as_secs_f64();
        }
        s.scan.state = state;
        s.scan.reason = reason;
    }

    async fn run_scan(self: Arc<Self>, host: Option<String>, cancel: CancelToken) {
        let port = lock(&self.shared).config.port;
        let started = Instant::now();
        playback_log(
            "playback_scan_start",
            json!({"trigger": if host.is_some() {"typed_host"} else {"scan_button"}, "typed_host": host}),
        );
        let progress_shared = self.shared.clone();
        let phase_shared = self.shared.clone();
        let phase_host = host.clone();
        let hooks = ScanHooks {
            cancel: cancel.clone(),
            progress: Some(Arc::new(move |current, total| {
                let mut s = lock(&progress_shared);
                s.scan.current = current;
                s.scan.total = total;
                if let Some(t) = s.scan_started_at {
                    s.scan.elapsed = t.elapsed().as_secs_f64();
                }
            })),
            on_phase: Some(Arc::new(move |name, current, total| {
                let mut s = lock(&phase_shared);
                s.scan.phase = Some(match &phase_host {
                    Some(h) => format!("Connecting to {h}…"),
                    None => name.to_string(),
                });
                s.scan.current = current;
                s.scan.total = total;
            })),
        };
        let report = self.options.scanner.scan(host.clone(), port, hooks).await;
        if cancel.is_cancelled() {
            return;
        }
        let summary = report.summary();
        let found = report.candidates.clone();
        {
            let mut s = lock(&self.shared);
            s.scan.last_scan = Some(summary.clone());
            s.scan.candidates = found.clone();
        }
        playback_log(
            "playback_scan_result",
            json!({"summary": summary, "found": found.len(),
                   "duration_s": (started.elapsed().as_secs_f64() * 100.0).round() / 100.0}),
        );
        if report.outcome == ScanOutcome::Error && found.is_empty() {
            let class = report
                .error_class
                .map(|c| c.as_str().to_string())
                .unwrap_or_default();
            lock(&self.shared).scan.error_class = report.error_class.map(|c| c.as_str().into());
            self.finish_scan(ScanState::NotFound, Some(scan_message(&class)));
            return;
        }
        if found.is_empty() {
            self.finish_scan(ScanState::NotFound, Some(NOT_FOUND_REASON.into()));
            return;
        }
        if found.len() == 1 {
            let _life = self.lifecycle.lock().await;
            if cancel.is_cancelled() || lock(&self.shared).discovery == DiscoveryState::Running {
                return;
            }
            if let Err(error) = self.adopt(&found[0].host).await {
                playback_log(
                    "playback_scan_save_failed",
                    json!({"error": error.to_string()}),
                );
                self.finish_scan(
                    ScanState::NotFound,
                    Some("Found Playback but could not save the address.".into()),
                );
                return;
            }
        }
        self.finish_scan(ScanState::Found, None);
    }

    /// Select Playback, turn it on, and remember the address (one save). The caller holds the
    /// lifecycle lock.
    async fn adopt(self: &Arc<Self>, host: &str) -> Result<(), PlaybackError> {
        self.settings.change(|saved| {
            saved.playback_api.enabled = true;
            saved.playback_api.host = Some(host.to_string());
            saved.integration_modes.midi_source = MidiSource::PlaybackApi;
        })?;
        self.reconfigure_locked(self.effective()).await
    }

    // ---- discovery --------------------------------------------------------------------------

    /// Python `_check_discovery` before a run starts.
    fn check_discovery(&self) -> Result<Heartbeat, PlaybackError> {
        let (active, heartbeat, loading) = {
            let s = lock(&self.shared);
            (s.active, s.heartbeat, s.loading_setlist)
        };
        if active && loading {
            return conflict(crate::discovery::LOADING_SETLIST);
        }
        let connected = self.with_arbiter(|a| a.snapshot().playback_api.connected);
        let Some(heartbeat) = heartbeat.filter(|_| active && connected) else {
            return conflict(
                "Playback is disconnected. Enable remote connections and connect first.",
            );
        };
        if heartbeat.playing {
            return conflict("Stop Playback before discovering song order.");
        }
        if heartbeat.setlist_version.is_none() {
            return conflict("Playback has not supplied a valid setlist version.");
        }
        Ok(heartbeat)
    }

    /// The discovery walk, run as a detached task. The guard turns every way of ending (including
    /// a panic or an abort) into a state that is not `Running`.
    async fn run_discovery(
        self: Arc<Self>,
        client: Option<Arc<PlaybackClient>>,
        cancel: CancelToken,
        mut guard: DiscoveryGuard,
    ) {
        let _run = self.discovery_run.lock().await;
        let started = Instant::now();
        let result = match client {
            Some(client) => {
                let opts = DiscoveryOptions {
                    step_timeout: self.options.step_timeout,
                    max_steps: self.options.max_steps,
                    measure: true,
                    cancel,
                    progress: Some(self.progress.clone()),
                    song: Some(self.song.clone()),
                };
                discover_song_order(&*client, &opts).await
            }
            None => Err(DiscoveryError::Conflict(
                "Playback is disconnected. Enable remote connections and connect first.".into(),
            )),
        };
        let outcome = match result {
            Ok(done) => self.finish_discovery(done, started),
            Err(DiscoveryError::Cancelled) => Err(
                "Song order discovery cancelled; no result saved. Check Playback selection.".into(),
            ),
            Err(DiscoveryError::Conflict(m)) => {
                Err(format!("{m} No result saved; check Playback selection."))
            }
        };
        let mut s = lock(&self.shared);
        match outcome {
            Ok(()) => s.discovery = DiscoveryState::Done,
            Err(message) => {
                s.discovery = DiscoveryState::Failed;
                s.discovery_error = Some(message);
            }
        }
        s.mapper.set_discovery(false);
        s.discovery_abort = None;
        guard.finished = true;
    }

    /// Persist a completed discovery and install it in the mapper.
    fn finish_discovery(
        &self,
        done: crate::discovery::DiscoveryOutcome,
        started: Instant,
    ) -> Result<(), String> {
        self.install_captured(Captured {
            order: done.order,
            lengths: done.lengths,
            version: done.version,
            source: OrderSource::Scan,
            duration: Some(started.elapsed().as_secs_f64()),
        })
    }

    /// Save a song order and its lengths and install the order in the mapper. The one place that
    /// does it: a finished scan and the Library Link's order are saved the same way, field for field,
    /// and differ only in `order_source` (and the scan's duration, which the library has none of).
    fn install_captured(&self, captured: Captured) -> Result<(), String> {
        let status = self.status();
        let plan = self.store.snapshot().plan;
        let key = self.scan_key(plan.as_ref());
        let before = lock(&self.shared).config.clone();
        let mut config = before.clone();
        config.scan_plan_key = key;
        config.song_order = captured.order.clone();
        config.captured_version = Some(captured.version);
        config.setlist_id = status.setlist_id.as_ref().map(to_cfg);
        config.captured_at = Some(Utc::now());
        config.song_lengths = captured.lengths.clone();
        config.discovery_duration_seconds = captured.duration;
        config.lengths_measured_at = Some(Utc::now());
        config.order_source = Some(captured.source);
        // A new setlist has new Playback song ids. A saved skip that is not in the scanned order
        // can never match a song again, and it would make every later arrangement save fail with
        // "A skipped Playback song is not in the scanned song order."
        let kept = config.skipped_song_ids.len();
        config
            .skipped_song_ids
            .retain(|id| captured.order.contains(id));
        if config.skipped_song_ids.len() != kept {
            config.lengths_applied_key = None;
        }
        self.save_playback(&before, &config)
            .map_err(|e| e.to_string())?;
        let mut s = lock(&self.shared);
        s.config = config.clone();
        s.discovery_total = captured.order.len();
        s.mapper.install_order(
            &captured.order,
            captured.version,
            config.setlist_id.as_ref().map(from_cfg),
        )?;
        s.mapper.set_skips(&[], &config.skipped_plan_song_ids);
        s.mapper.set_pairs(&config.paired_song_ids);
        let heartbeat = s.heartbeat;
        s.mapper.observe(heartbeat, &[], None);
        Ok(())
    }
}

/// A saved song order as it was, to put back (`PlaybackPlugin::restore_saved_order`).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SavedOrder {
    pub song_order: Vec<i64>,
    pub captured_version: Option<i64>,
    pub setlist_id: Option<stagepilot_core::config::SetlistId>,
    pub scan_plan_key: Option<String>,
    pub captured_at: Option<DateTime<Utc>>,
    pub song_lengths: Vec<Option<f64>>,
    pub discovery_duration_seconds: Option<f64>,
    pub lengths_measured_at: Option<DateTime<Utc>>,
    pub order_source: Option<stagepilot_core::config::OrderSource>,
}

/// What saving the Library Link's order came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibrarySave {
    /// The order was written.
    Written,
    /// The saved order is already exactly this one; nothing was written.
    AlreadySaved,
    /// Not written: a scan or an update is running, the API no longer says what the order was decided from,
    /// or a person's own scan still stands.
    Declined,
}

/// A song order on its way to being saved.
struct Captured {
    order: Vec<i64>,
    lengths: Vec<Option<f64>>,
    version: i64,
    source: OrderSource,
    duration: Option<f64>,
}

// ---------------------------------------------------------------------------------------------
// Plugin trait
// ---------------------------------------------------------------------------------------------

#[async_trait]
impl Plugin for PlaybackPlugin {
    fn name(&self) -> &str {
        PLUGIN_NAME
    }

    fn version(&self) -> &str {
        PLUGIN_VERSION
    }

    async fn start(&self) -> Result<(), String> {
        self.inner.start().await
    }

    async fn stop(&self) -> Result<(), String> {
        self.inner.stop().await;
        Ok(())
    }

    async fn health(&self) -> Result<PluginHealth, String> {
        // Health describes the lifecycle supervisor, not external connectivity.
        let (running, dead, error) = {
            let s = lock(&self.inner.shared);
            let dead = [&s.consumer, &s.ticker]
                .iter()
                .any(|t| t.as_ref().is_some_and(|t| t.is_finished()));
            (s.running, dead, s.discovery_error.clone())
        };
        let status = if running && dead {
            PluginStatus::Error
        } else if running {
            PluginStatus::Running
        } else {
            PluginStatus::Stopped
        };
        let connected = self.inner.connection().0.connected;
        let last_error = if connected {
            None
        } else {
            error.or_else(|| self.inner.status().last_error)
        };
        Ok(PluginHealth {
            name: PLUGIN_NAME.into(),
            version: PLUGIN_VERSION.into(),
            status,
            last_error,
            last_activity_at: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_key_matches_python_json_dumps() {
        // json.dumps([None, "plan-1", ["a", "b"]])
        let plan = ServicePlan {
            id: "plan-1".into(),
            title: "t".into(),
            date: chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            service_type: "s".into(),
            service_type_id: None,
            service_times: vec![],
            duration_source: "d".into(),
            songs: vec![
                stagepilot_core::state::Song::new("a", "A", None, 1),
                stagepilot_core::state::Song::new("b", "B", None, 2),
            ],
        };
        assert_eq!(plan_key(&plan), r#"[null, "plan-1", ["a", "b"]]"#);
        // Nested: json.dumps(["cat", plan_key]) escapes the inner quotes.
        assert_eq!(
            py_dumps(&json!(["cat", plan_key(&plan)])),
            r#"["cat", "[null, \"plan-1\", [\"a\", \"b\"]]"]"#
        );
        // ensure_ascii: "é" and an astral char.
        assert_eq!(py_dumps(&json!(["é😀"])), r#"["\u00e9\ud83d\ude00"]"#);
    }

    #[test]
    fn isoformat_matches_python() {
        let t = DateTime::parse_from_rfc3339("2026-10-17T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(isoformat(t), "2026-10-17T12:00:00+00:00");
        let t = DateTime::parse_from_rfc3339("2026-10-17T12:00:00.123456Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(isoformat(t), "2026-10-17T12:00:00.123456+00:00");
    }
}
