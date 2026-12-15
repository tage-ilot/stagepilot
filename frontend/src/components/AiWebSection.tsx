import { useEffect, useId, useRef, useState, type FormEvent } from "react";

import type { OauthSummary } from "../agentAccess";
import { agentText } from "../agentAccess";
import { agentAdmin, ApiError } from "../api";
import { agentError } from "../hooks/useAgentAccess";
import { MAX_EXTRA_RETURN_ADDRESSES, mcpAddress, returnAddressProblem, type RemoteFacts } from "../webAiAddress";
import { ActionRow, OptionalSection, SectionNotice, SettingsSection } from "./sections";
import { Button } from "./ui/Button";
import { Field } from "./ui/Field";
import { Input } from "./ui/Input";
import { Switch } from "./ui/Switch";

export type WebAiApi = Pick<typeof agentAdmin, "oauth" | "setOauthSwitch" | "setRedirectAllow">;

function Steps({ app, steps }: { app: string; steps: string[] }) {
  return <div className="space-y-1">
    <h4 className="text-type-text-strong font-bold text-ink">{app}</h4>
    <ol className="list-decimal space-y-1 pl-5 text-sm">{steps.map((step) => <li key={step}>{step}</li>)}</ol>
  </div>;
}

/** "Claude and ChatGPT on the web": the switch, the address to paste, the extra return addresses. LAN and desktop only. */
export function AiWebSection({ api = agentAdmin, remote, onChange, onLoaded, reloadKey = 0 }: { api?: WebAiApi; remote: RemoteFacts; onChange?: () => void; /** Tells the page whether web apps are switched on (the create form offers "works from the internet" only then). */ onLoaded?: (enabled: boolean) => void; /** Changed when the switch was turned on somewhere else (the prompt button): read it again. */ reloadKey?: number }) {
  const noteId = useId();
  const [data, setData] = useState<OauthSummary | null>(null);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [asking, setAsking] = useState(false);
  const [revision, setRevision] = useState(0);
  const [draft, setDraft] = useState("");
  const [draftError, setDraftError] = useState("");
  const alive = useRef(false);
  const loaded = useRef(onLoaded);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  useEffect(() => { loaded.current = onLoaded; });
  useEffect(() => {
    const abort = new AbortController();
    void api.oauth(abort.signal).then((next) => { if (!abort.signal.aborted) { setData(next); setError(""); loaded.current?.(next.enabled); } }).catch((cause) => {
      if (!abort.signal.aborted) setError(agentError(cause, "Couldn't load this. Try again."));
    });
    return () => abort.abort();
  }, [api, revision, remote.on, reloadKey]);
  const reload = () => { setRevision((value) => value + 1); onChange?.(); };
  const run = async (work: () => Promise<void>, fallback: string, done = "") => {
    if (busy) return;
    setBusy(true); setError(""); setNotice("");
    try { await work(); if (alive.current) { setNotice(done); reload(); } }
    catch (cause) { if (alive.current) { setError(cause instanceof ApiError && cause.status === 422 ? agentText(cause.message, 300) : agentError(cause, fallback)); reload(); } }
    finally { if (alive.current) setBusy(false); }
  };

  const on = data?.enabled ?? false;
  const remoteUp = data?.remote_enabled ?? remote.on;
  const address = mcpAddress(remote.url);
  const extras = data?.redirect_allow ?? [];
  const copy = (text: string) => {
    void navigator.clipboard?.writeText(text).then(() => setNotice("Copied."), () => setError("Couldn't copy. Select the address and copy it."));
    if (!navigator.clipboard) setError("Couldn't copy. Select the address and copy it.");
  };
  const add = (event: FormEvent) => {
    event.preventDefault();
    const problem = returnAddressProblem(draft, extras);
    if (problem) { setDraftError(problem); return; }
    setDraftError("");
    void run(async () => { await api.setRedirectAllow([...extras, draft.trim()]); if (alive.current) setDraft(""); }, "Couldn't save that address. Try again.", "Address added.");
  };
  const switchReason = !on && !remoteUp ? "Turn on Remote Access first." : undefined;

  return <SettingsSection columns="single" divided title="Claude and ChatGPT on the web" testId="web-ai">
    <Switch label="Let Claude and ChatGPT in a browser connect" aria-describedby={noteId} checked={on || asking} disabled={busy || data === null || switchReason !== undefined}
      onChange={(e) => {
        if (e.target.checked) { setAsking(true); setNotice(""); return; }
        setAsking(false);
        void run(async () => { await api.setOauthSwitch(false); }, "Couldn't switch that off. Try again.", "Switched off. Apps in a browser can no longer connect or reach StagePilot.");
      }} />
    <SectionNotice id={noteId} tone="info" variant="line" quiet>
      {switchReason ?? (on ? "On. Each app still needs your approval, and you can cut any of them off below." : "Off. Nothing is open to apps in a browser.")}
    </SectionNotice>
    {data !== null && !remoteUp && <SectionNotice tone="warning" variant="line" testId="web-ai-remote-off">
      {on ? "Remote Access is off, so these apps cannot reach StagePilot. Their connections are kept for when it is back on. " : ""}Turn on Remote Access first: choose Internet under Connection Access above.
    </SectionNotice>}
    {asking && !on && <SectionNotice group="Confirm letting web apps connect" tone="warning" actions={<ActionRow>
      <Button type="button" variant="secondary" onClick={() => setAsking(false)}>Keep it off</Button>
      <Button type="button" variant="primary" disabled={busy} onClick={() => void run(async () => { await api.setOauthSwitch(true); if (alive.current) setAsking(false); }, "Couldn't switch that on. Try again.", "On. Add the address below to Claude or ChatGPT.")}>Let apps connect</Button>
    </ActionRow>}>
      <p className="font-semibold">This opens a few addresses on your Remote Access link.</p>
      <ul className="list-disc pl-4">
        <li>Claude and ChatGPT in a browser can ask to connect. Nothing else on StagePilot opens.</li>
        <li>A connected app can look at your plans, songs and connections, and prepare setups. Only you can approve them.</li>
        <li>Every connection asks you first, and you can cut any of them off at any time.</li>
      </ul>
    </SectionNotice>}

    {on && remoteUp && <div className="space-y-3" data-testid="web-ai-address">
      <Field label="The address to paste into the app" hint={remote.temporary ? "This address changes whenever Remote Access restarts." : undefined}>
        {address ? <div className="flex flex-wrap items-center gap-2">
          <output aria-label="Address for Claude and ChatGPT" className="min-w-0 break-all rounded-ds-lg bg-surface-950 px-3 py-2 font-mono text-sm text-ink">{address}</output>
          <Button type="button" variant="secondary" onClick={() => copy(address)}>Copy address</Button>
        </div> : <SectionNotice tone="warning" variant="line">StagePilot does not know your Remote Access address yet. Wait for it to connect.</SectionNotice>}
      </Field>
      <Steps app="Claude" steps={["Open Claude and go to Customize > Connectors.", "Choose Add, then Add custom connector.", "Paste the address, then choose Continue and Add.", "Choose Connect and sign in to StagePilot when asked."]} />
      <Steps app="ChatGPT" steps={["Open ChatGPT Plugins and choose the plus button, then Add custom MCP server.", "Give it a name and paste the address under Connection.", "Choose OAuth for authentication and continue.", "Sign in to StagePilot when asked."]} />
      <SectionNotice tone="info" variant="line" quiet>Menu names may change. After you sign in, StagePilot asks you to allow the app.</SectionNotice>
    </div>}
    {data !== null && data.connections > 0 && <SectionNotice tone="info" variant="line" testId="web-ai-count">
      {data.connections === 1 ? "1 app is connected from the web." : `${data.connections} apps are connected from the web.`} They are listed under Connected AIs.
    </SectionNotice>}

    <OptionalSection title="Other apps' return addresses" variant="activity" summary={extras.length ? `${extras.length} added` : "None added"} testId="web-ai-return">
      <div className="space-y-3 py-2">
        <SectionNotice tone="warning" variant="line">Adding an address lets that site's app ask to connect to your StagePilot. Only add a site you trust.</SectionNotice>
        {extras.length > 0 && <ul aria-label="Added return addresses" className="divide-y divide-edge-subtle">{extras.map((uri) => <li className="flex flex-wrap items-center justify-between gap-2 py-2 text-sm" key={uri}>
          <span className="min-w-0 break-all font-mono">{agentText(uri, 200)}</span>
          <Button aria-label={`Remove ${agentText(uri, 200)}`} type="button" variant="secondary" disabled={busy} onClick={() => void run(async () => { await api.setRedirectAllow(extras.filter((item) => item !== uri)); }, "Couldn't remove that address. Try again.", "Address removed.")}>Remove</Button>
        </li>)}</ul>}
        <form className="space-y-2" onSubmit={add}>
          <Field label="Add an exact address" hint="Starts with https://. Up to five." error={draftError || undefined}>
            <Input autoComplete="off" maxLength={200} placeholder="https://example.com/oauth/callback" value={draft} onChange={(e) => { setDraft(e.target.value); setDraftError(""); }} />
          </Field>
          <ActionRow><Button disabled={busy || extras.length >= MAX_EXTRA_RETURN_ADDRESSES} type="submit" variant="secondary">Add address</Button></ActionRow>
        </form>
      </div>
    </OptionalSection>
    {notice && <SectionNotice tone="success" role="status" variant="line">{notice}</SectionNotice>}
    {error && <SectionNotice tone="danger" variant="line" role="alert" actions={<Button type="button" variant="secondary" onClick={() => { setError(""); reload(); }}>Try again</Button>}>{error}</SectionNotice>}
  </SettingsSection>;
}
