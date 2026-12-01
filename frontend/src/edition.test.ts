import { describe, expect, it } from "vitest";

import { isAppStoreEdition } from "./edition";

describe("the edition", () => {
  it("is the App Store edition only when the build says so", () => {
    expect(isAppStoreEdition({ VITE_STAGEPILOT_EDITION: "mas" })).toBe(true);
    expect(isAppStoreEdition({})).toBe(false);
    expect(isAppStoreEdition({ VITE_STAGEPILOT_EDITION: "" })).toBe(false);
    expect(isAppStoreEdition({ VITE_STAGEPILOT_EDITION: "direct" })).toBe(false);
  });

  it("is not the App Store edition in the tests and the direct-download build", () => {
    expect(isAppStoreEdition()).toBe(false);
  });
});
