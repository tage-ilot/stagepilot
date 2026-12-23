import { useState } from "react";
import { ActionRow, SectionNotice } from "./sections";
import { Button } from "./ui/Button";

/** How a prompt reaches the clipboard: the browser's own. It rejects when the browser says no (the by-hand box takes over). */
export const toClipboard = (text: string): Promise<void> => navigator.clipboard ? navigator.clipboard.writeText(text) : Promise.reject(new Error("no clipboard"));

export type WriteText = (text: string) => Promise<void>;

/**
 * The one place a prompt (and so an access code) leaves the page: onto the clipboard, or, only when the browser refuses, shown ONCE in a
 * read-only box to copy by hand. Used by Copy prompt and by Revoke MCP Access. The code is held in memory only while the box is open: it is
 * never put in storage, a URL, the console or the DOM outside this box, and Hide prompt clears it.
 */
export function usePromptDelivery(writeText: WriteText, alive: { current: boolean }) {
  const [byHand, setByHand] = useState<string | null>(null);
  /** Copy `text`. Resolves true when it reached the clipboard; false when the by-hand box took over. */
  const deliver = async (text: string): Promise<boolean> => {
    try { await writeText(text); return true; }
    catch { if (alive.current) setByHand(text); return false; }
  };
  const clear = () => setByHand(null);
  return { byHand, deliver, clear };
}

export function PromptByHand({ text, onCopied, onFailed, onHide, writeText, what = "prompt" }: {
  text: string;
  /** What the box holds: the words around it follow. */
  what?: "prompt" | "code";
  /** The second try reached the clipboard. */
  onCopied: () => void;
  onFailed: () => void;
  onHide: () => void;
  writeText: WriteText;
}) {
  const copyAgain = () => void writeText(text).then(onCopied, onFailed);
  return <SectionNotice group={what === "code" ? "Access code to copy by hand" : "Prompt to copy by hand"} tone="info" neutral>
    <p className="font-semibold">Your browser did not let StagePilot copy it. {what === "code" ? "Select the code, copy it and paste it into your AI app's MCP settings, not into a chat." : "Select the prompt, copy it and paste it into your AI."} It is shown once.</p>
    <textarea aria-label={what === "code" ? "Access code" : "Prompt for your AI"} className="mt-2 w-full rounded-ds-lg border border-edge bg-surface-950 p-3 font-mono text-type-body-sm text-ink-body" data-testid="prompt-by-hand" onFocus={(event) => event.currentTarget.select()} readOnly rows={12} value={text} />
    <ActionRow className="my-3">
      <Button type="button" variant="secondary" onClick={copyAgain}>Try copying again</Button>
      <Button type="button" variant="secondary" onClick={onHide}>{what === "code" ? "Hide code" : "Hide prompt"}</Button>
    </ActionRow>
  </SectionNotice>;
}
