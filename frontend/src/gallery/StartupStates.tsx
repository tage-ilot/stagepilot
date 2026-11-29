import { useEffect, useState } from "react";

import { DEFAULT_EXPECTATIONS, type StartupKind } from "../startup/startupHistory";
import { StartupBar } from "../startup/StartupBar";
import { GALLERY_TIMELINE_IDS, timelineById, timelineInput } from "../startup/startupTimelines";
import { useStartupProgress } from "../startup/useStartupProgress";
import type { SampleState } from "./StateCard";

const SPEEDS: Record<(typeof GALLERY_TIMELINE_IDS)[number], string> = {
  "ready-0.9": "0.9 s",
  "ready-2": "2 s",
  "ready-6.5": "6.5 s",
  "ready-16": "16 s",
  stall: "Stall (never ready)",
  fail: "Fail (after 3 s)",
};

const KINDS: { id: StartupKind; label: string }[] = [
  { id: "normal", label: "Reopening: this device expects 1.2 s" },
  { id: "after-update", label: "After an update: this device expects 6.5 s" },
];

/** A replay stops its clock here: a stall has no end of its own. */
const STOP_AFTER_MS = 60_000;

const seconds = (ms: number) => `${(ms / 1000).toFixed(1)} s`;

/** One run of a timeline on the real bar. A new `key` is a new run (the pacer starts again). */
function Run({ timelineId, kind, reducedMotion }: { timelineId: (typeof GALLERY_TIMELINE_IDS)[number]; kind: StartupKind; reducedMotion: boolean }) {
  const timeline = timelineById(timelineId);
  const [elapsed, setElapsed] = useState(0);
  const input = timelineInput(timeline, elapsed);
  // A fixed expectation: the gallery never reads or writes this browser's real startup history.
  const progress = useStartupProgress(input, { calibration: DEFAULT_EXPECTATIONS[kind], reducedMotion });
  const finished = progress.complete || progress.phase === "failed" || elapsed >= STOP_AFTER_MS;

  useEffect(() => {
    if (finished) return undefined;
    const started = performance.now();
    let frame = window.requestAnimationFrame(function step(now: number) {
      setElapsed(now - started);
      frame = window.requestAnimationFrame(step);
    });
    return () => window.cancelAnimationFrame(frame);
  }, [finished]);

  return (
    <div className="rounded-ds-lg border border-edge bg-surface-950 px-4 pb-5 pt-4 text-center" data-testid="startup-run">
      <p className="select-none font-brand text-5xl leading-none text-ink">StagePilot</p>
      <StartupBar progress={progress} showAtAnyWidth />
      <p className="mt-6 text-lg font-semibold text-ink">{progress.headline}</p>
      <p className="mt-1 text-xs tabular-nums text-ink-muted" data-testid="startup-readout">
        {seconds(Math.min(elapsed, STOP_AFTER_MS))} · {progress.value.toFixed(1)}&nbsp;% · {progress.phase}
      </p>
    </div>
  );
}

/** The picker: how fast the engine is (the timeline), what this device expects, and Replay. */
function StartupReplay({ reducedMotion = false }: { reducedMotion?: boolean }) {
  const [timelineId, setTimelineId] = useState<(typeof GALLERY_TIMELINE_IDS)[number]>("ready-0.9");
  const [kind, setKind] = useState<StartupKind>("normal");
  const [run, setRun] = useState(0);
  const pressed = (on: boolean) =>
    `min-h-9 rounded-ds-lg border px-3 text-sm ${on ? "border-ink bg-surface-900 text-ink" : "border-edge text-ink-body can-hover:border-ink-muted"}`;
  const choose = (apply: () => void) => {
    apply();
    setRun((current) => current + 1);
  };
  return (
    <div className="space-y-3">
      <div aria-label="How long the engine takes" className="flex flex-wrap gap-2" role="group">
        {GALLERY_TIMELINE_IDS.map((id) => (
          <button aria-pressed={timelineId === id} className={pressed(timelineId === id)} key={id} onClick={() => choose(() => setTimelineId(id))} type="button">
            {SPEEDS[id]}
          </button>
        ))}
      </div>
      <div aria-label="What this device expects" className="flex flex-wrap gap-2" role="group">
        {KINDS.map((item) => (
          <button aria-pressed={kind === item.id} className={pressed(kind === item.id)} key={item.id} onClick={() => choose(() => setKind(item.id))} type="button">
            {item.label}
          </button>
        ))}
        <button className={pressed(false)} onClick={() => setRun((current) => current + 1)} type="button">
          Replay
        </button>
      </div>
      <Run key={`${run}-${timelineId}-${kind}-${reducedMotion}`} kind={kind} reducedMotion={reducedMotion} timelineId={timelineId} />
    </div>
  );
}

export const startupStates: SampleState[] = [
  {
    id: "replay",
    label: "Startup bar: replay a startup",
    look: "The real loading bar, on the real clock. Pick how long the engine takes (0.9 s is a normal reopen, 6.5 s the first start after an update, 16 s the old slow engine, Stall never gets ready, Fail stops after 3 s) and what this device expects (it paces the bar to what it did last time). Look for: a bar that always moves, never backwards, speeds up when the engine is early, slows to a crawl (and turns red after twice the expected time, at least 8 s) when it is late, and reaches 100 only after the app has loaded. Replay starts it again. Made-up timings; your real startup history is not touched.",
    render: () => <StartupReplay />,
  },
  {
    id: "replay-reduced",
    label: "Startup bar: reduced motion",
    look: "The same replay with reduced motion: the bar steps every 200 ms instead of gliding.",
    render: () => <StartupReplay reducedMotion />,
  },
];
