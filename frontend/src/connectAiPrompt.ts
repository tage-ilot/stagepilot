import { dateWords, timeWords } from "./lib/dateWords";

/**
 * The "Model context protocol access" prompt: one ready text the person pastes into their AI. It is built from constants and one checked value (the
 * address), never from anything an app, a plan or a song sent, and it never holds a secret.
 */

/** An access code made by Copy access code lasts this long (Revoke MCP Access ends it sooner). */
export const PROMPT_ACCESS_DAYS = 90;
/** The longest the prompt may be, so it pastes into any chat. */
export const PROMPT_MAX_BYTES = 500;

export const REMOTE_OFF_NOTE = "Internet Connection Access needs to be turned on above to use this over the internet.";
export const INTERNET_QUESTION = "This lets AI apps reach StagePilot over the internet. They can look at it and, while Allow MCP actions is on, change your setup. Turning Remote Access off closes it again.";

const ADDRESS = /^https?:\/\/[A-Za-z0-9.:[\]-]+\/mcp$/;

/**
 * What the person's AI is told: every line is a constant except the address, and there is never a secret in it. `signIn` (the public
 * address): the app opens StagePilot's page and the person presses Allow. Otherwise the person puts an access code into the app's settings.
 */
export function connectPrompt(address: string, signIn: boolean): string {
  if (!ADDRESS.test(address)) throw new Error("Not an address StagePilot can give out.");
  return [
    "Add this MCP server so you can help me with our church service in StagePilot.",
    "",
    `stagepilot (streamable HTTP${signIn ? ", OAuth sign-in" : ""})`,
    address,
    "",
    signIn
      ? "Start the sign-in and I'll press Allow on StagePilot's page."
      : "It needs an access code, which I'll put into your MCP settings myself: tell me where, and don't ask me to paste it in this chat.",
    "Tell me if I need to restart or do a step myself, and ask me before you change anything.",
  ].join("\n");
}

/** `AI prompt Mon 14 Dec 10:30 AM`: the name of the access this button makes, in the app's one date and time style. */
export function promptAccessName(now: Date = new Date()): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  const iso = `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`;
  return `AI prompt ${dateWords(iso)} ${timeWords(now)}`;
}

/** The expiry (Unix seconds) of an access made now. */
export const promptAccessExpiry = (nowMs: number = Date.now()): number => Math.floor(nowMs / 1000) + PROMPT_ACCESS_DAYS * 86400;
