import { useEffect, useMemo, useRef, useState } from "react";
import { timeWords } from "../lib/dateWords";

import { apiOrigin, websocketUrl } from "../api";
import { copyDiagnosticsLog, sendDiagnosticsBundle } from "../diagnostics";
import { useRemoteAccess } from "../hooks/useRemoteAccess";
import type {
  ApplicationState,
  GeneralSettingsInput,
  HealthResponse,
  SettingsResponse,
} from "../types";
import { ImportDirectSettings } from "./ImportDirectSettings";
import { ConnectAiEntry } from "./ConnectAiEntry";
import { ButtonSpinner, RemoteAccessPanel } from "./RemoteAccessPanel";
import { SetupPanelHeader } from "./SetupPanelHeader";
import { Button } from "./ui/Button";
import { ConnectionMethod, type ConnectionMethodOption } from "./ui/ConnectionMethod";
import { Field } from "./ui/Field";
import { Input } from "./ui/Input";
import { PanelAlert } from "./PanelAlert";
import { OptionalSection, PanelLayout, SectionNotice, SettingsSection, StatusSummary } from "./sections";
import { SaveBar, type SaveBarState } from "./ui/SaveBar";
import { useSaveAttempt } from "../hooks/useSaveAttempt";
import { MIN_NEW_PIN, newPinProblem } from "../lib/pinRules";
import { Select } from "./ui/Select";

/** Client-side cooldown (seconds) between manual "send all logs" clicks. */
const SEND_LOGS_COOLDOWN_SECONDS = 60;

/**
 * Copies the current backend log straight to the clipboard, entirely
 * offline/local -- no network call, no control-plane rate limit, no
 * installation/Remote Access requirement. Placed to the left of "Send all
 * logs to developer" as the quick local-only alternative: useful when the
 * developer is debugging interactively over a screen share, or Remote
 * Access/network isn't available.
 */
export function CopyLogButton() {
  const [status, setStatus] = useState<"idle" | "copying" | "copied" | "error">("idle");
  const [message, setMessage] = useState<string | null>(null);

  const onClick = async () => {
    if (status === "copying") return;
    setStatus("copying");
    setMessage(null);
    try {
      const content = await copyDiagnosticsLog();
      await navigator.clipboard.writeText(content);
      setStatus("copied");
      setMessage("Log copied to the clipboard.");
    } catch (error) {
      setStatus("error");
      setMessage(error instanceof Error ? error.message : "Unable to copy the StagePilot log.");
    }
  };

  return (
    <Button
      disabled={status === "copying"}
      onClick={() => void onClick()}
      title={message ?? undefined}
      variant="secondary"
    >
      {status === "copying" ? "Copying…" : "Copy log"}
    </Button>
  );
}

/**
 * Manually-triggered "send everything right now" button, distinct from the
 * crash-triggered flows in `ErrorBoundary`/`CrashLoopAlertDialog`. Shares
 * the same `sendDiagnosticsBundle()` helper (same endpoint/auth/storage as
 * those flows) and layers a client-side 1/min cooldown on top purely as a
 * UX nicety -- the server-side `diagnosticsRate` limit on the control
 * plane (6/hour) is the real abuse backstop.
 */
export function SendAllLogsButton() {
  const [status, setStatus] = useState<"idle" | "sending" | "sent" | "error">("idle");
  const [message, setMessage] = useState<string | null>(null);
  const [cooldown, setCooldown] = useState(0);
  const intervalRef = useRef<ReturnType<typeof setInterval> | null>(null);

  useEffect(() => {
    return () => {
      if (intervalRef.current) clearInterval(intervalRef.current);
    };
  }, []);

  const startCooldown = () => {
    setCooldown(SEND_LOGS_COOLDOWN_SECONDS);
    if (intervalRef.current) clearInterval(intervalRef.current);
    intervalRef.current = setInterval(() => {
      setCooldown((previous) => {
        if (previous <= 1) {
          if (intervalRef.current) clearInterval(intervalRef.current);
          intervalRef.current = null;
          return 0;
        }
        return previous - 1;
      });
    }, 1000);
  };

  const onClick = async () => {
    if (cooldown > 0 || status === "sending") return;
    setStatus("sending");
    setMessage(null);
    const result = await sendDiagnosticsBundle();
    setStatus(result.ok ? "sent" : "error");
    setMessage(result.message);
    startCooldown();
  };

  const disabled = status === "sending" || cooldown > 0;
  const label = status === "sending"
    ? "Sending…"
    : cooldown > 0
      ? `Send all logs to developer (${cooldown}s)`
      : "Send all logs to developer";

  return (
    <div className="mt-4 flex flex-wrap items-center gap-3 border-t border-edge-subtle pt-4">
      <CopyLogButton />
      <Button disabled={disabled} onClick={() => void onClick()} variant="secondary">
        {label}
      </Button>
      <p className="text-xs text-ink-muted">
        Sends recent logs and app info to the developer. Once a minute at most.
      </p>
      {message && (
        <p
          aria-live="polite"
          className={`w-full text-xs ${status === "error" ? "text-danger-text" : "text-integration-backend-text"}`}
        >
          {message}
        </p>
      )}
    </div>
  );
}

type AccessChoice = "host" | "network" | "internet";

export const REMOTE_ACCESS_OPEN_KEY = "stagepilot.backend.remote-access-open";
const remoteStateWord = { off: "Off", enabling: "Enabling…", connected: "Connected", reconnecting: "Reconnecting…", error: "Connection unavailable" } as const;


export function BackendSetupPanel({
  state,
  health,
  live,
  onClose,
  onDirtyChange,
  settings,
  error,
  onRetryLoad,
  message,
  pending,
  onSave,
  agentAccess,
}: {
  state: ApplicationState;
  health: HealthResponse | null;
  live: boolean;
  onClose: () => void;
  onDirtyChange?: (dirty: boolean) => void;
  settings: SettingsResponse | null;
  error: string | null;
  onRetryLoad?: () => void;
  message: string | null;
  pending: boolean;
  onSave: (settings: GeneralSettingsInput) => void;
  /** Draw Model context protocol access (the Copy prompt line and MCP Preferences): LAN and desktop only, for someone who may configure. */
  agentAccess?: boolean;
}) {
  const [timezone, setTimezone] = useState("America/Los_Angeles");
  const [logLevel, setLogLevel] = useState<GeneralSettingsInput["log_level"]>("INFO");
  const [serverPort, setServerPort] = useState("8765");
  const [dashboardPin, setDashboardPin] = useState("");
  const remote = useRemoteAccess();
  const [advancedOpen, setAdvancedOpen] = useState(false);

  // Each draft follows its own saved value.
  const savedSettings = settings?.settings ?? null;
  const syncedTimezone = savedSettings?.timezone ?? null;
  const syncedLogLevel = savedSettings?.log_level ?? null;
  const syncedPort = savedSettings ? String(savedSettings.server_port) : null;
  useEffect(() => { if (syncedTimezone !== null) setTimezone(syncedTimezone); }, [syncedTimezone]);
  useEffect(() => { if (syncedLogLevel !== null) setLogLevel(syncedLogLevel); }, [syncedLogLevel]);
  useEffect(() => { if (syncedPort !== null) setServerPort(syncedPort); }, [syncedPort]);

  const parsedSettings = useMemo<GeneralSettingsInput | null>(() => {
    const parsedPort = Number(serverPort);
    if (!timezone.trim()) return null;
    if (!Number.isInteger(parsedPort) || parsedPort < 1 || parsedPort > 65535) return null;
    return {
      timezone: timezone.trim(),
      log_level: logLevel,
      server_port: parsedPort,
      // Network access is saved the moment it is chosen (Connection Access below), never held for this button.
      lan_access: savedSettings?.lan_access ?? false,
      // The dashboard PIN is always required (owner, 2026-10-14); only its value can be replaced.
      web_dashboard_pin_enabled: true,
    };
  }, [logLevel, savedSettings, serverPort, timezone]);
  // Every field here is held until Save configuration. PUT /settings rewrites the whole settings
  // file, may reconfigure the MIDI port, and reports restart_required; the PIN endpoint signs out
  // every dashboard session (backend/src/stagepilot/api/dashboard_auth.py).
  const saved = settings?.settings ?? null;
  const heldTimezone = saved !== null && timezone !== saved.timezone;
  const heldPort = saved !== null && serverPort !== String(saved.server_port);
  const heldLogLevel = saved !== null && logLevel !== saved.log_level;
  const changeCount = [heldTimezone, heldPort, heldLogLevel].filter(Boolean).length;
  useEffect(() => { onDirtyChange?.(changeCount > 0); return () => onDirtyChange?.(false); }, [changeCount, onDirtyChange]);
  const [saveFailed, setSaveFailed] = useState(false);
  const attempt = useSaveAttempt("backend-configuration");
  const portValid = Number.isInteger(Number(serverPort)) && Number(serverPort) >= 1 && Number(serverPort) <= 65535;
  const errTimezone = attempt.attempted && !timezone.trim() ? "Enter a timezone." : undefined;
  const errPort = attempt.attempted && !portValid ? "Enter a port from 1 to 65535." : undefined;
  const pinProblem = newPinProblem(dashboardPin);
  // A problem or a waiting change inside Advanced must never hide behind the closed row.
  const advancedHeld = [heldTimezone, heldPort, heldLogLevel].filter(Boolean).length;
  useEffect(() => { if (errPort || errTimezone) setAdvancedOpen(true); }, [errPort, errTimezone]);
  const advancedSummary = advancedHeld > 0
    ? `${advancedHeld} ${advancedHeld === 1 ? "change" : "changes"} waiting`
    : `Port ${serverPort} · Logging ${logLevel.toLowerCase()}`;
  const timezoneChoices = useMemo(() => {
    const zones = typeof Intl.supportedValuesOf === "function" ? Intl.supportedValuesOf("timeZone") : [];
    // Browsers leave "UTC" out of this list, so add it: a studio on UTC must be able to pick it.
    const known = ["UTC", ...(zones.length > 0 ? zones : ["America/Los_Angeles"])].filter((zone, at, all) => all.indexOf(zone) === at);
    // The saved zone is always choosable, even if the browser's list does not carry it.
    return timezone && !known.includes(timezone) ? [timezone, ...known] : known;
  }, [timezone]);
  const [autoSavedAt, setAutoSavedAt] = useState<string | null>(null);
  const wasPending = useRef(false);
  useEffect(() => {
    if (wasPending.current && !pending) {
      setSaveFailed(Boolean(error));
      if (!error) {
        setDashboardPin("");
        setAutoSavedAt(timeWords(new Date()));
      }
    }
    wasPending.current = pending;
  }, [pending, error]);
  const saveState: SaveBarState = pending
    ? { kind: "saving" }
    : saveFailed && changeCount > 0
      ? { kind: "error", message: "Couldn't save" }
      : changeCount > 0
        ? { kind: "held", count: changeCount }
        : autoSavedAt
          ? { kind: "auto", at: autoSavedAt }
          : { kind: "clean" };
  const blockedReason = parsedSettings === null
    ? "Enter a timezone and a port from 1 to 65535 before saving."
    : null;
  const discard = () => {
    if (!saved) return;
    setTimezone(saved.timezone);
    setServerPort(String(saved.server_port));
    setLogLevel(saved.log_level);
    setSaveFailed(false);
    attempt.reset();
  };
  const save = () => {
    // A clean Save is a no-op once settings are loaded.
    if (pending) return;
    if (!parsedSettings) { attempt.refuse(); return; }
    if (saved !== null && changeCount === 0) return;
    setSaveFailed(false);
    setAutoSavedAt(null);
    onSave(parsedSettings);
  };
  // ---- Connection Access (owner, 2026-10-14): Host / Local network / Internet in one switch that saves the moment it is chosen.
  // Host = this computer only. Local network = other devices on the network. Internet = Remote Access on, and the local
  // network stays available too. The choice is read from what is really saved/running, so it can never show something untrue.
  const savedLan = saved?.lan_access ?? false;
  // The backend reports the address it is listening on right now, which only follows a saved change after it restarts (the
  // desktop app does that straight away). Until then the option just chosen stays shown, with a note, instead of snapping back.
  const [chosenLan, setChosenLan] = useState<boolean | null>(null);
  useEffect(() => { if (chosenLan !== null && chosenLan === savedLan) setChosenLan(null); }, [chosenLan, savedLan]);
  useEffect(() => { if (saveFailed) setChosenLan(null); }, [saveFailed]);
  const shownLan = chosenLan ?? savedLan;
  const needsRestart = chosenLan !== null && chosenLan !== savedLan;
  const access: AccessChoice = remote.enabled ? "internet" : shownLan ? "network" : "host";
  const accessPayload = (overrides: { lan_access?: boolean; web_dashboard_pin?: string } = {}): GeneralSettingsInput | null => saved === null ? null : ({
    // Only the access fields change here: anything else the page is holding (timezone, port...) stays held, not saved by accident.
    timezone: saved.timezone,
    log_level: saved.log_level,
    server_port: saved.server_port,
    lan_access: overrides.lan_access ?? savedLan,
    web_dashboard_pin_enabled: true,
    ...(overrides.web_dashboard_pin ? { web_dashboard_pin: overrides.web_dashboard_pin } : {}),
  });
  const saveLan = (lan: boolean) => {
    const payload = accessPayload({ lan_access: lan });
    if (payload && !pending && lan !== shownLan) { setSaveFailed(false); setChosenLan(lan); onSave(payload); }
  };
  // Internet needs the local network too, and leaving Internet may need a different network setting. Both wait for Remote
  // Access to finish switching (or for the disable confirmation), so a half-finished change is never saved.
  const afterRemote = useRef<{ when: "enabled" | "disabled"; lan: boolean } | null>(null);
  useEffect(() => {
    const pendingStep = afterRemote.current;
    if (!pendingStep || remote.checkboxBusy || remote.confirmDisable) return;
    if (pendingStep.when === "enabled") {
      if (remote.enabled) { afterRemote.current = null; saveLan(pendingStep.lan); }
      else if (remote.error) afterRemote.current = null; // turning Internet on failed: change nothing else
    } else if (!remote.enabled) {
      afterRemote.current = null;
      saveLan(pendingStep.lan);
    } else {
      afterRemote.current = null; // the disable confirmation was cancelled
    }
  });
  // Other devices are let in only behind a PIN somebody chose: with the factory PIN the choice asks for a new one and saves nothing
  // (the backend refuses it too). Network access that is already on stays on.
  const factoryPin = settings?.pin_is_default === true;
  const [askedForPin, setAskedForPin] = useState(false);
  const pinFirst = askedForPin && factoryPin && !savedLan;
  const chooseAccess = (next: AccessChoice) => {
    if (next === access || pending || remote.checkboxBusy) return;
    if (next !== "host" && factoryPin && !savedLan) { setAskedForPin(true); return; }
    setAskedForPin(false);
    if (next === "internet") { afterRemote.current = { when: "enabled", lan: true }; remote.requestEnable(); return; }
    if (access === "internet") { afterRemote.current = { when: "disabled", lan: next === "network" }; remote.requestDisable(); return; }
    saveLan(next === "network");
  };
  const showAccessPin = access !== "host" || pinFirst;
  const savePin = () => {
    const payload = accessPayload({ web_dashboard_pin: dashboardPin });
    if (payload && !pending && pinProblem === null) { setSaveFailed(false); onSave(payload); }
  };
  const accessOptions: ConnectionMethodOption<AccessChoice>[] = [
    { value: "host", label: "Host" },
    { value: "network", label: "Local network" },
    { value: "internet", label: "Internet" },
  ];

  const connectionStatus = live
    ? "connected"
    : state.application_status === "error" ? "error" : "disconnected";

  return (
    <PanelLayout
      aria-labelledby="backend-setup-heading"
      header={(
        <SetupPanelHeader
          closeLabel="Close StagePilot configuration"
          kicker="StagePilot configuration"
          headingId="backend-setup-heading"
          onClose={onClose}
          status={connectionStatus}
          title="StagePilot"
        />
      )}
      id="backend-configuration"
      tone="backend"
      // Status is the first thing read on this page, so its cards open it (the summary at the top); Advanced and Connection Access follow.
      summaryAt="top"
      summary={(
        <StatusSummary
          items={[
            { label: "Version", value: health ? health.version : "Loading" },
            { label: "State revision", value: state.revision, tabular: true },
            { label: "API endpoint", value: apiOrigin, mono: true },
            { label: "WebSocket", value: live ? "Connected" : "Not connected", tone: live ? "ok" : "danger", detail: websocketUrl },
          ]}
          label="Status"
          variant="cards"
        />
      )}
      optional={(
        <OptionalSection onOpenChange={setAdvancedOpen} open={advancedOpen} summary={advancedSummary} title="Advanced" tone="backend">
          {/* Four settings, laid out 1, 2 or 4 across by the width of the section, exactly like the status cards above (never 3). */}
          <SettingsSection busy={pending} columns="inset" note="Timezone, logging and port changes take effect after StagePilot restarts.">
            <Field error={errTimezone} heldChange={heldTimezone} label="Timezone">
              <Select onChange={(event) => setTimezone(event.target.value)} value={timezone}>
                {timezoneChoices.map((zone) => (
                  <option key={zone} value={zone}>{zone}</option>
                ))}
              </Select>
            </Field>
            <Field error={errPort} heldChange={heldPort} hint={heldPort ? "Takes effect after you restart StagePilot." : undefined} label="Server port">
              <Input inputMode="numeric" onChange={(event) => setServerPort(event.target.value)} value={serverPort} />
            </Field>
            <Field heldChange={heldLogLevel} label="Log level">
              <Select
                onChange={(event) => {
                  const value = event.target.value as GeneralSettingsInput["log_level"];
                  setLogLevel(value);
                }}
                value={logLevel}
              >
                {(["DEBUG", "INFO", "WARNING", "ERROR", "CRITICAL"] as const).map((level) => (
                  <option key={level} value={level}>{level}</option>
                ))}
              </Select>
            </Field>
          </SettingsSection>
        </OptionalSection>
      )}
      content={(
        <div data-connection-access>
          <ConnectionMethod
            disabled={pending || remote.checkboxBusy || saved === null}
            label="Connection Access"
            onChange={chooseAccess}
            options={accessOptions}
            value={access}
          />
          <SectionNotice className="mt-2 max-w-3xl" data-access-hint quiet size="xs" tone="info" variant="line">
            {access === "host"
              ? "Only this computer can open StagePilot."
              : `Other devices on this network can open http://<this-computer's-IP>:${serverPort}.`}
            {access === "internet" ? " Anyone you add below can also sign in from anywhere." : ""}
          </SectionNotice>
          {remote.checkboxBusy && <p className="mt-2 inline-flex items-center gap-2 text-xs text-ink-muted"><ButtonSpinner />Applying…</p>}
          {needsRestart && !pending && !saveFailed && (
            <SectionNotice className="mt-2" data-access-restart role="status" size="xs" tone="warning" variant="line">
              Saved. Restart StagePilot to {chosenLan ? "let other devices connect" : "make it available to this computer only"}.
            </SectionNotice>
          )}
          {showAccessPin && (
            <div className="mt-3" data-access-pin>
              {/* The label sits above; the small input and its Save PIN button share one row directly below it. */}
              <Field error={dashboardPin !== "" && pinProblem !== null ? pinProblem : undefined} label="Access PIN">
                <div className="flex flex-wrap items-center gap-2">
                  <Input
                    autoComplete="new-password"
                    className="!w-28 font-mono"
                    disabled={pending}
                    inputMode="numeric"
                    maxLength={64}
                    minLength={MIN_NEW_PIN}
                    onChange={(event) => setDashboardPin(event.target.value)}
                    onKeyDown={(event) => { if (event.key === "Enter") { event.preventDefault(); savePin(); } }}
                    type="password"
                    value={dashboardPin}
                  />
                  <Button disabled={pending || pinProblem !== null} onClick={savePin} type="button" variant="secondary">Save PIN</Button>
                </div>
              </Field>
              {pinFirst ? (
                <SectionNotice className="mt-2 max-w-3xl" data-access-pin-first role="alert" size="xs" tone="warning" variant="line">
                  Choose a new PIN first: the factory PIN is still in use. Then choose who can connect.
                </SectionNotice>
              ) : factoryPin && savedLan && (
                <SectionNotice className="mt-2 max-w-3xl" data-access-pin-factory size="xs" tone="warning" variant="line">
                  The factory PIN is still in use, and other devices can connect. Choose a new PIN.
                </SectionNotice>
              )}
              <SectionNotice className="mt-2 max-w-3xl" quiet size="xs" tone="info" variant="line">The initial PIN is 1234. Replacing it signs out every open dashboard.</SectionNotice>
            </div>
          )}
          {access === "internet" && remote.panelOpen && (
            <div className="mt-4" data-access-people>
              {/* A pending "turn Remote Access off?" question must never hide inside a folded section, so it opens the section for as
                  long as it is asked, without changing the saved choice. */}
              <OptionalSection
                forceOpen={remote.confirmDisable}
                persistKey={REMOTE_ACCESS_OPEN_KEY}
                defaultOpen
                summary={remote.bootstrap ? "Create the first Operator" : remote.status ? remoteStateWord[remote.status.state] : undefined}
                title="Remote access"
                variant="activity"
              >
                <RemoteAccessPanel control={remote} />
              </OptionalSection>
            </div>
          )}
          {access !== "internet" && remote.panelOpen && <div className="mt-4"><RemoteAccessPanel control={remote} /></div>}
          {/* The prompt line follows Remote Access live (the page polls it): the note is there only while it is off. Never drawn for a phone. */}
          {agentAccess && remote.local && remote.canManage && <div className="mt-4"><ConnectAiEntry remote={{ on: remote.enabled, url: remote.status?.url ?? null, temporary: remote.status?.temporary_url, known: remote.status !== null || remote.error !== null }} /></div>}
        </div>
      )}
      notices={(
        <>
          {blockedReason && <SectionNotice id="backend-save-blocked" tone="info" variant="line">{blockedReason}</SectionNotice>}
          <PanelAlert error={error} message={message} messageTone="info" onRetry={!settings ? onRetryLoad : undefined} />
        </>
      )}
      saveBar={<SaveBar onDiscard={discard} onRetry={save} onSave={save} state={saveState} />}
      below={(
        <>
          <SendAllLogsButton />
          <ImportDirectSettings />
        </>
      )}
    />
  );
}
