import { useEffect, useId, useRef, useState } from "react";
import { agentText, agentWhen, runWords, type AgentRoutine, type AgentRoutines } from "../agentAccess";
import { agentAdmin, ApiError } from "../api";
import { agentError } from "../hooks/useAgentAccess";
import { ActionRow, SectionNotice, SettingsSection } from "./sections";
import { Button } from "./ui/Button";
import { Switch } from "./ui/Switch";

export type RoutinesApi = Pick<typeof agentAdmin, "routines" | "setRoutinesGlobal" | "setRoutineAutoRun" | "setRoutineVariable" | "deleteRoutine">;

const lower = (text: string) => text.charAt(0).toLowerCase() + text.slice(1);

function problem(cause: unknown, fallback: string): string {
  // The server's own words for what it refused ("The routine changed, or the list was not confirmed.").
  if (cause instanceof ApiError && (cause.status === 422 || cause.status === 409)) return agentText(cause.message, 300);
  return agentError(cause, fallback);
}

/** The last runs as marks and words: never colour alone. */
function History({ runs }: { runs: AgentRoutine["runs"] }) {
  if (runs.length === 0) return <p className="text-ink-muted" data-testid="routine-no-runs">Not run yet.</p>;
  return <ol aria-label="Recent runs, newest first" className="flex flex-wrap gap-2" data-testid="routine-runs">
    {runs.map((run) => {
      const { mark, words } = runWords(run.result);
      const label = `${words}${run.auto ? ", ran automatically" : ""}, ${agentWhen(run.at)}`;
      return <li key={run.proposal_id} role="img" aria-label={label} title={label} className="min-w-6 text-center font-mono text-lg text-ink-body">
        <span aria-hidden="true">{mark}</span>
      </li>;
    })}
  </ol>;
}

/** Saved setups, and the one decision that matters most here: what may run without asking. */
export function AiRoutinesSection({ api = agentAdmin, onChange }: { api?: RoutinesApi; onChange?: () => void }) {
  const noteId = useId();
  const [data, setData] = useState<AgentRoutines | null>(null);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [revision, setRevision] = useState(0);
  const [confirming, setConfirming] = useState<string | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [editing, setEditing] = useState<{ id: string; chosen: string[] } | null>(null);
  const alive = useRef(false);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  useEffect(() => {
    const abort = new AbortController();
    void api.routines(abort.signal).then((next) => { if (!abort.signal.aborted) setData(next); }).catch((cause) => {
      if (!abort.signal.aborted) setError(problem(cause, "Couldn't load routines. Try again."));
    });
    return () => abort.abort();
  }, [api, revision]);
  const reload = () => { setRevision((value) => value + 1); onChange?.(); };
  const run = async (work: () => Promise<void>, fallback: string, done = "") => {
    if (busy) return;
    setBusy(true); setError(""); setNotice("");
    try { await work(); if (alive.current) { setNotice(done); reload(); } }
    catch (cause) { if (alive.current) { setError(problem(cause, fallback)); reload(); } }
    finally { if (alive.current) setBusy(false); }
  };
  const global = data?.global ?? true;
  const row = (r: AgentRoutine) => <li className="space-y-2 break-words py-3 text-sm" data-testid="routine" key={r.id}>
    <p className="font-semibold text-ink">{agentText(r.name, 60)}: {agentText(r.steps.map(lower).join(", "), 400)}</p>
    {!r.enabled && <p className="text-ink-muted">Turned off. Your AI cannot run it.</p>}
    <History runs={r.runs} />
    {r.notice && <SectionNotice tone="warning" variant="line" testId="routine-notice">{agentText(r.notice, 300)}</SectionNotice>}
    <Switch label="Run without asking" disabled={busy || !r.enabled} checked={r.auto_run} aria-describedby={`${noteId}-${r.id}`}
      onChange={(e) => {
        if (e.target.checked) { setDeleting(null); setEditing(null); setConfirming(r.id); }
        else { setConfirming(null); void run(async () => { await api.setRoutineAutoRun(r.id, false); }, "Couldn't switch that off. Try again.", "It will ask you every time again."); }
      }} />
    <p className="text-ink-muted" id={`${noteId}-${r.id}`}>
      {r.auto_run ? `Switched on${r.auto_at ? ` ${agentWhen(r.auto_at)}` : ""}${r.auto_by ? ` from the ${agentText(r.auto_by, 30)}` : ""}. It still asks about anything that differs from what you approved.` : "Off. Every run waits for you."}
    </p>
    {confirming === r.id && <SectionNotice group="Confirm running without asking" tone="warning" actions={<ActionRow>
      <Button type="button" variant="secondary" onClick={() => setConfirming(null)}>{r.confirm.runs_without_asking.length > 0 ? "Keep asking me" : "Close"}</Button>
      {r.confirm.runs_without_asking.length > 0 && <Button type="button" variant="primary" disabled={busy} onClick={() => void run(async () => { await api.setRoutineAutoRun(r.id, true, r.confirm.digest); if (alive.current) setConfirming(null); }, "Couldn't switch that on. Try again.", "It will run without asking when everything matches what you approved.")}>Run without asking</Button>}
    </ActionRow>}>
      <p className="font-semibold">Without asking, StagePilot will:</p>
      {r.confirm.runs_without_asking.length > 0
        ? <ul className="list-disc pl-4" data-testid="will-run">{r.confirm.runs_without_asking.map((step) => <li key={step}>{agentText(step, 200)}</li>)}</ul>
        : <p data-testid="will-run">Nothing. This routine always waits for you.</p>}
      <p className="font-semibold">Still waits for you:</p>
      <ul className="list-disc pl-4" data-testid="will-wait">{r.confirm.still_waits.map((line) => <li key={line}>{agentText(line, 240)}</li>)}</ul>
    </SectionNotice>}
    {editing?.id === r.id && <div className="space-y-2" role="group" aria-label={`What your AI fills in for ${agentText(r.name, 60)}`}>
      {r.fillable.map((part) => <Switch key={part.name} label={`Your AI fills in ${part.words}`} checked={editing.chosen.includes(part.name)} disabled={busy}
        onChange={(e) => setEditing({ id: r.id, chosen: e.target.checked ? [...editing.chosen, part.name] : editing.chosen.filter((name) => name !== part.name) })} />)}
      <SectionNotice tone="info" variant="line" quiet>Saving this makes it a new version: running without asking goes back to off, and earlier runs no longer count.</SectionNotice>
      <ActionRow>
        <Button type="button" variant="secondary" onClick={() => setEditing(null)}>Cancel</Button>
        <Button type="button" variant="primary" disabled={busy} onClick={() => void run(async () => { await api.setRoutineVariable(r.id, editing.chosen); if (alive.current) setEditing(null); }, "Couldn't save that. Try again.", "Saved. Running without asking is off for this routine.")}>Save what your AI fills in</Button>
      </ActionRow>
    </div>}
    {deleting === r.id && <SectionNotice group="Confirm delete routine" tone="warning" actions={<ActionRow>
      <Button type="button" variant="secondary" onClick={() => setDeleting(null)}>Keep it</Button>
      <Button type="button" variant="destructive" disabled={busy} onClick={() => void run(async () => { await api.deleteRoutine(r.id); if (alive.current) setDeleting(null); }, "Couldn't delete that. Try again.", "Routine deleted.")}>Confirm delete</Button>
    </ActionRow>}>{agentText(r.name, 60)} will be deleted. Requests it already made stay in AI requests.</SectionNotice>}
    {confirming !== r.id && editing?.id !== r.id && deleting !== r.id && <ActionRow>
      {r.fillable.length > 0 && <Button aria-label={`Change what your AI fills in for ${agentText(r.name, 60)}`} type="button" variant="secondary" disabled={busy}
        onClick={() => { setConfirming(null); setDeleting(null); setEditing({ id: r.id, chosen: r.fillable.filter((part) => part.chosen).map((part) => part.name) }); }}>Change what your AI fills in</Button>}
      <Button aria-label={`Delete ${agentText(r.name, 60)}`} type="button" variant="secondary" disabled={busy} onClick={() => { setConfirming(null); setEditing(null); setDeleting(r.id); }}>Delete</Button>
    </ActionRow>}
  </li>;
  return <SettingsSection columns="single" divided title="Routines" testId="ai-routines">
    <Switch label="Allow routines to run without asking" aria-describedby={noteId} disabled={busy || data === null} checked={global}
      onChange={(e) => { const enabled = e.target.checked; void run(async () => { await api.setRoutinesGlobal(enabled); }, "Couldn't change that. Try again."); }} />
    <SectionNotice id={noteId} tone="info" variant="line" quiet>
      A routine is a setup you approved before, saved so your AI can ask for it again each week. Each one is off until you switch it on, and you can stop it any time. {global ? "" : "Routines are stopped for now: every run waits for you."}
    </SectionNotice>
    {data === null && !error && <SectionNotice tone="info" variant="line" quiet>Checking…</SectionNotice>}
    {data !== null && data.routines.length === 0 && <SectionNotice tone="info" variant="line" quiet testId="routines-empty">
      No routines yet. Approve a setup once, then open it in AI requests and choose Save as routine.
    </SectionNotice>}
    {data !== null && data.routines.some((r) => r.runs.length > 0) && <p className="text-sm text-ink-muted" data-testid="runs-key">
      Recent runs, newest first: ● approved as shown · ◐ changed · ○ not now · ✕ could not finish · … waiting.
    </p>}
    {data !== null && data.routines.length > 0 && <ul aria-label="Routines" className="divide-y divide-edge-subtle">{data.routines.map(row)}</ul>}
    {notice && <SectionNotice tone="success" role="status" variant="line">{notice}</SectionNotice>}
    {error && <SectionNotice tone="danger" variant="line" role="alert" actions={<Button type="button" variant="secondary" onClick={() => { setError(""); reload(); }}>Try again</Button>}>{error}</SectionNotice>}
  </SettingsSection>;
}
