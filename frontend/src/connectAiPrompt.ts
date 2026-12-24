/**
 * The "Model context protocol access" prompt: one ready text the person pastes into their AI. It is built from constants and one checked value (the
 * address), never from anything an app, a plan or a song sent, and it never holds a secret.
 */

/** The longest the prompt may be, so it pastes into any chat. */
export const PROMPT_MAX_BYTES = 500;

export const REMOTE_OFF_NOTE = "Internet Connection Access needs to be turned on above to use AI apps.";
export const INTERNET_QUESTION = "This lets AI apps reach StagePilot over the internet. They can look at it and, while Allow MCP actions is on, change your setup. Turning Remote Access off closes it again.";

const ADDRESS = /^https?:\/\/[A-Za-z0-9.:[\]-]+\/mcp$/;

/**
 * What the person's AI is told: every line is a constant except the address, and there is never a secret in it. The app opens StagePilot's
 * sign-in page and the person presses Allow, which only works at the Remote Access address.
 */
export function connectPrompt(address: string): string {
  if (!ADDRESS.test(address)) throw new Error("Not an address StagePilot can give out.");
  return [
    "Add this MCP server so you can help me with our church service in StagePilot.",
    "",
    "stagepilot (streamable HTTP, OAuth sign-in)",
    address,
    "",
    "Start the sign-in and I'll press Allow on StagePilot's page.",
    "Tell me if I need to restart or do a step myself, and ask me before you change anything.",
  ].join("\n");
}
