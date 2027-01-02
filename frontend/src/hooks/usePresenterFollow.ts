import { useCallback, useEffect, useRef, useState } from "react";

import { checkPlaybackLyrics, getPresenterFollowStatus, getSettings, presenterFollowTryAgain, reimportFollowSong, updateSettings } from "../api";
import { describeError } from "../errorText";
import { OFFSET_MAX_MS, OFFSET_MIN_MS, type FollowStatus, type LyricLines } from "../presenterFollow";
import type { SettingsResponse } from "../types";

/** While the switch is on and the Presentation panel is open the window looks this often; with the switch off it only checks now and then (nothing is happening). */
export const FOLLOW_REFRESH_MS = 2_000;
export const FOLLOW_IDLE_REFRESH_MS = 30_000;

export interface PresenterFollowController {
  status: FollowStatus | null;
  /** Why the status could not be read, or the last save could not be made. */
  error: string | null;
  /** The master switch: what the status says once there is one, before that the saved one (`propresenter.presenter_follow.enabled`; off when it was never set). */
  enabled: boolean;
  /** The timing offset in ms, from the same place (positive shows every slide earlier). */
  offsetMs: number;
  lyricLines: LyricLines;
  legacyImportOnly: boolean;
  lyricError: string | null;
  pending: "switch" | "offset" | "template" | "check" | "retry" | "reimport" | null;
  /** Why **Reimport song** could not start, and for which song (its key). */
  reimportError: { song: string; text: string } | null;
  /** Turns following on or off. Resolves true when it was saved. */
  setEnabled: (on: boolean) => Promise<boolean>;
  /** Saves the timing offset (a whole number from -2000 to 2000). Resolves true when it was saved. */
  setOffset: (ms: number) => Promise<boolean>;
  setLyricLines: (lines: LyricLines) => Promise<boolean>;
  checkLyrics: () => void;
  /** After following was paused by failures: tries ProPresenter again. */
  tryAgain: () => void;
  /** **Reimport song** for one plan song that offers it. How it goes is in the status. */
  reimport: (song: string) => void;
}

/**
 * Following Playback with the lyrics in ProPresenter. It reads `GET propresenter-follow/status` only while the window that shows it is on
 * screen (`wanted`) and the page is visible, and saves the switch and the offset through the ordinary settings route, on top of the settings
 * as they are now (so nothing else the person set is touched). The answer never feeds the header's verdict.
 */
export function usePresenterFollow(
  canConfigure: boolean,
  wanted: boolean,
  settings: SettingsResponse | null,
  onSettings: (settings: SettingsResponse) => void,
): PresenterFollowController {
  const saved = settings?.settings.propresenter.presenter_follow;
  const [status, setStatus] = useState<FollowStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState<PresenterFollowController["pending"]>(null);
  const generation = useRef(0);
  // The page's settings are as old as the page: another window or an agent may have changed the switch since. The status is read again and
  // again, so it counts once there is one. Settings that carry no `presenter_follow` mean off (the file leaves the key out while it holds
  // the defaults).
  const enabled = status?.enabled ?? saved?.enabled ?? false;
  const offsetMs = status?.offset_ms ?? saved?.offset_ms ?? 0;
  const lyricLines = status?.lyric_lines?.lines ?? saved?.lyric_lines_per_slide ?? 0;
  const legacyImportOnly = status?.lyric_lines?.legacy_import_only ?? (saved?.lyric_lines_per_slide === undefined && !!saved?.allow_template_change);
  const [lyricError, setLyricError] = useState<string | null>(null);
  const [reimportError, setReimportError] = useState<PresenterFollowController["reimportError"]>(null);
  const active = canConfigure && wanted;
  // A save that is running. The reading stops looking while it runs (and once after), so an old answer never overwrites a newer one.
  const saving = useRef(false);
  // Every question has a number. An answer to one that is not newer than what is shown (or than the last save) is old and is not shown.
  const asked = useRef(0);
  const shown = useRef(0);
  const show = useCallback((turn: number, next: FollowStatus) => {
    if (turn <= shown.current) return false;
    shown.current = turn;
    setStatus(next);
    return true;
  }, []);

  const read = useCallback(async (current: number) => {
    const turn = ++asked.current;
    try {
      const next = await getPresenterFollowStatus();
      if (generation.current !== current || saving.current) return;
      if (show(turn, next)) setError(null);
    } catch (cause) {
      if (generation.current === current) setError(describeError(cause, "The state of following Playback could not be read."));
    }
  }, [show]);

  useEffect(() => {
    const current = ++generation.current;
    if (!active) return undefined;
    const gap = enabled || lyricLines !== 0 ? FOLLOW_REFRESH_MS : FOLLOW_IDLE_REFRESH_MS;
    let timer: number | undefined;
    const tick = async () => {
      if (typeof document === "undefined" || document.visibilityState !== "hidden") await read(current);
      if (generation.current === current) timer = window.setTimeout(() => void tick(), gap);
    };
    void tick();
    return () => {
      generation.current = current + 1;
      if (timer !== undefined) window.clearTimeout(timer);
    };
  }, [active, enabled, lyricLines, read]);

  const save = useCallback(async (kind: "switch" | "offset" | "template", change: { enabled?: boolean; offset_ms?: number; lyric_lines_per_slide?: LyricLines }, failure: string): Promise<boolean> => {
    if (!canConfigure || saving.current) return false;
    saving.current = true;
    setPending(kind);
    setError(null);
    if (kind === "template") setLyricError(null);
    try {
      // The settings as they are now, so a page opened a while ago never writes old values back.
      const now = await getSettings();
      const follow = now.settings.propresenter.presenter_follow ?? { enabled: false, offset_ms: 0 };
      const next = await updateSettings({
        ...now.settings,
        propresenter: {
          ...now.settings.propresenter,
          presenter_follow: {
            ...follow,
            ...change,
            allow_template_change: change.lyric_lines_per_slide === undefined ? follow.allow_template_change ?? false : false,
          },
        },
      }, now.settings);
      onSettings(next);
      // What was just saved shows at once; whatever was asked before it is older.
      shown.current = asked.current;
      const kept = next.settings.propresenter.presenter_follow;
      setStatus((was) => was && { ...was, enabled: kept?.enabled ?? false, offset_ms: kept?.offset_ms ?? 0 });
      saving.current = false;
      await read(generation.current);
      return true;
    } catch (cause) {
      (kind === "template" ? setLyricError : setError)(describeError(cause, failure));
      return false;
    } finally {
      saving.current = false;
      setPending(null);
    }
  }, [canConfigure, onSettings, read]);

  const setEnabled = useCallback((on: boolean) => save("switch", { enabled: on }, "The switch could not be saved."), [save]);
  const setOffset = useCallback((ms: number) => {
    if (!Number.isInteger(ms) || ms < OFFSET_MIN_MS || ms > OFFSET_MAX_MS) return Promise.resolve(false);
    return save("offset", { offset_ms: ms }, "The timing offset could not be saved.");
  }, [save]);

  const setLyricLines = useCallback((lines: LyricLines) => save("template", { lyric_lines_per_slide: lines }, "The lyric line choice could not be saved."), [save]);

  const checkLyrics = useCallback(() => {
    if (!canConfigure || saving.current) return;
    saving.current = true;
    setPending("check");
    setLyricError(null);
    void checkPlaybackLyrics()
      .then((lyric_lines) => setStatus((now) => now ? { ...now, lyric_lines } : now))
      .catch((cause) => setLyricError(describeError(cause, "The Lyrics Bus check could not start.")))
      .finally(() => { saving.current = false; setPending(null); });
  }, [canConfigure]);

  const reimport = useCallback((song: string) => {
    if (!canConfigure || saving.current) return;
    saving.current = true;
    setPending("reimport");
    setReimportError(null);
    const turn = ++asked.current;
    void reimportFollowSong(song)
      .then((next) => show(turn, next))
      .catch((cause) => setReimportError({ song, text: describeError(cause, "The song could not be imported again.") }))
      .finally(() => { saving.current = false; setPending(null); });
  }, [canConfigure, show]);

  const tryAgain = useCallback(() => {
    if (!canConfigure) return;
    setPending("retry");
    setError(null);
    const turn = ++asked.current;
    void presenterFollowTryAgain()
      .then((next) => show(turn, next))
      .catch((cause) => setError(describeError(cause, "Following could not be tried again.")))
      .finally(() => setPending(null));
  }, [canConfigure, show]);

  return { status, error, enabled, offsetMs, lyricLines, legacyImportOnly, lyricError, reimportError, pending, setEnabled, setOffset, setLyricLines, checkLyrics, tryAgain, reimport };
}
