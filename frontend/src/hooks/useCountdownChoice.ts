import { useCallback, useEffect, useState } from "react";

import { getCountdownChoice, setCountdownChoice } from "../api";
import { describeError } from "../errorText";

export interface CountdownChoiceController {
  /** `null` until StagePilot has answered. */
  keepCounting: boolean | null;
  error: string | null;
  pending: boolean;
  setKeepCounting: (on: boolean) => void;
}

/** What the song countdown does when the song ends, read each time the Presentation page opens (`wanted`). */
export function useCountdownChoice(canConfigure: boolean, wanted: boolean): CountdownChoiceController {
  const [keepCounting, setKept] = useState<boolean | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const active = canConfigure && wanted;

  useEffect(() => {
    if (!active) return undefined;
    let ended = false;
    getCountdownChoice()
      .then((answer) => { if (!ended) { setKept(answer.keep_counting); setError(null); } })
      .catch((cause) => { if (!ended) setError(describeError(cause, "The countdown setting could not be read.")); });
    return () => { ended = true; };
  }, [active]);

  const setKeepCounting = useCallback((on: boolean) => {
    setPending(true);
    setError(null);
    setCountdownChoice(on)
      .then((answer) => setKept(answer.keep_counting))
      .catch((cause) => setError(describeError(cause, "The countdown setting could not be saved.")))
      .finally(() => setPending(false));
  }, []);

  return { keepCounting, error, pending, setKeepCounting };
}
