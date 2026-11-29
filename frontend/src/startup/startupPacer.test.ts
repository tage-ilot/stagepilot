import { describe, expect, it } from "vitest";

import { DEFAULT_EXPECTATIONS } from "./startupHistory";
import { slowStartupThresholdMs, STARTUP_MAX_STEP_PER_FRAME, StartupPacer } from "./startupPacer";
import { PLATEAU_EPSILON, simulateStartup } from "./startupSimulation";
import { STARTUP_TIMELINES, timelineById, type StartupTimeline } from "./startupTimelines";

const normal = DEFAULT_EXPECTATIONS.normal;
const afterUpdate = DEFAULT_EXPECTATIONS["after-update"];
const STEP_LIMIT = STARTUP_MAX_STEP_PER_FRAME + 1e-6;
/** The longest the bar may stand still (less than PLATEAU_EPSILON of movement) while the app is still progressing. */
const PLATEAU_LIMIT_MS = 400;

describe("the pacing model on simulated startups (fake clock, one step per frame)", () => {
  it.each(
    (["normal", "after-update"] as const).flatMap((kind) =>
      STARTUP_TIMELINES.filter((timeline) => timeline.loadedAtMs !== null).map((timeline) => [kind, timeline.id] as const),
    ),
  )("%s device, %s: smooth, monotonic, ends at 100 only after the state is loaded", (kind, id) => {
    const timeline = timelineById(id);
    const result = simulateStartup(timeline, DEFAULT_EXPECTATIONS[kind]);
    const loadedAt = timeline.loadedAtMs ?? 0;

    expect(result.monotonic).toBe(true);
    expect(result.maxStepPer60HzFrame).toBeLessThanOrEqual(STEP_LIMIT);
    expect(result.longestPlateauMs).toBeLessThanOrEqual(PLATEAU_LIMIT_MS);
    // 100 is shown only after the real state loaded, and everything before it stays under the last ceiling.
    expect(result.hundredAtMs).not.toBeNull();
    expect(result.hundredAtMs ?? 0).toBeGreaterThan(loadedAt);
    expect(result.highestBeforeLoaded).toBeLessThan(100);
    expect(result.finalTone).toBe("complete");
    expect(result.frames.at(-1)?.phase).toBe("complete");
  });

  it.each([
    ["ready-0.3", "normal"],
    ["ready-0.9", "normal"],
    ["ready-2", "normal"],
    ["ready-6.5", "after-update"],
    ["ready-16", "normal"],
    ["ready-16", "after-update"],
    ["slow-phone", "normal"],
    ["slow-phone", "after-update"],
    ["ready-0.3", "after-update"],
  ] as const)("%s on a %s device reaches 100 within 700 ms of the last real event", (id, kind) => {
    const result = simulateStartup(timelineById(id), DEFAULT_EXPECTATIONS[kind]);
    expect(result.toHundredAfterLastEventMs).not.toBeNull();
    expect(result.toHundredAfterLastEventMs ?? 0).toBeLessThanOrEqual(700);
  });

  it("is on screen for about 900 ms even when everything is ready almost at once", () => {
    const result = simulateStartup(timelineById("ready-0.3"), normal);
    expect(result.hundredAtMs ?? 0).toBeGreaterThanOrEqual(850);
    const instant: StartupTimeline = { ...timelineById("ready-0.3"), readyAtMs: 0, connectedAtMs: 0, loadedAtMs: 0 };
    const atOnce = simulateStartup(instant, normal);
    expect(atOnce.monotonic).toBe(true);
    expect(atOnce.maxStepPer60HzFrame).toBeLessThanOrEqual(STEP_LIMIT);
    expect(atOnce.hundredAtMs ?? 0).toBeGreaterThanOrEqual(600);
  });

  it("speeds up smoothly when an event is early and slows to a crawl when it is late", () => {
    // After-update defaults expect 6.5 s, but the engine is ready at 0.3 s: the bar runs up, never faster than the limit.
    const early = simulateStartup(timelineById("ready-0.3"), afterUpdate);
    expect(early.maxStepPer60HzFrame).toBeLessThanOrEqual(STEP_LIMIT);
    expect(early.maxStepPer60HzFrame).toBeGreaterThan(1.5); // it does hurry
    // A device that expects 1.2 s but waits 16 s: slower and slower, always below the ceiling, never back.
    const late = simulateStartup(timelineById("ready-16"), normal);
    const at = (ms: number) => late.frames.find((frame) => frame.at >= ms)?.value ?? 0;
    expect(at(8_000) - at(4_000)).toBeGreaterThan(at(16_000) - at(12_000) - 0.001);
    expect(at(15_900)).toBeLessThanOrEqual(80);
    expect(late.monotonic).toBe(true);
  });

  it("a stall never reaches 100, keeps moving for a long time, then stops at the phase ceiling and turns slow", () => {
    const result = simulateStartup(timelineById("stall"), normal, 90_000);
    expect(result.monotonic).toBe(true);
    expect(result.hundredAtMs).toBeNull();
    expect(result.finalValue).toBeLessThanOrEqual(80);
    expect(result.finalValue).toBeGreaterThan(79);
    expect(result.finalTone).toBe("delayed");
    expect(result.maxStepPer60HzFrame).toBeLessThanOrEqual(STEP_LIMIT);
    // While it is still early in the wait the bar is moving (no plateau longer than the limit in the first 16 s).
    const early = simulateStartup(timelineById("stall"), normal, 16_000);
    expect(early.longestPlateauMs).toBeLessThanOrEqual(PLATEAU_LIMIT_MS);
    // The tone turns red at twice the expected time, never before 8 s; an after-update device waits for 13 s.
    const toneAt = (expectation: typeof normal, ms: number) =>
      simulateStartup(timelineById("stall"), expectation, ms).finalTone;
    expect(toneAt(normal, 7_900)).toBe("normal");
    expect(toneAt(normal, 8_100)).toBe("delayed");
    expect(toneAt(afterUpdate, 12_900)).toBe("normal");
    expect(toneAt(afterUpdate, 13_100)).toBe("delayed");
    expect(slowStartupThresholdMs({ backendReadyMs: 200, connectedMs: 300, stateLoadedMs: 500 })).toBe(8_000);
    expect(slowStartupThresholdMs(afterUpdate)).toBe(13_000);
  });

  it("a failure freezes the bar where it was, red, and never reaches 100", () => {
    const result = simulateStartup(timelineById("fail"), normal, 10_000);
    const failedFrames = result.frames.filter((frame) => frame.phase === "failed");
    expect(failedFrames.length).toBeGreaterThan(10);
    expect(new Set(failedFrames.map((frame) => frame.value)).size).toBe(1);
    expect(failedFrames.every((frame) => frame.tone === "failed")).toBe(true);
    expect(result.finalTone).toBe("failed");
    expect(result.monotonic).toBe(true);
    expect(result.hundredAtMs).toBeNull();
  });

  it("a slow phone (20 frames a second) takes bigger steps per frame but never more than the limit per 60 Hz frame", () => {
    const result = simulateStartup(timelineById("slow-phone"), normal);
    expect(result.maxStep).toBeGreaterThan(result.maxStepPer60HzFrame); // frames are 3x longer
    expect(result.maxStepPer60HzFrame).toBeLessThanOrEqual(STEP_LIMIT);
    expect(result.longestPlateauMs).toBeLessThanOrEqual(PLATEAU_LIMIT_MS);
    expect(PLATEAU_EPSILON).toBeLessThan(0.5);
  });
});

describe("the pacer by itself", () => {
  it("never goes down, not even when the phase goes back, and resumes from a freeze", () => {
    const pacer = new StartupPacer(normal);
    let value = 0;
    const sequence = ["starting-backend", "backend-ready", "starting-backend", "loading-state", "backend-ready"] as const;
    sequence.forEach((phase, index) => {
      for (let frame = 0; frame < 30; frame += 1) {
        const next = pacer.update((index * 30 + frame) * 16.67, phase);
        expect(next).toBeGreaterThanOrEqual(value);
        value = next;
      }
    });
    const frozen = pacer.update(3_000, "failed");
    expect(pacer.update(8_000, "failed")).toBe(frozen);
    expect(pacer.update(8_017, "starting-backend")).toBeGreaterThanOrEqual(frozen);
  });

  it("is bounded and finite for invalid or huge frame times", () => {
    const pacer = new StartupPacer(normal);
    pacer.update(0, "starting-backend");
    for (const at of [Number.NaN, -5, 1e12, Number.POSITIVE_INFINITY]) {
      const value = pacer.update(at, "starting-backend");
      expect(Number.isFinite(value)).toBe(true);
      expect(value).toBeGreaterThanOrEqual(1);
      expect(value).toBeLessThan(100);
    }
  });

  it("reports when each real event was first seen, for the history", () => {
    const pacer = new StartupPacer(normal);
    pacer.update(1_000, "starting-backend");
    pacer.update(1_400, "backend-ready");
    pacer.update(1_450, "backend-ready");
    pacer.update(1_700, "loading-state");
    pacer.update(1_900, "preparing-dashboard");
    expect(pacer.observedStartup).toEqual({ backendReadyMs: 400, connectedMs: 700, stateLoadedMs: 900 });
  });
});
