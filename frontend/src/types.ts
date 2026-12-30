import type { HelperResources } from "../../generated/ts/HelperResources";

/** What a helper says about its own open files and restarts (the backend's `HelperResources`; `summary` is the one plain line to show). */
export type { HelperResources };

export type ApplicationStatus = "starting" | "running" | "stopping" | "error";
export type ConnectionStatus = "connecting" | "connected" | "disconnected" | "error" | "ready";
export type PluginStatus = "stopped" | "starting" | "running" | "stopping" | "error";
export type TimerStatus = "idle" | "running" | "stopped" | "error";
export type ServiceLoadStatus =
  | "idle"
  | "loading"
  | "loaded"
  | "not_found"
  | "ambiguous"
  | "error";

export type ActionName =
  | "start_next"
  | "restart_current"
  | "previous"
  | "next"
  | "stop_timer"
  | "reload_plan"
  | "reset_position";

export type MidiCueName =
  | "start_next"
  | "restart_current"
  | "previous"
  | "next"
  | "reload_plan"
  | "stop_timer";

export type MidiMessageDisposition =
  | "dispatched"
  | "action_rejected"
  | "duplicate"
  | "unmapped"
  | "wrong_channel"
  | "note_release"
  | "queue_full"
  | "error";

export interface Song {
  id: string;
  title: string;
  duration_seconds: number | null;
  formatted_duration?: string | null;
  /** The key the plan names for the song (Planning Center's item key); left out when it names none. */
  key_name?: string;
  order: number;
  service_sequence?: number | null;
  is_generic: boolean;
  source_song_id: string | null;
  description?: string | null;
}

export interface ServicePlan {
  id: string;
  title: string;
  date: string;
  service_type: string;
  service_type_id: string | null;
  service_times: string[];
  duration_source: string;
  songs: Song[];
}

export interface ServicePlanCandidate {
  id: string;
  title: string;
  service_type_id: string;
  service_type_name: string;
  target_date: string;
  service_times: string[];
}

export interface SkippedServiceItem {
  item_id: string;
  title: string;
  description?: string | null;
  item_type: string;
  sequence: number;
  duration_seconds?: number | null;
  reason: string;
}

export interface ServiceLoadState {
  status: ServiceLoadStatus;
  target_date: string | null;
  candidates: ServicePlanCandidate[];
  skipped_items: SkippedServiceItem[];
  message: string | null;
  is_stale: boolean;
  last_attempt_at: string | null;
}

export interface PluginHealth {
  name: string;
  version: string;
  status: PluginStatus;
  last_error: string | null;
  last_activity_at: string | null;
}

export interface EventSummary {
  id: string;
  type: string;
  timestamp: string;
  source: string;
}

export interface ErrorSummary {
  timestamp: string;
  component: string;
  message: string;
  event_id: string | null;
}

export interface ApplicationState {
  revision: number;
  updated_at: string;
  application_status: ApplicationStatus;
  plan: ServicePlan | null;
  /** The navigation cursor (Previous / Next move it without starting anything). */
  current_song: Song | null;
  next_song: Song | null;
  current_song_index: number | null;
  /** What the screen says: the song actually started, and the song the next Start next will play. */
  playing_song: Song | null;
  playing_song_index: number | null;
  up_next_song: Song | null;
  /** Changes when the view-only Song timeline should be read again, not on timer ticks. */
  song_timeline_revision?: number;
  planning_center_status: ConnectionStatus;
  midi_status: ConnectionStatus;
  propresenter_status: ConnectionStatus;
  lights_status: ConnectionStatus;
  service_load: ServiceLoadState;
  timer: {
    status: TimerStatus;
    duration_seconds: number | null;
    started_at: string | null;
    position_seconds?: number | null;
    remaining_seconds?: number | null;
    last_error: string | null;
    /** The song has ended and ProPresenter's countdown is left running past zero until the next one starts. */
    song_over?: boolean;
  };
  plugins: Record<string, PluginHealth>;
  recent_events: EventSummary[];
  recent_errors: ErrorSummary[];
  last_successful_plan_reload_at: string | null;
  last_action: string | null;
  /** The service the operator picked instead of the upcoming one (absent while the upcoming service is loaded, unless a note is to be shown). */
  selection?: ServiceSelection;
  /** The upcoming service, while another one is picked (absent otherwise). */
  upcoming?: UpcomingService;
}

export interface ServiceSelection {
  /** The operator picked this service instead of the upcoming one. */
  pinned: boolean;
  plan_id: string | null;
  date: string | null;
  /** A one-time neutral note about a pick that ended by itself. */
  notice?: string;
}

export interface UpcomingService {
  plan_id: string;
  date: string;
  title: string;
}

/** One service in the picker's list (`GET /api/v1/planning-center/plans/upcoming`). */
export interface UpcomingServicePlan {
  id: string;
  date: string;
  title: string;
  service_type_id: string;
  service_type_name: string;
}

export interface UpcomingServicePlans {
  plans: UpcomingServicePlan[];
  upcoming_id: string | null;
  pinned_id: string | null;
  pinned_date: string | null;
}

export interface HealthResponse {
  status: "healthy" | "degraded";
  version: string;
  application_status: ApplicationStatus;
  plugins: PluginHealth[];
  /** When this backend process started (UTC ISO). Older backends omit it. */
  started_at?: string | null;
}

export type ServiceSource = "demo" | "planning_center";
export type MidiSource = "simulated" | "real" | "playback_api";
export type TimerOutput = "simulated" | "propresenter";

export interface IntegrationModes {
  service_source: ServiceSource;
  midi_source: MidiSource;
  timer_output: TimerOutput;
}

export interface PlanningCenterPublicSettings {
  app_id: string | null;
  service_type_id: string | null;
  plan_title_preference: string | null;
  preferred_service_time: string | null;
  upcoming_lookahead_days: number;
  request_timeout_seconds: number;
}

export interface PersistentSettings {
  schema_version: 1 | 2;
  onboarding: {
    general_completed: boolean;
  };
  integration_modes: IntegrationModes;
  timezone: string;
  log_level: "DEBUG" | "INFO" | "WARNING" | "ERROR" | "CRITICAL";
  server_port: number;
  lan_access?: boolean;
  web_dashboard_pin_enabled?: boolean;
  planning_center: PlanningCenterPublicSettings;
  midi: {
    enabled: boolean;
    input_name: string | null;
    channel: number;
    note: number;
    mappings: Partial<Record<MidiCueName, number | null>>;
    debounce_ms: number;
  };
  playback_api?: PlaybackApiSettings;
  /**
   * The Playback library (the Library Link). Left out of the file until something is set. `enabled` is no longer a switch: absent = never
   * paired, `true` = has been in use (`false` only comes from an older file and means nothing). `address` is the optional override of the helper's computer (empty: the saved Playback host).
   * Mirrors the generated `PlaybackLibrarySettings`.
   */
  playback_library?: { enabled?: boolean | null; address: string };
  lights: LightsSettings;
  propresenter: {
    enabled: boolean;
    host: string;
    port: number;
    timer_name: string;
    look_id?: string | null;
    request_timeout_seconds: number;
    reconnect_initial_seconds: number;
    reconnect_max_seconds: number;
    health_check_interval_seconds: number;
    /** Following Playback with the lyrics in ProPresenter (off by default; left out of the file while it holds the defaults). Mirrors the generated `PresenterFollowSettings`. */
    presenter_follow?: { enabled: boolean; offset_ms: number; allow_template_change?: boolean; lyric_lines_per_slide?: import("./presenterFollow").LyricLines };
  };
}

export type PadColor = "rose" | "teal" | "amber" | "blue" | "violet" | "green";

export interface LightingCue {
  id: string;
  /** Elapsed seconds, kept to 0.1 s. */
  at_seconds: number;
  note: number;
  velocity: number;
  label: string;
  color?: PadColor | null;
}

export type LightingMethod = "osc" | "midi";
export type OscArgumentType = "int" | "float" | "string" | "bool";

export interface OscArgument {
  type: OscArgumentType;
  value: number | string | boolean;
}

export interface OscLightingCue {
  id: string;
  at_seconds: number;
  address: string;
  args: OscArgument[];
  label: string;
  color?: PadColor | null;
  /** A "look": several OSC messages sent together at this row's time. When present they replace address/args. */
  messages?: OscMessage[];
  /** Where the row came from; absent = manual. */
  source?: OscCueSource;
  /** A captured row someone changed by hand. A later recording must not replace it silently. */
  edited?: boolean;
  /** Seconds the row's messages take to reach their values, from `at_seconds`. Absent or 0 = instant (a step). */
  fade_seconds?: number;
}

export interface EffectMember {
  fixture: string;
  /** The fixture plays the cycle this many seconds later than the effect's start. Absent = 0. */
  offset_seconds?: number;
}

/** One ramp of an effect's cycle: from `at_seconds` (inside the cycle) the property reaches `value` over `fade_seconds`. */
export interface EffectStep {
  at_seconds: number;
  property: string;
  value: number[];
  fade_seconds?: number;
}

/** One ramp of a patch: from `at_seconds` after the patch starts the property reaches `value` over `fade_seconds`. */
export interface EffectPatchStep {
  at_seconds: number;
  value: number[];
  fade_seconds?: number;
}

/** A small correction of a loop: one member's one property plays `steps` instead of the loop from `from_seconds` to `to_seconds` (song time). */
export interface EffectPatch {
  fixture: string;
  property: string;
  from_seconds: number;
  to_seconds: number;
  steps: EffectPatchStep[];
}

/** A repeating pattern found in a recording, stored once. Never changed by editing rows; removed as a whole. */
export interface LightingEffect {
  id: string;
  label: string;
  start_seconds: number;
  end_seconds: number;
  period_seconds: number;
  members: EffectMember[];
  cycle: EffectStep[];
  /** Small corrections of single stretches of the loop. Absent when the loop repeats cleanly. */
  patches?: EffectPatch[];
  source?: OscCueSource;
  edited?: boolean;
}

export interface OscMessage {
  address: string;
  args: OscArgument[];
}

export type OscCueSource = "manual" | "captured";

/** The song most recently saved to the timeline by a recording. */
export interface LightkeyCaptured {
  song_title: string;
  /** Captured look rows now on that song's timeline. */
  looks: number;
}

/** A finished recording that is being fitted and saved right now (35-45 s for a long, busy song). */
export interface LightkeySaving {
  song: string;
  /** When the fit started (UTC, RFC 3339). */
  started_at: string;
}

export type LightkeyDetail = "fine" | "normal" | "coarse";

/** Which songs capture and which replay: Auto decides per song; Replay and Record pin it for every song. */
export type LightkeyMode = "auto" | "replay" | "record";

/** Auto's decision for the current or next song. */
export interface LightkeyAuto {
  capturing: boolean;
  /** For example "Auto: capturing this song". */
  reason: string;
  song: string | null;
}

/** The state of a song's captured rows. Absent on older cue maps: their captured rows count as incomplete. */
export interface CaptureStatus {
  complete: boolean;
  coverage_seconds: number;
  recorded_at: string;
  /** The Lightkey project (base name) open when the recording began. Absent on older captures: they never warn. */
  project?: string;
  /** Set when a very busy recording was simplified to fit the per-song limits. Absent on a normal capture and on older files. */
  simplified?: CaptureSimplified;
  /**
   * How many lights the capture's starting look holds (the state of the whole rig when the recording began, so the replay recreates the
   * picture whatever presets are on). 0: the state could not be read. Absent on a capture made before it was saved: its house lights are missing.
   */
  start_lights?: number;
}

/** How a too-busy recording was simplified (mirrors the generated `CaptureSimplified`). */
export interface CaptureSimplified {
  /** `loosened`, `thinned` or `trimmed`. */
  stage: string;
  tolerance_scale: number;
  thin_seconds: number;
  trimmed: number;
  /** Recorded changes the saved capture still reproduces, and how many were recorded. */
  kept_changes: number;
  recorded_changes: number;
}

/** A saved, reusable cue on the cue board. Global; the payload belongs to one method. */
export interface LightingPad {
  id: string;
  label: string;
  color: PadColor | null;
  method: LightingMethod;
  /** OSC pads. */
  address: string | null;
  args: OscArgument[];
  /** MIDI pads. */
  note: number | null;
  velocity: number;
}

export interface LightingCaptureResponse extends LightsOperationResponse {
  cue_id: string | null;
  at_seconds: number | null;
}

export interface SongLightingCueMap {
  song_key: string;
  song_title: string;
  /** MIDI cues. Kept when OSC is the saved method. */
  cues: LightingCue[];
  /** OSC cues. Kept when MIDI is the saved method. */
  osc_cues?: OscLightingCue[];
  /** How loud the room was while the song was recorded (levels only, never audio). Absent until recorded. */
  loudness?: SongLoudness | null;
  /** Captured look rows were changed by hand (a whole row deleted, for one). Absent while false. */
  captured_edited?: boolean;
  /** Whether a complete pass produced the captured rows. Absent: no capture, or an older file (incomplete). */
  capture?: CaptureStatus;
  /** Repeating loops found in the recording. Absent on older cue maps and songs with none. */
  effects?: LightingEffect[];
}

/**
 * A loudness envelope: one byte per `step_seconds`. 0 = no data (a pause); 1..255 = -60..0 dBFS.
 * dBFS is a digital level, not sound pressure. `takes` recordings are averaged in (at most 8).
 */
export interface SongLoudness {
  step_seconds: number;
  values: number[];
  takes: number;
}

/** The input picker's data (`GET`/`POST /api/v1/lights/lightkey/audio`). */
export interface LightkeyAudio {
  /** False in a build or on a machine that cannot listen; `reason` says why in one line. */
  available: boolean;
  reason: string | null;
  devices: string[];
  /** The saved input; null = the system default. */
  selected: string | null;
  note: string | null;
  level: { rms_db: number | null; peak_db: number | null; value: number } | null;
  metering: boolean;
}

/** What the cue-map PUT sends: only the cue list of `method` is replaced. */
export interface SongLightingCueMapInput extends SongLightingCueMap {
  method?: LightingMethod;
  /** The song's revision the list was edited from; an older one is refused with 409. */
  revision?: number;
  /** Loops to remove from the song. Editing rows never changes loops; only this list does. */
  remove_effect_ids?: string[];
  /** The song's "captured looks were changed by hand" flag after this save (an Undo that restores rows sends the flag they had). */
  captured_edited?: boolean;
}

export type LightkeyFixtureLink = "waiting" | "live" | "lost";

/** The fixture-level stream from the lightkey-api relay. Absent until the relay has answered once. */
export interface LightkeyFixtureStatus {
  link: LightkeyFixtureLink;
  detail: string | null;
  fixtures: number;
  lost_packets: number;
  recording: boolean;
}

export type LightkeyLink = "off" | "connected" | "lightkey_closed" | "unreachable";

/** What the Lightkey helper's GET /health said. `outdated`: older than 0.5.0 (no version reported). */
export interface LightkeyHelper {
  version?: string;
  outdated: boolean;
  project?: string;
  fixtures?: number;
  map?: number;
  watch_state?: string;
  watch_detail?: string;
  /** The helper can install an update that StagePilot sends (helper 0.6.0 and newer). */
  updater?: boolean;
  last_update_error?: string;
  /** The helper answers a signed POST /restart (helper 0.6.2 and newer). */
  restart?: boolean;
  /** Open files and restarts, in the helper's own counts and words (helper 0.6.2 and newer; absent on an older one). */
  resources?: HelperResources;
  update?: HelperUpdateStatus;
}

/** The current song was captured under another project than the one open now. A notice only. */
export interface LightkeyProjectMismatch {
  song: string;
  captured: string;
  current: string;
  message: string;
}

/** POST /api/v1/lights/lightkey/read-fixtures. */
export interface LightkeyReadFixtures {
  ok: boolean;
  message: string;
  project?: string;
  count?: number;
  changed?: boolean;
  code?: string;
}

/** POST /api/v1/lights/lightkey/helper-install: the one command that sets up the Lighting computer. */
export interface LightkeyHelperInstall {
  command: string;
  url: string;
  /** ISO time the command stops working (30 minutes after it was made or last extended). */
  expires_at: string;
  lan_ip: string;
  port: number;
  /** The helper version StagePilot carries and installs. */
  bundled_version: string;
}

/** POST /api/v1/playback-library/helper-install: the one command that sets up the Playback computer. It holds the one-time address only. */
export interface PlaybackHelperInstall {
  command: string;
  url: string;
  /** ISO time the command stops working (30 minutes after it was made or last extended). */
  expires_at: string;
  lan_ip: string;
  port: number;
  /** The Library Link version StagePilot carries and installs. */
  bundled_version: string;
}

/** off: not looking · searching · connected: a Lighting computer answers · choose: several found (Automatic) · offer: a chosen address is down and another answered · none: nothing found. */
export type DiscoveryState = "off" | "searching" | "connected" | "choose" | "offer" | "none";

/** One Lighting computer a search found. `address` is the IP (with :port only when the port is not the usual one). */
export interface FoundLighting {
  address: string;
  /** The helper's version; absent on a helper older than 0.5.0. */
  version?: string;
  lightkey_running: boolean;
  project?: string;
}

/** The search for the Lighting computer (it runs only while nothing is connected). */
export interface LightkeyDiscovery {
  state: DiscoveryState;
  /** choose: every computer found. offer: the ones not silenced; the first is offered. */
  found: FoundLighting[];
  /** Computers that answered "not available on this interface". */
  refusing: string[];
  /** The address the operator typed; absent in Automatic. */
  chosen?: string;
  chosen_down_for_s?: number;
  last_scan_at?: string;
  /** "Found a Lighting computer at <ip> and connected." while it is news. */
  message?: string;
  /** "Capture is from <ip>; Replay sends to <host>." when the two differ. */
  note?: string;
}

export interface LightkeyStatus {
  /** How many times the saved settings changed since the backend started, whoever caused it (a finished recording, a save). Only on this status read (`GET /api/v1/lights/lightkey`), not on the copy inside the Lighting settings; a copy of the settings holding an older number is out of date. */
  settings_revision?: number;
  api_url: string;
  link: LightkeyLink;
  detail: string | null;
  active_count: number | null;
  recording: boolean;
  recording_song: string | null;
  replay: boolean;
  /** Auto, or Replay / Record pinned for every song. Absent on older backends (Replay). */
  mode?: LightkeyMode;
  /** In Auto: what the link decided (or would decide) for the current or next song. */
  auto?: LightkeyAuto;
  /** Why replay is not running right now (recording, switch off, MIDI, Lighting off); null when it can. */
  replay_blocked: string | null;
  replaying_song: string | null;
  message: string | null;
  /** The song most recently saved to the timeline; absent until one has been. */
  captured?: LightkeyCaptured;
  /** The recording being fitted and saved right now; absent the rest of the time. */
  saving?: LightkeySaving;
  /** Accepted and ignored by the backend since smooth capture; the UI neither shows nor sends it. */
  detail_level?: LightkeyDetail;
  fixtures?: LightkeyFixtureStatus;
  /** Fixtures the replay holds with overrides; absent when none. */
  holding_fixtures?: number;
  /** Fixtures the replay gave to the operator (taken back after 30 s of quiet); absent when none. */
  yielded_fixtures?: number;
  /** Fixtures the saved looks can override; Release lights clears these even after a restart. */
  known_fixtures?: number;
  /** The open Lightkey project (base name), from the relay hello; absent until the helper says. */
  project?: string;
  /** The helper's own report (version, fixture map, watch state); absent until /health answered. */
  helper?: LightkeyHelper;
  /** Set when the current song was captured under another project than the open one. */
  project_mismatch?: LightkeyProjectMismatch;
  /** Finding the Lighting computer by itself; absent on an older backend. */
  discovery?: LightkeyDiscovery;
}

export interface LightkeyActionResponse {
  accepted: boolean;
  message: string;
  lightkey: LightkeyStatus;
}

export interface LightsSettings {
  enabled: boolean;
  /** Older backends omit the OSC fields; a missing method means MIDI. */
  method?: LightingMethod;
  osc_host?: string;
  osc_port?: number;
  output_name: string | null;
  channel: number;
  pulse_ms: number;
  cue_maps: Record<string, SongLightingCueMap>;
  /** How often each song's cue map changed; sent back with a save so a stale list is refused. */
  cue_revisions?: Record<string, number>;
  /** Older backends omit the cue board. */
  pads?: LightingPad[];
}

export interface LightingOutput {
  name: string;
  ambiguous: boolean;
  selected: boolean;
  connected: boolean;
}

/** How well the replay keeps up with the song: `busy` = a very busy song, some lights update less often than recorded. */
export interface ReplayLoad {
  busy: boolean;
  /** Packets sent over packets wanted, 0 to 100. */
  served_percent: number;
}

export interface LightsStatusResponse {
  enabled: boolean;
  /** Older backends omit the OSC fields; a missing method means MIDI. */
  method?: LightingMethod;
  osc_host?: string;
  osc_port?: number;
  output_name: string | null;
  channel: number;
  pulse_ms: number;
  connection_status: ConnectionStatus;
  detail: string | null;
  outputs: LightingOutput[];
  last_cue: LightingCue | null;
  last_osc_cue?: OscLightingCue | null;
  last_cue_at: string | null;
  /** Older backends, and a status while nothing is being replayed, omit it. */
  replay_load?: ReplayLoad;
}

export type LightsSettingsInput = Pick<
  LightsSettings,
  "enabled" | "output_name" | "channel" | "pulse_ms"
> & Partial<Pick<LightsSettings, "method" | "osc_host" | "osc_port">>;

/** `POST /api/v1/lights/lightkey/clean-glitches`: what Clean up glitches found in a song (`applied` false) or did. */
export interface LightkeyCleanGlitchesResponse {
  accepted: boolean;
  applied: boolean;
  message: string;
  flashes: number;
  lights: number;
  flashes_after: number;
  rows_before: number;
  rows_after: number;
  messages_before: number;
  messages_after: number;
  loops: number;
}

export interface LightsOperationResponse {
  accepted: boolean;
  message: string;
  lights: LightsStatusResponse;
}

export interface SettingsSetAsideSong {
  song_key: string;
  song_title: string;
}

export interface SettingsResponse {
  settings: PersistentSettings;
  /** The backend's settings save count (`ApplicationState.settings_revision`) this copy holds at least. */
  settings_revision?: number;
  planning_center_secret_saved: boolean;
  warning: string | null;
  /** Set when a song's lighting data was damaged and set aside at load; the rest loaded. */
  settings_notice?: string | null;
  /** The same songs as a list (the header status pill shows one row each until the song has lighting data again). */
  settings_set_aside?: SettingsSetAsideSong[];
  /** True for the whole run when the saved settings file could not be used and the defaults are in use. */
  settings_degraded?: boolean;
  /** Short, value-free reason for `settings_degraded` ("not valid JSON", "schema_version 3 is newer than 2"). */
  settings_degraded_reason?: string | null;
  restart_required: boolean;
}

export type GeneralSettingsInput = Pick<
  PersistentSettings,
  "timezone" | "log_level" | "server_port" | "lan_access" | "web_dashboard_pin_enabled"
> & {
  web_dashboard_pin?: string;
};

export interface DashboardAuthStatus {
  required: boolean;
  authenticated: boolean;
}

export type MidiSettingsInput = PersistentSettings["midi"];

export interface PlaybackSettingsInput {
  enabled: boolean;
  host: string | null;
  port: number;
  auto_scan: boolean;
  fast_transport: boolean;
  /** Learn the song order from songs as they play (until a scan). Omitted = keep the saved choice. */
  learn_order?: boolean;
}

export interface LengthRow { item_id: string; title: string; old_length: number | null; new_length: number | null; status: "updated" | "restored" | "skipped" | "failed"; reason: string | null }
export interface LengthPreview { token: string; category: string; plan_title: string; plan_date: string; items: LengthRow[]; message: string }

/** One plan item's place before and after a reorder (1-based). */
export interface OrderRow { id: string; title: string; item_type: string; from: number; to: number }
/** `POST /api/v1/playback-api/planning-center-order/preview`: what putting the plan in Playback's order would do. */
export interface OrderPreview { token: string; plan: string; moved: number; message: string; note: string; items: OrderRow[]; expires_in_seconds: number }
/** The answer of a confirm, and one entry of a restore. */
export interface OrderDone { outcome: "done" | "unchanged" | "skipped" | "unconfirmed"; message: string; moved: number; order_now: string[] }
export interface OrderRequest { plan_id: string; expected_date: string; expected_service_type: string; expected_title?: string; match: "playback_order" }

/** One plan item whose song name would change to the name Playback gives it. */
export interface TitleRow { item_id: string; old: string; new: string }
/** `POST /api/v1/playback-api/planning-center-titles/preview`: what changing the song names to Playback's would do. `token` is empty when nothing differs. */
export interface TitlePreview { token: string; plan: string; count: number; message: string; items: TitleRow[]; expires_in_seconds: number }
/** The answer of a names confirm, and one entry of a names restore. `unchanged`: Planning Center kept the song's own name. */
export interface TitleDone { outcome: "done" | "unchanged" | "skipped" | "unconfirmed"; message: string; changed: number; items: { item_id: string; status: string; message: string; old?: string | null; new?: string | null }[] }
export type TitleRequest = Omit<OrderRequest, "match">

export interface PlaybackApiSettings extends PlaybackSettingsInput {
  discovery_duration_seconds?: number | null;
  planning_center_update_service_type_id?: string | null;
  song_order: number[];
  song_lengths?: (number | null)[];
  lengths_measured_at?: string | null;
  captured_version: number | null;
  setlist_id?: number | string | null;
  captured_at: string | null;
}

export interface PlaybackConnection {
  connected: boolean;
  active_source: "playback_api" | "midi" | "none";
  reason: string;
  sources: Record<"playback_api" | "midi", { connected: boolean; reason: string }>;
}

export interface PlaybackScanResult {
  state: "idle" | "scanning" | "found" | "not_found";
  candidates: { name: string; host: string }[];
  reason: string | null;
  current: number;
  total: number;
  phase?: string | null;
  error_class?: "permission_denied" | "no_route" | "refused" | "timed_out" | "not_playback" | "invalid_address" | "unexpected_error" | null;
  typed?: boolean;
  elapsed?: number;
  networks?: string[];
  hosts_probed?: number;
  hosts_total?: number;
  details?: string | null;
  settings_url?: string | null;
}

export interface PlaybackStatusResponse extends PlaybackConnection {
  planning_center_connected?: boolean;
  planning_center_undo_available?: boolean;
  planning_center_update_service_type_id?: string | null;
  planning_center_update_reason?: string | null;
  discovery_duration_seconds?: number | null;
  planning_center_lengths?: { status: string; message: string; items: LengthRow[]; reload: string };
  scan: PlaybackScanResult;
  selected: boolean;
  enabled: boolean;
  host: string | null;
  port: number;
  source: "manual" | "loopback" | "lan" | null;
  last_error: string | null;
  playing: boolean;
  setlist_cloud_version: number | null;
  discovery: "idle" | "running" | "failed" | "done";
  progress: number;
  discovery_song?: number;
  discovery_total?: number;
  song_lengths?: (number | null)[];
  lengths_measured_at?: string | null;
  plan_songs?: { id: string; title: string; duration_seconds: number | null }[];
  /** Songs left out of the pairing. Order never changes; see songPairing.ts. */
  skipped_song_ids?: number[];
  skipped_plan_song_ids?: string[];
  /** The plan songs the person paired with a Playback song by hand (plan song id -> Playback song number): read before the pairing by place, everywhere. */
  paired_song_ids?: Record<string, number>;
  /** False when a saved skip names a plan song the loaded plan no longer has. */
  arrangement_current?: boolean;
  song_count: number;
  plan_song_count: number;
  song_order: number[];
  /** Where the Playback song -> plan song pairing comes from. */
  order_mode?: "scanned" | "learned" | "none";
  /** Who made the order: the Library Link's setlist, a person's scan, or what the songs taught StagePilot. */
  order_source?: "library" | "scan" | "learned" | "none";
  /** Why the Library Link's order is not used, as one plain line. Information only. */
  order_library_note?: string | null;
  learned_songs?: { song_id: number; plan_position: number; confirmed: boolean; doubtful: boolean }[];
  order_note?: string | null;
  captured_version: number | null;
  captured_at: string | null;
  stale: boolean;
  plan_changed?: boolean;
  lengths_applied?: boolean;
  settings: PlaybackSettingsInput;
}

export interface PlaybackMonitorEntry {
  event: {
    type: string;
    timestamp: number;
    song_id: number | null;
    position: number | null;
    previous_song_id: number | null;
    continues_playing: boolean;
    provisional?: boolean;
    playing: boolean | null;
    pad: boolean | null;
    setlist_version: number | null;
    previous_version: number | null;
    section_id: number | null;
    active: boolean | null;
    reason: string | null;
    message_kind: string | null;
  };
  discovery: boolean;
  at?: string;
}

export interface PlaybackEventsResponse {
  events: PlaybackMonitorEntry[];
  capacity: number;
}

export interface PlanningCenterStatusResponse {
  connection_status: ConnectionStatus;
  configured: boolean;
  app_id: string | null;
  service_type_id: string | null;
  planning_center_secret_saved: boolean;
  connection_method: "oauth" | "manual";
  oauth_connected: boolean;
  oauth_needs_reconnect: boolean;
  detail: string | null;
}

export interface PlanningCenterOAuthStartResponse {
  authorize_url: string;
  state: string;
}

export interface PlanningCenterOAuthStatusResponse {
  connection_method: "oauth" | "manual";
  connected: boolean;
  needs_reconnect: boolean;
  expires_at: number | null;
  scope?: string | null;
}

export interface PlanningCenterServiceType {
  id: string;
  name: string;
}

export interface PlanningCenterTestInput {
  app_id?: string;
  secret?: string;
}

export interface PlanningCenterTestResponse {
  authenticated: true;
  message: string;
  service_types: PlanningCenterServiceType[];
}

export interface PlanningCenterSettingsInput extends PlanningCenterPublicSettings {
  secret?: string;
  remove_secret?: boolean;
}

export interface StateEnvelope {
  type: "state.snapshot";
  data: ApplicationState;
}

export interface ActionResponse {
  action: ActionName;
  accepted: boolean;
  message: string;
  state: ApplicationState;
}

export interface PlanSelectionResponse {
  accepted: boolean;
  message: string;
  state: ApplicationState;
}

export interface MidiInput {
  id: string;
  name: string;
  ambiguous: boolean;
  selected: boolean;
  connected: boolean;
}

export interface MidiInputsResponse {
  enabled: boolean;
  channel: number;
  note: number;
  configured_input_name: string | null;
  selected_input_name: string | null;
  inputs: MidiInput[];
  mappings: Partial<Record<MidiCueName, number>>;
}

export interface MidiMonitorMessage {
  timestamp: string;
  input_name: string | null;
  message_type: "note_on" | "note_off";
  channel: number;
  note: number;
  note_name: string;
  velocity: number;
  disposition: MidiMessageDisposition;
  detail: string;
  action: ActionName | null;
  simulated: boolean;
}

export interface MidiMonitorResponse {
  messages: MidiMonitorMessage[];
}

export interface MidiInputSelectionResponse {
  accepted: boolean;
  message: string;
  midi: MidiInputsResponse;
}

export interface MidiCueSimulationResponse {
  cue: MidiCueName;
  action: ActionName;
  accepted: boolean;
  message: string;
  state: ApplicationState;
}

export interface ProPresenterTimer {
  id: string;
  name: string;
  index: number;
  is_countdown: boolean;
  state: string | null;
}

export interface ProPresenterLook {
  id: string;
  name: string;
  index: number;
}

export interface ProPresenterStatusResponse {
  enabled: boolean;
  host: string;
  port: number;
  timer_name: string;
  look_id: string | null;
  request_timeout_seconds: number;
  connection_status: ConnectionStatus;
  detail: string | null;
  timers: ProPresenterTimer[];
  selected_timer_id: string | null;
  timer_found: boolean;
  looks: ProPresenterLook[];
  current_look_id: string | null;
  look_found: boolean;
  last_checked_at: string | null;
}

export interface ProPresenterSettingsInput {
  host: string;
  port: number;
  timer_name: string;
  look_id?: string | null;
  request_timeout_seconds: number;
}

export interface ProPresenterOperationResponse {
  accepted: boolean;
  message: string;
  propresenter: ProPresenterStatusResponse;
}

/** UI affordances supplied by the backend; never a substitute for server authorization. */
export interface AccessCapabilities {
  canRead: boolean;
  canOperate: boolean;
  canConfigure: boolean;
  canActivateServices: boolean;
}

export interface DashboardAccess {
  mode: "desktop" | "lan" | "remote";
  authentication: "none" | "pin" | "password";
  authenticated: boolean;
  capabilities: AccessCapabilities;
  user: { email: string; role: "Viewer" | "Operator" } | null;
  expires_at: number | null;
  csrf_token: string | null;
}

// ---- the optional Playback library (mirrors the generated Library* types) ----------------------

export type LibraryState = "off" | "ready" | "waiting" | "no_setlist" | "problem";
export type PlanMatch = "matched" | "uncertain" | "missing" | "duplicate_in_plan" | "duplicate_in_playback";
/** How sure a title match is: exact (same words), close (same but for a bracket or a "feat." tail), uncertain (alike, not the same). */
export type MatchConfidence = "exact" | "close" | "uncertain" | "by_hand";

/** Where the Library Link (the helper on the Playback computer) stands. Only `ready` and `outdated` feed the library. */
export type HelperState = "not_installed" | "needs_key" | "outdated" | "ready" | "unreachable";

/**
 * What StagePilot is doing about a helper that is older than the one it carries (the backend's `HelperUpdateStatus`). `automatic`: it
 * will send the signed update by itself when nothing is playing; `updating`: it is doing so now; `updated`: it did, said once;
 * `manual`: the helper cannot update itself (or StagePilot may not), so the setup command is how to update it.
 */
export type HelperUpdateMode = "automatic" | "updating" | "updated" | "manual";

export interface HelperUpdateStatus {
  mode: HelperUpdateMode;
  /** The version StagePilot carries. */
  version: string;
  /** One plain sentence for the window, when there is something to say. */
  message?: string;
}

/** What a restart of a helper link came to (`POST .../helper/restart`). `back`: it answered again; otherwise `last_error` says what was last seen. */
export interface HelperRestartResult {
  link: string;
  restarted: boolean;
  back: boolean;
  back_after_s?: number;
  version?: string | null;
  uptime_s?: number | null;
  open_files?: number | null;
  last_error?: string;
  message: string;
  /** The sentence to show: what happened, in plain words. */
  tell_the_user: string;
}

/** What asking for the update again came to (`POST .../helper/update`). `not_updated` carries the first reason it was not sent, in words. */
export interface HelperUpdateResult {
  link: string;
  result: "updated" | "not_updated" | "already_current";
  from?: string | null;
  to?: string;
  version?: string | null;
  reason?: string;
  message: string;
  tell_the_user: string;
}

export interface LibraryHelper {
  state: HelperState;
  /** The version it reported, when it answered. */
  version: string | null;
  /** The version carried inside this StagePilot (what the setup command installs). */
  bundled_version: string;
  message: string;
  /** A key exists (made when the first setup session was opened). The key itself is never sent to the window. */
  paired: boolean;
  /** The helper can install an update that StagePilot sends (helper 0.4.0 and newer). One that cannot is updated once by hand. */
  updater?: boolean;
  /** Why the last automatic update did not stay (the helper put the old version back), when it says. */
  last_update_error?: string;
  /** The helper answers a signed POST /restart (helper 0.6.2 and newer). */
  restart?: boolean;
  /** Open files and restarts, in the helper's own counts and words (helper 0.6.2 and newer; absent on an older one). */
  resources?: HelperResources;
  /** Whether the Library Link has switched on Playback's Remote Connections (helper 0.5.0 and newer; absent on an older one). */
  playback_remote?: PlaybackRemote;
  update?: HelperUpdateStatus;
}

/** Whether macOS has allowed the Library Link to operate Playback's window (helper 0.5.1 and newer). */
export type PermissionState = "granted" | "not_granted" | "asked" | "unknown";

/** What the Library Link answers when asked to make macOS show its Allow window (`POST /api/v1/playback-library/permission`). */
export interface PermissionAnswer {
  permission: PermissionState;
  /** macOS was asked for its window in this request. */
  asked: boolean;
  /** The Library Link opened System Settings at the Accessibility pane because the window could not come from it. */
  pane_opened: boolean;
  message: string | null;
  /** Seconds until another ask is accepted. */
  retry_after_s?: number;
}

export type RemoteState = "on" | "switching" | "off" | "needs_permission" | "playback_not_running" | "user_busy" | "failed";

/** `playback_remote` of the Library Link's health: the Library Link switches Playback's Remote Connections on by itself. */
export interface PlaybackRemote {
  /** Something accepts connections on Playback's port on the tracks computer; null when the helper cannot tell. */
  listening: boolean | null;
  /** The helper is allowed to switch it on by itself. */
  auto: boolean;
  state: RemoteState;
  /** The helper's own plain sentence (for `failed`). */
  message: string | null;
  last_attempt_utc: string | null;
  /** Whether macOS has allowed it to operate Playback's window. Absent on a helper before 0.5.1, which cannot ask macOS (no button there). */
  permission?: PermissionState;
}

export interface LibraryStatus {
  /** The library is in use: the script is ready or outdated, or was and is silent now. */
  enabled: boolean;
  /** `helper.state` is ready or outdated: the one gate for every library feature. */
  active: boolean;
  helper: LibraryHelper;
  address: string;
  state: LibraryState;
  message: string;
  version: string | null;
  songs: number | null;
  setlists: number | null;
  stale: boolean;
  checked_at: string | null;
}

/** Where a song's countdown length comes from (the backend's `LengthSource`). */
export type LengthSource = "last_measure" | "song_end_no_grid" | "song_end_long_last_measure";

export interface LibrarySong {
  setlist_song_id: number | null;
  /** The song's MultiTracks number (the same number is inside the song file ProPresenter has); null when Playback gave none. */
  content_id: number | null;
  /** Place in the Playback setlist, from 1. */
  position: number;
  title: string;
  key: string | null;
  key_original: string | null;
  /** The key it had BEFORE the last change StagePilot noticed in Playback, and when it noticed (RFC 3339, UTC); null when none was seen. Sent however old: the window shows it for a day only. */
  key_was: string | null;
  key_changed_at: string | null;
  /** True while StagePilot holds this song's Playback waveform (asked for by a lighting timeline or a Lightkey recording); false means not known to have one. Never saved. */
  has_waveform: boolean;
  bpm: number | null;
  /** The start of the song's last measure (the helper's `scan_length_s`). Null: no beat grid. */
  scan_length_s: number | null;
  /** Where the countdown ends, resolved by the backend: `scan_length_s`, or the end of the song (the helper's `length_s`) when there is no beat grid or the last measure starts more than 6 s before it; null when neither is known. */
  countdown_length_s: number | null;
  /** Which one `countdown_length_s` is; null when there is no length. */
  length_source: LengthSource | null;
  arrangement: string | null;
  /** Number of sections as the helper counts them; null when the song's own answer was not read. */
  section_count: number | null;
  /** The arrangement in playing order (repeats are separate entries), seconds on Playback's played clock; empty when none is usable. */
  sections: LibrarySection[];
  /** The cover picture, described (never the bytes: the window asks for them on `playbackLibraryArtworkUrl`); null when the song has none. */
  artwork: LibraryArtwork | null;
  rental_expires_utc: string | null;
  /** How many lyric cues Playback holds for the song (0 when none or not read). The cues themselves are never sent. */
  lyric_cue_count: number;
  /** The highest slide number among them, null when there are none. */
  lyric_cue_max_slide: number | null;
}

export interface SongTimelineSummary {
  title: string;
  length_seconds: number;
  waveform_song_id: number | null;
  sections: LibrarySection[];
  slides: { at_seconds: number; number: number }[];
  slides_reason: string | null;
  lights: { bin_seconds: number; heat: number[] } | null;
  lights_reason: string | null;
}

export interface LibrarySection {
  name: string;
  start: number;
  end: number;
}

export interface LibraryArtwork {
  type: "image/jpeg" | "image/png";
  bytes: number;
  /** The helper's ETag, quotes included; a changed picture has another one. */
  etag: string;
}

/** A song's waveform from the Playback library, through the backend: one whole number 0..255 per `step_s` seconds (the loudest column of the helper's picture in that step). The scale (linear or dB) is not known, so it is drawn as given and never labelled. */
export interface SongWaveform {
  step_s: number;
  peak: number[];
}

export interface LibraryPlanSong {
  key: string;
  title: string;
  plan_position: number;
  plan_seconds: number | null;
  /** The key the plan names for the song (Planning Center's item key); null when it names none. */
  plan_key: string | null;
  status: PlanMatch;
  /** Null when unpaired. A `matched` song is exact or close; an `uncertain` one is uncertain. */
  confidence: MatchConfidence | null;
  library: LibrarySong | null;
  /** The Playback song an `uncertain` pairing is about; never a source of cover, key or waveform. */
  candidate: LibrarySong | null;
  /**
   * The Playback songs a person may pick for this plan song (only while it is not paired, or only `uncertain`): the uncertain suggestion
   * first, then the setlist's other unpaired songs in setlist order. Empty when paired and when Playback has no other song to pair.
   */
  pair_choices: PairChoice[];
}

/** A Playback song a person may pick for a plan song. */
export interface PairChoice {
  setlist_song_id: number | null;
  /** The song's MultiTracks number, which is what a pair is kept by. */
  content_id: number;
  position: number;
  title: string;
  key: string | null;
  countdown_length_s: number | null;
  /** True for the one song StagePilot found alike (always first). */
  suggested: boolean;
}

export interface LibrarySetlist {
  /** Playback's own number for it (what the chooser sends back); null when the helper gave none. */
  id: number | null;
  title: string;
  date: string | null;
  songs: number;
}

export interface LibraryPlan {
  enabled: boolean;
  state: LibraryState;
  message: string | null;
  plan_date: string | null;
  setlist: LibrarySetlist | null;
  newest: LibrarySetlist | null;
  songs: LibraryPlanSong[];
  /** Songs of the setlist that go with no plan song, in Playback's order. */
  playback_only: LibrarySong[];
  /** The operator chose this setlist (it is not the one on the plan's date). */
  chosen: boolean;
  /** Playback's recent setlists for the chooser: given when none is on the plan's date, or one was chosen. */
  setlists: LibrarySetlist[];
  stale: boolean;
  checked_at: string | null;
}
