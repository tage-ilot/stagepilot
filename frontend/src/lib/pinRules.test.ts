import { describe, expect, it } from "vitest";

import { newPinProblem } from "./pinRules";

// The same examples as the backend's `pins_anybody_would_try_first_are_trivial`.
describe("the rules for a new dashboard PIN", () => {
  it.each(["", "1234", "86421"])("%s is too short", (pin) => {
    expect(newPinProblem(pin)).toBe("Enter a PIN of at least 6 characters.");
  });

  it.each(["000000", "aaaaaaa", "123456", "456789", "654321", "567890", "098765", "abcdef"])("%s is one everybody tries", (pin) => {
    expect(newPinProblem(pin)).toMatch(/harder to guess/);
  });

  it.each(["864213", "123457", "112233", "135790", "stage-left"])("%s can be chosen", (pin) => {
    expect(newPinProblem(pin)).toBeNull();
  });
});
