import { useEffect, useRef } from "react";

import { songClock, stoppedPosition } from "../../lib/songClock";
import type { ApplicationState, SongTimelineSummary } from "../../types";
import { Panel } from "../ui";
import { clock } from "./songTimelineWords";

interface LineProps {
  title?: string;
  status: string;
  summary: SongTimelineSummary | null;
  /** What to say instead of the clock while there is no timeline. */
  message: string;
  timer?: ApplicationState["timer"];
  silent?: boolean;
}

/** The collapsed card: one line with the song, the section it is in and the clock. */
export function SongTimelineLine({ title, status, summary, message, timer, silent }: LineProps) {
  const section = useRef<HTMLSpanElement>(null);
  const time = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    if (!summary) return;
    const length = summary.length_seconds;
    const paint = () => {
      const runs = timer?.status === "running";
      const at = !timer ? 0 : runs ? songClock(timer, { duration_seconds: length }, Date.now()).elapsed : stoppedPosition(timer, length);
      const label = `${clock(runs ? at : Math.round(at))} / ${clock(length)}`;
      const name = timer ? summary.sections.find(({ start, end }) => start <= at && at < end)?.name ?? "" : "";
      if (time.current && time.current.textContent !== label) time.current.textContent = label;
      if (section.current && section.current.textContent !== name) section.current.textContent = name;
    };
    paint();
    if (timer?.status !== "running" || silent) return;
    const every = window.setInterval(paint, 250);
    return () => window.clearInterval(every);
  }, [summary, timer, silent]);
  return (
    <Panel aria-label="Song timeline" className="song-timeline-card h-full min-w-0 !py-0 text-ink-body">
      <div className="song-timeline-head flex h-full min-h-8 min-w-0 items-center gap-3 whitespace-nowrap coarse:min-h-ds-touch-target">
        <p className="song-timeline-line-kicker shrink-0 text-type-kicker text-ink-muted">Song timeline{status && ` · ${status}`}</p>
        {title && <h2 className="min-w-0 truncate text-type-body-md font-bold text-ink" title={title}>{title}</h2>}
        {summary
          ? <>
              <span ref={section} data-clock-text className="song-timeline-line-section min-w-0 shrink-[2] truncate text-type-body-sm text-ink-muted" data-testid="timeline-line-section" />
              <span ref={time} data-clock-text className="ml-auto shrink-0 font-mono text-type-body-sm tabular-nums" aria-label="Elapsed and song length" />
            </>
          : <span className="min-w-0 truncate text-type-body-sm text-ink-muted">{message}</span>}
      </div>
    </Panel>
  );
}
