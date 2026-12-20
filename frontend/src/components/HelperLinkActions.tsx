import { useContext, useRef, useState } from "react";

import { restartHelperLink, updateHelperLink, type HelperLinkName } from "../api";
import { describeError } from "../errorText";
import { CONTROL_34 } from "./compactControl";
import { HelperBusyContext } from "./helperBusy";
import { Button } from "./ui/Button";
import type { Tone } from "./ui/types";

type Say = { tone: "success" | "info" | "warning" | "danger"; text: string };

const SAY_CLASS: Record<Say["tone"], string> = {
  success: "text-success-text",
  info: "text-ink-muted",
  warning: "text-warning-text",
  danger: "text-danger-text",
};

export interface HelperLinkActionsProps {
  link: HelperLinkName;
  /** How the box names it: "Library Link". */
  name: string;
  /** The helper answers and says it can restart (helper 0.6.2 / 0.1.8 and newer): the Restart button is drawn. */
  canRestart: boolean;
  /** The update is manual (StagePilot gave up, or the helper undid it), the copy StagePilot carries is newer, and the helper can update itself. */
  canRetryUpdate: boolean;
  tone?: Tone;
}

/**
 * The same two actions an AI has for a helper link: **Restart** and **Try the update again**, each with one plain result line. Nothing a person
 * types decides what is sent: the backend restarts the helper, or sends the signed copy StagePilot carries, under the same guards (the helper
 * answers, it is on the local network, nothing is playing, timer idle, no recording). While something is playing both are disabled with the
 * same sentence the AI would get (`HelperBusyContext`).
 */
export function HelperLinkActions({ link, name, canRestart, canRetryUpdate, tone }: HelperLinkActionsProps) {
  const busy = useContext(HelperBusyContext);
  const [pending, setPending] = useState<"restart" | "update" | null>(null);
  const [say, setSay] = useState<Say | null>(null);
  const asking = useRef(false);

  if (!canRestart && !canRetryUpdate) return null;

  const run = async (which: "restart" | "update") => {
    if (asking.current) return;
    asking.current = true;
    setPending(which);
    setSay(null);
    try {
      if (which === "restart") {
        const done = await restartHelperLink(link);
        setSay({ tone: done.back ? "success" : "warning", text: done.tell_the_user || done.message });
      } else {
        const done = await updateHelperLink(link);
        setSay({ tone: done.result === "updated" ? "success" : done.result === "already_current" ? "info" : "warning", text: done.tell_the_user || done.message });
      }
    } catch (cause) {
      setSay({ tone: "danger", text: describeError(cause, which === "restart" ? `The ${name} was not restarted.` : `The ${name} was not updated.`) });
    } finally {
      asking.current = false;
      setPending(null);
    }
  };

  const disabled = pending !== null || busy !== null;
  return (
    <div className="mt-2" data-testid={`${link}-actions`}>
      <div className="flex flex-wrap items-center gap-2">
        {canRestart && (
          <Button aria-label={`Restart the ${name}`} className={CONTROL_34} disabled={disabled} loading={pending === "restart"} loadingLabel={"Restarting\u2026"} onClick={() => void run("restart")} title={busy ?? undefined} tone={tone} type="button" variant="secondary">
            Restart
          </Button>
        )}
        {canRetryUpdate && (
          <Button aria-label={`Try the ${name} update again`} className={CONTROL_34} disabled={disabled} loading={pending === "update"} loadingLabel={"Trying the update\u2026"} onClick={() => void run("update")} title={busy ?? undefined} tone={tone} type="button" variant="secondary">
            Try the update again
          </Button>
        )}
      </div>
      {busy && <p className="mt-1.5 text-type-body-sm text-ink-muted" data-testid={`${link}-actions-busy`}>{busy}</p>}
      {say && <p className={`mt-1.5 text-type-body-sm ${SAY_CLASS[say.tone]}`} data-testid={`${link}-actions-result`} role={say.tone === "danger" ? "alert" : "status"}>{say.text}</p>}
    </div>
  );
}
