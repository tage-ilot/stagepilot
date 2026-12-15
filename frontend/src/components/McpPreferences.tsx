import { useEffect, useId, useRef, useState } from "react";
import { agentText } from "../agentAccess";
import { agentAdmin, ApiError } from "../api";
import { connectPrompt } from "../connectAiPrompt";
import { agentError } from "../hooks/useAgentAccess";
import { LOCAL_MCP_ADDRESS } from "../localMcpAddress";
import { mcpAddress, type RemoteFacts } from "../webAiAddress";
import { PromptByHand, toClipboard, usePromptDelivery, type WriteText } from "./PromptDelivery";
import { ActionRow, SectionNotice, SettingsSection } from "./sections";
import { Button } from "./ui/Button";
import { Switch } from "./ui/Switch";

export type PreferencesApi = Pick<typeof agentAdmin, "revokeAll" | "habits" | "setLearning" | "routines" | "setRoutinesGlobal">;
/** Only to ask whether the internet door for web AI apps is open (Revoke never opens it). */
export type RevokeWebApi = Pick<typeof agentAdmin, "oauth">;

export const REVOKE_QUESTION = "This disconnects every AI that was connected to StagePilot, and makes a new access code. The old ones stop working at once. The new prompt is copied for you.";
/** What is said when the clipboard would not take the new prompt: the box below holds it. */
export const REVOKED = "All MCP access was revoked.";
export const REVOKED_AND_COPIED = "All MCP access was revoked. A new prompt was copied: paste it into your AI.";
const NO_PROMPT = "All MCP access was revoked, but StagePilot could not build the new prompt. Press Copy prompt to make a new access.";
const NO_REMOTE: RemoteFacts = { on: false, url: null };

/** The server's own plain words for what it refused, or the fallback when it said nothing a person can read. */
function problem(cause: unknown, fallback: string): string {
  if (cause instanceof ApiError && cause.status !== 401 && cause.status !== 403) return agentText(cause.message, 300);
  return agentError(cause, fallback);
}

/**
 * MCP Preferences: exactly three controls. A button that ends every AI's access at once and makes ONE new access (after a plain question),
 * copying its prompt exactly as Copy prompt does, and two switches that save when they are flipped. Each switch reads what the server says
 * when this opens; there is no Save button. The new access code goes to the clipboard (or, if the browser refuses, into the by-hand box)
 * and nowhere else: not the DOM, storage, a URL or the console.
 */
export function McpPreferences({ api = agentAdmin, webApi = agentAdmin, remote = NO_REMOTE, writeText = toClipboard, defaultAsking = false }: {
  api?: PreferencesApi;
  webApi?: RevokeWebApi;
  /** What Remote Access says about itself, live: the new prompt's address and whether it may be used over the internet follow it. */
  remote?: RemoteFacts;
  writeText?: WriteText;
  /** For the gallery: start with the Revoke MCP Access question showing. */
  defaultAsking?: boolean;
}) {
  const learnNote = useId();
  const routinesNote = useId();
  const [learning, setLearning] = useState<boolean | null>(null);
  const [routines, setRoutines] = useState<boolean | null>(null);
  const [asking, setAsking] = useState(defaultAsking);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [revision, setRevision] = useState(0);
  const lock = useRef(false);
  const alive = useRef(false);
  const latest = useRef(remote);
  const { byHand, deliver, clear: clearByHand } = usePromptDelivery(writeText, alive);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  useEffect(() => { latest.current = remote; });
  useEffect(() => {
    const abort = new AbortController();
    void Promise.all([api.habits(abort.signal), api.routines(abort.signal)]).then(([habits, saved]) => {
      if (!abort.signal.aborted) { setLearning(habits.learning); setRoutines(saved.global); }
    }).catch((cause) => {
      if (!abort.signal.aborted) setError(problem(cause, "Couldn't load MCP preferences. Try again."));
    });
    return () => abort.abort();
  }, [api, revision]);

  // One change at a time, even if a control is pressed twice before the screen has caught up.
  const run = async (work: () => Promise<void>, fallback: string, done = "") => {
    if (lock.current) return;
    lock.current = true;
    setBusy(true); setError(""); setNotice(""); clearByHand();
    try { await work(); if (alive.current && done) setNotice(done); }
    catch (cause) { if (alive.current) setError(problem(cause, fallback)); }
    finally { lock.current = false; if (alive.current) setBusy(false); }
  };

  // Ends every access and makes the new one in ONE server step; only then is the prompt built and copied. Whether the new access may be
  // used over the internet is decided first, exactly as Copy prompt decides it (Remote Access on, an address, and the web switch on).
  const revoke = async () => {
    const live = latest.current;
    const target = live.on ? mcpAddress(live.url) : null;
    const internet = target !== null && (await webApi.oauth().then((web) => web.remote_enabled && web.enabled));
    const made = await api.revokeAll(internet);
    if (!alive.current) return;
    setAsking(false);
    let text: string;
    try { text = connectPrompt(internet && target ? target : LOCAL_MCP_ADDRESS, made.secret); }
    catch { setError(NO_PROMPT); return; }
    setNotice(await deliver(text) ? REVOKED_AND_COPIED : REVOKED);
  };

  return <div className="space-y-4" data-testid="mcp-preferences">
    <SettingsSection aria-label="MCP Preferences controls" columns="single" divided testId="mcp-controls">
      {!asking && <ActionRow>
        <Button type="button" variant="secondary" disabled={busy} onClick={() => { setNotice(""); setError(""); setAsking(true); }}>Revoke MCP Access</Button>
      </ActionRow>}
      {asking && <SectionNotice group="Confirm revoke MCP access" tone="warning" actions={<ActionRow>
        <Button type="button" variant="secondary" disabled={busy} onClick={() => setAsking(false)}>Cancel</Button>
        <Button type="button" variant="destructive" disabled={busy} onClick={() => void run(revoke, "Couldn't revoke MCP access. Nothing was changed. Try again.")}>Revoke MCP Access</Button>
      </ActionRow>}>{REVOKE_QUESTION}</SectionNotice>}
      <Switch label="Allow persistent local context" aria-describedby={learnNote} disabled={busy || learning === null} checked={learning ?? false}
        onChange={(event) => {
          const enabled = event.target.checked;
          void run(async () => { const saved = await api.setLearning(enabled); if (alive.current) setLearning(saved.learning); }, "Couldn't change that. Try again.");
        }} />
      <SectionNotice id={learnNote} tone="info" variant="line" quiet>What StagePilot notices about how you set things up stays on this computer and is never sent anywhere.</SectionNotice>
      <Switch label="Allow agentic routines" aria-describedby={routinesNote} disabled={busy || routines === null} checked={routines ?? false}
        onChange={(event) => {
          const enabled = event.target.checked;
          void run(async () => { const saved = await api.setRoutinesGlobal(enabled); if (alive.current) setRoutines(saved.global); }, "Couldn't change that. Try again.");
        }} />
      <SectionNotice id={routinesNote} tone="info" variant="line" quiet>When off, saved routines always wait for you.</SectionNotice>
    </SettingsSection>
    {byHand !== null && <PromptByHand text={byHand} writeText={writeText} onHide={clearByHand}
      onCopied={() => { if (alive.current) { clearByHand(); setNotice(REVOKED_AND_COPIED); } }}
      onFailed={() => { if (alive.current) setError("Couldn't copy. Select the prompt and copy it."); }} />}
    {notice && <SectionNotice live tone="success" role="status" variant="line" testId="mcp-notice">{notice}</SectionNotice>}
    {error && <SectionNotice tone="danger" variant="line" role="alert" actions={learning === null || routines === null ? <Button type="button" variant="secondary" onClick={() => { setError(""); setRevision((value) => value + 1); }}>Try again</Button> : undefined}>{error}</SectionNotice>}
  </div>;
}
