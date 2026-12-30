import { useId } from "react";

import type { LiveModeController } from "../hooks/useLiveMode";
import { LIVE_MODE_LABEL, LIVE_MODE_MARK } from "../liveMode";
import { SectionNotice } from "./sections";
import { Switch } from "./ui/Switch";
import { cx } from "./ui/cx";

/**
 * The first thing on the Playback page: the Live mode switch and, while it is on, ONE line of what StagePilot is doing. What a person has to
 * look at is listed under the line, one short sentence each.
 */
export function LiveModeSwitch({ live }: { live: LiveModeController }) {
  const id = useId();
  const status = live.status;
  const on = status?.enabled ?? false;
  const look = LIVE_MODE_MARK[status?.state ?? "off"];
  return (
    <div data-state={status?.state} data-testid="live-mode">
      <Switch aria-describedby={id} checked={on} className="font-semibold" disabled={!status || live.pending} label={LIVE_MODE_LABEL} onChange={(event) => live.setEnabled(event.target.checked)} />
      <div aria-live="polite" className="text-sm text-ink-body empty:hidden" id={id} role="status">
        {on && status && (
          <p className="flex min-w-0 items-start gap-1.5" data-testid="live-mode-line">
            <span aria-hidden="true" className={cx("w-3 flex-none text-center font-mono", look.tone)}>{look.mark}</span>
            <span className="min-w-0 break-words">{status.text}</span>
          </p>
        )}
      </div>
      {on && status && status.notes.length > 0 && (
        <ul aria-label="Please look at" className="mt-1 space-y-1 pl-[1.125rem] text-sm text-warning-text" data-testid="live-mode-notes">
          {status.notes.map((note) => <li className="min-w-0 break-words" key={note}>{note}</li>)}
        </ul>
      )}
      {live.error && <SectionNotice role="alert" tone="danger" variant="line">{live.error}</SectionNotice>}
    </div>
  );
}
