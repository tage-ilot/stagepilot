import type { StartupPhase } from "./startupProgress";

/**
 * The pacing model of the startup bar (build item 14, 2026-11-28).
 *
 * The bar is "mostly accurate but smooth from 0 to 100". The real events (backend ready, dashboard connected, application state
 * loaded) say WHERE the app is; what this device did on its last startups (see `startupHistory.ts`) says how long each part usually
 * takes, so the bar moves at the pace the device is expected to need and never waits for an event to move at all.
 *
 *   target(t)  a monotonic curve built from the real phase events and the expected duration of each phase;
 *   follower   a velocity-limited, eased follower (`MAX_STEP_PER_FRAME` % per frame at 60 Hz, scaled by the frame time) that draws
 *              the target, so a jump of the target (an event that arrives early) is run, never jumped, and a late event slows the
 *              bar to a crawl that stops at the phase ceiling.
 *
 * The bar reaches 100 only after the real application state has loaded (phase `preparing-dashboard`).
 * The class is pure (time comes in as an argument), so the tests and the gallery drive it with a fake clock.
 */

/** The most the bar may move in one animation frame at 60 Hz, in percent; scaled by the frame time for other frame lengths. */
export const STARTUP_MAX_STEP_PER_FRAME = 2.5;
const FRAME_MS = 1000 / 60;
const MAX_RATE = STARTUP_MAX_STEP_PER_FRAME / FRAME_MS; // percent per millisecond

/** Where the bar is when the event of the stage is expected, and the line it may never pass while that event is missing. */
const STAGE_LEVEL = [45, 78, 92] as const;
const STAGE_CEILING = [80, 90, 97] as const;
/** How slowly a late stage crawls toward its ceiling (milliseconds; never shorter than the stage's own expected length). */
const STAGE_CRAWL_MS = [6_000, 3_000, 2_500] as const;
/** The least a stage is given, so a device that was always instant still gets a visible ramp. */
const MIN_STAGE_MS = 120;

const FOLLOW_MS = 260; // how soon the bar closes the gap to its target
const ACCELERATION_MS = 140; // how soon the bar's speed follows the speed it wants (the ease in and out)
const MAX_FRAME_MS = 250; // a frame longer than this (a hidden tab, a stalled webview) counts as this long
const END_OVERSHOOT = 40; // the end ramp aims past 100 so it arrives instead of fading in forever
/** Even when everything is ready at once the bar is on screen about this long (and never less than `MIN_END_RAMP_MS` at the end). */
export const STARTUP_MIN_VISIBLE_RAMP_MS = 900;
const MIN_END_RAMP_MS = 250;
const MAX_END_RAMP_MS = 500;

export const STARTUP_PROGRESS_MINIMUM = 1;

/** How long this device is expected to need, from the first React frame, to see each event (milliseconds). */
export interface StartupExpectation {
  backendReadyMs: number;
  connectedMs: number;
  stateLoadedMs: number;
}

/** What the pacer saw this time, for the history: the time of each event from the first frame (null: that phase was skipped). */
export interface ObservedStartup {
  backendReadyMs: number | null;
  connectedMs: number | null;
  stateLoadedMs: number | null;
}

type Stage = 0 | 1 | 2 | 3;

const stageOfPhase = (phase: StartupPhase): Stage => {
  switch (phase) {
    case "backend-ready":
      return 1;
    case "loading-state":
      return 2;
    case "preparing-dashboard":
    case "complete":
      return 3;
    default:
      return 0;
  }
};

/** Slow means twice what this device expects, and never under 8 s (DESIGN.md 7.2). */
export const slowStartupThresholdMs = (expectation: StartupExpectation): number =>
  Math.max(8_000, 2 * expectation.stateLoadedMs);

export class StartupPacer {
  private readonly lengths: [number, number, number];
  private value = STARTUP_PROGRESS_MINIMUM;
  private speed = 0; // percent per millisecond
  private startedAt: number | null = null;
  private lastAt = 0;
  private stage: Stage = 0;
  private stageAt = 0;
  private stageFrom = STARTUP_PROGRESS_MINIMUM;
  private lastTarget = STARTUP_PROGRESS_MINIMUM;
  private frozen = false;
  private endRate = MAX_RATE;
  private readonly observed: ObservedStartup = { backendReadyMs: null, connectedMs: null, stateLoadedMs: null };

  constructor(expectation: StartupExpectation) {
    const ready = Math.max(MIN_STAGE_MS, expectation.backendReadyMs);
    const connected = Math.max(ready + MIN_STAGE_MS, expectation.connectedMs);
    const loaded = Math.max(connected + MIN_STAGE_MS, expectation.stateLoadedMs);
    this.lengths = [ready, connected - ready, loaded - connected];
  }

  /** The value now, without moving time. */
  get current(): number {
    return this.value;
  }

  get observedStartup(): ObservedStartup {
    return { ...this.observed };
  }

  /** Time of the first update, from the caller's clock (null before the first frame). */
  get startedAtMs(): number | null {
    return this.startedAt;
  }

  /**
   * Moves to `now` (milliseconds, any clock that only grows) with the phase the app is in, and returns the value to draw.
   * Never lower than before; never 100 unless the phase has reached `preparing-dashboard`.
   */
  update(clock: number, phase: StartupPhase): number {
    const now = Number.isFinite(clock) ? clock : this.lastAt;
    if (this.startedAt === null) {
      this.startedAt = now;
      this.lastAt = now;
      this.stageAt = now;
    }
    const dt = Math.min(MAX_FRAME_MS, Math.max(0, now - this.lastAt));
    this.lastAt = now;

    if (phase === "failed") {
      // A confirmed failure freezes the bar where it is (section 7.2); a retry resumes from there.
      this.frozen = true;
      this.speed = 0;
      return this.value;
    }
    const wanted = stageOfPhase(phase);
    if (this.frozen) {
      this.frozen = false;
      this.enter(wanted, now);
    } else if (wanted > this.stage) {
      this.enter(wanted, now);
    }
    this.note(now, phase);

    if (this.stage === 3) return this.finish(dt);
    if (dt <= 0) return this.value;

    const target = this.pathAt(now);
    this.lastTarget = target;
    return this.follow(Math.min(target, STAGE_CEILING[this.stage]), dt, MAX_RATE);
  }

  private note(now: number, phase: StartupPhase): void {
    const started = this.startedAt ?? now;
    const at = Math.max(0, now - started);
    // The history stores the first time each stage was seen, from the first frame.
    if (phase === "backend-ready" && this.observed.backendReadyMs === null) this.observed.backendReadyMs = at;
    if (phase === "loading-state" && this.observed.connectedMs === null) this.observed.connectedMs = at;
    if ((phase === "preparing-dashboard" || phase === "complete") && this.observed.stateLoadedMs === null) {
      this.observed.stateLoadedMs = at;
    }
  }

  private enter(stage: Stage, now: number): void {
    this.stage = stage;
    this.stageAt = now;
    if (stage === 3) {
      // How fast the end may run: at once, but not so fast that the whole bar is shorter than `STARTUP_MIN_VISIBLE_RAMP_MS`.
      const started = this.startedAt ?? now;
      const ramp = Math.min(
        MAX_END_RAMP_MS,
        Math.max(MIN_END_RAMP_MS, started + STARTUP_MIN_VISIBLE_RAMP_MS - now),
      );
      // The speed starts from what the bar already runs at, so a short ramp is 15 % faster than its line to make up the easing.
      this.endRate = Math.min(MAX_RATE, Math.max(0.02, ((100 - this.value) / ramp) * 1.15));
      return;
    }
    // The stage starts where the bar is, and never under the level the previous event stands for (an early event runs the bar up).
    const floor = stage === 0 ? STARTUP_PROGRESS_MINIMUM : STAGE_LEVEL[stage - 1] ?? STARTUP_PROGRESS_MINIMUM;
    this.stageFrom = Math.max(this.value, this.lastTarget, floor);
  }

  /** The line the bar is drawn toward while stage `this.stage` is waiting for its event. */
  private pathAt(now: number): number {
    const stage = this.stage as 0 | 1 | 2;
    const x = Math.max(0, now - this.stageAt);
    const level = STAGE_LEVEL[stage];
    const ceiling = STAGE_CEILING[stage];
    const length = this.lengths[stage];
    const crawl = Math.max(STAGE_CRAWL_MS[stage], length);
    const from = Math.min(this.stageFrom, ceiling);
    if (from < level) {
      if (x < length) return from + ((level - from) * x) / length;
      return level + (ceiling - level) * (1 - Math.exp(-(x - length) / crawl));
    }
    return from + (ceiling - from) * (1 - Math.exp(-x / crawl));
  }

  private follow(target: number, dt: number, rateCap: number): number {
    const gap = Math.max(0, target - this.value);
    const wanted = Math.min(rateCap, gap / FOLLOW_MS);
    this.speed += (wanted - this.speed) * (1 - Math.exp(-dt / ACCELERATION_MS));
    const step = Math.min(this.speed, rateCap) * dt;
    this.value = Math.max(this.value, Math.min(target, this.value + step));
    return this.value;
  }

  private finish(dt: number): number {
    if (dt > 0) {
      this.lastTarget = 100;
      this.follow(100 + END_OVERSHOOT, dt, this.endRate);
      if (this.value >= 100) this.value = 100;
    }
    return this.value;
  }
}
