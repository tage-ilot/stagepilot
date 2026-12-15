import { whenWords } from "./lib/dateWords";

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
  why: string;
  preview: { summary: string; changes: string[]; warnings: string[]; writes_external: boolean };
  result: AgentResult | null;
}
export interface AgentRoutineNote { id: string; name: string; version: number; auto: boolean; waiting?: string }
export interface AgentProposal extends Omit<AgentProposalRow, "routine"> {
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

export const activeAgentTokens = (tokens: AgentToken[], now = Date.now() / 1000) =>
  tokens.filter((t) => t.revoked_at === null && (t.expires_at === null || t.expires_at > now));

// The server bounds and cleans these fields. Also bound the display, strip direction overrides
// and mask credential-shaped data before rendering. All callers use ordinary React text nodes.
export const agentText = (text: string | null | undefined, max = 300): string => {
  const chars = Array.from((text ?? "").replace(/spa_[A-Za-z0-9_-]+/gi, "[access code hidden]"))
    .filter((c) => c === "\n" || c === "\t" || (c.charCodeAt(0) >= 32 && c !== "\x7f" && !/[\u202a-\u202e\u2066-\u2069]/.test(c)));
  return chars.length > max ? chars.slice(0, max).join("") + "…" : chars.join("");
};

export const agentWhen = (ts: number | null, fallback = "Never") =>
  whenWords(ts === null ? null : ts * 1000, new Date(), fallback);

/** Where a connection came from, in words: made in StagePilot, or an app that connected from the web. The app's name is untrusted text. */
export const tokenSource = (t: Pick<AgentToken, "source" | "client_name" | "created_at">): string =>
  t.source === "oauth"
    ? `Connected from the web, ${agentWhen(t.created_at)}${t.client_name ? ` · App: ${agentText(t.client_name, 80)}` : ""}`
    : `Made here, ${agentWhen(t.created_at)}`;

export const agentBusy = (status: string) => status === "running" || status === "approved";

const words: Record<string, string> = {
  pending: "Waiting", approved: "Approved, waiting to start", running: "Working…", done: "Finished",
  partial: "Some steps finished", failed: "Could not finish", stale: "Changed since the request",
  interrupted: "Stopped when StagePilot restarted", rejected: "Not approved", expired: "Expired",
  cancelled: "Withdrawn by the AI", removed: "Left out", skipped: "Skipped", not_run: "Did not run",
  added: "Added", updated: "Updated", restored: "Restored", changed: "Changed", succeeded: "Finished",
};
export const agentStatus = (status: string) => Object.hasOwn(words, status) ? words[status] : "See result";

const actions: Record<string, string> = {
  propose_setup: "Prepared a setup", get_proposal: "Checked a request", list_proposals: "Read requests",
  cancel_proposal: "Withdrew a request", run_routine: "Asked to run a routine", routine_auto_run: "Ran a routine without asking", "initialize": "Connected an app", "whoami": "Checked access",
};
export function agentAction(tool: string): string {
  const key = tool.replace(/^mcp:/, "");
  if (Object.hasOwn(actions, key)) return actions[key] ?? "Checked StagePilot";
  if (key.startsWith("get_")) return "Read " + agentText(key.slice(4).replaceAll("_", " "), 80);
  if (key.startsWith("list_")) return "Listed " + agentText(key.slice(5).replaceAll("_", " "), 80);
  if (key.startsWith("find_")) return "Looked for " + agentText(key.slice(5).replaceAll("_", " "), 80);
  return "Checked StagePilot";
}

export const AI_LIMITS = [
  "An AI can read service plans, songs, timer status and connection status.",
  "With your approval it can choose or reload a service plan, choose a Playback setlist, set Auto-Presenter, add songs to ProPresenter or update lengths in Planning Center.",
  "It cannot move the timer, fire cues or change what is live on screens or lights.",
  "It cannot read or change passwords, PINs, people or Remote access, install or update anything, send logs, access files or run commands.",
  "Only a person can approve, reject, pause or undo requests, save or change a routine, or let one run without asking.",
];

export const PREFERENCE_WORDS: Record<string, { label: string; hint: string }> = {
  "songs.after_header": { label: "Add songs after this header", hint: "The ProPresenter header the songs go under, for example Worship." },
  "songs.playlist": { label: "ProPresenter playlist", hint: "The playlist's id from ProPresenter." },
  "service.default_type": { label: "Usual service type", hint: "The service type's id from Planning Center." },
  "auto_presenter.default": { label: "Auto-Presenter", hint: "Whether you usually want it on or off." },
  notes: { label: "Notes for your AI", hint: "Anything your AI should know. Up to 200 characters." },
};

/** `you`, or `ai:<name>`: how the person is told who wrote a preference. */
export const preferenceSource = (source: string): string =>
  source === "you" ? "You" : source.startsWith("ai:") ? `From your AI (${agentText(source.slice(3), 60)})` : "From your AI";

export const preferenceText = (value: AgentPreferenceValue): string =>
  typeof value === "boolean" ? (value ? "On" : "Off") : agentText(value, 200);

/** How a routine's last runs went, in the words a person reads (never colour alone: each has its own mark). */
export const RUN_WORDS: Record<AgentRunResult, { mark: string; words: string }> = {
  as_shown: { mark: "●", words: "Approved as shown" },
  changed: { mark: "◐", words: "Changed" },
  not_now: { mark: "○", words: "Not now" },
  failed: { mark: "✕", words: "Could not finish" },
  waiting: { mark: "…", words: "Waiting" },
  withdrawn: { mark: "–", words: "Withdrawn" },
};
export const runWords = (result: string) => Object.hasOwn(RUN_WORDS, result) ? RUN_WORDS[result as AgentRunResult] : RUN_WORDS.waiting;

export const accessWords = { read: "Can look at StagePilot", propose: "Can look and prepare setups for me to approve" };
