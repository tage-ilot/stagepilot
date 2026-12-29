import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { OauthSummary } from "../agentAccess";
import { CHATGPT_STEPS, CLAUDE_STEPS, GEMINI_STEPS } from "../connectChatApps";
import { ConnectChatApps } from "./ConnectChatApps";

const ADDRESS = "https://stagepilot-demo.example.test/mcp";
const oauth = (over: Partial<OauthSummary> = {}): OauthSummary => ({ enabled: true, remote_enabled: true, redirect_allow: [], clients: 0, pending_requests: 0, connections: 0, ...over });
const webApi = (web: Partial<OauthSummary> = {}) => {
  let enabled = web.enabled ?? true;
  return { oauth: vi.fn(async () => oauth({ ...web, enabled })), setOauthSwitch: vi.fn(async (next: boolean) => { enabled = next; return { enabled: next }; }), setRedirectAllow: vi.fn(async (uris: string[]) => ({ redirect_allow: uris })) };
};
const open = () => fireEvent.click(screen.getByRole("button", { name: /Webpage AI Plugin/ }));
afterEach(cleanup);

describe("Connect ChatGPT or Claude in a browser", () => {
  it("shows the address and the steps for each app, and never an access code", async () => {
    render(<ConnectChatApps remote={{ on: true, url: "https://stagepilot-demo.example.test" }} webApi={webApi()} />);
    expect(screen.queryByTestId("chat-apps-address")).toBeNull();
    open();
    expect(screen.getByTestId("chat-apps-address").textContent).toBe(ADDRESS);
    for (const app of [CLAUDE_STEPS, CHATGPT_STEPS, GEMINI_STEPS]) {
      const box = screen.getByTestId(`chat-steps-${app.name.toLowerCase()}`);
      for (const step of app.steps) expect(box.textContent).toContain(step);
      if (app.needs) expect(box.textContent).toContain(app.needs);
    }
    expect(document.body.textContent).not.toMatch(/spa_/);
    await waitFor(() => expect(screen.queryByRole("button", { name: "Allow AI apps over the internet" })).toBeNull());
  });

  it("copies only the address", async () => {
    const write = vi.fn().mockResolvedValue(undefined);
    render(<ConnectChatApps remote={{ on: true, url: "https://stagepilot-demo.example.test" }} webApi={webApi()} writeText={write} />);
    open();
    fireEvent.click(screen.getByRole("button", { name: "Copy address" }));
    await waitFor(() => expect(write).toHaveBeenCalledWith(ADDRESS));
    expect(await screen.findByRole("button", { name: "Copied" })).toBeTruthy();
  });

  it("asks before opening StagePilot to AI apps, and only the person's yes turns the switch on", async () => {
    const api = webApi({ enabled: false });
    render(<ConnectChatApps remote={{ on: true, url: "https://stagepilot-demo.example.test" }} webApi={api} />);
    open();
    const allow = await screen.findByRole("button", { name: "Allow AI apps over the internet" });
    expect(api.setOauthSwitch).not.toHaveBeenCalled();
    fireEvent.click(allow);
    await waitFor(() => expect(api.setOauthSwitch).toHaveBeenCalledWith(true));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Allow AI apps over the internet" })).toBeNull());
  });

  it("shows no address or steps while Remote Access is off (the card above says why)", () => {
    render(<ConnectChatApps remote={{ on: false, url: null }} webApi={webApi()} />);
    open();
    expect(screen.queryByTestId("chat-apps-no-address")).toBeNull();
    expect(screen.queryByTestId("chat-apps-address")).toBeNull();
    expect(screen.queryByText(/Add custom/)).toBeNull();
  });
});
