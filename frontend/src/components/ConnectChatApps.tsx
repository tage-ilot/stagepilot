import { useEffect, useRef, useState } from "react";
import { agentAdmin } from "../api";
import { agentError } from "../hooks/useAgentAccess";
import {
  CHAT_APPS_ADDRESS_LABEL, CHAT_APPS_AFTER, CHAT_APPS_INTRO, CHAT_APPS_NEEDS_SWITCH, CHAT_APPS_TITLE,
  CHATGPT_STEPS, CLAUDE_STEPS, GEMINI_STEPS, type ChatAppSteps,
} from "../connectChatApps";
import { mcpAddress, type RemoteFacts } from "../webAiAddress";
import { ActionButton, ActionRow, OptionalSection, SectionNotice } from "./sections";
import { toClipboard, type WriteText } from "./PromptDelivery";
import { Button } from "./ui/Button";
import type { WebAiApi } from "./ConnectAiLine";
import { ReturnAddresses, type ReturnAddressApi } from "./ReturnAddresses";

function Steps({ app }: { app: ChatAppSteps }) {
  return <div data-testid={`chat-steps-${app.name.toLowerCase()}`}>
    <p className="font-semibold text-ink">{app.name} <span className="font-normal text-ink-muted">({app.where})</span></p>
    {app.needs && <p className="mt-1 text-sm text-ink-muted">{app.needs}</p>}
    <ol className="mt-1 list-decimal space-y-1 pl-5 text-sm text-ink-body">
      {app.steps.map((step) => <li key={step}>{step}</li>)}
    </ol>
  </div>;
}

/**
 * The manual way to connect ChatGPT or Claude on their websites: the address to paste and the steps for each app. Carries no access code. When
 * the internet switch for AI apps is off it asks the person, once, to turn it on (the same question Copy prompt asks). Last, the return
 * addresses a person added for other apps: always there, so one can be removed while Remote Access is off.
 */
export function ConnectChatApps({ remote, webApi = agentAdmin, writeText = toClipboard, defaultOpen = false }: {
  remote: RemoteFacts;
  /** For the gallery. */
  defaultOpen?: boolean;
  webApi?: WebAiApi & ReturnAddressApi;
  writeText?: WriteText;
}) {
  const address = remote.on ? mcpAddress(remote.url) : null;
  const [open, setOpen] = useState(defaultOpen);
  const [allowed, setAllowed] = useState<boolean | null>(null);
  const [copied, setCopied] = useState(false);
  const [error, setError] = useState("");
  const alive = useRef(false);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  useEffect(() => {
    if (!open || address === null) return;
    void webApi.oauth().then((web) => { if (alive.current) setAllowed(web.enabled); }, () => { if (alive.current) setAllowed(null); });
  }, [open, address, webApi]);

  const copy = () => {
    if (address === null) return;
    setError("");
    void writeText(address).then(
      () => { if (alive.current) setCopied(true); },
      () => { if (alive.current) setError("Couldn't copy. Select the address and copy it."); },
    );
  };
  const allow = () => {
    setError("");
    void webApi.setOauthSwitch(true).then(
      () => { if (alive.current) setAllowed(true); },
      (cause: unknown) => { if (alive.current) setError(agentError(cause, "Couldn't turn on internet access. Try again.")); },
    );
  };

  return <OptionalSection onOpenChange={setOpen} open={open} testId="connect-chat-apps" title={CHAT_APPS_TITLE} variant="activity">
    {open && <div className="space-y-4">
      <p className="text-sm text-ink-body">{CHAT_APPS_INTRO}</p>
      {address === null
        ? remote.on && <SectionNotice quiet testId="chat-apps-no-address" tone="info" variant="line">Remote Access has no address yet. Try again in a moment.</SectionNotice>
        : <>
          <div className="flex flex-wrap items-center gap-3">
            <span className="text-sm text-ink-muted">{CHAT_APPS_ADDRESS_LABEL}</span>
            <code className="rounded-ds-lg border border-edge bg-surface-950 px-3 py-2 font-mono text-type-body-sm text-ink-body" data-testid="chat-apps-address">{address}</code>
            <ActionRow><ActionButton label={copied ? "Copied" : "Copy address"} onClick={copy} tone="backend" variant="tinted" /></ActionRow>
          </div>
          {allowed === false && <SectionNotice group="Let AI apps reach StagePilot over the internet" tone="warning" actions={<ActionRow>
            <Button type="button" variant="primary" onClick={allow}>Allow AI apps over the internet</Button>
          </ActionRow>}>{CHAT_APPS_NEEDS_SWITCH}</SectionNotice>}
          <div className="grid gap-6 md:grid-cols-2">
            <Steps app={CLAUDE_STEPS} />
            <Steps app={CHATGPT_STEPS} />
            <Steps app={GEMINI_STEPS} />
          </div>
          <p className="text-sm text-ink-muted">{CHAT_APPS_AFTER}</p>
        </>}
      {error && <SectionNotice tone="danger" variant="line" role="alert">{error}</SectionNotice>}
      <ReturnAddresses api={webApi} />
    </div>}
  </OptionalSection>;
}
