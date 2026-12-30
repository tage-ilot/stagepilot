// Live mode (`/api/v1/playback-api/live-mode`): the switch's words and the one line under it. The words of the line come from StagePilot.

export const LIVE_MODE_LABEL = "Live mode (follow updates from the Multitracks in real-time)";

/** What Live mode is doing: `needs_person` has at least one note of what a person has to look at. */
export type LiveModeState = "off" | "waiting" | "working" | "ready" | "needs_person";

export interface LiveModeStatus {
  enabled: boolean;
  state: LiveModeState;
  text: string;
  notes: string[];
}

/** A mark for each state, so the state is never told by colour alone. */
export const LIVE_MODE_MARK: Record<LiveModeState, { mark: string; tone: string }> = {
  off: { mark: "", tone: "text-ink-muted" },
  waiting: { mark: "\u2026", tone: "text-ink-body" },
  working: { mark: "\u2192", tone: "text-info-text" },
  ready: { mark: "\u2713", tone: "text-success-text" },
  needs_person: { mark: "!", tone: "text-warning-text" },
};
