import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  addStartup,
  DEFAULT_EXPECTATIONS,
  expectedStartup,
  HISTORY_LENGTH,
  readStartupHistory,
  recordFromObserved,
  saveStartupHistory,
  startupKind,
  STARTUP_HISTORY_KEY,
  type StartupHistory,
  type StartupRecord,
} from "./startupHistory";

const empty = (): StartupHistory => ({ version: null, normal: [], "after-update": [] });

describe("what this device did on its last startups", () => {
  beforeEach(() => window.localStorage.clear());
  afterEach(() => vi.restoreAllMocks());

  it("calls the first start and the first start of a new version after-update, and reopening normal", () => {
    expect(startupKind(empty(), "2.46.0")).toBe("after-update");
    const done = addStartup(empty(), "after-update", [3000, 3500, 4000], "2.46.0");
    expect(startupKind(done, "2.46.0")).toBe("normal");
    expect(startupKind(done, "2.47.0")).toBe("after-update");
  });

  it("starts from the defaults (about 1.2 s reopening, 6.5 s after an update)", () => {
    expect(expectedStartup(empty(), "normal").stateLoadedMs).toBe(1_200);
    expect(expectedStartup(empty(), "after-update").stateLoadedMs).toBe(6_500);
  });

  it("keeps only the last five startups of each kind, and kinds apart", () => {
    let history = empty();
    for (let index = 1; index <= 9; index += 1) {
      history = addStartup(history, "normal", [index * 100, index * 100 + 50, index * 100 + 100], "1");
    }
    history = addStartup(history, "after-update", [5000, 5500, 6000], "1");
    expect(history.normal).toHaveLength(HISTORY_LENGTH);
    expect(history.normal[0]).toEqual([500, 550, 600]);
    expect(history["after-update"]).toHaveLength(1);
    saveStartupHistory(history);
    expect(readStartupHistory()).toEqual(history);
    expect(window.localStorage.getItem(STARTUP_HISTORY_KEY)?.length ?? 0).toBeLessThan(400);
  });

  it("paces to the median of the last startups, and one odd start does not decide the next", () => {
    const history = addStartup(empty(), "normal", [300, 400, 700], "1");
    const one = expectedStartup(history, "normal");
    expect(one.stateLoadedMs).toBeGreaterThan(700); // between this start (700) and the default (1200)
    expect(one.stateLoadedMs).toBeLessThan(1_200);
    let many = empty();
    for (const total of [800, 820, 5_000, 790, 810]) {
      many = addStartup(many, "normal", [total / 2, total * 0.75, total], "1");
    }
    expect(expectedStartup(many, "normal").stateLoadedMs).toBe(810);
  });

  it("survives garbage, wrong shapes and blocked storage", () => {
    for (const raw of [
      "not json",
      "null",
      "[]",
      "42",
      '{"version":7,"normal":"x","after-update":{"a":1}}',
      '{"normal":[[1,2],["a","b","c"],[-1,5,5],[0,0,0],[1e12,1e12,1e12],null,5,[NaN,1,2]]}',
      `{"version":"${"x".repeat(500)}"}`,
    ]) {
      window.localStorage.setItem(STARTUP_HISTORY_KEY, raw);
      const history = readStartupHistory();
      expect(history.normal.length).toBeLessThanOrEqual(HISTORY_LENGTH);
      const expected = expectedStartup(history, "normal");
      expect(Number.isFinite(expected.stateLoadedMs)).toBe(true);
      expect(expected.backendReadyMs).toBeGreaterThan(0);
      expect(expected.backendReadyMs).toBeLessThanOrEqual(expected.connectedMs);
      expect(expected.connectedMs).toBeLessThanOrEqual(expected.stateLoadedMs);
    }
    window.localStorage.setItem(STARTUP_HISTORY_KEY, '{"normal":[[900,200,500],' + "[1,2,3],".repeat(40) + "[1,2,3]]}");
    const sorted = readStartupHistory().normal;
    expect(sorted.length).toBe(HISTORY_LENGTH);
    for (const record of sorted) expect([...record]).toEqual([...record].sort((a, b) => a - b));

    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("blocked");
    });
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("full");
    });
    expect(readStartupHistory()).toEqual(empty());
    expect(() => saveStartupHistory(empty())).not.toThrow();
  });

  it("turns what the pacer saw into one record, filling skipped phases, and refuses a startup without a loaded state", () => {
    expect(recordFromObserved({ backendReadyMs: 400, connectedMs: 700, stateLoadedMs: 900 })).toEqual([400, 700, 900]);
    expect(recordFromObserved({ backendReadyMs: null, connectedMs: null, stateLoadedMs: 900 })).toEqual([900, 900, 900]);
    expect(recordFromObserved({ backendReadyMs: 400, connectedMs: null, stateLoadedMs: 900 })).toEqual([400, 900, 900] as StartupRecord);
    expect(recordFromObserved({ backendReadyMs: 400, connectedMs: 700, stateLoadedMs: null })).toBeNull();
    expect(recordFromObserved({ backendReadyMs: 0, connectedMs: 0, stateLoadedMs: 0 })).toBeNull();
    expect(DEFAULT_EXPECTATIONS.normal.stateLoadedMs).toBeLessThan(DEFAULT_EXPECTATIONS["after-update"].stateLoadedMs);
  });
});
