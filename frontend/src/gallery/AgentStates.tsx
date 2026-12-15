import { ConnectSample, ConsentSample } from "./AgentSample";
import type { SampleState } from "./StateCard";

export const connectAiPages: SampleState[] = [
  { id: "prompt-remote-off", label: "The prompt line: Remote Access is off", look: "One line: Model context protocol access, Copy prompt, and the note that Remote Access must be on for the internet. Turn the made-up Remote Access switch on: the note goes away. Turn it off: it comes back. Press Copy prompt to see the confirmation (nothing is copied to your clipboard here). MCP Preferences is folded under it.", render: () => <ConnectSample prompt="copies" web="no-remote" /> },
  { id: "prompt-remote-on", label: "The prompt line: Remote Access is on", look: "No note. The internet switch for web AI apps is already on, so Copy prompt copies at once.", render: () => <ConnectSample prompt="copies" web="on" /> },
  { id: "prompt-confirm", label: "The prompt line: the internet question", look: "Remote Access is on and the web AI switch is off. Press Copy prompt: the question appears first and nothing is made until you answer. Allow and copy prompt turns the switch on; Copy the local prompt instead leaves it off.", render: () => <ConnectSample prompt="copies" web="off" /> },
  { id: "prompt-blocked", label: "The prompt line: the browser refused to copy", look: "Press Copy prompt: the prompt appears once in a read-only box with Try copying again and Hide prompt. Hide prompt clears it. The made-up access code in it is not a credential.", render: () => <ConnectSample prompt="blocked" web="no-remote" /> },
  { id: "prompt-error", label: "The prompt line: StagePilot said no", look: "Press Copy prompt: the server's own words (too many accesses) in the warning colour, and nothing is copied.", render: () => <ConnectSample prompt="error" web="no-remote" /> },
  { id: "mcp-preferences", label: "MCP Preferences", look: "Three controls and nothing else: Revoke MCP Access (a button: it asks first, then says All MCP access was revoked.), Allow persistent local context and Allow agentic routines (switches that save as you flip them). Everything here is made up and kept in memory.", render: () => <ConnectSample open /> },
  { id: "mcp-preferences-off", label: "MCP Preferences: both switches off", look: "Both switches start off, as StagePilot would report them when learning and routines are stopped.", render: () => <ConnectSample open preferences="off" /> },
  { id: "mcp-preferences-fails", label: "MCP Preferences: StagePilot said no", look: "Flip a switch or press Revoke MCP Access and confirm: the server's own words in the warning colour, and the switch stays where it was.", render: () => <ConnectSample open preferences="fails" /> },
  { id: "mcp-preferences-unreadable", label: "MCP Preferences: cannot be read", look: "The switches stay off and say why they cannot be used, with Try again.", render: () => <ConnectSample open preferences="unreadable" /> },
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