import { createContext } from "react";

/**
 * Why a helper link may not be restarted or updated right now, or `null` when it may. The dashboard provides it (a song is playing, or
 * StagePilot's song timer runs); the sentence is the one the backend gives an AI for the same reason (`busy_words` in
 * `helper_links.rs`), so a person and an AI read the same words.
 */
export const HelperBusyContext = createContext<string | null>(null);

/** `Not now: a song is playing. Wait until it has finished, then ask again.` */
export const busyWords = (what: string) => `Not now: ${what}. Wait until it has finished, then ask again.`;

/** The reason from what the dashboard knows: Playback says a song plays, or the timer runs. */
export function helperBusyReason(playing: boolean, timerRunning: boolean): string | null {
  if (playing) return busyWords("a song is playing");
  if (timerRunning) return busyWords("the song timer is running");
  return null;
}
