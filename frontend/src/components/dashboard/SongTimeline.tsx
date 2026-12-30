import { memo, useEffect, useState, type ReactNode } from "react";

import { getSongTimeline } from "../../api";
import { usePersistedFlag } from "../../hooks/usePersistedFlag";
import { useSongWaveform } from "../../hooks/useSongWaveform";
import type { ApplicationState, ServicePlan, Song, SongTimelineSummary } from "../../types";
import { cx, Panel, Select } from "../ui";
import { SongTimelineLine } from "./SongTimelineLine";
import { SongTimelineView } from "./SongTimelineView";

interface SongTimelineProps {
  plan: ServicePlan | null;
  playing: Song | null;
  /** The song StagePilot is on: what was started last, or picked with Previous or Next. */
  selected: Song | null;
  next: Song | null;
  timer: ApplicationState["timer"];
  revision?: number;
  silent?: boolean;
}

interface ResponseState {
  key: string;
  summary: SongTimelineSummary | null;
}

/** The normal dashboard's timer and state stream drive this card; the strips never ask for the full Lighting settings. */
export const SongTimeline = memo(function SongTimeline({ plan, playing, selected, next, timer, revision, silent = false }: SongTimelineProps) {
  const running = timer.status === "running" && playing !== null;
  const live = running ? playing : selected ?? next;
  const [collapsed, collapse] = usePersistedFlag("stagepilot.dashboard.timeline.collapsed", false);
  // A saved selection belongs to its plan and to the song it was made during: a new start resets it before an old song can be
  // drawn under the new header. A clock correction or a resume also gives the timer a new `started_at`, but in the middle of
  // the song, so only another song, or this one from its beginning, is a start.
  const [choice, setChoice] = useState<string | null>(null);
  const [seen, setSeen] = useState({ plan: plan?.id, id: running ? playing.id : null, started: timer.started_at });
  const newPlan = seen.plan !== plan?.id;
  if (newPlan || (running && (seen.id !== playing.id || seen.started !== timer.started_at))) {
    const fromTheTop = (timer.position_seconds ?? 0) < 1;
    setSeen({ plan: plan?.id, id: running ? playing.id : seen.id, started: timer.started_at });
    if (newPlan || seen.id !== playing?.id || fromTheTop) setChoice(null);
  }
  const preview = choice ? plan?.songs.find((song) => song.id === choice) : null;
  const song = preview ?? live;
  const id = song?.id;
  const key = JSON.stringify([plan?.id, id, song?.title, song?.duration_seconds, song?.source_song_id]);
  const [loaded, setLoaded] = useState<ResponseState | null>(null);
  useEffect(() => {
    if (!id || silent) return;
    const controller = new AbortController();
    void getSongTimeline(id, controller.signal).then(
      (summary) => { if (!controller.signal.aborted) setLoaded({ key, summary }); },
      () => { if (!controller.signal.aborted) setLoaded({ key, summary: null }); },
    );
    return () => controller.abort();
  }, [id, key, revision, silent]);
  const known = loaded?.key === key ? loaded : null;
  const summary = known?.summary ?? null;
  const waveKey = JSON.stringify([plan?.id, summary?.waveform_song_id, summary?.sections]);
  const waveform = useSongWaveform(summary?.waveform_song_id ?? null, waveKey);
  const picker = Boolean(plan?.songs.some((s) => s.id !== live?.id));
  const select = picker && (
    <div className="min-w-0 max-w-52">
      <Select aria-label="Song to view" className="!min-h-ds-touch-target text-type-body-sm" value={preview ? `song:${preview.id}` : "live"} onChange={(event) => setChoice(event.target.value === "live" ? null : event.target.value.slice(5))}>
        <option value="live">{preview ? "Back to live" : "Follow live"}</option>
        {plan?.songs.filter((s) => s.id !== live?.id || s.id === preview?.id).map((s) => <option key={s.id} value={`song:${s.id}`}>{s.title}</option>)}
      </Select>
    </div>
  );
  const status = preview ? "Preview" : silent ? "Last known" : running ? "Now playing" : !song ? "" : song.id === next?.id ? "Up next" : "Selected";
  // The place in the song belongs to the song that was started: it runs, or stands where it was stopped.
  const clock = !preview && song && song.id === playing?.id ? timer : undefined;
  const message = !song ? "No song to show yet." : summary ? "No length for this song yet." : silent || known ? "Song timeline not available right now." : "Loading timeline…";
  const toggle = (
    <button
      aria-expanded={!collapsed}
      aria-label={collapsed ? "Expand song timeline" : "Collapse song timeline"}
      className={cx(
        "absolute right-2 z-[1] grid h-8 w-8 touch-manipulation place-items-center rounded-ds-lg text-ink-muted transition-colors duration-[140ms] motion-reduce:transition-none can-hover:bg-ink/10 can-hover:text-ink coarse:h-ds-touch-target coarse:w-ds-touch-target",
        collapsed ? "top-1/2 -translate-y-1/2" : "top-2",
      )}
      onClick={() => collapse(!collapsed)}
      title={collapsed ? "Expand" : "Collapse"}
      type="button"
    >
      <svg aria-hidden="true" className={cx("size-3.5 transition-transform duration-[140ms] motion-reduce:transition-none", collapsed ? "rotate-90" : "-rotate-90")} viewBox="0 0 12 12">
        <path d="M4 2l4 4-4 4" fill="none" stroke="currentColor" strokeLinecap="round" strokeLinejoin="round" strokeWidth="1.75" />
      </svg>
    </button>
  );
  // One frame for all three looks: the grid measures and watches this element, and the button keeps the keyboard's place.
  const card = (content: ReactNode) => <div className="widget-autosize-target relative h-full min-h-0">{content}{toggle}</div>;
  if (collapsed) {
    return card(<SongTimelineLine message={message} silent={silent} status={status} summary={summary?.length_seconds ? summary : null} timer={clock} title={song?.title} />);
  }
  if (!song || !summary || !summary.length_seconds) {
    return card(
      <Panel aria-label="Song timeline" className="h-full text-ink-body">
        <div className="song-timeline-head flex flex-wrap items-start justify-between gap-2">
          <div className="min-w-0">
            <p className="text-type-kicker text-ink-muted">Song timeline{status && ` · ${status}`}</p>
            {song && <h2 className="mt-1 break-words text-type-h2 font-bold text-ink [overflow-wrap:anywhere]">{song.title}</h2>}
          </div>
          {select}
        </div>
        <p className="mt-3 text-type-body-sm" aria-live="polite">{message}</p>
      </Panel>,
    );
  }
  return card(
    <SongTimelineView key={key} summary={summary} title={song.title} status={status} select={select} timer={clock} silent={silent} waveform={waveform} />,
  );
});
