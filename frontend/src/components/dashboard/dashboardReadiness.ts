import type {
  ApplicationState,
  ConnectionStatus,
  LightsStatusResponse,
  MidiInputsResponse,
  PlanningCenterStatusResponse,
  ProPresenterStatusResponse,
  SettingsResponse,
  SongLightingCueMap,
  PlaybackStatusResponse,
} from "../../types";
import { connectionWord } from "../ui/statusWord";
import { playbackConnectionDetail, playbackOrderMode, playbackOrderModeText, playbackOrderNotice } from "../playbackStatus";
import { songClock } from "../../lib/songClock";
import { timeWords } from "../../lib/dateWords";
import { scanReminderCheck } from "./scanReminder";
import type { PlanRunMemory } from "./planProgress";

export type ConnectionCardView = {
  status: ConnectionStatus;
  detail: string;
  configured: boolean;
  mode: "real" | "simulated" | "demo" | "disabled";
  actionNotice?: string | null;
};

export type ReadinessCheck = {
  id: string;
  label: string;
  passed: boolean;
  required: boolean;
  severity: "info" | "warning" | "blocking";
  status: "connected" | "disconnected" | "error";
  detail?: string;
};

/**
 * How a row of the header's check list looks (decided 2026-11-18, D3 of the design audit). The colour follows what the row does to the
 * service, not how it failed: a row that BLOCKS a service and is not ready is red with an ×, an optional row that is not ready is grey with
 * a !, and a row that is fine is green with a ✓. The mark always carries it, never the colour alone. The pill's own verdict
 * (Ready / Check system / Error) is not read from this; it has its own logic.
 */
export type ReadinessRowTone = "ok" | "blocking" | "optional";
export const readinessRowTone = (check: Pick<ReadinessCheck, "passed" | "required">): ReadinessRowTone =>
  check.passed ? "ok" : check.required ? "blocking" : "optional";
export const READINESS_ROW_MARK: Record<ReadinessRowTone, string> = { ok: "\u2713", blocking: "\u00D7", optional: "!" };
export const READINESS_ROW_MARK_CLASS: Record<ReadinessRowTone, string> = {
  ok: "bg-success-soft/20 text-success-text",
  blocking: "bg-danger/15 text-danger-text",
  optional: "bg-edge text-ink-muted",
};
export const READINESS_ROW_TEXT_CLASS: Record<ReadinessRowTone, string> = { ok: "text-success-text", blocking: "text-danger-text", optional: "text-ink-muted" };

type DashboardIntegrationViews = {
  planningCenter: ConnectionCardView;
  midi: ConnectionCardView;
  propresenter: ConnectionCardView;
  lights: ConnectionCardView;
};

/**
 * What the saved settings file did at start, as readiness rows (decided 2026-11-10: system problems live in the header pill and
 * its list, never in a banner). Both are listed only while they are a problem.
 *  - `settings_degraded`: the whole file could not be used, so everything is on defaults. Blocking, red, and it leads the list:
 *    it is the likely cause of other rows being off.
 *  - `settings_set_aside`: a song whose lighting data was damaged and set aside. An optional warning, one row per song, that
 *    clears by itself once the song has lighting data again (`lights.cue_maps[song_key]`), without a restart.
 */
export const SETTINGS_UNREADABLE_LABEL = "Saved settings could not be read";
export const SETTINGS_NEWER_LABEL = "Settings are from a newer StagePilot";

export function settingsDegradedCheck(settings: SettingsResponse | null | undefined): ReadinessCheck | null {
  if (!settings?.settings_degraded) return null;
  const newer = /newer/i.test(settings.settings_degraded_reason ?? "");
  return {
    id: "settings-degraded",
    label: newer ? SETTINGS_NEWER_LABEL : SETTINGS_UNREADABLE_LABEL,
    passed: false,
    required: true,
    severity: "blocking",
    status: "error",
    detail: newer
      ? "StagePilot is using its default settings and will not change the saved file. Open the newer StagePilot to see your settings again."
      : "It started with the default settings, so Planning Center, Lighting and the other saved settings are not loaded.",
  };
}

/**
 * Other devices can connect and the dashboard PIN is still the factory one: an optional warning that stays until a new PIN is saved.
 * It never blocks Ready; the PIN and network access go on working.
 */
export const FACTORY_PIN_LABEL = "Choose a new dashboard PIN";

export function factoryPinCheck(settings: SettingsResponse | null | undefined): ReadinessCheck | null {
  if (!settings?.pin_is_default || !settings.settings.lan_access) return null;
  return {
    id: "factory-pin",
    label: FACTORY_PIN_LABEL,
    passed: false,
    required: false,
    severity: "warning",
    status: "error",
    detail: "Other devices on this network can connect, and the PIN is still the factory one. Choose a new PIN in StagePilot configuration, Connection Access.",
  };
}

/** A set-aside song is solved once it has lighting data again: a recording, or cues someone entered. */
const hasLightingAgain = (map: SongLightingCueMap | undefined) =>
  Boolean(map && (map.capture || map.cues?.length || map.osc_cues?.length || map.effects?.length));

export function settingsSetAsideChecks(settings: SettingsResponse | null | undefined): ReadinessCheck[] {
  const seen = new Set<string>();
  return (settings?.settings_set_aside ?? []).flatMap((entry) => {
    if (seen.has(entry.song_key) || hasLightingAgain(settings?.settings.lights?.cue_maps?.[entry.song_key])) return [];
    seen.add(entry.song_key);
    const title = entry.song_title?.trim() || entry.song_key;
    return [{
      id: `set-aside:${entry.song_key}`,
      label: `Record ${title} again`,
      passed: false,
      required: false,
      severity: "warning" as const,
      status: "error" as const,
      detail: `The lighting data for ${title} was damaged and set aside; record it again.`,
    }];
  });
}

/** StagePilot has stopped answering: the one thing known now. What the dashboard holds is the last known state, so nothing else is listed beside it. */
export const NOT_ANSWERING_LABEL = "StagePilot not answering";
/** The pill's words where the logo leaves room for only a few letters: the whole sentence stays in its tooltip and the list. */
export const NOT_ANSWERING_SHORT = "Offline";
export const NOT_ANSWERING_DETAIL = "StagePilot has stopped answering. What you see is the last known state. This page keeps trying and goes on by itself when StagePilot is back.";
const UNKNOWN_DETAIL = "Not known right now";
export const notAnsweringCheck: ReadinessCheck = {
  id: "backend", label: NOT_ANSWERING_LABEL, passed: false, required: true, severity: "blocking", status: "error", detail: NOT_ANSWERING_DETAIL,
};

const statusDetail = (status: ConnectionStatus, detail: string | null | undefined) => {
  if (detail) return detail;
  if (status === "connecting") return "Connecting";
  if (status === "error") return "Connection failed";
  if (status === "connected") return "Connected";
  if (status === "ready") return "Ready, capture not connected yet";
  return "Not connected";
};

export function buildConnectionCardViews({
  state,
  settings,
  planningCenterStatus,
  midi,
  playback,
  propresenter,
  lights,
  stateOnly = false,
  silent = false,
}: {
  state: ApplicationState;
  stateOnly?: boolean;
  settings: SettingsResponse | null;
  planningCenterStatus?: PlanningCenterStatusResponse | null;
  midi: MidiInputsResponse | null;
  playback?: PlaybackStatusResponse | null;
  propresenter: ProPresenterStatusResponse | null;
  lights: LightsStatusResponse | null;
  /** StagePilot has stopped answering (`watchServer`): no card may keep its last word as if it were true now. */
  silent?: boolean;
}): DashboardIntegrationViews {
  if (silent) {
    const views = buildConnectionCardViews({ state, settings, planningCenterStatus, midi, playback, propresenter, lights, stateOnly });
    const unknown = (view: ConnectionCardView): ConnectionCardView => ({ ...view, status: "disconnected", detail: UNKNOWN_DETAIL, actionNotice: null });
    return { planningCenter: unknown(views.planningCenter), midi: unknown(views.midi), propresenter: unknown(views.propresenter), lights: unknown(views.lights) };
  }
  if (stateOnly) {
    // No configuration inference: Viewers see only the backend's live projection.
    const reported = (status: ConnectionStatus): ConnectionCardView => ({
      status, detail: statusDetail(status, null), configured: false, mode: "real",
    });
    return {
      planningCenter: reported(state.planning_center_status), midi: reported(state.midi_status),
      propresenter: reported(state.propresenter_status), lights: reported(state.lights_status),
    };
  }
  const modes = settings?.settings.integration_modes;
  const serviceIsDemo = modes?.service_source === "demo" || (!modes && Boolean(state.plugins.demo));
  const midiIsSimulated = modes?.midi_source === "simulated" || (!modes && Boolean(state.plugins.demo));
  const timerIsSimulated = modes?.timer_output === "simulated" || (!modes && Boolean(state.plugins.demo));

  const planningAuthConfigured = Boolean(
    planningCenterStatus?.connection_method === "oauth"
      ? planningCenterStatus.oauth_connected && !planningCenterStatus.oauth_needs_reconnect
      : (settings?.settings.planning_center.app_id
        && settings.planning_center_secret_saved),
  );
  const planningConfigured = Boolean(
    planningAuthConfigured
      && settings?.settings.planning_center.service_type_id,
  );
  const midiEnabled = settings?.settings.midi.enabled ?? midi?.enabled ?? false;
  const selectedMidi = midi?.selected_input_name ?? settings?.settings.midi.input_name ?? null;
  const connectedMidi = midi?.inputs.find((input) => input.connected);
  const propresenterEnabled = settings?.settings.propresenter.enabled ?? propresenter?.enabled ?? false;
  const lightingEnabled = settings?.settings.lights.enabled ?? lights?.enabled ?? false;
  const lightingMethod = lights?.method ?? settings?.settings.lights.method ?? "midi";
  const lightOutput = lights?.output_name ?? settings?.settings.lights.output_name ?? null;

  return {
    planningCenter: serviceIsDemo
      ? {
          status: "disconnected",
          detail: "Demo service plan loaded — configure Services",
          configured: false,
          mode: "demo",
        }
      : {
          status: planningConfigured ? state.planning_center_status : "disconnected",
          detail: planningConfigured
            ? statusDetail(
                state.planning_center_status,
                state.planning_center_status === "connected"
                  ? state.last_successful_plan_reload_at
                    ? `Last plan sync ${timeWords(state.last_successful_plan_reload_at)}`
                    : "Services API connected"
                  : undefined,
              )
            : "Configure Services credentials",
          configured: planningConfigured,
          mode: planningConfigured ? "real" : "disabled",
        },
    midi: playback && !midiIsSimulated
      ? {
          status: playback.connected ? "connected" : "disconnected",
          detail: playback.active_source === "playback_api" && playbackOrderMode(playback) === "learned"
            ? `${playbackConnectionDetail(playback)} ${playbackOrderModeText(playback)}.`
            : playbackConnectionDetail(playback),
          configured: playback.selected ? playback.enabled : Boolean(selectedMidi),
          mode: "real",
          actionNotice: playback.active_source === "playback_api" ? playbackOrderNotice(playback) : null,
        }
      : modes?.midi_source === "playback_api"
        ? { status: state.midi_status, detail: statusDetail(state.midi_status, null), configured: Boolean(settings?.settings.playback_api?.enabled), mode: "real" }
        : midiIsSimulated
      ? {
          status: "disconnected",
          detail: midiEnabled
            ? "MIDI simulation active — select a real input to connect"
            : "MIDI Playback disabled",
          configured: false,
          mode: "simulated",
        }
      : !midiEnabled
        ? {
            status: "disconnected",
            detail: "MIDI Playback disabled",
            configured: false,
            mode: "disabled",
          }
        : {
            status: connectedMidi
              ? state.midi_status
              : state.midi_status === "error" && selectedMidi
                ? "error"
                : "disconnected",
            detail: connectedMidi
              ? `Connected to ${connectedMidi.name}`
              : selectedMidi
                ? `Waiting for ${selectedMidi}`
                : midi && midi.inputs.length === 0
                  ? "No MIDI inputs found"
                  : "No MIDI input selected",
            configured: Boolean(selectedMidi),
            mode: "real",
          },
    propresenter: timerIsSimulated
      ? {
          status: "disconnected",
          detail: propresenterEnabled
            ? "Simulated timer active — configure Presentation to connect"
            : "Presentation disabled",
          configured: false,
          mode: "simulated",
        }
      : !propresenterEnabled
        ? {
            status: "disconnected",
            detail: "Presentation disabled",
            configured: false,
            mode: "disabled",
          }
        : {
            status: state.propresenter_status,
            detail: statusDetail(
              state.propresenter_status,
              propresenter?.detail ?? (propresenter?.timer_found ? "Timer ready" : "Timer not selected"),
            ),
            configured: true,
            mode: "real",
          },
    lights: !lightingEnabled
      ? {
          status: "disconnected",
          detail: lightingMethod === "osc" ? "Configure Lighting OSC" : "Configure a Lighting MIDI output",
          configured: false,
          mode: "disabled",
        }
      : {
          status: state.lights_status,
          detail: statusDetail(
            state.lights_status,
            lights?.detail ?? (state.lights_status === "ready" ? "Ready, capture not connected yet" : lightingMethod === "osc" ? "OSC not sent yet" : lightOutput ? `Waiting for ${lightOutput}` : "No Lighting output selected"),
          ),
          configured: lightingMethod === "osc" || Boolean(lightOutput),
          mode: "real",
        },
  };
}

export function buildReadinessChecks({
  state,
  settings,
  propresenter,
  live,
  views,
  silent = false,
  stateOnly = false,
  remoteOffline = false,
  playback = null,
  now = Date.now(),
  planRun = null,
  libraryLine = null,
}: {
  state: ApplicationState;
  stateOnly?: boolean;
  settings: SettingsResponse | null;
  propresenter: ProPresenterStatusResponse | null;
  live: boolean;
  views: DashboardIntegrationViews;
  /** StagePilot has stopped answering: the list says that and nothing else. */
  silent?: boolean;
  /** Playback's status, for the "Scan Playback again" reminder (see scanReminder.ts). */
  playback?: PlaybackStatusResponse | null;
  /** The dashboard's clock in ms, which the reminder's hour window is counted on. Tests pass a fake one. */
  now?: number;
  /** What the dashboard saw of the songs being played, so the reminder stays quiet while the plan is going (planProgress.ts). */
  planRun?: PlanRunMemory | null;
  /** Remote Access is turned on but has stayed unreachable through its retries (see useRemoteOffline). */
  remoteOffline?: boolean;
  /** The Playback library's one line for the pill (see playbackLibrary.ts `libraryPillLine`); null when everything agrees or it is off. */
  libraryLine?: { label: string; detail: string } | null;
}): ReadinessCheck[] {
  if (silent) return [notAnsweringCheck];
  if (stateOnly) {
    return [
      // Lighting is optional and has its own card; it is not part of the system check (owner, 2026-10-15).
      ...Object.entries(views).filter(([id]) => id !== "lights").map(([id, view]) => ({
        id, label: `${({ planningCenter: "Services", midi: "Playback", propresenter: "Presentation" } as Record<string, string>)[id]} ${connectionWord[view.status].toLowerCase()}`,
        passed: view.status === "connected", required: true, severity: "info" as const,
        status: view.status === "connecting" ? "disconnected" as const : view.status === "ready" ? "connected" as const : view.status,
        detail: "Live status reported by StagePilot. Configuration is not available in this view.",
      })),
      { id: "backend", label: live ? "StagePilot connected" : "StagePilot not connected",
        passed: live, required: true, severity: "info", status: live ? "connected" : "disconnected" },
    ];
  }
  const plan = state.plan;
  const productionPlan = settings?.settings.integration_modes.service_source === "planning_center";
  const servicePlanReady = Boolean(
    productionPlan
      && plan
      && plan.date === state.service_load.target_date
      && state.service_load.status === "loaded"
      && !state.service_load.is_stale,
  );
  const durationReady = Boolean(servicePlanReady && plan?.songs.length)
    && plan!.songs.every((song) => Boolean(song.duration_seconds));
  // The entry names the saved connection method: "Playback API connected" or "Playback MIDI disconnected".
  const playbackLabel = settings?.settings.integration_modes.midi_source === "playback_api" ? "Playback API" : "Playback MIDI";
  const settingsProblem = settingsDegradedCheck(settings);
  const checks: ReadinessCheck[] = [
    ...(settingsProblem ? [settingsProblem] : []),
    {
      id: "planning-center",
      label: views.planningCenter.status === "connected"
        ? "Services connected"
        : "Services not connected",
      passed: views.planningCenter.status === "connected",
      required: true,
      severity: "blocking",
      status: views.planningCenter.status === "error" ? "error" : views.planningCenter.status === "connected" ? "connected" : "disconnected",
      detail: views.planningCenter.detail,
    },
    {
      id: "service-plan",
      label: servicePlanReady ? "Service plan loaded" : "Service plan not loaded",
      passed: servicePlanReady,
      required: true,
      severity: "blocking",
      status: servicePlanReady ? "connected" : "disconnected",
      detail: productionPlan ? undefined : "Demo service plan is available for testing.",
    },
    {
      id: "durations",
      label: durationReady ? "Song durations valid" : "Song durations invalid",
      passed: durationReady,
      required: true,
      severity: "blocking",
      status: durationReady
        ? "connected"
        : servicePlanReady && Boolean(plan?.songs.length)
          ? "error"
          : "disconnected",
    },
    {
      id: "midi",
      label: `${playbackLabel} ${views.midi.status === "connected" ? "connected" : "not connected"}`,
      passed: views.midi.status === "connected",
      required: true,
      severity: "blocking",
      status: views.midi.status === "error" ? "error" : views.midi.status === "connected" ? "connected" : "disconnected",
      detail: views.midi.detail,
    },
    {
      id: "propresenter",
      label: views.propresenter.status === "connected"
        ? "Presentation connected"
        : "Presentation not connected",
      passed: views.propresenter.status === "connected",
      required: true,
      severity: "blocking",
      status: views.propresenter.status === "error" ? "error" : views.propresenter.status === "connected" ? "connected" : "disconnected",
      detail: views.propresenter.detail,
    },
  ];
  if (views.propresenter.mode === "real" && views.propresenter.configured) {
    checks.push({
      id: "propresenter-timer",
      label: propresenter?.timer_found ? "Presentation timer found" : "Presentation timer not found",
      passed: Boolean(propresenter?.timer_found),
      required: true,
      severity: "blocking",
      status: propresenter?.timer_found
        ? "connected"
        : views.propresenter.status === "connected"
          ? "error"
          : "disconnected",
    });
  }
  if (views.midi.actionNotice) checks.push({
    id: "playback-order", label: views.midi.actionNotice, passed: false,
    required: true, severity: "blocking", status: "disconnected",
    detail: "Connection is healthy. Discover Song Order in the Playback panel before starting songs.",
  });
  checks.push({
    id: "backend",
    label: live ? "StagePilot connected" : "StagePilot not connected",
    passed: live,
    required: true,
    severity: "blocking",
    status: live ? "connected" : "disconnected",
  });
  // Listed only in the hour before the service while Playback has not been scanned in that hour. Not required: it never blocks Ready.
  const scanReminder = scanReminderCheck({
    now,
    plan: servicePlanReady ? plan : null,
    timeZone: settings?.settings.timezone,
    playback,
    // A countdown that has run out is not a song playing: the presentation timer counts on past 0:00 and never stops by itself.
    songRunning: state.timer.status === "running" && songClock(state.timer, state.playing_song ?? state.current_song, now).remaining > 0,
    run: planRun,
  });
  if (scanReminder) checks.push(scanReminder);
  const factoryPin = factoryPinCheck(settings);
  if (factoryPin) checks.push(factoryPin);
  // Listed only when it is a problem. Not required: an offline tunnel must not stop a service from starting.
  if (remoteOffline) checks.push({
    id: "remote-access",
    label: "Remote access offline",
    passed: false,
    required: false,
    severity: "warning",
    status: "error",
    detail: "Remote access is turned on but cannot be reached. StagePilot keeps retrying; this computer is unaffected.",
  });
  // Listed only when the optional Playback library has something actionable to say. Not required: it never blocks Ready.
  if (libraryLine) checks.push({
    id: "playback-library",
    label: libraryLine.label,
    passed: false,
    required: false,
    severity: "warning",
    status: "error",
    detail: libraryLine.detail,
  });
  checks.push(...settingsSetAsideChecks(settings));
  return checks;
}

/** Optional items that are failing: they do not block "Ready", but the user should still hear about them. */
export const readinessWarnings = (checks: ReadinessCheck[]) =>
  checks.filter((check) => !check.required && !check.passed);

export const readinessPassed = (checks: ReadinessCheck[]) =>
  checks.filter((check) => check.required).every((check) => check.passed);

// Only a blocking subsystem in an error state turns the pill red; optional/non-blocking ones never do.
export const readinessErrorCauses = (checks: ReadinessCheck[]) =>
  checks.filter((check) => check.required && check.severity === "blocking" && check.status === "error");

export const readinessHasError = (checks: ReadinessCheck[]) => readinessErrorCauses(checks).length > 0;
