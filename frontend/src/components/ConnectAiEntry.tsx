import { useId, useState } from "react";
import { agentAdmin } from "../api";
import { REMOTE_OFF_NOTE } from "../connectAiPrompt";
import type { RemoteFacts } from "../webAiAddress";
import { ConnectAiLine, type WebAiApi } from "./ConnectAiLine";
import { AllowMcpActions, type McpActionsApi } from "./AllowMcpActions";
import { ConnectChatApps } from "./ConnectChatApps";
import { McpPreferences, type PreferencesApi } from "./McpPreferences";
import { OptionalSection, SectionNotice, SettingsSection } from "./sections";
import type { WriteText } from "./PromptDelivery";
import type { ReturnAddressApi } from "./ReturnAddresses";

const NO_REMOTE: RemoteFacts = { on: false, url: null };

/**
 * Model context protocol access in the Backend configuration: the Remote Access note, one folded section for AI websites and one for agent
 * apps, the Allow MCP actions switch they share, then the MCP Preferences fold: Revoke MCP Access and two switches. Folds mount their
 * contents only while open.
 */
export function ConnectAiEntry({ remote = NO_REMOTE, webApi = agentAdmin, preferencesApi = agentAdmin, actionsApi = agentAdmin, defaultPreferencesOpen = false, defaultRevokeAsking = false, defaultChatAppsOpen = false, defaultHarnessOpen = false, writeText }: {
  /** What Remote Access says about itself, live. */
  remote?: RemoteFacts;
  webApi?: WebAiApi & ReturnAddressApi;
  preferencesApi?: PreferencesApi;
  actionsApi?: McpActionsApi;
  /** For the gallery. */
  defaultPreferencesOpen?: boolean;
  defaultRevokeAsking?: boolean;
  defaultChatAppsOpen?: boolean;
  defaultHarnessOpen?: boolean;
  writeText?: WriteText;
}) {
  const [open, setOpen] = useState(defaultPreferencesOpen);
  const noteId = useId();
  return <div className="space-y-4 rounded-ds-lg border border-edge p-4" data-testid="connect-ai-entry">
    <SettingsSection columns="single" divided title="Model context protocol access" testId="connect-ai-line">
      {remote.known !== false && !remote.on && <SectionNotice id={noteId} quiet testId="remote-off-note" tone="info" variant="line"><strong>{REMOTE_OFF_NOTE}</strong></SectionNotice>}
      <ConnectChatApps defaultOpen={defaultChatAppsOpen} remote={remote} webApi={webApi} writeText={writeText} />
      <ConnectAiLine defaultOpen={defaultHarnessOpen} noteId={noteId} remote={remote} webApi={webApi} writeText={writeText} />
      <AllowMcpActions api={actionsApi} />
    </SettingsSection>
    <OptionalSection onOpenChange={setOpen} open={open} testId="mcp-preferences-fold" title="MCP Preferences" variant="activity">
      {open && <McpPreferences api={preferencesApi} defaultAsking={defaultRevokeAsking} />}
    </OptionalSection>
  </div>;
}
