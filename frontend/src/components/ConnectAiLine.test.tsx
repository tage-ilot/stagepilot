import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { OauthSummary } from "../agentAccess";
import { ApiError } from "../api";
import { REMOTE_OFF_NOTE } from "../connectAiPrompt";
import { HARNESS_STEPS } from "../connectChatApps";
import type { RemoteFacts } from "../webAiAddress";
import { ConnectAiEntry } from "./ConnectAiEntry";

const SECRET = "spa_" + "Q7".repeat(21) + "_z";
const REMOTE_URL = "https://stagepilot-demo.example.test";
const REMOTE_ADDRESS = REMOTE_URL + "/mcp";
const OFF: RemoteFacts = { on: false, url: null };
const ON: RemoteFacts = { on: true, url: REMOTE_URL };
const oauth = (over: Partial<OauthSummary> = {}): OauthSummary => ({ enabled: false, remote_enabled: true, redirect_allow: [], clients: 0, pending_requests: 0, connections: 0, ...over });
function fakes(web: Partial<OauthSummary> = {}) {
  const calls: string[] = [];
  let enabled = web.enabled ?? false;
  const webApi = {
    oauth: vi.fn(async () => oauth({ ...web, enabled })),
    setOauthSwitch: vi.fn(async (next: boolean) => { calls.push("switch:" + next); enabled = next; return { enabled: next }; }),
    setRedirectAllow: vi.fn(async (uris: string[]) => ({ redirect_allow: uris })),
  };
  return { webApi, calls };
}
const actionsApi = { mcpActions: vi.fn(async () => ({ enabled: false })), setMcpActions: vi.fn(async (enabled: boolean) => ({ enabled })) };
const preferencesApi = { revoke: vi.fn().mockResolvedValue(undefined), revokeAll: vi.fn().mockResolvedValue({ revoked: 0, id: 9, secret: SECRET }), habits: vi.fn().mockResolvedValue({ learning: true, setups: 0, habits: [] }), setLearning: vi.fn(), routines: vi.fn().mockResolvedValue({ global: true, groups: [], routines: [] }), setRoutinesGlobal: vi.fn() };

type Fakes = ReturnType<typeof fakes>;
function entry(f: Fakes, remote: RemoteFacts, extra: Partial<React.ComponentProps<typeof ConnectAiEntry>> = {}) {
  const props = { defaultHarnessOpen: true, webApi: f.webApi, preferencesApi, actionsApi, remote, ...extra };
  const view = render(<ConnectAiEntry {...props} />);
  return { ...view, props, again: (next: RemoteFacts) => view.rerender(<ConnectAiEntry {...props} remote={next} />) };
}
const press = () => fireEvent.click(screen.getByRole("button", { name: "Copy prompt" }));
const copied = () => clipboard.mock.calls.at(-1)![0] as string;

let clipboard: ReturnType<typeof vi.fn>;
beforeEach(() => {
  clipboard = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: clipboard } });
  localStorage.clear(); sessionStorage.clear();
});
afterEach(() => { cleanup(); vi.restoreAllMocks(); Reflect.deleteProperty(navigator, "clipboard"); });

describe("the Model context protocol access line", () => {
  it("is two folded sections, one for AI websites and one for agent apps, each with only its own instructions", () => {
    render(<ConnectAiEntry remote={ON} webApi={fakes().webApi} />);
    const line = screen.getByTestId("connect-ai-line");
    expect(within(line).getByText("Model context protocol access")).toBeInTheDocument();
    const web = screen.getByRole("button", { name: /Webpage AI Plugin/ });
    const agents = screen.getByRole("button", { name: /Agentic Harness Connection/ });
    expect(web).toHaveAttribute("aria-expanded", "false");
    expect(agents).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("button", { name: "Copy prompt" })).not.toBeInTheDocument();
    expect(screen.queryByTestId("chat-apps-address")).not.toBeInTheDocument();
    fireEvent.click(agents);
    expect(screen.getByRole("button", { name: "Copy prompt" })).toBeEnabled();
    for (const step of HARNESS_STEPS) expect(screen.getByText(step)).toBeInTheDocument();
    expect(screen.queryByTestId("chat-apps-address")).not.toBeInTheDocument();
    fireEvent.click(web);
    expect(screen.getByTestId("chat-apps-address")).toHaveTextContent(REMOTE_ADDRESS);
    // The one other fold: MCP Preferences, closed, with nothing of it mounted.
    expect(screen.getByRole("button", { name: "MCP Preferences" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByTestId("mcp-preferences")).not.toBeInTheDocument();
  });

  it("says once, above both sections, that Remote Access must be on", () => {
    entry(fakes(), OFF);
    expect(screen.getAllByTestId("remote-off-note")).toHaveLength(1);
    expect(screen.getByTestId("remote-off-note")).toHaveTextContent(REMOTE_OFF_NOTE);
    expect(REMOTE_OFF_NOTE).toBe("Internet Connection Access needs to be turned on above to use AI apps.");
    expect(screen.getByText(REMOTE_OFF_NOTE).tagName).toBe("STRONG");
    expect(screen.getByRole("button", { name: "Copy prompt" })).toHaveAccessibleDescription(REMOTE_OFF_NOTE);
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

  it("cannot be pressed while Remote Access is off: nothing is copied, asked or made", async () => {
    const f = fakes({ enabled: true });
    entry(f, OFF);
    expect(screen.getByRole("button", { name: "Copy prompt" })).toBeDisabled();
    press();
    await act(async () => { await Promise.resolve(); });
    expect(clipboard).not.toHaveBeenCalled();
    expect(f.webApi.oauth).not.toHaveBeenCalled();
    expect(f.webApi.setOauthSwitch).not.toHaveBeenCalled();
  });

  it("copies the sign-in prompt over the Remote Access address when the web switch is already on, with no question and no access", async () => {
    const f = fakes({ enabled: true });
    entry(f, ON);
    press();
    expect(await screen.findByText("Copied. Paste it into your AI.")).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: /over the internet/ })).not.toBeInTheDocument();
    expect(f.webApi.setOauthSwitch).not.toHaveBeenCalled();
    expect(copied()).toContain(REMOTE_ADDRESS);
    expect(copied()).toContain("OAuth sign-in");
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
    // The button waits for the answer.
    expect(screen.getByRole("button", { name: "Copy prompt" })).toBeDisabled();
    fireEvent.click(within(question).getByRole("button", { name: "Allow and copy prompt" }));
    expect(await screen.findByText("Copied. Paste it into your AI.")).toBeInTheDocument();
    expect(f.calls).toEqual(["switch:true"]);
    expect(copied()).toContain(REMOTE_ADDRESS);
    expect(screen.queryByRole("group", { name: /over the internet/ })).not.toBeInTheDocument();
  });

  it("copies nothing and leaves the switch alone when the person says Not now", async () => {
    const f = fakes({ enabled: false });
    entry(f, ON);
    press();
    fireEvent.click(await screen.findByRole("button", { name: "Not now" }));
    expect(screen.queryByRole("group", { name: /over the internet/ })).not.toBeInTheDocument();
    expect(f.webApi.setOauthSwitch).not.toHaveBeenCalled();
    expect(clipboard).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Copy prompt" })).toBeEnabled();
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

  it("says to try again, and copies nothing, while Remote Access is on but has no address yet", async () => {
    const f = fakes({ enabled: true });
    entry(f, { on: true, url: null });
    press();
    expect(await screen.findByRole("alert")).toHaveTextContent("Remote Access has no address yet. Try again in a moment.");
    expect(clipboard).not.toHaveBeenCalled();
  });

  it("says a plain sentence when the web switch cannot be read, and copies nothing", async () => {
    const f = fakes();
    f.webApi.oauth.mockRejectedValue(new ApiError("nope", 500));
    entry(f, ON);
    press();
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't make the prompt. Try again.");
    expect(clipboard).not.toHaveBeenCalled();
  });

  it("shows the prompt once in a read-only box when the clipboard is refused, and clears it when hidden", async () => {
    clipboard.mockRejectedValue(new DOMException("denied", "NotAllowedError"));
    entry(fakes({ enabled: true }), ON);
    press();
    const box = await screen.findByLabelText("Prompt for your AI");
    expect(box).toHaveAttribute("readonly");
    expect((box as HTMLTextAreaElement).value).toContain(REMOTE_ADDRESS);
    clipboard.mockResolvedValue(undefined);
    fireEvent.click(screen.getByRole("button", { name: "Try copying again" }));
    expect(await screen.findByText("Copied. Paste it into your AI.")).toBeInTheDocument();
    expect(screen.queryByLabelText("Prompt for your AI")).not.toBeInTheDocument();
    clipboard.mockRejectedValue(new Error("denied"));
    press();
    await screen.findByLabelText("Prompt for your AI");
    fireEvent.click(screen.getByRole("button", { name: "Hide prompt" }));
    expect(screen.queryByLabelText("Prompt for your AI")).not.toBeInTheDocument();
  });

  // The macOS app and Safari refuse a copy that starts after a wait, so it has to start in the click and get its words later.
  it("starts the copy in the click itself, before the server has answered", async () => {
    const written: string[] = [];
    class Item { constructor(readonly parts: Record<string, Promise<Blob>>) {} }
    const write = vi.fn(async ([item]: Item[]) => { written.push(await (await item!.parts["text/plain"]!).text()); });
    vi.stubGlobal("ClipboardItem", Item);
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { write, writeText: clipboard } });
    entry(fakes({ enabled: true }), ON);
    press();
    expect(write).toHaveBeenCalledTimes(1);
    expect(written).toEqual([]);
    expect(await screen.findByText("Copied. Paste it into your AI.")).toBeInTheDocument();
    expect(written[0]).toContain(REMOTE_ADDRESS);
    expect(clipboard).not.toHaveBeenCalled();
    vi.unstubAllGlobals();
  });

  it("shows the prompt in the box when there is no clipboard at all", async () => {
    Reflect.deleteProperty(navigator, "clipboard");
    entry(fakes({ enabled: true }), ON);
    press();
    expect(await screen.findByLabelText("Prompt for your AI")).toBeInTheDocument();
  });

  it("does not copy or answer after the page was closed in the middle", async () => {
    const f = fakes({ enabled: true });
    let release: () => void = () => undefined;
    f.webApi.oauth.mockImplementation(() => new Promise((resolve) => { release = () => resolve({ enabled: true, remote_enabled: true, redirect_allow: [], clients: 0, pending_requests: 0, connections: 0 }); }));
    const view = entry(f, ON);
    press();
    await waitFor(() => expect(f.webApi.oauth).toHaveBeenCalled());
    view.unmount();
    await act(async () => { release(); await Promise.resolve(); });
    expect(clipboard).not.toHaveBeenCalled();
  });
});
