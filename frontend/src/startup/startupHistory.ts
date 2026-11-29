import type { ObservedStartup, StartupExpectation } from "./startupPacer";

/**
 * What this device did on its last startups, kept in localStorage so the loading bar can pace itself to it (build item 14).
 *
 * Two kinds are kept apart: `normal` (the app is the same version as last time: just reopening it) and `after-update` (the version
 * changed since the last completed startup, or there was none: the first start after a download or an update, which also sets up
 * the keychain and the lights, so it takes longer). Each keeps its last `HISTORY_LENGTH` real startups. Nothing here ever throws:
 * storage that is missing, full, blocked or full of garbage means "use the defaults".
 */

export type StartupKind = "normal" | "after-update";

export const STARTUP_HISTORY_KEY = "stagepilot.startup-timing.v1";
export const HISTORY_LENGTH = 5;
/** A startup longer than this is not a startup to learn from (a sleeping laptop, a hung disk). */
const LONGEST_RECORDED_MS = 90_000;
const SHORTEST_EXPECTED_MS = 400;

/** The expected times when this device has no history yet: about 1.2 s reopening, 6.5 s after an update (iMac backend log, 2026-11-28). */
export const DEFAULT_EXPECTATIONS: Readonly<Record<StartupKind, StartupExpectation>> = {
  normal: { backendReadyMs: 500, connectedMs: 850, stateLoadedMs: 1_200 },
  "after-update": { backendReadyMs: 5_600, connectedMs: 6_100, stateLoadedMs: 6_500 },
};

/** One real startup: the times (ms from the first frame) of backend ready, dashboard connected and state loaded. */
export type StartupRecord = [number, number, number];

export interface StartupHistory {
  /** The app version of the last completed startup (null: none yet). */
  version: string | null;
  normal: StartupRecord[];
  "after-update": StartupRecord[];
}

const emptyHistory = (): StartupHistory => ({ version: null, normal: [], "after-update": [] });

const isTime = (value: unknown): value is number =>
  typeof value === "number" && Number.isFinite(value) && value > 0 && value <= LONGEST_RECORDED_MS;

const cleanRecords = (value: unknown): StartupRecord[] => {
  if (!Array.isArray(value)) return [];
  const records: StartupRecord[] = [];
  for (const item of value) {
    if (!Array.isArray(item) || item.length !== 3) continue;
    const [a, b, c] = item as unknown[];
    if (!isTime(a) || !isTime(b) || !isTime(c)) continue;
    const [first, second, third] = [a, b, c].sort((x, y) => x - y);
    records.push([first ?? a, second ?? b, third ?? c]);
  }
  return records.slice(-HISTORY_LENGTH);
};

const storage = (): Storage | null => {
  try {
    return typeof window !== "undefined" ? window.localStorage : null;
  } catch {
    return null;
  }
};

export const readStartupHistory = (): StartupHistory => {
  try {
    const raw = storage()?.getItem(STARTUP_HISTORY_KEY);
    if (!raw) return emptyHistory();
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return emptyHistory();
    const source = parsed as Record<string, unknown>;
    return {
      version: typeof source.version === "string" && source.version.length <= 64 ? source.version : null,
      normal: cleanRecords(source.normal),
      "after-update": cleanRecords(source["after-update"]),
    };
  } catch {
    return emptyHistory();
  }
};

/** The first start after an update (or ever) is `after-update`; reopening the same version is `normal`. */
export const startupKind = (history: StartupHistory, appVersion: string): StartupKind =>
  history.version === appVersion ? "normal" : "after-update";

const median = (values: number[]): number => {
  const sorted = [...values].sort((x, y) => x - y);
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 1 ? (sorted[middle] ?? 0) : ((sorted[middle - 1] ?? 0) + (sorted[middle] ?? 0)) / 2;
};

/**
 * What to expect: the median of this device's recent startups of this kind. With fewer than three, the defaults count as one more
 * startup, so a single odd start does not decide the next one.
 */
export const expectedStartup = (history: StartupHistory, kind: StartupKind): StartupExpectation => {
  const defaults = DEFAULT_EXPECTATIONS[kind];
  const records = history[kind];
  if (records.length === 0) return { ...defaults };
  const all: StartupRecord[] =
    records.length >= 3
      ? records
      : [...records, [defaults.backendReadyMs, defaults.connectedMs, defaults.stateLoadedMs]];
  const backendReadyMs = Math.max(SHORTEST_EXPECTED_MS / 3, median(all.map((record) => record[0])));
  const connectedMs = Math.max(backendReadyMs, median(all.map((record) => record[1])));
  const stateLoadedMs = Math.max(SHORTEST_EXPECTED_MS, connectedMs, median(all.map((record) => record[2])));
  return { backendReadyMs, connectedMs, stateLoadedMs };
};

/** A skipped phase (the browser has no engine phase) takes the next known time, so the three always grow. */
export const recordFromObserved = (observed: ObservedStartup): StartupRecord | null => {
  const { stateLoadedMs } = observed;
  // No state load to speak of (a reload of a page that already had its state) is not a startup to learn from.
  if (stateLoadedMs === null || stateLoadedMs < 50) return null;
  const connected = observed.connectedMs ?? stateLoadedMs;
  const ready = observed.backendReadyMs ?? connected;
  const record: StartupRecord = [ready, connected, stateLoadedMs];
  // A zero is not a startup; give it the smallest time the validator accepts.
  const fixed = record.map((value) => Math.max(1, Math.round(value))) as StartupRecord;
  return fixed.every(isTime) ? fixed : null;
};

/** Adds one completed startup of `kind`, keeps only the last `HISTORY_LENGTH`, and remembers `appVersion` as the last one run. */
export const addStartup = (
  history: StartupHistory,
  kind: StartupKind,
  record: StartupRecord,
  appVersion: string,
): StartupHistory => ({
  ...history,
  version: appVersion,
  [kind]: [...history[kind], record].slice(-HISTORY_LENGTH),
});

export const saveStartupHistory = (history: StartupHistory): void => {
  try {
    storage()?.setItem(STARTUP_HISTORY_KEY, JSON.stringify(history));
  } catch {
    // Storage full or blocked: the next start uses the defaults.
  }
};

declare const __APP_VERSION__: string | undefined;

/** The version this page was built for (stamped in by vite); "unknown" in tests and in the gallery. */
export const appVersion = (): string => (typeof __APP_VERSION__ === "string" && __APP_VERSION__ ? __APP_VERSION__ : "unknown");
