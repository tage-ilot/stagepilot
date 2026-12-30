import { Select } from "../components/ui";
import { SongTimelineLine } from "../components/dashboard/SongTimelineLine";
import { SongTimelineView } from "../components/dashboard/SongTimelineView";
import type { SongTimelineSummary, SongWaveform } from "../types";

// Invented times and numbers, including the peaks: no audio or service recording is in this example.
const title = "House of Lanterns";
const summary: SongTimelineSummary = {
  title,
  length_seconds: 224,
  waveform_song_id: null,
  sections: [
    ["Intro", 0, 14], ["Verse 1", 14, 39], ["Chorus", 39, 65], ["Turnaround", 65, 75],
    ["Verse 2", 75, 98], ["Chorus", 98, 126], ["Bridge", 126, 162], ["Chorus", 162, 194], ["Ending", 194, 224],
  ].map(([name, start, end]) => ({ name: String(name), start: Number(start), end: Number(end) })),
  slides: [11, 22, 26, 32, 39, 45, 51, 59, 71, 80, 86, 93, 99, 104, 110, 120, 131, 138, 143, 148, 153, 162, 168, 175, 179, 188, 203, 210, 220]
    .map((at_seconds, i) => ({ at_seconds, number: i + 1 })),
  slides_reason: null,
  lights: {
    bin_seconds: 0.5,
    heat: Array.from({ length: 448 }, (_, i) => {
      if (i === 0 || i === 79 || i === 262 || i === 336 || i === 408) return 100;
      if (i > 325 && i < 365) return (i * 31) % 99;
      if (i > 244 && i < 260) return (i * 13) % 73;
      return i % 16 === 0 ? i * 59 % 72 : i % 7 === 0 ? i * 19 % 51 : 0;
    }),
  },
  lights_reason: null,
};
const waveform: SongWaveform = {
  step_s: 0.25,
  peak: Array.from({ length: 896 }, (_, i) => Math.round(255 * (0.18 + 0.55 * Math.abs(Math.sin(i * 0.006 + 0.3))) * (0.35 + ((i * 73) % 97) / 150))),
};

export function SongTimelineSample({ playing = false, noSlides = false, noLights = false, noWave = false, folded = false }) {
  const at = new Date(Date.now() - 109_125).toISOString();
  const timer = playing ? { status: "running", started_at: at, duration_seconds: 224, last_error: null } as const : undefined;
  if (folded) return <SongTimelineLine title={title} status={playing ? "Now playing" : "Up next"} summary={summary} message="" timer={timer} />;
  return <SongTimelineView title={title} status={playing ? "Now playing" : "Up next"}
    summary={{ ...summary,
      ...(noSlides ? { slides: [], slides_reason: "Not available: Playback has no lyric cues for this song." } : {}),
      ...(noLights ? { lights: null, lights_reason: "No light recording or cues for this song." } : {}),
    }}
    select={<Select aria-label="Song to view" className="!min-h-ds-touch-target text-type-body-sm"><option>Follow live</option></Select>}
    timer={timer}
    waveform={noWave ? null : waveform} />;
}

