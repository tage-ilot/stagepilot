import type { StartupProgressInput } from "./startupProgress";

/**
 * Startup timelines: what the app sees, and when, on a normal start, a slow one, a stalled one and a failed one.
 * Used by the tests (a fake clock drives the pacer through them) and by the gallery (they are replayed on the real bar).
 *
 * Times are milliseconds from the first React frame. The dashboard connects shortly after the engine is ready and loads its first
 * state a little later (about the same local round trips the iMac showed on 2026-11-28).
 */
export interface StartupTimeline {
  id: string;
  label: string;
  /** The engine reports ready (null: it never does). */
  readyAtMs: number | null;
  /** The dashboard has a connection. */
  connectedAtMs: number | null;
  /** The first application state has loaded: the only thing that lets the bar reach 100. */
  loadedAtMs: number | null;
  /** The engine reports a failure (null: it does not). */
  failAtMs: number | null;
  /** Length of one animation frame on the device this timeline stands for. */
  frameMs: number;
}

const after = (readyAtMs: number, connectedDelay = 120, loadedDelay = 280): Pick<StartupTimeline, "readyAtMs" | "connectedAtMs" | "loadedAtMs"> => ({
  readyAtMs,
  connectedAtMs: readyAtMs + connectedDelay,
  loadedAtMs: readyAtMs + loadedDelay,
});

const FRAME_60 = 1000 / 60;

export const STARTUP_TIMELINES: readonly StartupTimeline[] = [
  { id: "ready-0.3", label: "Engine ready after 0.3 s", ...after(300), failAtMs: null, frameMs: FRAME_60 },
  { id: "ready-0.9", label: "Engine ready after 0.9 s (a normal reopen)", ...after(900), failAtMs: null, frameMs: FRAME_60 },
  { id: "ready-2", label: "Engine ready after 2 s", ...after(2_000), failAtMs: null, frameMs: FRAME_60 },
  { id: "ready-6.5", label: "Engine ready after 6.5 s (first start after an update)", ...after(6_500), failAtMs: null, frameMs: FRAME_60 },
  { id: "ready-16", label: "Engine ready after 16 s (the old Python engine, a very slow start)", ...after(16_000), failAtMs: null, frameMs: FRAME_60 },
  { id: "stall", label: "Engine never ready (a stall)", readyAtMs: null, connectedAtMs: null, loadedAtMs: null, failAtMs: null, frameMs: FRAME_60 },
  { id: "fail", label: "Engine fails after 3 s", readyAtMs: null, connectedAtMs: null, loadedAtMs: null, failAtMs: 3_000, frameMs: FRAME_60 },
  { id: "slow-phone", label: "A slow phone: 20 frames a second, engine ready after 3 s, state after 4.5 s", readyAtMs: 3_000, connectedAtMs: 3_600, loadedAtMs: 4_500, failAtMs: null, frameMs: 50 },
];

/** The picker of the gallery: the six speeds Hunter asked for. */
export const GALLERY_TIMELINE_IDS = ["ready-0.9", "ready-2", "ready-6.5", "ready-16", "stall", "fail"] as const;

export const timelineById = (id: string): StartupTimeline => {
  const found = STARTUP_TIMELINES.find((timeline) => timeline.id === id);
  if (!found) throw new Error(`No startup timeline "${id}"`);
  return found;
};

/** The last real event of a timeline (the moment the 700 ms to 100 is counted from); null for one that never loads. */
export const lastEventAtMs = (timeline: StartupTimeline): number | null => timeline.loadedAtMs;

/** What the hook is told at `elapsedMs` of this timeline. */
export const timelineInput = (timeline: StartupTimeline, elapsedMs: number): StartupProgressInput => {
  const failed = timeline.failAtMs !== null && elapsedMs >= timeline.failAtMs;
  const ready = timeline.readyAtMs !== null && elapsedMs >= timeline.readyAtMs;
  return {
    supervisorState: failed ? "failed" : ready ? "ready" : elapsedMs < 80 ? null : "starting",
    connectionEstablished: timeline.connectedAtMs !== null && elapsedMs >= timeline.connectedAtMs,
    applicationStateLoaded: timeline.loadedAtMs !== null && elapsedMs >= timeline.loadedAtMs,
    retrying: false,
    startupAttempt: 0,
  };
};
