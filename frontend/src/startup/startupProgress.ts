import type { BackendSupervisorStatus } from "../desktop";

const DEFAULT_SLOW_AFTER_MS = 8_000;

export type StartupPhase =
  | "initializing"
  | "starting-backend"
  | "backend-ready"
  | "loading-state"
  | "preparing-dashboard"
  | "complete"
  | "failed";

export type StartupTone = "normal" | "delayed" | "failed" | "complete";

export type StartupProgressInput = {
  supervisorState: BackendSupervisorStatus["state"] | null;
  applicationStateLoaded: boolean;
  connectionEstablished: boolean;
  retrying: boolean;
  startupAttempt: number;
};

export type StartupProgressView = {
  value: number;
  phase: StartupPhase;
  tone: StartupTone;
  headline: string;
  valueText: string;
  moving: boolean;
  complete: boolean;
};

export { STARTUP_PROGRESS_MINIMUM } from "./startupPacer";

export const deriveStartupPhase = (
  input: StartupProgressInput,
  totalElapsedMs: number,
): StartupPhase => {
  if (
    !input.retrying &&
    (input.supervisorState === "failed" || input.supervisorState === "stopped")
  ) {
    return "failed";
  }
  if (input.applicationStateLoaded) return "preparing-dashboard";
  if (input.connectionEstablished) return "loading-state";
  if (input.supervisorState === "ready" || input.supervisorState === "external") {
    return "backend-ready";
  }
  if (input.retrying || input.supervisorState === "starting") return "starting-backend";
  return totalElapsedMs < 400 ? "initializing" : "starting-backend";
};

export const startupPresentation = ({
  phase,
  totalElapsedMs,
  retrying,
  slowAfterMs = DEFAULT_SLOW_AFTER_MS,
}: {
  phase: StartupPhase;
  totalElapsedMs: number;
  retrying: boolean;
  /** From what this device expects (`slowStartupThresholdMs`): twice the expected time, at least 8 s. */
  slowAfterMs?: number;
}): Pick<StartupProgressView, "tone" | "headline" | "valueText" | "moving"> => {
  switch (phase) {
    case "failed":
      return {
        tone: "failed",
        headline: "StagePilot could not start",
        valueText: "Startup stopped because the engine reported an error.",
        moving: false,
      };
    case "complete":
      return {
        tone: "complete",
        headline: "StagePilot is ready",
        valueText: "Startup complete.",
        moving: false,
      };
    case "preparing-dashboard":
      return {
        tone: "normal",
        headline: "Preparing the dashboard",
        valueText: "Dashboard data is ready. Finishing startup.",
        moving: true,
      };
    case "loading-state":
      return {
        tone: "normal",
        headline: "Loading dashboard data",
        valueText: "The engine is connected. Loading application state.",
        moving: true,
      };
    case "backend-ready":
      return {
        tone: "normal",
        headline: "Checking the engine",
        valueText: "The engine is ready. Establishing the dashboard connection.",
        moving: true,
      };
    case "starting-backend": {
      const delayed = totalElapsedMs >= slowAfterMs;
      return {
        tone: delayed ? "delayed" : "normal",
        headline: retrying
          ? "Retrying the engine"
          : delayed
            ? "The engine is taking a little longer than usual"
            : "Starting the engine",
        valueText: retrying
          ? "Retrying the engine's startup."
          : delayed
            ? "The engine is still starting."
            : "The engine is starting.",
        moving: true,
      };
    }
    case "initializing":
      return {
        tone: "normal",
        headline: "Preparing StagePilot",
        valueText: "Initializing the application shell.",
        moving: true,
      };
  }
};
