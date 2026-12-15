import { useEffect, useId, useRef, useState } from "react";
import { accessWords, activeAgentTokens, agentAction, agentText, agentWhen, AI_LIMITS, tokenSource, type AgentAudit, type AgentSummary, type AgentToken } from "../agentAccess";
import { agentAdmin } from "../api";
import { agentError } from "../hooks/useAgentAccess";
import { ActionRow, PanelBody, SectionNotice, SettingsSection, StatusSummary } from "./sections";
import { Button } from "./ui/Button";
import { Switch } from "./ui/Switch";
import { AiHabitsSection, type HabitsApi } from "./AiHabitsSection";
import { AiRoutinesSection, type RoutinesApi } from "./AiRoutinesSection";
import { Badge } from "./ui/Badge";


/**
 * What is under the Connect an AI line once someone opens it: Status, Connected AIs, AI actions, Activity, what StagePilot has learned
 * and the routines. Making access (the prompt button and "More ways to connect") is in `ConnectAiLine` and `ConnectAiMoreWays`.
 */
export function ConnectAiSetupPanel({ summary, onChange, api = agentAdmin, habitsApi = agentAdmin, routinesApi = agentAdmin, reloadKey = 0 }: {
  summary: AgentSummary | null;
  onChange: () => void;
  /** Changed when an access was made elsewhere on the page (the prompt button): the list is read again. */
  reloadKey?: number;
  api?: Pick<typeof agentAdmin, "tokens" | "audit" | "revoke" | "pause">;
  habitsApi?: HabitsApi;
  routinesApi?: RoutinesApi;
}) {
  const id = useId();
  const [tokens, setTokens] = useState<AgentToken[]>([]);
  const [activity, setActivity] = useState<AgentAudit[]>([]);
  const [confirm, setConfirm] = useState<AgentToken | null>(null);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [revision, setRevision] = useState(0);
  const alive = useRef(false);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  useEffect(() => {
    const abort = new AbortController();
    void Promise.all([api.tokens(abort.signal), api.audit(abort.signal)]).then(([next, log]) => {
      if (!abort.signal.aborted) { setTokens(next); setActivity(log); }
    }).catch((cause) => {
      if (!abort.signal.aborted) setError(agentError(cause, "Couldn't load AI access. Try again."));
    });
    return () => abort.abort();
  }, [api, revision, reloadKey]);
  const refresh = () => { setRevision((value) => value + 1); onChange(); };
  const run = async (work: () => Promise<void>, fallback: string) => {
    if (busy) return;
    setBusy(true); setError(""); setNotice("");
    try { await work(); }
    catch (cause) { if (alive.current) setError(agentError(cause, fallback)); }
    finally { if (alive.current) setBusy(false); }
  };
  const active = activeAgentTokens(tokens);
  const visible = tokens.filter((t) => t.revoked_at === null);
  return <div data-testid="connect-ai">
    <PanelBody summaryAt="top" summary={<StatusSummary label="Status" variant="cards" items={[
      { label: "Access", value: active.length ? `${active.length} ${active.length === 1 ? "AI can" : "AIs can"} reach StagePilot` : "No AI connected" },
      { label: "Requests waiting", value: summary?.pending ?? "—", tabular: true },
      { label: "AI actions", value: summary ? (summary.paused ? "Paused" : "Not paused") : "Checking…", tone: summary?.paused ? "warn" : undefined },
      { label: "Last used", value: agentWhen(active.reduce<number | null>((latest, t) => t.last_used_at !== null && (latest === null || t.last_used_at > latest) ? t.last_used_at : latest, null), "Never") },
    ]} />}
      content={<>
        <SettingsSection columns="single" divided title="Connected AIs" testId="connected-ais">
          {visible.length === 0 && <SectionNotice tone="info" variant="line" quiet>No access has been created.</SectionNotice>}
          <ul className="divide-y divide-edge-subtle">{visible.map((t) => <li className="space-y-2 break-words py-2 text-sm" key={t.id}>
            <p className="flex flex-wrap items-center gap-2 font-semibold text-ink">{agentText(t.name, 120)}{t.remote_ok && <Badge tone="info" data-testid="works-from-internet">Works from the internet</Badge>}</p>
            <p>{accessWords[t.scopes.includes("propose") ? "propose" : "read"]}</p>
            {t.source === "oauth" && <p data-testid="web-source">{tokenSource(t)}</p>}
            {t.source !== "oauth" && <p className="text-ink-muted" data-testid="web-source">Made here</p>}
            <p className="text-ink-muted">Created: {agentWhen(t.created_at)} · Last used: {agentWhen(t.last_used_at)} · Expires: {agentWhen(t.expires_at, "No expiry")}</p>
            {confirm?.id !== t.id ? <Button aria-label={'Remove access for ' + agentText(t.name, 120)} type="button" variant="secondary" disabled={busy} onClick={() => setConfirm(t)}>Remove access</Button> :
              <SectionNotice group="Confirm remove access" tone="warning" actions={<ActionRow>
                <Button type="button" variant="secondary" onClick={() => setConfirm(null)}>Keep access</Button>
                <Button type="button" variant="destructive" disabled={busy} onClick={() => void run(async () => {
                  await api.revoke(t.id); refresh(); if (alive.current) { setConfirm(null); setNotice("Access removed."); }
                }, "Couldn't remove access. Try again.")}>Confirm remove access</Button>
              </ActionRow>}>This AI won't be able to reach StagePilot.</SectionNotice>}
          </li>)}</ul>
        </SettingsSection>
        <SettingsSection columns="single" divided title="AI actions" testId="ai-actions">
          <Switch label="Pause AI actions" disabled={busy || summary === null} checked={summary?.paused ?? false} aria-describedby={id} onChange={(e) => {
            const paused = e.target.checked;
            void run(async () => { await api.pause(paused); refresh(); }, "Couldn't change whether AI actions are paused. Try again.");
          }} />
          <SectionNotice id={id} tone="info" variant="line" quiet>Pausing stops new steps. Work already started may finish.</SectionNotice>
          <ul className="list-disc space-y-1 pl-4 text-sm">{AI_LIMITS.map((limit) => <li key={limit}>{limit}</li>)}</ul>
        </SettingsSection>
        <SettingsSection columns="single" divided title="Activity" testId="ai-activity">
          {activity.length === 0 && <SectionNotice tone="info" variant="line" quiet>No activity yet.</SectionNotice>}
          <ul aria-label="Recent AI activity" className="divide-y divide-edge-subtle">{activity.map((event) => <li className="break-words py-2 text-sm" key={event.id}>
            {agentWhen(event.ts)} · {agentText(tokens.find((t) => t.id === event.token_id)?.name ?? "Unknown AI", 120)} · {agentAction(event.tool)} · <span className={event.ok ? "text-success-text" : "text-danger-text"}>{event.ok ? "OK" : "Failed"}</span>
          </li>)}</ul>
        </SettingsSection>
        <AiHabitsSection api={habitsApi} />
        <AiRoutinesSection api={routinesApi} onChange={onChange} />
      </>}
      notices={<>
        {notice && <SectionNotice tone="success" role="status" variant="line">{notice}</SectionNotice>}
        {error && <SectionNotice tone="danger" variant="line" role="alert" actions={<Button type="button" variant="secondary" onClick={() => { setError(""); refresh(); }}>Try again</Button>}>{error}</SectionNotice>}
      </>}
    />
  </div>;
}
