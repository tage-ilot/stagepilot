import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { OauthSummary } from "../agentAccess";
import { ApiError } from "../api";
import { OTHER_APPS_FULL, OTHER_APPS_HINT, OTHER_APPS_REMOVED } from "../connectChatApps";
import { ConnectChatApps } from "./ConnectChatApps";
import { ReturnAddresses } from "./ReturnAddresses";

const ONE = "https://app.example.com/oauth/callback";
const TWO = "https://other.example.com/callback";
const RULE = "Add up to five exact https:// addresses, each different, with no query, fragment, user name or wildcard.";
/** A server with a list of its own. `list` can be changed behind the page's back. */
const server = (start: string[] = []) => {
  const state = { list: start };
  return {
    state,
    oauth: vi.fn(async (): Promise<OauthSummary> => ({ enabled: true, remote_enabled: true, redirect_allow: state.list, clients: 0, pending_requests: 0, connections: 0 })),
    setOauthSwitch: vi.fn(async (enabled: boolean) => ({ enabled })),
    setRedirectAllow: vi.fn(async (uris: string[]) => { state.list = uris; return { redirect_allow: uris }; }),
  };
};
const box = () => screen.findByRole("textbox", { name: "Return address" });
const addButton = () => screen.getByRole("button", { name: "Add address" });
const type = async (text: string) => fireEvent.change(await box(), { target: { value: text } });
afterEach(cleanup);

describe("Other app addresses", () => {
  it("adds the address to the ones that are there, and says to add only what the app shows", async () => {
    const api = server([ONE]);
    render(<ReturnAddresses api={api} />);
    expect(await screen.findByText(ONE)).toBeTruthy();
    expect(screen.getByText(OTHER_APPS_HINT).textContent).toMatch(/Only add an address the app itself shows you/);
    expect(addButton()).toHaveProperty("disabled", true);
    await type(`  ${TWO} `);
    fireEvent.click(addButton());
    expect(await screen.findByText(TWO)).toBeTruthy();
    expect(api.setRedirectAllow.mock.calls).toEqual([[[ONE, TWO]]]);
    expect(await box()).toHaveProperty("value", "");
    expect(screen.getByRole("status").textContent).toContain("Added.");
  });

  it("removes only the one address, and says an app that is connected stays connected", async () => {
    const api = server([ONE, TWO]);
    render(<ReturnAddresses api={api} />);
    fireEvent.click(await screen.findByRole("button", { name: `Remove ${ONE}` }));
    await waitFor(() => expect(screen.queryByText(ONE)).toBeNull());
    expect(api.setRedirectAllow.mock.calls).toEqual([[[TWO]]]);
    expect(screen.getByText(TWO)).toBeTruthy();
    expect((await screen.findByRole("status")).textContent).toBe(OTHER_APPS_REMOVED);
  });

  it("starts each change from the server's list, so another open dashboard's address is not lost", async () => {
    const api = server([]);
    render(<ReturnAddresses api={api} />);
    await type(TWO);
    api.state.list = [ONE];
    fireEvent.click(addButton());
    await waitFor(() => expect(api.setRedirectAllow).toHaveBeenCalledWith([ONE, TWO]));
  });

  it("shows the server's own refusal, keeps what was typed and changes nothing", async () => {
    const api = server([ONE]);
    api.setRedirectAllow.mockRejectedValue(new ApiError(RULE, 422));
    render(<ReturnAddresses api={api} />);
    await type("http://app.example.com/cb");
    fireEvent.click(addButton());
    expect((await screen.findByRole("alert")).textContent).toBe(RULE);
    expect(await box()).toHaveProperty("value", "http://app.example.com/cb");
    expect(within(screen.getByRole("list")).getAllByRole("listitem")).toHaveLength(1);
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("sends one change for a double press", async () => {
    const api = server([]);
    render(<ReturnAddresses api={api} />);
    await type(ONE);
    const button = addButton();
    fireEvent.click(button); fireEvent.click(button);
    expect(await screen.findByText(ONE)).toBeTruthy();
    expect(api.setRedirectAllow).toHaveBeenCalledTimes(1);
  });

  it("stops at five and works again after one is removed", async () => {
    const five = [1, 2, 3, 4, 5].map((n) => `https://app${n}.example.com/cb`);
    const api = server(five);
    render(<ReturnAddresses api={api} />);
    await type(ONE);
    expect(addButton()).toHaveProperty("disabled", true);
    expect(screen.getAllByText(OTHER_APPS_FULL).length).toBeGreaterThan(0);
    fireEvent.submit((await box()).closest("form")!);
    expect(api.setRedirectAllow).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: `Remove ${five[0]}` }));
    await waitFor(() => expect(addButton()).toHaveProperty("disabled", false));
    expect(screen.queryByText(OTHER_APPS_FULL)).toBeNull();
  });

  it("offers nothing to change until the list could be read, and can try again", async () => {
    const api = server([ONE]);
    api.oauth.mockRejectedValueOnce(new ApiError("Agent Access is unavailable.", 503));
    render(<ReturnAddresses api={api} />);
    expect((await screen.findByRole("alert")).textContent).toContain("Agent Access is unavailable.");
    expect(screen.queryByRole("textbox")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText(ONE)).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("is at the end of Webpage AI Plugin, also while Remote Access is off, and asks for nothing while that is folded", async () => {
    const api = server([ONE]);
    render(<ConnectChatApps remote={{ on: false, url: null }} webApi={api} />);
    expect(api.oauth).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: /Webpage AI Plugin/ }));
    expect(await within(screen.getByTestId("return-addresses")).findByText(ONE)).toBeTruthy();
  });
});
