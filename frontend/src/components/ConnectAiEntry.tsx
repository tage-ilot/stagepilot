import { useState } from "react";
import { agentAdmin } from "../api";
import type { RemoteFacts } from "../webAiAddress";
import { ConnectAiLine, type PromptApi, type WebAiApi } from "./ConnectAiLine";
import { McpPreferences, type PreferencesApi } from "./McpPreferences";
import { OptionalSection } from "./sections";

const NO_REMOTE: RemoteFacts = { on: false, url: null };

/**
 * Model context protocol access in the Backend configuration: the one line first (Copy prompt and the Remote Access note), then the
 * MCP Preferences fold: Revoke MCP Access and two switches. The fold mounts its contents only while open.
 */
export function ConnectAiEntry({ remote = NO_REMOTE, api = agentAdmin, webApi = agentAdmin, preferencesApi = agentAdmin, defaultPreferencesOpen = false, writeText }: {
  /** What Remote Access says about itself, live. */
  remote?: RemoteFacts;
  api?: PromptApi;
  webApi?: WebAiApi;
  preferencesApi?: PreferencesApi;
  /** For the gallery. */
  defaultPreferencesOpen?: boolean;
  writeText?: (text: string) => Promise<void>;
}) {
  const [open, setOpen] = useState(defaultPreferencesOpen);
  return <div className="space-y-4" data-testid="connect-ai-entry">
    <ConnectAiLine api={api} remote={remote} webApi={webApi} writeText={writeText} />
    <OptionalSection onOpenChange={setOpen} open={open} testId="mcp-preferences-fold" title="MCP Preferences" variant="activity">
      {open && <McpPreferences api={preferencesApi} />}
    </OptionalSection>
  </div>;
}
