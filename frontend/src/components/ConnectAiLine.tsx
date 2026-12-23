import { useEffect, useId, useRef, useState } from "react";
import { LOCAL_MCP_ADDRESS } from "../localMcpAddress";
import { agentAdmin } from "../api";
import { connectPrompt, INTERNET_QUESTION, promptAccessExpiry, promptAccessName, REMOTE_OFF_NOTE } from "../connectAiPrompt";
import { agentError } from "../hooks/useAgentAccess";
import { mcpAddress, type RemoteFacts } from "../webAiAddress";
import { ActionButton, ActionRow, SectionNotice, SettingsSection } from "./sections";
import { Button } from "./ui/Button";
import { PromptByHand, toClipboard, usePromptDelivery, type WriteText } from "./PromptDelivery";
import type { ReactNode } from "react";

const COPIED = "Copied. Paste it into your AI.";
const LOCAL = "Copied with the local address. Your AI also needs an access code: press Copy access code and put it in the AI app's MCP settings.";
const LOCAL_ONLY = "Copied with the local address, so it works only on this network and needs an access code (Copy access code). Internet access stays off.";
const NO_ADDRESS_YET = "Copied with the local address: Remote Access has no address yet. Your AI also needs an access code (Copy access code).";
const CODE_COPIED = "Access code copied. Paste it into your AI app's MCP settings, not into a chat.";
export const CODE_HINT = "Copy access code is only for an app that can't sign in, or without Remote Access.";

export type PromptApi = Pick<typeof agentAdmin, "create" | "revoke">;
/** The one switch the prompt button may turn on, after the person says yes: AI apps reaching StagePilot over the internet. */
export type WebAiApi = Pick<typeof agentAdmin, "oauth" | "setOauthSwitch">;

/**
 * "Model context protocol access": Copy prompt copies a short prompt with no secret in it (the app signs in and the person presses Allow).
 * Copy access code is for an app that cannot sign in, or without Remote Access: it makes a fresh access and copies only the code, which
 * goes to the clipboard and nowhere else: it is not drawn, kept, stored or logged. Only if the clipboard is refused is it shown once in a
 * read-only box. LAN and desktop only: the page does not draw it for a phone.
 */
type Copy = ReturnType<ReturnType<typeof usePromptDelivery>["prepare"]>;

export function ConnectAiLine({ remote, api = agentAdmin, webApi = agentAdmin, writeText = toClipboard, children }: {
  /** What Remote Access says about itself, live: the note and the address follow it. */
  remote: RemoteFacts;
  api?: PromptApi;
  webApi?: WebAiApi;
  /** For the gallery: how the prompt reaches the clipboard (the browser's own by default). */
  writeText?: WriteText;
  /** What sits in this section below the prompt line: the Allow MCP actions switch. */
  children?: ReactNode;
}) {
  const noteId = useId();
  const [busy, setBusy] = useState(false);
  const [asking, setAsking] = useState(false);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [shown, setShown] = useState<"prompt" | "code">("prompt");
  const lock = useRef(false);
  const alive = useRef(false);
  const { byHand, prepare, clear: clearByHand } = usePromptDelivery(writeText, alive);
  const latest = useRef(remote);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  useEffect(() => { latest.current = remote; });

  const noteShown = remote.known !== false && !remote.on;

  // Builds the prompt (no secret in it) and puts it on the clipboard. It signs in when Remote Access has an address and the person allows.
  const finish = async (copy: Copy, said: string, forceLocal = false) => {
    const live = latest.current;
    const address = live.on && !forceLocal ? mcpAddress(live.url) : null;
    const text = connectPrompt(address ?? LOCAL_MCP_ADDRESS, address !== null);
    if (!alive.current) return;
    setShown("prompt");
    if (await copy.deliver(text) && alive.current) setNotice(said);
  };

  // Makes one access and copies its code alone. It may be used over the internet only if that door is already open: this never opens it.
  const copyCode = () => void start(async (copy) => {
    const live = latest.current;
    const web = live.on && mcpAddress(live.url) !== null ? await webApi.oauth() : null;
    const internet = web !== null && web.remote_enabled && web.enabled;
    const created = await api.create(promptAccessName(), "propose", internet, promptAccessExpiry());
    if (!alive.current) return;
    setShown("code");
    if (await copy.deliver(created.secret) && alive.current) setNotice(CODE_COPIED);
  }, "Couldn't make the access code. Try again.");

  // `work` runs with a copy already started in this click (see toClipboard); one that never gets words changes nothing.
  const start = async (work: (copy: Copy) => Promise<void>, fallback: string) => {
    if (lock.current) return;
    lock.current = true;
    setBusy(true); setError(""); setNotice(""); clearByHand();
    const copy = prepare();
    try { await work(copy); }
    catch (cause) { if (alive.current) setError(agentError(cause, fallback)); }
    finally { copy.drop(); lock.current = false; if (alive.current) setBusy(false); }
  };

  const press = () => void start(async (copy) => {
    const live = latest.current;
    if (live.on && mcpAddress(live.url) === null) { await finish(copy, NO_ADDRESS_YET, true); return; }
    if (live.on) {
      const web = await webApi.oauth();
      if (!web.remote_enabled) { await finish(copy, NO_ADDRESS_YET, true); return; }
      // The internet door is opened only by the person's own answer to this question.
      if (!web.enabled) { setAsking(true); return; }
    }
    await finish(copy, live.on ? COPIED : LOCAL);
  }, "Couldn't make the prompt. Try again.");

  const allow = () => void start(async (copy) => {
    await webApi.setOauthSwitch(true);
    if (alive.current) setAsking(false);
    await finish(copy, COPIED);
  }, "Couldn't turn on internet access. Try again.");

  const keepLocal = () => {
    setAsking(false);
    void start(async (copy) => { await finish(copy, LOCAL_ONLY, true); }, "Couldn't make the prompt. Try again.");
  };

  return <SettingsSection columns="single" divided title="Model context protocol access" testId="connect-ai-line">
    <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
      <ActionRow>
        <ActionButton aria-describedby={noteShown ? noteId : undefined} busy={busy} busyLabel="Copying…" label="Copy prompt" onClick={press} reason={asking ? "Answer the question below first." : undefined} tone="backend" variant="tinted" disabled={busy} />
        <ActionButton busy={busy} busyLabel="Copying…" label="Copy access code" onClick={copyCode} reason={asking ? "Answer the question below first." : undefined} tone="backend" variant="secondary" />
      </ActionRow>
      {noteShown && <SectionNotice id={noteId} quiet testId="remote-off-note" tone="info" variant="line"><strong>{REMOTE_OFF_NOTE}</strong></SectionNotice>}
    </div>
    <p className="text-type-body-sm text-ink-muted" data-testid="code-hint">{CODE_HINT}</p>
    {asking && <SectionNotice group="Let AI apps reach StagePilot over the internet" tone="warning" actions={<ActionRow>
      <Button type="button" variant="secondary" disabled={busy} onClick={keepLocal}>Copy the local prompt instead</Button>
      <Button type="button" variant="primary" disabled={busy} onClick={allow}>Allow and copy prompt</Button>
    </ActionRow>}>{INTERNET_QUESTION}</SectionNotice>}
    {byHand !== null && <PromptByHand text={byHand} what={shown} writeText={writeText} onHide={clearByHand}
      onCopied={() => { if (alive.current) { clearByHand(); setNotice(shown === "code" ? CODE_COPIED : COPIED); } }}
      onFailed={() => { if (alive.current) setError(shown === "code" ? "Couldn't copy. Select the code and copy it." : "Couldn't copy. Select the prompt and copy it."); }} />}
    {notice && <SectionNotice live testId="prompt-copied" tone="success" role="status" variant="line">{notice}</SectionNotice>}
    {error && <SectionNotice tone="danger" variant="line" role="alert">{error}</SectionNotice>}
    {children}
  </SettingsSection>;
}
