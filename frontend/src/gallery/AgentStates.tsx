import { ConnectSample, InboxSample } from "./AgentSample";
import type { SampleState } from "./StateCard";

export const connectAiPages: SampleState[] = [
  { id: "empty", label: "No AI connected", look: "Ready to create access, with the recommended permission selected.", render: () => <ConnectSample connected={false} /> },
  { id: "connected", label: "One AI connected", look: "Try creating access, copying the instructions or pausing AI actions. All data is made up.", render: () => <ConnectSample connected /> },
];
export const aiRequestPages: SampleState[] = [
  { id: "waiting", label: "One AI request waiting", look: "Review the request, leave a step out, then approve to see progress. Open the finished request to see Undo.", render: () => <InboxSample /> },
];