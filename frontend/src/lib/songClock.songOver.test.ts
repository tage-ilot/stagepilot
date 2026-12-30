import { describe, expect, it } from "vitest";

import type { ApplicationState } from "../types";
import { songClock, withSongOver } from "./songClock";

describe("a countdown that goes on after its song", () => {
  const started = "2027-01-03T18:00:00Z";
  const timer = { status: "running" as const, duration_seconds: 249, started_at: started, position_seconds: 40, remaining_seconds: null, last_error: null };

  it("reads as stopped at the song's end, however long ago that was", () => {
    const shown = withSongOver({ timer: { ...timer, song_over: true } } as ApplicationState);
    expect(shown.timer).toMatchObject({ status: "stopped", started_at: null, position_seconds: 289, remaining_seconds: 0 });
    expect(songClock(shown.timer, { duration_seconds: 289 }, Date.parse(started) + 3_600_000)).toEqual({ length: 289, elapsed: 289, remaining: 0 });
  });

  it("changes nothing while a song runs", () => {
    const state = { timer } as ApplicationState;
    expect(withSongOver(state)).toBe(state);
  });
});
