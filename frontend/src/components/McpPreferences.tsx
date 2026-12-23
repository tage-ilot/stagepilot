import { useEffect, useRef, useState } from "react";
import { agentText } from "../agentAccess";
import { agentAdmin, ApiError } from "../api";
import { agentError } from "../hooks/useAgentAccess";
import { ActionRow, SectionNotice, SettingsSection } from "./sections";
import { Button } from "./ui/Button";
import { Switch } from "./ui/Switch";

export type PreferencesApi = Pick<typeof agentAdmin, "revokeAll" | "revoke" | "habits" | "setLearning" | "routines" | "setRoutinesGlobal">;
export const REVOKE_QUESTION = "This disconnects every AI that was connected to StagePilot. Their sign-ins and access codes stop working at once.";
export const REVOKED = "All MCP access was revoked. Press Copy prompt to reconnect your AI.";

/** The server's own plain words for what it refused, or the fallback when it said nothing a person can read. */
function problem(cause: unknown, fallback: string): string {
  if (cause instanceof ApiError && cause.status !== 401 && cause.status !== 403) return agentText(cause.message, 300);
  return agentError(cause, fallback);
}

/**
 * MCP Preferences: exactly three controls. A button that ends every AI's access at once (after a plain question) and two switches that
 * save when they are flipped. Each switch reads what the server says when this opens; there is no Save button.
 */
export function McpPreferences({ api = agentAdmin, defaultAsking = false }: {
  api?: PreferencesApi;
  /** For the gallery: start with the Revoke MCP Access question showing. */
  defaultAsking?: boolean;
}) {
  const [learning, setLearning] = useState<boolean | null>(null);
  const [routines, setRoutines] = useState<boolean | null>(null);
  const [asking, setAsking] = useState(defaultAsking);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [revision, setRevision] = useState(0);
  const lock = useRef(false);
  const alive = useRef(false);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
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
    setBusy(true); setError(""); setNotice("");
    try { await work(); if (alive.current && done) setNotice(done); }
    catch (cause) { if (alive.current) setError(problem(cause, fallback)); }
    finally { lock.current = false; if (alive.current) setBusy(false); }
  };

  // Ends every access. The server makes a spare code in the same step; it is ended at once, so nothing is left that nobody holds.
  const revoke = async () => {
    const made = await api.revokeAll(false);
    await api.revoke(made.id).catch(() => undefined);
    if (!alive.current) return;
    setAsking(false);
    setNotice(REVOKED);
  };

  return <div className="space-y-4" data-testid="mcp-preferences">
    <SettingsSection aria-label="MCP Preferences controls" columns="single" divided testId="mcp-controls">
      <Switch label="Allow persistent local context" disabled={busy || learning === null} checked={learning ?? false}
        onChange={(event) => {
          const enabled = event.target.checked;
          void run(async () => { const saved = await api.setLearning(enabled); if (alive.current) setLearning(saved.learning); }, "Couldn't change that. Try again.");
        }} />
      <Switch label="Allow agentic routines" disabled={busy || routines === null} checked={routines ?? false}
        onChange={(event) => {
          const enabled = event.target.checked;
          void run(async () => { const saved = await api.setRoutinesGlobal(enabled); if (alive.current) setRoutines(saved.global); }, "Couldn't change that. Try again.");
        }} />
      {!asking && <ActionRow>
        <Button type="button" variant="secondary" disabled={busy} onClick={() => { setNotice(""); setError(""); setAsking(true); }}>Revoke MCP Access</Button>
      </ActionRow>}
      {asking && <SectionNotice group="Confirm revoke MCP access" tone="warning" actions={<ActionRow>
        <Button type="button" variant="secondary" disabled={busy} onClick={() => setAsking(false)}>Cancel</Button>
        <Button type="button" variant="destructive" disabled={busy} onClick={() => void run(revoke, "Couldn't revoke MCP access. Nothing was changed. Try again.")}>Revoke MCP Access</Button>
      </ActionRow>}>{REVOKE_QUESTION}</SectionNotice>}
    </SettingsSection>
    {notice && <SectionNotice live tone="success" role="status" variant="line" testId="mcp-notice">{notice}</SectionNotice>}
    {error && <SectionNotice tone="danger" variant="line" role="alert" actions={learning === null || routines === null ? <Button type="button" variant="secondary" onClick={() => { setError(""); setRevision((value) => value + 1); }}>Try again</Button> : undefined}>{error}</SectionNotice>}
  </div>;
}
