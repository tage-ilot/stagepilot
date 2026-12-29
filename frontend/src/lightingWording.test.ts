import { describe, expect, it } from "vitest";

// The connection is called "Lighting". The dashboard's Song timeline has one exception: its approved lane label.
// Source scan of string literals, JSX text and attribute values.
const sources = import.meta.glob(["./**/*.ts", "./**/*.tsx"], { query: "?raw", import: "default", eager: true }) as Record<string, string>;

// Backend contract and test fixtures mirroring it keep `lights` (URLs, JSON keys, mirrored type names).
const contract = [
  /\/api\/v1\/lights[\w/-]*/g,
  /\b(?:get|update)Lights\w*/g,
  /\bLights(?:Status|Settings|Operation)\w*/g,
  /lights-icon-\w+\.png/g,
];

const strip = (text: string) => contract.reduce((out, re) => out.replace(re, ""), text);

describe("Lighting wording guard", () => {
  it("the only user-facing Lights label is the one on the Song timeline", () => {
    const hits: string[] = [];
    for (const [file, text] of Object.entries(sources)) {
      if (file.endsWith("lightingWording.test.ts")) continue;
      strip(text).split(/\r?\n/).forEach((line, index) => {
        // Capitalised word only: identifiers (lights, lights_status) are lower-case contract names.
        if (file === "./components/dashboard/songTimelineWords.ts" && line === 'export const LIGHT_LANE_LABEL = "Lights";') return;
        if (/\bLights\b/.test(line)) hits.push(`${file}:${index + 1}: ${line.trim().slice(0, 100)}`);
      });
    }
    expect(hits).toEqual([]);
  });
});
