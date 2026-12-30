import { useCallback, useEffect, useRef, useState } from "react";

import { getLiveMode, setLiveMode } from "../api";
import { describeError } from "../errorText";
import type { LiveModeStatus } from "../liveMode";

/** While the switch is on and the Playback page is open the window looks this often; with the switch off nothing happens, so rarely. */
export const LIVE_MODE_REFRESH_MS = 2_000;
export const LIVE_MODE_IDLE_REFRESH_MS = 30_000;

export interface LiveModeController {
  status: LiveModeStatus | null;
  /** Why the state could not be read or the switch could not be saved. */
  error: string | null;
  pending: boolean;
  setEnabled: (on: boolean) => void;
}

/** The Live mode switch and its line, read only while the page that shows them is open (`wanted`) and visible. */
export function useLiveMode(canConfigure: boolean, wanted: boolean): LiveModeController {
  const [status, setStatus] = useState<LiveModeStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const active = canConfigure && wanted;
  const enabled = status?.enabled ?? false;
  // A save that is running: an answer read before it never overwrites the newer one.
  const saving = useRef(false);

  useEffect(() => {
    if (!active) return undefined;
    let ended = false;
    let timer: number | undefined;
    const look = async () => {
      if (document.visibilityState !== "hidden" && !saving.current) {
        try {
          const next = await getLiveMode();
          if (!ended && !saving.current) { setStatus(next); setError(null); }
        } catch (cause) {
          if (!ended && !saving.current) setError(describeError(cause, "The state of Live mode could not be read."));
        }
      }
      if (!ended) timer = window.setTimeout(() => void look(), enabled ? LIVE_MODE_REFRESH_MS : LIVE_MODE_IDLE_REFRESH_MS);
    };
    void look();
    return () => { ended = true; window.clearTimeout(timer); };
  }, [active, enabled]);

  const setEnabled = useCallback((on: boolean) => {
    if (!canConfigure || saving.current) return;
    saving.current = true;
    setPending(true);
    setError(null);
    void setLiveMode(on)
      .then(setStatus)
      .catch((cause) => setError(describeError(cause, "The switch could not be saved.")))
      .finally(() => { saving.current = false; setPending(false); });
  }, [canConfigure]);

  return { status, error, pending, setEnabled };
}
