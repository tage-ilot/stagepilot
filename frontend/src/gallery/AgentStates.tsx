import { ConnectSample, InboxSample } from "./AgentSample";
import type { SampleState } from "./StateCard";

export const connectAiPages: SampleState[] = [
  { id: "empty", label: "No AI connected", look: "Ready to create access, with the recommended permission selected.", render: () => <ConnectSample connected={false} /> },
  { id: "connected", label: "One AI connected", look: "Try creating access, copying the instructions or pausing AI actions. Below, what StagePilot has learned: forget one, forget everything, or edit a preference. All data is made up.", render: () => <ConnectSample connected /> },
  { id: "nothing-learned", label: "Nothing learned yet", look: "A new AI is connected and StagePilot has not seen a few Sundays yet: the empty state says what will appear.", render: () => <ConnectSample connected habits="empty" /> },
  { id: "routines", label: "Routines", look: "Two saved routines. Switch Run without asking on to see exactly what will run without asking and what will still wait; the second one shows why it stopped. Change what your AI fills in, or delete one. All data is made up.", render: () => <ConnectSample connected routines="some" /> },
  { id: "learning-off", label: "Learning switched off", look: "The switch is off. What was learned stays listed until you forget it; nothing new is remembered.", render: () => <ConnectSample connected habits="off" /> },
];
export const aiRequestPages: SampleState[] = [
  { id: "waiting", label: "One AI request waiting", look: "Review the request, leave a step out, then approve to see progress. Open the finished request to see Undo.", render: () => <InboxSample /> },
  { id: "ran-automatically", label: "A routine ran by itself", look: "The header says in plain words that something ran by itself (that note has no alert colour: the chip is red here only because one request waits). Under Ran automatically, open the request: it says it ran without asking and offers Stop running these without asking. Open the waiting one to see why a routine's run still waits for you.", render: () => <InboxSample automatic /> },
];