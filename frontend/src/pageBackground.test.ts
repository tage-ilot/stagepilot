import { describe, expect, it } from "vitest";

// The film-flare picture is the background of the whole page: a page longer than the picture (a long Service plan) must not end in
// flat black.
describe("page background", () => {
  it("is as tall as the page when the page is longer than the picture", async () => {
    const { readFileSync } = (await import("node:fs" as string)) as { readFileSync(file: string, enc: "utf8"): string };
    const css = readFileSync(`${(globalThis as unknown as { process: { cwd(): string } }).process.cwd()}/src/index.css`, "utf8");
    const lines = css.split(/\r?\n/);
    const start = lines.findIndex((line) => line === "body {");
    const body = lines.slice(start, lines.indexOf("}", start));
    expect(body.some((line) => line.includes("film-flare.jpg"))).toBe(true);
    const size = body.find((line) => line.trim().startsWith("background-size:"));
    expect(size?.trim()).toBe("background-size: 1700px max(2560px, 100%);");
  });
});
