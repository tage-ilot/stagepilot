//! Behaviour tests for the Playback plugin against the Rust fake Playback and the real core
//! (event bus, state store, state service, settings service). Each test names the rule in
//! `plugins/playback_api/plugin.py` it mirrors.

use stagepilot_core::bus::EventBus;
use stagepilot_core::config::{IntegrationModes, MidiSource, PlaybackApiSettings};
use stagepilot_core::events::{new_event, EventPayload, EventType, StagePilotEvent};
use stagepilot_core::plugin::Plugin;
use stagepilot_core::settings::{PersistentSettings, RuntimeSettings, SettingsService};
use stagepilot_core::state::{
    ConnectionStatus, PluginStatus, ServiceLoadStatus, ServicePlan, Song,
};
use stagepilot_core::state_service::StateService;
use stagepilot_core::store::StateStore;
use stagepilot_playback::find::{
    DiscoverySource, LanCheck, ScanCandidate, ScanHooks, ScanOutcome, ScanReport,
};
use stagepilot_playback::plugin::{
    plan_key, DiscoveryState, PlaybackError, PlaybackPlugin, PluginOptions, ScanState, Scanner,
    NOT_FOUND_REASON,
};
use stagepilot_playback::testkit::FakePlayback;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Rig {
    bus: EventBus,
    store: StateStore,
    service: StateService,
    settings: Arc<SettingsService>,
    plugin: PlaybackPlugin,
    events: Arc<Mutex<Vec<StagePilotEvent>>>,
}

#[derive(Clone, Default)]
struct FakeScanner(Arc<Mutex<Option<ScanReport>>>);

impl Scanner for FakeScanner {
    fn scan(
        &self,
        _host: Option<String>,
        _port: u16,
        _hooks: ScanHooks,
    ) -> Pin<Box<dyn Future<Output = ScanReport> + Send>> {
        let report = self.0.lock().unwrap().clone().expect("scan report set");
        Box::pin(async move { report })
    }
}

fn report(outcome: ScanOutcome, candidates: Vec<ScanCandidate>) -> ScanReport {
    ScanReport {
        candidates,
        outcome,
        error_class: None,
        message: None,
        typed_host: None,
        networks: vec![],
        interfaces: vec![],
        hosts_total: 0,
        hosts_probed: 0,
        error_counts: BTreeMap::new(),
        sample_errors: vec![],
        loopback_ok: None,
        lan_check: LanCheck::Skipped,
        duration: Duration::ZERO,
        phases: vec![],
        classification: None,
        classification_inputs: serde_json::json!({}),
    }
}

fn plan() -> ServicePlan {
    ServicePlan {
        id: "plan-1".into(),
        title: "Sunday".into(),
        date: chrono::NaiveDate::from_ymd_opt(2026, 10, 18).unwrap(),
        service_type: "Weekend".into(),
        service_type_id: Some("st-1".into()),
        service_times: vec![],
        duration_source: "test".into(),
        songs: vec![
            Song::new("a", "Alpha", Some(200), 1),
            Song::new("b", "Beta", Some(210), 2),
            Song::new("c", "Gamma", Some(220), 3),
        ],
    }
}

fn settings_for(
    midi_source: MidiSource,
    host: Option<&str>,
    port: u16,
    learn_order: bool,
) -> (Arc<SettingsService>, RuntimeSettings) {
    let persistent = PersistentSettings {
        integration_modes: IntegrationModes {
            midi_source,
            ..IntegrationModes::default()
        },
        playback_api: PlaybackApiSettings {
            host: host.map(String::from),
            port,
            auto_scan: false,
            learn_order,
            ..PlaybackApiSettings::default()
        },
        ..PersistentSettings::default()
    };
    let runtime = RuntimeSettings::from_persistent(&persistent);
    let service = SettingsService::ephemeral(runtime.clone());
    service.save(persistent).unwrap();
    (Arc::new(service), runtime)
}

async fn rig_with(
    midi_source: MidiSource,
    host: Option<&str>,
    port: u16,
    scanner: Option<Arc<dyn Scanner>>,
) -> Rig {
    rig_learning(midi_source, host, port, scanner, true).await
}

async fn rig_learning(
    midi_source: MidiSource,
    host: Option<&str>,
    port: u16,
    scanner: Option<Arc<dyn Scanner>>,
    learn_order: bool,
) -> Rig {
    rig_built(midi_source, host, port, scanner, learn_order, |_| {}).await
}

async fn rig_built(
    midi_source: MidiSource,
    host: Option<&str>,
    port: u16,
    scanner: Option<Arc<dyn Scanner>>,
    learn_order: bool,
    tweak: impl FnOnce(&mut PluginOptions),
) -> Rig {
    let (settings, runtime) = settings_for(midi_source, host, port, learn_order);
    let bus = EventBus::new();
    let store = StateStore::default();
    let service = StateService::new(
        bus.clone(),
        store.clone(),
        runtime.recent_event_limit,
        runtime.recent_error_limit,
    );
    service.start();
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    bus.add_tap(move |e| sink.lock().unwrap().push(e.clone()));
    let mut options = PluginOptions {
        step_timeout: Duration::from_secs(2),
        ..PluginOptions::default()
    };
    if let Some(scanner) = scanner {
        options.scanner = scanner;
    }
    tweak(&mut options);
    let plugin = PlaybackPlugin::new(
        bus.clone(),
        store.clone(),
        service.clone(),
        settings.clone(),
        options,
    );
    Rig {
        bus,
        store,
        service,
        settings,
        plugin,
        events,
    }
}

async fn rig(fake: &FakePlayback) -> Rig {
    rig_with(MidiSource::PlaybackApi, Some("127.0.0.1"), fake.port, None).await
}

impl Rig {
    async fn load_plan(&self) {
        let plan = plan();
        self.bus
            .publish(new_event(
                EventType::ServiceLoaded,
                "test",
                EventPayload::Service { plan },
            ))
            .await;
        self.bus
            .publish(new_event(
                EventType::ServiceLoadChanged,
                "test",
                EventPayload::ServiceLoad {
                    status: ServiceLoadStatus::Loaded,
                    target_date: None,
                    candidates: vec![],
                    skipped_items: vec![],
                    message: None,
                    is_stale: false,
                },
            ))
            .await;
    }

    fn connection_details(&self) -> Vec<(ConnectionStatus, String)> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.event_type == EventType::ConnectionChanged)
            .filter_map(|e| match &e.payload {
                EventPayload::Connection { status, detail, .. } => {
                    Some((*status, detail.clone().unwrap_or_default()))
                }
                _ => None,
            })
            .collect()
    }
}

async fn until(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..1500 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for: {what}");
}

fn songs(fake: &FakePlayback) {
    fake.auto_beat(Duration::from_millis(100));
    let mut s = fake.state.lock().unwrap();
    s.songs = vec![101, 102, 103];
    s.song = 102; // start in the middle so both walk directions are exercised
}

// ---- lifecycle ----------------------------------------------------------------------------

#[tokio::test]
async fn selected_playback_connects_and_publishes_the_python_sentence() {
    // plugin.py `connection` + `_publish_connection`: one plain sentence, owned by the plugin.
    let fake = FakePlayback::start().await;
    let r = rig(&fake).await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    until("event", || {
        r.connection_details().iter().any(|(s, d)| {
            *s == ConnectionStatus::Connected && d == "Connected to Playback on this computer."
        })
    })
    .await;
    let first = &r.connection_details()[0];
    assert_eq!(
        first.0,
        ConnectionStatus::Disconnected,
        "starts disconnected"
    );
    assert_eq!(first.1, "Disconnected. Looking for Playback…");
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn stop_disconnects_publishes_and_reports_stopped() {
    // plugin.py `stop` -> `_stop_selected`: ownership released, a last disconnected event.
    let fake = FakePlayback::start().await;
    let r = rig(&fake).await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    assert_eq!(
        r.plugin.health().await.unwrap().status,
        PluginStatus::Running
    );
    r.plugin.stop().await.unwrap();
    assert!(!r.plugin.connection().connected);
    assert_eq!(
        r.plugin.health().await.unwrap().status,
        PluginStatus::Stopped
    );
    let last = r.connection_details().pop().unwrap();
    assert_eq!(last.0, ConnectionStatus::Disconnected);
    // Stopping twice is harmless.
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn unselected_playback_never_connects_and_says_how_to_start() {
    // plugin.py `_start_selected`: no client unless Playback is the selected input and enabled.
    let fake = FakePlayback::start().await;
    let r = rig_with(MidiSource::Simulated, Some("127.0.0.1"), fake.port, None).await;
    r.plugin.start().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(*fake.connections.lock().unwrap(), 0, "never dialled");
    assert_eq!(
        r.plugin.connection_reason(),
        "Disconnected. Choose Scan Network to find Playback."
    );
    assert_eq!(
        r.plugin.health().await.unwrap().status,
        PluginStatus::Running
    );
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn unreachable_playback_reports_how_to_fix_it_and_health_error() {
    // plugin.py `connection` (last_error branch) and `health` (supervisor, not connectivity).
    let fake = FakePlayback::start().await;
    let port = fake.port;
    fake.go_offline().await;
    let r = rig_with(MidiSource::PlaybackApi, Some("127.0.0.1"), port, None).await;
    r.plugin.start().await.unwrap();
    until("unreachable sentence", || {
        r.plugin
            .connection_reason()
            .starts_with("Disconnected. Looking for Playback… If it stays offline")
    })
    .await;
    let health = r.plugin.health().await.unwrap();
    assert_eq!(
        health.status,
        PluginStatus::Running,
        "health is the supervisor's"
    );
    assert_eq!(
        health.last_error.as_deref(),
        Some("Playback refused the connection; remote connections may be off")
    );
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn reconnects_after_the_connection_drops() {
    // client.py reconnect + plugin `_observe`: ownership returns, connection event re-published.
    let fake = FakePlayback::start().await;
    let r = rig(&fake).await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    fake.drop_connection();
    until("dropped", || *fake.connections.lock().unwrap() >= 1).await;
    until("reconnected", || {
        *fake.connections.lock().unwrap() >= 2 && r.plugin.connection().connected
    })
    .await;
    let kinds: Vec<_> = r.connection_details().iter().map(|d| d.0).collect();
    assert!(kinds.contains(&ConnectionStatus::Connected));
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn registers_and_starts_under_the_plugin_manager() {
    // The task asked for a supervised plugin in the core manager.
    let fake = FakePlayback::start().await;
    let r = rig(&fake).await;
    let manager = stagepilot_core::plugin::PluginManager::new(r.bus.clone());
    manager.register(Arc::new(r.plugin.clone())).unwrap();
    manager.start_all().await;
    until("connected", || r.plugin.connection().connected).await;
    let health = manager.health().await;
    assert_eq!(health.len(), 1);
    assert_eq!(
        (health[0].name.as_str(), health[0].status),
        ("playback_api", PluginStatus::Running)
    );
    manager.stop_all().await;
    assert_eq!(
        r.plugin.health().await.unwrap().status,
        PluginStatus::Stopped
    );
}

// ---- discovery ----------------------------------------------------------------------------

#[tokio::test]
async fn discovery_without_a_connection_is_a_conflict() {
    // plugin.py `_check_discovery`.
    let fake = FakePlayback::start().await;
    let r = rig_with(MidiSource::Simulated, Some("127.0.0.1"), fake.port, None).await;
    r.plugin.start().await.unwrap();
    assert_eq!(
        r.plugin.discover_song_order().await,
        Err(PlaybackError::Conflict(
            "Playback is disconnected. Enable remote connections and connect first.".into()
        ))
    );
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn discovery_while_playing_is_a_conflict() {
    let fake = FakePlayback::start().await;
    songs(&fake);
    fake.state.lock().unwrap().playing = true;
    let r = rig(&fake).await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    assert_eq!(
        r.plugin.discover_song_order().await,
        Err(PlaybackError::Conflict(
            "Stop Playback before discovering song order.".into()
        ))
    );
    assert_eq!(r.plugin.discovery_snapshot().state, DiscoveryState::Idle);
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn discovery_saves_order_lengths_and_restores_the_selection() {
    // plugin.py `discover_song_order`: order, version, setlist id, lengths and the plan key are
    // saved; the original selection is restored; the mapper becomes usable.
    let fake = FakePlayback::start().await;
    songs(&fake);
    let r = rig(&fake).await;
    r.load_plan().await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    r.plugin.discover_song_order().await.unwrap();
    let snap = r.plugin.discovery_snapshot();
    assert_eq!(snap.state, DiscoveryState::Done, "{:?}", snap.error);
    assert_eq!(snap.total, 3);
    let saved = r.settings.snapshot().playback_api;
    assert_eq!(saved.song_order, vec![101, 102, 103]);
    assert_eq!(saved.captured_version, Some(1));
    assert_eq!(saved.song_lengths.len(), 3);
    assert!(saved.captured_at.is_some() && saved.lengths_measured_at.is_some());
    assert!(saved.discovery_duration_seconds.is_some());
    assert_eq!(
        saved.scan_plan_key.as_deref(),
        Some(
            format!(
                "[null, {}]",
                serde_json::to_string(&plan_key(&plan())).unwrap()
            )
            .as_str()
        )
    );
    assert_eq!(fake.state.lock().unwrap().song, 102, "selection restored");
    assert_eq!(
        fake.state.lock().unwrap().position,
        0.0,
        "back at the start"
    );
    // A fresh authoritative heartbeat validates the new order.
    until("order valid", || !r.plugin.mapper_stale()).await;
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn discovery_aborts_and_saves_nothing_when_playback_starts_playing() {
    // plugin.py `_step` -> `_check_discovery`: any playing heartbeat aborts with no result.
    let fake = FakePlayback::start().await;
    songs(&fake);
    let r = rig(&fake).await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    let state = fake.state.clone();
    let flip = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(5)).await;
        state.lock().unwrap().playing = true;
    });
    r.plugin.discover_song_order().await.unwrap();
    flip.await.unwrap();
    let snap = r.plugin.discovery_snapshot();
    assert_eq!(snap.state, DiscoveryState::Failed);
    assert!(snap
        .error
        .unwrap()
        .ends_with("No result saved; check Playback selection."));
    assert!(r.settings.snapshot().playback_api.song_order.is_empty());
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn cancelled_discovery_reports_cancelled_and_saves_nothing() {
    // plugin.py `except asyncio.CancelledError`.
    let fake = FakePlayback::start().await;
    songs(&fake);
    let r = rig(&fake).await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    let plugin = r.plugin.clone();
    let task = tokio::spawn(async move { plugin.discover_song_order().await });
    until("running", || {
        r.plugin.discovery_snapshot().state == DiscoveryState::Running
    })
    .await;
    r.plugin.cancel_discovery();
    task.await.unwrap().unwrap();
    let snap = r.plugin.discovery_snapshot();
    assert_eq!(snap.state, DiscoveryState::Failed);
    assert_eq!(
        snap.error.as_deref(),
        Some("Song order discovery cancelled; no result saved. Check Playback selection.")
    );
    assert!(r.settings.snapshot().playback_api.song_order.is_empty());
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn discovery_finishes_when_the_caller_goes_away() {
    // A closed HTTP request drops the handler future. The scan runs in a task the plugin owns,
    // so it still walks to the end, saves order and lengths, and puts the song back.
    let fake = FakePlayback::start().await;
    songs(&fake);
    let r = rig(&fake).await;
    r.load_plan().await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    let plugin = r.plugin.clone();
    tokio::select! {
        _ = plugin.discover_song_order() => panic!("the scan ended before the caller was dropped"),
        _ = until("first measurement step", || {
            let d = r.plugin.discovery_snapshot();
            d.song >= 1 && d.progress >= 2
        }) => {}
    }
    // The caller's future is gone here; the scan is still going.
    assert_eq!(r.plugin.discovery_snapshot().state, DiscoveryState::Running);
    until("scan finished", || {
        r.plugin.discovery_snapshot().state != DiscoveryState::Running
    })
    .await;
    let snap = r.plugin.discovery_snapshot();
    assert_eq!(snap.state, DiscoveryState::Done, "{:?}", snap.error);
    assert_eq!(snap.total, 3);
    let saved = r.settings.snapshot().playback_api;
    assert_eq!(saved.song_order, vec![101, 102, 103]);
    assert_eq!(saved.song_lengths.len(), 3);
    assert_eq!(fake.state.lock().unwrap().song, 102, "selection restored");
    assert_eq!(
        fake.state.lock().unwrap().position,
        0.0,
        "back at the start"
    );
    until("order valid", || !r.plugin.mapper_stale()).await;
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn aborted_discovery_task_ends_failed_and_a_new_scan_is_accepted() {
    // Panic, abort or runtime shutdown: the state must never stay "running" for good.
    let fake = FakePlayback::start().await;
    songs(&fake);
    let r = rig(&fake).await;
    r.load_plan().await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    let plugin = r.plugin.clone();
    let task = tokio::spawn(async move { plugin.discover_song_order().await });
    until("measuring", || {
        let d = r.plugin.discovery_snapshot();
        d.state == DiscoveryState::Running && d.song >= 1
    })
    .await;
    r.plugin.abort_discovery_task();
    assert_eq!(task.await.unwrap(), Ok(()));
    let snap = r.plugin.discovery_snapshot();
    assert_eq!(snap.state, DiscoveryState::Failed);
    assert_eq!(
        snap.error.as_deref(),
        Some(
            "Song order discovery stopped before it finished; no result saved. \
             Check Playback selection."
        )
    );
    assert!(r.settings.snapshot().playback_api.song_order.is_empty());

    // Nothing is left blocking: the next scan is accepted and finishes.
    r.plugin.discover_song_order().await.unwrap();
    let snap = r.plugin.discovery_snapshot();
    assert_eq!(snap.state, DiscoveryState::Done, "{:?}", snap.error);
    assert_eq!(
        r.settings.snapshot().playback_api.song_order,
        vec![101, 102, 103]
    );
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn settings_and_arrangement_are_refused_while_discovery_runs() {
    // plugin.py `save_settings` / `save_arrangement` / `reconfigure` guard.
    let fake = FakePlayback::start().await;
    songs(&fake);
    let r = rig(&fake).await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    let plugin = r.plugin.clone();
    let task = tokio::spawn(async move { plugin.discover_song_order().await });
    until("running", || {
        r.plugin.discovery_snapshot().state == DiscoveryState::Running
    })
    .await;
    let msg = "Wait for song discovery or Planning Center changes to finish.";
    assert_eq!(
        r.plugin.save_settings(r.settings.snapshot()).await,
        Err(PlaybackError::Conflict(msg.into()))
    );
    assert_eq!(
        r.plugin.save_arrangement(vec![], vec![]).await,
        Err(PlaybackError::Conflict(msg.into()))
    );
    assert_eq!(
        r.plugin.reconfigure().await,
        Err(PlaybackError::Conflict(
            "Wait for Discover Song Order before changing inputs.".into()
        ))
    );
    assert_eq!(
        r.plugin.find(None).await.unwrap_err(),
        PlaybackError::Conflict("Wait for Discover Song Order before scanning.".into())
    );
    r.plugin.cancel_discovery();
    task.await.unwrap().unwrap();
    r.plugin.stop().await.unwrap();
}

// ---- mapping through the plugin -------------------------------------------------------------

#[tokio::test]
async fn song_started_drives_the_timer_and_stop_stops_it() {
    // mapping.py `dispatch`: song.started -> start the mapped plan song; song.stopped -> stop.
    let fake = FakePlayback::start().await;
    songs(&fake);
    let r = rig(&fake).await;
    r.load_plan().await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    r.plugin.discover_song_order().await.unwrap();
    until("order valid", || !r.plugin.mapper_stale()).await;

    // The operator selects song 102 in Playback (arms the start), then presses play.
    fake.send_raw(r#"{"setlistSelectSong":{"setlistSongID":102}}"#);
    // Wait until the plugin has seen the selection (a poll, not a guessed delay).
    until("selection observed", || {
        r.plugin
            .events()
            .iter()
            .any(|e| e.event.kind == stagepilot_playback::normalizer::EventType::SongSelected)
    })
    .await;
    {
        let mut s = fake.state.lock().unwrap();
        s.playing = true;
        s.position = 0.5;
    }
    fake.beat();
    until("song started", || {
        r.store.snapshot().playing_song_index == Some(1)
    })
    .await;
    let state = r.store.snapshot();
    assert_eq!(
        state.playing_song_index,
        Some(1),
        "plan song 2 (Beta) is playing"
    );

    // Playback stops.
    {
        let mut s = fake.state.lock().unwrap();
        s.playing = false;
    }
    fake.beat();
    until("stop handled", || {
        r.store.snapshot().last_action.as_deref() == Some("stop_timer")
    })
    .await;
    r.plugin.stop().await.unwrap();
}

/// BUILD-22C: the timer failed while ProPresenter was away and was left in `error`; when ProPresenter comes back and Playback is
/// still playing, the timer is resumed at Playback's position (the plugin tells the state service where Playback's song is).
#[tokio::test]
async fn a_timer_left_in_error_is_resumed_from_playback_when_propresenter_comes_back() {
    use stagepilot_core::events::{Integration, TimerPayload};
    use stagepilot_core::state::{ConnectionStatus as Conn, TimerStatus};
    let fake = FakePlayback::start().await;
    songs(&fake);
    let r = rig(&fake).await;
    r.load_plan().await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    r.plugin.discover_song_order().await.unwrap();
    until("order valid", || !r.plugin.mapper_stale()).await;
    fake.send_raw(r#"{"setlistSelectSong":{"setlistSongID":102}}"#);
    until("selection observed", || {
        r.plugin
            .events()
            .iter()
            .any(|e| e.event.kind == stagepilot_playback::normalizer::EventType::SongSelected)
    })
    .await;
    {
        let mut s = fake.state.lock().unwrap();
        s.playing = true;
        s.position = 30.0;
    }
    fake.beat();
    until("song started", || {
        r.store.snapshot().playing_song_index == Some(1)
    })
    .await;
    // ProPresenter did not answer: the timer is in error and ProPresenter is gone.
    let connection = |status| {
        new_event(
            EventType::ConnectionChanged,
            "propresenter",
            EventPayload::Connection {
                integration: Integration::Propresenter,
                status,
                detail: None,
            },
        )
    };
    r.bus
        .publish(new_event(
            EventType::TimerFailed,
            "propresenter",
            EventPayload::Timer(TimerPayload {
                message: Some("ProPresenter did not answer.".into()),
                ..Default::default()
            }),
        ))
        .await;
    r.bus.publish(connection(Conn::Disconnected)).await;
    assert_eq!(r.store.snapshot().timer.status, TimerStatus::Error);
    // Playback keeps playing; ProPresenter is back.
    r.bus.publish(connection(Conn::Connected)).await;
    until("timer resumed", || {
        r.store.snapshot().timer.status == TimerStatus::Running
    })
    .await;
    let position = r.store.snapshot().timer.position_seconds.unwrap();
    assert!((30.0..60.0).contains(&position), "{position}");
    r.plugin.stop().await.unwrap();
}

/// A scanned order (101, 102, 103) against the plan Alpha, Beta, Gamma (ids a, b, c), connected and valid.
async fn scanned_rig(fake: &FakePlayback) -> Rig {
    songs(fake);
    let r = rig(fake).await;
    r.load_plan().await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    r.plugin.discover_song_order().await.unwrap();
    until("order valid", || !r.plugin.mapper_stale()).await;
    r
}

/// The operator selects `song` in Playback and presses play: the first plan song index the countdown starts.
async fn play_song(fake: &FakePlayback, r: &Rig, song: i64) -> Option<usize> {
    {
        let mut s = fake.state.lock().unwrap();
        s.song = song;
        s.position = 0.0;
        s.playing = false;
    }
    fake.send_raw(&format!(
        r#"{{"setlistSelectSong":{{"setlistSongID":{song}}}}}"#
    ));
    fake.beat();
    // Playback says the song is selected (a poll on the plugin's own view, not a guessed delay).
    until("selection seen", || {
        r.plugin.library_evidence().1.map(|h| h.song_id) == Some(song)
    })
    .await;
    {
        let mut s = fake.state.lock().unwrap();
        s.playing = true;
        s.position = 0.5;
    }
    fake.beat();
    until("a song started", || {
        r.store.snapshot().playing_song_index.is_some()
    })
    .await;
    r.store.snapshot().playing_song_index
}

#[tokio::test]
async fn a_hand_pair_and_a_skip_decide_which_plan_songs_timer_a_playback_song_starts() {
    // The person paired plan song 1 (Alpha) with Playback's third song (103) and skipped plan song 2 (Beta, no
    // track in Playback). Place alone would start Gamma for 103; the pair starts Alpha's timer.
    let fake = FakePlayback::start().await;
    let r = scanned_rig(&fake).await;
    r.plugin
        .save_arrangement(vec![], vec!["b".into()])
        .await
        .unwrap();
    r.plugin
        .save_pairs(BTreeMap::from([("a".to_string(), 103)]))
        .await
        .unwrap();
    assert_eq!(
        r.settings.snapshot().playback_api.paired_song_ids,
        BTreeMap::from([("a".to_string(), 103)]),
        "the pair map is saved with the Playback settings"
    );
    assert_eq!(play_song(&fake, &r, 103).await, Some(0), "Alpha's timer");
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn a_song_the_person_did_not_decide_is_still_paired_by_place_around_the_pair() {
    // With Alpha paired to 103 and Beta skipped, the first Playback song goes with the one plan song left (Gamma).
    let fake = FakePlayback::start().await;
    let r = scanned_rig(&fake).await;
    r.plugin
        .save_arrangement(vec![], vec!["b".into()])
        .await
        .unwrap();
    r.plugin
        .save_pairs(BTreeMap::from([("a".to_string(), 103)]))
        .await
        .unwrap();
    assert_eq!(play_song(&fake, &r, 101).await, Some(2), "Gamma's timer");
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn unpairing_goes_back_to_place_pairing_and_an_older_file_has_no_pairs() {
    let fake = FakePlayback::start().await;
    let r = scanned_rig(&fake).await;
    assert!(
        r.settings
            .snapshot()
            .playback_api
            .paired_song_ids
            .is_empty(),
        "no pairs until a person makes one"
    );
    r.plugin
        .save_pairs(BTreeMap::from([("a".to_string(), 103)]))
        .await
        .unwrap();
    assert!(r.plugin.saved_pairs().contains_key("a"));
    r.plugin.save_pairs(BTreeMap::new()).await.unwrap();
    assert!(r
        .settings
        .snapshot()
        .playback_api
        .paired_song_ids
        .is_empty());
    assert_eq!(
        play_song(&fake, &r, 103).await,
        Some(2),
        "Playback's third song starts the third plan song again"
    );
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn cold_start_learns_the_first_song_from_up_next_and_a_blip_gives_it_back() {
    // Learned order: no scan, the plan's Up next is where the first Playback song lands; a play
    // that stops inside 10 s releases the slot and puts Up next back.
    let fake = FakePlayback::start().await;
    songs(&fake);
    let r = rig(&fake).await;
    r.load_plan().await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    assert!(r.plugin.mapper_stale(), "no scan");
    assert_eq!(r.plugin.order_view().0.as_str(), "none");
    until("up next is song 1", || {
        r.store.snapshot().up_next_song.map(|s| s.id) == Some("a".into())
    })
    .await;

    fake.send_raw(r#"{"setlistSelectSong":{"setlistSongID":102}}"#);
    until("selection observed", || {
        r.plugin
            .events()
            .iter()
            .any(|e| e.event.kind == stagepilot_playback::normalizer::EventType::SongSelected)
    })
    .await;
    {
        let mut s = fake.state.lock().unwrap();
        s.playing = true;
        s.position = 0.5;
    }
    fake.beat();
    until("first plan song playing", || {
        r.store.snapshot().playing_song_index == Some(0)
    })
    .await;
    let (mode, learned, note) = r.plugin.order_view();
    assert_eq!(mode.as_str(), "learned");
    assert_eq!(
        learned
            .iter()
            .map(|l| (l.song_id, l.plan_position, l.confirmed))
            .collect::<Vec<_>>(),
        [(102, 1, false)]
    );
    assert!(note.unwrap().contains("1 of 3 placed"));
    assert_eq!(
        r.store.snapshot().up_next_song.map(|s| s.id),
        Some("b".into())
    );

    // Stopped long before 10 s: the binding is released and Up next is back on song 1.
    {
        let mut s = fake.state.lock().unwrap();
        s.playing = false;
        s.position = 1.0;
    }
    fake.beat();
    until("up next restored", || {
        r.store.snapshot().up_next_song.map(|s| s.id) == Some("a".into())
    })
    .await;
    assert!(r.plugin.order_view().1.is_empty());
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn a_stale_order_never_starts_a_song_but_stop_still_works() {
    // mapping.py: stale -> no start; stop works even while stale.
    let fake = FakePlayback::start().await;
    songs(&fake);
    // Learning off: this is the scanned-only behaviour (with learning on, the first song
    // would be placed at Up next; see the cold-start test above).
    let r = rig_learning(
        MidiSource::PlaybackApi,
        Some("127.0.0.1"),
        fake.port,
        None,
        false,
    )
    .await;
    r.load_plan().await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    // No discovery: the mapper has no order and is stale.
    assert!(r.plugin.mapper_stale());
    {
        let mut s = fake.state.lock().unwrap();
        s.playing = true;
    }
    fake.beat();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(r.store.snapshot().playing_song_index, None);
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn midi_connected_but_playback_selected_keeps_playback_in_charge() {
    // arbiter: MIDI may own only when the user chose MIDI; API mode never falls back to it.
    let fake = FakePlayback::start().await;
    let r = rig(&fake).await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    r.plugin.set_midi_connected(true).await;
    assert_eq!(
        r.plugin.midi_guard().as_deref(),
        Some("ignored: MIDI is not the selected connection method")
    );
    fake.drop_connection();
    until("playback lost", || {
        !r.plugin.connection().playback_api.connected
    })
    .await;
    assert!(
        !r.plugin.connection().connected,
        "MIDI never takes over while Playback is the selected input"
    );
    r.plugin.stop().await.unwrap();
}

// ---- settings -------------------------------------------------------------------------------

#[tokio::test]
async fn save_settings_refuses_a_hand_edited_song_order() {
    // plugin.py `save_settings`.
    let fake = FakePlayback::start().await;
    let r = rig(&fake).await;
    let mut edited = r.settings.snapshot();
    edited.playback_api.song_order = vec![1, 2, 3];
    assert_eq!(
        r.plugin.save_settings(edited).await,
        Err(PlaybackError::Invalid(
            "Song order can only be changed by Discover Song Order.".into()
        ))
    );
}

#[tokio::test]
async fn save_settings_reconfigures_the_connection() {
    // plugin.py `save_settings` -> `_reconfigure`: pointing at another port reconnects there.
    let first = FakePlayback::start().await;
    let second = FakePlayback::start().await;
    second.state.lock().unwrap().song = 202;
    let r = rig(&first).await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    let mut edited = r.settings.snapshot();
    edited.playback_api.port = second.port;
    r.plugin.save_settings(edited).await.unwrap();
    until("second connection", || {
        *second.connections.lock().unwrap() >= 1
    })
    .await;
    until("reconnected", || {
        r.plugin.connection().connected
            && r.plugin.status().heartbeat.map(|h| h.song_id) == Some(202)
    })
    .await;
    assert_eq!(r.plugin.config().port, second.port);
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn a_save_that_lands_while_settings_are_being_changed_is_kept() {
    let fake = FakePlayback::start().await;
    let r = rig(&fake).await;
    let base = r.settings.general_snapshot();
    let mut edited = base.clone();
    edited.playback_api.auto_scan = !base.playback_api.auto_scan;
    // Before that is saved, another screen saves something, and a scan's note is written.
    r.settings.persist_midi_input(Some("Keys".into())).unwrap();
    r.settings.change(|s| s.lights.channel = 9).unwrap();
    r.plugin.set_update_service_type("42").unwrap();
    r.plugin
        .change_settings(base, edited.clone())
        .await
        .unwrap();
    let saved = r.settings.snapshot();
    assert_eq!(saved.playback_api.auto_scan, edited.playback_api.auto_scan);
    assert_eq!(saved.midi.input_name.as_deref(), Some("Keys"));
    assert_eq!(saved.lights.channel, 9);
    assert_eq!(
        saved
            .playback_api
            .planning_center_update_service_type_id
            .as_deref(),
        Some("42")
    );
}

#[tokio::test]
async fn save_settings_validates_the_connection_options() {
    let fake = FakePlayback::start().await;
    let r = rig(&fake).await;
    let mut edited = r.settings.snapshot();
    edited.playback_api.host = Some("bad host".into());
    assert!(matches!(
        r.plugin.save_settings(edited).await,
        Err(PlaybackError::Invalid(_))
    ));
}

#[tokio::test]
async fn arrangement_rules_match_python() {
    // plugin.py `save_arrangement`.
    let fake = FakePlayback::start().await;
    songs(&fake);
    let r = rig(&fake).await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    assert_eq!(
        r.plugin.save_arrangement(vec![], vec![]).await,
        Err(PlaybackError::Invalid(
            "Scan songs first, then choose which songs to skip.".into()
        ))
    );
    r.load_plan().await;
    r.plugin.discover_song_order().await.unwrap();
    assert_eq!(
        r.plugin.save_arrangement(vec![], vec!["zzz".into()]).await,
        Err(PlaybackError::Invalid(
            "A skipped song is not in the loaded service plan.".into()
        ))
    );
    r.plugin
        .save_arrangement(vec![103], vec!["c".into()])
        .await
        .unwrap();
    let saved = r.settings.snapshot().playback_api;
    assert_eq!(saved.skipped_song_ids, vec![103]);
    assert_eq!(saved.skipped_plan_song_ids, vec!["c".to_string()]);
    assert_eq!(saved.song_order, vec![101, 102, 103], "order untouched");
    assert_eq!(saved.lengths_applied_key, None);
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn plan_change_and_applied_keys_follow_python() {
    // plugin.py `plan_changed`, `mark_lengths_applied`, `lengths_applied`.
    let fake = FakePlayback::start().await;
    songs(&fake);
    let r = rig(&fake).await;
    r.load_plan().await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    assert!(
        !r.plugin.plan_changed(),
        "nothing scanned yet is not a change"
    );
    r.plugin.discover_song_order().await.unwrap();
    assert!(!r.plugin.plan_changed());
    assert!(!r.plugin.lengths_applied());
    r.plugin.mark_lengths_applied("plan-1").unwrap();
    assert!(r.plugin.lengths_applied());
    // A different plan makes the scan stale.
    let mut other = plan();
    other.songs.pop();
    r.bus
        .publish(new_event(
            EventType::ServiceLoaded,
            "test",
            EventPayload::Service { plan: other },
        ))
        .await;
    assert!(r.plugin.plan_changed());
    r.plugin.stop().await.unwrap();
}

async fn reload_with(r: &Rig, plan: ServicePlan) {
    r.bus
        .publish(new_event(
            EventType::ServiceLoaded,
            "test",
            EventPayload::Service { plan },
        ))
        .await;
}

#[tokio::test]
async fn a_reorder_stagepilot_made_does_not_make_the_scan_stale() {
    let fake = FakePlayback::start().await;
    songs(&fake);
    let r = rig(&fake).await;
    r.load_plan().await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    r.plugin.discover_song_order().await.unwrap();
    assert!(!r.plugin.plan_changed());
    // StagePilot wrote the order and is about to read the plan again.
    r.plugin.follow_next_reload("plan-1");
    let mut same = plan();
    same.songs.reverse();
    reload_with(&r, same.clone()).await;
    assert!(
        !r.plugin.plan_changed(),
        "the scan follows StagePilot's own reorder"
    );
    assert!(
        !r.plugin.plan_changed(),
        "and keeps following it (the key was saved)"
    );
    // The scan is still the one it was: a different plan afterwards is a change again.
    let mut other = same;
    other.songs.pop();
    reload_with(&r, other).await;
    assert!(r.plugin.plan_changed());
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn a_reorder_nobody_announced_or_a_different_set_of_songs_is_still_a_change() {
    let fake = FakePlayback::start().await;
    songs(&fake);
    let r = rig(&fake).await;
    r.load_plan().await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    r.plugin.discover_song_order().await.unwrap();
    // Someone else moved the songs: no write of ours was announced.
    let mut moved = plan();
    moved.songs.reverse();
    reload_with(&r, moved.clone()).await;
    assert!(
        r.plugin.plan_changed(),
        "an order change StagePilot did not make is a change"
    );
    // Announced, but a song was removed as well: not only an order change.
    reload_with(&r, plan()).await;
    assert!(!r.plugin.plan_changed());
    r.plugin.follow_next_reload("plan-1");
    let mut fewer = moved;
    fewer.songs.pop();
    reload_with(&r, fewer).await;
    assert!(
        r.plugin.plan_changed(),
        "a reorder with a song gone is not our reorder"
    );
    // Announced for another plan: no effect.
    reload_with(&r, plan()).await;
    r.plugin.follow_next_reload("plan-other");
    let mut again = plan();
    again.songs.reverse();
    reload_with(&r, again).await;
    assert!(r.plugin.plan_changed());
    r.plugin.stop().await.unwrap();
}

// ---- scanning -------------------------------------------------------------------------------

#[tokio::test]
async fn one_scan_hit_selects_playback_and_saves_the_address() {
    // plugin.py `_scan` + `_adopt`: exactly one candidate turns Playback on and remembers it.
    let fake = FakePlayback::start().await;
    let scanner = FakeScanner::default();
    *scanner.0.lock().unwrap() = Some(report(
        ScanOutcome::Found,
        vec![ScanCandidate {
            name: "Studio".into(),
            host: "127.0.0.1".into(),
            source: DiscoverySource::Loopback,
        }],
    ));
    let r = rig_with(
        MidiSource::Simulated,
        None,
        fake.port,
        Some(Arc::new(scanner)),
    )
    .await;
    r.plugin.start().await.unwrap();
    assert_eq!(r.plugin.scan_snapshot().state, ScanState::Idle);
    r.plugin.find(None).await.unwrap();
    assert_eq!(r.plugin.connection_reason(), "Looking for Playback…");
    until("scan found", || {
        r.plugin.scan_snapshot().state == ScanState::Found
    })
    .await;
    let saved = r.settings.snapshot();
    assert_eq!(saved.integration_modes.midi_source, MidiSource::PlaybackApi);
    assert!(saved.playback_api.enabled);
    assert_eq!(saved.playback_api.host.as_deref(), Some("127.0.0.1"));
    until("connected", || r.plugin.connection().connected).await;
    assert_eq!(r.plugin.scan_snapshot().candidates.len(), 1);
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn several_scan_hits_wait_for_the_operator() {
    let scanner = FakeScanner::default();
    let hit = |host: &str| ScanCandidate {
        name: host.into(),
        host: host.into(),
        source: DiscoverySource::Lan,
    };
    *scanner.0.lock().unwrap() = Some(report(
        ScanOutcome::Found,
        vec![hit("10.0.0.2"), hit("10.0.0.3")],
    ));
    let r = rig_with(MidiSource::Simulated, None, 8080, Some(Arc::new(scanner))).await;
    r.plugin.start().await.unwrap();
    r.plugin.find(None).await.unwrap();
    until("found", || {
        r.plugin.scan_snapshot().state == ScanState::Found
    })
    .await;
    assert_eq!(r.plugin.scan_snapshot().candidates.len(), 2);
    assert_eq!(
        r.settings.snapshot().integration_modes.midi_source,
        MidiSource::Simulated,
        "nothing was selected for the operator"
    );
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn an_empty_scan_says_where_to_look() {
    let scanner = FakeScanner::default();
    *scanner.0.lock().unwrap() = Some(report(ScanOutcome::NotFound, vec![]));
    let r = rig_with(MidiSource::Simulated, None, 8080, Some(Arc::new(scanner))).await;
    r.plugin.start().await.unwrap();
    r.plugin.find(None).await.unwrap();
    until("not found", || {
        r.plugin.scan_snapshot().state == ScanState::NotFound
    })
    .await;
    assert_eq!(
        r.plugin.scan_snapshot().reason.as_deref(),
        Some(NOT_FOUND_REASON)
    );
    assert_eq!(r.plugin.connection_reason(), NOT_FOUND_REASON);
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn a_scan_error_class_gets_its_one_next_step() {
    let scanner = FakeScanner::default();
    let mut rep = report(ScanOutcome::Error, vec![]);
    rep.error_class = Some(stagepilot_playback::find::ErrorClass::Refused);
    *scanner.0.lock().unwrap() = Some(rep);
    let r = rig_with(MidiSource::Simulated, None, 8080, Some(Arc::new(scanner))).await;
    r.plugin.start().await.unwrap();
    r.plugin.find(Some("10.0.0.9")).await.unwrap();
    until("not found", || {
        r.plugin.scan_snapshot().state == ScanState::NotFound
    })
    .await;
    let snap = r.plugin.scan_snapshot();
    assert!(snap.typed);
    assert_eq!(
        snap.reason.as_deref(),
        Some("That computer answered, but Playback isn't accepting connections. In Playback, turn on Remote Connections.")
    );
    assert_eq!(snap.error_class.as_deref(), Some("refused"));
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn find_rejects_an_invalid_typed_host_and_cancel_resets_the_scan() {
    let r = rig_with(MidiSource::Simulated, None, 8080, None).await;
    assert!(matches!(
        r.plugin.find(Some("bad host")).await,
        Err(PlaybackError::Invalid(_))
    ));
    // A blank host is "no host" (Python `host.strip() or None`).
    let scanner = FakeScanner::default();
    *scanner.0.lock().unwrap() = Some(report(ScanOutcome::NotFound, vec![]));
    let r = rig_with(MidiSource::Simulated, None, 8080, Some(Arc::new(scanner))).await;
    r.plugin.start().await.unwrap();
    r.plugin.find(Some("   ")).await.unwrap();
    assert!(!r.plugin.scan_snapshot().typed);
    r.plugin.cancel_scan().await;
    let snap = r.plugin.scan_snapshot();
    assert!(matches!(snap.state, ScanState::Idle | ScanState::NotFound));
    r.plugin.stop().await.unwrap();
}

// ---- countdown accuracy -----------------------------------------------------------------------

/// Where the song is at `at` according to the StagePilot timer state (what the dashboard, the
/// lights and the ProPresenter countdown read): the position it was re-based to plus the time
/// since it started.
fn timer_position_at(
    timer: &stagepilot_core::state::TimerState,
    at: chrono::DateTime<chrono::Utc>,
) -> f64 {
    let started = timer.started_at.expect("timer is running");
    timer.position_seconds.unwrap_or(0.0) + (at - started).num_milliseconds() as f64 / 1000.0
}

fn seconds(ms: i64) -> f64 {
    ms as f64 / 1000.0
}

/// The countdown must agree with the Playback heartbeat: the Song event carries the position the
/// heartbeat reported and when it was received, so the countdown starts at `observed - position`.
/// Before the fix the timer started when the action finished (position + hops late: +0.57 s on
/// the rig; here the heartbeat position is 1.5 s).
#[tokio::test]
async fn timer_matches_the_heartbeat_on_play_resume_and_seek() {
    use chrono::Utc;
    const TOLERANCE_S: f64 = 0.25; // generous for slow CI; the measured error is printed
    let fake = FakePlayback::start().await;
    songs(&fake); // heartbeats every 100 ms, like the real Playback's ~10 Hz
    let r = rig(&fake).await;
    r.load_plan().await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    r.plugin.discover_song_order().await.unwrap();
    until("order valid", || !r.plugin.mapper_stale()).await;
    fake.send_raw(r#"{"setlistSelectSong":{"setlistSongID":102}}"#);
    until("selection observed", || {
        r.plugin
            .events()
            .iter()
            .any(|e| e.event.kind == stagepilot_playback::normalizer::EventType::SongSelected)
    })
    .await;

    // 1. Play: Playback is already 1.5 s into the song when its first playing heartbeat arrives.
    let position = 1.5;
    let sent = Utc::now();
    {
        let mut s = fake.state.lock().unwrap();
        s.playing = true;
        s.position = position;
    }
    fake.beat();
    until("song started", || {
        r.store.snapshot().playing_song_index == Some(1)
    })
    .await;
    let (pos, observed) = {
        let events = r.events.lock().unwrap();
        let song = events
            .iter()
            .find_map(|e| match &e.payload {
                EventPayload::Song {
                    position_seconds: Some(p),
                    observed_at: Some(o),
                    ..
                } => Some((*p, *o)),
                _ => None,
            })
            .expect("the started song event carries the Playback position and heartbeat time");
        song
    };
    assert_eq!(pos, position);
    let started_at = observed - chrono::Duration::milliseconds((pos * 1000.0).round() as i64);
    // Song time 0 happened at `sent - position`; the timer must agree.
    let start_error =
        seconds((started_at - (sent - chrono::Duration::milliseconds(1500))).num_milliseconds());
    eprintln!("play: start error {start_error:+.3} s (before the fix: the timer started {position:.1} s plus the hops late)");
    assert!(start_error.abs() < TOLERANCE_S, "start error {start_error}");
    // Make the timer run the way the ProPresenter plugin does on this Song event.
    r.bus
        .publish(new_event(
            EventType::TimerStarted,
            "test",
            EventPayload::Timer(stagepilot_core::events::TimerPayload {
                duration_seconds: 120,
                song: r.store.snapshot().current_song.clone(),
                started_at: Some(started_at),
                ..Default::default()
            }),
        ))
        .await;
    until("timer running", || {
        r.store.snapshot().timer.status == stagepilot_core::state::TimerStatus::Running
    })
    .await;

    // 2. Pause at 20 s.
    {
        let mut s = fake.state.lock().unwrap();
        s.playing = false;
        s.position = 20.0;
    }
    fake.beat();
    until("paused", || {
        r.store.snapshot().timer.status == stagepilot_core::state::TimerStatus::Stopped
    })
    .await;

    // 3. Resume at 20 s: the heartbeat that reports playing again.
    let sent = Utc::now();
    {
        let mut s = fake.state.lock().unwrap();
        s.playing = true;
    }
    fake.beat();
    until("resumed", || {
        r.store.snapshot().timer.status == stagepilot_core::state::TimerStatus::Running
    })
    .await;
    let timer = r.store.snapshot().timer.clone();
    let expected = |t: chrono::DateTime<Utc>| 20.0 + (t - sent).num_milliseconds() as f64 / 1000.0;
    for after in [0, 60] {
        let at = sent + chrono::Duration::seconds(after);
        let error = timer_position_at(&timer, at) - expected(at);
        eprintln!("resume: timer minus heartbeat position {error:+.3} s at +{after} s");
        assert!(
            error.abs() < TOLERANCE_S,
            "resume error {error} at +{after}"
        );
    }

    // 4. Seek forward to 90 s while playing (Playback's waveformSeek message).
    let sent = Utc::now();
    {
        let mut s = fake.state.lock().unwrap();
        s.position = 90.0;
    }
    fake.send_raw(r#"{"waveformSeek":{"sequenceTime":90.0}}"#);
    until("seeked", || {
        r.store.snapshot().timer.position_seconds == Some(90.0)
    })
    .await;
    let timer = r.store.snapshot().timer.clone();
    for after in [0, 60] {
        let at = sent + chrono::Duration::seconds(after);
        let want = 90.0 + after as f64;
        let error = timer_position_at(&timer, at) - want;
        eprintln!("seek: timer minus heartbeat position {error:+.3} s at +{after} s");
        assert!(error.abs() < TOLERANCE_S, "seek error {error} at +{after}");
    }
    r.plugin.stop().await.unwrap();
}

// ---- the consumer never stays stuck ---------------------------------------------------------

use stagepilot_core::state::TimerStatus;
use stagepilot_playback::normalizer::EventType as PbEvent;
use stagepilot_playback::plugin::{ConsumerLimits, DispatchHook};
use std::sync::atomic::{AtomicBool, Ordering};

/// A scanned rig with `tweak` applied to the plugin options.
async fn tuned_rig(fake: &FakePlayback, tweak: impl FnOnce(&mut PluginOptions)) -> Rig {
    songs(fake);
    let r = rig_built(
        MidiSource::PlaybackApi,
        Some("127.0.0.1"),
        fake.port,
        None,
        true,
        tweak,
    )
    .await;
    r.load_plan().await;
    r.plugin.start().await.unwrap();
    until("connected", || r.plugin.connection().connected).await;
    r.plugin.discover_song_order().await.unwrap();
    until("order valid", || !r.plugin.mapper_stale()).await;
    r
}

/// Make the countdown run the way the ProPresenter plugin does after a song start.
async fn run_timer(r: &Rig) {
    r.bus
        .publish(new_event(
            EventType::TimerStarted,
            "test",
            EventPayload::Timer(stagepilot_core::events::TimerPayload {
                duration_seconds: 200,
                song: r.store.snapshot().current_song.clone(),
                started_at: Some(chrono::Utc::now()),
                ..Default::default()
            }),
        ))
        .await;
    until("timer running", || {
        r.store.snapshot().timer.status == TimerStatus::Running
    })
    .await;
}

fn timer_status(r: &Rig) -> TimerStatus {
    r.store.snapshot().timer.status
}

/// A dispatcher step that never returns, for the first pause only (a hung downstream handler).
fn hang_on_first_pause() -> DispatchHook {
    let done = Arc::new(AtomicBool::new(false));
    Arc::new(move |o| {
        if o.event.kind == PbEvent::SongPaused && !done.swap(true, Ordering::SeqCst) {
            Some(Box::pin(std::future::pending::<()>()))
        } else {
            None
        }
    })
}

/// Play song 102, run the countdown, pause (the hung step), resume, pause again: the last
/// pause must still stop the timer.
async fn hang_then_later_events(fake: &FakePlayback, r: &Rig) {
    play_song(fake, r, 102).await.expect("song started");
    run_timer(r).await;
    fake.state.lock().unwrap().playing = false;
    fake.beat();
    until("first pause reached the hung step", || {
        r.plugin
            .events()
            .iter()
            .any(|e| e.event.kind == PbEvent::SongPaused)
    })
    .await;
    // The hung item is still not finished when the next events arrive behind it.
    fake.state.lock().unwrap().playing = true;
    fake.beat();
    until("resume seen", || {
        r.plugin
            .events()
            .iter()
            .any(|e| e.event.kind == PbEvent::SongResumed)
    })
    .await;
    fake.state.lock().unwrap().playing = false;
    fake.beat();
    until("the later pause stopped the timer", || {
        timer_status(r) == TimerStatus::Stopped
    })
    .await;
}

#[tokio::test]
async fn a_dispatch_step_that_never_returns_is_dropped_and_later_events_are_handled() {
    let fake = FakePlayback::start().await;
    let r = tuned_rig(&fake, |o| {
        o.dispatch_hook = Some(hang_on_first_pause());
        o.consumer = ConsumerLimits {
            item_timeout: Duration::from_millis(400),
            // The watchdog is out of the picture here: the bounded step does the work.
            stall_after: Duration::from_secs(3600),
            ..ConsumerLimits::default()
        };
    })
    .await;
    hang_then_later_events(&fake, &r).await;
    let stats = r.plugin.consumer_stats();
    assert_eq!(stats.step_timeouts, 1, "{stats:?}");
    assert_eq!(stats.watchdog_recoveries, 0, "{stats:?}");
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn the_watchdog_recovers_a_consumer_stuck_behind_a_hung_step() {
    let fake = FakePlayback::start().await;
    let r = tuned_rig(&fake, |o| {
        o.dispatch_hook = Some(hang_on_first_pause());
        o.consumer = ConsumerLimits {
            // No bound on the step itself: only the watchdog can get out.
            item_timeout: Duration::from_secs(3600),
            lock_wait: Duration::from_secs(3600),
            watchdog_interval: Duration::from_millis(50),
            stall_after: Duration::from_millis(500),
            ..ConsumerLimits::default()
        };
    })
    .await;
    hang_then_later_events(&fake, &r).await;
    let stats = r.plugin.consumer_stats();
    assert!(stats.watchdog_recoveries >= 1, "{stats:?}");
    assert_eq!(stats.step_timeouts, 0, "{stats:?}");
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn closing_and_settings_changes_are_not_held_up_by_a_hung_step() {
    // The consumer holds the dispatch lock while a step runs; a close that waited for it for
    // good would hang the app's shutdown and every settings save.
    let fake = FakePlayback::start().await;
    let r = tuned_rig(&fake, |o| {
        o.dispatch_hook = Some(hang_on_first_pause());
        o.consumer = ConsumerLimits {
            item_timeout: Duration::from_secs(3600),
            stall_after: Duration::from_secs(3600),
            lock_wait: Duration::from_millis(500),
            ..ConsumerLimits::default()
        };
    })
    .await;
    play_song(&fake, &r, 102).await.expect("song started");
    run_timer(&r).await;
    fake.state.lock().unwrap().playing = false;
    fake.beat();
    until("hung on the pause", || {
        r.plugin
            .events()
            .iter()
            .any(|e| e.event.kind == PbEvent::SongPaused)
    })
    .await;
    tokio::time::timeout(Duration::from_secs(10), r.plugin.stop())
        .await
        .expect("the plugin closed although a step was stuck")
        .unwrap();
    assert!(r.plugin.consumer_stats().step_timeouts >= 1);
}

#[tokio::test]
async fn not_playing_while_the_timer_runs_stops_the_timer() {
    // The rig stall: the song ends, Playback moves to the next song and stops there. It sends
    // song.ended and song.changed only, which start and stop nothing, so the timer ran on.
    let fake = FakePlayback::start().await;
    let r = tuned_rig(&fake, |o| {
        o.consumer = ConsumerLimits {
            not_playing_stop_after: Duration::from_millis(1500),
            ..ConsumerLimits::default()
        };
    })
    .await;
    play_song(&fake, &r, 102).await.expect("song started");
    run_timer(&r).await;
    {
        let mut s = fake.state.lock().unwrap();
        s.song = 103;
        s.position = 0.0;
        s.playing = false;
    }
    fake.beat();
    until("song.ended and the auto-advance seen", || {
        let kinds: Vec<_> = r.plugin.events().iter().map(|e| e.event.kind).collect();
        kinds.contains(&PbEvent::SongEnded) && kinds.contains(&PbEvent::SongChanged)
    })
    .await;
    assert_eq!(
        timer_status(&r),
        TimerStatus::Running,
        "the events alone change nothing"
    );
    // The ProPresenter plugin turns the stop request into `timer.stopped`; here the request
    // itself is what shows the timer was told to stop.
    until("the timer was told to stop on its own", || {
        r.store.snapshot().last_action.as_deref() == Some("stop_timer")
    })
    .await;
    assert!(r
        .events
        .lock()
        .unwrap()
        .iter()
        .any(|e| e.event_type == EventType::TimerStopRequested && e.source == "state_service"));
    assert_eq!(r.plugin.consumer_stats().not_playing_stops, 1);
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn a_song_that_ended_past_zero_leaves_the_countdown_running_until_the_next_song() {
    let fake = FakePlayback::start().await;
    let r = tuned_rig(&fake, |o| {
        o.consumer = ConsumerLimits {
            not_playing_stop_after: Duration::from_millis(500),
            ..ConsumerLimits::default()
        };
    })
    .await;
    r.service.set_keep_counting(Some(Arc::new(|| true)));
    play_song(&fake, &r, 102).await.expect("song started");
    run_timer(&r).await;
    let long_ago = chrono::Utc::now() - chrono::Duration::seconds(230);
    r.store.mutate(|s| s.timer.started_at = Some(long_ago));
    {
        let mut s = fake.state.lock().unwrap();
        s.song = 103;
        s.position = 0.0;
        s.playing = false;
    }
    fake.beat();
    until("the song is over", || r.store.snapshot().timer.song_over).await;
    // More quiet heartbeats say nothing new and never stop it.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let timer = r.store.snapshot().timer;
    assert_eq!(timer.status, TimerStatus::Running);
    assert_eq!(timer.started_at, Some(long_ago));
    assert_eq!(r.plugin.consumer_stats().not_playing_stops, 1);
    let asked = |r: &Rig| {
        let events = r.events.lock().unwrap();
        events
            .iter()
            .any(|e| e.event_type == EventType::TimerStopRequested)
    };
    assert!(!asked(&r));
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn a_countdown_started_by_hand_while_playback_is_idle_is_left_alone() {
    let fake = FakePlayback::start().await;
    let r = tuned_rig(&fake, |o| {
        o.consumer = ConsumerLimits {
            not_playing_stop_after: Duration::from_millis(500),
            ..ConsumerLimits::default()
        };
    })
    .await;
    // Playback has been idle for longer than the limit; then the operator starts the timer.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    play_song(&fake, &r, 102).await.expect("song started");
    {
        fake.state.lock().unwrap().playing = false;
    }
    fake.beat();
    tokio::time::sleep(Duration::from_millis(800)).await;
    run_timer(&r).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(timer_status(&r), TimerStatus::Running);
    assert_eq!(r.plugin.consumer_stats().not_playing_stops, 0);
    r.plugin.stop().await.unwrap();
}

#[tokio::test]
async fn a_slow_item_is_counted_and_logged_once_it_finishes() {
    let fake = FakePlayback::start().await;
    let slow: DispatchHook = Arc::new(|o| {
        (o.event.kind == PbEvent::SongStarted).then(|| {
            Box::pin(tokio::time::sleep(Duration::from_millis(400)))
                as Pin<Box<dyn Future<Output = ()> + Send>>
        })
    });
    let r = tuned_rig(&fake, |o| {
        o.dispatch_hook = Some(slow);
        o.consumer = ConsumerLimits {
            slow_item: Duration::from_millis(200),
            ..ConsumerLimits::default()
        };
    })
    .await;
    play_song(&fake, &r, 102).await.expect("song started");
    until("the slow item was counted", || {
        r.plugin.consumer_stats().slow_items >= 1
    })
    .await;
    assert_eq!(r.plugin.consumer_stats().step_timeouts, 0);
    r.plugin.stop().await.unwrap();
}
