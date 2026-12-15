import { useEffect, useId, useRef, useState } from "react";
import { agentText } from "../agentAccess";
import { agentAdmin, ApiError } from "../api";
import { agentError } from "../hooks/useAgentAccess";
import { ActionRow, SectionNotice, SettingsSection } from "./sections";
import { Button } from "./ui/Button";
import { Switch } from "./ui/Switch";

export type PreferencesApi = Pick<typeof agentAdmin, "revokeAll" | "habits" | "setLearning" | "routines" | "setRoutinesGlobal">;

export const REVOKE_QUESTION = "This disconnects every AI that was connected to StagePilot. They stop working at once. Copy a new prompt to connect one again.";
export const REVOKED = "All MCP access was revoked.";

/** The server's own plain words for what it refused, or the fallback when it said nothing a person can read. */
function problem(cause: unknown, fallback: string): string {
  if (cause instanceof ApiError && cause.status !== 401 && cause.status !== 403) return agentText(cause.message, 300);
  return agentError(cause, fallback);
}

/**
 * MCP Preferences: exactly three controls. A button that ends every AI's access at once (after a plain question), and two switches
 * that save when they are flipped. Each switch reads what the server says when this opens; there is no Save button.
 */
export function McpPreferences({ api = agentAdmin }: { api?: PreferencesApi }) {
  const learnNote = useId();
  const routinesNote = useId();
  const [learning, setLearning] = useState<boolean | null>(null);
  const [routines, setRoutines] = useState<boolean | null>(null);
  const [asking, setAsking] = useState(false);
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
    try { await work(); if (alive.current) setNotice(done); }
    catch (cause) { if (alive.current) setError(problem(cause, fallback)); }
    finally { lock.current = false; if (alive.current) setBusy(false); }
  };

  return <div className="space-y-4" data-testid="mcp-preferences">
    <SettingsSection aria-label="MCP Preferences controls" columns="single" divided testId="mcp-controls">
      {!asking && <ActionRow>
        <Button type="button" variant="secondary" disabled={busy} onClick={() => { setNotice(""); setError(""); setAsking(true); }}>Revoke MCP Access</Button>
      </ActionRow>}
      {asking && <SectionNotice group="Confirm revoke MCP access" tone="warning" actions={<ActionRow>
        <Button type="button" variant="secondary" disabled={busy} onClick={() => setAsking(false)}>Cancel</Button>
        <Button type="button" variant="destructive" disabled={busy} onClick={() => void run(async () => {
          await api.revokeAll();
          if (alive.current) setAsking(false);
        }, "Couldn't revoke MCP access. Try again.", REVOKED)}>Revoke MCP Access</Button>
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
    {notice && <SectionNotice live tone="success" role="status" variant="line" testId="mcp-notice">{notice}</SectionNotice>}
    {error && <SectionNotice tone="danger" variant="line" role="alert" actions={learning === null || routines === null ? <Button type="button" variant="secondary" onClick={() => { setError(""); setRevision((value) => value + 1); }}>Try again</Button> : undefined}>{error}</SectionNotice>}
  </div>;
}
