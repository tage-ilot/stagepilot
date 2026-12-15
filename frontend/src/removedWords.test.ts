import { describe, expect, it } from "vitest";
import { REMOVED_WORDS } from "./test/removedWords";

// Every source file of the app and its gallery, as text (tests and test helpers excluded: they name the words to check they are gone).
const files = import.meta.glob<string>(["./**/*.{ts,tsx,css}", "!./**/*.test.{ts,tsx}", "!./test/**"], { query: "?raw", import: "default", eager: true });

describe("the removed Agent Access words", () => {
  it("appear in no source file of the app or its gallery", () => {
    const hits: string[] = [];
    for (const [file, source] of Object.entries(files)) {
      const text = source.toLowerCase();
      for (const word of REMOVED_WORDS) if (text.includes(word.toLowerCase())) hits.push(`${file}: ${word}`);
    }
    expect(Object.keys(files).length).toBeGreaterThan(200);
    expect(hits).toEqual([]);
  });
});
