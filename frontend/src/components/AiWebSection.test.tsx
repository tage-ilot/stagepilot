import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ApiError } from "../api";
import type { AgentToken, OauthSummary } from "../agentAccess";
import { mcpAddress, returnAddressProblem } from "../webAiAddress";
import { AiWebSection } from "./AiWebSection";
import { ConnectAiEntry } from "./ConnectAiEntry";

const now = Math.floor(Date.now() / 1000);
const summary = (over: Partial<OauthSummary> = {}): OauthSummary => ({ enabled: false, remote_enabled: true, redirect_allow: [], clients: 0, pending_requests: 0, connections: 0, ...over });
const webApi = (state: Partial<OauthSummary> = {}) => ({
  oauth: vi.fn().mockResolvedValue(summary(state)),
  setOauthSwitch: vi.fn().mockResolvedValue({ enabled: true }),
  setRedirectAllow: vi.fn().mockImplementation(async (uris: string[]) => ({ redirect_allow: uris })),
});
const REMOTE = { on: true, url: "https://stage.example.test" };
afterEach(() => { vi.restoreAllMocks(); });

describe("the address to paste", () => {
  it("is built only from the https Remote Access address: its origin plus /mcp", () => {
    expect(mcpAddress("https://stage.example.test")).toBe("https://stage.example.test/mcp");
    expect(mcpAddress("https://stage.example.test/some/path?x=1#y")).toBe("https://stage.example.test/mcp");
    expect(mcpAddress("https://stage.example.test:8443/")).toBe("https://stage.example.test:8443/mcp");
    for (const bad of [null, undefined, "", "http://stage.example.test", "javascript:alert(1)", "https://user:pw@stage.example.test", "https://localhost", "not a url"]) {
      expect(mcpAddress(bad), String(bad)).toBeNull();
    }
  });

  it("is shown only while the switch is on, copies, and never comes from the address bar", async () => {
    window.history.replaceState(null, "", "/?connect=ffffffffffffffffffffffffffffffff");
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.assign(navigator, { clipboard: { writeText } });
    const { unmount } = render(<AiWebSection api={webApi()} remote={REMOTE} />);
    expect(await screen.findByRole("switch", { name: "Let Claude and ChatGPT in a browser connect" })).not.toBeChecked();
    expect(screen.queryByLabelText("Address for Claude and ChatGPT")).not.toBeInTheDocument();
    unmount();
    render(<AiWebSection api={webApi({ enabled: true })} remote={{ ...REMOTE, url: "https://stage.example.test", temporary: true }} />);
    const address = await screen.findByLabelText("Address for Claude and ChatGPT");
    expect(address).toHaveTextContent("https://stage.example.test/mcp");
    expect(address.textContent).not.toContain(window.location.host);
    fireEvent.click(screen.getByRole("button", { name: "Copy address" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("https://stage.example.test/mcp"));
    expect(screen.getByText("This address changes whenever Remote Access restarts.")).toBeInTheDocument();
    expect(screen.getByText("Menu names may change. After you sign in, StagePilot asks you to allow the app.")).toBeInTheDocument();
    for (const step of [/Customize > Connectors/, /Add custom connector/, /ChatGPT Plugins/, /Add custom MCP server/]) expect(screen.getAllByText(step).length).toBeGreaterThan(0);
    window.history.replaceState(null, "", "/");
  });

  it("says the address is not known yet when Remote Access has none", async () => {
    render(<AiWebSection api={webApi({ enabled: true })} remote={{ on: true, url: null }} />);
    expect(await screen.findByText(/does not know your Remote Access address yet/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Copy address" })).not.toBeInTheDocument();
  });
});

describe("the switch", () => {
  it("asks first, says what opens, what stays closed and that approving needs you, and only then turns on", async () => {
    const api = webApi();
    render(<AiWebSection api={api} remote={REMOTE} />);
    fireEvent.click(await screen.findByRole("switch"));
    const confirm = await screen.findByRole("group", { name: "Confirm letting web apps connect" });
    expect(confirm).toHaveTextContent("opens a few addresses on your Remote Access link");
    expect(confirm).toHaveTextContent("Nothing else on StagePilot opens");
    expect(confirm).toHaveTextContent("Only you can approve them");
    expect(confirm).toHaveTextContent("cut any of them off at any time");
    expect(api.setOauthSwitch).not.toHaveBeenCalled();
    fireEvent.click(within(confirm).getByRole("button", { name: "Keep it off" }));
    expect(api.setOauthSwitch).not.toHaveBeenCalled();
    expect(screen.queryByRole("group", { name: "Confirm letting web apps connect" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("switch"));
    fireEvent.click(within(await screen.findByRole("group", { name: "Confirm letting web apps connect" })).getByRole("button", { name: "Let apps connect" }));
    await waitFor(() => expect(api.setOauthSwitch).toHaveBeenCalledWith(true));
  });

  it("turns off at once, without a question", async () => {
    const api = webApi({ enabled: true });
    render(<AiWebSection api={api} remote={REMOTE} />);
    const toggle = await screen.findByRole("switch");
    await waitFor(() => expect(toggle).toBeChecked());
    fireEvent.click(toggle);
    await waitFor(() => expect(api.setOauthSwitch).toHaveBeenCalledWith(false));
    expect(screen.queryByRole("group", { name: /Confirm/ })).not.toBeInTheDocument();
  });

  it("shows the server's own words for a refusal (409) and does not look on", async () => {
    const api = webApi();
    api.setOauthSwitch.mockRejectedValue(new ApiError("Turn Remote Access on first.", 409));
    render(<AiWebSection api={api} remote={REMOTE} />);
    fireEvent.click(await screen.findByRole("switch"));
    fireEvent.click(within(await screen.findByRole("group", { name: "Confirm letting web apps connect" })).getByRole("button", { name: "Let apps connect" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Turn Remote Access on first.");
  });

  it("cannot be turned on while Remote Access is off, says why and how to get there", async () => {
    render(<AiWebSection api={webApi({ remote_enabled: false })} remote={{ on: false, url: null }} />);
    const toggle = await screen.findByRole("switch");
    await waitFor(() => expect(toggle).toBeDisabled());
    expect(screen.getAllByText(/Turn on Remote Access first/).length).toBeGreaterThan(0);
    expect(screen.getByTestId("web-ai-remote-off")).toHaveTextContent("choose Internet under Connection Access above");
  });

  it("says connections are kept when Remote Access goes off while the switch was on", async () => {
    render(<AiWebSection api={webApi({ enabled: true, remote_enabled: false, connections: 2 })} remote={{ on: false, url: null }} />);
    expect(await screen.findByTestId("web-ai-remote-off")).toHaveTextContent("Their connections are kept");
    expect(screen.queryByLabelText("Address for Claude and ChatGPT")).not.toBeInTheDocument();
    expect(screen.getByTestId("web-ai-count")).toHaveTextContent("2 apps are connected from the web.");
  });
});

describe("the other apps' return addresses", () => {
  const open = async (state: Partial<OauthSummary> = {}) => {
    const api = webApi(state);
    render(<AiWebSection api={api} remote={REMOTE} />);
    await screen.findByRole("switch");
    fireEvent.click(screen.getByRole("button", { name: /Other apps' return addresses/ }));
    return api;
  };

  it("is folded by default and warns that adding one lets that site's app ask to connect", async () => {
    render(<AiWebSection api={webApi()} remote={REMOTE} />);
    await screen.findByRole("switch");
    expect(screen.getByRole("button", { name: /Other apps' return addresses/ })).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(screen.getByRole("button", { name: /Other apps' return addresses/ }));
    expect(screen.getByText(/lets that site's app ask to connect to your StagePilot/)).toBeInTheDocument();
  });

  it("adds one exact https address, and removes it again", async () => {
    const api = await open();
    fireEvent.change(screen.getByLabelText("Add an exact address"), { target: { value: " https://apps.example.test/oauth/callback " } });
    fireEvent.click(screen.getByRole("button", { name: "Add address" }));
    await waitFor(() => expect(api.setRedirectAllow).toHaveBeenCalledWith(["https://apps.example.test/oauth/callback"]));
    api.oauth.mockResolvedValue(summary({ redirect_allow: ["https://apps.example.test/oauth/callback"] }));
    fireEvent.click(await screen.findByRole("button", { name: "Remove https://apps.example.test/oauth/callback" }));
    await waitFor(() => expect(api.setRedirectAllow).toHaveBeenLastCalledWith([]));
  });

  it.each([
    ["http://apps.example.test/cb", "starts with https://"],
    ["https://*.example.test/cb", "no *"],
    ["https://user@apps.example.test/cb", "no *"],
    ["https://apps.example.test/cb?x=1", "no *"],
    ["https://apps.example.test/cb#frag", "no *"],
    ["https://localhost/cb", "no *"],
    ["https://apps.example.test/a/../b", "no *"],
    ["", "Type the address first"],
  ])("refuses %s without asking the server", async (text, words) => {
    const api = await open();
    fireEvent.change(screen.getByLabelText("Add an exact address"), { target: { value: text } });
    fireEvent.click(screen.getByRole("button", { name: "Add address" }));
    expect(await screen.findByText(new RegExp(words.replace(/[?*]/g, "\\$&")))).toBeInTheDocument();
    expect(api.setRedirectAllow).not.toHaveBeenCalled();
  });

  it("holds at five, and refuses a repeat", async () => {
    const five = ["a", "b", "c", "d", "e"].map((x) => `https://${x}.example.test/cb`);
    expect(returnAddressProblem("https://f.example.test/cb", five)).toMatch(/up to 5/);
    expect(returnAddressProblem("https://a.example.test/cb", five.slice(0, 2))).toMatch(/already in the list/);
    expect(returnAddressProblem("https://f.example.test/cb", five.slice(0, 4))).toBeNull();
    const api = await open({ redirect_allow: five });
    expect(screen.getByRole("button", { name: "Add address" })).toBeDisabled();
    expect(api.setRedirectAllow).not.toHaveBeenCalled();
  });

  it("shows the server's words when it refuses (422)", async () => {
    const api = await open();
    api.setRedirectAllow.mockRejectedValue(new ApiError("Add up to five exact https:// addresses.", 422));
    fireEvent.change(screen.getByLabelText("Add an exact address"), { target: { value: "https://apps.example.test/cb" } });
    fireEvent.click(screen.getByRole("button", { name: "Add address" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Add up to five exact https:// addresses.");
  });
});

describe("Connect an AI with web apps", () => {
  const token = (over: Partial<AgentToken>): AgentToken => ({ id: 1, name: "Claude on my laptop", scopes: ["read", "propose"], created_at: now, last_used_at: null, revoked_at: null, expires_at: null, ...over });
  const fakeToken = "spa_" + "D".repeat(43);
  const base = (tokens: AgentToken[]) => ({
    tokens: vi.fn().mockResolvedValue(tokens), audit: vi.fn().mockResolvedValue([]), create: vi.fn().mockResolvedValue({ ...token({ id: 9 }), secret: "test-access-code-never-persisted" }),
    revoke: vi.fn().mockResolvedValue(undefined), pause: vi.fn(), bridge: vi.fn(),
  });
  const habits = { habits: vi.fn().mockResolvedValue({ learning: true, setups: 0, habits: [] }), forgetHabit: vi.fn(), forgetAllHabits: vi.fn(), setLearning: vi.fn(), preferences: vi.fn().mockResolvedValue({ preferences: [], allowed_keys: [] }), savePreference: vi.fn(), deletePreference: vi.fn() };
  const routines = { routines: vi.fn().mockResolvedValue({ global: true, groups: [], routines: [] }), setRoutinesGlobal: vi.fn(), setRoutineAutoRun: vi.fn(), setRoutineVariable: vi.fn(), deleteRoutine: vi.fn() };
  const queue = { pending: 0, running: 0, paused: false, auto_unseen: 0 };
  const panel = (tokens: AgentToken[], web = webApi({ enabled: true })) => {
    const api = base(tokens);
    render(<ConnectAiEntry defaultManageOpen defaultMoreOpen api={api} habitsApi={habits} remote={REMOTE} routinesApi={routines} summary={queue} webApi={web} onChange={vi.fn()} />);
    return api;
  };

  it("offers 'work from the internet' only while the switch is on, unticked, and sends it only when ticked", async () => {
    const off = base([]);
    const { unmount } = render(<ConnectAiEntry defaultManageOpen defaultMoreOpen api={off} habitsApi={habits} remote={REMOTE} routinesApi={routines} summary={queue} webApi={webApi({ enabled: false })} onChange={vi.fn()} />);
    await screen.findByRole("switch", { name: "Let Claude and ChatGPT in a browser connect" });
    expect(screen.queryByLabelText("Also let this access work from the internet")).not.toBeInTheDocument();
    unmount();
    const api = panel([]);
    const box = await screen.findByLabelText("Also let this access work from the internet");
    expect(box).not.toBeChecked();
    fireEvent.change(screen.getByLabelText("Name"), { target: { value: "Laptop" } });
    fireEvent.click(screen.getByRole("button", { name: "Create access" }));
    await waitFor(() => expect(api.create).toHaveBeenCalledWith("Laptop", "propose"));
  });

  it("sends remote when the box is ticked", async () => {
    const api = panel([]);
    fireEvent.click(await screen.findByLabelText("Also let this access work from the internet"));
    fireEvent.change(screen.getByLabelText("Name"), { target: { value: "Laptop" } });
    fireEvent.click(screen.getByRole("button", { name: "Create access" }));
    await waitFor(() => expect(api.create).toHaveBeenCalledWith("Laptop", "propose", true));
  });

  it("lists where each connection came from, the app's name as plain text, and which work from the internet", async () => {
    const hostile = `<img src=x onerror=alert(1)> [click](javascript:alert(1)) ${fakeToken}`;
    const { container } = render(<ConnectAiEntry defaultManageOpen defaultMoreOpen api={base([
      token({ id: 1 }),
      token({ id: 2, name: "Claude", source: "oauth", client_name: "Claude", remote_ok: true, created_at: now - 3600, expires_at: now + 3000 }),
      token({ id: 3, name: "Odd app", source: "oauth", client_name: hostile, remote_ok: true }),
    ])} habitsApi={habits} remote={REMOTE} routinesApi={routines} summary={queue} webApi={webApi({ enabled: true })} onChange={vi.fn()} />);
    const list = await screen.findByTestId("connected-ais");
    await waitFor(() => expect(within(list).getAllByTestId("web-source").length).toBe(3));
    const sources = within(list).getAllByTestId("web-source").map((node) => node.textContent);
    expect(sources[0]).toBe("Made here");
    expect(sources[1]).toMatch(/^Connected from the web, /);
    expect(sources[2]).toContain("<img src=x onerror=alert(1)>");
    expect(within(list).getAllByTestId("works-from-internet")).toHaveLength(2);
    expect(within(list).getAllByText(/Expires: /).length).toBeGreaterThan(0);
    expect(container.querySelector("img")).toBeNull();
    expect(container.innerHTML).not.toContain(fakeToken);
  });

  it("removes access as before", async () => {
    const api = panel([token({ id: 2, name: "Claude", source: "oauth", client_name: "Claude", remote_ok: true })]);
    fireEvent.click(await screen.findByRole("button", { name: "Remove access for Claude" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm remove access" }));
    await waitFor(() => expect(api.revoke).toHaveBeenCalledWith(2));
  });
});
