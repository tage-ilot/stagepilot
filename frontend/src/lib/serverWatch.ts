/**
 * Asks StagePilot for an answer every few seconds and says when none comes. A live connection that goes silent looks exactly like one with
 * nothing to say (the browser closes it only when the other side does), so silence there proves nothing; an answer does.
 *
 * Silent means: two asks in a row failed AND nothing answered for `SILENT_AFTER_MS`, so one slow request or a quick restart is not
 * reported, and a server that hangs is reported after at most 14 s. A hidden window asks nothing, and one that was hidden or asleep starts counting afresh.
 */
export const CHECK_EVERY_MS = 5_000;
export const ANSWER_WITHIN_MS = 4_000;
export const SILENT_AFTER_MS = 12_000;
const RETRY_AFTER_MS = 1_000;
/** A timer that fires this much too late means the computer slept (or held the window back): the time that passed says nothing about StagePilot. */
const LATE_MS = 2_000;

/** A refusal (4xx) is an answer too; a 5xx may come from the tunnel in front of a StagePilot that is gone. */
const refused = (cause: unknown) => {
  const status = (cause as { status?: unknown } | null)?.status;
  return typeof status === "number" && status < 500;
};

export function watchServer<T>({ ask, onAnswer, onSilent }: {
  ask: (signal: AbortSignal) => Promise<T>;
  onAnswer: (answer: T) => void;
  /** Called with true when StagePilot stops answering and with false when it answers again. */
  onSilent: (silent: boolean) => void;
}): () => void {
  let run = 0;
  let timer: number | undefined;
  let asking: AbortController | undefined;
  let quietSince = Date.now();
  let failures = 0;
  let silent = false;

  const forget = () => { quietSince = Date.now(); failures = 0; };
  const pause = () => {
    run += 1;
    window.clearTimeout(timer);
    asking?.abort();
  };
  const next = (delay: number) => {
    const mine = run;
    const due = Date.now() + delay;
    timer = window.setTimeout(() => {
      if (Date.now() - due > LATE_MS) forget();
      void look(mine);
    }, delay);
  };
  const look = async (mine: number) => {
    const controller = new AbortController();
    asking = controller;
    const askedAt = Date.now();
    let limit: number | undefined;
    let answer: { value: T } | null = null;
    let heard = true;
    try {
      const tooLate = new Promise<never>((_, reject) => {
        limit = window.setTimeout(() => reject(new Error("No answer in time.")), ANSWER_WITHIN_MS);
      });
      answer = { value: await Promise.race([ask(controller.signal), tooLate]) };
    } catch (cause) {
      heard = refused(cause);
      controller.abort(); // a request that hangs would keep one of the browser's few connections
    } finally {
      window.clearTimeout(limit);
    }
    if (mine !== run) return;
    if (heard) {
      forget();
      if (silent) { silent = false; onSilent(false); }
      if (answer) onAnswer(answer.value);
    } else if (Date.now() - askedAt > ANSWER_WITHIN_MS + LATE_MS) {
      forget();
    } else {
      failures += 1;
      if (!silent && failures >= 2 && Date.now() - quietSince >= SILENT_AFTER_MS) { silent = true; onSilent(true); }
    }
    if (mine === run) next(heard ? CHECK_EVERY_MS : RETRY_AFTER_MS);
  };

  const onVisibility = () => {
    pause();
    if (document.visibilityState === "hidden") return;
    forget();
    next(0);
  };
  document.addEventListener("visibilitychange", onVisibility);
  if (document.visibilityState !== "hidden") next(CHECK_EVERY_MS);
  return () => {
    document.removeEventListener("visibilitychange", onVisibility);
    pause();
  };
}
