import { useEffect, useId, useRef, useState } from "react";
import { agentText } from "../agentAccess";
import { agentAdmin, ApiError } from "../api";
import { agentError } from "../hooks/useAgentAccess";
import { ActionRow, SectionNotice } from "./sections";
import { Button } from "./ui/Button";
import { Switch } from "./ui/Switch";

export type McpActionsApi = Pick<typeof agentAdmin, "mcpActions" | "setMcpActions">;

export const ALLOW_LABEL = "Allow MCP actions";
/** The ONE line under the switch, and the only text near it that mentions asking. */
export const ALLOW_LINE = "When on, changes your AI asks for happen at once, without asking you first. Off by default.";

/** The server's own plain words for what it refused, or the fallback when it said nothing a person can read. */
function problem(cause: unknown, fallback: string): string {
  if (cause instanceof ApiError && cause.status !== 401 && cause.status !== 403) return agentText(cause.message, 300);
  return agentError(cause, fallback);
}

/**
 * "Allow MCP actions": the person's switch, off unless they turn it on. It reads the saved value when it first draws and stays disabled
 * (with no thumb, so it does not look off or on) until it has an answer; it saves the moment it is flipped and shows what the server says,
 * never what was hoped for; one change at a time. If it cannot be read it says so and offers Try again; it never guesses.
 */
export function AllowMcpActions({ api = agentAdmin }: { api?: McpActionsApi }) {
  const note = useId();
  const [enabled, setEnabled] = useState<boolean | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [revision, setRevision] = useState(0);
  const lock = useRef(false);
  const alive = useRef(false);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  useEffect(() => {
    const abort = new AbortController();
    void api.mcpActions(abort.signal).then((value) => {
      if (!abort.signal.aborted) { setEnabled(value.enabled); setError(""); }
    }).catch((cause) => {
      if (!abort.signal.aborted) setError(problem(cause, "Couldn't read this setting. Try again."));
    });
    return () => abort.abort();
  }, [api, revision]);

  const change = (next: boolean) => {
    // Nothing is saved before the saved value has been read, and never two changes at once.
    if (lock.current || enabled === null) return;
    lock.current = true;
    setSaving(true); setError("");
    void api.setMcpActions(next)
      .then((saved) => { if (alive.current) setEnabled(saved.enabled); })
      .catch((cause) => { if (alive.current) setError(problem(cause, "Couldn't change that. Try again.")); })
      .finally(() => { lock.current = false; if (alive.current) setSaving(false); });
  };

  const unknown = enabled === null;
  return <div className="space-y-1" data-testid="allow-mcp-actions">
    <Switch label={ALLOW_LABEL} aria-describedby={note} aria-busy={unknown || saving} disabled={unknown || saving} checked={enabled ?? false}
      className={unknown ? "[&>span[aria-hidden]]:after:hidden" : undefined}
      onChange={(event) => change(event.target.checked)} />
    <SectionNotice id={note} tone="info" variant="line" quiet>{ALLOW_LINE}</SectionNotice>
    {saving && <SectionNotice live tone="info" variant="line" quiet role="status">Saving…</SectionNotice>}
    {error && <SectionNotice tone="danger" variant="line" role="alert" actions={unknown ? <ActionRow><Button type="button" variant="secondary" onClick={() => { setError(""); setRevision((value) => value + 1); }}>Try again</Button></ActionRow> : undefined}>{error}</SectionNotice>}
  </div>;
}
