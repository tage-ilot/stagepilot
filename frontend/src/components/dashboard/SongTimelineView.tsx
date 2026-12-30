import { memo, useId, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type MouseEvent, type ReactNode } from "react";

import type { ApplicationState, SongTimelineSummary, SongWaveform } from "../../types";
import { usePersistedFlag } from "../../hooks/usePersistedFlag";
import { stoppedPosition } from "../../lib/songClock";
import { arrangementBlocks, blockLabel, canvasMeasure, waveformPath } from "../lightingSongMap";
import { Button, Panel } from "../ui";
import { bigLightChanges, clock, inspectTime, LIGHT_LANE_LABEL, nextChanges, rulerTicks } from "./songTimelineWords";
import "./dashboardTimeline.css";

const VIEWBOX = "0 0 2400 100"; // same box as waveformPath
const AXIS = 2400;
const percent = (fraction: number) => `${fraction * 100}%`;
const atX = (at: number, length: number) => at / length * AXIS;

/** These shapes never see elapsed time or inspection position. The playhead and the played tint only update styles. */
const Strips = memo(function Strips({ summary, waveform, width, slidesOn, lightsOn }: {
  summary: SongTimelineSummary;
  waveform: SongWaveform | null;
  width: number;
  slidesOn: boolean;
  lightsOn: boolean;
}) {
  const id = useId();
  const { length_seconds: length, sections, slides, lights } = summary;
  const blocks = useMemo(() => arrangementBlocks(sections, length), [sections, length]);
  const shape = useMemo(() => waveform ? waveformPath(waveform, length) : null, [waveform, length]);
  const measure = useMemo(() => canvasMeasure("600 12px Geist Variable, sans-serif"), []);
  const ticks = rulerTicks(length, width);
  return (
    <>
      {blocks.length > 0 && <div className="relative h-7" data-testid="timeline-sections">
        {blocks.map((block) => (
          <span className="song-map-seg song-timeline-section rounded-ds-sm font-semibold" key={block.index} data-section-index={block.index}
            style={{ "--c": block.color, left: percent(block.leftPct / 100), width: percent(block.widthPct / 100) } as CSSProperties}>
            {blockLabel(block.abbreviation, block.widthPct / 100 * width - 1, measure)}
          </span>
        ))}
      </div>}
      {shape && <svg className="song-timeline-wave mt-1.5 w-full text-ink-muted" data-testid="timeline-waveform" viewBox={VIEWBOX} preserveAspectRatio="none">
        <path d={shape} fill="currentColor" opacity="0.42" />
        <path className="song-timeline-played" d={shape} fill="currentColor" />
      </svg>}
      {slidesOn && slides.length > 0 && <svg className="mt-1.5 block h-4 w-full rounded-ds-sm bg-ink/5 text-integration-presentation" data-testid="timeline-slides" viewBox={VIEWBOX} preserveAspectRatio="none">
        <defs><linearGradient id={id}><stop offset="0" stopColor="currentColor" /><stop offset="1" stopColor="currentColor" stopOpacity="0.14" /></linearGradient></defs>
        {slides.map((slide, i) => (
          <rect key={i} x={atX(slide.at_seconds, length)} height="100" width={atX((slides[i + 1]?.at_seconds ?? length) - slide.at_seconds, length)} fill={`url(#${id})`} />
        ))}
      </svg>}
      {lightsOn && lights && <svg className="mt-1 block h-4 w-full rounded-ds-sm bg-ink/5 text-integration-lighting" data-testid="timeline-lights" viewBox={VIEWBOX} preserveAspectRatio="none">
        {lights.heat.map((heat, i) => heat > 0 && (
          <rect key={i} x={atX(i * lights.bin_seconds, length)} height="100" width={atX(Math.min(length - i * lights.bin_seconds, lights.bin_seconds), length)} fill="currentColor" opacity={0.16 + 0.84 * (heat / 100) ** 1.4} />
        ))}
      </svg>}
      <div className="relative mt-1.5 h-4 font-mono text-type-micro tabular-nums text-ink-muted" data-testid="timeline-ruler">
        {ticks.map((t, i) => <span key={t} className={`absolute whitespace-nowrap ${i === 0 ? "" : i === ticks.length - 1 ? "-translate-x-full" : "-translate-x-1/2"}`} style={{ left: percent(t / length) }}>{clock(t)}</span>)}
      </div>
    </>
  );
});

interface ViewProps {
  summary: SongTimelineSummary;
  title: string;
  status: string;
  waveform: SongWaveform | null;
  select?: ReactNode;
  timer?: ApplicationState["timer"];
  silent?: boolean;
}

export function SongTimelineView({ summary, title, status, waveform, select, timer, silent }: ViewProps) {
  const [slidesOn, showSlides] = usePersistedFlag("stagepilot.dashboard.timeline.slides", true);
  const [lightsOn, showLights] = usePersistedFlag("stagepilot.dashboard.timeline.lights", true);
  const [inspection, inspect] = useState<number | null>(null);
  const [width, setWidth] = useState(0);
  const track = useRef<HTMLDivElement>(null);
  const time = useRef<HTMLSpanElement>(null);
  const next = useRef<HTMLSpanElement>(null);
  const active = useRef<number>(0);
  const uid = useId();
  const length = summary.length_seconds;
  const big = useMemo(() => bigLightChanges(summary), [summary]);
  const countdownSlides = slidesOn && summary.slides.length > 0;
  const countdownLights = lightsOn && Boolean(summary.lights);

  useLayoutEffect(() => {
    const node = track.current;
    if (!node) return;
    const measure = () => setWidth(node.getBoundingClientRect().width);
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, []);

  // A stopped song keeps the place it was stopped at.
  const runs = timer?.status === "running";
  const base = timer ? runs ? timer.position_seconds ?? 0 : stoppedPosition(timer, length) : 0;
  const start = runs ? timer.started_at : null;
  useLayoutEffect(() => {
    const node = track.current;
    if (!node) return;
    const reduced = window.matchMedia?.("(prefers-reduced-motion: reduce)");
    const started = start ? Date.parse(start) : Number.NaN;
    let frame = 0;
    let lastDraw = -Infinity;
    let lastLineAt = -1;
    let text = "";
    let coming = "";
    let section: Element | null = null;
    // Only this little overlay changes each frame. Neither the React tree nor the strip paths are patched by the timer.
    const paint = (now: number) => {
      if (!Number.isNaN(started) && !silent && (!reduced?.matches || now - lastDraw >= 1000)) {
        active.current = Math.max(0, Math.min(length, base + Math.max(0, Date.now() - started) / 1000));
        lastDraw = now;
      } else if (Number.isNaN(started)) active.current = Math.max(0, Math.min(length, base));
      const at = active.current;
      node.style.setProperty("--played", percent(at / length));
      // Stopped, the Now playing card rounds to the nearest second: the two must read the same.
      const label = `${clock(Number.isNaN(started) ? Math.round(at) : at)} / ${clock(length)}`;
      if (time.current && text !== label) time.current.textContent = text = label;
      const tenth = Math.floor(at * 10);
      if (lastLineAt !== tenth) {
        lastLineAt = tenth;
        const index = summary.sections.findIndex(({ start, end }) => start <= at && at < end);
        const inView = start && (index >= 0) ? node.querySelector(`[data-section-index="${index}"]`) : null;
        if (inView !== section) {
          section?.removeAttribute("data-playing");
          inView?.setAttribute("data-playing", "");
          section = inView;
        }
        const line = nextChanges(at, summary.slides, big, countdownSlides, countdownLights);
        if (next.current && (coming !== line || next.current.textContent !== line)) next.current.textContent = coming = line;
      }
      if (!Number.isNaN(started) && !silent && at < length) frame = window.requestAnimationFrame(paint);
    };
    paint(0);
    return () => { window.cancelAnimationFrame(frame); section?.removeAttribute("data-playing"); };
  }, [base, start, silent, length, summary.slides, summary.sections, big, countdownSlides, countdownLights]);

  const fromPointer = (event: MouseEvent<HTMLDivElement>) => {
    const bounds = event.currentTarget.getBoundingClientRect();
    if (bounds.width > 0) inspect(Math.max(0, Math.min(length, (event.clientX - bounds.left) / bounds.width * length)));
  };
  const inspected = inspection === null ? null : Math.min(inspection, length);
  const spoken = inspected === null ? undefined : inspectTime(summary, inspected);

  return (
    <Panel aria-label="Song timeline" className="song-timeline-card h-full min-w-0 text-ink-body">
      <div className="song-timeline-head flex min-w-0 flex-wrap items-center justify-between gap-x-4 gap-y-2">
        <div className="min-w-0">
          <p className="text-type-kicker text-ink-muted">Song timeline · {status}</p>
          <h2 className="mt-1 text-type-h2 font-bold leading-tight text-ink [overflow-wrap:anywhere]">{title}</h2>
        </div>
        <div className="song-timeline-controls flex min-w-0 flex-wrap items-center gap-2">
          {select}
          <span ref={time} data-clock-text className="whitespace-nowrap font-mono text-type-body-md tabular-nums" aria-label="Elapsed and song length">{`00:00 / ${clock(length)}`}</span>
          <div className="flex gap-1.5">
            <Button aria-pressed={slidesOn} onClick={() => showSlides(!slidesOn)} className={!slidesOn ? "opacity-60" : undefined}>
              <span aria-hidden="true" className="mr-1.5 h-2 w-3 rounded-ds-sm bg-integration-presentation" /> Slides
            </Button>
            <Button aria-pressed={lightsOn} onClick={() => showLights(!lightsOn)} className={!lightsOn ? "opacity-60" : undefined}>
              <span aria-hidden="true" className="mr-1.5 h-2 w-3 rounded-ds-sm bg-integration-lighting" /> {LIGHT_LANE_LABEL}
            </Button>
          </div>
        </div>
      </div>
      <div className="song-timeline-track mt-3 cursor-crosshair rounded-ds-sm outline-offset-4 focus-visible:outline focus-visible:outline-2 focus-visible:outline-info" ref={track}
        role="slider" aria-label="Inspect song timeline" aria-describedby={`${uid}-hint`} tabIndex={0} aria-valuemin={0} aria-valuemax={length}
        aria-valuenow={inspected ?? 0} aria-valuetext={spoken ?? inspectTime(summary, 0)}
        onFocus={() => inspect(active.current)} onBlur={() => inspect(null)}
        onClick={fromPointer} onPointerMove={(event) => { if (event.pointerType !== "touch") fromPointer(event); }}
        onPointerLeave={(event) => { if (event.pointerType !== "touch") inspect(null); }}
        onPointerCancel={() => inspect(null)}
        onKeyDown={(event) => {
          if (event.key === "Escape") return inspect(null);
          const at = inspected ?? active.current;
          const step = event.shiftKey ? 10 : 1;
          const to = { Home: 0, End: length, ArrowLeft: at - step, ArrowDown: at - step, ArrowRight: at + step, ArrowUp: at + step, PageUp: at + 10, PageDown: at - 10 }[event.key];
          if (to === undefined) return;
          event.preventDefault();
          inspect(Math.max(0, Math.min(length, to)));
        }}>
        <div aria-hidden="true">
          <Strips summary={summary} waveform={waveform} width={width} slidesOn={slidesOn} lightsOn={lightsOn} />
          {inspected !== null && <span className="song-timeline-cursor bg-ink/55" style={{ left: percent(inspected / length) }} />}
          <span className="song-timeline-cursor song-timeline-playhead bg-info" data-testid="timeline-playhead" />
        </div>
      </div>
      <p className="sr-only" id={`${uid}-hint`}>Use the arrow keys to look along the song. This does not change playback.</p>
      {slidesOn && summary.slides_reason && <p className="mt-1.5 text-type-body-sm text-ink-muted">Slides: {summary.slides_reason}</p>}
      {lightsOn && summary.lights_reason && <p className="mt-1.5 text-type-body-sm text-ink-muted">{LIGHT_LANE_LABEL}: {summary.lights_reason}</p>}
      <p className="mt-2 min-h-5 text-type-body-sm tabular-nums" data-testid="timeline-readout">
        <span ref={next} data-clock-text hidden={inspected !== null} />
        {spoken && <span>{spoken}</span>}
      </p>
    </Panel>
  );
}
