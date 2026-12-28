import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { createDefaultDashboardLayout } from "./dashboardLayout";
import { DASHBOARD_LAYOUT_KEY, loadDashboardLayout } from "./dashboardLayoutStorage";
import { DashboardGrid } from "./DashboardGrid";

const widgets = {
  "service-plan": <div className="widget-autosize-target">Service plan content</div>,
  "now-playing": <div className="widget-autosize-target">Now Playing content</div>,
  "manual-controls": <div className="widget-autosize-target">Manual Controls content</div>,
  events: <div>Events content</div>,
  "song-timeline": <div className="widget-autosize-target">Song timeline content</div>,
};

// jsdom does not provide a working `localStorage` under this test runner's
// flags -- see DashboardGrid.persistence.test.tsx for the same rationale.
class MemoryLocalStorage implements Storage {
  private map = new Map<string, string>();
  get length() { return this.map.size; }
  clear() { this.map.clear(); }
  getItem(key: string) { return this.map.get(key) ?? null; }
  key(index: number) { return [...this.map.keys()][index] ?? null; }
  removeItem(key: string) { this.map.delete(key); }
  setItem(key: string, value: string) { this.map.set(key, value); }
}

describe("Recent Event Stream hide/show in edit mode", () => {
  let durableStorage: MemoryLocalStorage;

  beforeEach(() => {
    durableStorage = new MemoryLocalStorage();
    Object.defineProperty(window, "localStorage", {
      value: durableStorage,
      configurable: true,
    });
  });
  afterEach(() => {
    durableStorage.clear();
  });

  it("does not expose a hide/show toggle outside of edit mode", () => {
    render(<DashboardGrid widgets={widgets} />);
    expect(screen.queryByRole("button", { name: /event stream/i })).toBeNull();
  });

  it("hides the widget from normal (non-editing) view once toggled, and shows it again", () => {
    render(<DashboardGrid widgets={widgets} />);
    expect(screen.getByTestId("dashboard-widget-events")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Edit layout" }));
    fireEvent.click(screen.getByRole("button", { name: "Hide event stream" }));

    // Still visible while editing (so the user can find it again to unhide).
    expect(screen.getByTestId("dashboard-widget-events")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(screen.queryByTestId("dashboard-widget-events")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Edit layout" }));
    fireEvent.click(screen.getByRole("button", { name: "Show event stream" }));
    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(screen.getByTestId("dashboard-widget-events")).toBeInTheDocument();
  });

  it("persists hidden state across a simulated app restart", () => {
    const first = render(<DashboardGrid widgets={widgets} />);
    fireEvent.click(screen.getByRole("button", { name: "Edit layout" }));
    fireEvent.click(screen.getByRole("button", { name: "Hide event stream" }));
    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    first.unmount();

    const persisted = loadDashboardLayout(durableStorage);
    expect(persisted.eventsHidden).toBe(true);

    render(<DashboardGrid widgets={widgets} />);
    expect(screen.queryByTestId("dashboard-widget-events")).toBeNull();
  });

  it("resetLayout() restores the events widget to visible", () => {
    durableStorage.setItem(DASHBOARD_LAYOUT_KEY, JSON.stringify({
      ...createDefaultDashboardLayout(),
      eventsHidden: true,
    }));
    render(<DashboardGrid widgets={widgets} />);
    expect(screen.queryByTestId("dashboard-widget-events")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Edit layout" }));
    fireEvent.click(screen.getByRole("button", { name: "Reset layout" }));

    expect(screen.getByTestId("dashboard-widget-events")).toBeInTheDocument();
    expect(loadDashboardLayout(durableStorage).eventsHidden).toBe(false);
  });

  it("a hidden card keeps its place in the saved layout when the others are saved again", async () => {
    const base = createDefaultDashboardLayout();
    durableStorage.setItem(DASHBOARD_LAYOUT_KEY, JSON.stringify({ ...base, eventsHidden: true, timelineHidden: true }));
    const view = render(<DashboardGrid widgets={widgets} />);
    // The content-fit pass sizes Now playing 400 ms after loading and saves the grid.
    await waitFor(() => {
      const saved = JSON.parse(durableStorage.getItem(DASHBOARD_LAYOUT_KEY)!) as { desktop: { id: string; h: number }[] };
      expect(saved.desktop.find(({ id }) => id === "now-playing")!.h).not.toBe(13);
    }, { timeout: 3000 });
    const saved = JSON.parse(durableStorage.getItem(DASHBOARD_LAYOUT_KEY)!) as typeof base;
    for (const id of ["events", "song-timeline"]) {
      expect(saved.desktop.find((item) => item.id === id)).toMatchObject({ x: base.desktop.find((item) => item.id === id)!.x, w: base.desktop.find((item) => item.id === id)!.w });
    }
    view.unmount();
  });
});

describe("Song timeline hide/show in edit mode", () => {
  beforeEach(() => {
    Object.defineProperty(window, "localStorage", { value: new MemoryLocalStorage(), configurable: true });
  });

  it("is hidden and shown the way the event stream is, and that is remembered", () => {
    const first = render(<DashboardGrid widgets={widgets} />);
    expect(screen.getByTestId("dashboard-widget-song-timeline")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Edit layout" }));
    fireEvent.click(screen.getByRole("button", { name: "Hide song timeline" }));
    expect(screen.getByTestId("dashboard-widget-song-timeline")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(screen.queryByTestId("dashboard-widget-song-timeline")).toBeNull();
    expect(screen.getByTestId("dashboard-widget-events")).toBeInTheDocument();
    first.unmount();

    render(<DashboardGrid widgets={widgets} />);
    expect(screen.queryByTestId("dashboard-widget-song-timeline")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Edit layout" }));
    fireEvent.click(screen.getByRole("button", { name: "Show song timeline" }));
    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(screen.getByTestId("dashboard-widget-song-timeline")).toBeInTheDocument();
  });
});
