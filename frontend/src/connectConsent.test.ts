import { describe, expect, it } from "vitest";

import { appName, parseConnectId, safeRedirect } from "./connectConsent";

const ID = "0123456789abcdef0123456789abcdef";

describe("the connect id that survives sign-in", () => {
  it("accepts only connect= and exactly 32 lowercase hex characters", () => {
    expect(parseConnectId(`?connect=${ID}`)).toBe(ID);
    expect(parseConnectId(`connect=${ID}`)).toBe(ID);
  });

  it.each([
    ["upper case", `?connect=${ID.toUpperCase()}`],
    ["one short", `?connect=${ID.slice(1)}`],
    ["one long", `?connect=${ID}0`],
    ["not hex", `?connect=${"g".repeat(32)}`],
    ["empty", "?connect="],
    ["no query", ""],
    ["another name", `?next=${ID}`],
    ["two values", `?connect=${ID}&connect=${ID}`],
    ["a path where the id should be", `?connect=${encodeURIComponent("/api/v1/state")}`],
    ["a full address", `?connect=${encodeURIComponent("https://evil.example/")}`],
    ["something too long", `?connect=${ID}&x=${"a".repeat(300)}`],
  ])("refuses %s", (_name, search) => {
    expect(parseConnectId(search)).toBeNull();
  });

  it("carries nothing else from the address (there is no next= to follow)", () => {
    expect(parseConnectId(`?next=https://evil.example&connect=${ID}`)).toBe(ID);
    expect(Object.keys({ id: parseConnectId(`?next=https://evil.example&connect=${ID}`) })).toEqual(["id"]);
  });
});

describe("the address the browser may follow after Allow or Don't allow", () => {
  const ok = "https://claude.ai/api/mcp/auth_callback?code=abc&state=xyz&iss=https%3A%2F%2Fme.example";
  it("follows https to exactly the host that was shown", () => {
    expect(safeRedirect(ok, "claude.ai", false)).toBe(ok);
    expect(safeRedirect(ok.replace("claude.ai", "Claude.AI"), "claude.ai", false)).not.toBeNull();
  });

  it.each([
    ["another host", "https://evil.example/api/mcp/auth_callback?code=a"],
    ["a longer look-alike host", "https://claude.ai.evil.example/cb?code=a"],
    ["a user name that hides the host", "https://claude.ai@evil.example/cb?code=a"],
    ["a user name in front of the right host", "https://user:pw@claude.ai/cb?code=a"],
    ["a fragment", "https://claude.ai/cb?code=a#frag"],
    ["plain http for an app that is not on this computer", "http://claude.ai/cb?code=a"],
    ["javascript", "javascript:alert(1)"],
    ["data", "data:text/html,hello"],
    ["a scheme-less address", "//claude.ai/cb"],
    ["a path", "/cb?code=a"],
    ["a backslash trick", "https://claude.ai\\@evil.example/cb"],
    ["spaces", "https://claude.ai/cb ?code=a"],
    ["not text", 42],
  ])("refuses %s", (_name, redirect) => {
    expect(safeRedirect(redirect, "claude.ai", false)).toBeNull();
  });

  it("allows http only to this computer's own loopback address, and only when the screen said so", () => {
    expect(safeRedirect("http://127.0.0.1:41234/callback?code=a", "127.0.0.1", true)).not.toBeNull();
    expect(safeRedirect("http://localhost:3118/callback?error=access_denied", "localhost", true)).not.toBeNull();
    expect(safeRedirect("http://127.0.0.1:41234/callback?code=a", "127.0.0.1", false)).toBeNull();
    expect(safeRedirect("https://127.0.0.1:41234/callback?code=a", "127.0.0.1", true)).toBeNull();
    expect(safeRedirect("http://127.0.0.1.evil.example/callback", "127.0.0.1", true)).toBeNull();
    expect(safeRedirect("http://127.0.0.1:41234/callback", null, true)).toBeNull();
  });
});

describe("the app's own name", () => {
  it("is capped, stripped of access codes, and never empty", () => {
    const shown = appName("<img src=x onerror=alert(1)> spa_" + "A".repeat(43) + " " + "Z".repeat(5000));
    expect(shown.length).toBeLessThanOrEqual(81);
    expect(shown).not.toContain("spa_A");
    expect(appName("")).toBe("Unnamed app");
    expect(appName(null)).toBe("Unnamed app");
  });
});
