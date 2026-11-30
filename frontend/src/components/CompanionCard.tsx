import { useId, useState } from "react";

import { forgetProPresenterCompanion, pairProPresenterCompanion } from "../api";
import { describeError } from "../errorText";
import type { CompanionStatus } from "../propresenterLink";
import { COMPANION_WORDS } from "./proPresenterLinkState";
import { ActionButton, ActionRow, SectionNotice } from "./sections";
import { Input } from "./ui/Input";

export const COMPANION_NAME = "StagePilot Companion";
/** What a person is told while the Companion is not ready: nothing is lost, and the songs are added by hand. */
export const COMPANION_FALLBACK = "Until it is ready, StagePilot still adds the songs ProPresenter already has; add the others by hand in ProPresenter.";

/**
 * The StagePilot Companion, in the Mac App Store edition: the small separate app that clicks through ProPresenter's screen for the
 * StagePilot the App Store sandbox does not let do it. One card, plain words, always a next step: install it, open it, pair it (type the
 * code its window shows once), update it, or allow it in macOS (its own window asks). It never blocks anything: the fallback sentence says
 * what still works. The code is typed here once and is never shown again by StagePilot.
 */
export function CompanionCard({ companion, onChanged }: { companion: CompanionStatus; onChanged: () => void }) {
  const codeId = useId();
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const { state } = companion;
  const ready = state === "ready";
  const canInstall = state === "not_installed" || state === "outdated";
  const canPair = state === "not_installed" || state === "needs_pairing" || state === "not_answering";

  const pair = async () => {
    if (busy || !code.trim()) return;
    setBusy(true);
    setProblem(null);
    try {
      await pairProPresenterCompanion(code.trim());
      setCode("");
      onChanged();
    } catch (cause) {
      setProblem(describeError(cause, "The Companion could not be paired."));
    } finally {
      setBusy(false);
    }
  };
  const forget = async () => {
    setBusy(true);
    setProblem(null);
    try {
      await forgetProPresenterCompanion();
      onChanged();
    } catch (cause) {
      setProblem(describeError(cause, "The pairing could not be removed."));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="mt-2 flex flex-col gap-2" data-state={state} data-testid="companion-card">
      <SectionNotice quiet role="status" size="xs" testId="companion-state" tone={ready ? "success" : state === "not_installed" ? "info" : "warning"} variant="line">
        {ready ? `${COMPANION_NAME} ${companion.version ?? ""} is ready.`.replace("  ", " ") : `${COMPANION_WORDS[state]}. ${companion.message}`}
      </SectionNotice>
      {!ready && <p className="m-0 text-type-body-sm text-ink-muted" data-testid="companion-fallback">{COMPANION_FALLBACK}</p>}
      {canInstall && (
        <ActionRow>
          <a className="text-type-body-sm underline" data-testid="companion-install" href={companion.install_url} rel="noreferrer noopener" target="_blank">
            {state === "outdated" ? "Update the Companion" : "Install the Companion"}
          </a>
        </ActionRow>
      )}
      {canPair && (
        <form className="flex flex-wrap items-center gap-2" onSubmit={(event) => { event.preventDefault(); void pair(); }}>
          <label className="text-type-body-sm" htmlFor={codeId}>Code from the Companion window</label>
          <Input autoComplete="off" className="font-mono" disabled={busy} id={codeId} onChange={(event) => setCode(event.target.value)} spellCheck={false} value={code} />
          <ActionButton busy={busy} busyLabel="Pairing…" disabled={busy || !code.trim()} label="Pair the Companion" onClick={() => void pair()} tone="presentation" />
        </form>
      )}
      {(ready || state === "needs_access") && (
        <ActionRow>
          <ActionButton busy={busy} disabled={busy} label="Forget the Companion" onClick={() => void forget()} tone="presentation" />
        </ActionRow>
      )}
      {problem && <SectionNotice role="alert" size="xs" testId="companion-problem" tone="danger" variant="line">{problem}</SectionNotice>}
    </div>
  );
}
