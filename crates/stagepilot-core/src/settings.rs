//! Persistent settings, the on-disk store and the settings service: port of `core/settings.py`.
//!
//! Inline settings and the settings API use the original schema 2. The file store also supports
//! a disk-only schema in which Lighting maps live beside `settings.json`. Behaviour kept from Python:
//!
//! * path logic (`STAGEPILOT_SETTINGS_PATH`, `%APPDATA%`, `$XDG_CONFIG_HOME`);
//! * unknown keys are rejected on the top level and in `planning_center`, `onboarding` and
//!   `playback_api` (the models that set `extra="forbid"`); other sections ignore extras;
//! * the legacy `release_channel` key is dropped on load and never written back;
//! * a file with no `schema_version` is treated as version 1; `migrate_v1` moves untouched legacy
//!   installs to Playback and rewrites the file as version 2;
//! * the dashboard PIN hash lives in the file but is never serialised to API responses;
//! * writes are atomic (temp file in the same directory, fsync, rename).
//!
//! Added for the migration: before the first write over an existing file a one-time backup copy
//! `settings.json.pre-rust.bak` is made (never overwritten once it exists).

use crate::config::*;
use crate::credential_guard::GuardedCredentialStore;
use crate::settings_errors::map_serde_error;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use ts_rs::TS;

pub const SETTINGS_SCHEMA_VERSION: u8 = 2;
pub const KEYRING_SERVICE: &str = "StagePilot";
pub const KEYRING_ACCOUNT: &str = "planning-center-secret";
pub const KEYRING_ACCOUNT_OAUTH: &str = "planning-center-oauth";
/// The key StagePilot made for the Playback helper (the "Library Link"). Never in `settings.json`.
pub const KEYRING_ACCOUNT_PLAYBACK_LIBRARY: &str = "playback-library-key";
/// The key StagePilot made for the ProPresenter Link helper. Never in `settings.json`.
pub const KEYRING_ACCOUNT_PROPRESENTER_LINK: &str = "propresenter-link-key";
/// The pairing code of the StagePilot Companion (port and key), kept by StagePilot.
pub const KEYRING_ACCOUNT_COMPANION: &str = "companion-pairing";
/// The application version, injected by `build.rs` from `tauri.conf.json` (or `STAGEPILOT_VERSION`).
pub const APP_VERSION: &str = env!("STAGEPILOT_VERSION");
pub const BACKUP_SUFFIX: &str = "pre-rust.bak";

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct SettingsFileError(pub String);

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct CredentialStoreError(pub String);

// ---- persistent models ------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct PersistentPlanningCenterSettings {
    #[serde(default)]
    pub app_id: Option<String>,
    #[serde(default = "manual")]
    pub connection_method: ConnectionMethod,
    #[serde(default)]
    pub service_type_id: Option<String>,
    #[serde(default)]
    pub plan_title_preference: Option<String>,
    #[serde(default)]
    pub preferred_service_time: Option<String>,
    #[serde(default = "lookahead_default")]
    pub upcoming_lookahead_days: u16,
    #[serde(default = "pc_timeout_default")]
    pub request_timeout_seconds: f64,
}

fn manual() -> ConnectionMethod {
    ConnectionMethod::Manual
}
fn lookahead_default() -> u16 {
    30
}
fn pc_timeout_default() -> f64 {
    10.0
}

impl Default for PersistentPlanningCenterSettings {
    fn default() -> Self {
        Self {
            app_id: None,
            connection_method: ConnectionMethod::Manual,
            service_type_id: None,
            plan_title_preference: None,
            preferred_service_time: None,
            upcoming_lookahead_days: 30,
            request_timeout_seconds: 10.0,
        }
    }
}

fn strip_opt(v: &mut Option<String>) {
    *v = v
        .as_ref()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
}

impl PersistentPlanningCenterSettings {
    pub fn normalise(&mut self) {
        strip_opt(&mut self.app_id);
        strip_opt(&mut self.service_type_id);
        strip_opt(&mut self.plan_title_preference);
        strip_opt(&mut self.preferred_service_time);
    }

    pub fn validate(&self, path: &[Value], errors: &mut Errors) {
        if let Some(v) = &self.app_id {
            check_len(errors, path, "app_id", v, 0, 255);
        }
        if let Some(v) = &self.service_type_id {
            check_len(errors, path, "service_type_id", v, 0, 128);
        }
        if let Some(v) = &self.plan_title_preference {
            check_len(errors, path, "plan_title_preference", v, 0, 255);
        }
        if let Some(v) = &self.preferred_service_time {
            let b = v.as_bytes();
            let ok = b.len() == 5
                && b[2] == b':'
                && b[..2].iter().all(u8::is_ascii_digit)
                && b[3..].iter().all(u8::is_ascii_digit)
                && matches!((b[0], b[1]), (b'0' | b'1', _) | (b'2', b'0'..=b'3'))
                && b[3] <= b'5';
            if !ok {
                errors.push(Detail {
                    kind: "string_pattern_mismatch".into(),
                    loc: path_with(path, "preferred_service_time"),
                    msg: "String should match pattern '^([01]\\d|2[0-3]):[0-5]\\d$'".into(),
                    input: json!(v),
                    ctx: Some(json!({"pattern": "^([01]\\d|2[0-3]):[0-5]\\d$"})),
                });
            }
        }
        check_range(
            errors,
            path,
            "upcoming_lookahead_days",
            self.upcoming_lookahead_days,
            Some(0.0),
            Some(365.0),
            None,
        );
        check_range(
            errors,
            path,
            "request_timeout_seconds",
            self.request_timeout_seconds,
            Some(1.0),
            Some(60.0),
            None,
        );
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct OnboardingSettings {
    #[serde(default)]
    pub general_completed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PlanningCenterLengthUndo {
    pub service_type_id: String,
    pub plan_id: String,
    pub item_id: String,
    pub title: String,
    pub old_length: i64,
    pub new_length: i64,
    pub written_at: DateTime<Utc>,
    #[serde(default)]
    pub pending_from_length: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct PersistentSettings {
    #[serde(default)]
    pub planning_center_length_undo: Vec<PlanningCenterLengthUndo>,
    #[serde(default = "schema_default")]
    pub schema_version: u8,
    #[serde(default)]
    pub onboarding: OnboardingSettings,
    #[serde(default)]
    pub integration_modes: IntegrationModes,
    #[serde(default = "timezone_default")]
    pub timezone: String,
    #[serde(default = "log_level_default")]
    pub log_level: LogLevel,
    #[serde(default = "server_port_default")]
    pub server_port: u16,
    #[serde(default)]
    pub lan_access: bool,
    #[serde(default = "pin_enabled_default")]
    pub web_dashboard_pin_enabled: bool,
    /// Stored in the file, never serialised to API responses (`exclude=True` in Python).
    #[serde(default, skip_serializing)]
    #[ts(skip)]
    pub web_dashboard_pin_hash: Option<String>,
    #[serde(default)]
    pub planning_center: PersistentPlanningCenterSettings,
    #[serde(default)]
    pub midi: MidiSettings,
    #[serde(default)]
    pub playback_api: PlaybackApiSettings,
    /// The optional Playback library connection (see `PlaybackLibrarySettings`). Left out of the
    /// saved file while it is off, so an older file saves back unchanged.
    #[serde(default, skip_serializing_if = "PlaybackLibrarySettings::is_default")]
    #[ts(optional, as = "Option<PlaybackLibrarySettings>")]
    pub playback_library: PlaybackLibrarySettings,
    /// File only, no screen: whether StagePilot installs a newer Library Link / Lightkey helper by itself when it starts (see
    /// `docs/configuration.md`). On unless the file says `false`; left out of the saved file while it is on, so an older file saves back
    /// unchanged.
    #[serde(
        default = "helper_auto_update_default",
        skip_serializing_if = "is_true"
    )]
    #[ts(optional, as = "Option<bool>")]
    pub helper_auto_update: bool,
    /// Live mode (AG-38): StagePilot follows what people change in Playback, puts the songs in ProPresenter and writes the lengths to
    /// Planning Center by itself. A person's switch, changed by its own route only (`PUT /api/v1/playback-api/live-mode`). Off, and left out
    /// of the saved file while it is off, so an older file reads as off and saves back unchanged.
    #[serde(default, skip_serializing_if = "is_false")]
    #[ts(optional, as = "Option<bool>")]
    pub live_mode: bool,
    /// The song countdown stops when Playback has ended the song. Off (and left out of the saved file while it is): it goes on past zero
    /// until the next countdown starts. Changed by its own route only (`PUT /api/v1/propresenter/countdown`).
    #[serde(default, skip_serializing_if = "is_false")]
    #[ts(optional, as = "Option<bool>")]
    pub stop_countdown_with_song: bool,
    #[serde(default)]
    pub network_midi: NetworkMidiSettings,
    #[serde(default)]
    pub lights: LightsSettings,
    #[serde(default)]
    pub propresenter: ProPresenterSettings,
}

fn schema_default() -> u8 {
    SETTINGS_SCHEMA_VERSION
}
fn timezone_default() -> String {
    "America/Los_Angeles".into()
}
fn log_level_default() -> LogLevel {
    LogLevel::Info
}
fn server_port_default() -> u16 {
    8765
}
fn pin_enabled_default() -> bool {
    true
}
fn helper_auto_update_default() -> bool {
    true
}
fn is_true(value: &bool) -> bool {
    *value
}
fn is_false(value: &bool) -> bool {
    !*value
}

impl Default for PersistentSettings {
    fn default() -> Self {
        Self {
            planning_center_length_undo: vec![],
            schema_version: SETTINGS_SCHEMA_VERSION,
            onboarding: OnboardingSettings::default(),
            integration_modes: IntegrationModes::default(),
            timezone: timezone_default(),
            log_level: LogLevel::Info,
            server_port: 8765,
            lan_access: false,
            web_dashboard_pin_enabled: true,
            web_dashboard_pin_hash: None,
            planning_center: PersistentPlanningCenterSettings::default(),
            midi: MidiSettings::default(),
            playback_api: PlaybackApiSettings::default(),
            playback_library: PlaybackLibrarySettings::default(),
            helper_auto_update: true,
            live_mode: false,
            stop_countdown_with_song: false,
            network_midi: NetworkMidiSettings::default(),
            lights: LightsSettings::default(),
            propresenter: ProPresenterSettings::default(),
        }
    }
}

/// The outcome of the `migrate_v1` before-validator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migration {
    pub from_schema: u8,
    pub chose_midi: bool,
    pub midi_source: Option<String>,
}

pub fn valid_timezone(name: &str) -> bool {
    name.parse::<chrono_tz::Tz>().is_ok()
}

impl PersistentSettings {
    /// `migrate_v1` (before-validator): drop `release_channel`; a `schema_version` of exactly
    /// integer 1 moves an untouched install to Playback and becomes 2. Returns the migrated value
    /// and a description when a version migration happened.
    /// Whether [`Self::migrate_v1`] would change this value (it only ever touches these).
    fn needs_migration(value: &Value) -> bool {
        let Value::Object(map) = value else {
            return false;
        };
        map.contains_key("release_channel")
            || map
                .get("schema_version")
                .is_some_and(|v| v.as_i64() == Some(1) && v.is_i64() || v.as_u64() == Some(1))
            || matches!(map.get("lights"), Some(Value::Object(l)) if !l.contains_key("method") && !l.is_empty())
    }

    pub fn migrate_v1(value: Value) -> (Value, Option<Migration>) {
        let Value::Object(mut map) = value else {
            return (value, None);
        };
        map.remove("release_channel");
        let is_v1 = map
            .get("schema_version")
            .is_some_and(|v| v.as_i64() == Some(1) && v.is_i64() || v.as_u64() == Some(1));
        // `lights` saved before OSC existed has no method and keeps sending MIDI.
        if let Some(Value::Object(lights)) = map.get_mut("lights") {
            if !lights.contains_key("method") && !lights.is_empty() {
                lights.insert("method".into(), json!("midi"));
            }
        }
        if !is_v1 {
            return (Value::Object(map), None);
        }
        let modes = map.get("integration_modes").cloned().unwrap_or(json!({}));
        let Value::Object(mut modes) = modes else {
            return (Value::Object(map), None);
        };
        let chose_midi = modes.get("midi_source") == Some(&json!("real"))
            && map
                .get("midi")
                .and_then(|m| m.as_object())
                .and_then(|m| m.get("input_name"))
                .is_some_and(|n| match n {
                    Value::Null => false,
                    Value::String(s) => !s.is_empty(),
                    _ => true,
                });
        if !chose_midi {
            modes.insert("midi_source".into(), json!("playback_api"));
        }
        let midi_source = modes
            .get("midi_source")
            .and_then(|v| v.as_str())
            .map(String::from);
        map.insert("integration_modes".into(), Value::Object(modes));
        map.insert("schema_version".into(), json!(SETTINGS_SCHEMA_VERSION));
        (
            Value::Object(map),
            Some(Migration {
                from_schema: 1,
                chose_midi,
                midi_source,
            }),
        )
    }

    /// Validate a JSON value exactly like `PersistentSettings.model_validate`. The error list
    /// uses pydantic's shape (`type`, `loc`, `msg`, `input`).
    pub fn from_value(value: Value) -> Result<(Self, Option<Migration>), Errors> {
        Self::from_value_ref(&value)
    }

    /// [`Self::from_value`] on a borrowed value. Nothing is copied unless the file needs a
    /// migration (a settings file with a song at the caps is over 100 MB: three copies of it
    /// were most of the load time).
    pub fn from_value_ref(value: &Value) -> Result<(Self, Option<Migration>), Errors> {
        if !value.is_object() {
            return Err(vec![Detail {
                kind: "model_type".into(),
                loc: vec![],
                msg: "Input should be a valid dictionary or instance of PersistentSettings".into(),
                input: value.clone(),
                ctx: Some(json!({"class_name": "PersistentSettings"})),
            }]);
        }
        let (migrated, migration): (std::borrow::Cow<'_, Value>, _) =
            if Self::needs_migration(value) {
                let (migrated, migration) = Self::migrate_v1(value.clone());
                (std::borrow::Cow::Owned(migrated), migration)
            } else {
                (std::borrow::Cow::Borrowed(value), None)
            };
        let mut parsed: Self = serde_path_to_error::deserialize(&*migrated)
            .map_err(|e| vec![map_serde_error(&e, &migrated, value)])?;
        // schema_version is a Literal[2]
        if parsed.schema_version != SETTINGS_SCHEMA_VERSION {
            return Err(vec![Detail {
                kind: "literal_error".into(),
                loc: vec![json!("schema_version")],
                msg: "Input should be 2".into(),
                input: json!(parsed.schema_version),
                ctx: Some(json!({"expected": "2"})),
            }]);
        }
        parsed.normalise();
        let mut errors = Vec::new();
        parsed.validate(&mut errors);
        if errors.is_empty() {
            Ok((parsed, migration))
        } else {
            Err(errors)
        }
    }

    pub fn normalise(&mut self) {
        self.planning_center.normalise();
        self.midi.normalise();
        self.playback_api.normalise();
        self.playback_library.normalise();
        self.network_midi.normalise();
        self.lights.normalise();
        self.propresenter.normalise();
    }

    pub fn validate(&self, errors: &mut Errors) {
        if !valid_timezone(&self.timezone) {
            value_error(
                errors,
                &[json!("timezone")],
                &format!("Unknown IANA timezone: {}", self.timezone),
                json!(self.timezone),
            );
        }
        check_range(
            errors,
            &[],
            "server_port",
            self.server_port,
            Some(1.0),
            Some(65535.0),
            None,
        );
        self.planning_center
            .validate(&[json!("planning_center")], errors);
        self.midi.validate(&[json!("midi")], errors);
        self.playback_api.validate(&[json!("playback_api")], errors);
        self.playback_library
            .validate(&[json!("playback_library")], errors);
        self.network_midi.validate(&[json!("network_midi")], errors);
        self.lights.validate(&[json!("lights")], errors);
        self.propresenter.validate(&[json!("propresenter")], errors);
    }

    /// The file payload: the API serialisation plus the PIN hash when set.
    pub fn to_file_value(&self) -> Value {
        let mut value = serde_json::to_value(self).unwrap_or(Value::Null);
        if let (Some(hash), Value::Object(map)) = (&self.web_dashboard_pin_hash, &mut value) {
            map.insert("web_dashboard_pin_hash".into(), json!(hash));
        }
        value
    }

    /// The settings document without the independently persisted song data.
    pub fn without_cue_data(&self) -> Self {
        let mut out = self.clone();
        out.lights.cue_maps.clear();
        out.lights.cue_revisions.clear();
        out
    }
}

// ---- runtime settings (the part of Python `Settings` this phase needs) ------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeSettings {
    pub version: String,
    pub bind_host: String,
    pub bind_port: u16,
    pub log_level: String,
    pub integration_modes: IntegrationModes,
    pub timezone: String,
    pub midi_enabled: bool,
    pub propresenter_enabled: bool,
    pub recent_event_limit: usize,
    pub recent_error_limit: usize,
    /// The MIDI, lighting and ProPresenter sections as resolved for this run: saved settings with
    /// the `STAGEPILOT_MIDI_*`, `STAGEPILOT_LIGHTS_*` and `STAGEPILOT_PROPRESENTER_*` overrides
    /// applied.
    pub midi: MidiSettings,
    pub lights: LightsSettings,
    pub propresenter: ProPresenterSettings,
}

impl RuntimeSettings {
    pub fn uses_demo_service(&self) -> bool {
        self.integration_modes.service_source == ServiceSource::Demo
    }

    /// `Settings(demo_mode=True)`: demo service, simulated MIDI and timer output.
    pub fn demo() -> Self {
        Self::from_persistent(&PersistentSettings {
            integration_modes: IntegrationModes {
                service_source: ServiceSource::Demo,
                midi_source: MidiSource::Simulated,
                timer_output: TimerOutput::Simulated,
            },
            ..PersistentSettings::default()
        })
    }

    pub fn from_persistent(p: &PersistentSettings) -> Self {
        Self {
            version: APP_VERSION.into(),
            bind_host: if p.lan_access { "0.0.0.0" } else { "127.0.0.1" }.into(),
            bind_port: p.server_port,
            log_level: serde_json::to_value(p.log_level)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_else(|| "INFO".into()),
            integration_modes: p.integration_modes.clone(),
            timezone: p.timezone.clone(),
            midi_enabled: p.integration_modes.midi_source != MidiSource::Simulated,
            propresenter_enabled: p.integration_modes.timer_output == TimerOutput::Propresenter,
            recent_event_limit: 100,
            recent_error_limit: 50,
            // `to_runtime`: the enabled flags follow the integration modes, not the saved flags.
            midi: MidiSettings {
                enabled: p.integration_modes.midi_source != MidiSource::Simulated,
                ..p.midi.clone()
            },
            lights: p.lights.clone(),
            propresenter: ProPresenterSettings {
                enabled: p.integration_modes.timer_output == TimerOutput::Propresenter,
                ..p.propresenter.clone()
            },
        }
    }
}

fn truthy(value: &str) -> bool {
    matches!(value.to_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

/// The `STAGEPILOT_*` overrides ported so far: host, port, log level, timezone, integration modes
/// and the MIDI, lighting and ProPresenter sections.
pub fn apply_environment(runtime: &mut RuntimeSettings, environ: &BTreeMap<String, String>) {
    apply_output_environment(runtime, environ);
    if let Some(v) = environ.get("STAGEPILOT_HOST") {
        runtime.bind_host = v.clone();
    }
    if let Some(v) = environ
        .get("STAGEPILOT_PORT")
        .and_then(|v| v.trim().parse::<u16>().ok())
    {
        if v >= 1 {
            runtime.bind_port = v;
        }
    }
    if let Some(v) = environ.get("STAGEPILOT_LOG_LEVEL") {
        runtime.log_level = v.to_uppercase();
    }
    if let Some(v) = environ.get("STAGEPILOT_TIMEZONE") {
        if valid_timezone(v) {
            runtime.timezone = v.clone();
        }
    }
    let modes = &mut runtime.integration_modes;
    if let Some(v) = environ.get("STAGEPILOT_DEMO_MODE") {
        modes.service_source = if truthy(v) {
            ServiceSource::Demo
        } else {
            ServiceSource::PlanningCenter
        };
    }
    if let Some(v) = environ.get("STAGEPILOT_DEMO_SIMULATE_MIDI") {
        modes.midi_source = if truthy(v) {
            MidiSource::Simulated
        } else {
            MidiSource::Real
        };
    }
    if let Some(v) = environ.get("STAGEPILOT_DEMO_SIMULATE_PROPRESENTER") {
        modes.timer_output = if truthy(v) {
            TimerOutput::Simulated
        } else {
            TimerOutput::Propresenter
        };
    }
    if let Some(v) = environ.get("STAGEPILOT_MIDI_ENABLED") {
        let enabled = truthy(v);
        runtime.midi_enabled = enabled;
        runtime.midi.enabled = enabled;
        if !environ.contains_key("STAGEPILOT_DEMO_SIMULATE_MIDI") {
            modes.midi_source = if enabled {
                MidiSource::Real
            } else {
                MidiSource::Simulated
            };
        }
    }
    if let Some(v) = environ.get("STAGEPILOT_PROPRESENTER_ENABLED") {
        let enabled = truthy(v);
        runtime.propresenter_enabled = enabled;
        runtime.propresenter.enabled = enabled;
        if !environ.contains_key("STAGEPILOT_DEMO_SIMULATE_PROPRESENTER") {
            modes.timer_output = if enabled {
                TimerOutput::Propresenter
            } else {
                TimerOutput::Simulated
            };
        }
    }
    if let Some(v) = environ.get("STAGEPILOT_SERVICE_SOURCE") {
        match v.as_str() {
            "demo" => modes.service_source = ServiceSource::Demo,
            "planning_center" => modes.service_source = ServiceSource::PlanningCenter,
            _ => {}
        }
    }
    if let Some(v) = environ.get("STAGEPILOT_MIDI_SOURCE") {
        let source = match v.as_str() {
            "simulated" => Some(MidiSource::Simulated),
            "real" => Some(MidiSource::Real),
            "playback_api" => Some(MidiSource::PlaybackApi),
            _ => None,
        };
        if let Some(source) = source {
            modes.midi_source = source;
            runtime.midi_enabled = source == MidiSource::Real;
            runtime.midi.enabled = source == MidiSource::Real;
        }
    }
    if let Some(v) = environ.get("STAGEPILOT_TIMER_OUTPUT") {
        let output = match v.as_str() {
            "simulated" => Some(TimerOutput::Simulated),
            "propresenter" => Some(TimerOutput::Propresenter),
            _ => None,
        };
        if let Some(output) = output {
            modes.timer_output = output;
            runtime.propresenter_enabled = output == TimerOutput::Propresenter;
            runtime.propresenter.enabled = output == TimerOutput::Propresenter;
        }
    }
}

fn env_optional(environ: &BTreeMap<String, String>, name: &str) -> Option<Option<String>> {
    environ.get(name).map(|v| {
        let trimmed = v.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    })
}

fn env_number<T: std::str::FromStr>(environ: &BTreeMap<String, String>, name: &str) -> Option<T> {
    environ.get(name).and_then(|v| v.trim().parse::<T>().ok())
}

/// MIDI / lights / ProPresenter overrides (`_environment_overrides`). Python builds the section
/// from the saved values plus these and re-validates it, failing start-up on a bad value; here a
/// section whose overridden values do not validate is left as saved (the bad override is ignored).
fn apply_output_environment(runtime: &mut RuntimeSettings, environ: &BTreeMap<String, String>) {
    let mut midi = runtime.midi.clone();
    if let Some(v) = env_optional(environ, "STAGEPILOT_MIDI_INPUT_NAME") {
        midi.input_name = v;
    }
    if let Some(v) = env_number(environ, "STAGEPILOT_MIDI_CHANNEL") {
        midi.channel = v;
    }
    if let Some(v) = env_number(environ, "STAGEPILOT_MIDI_NOTE") {
        midi.note = v;
    }
    if let Some(v) = env_number(environ, "STAGEPILOT_MIDI_DEBOUNCE_MS") {
        midi.debounce_ms = v;
    }
    let velocities = [
        ("STAGEPILOT_MIDI_START_NEXT_VELOCITY", 0),
        ("STAGEPILOT_MIDI_RESTART_CURRENT_VELOCITY", 1),
        ("STAGEPILOT_MIDI_PREVIOUS_VELOCITY", 2),
        ("STAGEPILOT_MIDI_NEXT_VELOCITY", 3),
        ("STAGEPILOT_MIDI_RELOAD_PLAN_VELOCITY", 4),
        ("STAGEPILOT_MIDI_STOP_TIMER_VELOCITY", 5),
    ];
    for (name, slot) in velocities {
        if let Some(v) = env_number::<u8>(environ, name) {
            let m = &mut midi.mappings;
            let target = match slot {
                0 => &mut m.start_next,
                1 => &mut m.restart_current,
                2 => &mut m.previous,
                3 => &mut m.next,
                4 => &mut m.reload_plan,
                _ => &mut m.stop_timer,
            };
            *target = Some(v);
        }
    }
    midi.normalise();
    let mut errors = Vec::new();
    midi.validate(&[], &mut errors);
    if errors.is_empty() {
        runtime.midi = midi;
    }

    let mut lights = runtime.lights.clone();
    if let Some(v) = env_optional(environ, "STAGEPILOT_LIGHTS_OUTPUT_NAME") {
        lights.output_name = v;
    }
    if let Some(v) = env_number(environ, "STAGEPILOT_LIGHTS_CHANNEL") {
        lights.channel = v;
    }
    if let Some(v) = env_number(environ, "STAGEPILOT_LIGHTS_PULSE_MS") {
        lights.pulse_ms = v;
    }
    if let Some(v) = environ.get("STAGEPILOT_LIGHTS_METHOD") {
        match v.to_lowercase().as_str() {
            "osc" => lights.method = LightingMethod::Osc,
            "midi" => lights.method = LightingMethod::Midi,
            _ => {}
        }
    }
    if let Some(v) = environ.get("STAGEPILOT_LIGHTS_OSC_HOST") {
        lights.osc_host = v.clone();
    }
    if let Some(v) = env_number(environ, "STAGEPILOT_LIGHTS_OSC_PORT") {
        lights.osc_port = v;
    }
    if let Some(v) = environ.get("STAGEPILOT_LIGHTS_ENABLED") {
        lights.enabled = truthy(v);
    }
    // These overrides cannot change a song's data. The loader/lighting writer has already
    // checked the maps; don't make a deep copy of all their rows on every settings save.
    lights.normalise_controls();
    let mut errors = Vec::new();
    lights.validate_controls(&[], &mut errors);
    if errors.is_empty() {
        runtime.lights = lights;
    }

    let mut pp = runtime.propresenter.clone();
    if let Some(v) = environ.get("STAGEPILOT_PROPRESENTER_HOST") {
        pp.host = v.clone();
    }
    if let Some(v) = env_number(environ, "STAGEPILOT_PROPRESENTER_PORT") {
        pp.port = v;
    }
    if let Some(v) = environ.get("STAGEPILOT_PROPRESENTER_TIMER_NAME") {
        pp.timer_name = v.clone();
    }
    if let Some(v) = environ.get("STAGEPILOT_PROPRESENTER_LOOK_ID") {
        pp.look_id = Some(v.clone());
    }
    for (name, field) in [
        ("STAGEPILOT_PROPRESENTER_TIMEOUT_SECONDS", 0),
        ("STAGEPILOT_PROPRESENTER_RECONNECT_INITIAL_SECONDS", 1),
        ("STAGEPILOT_PROPRESENTER_RECONNECT_MAX_SECONDS", 2),
        ("STAGEPILOT_PROPRESENTER_HEALTH_CHECK_SECONDS", 3),
    ] {
        if let Some(v) = env_number::<f64>(environ, name) {
            match field {
                0 => pp.request_timeout_seconds = v,
                1 => pp.reconnect_initial_seconds = v,
                2 => pp.reconnect_max_seconds = v,
                _ => pp.health_check_interval_seconds = v,
            }
        }
    }
    pp.normalise();
    let mut errors = Vec::new();
    pp.validate(&[], &mut errors);
    if errors.is_empty() {
        runtime.propresenter = pp;
    }
}

/// Make one song's cue map safe to save: repair what can be repaired losslessly (logged as
/// `lightkey_map_repaired`), then check it with the rules the settings loader uses. `Err` is a
/// plain-language reason and the map must not be written.
pub fn prepare_cue_map_for_save(map: &mut crate::config::SongLightingCueMap) -> Result<(), String> {
    map.normalise();
    let changes = map.repair_lossless();
    if !changes.is_empty() {
        tracing::warn!(
            song = %map.song_title,
            song_key = %map.song_key,
            changes = %changes.join("; "),
            "lightkey_map_repaired"
        );
    }
    crate::config::check_cue_map(map).map_err(|reason| {
        tracing::error!(
            song = %map.song_title,
            song_key = %map.song_key,
            reason = %reason,
            "lightkey_map_refused"
        );
        format!(
            "The lighting data for {} is not valid ({reason}), so it was not saved and your settings were left as they were. Record the song again.",
            map.song_title
        )
    })
}

// ---- stores -----------------------------------------------------------------------------------

pub trait SettingsStore: Send + Sync {
    fn load(&self) -> Result<Option<PersistentSettings>, SettingsFileError>;
    fn save(&self, settings: &PersistentSettings) -> Result<(), SettingsFileError>;
    /// The settings file, when this store is a file (other files, such as the Lightkey takes,
    /// live next to it). In-memory stores have none.
    fn path(&self) -> Option<PathBuf> {
        None
    }
    /// Set when the saved settings are not in use (corrupt, or from a newer StagePilot).
    fn degraded(&self) -> Option<SettingsDegraded> {
        None
    }
    /// Plain-language notices from the last load that do not stop the settings from being used
    /// (a song's lighting data that was damaged and set aside).
    fn notices(&self) -> Vec<String> {
        Vec::new()
    }
    /// The songs behind `notices`, as `(song key, song title)`.
    fn set_aside(&self) -> Vec<(String, String)> {
        Vec::new()
    }
}

pub fn default_settings_path(environ: &BTreeMap<String, String>) -> PathBuf {
    if let Some(v) = environ
        .get("STAGEPILOT_SETTINGS_PATH")
        .filter(|v| !v.is_empty())
    {
        return expand_user(v);
    }
    let home = || {
        environ
            .get("HOME")
            .or_else(|| environ.get("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_default()
    };
    let base = if cfg!(windows) {
        match environ.get("APPDATA") {
            Some(v) if !v.is_empty() => PathBuf::from(v),
            _ => home().join("AppData").join("Roaming"),
        }
    } else {
        match environ.get("XDG_CONFIG_HOME") {
            Some(v) => PathBuf::from(v),
            None => home().join(".config"),
        }
    };
    base.join("StagePilot").join("settings.json")
}

fn expand_user(value: &str) -> PathBuf {
    if let Some(rest) = value.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(value)
}

pub fn process_environment() -> BTreeMap<String, String> {
    std::env::vars().collect()
}

pub use crate::settings_file::{SettingsDegraded, SettingsFileStore};

#[derive(Default)]
pub struct MemorySettingsStore {
    settings: Mutex<Option<PersistentSettings>>,
}

impl MemorySettingsStore {
    pub fn new(settings: Option<PersistentSettings>) -> Self {
        Self {
            settings: Mutex::new(settings),
        }
    }
}

impl SettingsStore for MemorySettingsStore {
    fn load(&self) -> Result<Option<PersistentSettings>, SettingsFileError> {
        Ok(self
            .settings
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone())
    }
    fn save(&self, settings: &PersistentSettings) -> Result<(), SettingsFileError> {
        *self.settings.lock().unwrap_or_else(|p| p.into_inner()) = Some(settings.clone());
        Ok(())
    }
}

// ---- credentials ------------------------------------------------------------------------------

/// Whether a credential store is answering. Only the guarded stores can be anything but `Ready`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialAccess {
    Ready,
    /// A keychain call is waiting (for example on a system approval dialog).
    Waiting,
    /// The keychain refused or failed; it is tried again later.
    Refused,
}

pub trait CredentialStore: Send + Sync {
    fn get_secret(&self) -> Result<Option<String>, CredentialStoreError>;
    fn set_secret(&self, secret: &str) -> Result<(), CredentialStoreError>;
    fn remove_secret(&self) -> Result<(), CredentialStoreError>;
    /// Whether the store is answering now. Plain stores always are.
    fn access(&self) -> CredentialAccess {
        CredentialAccess::Ready
    }
    /// Try again now what failed earlier (a refused read, an unsaved write). Never blocks.
    fn retry(&self) {}
}

#[derive(Default)]
pub struct MemoryCredentialStore {
    secret: Mutex<Option<String>>,
}

impl MemoryCredentialStore {
    pub fn new(secret: Option<String>) -> Self {
        Self {
            secret: Mutex::new(secret),
        }
    }
}

impl CredentialStore for MemoryCredentialStore {
    fn get_secret(&self) -> Result<Option<String>, CredentialStoreError> {
        Ok(self
            .secret
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone())
    }
    fn set_secret(&self, secret: &str) -> Result<(), CredentialStoreError> {
        *self.secret.lock().unwrap_or_else(|p| p.into_inner()) = Some(secret.to_string());
        Ok(())
    }
    fn remove_secret(&self) -> Result<(), CredentialStoreError> {
        *self.secret.lock().unwrap_or_else(|p| p.into_inner()) = None;
        Ok(())
    }
}

/// The keychain itself could not be used (locked, denied, missing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeychainUnavailable;

/// One keychain account. The real one is the OS keychain; tests swap in a counting fake.
pub trait KeychainBackend: Send + Sync {
    /// `Ok(None)` when no entry exists; `Err` when the keychain itself is unavailable.
    fn read(&self) -> Result<Option<String>, KeychainUnavailable>;
    fn write(&self, secret: &str) -> Result<(), KeychainUnavailable>;
    /// Removing an entry that does not exist is not an error.
    fn delete(&self) -> Result<(), KeychainUnavailable>;
}

/// The OS keychain entry for one account (service `StagePilot`). On macOS this is the legacy
/// per-account item: kept for migration and for older apps, never written or deleted.
pub struct OsKeychain {
    #[cfg_attr(
        not(any(windows, target_os = "macos", target_os = "linux")),
        allow(dead_code)
    )]
    account: String,
}

/// The keychain service in use. Rig verification A: STAGEPILOT_KEYRING_SERVICE points a test run
/// at its own scratch keychain service so it never touches the real StagePilot items. On macOS
/// the vault item and the legacy per-account items both follow it.
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
fn keyring_service() -> String {
    std::env::var("STAGEPILOT_KEYRING_SERVICE")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| KEYRING_SERVICE.to_string())
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
impl OsKeychain {
    fn entry(&self) -> Result<keyring::Entry, keyring::Error> {
        keyring::Entry::new(&keyring_service(), &self.account)
    }
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
impl KeychainBackend for OsKeychain {
    fn read(&self) -> Result<Option<String>, KeychainUnavailable> {
        match self.entry().and_then(|e| e.get_password()) {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(KeychainUnavailable),
        }
    }
    fn write(&self, secret: &str) -> Result<(), KeychainUnavailable> {
        self.entry()
            .and_then(|e| e.set_password(secret))
            .map_err(|_| KeychainUnavailable)
    }
    fn delete(&self) -> Result<(), KeychainUnavailable> {
        match self.entry().and_then(|e| e.delete_credential()) {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(KeychainUnavailable),
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
impl KeychainBackend for OsKeychain {
    fn read(&self) -> Result<Option<String>, KeychainUnavailable> {
        Err(KeychainUnavailable)
    }
    fn write(&self, _: &str) -> Result<(), KeychainUnavailable> {
        Err(KeychainUnavailable)
    }
    fn delete(&self) -> Result<(), KeychainUnavailable> {
        Err(KeychainUnavailable)
    }
}

/// OS keychain store. Same service (`StagePilot`) and accounts as the Python app, so a secret
/// saved by Python is read here and vice versa. Like Python, at most one keychain read per
/// launch (each read can raise a macOS password prompt); the in-memory copy follows our writes.
pub struct KeyringCredentialStore {
    backend: Box<dyn KeychainBackend>,
    cache: Mutex<Option<Option<String>>>,
}

impl KeyringCredentialStore {
    /// On macOS every account of the process lives in one shared keychain item (the vault, see
    /// `keychain_vault`), so an update asks for keychain access once, not once per account.
    /// Windows and Linux keep one keychain item per account.
    pub fn new(account: &str) -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::with_backend(Box::new(crate::keychain_vault::VaultAccount::new(
                crate::keychain_vault::vault_for_service(&keyring_service()),
                account,
            )))
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self::with_backend(Box::new(OsKeychain {
                account: account.to_string(),
            }))
        }
    }
    pub fn with_backend(backend: Box<dyn KeychainBackend>) -> Self {
        Self {
            backend,
            cache: Mutex::new(None),
        }
    }
    pub fn planning_center() -> Self {
        Self::new(KEYRING_ACCOUNT)
    }
    pub fn oauth() -> Self {
        Self::new(KEYRING_ACCOUNT_OAUTH)
    }
    pub fn playback_library() -> Self {
        Self::new(KEYRING_ACCOUNT_PLAYBACK_LIBRARY)
    }
    pub fn propresenter_link() -> Self {
        Self::new(KEYRING_ACCOUNT_PROPRESENTER_LINK)
    }
    pub fn companion() -> Self {
        Self::new(KEYRING_ACCOUNT_COMPANION)
    }
}

impl CredentialStore for KeyringCredentialStore {
    fn get_secret(&self) -> Result<Option<String>, CredentialStoreError> {
        let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(value) = cache.as_ref() {
            return Ok(value.clone());
        }
        let value = self.backend.read().map_err(|_| {
            CredentialStoreError("The secure credential store is unavailable.".into())
        })?;
        *cache = Some(value.clone());
        Ok(value)
    }

    fn set_secret(&self, secret: &str) -> Result<(), CredentialStoreError> {
        self.backend.write(secret).map_err(|_| {
            CredentialStoreError("The secure credential could not be saved.".into())
        })?;
        *self.cache.lock().unwrap_or_else(|p| p.into_inner()) = Some(Some(secret.to_string()));
        Ok(())
    }

    fn remove_secret(&self) -> Result<(), CredentialStoreError> {
        self.backend.delete().map_err(|_| {
            CredentialStoreError("The secure credential could not be removed.".into())
        })?;
        *self.cache.lock().unwrap_or_else(|p| p.into_inner()) = Some(None);
        Ok(())
    }
}

// ---- the service ------------------------------------------------------------------------------

struct ServiceState {
    persistent: PersistentSettings,
    runtime: Option<RuntimeSettings>,
    secret: Option<String>,
    warning: Option<String>,
    credential_saved: bool,
    /// The last Planning Center secret read did not succeed (keychain waiting or refused).
    secret_unread: bool,
}

pub struct SettingsService {
    store: Box<dyn SettingsStore>,
    /// Always a [`GuardedCredentialStore`]: a keychain that waits on a dialog never holds up
    /// startup or a request.
    credentials: Box<dyn CredentialStore>,
    environ: BTreeMap<String, String>,
    state: Mutex<ServiceState>,
    /// Held for every read-change-write, so two saves that overlap keep both changes. Only synchronous work happens under it:
    /// never a keychain question, a network call or a plugin.
    write: Mutex<()>,
    /// How many saves this process has made (0 at start). Bumped in the one place every save passes
    /// through, so a recording, a loudness take, a cue-map save and a settings save all count.
    revision: AtomicU64,
    /// How many full settings snapshots have been handed out (`snapshot`, `effective_snapshot`,
    /// `effective_runtime_settings`). Song rows are shared, but polling should still only read the fields it needs.
    copies: AtomicU64,
}

impl SettingsService {
    pub fn new(
        store: Box<dyn SettingsStore>,
        credentials: Box<dyn CredentialStore>,
        environ: BTreeMap<String, String>,
    ) -> Self {
        Self {
            store,
            credentials: Box::new(GuardedCredentialStore::new(Arc::from(credentials))),
            environ,
            state: Mutex::new(ServiceState {
                persistent: PersistentSettings::default(),
                runtime: None,
                secret: None,
                warning: None,
                credential_saved: false,
                secret_unread: false,
            }),
            write: Mutex::new(()),
            revision: AtomicU64::new(0),
            copies: AtomicU64::new(0),
        }
    }

    /// The number of saves since this process started. A copy of the settings read after this
    /// call holds at least those saves; it restarts at 0 with the process.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    /// Count a save that has reached disk and the in-memory copy.
    fn saved(&self) {
        self.revision.fetch_add(1, Ordering::SeqCst);
    }

    /// File-backed settings at the default path, keyring credentials, process environment.
    pub fn default_service() -> Self {
        let environ = process_environment();
        Self::new(
            Box::new(SettingsFileStore::new(default_settings_path(&environ))),
            Box::new(KeyringCredentialStore::planning_center()),
            environ,
        )
    }

    /// In-memory settings for explicitly configured instances (`SettingsService.ephemeral`).
    pub fn ephemeral(runtime: RuntimeSettings) -> Self {
        let persistent = PersistentSettings {
            integration_modes: runtime.integration_modes.clone(),
            timezone: runtime.timezone.clone(),
            ..PersistentSettings::default()
        };
        let service = Self::new(
            Box::new(MemorySettingsStore::new(Some(persistent.clone()))),
            Box::new(MemoryCredentialStore::default()),
            BTreeMap::new(),
        );
        {
            let mut s = service.lock();
            s.persistent = persistent;
            s.runtime = Some(runtime);
        }
        service
    }

    /// In-memory settings from a full `PersistentSettings` (contract profiles).
    pub fn ephemeral_persistent(persistent: PersistentSettings) -> Self {
        Self::ephemeral_with_secret(persistent, None)
    }

    /// Same, with a Planning Center secret already saved in the in-memory credential store.
    pub fn ephemeral_with_secret(persistent: PersistentSettings, secret: Option<String>) -> Self {
        let service = Self::new(
            Box::new(MemorySettingsStore::new(Some(persistent.clone()))),
            Box::new(MemoryCredentialStore::new(secret.clone())),
            BTreeMap::new(),
        );
        let runtime = service.resolve(&persistent);
        {
            let mut s = service.lock();
            s.persistent = persistent;
            s.runtime = Some(runtime);
            s.credential_saved = secret.is_some();
            s.secret = secret;
        }
        service
    }

    /// Path of the saved settings file; `None` for in-memory settings.
    pub fn settings_path(&self) -> Option<PathBuf> {
        self.store.path()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ServiceState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn pin(&self, names: &[&str]) -> Option<String> {
        names
            .iter()
            .find(|n| self.environ.contains_key(**n))
            .map(|n| n.to_string())
    }

    pub fn service_source_pin(&self) -> Option<String> {
        self.pin(&["STAGEPILOT_SERVICE_SOURCE", "STAGEPILOT_DEMO_MODE"])
    }
    pub fn timer_output_pin(&self) -> Option<String> {
        self.pin(&[
            "STAGEPILOT_TIMER_OUTPUT",
            "STAGEPILOT_DEMO_SIMULATE_PROPRESENTER",
            "STAGEPILOT_PROPRESENTER_ENABLED",
        ])
    }
    pub fn midi_pin(&self, enabled: bool) -> Option<String> {
        let mut names = vec!["STAGEPILOT_MIDI_SOURCE", "STAGEPILOT_DEMO_SIMULATE_MIDI"];
        if enabled {
            names.push("STAGEPILOT_MIDI_ENABLED");
        }
        self.pin(&names)
    }

    /// Why the saved settings are not in use, if they are not (`settings_degraded` in the API).
    pub fn degraded(&self) -> Option<SettingsDegraded> {
        self.store.degraded()
    }

    /// Notices from the last load (`settings_notice` in the API), or `None`.
    pub fn notice(&self) -> Option<String> {
        let notices = self.store.notices();
        if notices.is_empty() {
            None
        } else {
            Some(notices.join(" "))
        }
    }

    /// The songs set aside by the last load, as `(song key, song title)` (`settings_set_aside` in the API).
    pub fn set_aside(&self) -> Vec<(String, String)> {
        self.store.set_aside()
    }

    pub fn warning(&self) -> Option<String> {
        self.lock().warning.clone()
    }
    pub fn credential_saved(&self) -> bool {
        self.lock().credential_saved
    }

    /// The Planning Center secret could not be read at startup and has not been since.
    pub fn credential_unread(&self) -> bool {
        self.lock().secret_unread
    }

    /// Whether the keychain behind the Planning Center secret is answering.
    pub fn credential_access(&self) -> CredentialAccess {
        self.credentials.access()
    }

    /// Tries again a secret the keychain did not give at startup (waiting for a system dialog,
    /// or refused) and an unsaved write. Never blocks for more than the guard's short wait.
    /// `true` when the secret has just become available.
    pub fn refresh_credential(&self) -> bool {
        self.credentials.retry();
        if !self.lock().secret_unread {
            return false;
        }
        match self.credentials.get_secret() {
            Ok(secret) => {
                let mut s = self.lock();
                s.credential_saved = secret.is_some();
                s.secret = secret;
                s.secret_unread = false;
                if matches!(s.warning.as_deref(), Some(w) if w == crate::credential_guard::KEYCHAIN_WAITING || w == crate::credential_guard::KEYCHAIN_REFUSED)
                {
                    s.warning = None;
                }
                true
            }
            Err(_) => false,
        }
    }

    /// The saved Planning Center secret (the manual-connection PAT secret), for trusted backend
    /// integrations only. Never serialise it.
    pub fn planning_center_secret(&self) -> Option<String> {
        self.lock().secret.clone()
    }

    /// The process environment captured when the service was built (`STAGEPILOT_*` overrides).
    pub fn environ(&self) -> &BTreeMap<String, String> {
        &self.environ
    }

    /// Load settings from the store and resolve precedence: saved file, then environment.
    pub fn load(&self) -> RuntimeSettings {
        let mut warnings = Vec::new();
        let saved = match self.store.load() {
            Ok(s) => s,
            Err(e) => {
                warnings.push(e.0);
                None
            }
        };
        let persistent = saved.unwrap_or_default();
        let mut secret = None;
        let mut secret_unread = false;
        let pc = &persistent.planning_center;
        // No App ID means nothing usable is configured: do not touch the keychain at all (every
        // keychain read can prompt for the login password).
        if pc.app_id.is_some() || pc.connection_method == ConnectionMethod::Oauth {
            match self.credentials.get_secret() {
                Ok(s) => secret = s,
                Err(e) => {
                    secret_unread = true;
                    warnings.push(e.0);
                }
            }
        }
        let runtime = self.resolve(&persistent);
        let mut s = self.lock();
        s.secret_unread = secret_unread;
        s.persistent = persistent;
        s.credential_saved = secret.is_some();
        s.secret = secret;
        s.runtime = Some(runtime.clone());
        s.warning = if warnings.is_empty() {
            None
        } else {
            Some(warnings.join(" "))
        };
        runtime
    }

    fn resolve(&self, persistent: &PersistentSettings) -> RuntimeSettings {
        let mut runtime = RuntimeSettings::from_persistent(persistent);
        apply_environment(&mut runtime, &self.environ);
        runtime
    }

    pub fn snapshot(&self) -> PersistentSettings {
        self.copies.fetch_add(1, Ordering::Relaxed);
        self.lock().persistent.clone()
    }

    /// Everything but Lighting (its section is empty here): what the general settings page and the connections change. A small
    /// copy, however many songs are recorded.
    pub fn general_snapshot(&self) -> PersistentSettings {
        self.with_persistent(|p| PersistentSettings {
            planning_center_length_undo: p.planning_center_length_undo.clone(),
            schema_version: p.schema_version,
            onboarding: p.onboarding.clone(),
            integration_modes: p.integration_modes.clone(),
            timezone: p.timezone.clone(),
            log_level: p.log_level,
            server_port: p.server_port,
            lan_access: p.lan_access,
            web_dashboard_pin_enabled: p.web_dashboard_pin_enabled,
            web_dashboard_pin_hash: p.web_dashboard_pin_hash.clone(),
            planning_center: p.planning_center.clone(),
            midi: p.midi.clone(),
            playback_api: p.playback_api.clone(),
            playback_library: p.playback_library.clone(),
            helper_auto_update: p.helper_auto_update,
            live_mode: p.live_mode,
            stop_countdown_with_song: p.stop_countdown_with_song,
            network_midi: p.network_midi.clone(),
            lights: LightsSettings::default(),
            propresenter: p.propresenter.clone(),
        })
    }

    /// How many whole copies of the settings have been made since the process started (see the field).
    pub fn copies(&self) -> u64 {
        self.copies.load(Ordering::Relaxed)
    }

    /// Reads the saved settings in place: no copy is made, and `read` should return only what it needs (the lock is held while
    /// it runs, so it must be quick and must not call back into the service).
    pub fn with_persistent<R>(&self, read: impl FnOnce(&PersistentSettings) -> R) -> R {
        read(&self.lock().persistent)
    }

    /// The Playback API section and the MIDI source the effective settings give it (what the Playback plugin asks for on
    /// every check): only those two are copied, never every song's rows.
    pub fn effective_playback_api(&self) -> (MidiSource, PlaybackApiSettings) {
        let s = self.lock();
        let source = match &s.runtime {
            Some(runtime) => runtime.integration_modes.midi_source,
            None => s.persistent.integration_modes.midi_source,
        };
        (source, s.persistent.playback_api.clone())
    }

    /// Only the ProPresenter section of the effective runtime settings: a copy of the section, not of every song's rows.
    pub fn effective_propresenter_settings(&self) -> ProPresenterSettings {
        let mut s = self.lock();
        if s.runtime.is_none() {
            let r = self.resolve(&s.persistent);
            s.runtime = Some(r);
        }
        s.runtime.as_ref().map_or_else(
            || RuntimeSettings::demo().propresenter,
            |r| r.propresenter.clone(),
        )
    }

    /// The `propresenter` section exactly as `effective_snapshot` gives it (the output switch from the integration modes
    /// layered in), without a copy of everything else.
    pub fn effective_snapshot_propresenter(&self) -> ProPresenterSettings {
        let s = self.lock();
        match &s.runtime {
            None => s.persistent.propresenter.clone(),
            Some(runtime) => ProPresenterSettings {
                enabled: runtime.integration_modes.timer_output == TimerOutput::Propresenter,
                ..runtime.propresenter.clone()
            },
        }
    }

    /// Persisted settings with the environment's effective values layered in (`effective_snapshot`).
    pub fn effective_snapshot(&self) -> PersistentSettings {
        self.copies.fetch_add(1, Ordering::Relaxed);
        let s = self.lock();
        let Some(runtime) = &s.runtime else {
            return s.persistent.clone();
        };
        let mut out = s.persistent.clone();
        out.integration_modes = runtime.integration_modes.clone();
        out.timezone = runtime.timezone.clone();
        if let Ok(level) = serde_json::from_value::<LogLevel>(json!(runtime.log_level)) {
            out.log_level = level;
        }
        out.server_port = runtime.bind_port;
        out.lan_access = runtime.bind_host == "0.0.0.0";
        out.midi = MidiSettings {
            enabled: s.persistent.midi.enabled,
            ..runtime.midi.clone()
        };
        out.lights = runtime.lights.clone();
        out.propresenter = ProPresenterSettings {
            enabled: runtime.integration_modes.timer_output == TimerOutput::Propresenter,
            ..runtime.propresenter.clone()
        };
        out
    }

    /// Only the time zone of the effective runtime settings (a copy of one string, not of the whole runtime).
    pub fn effective_timezone(&self) -> String {
        let mut s = self.lock();
        if s.runtime.is_none() {
            let r = self.resolve(&s.persistent);
            s.runtime = Some(r);
        }
        s.runtime
            .as_ref()
            .map_or_else(|| RuntimeSettings::demo().timezone, |r| r.timezone.clone())
    }

    pub fn effective_runtime_settings(&self) -> RuntimeSettings {
        self.copies.fetch_add(1, Ordering::Relaxed);
        let mut s = self.lock();
        if s.runtime.is_none() {
            let r = self.resolve(&s.persistent.clone());
            s.runtime = Some(r);
        }
        s.runtime.clone().unwrap_or_else(RuntimeSettings::demo)
    }

    /// The one way to change saved settings: `change` gets them as they are now, and what it leaves is saved. Changes run one
    /// after the other, so none is lost. It must be quick and must not save through the service itself (it would wait for
    /// itself). When it fails, nothing is saved.
    pub fn update<R, E: From<SettingsFileError>>(
        &self,
        change: impl FnOnce(&mut PersistentSettings) -> Result<R, E>,
    ) -> Result<R, E> {
        let _one_at_a_time = self.write.lock().unwrap_or_else(|p| p.into_inner());
        let mut settings = self.snapshot();
        let answer = change(&mut settings)?;
        self.save_locked(settings)?;
        Ok(answer)
    }

    /// [`Self::update`] for a change that cannot fail.
    pub fn change(
        &self,
        change: impl FnOnce(&mut PersistentSettings),
    ) -> Result<(), SettingsFileError> {
        self.update(|settings| {
            change(settings);
            Ok(())
        })
    }

    /// Replaces ALL settings, whatever was saved since `settings` was read. To change something, use [`Self::change`].
    pub fn save(&self, settings: PersistentSettings) -> Result<(), SettingsFileError> {
        let _one_at_a_time = self.write.lock().unwrap_or_else(|p| p.into_inner());
        self.save_locked(settings)
    }

    fn save_locked(&self, settings: PersistentSettings) -> Result<(), SettingsFileError> {
        let mut settings = settings;
        // Only what is carried over is copied (a whole snapshot is a copy of every song's rows).
        let (pin_hash, onboarding) = {
            let s = self.lock();
            (
                s.persistent.web_dashboard_pin_hash.clone(),
                s.persistent.onboarding.clone(),
            )
        };
        if settings.web_dashboard_pin_hash.is_none() {
            settings.web_dashboard_pin_hash = pin_hash;
        }
        if onboarding.general_completed {
            settings.onboarding = onboarding;
        }
        // No song's lighting data reaches the disk unless the loader would accept it: every map
        // that differs from the one in use is repaired (losslessly) and checked with the loader's
        // own rules. An invalid map is refused, never written (it would make the next start of
        // the app throw the song away).
        {
            let current = self.lock();
            let keys: Vec<_> = settings
                .lights
                .cue_maps
                .keys()
                .filter(|key| {
                    !settings
                        .lights
                        .cue_maps
                        .same_song(&current.persistent.lights.cue_maps, key)
                })
                .cloned()
                .collect();
            for key in keys {
                let map = settings
                    .lights
                    .cue_maps
                    .get_mut(&key)
                    .expect("collected song key");
                prepare_cue_map_for_save(map).map_err(SettingsFileError)?;
                if map.song_key != key {
                    return Err(SettingsFileError(
                        "A lighting map must match its song ID.".into(),
                    ));
                }
            }
        }
        self.store.save(&settings)?;
        let runtime = self.resolve(&settings);
        {
            let mut s = self.lock();
            s.persistent = settings;
            s.runtime = Some(runtime);
        }
        self.saved();
        Ok(())
    }

    pub fn persist_midi_input(&self, input_name: Option<String>) -> Result<(), SettingsFileError> {
        self.change(|s| s.midi.input_name = input_name)
    }

    pub fn persist_propresenter(
        &self,
        settings: ProPresenterSettings,
    ) -> Result<(), SettingsFileError> {
        self.change(|s| s.propresenter = settings)
    }

    pub fn persist_lights(&self, mut settings: LightsSettings) -> Result<(), SettingsFileError> {
        self.change(|saved| {
            // Cue-map revisions (U-01): count every save that changes a song's rows.
            let mut revisions = saved.lights.cue_revisions.clone();
            for (key, map) in settings.cue_maps.iter() {
                if settings.cue_maps.same_song(&saved.lights.cue_maps, key) {
                    continue;
                }
                let before = saved.lights.cue_maps.get(key);
                let changed = before.is_none_or(|b| {
                    b.cues != map.cues
                        || b.osc_cues != map.osc_cues
                        || b.captured_edited != map.captured_edited
                });
                if changed {
                    *revisions.entry(key.clone()).or_insert(0) += 1;
                }
            }
            for key in saved.lights.cue_maps.keys() {
                if !settings.cue_maps.contains_key(key) {
                    *revisions.entry(key.clone()).or_insert(0) += 1; // removed
                }
            }
            settings.cue_revisions = revisions;
            saved.lights = settings;
        })
    }

    pub fn update_dashboard_access(
        &self,
        enabled: bool,
        pin_hash: Option<String>,
    ) -> Result<(), SettingsFileError> {
        self.change(|s| {
            s.web_dashboard_pin_enabled = enabled;
            if pin_hash.is_some() {
                s.web_dashboard_pin_hash = pin_hash;
            }
        })
    }

    /// Replace/remove the Planning Center secret together with the non-secret settings. If the
    /// credential backend fails the previous public settings are restored (as Python does).
    /// The keychain may wait for a person, so it is asked between two changes, never inside one.
    pub fn update_planning_center(
        &self,
        settings: PersistentPlanningCenterSettings,
        secret: Option<&str>,
        remove_secret: bool,
    ) -> Result<(), UpdateError> {
        let previous = self
            .update(|s| Ok(std::mem::replace(&mut s.planning_center, settings.clone())))
            .map_err(UpdateError::File)?;
        let credential = if remove_secret {
            self.credentials.remove_secret().map(|_| Some(None))
        } else if let Some(secret) = secret {
            self.credentials
                .set_secret(secret)
                .map(|_| Some(Some(secret.to_string())))
        } else {
            Ok(None)
        };
        match credential {
            Err(e) => {
                let _ = self.change(|s| {
                    // Unless somebody changed them again meanwhile.
                    if s.planning_center == settings {
                        s.planning_center = previous;
                    }
                });
                Err(UpdateError::Credential(e))
            }
            Ok(change) => {
                if let Some(new_secret) = change {
                    let mut s = self.lock();
                    s.credential_saved = new_secret.is_some();
                    s.secret = new_secret;
                }
                Ok(())
            }
        }
    }
}

/// `mine` was made from `base`, and `current` may have changed since: `current` with what `mine` changed, and nothing else.
/// A value both changed is `mine` (the later wish). Objects are compared key by key, everything else as a whole.
pub fn keep_changes(base: &Value, mine: &Value, current: &mut Value) {
    if base == mine {
        return;
    }
    let (Value::Object(base), Value::Object(mine), Value::Object(now)) =
        (base, mine, &mut *current)
    else {
        *current = mine.clone();
        return;
    };
    for key in base.keys().filter(|key| !mine.contains_key(*key)) {
        now.remove(key);
    }
    for (key, value) in mine {
        match (base.get(key), now.get_mut(key)) {
            (Some(was), _) if was == value => {}
            (Some(was), Some(slot)) => keep_changes(was, value, slot),
            _ => {
                now.insert(key.clone(), value.clone());
            }
        }
    }
}

/// [`keep_changes`] for one type of settings.
pub fn with_changes<T: Serialize + serde::de::DeserializeOwned + Clone + PartialEq>(
    base: &T,
    mine: &T,
    current: &T,
) -> T {
    if base == current {
        return mine.clone();
    }
    let value = |settings: &T| serde_json::to_value(settings).unwrap_or(Value::Null);
    let mut merged = value(current);
    keep_changes(&value(base), &value(mine), &mut merged);
    // A mixture of valid settings always reads back; if it ever did not, the newest wish is saved as it is.
    serde_json::from_value(merged).unwrap_or_else(|_| mine.clone())
}

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("{0}")]
    File(SettingsFileError),
    #[error("{0}")]
    Credential(CredentialStoreError),
}

/// Helper for tests and the server: build a JSON object map.
pub fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

#[cfg(test)]
mod keychain_tests {
    //! `test_keychain_access.py`: every keychain read can raise a macOS password prompt, so reads
    //! stay minimal.
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[derive(Clone)]
    struct FakeKeychain {
        value: Arc<Mutex<Option<String>>>,
        reads: Arc<AtomicUsize>,
    }

    impl FakeKeychain {
        fn new(value: Option<&str>) -> Self {
            Self {
                value: Arc::new(Mutex::new(value.map(str::to_string))),
                reads: Arc::new(AtomicUsize::new(0)),
            }
        }
        fn reads(&self) -> usize {
            self.reads.load(Ordering::SeqCst)
        }
        fn store(&self) -> KeyringCredentialStore {
            KeyringCredentialStore::with_backend(Box::new(self.clone()))
        }
    }

    impl KeychainBackend for FakeKeychain {
        fn read(&self) -> Result<Option<String>, KeychainUnavailable> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(self.value.lock().unwrap().clone())
        }
        fn write(&self, secret: &str) -> Result<(), KeychainUnavailable> {
            *self.value.lock().unwrap() = Some(secret.into());
            Ok(())
        }
        fn delete(&self) -> Result<(), KeychainUnavailable> {
            *self.value.lock().unwrap() = None;
            Ok(())
        }
    }

    fn service(fake: &FakeKeychain, dir: &tempfile::TempDir) -> SettingsService {
        SettingsService::new(
            Box::new(SettingsFileStore::new(dir.path().join("settings.json"))),
            Box::new(fake.store()),
            BTreeMap::new(),
        )
    }

    #[test]
    fn repeated_reads_hit_the_keychain_once() {
        let fake = FakeKeychain::new(Some("secret-value"));
        let store = fake.store();
        let got: Vec<_> = (0..5).map(|_| store.get_secret().unwrap()).collect();
        assert_eq!(got, vec![Some("secret-value".to_string()); 5]);
        assert_eq!(fake.reads(), 1);
    }

    #[test]
    fn cache_follows_our_own_writes_and_removals() {
        let fake = FakeKeychain::new(Some("secret-value"));
        let store = fake.store();
        store.set_secret("new").unwrap();
        assert_eq!(store.get_secret().unwrap().as_deref(), Some("new"));
        store.remove_secret().unwrap();
        assert_eq!(store.get_secret().unwrap(), None);
        assert_eq!(fake.reads(), 0);
    }

    #[test]
    fn no_keychain_read_when_planning_center_is_not_configured() {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeKeychain::new(Some("secret-value"));
        let service = service(&fake, &dir);
        service.load();
        assert_eq!(fake.reads(), 0);
        service.load();
        assert_eq!(fake.reads(), 0);
    }

    /// The narrow reads the windows' checks use must give exactly what the whole-copy reads give, and copy nothing whole.
    #[test]
    fn narrow_effective_reads_match_the_whole_copies_and_make_none() {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeKeychain::new(None);
        let service = service(&fake, &dir);
        for loaded in [false, true] {
            if loaded {
                service.load();
            }
            let whole = service.effective_snapshot();
            let whole_runtime = service.effective_runtime_settings();
            let before = service.copies();
            assert_eq!(
                service.effective_snapshot_propresenter(),
                whole.propresenter
            );
            assert_eq!(
                service.effective_playback_api(),
                (
                    whole.integration_modes.midi_source,
                    whole.playback_api.clone()
                )
            );
            assert_eq!(service.effective_timezone(), whole_runtime.timezone);
            assert_eq!(
                service.effective_propresenter_settings(),
                whole_runtime.propresenter
            );
            assert_eq!(service.copies(), before, "a narrow read made a whole copy");
        }
    }

    #[test]
    fn every_save_counts_once_and_reads_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeKeychain::new(None);
        let service = service(&fake, &dir);
        service.load();
        assert_eq!(service.revision(), 0, "a process starts at 0");
        let _ = (
            service.snapshot(),
            service.effective_snapshot(),
            service.effective_runtime_settings(),
        );
        assert_eq!(service.revision(), 0, "a read is not a save");

        let mut updated = service.snapshot();
        updated.timezone = "America/Chicago".into();
        service.save(updated).unwrap();
        assert_eq!(service.revision(), 1, "a settings save");
        service.persist_lights(service.snapshot().lights).unwrap();
        assert_eq!(
            service.revision(),
            2,
            "a lights save (recording, loudness, cue map)"
        );
        service
            .update_planning_center(service.snapshot().planning_center, Some("secret"), false)
            .unwrap();
        assert_eq!(service.revision(), 3, "a Services save");
    }

    #[test]
    fn configured_planning_center_reads_once_per_launch() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("settings.json"),
            r#"{"schema_version": 2, "planning_center": {"app_id": "abc"}}"#,
        )
        .unwrap();
        let fake = FakeKeychain::new(Some("secret-value"));
        let service = service(&fake, &dir);
        service.load();
        service.load();
        assert_eq!(fake.reads(), 1);
        assert_eq!(
            service.planning_center_secret().as_deref(),
            Some("secret-value")
        );
    }

    #[test]
    fn an_unavailable_keychain_is_a_warning_not_a_failure() {
        struct Broken;
        impl KeychainBackend for Broken {
            fn read(&self) -> Result<Option<String>, KeychainUnavailable> {
                Err(KeychainUnavailable)
            }
            fn write(&self, _: &str) -> Result<(), KeychainUnavailable> {
                Err(KeychainUnavailable)
            }
            fn delete(&self) -> Result<(), KeychainUnavailable> {
                Err(KeychainUnavailable)
            }
        }
        let store = KeyringCredentialStore::with_backend(Box::new(Broken));
        assert!(store.get_secret().is_err());
        assert!(store.set_secret("x").is_err());
        assert!(store.remove_secret().is_err());
    }
}
