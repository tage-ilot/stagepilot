import { useState } from "react";
import { ActionRow, SectionNotice } from "./sections";
import { Button } from "./ui/Button";

/**
 * How a prompt reaches the clipboard: the browser's own. It rejects when the browser says no (the by-hand box takes over).
 * WebKit (the macOS app, Safari) only takes a copy that starts in the click itself, so words that are still on their way from the
 * server are handed over at once as a promise.
 */
export const toClipboard: WriteText = (text) => {
  const clipboard = navigator.clipboard;
  if (!clipboard) return Promise.reject(new Error("no clipboard"));
  if (typeof text === "string") return clipboard.writeText(text);
  const later = () => text.then((words) => clipboard.writeText(words));
  if (typeof ClipboardItem === "undefined" || !clipboard.write) return later();
  try {
    return clipboard.write([new ClipboardItem({ "text/plain": text.then((words) => new Blob([words], { type: "text/plain" })) })]).catch(later);
  } catch {
    return later();
  }
};

export type WriteText = (text: string | Promise<string>) => Promise<void>;

/**
 * The one place a prompt leaves the page: onto the clipboard, or, only when the browser refuses, shown ONCE in a
 * read-only box to copy by hand. Used by Copy prompt. Hide prompt clears it.
 */
export function usePromptDelivery(writeText: WriteText, alive: { current: boolean }) {
  const [byHand, setByHand] = useState<string | null>(null);
  /** Call in the click itself, before any wait: the copy starts now and `deliver` gives it the words. `drop` when there are none. */
  const prepare = () => {
    let give: (text: string) => void = () => undefined;
    let drop: () => void = () => undefined;
    const words = new Promise<string>((resolve, reject) => { give = resolve; drop = () => reject(new Error("nothing to copy")); });
    words.catch(() => undefined);
    const written = writeText(words).then(() => true, () => false);
    return {
      drop,
      deliver: async (text: string): Promise<boolean> => {
        give(text);
        if (await written) return true;
        if (alive.current) setByHand(text);
        return false;
      },
    };
  };
  const clear = () => setByHand(null);
  return { byHand, prepare, clear };
}

export function PromptByHand({ text, onCopied, onFailed, onHide, writeText }: {
  text: string;
  /** The second try reached the clipboard. */
  onCopied: () => void;
  onFailed: () => void;
  onHide: () => void;
  writeText: WriteText;
}) {
  const copyAgain = () => void writeText(text).then(onCopied, onFailed);
  return <SectionNotice group="Prompt to copy by hand" tone="info" neutral>
    <p className="font-semibold">Your browser did not let StagePilot copy it. Select the prompt, copy it and paste it into your AI.</p>
    <textarea aria-label="Prompt for your AI" className="mt-2 w-full rounded-ds-lg border border-edge bg-surface-950 p-3 font-mono text-type-body-sm text-ink-body" data-testid="prompt-by-hand" onFocus={(event) => event.currentTarget.select()} readOnly rows={12} value={text} />
    <ActionRow className="my-3">
      <Button type="button" variant="secondary" onClick={copyAgain}>Try copying again</Button>
      <Button type="button" variant="secondary" onClick={onHide}>Hide prompt</Button>
    </ActionRow>
  </SectionNotice>;
}
