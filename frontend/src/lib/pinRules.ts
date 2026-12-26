/** The rules for a NEW dashboard PIN; the backend checks the same ones (`dashboard_access`). A PIN saved earlier goes on working. */
export const MIN_NEW_PIN = 6;

const up = (a: string, b: string) => b.codePointAt(0) === a.codePointAt(0)! + 1 || (a === "9" && b === "0");

/** One character repeated, or a plain run up or down (123456, 987654, 567890, abcdef). */
const isTrivial = (pin: string) => {
  const chars = [...pin];
  const every = (next: (a: string, b: string) => boolean) => chars.slice(1).every((char, at) => next(chars[at]!, char));
  return every((a, b) => a === b) || every(up) || every((a, b) => up(b, a));
};

/** Why this PIN cannot be chosen, in a sentence for the person; null when it can. */
export const newPinProblem = (pin: string): string | null => {
  if ([...pin].length < MIN_NEW_PIN) return `Enter a PIN of at least ${MIN_NEW_PIN} characters.`;
  return isTrivial(pin) ? "Choose a PIN that is harder to guess, not one like 000000 or 123456." : null;
};
