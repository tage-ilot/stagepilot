import { afterEach, describe, expect, it, vi } from "vitest";

const desktop = vi.hoisted(() => ({ isDesktopShell: vi.fn(), desktopAgentCredential: vi.fn() }));
vi.mock("./desktop", () => desktop);

const secret = "launch-canary-not-a-real-credential";
const header = "X-StagePilot-Agent-Admin";
afterEach(() => { vi.resetModules(); vi.resetAllMocks(); vi.unstubAllGlobals(); vi.unstubAllEnvs(); });

const setup = async (isDesktop: boolean, url = "http://127.0.0.1:8765") => {
  desktop.isDesktopShell.mockReturnValue(isDesktop);
  desktop.desktopAgentCredential.mockResolvedValue({ secret, port: 8765 });
  vi.stubEnv("VITE_STAGEPILOT_API_URL", url);
  const fetch = vi.fn<(url: string, init: RequestInit) => Promise<Response>>(() => Promise.resolve(new Response("[]")));
  vi.stubGlobal("fetch", fetch);
  return { ...await import("./api"), fetch };
};

describe("desktop agent admin credential", () => {
  it("attaches it only to local admin calls, never URLs, redirects, bodies or storage", async () => {
    const { agentAdmin, getHealth, fetch } = await setup(true);
    await getHealth(); await agentAdmin.tokens(); await agentAdmin.bridge();
    expect(desktop.desktopAgentCredential).toHaveBeenCalledTimes(2);
    expect(new Headers(fetch.mock.calls[0]?.[1].headers).has(header)).toBe(false);
    for (const [url, init] of fetch.mock.calls.slice(1)) {
      expect(url).toMatch(/^http:\/\/127\.0\.0\.1:8765\/api\/v1\/agent-admin\//);
      expect(url).not.toContain(secret); expect(init.body).toBeUndefined();
      expect(new Headers(init.headers).get(header)).toBe(secret);
      expect(init).toMatchObject({ redirect: "error", cache: "no-store" });
    }
    expect(JSON.stringify({ ...localStorage, ...sessionStorage })).not.toContain(secret);
  });

  it("proves the person for Stage Screen Animated Movement too, and a refusal there does not end the dashboard", async () => {
    const { getGlidingLyrics, saveGlidingLyrics, configureGlidingLyrics, fetch } = await setup(true);
    const { setApiAccess, apiAccess, DESKTOP_ACCESS } = await import("./access/accessState");
    setApiAccess(DESKTOP_ACCESS);
    await getGlidingLyrics(); await saveGlidingLyrics({ seconds: 1 }); await configureGlidingLyrics(null);
    expect(fetch).toHaveBeenCalledTimes(3);
    for (const [, init] of fetch.mock.calls) expect(new Headers(init.headers).get(header)).toBe(secret);
    fetch.mockResolvedValueOnce(new Response(JSON.stringify({ detail: "no" }), { status: 403 }));
    await expect(getGlidingLyrics()).rejects.toMatchObject({ status: 403 });
    expect(apiAccess()).toMatchObject({ authenticated: true });
  });

  it("uses only the dashboard cookie in the browser", async () => {
    const { agentAdmin, fetch } = await setup(false);
    await agentAdmin.summary();
    expect(desktop.desktopAgentCredential).not.toHaveBeenCalled();
    expect(new Headers(fetch.mock.calls[0]?.[1].headers).has(header)).toBe(false);
    expect(fetch.mock.calls[0]?.[1].credentials).toBe("include");
  });

  it.each(["http://127.0.0.1:9999", "https://elsewhere.example.invalid"])("won't forward the credential to %s", async (origin) => {
    const { agentAdmin, fetch } = await setup(true, origin);
    await expect(agentAdmin.summary()).rejects.toMatchObject({ status: 401 });
    expect(fetch).not.toHaveBeenCalled();
  });

  it("uses the shown digest and exact omitted step numbers in the admin request", async () => {
    const { agentAdmin, fetch } = await setup(false);
    await agentAdmin.approve("fake-request", "reviewed-digest", [1, 3]);
    expect(fetch).toHaveBeenCalledWith(expect.stringMatching(/agent-admin\/proposals\/fake-request\/approve$/), expect.objectContaining({
      method: "POST", body: JSON.stringify({ digest: "reviewed-digest", remove_steps: [1, 3] }),
    }));
  });

  it("Revoke MCP Access is one POST with an empty object to the revoke-all route, and nothing else", async () => {
    const { agentAdmin, fetch } = await setup(true);
    fetch.mockResolvedValueOnce(new Response(JSON.stringify({ revoked: 3 })));
    await expect(agentAdmin.revokeAll()).resolves.toEqual({ revoked: 3 });
    expect(fetch).toHaveBeenCalledTimes(1);
    const [url, init] = fetch.mock.calls[0]!;
    expect(new URL(url).pathname).toBe("/api/v1/agent-admin/revoke-all");
    expect(init).toMatchObject({ method: "POST", body: "{}" });
    expect(new Headers(init.headers).get(header)).toBe(secret);
  });

  it("keeps habits and preferences on the admin routes with the right methods and bodies", async () => {
    const { agentAdmin, fetch } = await setup(false);
    await agentAdmin.habits(); await agentAdmin.forgetHabit("a/b c"); await agentAdmin.forgetAllHabits();
    await agentAdmin.setLearning(false); await agentAdmin.preferences();
    await agentAdmin.savePreference("songs.after_header", "Worship"); await agentAdmin.deletePreference("notes");
    const seen = fetch.mock.calls.map(([url, init]) => `${init.method ?? "GET"} ${new URL(url).pathname}`);
    expect(seen).toEqual([
      "GET /api/v1/agent-admin/habits", "DELETE /api/v1/agent-admin/habits/a%2Fb%20c", "DELETE /api/v1/agent-admin/habits",
      "PUT /api/v1/agent-admin/habits/learning", "GET /api/v1/agent-admin/preferences",
      "PUT /api/v1/agent-admin/preferences/songs.after_header", "DELETE /api/v1/agent-admin/preferences/notes",
    ]);
    expect(fetch.mock.calls[3]?.[1].body).toBe(JSON.stringify({ enabled: false }));
    expect(fetch.mock.calls[5]?.[1].body).toBe(JSON.stringify({ value: "Worship" }));
  });

  it("keeps routines on the admin routes with the right methods and bodies, and turning on carries the shown digest", async () => {
    const { agentAdmin, fetch } = await setup(false);
    await agentAdmin.routines(); await agentAdmin.createRoutine("p1", "Sunday service", ["plan", "songs"]);
    await agentAdmin.updateRoutine("r/1", { enabled: false }); await agentAdmin.setRoutineVariable("r1", ["plan"]);
    await agentAdmin.setRoutineAutoRun("r1", true, "shown-digest"); await agentAdmin.setRoutineAutoRun("r1", false);
    await agentAdmin.deleteRoutine("r1"); await agentAdmin.setRoutinesGlobal(false); await agentAdmin.markAutoSeen();
    const seen = fetch.mock.calls.map(([url, init]) => `${init.method ?? "GET"} ${new URL(url).pathname}`);
    expect(seen).toEqual([
      "GET /api/v1/agent-admin/routines", "POST /api/v1/agent-admin/routines", "PATCH /api/v1/agent-admin/routines/r%2F1",
      "PUT /api/v1/agent-admin/routines/r1/variable", "PUT /api/v1/agent-admin/routines/r1/auto-run", "PUT /api/v1/agent-admin/routines/r1/auto-run",
      "DELETE /api/v1/agent-admin/routines/r1", "PUT /api/v1/agent-admin/routines/global", "POST /api/v1/agent-admin/routines/seen",
    ]);
    expect(fetch.mock.calls[1]?.[1].body).toBe(JSON.stringify({ proposal_id: "p1", name: "Sunday service", variable: ["plan", "songs"] }));
    expect(fetch.mock.calls[4]?.[1].body).toBe(JSON.stringify({ enabled: true, confirm_digest: "shown-digest" }));
    expect(fetch.mock.calls[5]?.[1].body).toBe(JSON.stringify({ enabled: false }));
    // Never through the agent bearer routes: every one is under agent-admin.
    for (const [url] of fetch.mock.calls) expect(new URL(url).pathname).toMatch(/^\/api\/v1\/agent-admin\/routines/);
  });

  it("creates an access with a name, scope and optionally the internet mark and an expiry, and sends nothing it was not given", async () => {
    const { agentAdmin, fetch } = await setup(false);
    await agentAdmin.create("Laptop", "propose");
    await agentAdmin.create("Phone prompt", "propose", true, 1_900_000_000);
    await agentAdmin.create("Laptop 2", "read", false, 1_900_000_001);
    const bodies = fetch.mock.calls.map(([, init]) => init.body);
    expect(bodies).toEqual([
      JSON.stringify({ name: "Laptop", scope: "propose" }),
      JSON.stringify({ name: "Phone prompt", scope: "propose", remote_ok: true, expires_at: 1_900_000_000 }),
      JSON.stringify({ name: "Laptop 2", scope: "read", expires_at: 1_900_000_001 }),
    ]);
  });
});
