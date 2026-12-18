import { SCAN_PLAYBACK_API, STALE_PLAN_NOTICE, STALE_SETLIST_NOTICE } from "./playbackStatus";
import type { PlaybackStatusResponse, UpcomingServicePlan } from "../types";

/** The switch in the Update Services dialog. It is drawn only when the plan is not in Playback's order. */
export const REORDER_TOGGLE_LABEL = "Also put the plan in Playback's order";
/** The second switch: the song names in Planning Center changed to Playback's. Drawn only when at least one name differs. */
export const TITLES_TOGGLE_LABEL = "Also change the song names in Services to match Playback";
/** Said after a names step that did not go through: the song times are still written. */
export const NAMES_UNTOUCHED = "The song names were not changed.";
/** The server's words for "the plan is not as the preview saw it" and "the preview is old or used": a preview is single use, so either way the person looks again. */
export const STALE = /changed since|Preview the (order|names) again/i;
export const STALE_ORDER_NOTICE = "The plan changed since this preview. Press Update Services to check it again.";
/** Said after a reorder that did not go through: the song times are never written after it. */
export const LENGTHS_UNTOUCHED = "The song times were not changed.";

/** Why the order cannot be changed now, or null. `scanLabel`: the words of the Song order section's one scan button, so the reason names it. */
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

/**
 * The plan the Update Services preview names, found in the list of services by its category, date and title: the one plan whose order is
 * asked for. (The list holds the last 20 days too, so "the earliest of the category" would be last week's plan.)
 */
export function planNamedBy(plans: UpcomingServicePlan[], serviceTypeId: string, date: string, title: string): UpcomingServicePlan | undefined {
  return plans.find(p => p.service_type_id === serviceTypeId && p.date === date && p.title === title);
}
