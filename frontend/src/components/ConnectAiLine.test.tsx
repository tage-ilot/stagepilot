import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AgentToken, OauthSummary } from "../agentAccess";
import { LOCAL_MCP_ADDRESS } from "../localMcpAddress";
import { ApiError } from "../api";
import { REMOTE_OFF_NOTE } from "../connectAiPrompt";
import type { RemoteFacts } from "../webAiAddress";
import { ConnectAiEntry } from "./ConnectAiEntry";

const SECRET = "spa_" + "Q7".repeat(21) + "_z";
const REMOTE_URL = "https://stagepilot-demo.example.test";
const REMOTE_ADDRESS = REMOTE_URL + "/mcp";
const OFF: RemoteFacts = { on: false, url: null };
const ON: RemoteFacts = { on: true, url: REMOTE_URL };
const now = Math.floor(Date.now() / 1000);
const token = (over: Partial<AgentToken> = {}): AgentToken => ({ id: 7, name: "AI prompt", scopes: ["read", "propose"], created_at: now, last_used_at: null, revoked_at: null, expires_at: now + 90 * 86400, ...over });

const oauth = (over: Partial<OauthSummary> = {}): OauthSummary => ({ enabled: false, remote_enabled: true, redirect_allow: [], clients: 0, pending_requests: 0, connections: 0, ...over });
function fakes(web: Partial<OauthSummary> = {}) {
  const calls: string[] = [];
  const api = {
    tokens: vi.fn().mockResolvedValue([]), audit: vi.fn().mockResolvedValue([]), pause: vi.fn(), bridge: vi.fn(),
    create: vi.fn<(...args: [string, string, boolean?, number?]) => Promise<AgentToken & { secret: string }>>(async () => { calls.push("create"); return { ...token(), secret: SECRET }; }),
    revoke: vi.fn().mockResolvedValue(undefined),
  };
  let enabled = web.enabled ?? false;
  const webApi = {
    oauth: vi.fn(async () => oauth({ ...web, enabled })),
    setOauthSwitch: vi.fn(async (next: boolean) => { calls.push("switch:" + next); enabled = next; return { enabled: next }; }),
    setRedirectAllow: vi.fn().mockResolvedValue({ redirect_allow: [] }),
  };
  return { api, webApi, calls };
}
const habitsApi = { habits: vi.fn().mockResolvedValue({ learning: true, setups: 0, habits: [] }), forgetHabit: vi.fn(), forgetAllHabits: vi.fn(), setLearning: vi.fn(), preferences: vi.fn().mockResolvedValue({ preferences: [], allowed_keys: [] }), savePreference: vi.fn(), deletePreference: vi.fn() };
const routinesApi = { routines: vi.fn().mockResolvedValue({ global: true, groups: [], routines: [] }), setRoutinesGlobal: vi.fn(), setRoutineAutoRun: vi.fn(), setRoutineVariable: vi.fn(), deleteRoutine: vi.fn() };
const queue = { pending: 0, running: 0, paused: false, auto_unseen: 0 };

type Fakes = ReturnType<typeof fakes>;
function entry(f: Fakes, remote: RemoteFacts, extra: Partial<React.ComponentProps<typeof ConnectAiEntry>> = {}) {
  const props = { api: f.api, webApi: f.webApi, habitsApi, routinesApi, summary: queue, onChange: vi.fn(), remote, ...extra };
  const view = render(<ConnectAiEntry {...props} />);
  return { ...view, props, again: (next: RemoteFacts) => view.rerender(<ConnectAiEntry {...props} remote={next} />) };
}
const press = () => fireEvent.click(screen.getByRole("button", { name: "Copy prompt" }));

let clipboard: ReturnType<typeof vi.fn>;
let spies: ReturnType<typeof vi.spyOn>[];
beforeEach(() => {
  clipboard = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: clipboard } });
  spies = (["log", "info", "warn", "error", "debug"] as const).map((name) => vi.spyOn(console, name).mockImplementation(() => undefined));
  localStorage.clear(); sessionStorage.clear();
});
afterEach(() => { cleanup(); vi.restoreAllMocks(); Reflect.deleteProperty(navigator, "clipboard"); });

/** Everything a person, a log or a tab could see of the access code. */
function expectNowhere(code: string) {
  expect(document.documentElement.outerHTML).not.toContain(code);
  expect(document.body.textContent).not.toContain(code);
  expect(document.title).not.toContain(code);
  expect(window.location.href).not.toContain(code);
  expect(JSON.stringify({ ...localStorage, ...sessionStorage })).not.toContain(code);
  for (const spy of spies) expect(JSON.stringify(spy.mock.calls)).not.toContain(code);
  for (const field of document.querySelectorAll("input, textarea")) expect((field as HTMLInputElement).value).not.toContain(code);
}

describe("the Connect an AI line", () => {
  it("is one line: the label, one button and, while Remote Access is off, the note. The old controls are folded away", () => {
    entry(fakes(), OFF);
    const line = screen.getByTestId("connect-ai-line");
    expect(within(line).getByText("Connect an AI")).toBeInTheDocument();
    expect(within(line).getAllByRole("button").map((b) => b.textContent)).toEqual(["Copy prompt", "More ways to connect"]);
    expect(screen.getByTestId("remote-off-note")).toHaveTextContent(REMOTE_OFF_NOTE);
    expect(screen.getByRole("button", { name: "Copy prompt" })).toHaveAccessibleDescription(REMOTE_OFF_NOTE);
    // Nothing else is visible: no form, no recipes, no code box.
    for (const gone of ["Create access", "Name", "Claude Desktop", "Access code", "Download the connector file"]) expect(screen.queryByText(gone)).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Create access" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "More ways to connect" })).toHaveAttribute("aria-expanded", "false");
  });

  it("shows the note only while Remote Access is off, and follows it live in both directions", () => {
    const view = entry(fakes(), OFF);
    expect(screen.getByTestId("remote-off-note")).toBeInTheDocument();
    view.again(ON);
    expect(screen.queryByTestId("remote-off-note")).not.toBeInTheDocument();
    expect(screen.queryByText(REMOTE_OFF_NOTE)).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Copy prompt" })).not.toHaveAttribute("aria-describedby");
    view.again(OFF);
    expect(screen.getByTestId("remote-off-note")).toBeInTheDocument();
    // Until the page has had its first answer about Remote Access it says nothing about it.
    view.again({ on: false, url: null, known: false });
    expect(screen.queryByTestId("remote-off-note")).not.toBeInTheDocument();
  });

  it("makes exactly one fresh 'propose' access that lasts 90 days, copies the prompt with the local address, and shows the code nowhere", async () => {
    const f = fakes();
    const view = entry(f, OFF);
    press();
    expect(await screen.findByText("Copied. Paste it into your AI.")).toBeInTheDocument();
    expect(f.api.create).toHaveBeenCalledTimes(1);
    const [name, scope, remoteOk, expiresAt] = f.api.create.mock.calls[0]!;
    expect(name).toMatch(/^AI prompt \w{3} \d{1,2} \w{3} \d{1,2}:\d{2} (AM|PM)$/);
    expect(scope).toBe("propose");
    expect(remoteOk).toBe(false);
    expect(Math.abs(expiresAt! - (Date.now() / 1000 + 90 * 86400))).toBeLessThan(60);
    expect(f.webApi.oauth).not.toHaveBeenCalled();
    expect(f.webApi.setOauthSwitch).not.toHaveBeenCalled();
    expect(clipboard).toHaveBeenCalledTimes(1);
    const text = clipboard.mock.calls[0]![0] as string;
    expect(text).toContain(LOCAL_MCP_ADDRESS);
    expect(text).toContain("Authorization: Bearer " + SECRET);
    expect(text).not.toContain(REMOTE_URL);
    expectNowhere(SECRET);
    expect(view.props.onChange).toHaveBeenCalled();
    // Pressing again makes another one, never the old code.
    press();
    await waitFor(() => expect(f.api.create).toHaveBeenCalledTimes(2));
  });

  it("never opens the internet door while Remote Access is off, and the access is not marked for the internet", async () => {
    const f = fakes({ enabled: true });
    entry(f, OFF);
    press();
    await screen.findByText("Copied. Paste it into your AI.");
    expect(f.api.create.mock.calls[0]![2]).toBe(false);
    expect(f.webApi.setOauthSwitch).not.toHaveBeenCalled();
  });

  it("uses the Remote Access address and marks the access for the internet when Remote Access is on and the web switch is already on, with no question", async () => {
    const f = fakes({ enabled: true });
    entry(f, ON);
    press();
    expect(await screen.findByText("Copied. Paste it into your AI.")).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: /over the internet/ })).not.toBeInTheDocument();
    expect(f.api.create.mock.calls[0]![2]).toBe(true);
    expect(f.webApi.setOauthSwitch).not.toHaveBeenCalled();
    const text = clipboard.mock.calls[0]![0] as string;
    expect(text).toContain(REMOTE_ADDRESS);
    expect(text).not.toContain(LOCAL_MCP_ADDRESS);
    expectNowhere(SECRET);
  });

  it("asks first when Remote Access is on and the web switch is off: nothing is made and nothing is switched on until the person answers", async () => {
    const f = fakes({ enabled: false });
    entry(f, ON);
    press();
    const question = await screen.findByRole("group", { name: "Let AI apps reach StagePilot over the internet" });
    expect(question).toHaveTextContent("This lets AI apps reach StagePilot over the internet. They can look and prepare setups; only you can approve. You can turn it off any time in Connect an AI.");
    expect(f.api.create).not.toHaveBeenCalled();
    expect(f.webApi.setOauthSwitch).not.toHaveBeenCalled();
    expect(clipboard).not.toHaveBeenCalled();
    // The button waits for the answer, and says why.
    expect(screen.getByRole("button", { name: "Copy prompt" })).toBeDisabled();
    fireEvent.click(within(question).getByRole("button", { name: "Allow and copy prompt" }));
    expect(await screen.findByText("Copied. Paste it into your AI.")).toBeInTheDocument();
    expect(f.calls).toEqual(["switch:true", "create"]);
    expect(f.api.create.mock.calls[0]![2]).toBe(true);
    expect((clipboard.mock.calls[0]![0] as string)).toContain(REMOTE_ADDRESS);
    expect(screen.queryByRole("group", { name: /over the internet/ })).not.toBeInTheDocument();
    expectNowhere(SECRET);
  });

  it("copies the local prompt and says so when the person keeps the internet closed, and never touches the switch", async () => {
    const f = fakes({ enabled: false });
    entry(f, ON);
    press();
    fireEvent.click(await screen.findByRole("button", { name: "Copy the local prompt instead" }));
    expect(await screen.findByText(/Copied with the local address, so it works only on this network\. Internet access stays off\./)).toBeInTheDocument();
    expect(f.webApi.setOauthSwitch).not.toHaveBeenCalled();
    expect(f.api.create).toHaveBeenCalledTimes(1);
    expect(f.api.create.mock.calls[0]![2]).toBe(false);
    const text = clipboard.mock.calls[0]![0] as string;
    expect(text).toContain(LOCAL_MCP_ADDRESS);
    expect(text).not.toContain(REMOTE_URL);
    expectNowhere(SECRET);
  });

  it("does not turn the switch on, and does not copy, when the switch is refused", async () => {
    const f = fakes({ enabled: false });
    f.webApi.setOauthSwitch.mockRejectedValue(new ApiError("Turn Remote Access on first.", 409));
    entry(f, ON);
    press();
    fireEvent.click(await screen.findByRole("button", { name: "Allow and copy prompt" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Turn Remote Access on first.");
    expect(f.api.create).not.toHaveBeenCalled();
    expect(clipboard).not.toHaveBeenCalled();
  });

  it("uses the local address, and says so, while Remote Access is on but has no address yet", async () => {
    const f = fakes({ enabled: true });
    entry(f, { on: true, url: null });
    press();
    expect(await screen.findByText(/Copied with the local address: Remote Access has no address yet\./)).toBeInTheDocument();
    expect(f.api.create.mock.calls[0]![2]).toBe(false);
    expect(clipboard.mock.calls[0]![0]).toContain(LOCAL_MCP_ADDRESS);
  });

  it("creates one access for a double press", async () => {
    const f = fakes();
    entry(f, OFF);
    const button = screen.getByRole("button", { name: "Copy prompt" });
    fireEvent.click(button); fireEvent.click(button); fireEvent.click(button);
    await screen.findByText("Copied. Paste it into your AI.");
    expect(f.api.create).toHaveBeenCalledTimes(1);
    expect(clipboard).toHaveBeenCalledTimes(1);
  });

  it("shows the server's own words when it refuses, copies nothing, and the button works again", async () => {
    const f = fakes();
    f.api.create.mockRejectedValueOnce(new ApiError("Too many active agent tokens.", 409));
    entry(f, OFF);
    press();
    expect(await screen.findByRole("alert")).toHaveTextContent("Too many active agent tokens.");
    expect(clipboard).not.toHaveBeenCalled();
    expect(screen.queryByText("Copied. Paste it into your AI.")).not.toBeInTheDocument();
    press();
    expect(await screen.findByText("Copied. Paste it into your AI.")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("says a plain sentence when StagePilot is busy, and when the web switch cannot be read it makes nothing", async () => {
    const f = fakes();
    f.api.create.mockRejectedValueOnce(new ApiError("Agent store unavailable.", 503));
    entry(f, OFF);
    press();
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't make the prompt. Try again.");
    cleanup();
    const g = fakes();
    g.webApi.oauth.mockRejectedValue(new ApiError("nope", 500));
    entry(g, ON);
    press();
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't make the prompt. Try again.");
    expect(g.api.create).not.toHaveBeenCalled();
  });

  it("shows the prompt once in a read-only box when the clipboard is refused, and clears it when hidden or closed", async () => {
    clipboard.mockRejectedValue(new DOMException("denied", "NotAllowedError"));
    const f = fakes();
    const view = entry(f, OFF);
    press();
    const box = await screen.findByLabelText("Prompt for your AI");
    expect(box).toHaveAttribute("readonly");
    expect((box as HTMLTextAreaElement).value).toContain("Authorization: Bearer " + SECRET);
    expect(screen.queryByText("Copied. Paste it into your AI.")).not.toBeInTheDocument();
    // The code is on the page only here, in the box, until it is hidden or closed (the same one-time handling as the access code box).
    expect(document.querySelectorAll("textarea")).toHaveLength(1);
    expect(JSON.stringify({ ...localStorage, ...sessionStorage })).not.toContain(SECRET);
    for (const spy of spies) expect(JSON.stringify(spy.mock.calls)).not.toContain(SECRET);
    // Copy by hand works from the box.
    clipboard.mockResolvedValue(undefined);
    fireEvent.click(screen.getByRole("button", { name: "Try copying again" }));
    expect(await screen.findByText("Copied. Paste it into your AI.")).toBeInTheDocument();
    expect(screen.queryByLabelText("Prompt for your AI")).not.toBeInTheDocument();
    // Hide prompt clears it.
    clipboard.mockRejectedValue(new Error("denied"));
    press();
    await screen.findByLabelText("Prompt for your AI");
    fireEvent.click(screen.getByRole("button", { name: "Hide prompt" }));
    expect(screen.queryByLabelText("Prompt for your AI")).not.toBeInTheDocument();
    expect(document.documentElement.outerHTML).not.toContain(SECRET);
    // Closing the page does too.
    press();
    await screen.findByLabelText("Prompt for your AI");
    view.unmount();
    expect(document.documentElement.outerHTML).not.toContain(SECRET);
    expect(JSON.stringify({ ...localStorage, ...sessionStorage })).not.toContain(SECRET);
  });

  it("falls back the same way when there is no clipboard at all", async () => {
    Reflect.deleteProperty(navigator, "clipboard");
    entry(fakes(), OFF);
    press();
    expect(await screen.findByLabelText("Prompt for your AI")).toBeInTheDocument();
  });

  it("keeps today's controls under More ways to connect, closed until pressed, and its one-time code box is gone when it is closed", async () => {
    const f = fakes({ enabled: true });
    entry(f, ON);
    fireEvent.click(screen.getByRole("button", { name: "More ways to connect" }));
    fireEvent.change(await screen.findByLabelText("Name"), { target: { value: "Laptop" } });
    fireEvent.click(screen.getByRole("button", { name: "Create access" }));
    expect(await screen.findByLabelText("Access code")).toHaveTextContent(SECRET);
    for (const kept of ["Claude Desktop", "Claude Code", "Codex", "Other apps", "Download the connector file", "Claude and ChatGPT on the web"]) expect(screen.getAllByText(kept).length).toBeGreaterThan(0);
    fireEvent.click(screen.getByRole("button", { name: "More ways to connect" }));
    expect(screen.queryByLabelText("Access code")).not.toBeInTheDocument();
    expect(document.documentElement.outerHTML).not.toContain(SECRET);
  });

  it("lists the access it made under Connected AIs", async () => {
    const f = fakes();
    const made = token({ id: 9, name: "AI prompt Mon 14 Dec 10:30 AM" });
    f.api.tokens.mockResolvedValueOnce([]).mockResolvedValue([made]);
    entry(f, OFF);
    fireEvent.click(screen.getByRole("button", { name: "AI access and activity" }));
    await screen.findByText("No access has been created.");
    press();
    await screen.findByText("Copied. Paste it into your AI.");
    const list = await screen.findByTestId("connected-ais");
    await waitFor(() => expect(within(list).getByText("AI prompt Mon 14 Dec 10:30 AM")).toBeInTheDocument());
    expect(within(list).getByRole("button", { name: "Remove access for AI prompt Mon 14 Dec 10:30 AM" })).toBeInTheDocument();
  });

  it("revokes the access it just made if the prompt cannot be built, and copies nothing", async () => {
    const f = fakes();
    f.api.create.mockResolvedValue({ ...token({ id: 12 }), secret: "not an access code <img onerror=x>" });
    entry(f, OFF);
    press();
    expect(await screen.findByRole("alert")).toBeInTheDocument();
    expect(clipboard).not.toHaveBeenCalled();
    await waitFor(() => expect(f.api.revoke).toHaveBeenCalledWith(12));
    expect(document.body.textContent).not.toContain("onerror");
  });

  it("does not make an access, or answer, after the page was closed in the middle", async () => {
    const f = fakes({ enabled: true });
    let release: () => void = () => undefined;
    f.api.create.mockImplementation(() => new Promise((resolve) => { release = () => resolve({ ...token(), secret: SECRET }); }));
    const view = entry(f, ON);
    press();
    await waitFor(() => expect(f.api.create).toHaveBeenCalled());
    view.unmount();
    await act(async () => { release(); await Promise.resolve(); });
    expect(clipboard).not.toHaveBeenCalled();
    expectNowhere(SECRET);
  });
});
