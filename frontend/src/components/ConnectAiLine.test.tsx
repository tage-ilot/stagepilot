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
    create: vi.fn<(...args: [string, string, boolean?, number?]) => Promise<AgentToken & { secret: string }>>(async () => { calls.push("create"); return { ...token(), secret: SECRET }; }),
    revoke: vi.fn().mockResolvedValue(undefined),
  };
  let enabled = web.enabled ?? false;
  const webApi = {
    oauth: vi.fn(async () => oauth({ ...web, enabled })),
    setOauthSwitch: vi.fn(async (next: boolean) => { calls.push("switch:" + next); enabled = next; return { enabled: next }; }),
  };
  return { api, webApi, calls };
}
const actionsApi = { mcpActions: vi.fn(async () => ({ enabled: false })), setMcpActions: vi.fn(async (enabled: boolean) => ({ enabled })) };
const preferencesApi = { revoke: vi.fn().mockResolvedValue(undefined), revokeAll: vi.fn().mockResolvedValue({ revoked: 0, id: 9, secret: SECRET }), habits: vi.fn().mockResolvedValue({ learning: true, setups: 0, habits: [] }), setLearning: vi.fn(), routines: vi.fn().mockResolvedValue({ global: true, groups: [], routines: [] }), setRoutinesGlobal: vi.fn() };

type Fakes = ReturnType<typeof fakes>;
function entry(f: Fakes, remote: RemoteFacts, extra: Partial<React.ComponentProps<typeof ConnectAiEntry>> = {}) {
  const props = { api: f.api, webApi: f.webApi, preferencesApi, actionsApi, remote, ...extra };
  const view = render(<ConnectAiEntry {...props} />);
  return { ...view, props, again: (next: RemoteFacts) => view.rerender(<ConnectAiEntry {...props} remote={next} />) };
}
const press = () => fireEvent.click(screen.getByRole("button", { name: "Copy prompt" }));
const pressCode = () => fireEvent.click(screen.getByRole("button", { name: "Copy access code" }));
const CODE_COPIED = "Access code copied. Paste it into your AI app's MCP settings, not into a chat.";
const copied = () => clipboard.mock.calls.at(-1)![0] as string;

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

describe("the Model context protocol access line", () => {
  it("is one line: the label, two buttons and, while Remote Access is off, the note. Nothing else is shown and MCP Preferences is folded", () => {
    entry(fakes(), OFF);
    const line = screen.getByTestId("connect-ai-line");
    expect(within(line).getByText("Model context protocol access")).toBeInTheDocument();
    expect(within(line).getAllByRole("button").map((b) => b.textContent)).toEqual(["Copy prompt", "Copy access code"]);
    expect(screen.getByTestId("code-hint")).toHaveTextContent("Copy access code is only for an app that can't sign in, or without Remote Access.");
    expect(screen.getByTestId("remote-off-note")).toHaveTextContent(REMOTE_OFF_NOTE);
    expect(REMOTE_OFF_NOTE).toBe("Internet Connection Access needs to be turned on above to use this over the internet.");
    expect(screen.getByText(REMOTE_OFF_NOTE).tagName).toBe("STRONG");
    expect(screen.getByRole("button", { name: "Copy prompt" })).toHaveAccessibleDescription(REMOTE_OFF_NOTE);
    // No form, no recipes, no code box, no fold of more ways.
    for (const gone of ["Create access", "Name", "Claude Desktop", "Download the connector file", "More ways to connect", "Connect an AI"]) expect(screen.queryByText(gone)).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /More ways/ })).not.toBeInTheDocument();
    // The one fold: MCP Preferences, closed, with nothing of it mounted.
    expect(screen.getByRole("button", { name: "MCP Preferences" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByTestId("mcp-preferences")).not.toBeInTheDocument();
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

  it("copies a prompt with no secret in it and makes no access: with Remote Access off it asks for the code in the app's settings", async () => {
    const f = fakes({ enabled: true });
    entry(f, OFF);
    press();
    expect(await screen.findByText(/Copied with the local address\. Your AI also needs an access code/)).toBeInTheDocument();
    expect(f.api.create).not.toHaveBeenCalled();
    expect(f.webApi.oauth).not.toHaveBeenCalled();
    expect(f.webApi.setOauthSwitch).not.toHaveBeenCalled();
    expect(copied()).toContain(LOCAL_MCP_ADDRESS);
    expect(copied()).toContain("put into your MCP settings myself");
    expect(copied()).not.toContain(REMOTE_URL);
    expect(copied()).not.toMatch(/spa_|Bearer|OAuth/);
  });

  it("copies the sign-in prompt over the Remote Access address when the web switch is already on, with no question and no access", async () => {
    const f = fakes({ enabled: true });
    entry(f, ON);
    press();
    expect(await screen.findByText("Copied. Paste it into your AI.")).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: /over the internet/ })).not.toBeInTheDocument();
    expect(f.api.create).not.toHaveBeenCalled();
    expect(f.webApi.setOauthSwitch).not.toHaveBeenCalled();
    expect(copied()).toContain(REMOTE_ADDRESS);
    expect(copied()).toContain("OAuth sign-in");
    expect(copied()).not.toContain(LOCAL_MCP_ADDRESS);
    expect(copied()).not.toMatch(/spa_|Bearer/);
  });

  it("asks first when Remote Access is on and the web switch is off: nothing is copied or switched on until the person answers", async () => {
    const f = fakes({ enabled: false });
    entry(f, ON);
    press();
    const question = await screen.findByRole("group", { name: "Let AI apps reach StagePilot over the internet" });
    expect(question).toHaveTextContent("This lets AI apps reach StagePilot over the internet. They can look at it and, while Allow MCP actions is on, change your setup. Turning Remote Access off closes it again.");
    expect(f.webApi.setOauthSwitch).not.toHaveBeenCalled();
    expect(clipboard).not.toHaveBeenCalled();
    // Both buttons wait for the answer.
    expect(screen.getByRole("button", { name: "Copy prompt" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Copy access code" })).toBeDisabled();
    fireEvent.click(within(question).getByRole("button", { name: "Allow and copy prompt" }));
    expect(await screen.findByText("Copied. Paste it into your AI.")).toBeInTheDocument();
    expect(f.calls).toEqual(["switch:true"]);
    expect(copied()).toContain(REMOTE_ADDRESS);
    expect(screen.queryByRole("group", { name: /over the internet/ })).not.toBeInTheDocument();
  });

  it("copies the local prompt and says so when the person keeps the internet closed, and never touches the switch", async () => {
    const f = fakes({ enabled: false });
    entry(f, ON);
    press();
    fireEvent.click(await screen.findByRole("button", { name: "Copy the local prompt instead" }));
    expect(await screen.findByText(/Copied with the local address, so it works only on this network and needs an access code/)).toBeInTheDocument();
    expect(f.webApi.setOauthSwitch).not.toHaveBeenCalled();
    expect(f.api.create).not.toHaveBeenCalled();
    expect(copied()).toContain(LOCAL_MCP_ADDRESS);
    expect(copied()).not.toContain(REMOTE_URL);
  });

  it("does not turn the switch on, and does not copy, when the switch is refused", async () => {
    const f = fakes({ enabled: false });
    f.webApi.setOauthSwitch.mockRejectedValue(new ApiError("Turn Remote Access on first.", 409));
    entry(f, ON);
    press();
    fireEvent.click(await screen.findByRole("button", { name: "Allow and copy prompt" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Turn Remote Access on first.");
    expect(clipboard).not.toHaveBeenCalled();
  });

  it("uses the local address, and says so, while Remote Access is on but has no address yet", async () => {
    const f = fakes({ enabled: true });
    entry(f, { on: true, url: null });
    press();
    expect(await screen.findByText(/Copied with the local address: Remote Access has no address yet\./)).toBeInTheDocument();
    expect(copied()).toContain(LOCAL_MCP_ADDRESS);
  });

  it("says a plain sentence when the web switch cannot be read, and copies nothing", async () => {
    const f = fakes();
    f.webApi.oauth.mockRejectedValue(new ApiError("nope", 500));
    entry(f, ON);
    press();
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't make the prompt. Try again.");
    expect(clipboard).not.toHaveBeenCalled();
  });

  it("Copy access code makes exactly one 'propose' access for 90 days, copies only the code and shows it nowhere", async () => {
    const f = fakes();
    entry(f, OFF);
    const button = screen.getByRole("button", { name: "Copy access code" });
    fireEvent.click(button); fireEvent.click(button);
    expect(await screen.findByText(CODE_COPIED)).toBeInTheDocument();
    expect(f.api.create).toHaveBeenCalledTimes(1);
    const [name, scope, remoteOk, expiresAt] = f.api.create.mock.calls[0]!;
    expect(name).toMatch(/^AI prompt \w{3} \d{1,2} \w{3} \d{1,2}:\d{2} (AM|PM)$/);
    expect(scope).toBe("propose");
    expect(remoteOk).toBe(false);
    expect(Math.abs(expiresAt! - (Date.now() / 1000 + 90 * 86400))).toBeLessThan(60);
    expect(f.webApi.oauth).not.toHaveBeenCalled();
    expect(clipboard).toHaveBeenCalledExactlyOnceWith(SECRET);
    expectNowhere(SECRET);
  });

  it("Copy access code never opens the internet door: the code works over the internet only if that door is already open", async () => {
    for (const enabled of [true, false]) {
      const f = fakes({ enabled });
      entry(f, ON);
      pressCode();
      await screen.findByText(CODE_COPIED);
      expect(f.api.create.mock.calls[0]![2]).toBe(enabled);
      expect(f.webApi.setOauthSwitch).not.toHaveBeenCalled();
      cleanup();
    }
  });

  it("shows the server's own words when a code is refused, copies nothing, and the button works again", async () => {
    const f = fakes();
    f.api.create.mockRejectedValueOnce(new ApiError("Too many active agent tokens.", 409));
    entry(f, OFF);
    pressCode();
    expect(await screen.findByRole("alert")).toHaveTextContent("Too many active agent tokens.");
    expect(clipboard).not.toHaveBeenCalled();
    pressCode();
    expect(await screen.findByText(CODE_COPIED)).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("shows the code once in a read-only box when the clipboard is refused, and clears it when hidden or closed", async () => {
    clipboard.mockRejectedValue(new DOMException("denied", "NotAllowedError"));
    const view = entry(fakes(), OFF);
    pressCode();
    const box = await screen.findByLabelText("Access code");
    expect(box).toHaveAttribute("readonly");
    expect((box as HTMLTextAreaElement).value).toBe(SECRET);
    expect(screen.queryByText(CODE_COPIED)).not.toBeInTheDocument();
    expect(JSON.stringify({ ...localStorage, ...sessionStorage })).not.toContain(SECRET);
    for (const spy of spies) expect(JSON.stringify(spy.mock.calls)).not.toContain(SECRET);
    clipboard.mockResolvedValue(undefined);
    fireEvent.click(screen.getByRole("button", { name: "Try copying again" }));
    expect(await screen.findByText(CODE_COPIED)).toBeInTheDocument();
    expect(screen.queryByLabelText("Access code")).not.toBeInTheDocument();
    clipboard.mockRejectedValue(new Error("denied"));
    pressCode();
    await screen.findByLabelText("Access code");
    fireEvent.click(screen.getByRole("button", { name: "Hide code" }));
    expect(document.documentElement.outerHTML).not.toContain(SECRET);
    pressCode();
    await screen.findByLabelText("Access code");
    view.unmount();
    expect(document.documentElement.outerHTML).not.toContain(SECRET);
  });

  // The macOS app and Safari refuse a copy that starts after a wait, so it has to start in the click and get its words later.
  it("starts the copy in the click itself, before the server has answered", async () => {
    const written: string[] = [];
    class Item { constructor(readonly parts: Record<string, Promise<Blob>>) {} }
    const write = vi.fn(async ([item]: Item[]) => { written.push(await (await item!.parts["text/plain"]!).text()); });
    vi.stubGlobal("ClipboardItem", Item);
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { write, writeText: clipboard } });
    const f = fakes({ enabled: true });
    entry(f, ON);
    press();
    expect(write).toHaveBeenCalledTimes(1);
    expect(written).toEqual([]);
    expect(await screen.findByText("Copied. Paste it into your AI.")).toBeInTheDocument();
    expect(written[0]).toContain(REMOTE_ADDRESS);
    pressCode();
    expect(write).toHaveBeenCalledTimes(2);
    expect(await screen.findByText(CODE_COPIED)).toBeInTheDocument();
    expect(written[1]).toBe(SECRET);
    expect(clipboard).not.toHaveBeenCalled();
    expectNowhere(SECRET);
    vi.unstubAllGlobals();
  });

  it("shows the prompt in the box when there is no clipboard at all", async () => {
    Reflect.deleteProperty(navigator, "clipboard");
    entry(fakes(), OFF);
    press();
    expect(await screen.findByLabelText("Prompt for your AI")).toBeInTheDocument();
  });

  it("does not make an access, or answer, after the page was closed in the middle", async () => {
    const f = fakes({ enabled: true });
    let release: () => void = () => undefined;
    f.api.create.mockImplementation(() => new Promise((resolve) => { release = () => resolve({ ...token(), secret: SECRET }); }));
    const view = entry(f, ON);
    pressCode();
    await waitFor(() => expect(f.api.create).toHaveBeenCalled());
    view.unmount();
    await act(async () => { release(); await Promise.resolve(); });
    expect(clipboard).not.toHaveBeenCalled();
    expectNowhere(SECRET);
  });
});
