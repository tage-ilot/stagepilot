import { ConnectSample, InboxSample } from "./AgentSample";
import type { SampleState } from "./StateCard";

export const connectAiPages: SampleState[] = [
  { id: "empty", label: "No AI connected", look: "Ready to create access, with the recommended permission selected.", render: () => <ConnectSample connected={false} /> },
  { id: "connected", label: "One AI connected", look: "Try creating access, copying the instructions or pausing AI actions. Below, what StagePilot has learned: forget one, forget everything, or edit a preference. All data is made up.", render: () => <ConnectSample connected /> },
  { id: "nothing-learned", label: "Nothing learned yet", look: "A new AI is connected and StagePilot has not seen a few Sundays yet: the empty state says what will appear.", render: () => <ConnectSample connected habits="empty" /> },
  { id: "learning-off", label: "Learning switched off", look: "The switch is off. What was learned stays listed until you forget it; nothing new is remembered.", render: () => <ConnectSample connected habits="off" /> },
];
export const aiRequestPages: SampleState[] = [
  { id: "waiting", label: "One AI request waiting", look: "Review the request, leave a step out, then approve to see progress. Open the finished request to see Undo.", render: () => <InboxSample /> },
];