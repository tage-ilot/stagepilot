import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { getSongTimeline, getPlaybackLibraryWaveform } from "../../api";
import type { ApplicationState, ServicePlan, Song, SongTimelineSummary } from "../../types";
import { SongTimeline } from "./SongTimeline";
import { LIGHT_LANE_LABEL, rulerTicks } from "./songTimelineWords";

vi.mock("../../api", () => ({ getSongTimeline: vi.fn(), getPlaybackLibraryWaveform: vi.fn() }));

const song = (id: string, title: string, order: number): Song => ({ id, title, order, source_song_id: null, is_generic: false, duration_seconds: 64 });
const first = song("one", "Song One", 1);
const second = song("two", "Song Two", 2);
const third = song("three", "Song Three", 3);
const plan: ServicePlan = { id: "p1", title: "A service", date: "2026-01-01", service_type: "Main", service_type_id: null, service_times: [], duration_source: "demo", songs: [first, second, third] };
const idle: ApplicationState["timer"] = { status: "idle", duration_seconds: null, started_at: null, last_error: null };
const running = (started = Date.now()): ApplicationState["timer"] => ({ ...idle, status: "running", started_at: new Date(started).toISOString() });
const timeline: SongTimelineSummary = {
  title: "Song", length_seconds: 64, waveform_song_id: 11,
  sections: [{ name: "Verse 1", start: 0, end: 32 }, { name: "Chorus", start: 32, end: 64 }],
  slides: [{ at_seconds: 0, number: 1 }, { at_seconds: 8, number: 2 }], slides_reason: null,
  lights: { bin_seconds: 0.5, heat: Array.from({ length: 128 }, (_, i) => i === 64 ? 100 : i === 2 ? 25 : 0) }, lights_reason: null,
};

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(getSongTimeline).mockResolvedValue(timeline);
  vi.mocked(getPlaybackLibraryWaveform).mockResolvedValue({ step_s: 1, peak: [1, 2, 2, 0] });
});
afterEach(() => { vi.useRealTimers(); vi.restoreAllMocks(); });

describe("the ruler", () => {
  it.each([306, 341, 480, 586, 720, 1066])("keeps its labels apart at %i px", (width) => {
    for (const length of [45, 224, 309, 600, 1500]) {
      const ticks = rulerTicks(length, width);
      const px = ticks.map((t) => t / length * width);
      // A label is about 39 px. The first starts at its time, the last ends at it, the others are centred on theirs.
      const edges = px.map((x, i) => i === 0 ? [0, 39] : i === px.length - 1 ? [x - 39, x] : [x - 19.5, x + 19.5]);
      edges.slice(1).forEach(([left], i) => expect(left! - edges[i]![1]!, `${length} s, label ${i + 1}`).toBeGreaterThan(0));
      expect(ticks.length).toBeGreaterThanOrEqual(3);
    }
  });
});

describe("dashboard Song timeline", () => {
  it("shows up next, lets a person preview a song and go back to live, then follows a start", async () => {
    const view = render(<SongTimeline plan={plan} next={first} playing={null} selected={null} timer={idle} />);
    await screen.findByTestId("timeline-slides");
    expect(getSongTimeline).toHaveBeenLastCalledWith("one", expect.any(AbortSignal));
    expect(screen.getByText("Song timeline · Up next")).toBeInTheDocument();
    fireEvent.change(screen.getByRole("combobox", { name: "Song to view" }), { target: { value: "song:three" } });
    expect(getSongTimeline).toHaveBeenLastCalledWith("three", expect.any(AbortSignal));
    await screen.findByTestId("timeline-slides");
    expect(screen.getByText("Back to live")).toBeInTheDocument();
    fireEvent.change(screen.getByRole("combobox", { name: "Song to view" }), { target: { value: "live" } });
    expect(getSongTimeline).toHaveBeenLastCalledWith("one", expect.any(AbortSignal));
    await screen.findByTestId("timeline-slides");
    fireEvent.change(screen.getByRole("combobox", { name: "Song to view" }), { target: { value: "song:three" } });
    await screen.findByTestId("timeline-slides");

    const timer = running();
    view.rerender(<SongTimeline plan={plan} next={second} playing={first} selected={first} timer={timer} />);
    await screen.findByTestId("timeline-slides");
    expect(screen.getByText("Song timeline · Now playing")).toBeInTheDocument();
    expect(screen.getByTestId("timeline-playhead")).toHaveClass("bg-info");
    expect(screen.getByRole("heading", { name: first.title })).toBeInTheDocument();
    expect(getSongTimeline).toHaveBeenLastCalledWith("one", expect.any(AbortSignal));
    fireEvent.change(screen.getByRole("combobox", { name: "Song to view" }), { target: { value: "song:three" } });
    await screen.findByTestId("timeline-slides");
    view.rerender(<SongTimeline plan={plan} next={second} playing={first} selected={first} timer={running(Date.now() + 2000)} />);
    expect(screen.getByRole("heading", { name: first.title })).toBeInTheDocument();
    await screen.findByTestId("timeline-slides");
    // Stopped: the card stays on the song StagePilot is on, at the place it was stopped.
    const stopped = { ...idle, status: "stopped", position_seconds: 21 } as const;
    view.rerender(<SongTimeline plan={plan} next={second} playing={first} selected={first} timer={stopped} />);
    expect(getSongTimeline).toHaveBeenLastCalledWith("one", expect.any(AbortSignal));
    expect(screen.getByText("Song timeline · Selected")).toBeInTheDocument();
    expect(await screen.findByText("00:21 / 01:04")).toBeInTheDocument();
    // Previous or Next picks another song without starting it: nothing of the stopped song's clock is on it.
    view.rerender(<SongTimeline plan={plan} next={second} playing={first} selected={second} timer={{ ...idle, status: "stopped" }} />);
    expect(getSongTimeline).toHaveBeenLastCalledWith("two", expect.any(AbortSignal));
    expect(screen.getByText("Song timeline · Up next")).toBeInTheDocument();
    expect(await screen.findByText("00:00 / 01:04")).toBeInTheDocument();
  });

  it("keeps the song a person is looking at when Playback corrects the clock or resumes, and leaves it on a restart", async () => {
    const start = running();
    const draw = (timer: ApplicationState["timer"]) => <SongTimeline plan={plan} next={second} playing={first} selected={first} timer={timer} />;
    const view = render(draw({ ...start, position_seconds: 0 }));
    await screen.findByTestId("timeline-slides");
    fireEvent.change(screen.getByRole("combobox", { name: "Song to view" }), { target: { value: "song:three" } });
    await screen.findByTestId("timeline-slides");
    // A clock correction, a stop and a resume all give the timer a new anchor, in the middle of the same song.
    view.rerender(draw({ ...running(Date.now() + 1000), position_seconds: 21.4 }));
    expect(screen.getByRole("heading", { name: third.title })).toBeInTheDocument();
    view.rerender(draw({ ...idle, status: "stopped", position_seconds: 30 }));
    view.rerender(draw({ ...running(Date.now() + 2000), position_seconds: 30 }));
    expect(screen.getByRole("heading", { name: third.title })).toBeInTheDocument();
    view.rerender(draw({ ...running(Date.now() + 3000), position_seconds: 0 }));
    expect(screen.getByRole("heading", { name: first.title })).toBeInTheDocument();
    await screen.findByTestId("timeline-slides");
  });

  it("shows what comes next again when the pointer leaves or Escape is pressed", async () => {
    render(<SongTimeline plan={plan} next={first} playing={null} selected={null} timer={idle} />);
    const track = await screen.findByRole("slider", { name: "Inspect song timeline" });
    const readout = screen.getByTestId("timeline-readout");
    fireEvent.focus(track);
    expect(readout).toHaveTextContent("00:00 · Verse 1");
    fireEvent.keyDown(track, { key: "Escape" });
    expect(readout).not.toHaveTextContent("Verse 1");
    fireEvent.keyDown(track, { key: "ArrowRight" });
    expect(readout).toHaveTextContent("00:01 · Verse 1");
    fireEvent.pointerLeave(track);
    expect(readout).not.toHaveTextContent("Verse 1");
  });

  it("cancels the last request on a song switch and does not show the old answer for the new song", async () => {
    let complete!: (summary: SongTimelineSummary) => void;
    vi.mocked(getSongTimeline).mockImplementationOnce(() => new Promise((resolve) => { complete = resolve; }));
    const view = render(<SongTimeline plan={plan} next={first} playing={null} selected={null} timer={idle} />);
    const signal = vi.mocked(getSongTimeline).mock.calls[0]![1];
    view.rerender(<SongTimeline plan={plan} next={third} playing={null} selected={null} timer={idle} />);
    expect(signal?.aborted).toBe(true);
    await screen.findByTestId("timeline-lights");
    await act(async () => complete({ ...timeline, lights: null }));
    expect(screen.getByTestId("timeline-lights")).toBeInTheDocument();
  });

  it("asks once on data change, not on timer updates, and the waveform can be absent", async () => {
    vi.mocked(getPlaybackLibraryWaveform).mockRejectedValue(Error("No waveform."));
    const timer = running(Date.now() - 2000);
    const draw = (revision: number, time = timer) => <SongTimeline plan={plan} next={third} playing={first} selected={first} timer={time} revision={revision} />;
    const view = render(draw(1));
    const strips = await screen.findByTestId("timeline-slides");
    await waitFor(() => expect(getPlaybackLibraryWaveform).toHaveBeenCalledTimes(1));
    expect(screen.queryByTestId("timeline-waveform")).toBeNull();
    expect(screen.getByText(/00:02 \/ 01:04/)).toBeInTheDocument();
    view.rerender(draw(1, { ...timer, remaining_seconds: 60 }));
    expect(getSongTimeline).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("timeline-slides")).toBe(strips);
    vi.mocked(getSongTimeline).mockResolvedValue({ ...timeline, slides: [], slides_reason: "Switch is off", lights: null, lights_reason: "No light recording or cues for this song." });
    view.rerender(draw(2));
    expect(await screen.findByText("Slides: Switch is off")).toBeInTheDocument();
    expect(screen.getByText(`${LIGHT_LANE_LABEL}: No light recording or cues for this song.`)).toBeInTheDocument();
    expect(screen.queryByTestId("timeline-slides")).toBeNull();
    expect(screen.queryByTestId("timeline-lights")).toBeNull();
    expect(getSongTimeline).toHaveBeenCalledTimes(2);
  });

  it("lets the keyboard inspect time, section, slide and activity without changing playback", async () => {
    render(<SongTimeline plan={plan} next={first} playing={null} selected={null} timer={idle} />);
    const track = await screen.findByRole("slider", { name: "Inspect song timeline" });
    expect(screen.getByTestId("timeline-readout")).toHaveTextContent("Next slide in 8 s · Next big light change in 32 s");
    fireEvent.focus(track);
    fireEvent.keyDown(track, { key: "ArrowRight" });
    expect(track).toHaveAttribute("aria-valuetext", "00:01 · Verse 1 · slide 1 · small light changes");
    fireEvent.keyDown(track, { key: "End" });
    expect(track).toHaveAttribute("aria-valuetext", "01:04 · Chorus · slide 2 · lights holding");
    fireEvent.blur(track);
    fireEvent.click(screen.getByRole("button", { name: "Slides" }));
    expect(screen.queryByTestId("timeline-slides")).toBeNull();
    expect(screen.getByTestId("timeline-lights")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: LIGHT_LANE_LABEL }));
    expect(screen.queryByTestId("timeline-lights")).toBeNull();
    // Restore this browser's preferences for other tests.
    fireEvent.click(screen.getByRole("button", { name: "Slides" }));
    fireEvent.click(screen.getByRole("button", { name: LIGHT_LANE_LABEL }));
    expect(getSongTimeline).toHaveBeenCalledTimes(1);
  });

  it("keeps the last song after it has ended, when nothing is up next", async () => {
    render(<SongTimeline plan={plan} next={null} playing={third} selected={third} timer={{ ...idle, status: "stopped", remaining_seconds: 0 }} />);
    expect(await screen.findByTestId("timeline-slides")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: third.title })).toBeInTheDocument();
    expect(screen.queryByText("No song to show yet.")).toBeNull();
    expect(screen.getByText("01:04 / 01:04")).toBeInTheDocument();
  });

  it("folds to one line with the song, section and clock, stays folded, and opens again", async () => {
    const draw = () => <SongTimeline plan={plan} next={second} playing={first} selected={first} timer={{ ...running(Date.now() - 2_500), position_seconds: 30 }} />;
    const view = render(draw());
    await screen.findByTestId("timeline-slides");
    const button = screen.getByRole("button", { name: "Collapse song timeline" });
    expect(button).toHaveAttribute("aria-expanded", "true");
    button.focus();
    fireEvent.click(button);
    expect(screen.queryByTestId("timeline-slides")).toBeNull();
    expect(screen.queryByRole("slider")).toBeNull();
    expect(screen.getByRole("heading", { name: first.title })).toBeInTheDocument();
    expect(screen.getByText("Song timeline · Now playing")).toBeInTheDocument();
    expect(screen.getByTestId("timeline-line-section")).toHaveTextContent("Chorus");
    expect(screen.getByText(/^00:3[23] \/ 01:04$/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Expand song timeline" })).toHaveFocus();
    view.unmount();
    render(draw());
    fireEvent.click(await screen.findByRole("button", { name: "Expand song timeline" }));
    expect(await screen.findByTestId("timeline-slides")).toBeInTheDocument();
  });

  it("says in the folded line why there is no timeline", async () => {
    vi.mocked(getSongTimeline).mockResolvedValue({ ...timeline, length_seconds: 0 });
    render(<SongTimeline plan={plan} next={first} playing={null} selected={null} timer={idle} />);
    fireEvent.click(screen.getByRole("button", { name: "Collapse song timeline" }));
    expect(await screen.findByText("No length for this song yet.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Expand song timeline" }));
  });

  it("stopped, shows the same second as the Now playing card, whose countdown ends before the track does", async () => {
    // The rig, 2026-12-30: 262 s of countdown on a longer track, stopped at 99.978 s. The card said two seconds too many.
    vi.mocked(getSongTimeline).mockResolvedValue({ ...timeline, length_seconds: 264 });
    const timer = { ...idle, status: "stopped", duration_seconds: 185, position_seconds: 99.978, remaining_seconds: 162 } as const;
    render(<SongTimeline plan={plan} next={second} playing={first} selected={first} timer={timer} />);
    expect(await screen.findByText("01:40 / 04:24")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Collapse song timeline" }));
    expect(screen.getByText("01:40 / 04:24")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Expand song timeline" }));
  });
});
