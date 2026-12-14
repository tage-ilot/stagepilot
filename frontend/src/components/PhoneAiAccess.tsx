import { useCallback, useEffect, useId, useRef, useState } from "react";

import { activeAgentTokens, agentText, agentWhen, tokenSource, type AgentSummary, type AgentToken } from "../agentAccess";
import { agentAdmin } from "../api";
import { OPEN_ON_COMPUTER } from "../access/remoteAdmin";
import { agentError } from "../hooks/useAgentAccess";
import { ActionRow, SectionNotice, SettingsSection } from "./sections";
import { Button } from "./ui/Button";
import { Switch } from "./ui/Switch";

export type PhoneAccessApi = Pick<typeof agentAdmin, "tokens" | "revoke" | "pause">;

/**
 * What a signed-in Operator can do about AI access from the phone: pause AI actions and cut an AI off, each with a
 * confirmation. Everything else about AI access stays on the computer, and the one line below says so. It only
 * ever uses the paths on the phone's allow-list (`access/remoteAdmin.ts`).
 */
export function PhoneAiAccess({ summary, onChange, api = agentAdmin }: { summary: AgentSummary | null; onChange: () => void; api?: PhoneAccessApi }) {
  const noteId = useId();
  const [tokens, setTokens] = useState<AgentToken[] | null>(null);
  const [confirm, setConfirm] = useState<AgentToken | "pause" | null>(null);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [revision, setRevision] = useState(0);
  const alive = useRef(false);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  useEffect(() => {
    const abort = new AbortController();
    void api.tokens(abort.signal).then((next) => { if (!abort.signal.aborted) setTokens(next); }).catch((cause) => {
      if (!abort.signal.aborted) setError(agentError(cause, "Couldn't load AI access. Try again."));
    });
    return () => abort.abort();
  }, [api, revision]);
  const run = useCallback(async (work: () => Promise<void>, fallback: string, done: string) => {
    if (busy) return;
    setBusy(true); setError(""); setNotice("");
    try { await work(); if (alive.current) { setNotice(done); setConfirm(null); setRevision((n) => n + 1); onChange(); } }
    catch (cause) { if (alive.current) setError(agentError(cause, fallback)); }
    finally { if (alive.current) setBusy(false); }
  }, [busy, onChange]);
  const active = activeAgentTokens(tokens ?? []);
  const paused = summary?.paused ?? false;
  return <SettingsSection columns="single" divided title="AI access" testId="phone-ai-access">
    <Switch label="Pause AI actions" aria-describedby={noteId} checked={paused || confirm === "pause"} disabled={busy || summary === null}
      onChange={(e) => {
        if (e.target.checked) { setConfirm("pause"); return; }
        setConfirm(null);
        void run(async () => { await api.pause(false); }, "Couldn't change whether AI actions are paused. Try again.", "AI actions are on again.");
      }} />
    <SectionNotice id={noteId} tone="info" variant="line" quiet>Pausing stops new steps. Work already started may finish.</SectionNotice>
    {confirm === "pause" && !paused && <SectionNotice group="Confirm pausing AI actions" tone="warning" actions={<ActionRow>
      <Button type="button" variant="secondary" onClick={() => setConfirm(null)}>Keep running</Button>
      <Button type="button" variant="primary" disabled={busy} onClick={() => void run(async () => { await api.pause(true); }, "Couldn't pause AI actions. Try again.", "AI actions are paused.")}>Pause AI actions</Button>
    </ActionRow>}>No AI will be able to start new steps until you switch this off.</SectionNotice>}
    {tokens !== null && active.length === 0 && <SectionNotice tone="info" variant="line" quiet>No AI is connected.</SectionNotice>}
    {active.length > 0 && <ul aria-label="Connected AIs" className="divide-y divide-edge-subtle">{active.map((t) => <li className="space-y-2 break-words py-2 text-sm" key={t.id}>
      <p className="font-semibold text-ink">{agentText(t.name, 120)}</p>
      <p className="text-ink-muted">{tokenSource(t)} · Last used: {agentWhen(t.last_used_at)}</p>
      {typeof confirm === "object" && confirm?.id === t.id
        ? <SectionNotice group="Confirm cutting off access" tone="warning" actions={<ActionRow>
          <Button type="button" variant="secondary" onClick={() => setConfirm(null)}>Keep access</Button>
          <Button type="button" variant="destructive" disabled={busy} onClick={() => void run(async () => { await api.revoke(t.id); }, "Couldn't cut that off. Try again.", "Cut off. That AI can no longer reach StagePilot.")}>Cut off this AI</Button>
        </ActionRow>}>This AI won&apos;t be able to reach StagePilot again until you connect it again.</SectionNotice>
        : <Button aria-label={"Cut off " + agentText(t.name, 120)} type="button" variant="secondary" disabled={busy} onClick={() => setConfirm(t)}>Cut off</Button>}
    </li>)}</ul>}
    {notice && <SectionNotice tone="success" role="status" variant="line">{notice}</SectionNotice>}
    {error && <SectionNotice tone="danger" variant="line" role="alert" actions={<Button type="button" variant="secondary" onClick={() => { setError(""); setRevision((n) => n + 1); }}>Try again</Button>}>{error}</SectionNotice>}
    <SectionNotice tone="info" variant="line" quiet testId="open-on-computer">{OPEN_ON_COMPUTER}</SectionNotice>
  </SettingsSection>;
}
