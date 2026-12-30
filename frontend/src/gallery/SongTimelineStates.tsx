import { SongTimelineSample } from "./SongTimelineSample";
import type { SampleState } from "./StateCard";

export const songTimelineStates: SampleState[] = [
  { id: "playing", label: "Now playing", look: "One playhead across the sections, waveform, slide fades and light activity. The waveform is brighter up to the current time.", render: () => <SongTimelineSample playing /> },
  { id: "idle", label: "Up next", look: "Before the song starts, the timeline opens at zero. It can still be inspected.", render: () => <SongTimelineSample /> },
  { id: "no-slides", label: "No slide timing", look: "No orange strip; one line says why Auto-Presenter cannot follow.", render: () => <SongTimelineSample noSlides /> },
  { id: "no-lights", label: "No light recording", look: "No pink strip; one line says there is no recording or cue map.", render: () => <SongTimelineSample noLights /> },
  { id: "no-waveform", label: "No waveform", look: "The sections, slides and lights still line up; the waveform takes no space.", render: () => <SongTimelineSample noWave /> },
  { id: "folded", label: "Folded, now playing", look: "One line: the song, the section it is in and the clock. The arrow that opens it again is the dashboard card's.", render: () => <SongTimelineSample playing folded /> },
];
