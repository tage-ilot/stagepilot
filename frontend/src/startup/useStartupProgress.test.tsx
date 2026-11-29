import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { readStartupHistory, saveStartupHistory, STARTUP_HISTORY_KEY } from "./startupHistory";
import type { StartupProgressInput } from "./startupProgress";
import { useStartupProgress } from "./useStartupProgress";

const input = (overrides: Partial<StartupProgressInput> = {}): StartupProgressInput => ({
  supervisorState: "starting",
  applicationStateLoaded: false,
  connectionEstablished: false,
  retrying: false,
  startupAttempt: 0,
  ...overrides,
});

describe("useStartupProgress", () => {
  /** A device that has started before, on this version: the next start is a normal reopen (about 1.2 s expected). */
  const reopenedDevice = () =>
    saveStartupHistory({ version: "unknown", normal: [[500, 850, 1200]], "after-update": [] });

  beforeEach(() => {
    window.localStorage.clear();
    vi.useFakeTimers();
    vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) =>
      window.setTimeout(() => callback(performance.now()), 16),
    );
    vi.stubGlobal("cancelAnimationFrame", (id: number) => window.clearTimeout(id));
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it("regresses the former 58% stall during a 15-second healthy startup", () => {
    const { result } = renderHook(() => useStartupProgress(input()));
    const checkpoints: number[] = [];

    for (const elapsed of [2_000, 3_000, 5_000, 5_000]) {
      act(() => vi.advanceTimersByTime(elapsed));
      checkpoints.push(result.current.value);
    }

    expect(checkpoints[1] ?? 0).toBeGreaterThan(checkpoints[0] ?? 0);
    expect(checkpoints[2] ?? 0).toBeGreaterThan(checkpoints[1] ?? 0);
    expect(checkpoints[3] ?? 0).toBeGreaterThan(checkpoints[2] ?? 0);
    expect(checkpoints[3] ?? 100).toBeLessThanOrEqual(80);
  });

  it("freezes on failure and resumes from the frozen value on retry", () => {
    const { result, rerender } = renderHook(
      ({ current }) => useStartupProgress(current),
      { initialProps: { current: input() } },
    );
    act(() => vi.advanceTimersByTime(5_000));
    const beforeFailure = result.current.value;

    rerender({ current: input({ supervisorState: "failed" }) });
    act(() => vi.advanceTimersByTime(5_000));
    expect(result.current.value).toBeCloseTo(beforeFailure, 4);
    expect(result.current.tone).toBe("failed");

    rerender({
      current: input({ supervisorState: "starting", retrying: true, startupAttempt: 1 }),
    });
    act(() => vi.advanceTimersByTime(2_000));
    expect(result.current.value).toBeGreaterThan(beforeFailure);
    expect(result.current.headline).toBe("Retrying the engine");
  });

  it("completes smoothly once real application state exists", () => {
    reopenedDevice();
    const { result, rerender } = renderHook(
      ({ current }) => useStartupProgress(current),
      { initialProps: { current: input() } },
    );
    act(() => vi.advanceTimersByTime(1_000));
    rerender({
      current: input({
        supervisorState: "ready",
        connectionEstablished: true,
        applicationStateLoaded: true,
      }),
    });

    act(() => vi.advanceTimersByTime(250));
    expect(result.current.value).toBeGreaterThan(1);
    expect(result.current.value).toBeLessThan(100);
    expect(result.current.complete).toBe(false);
    act(() => vi.advanceTimersByTime(800));
    expect(result.current.value).toBe(100);
    expect(result.current.complete).toBe(true);
  });

  it("draws every frame, never more than 2.5 % per 60 Hz frame, and never 100 before the state is loaded", () => {
    reopenedDevice();
    const { result, rerender } = renderHook(({ current }) => useStartupProgress(current), {
      initialProps: { current: input() },
    });
    const values: number[] = [];
    const record = () => values.push(result.current.value);
    for (let frame = 0; frame < 90; frame += 1) {
      act(() => vi.advanceTimersByTime(16));
      record();
    }
    expect(Math.max(...values)).toBeLessThan(100);
    rerender({
      current: input({ supervisorState: "ready", connectionEstablished: true, applicationStateLoaded: true }),
    });
    for (let frame = 0; frame < 80; frame += 1) {
      act(() => vi.advanceTimersByTime(16));
      record();
    }
    for (let index = 1; index < values.length; index += 1) {
      const step = (values[index] ?? 0) - (values[index - 1] ?? 0);
      expect(step).toBeGreaterThanOrEqual(0);
      expect(step).toBeLessThanOrEqual(2.6);
    }
    expect(values.at(-1)).toBe(100);
  });

  it("learns from a finished startup: the next one of this kind is paced to it, and the first one counts as after-update", () => {
    expect(readStartupHistory().version).toBeNull();
    const { rerender } = renderHook(({ current }) => useStartupProgress(current), {
      initialProps: { current: input() },
    });
    act(() => vi.advanceTimersByTime(2_000));
    rerender({
      current: input({ supervisorState: "ready", connectionEstablished: true, applicationStateLoaded: true }),
    });
    act(() => vi.advanceTimersByTime(2_000));
    const history = readStartupHistory();
    expect(history["after-update"]).toHaveLength(1);
    expect(history.normal).toHaveLength(0);
    expect(history.version).toBe("unknown");
    const stateLoaded = history["after-update"][0]?.[2] ?? 0;
    expect(stateLoaded).toBeGreaterThan(1_900);
    expect(stateLoaded).toBeLessThan(2_200);
  });

  it("does not learn from a failed or unfinished startup, and a gallery calibration never touches storage", () => {
    const failed = renderHook(() => useStartupProgress(input({ supervisorState: "failed" })));
    act(() => vi.advanceTimersByTime(2_000));
    failed.unmount();
    expect(window.localStorage.getItem(STARTUP_HISTORY_KEY)).toBeNull();

    const calibrated = renderHook(
      ({ current }) =>
        useStartupProgress(current, { calibration: { backendReadyMs: 200, connectedMs: 300, stateLoadedMs: 500 } }),
      { initialProps: { current: input() } },
    );
    act(() => vi.advanceTimersByTime(300));
    calibrated.rerender({
      current: input({ supervisorState: "ready", connectionEstablished: true, applicationStateLoaded: true }),
    });
    act(() => vi.advanceTimersByTime(1_500));
    expect(calibrated.result.current.complete).toBe(true);
    expect(window.localStorage.getItem(STARTUP_HISTORY_KEY)).toBeNull();
  });

  it("turns slow at twice the expected time, never before 8 s", () => {
    reopenedDevice();
    const { result } = renderHook(() => useStartupProgress(input()));
    act(() => vi.advanceTimersByTime(7_500));
    expect(result.current.tone).toBe("normal");
    act(() => vi.advanceTimersByTime(1_000));
    expect(result.current.tone).toBe("delayed");
    expect(result.current.value).toBeLessThanOrEqual(80);
  });

  it("continues truthful updates with reduced motion and cleans up timers", () => {
    const { result, unmount } = renderHook(() =>
      useStartupProgress(input(), { reducedMotion: true }),
    );
    act(() => vi.advanceTimersByTime(1_000));
    expect(result.current.value).toBeGreaterThan(1);
    // Reduced motion steps every 200 ms: five updates in one second, never a smooth glide.
    const seen = new Set<number>();
    for (let step = 0; step < 20; step += 1) {
      act(() => vi.advanceTimersByTime(20));
      seen.add(result.current.value);
    }
    expect(seen.size).toBeLessThanOrEqual(3);
    unmount();
    expect(vi.getTimerCount()).toBe(0);
  });
});
