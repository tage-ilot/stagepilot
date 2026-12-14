import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import { activeAgentTokens, agentAction, agentText, agentWhen, AI_LIMITS, tokenSource, type AgentAudit, type AgentScope, type AgentSummary, type AgentToken } from "../agentAccess";
import { agentAdmin, apiOrigin } from "../api";
import { agentError } from "../hooks/useAgentAccess";
import { ActionRow, PanelBody, SectionNotice, SettingsSection, StatusSummary } from "./sections";
import { Button } from "./ui/Button";
import { Field } from "./ui/Field";
import { Input } from "./ui/Input";
import { Select } from "./ui/Select";
import { Switch } from "./ui/Switch";
import { AiHabitsSection, type HabitsApi } from "./AiHabitsSection";
import { AiRoutinesSection, type RoutinesApi } from "./AiRoutinesSection";
import { AiWebSection, type WebAiApi } from "./AiWebSection";
import type { RemoteFacts } from "../webAiAddress";
import { Badge } from "./ui/Badge";

const NO_REMOTE: RemoteFacts = { on: false, url: null };
const accessWords = { read: "Can look at StagePilot", propose: "Can look and prepare setups for me to approve" };
const origin = new URL(apiOrigin, window.location.href).origin;
const mcp = origin + "/mcp";

// Only the Claude Desktop configuration contains the access code. For terminal apps, use a
// named environment value separately so the copied command doesn't put the code in shell history.
function Recipes({ secret, copy, download }: { secret: string; copy: (text: string) => void; download: () => void }) {
  const recipes: [string, string][] = [
    ["Claude Desktop", JSON.stringify({ mcpServers: { stagepilot: { command: "node", args: ["/path/to/stagepilot-mcp.mjs"], env: { STAGEPILOT_TOKEN: secret, STAGEPILOT_URL: origin } } } }, null, 2)],
    ["Claude Code", 'claude mcp add --transport http stagepilot ' + mcp + ' --header "Authorization: Bearer ${STAGEPILOT_TOKEN}"'],
    ["Codex", '[mcp_servers.stagepilot]\nurl = "' + mcp + '"\nbearer_token_env_var = "STAGEPILOT_TOKEN"'],
    ["Other apps", 'MCP address: ' + mcp + '\nAuthorization: Bearer <access code>\nHTTP tools: ' + origin + '/api/v1/agent/tools'],
  ];
  return <div className="space-y-3">
    <SectionNotice tone="info" variant="line">For Claude Desktop, download the file and replace the example path with where you saved it. For terminal apps, set STAGEPILOT_TOKEN to the access code separately.</SectionNotice>
    <Button type="button" variant="secondary" onClick={download}>Download the connector file</Button>
    {recipes.map(([app, text]) => <div className="space-y-2" key={app}>
      <h4 className="text-type-text-strong font-bold text-ink">{app}</h4>
      <pre className="whitespace-pre-wrap break-words rounded-ds-lg bg-surface-950 p-3 font-mono text-type-body-sm text-ink-body">{text}</pre>
      <Button aria-label={`Copy ${app} instructions`} type="button" variant="secondary" onClick={() => copy(text)}>Copy instructions</Button>
    </div>)}
  </div>;
}

export function ConnectAiSetupPanel({ summary, onChange, api = agentAdmin, habitsApi = agentAdmin, routinesApi = agentAdmin, webApi = agentAdmin, remote = NO_REMOTE }: {
  summary: AgentSummary | null;
  onChange: () => void;
  /** What Remote Access says about itself (on, its public address): the address for web apps is built from this and nothing else. */
  remote?: RemoteFacts;
  webApi?: WebAiApi;
  api?: Pick<typeof agentAdmin, "tokens" | "audit" | "create" | "revoke" | "pause" | "bridge">;
  habitsApi?: HabitsApi;
  routinesApi?: RoutinesApi;
}) {
  const id = useId();
  const [tokens, setTokens] = useState<AgentToken[]>([]);
  const [activity, setActivity] = useState<AgentAudit[]>([]);
  const [name, setName] = useState("");
  const [scope, setScope] = useState<AgentScope>("propose");
  const [webOn, setWebOn] = useState(false);
  const [fromInternet, setFromInternet] = useState(false);
  const [secret, setSecret] = useState<string | null>(null);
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
  }, [api, revision]);
  const refresh = () => { setRevision((value) => value + 1); onChange(); };
  const run = async (work: () => Promise<void>, fallback: string) => {
    if (busy) return;
    setBusy(true); setError(""); setNotice("");
    try { await work(); }
    catch (cause) { if (alive.current) setError(agentError(cause, fallback)); }
    finally { if (alive.current) setBusy(false); }
  };
  const create = (event: FormEvent) => {
    event.preventDefault();
    if (secret || !name.trim()) return;
    void run(async () => {
      const created = await (webOn && fromInternet ? api.create(name.trim(), scope, true) : api.create(name.trim(), scope));
      onChange();
      if (alive.current) {
        setSecret(created.secret); setName(""); setFromInternet(false); setRevision((value) => value + 1);
      }
    }, "Couldn't create access. Use a shorter name and try again.");
  };
  const copy = (text: string) => {
    void navigator.clipboard?.writeText(text).then(() => setNotice("Copied."), () => setError("Couldn't copy. Select the text and copy it."));
    if (!navigator.clipboard) setError("Couldn't copy. Select the text and copy it.");
  };
  const download = () => void run(async () => {
    const blob = await api.bridge();
    if (!alive.current) return;
    const url = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = url; link.download = "stagepilot-mcp.mjs";
    link.click();
    window.setTimeout(() => URL.revokeObjectURL(url), 1000);
  }, "Couldn't download the file. Try again.");
  const active = activeAgentTokens(tokens);
  const visible = tokens.filter((t) => t.revoked_at === null);
  return <div data-testid="connect-ai">
    <PanelBody summaryAt="top" summary={<StatusSummary label="Status" variant="cards" items={[
      { label: "Access", value: active.length ? `${active.length} ${active.length === 1 ? "AI can" : "AIs can"} reach StagePilot` : "No AI connected" },
      { label: "Requests waiting", value: summary?.pending ?? "—", tabular: true },
      { label: "AI actions", value: summary ? (summary.paused ? "Paused" : "Not paused") : "Checking…", tone: summary?.paused ? "warn" : undefined },
      { label: "Last used", value: agentWhen(active.reduce<number | null>((latest, t) => t.last_used_at !== null && (latest === null || t.last_used_at > latest) ? t.last_used_at : latest, null), "Never") },
    ]} />}
      settings={<form onSubmit={create} className="space-y-3">
        <SettingsSection busy={busy || secret !== null} columns="pair" title="Create access" testId="create-ai-access">
          <Field label="Name"><Input autoComplete="off" maxLength={60} placeholder="Claude on my laptop" required value={name} onChange={(e) => setName(e.target.value)} /></Field>
          <Field label="What this AI can do" hint={<><span className="font-semibold text-ink" data-testid="access-description">{accessWords[scope]}.</span> Preparing setups is recommended. You still approve every request.</>}><Select value={scope} onChange={(e) => setScope(e.target.value === "read" ? "read" : "propose")}>
            <option value="propose">{accessWords.propose}</option><option value="read">{accessWords.read}</option>
          </Select></Field>
          {webOn && <label className="flex min-h-ds-touch-target touch-manipulation items-center gap-2 rounded-ds-lg bg-surface-900/60 px-3 py-2.5 text-sm text-ink-body">
            <input checked={fromInternet} className="accent-integration-backend" onChange={(e) => setFromInternet(e.target.checked)} type="checkbox" />
            Also let this access work from the internet
          </label>}
          {webOn && <SectionNotice tone="info" variant="line" quiet>Off by default. With it ticked, this access code also works through your Remote Access address, from anywhere.</SectionNotice>}
        </SettingsSection>
        {!secret && <ActionRow><Button disabled={busy} type="submit" variant="primary">Create access</Button></ActionRow>}
        {secret && <SectionNotice group="New access code" tone="info" neutral>
          <p className="font-semibold">Copy it now, it cannot be shown again</p>
          <output className="break-all font-mono" aria-label="Access code">{secret}</output>
          <ActionRow className="my-3">
            <Button type="button" variant="secondary" onClick={() => copy(secret)}>Copy access code</Button>
            <Button type="button" variant="secondary" onClick={() => { setSecret(null); setNotice(""); }}>Hide access code</Button>
          </ActionRow>
        </SectionNotice>}
        {secret && <Recipes secret={secret} copy={copy} download={download} />}
      </form>}
      content={<>
        <AiWebSection api={webApi} remote={remote} onChange={onChange} onLoaded={setWebOn} />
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
                  await api.revoke(t.id); refresh(); if (alive.current) { setConfirm(null); setSecret(null); setNotice("Access removed."); }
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
