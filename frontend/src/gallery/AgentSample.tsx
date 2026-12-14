import { useMemo, useState } from "react";
import type { AgentProposal, AgentSummary, AgentToken } from "../agentAccess";
import type { agentAdmin } from "../api";
import { AiRequestsChip } from "../components/AiRequestsChip";
import { AiRequestsSetupPanel } from "../components/AiRequestsSetupPanel";
import { ConnectAiSetupPanel } from "../components/ConnectAiSetupPanel";
import { Panel } from "../components/ui/Panel";

const now = 1797186600;
const summary: AgentSummary = { pending: 1, running: 0, paused: false };
const token: AgentToken = { id: 1, name: "Claude on my laptop", scopes: ["read", "propose"], created_at: now, last_used_at: now, revoked_at: null, expires_at: null };
const waiting: AgentProposal = {
  id: "demo", agent_name: token.name, title: "Prepare Sunday service", created_at: now, status: "pending", digest: "gallery-digest", summary: null,
  reason: "Use Sunday's order from the worship team. Leave the live screens and lighting as they are.",
  sources: [{ kind: "email", label: "Email: Sunday song order", when: "Dec 12", excerpt: "Please add the new songs after the Worship heading." }],
  steps: [
    { idx: 0, status: "pending", result: null, tool: "add_songs_to_propresenter_playlist", why: "", preview: { summary: "Add 3 songs after Worship", changes: ["Add Great Are You Lord, Build My Life and Holy Forever"], warnings: [], writes_external: true } },
    { idx: 1, status: "pending", result: null, tool: "update_planning_center_song_lengths", why: "", preview: { summary: "Update 2 lengths from Playback", changes: ["Build My Life: 4:30 → 4:42"], warnings: [], writes_external: true } },
  ],
};
const done: AgentProposal = { ...waiting, id: "done", title: "Update Saturday service", created_at: now - 86400, status: "done", reason: "Use the Playback lengths.", sources: [], steps: [{ ...waiting.steps[1]!, status: "done", result: { message: "Updated 2 song lengths.", undo_available: true } }] };

export function ConnectSample({ connected }: { connected: boolean }) {
  const [paused, setPaused] = useState(false);
  const api = useMemo<Pick<typeof agentAdmin, "tokens" | "audit" | "create" | "revoke" | "pause" | "bridge">>(() => {
    let tokens = connected ? [token] : [];
    return {
      tokens: async () => tokens,
      audit: async () => connected ? [{ id: 1, ts: now, token_id: token.id, tool: "propose_setup", ok: true }] : [],
      create: async (name, scope) => {
        const next: AgentToken = { ...token, id: tokens.length + 2, name, scopes: scope === "propose" ? ["read", "propose"] : ["read"], last_used_at: null };
        tokens = [...tokens, next];
        return { ...next, secret: "SAMPLE-ACCESS-CODE-NOT-A-CREDENTIAL" };
      },
      revoke: async (id) => { tokens = tokens.filter((item) => item.id !== id); },
      pause: async (value) => setPaused(value),
      bridge: async () => new Blob(["Gallery sample. No connection file."]),
    };
  }, [connected]);
  return <Panel variant="setup" tone="backend"><ConnectAiSetupPanel api={api} summary={{ ...summary, pending: connected ? 1 : 0, paused }} onChange={() => undefined} /></Panel>;
}

export function InboxSample() {
  const [open, setOpen] = useState(true);
  const [request, setRequest] = useState(waiting);
  const api: Pick<typeof agentAdmin, "proposals" | "proposal" | "approve" | "reject" | "undo"> = useMemo(() => ({
    proposals: async () => [request, done],
    proposal: async (id) => id === done.id ? done : request,
    approve: async () => setRequest({ ...request, status: "running", steps: [{ ...request.steps[0]!, status: "running", result: { message: "Adding song 2 of 3" } }, request.steps[1]!] }),
    reject: async () => setRequest({ ...request, status: "rejected" }),
    undo: async () => ({ message: "Restored 2 song lengths." }),
  }), [request]);
  const queue = { ...summary, pending: request.status === "pending" ? 1 : 0 };
  return <>
    <div className="flex justify-end"><AiRequestsChip pending={queue.pending} open={open} onClick={() => setOpen(!open)} /></div>
    {open && <AiRequestsSetupPanel api={api} summary={queue} onChange={() => undefined} onClose={() => setOpen(false)} />}
  </>;
}

