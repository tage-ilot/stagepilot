import { SCAN_PLAYBACK_API, STALE_PLAN_NOTICE, STALE_SETLIST_NOTICE } from "./playbackStatus";
import type { PlaybackStatusResponse } from "../types";

export const ORDER_LABEL = "Reorder Services";
/** The dialog's button: it says what it does, and is not the same words as the button that opened it. */
export const ORDER_CONFIRM = "Reorder to match Playback";
export const ORDER_HINT = "Put the next service plan in Playback's order.";
/** The server's words for "the plan is not as the preview saw it" and "the preview is old or used": a preview is single use, so either way the person looks again. */
export const STALE = /changed since|Preview the order again/i;
export const STALE_ORDER_NOTICE = "The plan changed since this preview. Press Reorder Services to check it again.";

/** Why Reorder is off, or null. `scanLabel`: the words of the Song order section's one scan button, so the reason names it. */
export function orderReason(status: PlaybackStatusResponse, scanLabel: string = SCAN_PLAYBACK_API): string | null {
  if (!status.planning_center_connected) return "Connect Services first.";
  if (status.playing) return "Stop Playback first.";
  if (status.discovery === "failed") return `The song scan failed or was cancelled. Press ${scanLabel} again.`;
  if (status.discovery === "running") return "Wait for the song scan to finish.";
  if (!status.captured_at || !status.song_order.length) return `Press ${scanLabel} first to read Playback's order.`;
  if (status.stale) return STALE_SETLIST_NOTICE;
  if (status.plan_changed) return STALE_PLAN_NOTICE;
  return null;
}
