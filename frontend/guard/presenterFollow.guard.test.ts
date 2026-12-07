// @vitest-environment node
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, it } from "vitest";

it("does not restore the retired Auto-Presenter fallback in frontend source", () => {
  const src = fileURLToPath(new URL("../src/", import.meta.url));
  // Lighting really does draw bars; only the Auto-Presenter wording and wire code are retired.
  const retired = /\b(?:following|followed) by bars\b|\bbars_cues_unusable\b|["']bars["']/i;
  const hits = readdirSync(src, { recursive: true, encoding: "utf8" })
    .filter((file) => /\.tsx?$/.test(file) && retired.test(readFileSync(join(src, file), "utf8")));
  expect(hits).toEqual([]);
});
