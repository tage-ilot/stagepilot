import { useState } from "react";

import type { AgentProposal } from "../agentAccess";
import { agentAdmin } from "../api";
import { describeError } from "../errorText";
import { ActionButton, ActionRow, SectionNotice } from "./sections";

/** Only review this one setting here. Never approve another step or trust an agent-supplied title to describe the change. */
function linesRequested(request: AgentProposal) {
  const step = request.steps[0];
  const args = step?.args;
  const lines = args?.lyric_lines_per_slide;
  return request.status === "pending" && request.steps.length === 1 && step?.tool === "set_auto_presenter"
    && args && Object.keys(args).length === 1 && (lines === 0 || lines === 1 || lines === 2 || lines === 4) ? lines : undefined;
}

type ApprovalApi = Pick<typeof agentAdmin, "proposals" | "proposal" | "approve" | "reject">;

export function LyricLineApproval({ api = agentAdmin }: { api?: ApprovalApi }) {
  const [requests, setRequests] = useState<AgentProposal[]>([]);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  const [error, setError] = useState("");

  const review = async () => {
    setBusy(true);
    setError("");
    setNote("");
    setRequests([]);
    try {
      const rows = (await api.proposals()).filter((row) => row.status === "pending" && row.steps === 1).slice(0, 12);
      const views: AgentProposal[] = [];
      for (let i = 0; i < rows.length; i += 4) {
        views.push(...await Promise.all(rows.slice(i, i + 4).map((row) => api.proposal(row.id))));
      }
      const found = views.filter((request) => linesRequested(request) !== undefined);
      setRequests(found);
      if (!found.length) setNote("No lyric line changes waiting for you.");
    } catch (cause) {
      setError(describeError(cause, "Could not read lyric line changes."));
    } finally {
      setBusy(false);
    }
  };

  const decide = async (request: AgentProposal, approve: boolean) => {
    if (busy || linesRequested(request) === undefined) return;
    setBusy(true);
    setNote("");
    setError("");
    try {
      if (approve) await api.approve(request.id, request.digest, []);
      else await api.reject(request.id);
      setRequests((previous) => previous.filter(({ id }) => id !== request.id));
      setNote(approve ? "Approved. StagePilot will save the choice if it hasn’t changed." : "Declined. The choice stays as it was.");
    } catch (cause) {
      setError(describeError(cause, "Could not decide this change. Review it again."));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="min-w-0 space-y-2">
      <ActionRow><ActionButton busy={busy} busyLabel="Please wait…" label="Review lyric line changes" onClick={() => void review()} tone="presentation" variant="secondary" /></ActionRow>
      {note && <SectionNotice role="status" size="xs" tone="info" variant="line">{note}</SectionNotice>}
      {error && <SectionNotice role="alert" size="xs" tone="danger" variant="line">{error}</SectionNotice>}
      {requests.map((request) => {
        const lines = linesRequested(request);
        if (lines === undefined) return null;
        return (
          <SectionNotice key={request.id} group="Review lyric line change" tone="info" title={`${request.agent_name} suggests: ${lines === 0 ? "Off" : `${lines} ${lines === 1 ? "line" : "lines"} per slide`}`}>
            {lines === 0 ? "StagePilot won’t set lyric templates in Playback." : "StagePilot will keep this choice for later setlists and may change Playback’s screen when it’s safe."}
            <ActionRow>
              <ActionButton disabled={busy} label="Approve this change" onClick={() => void decide(request, true)} tone="presentation" />
              <ActionButton disabled={busy} label="Decline" onClick={() => void decide(request, false)} tone="presentation" variant="secondary" />
            </ActionRow>
          </SectionNotice>
        );
      })}
    </div>
  );
}
