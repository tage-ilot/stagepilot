import { render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { createDefaultDashboardLayout } from "./dashboardLayout";
import { DASHBOARD_LAYOUT_KEY } from "./dashboardLayoutStorage";
import { DashboardGrid } from "./DashboardGrid";

const widgets = {
  "service-plan": <div className="widget-autosize-target">Service plan content</div>,
  "now-playing": <div className="widget-autosize-target">Now Playing content</div>,
  "manual-controls": <div className="widget-autosize-target">Manual Controls content</div>,
  events: <div>Events content</div>,
  "song-timeline": <div className="widget-autosize-target">Song timeline content</div>,
};

// jsdom's localStorage is not usable under this runner; this one also counts the writes.
class CountingStorage implements Storage {
  private map = new Map<string, string>();
  writes = 0;
  get length() { return this.map.size; }
  clear() { this.map.clear(); }
  getItem(key: string) { return this.map.get(key) ?? null; }
  key(index: number) { return [...this.map.keys()][index] ?? null; }
  removeItem(key: string) { this.map.delete(key); }
  setItem(key: string, value: string) { this.writes += 1; this.map.set(key, value); }
}

// The window used to rewrite every grid item and save the (unchanged) layout about 2.5 times a second for as long as it was open:
// the saved Now playing / Manual controls rows (minH 11) are never the rows their content needs, the content-fit pass raised
// the node, saved a layout that carried the old minH again, and the new layout object re-applied itself to the grid. In a
// browser that was 10 layouts and 25 style recalculations a second at idle (a steady CPU load and layer churn in the webview).
describe("an idle dashboard does not keep rewriting its layout", () => {
  let storage: CountingStorage;

  beforeEach(() => {
    storage = new CountingStorage();
    Object.defineProperty(window, "localStorage", { value: storage, configurable: true });
    vi.useFakeTimers();
    vi.stubGlobal("ResizeObserver", class {
      observe() {}
      unobserve() {}
      disconnect() {}
    });
    // 318 px of content is 12 rows of 28 px with the 10 px inset; the saved minH of Now playing and Manual controls is 11.
    Object.defineProperty(HTMLElement.prototype, "scrollHeight", {
      configurable: true,
      get() {
        return this.className?.includes("widget-autosize-target") ? 318 : 0;
      },
    });
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    Reflect.deleteProperty(HTMLElement.prototype, "scrollHeight");
  });

  it("settles after the first content-fit pass and then writes nothing more", async () => {
    const saved = createDefaultDashboardLayout();
    storage.setItem(DASHBOARD_LAYOUT_KEY, JSON.stringify(saved));
    storage.writes = 0;

    render(<DashboardGrid widgets={widgets} />);
    await vi.advanceTimersByTimeAsync(2000);
    const settled = storage.writes;
    const stamp = storage.getItem(DASHBOARD_LAYOUT_KEY);

    // Ten more seconds of an open, idle window: the layout is neither saved again nor changed (before the fix: one save every 800 ms).
    for (let i = 0; i < 25; i += 1) await vi.advanceTimersByTimeAsync(400);
    expect(storage.writes).toBe(settled);
    expect(storage.getItem(DASHBOARD_LAYOUT_KEY)).toBe(stamp);
    // And the first pass itself is a couple of saves at most.
    expect(settled).toBeLessThanOrEqual(3);
  });
});
