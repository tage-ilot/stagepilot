import { ConnectSample, ConsentSample, InboxSample } from "./AgentSample";
import type { SampleState } from "./StateCard";

export const connectAiPages: SampleState[] = [
  { id: "empty", label: "No AI connected", look: "Ready to create access, with the recommended permission selected.", render: () => <ConnectSample connected={false} /> },
  { id: "connected", label: "One AI connected", look: "Try creating access, copying the instructions or pausing AI actions. Below, what StagePilot has learned: forget one, forget everything, or edit a preference. All data is made up.", render: () => <ConnectSample connected /> },
  { id: "nothing-learned", label: "Nothing learned yet", look: "A new AI is connected and StagePilot has not seen a few Sundays yet: the empty state says what will appear.", render: () => <ConnectSample connected habits="empty" /> },
  { id: "routines", label: "Routines", look: "Two saved routines. Switch Run without asking on to see exactly what will run without asking and what will still wait; the second one shows why it stopped. Change what your AI fills in, or delete one. All data is made up.", render: () => <ConnectSample connected routines="some" /> },
  { id: "learning-off", label: "Learning switched off", look: "The switch is off. What was learned stays listed until you forget it; nothing new is remembered.", render: () => <ConnectSample connected habits="off" /> },

  { id: "web-off", label: "Claude and ChatGPT on the web: off", look: "Remote Access is on and web apps are switched off. Turn the switch on to read what it opens, what stays closed and that approving still needs you.", render: () => <ConnectSample connected web="off" /> },
  { id: "web-on", label: "Claude and ChatGPT on the web: on", look: "The address to paste, the steps for Claude and ChatGPT, the connections listed with where they came from (one app name is hostile text and stays plain text), the tick for working from the internet in the form above, and the return-address list under its own fold.", render: () => <ConnectSample connected web="on" /> },
  { id: "web-needs-remote", label: "Claude and ChatGPT on the web: Remote Access is off", look: "The switch cannot be turned on and says why, with the way to Remote Access.", render: () => <ConnectSample connected web="no-remote" /> },
];
export const aiRequestPages: SampleState[] = [
  { id: "waiting", label: "One AI request waiting", look: "Review the request, leave a step out, then approve to see progress. Open the finished request to see Undo.", render: () => <InboxSample /> },
  { id: "ran-automatically", label: "A routine ran by itself", look: "The header says in plain words that something ran by itself (that note has no alert colour: the chip is red here only because one request waits). Under Ran automatically, open the request: it says it ran without asking and offers Stop running these without asking. Open the waiting one to see why a routine's run still waits for you.", render: () => <InboxSample automatic /> },
  { id: "phone", label: "On the phone (a signed-in Operator)", look: "The same request and the same Approve as on the computer. Below the lists: pause AI actions and cut an AI off, each with a confirmation, and the one line saying everything else is done on the computer.", render: () => <InboxSample remote /> },
];

export const consentPages: SampleState[] = [
  { id: "loading", label: "Loading", look: "The buttons are off until the request has loaded.", render: () => <ConsentSample kind="loading" /> },
  { id: "known", label: "A known app (Claude)", look: "The official name beside the name the app gave itself, where it will send you back, what it can do. Allow and Don't allow both answer from memory here and go nowhere.", render: () => <ConsentSample kind="known" /> },
  { id: "known-read", label: "An app that asked only to look", look: "No higher choice is offered than the app asked for.", render: () => <ConsentSample kind="known-read" /> },
  { id: "unfamiliar", label: "An app StagePilot does not know", look: "A Not a known app notice, and the address it will return to, in plain view.", render: () => <ConsentSample kind="unfamiliar" /> },
  { id: "loopback", label: "An app on this computer", look: "A stronger line: this app runs on the computer you are using now.", render: () => <ConsentSample kind="loopback" /> },
  { id: "hostile", label: "A hostile app name", look: "The name holds markup, a link, a fake access code and thousands of letters. It is drawn as short plain text.", render: () => <ConsentSample kind="hostile" /> },
  { id: "expired", label: "Expired or replaced", look: "The request is gone: plain words and a way back.", render: () => <ConsentSample kind="expired" /> },
  { id: "late", label: "Expired while it was open", look: "Press Allow: the server's own sentence about the expiry, and a way back.", render: () => <ConsentSample kind="late" /> },
  { id: "answered", label: "Already answered", look: "Press Allow: the server's own sentence, and a way back.", render: () => <ConsentSample kind="answered" /> },
  { id: "viewer", label: "A Viewer lands here", look: "Only a notice to ask the owner. Nothing is loaded and no button answers.", render: () => <ConsentSample kind="viewer" /> },
];