import { useCallback, useEffect, useRef, useState } from "react";
import { agentBusy, agentStatus, agentText, agentWhen, type AgentProposal, type AgentProposalRow, type AgentResult, type AgentRoutines, type AgentSummary } from "../agentAccess";
import { agentAdmin, ApiError } from "../api";
import { agentError, useVisiblePoll } from "../hooks/useAgentAccess";
import { PhoneAiAccess, type PhoneAccessApi } from "./PhoneAiAccess";
import { SetupPanelHeader } from "./SetupPanelHeader";
import { ActionRow, PanelLayout, ReasonButton, SectionNotice, SettingsSection } from "./sections";
import { Button } from "./ui/Button";
import { Field } from "./ui/Field";
import { Input } from "./ui/Input";
import { Switch } from "./ui/Switch";

const ADD_SONGS = "add_songs_to_propresenter_playlist";
const LENGTHS = "update_planning_center_song_lengths";

function Result({ result }: { result: AgentResult }) {
  const rows = result.items ?? result.songs ?? [];
  return <div className="space-y-1">
    {result.message && <p>{agentText(result.message, 400)}</p>}
    {rows.length > 0 && <ul className="list-disc pl-4">{rows.slice(0, 100).map((row, i) => <li key={i}>
      {agentText(row.title, 120)}: {agentStatus(row.status ?? "")} {agentText(row.reason, 240)}
    </li>)}</ul>}
  </div>;
}

export function AiRequestsSetupPanel({ summary, onClose, onChange, api = agentAdmin, routinesApi = agentAdmin, remote = false, phoneApi = agentAdmin }: {
  summary: AgentSummary | null;
  /** On the phone (a signed-in remote Operator): the same requests and the same Approve, but no routines, and a short list of what else can be done from here. */
  remote?: boolean;
  phoneApi?: PhoneAccessApi;
  onClose: () => void;
  onChange: () => void;
  api?: Pick<typeof agentAdmin, "proposals" | "proposal" | "approve" | "reject" | "undo">;
  routinesApi?: Pick<typeof agentAdmin, "routines" | "createRoutine" | "setRoutineAutoRun" | "markAutoSeen">;
}) {
  const [rows, setRows] = useState<AgentProposalRow[] | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [proposal, setProposal] = useState<AgentProposal | null>(null);
  const [removed, setRemoved] = useState<number[]>([]);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [undoResult, setUndoResult] = useState<AgentResult | null>(null);
  const [revision, setRevision] = useState(0);
  const [notice, setNotice] = useState("");
  const [saving, setSaving] = useState<{ groups: AgentRoutines["groups"]; name: string; chosen: string[] } | null>(null);
  const closeRef = useRef<HTMLHeadingElement>(null);
  const seenSent = useRef(false);
  useEffect(() => { closeRef.current?.focus(); }, []);
  // Opening the requests is "looking": the neutral note in the header about automatic runs goes.
  useEffect(() => {
    if (remote || seenSent.current || !rows?.some((row) => row.auto) || (summary?.auto_unseen ?? 0) === 0) return;
    seenSent.current = true;
    void routinesApi.markAutoSeen().then(onChange).catch(() => { seenSent.current = false; });
  }, [rows, summary?.auto_unseen, routinesApi, onChange, remote]);
  const loadList = useCallback(async (signal: AbortSignal) => {
    try {
      const next = await api.proposals(signal);
      if (!signal.aborted) setRows(next);
    } catch (cause) {
      if (!signal.aborted) setError(agentError(cause, "Couldn't load AI requests. Try again."));
    }
  }, [api]);
  useVisiblePoll(loadList, 15000, revision);
  const loadCard = useCallback(async (signal: AbortSignal) => {
    if (!selected) return;
    try {
      const next = await api.proposal(selected, signal);
      if (!signal.aborted) setProposal(next);
    } catch (cause) {
      if (!signal.aborted) setError(agentError(cause, "Couldn't open this request. Try again."));
    }
  }, [api, selected]);
  const running = proposal !== null && agentBusy(proposal.status);
  // A pending card is re-read as well (e.g. if another dashboard decides it), but its
  // displayed digest is never replaced between the click and the approval request.
  useVisiblePoll(loadCard, selected && !busy ? (running ? 2000 : 15000) : null, revision);
  const refresh = () => setRevision((n) => n + 1);
  const select = (id: string | null) => {
    setError(""); setNotice(""); setSaving(null); setProposal(null); setSelected(id); setRemoved([]); setUndoResult(null); refresh();
  };
  const act = async (action: "approve" | "reject" | "undo") => {
    if (!proposal || busy || (action === "approve" && removed.length >= proposal.steps.length)) return;
    setBusy(true); setError("");
    try {
      if (action === "approve") {
        await api.approve(proposal.id, proposal.digest, removed);
        setProposal({ ...proposal, status: "approved" });
      } else if (action === "reject") {
        await api.reject(proposal.id);
        setProposal({ ...proposal, status: "rejected" });
      } else {
        const result = await api.undo(proposal.id);
        setUndoResult(result);
      }
    } catch (cause) {
      setError(agentError(cause, "Couldn't finish this action. Check the request before trying again."));
      if (cause instanceof ApiError && cause.status === 409) {
        setProposal(null); // Re-read before another decision is possible.
        setRemoved([]);
      }
    } finally {
      onChange(); refresh(); setBusy(false);
    }
  };
  const pending = proposal?.status === "pending";
  const cantApprove = busy ? "Working…" : summary?.paused ? "AI actions are paused." : undefined;
  const hasUndo = !pending && !running && !undoResult && proposal?.steps.some((step) => step.tool === LENGTHS && step.result?.undo_available);
  const needsAnother = proposal?.status === "failed" || proposal?.status === "partial" || proposal?.status === "interrupted" || proposal?.steps.some((step) => step.status === "stale");
  const waiting = rows?.filter((row) => row.status === "pending") ?? [];
  // What a routine ran by itself is shown apart, and is never counted as waiting.
  const ranAlone = rows?.filter((row) => row.status !== "pending" && row.auto) ?? [];
  const recent = rows?.filter((row) => row.status !== "pending" && !row.auto) ?? [];
  const canSave = !remote && proposal?.status === "done" && !proposal.routine?.auto;
  const startSaving = async () => {
    if (!proposal || busy) return;
    setBusy(true); setError("");
    try {
      const known = await routinesApi.routines();
      const tools = proposal.steps.filter((step) => step.status === "done").map((step) => step.tool);
      setSaving({ groups: known.groups.filter((group) => tools.includes(group.tool)), name: agentText(proposal.title, 60), chosen: [] });
    } catch (cause) { setError(agentError(cause, "Couldn't start saving a routine. Try again.")); }
    finally { setBusy(false); }
  };
  const saveRoutine = async () => {
    if (!proposal || !saving || busy || !saving.name.trim()) return;
    setBusy(true); setError("");
    try {
      await routinesApi.createRoutine(proposal.id, saving.name.trim(), saving.chosen);
      setSaving(null); setNotice("Saved as a routine. It will not run without asking until you switch that on under Connect an AI.");
      onChange();
    } catch (cause) {
      setError(cause instanceof ApiError && (cause.status === 409 || cause.status === 422) ? agentText(cause.message, 300) : agentError(cause, "Couldn't save the routine. Try again."));
    } finally { setBusy(false); }
  };
  const stopAuto = async () => {
    const routine = proposal?.routine;
    if (!routine || busy) return;
    setBusy(true); setError("");
    try { await routinesApi.setRoutineAutoRun(routine.id, false); setNotice("Done. This routine will ask you every time again."); onChange(); refresh(); }
    catch (cause) { setError(agentError(cause, "Couldn't switch that off. Try again.")); }
    finally { setBusy(false); }
  };
  const list = (items: AgentProposalRow[]) => <ul className="divide-y divide-edge-subtle">{items.map((row) => <li key={row.id} className="flex flex-wrap items-center justify-between gap-2 break-words py-2 text-sm">
    <div className="min-w-0"><p className="font-semibold text-ink">{agentText(row.title, 120)}</p><p className="text-ink-muted">{agentText(row.agent_name, 120)} · {agentWhen(row.created_at)} · {agentStatus(row.status)}{row.routine ? ` · From your routine: ${agentText(row.routine, 60)}` : ""}</p></div>
    <Button aria-label={'Review ' + agentText(row.title, 120)} type="button" variant="secondary" onClick={() => select(row.id)}>Review request</Button>
  </li>)}</ul>;
  return <PanelLayout id="ai-requests" aria-labelledby="ai-requests-heading" tone="backend"
    header={<SetupPanelHeader headingId="ai-requests-heading" kicker="StagePilot" title="AI requests" description="Review setup changes before StagePilot makes them." status={rows ? "connected" : "loading"} closeLabel="Close AI requests" onClose={onClose} />}
    alerts={error && <SectionNotice tone="danger" variant="line" role="alert" actions={<Button type="button" variant="secondary" onClick={() => { setError(""); refresh(); }}>Try again</Button>}>{error}</SectionNotice>}
    content={<>
      <h3 ref={closeRef} tabIndex={-1} className="sr-only">Review requests</h3>
      {selected === null ? <>
        <SettingsSection columns="single" title="Waiting" testId="waiting-ai-requests">
          {waiting.length > 0 ? list(waiting) : <SectionNotice tone="info" variant="line" quiet>{rows ? "No requests waiting." : "Checking requests…"}</SectionNotice>}
          {(summary?.pending ?? 0) > waiting.length && waiting.length === 50 && <SectionNotice tone="info" variant="line">Showing the 50 most recent waiting requests.</SectionNotice>}
        </SettingsSection>
        {ranAlone.length > 0 && <SettingsSection divided columns="single" title="Ran automatically" testId="auto-ai-requests">
          <SectionNotice tone="info" variant="line" quiet>Your routines ran these without asking, because you switched that on and everything matched what you approved.</SectionNotice>
          {list(ranAlone)}
        </SettingsSection>}
        <SettingsSection divided columns="single" title="Recent requests" testId="recent-ai-requests">
          {recent.length > 0 ? list(recent) : <SectionNotice tone="info" variant="line" quiet>No other requests to show.</SectionNotice>}
        </SettingsSection>
        {remote && <PhoneAiAccess api={phoneApi} summary={summary} onChange={onChange} />}
      </> : <>
        <ActionRow><ReasonButton reason={busy ? "Working…" : undefined} type="button" variant="secondary" onClick={() => select(null)}>Back to requests</ReasonButton></ActionRow>
        {!proposal ? <SectionNotice tone="info" variant="line">Opening the request…</SectionNotice> : <article className="space-y-4 break-words text-sm" aria-labelledby="ai-request-title">
          <div>
            <h3 id="ai-request-title" className="text-type-h2 font-bold text-ink">{agentText(proposal.title, 120)}</h3>
            <p>{agentText(proposal.agent_name, 120)} · {agentWhen(proposal.created_at)} · {agentStatus(proposal.status)}</p>
            {proposal.routine && <p className="font-semibold" data-testid="from-routine">From your routine: {agentText(proposal.routine.name, 60)}</p>}
          </div>
          {proposal.routine?.auto && <SectionNotice tone="info" variant="line" testId="ran-automatically" actions={remote ? undefined : <ActionRow>
            <Button type="button" variant="secondary" disabled={busy} onClick={() => void stopAuto()}>Stop running these without asking</Button>
          </ActionRow>}>Ran automatically: your routine started this without asking.</SectionNotice>}
          {pending && proposal.routine?.waiting && <SectionNotice tone="info" variant="line" testId="waiting-because">Waiting for you because: {agentText(proposal.routine.waiting, 240)}.</SectionNotice>}
          <SettingsSection columns="single" divided title="What the AI said">
            <p data-testid="ai-reason">{agentText(proposal.reason, 1000)}</p>
            {proposal.sources.length > 0 && <ul aria-label="Sources named by the AI" className="list-disc pl-4">{proposal.sources.slice(0, 12).map((source, i) => <li key={i}>
              {agentText(source.label, 120)} {source.when && `· ${agentText(source.when, 80)}`}{source.excerpt && <p className="text-ink-muted">{agentText(source.excerpt, 300)}</p>}
            </li>)}</ul>}
          </SettingsSection>
          <SettingsSection columns="single" divided title="What StagePilot will do">
            <ol className="list-decimal divide-y divide-edge-subtle pl-4">{proposal.steps.map((step) => <li className="space-y-2 py-2" key={step.idx}>
              <p className="font-semibold text-ink">{agentText(step.preview.summary, 400)}</p>
              {step.preview.writes_external && <SectionNotice tone="warning" variant="line">{step.tool === LENGTHS ? "Changes Planning Center." : step.tool === ADD_SONGS ? "Changes the ProPresenter playlist." : "Changes another app."}</SectionNotice>}
              {step.tool === ADD_SONGS && <SectionNotice tone="info" variant="line">Adding songs can take minutes. Keep the ProPresenter screen clear.</SectionNotice>}
              {step.preview.changes.length > 0 && <ul className="list-disc pl-4">{step.preview.changes.map((change, i) => <li key={i}>{agentText(change, 400)}</li>)}</ul>}
              {step.preview.warnings.map((warning, i) => <SectionNotice key={i} tone="warning" variant="line">{agentText(warning, 400)}</SectionNotice>)}
              {pending ? <Switch label="Leave this one out" aria-label={'Leave this one out: ' + agentText(step.preview.summary, 120)} aria-describedby="ai-request-actions" checked={removed.includes(step.idx)} disabled={busy || (!removed.includes(step.idx) && removed.length >= proposal.steps.length - 1)} onChange={(e) => {
                setRemoved((previous) => e.target.checked ? [...previous, step.idx] : previous.filter((idx) => idx !== step.idx));
              }} /> : <div aria-live={running ? "polite" : undefined}>
                <p className="font-semibold">{agentStatus(step.status)}</p>
                {step.result && <Result result={step.result} />}
              </div>}
            </li>)}</ol>
          </SettingsSection>
          {pending && <>
            <SectionNotice id="ai-request-actions" variant="line" tone="info" quiet>Leave at least one step in the request. {cantApprove}</SectionNotice>
            <ActionRow>
              <ReasonButton reason={busy ? "Working…" : undefined} type="button" variant="secondary" onClick={() => void act("reject")}>Not now</ReasonButton>
              <ReasonButton reason={cantApprove} type="button" variant="primary" onClick={() => void act("approve")}>Approve</ReasonButton>
            </ActionRow>
          </>}
          {!pending && proposal.summary && <SectionNotice tone={needsAnother ? "warning" : "info"} variant="line">{agentText(proposal.summary, 400)}</SectionNotice>}
          {needsAnother && <SectionNotice tone="info" variant="line">Check what finished, then ask your AI to propose it again.</SectionNotice>}
          {hasUndo && <ActionRow><ReasonButton reason={busy ? "Working…" : undefined} type="button" variant="secondary" onClick={() => void act("undo")}>Undo</ReasonButton></ActionRow>}
          {undoResult && <SectionNotice tone="info"><p className="font-semibold">Planning Center undo result</p><Result result={undoResult} /></SectionNotice>}
          {canSave && !saving && <ActionRow><ReasonButton reason={busy ? "Working…" : undefined} type="button" variant="secondary" onClick={() => void startSaving()}>Save as routine</ReasonButton></ActionRow>}
          {saving && <form className="space-y-2" aria-label="Save as routine" onSubmit={(event) => { event.preventDefault(); void saveRoutine(); }}>
            <Field label="Routine name" hint="For example Sunday service."><Input autoComplete="off" maxLength={60} required value={saving.name} onChange={(e) => setSaving({ ...saving, name: e.target.value })} /></Field>
            {saving.groups.map((group) => <Switch key={group.name} label={`Your AI fills in ${group.words}`} checked={saving.chosen.includes(group.name)} disabled={busy}
              onChange={(e) => setSaving({ ...saving, chosen: e.target.checked ? [...saving.chosen, group.name] : saving.chosen.filter((name) => name !== group.name) })} />)}
            <SectionNotice tone="info" variant="line" quiet>Everything else stays exactly as you approved it. The routine will not run without asking until you switch that on.</SectionNotice>
            <ActionRow>
              <Button type="button" variant="secondary" onClick={() => setSaving(null)}>Cancel</Button>
              <Button type="submit" variant="primary" disabled={busy || !saving.name.trim()}>Save routine</Button>
            </ActionRow>
          </form>}
          {notice && <SectionNotice tone="success" role="status" variant="line">{notice}</SectionNotice>}
        </article>}
      </>}
    </>}
  />;
}
