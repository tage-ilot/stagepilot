import { agentText } from "./agentAccess";

/** What the server tells the consent screen about one waiting connection request. */
export interface ConnectRequest {
  id: string;
  /** Untrusted text chosen by whoever registered the app: render as text only, never as markup. */
  client_name: string;
  redirect_host: string | null;
  known_app: "Claude" | "ChatGPT" | "Gemini" | "Antigravity" | "Cursor" | null;
  unfamiliar: boolean;
  loopback: boolean;
  scope_requested: "read" | "propose";
  expires_at: number;
}

const HEX32 = /^[0-9a-f]{32}$/;

/**
 * The connection request an app sent the browser to: `/?connect=<32 lowercase hex>` and nothing else.
 * Anything different (a second value, another name, upper case, a longer or shorter id) is not a request,
 * and no other part of the address is ever carried through sign-in (so there is no `next=` to abuse).
 */
export function parseConnectId(search: string): string | null {
  if (search.length > 256) return null;
  const params = new URLSearchParams(search);
  const all = params.getAll("connect");
  return all.length === 1 && HEX32.test(all[0] ?? "") ? all[0]! : null;
}

/** Drop the request from the address bar once it has been answered or left. */
export function forgetConnectInAddress(): void {
  try { window.history.replaceState(null, "", window.location.pathname); } catch { /* an address bar we cannot edit */ }
}

const LOOPBACK_HOSTS = new Set(["localhost", "127.0.0.1", "[::1]"]);

/**
 * May the browser follow the address the server gave after the person said yes or no? Only if it is plain
 * `https://` (or `http://` on this computer's own loopback address, when that is what the screen said), has
 * no user name or password, and its host is EXACTLY the host the person was shown.
 */
export function safeRedirect(redirect: unknown, shownHost: string | null, loopback: boolean): string | null {
  if (typeof redirect !== "string" || !shownHost || redirect.length > 2048 || Array.from(redirect).some((c) => c.charCodeAt(0) <= 32 || c === "\\")) return null;
  let url: URL;
  try { url = new URL(redirect); } catch { return null; }
  if (url.username || url.password || url.hash) return null;
  const host = url.hostname.toLowerCase();
  if (host !== shownHost.toLowerCase()) return null;
  if (url.protocol === "https:") return loopback ? null : url.href;
  if (url.protocol === "http:" && loopback && LOOPBACK_HOSTS.has(host)) return url.href;
  return null;
}

/** The app's own name, shown as plain text: bounded, with credential-shaped words and direction overrides removed. */
export const appName = (name: string | null | undefined): string => agentText(name, 80) || "Unnamed app";
