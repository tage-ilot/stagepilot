import { useCallback, useEffect, useRef, useState } from "react";

import { askProPresenterPermission, getProPresenterLinkStatus } from "../api";
import { describeError } from "../errorText";
import type { LinkStatus } from "../propresenterLink";
import { PRESENTER_LINK_NAME } from "../components/proPresenterLinkState";

/** How often an open window asks again. The backend asks the ProPresenter computer at most every 30 seconds however many windows there are. */
export const LINK_REFRESH_MS = 30_000;
/** While a setup box waits for the Presenter Link to answer, the window looks this often. */
export const LINK_WATCH_MS = 3_000;

export interface ProPresenterLinkController {
  status: LinkStatus | null;
  error: string | null;
  pending: "check" | null;
  /** The Check button: reads the Link now. */
  check: () => void;
  /** A setup box is waiting for the Link: look every few seconds instead of every 30. */
  watch: (on: boolean) => void;
  /** The button Ask macOS to allow it: StagePilot makes macOS show its Accessibility prompt, then the card waits and looks every few seconds. */
  ask: () => void;
  asking: boolean;
}

/**
 * The optional Presenter Link (`GET propresenter-link/status`). It asks only while a ProPresenter computer is saved (`enabled`) and
 * a window that uses the answer is on screen (`wanted`), and only while the page is visible. Read-only; a Link that is not there is a
 * quiet state (the backend answers `not_installed`), never an error. The answer never feeds the header's verdict.
 */
export function useProPresenterLink(enabled: boolean, wanted: boolean): ProPresenterLinkController {
  const active = enabled && wanted;
  const [status, setStatus] = useState<LinkStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState<"check" | null>(null);
  const [watching, setWatching] = useState(false);
  const [asking, setAsking] = useState(false);
  const generation = useRef(0);
  const waitingForPerson = status?.permission?.state === "waiting";

  const read = useCallback(async (check: boolean, current: number) => {
    try {
      const next = await getProPresenterLinkStatus(check);
      if (generation.current !== current) return;
      setStatus(next);
      setError(null);
    } catch (cause) {
      if (generation.current === current) setError(describeError(cause, `The ${PRESENTER_LINK_NAME} could not be read.`));
    }
  }, []);

  // Another computer, or none: what was held belongs to the old one.
  useEffect(() => {
    if (!enabled) { setStatus(null); setError(null); }
  }, [enabled]);

  useEffect(() => {
    const current = ++generation.current;
    if (!active) return undefined;
    // After the macOS prompt was raised the card waits for the person: it looks every few seconds and turns to Allowed by itself.
    const gap = watching || waitingForPerson ? LINK_WATCH_MS : LINK_REFRESH_MS;
    let timer: number | undefined;
    const tick = async () => {
      if (typeof document === "undefined" || document.visibilityState !== "hidden") await read(false, current);
      if (generation.current === current) timer = window.setTimeout(() => void tick(), gap);
    };
    void tick();
    return () => {
      generation.current = current + 1;
      if (timer !== undefined) window.clearTimeout(timer);
    };
  }, [active, watching, waitingForPerson, read]);

  const check = useCallback(() => {
    if (!active) return;
    setPending("check");
    void read(true, generation.current).finally(() => setPending(null));
  }, [active, read]);

  const watch = useCallback((on: boolean) => setWatching(on), []);

  const ask = useCallback(() => {
    if (!active) return;
    setAsking(true);
    askProPresenterPermission()
      .then(() => read(true, generation.current))
      .catch((cause) => setError(describeError(cause, "macOS could not be asked.")))
      .finally(() => setAsking(false));
  }, [active, read]);

  return { status, error, pending, check, watch, ask, asking };
}
