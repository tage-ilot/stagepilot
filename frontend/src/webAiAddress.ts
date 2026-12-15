/** What the page already knows about Remote Access: whether it is on and the public address people reach it by. */
export interface RemoteFacts {
  on: boolean;
  url: string | null;
  temporary?: boolean;
  /** False until the page has had its first answer about Remote Access: the prompt row says nothing about it before then. Default true. */
  known?: boolean;
}

export const MAX_EXTRA_RETURN_ADDRESSES = 5;

/**
 * The address to paste into Claude or ChatGPT: the Remote Access public address (https only, nothing but its
 * origin) plus `/mcp`. Built from nothing else: not from the address bar, not from anything an app sent.
 */
export function mcpAddress(publicUrl: string | null | undefined): string | null {
  if (!publicUrl) return null;
  try {
    const url = new URL(publicUrl);
    return url.protocol === "https:" && !url.username && !url.password && url.hostname.includes(".") ? `${url.origin}/mcp` : null;
  } catch { return null; }
}

// The server's own grammar for an extra return address (oauth::valid_extra): exact https, a real host, plain path.
const EXTRA = /^https:\/\/([A-Za-z0-9-]+\.)+[A-Za-z0-9-]+(:[0-9]{1,5})?(\/[A-Za-z0-9_~-][A-Za-z0-9._~-]*)*$/;

/** Why this cannot be added, in plain words, or null when it can. The server checks again. */
export function returnAddressProblem(text: string, existing: string[]): string | null {
  const address = text.trim();
  if (!address) return "Type the address first.";
  if (!address.startsWith("https://")) return "Use an address that starts with https://.";
  if (address.length > 200 || !EXTRA.test(address)) return "Use the exact address: no *, user name, ?, # or spaces.";
  if (existing.includes(address)) return "That address is already in the list.";
  if (existing.length >= MAX_EXTRA_RETURN_ADDRESSES) return `You can add up to ${MAX_EXTRA_RETURN_ADDRESSES} addresses. Remove one first.`;
  return null;
}
