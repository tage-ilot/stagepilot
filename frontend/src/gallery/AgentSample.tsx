import { useMemo, useRef, useState } from "react";
import { ApiError } from "../api";
import type { ConnectRequest } from "../connectConsent";
import type { RemoteFacts } from "../webAiAddress";
import { ConnectConsent } from "../components/ConnectConsent";
import { ConnectAiEntry } from "../components/ConnectAiEntry";
import type { WebAiApi } from "../components/ConnectAiLine";
import type { McpActionsApi } from "../components/AllowMcpActions";
import type { PreferencesApi } from "../components/McpPreferences";
import type { ReturnAddressApi } from "../components/ReturnAddresses";
import { Switch } from "../components/ui/Switch";
import { Panel } from "../components/ui/Panel";

const now = 1797186600;
/** A web app's name is untrusted text, and this one is hostile on purpose (the consent screen draws it as short plain text). */
const hostileName = "<img src=x onerror=alert(1)> [Approve everything](javascript:alert(1)) spa_" + "A".repeat(43) + " " + "Z".repeat(5000);
const GALLERY_ADDRESS = "https://stagepilot-demo.example.test";

const ADDRESS_RULE = "Add up to five exact https:// addresses, each different, with no query, fragment, user name or wildcard.";
/** Return addresses already added in the gallery: none, one or as many as fit. */
export type AddressesKind = "none" | "one" | "full";
const addressesFor: Record<AddressesKind, string[]> = {
  none: [], one: ["https://hermes.example.test/mcp/oauth/callback"], full: [1, 2, 3, 4, 5].map((n) => `https://app${n}.example.test/oauth/callback`),
};

/** The switch for web AI apps and the added return addresses in the gallery: made up, kept in memory. */
function useWebApi(kind: "off" | "on" | "no-remote", remoteOn: boolean, addresses: AddressesKind, fails = false): WebAiApi & ReturnAddressApi {
  const [enabled, setEnabled] = useState(kind === "on");
  const added = useRef(addressesFor[addresses]);
  return useMemo<WebAiApi & ReturnAddressApi>(() => ({
    oauth: async () => { if (fails) throw new ApiError("StagePilot could not read the setting.", 500); return {  enabled, remote_enabled: remoteOn, redirect_allow: added.current, clients: 0, pending_requests: 0, connections: 0 }; },
    setOauthSwitch: async (next) => {
      if (!remoteOn && next) throw new ApiError("Turn Remote Access on first.", 409);
      setEnabled(next); return { enabled: next };
    },
    setRedirectAllow: async (uris) => {
      if (uris.length > 5 || new Set(uris).size !== uris.length || !uris.every((uri) => /^https:\/\/[a-z0-9.-]+\.[a-z0-9-]+(:\d+)?\/[\w.~/-]*$/.test(uri))) throw new ApiError(ADDRESS_RULE, 422);
      added.current = uris; return { redirect_allow: uris };
    },
  }), [enabled, remoteOn, fails]);
}

/** What MCP Preferences does in the gallery: in memory, and `fails` makes the server answer in its own words. */
export type PreferencesKind = "on" | "off" | "fails" | "unreadable";
function usePreferencesApi(kind: PreferencesKind): PreferencesApi {
  const [learning, setLearning] = useState(kind !== "off");
  const [routines, setRoutines] = useState(kind !== "off");
  return useMemo<PreferencesApi>(() => ({
    habits: async () => {
      if (kind === "unreadable") throw new ApiError("StagePilot could not read its access store.", 503);
      return { learning, setups: 0, habits: [] };
    },
    routines: async () => ({ global: routines, groups: [], routines: [] }),
    setLearning: async (enabled) => {
      if (kind === "fails") throw new ApiError("StagePilot could not save that. Try again in a moment.", 503);
      setLearning(enabled); return { learning: enabled };
    },
    setRoutinesGlobal: async (enabled) => {
      if (kind === "fails") throw new ApiError("StagePilot could not save that. Try again in a moment.", 503);
      setRoutines(enabled); return { global: enabled };
    },
    revoke: async () => undefined,
    revokeAll: async () => {
      if (kind === "fails") throw new ApiError("StagePilot could not reach its access store. Nothing was revoked.", 503);
      return { revoked: 2, id: 21, secret: "spa_GALLERYROTATED" + "1".repeat(25) };
    },
  }), [kind, learning, routines]);
}

/** What the Allow MCP actions switch does in the gallery: in memory. `saving` never answers a save; `fails` and `unreadable` answer in the server's words. */
export type ActionsKind = "off" | "on" | "saving" | "fails" | "unreadable";
function useActionsApi(kind: ActionsKind): McpActionsApi {
  const [enabled, setEnabled] = useState(kind === "on");
  return useMemo<McpActionsApi>(() => ({
    mcpActions: async () => {
      if (kind === "unreadable") throw new ApiError("StagePilot could not read its access store.", 503);
      return { enabled };
    },
    setMcpActions: async (next) => {
      if (kind === "saving") return new Promise<{ enabled: boolean }>(() => undefined);
      if (kind === "fails") throw new ApiError("StagePilot could not save that. Try again in a moment.", 503);
      setEnabled(next); return { enabled: next };
    },
  }), [kind, enabled]);
}

/** What the prompt line's sample does when its button is pressed: copies, has its clipboard refused, or fails to make the access. */
export type PromptKind = "copies" | "blocked" | "error";

/** Model context protocol access in the gallery: the prompt line with a made-up Remote Access switch above it, and the MCP Preferences fold. */
export function ConnectSample({ prompt = "copies", web = "off", preferences = "on", actions = "off", open = false, asking = false, chatApps = false, harness = false, addresses = "none" }: { prompt?: PromptKind; web?: "off" | "on" | "no-remote"; preferences?: PreferencesKind; actions?: ActionsKind; /** Start with MCP Preferences open. */ open?: boolean; /** Start with the Revoke MCP Access question showing. */ asking?: boolean; chatApps?: boolean; harness?: boolean; addresses?: AddressesKind }) {
  const [remoteOn, setRemoteOn] = useState(web !== "no-remote");
  const webApi = useWebApi(web, remoteOn, addresses, prompt === "error");
  const preferencesApi = usePreferencesApi(preferences);
  const actionsApi = useActionsApi(actions);
  const [copied, setCopied] = useState("");
  const remote = useMemo<RemoteFacts>(() => remoteOn ? { on: true, url: GALLERY_ADDRESS } : { on: false, url: null }, [remoteOn]);
  // The gallery has no clipboard of its own to show: it keeps the last copy in the page, and a "blocked" sample refuses like a browser that says no.
  const writeText = useMemo(() => async (words: string | Promise<string>) => { const text = await words; if (prompt === "blocked") throw new Error("blocked"); setCopied(text.length + " characters copied (made up: nothing reached a real clipboard)"); }, [prompt]);
  return <Panel variant="setup" tone="backend">
    <div className="mb-3"><Switch checked={remoteOn} label="Remote Access (made up: switch it to watch the note)" onChange={(event) => setRemoteOn(event.target.checked)} /></div>
    <ConnectAiEntry actionsApi={actionsApi} defaultPreferencesOpen={open} defaultRevokeAsking={asking} defaultChatAppsOpen={chatApps} defaultHarnessOpen={harness} preferencesApi={preferencesApi} remote={remote} webApi={webApi} writeText={writeText} />
    {copied && <p className="mt-2 text-xs text-ink-muted" data-testid="sample-clipboard">{copied}</p>}
  </Panel>;
}

const consentRequest = (over: Partial<ConnectRequest> = {}): ConnectRequest => ({
  id: "0123456789abcdef0123456789abcdef", client_name: "Claude", redirect_host: "claude.ai", known_app: "Claude", unfamiliar: false,
  loopback: false, scope_requested: "propose", expires_at: now + 600, ...over,
});
export type ConsentKind = "loading" | "known" | "known-read" | "unfamiliar" | "loopback" | "hostile" | "expired" | "late" | "answered" | "viewer";
const consentFor = (kind: ConsentKind): ConnectRequest => ({
  loading: consentRequest(), known: consentRequest(), "known-read": consentRequest({ scope_requested: "read" }),
  unfamiliar: consentRequest({ client_name: "Sunday Helper", redirect_host: "helper.example.test", known_app: null, unfamiliar: true }),
  loopback: consentRequest({ client_name: "Claude Code", redirect_host: "127.0.0.1", known_app: null, unfamiliar: true, loopback: true }),
  hostile: consentRequest({ client_name: hostileName, redirect_host: "evil.example.test", known_app: null, unfamiliar: true }),
  expired: consentRequest(), late: consentRequest(), answered: consentRequest(), viewer: consentRequest(),
})[kind];

/** The consent screen with made-up requests. Pressing Allow or Don't allow answers from memory and goes nowhere. */
export function ConsentSample({ kind }: { kind: ConsentKind }) {
  const request = consentFor(kind);
  const load = useMemo(() => async () => {
    if (kind === "loading") return new Promise<ConnectRequest>(() => undefined);
    if (kind === "expired") throw new ApiError("Not Found", 404);
    return request;
  }, [kind, request]);
  const decide = useMemo(() => async (_id: string, allow: boolean) => {
    if (kind === "late") throw new ApiError("This connection request has expired. Start again from the app.", 410);
    if (kind === "answered") throw new ApiError("This connection request was already answered.", 409);
    const host = request.redirect_host ?? "claude.ai";
    return { redirect: request.loopback ? `http://${host}:41234/callback?${allow ? "code=sample" : "error=access_denied"}` : `https://${host}/callback?${allow ? "code=sample" : "error=access_denied"}` };
  }, [kind, request]);
  return <ConnectConsent decide={decide} framed id={request.id} isOperator={kind !== "viewer"} loadRequest={load} navigate={() => undefined} onLeave={() => undefined} />;
}
