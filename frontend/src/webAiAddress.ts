/** What the page already knows about Remote Access: whether it is on and the public address people reach it by. */
export interface RemoteFacts {
  on: boolean;
  url: string | null;
  temporary?: boolean;
  /** False until the page has had its first answer about Remote Access: the prompt row says nothing about it before then. Default true. */
  known?: boolean;
}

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
