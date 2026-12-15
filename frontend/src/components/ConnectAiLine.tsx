import { useEffect, useId, useRef, useState } from "react";
import { LOCAL_MCP_ADDRESS } from "../localMcpAddress";
import { agentAdmin } from "../api";
import { connectPrompt, INTERNET_QUESTION, promptAccessExpiry, promptAccessName, REMOTE_OFF_NOTE } from "../connectAiPrompt";
import { agentError } from "../hooks/useAgentAccess";
import { mcpAddress, type RemoteFacts } from "../webAiAddress";
import { ActionButton, ActionRow, SectionNotice, SettingsSection } from "./sections";
import { Button } from "./ui/Button";

const COPIED = "Copied. Paste it into your AI.";
const LOCAL_ONLY = "Copied with the local address, so it works only on this network. Internet access stays off.";
const NO_ADDRESS_YET = "Copied with the local address: Remote Access has no address yet.";

export type PromptApi = Pick<typeof agentAdmin, "create" | "revoke">;
/** The one switch the prompt button may turn on, after the person says yes: AI apps reaching StagePilot over the internet. */
export type WebAiApi = Pick<typeof agentAdmin, "oauth" | "setOauthSwitch">;

const toClipboard = (text: string): Promise<void> => navigator.clipboard ? navigator.clipboard.writeText(text) : Promise.reject(new Error("no clipboard"));

/**
 * "Model context protocol access": ONE line in the Backend configuration. A button that makes a fresh access and copies a ready prompt
 * for the person's AI, and, only while Remote Access is off, the note that the internet needs it. The access code goes into the prompt
 * and the clipboard and nowhere else: it is not drawn, kept, stored or logged. Only if the clipboard is refused is the prompt shown
 * once in a read-only box. LAN and desktop only: the page does not draw it for a phone.
 */
export function ConnectAiLine({ remote, api = agentAdmin, webApi = agentAdmin, writeText = toClipboard }: {
  /** What Remote Access says about itself, live: the note and the address follow it. */
  remote: RemoteFacts;
  api?: PromptApi;
  webApi?: WebAiApi;
  /** For the gallery: how the prompt reaches the clipboard (the browser's own by default). */
  writeText?: (text: string) => Promise<void>;
}) {
  const noteId = useId();
  const [busy, setBusy] = useState(false);
  const [asking, setAsking] = useState(false);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [byHand, setByHand] = useState<string | null>(null);
  const lock = useRef(false);
  const alive = useRef(false);
  const latest = useRef(remote);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  useEffect(() => { latest.current = remote; });

  const noteShown = remote.known !== false && !remote.on;

  // Makes one access, builds the prompt and puts it on the clipboard. `internet`: the web switch is on and Remote Access has an address.
  const finish = async (said: string, forceLocal = false) => {
    const live = latest.current;
    const address = live.on && !forceLocal ? mcpAddress(live.url) : null;
    const internet = address !== null;
    const created = await api.create(promptAccessName(), "propose", internet, promptAccessExpiry());
    let text: string;
    try { text = connectPrompt(address ?? LOCAL_MCP_ADDRESS, created.secret); }
    catch (cause) { void api.revoke(created.id).catch(() => undefined); throw cause; }
    if (!alive.current) return;
    try {
      await writeText(text);
      if (alive.current) setNotice(said);
    } catch {
      if (alive.current) { setByHand(text); setNotice(""); }
    }
  };

  const start = async (work: () => Promise<void>, fallback: string) => {
    if (lock.current) return;
    lock.current = true;
    setBusy(true); setError(""); setNotice(""); setByHand(null);
    try { await work(); }
    catch (cause) { if (alive.current) setError(agentError(cause, fallback)); }
    finally { lock.current = false; if (alive.current) setBusy(false); }
  };

  const press = () => void start(async () => {
    const live = latest.current;
    if (live.on && mcpAddress(live.url) === null) { await finish(NO_ADDRESS_YET, true); return; }
    if (live.on) {
      const web = await webApi.oauth();
      if (!web.remote_enabled) { await finish(NO_ADDRESS_YET, true); return; }
      // The internet door is opened only by the person's own answer to this question.
      if (!web.enabled) { setAsking(true); return; }
    }
    await finish(COPIED);
  }, "Couldn't make the prompt. Try again.");

  const allow = () => void start(async () => {
    await webApi.setOauthSwitch(true);
    if (alive.current) setAsking(false);
    await finish(COPIED);
  }, "Couldn't turn on internet access. Try again.");

  const keepLocal = () => {
    setAsking(false);
    void start(async () => { await finish(LOCAL_ONLY, true); }, "Couldn't make the prompt. Try again.");
  };

  const copyAgain = () => {
    if (byHand === null) return;
    void writeText(byHand).then(
      () => { if (alive.current) { setByHand(null); setNotice(COPIED); } },
      () => { if (alive.current) setError("Couldn't copy. Select the prompt and copy it."); },
    );
  };

  return <SettingsSection columns="single" divided title="Model context protocol access" testId="connect-ai-line">
    <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
      <ActionRow>
        <ActionButton aria-describedby={noteShown ? noteId : undefined} busy={busy} busyLabel="Copying…" label="Copy prompt" onClick={press} reason={asking ? "Answer the question below first." : undefined} tone="backend" variant="tinted" disabled={busy} />
      </ActionRow>
      {noteShown && <SectionNotice id={noteId} quiet testId="remote-off-note" tone="info" variant="line">{REMOTE_OFF_NOTE}</SectionNotice>}
    </div>
    {asking && <SectionNotice group="Let AI apps reach StagePilot over the internet" tone="warning" actions={<ActionRow>
      <Button type="button" variant="secondary" disabled={busy} onClick={keepLocal}>Copy the local prompt instead</Button>
      <Button type="button" variant="primary" disabled={busy} onClick={allow}>Allow and copy prompt</Button>
    </ActionRow>}>{INTERNET_QUESTION}</SectionNotice>}
    {byHand !== null && <SectionNotice group="Prompt to copy by hand" tone="info" neutral>
      <p className="font-semibold">Your browser did not let StagePilot copy it. Select the prompt, copy it and paste it into your AI. It is shown once.</p>
      <textarea aria-label="Prompt for your AI" className="mt-2 w-full rounded-ds-lg border border-edge bg-surface-950 p-3 font-mono text-type-body-sm text-ink-body" data-testid="prompt-by-hand" onFocus={(event) => event.currentTarget.select()} readOnly rows={12} value={byHand} />
      <ActionRow className="my-3">
        <Button type="button" variant="secondary" onClick={copyAgain}>Try copying again</Button>
        <Button type="button" variant="secondary" onClick={() => setByHand(null)}>Hide prompt</Button>
      </ActionRow>
    </SectionNotice>}
    {notice && <SectionNotice live testId="prompt-copied" tone="success" role="status" variant="line">{notice}</SectionNotice>}
    {error && <SectionNotice tone="danger" variant="line" role="alert">{error}</SectionNotice>}
  </SettingsSection>;
}
