import { useState } from "react";
import type { AgentSummary } from "../agentAccess";
import { agentAdmin } from "../api";
import type { RemoteFacts } from "../webAiAddress";
import type { WebAiApi } from "./AiWebSection";
import type { HabitsApi } from "./AiHabitsSection";
import type { RoutinesApi } from "./AiRoutinesSection";
import { ConnectAiLine } from "./ConnectAiLine";
import { ConnectAiMoreWays } from "./ConnectAiMoreWays";
import { ConnectAiSetupPanel } from "./ConnectAiSetupPanel";
import { OptionalSection } from "./sections";

const NO_REMOTE: RemoteFacts = { on: false, url: null };

/**
 * Connect an AI in the Backend configuration: the one line first (Copy prompt, the Remote Access note, and "More ways to connect"
 * folded at its end), then the activity section with everything about the AIs that are connected. Both mount their contents only
 * while open, so an access code or a copy instruction is gone as soon as its section is closed.
 */
export function ConnectAiEntry({ summary, onChange, remote = NO_REMOTE, api = agentAdmin, webApi = agentAdmin, habitsApi = agentAdmin, routinesApi = agentAdmin, defaultMoreOpen = false, defaultManageOpen = false, writeText }: {
  summary: AgentSummary | null;
  onChange: () => void;
  /** What Remote Access says about itself, live. */
  remote?: RemoteFacts;
  api?: Pick<typeof agentAdmin, "tokens" | "audit" | "create" | "revoke" | "pause" | "bridge">;
  webApi?: WebAiApi;
  habitsApi?: HabitsApi;
  routinesApi?: RoutinesApi;
  /** For the gallery. */
  defaultMoreOpen?: boolean;
  defaultManageOpen?: boolean;
  writeText?: (text: string) => Promise<void>;
}) {
  const [manageOpen, setManageOpen] = useState(defaultManageOpen);
  const [listKey, setListKey] = useState(0);
  const [webKey, setWebKey] = useState(0);
  const made = () => setListKey((value) => value + 1);
  return <div className="space-y-4" data-testid="connect-ai-entry">
    <ConnectAiLine api={api} defaultMoreOpen={defaultMoreOpen} onChange={onChange} onCreated={made} writeText={writeText} onSwitched={() => setWebKey((value) => value + 1)} remote={remote} webApi={webApi}
      moreWays={<ConnectAiMoreWays api={api} onChange={onChange} onCreated={made} reloadKey={webKey} remote={remote} webApi={webApi} />} />
    <OptionalSection onOpenChange={setManageOpen} open={manageOpen} testId="ai-access-fold" title="AI access and activity" variant="activity">
      {manageOpen && <ConnectAiSetupPanel api={api} habitsApi={habitsApi} onChange={onChange} reloadKey={listKey} routinesApi={routinesApi} summary={summary} />}
    </OptionalSection>
  </div>;
}
