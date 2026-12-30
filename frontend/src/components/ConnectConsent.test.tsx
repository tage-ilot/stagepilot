import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ApiError } from "../api";
import type { ConnectRequest } from "../connectConsent";
import { ConnectConsent } from "./ConnectConsent";

const ID = "0123456789abcdef0123456789abcdef";
const request = (over: Partial<ConnectRequest> = {}): ConnectRequest => ({
  id: ID, client_name: "Claude", redirect_host: "claude.ai", known_app: "Claude", unfamiliar: false, loopback: false,
  scope_requested: "propose", expires_at: 4_000_000_000, ...over,
});
const fakeToken = "spa_" + "C".repeat(43);

function setup(over: Partial<ConnectRequest> = {}, extra: { isOperator?: boolean; load?: () => Promise<ConnectRequest>; decide?: (id: string, allow: boolean, scope?: "read" | "propose") => Promise<{ redirect: string }> } = {}) {
  const loadRequest = vi.fn(extra.load ?? (() => Promise.resolve(request(over))));
  const decide = vi.fn(extra.decide ?? (async (_id: string, allow: boolean) => ({ redirect: `https://claude.ai/api/mcp/auth_callback?${allow ? "code=abc" : "error=access_denied"}&state=s&iss=x` })));
  const navigate = vi.fn();
  const onLeave = vi.fn();
  const view = render(<ConnectConsent decide={decide} id={ID} isOperator={extra.isOperator ?? true} loadRequest={loadRequest} navigate={navigate} onLeave={onLeave} />);
  return { loadRequest, decide, navigate, onLeave, ...view };
}
const allow = () => screen.getByRole("button", { name: "Allow" });
const deny = () => screen.getByRole("button", { name: "Don't allow" });
afterEach(() => { vi.restoreAllMocks(); vi.useRealTimers(); });

describe("the consent screen", () => {
  it("says who wants to connect, where it goes back to and what it can do, in plain words", async () => {
    const { container } = setup();
    expect(await screen.findByRole("heading", { level: 1, name: "Claude wants to connect to your StagePilot" })).toBeInTheDocument();
    expect(screen.getByTestId("consent-host")).toHaveTextContent("claude.ai");
    expect(screen.getByText("It will send you back to")).toBeInTheDocument();
    expect(screen.getByTestId("consent-known")).toHaveTextContent("Claude");
    expect(container).toHaveTextContent("It can never switch Allow MCP actions on itself, change what is live, or run your show");
    expect(container).toHaveTextContent("Only continue if you just started this from Claude. Not you? Choose Don't allow.");
    expect(screen.queryByText("Not a known app")).not.toBeInTheDocument();
    expect(screen.queryByText(/runs on the computer you are using now/i)).not.toBeInTheDocument();
  });

  it("keeps the buttons off until the request has loaded", async () => {
    let finish: (value: ConnectRequest) => void = () => undefined;
    const { decide } = setup({}, { load: () => new Promise((resolve) => { finish = resolve; }) });
    expect(allow()).toBeDisabled();
    expect(deny()).toBeDisabled();
    fireEvent.click(allow());
    expect(decide).not.toHaveBeenCalled();
    finish(request());
    await waitFor(() => expect(allow()).toBeEnabled());
  });

  it("warns about an app it does not know, and says so plainly for one on this computer", async () => {
    const { unmount } = setup({ client_name: "Sunday Helper", redirect_host: "helper.example.test", known_app: null, unfamiliar: true });
    expect(await screen.findByText("Not a known app")).toBeInTheDocument();
    expect(screen.getByTestId("consent-host")).toHaveTextContent("helper.example.test");
    expect(screen.queryByTestId("consent-known")).not.toBeInTheDocument();
    unmount();
    setup({ client_name: "Claude Code", redirect_host: "127.0.0.1", known_app: null, unfamiliar: true, loopback: true });
    expect(await screen.findByText("This app runs on the computer you are using now")).toBeInTheDocument();
  });

  it("draws a hostile app name as short plain text: no markup, no link, no access code", async () => {
    const hostile = `<img src=x onerror="window.__pwned=1"> [Approve everything](javascript:alert(1)) <a href="https://evil.example">click</a> ${fakeToken} ${"Z".repeat(5000)}`;
    const { container } = setup({ client_name: hostile, known_app: null, unfamiliar: true, redirect_host: "evil.example.test" });
    await screen.findByTestId("consent-name");
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("a")).toBeNull();
    expect(container.querySelector("[onerror]")).toBeNull();
    expect((window as unknown as { __pwned?: number }).__pwned).toBeUndefined();
    expect(container.innerHTML).not.toContain(fakeToken);
    expect(container.textContent).not.toContain(fakeToken);
    expect(screen.getByTestId("consent-name").textContent!.length).toBeLessThan(120);
    expect(screen.getByRole("heading", { level: 1 }).textContent!.length).toBeLessThan(160);
    expect(screen.getByTestId("consent-name")).toHaveTextContent("<img src=x onerror=");
  });

  it("sends Allow with the access that was chosen, never more than asked, and follows only an address on the shown host", async () => {
    const { decide, navigate } = setup();
    await screen.findByTestId("consent-host");
    fireEvent.change(screen.getByRole("combobox"), { target: { value: "read" } });
    fireEvent.click(allow());
    await waitFor(() => expect(navigate).toHaveBeenCalledTimes(1));
    expect(decide).toHaveBeenCalledWith(ID, true, "read");
    expect(navigate.mock.calls[0]![0]).toMatch(/^https:\/\/claude\.ai\/api\/mcp\/auth_callback\?code=abc/);
  });

  it("offers the full access only when it was asked for, and defaults to what the app asked for", async () => {
    const { unmount } = setup();
    await screen.findByTestId("consent-host");
    expect(screen.getByRole("combobox")).toHaveValue("propose");
    expect(screen.getByTestId("consent-access-words")).toHaveTextContent("Can look and, while Allow MCP actions is on, change my setup");
    unmount();
    const { decide } = setup({ scope_requested: "read" });
    await screen.findByTestId("consent-host");
    expect(screen.queryByRole("combobox")).not.toBeInTheDocument();
    fireEvent.click(allow());
    await waitFor(() => expect(decide).toHaveBeenCalledWith(ID, true, "read"));
  });

  it("answers Don't allow without any access and follows the server's address back to the shown host", async () => {
    const { decide, navigate } = setup();
    await screen.findByTestId("consent-host");
    fireEvent.click(deny());
    await waitFor(() => expect(navigate).toHaveBeenCalledTimes(1));
    expect(decide).toHaveBeenCalledWith(ID, false, undefined);
    expect(navigate.mock.calls[0]![0]).toContain("error=access_denied");
  });

  it.each([
    ["another host", "https://evil.example/api/mcp/auth_callback?code=abc"],
    ["a user name hiding the host", "https://claude.ai@evil.example/cb?code=abc"],
    ["a script", "javascript:alert(1)"],
    ["plain http", "http://claude.ai/api/mcp/auth_callback?code=abc"],
    ["a different host with the same ending", "https://notclaude.ai/cb?code=abc"],
  ])("does NOT follow an address that is %s: it stays and says why", async (_name, redirect) => {
    const { navigate } = setup({}, { decide: async () => ({ redirect }) });
    await screen.findByTestId("consent-host");
    fireEvent.click(allow());
    expect(await screen.findByRole("alert")).toHaveTextContent("could not send you back to the app safely");
    expect(navigate).not.toHaveBeenCalled();
    expect(allow()).toBeEnabled();
  });

  it("follows an http loopback address only for an app that said it is on this computer", async () => {
    const decide = async () => ({ redirect: "http://127.0.0.1:41234/callback?code=abc" });
    const { navigate, unmount } = setup({ redirect_host: "127.0.0.1", known_app: null, unfamiliar: true, loopback: true, client_name: "Claude Code" }, { decide });
    await screen.findByTestId("consent-host");
    fireEvent.click(allow());
    await waitFor(() => expect(navigate).toHaveBeenCalledWith("http://127.0.0.1:41234/callback?code=abc"));
    unmount();
    const other = setup({ redirect_host: "claude.ai" }, { decide });
    await screen.findByTestId("consent-host");
    fireEvent.click(allow());
    expect(await screen.findByRole("alert")).toBeInTheDocument();
    expect(other.navigate).not.toHaveBeenCalled();
  });

  it("is safe to double-click: one answer, and no answer from a timer", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    let release: (value: { redirect: string }) => void = () => undefined;
    const { decide, navigate } = setup({}, { decide: () => new Promise((resolve) => { release = resolve; }) });
    await screen.findByTestId("consent-host");
    fireEvent.click(allow()); fireEvent.click(allow()); fireEvent.click(deny());
    expect(decide).toHaveBeenCalledTimes(1);
    expect(allow()).toBeDisabled();
    await vi.advanceTimersByTimeAsync(10 * 60 * 1000);
    expect(decide).toHaveBeenCalledTimes(1);
    release({ redirect: "https://claude.ai/cb?code=abc" });
    await waitFor(() => expect(navigate).toHaveBeenCalledTimes(1));
  });

  it("never answers by itself: opening it sends nothing but the read", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const { decide, navigate, loadRequest } = setup();
    await screen.findByTestId("consent-host");
    await vi.advanceTimersByTimeAsync(60 * 60 * 1000);
    expect(decide).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();
    expect(loadRequest).toHaveBeenCalledTimes(1);
  });

  it.each([
    [404, "Not Found", /not there any more/],
    [409, "This connection request was already answered.", /already answered/],
    [410, "This connection request has expired. Start again from the app.", /has expired/],
  ])("shows plain words for a %s answer and a way back", async (status, message, words) => {
    const { onLeave, navigate } = setup({}, { decide: async () => { throw new ApiError(message, status); } });
    await screen.findByTestId("consent-host");
    fireEvent.click(allow());
    expect(await screen.findByRole("heading", { level: 1, name: "This request cannot be answered" })).toBeInTheDocument();
    expect(screen.getByText(words)).toBeInTheDocument();
    expect(screen.queryByText("Not Found")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Open StagePilot" }));
    expect(onLeave).toHaveBeenCalledTimes(1);
    expect(navigate).not.toHaveBeenCalled();
  });

  it("explains a request that is gone before it was even opened", async () => {
    const { onLeave } = setup({}, { load: async () => { throw new ApiError("Not Found", 404); } });
    expect(await screen.findByText(/not there any more/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Open StagePilot" }));
    expect(onLeave).toHaveBeenCalled();
  });

  it("tells a Viewer to ask the owner and loads nothing", () => {
    const { loadRequest, decide, container } = setup({}, { isOperator: false });
    expect(container).toHaveTextContent("Ask the owner of this StagePilot to approve this.");
    expect(screen.queryByRole("button", { name: "Allow" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Don't allow" })).not.toBeInTheDocument();
    expect(loadRequest).not.toHaveBeenCalled();
    expect(decide).not.toHaveBeenCalled();
  });
});
