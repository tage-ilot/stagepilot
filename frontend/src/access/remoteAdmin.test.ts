import { describe, expect, it } from "vitest";

import { remoteAdminAllowed, REMOTE_ADMIN_ALLOWED } from "./remoteAdmin";

const A = "/api/v1/agent-admin/";
const ID = "0123456789abcdef0123456789abcdef";

// The project has no @types/node; declare only what this test uses.
declare const process: { cwd(): string };
const { readFileSync } = (await import("node:fs" as string)) as { readFileSync(file: string, enc: "utf8"): string };
const { resolve } = (await import("node:path" as string)) as { resolve(...parts: string[]): string };

describe("what a phone may ask the agent-admin routes for", () => {
  it.each([
    ["GET", "proposals?status=pending&limit=50"], ["GET", "proposals"], ["GET", "proposals/summary"], ["GET", "tokens"],
    ["GET", `proposals/${ID}`], ["POST", `proposals/${ID}/approve`], ["POST", `proposals/${ID}/reject`], ["POST", `proposals/${ID}/undo`],
    ["POST", "pause"], ["DELETE", "tokens/12"], ["GET", `oauth/requests/${ID}`], ["POST", `oauth/requests/${ID}/decision`],
  ])("%s %s is on the list", (method, path) => {
    expect(remoteAdminAllowed(method, A + path)).toBe(true);
  });

  it.each([
    ["POST", "revoke-all"], ["POST", "revoke-all"], ["POST", "tokens"], ["GET", "audit?limit=50"], ["GET", "bridge.mjs"], ["GET", "oauth"], ["PUT", "oauth/switch"], ["PUT", "oauth/redirect-allow"],
    ["GET", "habits"], ["DELETE", "habits"], ["PUT", "habits/learning"], ["GET", "preferences"], ["PUT", "preferences/notes"],
    ["GET", "routines"], ["POST", "routines"], ["POST", "routines/seen"], ["PUT", "routines/global"], ["PATCH", `routines/${ID}`],
    ["POST", `proposals/${ID}/delete`], ["DELETE", `proposals/${ID}`], ["GET", `proposals/${ID}/approve`], ["POST", "proposals/summary"],
    ["GET", "proposals/not-an-id"], ["GET", `proposals/${ID.toUpperCase()}`], ["DELETE", "tokens/abc"], ["DELETE", "tokens/"], ["DELETE", "tokens/1/2"],
    ["GET", `oauth/requests/${ID}/decision`], ["POST", `oauth/requests/${ID}`], ["GET", "oauth/requests/short"],
    ["GET", "tokens/"], ["GET", "/tokens"], ["GET", "tokens/../audit"],
  ])("%s %s is NOT on the list", (method, path) => {
    expect(remoteAdminAllowed(method, A + path)).toBe(false);
  });

  it("is about agent-admin only and exact", () => {
    expect(remoteAdminAllowed("GET", "/api/v1/agent-admin")).toBe(false);
    expect(remoteAdminAllowed("GET", "/api/v1/state")).toBe(false);
    expect(remoteAdminAllowed("GET", "/api/v1/agent/tools")).toBe(false);
    expect(remoteAdminAllowed("get", A + "tokens")).toBe(true);
  });

  it("is the same list as the server's remote_admin_allowed", () => {
    // One constant here, one function there: the Rust function names this file, and every route it allows is a shape below.
    const rust = readFileSync(resolve(process.cwd(), "../crates/stagepilot-server/src/agent_routes.rs"), "utf8");
    const body = rust.slice(rust.indexOf("pub(crate) fn remote_admin_allowed"), rust.indexOf("pub(crate) async fn on_store"));
    expect(rust).toContain("frontend/src/access/remoteAdmin.ts");
    for (const needle of ['"proposals", "summary"', '"tokens"', '"approve" | "reject" | "undo"', '"pause"', '"oauth", "requests", id, "decision"']) {
      expect(body, needle).toContain(needle);
    }
    expect(body.match(/\(&Method::/g)?.length).toBe(7);
    const clientShapes = REMOTE_ADMIN_ALLOWED.map(([method, shape]) => `${method} ${shape.map((s) => typeof s === "string" ? s : "*").join("/")}`).sort();
    expect(clientShapes).toEqual([
      "DELETE tokens/*", "GET oauth/requests/*", "GET proposals", "GET proposals/*", "GET proposals/summary", "GET tokens",
      "POST oauth/requests/*/decision", "POST pause", "POST proposals/*/*",
    ]);
  });
});
