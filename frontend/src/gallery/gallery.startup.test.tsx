import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { Frame } from "./Gallery";
import { STARTUP_HISTORY_KEY } from "../startup/startupHistory";

/** The Startup timelines group: the real bar, replayed with a speed picker. */
const sample = (id: string) => document.querySelector(`[data-sample="startup-timelines-${id}"]`) as HTMLElement;
/** Frame by frame: React applies a frame's state before the next one is asked for. */
const run = (ms: number) => {
  for (let elapsed = 0; elapsed < ms; elapsed += 16) act(() => void vi.advanceTimersByTime(16));
};
const bar = (id: string) => within(sample(id)).getByRole("progressbar");

describe("the Startup timelines gallery group", () => {
  beforeEach(() => {
    window.localStorage.clear();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"] });
  });
  afterEach(() => vi.useRealTimers());

  it("lists the replay and the reduced-motion replay, with the six speeds Hunter asked for", () => {
    render(<Frame only={["startup-timelines"]} />);
    const ids = Array.from(document.querySelectorAll('[data-group="startup-timelines"] [data-sample]')).map((node) => node.getAttribute("data-sample")?.replace("startup-timelines-", ""));
    expect(ids).toEqual(["replay", "replay-reduced"]);
    const speeds = within(within(sample("replay")).getByRole("group", { name: "How long the engine takes" })).getAllByRole("button").map((button) => button.textContent);
    expect(speeds).toEqual(["0.9 s", "2 s", "6.5 s", "16 s", "Stall (never ready)", "Fail (after 3 s)"]);
  });

  it("draws the real bar and replays the 0.9 s timeline to 100 without touching the stored history", () => {
    render(<Frame only={["startup-timelines"]} />);
    expect(Number(bar("replay").getAttribute("aria-valuenow"))).toBeLessThan(10);
    run(600);
    const middle = Number(bar("replay").getAttribute("aria-valuenow"));
    expect(middle).toBeGreaterThan(10);
    expect(middle).toBeLessThan(100);
    run(2_500);
    expect(Number(bar("replay").getAttribute("aria-valuenow"))).toBe(100);
    expect(within(sample("replay")).getByTestId("startup-readout")).toHaveTextContent("complete");
    expect(window.localStorage.getItem(STARTUP_HISTORY_KEY)).toBeNull();
  });

  it("a stall turns red after the slow time and never reaches 100; a failure stops red; Replay starts again", () => {
    render(<Frame only={["startup-timelines"]} />);
    fireEvent.click(within(sample("replay")).getByRole("button", { name: "Stall (never ready)" }));
    run(5_000);
    expect(bar("replay").className).toContain("loading-progress-track--normal");
    run(4_000);
    expect(bar("replay").className).toContain("loading-progress-track--delayed");
    expect(Number(bar("replay").getAttribute("aria-valuenow"))).toBeLessThan(100);

    fireEvent.click(within(sample("replay")).getByRole("button", { name: "Fail (after 3 s)" }));
    run(4_500);
    expect(bar("replay").className).toContain("loading-progress-track--failed");
    const frozen = bar("replay").getAttribute("aria-valuenow");
    run(3_000);
    expect(bar("replay").getAttribute("aria-valuenow")).toBe(frozen);
    fireEvent.click(within(sample("replay")).getByRole("button", { name: "Replay" }));
    expect(bar("replay").className).toContain("loading-progress-track--normal");
    expect(screen.getAllByTestId("startup-run").length).toBe(2);
  });
});
