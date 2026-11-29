import { StartupPacer, type StartupExpectation } from "./startupPacer";
import { deriveStartupPhase, startupPresentation, type StartupPhase, type StartupTone } from "./startupProgress";
import { slowStartupThresholdMs } from "./startupPacer";
import { timelineInput, type StartupTimeline } from "./startupTimelines";

/** One drawn frame of a simulated startup. */
export interface SimulatedFrame {
  at: number;
  value: number;
  phase: StartupPhase;
  tone: StartupTone;
}

export interface SimulationResult {
  frames: SimulatedFrame[];
  monotonic: boolean;
  /** The first moment the bar showed 100 (null: it never did). */
  hundredAtMs: number | null;
  /** Largest move of one frame, in percent, and the same divided by (frame time / 16.67 ms): the part the 2.5 % limit is about. */
  maxStep: number;
  maxStepPer60HzFrame: number;
  /** Longest stretch in which the bar moved less than `PLATEAU_EPSILON` while it was below 100, in ms (not counting the end). */
  longestPlateauMs: number;
  /** From the last real event to 100 (null when there was none, or 100 was not reached). */
  toHundredAfterLastEventMs: number | null;
  finalTone: StartupTone;
  finalValue: number;
  /** The highest value shown before the state loaded. */
  highestBeforeLoaded: number;
}

/** Less than this much movement over `PLATEAU_WINDOW_MS` is a plateau: about half a pixel on the 576 px bar. */
export const PLATEAU_EPSILON = 0.1;

/**
 * Runs the pacer through `timeline` with a fake clock (one step per frame, no timers), the way the hook does.
 * `stopAtMs` bounds a timeline that never finishes.
 */
export const simulateStartup = (
  timeline: StartupTimeline,
  expectation: StartupExpectation,
  stopAtMs = 30_000,
): SimulationResult => {
  const pacer = new StartupPacer(expectation);
  const slowAfterMs = slowStartupThresholdMs(expectation);
  const frames: SimulatedFrame[] = [];
  let finalTone: StartupTone = "normal";
  for (let at = 0; at <= stopAtMs; at += timeline.frameMs) {
    const input = timelineInput(timeline, at);
    let phase = deriveStartupPhase(input, at);
    const value = pacer.update(at, phase);
    if (phase === "preparing-dashboard" && value >= 100) phase = "complete";
    const presentation = startupPresentation({ phase, totalElapsedMs: at, retrying: false, slowAfterMs });
    finalTone = presentation.tone;
    frames.push({ at, value, phase, tone: presentation.tone });
    if (phase === "complete") break;
  }
  return analyse(timeline, frames, finalTone);
};

const analyse = (timeline: StartupTimeline, frames: SimulatedFrame[], finalTone: StartupTone): SimulationResult => {
  let monotonic = true;
  let maxStep = 0;
  let maxStepPer60HzFrame = 0;
  for (let index = 1; index < frames.length; index += 1) {
    const frame = frames[index];
    const previous = frames[index - 1];
    if (!frame || !previous) continue;
    const step = frame.value - previous.value;
    if (step < 0) monotonic = false;
    maxStep = Math.max(maxStep, step);
    maxStepPer60HzFrame = Math.max(maxStepPer60HzFrame, step / ((frame.at - previous.at) / (1000 / 60)));
  }
  const hundred = frames.find((frame) => frame.value >= 100);
  const loadedAt = timeline.loadedAtMs;
  // The longest time with no visible movement: from each frame, how far ahead the value is still within epsilon.
  let longestPlateauMs = 0;
  let from = 0;
  for (let index = 0; index < frames.length; index += 1) {
    const frame = frames[index];
    if (!frame) continue;
    while (frames[from] && frame.value - (frames[from]?.value ?? 0) >= PLATEAU_EPSILON) from += 1;
    if (frame.value < 100) longestPlateauMs = Math.max(longestPlateauMs, frame.at - (frames[from]?.at ?? frame.at));
  }
  return {
    frames,
    monotonic,
    hundredAtMs: hundred?.at ?? null,
    maxStep,
    maxStepPer60HzFrame,
    longestPlateauMs,
    toHundredAfterLastEventMs: hundred && loadedAt !== null ? hundred.at - loadedAt : null,
    finalTone,
    finalValue: frames[frames.length - 1]?.value ?? 0,
    highestBeforeLoaded: Math.max(0, ...frames.filter((frame) => loadedAt === null || frame.at < loadedAt).map((frame) => frame.value)),
  };
};
