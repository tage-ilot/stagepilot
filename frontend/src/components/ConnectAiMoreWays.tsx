import { useEffect, useRef, useState, type FormEvent } from "react";
import type { AgentScope } from "../agentAccess";
import { accessWords } from "../agentAccess";
import { LOCAL_MCP_ADDRESS, LOCAL_ORIGIN } from "../localMcpAddress";
import { agentAdmin } from "../api";
import { agentError } from "../hooks/useAgentAccess";
import type { RemoteFacts } from "../webAiAddress";
import { AiWebSection, type WebAiApi } from "./AiWebSection";
import { ActionRow, SectionNotice, SettingsSection } from "./sections";
import { Button } from "./ui/Button";
import { Field } from "./ui/Field";
import { Input } from "./ui/Input";
import { Select } from "./ui/Select";

const origin = LOCAL_ORIGIN;
const mcp = LOCAL_MCP_ADDRESS;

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

/**
 * "More ways to connect": what the Connect an AI page had before the prompt button, unchanged. The create form (with its one-time access
 * code box), the recipe for each app, the connector file, and Claude and ChatGPT on the web. LAN and desktop only.
 */
export function ConnectAiMoreWays({ onChange, onCreated, remote, webApi = agentAdmin, api = agentAdmin, reloadKey = 0 }: {
  /** Something about AI access changed (the header's counts must be read again). */
  onChange: () => void;
  /** An access was made here: the list of Connected AIs must be read again. */
  onCreated?: () => void;
  remote: RemoteFacts;
  webApi?: WebAiApi;
  api?: Pick<typeof agentAdmin, "create" | "bridge">;
  /** Bumped when the web switch was changed from somewhere else (the prompt button). */
  reloadKey?: number;
}) {
  const [name, setName] = useState("");
  const [scope, setScope] = useState<AgentScope>("propose");
  const [webOn, setWebOn] = useState(false);
  const [fromInternet, setFromInternet] = useState(false);
  const [secret, setSecret] = useState<string | null>(null);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const alive = useRef(false);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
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
      if (alive.current) { setSecret(created.secret); setName(""); setFromInternet(false); onCreated?.(); }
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

  return <div className="space-y-4" data-testid="more-ways">
    <form onSubmit={create} className="space-y-3">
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
    </form>
    <AiWebSection api={webApi} remote={remote} onChange={onChange} onLoaded={setWebOn} reloadKey={reloadKey} />
    {notice && <SectionNotice tone="success" role="status" variant="line">{notice}</SectionNotice>}
    {error && <SectionNotice tone="danger" variant="line" role="alert" actions={<Button type="button" variant="secondary" onClick={() => setError("")}>Dismiss</Button>}>{error}</SectionNotice>}
  </div>;
}
