import { useEffect, useRef, useState } from "react";
import { agentAdmin } from "../api";
import { HARNESS_STEPS, HARNESS_SUMMARY, HARNESS_TITLE } from "../connectChatApps";
import { connectPrompt, INTERNET_QUESTION, REMOTE_OFF_NOTE } from "../connectAiPrompt";
import { agentError } from "../hooks/useAgentAccess";
import { mcpAddress, type RemoteFacts } from "../webAiAddress";
import { ActionButton, ActionRow, OptionalSection, SectionNotice } from "./sections";
import { Button } from "./ui/Button";
import { PromptByHand, toClipboard, usePromptDelivery, type WriteText } from "./PromptDelivery";

const COPIED = "Copied. Paste it into your AI.";
const NO_ADDRESS_YET = "Remote Access has no address yet. Try again in a moment.";

/** The one switch the prompt button may turn on, after the person says yes: AI apps reaching StagePilot over the internet. */
export type WebAiApi = Pick<typeof agentAdmin, "oauth" | "setOauthSwitch">;

/**
 * "Agentic Harness Connection": the steps for an agent app on a computer, and Copy prompt, which copies a short prompt with no secret in it
 * (the app signs in and the person presses Allow). Signing in only works at the Remote Access address, so the button is off while Remote
 * Access is; the card above says why. LAN and desktop only: the page does not draw it for a phone.
 */
type Copy = ReturnType<ReturnType<typeof usePromptDelivery>["prepare"]>;

export function ConnectAiLine({ remote, webApi = agentAdmin, writeText = toClipboard, noteId, defaultOpen = false }: {
  /** What Remote Access says about itself, live: the note and the address follow it. */
  remote: RemoteFacts;
  webApi?: WebAiApi;
  /** For the gallery: how the prompt reaches the clipboard (the browser's own by default). */
  writeText?: WriteText;
  /** The Remote Access note on the card, which explains the disabled button. */
  noteId: string;
  /** For the gallery and tests. */
  defaultOpen?: boolean;
}) {
  const [open, setOpen] = useState(defaultOpen);
  const [busy, setBusy] = useState(false);
  const [asking, setAsking] = useState(false);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const lock = useRef(false);
  const alive = useRef(false);
  const { byHand, prepare, clear: clearByHand } = usePromptDelivery(writeText, alive);
  const latest = useRef(remote);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  useEffect(() => { latest.current = remote; });

  const noteShown = remote.known !== false && !remote.on;

  // Builds the prompt (no secret in it) for the Remote Access address and puts it on the clipboard.
  const finish = async (copy: Copy) => {
    const address = latest.current.on ? mcpAddress(latest.current.url) : null;
    if (address === null) { if (alive.current) setError(latest.current.on ? NO_ADDRESS_YET : REMOTE_OFF_NOTE); return; }
    if (!alive.current) return;
    if (await copy.deliver(connectPrompt(address)) && alive.current) setNotice(COPIED);
  };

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
    if (live.on && mcpAddress(live.url) !== null) {
      const web = await webApi.oauth();
      if (!web.remote_enabled) { if (alive.current) setError(NO_ADDRESS_YET); return; }
      // The internet door is opened only by the person's own answer to this question.
      if (!web.enabled) { setAsking(true); return; }
    }
    await finish(copy);
  }, "Couldn't make the prompt. Try again.");

  const allow = () => void start(async (copy) => {
    await webApi.setOauthSwitch(true);
    if (alive.current) setAsking(false);
    await finish(copy);
  }, "Couldn't turn on internet access. Try again.");

  return <OptionalSection forceOpen={asking || byHand !== null} onOpenChange={setOpen} open={open} summary={HARNESS_SUMMARY} testId="connect-harness" title={HARNESS_TITLE} variant="activity">
    {(open || asking || byHand !== null) && <div className="space-y-4">
    <ol className="list-decimal space-y-1 pl-5 text-sm text-ink-body">
      {HARNESS_STEPS.map((step) => <li key={step}>{step}</li>)}
    </ol>
    <ActionRow>
      <ActionButton aria-describedby={noteShown ? noteId : undefined} busy={busy} busyLabel="Copying…" label="Copy prompt" onClick={press} reason={asking ? "Answer the question below first." : undefined} tone="backend" variant="tinted" disabled={busy || noteShown} />
    </ActionRow>
    {asking && <SectionNotice group="Let AI apps reach StagePilot over the internet" tone="warning" actions={<ActionRow>
      <Button type="button" variant="secondary" disabled={busy} onClick={() => setAsking(false)}>Not now</Button>
      <Button type="button" variant="primary" disabled={busy} onClick={allow}>Allow and copy prompt</Button>
    </ActionRow>}>{INTERNET_QUESTION}</SectionNotice>}
    {byHand !== null && <PromptByHand text={byHand} writeText={writeText} onHide={clearByHand}
      onCopied={() => { if (alive.current) { clearByHand(); setNotice(COPIED); } }}
      onFailed={() => { if (alive.current) setError("Couldn't copy. Select the prompt and copy it."); }} />}
    {notice && <SectionNotice live testId="prompt-copied" tone="success" role="status" variant="line">{notice}</SectionNotice>}
    {error && <SectionNotice tone="danger" variant="line" role="alert">{error}</SectionNotice>}
    </div>}
  </OptionalSection>;
}
