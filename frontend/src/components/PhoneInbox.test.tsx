import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { remoteAdminAllowed } from "../access/remoteAdmin";
import { setApiAccess } from "../access/accessState";
import type { AgentProposal, AgentProposalRow, AgentToken } from "../agentAccess";
import type { DashboardAccess } from "../types";
import { AiRequestsSetupPanel } from "./AiRequestsSetupPanel";

// The REAL api module, in remote mode, with only `fetch` faked: every request the phone's inbox makes is recorded.
const ID = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const AUTO = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const now = Math.floor(Date.now() / 1000);
const operator: DashboardAccess = {
  mode: "remote", authentication: "password", authenticated: true, user: { email: "o@example.test", role: "Operator" }, expires_at: null, csrf_token: "csrf-for-the-phone",
  capabilities: { canRead: true, canOperate: true, canConfigure: true, canActivateServices: false },
};
const row = (id: string, over: Partial<AgentProposalRow> = {}): AgentProposalRow => ({ id, agent_name: "Claude", title: "Sunday setup", status: "pending", created_at: now, summary: null, routine: null, auto: false, ...over });
const proposal: AgentProposal = {
  id: ID, digest: "shown-digest", agent_name: "Claude", title: "Sunday setup", created_at: now, status: "pending", summary: null,
  reason: "Use Sunday's order. <b>not bold</b>", sources: [],
  steps: [
    { idx: 0, tool: "add_songs_to_propresenter_playlist", status: "pending", why: "", result: null, preview: { summary: "Add three songs", warnings: [], changes: ["Add after Worship"], writes_external: true } },
    { idx: 1, tool: "update_planning_center_song_lengths", status: "pending", why: "", result: null, preview: { summary: "Update lengths", warnings: [], changes: [], writes_external: true } },
  ],
};
const tokens: AgentToken[] = [
  { id: 1, name: "Claude on my laptop", scopes: ["read", "propose"], created_at: now, last_used_at: null, revoked_at: null, expires_at: null, source: "manual", remote_ok: false },
  { id: 2, name: "Claude", scopes: ["read", "propose"], created_at: now - 100, last_used_at: now - 10, revoked_at: null, expires_at: now + 3000, source: "oauth", client_name: "Claude", remote_ok: true },
];
const json = (body: unknown) => new Response(JSON.stringify(body), { status: 200, headers: { "Content-Type": "application/json" } });
const calls: { method: string; path: string; headers: Headers; body: string | null }[] = [];

function fakeServer() {
  vi.stubGlobal("fetch", vi.fn(async (url: string, init: RequestInit = {}) => {
    const path = String(url).replace(/^https?:\/\/[^/]+/, "");
    const method = init.method ?? "GET";
    calls.push({ method, path, headers: new Headers(init.headers), body: typeof init.body === "string" ? init.body : null });
    const bare = path.split("?")[0]!;
    if (method === "GET" && bare.endsWith("/proposals")) return json(path.includes("status=pending") ? [row(ID)] : [row(ID), row(AUTO, { status: "done", auto: true, routine: "Sunday service" })]);
    if (method === "GET" && bare.endsWith(`/proposals/${ID}`)) return json(proposal);
    if (method === "GET" && bare.endsWith("/tokens")) return json(tokens);
    return new Response(null, { status: 204 });
  }));
}
const queue = { pending: 1, running: 0, paused: false, auto_unseen: 1 };
const mount = (summary = queue) => render(<AiRequestsSetupPanel remote onChange={vi.fn()} onClose={vi.fn()} summary={summary} />);

beforeEach(() => { calls.length = 0; fakeServer(); setApiAccess(operator); });
afterEach(() => { cleanup(); setApiAccess(null); vi.unstubAllGlobals(); });

describe("AI requests on the phone", () => {
  it("shows the waiting request, what ran by itself and the phone's own controls, and asks only for allowed paths", async () => {
    mount();
    expect(await screen.findByTestId("waiting-ai-requests")).toHaveTextContent("Sunday setup");
    expect(await screen.findByTestId("auto-ai-requests")).toHaveTextContent("Ran automatically");
    expect(await screen.findByTestId("phone-ai-access")).toHaveTextContent("Open StagePilot on your computer to change this.");
    await waitFor(() => expect(calls.some((c) => c.path.endsWith("/tokens"))).toBe(true));
    expect(calls.length).toBeGreaterThanOrEqual(3);
    for (const call of calls) expect(remoteAdminAllowed(call.method, call.path), `${call.method} ${call.path}`).toBe(true);
  });

  it("shows exactly what the computer shows and approves with the digest it showed, with the CSRF header and no desktop header", async () => {
    mount();
    fireEvent.click((await screen.findAllByRole("button", { name: "Review Sunday setup" }))[0]!);
    expect(await screen.findByText("What the AI said")).toBeInTheDocument();
    expect(screen.getByTestId("ai-reason")).toHaveTextContent("Use Sunday's order. <b>not bold</b>");
    expect(screen.getByText("What StagePilot will do")).toBeInTheDocument();
    fireEvent.click(screen.getAllByRole("switch", { name: /Leave this one out/ })[1]!);
    fireEvent.click(screen.getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(calls.some((c) => c.method === "POST" && c.path.endsWith(`/proposals/${ID}/approve`))).toBe(true));
    const approve = calls.find((c) => c.path.endsWith("/approve"))!;
    expect(JSON.parse(approve.body!)).toEqual({ digest: "shown-digest", remove_steps: [1] });
    expect(approve.headers.get("X-CSRF-Token")).toBe("csrf-for-the-phone");
    expect(approve.headers.has("X-StagePilot-Agent-Admin")).toBe(false);
    for (const call of calls) expect(remoteAdminAllowed(call.method, call.path), `${call.method} ${call.path}`).toBe(true);
  });

  it("says Not now with the CSRF header", async () => {
    mount();
    fireEvent.click((await screen.findAllByRole("button", { name: "Review Sunday setup" }))[0]!);
    fireEvent.click(await screen.findByRole("button", { name: "Not now" }));
    await waitFor(() => expect(calls.some((c) => c.path.endsWith("/reject"))).toBe(true));
    expect(calls.find((c) => c.path.endsWith("/reject"))!.headers.get("X-CSRF-Token")).toBe("csrf-for-the-phone");
  });

  it("does not touch routines: it never marks the automatic runs seen, and offers no routine buttons", async () => {
    const routinesApi = { routines: vi.fn(), createRoutine: vi.fn(), setRoutineAutoRun: vi.fn(), markAutoSeen: vi.fn().mockResolvedValue(undefined) };
    render(<AiRequestsSetupPanel remote routinesApi={routinesApi} onChange={vi.fn()} onClose={vi.fn()} summary={queue} />);
    await screen.findByTestId("auto-ai-requests");
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(calls.some((c) => c.path.includes("routines"))).toBe(false);
    expect(screen.queryByRole("button", { name: /routine/i })).not.toBeInTheDocument();
    fireEvent.click((await screen.findAllByRole("button", { name: "Review Sunday setup" }))[0]!);
    await screen.findByText("What StagePilot will do");
    expect(screen.queryByRole("button", { name: /Stop running these without asking/ })).not.toBeInTheDocument();
    expect(calls.some((c) => c.path.includes("routines"))).toBe(false);
    expect(routinesApi.markAutoSeen).not.toHaveBeenCalled();
    expect(routinesApi.routines).not.toHaveBeenCalled();
    expect(routinesApi.setRoutineAutoRun).not.toHaveBeenCalled();
  });

  it("pauses AI actions only after a confirmation, and resumes at once", async () => {
    const { rerender } = mount();
    const section = await screen.findByTestId("phone-ai-access");
    fireEvent.click(within(section).getByRole("switch", { name: "Pause AI actions" }));
    const confirm = await screen.findByRole("group", { name: "Confirm pausing AI actions" });
    expect(calls.some((c) => c.path.endsWith("/pause"))).toBe(false);
    fireEvent.click(within(confirm).getByRole("button", { name: "Keep running" }));
    expect(calls.some((c) => c.path.endsWith("/pause"))).toBe(false);
    fireEvent.click(within(section).getByRole("switch", { name: "Pause AI actions" }));
    fireEvent.click(within(await screen.findByRole("group", { name: "Confirm pausing AI actions" })).getByRole("button", { name: "Pause AI actions" }));
    await waitFor(() => expect(calls.filter((c) => c.path.endsWith("/pause"))).toHaveLength(1));
    const pause = calls.find((c) => c.path.endsWith("/pause"))!;
    expect(JSON.parse(pause.body!)).toEqual({ paused: true });
    expect(pause.headers.get("X-CSRF-Token")).toBe("csrf-for-the-phone");
    rerender(<AiRequestsSetupPanel remote onChange={vi.fn()} onClose={vi.fn()} summary={{ ...queue, paused: true }} />);
    fireEvent.click(within(section).getByRole("switch", { name: "Pause AI actions" }));
    await waitFor(() => expect(calls.filter((c) => c.path.endsWith("/pause"))).toHaveLength(2));
    expect(JSON.parse(calls.filter((c) => c.path.endsWith("/pause"))[1]!.body!)).toEqual({ paused: false });
  });

  it("cuts an AI off only after a confirmation, with the CSRF header", async () => {
    mount();
    const section = await screen.findByTestId("phone-ai-access");
    fireEvent.click(await within(section).findByRole("button", { name: "Cut off Claude" }));
    const confirm = await screen.findByRole("group", { name: "Confirm cutting off access" });
    expect(calls.some((c) => c.method === "DELETE")).toBe(false);
    fireEvent.click(within(confirm).getByRole("button", { name: "Keep access" }));
    expect(calls.some((c) => c.method === "DELETE")).toBe(false);
    fireEvent.click(await within(section).findByRole("button", { name: "Cut off Claude" }));
    fireEvent.click(within(await screen.findByRole("group", { name: "Confirm cutting off access" })).getByRole("button", { name: "Cut off this AI" }));
    await waitFor(() => expect(calls.some((c) => c.method === "DELETE")).toBe(true));
    const cut = calls.find((c) => c.method === "DELETE")!;
    expect(cut.path).toBe("/api/v1/agent-admin/tokens/2");
    expect(cut.headers.get("X-CSRF-Token")).toBe("csrf-for-the-phone");
    expect(within(section).getAllByText(/Connected from the web|Made here/).length).toBeGreaterThan(0);
  });

  it("is not what the computer draws: the same panel without remote keeps its routines and no phone section", async () => {
    setApiAccess({ ...operator, mode: "lan", authentication: "pin", csrf_token: null });
    render(<AiRequestsSetupPanel onChange={vi.fn()} onClose={vi.fn()} summary={queue} />);
    await screen.findByTestId("waiting-ai-requests");
    expect(screen.queryByTestId("phone-ai-access")).not.toBeInTheDocument();
  });
});
