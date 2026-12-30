import { describe, expect, it } from "vitest";

import { createDefaultDashboardLayout, migrateDashboardOrder, parseDashboardLayout } from "./dashboardLayout";
import { DASHBOARD_LAYOUT_INVALID_KEY, DASHBOARD_LAYOUT_KEY, loadDashboardLayoutResult } from "./dashboardLayoutStorage";

/**
 * A layout as an earlier StagePilot saved it: the person moved and resized everything, measured the phone heights and hid the event
 * stream. It has no Song timeline, because that card did not exist.
 */
const widget = (id: string, x: number, y: number, w: number, h: number, minW: number, minH: number, maxW: number, extra = {}) =>
  ({ id, kind: "widget", x, y, w, h, minW, minH, maxW, ...extra });
const SAVED = {
  version: 2,
  desktop: [
    widget("service-plan", 5, 13, 7, 41, 5, 9, 12),
    widget("now-playing", 0, 0, 12, 13, 4, 11, 12),
    widget("manual-controls", 0, 13, 5, 10, 3, 7, 12),
    widget("events", 0, 23, 5, 17, 4, 7, 12),
  ],
  tablet: [
    widget("service-plan", 0, 12, 6, 30, 4, 9, 6),
    widget("now-playing", 0, 0, 6, 12, 4, 11, 6),
    widget("manual-controls", 0, 42, 3, 12, 3, 8, 6),
    widget("events", 0, 54, 6, 11, 4, 7, 6),
  ],
  mobileOrder: ["manual-controls", "now-playing", "events", "service-plan"],
  mobileHeights: { "manual-controls": 9, "now-playing": 14, "service-plan": 52 },
  eventsHidden: true,
};
const without = <T extends { id: string }>(items: readonly T[]) => items.filter(({ id }) => id !== "song-timeline");

/** The new card went in above them: only their row changed, by its height. */
const lower = <T extends { y: number }>(items: readonly T[]) => items.map((item) => ({ ...item, y: item.y + 12 }));

const memory = (entries: Record<string, string>) => {
  const map = new Map(Object.entries(entries));
  return { map, getItem: (key: string) => map.get(key) ?? null, setItem: (key: string, value: string) => { map.set(key, value); } };
};

describe("a layout saved before the Song timeline existed", () => {
  it("keeps every column, size, order, measured height and the hidden event stream", () => {
    const parsed = parseDashboardLayout(SAVED)!;
    expect(parsed).not.toBeNull();
    expect(without(parsed.desktop)).toEqual(lower(SAVED.desktop));
    expect(without(parsed.tablet)).toEqual(lower(SAVED.tablet));
    expect(parsed.mobileOrder.filter((id) => id !== "song-timeline")).toEqual(SAVED.mobileOrder);
    expect(parsed.mobileHeights).toEqual(SAVED.mobileHeights);
    expect(parsed.eventsHidden).toBe(true);
  });

  it("gets the new card once, shown, full width, on top", () => {
    const parsed = parseDashboardLayout(SAVED)!;
    expect(parsed.desktop.filter(({ id }) => id === "song-timeline")).toEqual([expect.objectContaining({ x: 0, y: 0, w: 12, h: 12 })]);
    expect(parsed.tablet.filter(({ id }) => id === "song-timeline")).toEqual([expect.objectContaining({ x: 0, y: 0, w: 6, h: 12 })]);
    expect(parsed.mobileOrder.at(-1)).toBe("song-timeline");
    expect(parsed.mobileOrder).toHaveLength(5);
    expect(parsed.timelineHidden).toBe(false);
  });

  it("loads as the saved layout, not as a reset one, and is never set aside as invalid", () => {
    const storage = memory({ [DASHBOARD_LAYOUT_KEY]: JSON.stringify(SAVED) });
    const { layout, source } = loadDashboardLayoutResult(storage);
    expect(source).toBe("saved");
    expect(without(layout.desktop)).toEqual(lower(SAVED.desktop));
    expect(storage.map.has(DASHBOARD_LAYOUT_INVALID_KEY)).toBe(false);
    expect(parseDashboardLayout(JSON.parse(JSON.stringify(layout)))).toEqual(layout);
  });

  it("a card saved shorter than its usual minimum (its height follows its content) keeps that height, so no saved cards overlap", () => {
    // Manual controls across the full width need five rows. Stretched to seven they ran into the Service plan, and the grid
    // resolved that by moving cards: the new card ended up in the middle.
    const desktop = [
      widget("service-plan", 5, 35, 7, 60, 5, 9, 12),
      widget("now-playing", 0, 0, 12, 13, 4, 11, 12),
      widget("manual-controls", 0, 30, 12, 5, 3, 7, 12),
      widget("events", 0, 13, 5, 17, 4, 7, 12),
    ];
    const parsed = parseDashboardLayout({ ...SAVED, eventsHidden: false, desktop })!;
    expect(parsed.desktop.map(({ id, x, y, w, h }) => [id, x, y, w, h])).toEqual([
      ...lower(desktop).map(({ id, x, y, w, h }) => [id, x, y, w, h]), ["song-timeline", 0, 0, 12, 12],
    ]);
    for (const item of parsed.desktop) expect(item.minH ?? 1).toBeLessThanOrEqual(item.h);
  });

  it("a layout whose hidden event stream was left out of the saved list keeps the rest", () => {
    // Earlier versions wrote only what was on the grid, so hiding the event stream dropped its entry.
    const parsed = parseDashboardLayout({ ...SAVED, desktop: SAVED.desktop.filter(({ id }) => id !== "events") })!;
    expect(parsed).not.toBeNull();
    expect(parsed.desktop.slice(0, 3)).toEqual(lower(SAVED.desktop.slice(0, 3)));
    expect(parsed.desktop.map(({ id }) => id).sort()).toEqual(["events", "manual-controls", "now-playing", "service-plan", "song-timeline"]);
    expect(parsed.eventsHidden).toBe(true);
  });

  it("still refuses a layout that lacks one of the other cards", () => {
    expect(parseDashboardLayout({ ...SAVED, desktop: SAVED.desktop.slice(1) })).toBeNull();
    expect(parseDashboardLayout({ ...SAVED, eventsHidden: false, desktop: SAVED.desktop.slice(0, 3) })).toBeNull();
    expect(parseDashboardLayout({ ...SAVED, mobileOrder: SAVED.mobileOrder.slice(1) })).toBeNull();
  });

  it("the first version's order list still moves over, with the new card last", () => {
    const migrated = migrateDashboardOrder(["events", "now-playing", "service-plan", "manual-controls", "readiness"])!;
    expect(migrated.mobileOrder).toEqual(["events", "now-playing", "service-plan", "manual-controls", "song-timeline"]);
    expect(parseDashboardLayout(migrated)).toEqual(migrated);
  });
});

describe("the Song timeline in a new layout", () => {
  it("starts full width above the other cards, and hiding it is remembered", () => {
    const layout = createDefaultDashboardLayout();
    const card = layout.desktop.find(({ id }) => id === "song-timeline")!;
    expect(card).toMatchObject({ x: 0, y: 0, w: 12 });
    for (const mode of ["desktop", "tablet"] as const) {
      const top = layout[mode].find(({ id }) => id === "song-timeline")!;
      expect(Math.min(...without(layout[mode]).map(({ y }) => y))).toBe(top.y + top.h);
    }
    expect(parseDashboardLayout({ ...layout, timelineHidden: true })!.timelineHidden).toBe(true);
  });
});
