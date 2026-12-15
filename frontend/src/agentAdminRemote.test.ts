import { afterEach, describe, expect, it, vi } from "vitest";

import { remoteAdminAllowed } from "./access/remoteAdmin";
import type { DashboardAccess } from "./types";

const desktop = vi.hoisted(() => ({ isDesktopShell: vi.fn(), desktopAgentCredential: vi.fn() }));
vi.mock("./desktop", () => desktop);

const secret = "launch-canary-not-a-real-credential";
const ID = "0123456789abcdef0123456789abcdef";
const operator: DashboardAccess = {
  mode: "remote", authentication: "password", authenticated: true, user: { email: "o@example.test", role: "Operator" }, expires_at: null, csrf_token: "csrf-for-the-phone",
  capabilities: { canRead: true, canOperate: true, canConfigure: true, canActivateServices: false },
};
afterEach(() => { vi.resetModules(); vi.resetAllMocks(); vi.unstubAllGlobals(); vi.unstubAllEnvs(); });

async function setup(access: DashboardAccess | null, isDesktop = false) {
  desktop.isDesktopShell.mockReturnValue(isDesktop);
  desktop.desktopAgentCredential.mockResolvedValue({ secret, port: 8765 });
  vi.stubEnv("VITE_STAGEPILOT_API_URL", "http://127.0.0.1:8765");
  const fetch = vi.fn<(url: string, init: RequestInit) => Promise<Response>>(() => Promise.resolve(new Response("[]")));
  vi.stubGlobal("fetch", fetch);
  const state = await import("./access/accessState");
  state.setApiAccess(access);
  return { ...(await import("./api")), fetch, state };
}

// Every method of `agentAdmin` is listed in exactly one of these two tables, so a new one has to be classified on purpose.
const phone: Record<string, (a: Awaited<ReturnType<typeof setup>>["agentAdmin"]) => Promise<unknown>> = {
  tokens: (a) => a.tokens(),
  summary: (a) => a.summary(),
  proposals: (a) => a.proposals(),
  proposal: (a) => a.proposal(ID),
  approve: (a) => a.approve(ID, "digest", []),
  reject: (a) => a.reject(ID),
  undo: (a) => a.undo(ID),
  pause: (a) => a.pause(true),
  revoke: (a) => a.revoke(5),
  oauthRequest: (a) => a.oauthRequest(ID),
  oauthDecide: (a) => a.oauthDecide(ID, true, "read"),
};
const computerOnly: Record<string, (a: Awaited<ReturnType<typeof setup>>["agentAdmin"]) => Promise<unknown>> = {
  create: (a) => a.create("x", "read"),
  revokeAll: (a) => a.revokeAll(),
  mcpActions: (a) => a.mcpActions(),
  setMcpActions: (a) => a.setMcpActions(true),
  audit: (a) => a.audit(),
  bridge: (a) => a.bridge(),
  habits: (a) => a.habits(),
  forgetHabit: (a) => a.forgetHabit("h"),
  forgetAllHabits: (a) => a.forgetAllHabits(),
  setLearning: (a) => a.setLearning(true),
  preferences: (a) => a.preferences(),
  savePreference: (a) => a.savePreference("notes", "x"),
  deletePreference: (a) => a.deletePreference("notes"),
  routines: (a) => a.routines(),
  createRoutine: (a) => a.createRoutine(ID, "x", []),
  updateRoutine: (a) => a.updateRoutine(ID, { name: "y" }),
  setRoutineVariable: (a) => a.setRoutineVariable(ID, []),
  setRoutineAutoRun: (a) => a.setRoutineAutoRun(ID, false),
  deleteRoutine: (a) => a.deleteRoutine(ID),
  setRoutinesGlobal: (a) => a.setRoutinesGlobal(false),
  markAutoSeen: (a) => a.markAutoSeen(),
  oauth: (a) => a.oauth(),
  setOauthSwitch: (a) => a.setOauthSwitch(true),
  setRedirectAllow: (a) => a.setRedirectAllow([]),
};

describe("remote mode asks the agent-admin routes only for what the phone is allowed", () => {
  it("classifies every agentAdmin method", async () => {
    const { agentAdmin } = await setup(operator);
    expect(Object.keys(agentAdmin).sort()).toEqual([...Object.keys(phone), ...Object.keys(computerOnly)].sort());
  });

  it.each(Object.keys(phone))("%s reaches the server, and only on an allowed path", async (name) => {
    const { agentAdmin, fetch } = await setup(operator);
    await phone[name]!(agentAdmin);
    expect(fetch).toHaveBeenCalled();
    for (const [url, init] of fetch.mock.calls) {
      const path = String(url).replace("http://127.0.0.1:8765", "");
      expect(remoteAdminAllowed(init.method ?? "GET", path), `${init.method ?? "GET"} ${path}`).toBe(true);
    }
  });

  it.each(Object.keys(computerOnly))("%s never leaves the browser in remote mode", async (name) => {
    const { agentAdmin, fetch } = await setup(operator);
    await expect(computerOnly[name]!(agentAdmin)).rejects.toMatchObject({ status: 403, code: "remote_not_allowed", message: "Open StagePilot on your computer to change this." });
    expect(fetch).not.toHaveBeenCalled();
  });

  it.each(Object.keys(computerOnly))("%s still works on the LAN and in the desktop app", async (name) => {
    const lan = await setup({ ...operator, mode: "lan", authentication: "pin", csrf_token: null });
    await computerOnly[name]!(lan.agentAdmin).catch(() => undefined);
    expect(lan.fetch).toHaveBeenCalled();
  });

  it("sends the CSRF header on every mutation and never the desktop credential, even inside the desktop shell", async () => {
    const { agentAdmin, fetch } = await setup(operator, true);
    for (const name of Object.keys(phone)) await phone[name]!(agentAdmin);
    expect(desktop.desktopAgentCredential).not.toHaveBeenCalled();
    let mutations = 0;
    for (const [url, init] of fetch.mock.calls) {
      const headers = new Headers(init.headers);
      expect(headers.has("X-StagePilot-Agent-Admin"), String(url)).toBe(false);
      expect(JSON.stringify(init)).not.toContain(secret);
      expect(init.credentials).toBe("include");
      if ((init.method ?? "GET") !== "GET") { mutations += 1; expect(headers.get("X-CSRF-Token"), `${init.method} ${url}`).toBe("csrf-for-the-phone"); }
      else expect(headers.has("X-CSRF-Token")).toBe(false);
    }
    expect(mutations).toBe(6);
  });

  it("a desktop window outside remote mode still sends its credential and no CSRF header", async () => {
    const { agentAdmin, fetch } = await setup({ ...operator, mode: "desktop", authentication: "none", csrf_token: null }, true);
    await agentAdmin.pause(true);
    const headers = new Headers(fetch.mock.calls[0]![1].headers);
    expect(headers.get("X-StagePilot-Agent-Admin")).toBe(secret);
    expect(headers.has("X-CSRF-Token")).toBe(false);
  });
});
