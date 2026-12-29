import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { watchServer } from "./serverWatch";

const hang = () => new Promise<string>(() => undefined);
let visibility: DocumentVisibilityState = "visible";
const show = (next: DocumentVisibilityState) => { visibility = next; document.dispatchEvent(new Event("visibilitychange")); };
const pass = (ms: number) => vi.advanceTimersByTimeAsync(ms);

function watch(ask: (signal: AbortSignal) => Promise<string>) {
  const asked = vi.fn(ask);
  const onAnswer = vi.fn();
  const onSilent = vi.fn();
  const stop = watchServer({ ask: asked, onAnswer, onSilent });
  stops.push(stop);
  return { asked, onAnswer, onSilent, stop, become: (next: (signal: AbortSignal) => Promise<string>) => asked.mockImplementation(next) };
}
const stops: (() => void)[] = [];

beforeEach(() => {
  vi.useFakeTimers();
  visibility = "visible";
  vi.spyOn(document, "visibilityState", "get").mockImplementation(() => visibility);
});
afterEach(() => {
  stops.splice(0).forEach((stop) => stop());
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("watching whether StagePilot answers", () => {
  it("says so within 15 s when every request hangs, once, gives up each hung request, and takes it back at the first answer", async () => {
    const signals: AbortSignal[] = [];
    const w = watch(async () => "ok");
    await pass(20_000);
    expect(w.onSilent).not.toHaveBeenCalled();
    w.become((signal) => { signals.push(signal); return hang(); });
    await pass(15_000);
    expect(w.onSilent.mock.calls).toEqual([[true]]);
    await pass(3_600_000);
    expect(w.onSilent).toHaveBeenCalledTimes(1);
    expect(signals.slice(0, -1).every((signal) => signal.aborted)).toBe(true);
    w.become(async () => "back");
    await pass(6_000);
    expect(w.onSilent.mock.calls).toEqual([[true], [false]]);
    expect(w.onAnswer).toHaveBeenLastCalledWith("back");
  });

  it("says so within 15 s when every request is refused at once or fails with a server error", async () => {
    for (const cause of [new TypeError("Failed to fetch"), Object.assign(new Error("gone"), { status: 502 })]) {
      const w = watch(async () => { throw cause; });
      await pass(15_000);
      expect(w.onSilent.mock.calls).toEqual([[true]]);
      w.stop();
    }
  });

  it("stays quiet for one slow request, a restart of a few seconds and a refusal (4xx), which is an answer", async () => {
    const w = watch(async () => "ok");
    w.asked.mockImplementationOnce(hang);
    await pass(30_000);
    w.become(async () => { throw new TypeError("Failed to fetch"); });
    await pass(6_000);
    w.become(async () => { throw Object.assign(new Error("read-only"), { status: 403 }); });
    await pass(60_000);
    expect(w.onSilent).not.toHaveBeenCalled();
  });

  it("asks nothing while the window is hidden, and starts counting afresh when it is shown again", async () => {
    const w = watch(async () => "ok");
    await pass(5_000);
    w.become(hang);
    await pass(8_000); // one request has failed and one is under way when the window is hidden
    show("hidden");
    const before = w.asked.mock.calls.length;
    await pass(3_600_000);
    expect(w.asked).toHaveBeenCalledTimes(before);
    expect(w.onSilent).not.toHaveBeenCalled();
    show("visible");
    await pass(8_000);
    expect(w.onSilent).not.toHaveBeenCalled();
    await pass(7_000);
    expect(w.onSilent.mock.calls).toEqual([[true]]);
  });

  it("does not count the time the computer slept", async () => {
    const w = watch(async () => "ok");
    await pass(5_000);
    w.become(hang);
    await pass(9_500); // one failure, the second request under way
    vi.setSystemTime(Date.now() + 3_600_000); // asleep: the clock moved on, the timers did not
    await pass(1_000);
    expect(w.onSilent).not.toHaveBeenCalled();
    w.become(async () => "ok");
    await pass(30_000);
    expect(w.onSilent).not.toHaveBeenCalled();
  });

  it("stops asking when it is told to stop", async () => {
    const w = watch(async () => "ok");
    await pass(5_000);
    w.stop();
    await pass(60_000);
    expect(w.asked).toHaveBeenCalledTimes(1);
  });
});
