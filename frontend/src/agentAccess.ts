export type AgentScope = "read" | "propose";
export interface AgentToken {
  id: number;
  name: string;
  scopes: AgentScope[];
  created_at: number;
  expires_at: number | null;
  revoked_at: number | null;
  last_used_at: number | null;
  /** `manual` (made here) or `oauth` (a web AI app connected through Remote Access). */
  source?: "manual" | "oauth";
  /** The web app's own name for itself: untrusted text. */
  client_name?: string | null;
  /** Works through Remote Access (always for a web connection; for one made here only if the person ticked it). */
  remote_ok?: boolean;
}
/** What `GET /api/v1/agent-admin/oauth` says about Claude and ChatGPT in a browser. LAN and desktop only. */
export interface OauthSummary {
  enabled: boolean;
  remote_enabled: boolean;
  redirect_allow: string[];
  clients: number;
  pending_requests: number;
  connections: number;
}
export interface AgentSummary { pending: number; running: number; paused: boolean; auto_unseen: number }
export interface AgentAudit { id: number; ts: number; token_id: number | null; tool: string; ok: boolean }
export interface AgentProposalRow {
  id: string;
  agent_name: string;
  title: string;
  status: string;
  created_at: number;
  summary: string | null;
  steps?: number;
  /** The routine this request came from, and whether that routine approved it by itself. */
  routine?: string | null;
  auto?: boolean;
}
export interface AgentItem { title?: string; status?: string; reason?: string }
export interface AgentResult {
  message?: string;
  undo_available?: boolean;
  items?: AgentItem[];
  songs?: AgentItem[];
}
export interface AgentStep {
  idx: number;
  tool: string;
  status: string;
  args?: Record<string, unknown>;
  why: string;
  preview: { summary: string; changes: string[]; warnings: string[]; writes_external: boolean };
  result: AgentResult | null;
}
export interface AgentRoutineNote { id: string; name: string; version: number; auto: boolean; waiting?: string }
export interface AgentProposal extends Omit<AgentProposalRow, "routine" | "steps"> {
  routine?: AgentRoutineNote;
  digest: string;
  reason: string;
  sources: { label: string; kind: string; when?: string; excerpt?: string }[];
  steps: AgentStep[];
}

export type AgentRunResult = "as_shown" | "changed" | "not_now" | "failed" | "waiting" | "withdrawn";
export interface AgentRoutine {
  id: string;
  name: string;
  version: number;
  enabled: boolean;
  auto_run: boolean;
  auto_by: string | null;
  auto_at: number | null;
  notice: string | null;
  summary: string;
  steps: string[];
  variable: { name: string; tool: string; words: string }[];
  fillable: { name: string; words: string; chosen: boolean }[];
  runs: { proposal_id: string; at: number; auto: boolean; result: AgentRunResult }[];
  confirm: { digest: string; runs_without_asking: string[]; still_waits: string[] };
}
export interface AgentRoutines { global: boolean; groups: { name: string; tool: string; words: string }[]; routines: AgentRoutine[] }

export interface AgentHabit {
  id: string;
  step: string;
  context: string;
  service_type_id: string;
  evidence: string;
  confirmed: number;
  opportunities: number;
  edited: number;
  rejected: number;
  last_done: string | null;
  status: "suggested" | "learning" | "stopped";
}
export interface AgentHabits { learning: boolean; setups: number; habits: AgentHabit[] }
export type AgentPreferenceValue = string | boolean | null;
export interface AgentPreference { key: string; value: AgentPreferenceValue; source: string; updated_at: number; tag?: string }
export interface AgentPreferences { preferences: AgentPreference[]; allowed_keys: string[] }

// The server bounds and cleans these fields. Also bound the display, strip direction overrides
// and mask credential-shaped data before rendering. All callers use ordinary React text nodes.
export const agentText = (text: string | null | undefined, max = 300): string => {
  const chars = Array.from((text ?? "").replace(/spa_[A-Za-z0-9_-]+/gi, "[access code hidden]"))
    .filter((c) => c === "\n" || c === "\t" || (c.charCodeAt(0) >= 32 && c !== "\x7f" && !/[\u202a-\u202e\u2066-\u2069]/.test(c)));
  return chars.length > max ? chars.slice(0, max).join("") + "…" : chars.join("");
};
