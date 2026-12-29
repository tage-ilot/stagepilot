/**
 * The words for connecting ChatGPT or Claude in a browser. All of it is constants, in one place, so the wording is one edit and one review.
 * Nothing here carries an access code: these apps sign in with StagePilot's own approval page.
 */

export const CHAT_APPS_TITLE = "Webpage AI Plugin";

export const CHAT_APPS_INTRO = "Do this on the ChatGPT, Claude or Gemini website. You sign in to StagePilot once and press Allow, so there is nothing secret to paste.";

export const CHAT_APPS_ADDRESS_LABEL = "StagePilot address";

export const CHAT_APPS_NEEDS_SWITCH = "AI apps in a browser cannot reach StagePilot until you allow it. This opens StagePilot to them over the internet. They can look at it and, while Allow MCP actions is on, change your setup.";

export interface ChatAppSteps {
  name: string;
  where: string;
  /** What the person needs before the steps will work. */
  needs?: string;
  steps: readonly string[];
}

export const CLAUDE_STEPS: ChatAppSteps = {
  name: "Claude",
  where: "claude.ai",
  steps: [
    "Open claude.ai and go to Plugins.",
    "Press Add, then Add custom connector.",
    "Paste the StagePilot address and press Continue. Claude finds the sign-in by itself.",
    "Name it StagePilot and press Add.",
    "Press Connect. StagePilot's page opens: sign in if it asks, then press Allow.",
    "In a new chat, switch StagePilot on and ask for your next service plan.",
  ],
};

export const CHATGPT_STEPS: ChatAppSteps = {
  name: "ChatGPT",
  where: "chatgpt.com",
  steps: [
    "Open chatgpt.com and go to Plugins. This works on the website only, not in the phone app.",
    "Press Add, then Add custom MCP server.",
    "Type StagePilot as the name and paste the StagePilot address.",
    "Leave Authentication on OAuth and leave Advanced alone.",
    "Tick I understand and want to continue, then press Create as a plugin.",
    "Press Continue to StagePilot. Sign in if it asks, then press Allow.",
    "In a new chat, type @StagePilot, pick it and ask for your next service plan.",
  ],
};

export const GEMINI_STEPS: ChatAppSteps = {
  name: "Gemini",
  where: "gemini.google.com",
  needs: "Gemini only allows this with a personal Google account (not work or school), age 18 or over, in the US, with History on.",
  steps: [
    "Open gemini.google.com and go to Customize, then Connectors.",
    "Press + Custom, paste the StagePilot address and press Next.",
    "Tick I understand and accept the security and privacy risks, then press Connect.",
    "Google shows a page about sharing data with the app (Gemini names it after StagePilot's address). Press Agree and continue.",
    "StagePilot's page opens: sign in if it asks, then press Allow.",
    "In a new chat, type @ and pick StagePilot, then ask for your next service plan. Gemini asks you to confirm anything it changes.",
  ],
};

export const CHAT_APPS_AFTER = "What your AI may change is decided by Allow MCP actions below. If a connection stops working, remove StagePilot in the app and add it again. Revoke MCP Access in MCP Preferences ends these connections too.";

/** Return addresses a person adds for an app StagePilot does not know. The server's refusal names this title (`REDIRECT_REFUSED`): keep them in step. */
export const OTHER_APPS_TITLE = "Other app addresses";
export const OTHER_APPS_HINT = "For an app StagePilot refuses because of its return address. Only add an address the app itself shows you.";
export const OTHER_APPS_FULL = "Five addresses is the most. Remove one to add another.";
export const OTHER_APPS_REMOVED = "Removed. The app can't sign in again. If it is already connected it stays connected until you use Revoke MCP Access.";
/** The server's own limit (`MAX_EXTRA_REDIRECTS`). */
export const OTHER_APPS_MOST = 5;

export const HARNESS_TITLE = "Agentic Harness Connection";
export const HARNESS_STEPS: readonly string[] = [
  "Press Copy prompt.",
  "Paste it into your agent app.",
  "StagePilot's page opens: sign in if it asks, then press Allow.",
];
