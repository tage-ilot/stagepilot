import { useEffect, useRef, useState } from "react";

import { addStartup, appVersion, expectedStartup, readStartupHistory, recordFromObserved, saveStartupHistory, startupKind } from "./startupHistory";
import { slowStartupThresholdMs, StartupPacer, STARTUP_PROGRESS_MINIMUM, type StartupExpectation } from "./startupPacer";
import {
  deriveStartupPhase,
  startupPresentation,
  type StartupProgressInput,
  type StartupProgressView,
} from "./startupProgress";

const REDUCED_MOTION_UPDATE_INTERVAL_MS = 200;
const MINIMUM_RENDERED_CHANGE = 0.02;

export interface StartupProgressOptions {
  reducedMotion?: boolean;
  /**
   * A fixed expectation instead of this device's history: the gallery replays timelines with it, and nothing is read from or
   * written to localStorage.
   */
  calibration?: StartupExpectation;
}

const initialView = (): StartupProgressView => ({
  value: STARTUP_PROGRESS_MINIMUM,
  phase: "initializing",
  tone: "normal",
  headline: "Preparing StagePilot",
  valueText: "Initializing the application shell.",
  moving: true,
  complete: false,
});

const usePrefersReducedMotion = (): boolean => {
  const [reduced, setReduced] = useState(
    () =>
      typeof window !== "undefined" &&
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches,
  );
  useEffect(() => {
    if (typeof window.matchMedia !== "function") return undefined;
    const media = window.matchMedia("(prefers-reduced-motion: reduce)");
    const update = () => setReduced(media.matches);
    media.addEventListener("change", update);
    return () => media.removeEventListener("change", update);
  }, []);
  return reduced;
};

/** What this startup is paced to: this device's last startups of its kind (or the fixed expectation of the gallery). */
const createSession = (calibration: StartupExpectation | undefined) => {
  if (calibration) {
    return {
      pacer: new StartupPacer(calibration),
      slowAfterMs: slowStartupThresholdMs(calibration),
      remember: null as (() => void) | null,
    };
  }
  const history = readStartupHistory();
  const version = appVersion();
  const kind = startupKind(history, version);
  const expectation = expectedStartup(history, kind);
  const pacer = new StartupPacer(expectation);
  return {
    pacer,
    slowAfterMs: slowStartupThresholdMs(expectation),
    // Called once, when the bar reaches 100: this real startup becomes part of what the next one is paced to.
    remember: () => {
      const record = recordFromObserved(pacer.observedStartup);
      if (record) saveStartupHistory(addStartup(readStartupHistory(), kind, record, version));
    },
  };
};

export const useStartupProgress = (
  input: StartupProgressInput,
  options: StartupProgressOptions = {},
): StartupProgressView => {
  const prefersReducedMotion = usePrefersReducedMotion();
  const reducedMotion = options.reducedMotion ?? prefersReducedMotion;
  const [view, setView] = useState<StartupProgressView>(initialView);
  const [session] = useState(() => createSession(options.calibration));
  const viewRef = useRef(view);
  const inputRef = useRef(input);
  const lastPublishedAtRef = useRef(0);
  const rememberedRef = useRef(false);
  inputRef.current = input;
  viewRef.current = view;

  useEffect(() => {
    let active = true;
    let frame = 0;
    let timer = 0;

    const tick = (now: number) => {
      if (!active) return;
      const { pacer, slowAfterMs } = session;
      const totalElapsedMs = Math.max(0, now - (pacer.startedAtMs ?? now));
      let phase = deriveStartupPhase(inputRef.current, totalElapsedMs);
      const value = pacer.update(now, phase);
      if (phase === "preparing-dashboard" && value >= 100) {
        phase = "complete";
        if (!rememberedRef.current) {
          rememberedRef.current = true;
          session.remember?.();
        }
      }

      const presentation = startupPresentation({
        phase,
        totalElapsedMs,
        retrying: inputRef.current.retrying,
        slowAfterMs,
      });
      const currentView = viewRef.current;
      // The bar is drawn on every animation frame (the pacer limits how far it moves in one); reduced motion steps every 200 ms.
      const shouldPublish =
        (!reducedMotion || now - lastPublishedAtRef.current >= REDUCED_MOTION_UPDATE_INTERVAL_MS) &&
        (Math.abs(value - currentView.value) >= MINIMUM_RENDERED_CHANGE ||
          phase !== currentView.phase ||
          presentation.tone !== currentView.tone ||
          presentation.headline !== currentView.headline);
      if (shouldPublish || phase !== currentView.phase) {
        lastPublishedAtRef.current = now;
        const nextView = {
          value,
          phase,
          ...presentation,
          complete: phase === "complete",
        };
        viewRef.current = nextView;
        setView(nextView);
      }

      if (phase === "failed" || phase === "complete") return;
      if (reducedMotion) {
        timer = window.setTimeout(
          () => tick(performance.now()),
          REDUCED_MOTION_UPDATE_INTERVAL_MS,
        );
      } else {
        frame = window.requestAnimationFrame(tick);
      }
    };

    if (reducedMotion) {
      timer = window.setTimeout(() => tick(performance.now()), 0);
    } else {
      frame = window.requestAnimationFrame(tick);
    }
    return () => {
      active = false;
      window.cancelAnimationFrame(frame);
      window.clearTimeout(timer);
    };
  }, [
    input.applicationStateLoaded,
    input.connectionEstablished,
    input.retrying,
    input.startupAttempt,
    input.supervisorState,
    reducedMotion,
    session,
  ]);

  return view;
};
