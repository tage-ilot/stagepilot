import { expect } from "vitest";

/**
 * Words Hunter had removed from the Agent Access screens (AG-8). None of them may be drawn anywhere: not in the app, not in the gallery.
 * (Matched without regard to case, so a heading, a button, a hint and a screen-reader label are all covered.)
 */
export const REMOVED_WORDS = [
  "More ways to connect",
  "AI requests",
  "requests waiting",
  "Pause AI actions",
  "Learn from how I set things up",
  "Allow routines to run without asking",
  "What StagePilot has learned",
  "Connected AIs",
  "AI access and activity",
  "Connect an AI",
  "Forget everything",
  "Save as routine",
  "Ran automatically",
] as const;

export function expectNoRemovedWords(text: string) {
  const lower = text.toLowerCase();
  for (const word of REMOVED_WORDS) expect(lower.includes(word.toLowerCase()), `"${word}" must not be drawn`).toBe(false);
}
