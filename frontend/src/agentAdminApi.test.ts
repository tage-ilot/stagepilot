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
});
