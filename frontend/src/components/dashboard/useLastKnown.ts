import { useMemo } from "react";

import type { PlaybackController } from "../../hooks/usePlaybackInput";
import type { ApplicationState, PlanningCenterStatusResponse, ProPresenterStatusResponse } from "../../types";

interface Held {
  state: ApplicationState;
  planningCenterStatus: PlanningCenterStatusResponse | null;
  propresenter: ProPresenterStatusResponse | null;
  playback?: PlaybackController;
}

/** What an open configuration page is given: while StagePilot is not answering, no connection keeps the word Connected it had before. The saved values stay, so what is being edited stays too. */
export function useLastKnown(silent: boolean, { state, planningCenterStatus, propresenter, playback }: Held): Held {
  const heldPlayback = playback?.status;
  const statuses = useMemo(() => silent ? {
    state: { ...state, planning_center_status: "disconnected" as const, propresenter_status: "disconnected" as const },
    planningCenterStatus: planningCenterStatus && { ...planningCenterStatus, connection_status: "disconnected" as const },
    propresenter: propresenter && { ...propresenter, connection_status: "disconnected" as const, detail: null },
  } : { state, planningCenterStatus, propresenter }, [silent, state, planningCenterStatus, propresenter]);
  const playbackStatus = useMemo(() => silent && heldPlayback ? {
    ...heldPlayback,
    connected: false,
    sources: { playback_api: { ...heldPlayback.sources.playback_api, connected: false }, midi: { ...heldPlayback.sources.midi, connected: false } },
  } : heldPlayback, [silent, heldPlayback]);
  return { ...statuses, playback: playback && playbackStatus !== heldPlayback ? { ...playback, status: playbackStatus ?? null } : playback };
}
