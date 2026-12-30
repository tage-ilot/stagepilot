import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { DashboardGrid } from "./DashboardGrid";
import { SongTimeline } from "./SongTimeline";

vi.mock("../../api", () => ({ getSongTimeline: vi.fn(async () => null), getPlaybackLibraryWaveform: vi.fn() }));

const song = { id: "one", title: "Song One", order: 1, source_song_id: null, is_generic: false, duration_seconds: 64 };
const plan = { id: "p1", title: "A service", date: "2026-01-01", service_type: "Main", service_type_id: null, service_times: [], duration_source: "demo", songs: [song] };
const timer = { status: "idle", duration_seconds: null, started_at: null, last_error: null } as const;
const other = <div className="widget-autosize-target">Other card</div>;

beforeEach(() => {
  const map = new Map<string, string>();
  Object.defineProperty(window, "localStorage", { configurable: true, value: { getItem: (key: string) => map.get(key) ?? null, setItem: (key: string, value: string) => { map.set(key, value); } } });
  vi.useFakeTimers();
  Object.defineProperty(HTMLElement.prototype, "scrollHeight", {
    configurable: true,
    get(this: HTMLElement) {
      if (!this.classList.contains("widget-autosize-target")) return 0;
      return this.querySelector("[aria-label='Expand song timeline']") ? 34 : 320;
    },
  });
});
afterEach(() => { vi.useRealTimers(); Reflect.deleteProperty(HTMLElement.prototype, "scrollHeight"); });

it("gives the folded timeline two rows, moves the cards under it up, and makes room again", async () => {
  render(<DashboardGrid widgets={{
    "service-plan": other, "now-playing": other, "manual-controls": other, events: <div>Events</div>,
    "song-timeline": <SongTimeline plan={plan} playing={null} selected={null} next={song} timer={timer} />,
  }} />);
  const wait = () => act(async () => { await vi.advanceTimersByTimeAsync(500); });
  const at = (id: string, name: string) => screen.getByTestId(`dashboard-widget-${id}`).getAttribute(`gs-${name}`);
  await wait();
  expect([at("song-timeline", "h"), at("service-plan", "y"), at("now-playing", "y")]).toEqual(["12", "12", "12"]);
  fireEvent.click(screen.getByRole("button", { name: "Collapse song timeline" }));
  await wait();
  expect([at("song-timeline", "h"), at("song-timeline", "w"), at("service-plan", "y"), at("now-playing", "y")]).toEqual(["2", "12", "2", "2"]);
  fireEvent.click(screen.getByRole("button", { name: "Expand song timeline" }));
  await wait();
  expect([at("song-timeline", "h"), at("service-plan", "y"), at("now-playing", "y")]).toEqual(["12", "12", "12"]);
});
