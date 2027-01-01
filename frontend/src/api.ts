import type { SongTimelineSummary } from "./types";
import { desktopAgentCredential, isDesktopShell } from "./desktop";
import { accessGeneration, apiAccess, invalidateAccess } from "./access/accessState";
import { OPEN_ON_COMPUTER, remoteAdminAllowed } from "./access/remoteAdmin";
import type {
  ActionName,
  ActionResponse,
  ApplicationState,
  DashboardAuthStatus,
  DashboardAccess,
  HealthResponse,
  HelperRestartResult,
  HelperUpdateResult,
  LengthPreview,
  OrderDone,
  OrderPreview,
  OrderRequest,
  LibraryPlan,
  LibraryStatus,
  PermissionAnswer,
  PlaybackHelperInstall,
  SongWaveform,
  LightingCaptureResponse,
  LightingPad,
  LightkeyActionResponse,
  LightkeyHelperInstall,
  LightkeyReadFixtures,
  LightkeyAudio,
  LightkeyMode,
  LightkeyStatus,
  LightkeyCleanGlitchesResponse,
  LightsOperationResponse,
  LightsSettingsInput,
  LightsStatusResponse,
  MidiCueName,
  MidiCueSimulationResponse,
  MidiInputSelectionResponse,
  MidiInputsResponse,
  MidiMonitorResponse,
  PersistentSettings,
  PlaybackEventsResponse,
  PlaybackSettingsInput,
  PlaybackStatusResponse,
  PlanningCenterOAuthStartResponse,
  PlanningCenterOAuthStatusResponse,
  PlanningCenterServiceType,
  PlanningCenterSettingsInput,
  PlanningCenterStatusResponse,
  PlanningCenterTestInput,
  PlanningCenterTestResponse,
  PlanSelectionResponse,
  UpcomingServicePlans,
  TitleDone,
  TitlePreview,
  TitleRequest,
  ProPresenterOperationResponse,
  ProPresenterSettingsInput,
  ProPresenterStatusResponse,
  SettingsResponse,
  SongLightingCueMapInput,
  OscArgument,
} from "./types";

import type {
  AddSongsJob,
  AddSongsPlan,
  AddSongsPreviewRequest,
  AddSongsSongFiles,
  AddSongsStarted,
  AddSongsTitlesAnswer,
  CompanionStatus,
  AccessReport,
  LinkStatus,
  ProPresenterPlaylist,
} from "./propresenterLink";
import type { ProPresenterScan } from "./propresenterScan";
import type { LiveModeStatus } from "./liveMode";
import type { FollowStatus } from "./presenterFollow";
import type { AgentToken, AgentScope, AgentSummary, AgentAudit, AgentProposalRow, AgentProposal, AgentResult, AgentHabits, AgentPreference, AgentPreferences, AgentRoutine, AgentRoutines, OauthSummary } from "./agentAccess";
import type { ConnectRequest } from "./connectConsent";

const SERVER_PORT_KEY = "stagepilot.server-port";
const configuredOrigin = import.meta.env.VITE_STAGEPILOT_API_URL as string | undefined;

const savedServerPort = () => {
  try {
    const value = Number(window.localStorage.getItem(SERVER_PORT_KEY));
    return Number.isInteger(value) && value >= 1 && value <= 65535 ? value : 8765;
  } catch {
    return 8765;
  }
};

export const rememberServerPort = (port: number) => {
  try {
    window.localStorage.setItem(SERVER_PORT_KEY, String(port));
  } catch {
    // A restricted browser storage policy should not prevent settings persistence.
  }
};

export function resolveApiOrigin(
  location: Pick<Location, "protocol" | "origin" | "hostname" | "port">,
  desktop: boolean,
  development: boolean,
  configured: string | undefined,
  serverPort: number,
): string {
  const viteDevelopment = development && location.port === "5173"
    && ["localhost", "127.0.0.1", "[::1]"].includes(location.hostname);
  const hosted = !desktop && !viteDevelopment && ["http:", "https:"].includes(location.protocol);
  return (configured ?? (hosted ? location.origin : `http://127.0.0.1:${serverPort}`)).replace(/\/$/, "");
}

export const apiOrigin = resolveApiOrigin(
  window.location, isDesktopShell(), import.meta.env.DEV, configuredOrigin, savedServerPort(),
);
export const websocketUrl = `${apiOrigin.replace(/^http/, "ws")}/ws`;

export class ApiError extends Error {
  /** `code` is the server's short reason (`song_playing`, `plan_changed`...) when it sent one. Only the window's logic reads it; never shown. */
  constructor(message: string, readonly status: number, readonly code?: string) { super(message); }
}

const accessEndpoints = new Set([
  "/api/v1/access", "/api/v1/dashboard-auth/status", "/api/v1/dashboard-auth/login",
  "/api/v1/remote-auth/login", "/api/v1/remote-auth/session",
]);
const ownMutations = new Set(["/api/v1/remote-auth/logout", "/api/v1/remote-auth/revoke-sessions"]);
const viewerReads = new Set([
  "/api/v1/state", "/api/v1/song-timeline", "/api/v1/health", "/api/v1/health/live", "/api/v1/health/ready",
]);

const AGENT_ADMIN = "/api/v1/agent-admin/";
const glidingPath = "/api/v1/propresenter/gliding-lyrics";

async function request(path: string, init?: RequestInit): Promise<Response> {
  const access = apiAccess();
  const generation = accessGeneration();
  const mutation = !["GET", "HEAD", "OPTIONS"].includes(init?.method ?? "GET");
  if (access && !accessEndpoints.has(path)) {
    if (!access.authenticated) throw new ApiError("Please sign in to continue.", 401);
    if ((!access.capabilities.canOperate && mutation && !ownMutations.has(path))
      || (!access.capabilities.canConfigure && !mutation && !viewerReads.has(path.split("?")[0]!) && !/^\/api\/v1\/playback-library\/songs\/\d+\/waveform$/.test(path))) {
      throw new ApiError("This session has read-only access.", 403);
    }
  }
  const admin = path.startsWith(AGENT_ADMIN);
  // The phone may only ask for what the server's phone allow-list answers: never a path outside it.
  if (admin && access?.mode === "remote" && !remoteAdminAllowed(init?.method ?? "GET", path)) {
    throw new ApiError(OPEN_ON_COMPUTER, 403, "remote_not_allowed");
  }
  // Like the admin calls, these want proof of a person, which a dashboard without a PIN cannot give. Being refused here says
  // nothing about the access to the rest of the dashboard.
  const personal = admin || path === glidingPath || path === `${glidingPath}/setup`;
  let secret: string | undefined;
  if (personal && isDesktopShell() && access?.mode !== "remote") {
    const credential = await desktopAgentCredential().catch(() => null);
    if (credential && apiOrigin === `http://127.0.0.1:${credential.port}`) secret = credential.secret;
    else throw new ApiError(`${admin ? "AI access" : "Stage Screen Animated Movement"} needs the engine in this StagePilot window.`, 401);
  }
  const response = await fetch(`${apiOrigin}${path}`, {
    ...init,
    credentials: "include",
    ...(personal ? { cache: "no-store", redirect: "error" } as const : {}),
    headers: {
      Accept: "application/json",
      ...(mutation && access?.mode === "remote" && !path.startsWith("/api/v1/remote-")
        ? { "Idempotency-Key": crypto.randomUUID() } : {}),
      ...(mutation && access?.mode === "remote" && access.csrf_token
        ? { "X-CSRF-Token": access.csrf_token } : {}),
      ...init?.headers,
      ...(secret ? { "X-StagePilot-Agent-Admin": secret } : {}),
    },
  });
  if (!response.ok) {
    let detail: string | null = null;
    let code: string | undefined;
    try {
      const payload = (await response.json()) as { detail?: unknown; code?: unknown };
      if (typeof payload.detail === "string") detail = payload.detail;
      if (typeof payload.code === "string") code = payload.code;
    } catch {
      // Fall back to the status-only message when the server did not return JSON.
    }
    if ((response.status === 401 || response.status === 403) && !accessEndpoints.has(path) && !personal) {
      invalidateAccess(generation);
    }
    throw new ApiError(detail ?? `StagePilot API returned ${response.status}.`, response.status, code);
  }
  return response;
}

async function requestJson<T>(path: string, init?: RequestInit): Promise<T> {
  const response = await request(path, init);
  return response.status === 204 ? undefined as T : (await response.json()) as T;
}

const agentPost = <T>(path: string, body: object) => requestJson<T>(AGENT_ADMIN + path, {
  method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body),
});
const agentPut = <T>(path: string, body: object) => requestJson<T>(AGENT_ADMIN + path, {
  method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body),
});
const agentPatch = <T>(path: string, body: object) => requestJson<T>(AGENT_ADMIN + path, {
  method: "PATCH", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body),
});
const routinePath = (id: string) => `routines/${encodeURIComponent(id)}`;
const proposalPath = (id: string) => `proposals/${encodeURIComponent(id)}`;

export const agentAdmin = {
  tokens: (signal?: AbortSignal) => requestJson<AgentToken[]>(AGENT_ADMIN + "tokens", { signal }),
  create: (name: string, scope: AgentScope, remoteOk = false, expiresAt?: number) =>
    agentPost<AgentToken & { secret: string }>("tokens", { name, scope, ...(remoteOk ? { remote_ok: true } : {}), ...(expiresAt === undefined ? {} : { expires_at: expiresAt }) }),
  revoke: (id: number) => requestJson<void>(AGENT_ADMIN + `tokens/${id}`, { method: "DELETE" }),
  audit: (signal?: AbortSignal) => requestJson<AgentAudit[]>(AGENT_ADMIN + "audit?limit=50", { signal }),
  summary: (signal?: AbortSignal) => requestJson<AgentSummary>(AGENT_ADMIN + "proposals/summary", { signal }),
  proposals: async (signal?: AbortSignal) => {
    const [waiting, recent] = await Promise.all([
      requestJson<AgentProposalRow[]>(AGENT_ADMIN + "proposals?status=pending&limit=50", { signal }),
      requestJson<AgentProposalRow[]>(AGENT_ADMIN + "proposals?limit=50", { signal }),
    ]);
    return [...waiting, ...recent.filter((row) => !waiting.some(({ id }) => id === row.id))];
  },
  proposal: (id: string, signal?: AbortSignal) => requestJson<AgentProposal>(AGENT_ADMIN + proposalPath(id), { signal }),
  approve: (id: string, digest: string, remove_steps: number[]) => agentPost<void>(`${proposalPath(id)}/approve`, { digest, remove_steps }),
  reject: (id: string) => agentPost<void>(`${proposalPath(id)}/reject`, {}),
  pause: (paused: boolean) => agentPost<void>("pause", { paused }),
  /**
   * Revoke MCP Access: every access code and every web connection ends and, in the same step, ONE new access is made and returned once.
   * `remoteOk`: the new access may also be used over the internet (only when Remote Access and the web switch are both on).
   * Human credential only; never on the phone's allow-list.
   */
  revokeAll: (remoteOk = false) => agentPost<{ revoked: number; id: number; secret: string }>("revoke-all", remoteOk ? { remote_ok: true } : {}),
  /** Allow MCP actions: the person's switch (default off). When on, what an AI asks for happens at once. Human credential only. */
  mcpActions: (signal?: AbortSignal) => requestJson<{ enabled: boolean }>(AGENT_ADMIN + "mcp-actions", { signal }),
  setMcpActions: (enabled: boolean) => agentPut<{ enabled: boolean }>("mcp-actions", { enabled }),
  undo: (id: string) => agentPost<AgentResult>(`${proposalPath(id)}/undo`, {}),
  bridge: async () => (await request(AGENT_ADMIN + "bridge.mjs")).blob(),
  habits: (signal?: AbortSignal) => requestJson<AgentHabits>(AGENT_ADMIN + "habits", { signal }),
  forgetHabit: (id: string) => requestJson<void>(AGENT_ADMIN + `habits/${encodeURIComponent(id)}`, { method: "DELETE" }),
  forgetAllHabits: () => requestJson<void>(AGENT_ADMIN + "habits", { method: "DELETE" }),
  setLearning: (enabled: boolean) => agentPut<{ learning: boolean }>("habits/learning", { enabled }),
  preferences: (signal?: AbortSignal) => requestJson<AgentPreferences>(AGENT_ADMIN + "preferences", { signal }),
  savePreference: (key: string, value: string | boolean) => agentPut<AgentPreference>(`preferences/${encodeURIComponent(key)}`, { value }),
  deletePreference: (key: string) => requestJson<void>(AGENT_ADMIN + `preferences/${encodeURIComponent(key)}`, { method: "DELETE" }),
  routines: (signal?: AbortSignal) => requestJson<AgentRoutines>(AGENT_ADMIN + "routines", { signal }),
  createRoutine: (proposal_id: string, name: string, variable: string[]) => agentPost<AgentRoutine>("routines", { proposal_id, name, variable }),
  updateRoutine: (id: string, changes: { name?: string; enabled?: boolean }) => agentPatch<void>(routinePath(id), changes),
  setRoutineVariable: (id: string, variable: string[]) => agentPut<void>(`${routinePath(id)}/variable`, { variable }),
  /** Turning it on sends the digest of the list the person was shown; turning it off needs nothing. */
  setRoutineAutoRun: (id: string, enabled: boolean, confirm_digest?: string) =>
    agentPut<void>(`${routinePath(id)}/auto-run`, confirm_digest === undefined ? { enabled } : { enabled, confirm_digest }),
  deleteRoutine: (id: string) => requestJson<void>(AGENT_ADMIN + routinePath(id), { method: "DELETE" }),
  setRoutinesGlobal: (enabled: boolean) => agentPut<{ global: boolean }>("routines/global", { enabled }),
  markAutoSeen: () => agentPost<void>("routines/seen", {}),
  // Claude and ChatGPT in a browser. The switch, the extra return addresses and the summary are LAN/desktop only;
  // reading and deciding one connection request is on the phone's allow-list (access/remoteAdmin.ts).
  oauth: (signal?: AbortSignal) => requestJson<OauthSummary>(AGENT_ADMIN + "oauth", { signal }),
  setOauthSwitch: (enabled: boolean) => agentPut<{ enabled: boolean }>("oauth/switch", { enabled }),
  setRedirectAllow: (uris: string[]) => agentPut<{ redirect_allow: string[] }>("oauth/redirect-allow", { uris }),
  oauthRequest: (id: string, signal?: AbortSignal) => requestJson<ConnectRequest>(AGENT_ADMIN + `oauth/requests/${encodeURIComponent(id)}`, { signal }),
  oauthDecide: (id: string, allow: boolean, scope?: AgentScope) =>
    agentPost<{ redirect: string }>(`oauth/requests/${encodeURIComponent(id)}/decision`, scope ? { allow, scope } : { allow }),
};

export const getAccess = () => requestJson<DashboardAccess>("/api/v1/access", { cache: "no-store" });
export const loginRemote = (email: string, password: string) =>
  requestJson<{ authenticated: boolean; csrf_token: string }>("/api/v1/remote-auth/login", {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-StagePilot-Remote": "1" },
    body: JSON.stringify({ email, password }),
  });
export const logoutRemote = () => requestJson<void>("/api/v1/remote-auth/logout", { method: "POST" });

export interface RemoteStatus {
  available: boolean;
  provisioned: boolean;
  credential_available: boolean;
  enabled: boolean;
  state: "off" | "enabling" | "connected" | "reconnecting" | "error";
  url: string | null;
  needs_operator: boolean;
  message: string | null;
  temporary_url: boolean;
  permanently_revoked: boolean;
}
export interface RemoteUser {
  id: string; email: string; role: "Viewer" | "Operator"; enabled: boolean;
}
export const getRemoteStatus = () => requestJson<RemoteStatus>("/api/v1/remote-access", {cache: "no-store"});
export const getRemoteUsers = () => requestJson<RemoteUser[]>("/api/v1/remote-auth/users", {cache: "no-store"});
const remoteMutation = <T>(path: string, method: string, body?: object) => requestJson<T>(path, {
  method, headers: {"Content-Type": "application/json", "X-StagePilot-Remote": "1"},
  ...(body ? {body: JSON.stringify(body)} : {}),
});
export const setRemoteEnabled = (enabled: boolean) => remoteMutation<RemoteStatus>(
  `/api/v1/remote-access/${enabled ? "enable" : "disable"}`, "POST", {});
export const regenerateRemote = () => remoteMutation<RemoteStatus>(
  "/api/v1/remote-access/regenerate", "POST", {});
export const resetRemoteIdentity = () => remoteMutation<RemoteStatus>(
  "/api/v1/remote-access/reset", "POST", {});
export const bootstrapRemote = (email: string, password: string) => remoteMutation<RemoteUser>(
  "/api/v1/remote-access/bootstrap", "POST", {email, password});
export const createRemoteUser = (email: string, password: string, role: RemoteUser["role"]) =>
  remoteMutation<RemoteUser>("/api/v1/remote-auth/users", "POST", {email, password, role});
export const updateRemoteUser = (id: string, body: {role?: RemoteUser["role"]; enabled?: boolean; password?: string}) =>
  remoteMutation<void>(`/api/v1/remote-auth/users/${encodeURIComponent(id)}`, "PATCH", body);
export const deleteRemoteUser = (id: string) =>
  remoteMutation<void>(`/api/v1/remote-auth/users/${encodeURIComponent(id)}`, "DELETE");

export const getDashboardAuthStatus = () =>
  requestJson<DashboardAuthStatus>("/api/v1/dashboard-auth/status");
export const loginDashboard = (pin: string) =>
  requestJson<DashboardAuthStatus>("/api/v1/dashboard-auth/login", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ pin }),
  });
export const updateDashboardAccess = (enabled: boolean, pin?: string) =>
  requestJson<SettingsResponse>("/api/v1/dashboard-auth/settings", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ enabled, ...(pin ? { pin } : {}) }),
  });

export const getHealth = () => requestJson<HealthResponse>("/api/v1/health");
export const getState = (signal?: AbortSignal) => requestJson<ApplicationState>("/api/v1/state", { signal });
/** `songId`: the song Start next means (the Up next song on screen), so a second press for a song that has started changes nothing. */
export const performAction = (action: ActionName, songId?: string) =>
  requestJson<ActionResponse>(`/api/v1/actions/${action}`, songId === undefined ? { method: "POST" } : {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ song_id: songId }),
  });
export const selectPlanningCenterPlan = (planId: string) =>
  requestJson<PlanSelectionResponse>("/api/v1/planning-center/plans/select", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ plan_id: planId }),
  });
// The service date picker: the plans from today on, picking one other than the upcoming service, and going back.
export const getUpcomingServicePlans = () =>
  requestJson<UpcomingServicePlans>("/api/v1/planning-center/plans/upcoming", { cache: "no-store" });
export const pinServicePlan = (planId: string) =>
  requestJson<PlanSelectionResponse>("/api/v1/planning-center/plans/pin", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ plan_id: planId }),
  });
export const unpinServicePlan = () =>
  requestJson<PlanSelectionResponse>("/api/v1/planning-center/plans/pin", { method: "DELETE" });
export const getSettings = () => requestJson<SettingsResponse>("/api/v1/settings");
// Lighting (captures, cue maps, Lightkey options) is saved by its own routes and by the server
// itself, so the general settings save never sends it back: a page opened earlier would erase it.
// `loaded` is the settings this page was showing when the person changed something: StagePilot saves only the difference, so a
// page that was opened a while ago never undoes what was changed somewhere else.
export const updateSettings = (settings: PersistentSettings, loaded: PersistentSettings) => {
  const general = (all: PersistentSettings) => {
    const rest: Partial<PersistentSettings> = { ...all };
    delete rest.lights;
    return rest;
  };
  const body = { ...general(settings), loaded: general(loaded) };
  return requestJson<SettingsResponse>("/api/v1/settings", {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
};
export const getPlanningCenterStatus = () =>
  requestJson<PlanningCenterStatusResponse>("/api/v1/planning-center/status");
export const testPlanningCenter = (settings: PlanningCenterTestInput) =>
  requestJson<PlanningCenterTestResponse>("/api/v1/planning-center/test", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(settings),
  });
export const getPlanningCenterServiceTypes = () =>
  requestJson<PlanningCenterServiceType[]>("/api/v1/planning-center/service-types");
export const updatePlanningCenterSettings = (settings: PlanningCenterSettingsInput) =>
  requestJson<SettingsResponse>("/api/v1/planning-center/settings", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(settings),
  });

export const startPlanningCenterOAuth = () =>
  requestJson<PlanningCenterOAuthStartResponse>("/api/v1/planning-center/oauth/start", {
    method: "POST",
  });
export const completePlanningCenterOAuth = (
  state: string,
  code: string,
  redirectUri: string,
) =>
  requestJson<PlanningCenterOAuthStatusResponse>("/api/v1/planning-center/oauth/callback", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ state, code, redirect_uri: redirectUri }),
  });
export const disconnectPlanningCenterOAuth = () =>
  requestJson<PlanningCenterOAuthStatusResponse>("/api/v1/planning-center/oauth/disconnect", {
    method: "POST",
  });

export const getMidiInputs = () => requestJson<MidiInputsResponse>("/api/v1/midi/inputs");
export const getPlaybackStatus = () => requestJson<PlaybackStatusResponse>("/api/v1/playback-api/status");
export const getPlaybackEvents = () => requestJson<PlaybackEventsResponse>("/api/v1/playback-api/events");
export const findPlayback = (host?: string) =>
  requestJson<PlaybackStatusResponse>("/api/v1/playback-api/find", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(host ? { host } : {}),
  });
export const cancelPlaybackScan = () =>
  requestJson<PlaybackStatusResponse>("/api/v1/playback-api/find/cancel", { method: "POST" });
export const updatePlaybackSettings = (settings: PlaybackSettingsInput) =>
  requestJson<PlaybackStatusResponse>("/api/v1/playback-api/settings", {
    method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(settings),
  });
export const updatePlaybackArrangement = (skipped_song_ids: number[], skipped_plan_song_ids: string[]) =>
  requestJson<PlaybackStatusResponse>("/api/v1/playback-api/arrangement", {
    method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ skipped_song_ids, skipped_plan_song_ids }),
  });
export const discoverPlaybackSongOrder = () =>
  requestJson<PlaybackStatusResponse>("/api/v1/playback-api/discover-song-order", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ confirm: true }),
  });
/** "Scan Playback Library" (the Song order button while the Library Link works): reads the Library Link fresh; nothing is stepped in Playback. */
export const refreshPlaybackSongOrderFromLibrary = () =>
  requestJson<PlaybackStatusResponse>("/api/v1/playback-api/song-order/refresh-from-library", { method: "POST" });
const lengthPath = "/api/v1/playback-api/planning-center-lengths";
export const getLengthCategories = () => requestJson<PlanningCenterServiceType[]>(`${lengthPath}/categories`);
export const chooseLengthCategory = (service_type_id: string) => requestJson<PlaybackStatusResponse>(`${lengthPath}/category`, { method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ service_type_id }) });
export const previewPlanLengths = () => requestJson<LengthPreview>(`${lengthPath}/preview`, { method: "POST" });
export const confirmPlanLengths = (token: string) => requestJson<PlaybackStatusResponse>(`${lengthPath}/confirm`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ token, confirm: true }) });
export const restorePlanLengths = () => requestJson<PlaybackStatusResponse>(`${lengthPath}/restore`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ confirm: true }) });
// Reorder the plan to Playback's order: the Song order section's second button, beside the one above (same guards, same shape).
const orderPath = "/api/v1/playback-api/planning-center-order";
const orderHeaders = { "Content-Type": "application/json" };
export const previewPlanOrder = (request: OrderRequest) => requestJson<OrderPreview>(`${orderPath}/preview`, { method: "POST", headers: orderHeaders, body: JSON.stringify(request) });
export const confirmPlanOrder = (token: string) => requestJson<OrderDone>(`${orderPath}/confirm`, { method: "POST", headers: orderHeaders, body: JSON.stringify({ token, confirm: true }) });
export const restorePlanOrder = () => requestJson<{ results: OrderDone[] }>(`${orderPath}/restore`, { method: "POST", headers: orderHeaders, body: JSON.stringify({ confirm: true }) });
// The song names of the plan changed to Playback's: the second switch of the Update Services window (same guards, same shape).
const titlesPath = "/api/v1/playback-api/planning-center-titles";
export const previewPlanTitles = (request: TitleRequest) => requestJson<TitlePreview>(`${titlesPath}/preview`, { method: "POST", headers: orderHeaders, body: JSON.stringify(request) });
export const confirmPlanTitles = (token: string) => requestJson<TitleDone>(`${titlesPath}/confirm`, { method: "POST", headers: orderHeaders, body: JSON.stringify({ token, confirm: true }) });
export const restorePlanTitles = () => requestJson<{ results: TitleDone[] }>(`${titlesPath}/restore`, { method: "POST", headers: orderHeaders, body: JSON.stringify({ confirm: true }) });
export const getMidiMessages = () => requestJson<MidiMonitorResponse>("/api/v1/midi/messages");
export const refreshMidiInputs = () =>
  requestJson<MidiInputsResponse>("/api/v1/midi/inputs/refresh", { method: "POST" });
export const selectMidiInput = (inputId: string | null) =>
  requestJson<MidiInputSelectionResponse>("/api/v1/midi/input-selection", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ input_id: inputId }),
  });
export const simulateMidiCue = (cue: MidiCueName) =>
  requestJson<MidiCueSimulationResponse>("/api/v1/midi/cue-simulation", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ cue }),
  });

export const getProPresenterStatus = () =>
  requestJson<ProPresenterStatusResponse>("/api/v1/propresenter");
export const testProPresenter = () =>
  requestJson<ProPresenterOperationResponse>("/api/v1/propresenter/test", {
    method: "POST",
  });
export const refreshProPresenterTimers = () =>
  requestJson<ProPresenterOperationResponse>("/api/v1/propresenter/timers/refresh", {
    method: "POST",
  });
/** The network scan for ProPresenter's API: asks every private address `GET /version`, saves nothing. */
export const getProPresenterScan = () => requestJson<ProPresenterScan>("/api/v1/propresenter/scan");
export const startProPresenterScan = () => requestJson<ProPresenterScan>("/api/v1/propresenter/scan", { method: "POST" });
export const cancelProPresenterScan = () => requestJson<ProPresenterScan>("/api/v1/propresenter/scan/cancel", { method: "POST" });
export const updateProPresenterSettings = (settings: ProPresenterSettingsInput) =>
  requestJson<ProPresenterOperationResponse>("/api/v1/propresenter/settings", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(settings),
  });

export const getLightsStatus = () =>
  requestJson<LightsStatusResponse>("/api/v1/lights");
export const refreshLightingOutputs = () =>
  requestJson<LightsStatusResponse>("/api/v1/lights/outputs/refresh", {
    method: "POST",
  });
export const updateLightsSettings = (settings: LightsSettingsInput) =>
  requestJson<LightsOperationResponse>("/api/v1/lights/settings", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(settings),
  });
export const updateLightingCueMap = (cueMap: SongLightingCueMapInput) =>
  requestJson<LightsOperationResponse>("/api/v1/lights/cue-map", {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(cueMap),
  });
export const testLightingCue = (note: number, velocity: number) =>
  requestJson<LightsOperationResponse>("/api/v1/lights/test", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ note, velocity }),
  });
export const testOscLightingCue = (address: string, args: OscArgument[]) =>
  requestJson<LightsOperationResponse>("/api/v1/lights/test-osc", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ address, args }),
  });

export const updateLightingPads = (pads: LightingPad[]) =>
  requestJson<LightsOperationResponse>("/api/v1/lights/pads", {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ pads }),
  });

/** Fires the pad. With `capture`, the backend also adds the cue to the song at `at_seconds`. */
export const captureLightingPad = (
  padId: string,
  capture?: { song_key: string; song_title: string; at_seconds: number },
) =>
  requestJson<LightingCaptureResponse>("/api/v1/lights/capture", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ pad_id: padId, ...capture }),
  });

export const undoLightingCapture = (songKey: string, cueId: string) =>
  requestJson<LightsOperationResponse>("/api/v1/lights/capture/undo", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ song_key: songKey, cue_id: cueId }),
  });

export const getLightkeyStatus = () => requestJson<LightkeyStatus>("/api/v1/lights/lightkey");
export const saveLightkeySettings = (settings: { api_url?: string; replay?: boolean; mode?: LightkeyMode; audio_device?: string }) =>
  requestJson<LightkeyActionResponse>("/api/v1/lights/lightkey/settings", {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(settings),
  });
/** Asks the Lightkey helper to read the open project's fixtures again. Always answers 200 with {ok, message, ...}. */
export const readLightkeyFixtures = () =>
  requestJson<LightkeyReadFixtures>("/api/v1/lights/lightkey/read-fixtures", { method: "POST" });
/** "Search again": look for the Lighting computer now (only while nothing is connected). */
export const searchLightkeyAgain = () =>
  requestJson<LightkeyActionResponse>("/api/v1/lights/lightkey/discovery/scan", { method: "POST" });
/** "Use this one" / "Use <ip>": switch to a Lighting computer the last search found. 422 when the address was not found. */
export const switchToLightkeyComputer = (address: string) =>
  requestJson<LightkeyActionResponse>("/api/v1/lights/lightkey/discovery/use", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ address }),
  });
/** "Keep waiting": stop offering that address until StagePilot restarts or the chosen address changes. */
export const keepWaitingForLightkey = (address: string) =>
  requestJson<LightkeyActionResponse>("/api/v1/lights/lightkey/discovery/dismiss", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ address }),
  });
/** Opens (or extends) the 30-minute setup session and answers the command to paste on the Lighting Mac. `address` is this computer's address when StagePilot could not find it itself (409). */
export const startLightkeyHelperInstall = (address?: string) =>
  requestJson<LightkeyHelperInstall>("/api/v1/lights/lightkey/helper-install", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(address ? { address } : {}),
  });
/** Ends the setup session (the command stops working at once). */
export const endLightkeyHelperInstall = () =>
  requestJson<{ ended: boolean }>("/api/v1/lights/lightkey/helper-install", { method: "DELETE" });
export const releaseLightkeyLights = () =>
  requestJson<LightkeyActionResponse>("/api/v1/lights/lightkey/release", { method: "POST" });
/** Turns the input meter on (it switches itself off after a few seconds) or off; answers the picker's data. */
export const setLightkeyAudioMeter = (on: boolean) =>
  requestJson<LightkeyAudio>("/api/v1/lights/lightkey/audio/meter", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ on }),
  });
export const clearLightingLoudness = (songKey: string) =>
  requestJson<LightsOperationResponse>("/api/v1/lights/loudness/clear", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ song_key: songKey }),
  });
/** Without `apply` it only counts the brief flashes in the song's rows; with it the repaired rows are saved. */
export const cleanLightingGlitches = (songKey: string, apply: boolean) =>
  requestJson<LightkeyCleanGlitchesResponse>("/api/v1/lights/lightkey/clean-glitches", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ song_key: songKey, apply }),
  });
export const setLightkeyRecording = (recording: boolean) =>
  requestJson<LightkeyActionResponse>("/api/v1/lights/lightkey/recording", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ recording }),
  });

// The optional Playback library (read-only; the one PUT saves its own setting and nothing else).
const libraryAsk = (path: string, check: boolean) => `/api/v1/playback-library/${path}${check ? "?check=1" : ""}`;
/** Where the window gets a song's cover (the backend serves it; the window never calls the helper). `?v=` is the picture's etag, so a changed picture is fetched again. */
export const playbackLibraryArtworkUrl = (setlistSongId: number, etag: string) =>
  `${apiOrigin}/api/v1/playback-library/songs/${setlistSongId}/artwork?v=${encodeURIComponent(etag)}`;
/** Bounded dashboard read. The card only asks on a song or data change. */
export const getSongTimeline = (songId: string, signal?: AbortSignal) =>
  requestJson<SongTimelineSummary>(`/api/v1/song-timeline?${new URLSearchParams({ song_id: songId })}`, { signal, cache: "no-store" });

/** A song's waveform (the backend asks the helper only when this is called; 404 when the song has none). */
export const getPlaybackLibraryWaveform = (setlistSongId: number) =>
  requestJson<SongWaveform>(`/api/v1/playback-library/songs/${setlistSongId}/waveform`);
export const getPlaybackLibraryStatus = (check = false) => requestJson<LibraryStatus>(libraryAsk("status", check));
export const getPlaybackLibraryPlan = (check = false) => requestJson<LibraryPlan>(libraryAsk("plan", check));
/** Chooses which Playback setlist the loaded plan is matched with (null: the one on the plan's date). Kept in memory by the backend, for this plan only; nothing is sent to Playback or Planning Center. */
export const choosePlaybackLibrarySetlist = (setlistId: number | null) =>
  requestJson<LibraryPlan>("/api/v1/playback-library/setlist", {
    method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ setlist_id: setlistId }),
  });
/** A person confirms that a plan song (`LibraryPlanSong.key`) goes with a Playback song of another name. Kept beside the settings; answers the plan read again. */
export const pairPlaybackLibrarySong = (key: string, setlistSongId: number) =>
  requestJson<LibraryPlan>("/api/v1/playback-library/pairs", {
    method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ key, setlist_song_id: setlistSongId }),
  });
/** Undoes that pair. Answers the plan read again. */
export const unpairPlaybackLibrarySong = (key: string) =>
  requestJson<LibraryPlan>("/api/v1/playback-library/pairs", {
    method: "DELETE", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ key }),
  });
/** Asks the Library Link to make macOS show its Allow window on the Playback computer (helper 0.5.1 and newer). Answers where the permission stands. */
export const askPlaybackLibraryPermission = () =>
  requestJson<PermissionAnswer>("/api/v1/playback-library/permission", { method: "POST" });
/** Saves the optional override of the helper's computer (empty: the saved Playback host). */
export const updatePlaybackLibrarySettings = (address: string) =>
  requestJson<LibraryStatus>("/api/v1/playback-library/settings", {
    method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ address }),
  });
/** Opens (or extends) the one-time setup session for the Playback computer; `address` is THIS computer's address there, when StagePilot cannot find it. */
export const startPlaybackHelperInstall = (address?: string) =>
  requestJson<PlaybackHelperInstall>("/api/v1/playback-library/helper-install", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(address ? { address } : {}),
  });
/** Ends the setup session (the command stops working at once). */
export const endPlaybackHelperInstall = () =>
  requestJson<{ ended: boolean }>("/api/v1/playback-library/helper-install", { method: "DELETE" });

/** The three helper links a person (and an AI, through the checked steps) may restart and update: the names the backend uses. */
export type HelperLinkName = "library_link" | "propresenter_link" | "lightkey_helper";
const HELPER_LINK_PATH: Record<HelperLinkName, string> = {
  library_link: "/api/v1/playback-library/helper",
  propresenter_link: "/api/v1/propresenter-link/helper",
  lightkey_helper: "/api/v1/lights/lightkey/helper",
};
/** Restarts the helper (it stops and launchd starts it again); the answer says whether it answered again within a minute. No body: nothing typed decides what is sent. */
export const restartHelperLink = (link: HelperLinkName) =>
  requestJson<HelperRestartResult>(`${HELPER_LINK_PATH[link]}/restart`, { method: "POST" });
/** Tries the update again with the signed copy StagePilot carries (once, under every rule of the automatic update). */
export const updateHelperLink = (link: HelperLinkName) =>
  requestJson<HelperUpdateResult>(`${HELPER_LINK_PATH[link]}/update`, { method: "POST" });

// The ProPresenter Link (optional; nothing here is asked until a ProPresenter computer is saved). Writes only through apply.
const linkAsk = (path: string, check: boolean) => `/api/v1/propresenter-link/${path}${check ? "?check=1" : ""}`;
export const getProPresenterLinkStatus = (check = false) => requestJson<LinkStatus>(linkAsk("status", check));
/** App Store edition: saves the folder the person chose for ProPresenter and its security-scoped bookmark. */
export const putProPresenterFolder = (folder: { path: string; bookmark: string }) =>
  requestJson<{ ok: boolean }>("/api/v1/propresenter-link/folder", {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(folder),
  });

/** The person pressed Ask macOS to allow it: StagePilot makes macOS show its own Accessibility prompt (this computer, inside the app). */
export const askProPresenterPermission = () => requestJson<AccessReport>("/api/v1/propresenter-link/permission", { method: "POST" });
/** Opens (or extends) the one-time setup session for the ProPresenter computer (another computer only; this one needs none). */
export const startProPresenterHelperInstall = (address?: string) =>
  requestJson<PlaybackHelperInstall>("/api/v1/propresenter-link/helper-install", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(address ? { address } : {}),
  });
/** Ends the setup session (the command stops working at once). */
export const endProPresenterHelperInstall = () =>
  requestJson<{ ended: boolean }>("/api/v1/propresenter-link/helper-install", { method: "DELETE" });
/** Mac App Store edition: pairs with the StagePilot Companion using the code its window shows once. Answers the Companion's status (never the code). */
export const pairProPresenterCompanion = (code: string) =>
  requestJson<CompanionStatus>("/api/v1/propresenter-link/companion", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ code }),
  });
/** Forgets the pairing with the Companion. */
export const forgetProPresenterCompanion = () => requestJson<{ paired: boolean }>("/api/v1/propresenter-link/companion", { method: "DELETE" });
/** Live mode: the switch and the one line under it. A route of its own, so no other save changes it. */
export const getLiveMode = () => requestJson<LiveModeStatus>("/api/v1/playback-api/live-mode", { cache: "no-store" });
export const setLiveMode = (enabled: boolean) =>
  requestJson<LiveModeStatus>("/api/v1/playback-api/live-mode", {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ enabled }),
  });
/** Whether the song countdown goes on past zero until the next one starts. A route of its own, so ProPresenter is not connected again for it. */
export interface CountdownChoice { keep_counting: boolean }
export const getCountdownChoice = () => requestJson<CountdownChoice>("/api/v1/propresenter/countdown", { cache: "no-store" });
export interface GlidingOptions { enabled: boolean; seconds: number; screens: string[] }
export interface GlidingStatus {
  options: GlidingOptions;
  available: boolean;
  installed: boolean;
  running: boolean;
  starting: boolean;
  restoring: boolean;
  /** No layout can be animated before a setup or a restart of ProPresenter. */
  update: boolean;
  /** A layout that is set up was changed: the next start of ProPresenter brings it in. */
  changed: boolean;
  status: string;
  /** The layouts it is set up for, at most two. */
  originals: string[];
  /** Those of them that a screen needs which is not connected now. */
  away: string[];
  /** Every stage screen ProPresenter reports. `note`: why a screen is on its regular layout while it could be animated. `set_up`: the layout set up for it, also while it shows another one. */
  screens: { id: string; name: string; layout: string; set_up: string | null; state: "on" | "starting" | "restoring" | "regular"; note: string | null }[];
  layouts: { id: string; name: string; unavailable: string | null }[];
}
export const getGlidingLyrics = () => requestJson<GlidingStatus>(glidingPath, { cache: "no-store" });
export const saveGlidingLyrics = (options: Partial<GlidingOptions>) => requestJson<GlidingStatus>(glidingPath, {
  method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(options),
});
/** Without layouts: remove it. */
export const configureGlidingLyrics = (layouts: string[]) => requestJson<GlidingStatus>(`${glidingPath}/setup`, {
  method: "POST", headers: { "Content-Type": "application/json" },
  body: JSON.stringify(layouts.length ? { confirmed: true, action: "install", layouts } : { confirmed: true, action: "remove" }),
});
export const setCountdownChoice = (keep_counting: boolean) =>
  requestJson<CountdownChoice>("/api/v1/propresenter/countdown", {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ keep_counting }),
  });
// Following Playback with the lyrics in ProPresenter (the switch itself is `propresenter.presenter_follow` in the settings). The status never feeds the header's verdict.
export const getPresenterFollowStatus = () => requestJson<FollowStatus>("/api/v1/propresenter-follow/status", { cache: "no-store" });
export const checkPlaybackLyrics = () => requestJson<NonNullable<FollowStatus["lyric_lines"]>>("/api/v1/propresenter-follow/check-lyrics", { method: "POST" });
export const reimportFollowSong = (song: string) => requestJson<FollowStatus>("/api/v1/propresenter-follow/reimport", { method: "POST", body: JSON.stringify({ song }) });
export const presenterFollowTryAgain = () => requestJson<FollowStatus>("/api/v1/propresenter-follow/try-again", { method: "POST" });
export const getProPresenterPlaylists = () =>
  requestJson<{ playlists: ProPresenterPlaylist[] }>("/api/v1/propresenter-link/playlists");
/** Which of these song titles ProPresenter's Songs library has (file names only: nothing is written, the screen is not touched). */
export const lookupAddSongsTitles = (titles: string[]) =>
  requestJson<AddSongsTitlesAnswer>("/api/v1/propresenter-link/add-songs/titles", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ titles }),
  });
/** The files of ProPresenter's Songs library, for the chooser of "Pick another ProPresenter song" (file names only). */
export const getAddSongsSongFiles = () => requestJson<AddSongsSongFiles>("/api/v1/propresenter-link/add-songs/songs");
/** What would be done. Writes nothing anywhere. */
export const previewAddSongs = (request: AddSongsPreviewRequest) =>
  requestJson<AddSongsPlan>("/api/v1/propresenter-link/add-songs/preview", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(request),
  });
/** Does what the preview named (`skip`: songs the preview called stuck, left out by name). Answers at once with a job. */
export const applyAddSongs = (planId: string, skip: string[]) =>
  requestJson<AddSongsStarted>("/api/v1/propresenter-link/add-songs/apply", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ plan_id: planId, skip }),
  });
export const getAddSongsJob = (jobId: string) =>
  requestJson<AddSongsJob>(`/api/v1/propresenter-link/add-songs/jobs/${encodeURIComponent(jobId)}`);
