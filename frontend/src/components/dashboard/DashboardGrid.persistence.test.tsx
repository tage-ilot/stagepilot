import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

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
// flags, so this stands in for the durable storage the real desktop app
// writes to (its webview's persistent origin storage). It behaves exactly
// like the real localStorage API the component code calls.
class MemoryLocalStorage implements Storage {
  private map = new Map<string, string>();
  get length() { return this.map.size; }
  clear() { this.map.clear(); }
  getItem(key: string) { return this.map.get(key) ?? null; }
  key(index: number) { return [...this.map.keys()][index] ?? null; }
  removeItem(key: string) { this.map.delete(key); }
  setItem(key: string, value: string) { this.map.set(key, value); }
}

describe("dashboard layout persists across a simulated app restart", () => {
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

  it("survives unmount -> fresh mount (app restart) with the moved item still in place", async () => {
    // First "launch": mount, enter edit mode, and reorder a widget via the
    // accessible keyboard controls (equivalent to a drag reorder).
    const first = render(<DashboardGrid widgets={widgets} />);
    fireEvent.click(screen.getByRole("button", { name: "Edit layout" }));
    fireEvent.click(screen.getByRole("button", { name: "Move Now Playing earlier" }));

    const persistedAfterMove = loadDashboardLayout(durableStorage);
    const defaultLayout = createDefaultDashboardLayout();
    expect(persistedAfterMove.desktop).not.toEqual(defaultLayout.desktop);

    // Simulate a full app restart: unmount the component tree entirely
    // (as happens when the desktop shell's webview is torn down) and
    // mount a brand-new instance reading from the same durable storage --
    // never touching React state carried over from the first mount.
    first.unmount();

    const second = render(<DashboardGrid widgets={widgets} />);
    const rehydrated = loadDashboardLayout(durableStorage);
    expect(rehydrated.desktop).toEqual(persistedAfterMove.desktop);
    expect(rehydrated.desktop).not.toEqual(defaultLayout.desktop);
    second.unmount();
  });

  it("falls back to the reset layout when nothing was ever saved", () => {
    expect(durableStorage.getItem(DASHBOARD_LAYOUT_KEY)).toBeNull();
    render(<DashboardGrid widgets={widgets} />);
    const stored = loadDashboardLayout(durableStorage);
    expect(stored).toEqual(createDefaultDashboardLayout());
  });
});

describe("a restored custom layout is not overwritten during startup sizing", () => {
  let durableStorage: MemoryLocalStorage;

  beforeEach(() => {
    durableStorage = new MemoryLocalStorage();
    Object.defineProperty(window, "localStorage", {
      value: durableStorage,
      configurable: true,
    });
    vi.useFakeTimers();
    vi.stubGlobal("ResizeObserver", class {
      observe() {}
      unobserve() {}
      disconnect() {}
    });
    Object.defineProperty(HTMLElement.prototype, "scrollHeight", {
      configurable: true,
      get() {
        // 200px of content needs 8 rows.
        return this.className?.includes("widget-autosize-target") ? 200 : 0;
      },
    });
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    durableStorage.clear();
    Reflect.deleteProperty(HTMLElement.prototype, "scrollHeight");
  });

  it("brings Service plan back from a saved height its content does not need (owner 2026-12-29)", async () => {
    const custom = createDefaultDashboardLayout();
    custom.desktop = custom.desktop.map((item) => (
      item.id === "service-plan" ? { ...item, h: 11 } : item
    ));
    durableStorage.setItem(DASHBOARD_LAYOUT_KEY, JSON.stringify(custom));

    render(<DashboardGrid widgets={widgets} />);
    await vi.advanceTimersByTimeAsync(400);

    const restored = loadDashboardLayout(durableStorage);
    expect(restored.desktop.find((item) => item.id === "service-plan")?.h).toBe(8);
    // Its place is not touched: in its column, right under the Song timeline.
    const timeline = restored.desktop.find((item) => item.id === "song-timeline")!;
    expect(restored.desktop.find((item) => item.id === "service-plan")).toMatchObject({ x: 0, y: timeline.y + timeline.h });
  });

  it("raises a saved height that would cut the content off (owner 2026-10-14)", async () => {
    const custom = createDefaultDashboardLayout();
    custom.desktop = custom.desktop.map((item) => (
      item.id === "service-plan" ? { ...item, h: 3, minH: 1 } : item
    ));
    durableStorage.setItem(DASHBOARD_LAYOUT_KEY, JSON.stringify(custom));

    render(<DashboardGrid widgets={widgets} />);
    await vi.advanceTimersByTimeAsync(600);

    const restored = loadDashboardLayout(durableStorage);
    const height = restored.desktop.find((item) => item.id === "service-plan")?.h ?? 0;
    // Raised from the 3 rows that cut the content off to what it needs (about 8-9 rows for 200px).
    expect(height).toBeGreaterThanOrEqual(8);
    expect(height).toBeLessThan(11);
  });

  it("keeps the fitted height when the content changes but needs as many rows", async () => {
    const custom = createDefaultDashboardLayout();
    custom.desktop = custom.desktop.map((item) => (
      item.id === "service-plan" ? { ...item, h: 11 } : item
    ));
    durableStorage.setItem(DASHBOARD_LAYOUT_KEY, JSON.stringify(custom));

    const view = render(<DashboardGrid widgets={widgets} />);
    await vi.advanceTimersByTimeAsync(400);
    const servicePlan = screen.getByTestId("dashboard-widget-service-plan")
      .closest(".grid-stack-item")!;
    expect(servicePlan.getAttribute("gs-h")).toBe("8");

    view.rerender(<DashboardGrid widgets={{
      ...widgets,
      "service-plan": (
        <div className="widget-autosize-target">
          Service plan content with an additional item
        </div>
      ),
    }} />);
    await vi.advanceTimersByTimeAsync(100);

    expect(servicePlan.getAttribute("gs-h")).toBe("8");
    const restored = loadDashboardLayout(durableStorage);
    expect(restored.desktop.find((item) => item.id === "service-plan")?.h).toBe(8);
  });
});

describe("a fresh install's first render matches clicking Reset Layout", () => {
  let durableStorage: MemoryLocalStorage;

  beforeEach(() => {
    durableStorage = new MemoryLocalStorage();
    Object.defineProperty(window, "localStorage", {
      value: durableStorage,
      configurable: true,
    });
    vi.useFakeTimers();
    // Give the Service plan widget real measured content: taller than its
    // static registry default (h: 35 desktop rows * 28px cell height),
    // so the content-fit measurement pass produces a *different* height
    // than the raw static default -- this is what previously diverged
    // between a fresh load (which ran the fit pass) and Reset Layout
    // (which used to short-circuit it via `initialSizingDone`).
    Object.defineProperty(HTMLElement.prototype, "scrollHeight", {
      configurable: true,
      get() {
        return this.className?.includes("widget-autosize-target") ? 2000 : 0;
      },
    });
  });
  afterEach(() => {
    vi.useRealTimers();
    durableStorage.clear();
    Reflect.deleteProperty(HTMLElement.prototype, "scrollHeight");
  });

  const settleFit = async () => {
    await vi.advanceTimersByTimeAsync(400);
  };

  it("renders the same widget heights as Reset Layout immediately, with no saved layout", async () => {
    // True fresh/empty storage state: nothing saved yet.
    expect(durableStorage.getItem(DASHBOARD_LAYOUT_KEY)).toBeNull();

    const fresh = render(<DashboardGrid widgets={widgets} />);
    await settleFit();
    const freshHeight = screen.getByTestId("dashboard-widget-service-plan")
      .closest(".grid-stack-item")!.getAttribute("gs-h");
    // The fit pass ran and produced a real measured height, not the
    // untouched static registry default (35).
    expect(freshHeight).not.toBeNull();
    fresh.unmount();

    // Now start over with an existing (different) saved layout and click
    // "Reset Layout" instead, on a brand-new mount.
    durableStorage.setItem(DASHBOARD_LAYOUT_KEY, JSON.stringify({
      ...createDefaultDashboardLayout(),
      desktop: createDefaultDashboardLayout().desktop.map((item) => (
        item.id === "service-plan" ? { ...item, h: 9 } : item
      )),
    }));
    const existing = render(<DashboardGrid widgets={widgets} />);
    await settleFit();
    fireEvent.click(screen.getByRole("button", { name: "Edit layout" }));
    fireEvent.click(screen.getByRole("button", { name: "Reset layout" }));
    await settleFit();
    const resetHeight = screen.getByTestId("dashboard-widget-service-plan")
      .closest(".grid-stack-item")!.getAttribute("gs-h");

    // Fresh install (no memory) and an explicit Reset Layout click must
    // converge on the identical rendered height, not a smaller/different
    // one that only becomes correct after the user manually resets.
    expect(resetHeight).toBe(freshHeight);
    existing.unmount();
  });

  // Where each widget sits, from the layout that was just saved (what a returning user would get next launch).
  const placements = () => Object.fromEntries(
    loadDashboardLayout(durableStorage).desktop.map(({ id, x, w }) => [id, { x, w }]),
  );

  it("puts Manual controls, then Event stream, under Now playing at Now playing's width, for a new user and after Reset layout (owner, 2026-10-15)", async () => {
    // The default arrangement itself.
    const defaults = createDefaultDashboardLayout().desktop;
    const column = (id: string) => defaults.find((item) => item.id === id)!;
    expect(column("now-playing").y).toBe(column("service-plan").y);
    expect(column("now-playing").y).toBe(column("song-timeline").y + column("song-timeline").h);
    expect(column("manual-controls").y).toBeGreaterThanOrEqual(column("now-playing").y + column("now-playing").h);
    expect(column("events").y).toBeGreaterThanOrEqual(column("manual-controls").y + column("manual-controls").h);
    for (const id of ["manual-controls", "events"]) {
      expect(column(id).x).toBe(column("now-playing").x);
      expect(column(id).w).toBe(column("now-playing").w);
    }

    // A brand-new user, after the fit pass has resized the widgets to their content.
    expect(durableStorage.getItem(DASHBOARD_LAYOUT_KEY)).toBeNull();
    const fresh = render(<DashboardGrid widgets={widgets} />);
    await settleFit();
    const freshPlacements = placements();
    const nowPlaying = freshPlacements["now-playing"]!;
    expect(freshPlacements["manual-controls"]).toEqual(nowPlaying);
    expect(freshPlacements["events"]).toEqual(nowPlaying);
    fresh.unmount();

    // A user who had moved things, who then clicks Reset layout, gets exactly the same placements.
    durableStorage.setItem(DASHBOARD_LAYOUT_KEY, JSON.stringify({
      ...createDefaultDashboardLayout(),
      desktop: createDefaultDashboardLayout().desktop.map((item) => (
        item.id === "events" ? { ...item, x: 0, y: 40, w: 8 } : item.id === "manual-controls" ? { ...item, x: 0, y: 30 } : item
      )),
    }));
    const existing = render(<DashboardGrid widgets={widgets} />);
    await settleFit();
    fireEvent.click(screen.getByRole("button", { name: "Edit layout" }));
    fireEvent.click(screen.getByRole("button", { name: "Reset layout" }));
    await settleFit();
    expect(placements()).toEqual(freshPlacements);
    existing.unmount();
  });
});
