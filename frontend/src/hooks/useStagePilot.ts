import { useCallback, useEffect, useRef, useState } from "react";

import {
  ApiError,
  completePlanningCenterOAuth,
  disconnectPlanningCenterOAuth,
  getAccess,
  getHealth,
  getLightsStatus,
  getMidiInputs,
  getMidiMessages,
  getPlanningCenterServiceTypes,
  getPlanningCenterStatus,
  getProPresenterStatus,
  getSettings,
  getState,
  rememberServerPort,
  performAction,
  refreshMidiInputs,
  refreshLightingOutputs,
  refreshProPresenterTimers,
  selectMidiInput,
  selectPlanningCenterPlan,
  simulateMidiCue,
  startPlanningCenterOAuth,
  testLightingCue,
  captureLightingPad,
  undoLightingCapture,
  clearLightingLoudness,
  cleanLightingGlitches,
  updateLightingPads,
  testOscLightingCue,
  testPlanningCenter,
  testProPresenter,
  updatePlanningCenterSettings,
  updateLightingCueMap,
  updateLightsSettings,
  updateProPresenterSettings,
  updateSettings,
  updateDashboardAccess,
  websocketUrl,
} from "../api";
import type {
  ActionName,
  ApplicationState,
  ConnectionStatus,
  HealthResponse,
  LightingCaptureResponse,
  LightkeyCleanGlitchesResponse,
  LightingCue,
  LightingPad,
  LightsSettingsInput,
  LightsStatusResponse,
  GeneralSettingsInput,
  MidiCueName,
  MidiInputsResponse,
  MidiMonitorMessage,
  MidiSettingsInput,
  PlanningCenterServiceType,
  PlanningCenterSettingsInput,
  PlanningCenterStatusResponse,
  PlanningCenterTestInput,
  ProPresenterSettingsInput,
  ProPresenterStatusResponse,
  SettingsResponse,
  Song,
  LightingMethod,
  OscArgument,
  OscLightingCue,
  SongLightingCueMapInput,
  StateEnvelope,
} from "../types";
import { restartDesktopBackend, signInWithPlanningCenter } from "../desktop";
import { describeError, OFFLINE_SENTENCE } from "../errorText";
import { usePlaybackInput } from "./usePlaybackInput";
import { usePlaybackLibrary } from "./usePlaybackLibrary";
import { useSingleFlight } from "./useSingleFlight";
import { useServicePlanChoice } from "./useServicePlanChoice";

import { keepUnchanged } from "../lib/keepUnchanged";
import { watchServer } from "../lib/serverWatch";
import { useDashboardAccess } from "../access/AccessContext";
import { accessGeneration, invalidateAccess, onAccessInvalidated } from "../access/accessState";

const MAX_RECONNECT_DELAY = 10_000;
const MIDI_MONITOR_INTERVAL = 750;
const PROPRESENTER_MONITOR_INTERVAL = 3_000;
const LIGHTS_MONITOR_INTERVAL = 3_000;
// The settings can weigh tens of megabytes: after the backend says they changed, wait this long (one reload per burst of saves).
const SETTINGS_RELOAD_DELAY = 2_000;

/** `getSettings`, counted while it runs, so a reload the backend's signal asks for never overlaps one a save started. */
async function readSettings(reads: { current: number }): Promise<SettingsResponse> {
  reads.current += 1;
  try {
    return await getSettings();
  } finally {
    reads.current -= 1;
  }
}

export function useStagePilot() {
  const access = useDashboardAccess();
  const { claim, release } = useSingleFlight();
  const { canOperate, canConfigure, canActivateServices } = access.capabilities;
  const [state, setState] = useState<ApplicationState | null>(null);
  const [health, setHealth] = useState<HealthResponse | null>(null);
  const [connected, setLive] = useState(false);
  // StagePilot has stopped answering (`watchServer`), whatever the live connection still looks like: what is held is only the last known state.
  const [silent, setSilent] = useState(false);
  const live = connected && !silent;
  const [error, setError] = useState<string | null>(null);
  const [actionMessage, setActionMessage] = useState<string | null>(null);
  const [pendingAction, setPendingAction] = useState<ActionName | null>(null);
  const [pendingPlanId, setPendingPlanId] = useState<string | null>(null);

  const [settings, setSettings] = useState<SettingsResponse | null>(null);
  const settingsRef = useRef<SettingsResponse | null>(null);
  settingsRef.current = settings;
  const settingsReads = useRef(0);
  const [settingsError, setSettingsError] = useState<string | null>(null);
  const [settingsMessage, setSettingsMessage] = useState<string | null>(null);
  const [pendingSettingsOperation, setPendingSettingsOperation] = useState(false);
  const playback = usePlaybackInput(canConfigure, setSettings);
  const library = usePlaybackLibrary(canConfigure, settings, setSettings);

  const [planningCenterStatus, setPlanningCenterStatus] =
    useState<PlanningCenterStatusResponse | null>(null);
  const [planningCenterServiceTypes, setPlanningCenterServiceTypes] = useState<
    PlanningCenterServiceType[]
  >([]);
  const [planningCenterError, setPlanningCenterError] = useState<string | null>(null);
  const [planningCenterMessage, setPlanningCenterMessage] = useState<string | null>(null);
  const [pendingPlanningCenterOperation, setPendingPlanningCenterOperation] = useState<
    "test" | "load-types" | "save" | "oauth-sign-in" | "oauth-disconnect" | null
  >(null);

  const [midi, setMidi] = useState<MidiInputsResponse | null>(null);
  const [midiMessages, setMidiMessages] = useState<MidiMonitorMessage[]>([]);
  const [midiError, setMidiError] = useState<string | null>(null);
  const [midiMessage, setMidiMessage] = useState<string | null>(null);
  const [pendingMidiOperation, setPendingMidiOperation] = useState<
    "refresh" | "connect" | "disconnect" | null
  >(null);
  const [pendingMidiCue, setPendingMidiCue] = useState<MidiCueName | null>(null);

  const [propresenter, setProPresenter] = useState<ProPresenterStatusResponse | null>(null);
  const [propresenterError, setProPresenterError] = useState<string | null>(null);
  const [propresenterMessage, setProPresenterMessage] = useState<string | null>(null);
  const [pendingProPresenterOperation, setPendingProPresenterOperation] = useState<
    "save" | "test" | "refresh" | null
  >(null);

  const [lights, setLights] = useState<LightsStatusResponse | null>(null);
  // The backend's save count of the settings, as the Lightkey strip last read it (`noteSettingsRevision`).
  const [backendSettingsRevision, setBackendSettingsRevision] = useState<number | undefined>(undefined);
  const backendSettingsRevisionRef = useRef<number | undefined>(undefined);
  backendSettingsRevisionRef.current = backendSettingsRevision;
  const [lightingError, setLightingError] = useState<string | null>(null);
  const [lightingMessage, setLightingMessage] = useState<string | null>(null);
  const [pendingLightingOperation, setPendingLightingOperation] = useState<
    "save" | "refresh" | "test" | "save-cues" | null
  >(null);

  const reconnectAttempts = useRef(0);
  // The latest live state, for `activateConfiguredServices` to read without being rebuilt (and
  // so without restarting App's startup timer) on every state update.
  const stateRef = useRef<ApplicationState | null>(null);
  stateRef.current = state;
  const liveConnectionEstablished = useRef(false);
  const previousMidiStatus = useRef<ConnectionStatus | null>(null);
  const previousProPresenterStatus = useRef<ConnectionStatus | null>(null);
  const previousPlanningCenterStatus = useRef<ConnectionStatus | null>(null);

  const applyState = useCallback((nextState: ApplicationState) => {
    setState((currentState) =>
      currentState === null || nextState.revision >= currentState.revision
        ? nextState
        : currentState,
    );
  }, []);

  const servicePlanChoice = useServicePlanChoice(canOperate, applyState);

  const loadMidiInputs = useCallback(async () => {
    if (!canConfigure) return;
    try {
      const response = await getMidiInputs();
      setMidi(response);
      setMidiError(null);
    } catch (cause) {
      setMidiError(describeError(cause, "MIDI inputs unavailable."));
    }
  }, [canConfigure]);

  const loadMidiMessages = useCallback(async () => {
    if (!canConfigure) return;
    try {
      setMidiMessages((await getMidiMessages()).messages);
    } catch {
      // Input selection and cue actions remain usable if the monitor refresh fails.
    }
  }, [canConfigure]);

  const loadProPresenter = useCallback(async () => {
    if (!canConfigure) return;
    try {
      setProPresenter(await getProPresenterStatus());
      setProPresenterError(null);
    } catch (cause) {
      setProPresenterError(
        describeError(cause, "Presentation status unavailable."),
      );
    }
  }, [canConfigure]);

  const loadSettings = useCallback(async () => {
    if (!canConfigure) return;
    try {
      setSettings(await readSettings(settingsReads));
      setSettingsError(null);
    } catch (cause) {
      setSettingsError(describeError(cause, "Configuration unavailable."));
    }
  }, [canConfigure]);

  const loadLighting = useCallback(async () => {
    if (!canConfigure) return;
    try {
      setLights(await getLightsStatus());
      setLightingError(null);
    } catch (cause) {
      setLightingError(describeError(cause, "Lighting output unavailable."));
    }
  }, [canConfigure]);

  const loadPlanningCenterStatus = useCallback(async () => {
    if (!canConfigure) return;
    try {
      setPlanningCenterStatus(await getPlanningCenterStatus());
      setPlanningCenterError(null);
    } catch (cause) {
      setPlanningCenterError(
        describeError(cause, "Services status unavailable."),
      );
    }
  }, [canConfigure]);

  useEffect(() => {
    let active = true;
    let socket: WebSocket | null = null;
    let reconnectTimer: number | undefined;
    // The last revision this live connection delivered (null: nothing yet), and whether the last ask found StagePilot at another one.
    let deliveredRevision: number | null = null;
    let behind = false;

    const refresh = async () => {
      try {
        const [nextHealth, nextState] = await Promise.all([getHealth(), getState()]);
        if (!active) return;
        setHealth(nextHealth);
        applyState(nextState);
        setError(null);
        // On packaged macOS builds the first HTTP request can race the sidecar
        // becoming ready and WebKit reports that as "Load failed.".  Load
        // settings only after the health/state probe has proved the backend is
        // reachable so a stale startup error is not left in the setup panel.
        await loadSettings();
      } catch (cause) {
        if (active) {
          setError(describeError(cause, "StagePilot is unavailable."));
        }
      }
    };

    const stopForAuth = () => {
      active = false;
      stopWatching();
      if (reconnectTimer !== undefined) window.clearTimeout(reconnectTimer);
      socket?.close();
      setLive(false);
      setState(null);
      setSettings(null);
      setMidi(null);
      setMidiMessages([]);
      setPlanningCenterStatus(null);
      setPlanningCenterServiceTypes([]);
      setProPresenter(null);
      setLights(null);
    };
    const unsubscribeAuth = onAccessInvalidated(stopForAuth);

    const connect = () => {
      if (!active) return;
      reconnectTimer = undefined;
      deliveredRevision = null;
      behind = false;
      const mine = new WebSocket(websocketUrl);
      socket = mine;
      // A connection that was replaced has no say any more.
      const current = () => active && socket === mine;
      mine.onopen = () => {
        if (!current()) return;
        reconnectAttempts.current = 0;
        liveConnectionEstablished.current = true;
        setLive(true);
        setError(null);
        void refresh();
      };
      mine.onmessage = (message) => {
        if (!current()) return;
        try {
          const envelope = JSON.parse(String(message.data)) as StateEnvelope;
          if (envelope.type !== "state.snapshot") return;
          // The first snapshot of a connection is the truth even with a lower revision: a restarted StagePilot counts from 0 again.
          if (deliveredRevision === null) setState(envelope.data);
          else applyState(envelope.data);
          deliveredRevision = envelope.data.revision;
          behind = false;
        } catch {
          setError("Received an invalid live-state message.");
        }
      };
      mine.onerror = () => mine.close();
      mine.onclose = async (event) => {
        if (!current()) return;
        setLive(false);
        if (event?.code === 4401 || event?.code === 4403) {
          invalidateAccess();
          return;
        }
        setError(
          liveConnectionEstablished.current
            ? "Live connection interrupted; reconnecting."
            : access.mode === "remote" ? "Waiting for remote StagePilot." : "Waiting for local StagePilot.",
        );
        // Browsers report an HTTP-rejected WS handshake as opaque code 1006.
        // Ask the server before reconnecting; network failures still use backoff.
        if (event?.code === 1006) {
          const generation = accessGeneration();
          try {
            const nextAccess = await getAccess();
            if (!current()) return;
            if (!nextAccess.authenticated || !nextAccess.capabilities.canRead
              || nextAccess.capabilities.canConfigure !== canConfigure
              || nextAccess.capabilities.canOperate !== canOperate) {
              invalidateAccess(generation);
              return;
            }
          } catch {
            // Transport/storage unavailability is not evidence of a logged-out session.
          }
        }
        if (!current()) return;
        const delay = Math.min(
          1000 * 2 ** reconnectAttempts.current,
          MAX_RECONNECT_DELAY,
        );
        reconnectAttempts.current += 1;
        reconnectTimer = window.setTimeout(connect, delay);
      };
    };

    setSilent(false); // a new watch starts without a verdict
    const stopWatching = watchServer({
      ask: getState,
      onSilent: setSilent,
      onAnswer: (next) => {
        if (next.revision > (stateRef.current?.revision ?? -1)) applyState(next);
        if (reconnectTimer !== undefined || next.revision === deliveredRevision) { behind = false; return; }
        if (!behind) { behind = true; return; }
        // StagePilot answers, but twice in a row the live connection had not brought what it says: that connection is dead. Open a new one.
        const dead = socket;
        connect();
        dead?.close();
      },
    });

    void refresh();
    void loadMidiInputs();
    void loadMidiMessages();
    void loadProPresenter();
    void loadLighting();
    void loadPlanningCenterStatus();
    connect();

    return () => {
      active = false;
      stopWatching();
      unsubscribeAuth();
      if (reconnectTimer !== undefined) window.clearTimeout(reconnectTimer);
      socket?.close();
    };
  }, [
    access.mode,
    canConfigure,
    canOperate,
    applyState,
    loadMidiInputs,
    loadMidiMessages,
    loadPlanningCenterStatus,
    loadProPresenter,
    loadLighting,
    loadSettings,
  ]);

  useEffect(() => {
    if (!midi?.enabled) return;
    const timer = window.setInterval(() => {
      void loadMidiMessages();
    }, MIDI_MONITOR_INTERVAL);
    return () => window.clearInterval(timer);
  }, [loadMidiMessages, midi?.enabled]);

  useEffect(() => {
    if (!propresenter?.enabled) return;
    const timer = window.setInterval(() => {
      void loadProPresenter();
    }, PROPRESENTER_MONITOR_INTERVAL);
    return () => window.clearInterval(timer);
  }, [loadProPresenter, propresenter?.enabled]);

  useEffect(() => {
    if (!lights?.enabled) return;
    const timer = window.setInterval(() => {
      void loadLighting();
    }, LIGHTS_MONITOR_INTERVAL);
    return () => window.clearInterval(timer);
  }, [lights?.enabled, loadLighting]);

  useEffect(() => {
    const status = state?.midi_status;
    if (!status) return;
    if (previousMidiStatus.current === null) {
      previousMidiStatus.current = status;
      return;
    }
    if (previousMidiStatus.current === status) return;
    previousMidiStatus.current = status;
    void loadMidiInputs();
  }, [loadMidiInputs, state?.midi_status]);

  useEffect(() => {
    const status = state?.propresenter_status;
    if (!status) return;
    if (previousProPresenterStatus.current === null) {
      previousProPresenterStatus.current = status;
      return;
    }
    if (previousProPresenterStatus.current === status) return;
    previousProPresenterStatus.current = status;
    void loadProPresenter();
  }, [loadProPresenter, state?.propresenter_status]);

  useEffect(() => {
    const status = state?.planning_center_status;
    if (!status) return;
    if (previousPlanningCenterStatus.current === null) {
      previousPlanningCenterStatus.current = status;
      return;
    }
    if (previousPlanningCenterStatus.current === status) return;
    previousPlanningCenterStatus.current = status;
    void loadPlanningCenterStatus();
  }, [loadPlanningCenterStatus, state?.planning_center_status]);

  // The backend saves settings by itself (a finished recording, loudness, an Auto re-record) and says so with `settings_revision`
  // on the Lightkey status the strip polls (`noteSettingsRevision`). When it is ahead of the copy on screen, load the settings again: once per burst, never two at a time,
  // never on a timer when nothing changed. Unchanged parts keep their objects, so what is being edited stays as it is.
  const liveSettingsRevision = backendSettingsRevision;
  const shownSettingsRevision = settings?.settings_revision;
  const reloadTimer = useRef<number | undefined>(undefined);
  const settingsBehind = canConfigure
    && liveSettingsRevision !== undefined && shownSettingsRevision !== undefined
    && liveSettingsRevision > shownSettingsRevision;
  useEffect(() => {
    if (!settingsBehind || reloadTimer.current !== undefined) return;
    const arm = () => {
      reloadTimer.current = window.setTimeout(() => {
        reloadTimer.current = undefined;
        const live = backendSettingsRevisionRef.current;
        const shown = settingsRef.current?.settings_revision;
        if (live === undefined || shown === undefined || live <= shown) return; // a save of this window caught up meanwhile
        if (settingsReads.current > 0) { arm(); return; } // one is already on its way
        void (async () => {
          try {
            const next = await readSettings(settingsReads);
            // A reload that was overtaken by a newer copy (a save of this window) must not put the older one back.
            setSettings((current) => ((current?.settings_revision ?? 0) > (next.settings_revision ?? 0) ? current : keepUnchanged(current, next)));
            setSettingsError(null);
          } catch {
            // What is shown stays; the next change, or the next live connection, asks again.
          }
        })();
      }, SETTINGS_RELOAD_DELAY);
    };
    arm();
  }, [settingsBehind, liveSettingsRevision, shownSettingsRevision]);
  useEffect(() => () => {
    if (reloadTimer.current !== undefined) window.clearTimeout(reloadTimer.current);
    reloadTimer.current = undefined;
  }, []);

  // Retry for a failed panel load: every panel reads its own error, so reload them all and recover without a page reload.
  const retryLoads = useCallback(() => {
    void loadSettings();
    void loadMidiInputs();
    void loadProPresenter();
    void loadLighting();
    void loadPlanningCenterStatus();
  }, [loadSettings, loadMidiInputs, loadProPresenter, loadLighting, loadPlanningCenterStatus]);

  // After a restart the panel loads can run before the backend is up, fail with "Can't reach StagePilot", and then nothing
  // asked again: only the Try again button did (owner, 2026-10-14). Retry them automatically instead: at once when the live
  // connection comes back, and with a short growing delay (0.5s, 1s, 2s, 4s, then every 5s) for as long as one of them
  // still says StagePilot cannot be reached. Other errors (a refused save, a server error) are never retried here.
  const offlineLoadFailed = [settingsError, midiError, propresenterError, lightingError, planningCenterError].includes(OFFLINE_SENTENCE);
  const retryLoadsRef = useRef(retryLoads);
  retryLoadsRef.current = retryLoads;
  const offlineLoadFailedRef = useRef(offlineLoadFailed);
  offlineLoadFailedRef.current = offlineLoadFailed;

  useEffect(() => {
    if (live && offlineLoadFailedRef.current) retryLoadsRef.current();
  }, [live]);

  useEffect(() => {
    if (!offlineLoadFailed) return;
    let cancelled = false;
    let attempt = 0;
    let timer: number | undefined;
    const schedule = () => {
      timer = window.setTimeout(() => {
        if (cancelled) return;
        retryLoadsRef.current();
        attempt += 1;
        schedule();
      }, Math.min(500 * 2 ** attempt, 5_000));
    };
    schedule();
    return () => {
      cancelled = true;
      if (timer !== undefined) window.clearTimeout(timer);
    };
  }, [offlineLoadFailed]);

  const dispatch = useCallback(
    async (action: ActionName) => {
    if (!canOperate) return;
      if (!claim("action")) return;
      setPendingAction(action);
      setActionMessage(null);
      try {
        const response = await performAction(
          action,
          action === "start_next" ? stateRef.current?.up_next_song?.id : undefined,
        );
        applyState(response.state);
        setActionMessage(response.message);
        if (!response.accepted) setError(response.message);
        else setError(null);
      } catch (cause) {
        setError(describeError(cause, "Action failed."));
      } finally {
        release("action");
        setPendingAction(null);
      }
    },
    [claim, release, canOperate, applyState],
  );

  const selectPlan = useCallback(
    async (planId: string) => {
    if (!canOperate) return;
      if (!claim("plan")) return;
      setPendingPlanId(planId);
      setActionMessage(null);
      try {
        const response = await selectPlanningCenterPlan(planId);
        applyState(response.state);
        setActionMessage(response.message);
        setError(response.accepted ? null : response.message);
      } catch (cause) {
        setError(describeError(cause, "Service plan selection failed."));
      } finally {
        release("plan");
        setPendingPlanId(null);
      }
    },
    [claim, release, canOperate, applyState],
  );

  const saveGeneralSettings = useCallback(
    async (input: GeneralSettingsInput) => {
    if (!canConfigure) return;
      if (!settings) return;
      if (!claim("settings")) return;
      setPendingSettingsOperation(true);
      setSettingsError(null);
      setSettingsMessage(null);
      try {
        const {
          web_dashboard_pin,
          web_dashboard_pin_enabled,
          ...generalSettings
        } = input;
        const response = await updateSettings({
          ...settings.settings,
          ...generalSettings,
          ...(web_dashboard_pin_enabled !== undefined
            ? { web_dashboard_pin_enabled }
            : {}),
          onboarding: { general_completed: true },
        }, settings.settings);
        // Changing the dashboard PIN (or whether one is required) signs every open dashboard out, so only call that endpoint when
        // one of those really changes. Choosing the Connection Access option saves on every click and must not sign you out.
        const savedPinEnabled = settings.settings.web_dashboard_pin_enabled ?? true;
        const accessChanged = Boolean(web_dashboard_pin)
          || (web_dashboard_pin_enabled !== undefined && web_dashboard_pin_enabled !== savedPinEnabled);
        const accessResponse = accessChanged
          ? await updateDashboardAccess(web_dashboard_pin_enabled ?? savedPinEnabled, web_dashboard_pin)
          : response;
        setSettings(accessResponse);
        rememberServerPort(response.settings.server_port);
        // Who can reach StagePilot is decided when the backend starts, so a Connection Access change restarts the desktop
        // backend straight away and reloads (owner, 2026-10-14: the choice must be available immediately, with no extra step).
        const accessReachChanged = generalSettings.lan_access !== settings.settings.lan_access;
        if (accessReachChanged && response.restart_required && await restartDesktopBackend()) {
          window.location.reload();
          return;
        }
        setSettingsMessage(
          accessReachChanged
            ? "Connection access saved. Restart StagePilot to apply it."
            : "General configuration saved. Restart StagePilot and reload the dashboard to apply startup changes.",
        );
      } catch (cause) {
        setSettingsError(describeError(cause, "Configuration update failed."));
      } finally {
        release("settings");
        setPendingSettingsOperation(false);
      }
    },
    [claim, release, canConfigure, settings],
  );

  const saveMidiSettings = useCallback(
    async (input: MidiSettingsInput) => {
    if (!canConfigure) return false;
      if (!settings) return false;
      if (!claim("settings")) return false;
      setPendingSettingsOperation(true);
      setSettingsError(null);
      setSettingsMessage(null);
      try {
        const response = await updateSettings({
          ...settings.settings,
          integration_modes: {
            ...settings.settings.integration_modes,
            midi_source: "real",
          },
          midi: { ...input, enabled: true },
        }, settings.settings);
        setSettings(response);
        setSettingsMessage("MIDI configuration saved and applied to the running Playback input.");
        return true;
      } catch (cause) {
        setSettingsError(describeError(cause, "MIDI configuration update failed."));
        return false;
      } finally {
        release("settings");
        setPendingSettingsOperation(false);
      }
    },
    [claim, release, canConfigure, settings],
  );

  const testPlanningCenterConnection = useCallback(
    async (input: PlanningCenterTestInput) => {
    if (!canConfigure) return;
      if (!claim("pc")) return;
      setPendingPlanningCenterOperation("test");
      setPlanningCenterError(null);
      setPlanningCenterMessage(null);
      try {
        const response = await testPlanningCenter(input);
        setPlanningCenterServiceTypes(response.service_types);
        setPlanningCenterMessage(response.message);
      } catch (cause) {
        setPlanningCenterError(
          describeError(cause, "Services connection test failed."),
        );
      } finally {
        release("pc");
        setPendingPlanningCenterOperation(null);
      }
    },
    [claim, release, canConfigure],
  );

  const loadPlanningCenterServiceTypes = useCallback(async () => {
    if (!canConfigure) return;
    if (!claim("pc")) return;
    setPendingPlanningCenterOperation("load-types");
    setPlanningCenterError(null);
    setPlanningCenterMessage(null);
    try {
      const serviceTypes = await getPlanningCenterServiceTypes();
      setPlanningCenterServiceTypes(serviceTypes);
      setPlanningCenterMessage(`Loaded ${serviceTypes.length} service types.`);
    } catch (cause) {
      setPlanningCenterError(
        describeError(cause, "Service types could not be loaded."),
      );
    } finally {
      release("pc");
      setPendingPlanningCenterOperation(null);
    }
  }, [claim, release, canConfigure]);

  const savePlanningCenter = useCallback(
    async (
      input: PlanningCenterSettingsInput,
      timezone: string,
    ) => {
    if (!canConfigure) return;
      if (!claim("pc")) return;
      setPendingPlanningCenterOperation("save");
      setPlanningCenterError(null);
      setPlanningCenterMessage(null);
      try {
        const planningCenterResponse = await updatePlanningCenterSettings(input);
        const response = await updateSettings({
          ...planningCenterResponse.settings,
          timezone,
          integration_modes: {
            ...planningCenterResponse.settings.integration_modes,
            service_source: "planning_center",
          },
        }, planningCenterResponse.settings);
        setSettings(response);
        // Services connects and switches live: the backend has already started or rebuilt the
        // plugin, so there is never a restart step here.
        setPlanningCenterStatus(await getPlanningCenterStatus());
        if (response.warning) {
          setPlanningCenterError(response.warning);
          setPlanningCenterMessage("Services configuration saved, but the connection failed.");
        } else {
          setPlanningCenterMessage(
            "Services configuration saved securely and applied to the running service source.",
          );
        }
      } catch (cause) {
        setPlanningCenterError(
          describeError(cause, "Services configuration could not be saved."),
        );
      } finally {
        release("pc");
        setPendingPlanningCenterOperation(null);
      }
    },
    [claim, release, canConfigure],
  );

  const signInPlanningCenterOAuth = useCallback(async () => {
    if (!canConfigure) return;
    if (!claim("pc")) return;
    setPendingPlanningCenterOperation("oauth-sign-in");
    setPlanningCenterError(null);
    setPlanningCenterMessage(null);
    try {
      const { authorize_url: authorizeUrlPrefix, state } = await startPlanningCenterOAuth();
      const { code, redirect_uri: redirectUri } = await signInWithPlanningCenter(
        authorizeUrlPrefix,
        state,
      );
      await completePlanningCenterOAuth(state, code, redirectUri);
      setPlanningCenterStatus(await getPlanningCenterStatus());
      setPlanningCenterMessage("Connected to Planning Center.");
    } catch (cause) {
      setPlanningCenterError(
        describeError(cause, "Planning Center sign-in failed."),
      );
    } finally {
      release("pc");
      setPendingPlanningCenterOperation(null);
    }
  }, [claim, release, canConfigure]);

  const disconnectPlanningCenter = useCallback(async () => {
    if (!canConfigure) return;
    if (!claim("pc")) return;
    setPendingPlanningCenterOperation("oauth-disconnect");
    setPlanningCenterError(null);
    setPlanningCenterMessage(null);
    try {
      await disconnectPlanningCenterOAuth();
      setPlanningCenterStatus(await getPlanningCenterStatus());
      setPlanningCenterMessage("Disconnected from Planning Center.");
    } catch (cause) {
      setPlanningCenterError(
        describeError(cause, "Could not disconnect from Planning Center."),
      );
    } finally {
      release("pc");
      setPendingPlanningCenterOperation(null);
    }
  }, [claim, release, canConfigure]);

  const refreshMidi = useCallback(async () => {
    if (!canConfigure) return;
    if (!claim("midi")) return;
    setPendingMidiOperation("refresh");
    setMidiError(null);
    setMidiMessage(null);
    try {
      setMidi(await refreshMidiInputs());
      setMidiMessage("MIDI input list refreshed.");
    } catch (cause) {
      setMidiError(describeError(cause, "MIDI refresh failed."));
    } finally {
      release("midi");
      setPendingMidiOperation(null);
    }
  }, [claim, release, canConfigure]);

  const selectMidi = useCallback(async (inputId: string | null) => {
    if (!canConfigure) return;
    if (!claim("midi")) return;
    setPendingMidiOperation(inputId === null ? "disconnect" : "connect");
    setMidiError(null);
    setMidiMessage(null);
    try {
      const response = await selectMidiInput(inputId);
      setMidi(response.midi);
      setMidiMessage(response.message);
      if (!response.accepted) setMidiError(response.message);
    } catch (cause) {
      setMidiError(describeError(cause, "MIDI input selection failed."));
    } finally {
      release("midi");
      setPendingMidiOperation(null);
    }
  }, [claim, release, canConfigure]);

  const simulateMidi = useCallback(
    async (cue: MidiCueName) => {
    if (!canOperate) return;
      if (!claim("midicue")) return;
      setPendingMidiCue(cue);
      setMidiError(null);
      setMidiMessage(null);
      try {
        const response = await simulateMidiCue(cue);
        applyState(response.state);
        await loadMidiMessages();
        setMidiMessage(response.message);
        if (!response.accepted) setMidiError(response.message);
      } catch (cause) {
        setMidiError(describeError(cause, "MIDI cue simulation failed."));
      } finally {
        release("midicue");
        setPendingMidiCue(null);
      }
    },
    [claim, release, canOperate, applyState, loadMidiMessages],
  );

  const saveProPresenter = useCallback(async (input: ProPresenterSettingsInput) => {
    if (!canConfigure) return;
    if (!settings) return;
    if (!claim("pp")) return;
    setPendingProPresenterOperation("save");
    setProPresenterError(null);
    setProPresenterMessage(null);
    try {
      const activated = await updateSettings({
        ...settings.settings,
        integration_modes: {
          ...settings.settings.integration_modes,
          timer_output: "propresenter",
        },
        propresenter: {
          ...settings.settings.propresenter,
          ...input,
          enabled: true,
        },
      }, settings.settings);
      setSettings(activated);
      const response = await updateProPresenterSettings(input);
      setProPresenter(response.propresenter);
      setProPresenterMessage(response.message);
      if (!response.accepted) setProPresenterError(response.message);
    } catch (cause) {
      setProPresenterError(
        describeError(cause, "Presentation configuration update failed."),
      );
    } finally {
      release("pp");
      setPendingProPresenterOperation(null);
    }
  }, [claim, release, canConfigure, settings]);

  const runProPresenterTest = useCallback(async () => {
    if (!canConfigure) return;
    if (!claim("pp")) return;
    setPendingProPresenterOperation("test");
    setProPresenterError(null);
    setProPresenterMessage(null);
    try {
      const response = await testProPresenter();
      setProPresenter(response.propresenter);
      setProPresenterMessage(response.message);
      if (!response.accepted) setProPresenterError(response.message);
    } catch (cause) {
      setProPresenterError(
        describeError(cause, "Presentation connection test failed."),
      );
    } finally {
      release("pp");
      setPendingProPresenterOperation(null);
    }
  }, [claim, release, canConfigure]);

  const refreshProPresenter = useCallback(async () => {
    if (!canConfigure) return;
    if (!claim("pp")) return;
    setPendingProPresenterOperation("refresh");
    setProPresenterError(null);
    setProPresenterMessage(null);
    try {
      const response = await refreshProPresenterTimers();
      setProPresenter(response.propresenter);
      setProPresenterMessage(response.message);
      if (!response.accepted) setProPresenterError(response.message);
    } catch (cause) {
      setProPresenterError(
        describeError(cause, "Presentation timer refresh failed."),
      );
    } finally {
      release("pp");
      setPendingProPresenterOperation(null);
    }
  }, [claim, release, canConfigure]);

  const saveLighting = useCallback(async (input: LightsSettingsInput) => {
    if (!canConfigure) return;
    if (!claim("lights")) return;
    setPendingLightingOperation("save");
    setLightingError(null);
    setLightingMessage(null);
    try {
      const response = await updateLightsSettings(input);
      setLights(response.lights);
      setSettings(await readSettings(settingsReads));
      setLightingMessage(response.message);
      if (!response.accepted) setLightingError(response.message);
    } catch (cause) {
      setLightingError(describeError(cause, "Lighting configuration failed."));
    } finally {
      release("lights");
      setPendingLightingOperation(null);
    }
  }, [claim, release, canConfigure]);

  const refreshLighting = useCallback(async () => {
    if (!canConfigure) return;
    if (!claim("lights")) return;
    setPendingLightingOperation("refresh");
    setLightingError(null);
    setLightingMessage(null);
    try {
      setLights(await refreshLightingOutputs());
      setLightingMessage("Lighting MIDI outputs refreshed.");
    } catch (cause) {
      setLightingError(describeError(cause, "Lighting output refresh failed."));
    } finally {
      release("lights");
      setPendingLightingOperation(null);
    }
  }, [claim, release, canConfigure]);

  const sendLightingTest = useCallback(async (note: number, velocity: number) => {
    if (!canOperate) return;
    if (!claim("lights")) return;
    setPendingLightingOperation("test");
    setLightingError(null);
    setLightingMessage(null);
    try {
      const response = await testLightingCue(note, velocity);
      setLights(response.lights);
      setLightingMessage(response.message);
      if (!response.accepted) setLightingError(response.message);
    } catch (cause) {
      setLightingError(describeError(cause, "Lighting test cue failed."));
    } finally {
      release("lights");
      setPendingLightingOperation(null);
    }
  }, [claim, release, canOperate]);

  const sendOscLightingTest = useCallback(async (address: string, args: OscArgument[]) => {
    if (!canOperate) return;
    if (!claim("lights")) return;
    setPendingLightingOperation("test");
    setLightingError(null);
    setLightingMessage(null);
    try {
      const response = await testOscLightingCue(address, args);
      setLights(response.lights);
      setLightingMessage(response.message);
      if (!response.accepted) setLightingError(response.message);
    } catch (cause) {
      setLightingError(describeError(cause, "OSC test cue failed."));
    } finally {
      release("lights");
      setPendingLightingOperation(null);
    }
  }, [claim, release, canOperate]);

  const saveLightingCues = useCallback(async (
    song: Song,
    cues: LightingCue[] | OscLightingCue[],
    method: LightingMethod = "midi",
    options?: { removeEffectIds?: string[]; capturedEdited?: boolean },
  ) => {
    if (!canConfigure) return;
    if (!claim("lights")) return;
    setPendingLightingOperation("save-cues");
    setLightingError(null);
    setLightingMessage(null);
    const songKey = song.source_song_id ?? song.id;
    // The revision the list was edited from: a recording that finished meanwhile makes this save a 409.
    const revision = settingsRef.current?.settings.lights.cue_revisions?.[songKey];
    const cueMap: SongLightingCueMapInput = {
      method,
      song_key: songKey,
      song_title: song.title,
      cues: method === "midi" ? (cues as LightingCue[]) : [],
      osc_cues: method === "osc" ? (cues as OscLightingCue[]) : [],
      ...(settingsRef.current ? { revision: revision ?? 0 } : {}),
      ...(method === "osc" && options?.removeEffectIds?.length ? { remove_effect_ids: options.removeEffectIds } : {}),
      ...(method === "osc" && options?.capturedEdited !== undefined ? { captured_edited: options.capturedEdited } : {}),
    };
    try {
      const response = await updateLightingCueMap(cueMap);
      setLights(response.lights);
      setSettings(await readSettings(settingsReads));
      setLightingMessage(response.message);
    } catch (cause) {
      if (cause instanceof ApiError && cause.status === 409) {
        // Show what is saved now; the panel reloads its rows from it.
        try { setSettings(await readSettings(settingsReads)); } catch { /* the error below still shows */ }
      }
      setLightingError(describeError(cause, "Lighting cue map failed to save."));
    } finally {
      release("lights");
      setPendingLightingOperation(null);
    }
  }, [claim, release, canConfigure]);

  const saveLightingPads = useCallback(async (pads: LightingPad[]): Promise<boolean> => {
    if (!canConfigure) return false;
    if (!claim("lights-pads")) return false;
    setLightingError(null);
    try {
      const response = await updateLightingPads(pads);
      setLights(response.lights);
      setSettings(await readSettings(settingsReads));
      return true;
    } catch (cause) {
      setLightingError(describeError(cause, "Lighting pads failed to save."));
      return false;
    } finally {
      release("lights-pads");
    }
  }, [claim, release, canConfigure]);

  /** Fires a pad; with `capture` it is also added to the song. One press per pad at a time. */
  const pressLightingPad = useCallback(async (
    padId: string,
    capture?: { song_key: string; song_title: string; at_seconds: number },
  ): Promise<LightingCaptureResponse | null> => {
    if (!canOperate) return null;
    if (!claim(`lights-pad-${padId}`)) return null;
    setLightingError(null);
    try {
      const response = await captureLightingPad(padId, capture);
      setLights(response.lights);
      setLightingMessage(response.message);
      if (!response.accepted) setLightingError(response.message);
      if (capture && response.cue_id) setSettings(await readSettings(settingsReads));
      return response;
    } catch (cause) {
      setLightingError(describeError(cause, "Pad failed to fire."));
      return null;
    } finally {
      release(`lights-pad-${padId}`);
    }
  }, [claim, release, canOperate]);

  const undoLightingCapture_ = useCallback(async (songKey: string, cueId: string): Promise<boolean> => {
    if (!canOperate) return false;
    if (!claim("lights-undo")) return false;
    try {
      const response = await undoLightingCapture(songKey, cueId);
      setLights(response.lights);
      setLightingMessage(response.message);
      setSettings(await readSettings(settingsReads));
      return response.accepted;
    } catch (cause) {
      setLightingError(describeError(cause, "Undo failed."));
      return false;
    } finally {
      release("lights-undo");
    }
  }, [claim, release, canOperate]);

  const clearLightingLoudness_ = useCallback(async (songKey: string): Promise<boolean> => {
    if (!canOperate) return false;
    if (!claim("lights-loudness")) return false;
    try {
      const response = await clearLightingLoudness(songKey);
      setLights(response.lights);
      setLightingMessage(response.message);
      setSettings(await readSettings(settingsReads));
      return response.accepted;
    } catch (cause) {
      setLightingError(describeError(cause, "Loudness could not be cleared."));
      return false;
    } finally {
      release("lights-loudness");
    }
  }, [claim, release, canOperate]);

  /** Clean up glitches: counts the brief flashes in a song's rows (`apply` false) or removes them. Null when nothing could be asked. */
  const cleanLightingGlitches_ = useCallback(async (songKey: string, apply: boolean): Promise<LightkeyCleanGlitchesResponse | null> => {
    if (!canConfigure) return null;
    if (!claim("lights-clean")) return null;
    setLightingError(null);
    try {
      const response = await cleanLightingGlitches(songKey, apply);
      if (apply && response.applied) setSettings(await readSettings(settingsReads));
      // The dialog says what a preview found; every other answer is said here.
      if (apply || response.flashes === 0) setLightingMessage(response.message);
      return response;
    } catch (cause) {
      setLightingError(describeError(cause, "Clean up glitches failed."));
      return null;
    } finally {
      release("lights-clean");
    }
  }, [claim, release, canConfigure]);

  const clearAllLightingCues = useCallback(async (songs: Song[], method: LightingMethod = "midi") => {
    if (!canConfigure) return;
    if (!claim("lights")) return;
    setPendingLightingOperation("save-cues");
    setLightingError(null);
    setLightingMessage(null);
    try {
      let latestLighting: LightsStatusResponse | null = null;
      for (const song of songs) {
        const response = await updateLightingCueMap({
          song_key: song.source_song_id ?? song.id,
          song_title: song.title,
          method,
          cues: [],
          osc_cues: [],
          // Like every cue-map save: a song that changed since this screen loaded (a recording finished) is refused, not erased.
          ...(settingsRef.current ? { revision: settingsRef.current.settings.lights.cue_revisions?.[song.source_song_id ?? song.id] ?? 0 } : {}),
          ...(method === "osc" ? { remove_effect_ids: (settingsRef.current?.settings.lights.cue_maps[song.source_song_id ?? song.id]?.effects ?? []).map((effect) => effect.id) } : {}),
        });
        latestLighting = response.lights;
      }
      if (latestLighting) setLights(latestLighting);
      setSettings(await readSettings(settingsReads));
      setLightingMessage(`Cleared lighting cues for all ${songs.length} songs in the service plan.`);
    } catch (cause) {
      if (cause instanceof ApiError && cause.status === 409) {
        try { setSettings(await readSettings(settingsReads)); } catch { /* the error below still shows */ }
      }
      setLightingError(
        describeError(cause, "Lighting cue maps failed to clear."),
      );
    } finally {
      release("lights");
      setPendingLightingOperation(null);
    }
  }, [claim, release, canConfigure]);

  const noteSettingsRevision = useCallback((revision: number | undefined) => setBackendSettingsRevision(revision), []);

  const activateConfiguredServices = useCallback(async () => {
    if (!canActivateServices) return;
    if (!settings) return;
    const saved = settings.settings;

    await refreshMidi();

    // A service that is already up is left alone: this runs on every page load, also on a second
    // device in the middle of a song, and saving again would reconnect it (F-P1). The backend
    // runs the saved settings, so "connected" here means connected with them. A service that is
    // down, still connecting or failed is activated as before.
    const live = stateRef.current;
    const running = (status: ConnectionStatus | undefined) =>
      status === "connected" || status === "ready";

    if (
      saved.integration_modes.timer_output === "propresenter"
      && saved.propresenter.enabled
      && !running(live?.propresenter_status)
    ) {
      await saveProPresenter({
        host: saved.propresenter.host,
        port: saved.propresenter.port,
        timer_name: saved.propresenter.timer_name,
        look_id: saved.propresenter.look_id ?? null,
        request_timeout_seconds: saved.propresenter.request_timeout_seconds,
      });
    }

    if (
      saved.lights.enabled
      && (saved.lights.method === "osc" || saved.lights.output_name)
      && !running(live?.lights_status)
    ) {
      await saveLighting({
        enabled: true,
        method: saved.lights.method ?? "midi",
        output_name: saved.lights.output_name,
        channel: saved.lights.channel,
        pulse_ms: saved.lights.pulse_ms,
        osc_host: saved.lights.osc_host,
        osc_port: saved.lights.osc_port,
      });
    }

    const planningCenterAuthConfigured = (
      planningCenterStatus?.connection_method === "oauth"
        ? planningCenterStatus.oauth_connected
        : Boolean(settings.planning_center_secret_saved && saved.planning_center.app_id)
    );
    if (
      saved.integration_modes.service_source === "planning_center"
      && planningCenterAuthConfigured
      && saved.planning_center.service_type_id
      && !running(live?.planning_center_status)
    ) {
      await savePlanningCenter(saved.planning_center, saved.timezone);
    }
  }, [canActivateServices,
    refreshMidi,
    planningCenterStatus,
    saveLighting,
    savePlanningCenter,
    saveProPresenter,
    settings,
  ]);

  return {
    playback,
    library,
    state,
    health,
    live,
    silent,
    error,
    actionMessage,
    pendingAction,
    pendingPlanId,
    settings,
    settingsError,
    settingsMessage,
    pendingSettingsOperation,
    planningCenterStatus,
    planningCenterServiceTypes,
    planningCenterError,
    planningCenterMessage,
    pendingPlanningCenterOperation,
    midi,
    midiMessages,
    midiError,
    midiMessage,
    pendingMidiOperation,
    pendingMidiCue,
    propresenter,
    propresenterError,
    propresenterMessage,
    pendingProPresenterOperation,
    lights,
    lightingError,
    lightingMessage,
    pendingLightingOperation,
    dispatch,
    retryLoads,
    selectPlan,
    servicePlanChoice,
    saveGeneralSettings,
    saveMidiSettings,
    testPlanningCenterConnection,
    loadPlanningCenterServiceTypes,
    savePlanningCenter,
    signInPlanningCenterOAuth,
    disconnectPlanningCenter,
    refreshMidi,
    selectMidi,
    simulateMidi,
    saveProPresenter,
    runProPresenterTest,
    refreshProPresenter,
    saveLighting,
    refreshLighting,
    sendLightingTest,
    sendOscLightingTest,
    saveLightingCues,
    saveLightingPads,
    pressLightingPad,
    undoLightingCapture: undoLightingCapture_,
    clearLightingLoudness: clearLightingLoudness_,
    cleanLightingGlitches: cleanLightingGlitches_,
    clearAllLightingCues,
    activateConfiguredServices,
    noteSettingsRevision,
    applySettings: setSettings,
  };
}
