import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { GridStack, type GridItemHTMLElement } from "gridstack";
import "gridstack/dist/gridstack.min.css";

import {
  createDefaultDashboardLayout,
  dashboardModeForWidth,
  moveDashboardItem,
  orderedLayoutItems,
} from "./dashboardLayout";
import {
  loadDashboardLayoutResult,
  saveDashboardLayout,
} from "./dashboardLayoutStorage";
import {
  DASHBOARD_COLUMNS,
  type DashboardItemId,
  type DashboardLayoutItem,
  type DashboardLayoutMode,
  type DashboardLayoutState,
  type DashboardWidgetId,
} from "./dashboardLayoutTypes";
import { DASHBOARD_WIDGETS } from "./dashboardWidgetRegistry";
import { DashboardLayoutToolbar } from "./DashboardLayoutToolbar";
import { DashboardWidgetFrame } from "./DashboardWidgetFrame";
import { CELL_HEIGHT, CONTENT_FIT, contentRows, fitWidgetToContent } from "./contentFit";

// Fallback height used before the real content-fit measurement pass has
// run for a widget on mobile (e.g. right after Reset Layout, or the very
// first mount before `fitLoadedWidgetsToContent` fires). Once measured,
// `layout.mobileHeights[id]` takes over and this clamp no longer applies.
const mobileFallbackHeight = (source: DashboardLayoutItem | undefined) =>
  Math.max(7, Math.min(source?.h ?? 10, 16));

const mobileItems = (layout: DashboardLayoutState): DashboardLayoutItem[] => {
  const desktopById = new Map(layout.desktop.map((item) => [item.id, item]));
  let y = 0;
  return layout.mobileOrder.map((id) => {
    const source = desktopById.get(id);
    const measured = layout.mobileHeights?.[id];
    // The Recent Event Stream keeps its own bounded height + internal
    // scroll on every layout mode (never content-measured/auto-fit),
    // matching desktop/tablet behavior.
    const h = id === "events"
      ? mobileFallbackHeight(source)
      : measured ?? mobileFallbackHeight(source);
    const item: DashboardLayoutItem = {
      id,
      kind: "widget",
      x: 0,
      y,
      w: 1,
      h,
      minW: 1,
      minH: Math.min(source?.minH ?? 7, h),
      maxW: 1,
    };
    y += h;
    return item;
  });
};

const activeItems = (
  layout: DashboardLayoutState,
  mode: DashboardLayoutMode,
): DashboardLayoutItem[] => {
  if (mode === "mobile") return mobileItems(layout);
  return layout[mode];
};

const sameItems = (a: DashboardLayoutItem[], b: DashboardLayoutItem[]) =>
  a.length === b.length && a.every((item, index) => JSON.stringify(item) === JSON.stringify(b[index]));

const itemAttributes = (item: DashboardLayoutItem) => ({
  "gs-id": item.id,
  "gs-x": item.x,
  "gs-y": item.y,
  "gs-w": item.w,
  "gs-h": item.h,
  "gs-min-w": item.minW,
  "gs-min-h": item.minH,
  ...(item.maxW ? { "gs-max-w": item.maxW } : {}),
  ...(item.maxH ? { "gs-max-h": item.maxH } : {}),
});

export function DashboardGrid({
  widgets,
  canEditLayout = true,
}: {
  widgets: Record<DashboardWidgetId, ReactNode>;
  canEditLayout?: boolean;
}) {
  const [initialLayout] = useState(() =>
    loadDashboardLayoutResult(window.localStorage));
  const [layout, setLayout] = useState(initialLayout.layout);
  const [mode, setMode] = useState(() => dashboardModeForWidth(window.innerWidth));
  const [editingRequested, setEditing] = useState(false);
  const editing = canEditLayout && editingRequested;
  const [interactingId, setInteractingId] = useState<DashboardItemId | null>(null);
  const [announcement, setAnnouncement] = useState("");
  const gridElement = useRef<HTMLDivElement>(null);
  const gridRef = useRef<GridStack | null>(null);
  const settleRef = useRef<(grid: GridStack) => void>(() => undefined);
  // A valid saved desktop/tablet layout already includes the user's measured
  // and manually resized geometry. Neither the startup fit nor later content
  // mutations should overwrite it. Defaults and migrated layouts still need
  // the first fit, and mobile retains its own persisted measurement path.
  const savedSizingModes = initialLayout.source === "saved"
    ? ["desktop", "tablet"] satisfies DashboardLayoutMode[]
    : [];
  const initialSizingDone = useRef(new Set<DashboardLayoutMode>(savedSizingModes));
  const preserveSavedSizing = useRef(new Set<DashboardLayoutMode>(savedSizingModes));
  const layoutRef = useRef(layout);
  const modeRef = useRef(mode);
  const editingRef = useRef(editing);

  layoutRef.current = layout;
  modeRef.current = mode;
  editingRef.current = editing;

  const hiddenWidgets = Object.entries(widgets).filter(([, content]) => content == null).map(([id]) => id).join(",");
  const eventsHidden = layout.eventsHidden ?? false;
  const timelineHidden = layout.timelineHidden ?? false;
  const items = useMemo(() => activeItems(layout, mode).filter(
    (item) => !hiddenWidgets.split(",").includes(item.id)
      && !(item.id === "events" && eventsHidden && !editing)
      && !(item.id === "song-timeline" && timelineHidden && !editing),
  ), [layout, mode, hiddenWidgets, eventsHidden, timelineHidden, editing]);
  const shownIds = items.map(({ id }) => id).join(",");
  const orderedIds = useMemo(
    () => orderedLayoutItems(items).map(({ id }) => id),
    [items],
  );

  const commitLayout = useCallback((next: DashboardLayoutState) => {
    layoutRef.current = next;
    setLayout(next);
    saveDashboardLayout(window.localStorage, next);
  }, []);

  const readGridItems = useCallback((): DashboardLayoutItem[] => {
    const grid = gridRef.current;
    if (!grid) return activeItems(layoutRef.current, modeRef.current);
    const nodes = new Map(grid.getGridItems().map((element) => [
      element.getAttribute("gs-id"),
      (element as GridItemHTMLElement).gridstackNode,
    ]));
    // A card that is hidden (or not for this person) is not on the grid. It keeps the place it had: a saved layout without it
    // could not be read again.
    return activeItems(layoutRef.current, modeRef.current).map((source) => {
      const node = nodes.get(source.id);
      return node ? {
        ...source,
        x: node.x ?? source.x,
        y: node.y ?? source.y,
        w: node.w ?? source.w,
        h: node.h ?? source.h,
        // A card fitted to its content can be shorter than its usual minimum: the grid must not stretch it again.
        ...(source.minH && node.h ? { minH: Math.min(source.minH, node.h) } : {}),
      } : source;
    });
  }, []);

  const saveGridResult = useCallback(() => {
    const currentMode = modeRef.current;
    if (currentMode === "mobile") return;
    const nextItems = readGridItems();
    const current = layoutRef.current;
    // Nothing moved: do not make a new layout object. A new object makes new `items`, which re-applies every item to the grid
    // (and its content-fit pass runs again 400 ms later), so a pass that finds the same answer would never stop: the grid was
    // rewritten and the layout saved about 2.5 times a second for as long as the window was open.
    if (sameItems(current[currentMode], nextItems)) return;
    commitLayout({ ...current, [currentMode]: nextItems });
  }, [commitLayout, readGridItems]);

  // Mobile mode doesn't persist full grid items (x/y/w there are derived
  // programmatically from `mobileOrder`, not user-arranged) -- only the
  // real measured content heights are durable, so they can drive
  // `mobileItems()` on the next load instead of the static desktop-derived
  // clamp.
  const saveMobileHeightsResult = useCallback(() => {
    const grid = gridRef.current;
    if (!grid) return;
    const current = layoutRef.current;
    const nextHeights: Partial<Record<DashboardItemId, number>> = {
      ...current.mobileHeights,
    };
    let changed = false;
    for (const element of grid.getGridItems()) {
      const id = element.getAttribute("gs-id") as DashboardItemId | null;
      const node = element.gridstackNode;
      if (!id || id === "events" || !node?.h) continue;
      if (nextHeights[id] !== node.h) changed = true;
      nextHeights[id] = node.h;
    }
    if (!changed) return;
    commitLayout({ ...current, mobileHeights: nextHeights });
  }, [commitLayout]);

  const compactGrid = useCallback((announce = true) => {
    const grid = gridRef.current;
    if (!grid || modeRef.current === "mobile") return;
    grid.compact("compact");
    saveGridResult();
    if (announce) {
      setAnnouncement("Dashboard layout compacted");
    }
  }, [saveGridResult]);

  // Gravity is built into the grid (float: false). Only the one-column mobile layout is also repacked in reading order, which
  // would shuffle desktop widgets sideways.
  const settle = useCallback((target: GridStack) => {
    if (modeRef.current === "mobile") target.compact("compact");
  }, []);
  settleRef.current = settle;

  useEffect(() => {
    const handleResize = () => setMode(dashboardModeForWidth(window.innerWidth));
    window.addEventListener("resize", handleResize);
    return () => window.removeEventListener("resize", handleResize);
  }, []);

  useLayoutEffect(() => {
    if (!gridElement.current || gridRef.current) return;
    const grid = GridStack.init({
      animate: true,
      cellHeight: CELL_HEIGHT,
      column: DASHBOARD_COLUMNS[modeRef.current],
      disableDrag: true,
      disableResize: true,
      draggable: { handle: ".dashboard-widget-handle" },
      // Upward gravity (owner, 2026-10-14): a widget keeps the column it is dropped in, but always rises until it meets another
      // widget, so empty space never opens above it. It only stays lower when nothing can fit beside what is already there. A
      // widget that is dropped on another pushes it aside instead of overlapping.
      float: false,
      margin: 10,
      resizable: { handles: "se" },
    }, gridElement.current);
    if (!grid) return;
    const initializedGrid = grid;
    gridRef.current = initializedGrid;

    const start = (_event: Event, element: GridItemHTMLElement) => {
      setInteractingId(element.getAttribute("gs-id") as DashboardItemId | null);
    };
    // While the handle is dragged, keep every content-fit widget at the height its content needs for the width it has now.
    const keepContentFit = (_event: Event, element?: GridItemHTMLElement) => {
      if (element && fitWidgetToContent(initializedGrid, element)) settleRef.current(initializedGrid);
    };
    const stop = (_event?: Event, element?: GridItemHTMLElement) => {
      if (element) fitWidgetToContent(initializedGrid, element);
      setInteractingId(null);
      settleRef.current(initializedGrid);
      window.requestAnimationFrame(saveGridResult);
    };
    initializedGrid.on("dragstart", start);
    initializedGrid.on("resizestart", start);
    initializedGrid.on("resize", keepContentFit);
    initializedGrid.on("dragstop", stop);
    initializedGrid.on("resizestop", stop);

    return () => {
      initializedGrid.offAll();
      initializedGrid.destroy(false);
      gridRef.current = null;
    };
  }, [saveGridResult]);

  useLayoutEffect(() => {
    const grid = gridRef.current;
    if (!grid) return;
    const desiredIds = new Set(items.map(({ id }) => id));
    grid.batchUpdate();
    grid.float(false);
    grid.column(DASHBOARD_COLUMNS[mode], "none");
    for (const element of grid.getGridItems()) {
      if (!desiredIds.has(element.getAttribute("gs-id") as DashboardItemId)) {
        grid.removeWidget(element, false);
      }
    }
    for (const item of items) {
      const element = gridElement.current?.querySelector<GridItemHTMLElement>(
        `[gs-id="${CSS.escape(item.id)}"]`,
      );
      if (!element) continue;
      if (!element.gridstackNode) grid.makeWidget(element);
      grid.update(element, item);
    }
    grid.batchUpdate(false);
  }, [items, mode]);

  const fitLoadedWidgetsToContent = useCallback((targetMode: DashboardLayoutMode) => {
    const activeGrid = gridRef.current;
    if (!activeGrid) return;
    initialSizingDone.current.add(targetMode);
    activeGrid.batchUpdate();
    for (const element of activeGrid.getGridItems()) {
      const id = element.getAttribute("gs-id") as DashboardItemId | null;
      if (!id || id === "events") continue;
      const target = element.querySelector<HTMLElement>(".widget-autosize-target");
      const node = element.gridstackNode;
      if (!target || !node) continue;

      activeGrid.update(element, { h: contentRows(target, node) });
    }
    activeGrid.batchUpdate(false);
    // Gravity only (settle): the full "compact" repack is first-fit in reading order, so once Service plan and Now playing are sized
    // to their content it slid Manual controls out from under Now playing and left it beside Service plan. A new user's first
    // layout and a reset must both keep the default arrangement: Manual controls, then Event stream, stacked under Now playing.
    settle(activeGrid);
    if (targetMode === "mobile") {
      saveMobileHeightsResult();
    } else {
      saveGridResult();
    }
  }, [saveGridResult, saveMobileHeightsResult, settle]);

  useEffect(() => {
    const grid = gridRef.current;
    if (!grid || initialSizingDone.current.has(mode)) return;
    let cancelled = false;

    const sizeLoadedWidgets = () => {
      if (cancelled || !gridRef.current || initialSizingDone.current.has(mode)) return;
      fitLoadedWidgetsToContent(mode);
    };

    const timer = window.setTimeout(() => {
      const fontsReady = document.fonts?.ready ?? Promise.resolve();
      void fontsReady.then(sizeLoadedWidgets);
    }, 360);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [items, mode, fitLoadedWidgetsToContent]);

  // A saved layout skips the startup fit, so apply the content-fit rule to Now playing, Manual controls and Service plan once the
  // fonts are in, and again whenever the set of widgets or the layout mode changes.
  useEffect(() => {
    if (mode === "mobile") return;
    let cancelled = false;
    const timer = window.setTimeout(() => {
      const fontsReady = document.fonts?.ready ?? Promise.resolve();
      void fontsReady.then(() => {
        const activeGrid = gridRef.current;
        if (cancelled || !activeGrid) return;
        let changed = false;
        for (const element of activeGrid.getGridItems()) changed = fitWidgetToContent(activeGrid, element) || changed;
        if (changed) {
          settle(activeGrid);
          saveGridResult();
        }
      });
    }, 400);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [items, mode, saveGridResult, settle]);

  useEffect(() => {
    const grid = gridRef.current;
    if (
      !grid || typeof ResizeObserver === "undefined"
      || typeof MutationObserver === "undefined"
    ) return;

    const timers = new Map<HTMLElement, number>();
    const widths = new Map<HTMLElement, number>();
    const observed = grid.getGridItems().flatMap((element) => {
      const id = element.getAttribute("gs-id") as DashboardItemId | null;
      const target = element.querySelector<HTMLElement>(".widget-autosize-target");
      if (!id || id === "events" || !target) return [];
      widths.set(target, target.getBoundingClientRect().width);
      return [{ element, target }];
    });

    const fit = (element: GridItemHTMLElement, target: HTMLElement) => {
      timers.delete(target);
      const activeGrid = gridRef.current;
      const node = element.gridstackNode;
      // Content-fit widgets follow their content in every mode and for saved layouts too; only mobile keeps its own path.
      if (activeGrid && node && modeRef.current !== "mobile" && CONTENT_FIT[element.getAttribute("gs-id") as DashboardItemId]) {
        if (fitWidgetToContent(activeGrid, element)) {
          settle(activeGrid);
          saveGridResult();
        }
        return;
      }
      if (
        !activeGrid || !node
        || preserveSavedSizing.current.has(modeRef.current)
        || interactingId === element.getAttribute("gs-id")
      ) return;
      const rows = contentRows(target, node);
      if (rows === node.h) return;
      activeGrid.update(element, { h: rows });
      settle(activeGrid);
      if (modeRef.current === "mobile") {
        saveMobileHeightsResult();
      } else {
        saveGridResult();
      }
    };
    const scheduleFit = (
      element: GridItemHTMLElement,
      target: HTMLElement,
      delay = 80,
    ) => {
      const timer = timers.get(target);
      if (timer !== undefined) window.clearTimeout(timer);
      timers.set(target, window.setTimeout(() => fit(element, target), delay));
    };

    const resizeObserver = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const target = entry.target as HTMLElement;
        const observedWidget = observed.find((item) => item.target === target);
        if (!observedWidget) continue;
        const nextWidth = entry.contentRect.width;
        const previousWidth = widths.get(target) ?? nextWidth;
        if (Math.abs(nextWidth - previousWidth) < 1) continue;
        widths.set(target, nextWidth);
        scheduleFit(observedWidget.element, target, 180);
      }
    });
    const mutationObserver = new MutationObserver((mutations) => {
      const changedTargets = new Set(
        mutations.flatMap((mutation) => observed
          .filter(({ target }) => target.contains(mutation.target) && !mutation.target.parentElement?.closest("[data-clock-text]"))
          .map(({ target }) => target)),
      );
      for (const target of changedTargets) {
        const observedWidget = observed.find((item) => item.target === target);
        if (observedWidget) scheduleFit(observedWidget.element, target);
      }
    });
    for (const { target } of observed) resizeObserver.observe(target);
    mutationObserver.observe(gridElement.current!, {
      characterData: true,
      childList: true,
      subtree: true,
    });

    return () => {
      for (const timer of timers.values()) window.clearTimeout(timer);
      resizeObserver.disconnect();
      mutationObserver.disconnect();
    };
    // `shownIds`: a card that is shown again is watched again.
  }, [interactingId, mode, shownIds, saveGridResult, saveMobileHeightsResult, settle]);

  useEffect(() => {
    const grid = gridRef.current;
    if (!grid) return;
    const enabled = editing && mode !== "mobile";
    grid.enableMove(enabled);
    grid.enableResize(enabled);
  }, [editing, mode]);

  const moveItem = useCallback((id: DashboardItemId, offset: -1 | 1) => {
    const current = layoutRef.current;
    const currentMode = modeRef.current;
    if (currentMode === "mobile") {
      const order = [...current.mobileOrder];
      const index = order.indexOf(id);
      const target = index + offset;
      if (index < 0 || target < 0 || target >= order.length) return;
      [order[index], order[target]] = [order[target]!, order[index]!];
      commitLayout({ ...current, mobileOrder: order });
    } else {
      commitLayout({
        ...current,
        [currentMode]: moveDashboardItem(current[currentMode], id, offset),
      });
      window.setTimeout(() => compactGrid(false), 0);
    }
    setAnnouncement(`${DASHBOARD_WIDGETS[id].title} moved ${offset < 0 ? "earlier" : "later"}`);
  }, [commitLayout, compactGrid]);

  const resetLayout = useCallback(() => {
    commitLayout(createDefaultDashboardLayout());
    initialSizingDone.current.delete(modeRef.current);
    preserveSavedSizing.current.delete(modeRef.current);
    setAnnouncement("Dashboard layout reset");
    window.requestAnimationFrame(() => {
      const fontsReady = document.fonts?.ready ?? Promise.resolve();
      void fontsReady.then(() => fitLoadedWidgetsToContent(modeRef.current));
    });
  }, [commitLayout, fitLoadedWidgetsToContent]);

  const toggleEventsHidden = useCallback(() => {
    const current = layoutRef.current;
    const next = !(current.eventsHidden ?? false);
    commitLayout({ ...current, eventsHidden: next });
    setAnnouncement(next ? "Recent event stream hidden" : "Recent event stream shown");
  }, [commitLayout]);

  const toggleTimelineHidden = useCallback(() => {
    const current = layoutRef.current;
    const next = !(current.timelineHidden ?? false);
    commitLayout({ ...current, timelineHidden: next });
    setAnnouncement(next ? "Song timeline hidden" : "Song timeline shown");
  }, [commitLayout]);

  return (
    <section aria-label="Customizable dashboard" className="mt-5">
      <p aria-live="polite" className="sr-only">{announcement}</p>
      <div
        className={`grid-stack stagepilot-dashboard-grid ${editing ? "dashboard-layout-editing" : ""}`}
        data-layout-mode={mode}
        ref={gridElement}
      >
        {items.map((item) => {
          const index = orderedIds.indexOf(item.id);
          const label = DASHBOARD_WIDGETS[item.id].title;
          return (
            <div
              className={`grid-stack-item ${interactingId === item.id ? "dashboard-grid-item-interacting" : ""}`}
              data-testid={`dashboard-widget-${item.id}`}
              key={item.id}
              {...itemAttributes(item)}
            >
              <div className="grid-stack-item-content">
                <DashboardWidgetFrame
                  editing={editing}
                  first={index === 0}
                  id={item.id}
                  label={label}
                  last={index === orderedIds.length - 1}
                  onMove={moveItem}
                >
                  {widgets[item.id]}
                </DashboardWidgetFrame>
              </div>
            </div>
          );
        })}
      </div>
      {canEditLayout && <DashboardLayoutToolbar
        editing={editing}
        eventsHidden={eventsHidden}
        onCompact={() => compactGrid(true)}
        onDone={() => setEditing(false)}
        onEdit={() => setEditing(true)}
        onReset={resetLayout}
        onToggleEventsHidden={toggleEventsHidden}
        onToggleTimelineHidden={toggleTimelineHidden}
        timelineHidden={timelineHidden}
      />}
    </section>
  );
}
